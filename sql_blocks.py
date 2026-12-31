"""Prepare native SQL blocks and manage their run-scoped connections."""

import atexit
from collections import namedtuple
from contextlib import contextmanager, suppress
from functools import lru_cache, partial
import json
import math
import os
from pathlib import Path
import re
import sys
from threading import Lock
from time import monotonic


@lru_cache(maxsize=1)
def _sql_registry(raw):
    try:
        return json.loads(raw)
    except ValueError:
        raise ValueError('Invalid PIPELARK_CONNECTIONS JSON') from None


_ProxiedSQL = namedtuple('_ProxiedSQL', 'settings endpoint')


@lru_cache(maxsize=1)
def _sql_proxies(raw, registry):
    try:
        proxies = json.loads(raw)
    except ValueError:
        raise ValueError('Invalid PIPELARK_SQL_PROXIES JSON') from None
    if not isinstance(proxies, dict):
        raise ValueError('Expected an alias map in PIPELARK_SQL_PROXIES')
    for alias, endpoint in proxies.items():
        spec = _sql_registry(registry).get(alias)
        if not isinstance(spec, dict) or spec.get('driver') not in ('postgresql', 'mysql'):
            raise ValueError('SQL proxies require a PostgreSQL or MySQL alias')
        if not isinstance(endpoint, dict) or endpoint.keys() != {'host', 'port'}:
            raise ValueError('Expected only host and port for each SQL proxy')
        host, port = endpoint['host'], endpoint['port']
        if not isinstance(host, str) or not host or not host.isascii() or any(
            not char.isalnum() and char not in '.-:_' for char in host
        ):
            raise ValueError('Expected a single TCP host for the SQL proxy')
        if type(port) is not int or not 1 <= port <= 65535:
            raise ValueError('Expected an integer SQL proxy port between 1 and 65535')
    return proxies


def _sql_connection(block):
    config = block.get('configuration')
    if not isinstance(config, dict) or config.keys() - {'idempotency'} != {'connection'}:
        raise ValueError('SQL configuration accepts only a connection alias and optional idempotency')
    alias = config['connection']
    if not isinstance(alias, str) or not alias.strip():
        raise ValueError('SQL blocks require a configuration.connection alias')
    raw = os.environ.get('PIPELARK_CONNECTIONS', '{}')
    registry = _sql_registry(raw)
    spec = registry.get(alias) if isinstance(registry, dict) else None
    if not isinstance(spec, dict) or spec.keys() - {'reuse', 'require_existing'} != {'driver', 'env'}:
        raise ValueError('Expected driver, env and optional reuse or require_existing in PIPELARK_CONNECTIONS')
    driver, name = spec['driver'], spec['env']
    if driver not in ('sqlite', 'postgresql', 'mysql', 'sqlalchemy', 'bigquery'):
        raise ValueError('Unsupported SQL driver in PIPELARK_CONNECTIONS')
    if 'reuse' in spec and (driver not in ('postgresql', 'mysql') or type(spec['reuse']) is not bool):
        raise ValueError('Expected a boolean reuse option for PostgreSQL or MySQL only')
    if 'require_existing' in spec and (driver != 'sqlite' or type(spec['require_existing']) is not bool):
        raise ValueError('Expected a boolean require_existing option for SQLite only')
    if not isinstance(name, str) or not name.isascii() or not name.isidentifier():
        raise ValueError('Expected an environment variable name for the SQL connection')
    value = os.environ.get(name)
    if not value or not value.strip():
        raise ValueError('Missing SQL connection environment variable')
    endpoint = _sql_proxies(os.environ.get('PIPELARK_SQL_PROXIES', '{}'), raw).get(alias)
    if endpoint:
        value = _ProxiedSQL(value, endpoint)
    return driver, value, alias if spec.get('reuse') else None, spec.get('require_existing', False)


def _sql_rows(columns, rows):
    if len(set(columns)) != len(columns):
        raise ValueError('Expected unique SQL column names')
    return [dict(zip(columns, row)) for row in rows]


@contextmanager
def _sql_closing(resource):
    try:
        yield resource
    except BaseException:
        # A disconnected driver can also fail cleanup. Keep the original error.
        with suppress(Exception):
            resource.close()
        raise
    else:
        resource.close()


_IdleSQL = namedtuple('_IdleSQL', 'identity opened returned connection')
_SQL_MAX_AGE = 15 * 60
_sql_idle = {}
_sql_lock = Lock()
_sql_pid = os.getpid()


def _sql_close(connection):
    with suppress(Exception):
        connection.close()


def _sql_expired(item, now):
    return now - item.returned >= 60 or now - item.opened >= _SQL_MAX_AGE


def _sql_store(limit, key=None, item=None):
    retired = []
    with _sql_lock:
        now = monotonic()
        for slot, old in list(_sql_idle.items()):
            if slot == key or _sql_expired(old, now):
                retired.append(_sql_idle.pop(slot))
        if item is not None:
            _sql_idle[key] = item
        while len(_sql_idle) > limit:
            retired.append(_sql_idle.pop(next(iter(_sql_idle))))
    for old in retired:
        _sql_close(old.connection)


@atexit.register
def close_sql_pool():
    """Drain idle connections in the owning process."""
    if os.getpid() == _sql_pid:
        _sql_store(0)


def _sql_reset(driver, connection):
    if driver == 'postgresql':
        connection.autocommit = True
        connection.execute('DISCARD ALL').close()
    else:
        # PyMySQL has no public COM_RESET_CONNECTION method. Require an OK packet.
        connection._execute_command(0x1f, b'')
        connection._read_ok_packet()
        connection.set_character_set(connection.charset)
        with _sql_closing(connection.cursor()) as cursor:
            cursor.execute('SET ROLE DEFAULT')
        connection.select_db(connection.db)
        connection.autocommit(False)


def _sql_ping(driver, connection):
    if driver == 'postgresql':
        # Keep autocommit on through the probe so it leaves no open transaction.
        connection.execute('SELECT 1').close()
        connection.autocommit = False
    else:
        connection.ping(reconnect=False)


class _PooledSessions(dict):
    def __init__(self, limit):
        self.limit = limit
        self.scope = (os.getcwd(), os.environ.get('PIPELARK_PROJECT_ID'))
        self.leases = {}

    def acquire(self, alias, driver, value, connect):
        from hashlib import sha256

        pg = []
        if driver == 'postgresql':
            pg = sorted((k, v) for k, v in os.environ.items() if k.startswith('PG'))
        settings = (driver, value, os.environ.get('PIPELARK_CONNECTIONS'), pg)
        identity = sha256(json.dumps(settings).encode()).digest()
        key = (self.scope, alias)
        with _sql_lock:
            old = _sql_idle.pop(key, None)
        if old is not None:
            if old.identity == identity and not _sql_expired(old, monotonic()):
                with suppress(Exception):
                    _sql_ping(driver, old.connection)
                    self.leases[alias] = (driver, identity, old.opened)
                    return old.connection
            _sql_close(old.connection)

        connection = connect()
        try:
            if driver == 'postgresql':
                # DISCARD ALL removes the server's prepared statements.
                connection.prepare_threshold = None
        except BaseException:
            _sql_close(connection)
            raise
        self.leases[alias] = (driver, identity, monotonic())
        return connection

    def release(self, alias, connection):
        try:
            driver, identity, opened = self.leases[alias]
            if monotonic() - opened >= _SQL_MAX_AGE:
                return _sql_close(connection)
            _sql_reset(driver, connection)
        except Exception:
            return _sql_close(connection)
        item = _IdleSQL(identity, opened, monotonic(), connection)
        _sql_store(self.limit, (self.scope, alias), item)


@contextmanager
def sql_sessions():
    size = os.environ.get('PIPELARK_SQL_POOL_SIZE', '0')
    if not size.isascii() or not size.isdigit() or len(size) > 2 or int(size) > 64:
        raise ValueError('Expected PIPELARK_SQL_POOL_SIZE between 0 and 64')
    limit = int(size)
    if os.getpid() != _sql_pid:
        # A forked child must not use or close its parent's sockets.
        limit = 0
    elif limit or _sql_idle:
        _sql_store(limit)
    sessions = _PooledSessions(limit) if limit else {}
    completed = False
    try:
        yield sessions
        completed = True
    finally:
        while sessions:
            alias, connection = sessions.popitem()
            if completed and limit and alias in sessions.leases:
                sessions.release(alias, connection)
            else:
                _sql_close(connection)


_SQL_STAGES = {
    'connect': 'Could not open a session, so this block sent no SQL. Check the address, credentials and TLS.',
    'execute': 'Failed before the worker requested a commit. Check SQL, parameters and time limits.',
    'commit': 'The commit outcome is unknown. Check the database before retrying.',
}


def _sql_stage(error, stage):
    # Keep the driver's exception and note how far the block got.
    with suppress(Exception):
        error.pipelark_sql_stage = stage


def _sql_failure(driver, error):
    # Codes are safe to print. Driver messages can contain SQL, values or hosts.
    code = ''
    if driver == 'postgresql':
        state = getattr(error, 'sqlstate', None)
        if isinstance(state, str) and len(state) == 5 and state.isascii() and state.isalnum():
            code = f' SQLSTATE {state}.'
    elif driver == 'mysql' and type(error).__module__.startswith('pymysql'):
        number = error.args[0] if error.args else None
        if type(number) is int and number > 0:
            code = f' MySQL error {number}.'
    advice = _SQL_STAGES.get(getattr(error, 'pipelark_sql_stage', None),
                             'Check connection, SQL and parameters.')
    return f'{driver} block failed ({type(error).__name__}).{code} {advice}'


class _SQLClaimError(ValueError):
    """Carry fixed text that is safe to print."""


_SQLClaim = namedtuple('_SQLClaim', 'driver id scope fingerprint')


def _sql_idempotency(block, driver, value, statement):
    if 'idempotency' not in block['configuration']:
        return None
    spec = block['configuration']['idempotency']
    if not isinstance(spec, dict) or spec.keys() != {'scope', 'key'}:
        raise ValueError('Expected scope and key in configuration.idempotency')
    scope, names = spec['scope'], spec['key']
    if not isinstance(scope, str) or not scope.strip() or '\0' in scope or len(scope) > 200:
        raise ValueError('Expected a nonblank idempotency scope of at most 200 characters')
    if (not isinstance(names, list) or not names or len(names) > 16
            or any(not isinstance(name, str) or not name for name in names)
            or len(set(names)) != len(names)):
        raise ValueError('Expected 1 to 16 unique run variable names in the idempotency key')
    if block.get('type') != 'data_exporter':
        raise ValueError('SQL idempotency requires a data_exporter block')
    if driver not in ('sqlite', 'postgresql', 'mysql') or value == ':memory:':
        raise ValueError('SQL idempotency requires PostgreSQL, MySQL or a file-backed SQLite alias')
    # Other statements can commit the claim before the write. MySQL DDL does so implicitly.
    if (';' in statement.rstrip(';') or not re.match(
            r'(?:\s|--[^\n]*\n)*(?:INSERT|UPDATE|DELETE|REPLACE|MERGE|WITH)\b', statement, re.IGNORECASE)):
        raise ValueError('SQL idempotency requires one INSERT, UPDATE, DELETE, REPLACE, MERGE or WITH '
                         'statement without other semicolons. Only -- comments can precede it')
    return scope, names


def _sql_claim_for(driver, idempotency, uuid, statement, params, variables):
    from hashlib import sha256

    def digest(data):
        text = json.dumps(data, sort_keys=True, allow_nan=False, default=lambda raw: {'bytes': bytes.hex(raw)})
        return sha256(text.encode()).hexdigest()

    scope, names = idempotency
    values = [variables.get(name) for name in names]
    for name, val in zip(names, values):
        if type(val) not in (str, int) or val == '':
            raise _SQLClaimError(f'Idempotency key {name!r} needs a nonempty string or integer run variable. '
                                 'This block sent no SQL.')
    return _SQLClaim(driver, digest([scope, uuid, names, values]), scope, digest([statement, params]))


def _sql_take_claim(connection, cursor, claim):
    """Insert the claim, or return the result saved by the transaction that committed it."""
    mark = '?' if claim.driver == 'sqlite' else '%s'
    insert = ('INSERT INTO pipelark_idempotency (id, scope, fingerprint, affected) '
              f'VALUES ({mark}, {mark}, {mark}, -1)')
    row = (claim.id, claim.scope, claim.fingerprint)
    if claim.driver == 'mysql':
        # An earlier block on a reused session can leave autocommit on.
        connection.begin()
        try:
            cursor.execute(insert, row)
            return None
        except Exception as error:
            # The affected count depends on client flags that a proxy can change.
            if not error.args or error.args[0] != 1062:
                raise
    else:
        cursor.execute(insert + ' ON CONFLICT (id) DO NOTHING', row)
        if cursor.rowcount == 1:
            return None
    cursor.execute(f'SELECT fingerprint, affected FROM pipelark_idempotency WHERE id = {mark}', (claim.id,))
    saved = cursor.fetchone()
    if saved is None:
        raise _SQLClaimError('The idempotency claim could not be read. This block wrote nothing.')
    if saved[0] != claim.fingerprint:
        raise _SQLClaimError('This idempotency key already committed with different SQL, parameters or inputs. '
                             'This attempt wrote nothing. Check the destination before changing the key.')
    return {'rowcount': saved[1]}


def _sql_write_once(connection, cursor, statement, params, claim):
    result = _sql_take_claim(connection, cursor, claim)
    if result is not None:
        print('SQL write skipped. This idempotency key already committed.', file=sys.stderr, flush=True)
        return result
    cursor.execute(statement, params)
    if cursor.description is not None:
        raise _SQLClaimError('An idempotent SQL block must not return rows. The write was not committed.')
    result = {'rowcount': cursor.rowcount}
    mark = '?' if claim.driver == 'sqlite' else '%s'
    cursor.execute(f'UPDATE pipelark_idempotency SET affected = {mark} WHERE id = {mark}',
                   (result['rowcount'], claim.id))
    return result


def _sql_execute(connect, statement, params, *, sessions=None, alias=None, claim=None):
    reuse = sessions is not None and alias is not None
    connection = sessions.pop(alias, None) if reuse else None
    if connection is None:
        try:
            connection = connect()
        except Exception as error:
            _sql_stage(error, 'connect')
            raise
    stage = 'execute'
    try:
        with _sql_closing(connection.cursor()) as cursor:
            if claim is not None:
                result = _sql_write_once(connection, cursor, statement, params, claim)
            else:
                cursor.execute(statement, params)
                if cursor.description is None:
                    result = {'rowcount': cursor.rowcount}
                else:
                    result = _sql_rows([col[0] for col in cursor.description], cursor)
        stage = 'commit'
        connection.commit()
    except BaseException as error:
        _sql_stage(error, stage)
        with suppress(Exception):
            connection.rollback()
        _sql_close(connection)
        raise
    if reuse:
        sessions[alias] = connection
    else:
        connection.close()
    return result


def _bigquery_runner(value, statement):
    try:
        options = json.loads(value)
    except ValueError:
        raise ValueError('Expected BigQuery connection options as JSON') from None
    fields = {'project', 'location', 'maximum_bytes_billed', 'timeout_seconds', 'parameter_types'}
    if not isinstance(options, dict) or options.keys() - fields:
        raise ValueError('Expected a BigQuery options object with supported fields only')
    for key in ('project', 'location'):
        if key == 'location' and key not in options:
            continue
        field = options.get(key)
        if not isinstance(field, str) or not field.strip() or '\0' in field:
            raise ValueError(f'Expected a nonblank string for BigQuery {key}')
    limit = options.get('maximum_bytes_billed')
    if type(limit) is not int or not 0 < limit < 2**63:
        raise ValueError('Expected a positive INT64 for BigQuery maximum_bytes_billed')
    timeout = options.get('timeout_seconds', 60)
    if type(timeout) is not int or not 0 < timeout * 1000 < 2**63:
        raise ValueError('Expected a positive integer for BigQuery timeout_seconds')
    types = {'BOOL': bool, 'INT64': int, 'FLOAT64': float, 'BYTES': bytes, 'STRING': str,
             'DATE': str, 'DATETIME': str, 'TIMESTAMP': str, 'TIME': str, 'NUMERIC': str}
    declared = options.get('parameter_types', {})
    if not isinstance(declared, dict) or any(
        not name.isascii() or not name.isidentifier()
        or not isinstance(kind, str) or kind not in types
        for name, kind in declared.items()
    ):
        raise ValueError('Expected BigQuery parameter_types to map names to supported scalar types')

    from google.cloud import bigquery

    def run(params):
        parameters = []
        for name, kind in declared.items():
            val = params[name]
            if val is not None and type(val) is not types[kind]:
                raise TypeError('Unexpected BigQuery parameter type')
            parameters.append(bigquery.ScalarQueryParameter(name, kind, val))
        config = bigquery.QueryJobConfig(
            use_legacy_sql=False, query_parameters=parameters,
            maximum_bytes_billed=limit, job_timeout_ms=timeout * 1000,
        )
        client = bigquery.Client(project=options['project'], location=options.get('location'))
        with _sql_closing(client):
            job = client.query(statement, job_config=config, timeout=timeout,
                               retry=None, job_retry=None)
            try:
                rows = job.result(timeout=timeout, retry=None, job_retry=None)
            except TimeoutError:
                with suppress(Exception):
                    job.cancel(retry=None, timeout=timeout)
                raise
            count = job.num_dml_affected_rows
            if count is not None or not rows.schema:
                return {'rowcount': count if count is not None else -1}
            return _sql_rows([field.name for field in rows.schema], rows)

    return run


def _sql_runner(driver, value, statement, sessions=None, alias=None, *, require_existing=False):
    proxy = None
    if isinstance(value, _ProxiedSQL):
        value, proxy = value
    if driver == 'sqlite':
        import sqlite3
        if value != ':memory:' and not Path(value).is_absolute():
            raise ValueError('Expected an absolute SQLite path or :memory:')

        if require_existing and value == ':memory:':
            raise ValueError('require_existing needs an absolute SQLite file path')

        def connect(open_db=sqlite3.connect):
            if require_existing:
                db = open_db(Path(value).as_uri() + '?mode=rw', uri=True)
            else:
                db = open_db(value)
            try:
                if value != ':memory:':
                    # Sync the journal deletion as well as the database pages.
                    db.execute('PRAGMA synchronous=EXTRA').close()
                return db
            except BaseException:
                with suppress(Exception):
                    db.close()
                raise
    elif driver == 'postgresql':
        import psycopg
        if proxy:
            try:
                options = psycopg.conninfo.conninfo_to_dict(value)
            except Exception:
                raise ValueError('Invalid PostgreSQL connection string for SQL proxy') from None
            # libpq can route around host via an address or a service definition.
            if (options.get('hostaddr') or options.get('service')
                    or os.environ.get('PGHOSTADDR') or os.environ.get('PGSERVICE')):
                raise ValueError('PostgreSQL proxies do not accept hostaddr or service settings')
            connect = partial(psycopg.connect, value, **proxy, prepare_threshold=None)
        else:
            connect = partial(psycopg.connect, value)
    elif driver == 'bigquery':
        return _bigquery_runner(value, statement)
    elif driver == 'mysql':
        import pymysql
        try:
            options = json.loads(value)
        except ValueError:
            raise ValueError('Expected MySQL connection options as JSON') from None
        fields = ['host', 'user', 'password', 'database']
        timeouts = {'connect_timeout', 'read_timeout', 'write_timeout'}
        if not isinstance(options, dict) or options.keys() - set(fields) - {'port', 'ssl_ca'} - timeouts:
            raise ValueError('Expected a MySQL options object with supported fields only')
        if 'ssl_ca' in options:
            fields.append('ssl_ca')
            options.update(ssl_verify_cert=True, ssl_verify_identity=True)
        for key in fields:
            field = options.get(key)
            if not isinstance(field, str) or not field.strip() or '\0' in field:
                raise ValueError(f'Expected a nonblank string for MySQL {key}')
        port = options.get('port', 3306)
        if type(port) is not int or not 1 <= port <= 65535:
            raise ValueError('Expected an integer MySQL port between 1 and 65535')
        for key in timeouts & options.keys():
            seconds = options[key]
            if type(seconds) not in (int, float) or not 0 < seconds <= 31_536_000:
                raise ValueError(f'Expected MySQL {key} in seconds above 0 and at most 31536000')
        if proxy:
            options.update(proxy)
        connect = partial(pymysql.connect, **options)
    else:
        from sqlalchemy import create_engine, text
        from sqlalchemy.pool import NullPool
        try:
            engine = create_engine(value, hide_parameters=True, poolclass=NullPool)
            query = text(statement)
        except Exception:
            raise ValueError('Check the SQLAlchemy URL, dialect and driver') from None

        def run(params):
            with engine.begin() as connection:
                result = connection.execute(query, params)
                if not result.returns_rows:
                    return {'rowcount': result.rowcount}
                return _sql_rows(list(result.keys()), result)
        return run

    if not proxy and alias is not None and isinstance(sessions, _PooledSessions):
        connect = partial(sessions.acquire, alias, driver, value, connect)
    return partial(_sql_execute, connect, statement, sessions=sessions, alias=alias)


def prepare_sql(path, block, sessions=None):
    driver, value, alias, require_existing = _sql_connection(block)
    statement = path.read_text(encoding='utf-8').strip()
    if '\0' in statement:
        raise ValueError(f'{path.name} contains a NUL byte')
    if not statement:
        raise ValueError('Expected a nonempty SQL block')
    idempotency = _sql_idempotency(block, driver, value, statement)
    try:
        run = _sql_runner(driver, value, statement, sessions, alias, require_existing=require_existing)
    except ImportError:
        packages = {'postgresql': 'psycopg', 'mysql': 'PyMySQL', 'sqlite': 'sqlite3',
                    'bigquery': 'google-cloud-bigquery>=3.14'}
        raise ValueError(f'Expected {packages.get(driver, driver)} in PIPELARK_PYTHON') from None

    def execute_sql(inputs, variables):
        try:
            params = {key: val for key, val in variables.items()
                      if val is None or isinstance(val, (str, int, float, bytes))}
            for index, val in enumerate(inputs):
                if isinstance(val, (dict, list, tuple)):
                    val = json.dumps(val, ensure_ascii=False, allow_nan=False, separators=(',', ':'))
                params[f'input_{index}'] = val
            if any(isinstance(val, float) and not math.isfinite(val) for val in params.values()):
                raise ValueError('Expected finite SQL parameters')
            if idempotency is None:
                return run(params)
            return run(params, claim=_sql_claim_for(
                driver, idempotency, block['uuid'], statement, params, variables))
        except _SQLClaimError as error:
            raise RuntimeError(f'{driver} block failed. {error}') from None
        except Exception as error:
            if require_existing and getattr(error, 'sqlite_errorname', '') == 'SQLITE_CANTOPEN':
                raise RuntimeError('SQLite requires an existing file. Check the mount and file permissions.') from None
            raise RuntimeError(_sql_failure(driver, error)) from None

    return execute_sql
