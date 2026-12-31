"""Offline mixed-block stress rounds 34–41. Run with Python 3.11 -B -S."""

import json
from pathlib import Path
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
from textwrap import dedent
from time import perf_counter
from types import ModuleType
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
SOURCE = '\n'.join((ROOT / name).read_text(encoding='utf-8')
                   for name in ('secret_files.py', 'sql_blocks.py', 'quality.py',
                                'block_cache.py', 'native.py'))
worker = ModuleType('worker')
exec(compile(SOURCE, '<worker>', 'exec'), vars(worker))
ENV = {'PIPELARK_CONNECTIONS': '{"local":{"driver":"sqlite","env":"DB"}}', 'DB': ':memory:'}


def block(root, key, language, source, parents=()):
    folder = root / 'custom'
    folder.mkdir(exist_ok=True)
    path = folder / f'{key}.{worker.LANGUAGES[language][0]}'
    path.write_text(dedent(source), encoding='utf-8')
    spec = dict(type='custom', uuid=key, language=language)
    if language == 'sql':
        spec['configuration'] = {'connection': 'local'}
    return worker.prepare_block(root, spec, {}, parents)


def keyword_checks(root):
    read = block(root, 'rows', 'sql', 'SELECT :n AS n')
    transform = block(root, 'transform', 'python', """
        from mage_ai.data_preparation.decorators import custom as run, test as check
        @run
        def scale(data, *, factor, offset=1):
            assert data is df_1 is rows
            return data[0]['n'] * factor + offset
        @check
        def validate(value, *, n, factor):
            assert value == n * factor + 1
    """, ['rows'])
    for n in range(1000):
        params = dict(n=n, factor=3, data='shadow', value=-1, unused=True)
        assert transform([read([], params)], params) == n * 3 + 1
    return '1,000 SQL inputs and keyword-only checks'


def unicode_json(root):
    load = block(root, 'cities', 'python', """
        @custom
        def load():
            return [{'id': i, 'city': '東京 🦜 São Luís'} for i in range(40000)]
    """)
    query = block(root, 'echo', 'sql', 'SELECT :input_0 AS payload')
    rows = load([], {})
    payload = query([rows], {})[0]['payload']
    assert json.loads(payload) == rows
    assert rows[0]['city'] in payload, f'{len(payload.encode()):,} bytes with escaped Unicode'
    return f'{len(rows):,} rows, {len(payload.encode()):,} UTF-8 bytes'


def binary_limits(root):
    read = block(root, 'binary', 'sql', 'SELECT zeroblob(8388608) AS payload')
    unpack = block(root, 'unpack', 'python', """
        @custom
        def unpack(rows):
            return rows[0]['payload']
    """, ['binary'])
    write = block(root, 'bind', 'sql', 'SELECT length(:input_0) AS size, :input_1 AS n')
    blob = unpack([read([], {})], {})
    for n in [-(2**63), 2**63 - 1] * 8:
        assert write([blob, n], {}) == [{'size': 8388608, 'n': n}]
    return '16 binds of 8 MiB with both signed 64-bit endpoints'


def reuse(root):
    load = block(root, 'fresh', 'python', """
        seen = []
        @custom
        def load(**kwargs):
            seen.append(kwargs['id'])
            assert len(seen) == 1
            return {'id': seen[0]}
    """)
    query = block(root, 'rebind', 'sql', 'SELECT :input_0 AS doc, :label AS label')
    for i in range(2000):
        variables = dict(id=i, input_0='ignored', label=None if i % 2 else str(i))
        row, = query([load([], variables)], variables)
        assert json.loads(row['doc']) == {'id': i} and row['label'] == variables['label']
    return '2,000 prepared Python/SQL calls with alternating NULLs'


def preflight(root):
    (root / 'custom').mkdir()
    blocks = {'first': dict(type='custom', uuid='first', language='python')}
    (root / 'custom/first.py').write_text("@custom\ndef run(): open('ran', 'w').close()\n")
    for i in range(256):
        key = f'query_{i}'
        blocks[key] = dict(type='custom', uuid=key, language='sql',
                           configuration={'connection': 'local'})
        (root / f'custom/{key}.sql').write_text('SELECT 1' if i < 255 else 'SELECT 2\0')
    payload = [{}, [(key, []) for key in blocks], {}, blocks, {}]
    commands = ''.join(json.dumps(item) + '\n' for item in [payload, *blocks])
    proc = subprocess.run([sys.executable, '-I', '-S', '-B', '-c', SOURCE, root, 'demo', 'p'],
                          cwd=root, env=ENV, text=True, capture_output=True, timeout=10,
                          input=commands)
    assert not proc.stdout and not (root / 'ran').exists(), f'{proc.stdout.count("done")} blocks ran'
    assert proc.returncode and 'query_255.sql contains a NUL' in proc.stderr, proc.stderr
    return '256 SQL files, invalid last file stopped all execution'


def cleanup(root):
    events = []

    class BrokenCursor(sqlite3.Cursor):
        def close(self):
            super().close()
            events.append('cursor')
            raise OSError('private cursor detail')

    class Broken(sqlite3.Connection):
        def cursor(self):
            return super().cursor(factory=BrokenCursor)

        def rollback(self):
            events.append('rollback')
            super().rollback()

        def close(self):
            super().close()
            events.append('close')
            raise OSError('private cleanup detail')

    with patch.object(sqlite3, 'connect', Broken):
        query = block(root, 'broken', 'sql', 'SELECT * FROM missing_table')
    masked = 0
    for _ in range(500):
        try:
            query([], {})
        except RuntimeError as error:
            assert 'private' not in str(error) and 'missing_table' not in str(error)
            masked += 'OperationalError' not in str(error)
        else:
            raise AssertionError('missing SQL failure')
    assert events == ['cursor', 'rollback', 'close'] * 500
    assert not masked, f'{masked} masked SQL errors'
    return '500 query errors preserved across cursor and connection failures'


def nonfinite(root):
    load = block(root, 'numbers', 'python', """
        @custom
        def number(**kwargs):
            return float(kwargs['number'])
    """)
    query = block(root, 'numbers_sql', 'sql', 'SELECT :input_0 AS n')
    accepted = 0
    for number in ['nan', 'inf', '-inf'] * 500:
        try:
            query([load([], dict(number=number))], {})
        except RuntimeError as error:
            assert 'ValueError' in str(error)
        else:
            accepted += 1
    assert not accepted, f'{accepted} non-finite SQL inputs accepted'
    return '1,500 non-finite scalar inputs rejected'


def overflow(root):
    rows = block(root, 'source', 'sql', """
        WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n < 10000)
        SELECT n FROM seq
    """)
    emit = block(root, 'overflow', 'shell', """
        IFS= read -r message
        printf '[%s,1e999]' "$message"
    """)
    data = rows([], {})
    assert len(data) == 10000
    try:
        emit([data], {})
    except ValueError as error:
        assert 'JSON' in str(error)
        return 'overflow after 10,000 SQL rows rejected'
    raise AssertionError('infinite JSON result accepted')


if __name__ == '__main__':
    if not __debug__:
        sys.exit('Enable Python assertions')
    failures = 0
    rounds = (keyword_checks, unicode_json, binary_limits, reuse, preflight, cleanup, nonfinite, overflow)
    for number, scenario in enumerate(rounds, 34):
        with (TemporaryDirectory(prefix='pipelark-data-') as tmp,
              patch.dict(worker.os.environ, ENV, clear=True)):
            start = perf_counter()
            try:
                result = 'PASS ' + scenario(Path(tmp).resolve())
            except Exception as error:
                failures += 1
                result = f'FAIL {type(error).__name__} {error}'
            print(f'{number} {scenario.__name__} {perf_counter() - start:.3f}s {result}')
    sys.exit(bool(failures))
