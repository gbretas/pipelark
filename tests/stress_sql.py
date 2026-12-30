"""Run five offline SQL stress rounds with Python 3.11 and no extra packages."""

import json
from pathlib import Path
import sqlite3
import sys
from tempfile import TemporaryDirectory
from time import perf_counter
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import sql_blocks


def prepare(statement, alias='db'):
    source = SimpleNamespace(read_text=lambda encoding: statement)
    return sql_blocks.prepare_sql(source, {'configuration': {'connection': alias}})


def registry(env):
    env['PIPELARK_CONNECTIONS'] = json.dumps({
        f'db{i}': {'driver': 'sqlite', 'env': 'DB'} for i in range(1000)
    })
    runners = [prepare('SELECT 1 AS n', f'db{i}') for i in range(1000)]
    assert runners[-1]([], {}) == [{'n': 1}]
    env['PIPELARK_CONNECTIONS'] = '{"db0":{"driver":"sqlite","env":"OTHER"}}'
    try:
        prepare('SELECT 1', 'db0')
    except ValueError:
        return '1,000 aliases, 1,000 preparations, registry change detected'
    raise AssertionError('stale registry')


def transfer(env):
    read = prepare('''WITH RECURSIVE seq(n) AS (
        SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n < 50000
    ) SELECT n, 'item' AS label FROM seq''')
    rows = read([], {})
    assert len(rows) == 50000 and rows[-1] == {'n': 50000, 'label': 'item'}
    result = prepare('SELECT :input_0 AS payload')([rows], {'input_0': 'ignored'})
    payload = result[0]['payload']
    assert json.loads(payload) == rows
    return f'{len(rows):,} SQLite rows, {len(payload.encode()):,} JSON bytes'


def transactions(env):
    assert prepare('PRAGMA synchronous')([], {}) == [{'synchronous': 3}]
    prepare('CREATE TABLE items (id INTEGER PRIMARY KEY)')([], {})
    write = prepare('INSERT INTO items VALUES (:id)')
    conflict = prepare('INSERT OR FAIL INTO items VALUES (:id), (0)')
    write([], {'id': 0})
    for i in range(1, 101):
        try:
            conflict([], {'id': i})
        except RuntimeError as error:
            assert 'IntegrityError' in str(error) and 'items' not in str(error)
        else:
            raise AssertionError('expected a uniqueness conflict')
        assert write([], {'id': i}) == {'rowcount': 1}
    assert prepare('SELECT COUNT(*) AS n FROM items')([], {}) == [{'n': 101}]
    env['PIPELARK_CONNECTIONS'] = json.dumps({'db': dict(driver='sqlite', env='DB', require_existing=True)})
    original = Path(env['DB'])
    target = original.with_name('vendas #1?mode=rwc & ação.sqlite')
    env['DB'] = str(target)
    guarded = prepare('INSERT INTO items VALUES (:id)')
    try:
        guarded([], {'id': 101})
    except RuntimeError as error:
        assert 'existing file' in str(error) and 'vendas' not in str(error)
    else:
        raise AssertionError('missing database created')
    assert not target.exists()
    original.rename(target)
    assert guarded([], {'id': 101}) == {'rowcount': 1}
    assert prepare('SELECT COUNT(*) AS n FROM items')([], {}) == [{'n': 102}]
    return '100 rollbacks, 100 retries, missing database refused and restored file reused'


def mysql_options(env):
    env['PIPELARK_CONNECTIONS'] = '{"db":{"driver":"mysql","env":"DB"}}'
    options = dict(host='offline.invalid', user='dummy', password='dummy', database='sample')
    invalid = [dict(port=p) for p in (False, True, 0, -1, 65536, 1.5, '3306')]
    invalid += [dict(ssl_ca=v) for v in ('', None, False, ['ca'])]
    invalid += [{key: 42} for key in options]
    connections = []

    def connect(**kwargs):
        connections.append(kwargs)
        return sqlite3.connect(':memory:')

    accepted = 0
    with patch.dict(sys.modules, pymysql=SimpleNamespace(connect=connect)):
        for change in invalid * 100:
            env['DB'] = json.dumps(options | change)
            try:
                prepare('SELECT 1')
            except ValueError:
                continue
            accepted += 1
        valid = dict(options, port=3306, ssl_ca='/dummy/ca.pem')
        env['DB'] = json.dumps(valid)
        run = prepare('SELECT 1 AS n')
        assert not connections
        assert run([], {}) == [{'n': 1}]
        assert connections == [dict(valid, ssl_verify_cert=True, ssl_verify_identity=True)]
    assert not accepted, f'{accepted:,} invalid MySQL configurations accepted'
    return '1,500 invalid MySQL configurations rejected, TLS flags forwarded'


def driver_failures(env):
    env['PIPELARK_CONNECTIONS'] = '{"db":{"driver":"postgresql","env":"DB"}}'
    env['DB'] = 'offline-only'
    events = []

    def fail(statement, params):
        raise ValueError('private driver detail')

    def rollback():
        events.append('rollback')
        raise OSError('private cleanup detail')

    def connect(dsn):
        cursor = SimpleNamespace(execute=fail, close=lambda: events.append('cursor'))
        return SimpleNamespace(cursor=lambda: cursor, rollback=rollback,
                               close=lambda: events.append('connection'))

    masked = 0
    with patch.dict(sys.modules, psycopg=SimpleNamespace(connect=connect)):
        run = prepare('SELECT 1')
        for _ in range(1000):
            try:
                run([], {})
            except RuntimeError as error:
                assert 'private' not in str(error)
                masked += 'ValueError' not in str(error)
            else:
                raise AssertionError('expected a driver error')
    assert events == ['cursor', 'rollback', 'connection'] * 1000
    assert not masked, f'{masked:,} query errors masked by failed rollback'
    return '1,000 query and rollback failures, original error types preserved, all closed'


def main():
    failures = 0
    with TemporaryDirectory() as tmp:
        for number, scenario in enumerate(
            (registry, transfer, transactions, mysql_options, driver_failures), 1
        ):
            env = {'PIPELARK_CONNECTIONS': '{"db":{"driver":"sqlite","env":"DB"}}',
                   'DB': str(Path(tmp) / f'{number}.sqlite')}
            start = perf_counter()
            with patch.object(sql_blocks, 'os', SimpleNamespace(environ=env)):
                try:
                    result = 'PASS ' + scenario(env)
                except Exception as error:
                    failures += 1
                    result = f'FAIL {type(error).__name__} {error}'
            print(f'{number} {scenario.__name__} {perf_counter() - start:.3f}s {result}')
    return int(bool(failures))


if __name__ == '__main__':
    sys.exit(main())
