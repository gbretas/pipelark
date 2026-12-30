"""Prepare native SQL blocks without opening database connections."""

from contextlib import contextmanager, suppress
from functools import lru_cache, partial
import json
import math
import os
from pathlib import Path


@lru_cache(maxsize=1)
def _sql_registry(raw):
    try:
        return json.loads(raw)
    except ValueError:
        raise ValueError('Invalid PIPELARK_CONNECTIONS JSON') from None


def _sql_connection(block):
    config = block.get('configuration')
    if not isinstance(config, dict) or config.keys() != {'connection'}:
        raise ValueError('SQL configuration accepts only a connection alias')
    alias = config['connection']
    if not isinstance(alias, str) or not alias.strip():
        raise ValueError('SQL blocks require a configuration.connection alias')
    registry = _sql_registry(os.environ.get('PIPELARK_CONNECTIONS', '{}'))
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


@contextmanager
def sql_sessions():
    sessions = {}
    try:
        yield sessions
    finally:
        while sessions:
            _, connection = sessions.popitem()
            with suppress(Exception):
                connection.close()


def _sql_execute(connect, statement, params, *, sessions=None, alias=None):
    reuse = sessions is not None and alias is not None
    connection = sessions.pop(alias, None) if reuse else None
    if connection is None:
        connection = connect()
    try:
        with _sql_closing(connection.cursor()) as cursor:
            cursor.execute(statement, params)
            if cursor.description is None:
                result = {'rowcount': cursor.rowcount}
            else:
                result = _sql_rows([col[0] for col in cursor.description], cursor)
        connection.commit()
    except BaseException:
        with suppress(Exception):
            connection.rollback()
        with suppress(Exception):
            connection.close()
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

    return partial(_sql_execute, connect, statement, sessions=sessions, alias=alias)


def prepare_sql(path, block, sessions=None):
    driver, value, alias, require_existing = _sql_connection(block)
    statement = path.read_text(encoding='utf-8').strip()
    if '\0' in statement:
        raise ValueError(f'{path.name} contains a NUL byte')
    if not statement:
        raise ValueError('Expected a nonempty SQL block')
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
            return run(params)
        except Exception as error:
            if require_existing and getattr(error, 'sqlite_errorname', '') == 'SQLITE_CANTOPEN':
                raise RuntimeError('SQLite requires an existing file. Check the mount and file permissions.') from None
            raise RuntimeError(
                f'{driver} block failed ({type(error).__name__}). Check connection, SQL and parameters.'
            ) from None

    return execute_sql
