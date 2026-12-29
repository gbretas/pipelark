"""Compare 40 committed SQL blocks in disposable databases on an internal Docker network."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import secrets
import statistics
import subprocess
import sys
import time
import uuid


def docker(*args, data=None, check=True, **variables):
    return subprocess.run(['docker', *args], env=os.environ | variables, input=data, text=True, stdout=subprocess.PIPE,
                          timeout=90, check=check)


def exercise(driver, image, parallel=1):
    pg = driver == 'postgresql'
    network = 'pipelark-' + uuid.uuid4().hex
    password = secrets.token_hex(16)
    opts = (['--tmpfs', '/var/lib/postgresql/data', '-e', 'POSTGRES_PASSWORD',
             'postgres:16-alpine'] if pg else
            ['--tmpfs', '/var/lib/mysql', '-e', 'MYSQL_RANDOM_ROOT_PASSWORD=1',
             '-e', 'MYSQL_USER=demo', '-e', 'MYSQL_PASSWORD',
             '-e', 'MYSQL_DATABASE=demo', 'mysql:8.0'])
    docker('network', 'create', '--internal', network)
    cid = None
    try:
        cid = docker('run', '--pull=never', '--rm', '-d', '--network', network, '--network-alias',
                     'orders.internal', *opts, POSTGRES_PASSWORD=password, MYSQL_PASSWORD=password).stdout.strip()
        for _ in range(90):
            ready = ['pg_isready', '-h', '127.0.0.1', '-U', 'postgres'] if pg else [
                'mysqladmin', '--protocol=tcp', '-h127.0.0.1', 'ping', '--silent']
            if not docker('exec', cid, *ready, check=False).returncode:
                break
            time.sleep(.4)
        else:
            raise TimeoutError('Database startup failed')
        if pg:
            docker('exec', '-i', cid, 'psql', '-U', 'postgres', '-v', 'ON_ERROR_STOP=1',
                   data=f"CREATE USER demo PASSWORD '{password}';\nCREATE DATABASE demo OWNER demo;\n")
        result = docker('run', '--pull=never', '--rm', '-i', '--network', network,
                        '-e', 'DEMO_PASSWORD', '--entrypoint', 'python', image,
                        '-B', '-', '--worker', driver, str(parallel), data=Path(__file__).read_text(), DEMO_PASSWORD=password)
        print(result.stdout, end='', flush=True)
    finally:
        if cid:
            docker('stop', '-t', '4', cid)
        docker('network', 'rm', network)


def worker(driver, parallel):
    pg = driver == 'postgresql'
    host = 'orders.internal'
    password = os.environ.pop('DEMO_PASSWORD')
    if pg:
        import psycopg
        value = f'host={host} user=demo password={password} dbname=demo connect_timeout=5'
        db = psycopg.connect(value, autocommit=True)
    else:
        import pymysql
        options = dict(host=host, user='demo', password=password, database='demo',
                       connect_timeout=5, read_timeout=5, write_timeout=5)
        db = pymysql.connect(**options, autocommit=True)
        value = json.dumps(options)
    root = Path('/tmp/project')
    folder = root / 'pipelines' / 'batch'
    folder.mkdir(parents=True)
    (root / 'metadata.yaml').write_text('project_type: standalone\n')
    (root / 'data_loaders').mkdir()
    blocks = []
    session = 'pg_backend_pid()' if pg else 'CONNECTION_ID()'
    for i in range(40):
        name = f'write_{i}'
        (root / 'data_loaders' / (name + '.sql')).write_text(
            f'INSERT INTO sample VALUES (%(batch)s, {i}, {session})')
        blocks.append(dict(uuid=name, type='data_loader', language='sql',
                           configuration=dict(connection='orders'), upstream_blocks=[]))
    (folder / 'metadata.yaml').write_text(json.dumps(dict(uuid='batch', blocks=blocks)))
    samples = {False: [], True: []}
    with db.cursor() as cursor:
        cursor.execute('SELECT VERSION()')
        print(driver, cursor.fetchone()[0])
        cursor.execute('CREATE TABLE sample (batch INT, item INT, session_id BIGINT, PRIMARY KEY(batch,item))')
        def launch(batch):
            env = dict(os.environ, PIPELARK_VARIABLES=json.dumps(dict(batch=batch)), DEMO_DB=value,
                       PIPELARK_CONNECTIONS=json.dumps(dict(orders=alias)))
            result = subprocess.run(['pipelark', 'run', root, 'batch'], env=env,
                                    capture_output=True, timeout=30)
            if result.returncode:
                raise RuntimeError(result.stderr.decode(errors='replace')[-900:].replace(password, '***'))

        for i in range(7):
            for reuse in list(samples)[::1 if i % 2 == 0 else -1]:
                first = (i * 2 + int(reuse)) * parallel
                batches = range(first, first + parallel)
                alias = dict(driver=driver, env='DEMO_DB', reuse=reuse)
                start = time.perf_counter_ns()
                with ThreadPoolExecutor(max_workers=parallel) as pool:
                    list(pool.map(launch, batches))
                total = round((time.perf_counter_ns() - start) / 1e6, 2)
                seen = set()
                for batch in batches:
                    cursor.execute('SELECT item, session_id FROM sample WHERE batch=%s ORDER BY item', (batch,))
                    rows = cursor.fetchall()
                    ids = {r[1] for r in rows}
                    if [r[0] for r in rows] != list(range(40)) or len(ids) != (1 if reuse else 40):
                        raise RuntimeError('Unexpected rows or session count')
                    if seen.intersection(ids):
                        raise RuntimeError('Session shared across runs')
                    seen.update(ids)
                print(driver, i, len(seen), total)
                if i:
                    samples[reuse].append(total)
    db.close()
    for reuse, times in samples.items():
        print(driver, 'median', parallel if reuse else 40 * parallel, round(statistics.median(times), 2))


if __name__ == '__main__':
    if sys.argv[1] == '--worker':
        worker(sys.argv[2], int(sys.argv[3]))
    else:
        parallel = int(sys.argv[2]) if len(sys.argv) > 2 else 1
        if not 1 <= parallel <= 16:
            raise SystemExit('Choose 1 to 16 parallel runs')
        print('parallel runs', parallel)
        print('driver trial sessions total_ms')
        for driver in ['postgresql', 'mysql']:
            exercise(driver, sys.argv[1], parallel)
