"""Reuse persisted outputs of pure Python transformers selected by the operator."""

import ast
from importlib.machinery import PathFinder
import json
import os
from pathlib import Path
import sys


_CACHE_FORMAT = 1
_CACHE_LIMIT = 64 * 1024 * 1024
# shortcut: fixed retention per block, make it configurable if backfills need more partitions.
_CACHE_ENTRIES = 16
# These change on every run or checkout, so a reusable output cannot depend on them.
_CACHE_WITHHELD = ('execution_partition', 'pipelark_scheduled_minute', 'repo_path')
_CACHE_REJECTED = (*_CACHE_WITHHELD, 'get_secret_value', '__file__')
# The worker sets these from the plan, so they are part of every key and need no declaration.
_CACHE_FIXED = {'pipeline_uuid', 'block_uuid', 'configuration', 'retry'}
# Code loaded through these cannot be found by reading import statements.
_CACHE_DYNAMIC_MODULES = {'builtins', 'importlib', 'pkgutil', 'runpy', 'zipimport'}
_CACHE_DYNAMIC_NAMES = {'__builtins__', '__import__', '__loader__', '__spec__', 'eval', 'exec'}
# The key holds no environment variables, so a changed one would return an old output.
_CACHE_ENVIRONMENT = {'environ', 'environb', 'getenv', 'getenvb'}


def _cache_plain(value):
    if type(value) is list:
        return all(map(_cache_plain, value))
    if type(value) is dict:
        return all(type(k) is str and _cache_plain(v) for k, v in value.items())
    return value is None or type(value) in (str, int, float, bool)


def _cache_flat(frame, pd):
    """Accept only frames whose distinct values stay distinct in Parquet."""
    index = frame.index
    if (frame.attrs or isinstance(index, pd.MultiIndex) or getattr(index, 'freq', None) is not None
            or not frame.columns.is_unique or any(type(name) is not str for name in frame.columns)
            or any(name is not None and type(name) is not str for name in (index.name, frame.columns.name))):
        return False
    for column in (index, *(column for _, column in frame.items())):
        dtype = column.dtype
        if dtype == 'object':
            if set(map(type, column)) - {type(None)} not in (set(), {str}, {bytes}):
                return False
        elif (pd.api.types.is_extension_array_dtype(dtype)
              and not isinstance(dtype, (pd.DatetimeTZDtype, pd.StringDtype))):
            return False
    return True


def _cache_encode(value):
    """Return a format and its bytes, or None when the value cannot be represented exactly."""
    try:
        if _cache_plain(value):
            return 'json', json.dumps(value, separators=(',', ':')).encode()
        pd = sys.modules.get('pandas')
        if pd is None or type(value) is not pd.DataFrame or not _cache_flat(value, pd):
            return None
        from io import BytesIO
        from pyarrow import Table, parquet
        file = BytesIO()
        parquet.write_table(Table.from_pandas(value), file)
        return 'parquet', file.getvalue()
    except Exception:
        # Caching is optional. An unsupported value must not fail the block.
        return None


def _cache_decode(kind, data):
    if kind == 'json':
        return json.loads(data)
    from io import BytesIO
    from pyarrow import parquet
    return parquet.ParquetFile(BytesIO(data)).read(use_threads=False).to_pandas(use_threads=False)


def _cache_schema(frame):
    return (type(frame.index), frame.index.dtype, frame.index.name, frame.columns.name, list(frame.dtypes))


def _cache_output(value):
    """Return the format, bytes and decoded copy of an output that round-trips."""
    encoded = _cache_encode(value)
    if encoded is None or len(encoded[1]) > _CACHE_LIMIT:
        return None
    try:
        copy = _cache_decode(*encoded)
        if encoded[0] == 'parquet' and not (copy.equals(value) and _cache_schema(copy) == _cache_schema(value)):
            return None
    except Exception:
        return None
    return *encoded, copy


def _cache_imports(source, package):
    """Return the absolute names that a module can import, without running it."""
    names = []
    for node in ast.walk(ast.parse(source)):
        if isinstance(node, ast.Import):
            names.extend(alias.name for alias in node.names)
        elif isinstance(node, ast.ImportFrom):
            base = node.module or ''
            if node.level:
                parts = package.split('.') if package else []
                if node.level > len(parts):
                    raise ValueError('Relative import outside a package')
                base = '.'.join(parts[:len(parts) - node.level + 1] + ([base] if base else []))
            # An imported name can be a submodule. A star is kept for the caller to reject.
            names.extend([base, *(f'{base}.{alias.name}' for alias in node.names)])
        elif (isinstance(node, ast.Name) and node.id in _CACHE_DYNAMIC_NAMES
              or isinstance(node, ast.Attribute) and node.attr == 'path'
              and isinstance(node.value, ast.Name) and node.value.id == 'sys'):
            raise ValueError('Dynamic import')
        elif isinstance(node, ast.Attribute) and node.attr in _CACHE_ENVIRONMENT:
            raise ValueError('Environment access')
    if any(f'os.{name}' in names for name in _CACHE_ENVIRONMENT):
        raise ValueError('Environment access')
    if 'sys.path' in names or any(name.split('.')[0] in _CACHE_DYNAMIC_MODULES for name in names):
        raise ValueError('Dynamic import')
    return names


def _cache_helpers(source, root):
    """Digest only the project modules that a block imports, directly or through other helpers.

    Return the digests and the code of the block and those modules.

    Raise when the code reads the environment or its imports cannot be traced, so that
    the caller does not use the cache.
    """
    from hashlib import sha256

    roots = [str(root), str(root.parent)]
    located, digests, texts, queue = {}, {}, [], [(source, '')]

    def locate(name):
        """Return the search path of a project package, or an empty list, and queue its code."""
        if name in located:
            return located[name]
        located[name] = []
        parent, _, tail = name.rpartition('.')
        if parent:
            # The tail alone keeps nested namespace packages from requiring an imported parent.
            search = locate(parent)
            spec = PathFinder.find_spec(tail, search) if search else None
        else:
            # The worker binds Mage imports in blocks, so a nearby Mage checkout is irrelevant.
            spec = PathFinder.find_spec(name, roots) if name != 'mage_ai' else None
            if spec is not None and spec.origin is None:
                # An installed package wins over a project folder without __init__.py.
                spec = PathFinder.find_spec(name)
                if spec is not None and spec.origin is not None:
                    spec = None
        if spec is None:
            return []
        located[name] = list(spec.submodule_search_locations or [])
        if spec.origin is not None:
            if not spec.origin.endswith('.py'):
                raise ValueError('Compiled project module')
            code = Path(spec.origin).read_bytes()
            if any(rejected.encode() in code for rejected in _CACHE_REJECTED):
                raise ValueError('Helper uses a value that the cache withholds')
            digests[name] = sha256(code).hexdigest()
            queue.append((code, name if located[name] else parent))
        return located[name]

    while queue:
        text, package = queue.pop()
        texts.append(text)
        for name in _cache_imports(text, package):
            base, _, tail = name.rpartition('.')
            if tail != '*':
                locate(name)
            elif locate(base):
                # __all__ can import any submodule of a package.
                raise ValueError('Star import from a project package')
    return digests, b'\n'.join(texts)


def block_cache(spec, root, pipeline, inputs, blocks, sources):
    """Validate the pipeline's opt-in and return run(key, runner, args, variables)."""
    if spec is None:
        return lambda key, runner, args, variables: runner(args, variables)

    from hashlib import sha256
    import re
    import stat
    from tempfile import NamedTemporaryFile

    location, versions = spec.get('directory'), spec.get('blocks')
    if (spec.keys() != {'directory', 'blocks'} or not isinstance(location, str)
            or not isinstance(versions, dict) or not versions
            or not all(re.fullmatch(r'[\w-]+', name) for name in (pipeline, *versions))):
        raise ValueError('Check PIPELARK_BLOCK_CACHE directory and blocks')
    # A block is either its version or an object that also lists the variables it depends on.
    declared, versions, options = {}, {}, versions
    for key, option in options.items():
        if isinstance(option, dict) and option.keys() == {'version', 'variables'}:
            names, option = option['variables'], option['version']
            if (not isinstance(names, list) or not all(isinstance(name, str) and name for name in names)
                    or not set(names).isdisjoint(_CACHE_WITHHELD)):
                raise ValueError(f'Check the variables of {key} in PIPELARK_BLOCK_CACHE')
            declared[key] = _CACHE_FIXED.union(names)
        if not isinstance(option, str) or not option:
            raise ValueError(f'Check the version of {key} in PIPELARK_BLOCK_CACHE')
        versions[key] = option

    def trace(source):
        try:
            return _cache_helpers(source, root)
        except Exception:
            # Caching is optional. A block that cannot be traced runs normally.
            return None

    code, helpers, import_path = {}, {}, list(sys.path)
    for key in versions:
        block = blocks.get(key, {})
        if block.get('type') != 'transformer' or (block.get('language') or 'python') != 'python':
            raise ValueError(f'Block cache accepts only Python transformers. Remove {key}')
        source = (root / 'transformers' / f'{key}.py').read_bytes()
        if sha256(source).hexdigest() != sources[key]:
            raise ValueError(f'{key} changed while the worker was starting')
        for name in _CACHE_REJECTED:
            if name.encode() in source:
                raise ValueError(f'{key} mentions {name} and cannot be cached')
        # Read helpers before any block runs, so that a later edit cannot match this version.
        code[key], helpers[key] = source, trace(source)

    directory = Path(location)
    if not directory.is_absolute() or directory.is_symlink():
        raise ValueError('Use an absolute, non-symlink block cache directory')
    directory = directory.resolve(strict=True)
    if directory.is_relative_to(root) or any((p / '.git').exists() for p in (directory, *directory.parents)):
        raise ValueError('Keep the block cache outside the project and Git checkouts')
    info = directory.stat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid() or info.st_mode & 0o077:
        raise ValueError('Use a private block cache directory owned by the worker')

    parents = dict(inputs)
    # Names such as pandas-2.2.3.dist-info change with each installed version.
    packages = sorted(name for folder in set(import_path) - {str(root), str(root.parent)}
                      if os.path.isdir(folder) for name in os.listdir(folder)
                      if name.endswith(('.dist-info', '.egg-info')))
    worker = [_CACHE_FORMAT, sys.version, packages, os.environ.get('PIPELARK_PROJECT_ID'),
              os.environ.get('PIPELARK_ENVIRONMENT'), pipeline]

    def note(key, message):
        print(f'Block cache {message} for {key}', file=sys.stderr)

    def fingerprint(key, args, variables):
        identity = [*worker, key, versions[key], sources[key], helpers[key][0],
                    blocks[key], parents[key]]
        digest = sha256()
        for value in (identity, variables, *args):
            encoded = _cache_encode(value)
            if encoded is None:
                return None
            kind, data = encoded
            digest.update(f'{kind}:{len(data)}:'.encode())
            digest.update(data)
        return digest.hexdigest()

    def load(key, path):
        try:
            os.utime(path)
            with open(path, 'rb') as file:
                kind, identity, checksum = file.readline(256).decode().split()
                data = file.read(_CACHE_LIMIT + 1)
            if identity != path.name or checksum != sha256(data).hexdigest():
                raise ValueError
            return (_cache_decode(kind, data),)
        except FileNotFoundError:
            return None
        except Exception:
            note(key, 'entry is unreadable, recomputing')
            return None

    def save(key, path, kind, data):
        try:
            path.parent.mkdir(mode=0o700, exist_ok=True)
            with NamedTemporaryFile(dir=path.parent, delete=False) as tmp:
                try:
                    tmp.write(f'{kind} {path.name} {sha256(data).hexdigest()}\n'.encode())
                    tmp.write(data)
                    tmp.flush()
                    # The checksum rejects a torn entry after a crash, so no fsync is needed.
                    os.replace(tmp.name, path)
                finally:
                    Path(tmp.name).unlink(missing_ok=True)
            recent = sorted(path.parent.iterdir(), key=lambda p: p.stat().st_mtime, reverse=True)
            for stale in recent[_CACHE_ENTRIES:]:
                stale.unlink(missing_ok=True)
        except OSError:
            note(key, 'write or cleanup failed')

    def run(key, runner, args, variables):
        if key not in versions:
            return runner(args, variables)
        if helpers[key] is None or sys.path != import_path:
            note(key, 'skipped environment access or project imports that cannot be traced')
            return runner(args, variables)
        selected = {k: v for k, v in variables.items() if k not in _CACHE_WITHHELD}
        if key in declared:
            for name in selected.keys() - declared[key]:
                # Withholding a variable that the code names could change its result without an error.
                if re.search(rb'(?<!\w)' + re.escape(name.encode()) + rb'(?!\w)', helpers[key][1]):
                    note(key, f'skipped undeclared variable {name}')
                    return runner(args, variables)
            selected = {k: v for k, v in selected.items() if k in declared[key]}
        # From here the block sees only what its key covers.
        variables = selected
        identity = fingerprint(key, args, variables)
        if identity is None:
            note(key, 'skipped unsupported inputs')
            return runner(args, variables)
        path = directory / f'{pipeline}.{key}' / identity
        hit = load(key, path)
        if hit is not None:
            note(key, 'hit')
            return hit[0]
        value = runner(args, variables)
        # A hit cannot replay changes to shared inputs or context.
        if fingerprint(key, args, variables) != identity:
            note(key, 'skipped changed inputs')
            return value
        # The block may have loaded a helper that was edited after the worker started.
        if sys.path != import_path or trace(code[key]) != helpers[key]:
            note(key, 'skipped changed project imports')
            return value
        output = _cache_output(value)
        if output is None:
            note(key, 'skipped an unsupported or large output')
            return value
        kind, data, copy = output
        save(key, path, kind, data)
        # Return the decoded copy so that a miss and a later hit behave alike.
        return copy

    return run
