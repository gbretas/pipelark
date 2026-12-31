"""Reuse persisted outputs of pure Python transformers selected by the operator."""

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
            or not all(isinstance(v, str) and v for v in versions.values())
            or not all(re.fullmatch(r'[\w-]+', name) for name in (pipeline, *versions))):
        raise ValueError('Check PIPELARK_BLOCK_CACHE directory and blocks')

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
    worker = [_CACHE_FORMAT, sys.version, os.environ.get('PIPELARK_PROJECT_ID'),
              os.environ.get('PIPELARK_ENVIRONMENT'), pipeline]

    def note(key, message):
        print(f'Block cache {message} for {key}', file=sys.stderr)

    def fingerprint(key, args, variables):
        identity = [*worker, key, versions[key], sources[key], blocks[key], parents[key]]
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
        variables = {k: v for k, v in variables.items() if k not in _CACHE_WITHHELD}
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
        output = _cache_output(value)
        if output is None:
            note(key, 'skipped an unsupported or large output')
            return value
        kind, data, copy = output
        save(key, path, kind, data)
        # Return the decoded copy so that a miss and a later hit behave alike.
        return copy

    return run
