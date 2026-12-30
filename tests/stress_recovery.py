"""Exercise PostgreSQL history recovery in a disposable loopback-only network."""
from concurrent.futures import ThreadPoolExecutor, TimeoutError
from pathlib import Path
import json
import shlex
import subprocess
import sys
import time


def docker(*args, data=None, timeout=30, check=True):
    return subprocess.run(['docker', *args], input=data, text=True, capture_output=True,
                          timeout=timeout, check=check)


def exercise(cid, image):
    def admin(sql, database='postgres'):
        return docker('exec', '-i', cid, 'psql', '-XAtq', '-U', 'postgres',
                      '-v', 'ON_ERROR_STOP=1', '-d', database, data=sql).stdout.strip()

    def ready():
        for _ in range(80):
            if not docker('exec', cid, 'pg_isready', '-h', '127.0.0.1', '-U', 'postgres',
                          check=False).returncode:
                return
            time.sleep(.25)
        raise RuntimeError('Postgres did not start')

    def client(command, db='history'):
        service = f'[local]\nhost=127.0.0.1\nuser=writer\ndbname={db}\n'
        return docker('run', '--rm', '--pull=never', '--network', 'container:' + cid,
                      '--entrypoint', 'sh', '-e', 'PIPELARK_PG_SERVICE=local',
                      '-e', 'PIPELARK_PROJECT_ID=demo', '-e', 'PGSERVICEFILE=/tmp/service',
                      image, '-ec', f"printf '%s' '{service}' >/tmp/service\n"
                      'pipelark init /tmp/project\ncd /tmp/project\n' + command)

    ready()
    schema = (Path(__file__).resolve().parents[1] / 'deploy/events.sql').read_text()
    admin('CREATE ROLE writer LOGIN; CREATE DATABASE history; CREATE DATABASE restored;')
    admin(schema + 'GRANT SELECT, INSERT ON pipelark_events TO writer; '
          'GRANT USAGE ON SEQUENCE pipelark_events_id_seq TO writer;', 'history')
    client('pipelark run daily_sales')
    original = json.loads(client('pipelark history').stdout)
    assert [r['state'] for r in original['events']] == ['completed', 'running']
    backup = docker('exec', cid, 'pg_dump', '-U', 'postgres', '-d', 'history').stdout
    print('Initial run and logical backup captured', flush=True)

    admin('REVOKE INSERT ON pipelark_events FROM writer;', 'history')
    failed = client('pipelark run daily_sales')
    assert failed.stderr.count('Cannot record run history') == 2
    assert json.loads(client('pipelark history').stdout) == original
    admin('GRANT INSERT ON pipelark_events TO writer;', 'history')
    print('Lost write access reported, no duplicate events', flush=True)

    docker('pause', cid)
    try:
        start = time.monotonic()
        status = json.loads(client('pipelark status').stdout)
        assert not status['history_available'] and status['last_event'] is None
        print(f'Unavailable server detected in {time.monotonic()-start:.2f}s', flush=True)
    finally:
        docker('unpause', cid)

    # Hold the query after authentication so the connection timeout cannot help.
    docker('exec', '-d', cid, 'psql', '-U', 'postgres', '-d', 'history', '-c',
           'BEGIN; LOCK pipelark_events IN ACCESS EXCLUSIVE MODE; SELECT pg_sleep(20);')
    def wait_for(sql):
        for _ in range(30):
            if admin(sql, 'history') == 't':
                return
            time.sleep(.02)
        raise RuntimeError('Expected lock state was not observed')

    wait_for("SELECT EXISTS (SELECT FROM pg_locks WHERE mode='AccessExclusiveLock' AND granted)")
    with ThreadPoolExecutor(1) as pool:
        pending = pool.submit(client, 'pipelark status')
        wait_for("SELECT EXISTS (SELECT FROM pg_stat_activity WHERE usename='writer' AND wait_event_type='Lock')")
        docker('pause', cid)
        start = time.monotonic()
        try:
            try:
                blocked = pending.result(timeout=9)
            except TimeoutError:
                raise RuntimeError('History read still blocked after nine seconds') from None
            assert not json.loads(blocked.stdout)['history_available']
            print(f'Stalled active query bounded at {time.monotonic()-start:.2f}s', flush=True)
        finally:
            docker('unpause', cid)
    admin("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname='history' "
          "AND usename='postgres' AND query LIKE 'BEGIN; LOCK pipelark_events%'")

    start = time.monotonic()
    admin(backup, 'restored')
    assert json.loads(client('pipelark history', 'restored').stdout) == original
    print(f'Restored exact events and permissions in {time.monotonic()-start:.2f}s', flush=True)
    required = 'export PIPELARK_PG_REQUIRED_PARTITION='
    verified = required + shlex.quote(original['events'][0]['partition']) + '; '
    assert json.loads(client(verified + 'pipelark status', 'restored').stdout)['required_partition_verified']
    client(verified + 'pipelark run daily_sales', 'restored')
    events = json.loads(client('pipelark history', 'restored').stdout)['events']
    assert len(events) == 4 and events[2:] == original['events']
    assert events[0]['partition'] != events[2]['partition']
    newer = required + shlex.quote(events[0]['partition']) + '; '
    stale = json.loads(client(newer + 'pipelark status').stdout)
    assert stale['history_available'] and not stale['required_partition_verified']
    denied = client(newer + 'if pipelark run daily_sales; then exit 1; fi')
    assert 'Required terminal event missing' in denied.stderr
    assert json.loads(client('pipelark history').stdout) == original
    print('Restored database accepted one new partition, source unchanged', flush=True)


if __name__ == '__main__':
    if not __debug__ or len(sys.argv) != 2:
        raise SystemExit('Run python3 tests/stress_recovery.py STUDIO_IMAGE with assertions enabled')
    cid = docker('run', '--rm', '--pull=never', '-d', '--network', 'none',
                 '--tmpfs', '/var/lib/postgresql/data',
                 '-e', 'POSTGRES_HOST_AUTH_METHOD=trust', 'postgres:17-alpine').stdout.strip()
    try:
        exercise(cid, sys.argv[1])
    finally:
        docker('stop', '-t', '5', cid)
