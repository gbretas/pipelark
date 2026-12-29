"""Replay identical PostgreSQL to MySQL pipelines on a private Docker network."""
from contextlib import ExitStack
import os
from pathlib import Path
import secrets
import statistics
import subprocess
import sys
import tempfile
import time


def docker(*args, data=None, check=True, **env):
    return subprocess.run(['docker', *args], input=data, text=True, env=os.environ | env,
                          stdout=subprocess.PIPE, check=check, timeout=300)


def exercise(image):
    network = 'transfer-' + secrets.token_hex(8)
    password = secrets.token_hex(20)
    with ExitStack() as stack:
        docker('network', 'create', '--internal', network)
        stack.callback(docker, 'network', 'rm', network)

        def database(host, *args):
            cid = docker('run', '--rm', '--pull=never', '-d', '--network', network,
                         '--network-alias', host, *args, POSTGRES_PASSWORD=password,
                         MYSQL_PASSWORD=password).stdout.strip()
            stack.callback(docker, 'stop', '-t', '5', cid)
            return cid

        pg = database('source', '--tmpfs', '/var/lib/postgresql/data', '-e',
                      'POSTGRES_PASSWORD', 'postgres:16-alpine')
        targets = [database('sink-' + engine, '--tmpfs', '/var/lib/mysql',
                            '-e', 'MYSQL_RANDOM_ROOT_PASSWORD=1', '-e', 'MYSQL_DATABASE=demo',
                            '-e', 'MYSQL_USER=demo', '-e', 'MYSQL_PASSWORD', 'mysql:8.0')
                   for engine in ('pipelark', 'mage')]
        for _ in range(90):
            if (not docker('exec', pg, 'pg_isready', '-h', '127.0.0.1', check=False).returncode
                    and all(not docker('exec', target, 'mysqladmin', '-h127.0.0.1', 'ping',
                                       '--silent', check=False).returncode for target in targets)):
                break
            time.sleep(.4)
        else:
            raise TimeoutError('Database startup')
        docker('exec', '-i', pg, 'psql', '-U', 'postgres', '-v', 'ON_ERROR_STOP=1',
               data=f"CREATE USER demo PASSWORD '{password}'; CREATE DATABASE demo OWNER demo;")
        result = docker('run', '--rm', '--pull=never', '-i', '--network', network, '-w', '/tmp',
                        '-e', 'DEMO_PASSWORD', '--entrypoint', 'python', image, '-B', '-', '--worker',
                        data=Path(__file__).read_text(), DEMO_PASSWORD=password)
        print(result.stdout, end='')


LOADER = """@data_loader
def load(**kwargs):
    import os, pandas as pd, psycopg, time
    from pathlib import Path
    Path(os.environ['BEGIN']).write_text(str(time.perf_counter_ns()))
    with psycopg.connect(host='source', user='demo', dbname='demo',
                         password=os.environ['DEMO_PASSWORD'], connect_timeout=5) as db:
        rows = db.execute('SELECT id, rev, cents, region FROM orders WHERE batch=%s',
                          (int(os.environ['BATCH']),)).fetchall()
    return pd.DataFrame(rows, columns=['id','rev','cents','region'])
"""
LATEST = """@transformer
def latest(frame, **kwargs):
    return frame.sort_values(['id','rev']).drop_duplicates('id', keep='last')
"""
COUNT = """@transformer
def count_rows(frame, **kwargs):
    return len(frame)
"""
EXPORT = """@data_exporter
def write(frame, count, **kwargs):
    import os, pymysql, time
    from pathlib import Path
    with pymysql.connect(host=os.environ['DEST'], user='demo', database='demo', charset='utf8mb4',
                         password=os.environ['DEMO_PASSWORD'], connect_timeout=5) as db:
        with db.cursor() as cursor:
            cursor.executemany('''INSERT INTO orders VALUES (%s,%s,%s,%s)
                ON DUPLICATE KEY UPDATE cents=IF(VALUES(rev)>rev,VALUES(cents),cents),
                region=IF(VALUES(rev)>rev,VALUES(region),region), rev=GREATEST(rev,VALUES(rev))''',
                list(frame.itertuples(index=False, name=None)))
            cursor.execute('INSERT INTO audit VALUES (%s,%s)', (count,len(frame)))
        db.commit()
    Path(os.environ['END']).write_text(str(time.perf_counter_ns()))
"""


def row(i, rev):
    cents = (i * 13 + rev * 97) % 51000
    return i, rev, -cents if i % 11 == 0 else cents, None if (i+rev) % 7 == 0 else 'São Paulo'


def worker():
    from cli import MAGE, setup
    import psycopg
    import pymysql
    password = os.environ.pop('DEMO_PASSWORD')
    base = [row(i, 2) for i in range(50000)]
    delta = ([row(i, 3) for i in range(5000)] + [row(i, 1) for i in range(10000)]
             + [row(i, 1) for i in range(50000, 55000)])
    expected = [row(i, 3 if i < 5000 else 2 if i < 50000 else 1) for i in range(55000)]
    with psycopg.connect(host='source', user='demo', dbname='demo', password=password) as db:
        print('PostgreSQL', db.execute('SHOW server_version').fetchone()[0])
        db.execute('CREATE TABLE orders(batch int,id int,rev int,cents int,region text)')
        with db.cursor().copy('COPY orders FROM STDIN') as stream:
            for batch, rows in enumerate([base, delta]):
                for record in rows:
                    stream.write_row((batch, *record))
    samples = {}
    engines = [Path('/usr/local/bin/pipelark'), MAGE]
    with ExitStack() as stack:
        cursors = {}
        for engine in engines:
            sink = stack.enter_context(pymysql.connect(
                host='sink-' + engine.name, user='demo', database='demo', password=password,
                charset='utf8mb4', autocommit=True))
            cur = cursors[engine] = stack.enter_context(sink.cursor())
            cur.execute('SELECT VERSION()')
            print(engine.name, 'MySQL', cur.fetchone()[0])
            cur.execute('CREATE TABLE orders(id INT PRIMARY KEY, rev INT, cents INT, region TEXT)')
            cur.execute('CREATE TABLE audit(received INT, distinct_ids INT)')
        print('trial engine phase read_to_close_ms total_ms', flush=True)
        for i in range(7):
            for engine in engines[::1 if i % 2 == 0 else -1]:
                cur = cursors[engine]
                cur.execute('TRUNCATE TABLE orders')
                cur.execute('TRUNCATE TABLE audit')
                audit = []
                for phase, batch, output in [('load', 0, base), ('delta', 1, expected),
                                             ('replay', 1, expected), ('empty', 2, expected)]:
                    with tempfile.TemporaryDirectory() as tmp:
                        times = trial(setup, Path(tmp), engine, batch, password)
                    cur.execute('SELECT * FROM orders ORDER BY id')
                    if list(cur.fetchall()) != output:
                        raise ValueError(f'{engine.name}: wrong rows in {phase}')
                    cur.execute('SELECT * FROM audit ORDER BY received DESC')
                    audit.append([(50000, 50000), (20000, 15000), (0, 0)][batch])
                    if list(cur.fetchall()) != audit:
                        raise ValueError(f'{engine.name}: wrong audit in {phase}')
                    print(i, engine.name, phase, *times, flush=True)
                    if i:
                        samples.setdefault((engine.name, phase), []).append(times)
    for key, pairs in samples.items():
        print('median', *key, *(round(statistics.median(col), 2) for col in zip(*pairs)))


def trial(setup, home, engine, batch, password):
    project = home / 'project'
    setup(project, 0)
    for path, body in [('data_loaders/generate_orders.py', LOADER),
                       ('transformers/total_amount.py', LATEST),
                       ('transformers/even_count.py', COUNT),
                       ('data_exporters/report.py', EXPORT)]:
        (project / path).write_text(body)
    begin, end = home / 'begin', home / 'end'
    env = dict(PATH=os.environ['PATH'], HOME=str(home), LANG='C.UTF-8',
               MAGE_DATA_DIR=str(home / 'mage_data'), PIPELARK_RUNTIME='native',
               PIPELARK_PYTHON=sys.executable, DEMO_PASSWORD=password, BATCH=str(batch),
               BEGIN=str(begin), END=str(end), DEST='sink-' + engine.name, PYTHONNOUSERSITE='1')
    start = time.perf_counter_ns()
    proc = subprocess.run([engine, 'run', project, 'orders'], cwd=home, env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=90)
    total = time.perf_counter_ns() - start
    if proc.returncode or not end.exists():
        raise RuntimeError(proc.stdout.decode(errors='replace').replace(password, '[redacted]')[-1400:])
    return round((int(end.read_text()) - int(begin.read_text())) / 1e6, 2), round(total / 1e6, 2)


if __name__ == '__main__':
    if sys.argv[1] == '--worker':
        worker()
    else:
        exercise(sys.argv[1])
