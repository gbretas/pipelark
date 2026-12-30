"""Rounds 136–155. Run python3 -B tests/stress_databases.py /path/to/drivers.

Use local images postgres:16-alpine, mysql:8.0 and pipelark:stress75 (studio).
The read-only driver directory must contain psycopg 3, typing_extensions and
PyMySQL for Python 3.11. No host database settings or project files are used.
"""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
import traceback


def cli(root, command, *args, error=None, **settings):
    result = subprocess.run(['pipelark', command, root, *args], env=os.environ | settings,
                            text=True, capture_output=True, timeout=35)
    logs = result.stdout + result.stderr
    assert os.environ['APP_PASSWORD'] not in logs, 'credential in CLI output'
    if error:
        assert result.returncode != 0 and error in logs, logs[-650:]
    else:
        assert result.returncode == 0, logs[-650:]
    if command in ('status', 'history'):
        return json.loads(result.stdout)
    return logs


def pipeline(root, *steps):
    folder = root / 'pipelines' / 'probe'
    folder.mkdir()
    blocks = []
    for index, source in enumerate(steps):
        key = f'step{index}'
        python = source.startswith('@transformer')
        suffix = 'py' if python else 'sql'
        (root / 'transformers' / f'{key}.{suffix}').write_text(source, encoding='utf-8')
        block = dict(uuid=key, type='transformer', language='python' if python else 'sql',
                     upstream_blocks=[f'step{index-1}'] if index else [])
        if not python:
            block['configuration'] = {'connection': 'db'}
        blocks.append(block)
    (folder / 'metadata.yaml').write_text(json.dumps(dict(uuid='probe', blocks=blocks)))


def check(expression):
    return f'@transformer\ndef check(rows):\n    assert {expression}\n'


def sql(statement, *params):
    if os.environ['DRIVER'] == 'postgresql':
        import psycopg
        connection = psycopg.connect(os.environ['DB'])
    else:
        import pymysql
        connection = pymysql.connect(**json.loads(os.environ['DB']))
    with closing(connection), connection.cursor() as cursor:
        cursor.execute(statement, params)
        rows = list(cursor.fetchall()) if cursor.description else []
        connection.commit()
        return rows


def parallel(root, count):
    with ThreadPoolExecutor(6) as pool:
        return list(pool.map(lambda _: cli(root, 'run', 'probe'), range(count)))


def json_records(root):
    pipeline(root, """@transformer
def load():
    return [dict(n=i, city='東京 🦜') for i in range(20000)]
""", """SELECT count(*) AS n, sum(n) AS total FROM
        jsonb_to_recordset(%(input_0)s::jsonb) AS x(n int, city text)
        WHERE city='東京 🦜'""",
             check("rows == [{'n': 20000, 'total': 199990000}]"))
    cli(root, 'run', 'probe', PIPELARK_VARIABLES='{"input_0":"shadow"}')


def returning_batch(root):
    sql('CREATE TABLE batches (id int PRIMARY KEY)')
    pipeline(root, 'INSERT INTO batches SELECT generate_series(1,25000) RETURNING id',
             check("sorted(row['id'] for row in rows) == list(range(1,25001))"))
    cli(root, 'run', 'probe')
    assert sql('SELECT count(*) FROM batches') == [(25000,)]


def ambiguous_returning(root):
    sql('CREATE TABLE ambiguous (id int)')
    pipeline(root, 'INSERT INTO ambiguous SELECT generate_series(1,2000) RETURNING id, id')
    cli(root, 'run', 'probe', error='postgresql block failed (ValueError)')
    assert sql('SELECT count(*) FROM ambiguous') == [(0,)]


def upsert_race(root):
    sql('CREATE TABLE counters (id int PRIMARY KEY, n int)')
    pipeline(root, """INSERT INTO counters VALUES (1,1)
        ON CONFLICT (id) DO UPDATE SET n=counters.n+1""", check("rows == {'rowcount': 1}"))
    parallel(root, 24)
    assert sql('SELECT n FROM counters') == [(24,)]


def fresh_sessions(root):
    sql('CREATE TABLE sessions (pid int)')
    pipeline(root, *['INSERT INTO sessions VALUES (pg_backend_pid())'] * 32)
    cli(root, 'run', 'probe')
    assert sql('SELECT count(DISTINCT pid) FROM sessions') == [(32,)]


def bytea_transfer(root):
    pipeline(root, '@transformer\ndef load():\n    return bytes(range(256)) * 8192',
             'SELECT %(input_0)s::bytea AS payload',
             check("rows == [{'payload': bytes(range(256)) * 8192}]"))
    cli(root, 'run', 'probe')


def independent_commits(root):
    sql('CREATE TABLE committed (id int PRIMARY KEY)')
    pipeline(root, 'INSERT INTO committed SELECT generate_series(1,1000)',
             'INSERT INTO committed SELECT generate_series(2000,1000,-1)')
    cli(root, 'run', 'probe', error='postgresql block failed (UniqueViolation)')
    assert sql('SELECT count(*), min(id), max(id) FROM committed') == [(1000, 1, 1000)]


def literal_binding(root):
    part = "O'Brien \\ 🦜 100% %(literal)s\n"
    pipeline(root, "SELECT %(s)s AS label, '100%%' AS pct, %(missing)s AS blank",
             check(f"rows == [dict(label={part!r} * 500, pct='100%', blank=None)]"))
    cli(root, 'run', 'probe', PIPELARK_VARIABLES=json.dumps(dict(s=part * 500, missing=None)))


def json_table(root):
    pipeline(root, """@transformer
def load():
    return [[i, None if i % 2 else 'α'] for i in range(10000)]
""", """SELECT count(*) AS n, count(label) AS labels, max(id) AS last_id
        FROM JSON_TABLE(%(input_0)s, '$[*]' COLUMNS(
            id INT PATH '$[0]', label VARCHAR(10) PATH '$[1]')) AS items""",
             check('rows == [dict(n=10000, labels=5000, last_id=9999)]'))
    cli(root, 'run', 'probe')


def changed_rows(root):
    sql('CREATE TABLE flags (id int PRIMARY KEY, flag int)')
    sql("""INSERT INTO flags WITH RECURSIVE ids(n) AS (
        SELECT 1 UNION ALL SELECT n+1 FROM ids WHERE n<1000)
        SELECT n, MOD(n,2) FROM ids""")
    pipeline(root, 'UPDATE flags SET flag=1', check("rows == {'rowcount': 500}"),
             'UPDATE flags SET flag=1', check("rows == {'rowcount': 0}"))
    cli(root, 'run', 'probe')
    assert sql('SELECT count(*) FROM flags WHERE flag=1') == [(1000,)]


def innodb_conflict(root):
    sql('CREATE TABLE invoices (id int PRIMARY KEY) ENGINE=InnoDB')
    sql('INSERT INTO invoices VALUES (0)')
    values = ','.join(f'({i})' for i in range(1, 5001))
    pipeline(root, f'INSERT INTO invoices VALUES {values},(0)')
    cli(root, 'run', 'probe', error='mysql block failed (IntegrityError)')
    assert sql('SELECT id FROM invoices') == [(0,)]


def exact_types(root):
    pipeline(root, """WITH RECURSIVE ids(n) AS (
        SELECT 1 UNION ALL SELECT n+1 FROM ids WHERE n<1000)
        SELECT n, CAST('9999999999999999.123456' AS DECIMAL(22,6)) AS amount,
        DATE '2024-02-29' AS day_value, CAST(18446744073709551615 AS UNSIGNED) AS big
        FROM ids ORDER BY n""", """@transformer
def verify(rows):
    from datetime import date
    from decimal import Decimal
    assert rows == [dict(n=i, amount=Decimal('9999999999999999.123456'),
                         day_value=date(2024,2,29), big=2**64-1) for i in range(1,1001)]
""")
    cli(root, 'run', 'probe')


def limited_stock(root):
    sql('CREATE TABLE stock (qty int)')
    sql('INSERT INTO stock VALUES (8)')
    pipeline(root, 'UPDATE stock SET qty=qty-1 WHERE qty>0',
             """@transformer
def report(result):
    print('reserved=' + str(result['rowcount']))
""")
    logs = parallel(root, 20)
    assert sum('reserved=1' in log for log in logs) == 8
    assert sum('reserved=0' in log for log in logs) == 12
    assert sql('SELECT qty FROM stock') == [(0,)]


def masked_failure(root):
    sql('CREATE TABLE audit_log (id int)')
    marker = 'synthetic_private_detail'
    pipeline(root, "SELECT %(detail)s AS private_value FROM synthetic_private_table",
             'INSERT INTO audit_log VALUES (1)')
    logs = cli(root, 'run', 'probe', error='mysql block failed (ProgrammingError)',
               PIPELARK_VARIABLES=json.dumps({'detail': marker * 1000}))
    assert marker not in logs and 'synthetic_private_table' not in logs
    assert sql('SELECT count(*) FROM audit_log') == [(0,)]


def empty_history(root):
    status = cli(root, 'status')
    assert status['history_backend'] == 'postgresql' and status['history_available']
    assert status['last_event'] is None and cli(root, 'history') == {'events': []}


def failure_trace(root):
    pipeline(root, 'SELECT 1 AS n', 'SELECT 1/0 AS n', 'SELECT 3 AS n')
    cli(root, 'run', 'probe', error='postgresql block failed (DivisionByZero)')
    end, start = cli(root, 'history')['events']
    assert start['state'] == 'running' and start['partition'] == end['partition']
    assert (end['state'], end['completed'], end['attempts'], end['block']) == ('failed', 1, 2, 'step1')
    assert cli(root, 'status')['last_event'] == end


def shared_history(root):
    other = root.parent / 'other'
    cli(other, 'init')
    key = "report ' São Paulo 🦜 \\ daily"
    cli(root, 'run', 'daily_sales', PIPELARK_PROJECT_ID=key)
    events = cli(other, 'history', PIPELARK_PROJECT_ID=key)['events']
    assert [e['state'] for e in events] == ['completed', 'running']
    assert not cli(other, 'history', PIPELARK_PROJECT_ID=key + ' ')['events']
    assert not cli(root, 'history')['events']


def concurrent_window(root):
    pipeline(root, '@transformer\ndef work():\n    return 1')
    parallel(root, 32)
    rows = [event for event, in sql(
        'SELECT event FROM pipelark_events WHERE project=%s ORDER BY id DESC', str(root))]
    assert len(rows) == 64 and len({e['partition'] for e in rows}) == 32
    assert len({(e['partition'], e['state']) for e in rows}) == 64
    assert {e['state'] for e in rows} == {'running', 'completed'}
    assert cli(root, 'history')['events'] == rows[:50]
    assert cli(root, 'history', PIPELARK_HISTORY_LIMIT='64')['events'] == rows
    cli(root, 'run', 'probe', PIPELARK_PROJECT_ID='other')
    cli(root, 'run', 'probe', PIPELARK_PG_HISTORY_MAX_EVENTS='11')
    assert len(cli(root, 'history')['events']) == 11
    assert len(cli(root, 'history', PIPELARK_PROJECT_ID='other')['events']) == 2


def unavailable_service(root):
    bad = dict(PIPELARK_PG_SERVICE='absent', PIPELARK_STATE_DIR=str(root.parent / 'state'))
    status = cli(root, 'status', **bad)
    assert status['history_backend'] == 'postgresql' and not status['history_available']
    logs = cli(root, 'run', 'daily_sales', **bad)
    assert logs.count('Cannot record run history') == 2
    assert not (root.parent / 'state' / 'history').exists()
    assert not cli(root, 'history')['events']


def metadata_only(root):
    pipeline(root, 'SELECT %(marker)s AS label FROM generate_series(1,5000)',
             """@transformer
def consume(rows):
    assert len(rows) == 5000
    print('private_log')
    return 'private_output'
""")
    logs = cli(root, 'run', 'probe', PIPELARK_VARIABLES='{"marker":"private_parameter"}')
    assert 'private_log' in logs
    events = sql('SELECT event FROM pipelark_events WHERE project=%s', str(root))
    fields = {'worker_usage', 'started_ms', 'schedule_delay_ms', 'schedule_elapsed_ms',
              'pipeline', 'partition', 'state', 'revision', 'completed', 'block',
              'attempts', 'timestamp_ms', 'duration_ms', 'scheduled_minute', 'blocks', 'stage_ms'}
    assert len(events) == 2 and all(set(row) == fields for row, in events)
    for event, in events:
        assert event['blocks'] == ['step0', 'step1'] and event['scheduled_minute'] is None
        assert event['schedule_delay_ms'] is None and event['schedule_elapsed_ms'] is None
        assert event['started_ms'] > 0
        if event['state'] == 'running':
            assert event['worker_usage'] is None
        else:
            usage = event['worker_usage']
            assert set(usage) == {'cpu_ms', 'peak_rss_bytes', 'phase'}
            assert usage['phase'] == 'after' and usage['cpu_ms'] > 0 and usage['peak_rss_bytes'] > 0
        assert len(event['stage_ms']) == event['completed']
        assert all(type(ms) is int and ms >= 0 for ms in event['stage_ms'])
    assert 'private_' not in json.dumps(events)


def interrupted_session(root):
    pg = os.environ['DRIVER'] == 'postgresql'
    session = 'pg_backend_pid()' if pg else 'CONNECTION_ID()'
    sql('CREATE TABLE writes (stage INT, session_id BIGINT)')
    cut = """@transformer
def interrupt(rows):
    import json, os
    from contextlib import closing
    if not os.environ.get('CUT_SESSION'):
        return 1
    sid = int(rows[0]['session_id'])
    if os.environ['DRIVER'] == 'postgresql':
        import psycopg
        with psycopg.connect(os.environ['DB']) as db:
            assert db.execute('SELECT pg_terminate_backend(%s, 3000)', (sid,)).fetchone()[0]
    else:
        import pymysql
        with closing(pymysql.connect(**json.loads(os.environ['DB']))) as db:
            db.cursor().execute('KILL CONNECTION %s', (sid,))
    return 1
"""
    pipeline(root, f'INSERT INTO writes VALUES (1, {session})',
             f'SELECT {session} AS session_id', cut, f'INSERT INTO writes VALUES (2, {session})')
    registry = json.loads(os.environ['PIPELARK_CONNECTIONS'])
    registry['db']['reuse'] = True
    settings = dict(PIPELARK_CONNECTIONS=json.dumps(registry))
    cli(root, 'run', 'probe', error=os.environ['DRIVER']+' block failed', CUT_SESSION='1', **settings)
    first = sql('SELECT stage, session_id FROM writes')
    assert len(first) == 1 and first[0][0] == 1
    cli(root, 'run', 'probe', **settings)
    assert sql('SELECT stage, COUNT(*) FROM writes GROUP BY stage ORDER BY stage') == [(1, 2), (2, 1)]
    assert sql('SELECT COUNT(DISTINCT session_id) FROM writes') == [(2,)]


def history_loss(root):
    sql('CREATE TABLE deliveries (amount INT NOT NULL)')
    pipeline(root, 'INSERT INTO deliveries VALUES (1)')
    root.parent.chmod(0o700)
    minute = int(time.time() // 60) - 3
    for phase in ('running', 'completed'):
        schedule = root.parent / phase / 'schedule.json'
        schedule.parent.mkdir(mode=0o700)
        seed = dict(enabled=True, days=list(range(7)), times=[time.strftime('%H:%M', time.gmtime(minute*60))],
                    parameters={}, last=minute, queue=dict(checked_through=minute, pending=[minute]))
        schedule.write_text(json.dumps(dict(probe=seed)))
        schedule.chmod(0o600)
        project = 'reject-' + phase
        env = dict(os.environ, PIPELARK_PG_SERVICE='stress', PIPELARK_PROJECT_ID=project,
                   PIPELARK_SCHEDULE_FILE=str(schedule), TZ='UTC')
        server = subprocess.Popen(['pipelark', 'serve', root], env=env)
        try:
            for _ in range(100):
                assert server.poll() is None
                queue = json.loads(schedule.read_text())['probe']['queue']
                if queue.get('last_accepted') == minute:
                    report = json.loads(subprocess.check_output(
                        ['pipelark', 'studio', 'schedules.get', 'probe'], env=env, timeout=5))
                    if report['queue']['review_minute'] == minute:
                        break
                time.sleep(.05)
            else:
                raise AssertionError('Missing history review hold')
            assert sql('SELECT amount FROM deliveries') == ([] if phase == 'running' else [(1,)])
            events = cli(root, 'history', PIPELARK_PG_SERVICE='stress', PIPELARK_PROJECT_ID=project)['events']
            assert [event['state'] for event in events] == ([] if phase == 'running' else ['running'])
        finally:
            server.terminate()
            server.wait(timeout=5)


def scheduled_replay(root):
    sql('CREATE TABLE slots (slot BIGINT PRIMARY KEY, amount INT NOT NULL)')
    conflict = ('ON CONFLICT (slot) DO NOTHING' if os.environ['DRIVER'] == 'postgresql'
                else 'ON DUPLICATE KEY UPDATE amount = amount')
    pipeline(root, 'INSERT INTO slots VALUES (%(pipelark_scheduled_minute)s, %(amount)s) ' + conflict)
    minute = int(time.time() // 60) - 7
    root.parent.chmod(0o700)
    schedule = root.parent / 'schedule.json'
    env = dict(os.environ, PIPELARK_SCHEDULE_FILE=str(schedule), TZ='UTC',
               PIPELARK_STATE_DIR=str(root.parent / 'state'))
    partitions = set()
    if os.environ['DRIVER'] == 'postgresql':
        env['PIPELARK_PG_SERVICE'] = 'stress'
    for scenario, slot, amount in [('initial', minute, 42), ('queue', minute, 98),
                                   ('no_history', minute, 97), ('total_loss', minute, 99),
                                   ('next', minute+1, 84)]:
        # Retain the minute record after losing history, then lose the entire directory.
        if scenario == 'no_history':
            env.pop('PIPELARK_PG_SERVICE', None)
            env['PIPELARK_STATE_DIR'] = str(root.parent / 'restored-state')
        if scenario == 'total_loss':
            schedule = root.parent / 'restored' / 'schedule.json'
            schedule.parent.mkdir(mode=0o700)
            env['PIPELARK_SCHEDULE_FILE'] = str(schedule)
        seed = dict(enabled=True, days=list(range(7)), times=[time.strftime('%H:%M', time.gmtime(slot*60))],
                    parameters=dict(amount=amount), last=slot, queue=dict(checked_through=slot, pending=[slot]))
        schedule.write_text(json.dumps(dict(probe=seed)))
        schedule.chmod(0o600)
        settings = {k: env[k] for k in ('PIPELARK_STATE_DIR', 'PIPELARK_PG_SERVICE') if k in env}
        server = subprocess.Popen(['pipelark', 'serve', root], env=env)
        try:
            for _ in range(100):
                assert server.poll() is None
                if scenario in ('queue', 'no_history'):
                    if json.loads(schedule.read_text())['probe']['queue'].get('last_uncertain') == slot:
                        break
                events = cli(root, 'history', **settings)['events']
                if events and events[0]['partition'] not in partitions and events[0]['state'] != 'running':
                    break
                time.sleep(.08)
            else:
                raise AssertionError('Missing terminal event after queue restore')
            if scenario in ('queue', 'no_history'):
                report = json.loads(subprocess.check_output(
                    ['pipelark', 'studio', 'schedules.get', 'probe'], env=env, timeout=5))
                assert report['queue']['review_minute'] == slot
                retained = {e['partition'] for e in cli(root, 'history', **settings)['events']}
                assert retained == (partitions if scenario == 'queue' else set())
                assert sql('SELECT * FROM slots') == [(minute, 42)]
                continue
            assert events[0]['state'] == 'completed' and events[0]['scheduled_minute'] == slot
            event = events[0]
            assert event['schedule_delay_ms'] == event['started_ms'] - slot * 60000
            assert event['schedule_elapsed_ms'] == event['schedule_delay_ms'] + event['duration_ms']
            partitions.add(events[0]['partition'])
            assert sql('SELECT * FROM slots ORDER BY slot') == ([(minute, 42)] if slot == minute
                                                                else [(minute, 42), (minute+1, 84)])
        finally:
            server.terminate()
            server.wait(timeout=5)
    assert len(partitions) == 3


def exercise(driver, home):
    user, password = os.environ['APP_USER'], os.environ['APP_PASSWORD']
    os.environ.update(DRIVER=driver, PIPELARK_STATE_DIR=str(home / 'state'),
                      PIPELARK_CONNECTIONS=json.dumps({'db': dict(driver=driver, env='DB')}))
    if driver == 'postgresql':
        os.environ['DB'] = f'host=127.0.0.1 user={user} dbname={user} password={password}'
        service = home / 'pg_service.conf'
        service.write_text(f'[stress]\nhost=127.0.0.1\nuser={user}\ndbname={user}\n'
                           f'[absent]\nhost=127.0.0.1\nuser={user}\ndbname=missing_db\n')
        os.environ.update(PGSERVICEFILE=str(service), PGPASSWORD=password)
        cases = [(136, json_records), (137, returning_batch), (138, ambiguous_returning),
                 (139, upsert_race), (140, fresh_sessions), (141, bytea_transfer),
                 (142, independent_commits), (150, empty_history), (151, failure_trace),
                 (152, shared_history), (153, concurrent_window), (154, unavailable_service),
                 (155, metadata_only), ('history-loss', history_loss)]
    else:
        os.environ['DB'] = json.dumps(dict(host='127.0.0.1', port=3306, user=user,
                                           database=user, password=password))
        cases = [(143, literal_binding), (144, json_table), (145, changed_rows),
                 (146, innodb_conflict), (147, exact_types), (148, limited_stock),
                 (149, masked_failure)]

    cases[:0] = [('replay', scheduled_replay), ('session', interrupted_session)]
    failed = False
    for number, scenario in cases:
        if number == 150:
            os.environ['PIPELARK_PG_SERVICE'] = 'stress'
        root = home / str(number) / 'project'
        root.parent.mkdir()
        start = time.perf_counter()
        try:
            cli(root, 'init')
            scenario(root)
            result = 'PASS'
        except Exception:
            failed = True
            result = 'FAIL'
            print(traceback.format_exc().replace(password, '[hidden]'), flush=True)
        print(f'{number} {driver} {scenario.__name__} {time.perf_counter()-start:.3f}s {result}',
              flush=True)
    return int(failed)


def database(driver, drivers):
    pg = driver == 'postgresql'
    user = 'pl_' + secrets.token_hex(6)
    password = secrets.token_hex(24)
    env = dict(os.environ, APP_USER=user, APP_PASSWORD=password)
    if pg:
        env['POSTGRES_PASSWORD'] = secrets.token_hex(24)
        options = ['--tmpfs', '/var/lib/postgresql/data', '-e', 'POSTGRES_PASSWORD',
                   'postgres:16-alpine']
        ready = ['pg_isready', '-h', '127.0.0.1', '-U', 'postgres']
    else:
        env.update(MYSQL_USER=user, MYSQL_PASSWORD=password, MYSQL_DATABASE=user)
        options = ['--tmpfs', '/var/lib/mysql', '-e', 'MYSQL_RANDOM_ROOT_PASSWORD=1',
                   '-e', 'MYSQL_USER', '-e', 'MYSQL_PASSWORD', '-e', 'MYSQL_DATABASE',
                   'mysql:8.0', '--default-authentication-plugin=mysql_native_password']
        ready = ['mysqladmin', '--protocol=tcp', '-h127.0.0.1', 'ping']

    def docker(*args, **kwargs):
        return subprocess.run(['docker', *args], env=env, text=True, timeout=150, **kwargs)

    run = ['run', '--pull=never', '--rm']
    cid = docker(*run, '--network', 'none', '-d', *options,
                 stdout=subprocess.PIPE, check=True).stdout.strip()
    try:
        for _ in range(90):
            if docker('exec', cid, *ready, capture_output=True).returncode == 0:
                break
            time.sleep(.4)
        else:
            raise RuntimeError(f'{driver} startup failed')
        if pg:
            admin = ['exec', '-i', cid, 'psql', '-Xq', '-U', 'postgres', '-v', 'ON_ERROR_STOP=1']
            docker(*admin, input=f"CREATE USER {user} PASSWORD '{password}';\n"
                   f"CREATE DATABASE {user} OWNER {user};\n", check=True)
            schema = (Path(__file__).resolve().parents[1] / 'deploy/events.sql').read_text()
            docker(*admin, '-d', user, input=schema + f"""
                ALTER TABLE public.pipelark_events ADD CONSTRAINT simulate_history_loss
                    CHECK (project <> 'reject-' || (event->>'state'));
                GRANT SELECT, INSERT, DELETE ON public.pipelark_events TO {user};
                GRANT USAGE ON SEQUENCE public.pipelark_events_id_seq TO {user};
                """, check=True)
        return docker(*run, '-i', '--network', 'container:' + cid,
                      '--mount', f'type=bind,source={drivers},target=/drivers,readonly',
                      '-e', 'APP_USER', '-e', 'APP_PASSWORD', '-e', 'PYTHONPATH=/drivers',
                      '--entrypoint', 'python', os.environ.get('PIPELARK_TEST_IMAGE', 'pipelark:stress75'), '-', driver,
                      input=Path(__file__).read_text()).returncode
    finally:
        docker('stop', '-t', '5', cid, stdout=subprocess.DEVNULL, check=True)


if __name__ == '__main__':
    if not __debug__:
        sys.exit('Enable Python assertions')
    if sys.argv[0] == '-':
        with TemporaryDirectory() as tmp:
            sys.exit(exercise(sys.argv[1], Path(tmp)))
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    drivers = Path(sys.argv[1]).resolve(strict=True)
    if not all((drivers / package).is_dir() for package in ('psycopg', 'pymysql')):
        sys.exit(__doc__)
    with ThreadPoolExecutor(2) as pool:
        results = list(pool.map(lambda name: database(name, drivers), ('postgresql', 'mysql')))
    sys.exit(int(any(results)))
