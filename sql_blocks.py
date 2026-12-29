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
    if not isinstance(spec, dict) or spec.keys() != {'driver', 'env'}:
        raise ValueError('Expected a PIPELARK_CONNECTIONS entry with only driver and env')
    driver, name = spec['driver'], spec['env']
    if driver not in ('sqlite', 'postgresql', 'mysql', 'sqlalchemy'):
        raise ValueError('Unsupported SQL driver in PIPELARK_CONNECTIONS')
    if not isinstance(name, str) or not name.isascii() or not name.isidentifier():
        raise ValueError('Expected an environment variable name for the SQL connection')
    value = os.environ.get(name)
    if not value or not value.strip():
        raise ValueError('Missing SQL connection environment variable')
    return driver, value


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


def _sql_execute(connect, statement, params):
    with _sql_closing(connect()) as connection:
        try:
            with _sql_closing(connection.cursor()) as cursor:
                cursor.execute(statement, params)
                if cursor.description is None:
                    result = {'rowcount': cursor.rowcount}
                else:
                    result = _sql_rows([col[0] for col in cursor.description], cursor)
            connection.commit()
            return result
        except Exception:
            with suppress(Exception):
                connection.rollback()
            raise


def _sql_runner(driver, value, statement):
    if driver == 'sqlite':
        import sqlite3
        if value != ':memory:' and not Path(value).is_absolute():
            raise ValueError('Expected an absolute SQLite path or :memory:')
        connect = partial(sqlite3.connect, value)
    elif driver == 'postgresql':
        import psycopg
        connect = partial(psycopg.connect, value)
    elif driver == 'mysql':
        import pymysql
        try:
            options = json.loads(value)
        except ValueError:
            raise ValueError('Expected MySQL connection options as JSON') from None
        fields = ['host', 'user', 'password', 'database']
        if not isinstance(options, dict) or options.keys() - set(fields) - {'port', 'ssl_ca'}:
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

    return partial(_sql_execute, connect, statement)


def prepare_sql(path, block):
    driver, value = _sql_connection(block)
    statement = path.read_text(encoding='utf-8').strip()
    if '\0' in statement:
        raise ValueError(f'{path.name} contains a NUL byte')
    if not statement:
        raise ValueError('Expected a nonempty SQL block')
    try:
        run = _sql_runner(driver, value, statement)
    except ImportError:
        packages = {'postgresql': 'psycopg', 'mysql': 'PyMySQL', 'sqlite': 'sqlite3'}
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
            raise RuntimeError(
                f'{driver} block failed ({type(error).__name__}). Check connection, SQL and parameters.'
            ) from None

    return execute_sql
