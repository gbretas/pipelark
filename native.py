"""Execute static native blocks with worker-managed outputs and no Mage imports."""

import ast
import builtins
from collections import Counter
from contextlib import ExitStack, contextmanager, suppress
from functools import cache, partial
import inspect
import json
import math
import os
from pathlib import Path
import sys


LANGUAGES = {
    'python': ('py', None),
    'rust': ('rs', 'rustc'),
    'go': ('go', 'go'),
    'typescript': ('ts', 'node'),
    'shell': ('sh', 'sh'),
    'sql': ('sql', None),
}

MAGE_HELPERS = {
    'mage_ai.settings.repo': ('get_repo_path', '__pipelark_repo_path'),
    'mage_ai.data_preparation.shared.secrets': ('get_secret_value', '__pipelark_secret_value'),
}

MAGE_SQL_IMPORTS = {
    'mage_ai.io.config': ('ConfigFileLoader', None),
    'mage_ai.io.bigquery': ('BigQuery', 'bigquery'),
    'mage_ai.io.mysql': ('MySQL', 'mysql'),
    'mage_ai.io.postgres': ('Postgres', 'postgresql'),
}

# Fixed labels for the controller. List subclasses before their bases.
FAILURE_KINDS = (
    (SystemExit, 'exit'),
    (ImportError, 'import'),
    (SyntaxError, 'syntax'),
    (NameError, 'name'),
    (AttributeError, 'attribute'),
    (KeyError, 'key'),
    (IndexError, 'index'),
    (TypeError, 'type'),
    (UnicodeError, 'encoding'),
    (ValueError, 'value'),
    (ArithmeticError, 'arithmetic'),
    (AssertionError, 'assertion'),
    (MemoryError, 'memory'),
    (FileNotFoundError, 'file_not_found'),
    (PermissionError, 'permission'),
    (TimeoutError, 'timeout'),
    (ConnectionError, 'connection'),
    (OSError, 'io'),
    (RuntimeError, 'runtime'),
)

CHECKPOINT_LIMIT = 64 * 1024 * 1024


def get_secret_value(name):
    # Only the embedded worker receives the loader's resolved references.
    secrets = globals().get('_pipelark_secrets', {})
    if not isinstance(name, str) or name not in secrets:
        raise ValueError('Map the requested secret in PIPELARK_SECRET_FILES')
    return secrets[name]


def invoke(fn, args, variables):
    parameters = inspect.signature(fn).parameters.values()
    if not any(p.kind == p.VAR_KEYWORD for p in parameters):
        kwargs = {p.name: variables[p.name] for p in parameters
                  if p.kind == p.KEYWORD_ONLY and p.name in variables}
        return fn(*args, **kwargs)
    # Upstream arguments and test outputs take precedence over same-named variables.
    bound = {p.name for p, _ in zip(parameters, args) if p.kind == p.POSITIONAL_OR_KEYWORD}
    if not bound.isdisjoint(variables):
        variables = {k: v for k, v in variables.items() if k not in bound}
    return fn(*args, **variables)


def register(collection):
    def decorator(fn):
        collection.append(fn)
        return fn
    return decorator


def parse_python(path):
    return ast.parse(path.read_text(encoding='utf-8'), filename=str(path))


def compile_python(path, block, tree):
    kind, uuid = block['type'], block['uuid']

    class BindMageImports(ast.NodeTransformer):
        def visit_Import(self, node):
            if any(n.name.split('.')[0] == 'mage_ai' for n in node.names):
                raise ValueError(f'{uuid} requires the Mage runtime')
            return node

        def visit_ImportFrom(self, node):
            if not node.level and node.module in MAGE_HELPERS:
                name, binding = MAGE_HELPERS[node.module]
                if any(a.name != name for a in node.names):
                    raise ValueError(f'{uuid} requires the Mage runtime')
                return [ast.copy_location(ast.Assign(
                    targets=[ast.Name(id=a.asname or a.name, ctx=ast.Store())],
                    value=ast.Name(id=binding, ctx=ast.Load())), node)
                    for a in node.names]
            if node.module != 'mage_ai.data_preparation.decorators':
                if (node.module or '').split('.')[0] == 'mage_ai':
                    raise ValueError(f'{uuid} requires the Mage runtime')
                return node
            aliases = []
            for name in node.names:
                if name.name not in (kind, 'test'):
                    raise ValueError(f'Unsupported decorator import in {uuid}')
                if name.asname:
                    binding = ast.Assign(
                        targets=[ast.Name(id=name.asname, ctx=ast.Store())],
                        value=ast.Name(id=name.name, ctx=ast.Load()),
                    )
                    aliases.append(ast.fix_missing_locations(ast.copy_location(binding, node)))
            return aliases or ast.copy_location(ast.Pass(), node)

    return compile(ast.fix_missing_locations(BindMageImports().visit(tree)), str(path), 'exec')


def prepare_python(path, block, parents, root, sources=None):
    if sources is None:
        tree = parse_python(path)
    else:
        from hashlib import sha256
        source = path.read_bytes()
        sources[block['uuid']] = sha256(source).hexdigest()
        tree = ast.parse(source.decode('utf-8'), filename=str(path))
    code = compile_python(path, block, tree)
    return partial(execute_python, block, path, code, parents, root)


def execute_python(block, path, code, parents, root, args, variables):
    functions, checks = [], []
    scope = {'__pipelark_repo_path': lambda: str(root), '__pipelark_secret_value': get_secret_value,
             '__file__': str(path), '__name__': block['uuid'],
             block['type']: register(functions), 'test': register(checks)}
    inputs = {f'df_{i}': value for i, value in enumerate(args, 1)}
    for key, value in zip(parents, args):
        if key not in scope and not key.startswith('__') and key not in vars(builtins):
            inputs.setdefault(key, value)
    scope.update(inputs)
    exec(code, scope)
    if len(functions) != 1:
        raise ValueError(f"Expected one decorated function in {path.name}")
    value = invoke(functions[0], args, variables)
    outputs = [] if value is None else list(value) if isinstance(value, (tuple, list)) else [value]
    for check in checks:
        invoke(check, outputs, variables)
    # Functions retain their global scope until cyclic garbage collection.
    for key, original in inputs.items():
        if scope.get(key) is original:
            scope.pop(key, None)
    return outputs[0] if len(outputs) == 1 else outputs


def finite_float(value):
    number = float(value)
    if not math.isfinite(number):
        raise ValueError('Expected a finite JSON number')
    return number


def compiler_env(language):
    if language == 'go':
        return dict(os.environ, GOTOOLCHAIN='local', GOPROXY='off', GONOPROXY='none')
    env = dict(os.environ, RUSTUP_AUTO_INSTALL='0')
    env.pop('RUSTC_OVERRIDE_VERSION_STRING', None)
    return env


@cache
def external_tools():
    import shutil
    import subprocess
    from tempfile import TemporaryDirectory
    return shutil.which, subprocess, TemporaryDirectory


@cache
def pinned_tool(language, version):
    which, subprocess, _ = external_tools()

    try:
        registry = json.loads(os.environ.get('PIPELARK_TOOLCHAINS', '{}'))
    except ValueError:
        raise ValueError('Invalid PIPELARK_TOOLCHAINS JSON') from None
    versions = registry.get(language) if isinstance(registry, dict) else None
    tool = versions.get(version) if isinstance(versions, dict) else None
    if not isinstance(tool, str) or not Path(tool).is_absolute() or not which(tool):
        raise ValueError(f'Set an absolute executable path for {language} {version} in PIPELARK_TOOLCHAINS')

    if language == 'go':
        flag, expected = 'version', ['go', 'version', f'go{version}']
    else:
        flag, expected = '--version', ['rustc', version]
    result = subprocess.run([tool, flag], env=compiler_env(language), check=True,
                            stdout=subprocess.PIPE, text=True, timeout=10)
    reported = result.stdout.split()[:len(expected)]
    if reported != expected:
        raise ValueError(f"Expected {' '.join(expected)}, got {' '.join(reported)!r} from {tool}")
    return tool


def execute_external(root, path, language, tool, inputs, variables):
    _, subprocess, TemporaryDirectory = external_tools()

    try:
        data = json.dumps({'inputs': inputs, 'variables': variables}, allow_nan=False, separators=(',', ':'))
    except (TypeError, ValueError) as error:
        raise ValueError(f'{path.name} requires JSON inputs and variables') from error

    def run(command):
        return subprocess.run(command, cwd=root, input=(data + '\n').encode(),
                              stdout=subprocess.PIPE, check=True).stdout

    # Keep builds inside the parent's block deadline and inherit its process group.
    if language in ('rust', 'go'):
        with TemporaryDirectory(prefix='pipelark-') as directory:
            binary = Path(directory) / 'block'
            if language == 'rust':
                command = [tool, '--edition=2021', '--crate-name', 'block', path, '-o', binary]
            else:
                command = [tool, 'build', '-o', binary, path]
            subprocess.run(command, cwd=root, env=compiler_env(language), check=True)
            output = run([binary])
    else:
        output = run([tool, path])
    try:
        return json.loads(output.decode('utf-8'), parse_float=finite_float, parse_constant=finite_float)
    except ValueError:
        raise ValueError(f'{path.name} must write one JSON value to stdout. Log to stderr.') from None


def prepare_block(root, block, toolchains, parents, sessions=None, sources=None):
    kind, uuid = block['type'], block['uuid']
    language = block.get('language') or 'python'
    if language not in LANGUAGES:
        raise ValueError(f'Unsupported language for {uuid}: {language}')
    extension, command = LANGUAGES[language]
    folder = 'custom' if kind == 'custom' else kind + 's'
    path = (root / folder / f'{uuid}.{extension}').resolve()
    source = (block.get('configuration') or {}).get('file_source')
    if (not path.is_relative_to(root) or not path.is_file() or not os.access(path, os.R_OK)
            or (source and (source != {'path': f'{folder}/{uuid}.{extension}'}
                            or '/' in uuid or '\\' in uuid))):
        raise ValueError(f'Expected a readable local block file at {folder}/{uuid}.{extension}')
    if language == 'python':
        return prepare_python(path, block, parents, root, sources)
    if language == 'sql':
        return prepare_sql(path, block, sessions)
    if language in ('go', 'rust') and language in toolchains:
        tool = pinned_tool(language, toolchains[language])
    else:
        which, _, _ = external_tools()
        tool = which(command)
        if not tool:
            raise ValueError(f'{uuid} requires {command} on PATH for {language}')
    return partial(execute_external, root, path, language, tool)


def check_python(path, block):
    tree = parse_python(path)
    try:
        compile_python(path, block, tree)
        return None
    except ValueError:
        # The binder stops at the first rejection. Look for all known connectors.
        imports = set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                imports.update(a.name for a in node.names)
            elif isinstance(node, ast.ImportFrom) and not node.level:
                imports.update(f'{node.module}.{a.name}' for a in node.names)
        dependencies = [
            f'{name} (driver {driver})' if driver else name
            for module, (name, driver) in MAGE_SQL_IMPORTS.items()
            if module in imports or f'{module}.{name}' in imports
        ]
        if not dependencies:
            raise
        if dependencies == ['ConfigFileLoader']:
            return ('Mage ConfigFileLoader. Move non-secret settings to run variables and '
                    'map credentials through PIPELARK_SECRET_FILES. Review the client that uses this profile.')
        return (f'Mage {", ".join(dependencies)}. Move queries to Pipelark SQL blocks. '
                'Set configuration.connection to an alias in PIPELARK_CONNECTIONS.')


def check_sources(project):
    """Inspect local files only. Neither imports nor decorators in blocks are evaluated."""
    root = Path(project)
    findings = {}
    for pipeline, blocks in json.load(sys.stdin).items():
        issues = []
        for block in blocks:
            kind, key, language = block['type'], block['uuid'], block['language']
            folder = kind if kind == 'custom' else kind + 's'
            path = root / folder / f'{key}.{LANGUAGES[language][0]}'
            try:
                if '/' in key or '\\' in key or path.resolve() != path or not path.is_file():
                    reason = 'Expected a regular local source file'
                elif language == 'python':
                    reason = check_python(path, block)
                    if not reason:
                        continue
                elif language == 'sql' and not block['connection']:
                    reason = 'Map the SQL connection to a Pipelark alias'
                else:
                    continue
            except (OSError, RuntimeError, UnicodeError):
                reason = 'Source is unreadable or not UTF-8'
            except SyntaxError:
                reason = 'Python syntax error'
            except ValueError:
                reason = 'Review unsupported Mage imports or decorators'
            issues.append({'block': key, 'reason': reason})
        if issues:
            findings[pipeline] = issues
    json.dump(findings, sys.stdout)


def artifact_expiration(rules, provider, prefix, days):
    if provider == 'R2':
        # R2 buckets include a separate rule for abandoned multipart uploads.
        multipart = {'ID', 'Status', 'Filter', 'Prefix', 'AbortIncompleteMultipartUpload'}
        rules = [rule for rule in rules if 'AbortIncompleteMultipartUpload' not in rule
                 or rule.keys() - multipart]
    if len(rules) != 1:
        return False
    rule = rules[0]
    if rule.get('Status') != 'Enabled' or rule.get('Expiration') != {'Days': days}:
        return False
    if provider == 'R2' and 'Filter' not in rule:
        return rule.get('Prefix') == prefix
    return 'Prefix' not in rule and rule.get('Filter') == {'Prefix': prefix}


def pipeline_setting(name, pipeline, expected):
    raw = os.environ.pop(name, None)
    if raw is None:
        return None

    def unique(pairs):
        obj = dict(pairs)
        if len(obj) != len(pairs):
            raise ValueError
        return obj

    try:
        config = json.loads(raw, object_pairs_hook=unique)
        if not isinstance(config, dict) or (pipeline in config and type(config[pipeline]) is not expected):
            raise ValueError
        return config.get(pipeline)
    except (ValueError, RecursionError):
        raise ValueError(f'Check {name} JSON and duplicate keys') from None


def artifact_writer(pipeline, partition, blocks, remaining, *, automatic=False, checkpoint=False):
    def take_secret(name):
        globals().get('_pipelark_secrets', {}).pop(name, None)
        return os.environ.pop(name, None)

    access_key = take_secret('R2_ARTIFACTS_ACCESS_KEY_ID')
    secret_key = take_secret('R2_ARTIFACTS_SECRET_ACCESS_KEY')

    s3 = pipeline_setting('PIPELARK_S3_ARTIFACTS', pipeline, dict)
    r2 = pipeline_setting('PIPELARK_R2_ARTIFACTS', pipeline, dict)
    if s3 is None and r2 is None:
        return None
    if checkpoint:
        raise ValueError('Checkpoints cannot be combined with artifact uploads')
    if s3 is not None and r2 is not None:
        raise ValueError('Select only one artifact store per pipeline')
    import re

    provider, location, spec = ('R2', 'account_id', r2) if r2 is not None else ('S3', 'region', s3)
    try:
        if set(spec) != {'bucket', location, 'days', 'blocks', 'max_bytes'}:
            raise ValueError
        bucket, days, selected = (spec[k] for k in ('bucket', 'days', 'blocks'))
        limit = spec['max_bytes']
        if provider == 'R2':
            if '.' in bucket or not re.fullmatch(r'[0-9a-f]{32}', spec['account_id']):
                raise ValueError
        elif not re.fullmatch(r'[a-z0-9-]+', spec['region']):
            raise ValueError
        if (type(limit) is not int or not 1 <= limit <= 5_000_000_000
                or not re.fullmatch(r'[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]', bucket)
                or type(days) is not int or not 1 <= days <= 365
                or not isinstance(selected, list) or not selected
                or not all(re.fullmatch(r'[\w-]+', key) for key in [pipeline, partition, *selected])):
            raise ValueError
    except (ValueError, TypeError):
        raise ValueError(
            f'Check PIPELARK_{provider}_ARTIFACTS bucket, {location}, days, max_bytes and blocks'
        ) from None
    for key in selected:
        block = blocks.get(key, {})
        eligible = block.get('pipelark_output') == 'parquet' or (automatic and 'pipelark_output' not in block)
        if not remaining[key] or not eligible:
            raise ValueError('Select intermediate producers with pipelark_output: parquet or automatic transfer')

    sdk = dict(ignore_configured_endpoint_urls=True, connect_timeout=5, read_timeout=15,
               retries={'total_max_attempts': 2})
    if provider == 'R2':
        if not access_key or not secret_key:
            raise ValueError('Set R2_ARTIFACTS_ACCESS_KEY_ID and R2_ARTIFACTS_SECRET_ACCESS_KEY')
        options = dict(region_name='auto', endpoint_url=f"https://{spec['account_id']}.r2.cloudflarestorage.com",
                       aws_access_key_id=access_key, aws_secret_access_key=secret_key)
        sdk.update(request_checksum_calculation='when_required', s3={'addressing_style': 'path'})
    else:
        options = dict(region_name=spec['region'])
    try:
        import boto3
        from botocore.config import Config
    except ImportError:
        raise ValueError(f'Install boto3 for {provider} artifacts') from None

    prefix = f'pipelark-artifacts/{days}d/'
    try:
        client = boto3.client('s3', config=Config(**sdk), **options)
        versioned = provider == 'S3' and client.get_bucket_versioning(Bucket=bucket).get('Status')
        rules = client.get_bucket_lifecycle_configuration(Bucket=bucket)['Rules']
        valid = not versioned and artifact_expiration(rules, provider, prefix, days)
    except Exception:
        checks = 'lifecycle' if provider == 'R2' else 'versioning and lifecycle'
        raise ValueError(f'Cannot verify {provider} artifact bucket {checks}') from None
    if not valid:
        requirement = 'an unversioned bucket' if provider == 'S3' else 'an R2 bucket'
        raise ValueError(f'Require {requirement} with {days}-day expiration for {prefix}')

    selected = frozenset(selected)

    def archive(key, file):
        if key not in selected:
            return
        if file.seek(0, os.SEEK_END) > limit:
            raise ValueError(f'{provider} artifact exceeds max_bytes')
        file.seek(0)
        try:
            client.put_object(Bucket=bucket, Key=f'{prefix}{pipeline}/{partition}/{key}.parquet',
                              Body=file, IfNoneMatch='*')
        except Exception:
            raise RuntimeError(
                f'{provider} artifact write unconfirmed. Check the partition before retrying.'
            ) from None
    archive.blocks = selected
    return archive


def record_bytes(rows):
    """Estimate flat records only when Arrow can preserve their Python types."""
    if type(rows) is not list or not rows or type(rows[0]) is not dict or not rows[0]:
        return None
    fields = tuple(rows[0])
    if any(type(name) is not str for name in fields):
        return None
    size = sys.getsizeof(rows)
    kinds = {}
    for row in rows:
        # Arrow infers names from the first row and can coerce mixed numeric types.
        if type(row) is not dict or tuple(row) != fields:
            return None
        size += sys.getsizeof(row)
        for name, cell in row.items():
            if cell is None:
                continue
            kind = type(cell)
            if kind not in (str, bytes, int, float, bool) or kinds.setdefault(name, kind) is not kind:
                return None
            if kind is int and not -(2**63) <= cell < 2**63:
                return None
            size += sys.getsizeof(cell)
    return size


def flat_column(column):
    if column.dtype != 'object':
        return True
    # Arrow can silently combine bytes with text or replace pandas sentinels with None.
    kind = None
    for cell in column:
        if cell is not None:
            kind = kind or type(cell)
            if kind not in (str, bytes) or type(cell) is not kind:
                return False
    return True


def frame_schema(frame):
    return (frame.shape, tuple(frame.columns), tuple(frame.dtypes), type(frame.index),
            frame.index.dtype, frame.index.names, frame.columns.names)


def output_handlers(blocks, archive=None, memory_bytes=None):
    default = 'shared' if memory_bytes is None else 'auto'
    policies = {key: block.get('pipelark_output', default) for key, block in blocks.items()}
    retained = {}
    files = {}
    if 'copy' in policies.values():
        from copy import deepcopy
    if {'parquet', 'auto'}.intersection(policies.values()):
        from tempfile import TemporaryFile
        try:
            import pandas as pd
            import pyarrow.parquet as parquet
            from pyarrow import Table, types
        except ImportError:
            raise ValueError('Parquet outputs require pandas and pyarrow in PIPELARK_PYTHON') from None

    def store(key, value):
        nonlocal memory_bytes
        policy = policies[key]
        if policy not in ('parquet', 'auto'):
            return value
        records = False
        schema = None
        if policy == 'auto':
            records = type(value) is not pd.DataFrame
            size = record_bytes(value) if records else int(value.memory_usage(index=True, deep=True).sum())
            if archive and key in archive.blocks:
                if size is None:
                    raise ValueError(f'{key} requires a DataFrame or flat records for archival')
            elif size is None:
                return value
            elif memory_bytes and size <= memory_bytes:
                retained[key] = size
                memory_bytes -= size
                return value
            if not records:
                if (not value.columns.is_unique or any(type(name) is not str for name in value.columns)
                        or not flat_column(value.index) or any(not flat_column(col) for _, col in value.items())):
                    raise ValueError(f'{key} requires flat Parquet columns and index. Use shared or copy')
                schema = frame_schema(value)
        elif not isinstance(value, pd.DataFrame):
            raise ValueError(f'{key} requires a single pandas DataFrame for Parquet output')
        file = TemporaryFile()
        try:
            table = Table.from_pylist(value) if records else Table.from_pandas(value)
            if any(types.is_nested(field.type) for field in table.schema):
                raise ValueError(f'{key} contains nested Parquet fields. Use copy or flatten the output')
            parquet.write_table(table, file)
            if archive:
                archive(key, file)
            files[key] = records, schema
            return file
        except BaseException:
            with suppress(Exception):
                file.close()
            raise

    def read(key, value):
        if policies[key] == 'copy':
            result = deepcopy(value)
            # pandas deep copies the object array but retains references to its cells.
            pandas = sys.modules.get('pandas')
            if pandas is not None and isinstance(value, pandas.DataFrame):
                memo = {}
                for i, dtype in enumerate(value.dtypes):
                    if dtype == 'object':
                        data = value.iloc[:, i].to_numpy(copy=False)
                        result.isetitem(i, deepcopy(data, memo))
            return result
        # Resumed checkpoints supply explicit Parquet files that store() never saw.
        if key in files or policies[key] == 'parquet':
            records, schema = files.get(key, (False, None))
            value.seek(0)
            table = parquet.ParquetFile(value).read(use_threads=False)
            if records:
                return table.to_pylist()
            frame = table.to_pandas(use_threads=False)
            if schema is not None and frame_schema(frame) != schema:
                raise ValueError(f'{key} changed schema in Parquet. Use shared or copy')
            return frame
        return value

    def release(key, value):
        nonlocal memory_bytes
        if key in retained:
            memory_bytes += retained.pop(key)
        if key in files or policies[key] == 'parquet':
            files.pop(key, None)
            value.close()

    return store, read, release


@contextmanager
def output_cache(release):
    cache = {}
    try:
        yield cache
    finally:
        while cache:
            with suppress(Exception):
                release(*cache.popitem())


def checkpoint_values(value, seen):
    if type(value) in (str, int, float, bool, type(None)):
        return
    if type(value) not in (list, dict) or (type(value) is dict and any(type(k) is not str for k in value)):
        raise ValueError('Checkpoints require plain JSON values with string keys')
    if id(value) in seen:
        raise ValueError('Checkpoints cannot preserve shared or cyclic containers')
    seen.add(id(value))
    items = value.values() if type(value) is dict else value
    for item in items:
        checkpoint_values(item, seen)


def checkpoint_encode(data):
    return json.dumps(data, allow_nan=False, separators=(',', ':')).encode()


def checkpoint_digest(data):
    from hashlib import sha256
    return sha256(checkpoint_encode(data)).hexdigest()


def checkpoint_private(info):
    if info.st_uid != os.geteuid() or info.st_mode & 0o077:
        raise ValueError('Use private checkpoint storage owned by the worker')


def load_checkpoint(path, versions):
    import stat

    info = path.lstat()
    checkpoint_private(info)
    if not stat.S_ISREG(info.st_mode) or info.st_size > CHECKPOINT_LIMIT:
        raise ValueError('Expected a regular checkpoint file of at most 64 MiB')
    state = json.loads(path.read_bytes(), parse_float=finite_float, parse_constant=finite_float)
    if not isinstance(state, dict) or state.get('version') not in versions:
        raise ValueError('Unknown checkpoint format')
    checksum = state.pop('sha256', None)
    if checksum != checkpoint_digest(state):
        raise ValueError('Invalid checkpoint checksum')
    return state


def checkpoint_status(directory, pipeline, batch):
    """Print the recovery position of a batch without its outputs, context or variables."""
    import fcntl

    try:
        if not Path(directory).is_absolute() or any(not name or '/' in name for name in (pipeline, batch)):
            raise ValueError('Expected an absolute checkpoint directory, a pipeline and a batch')
        folder = Path(directory) / f'{pipeline}.{batch}'
        # A starting worker locks the batch before it writes state.json. Do not compete for that lock.
        (folder / 'state.json').lstat()
        fd = os.open(folder, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            checkpoint_private(os.fstat(fd))
            try:
                fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
                active = False
            except BlockingIOError:
                active = True
            state = load_checkpoint(folder / 'state.json', (1, 2))
        finally:
            os.close(fd)
        completed, pending, total = state['completed'], state['pending'], state.get('total')
        if active:
            status = 'active'
        elif pending is not None:
            status = 'review'
        elif total is None:
            status = 'unknown'
        else:
            status = 'complete' if completed == total else 'resumable'
        report = dict(status=status, partition=state['partition'], completed=completed, total=total, pending=pending)
    except OSError as error:
        report = dict(status='error', error=error.strerror or 'Cannot read the checkpoint')
    except (ValueError, KeyError, RecursionError) as error:
        report = dict(status='error', error=str(error) if type(error) is ValueError else 'Invalid checkpoint')
    print(json.dumps(report))
    if report['status'] == 'error':
        sys.exit(2)


@contextmanager
def checkpoint_session(spec, root, pipeline, partition, revision, inputs, blocks, sources, variables, cache,
                       cache_spec=None):
    import fcntl
    from hashlib import file_digest, sha256
    import re
    from shutil import copyfileobj
    import stat
    from tempfile import NamedTemporaryFile

    batch = spec.get('batch')
    resume = spec.get('resume')
    retry = spec.get('retry_after_review')
    if (spec.keys() - {'directory', 'batch', 'resume', 'retry_after_review'}
            or not isinstance(spec.get('directory'), str) or not isinstance(batch, str)
            or not re.fullmatch(r'[\w-]{1,80}', batch) or not re.fullmatch(r'[\w-]+', pipeline)
            or ('resume' in spec and (not isinstance(resume, str) or not resume or resume == partition))
            or ('retry_after_review' in spec
                and (not resume or resume == 'auto' or not isinstance(retry, str) or not retry))):
        raise ValueError('Check PIPELARK_CHECKPOINTS directory, batch, resume and retry_after_review')
    if 'PIPELARK_GIT_BRANCH' in os.environ and not revision:
        raise ValueError('Git checkpoints require a controller that sends the run revision')
    if resume == 'auto' and not revision:
        # Without a revision, nobody has confirmed that imported project files are unchanged.
        raise ValueError('Smart Retry requires Git mode. Review the batch and resume from its partition')

    directory = Path(spec['directory'])
    if not directory.is_absolute() or directory.is_symlink():
        raise ValueError('Use an absolute, non-symlink checkpoint directory')
    directory = directory.resolve(strict=True)
    if directory.is_relative_to(root) or any((p / '.git').exists() for p in (directory, *directory.parents)):
        raise ValueError('Keep checkpoints outside the project and Git checkouts')
    if cache_spec is not None:
        # The block cache prunes old files in <pipeline>.<block>, which can also be a batch folder.
        other = Path(str(cache_spec.get('directory'))).resolve()
        if directory.is_relative_to(other) or other.is_relative_to(directory):
            raise ValueError('Keep the block cache and checkpoints in separate directories')

    metadata = [root / 'metadata.yaml', root / 'pipelines' / pipeline / 'metadata.yaml']
    # Without a block cache the identity is unchanged, so earlier batches can still resume.
    cached = [] if cache_spec is None else [cache_spec.get('blocks')]
    identity = checkpoint_digest([pipeline, batch, os.environ.get('PIPELARK_PROJECT_ID'),
                                  os.environ.get('PIPELARK_ENVIRONMENT'), revision or str(root),
                                  [sha256(path.read_bytes()).hexdigest() for path in metadata],
                                  inputs, [blocks[key] for key, _ in inputs], sources, variables, *cached])
    fixed = {key: value for key, value in variables.items() if key != 'context'}
    original = checkpoint_digest(fixed)
    folder = directory / f'{pipeline}.{batch}'
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    parent = os.open(directory, flags)
    try:
        checkpoint_private(os.fstat(parent))
        if not resume:
            try:
                folder.mkdir(mode=0o700)
            except FileExistsError:
                raise ValueError('Checkpoint batch already exists. Review it before resuming') from None
            os.fsync(parent)
    finally:
        os.close(parent)

    path = folder / 'state.json'
    # Block IDs can contain slashes. Plan positions are safe file names and part of the identity.
    names = {key: f'output-{i}.parquet' for i, (key, _) in enumerate(inputs)
             if blocks[key].get('pipelark_output') == 'parquet'}
    version = 2 if names else 1
    saved = {}

    def describe(file):
        file.seek(0)
        return {'bytes': os.fstat(file.fileno()).st_size, 'sha256': file_digest(file, 'sha256').hexdigest()}

    def open_frame(key, expected):
        from pyarrow.parquet import ParquetFile
        file = open(folder / names[key], 'rb', opener=lambda name, mode: os.open(name, mode | os.O_NOFOLLOW))
        try:
            info = os.fstat(file.fileno())
            checkpoint_private(info)
            if not stat.S_ISREG(info.st_mode) or describe(file) != expected:
                raise ValueError(f'Checkpoint output for {key} is damaged')
            file.seek(0)
            ParquetFile(file)
            return file
        except BaseException:
            file.close()
            raise

    def replace(target, write):
        with NamedTemporaryFile(dir=folder, delete=False) as tmp:
            try:
                write(tmp)
                tmp.flush()
                os.fsync(tmp.fileno())
                os.replace(tmp.name, target)
            finally:
                Path(tmp.name).unlink(missing_ok=True)
        os.fsync(fd)

    def persist(key):
        source = cache[key]
        expected = describe(source)
        source.seek(0)
        replace(folder / names[key], lambda tmp: copyfileobj(source, tmp, 1024 * 1024))
        # Later reads use the verified durable file, so the temporary copy can go.
        cache[key] = open_frame(key, expected)
        saved[key] = expected
        source.close()

    fd = os.open(folder, flags)
    try:
        checkpoint_private(os.fstat(fd))
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        completed, context = 0, variables.get('context', {})
        if resume:
            state = load_checkpoint(path, (version,))
            if resume == 'auto':
                # The exclusive lock keeps this position current. A pending block still fails below.
                resume = state['partition']
            if state['identity'] != identity or state['partition'] != resume:
                raise ValueError('Checkpoint revision, inputs or previous partition changed')
            completed, pending = state['completed'], state['pending']
            if type(completed) is not int or not 0 <= completed < len(inputs):
                raise ValueError('Checkpoint is complete or has an invalid position')
            if pending is not None and pending != inputs[completed][0]:
                raise ValueError('Invalid pending checkpoint block')
            if pending is None and retry is not None:
                raise ValueError('Omit retry_after_review at a clean block boundary')
            if pending != retry:
                raise ValueError(f'Reconcile unconfirmed block {pending!r} before setting retry_after_review')
            needed = {parent for _, parents in inputs[completed:] for parent in parents}
            live = {key for key, _ in inputs[:completed] if key in needed}
            frames = state['frames'] if names else {}
            if (type(state['cache']) is not dict or type(frames) is not dict
                    or state['cache'].keys() != live - names.keys() or frames.keys() != live & names.keys()):
                raise ValueError('Checkpoint does not contain the required upstream outputs')
            cache.update(state['cache'])
            for key, expected in frames.items():
                cache[key] = open_frame(key, expected)
            saved.update(frames)
            context = state['context']
            print(f'Restored {completed} completed blocks from {resume}', file=sys.stderr)

        def save(position, pending):
            final = position == len(inputs)
            values = {key: value for key, value in cache.items() if key not in names}
            state = dict(version=version, identity=identity, partition=partition, completed=position,
                         total=len(inputs), pending=pending, cache=values, context=None if final else context)
            if not final:
                checkpoint_values([fixed, values, context], set())
                if checkpoint_digest(fixed) != original:
                    raise ValueError('Checkpointed blocks must keep variables immutable outside context')
            if names:
                for key in cache.keys() & names.keys() - saved.keys():
                    persist(key)
                state['frames'] = {key: saved[key] for key in cache if key in names}
            state['sha256'] = checkpoint_digest(state)
            data = checkpoint_encode(state)
            if len(data) > CHECKPOINT_LIMIT:
                raise ValueError('Checkpoint exceeds 64 MiB')
            replace(path, lambda tmp: tmp.write(data))
            if pending is None:
                # Delete consumed outputs only after the durable state stops referencing them.
                for key in names.keys() - cache.keys():
                    (folder / names[key]).unlink(missing_ok=True)

        if not resume:
            save(0, None)
        yield completed, context, save
    finally:
        os.close(fd)


def usage_reporter(replies, enabled):
    if enabled != '1' or sys.platform not in ('linux', 'darwin'):
        return lambda phase: None
    try:
        import resource
    except ImportError:
        return lambda phase: None
    scale = 1 if sys.platform == 'darwin' else 1024

    def report(phase):
        try:
            usage = resource.getrusage(resource.RUSAGE_SELF)
        except OSError:
            return
        data = dict(cpu_ms=round((usage.ru_utime + usage.ru_stime) * 1000),
                    peak_rss_bytes=usage.ru_maxrss * scale, phase=phase)
        print('usage ' + json.dumps(data), file=replies, flush=True)

    return report


def block_failure(error, path):
    """Return a fixed label and block line. Messages, class names and paths can hold private data."""
    line, trace = None, error.__traceback__
    while trace:
        if trace.tb_frame.f_code.co_filename == path:
            line = trace.tb_lineno
        trace = trace.tb_next
    if not line:
        return None
    kind = next((kind for base, kind in FAILURE_KINDS if issubclass(type(error), base)), 'other')
    return {'kind': kind, 'line': line}


def main(project, pipeline, partition):
    replies = os.fdopen(os.dup(1), 'w', encoding='utf-8')
    os.dup2(2, 1)
    commands = os.fdopen(os.dup(0), 'r', encoding='utf-8')
    with open(os.devnull) as empty:
        os.dup2(empty.fileno(), 0)
    root = Path(project).resolve()
    overrides, inputs, defaults, blocks, toolchains = json.loads(commands.readline())
    report = usage_reporter(replies, toolchains.pop('__worker_usage', None))
    # Older controllers reject unknown events, so they must request this one.
    locate_failures = toolchains.pop('__block_failure', None) == '1'
    revision = toolchains.pop('__revision', None)
    validate_quality(root)
    spec = pipeline_setting('PIPELARK_CHECKPOINTS', pipeline, dict)
    remaining = Counter(parent for _, parents in inputs for parent in parents)
    memory_bytes = pipeline_setting('PIPELARK_OUTPUT_MEMORY_BYTES', pipeline, int)
    if memory_bytes is not None and not 0 <= memory_bytes <= sys.maxsize:
        raise ValueError('Expected nonnegative byte limits in PIPELARK_OUTPUT_MEMORY_BYTES')
    if spec is not None:
        if 'pipelark_scheduled_minute' in overrides:
            raise ValueError('Checkpoints require manual runs')
        if memory_bytes is not None or any((b.get('language') or 'python') != 'python' for b in blocks.values()):
            raise ValueError('Checkpoints require Python blocks without automatic transfers')
    # Resolve standard library tools before adding project modules to the import path.
    if any(b.get('language') not in (None, '', 'python', 'sql') for b in blocks.values()):
        external_tools()
    archive = artifact_writer(pipeline, partition, blocks, remaining, automatic=memory_bytes is not None,
                              checkpoint=spec is not None)
    store, read, release = output_handlers(blocks, archive, memory_bytes)
    if spec is None:
        os.chdir(root)
        sys.path[:0] = [str(root), str(root.parent)]
    variables = {**(defaults or {}), **json.loads(os.environ.pop('PIPELARK_VARIABLES', '{}')), **overrides}
    if 'pipelark_scheduled_minute' not in overrides:
        variables.pop('pipelark_scheduled_minute', None)
    if '__pipelark_trigger' in variables:
        raise ValueError('Saved triggers require the Mage runtime')
    with sql_sessions() as sessions, output_cache(release) as cache, ExitStack() as stack:
        cache_spec = pipeline_setting('PIPELARK_BLOCK_CACHE', pipeline, dict)
        sources = {} if spec is not None or cache_spec is not None else None
        runners = {key: prepare_block(root, blocks[key], toolchains, parents, sessions, sources)
                   for key, parents in inputs}
        completed, context, save = 0, variables.get('context', {}), None
        if spec is not None:
            completed, context, save = stack.enter_context(checkpoint_session(
                spec, root, pipeline, partition, revision, inputs, blocks, sources, variables, cache,
                cache_spec))
            os.chdir(root)
            sys.path[:0] = [str(root), str(root.parent)]
        if quality_rules(pipeline).keys() - blocks.keys():
            raise ValueError('PIPELARK_QUALITY names unknown blocks')
        run_cached = block_cache(cache_spec, root, pipeline, inputs, blocks, sources)
        print('ready', file=replies, flush=True)
        for position, (key, parents) in enumerate(inputs):
            if json.loads(commands.readline()) != key:
                raise ValueError('Block order changed')
            if position < completed:
                remaining.subtract(parents)
                print('done', file=replies, flush=True)
                continue
            report('before')
            print(1, file=replies, flush=True)
            kwargs = variables
            is_python = (blocks[key].get('language') or 'python') == 'python'
            if is_python:
                kwargs = dict(variables, pipeline_uuid=pipeline, block_uuid=key, repo_path=str(root),
                              execution_partition=partition, configuration=blocks[key].get('configuration') or {},
                              context=context, retry={'attempts': 1})
            try:
                if save:
                    # A lost reply, timeout or failed output save can follow a committed write.
                    save(position, key)
                value = run_cached(key, runners[key], [read(p, cache[p]) for p in parents], kwargs)
                try:
                    check_quality(pipeline, key, value)
                except ValueError as failure:
                    print(failure, file=sys.stderr, flush=True)
                    print('QUALITY_FAILED', file=replies, flush=True)
                    raise
                for parent in parents:
                    remaining[parent] -= 1
                    if not remaining[parent]:
                        release(parent, cache.pop(parent))
                if remaining[key]:
                    cache[key] = store(key, value)
                del value
                if save:
                    save(position + 1, None)
            except BaseException as error:
                if locate_failures and is_python:
                    failure = block_failure(error, str(runners[key].args[1]))
                    if failure:
                        with suppress(OSError):
                            print('failure ' + json.dumps(failure), file=replies, flush=True)
                raise
            finally:
                report('after')
            print('done', file=replies, flush=True)


if __name__ == '__main__':
    if 'sql_sessions' not in globals():
        # Direct script execution under python -I excludes the script directory.
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        try:
            from quality import check_quality, quality_rules, validate_quality
            from block_cache import block_cache
            from sql_blocks import prepare_sql, sql_sessions
        finally:
            sys.path.pop(0)
    main(*sys.argv[1:])
