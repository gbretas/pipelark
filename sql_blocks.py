"""Prepare native SQL blocks without opening database connections."""

from contextlib import closing
from functools import partial
import json
import os
from pathlib import Path


def _sql_connection(block):
    config = block.get('configuration')
    if not isinstance(config, dict) or config.keys() != {'connection'}:
        raise ValueError('SQL configuration accepts only a connection alias')
    alias = config['connection']
    if not isinstance(alias, str) or not alias.strip():
        raise ValueError('SQL blocks require a configuration.connection alias')
    try:
        registry = json.loads(os.environ.get('PIPELARK_CONNECTIONS', '{}'))
    except ValueError:
        raise ValueError('Invalid PIPELARK_CONNECTIONS JSON') from None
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


def _sql_execute(connect, statement, params):
    with closing(connect()) as connection:
        try:
            with closing(connection.cursor()) as cursor:
                cursor.execute(statement, params)
                if cursor.description is None:
                    result = {'rowcount': cursor.rowcount}
                else:
                    result = _sql_rows([col[0] for col in cursor.description], cursor)
            connection.commit()
            return result
        except Exception:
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
            required = {'host', 'user', 'password', 'database'}
            if not isinstance(options, dict) or not all(options.get(k) for k in required):
                raise ValueError
            if options.keys() - required - {'port', 'ssl_ca'}:
                raise ValueError
        except ValueError:
            raise ValueError('Expected MySQL connection options as JSON') from None
        if 'ssl_ca' in options:
            options.update(ssl_verify_cert=True, ssl_verify_identity=True)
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
                    val = json.dumps(val, allow_nan=False)
                params[f'input_{index}'] = val
            return run(params)
        except Exception as error:
            raise RuntimeError(
                f'{driver} block failed ({type(error).__name__}). Check connection, SQL and parameters.'
            ) from None

    return execute_sql
