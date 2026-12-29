"""Interrupt separate services on a private Docker network using only generated state."""
from contextlib import ExitStack
import json
import secrets
import subprocess
import sys
import time


def docker(*args, stdin=None, check=True):
    return subprocess.run(['docker', *args], input=stdin, capture_output=True, text=True,
                          check=check, timeout=20)


def wait(predicate, timeout=15):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if result := predicate():
            return result
        time.sleep(.15)
    raise AssertionError('Timeout waiting for ' + predicate.__name__)


def exercise(studio, executor, loss, cleanup):
    network = 'pipelark-recovery-' + secrets.token_hex(8)
    docker('network', 'create', '--internal', network)
    cleanup.callback(docker, 'network', 'rm', network)
    paths = ['/workspace/project', '/state', '/home/pipelark/.ssh', '/run/worker', '/sink']

    def launch(image, *args, network_name=network, command=()):
        cid = docker('run', '-d', '--rm', '--pull=never', '--network', network_name,
                     *args, image, *command).stdout.strip()
        cleanup.callback(docker, 'stop', '-t', '1', cid, check=False)
        return cid

    anchor = launch(executor, *(arg for path in paths for arg in ('-v', path)),
                    '--entrypoint', 'tail', command=('-f', '/dev/null'), network_name='none')
    mounts = json.loads(docker('inspect', '--format', '{{json .Mounts}}', anchor).stdout)
    volumes = {m['Destination']:m['Name'] for m in mounts if m['Type'] == 'volume'}
    assert set(volumes) == set(paths)

    def mount(i, mode='ro'):
        return volumes[paths[i]] + ':' + paths[i] + ':' + mode

    docker('exec', '-i', anchor, 'sh', '-eu', stdin="""
umask 077
ssh-keygen -qt ed25519 -N '' -f /run/worker/host_key
cd /home/pipelark/.ssh
ssh-keygen -qt ed25519 -N '' -f id_ed25519
printf '[worker]:2222 %s\n' "$(cat /run/worker/host_key.pub)" >known_hosts
printf 'restrict %s\n' "$(cat id_ed25519.pub)" >/run/worker/authorized_keys
chmod 644 /run/worker/authorized_keys
printf 'Host worker\n User pipelark\n Port 2222\n IdentitiesOnly yes\n' >config
chmod 700 /state
chown -R 1000:1000 /state /workspace /sink /home/pipelark/.ssh
""")
    minute = int(time.time() // 60) - 8
    seed = dict(enabled=True, hold_on_failure=True, days=list(range(7)), times=['00:00'],
                parameters={}, last=minute+1, queue=dict(checked_through=minute+1,
                pending=[minute, minute+1]))
    loader = f'''@data_loader
def orders(*, execution_partition, pipelark_scheduled_minute):
    import os, sqlite3, time
    assert 'SSH_CONNECTION' in os.environ
    with sqlite3.connect('/sink/out.db') as db:
        db.execute('CREATE TABLE IF NOT EXISTS deliveries (partition TEXT, slot INTEGER UNIQUE)')
        db.execute('INSERT INTO deliveries VALUES (?, ?) ON CONFLICT(slot) DO NOTHING',
                   (execution_partition, pipelark_scheduled_minute))
        first = db.execute('SELECT COUNT(*) FROM deliveries').fetchone()[0] == 1
    assert pipelark_scheduled_minute == ({minute} if first else {minute+1})
    if first:
        time.sleep(20)
        with sqlite3.connect('/sink/out.db') as db:
            if {loss == 'freeze'}:
                db.execute('INSERT INTO deliveries VALUES (?, ?) ON CONFLICT(slot) DO NOTHING',
                           (execution_partition, pipelark_scheduled_minute))
            else:
                db.execute('INSERT INTO deliveries (partition) VALUES (?)', (execution_partition,))
    elif {loss == 'network'}:
        time.sleep(14)
    return {{'orders':[{{'customer':'A','amount':42}}]}}
'''
    docker('exec', '-i', '-u', '1000', anchor, 'sh', '-eu', stdin=f"""
umask 077
pipelark init /workspace/demo
cp -R /workspace/demo/. /workspace/project/
cat > /workspace/project/data_loaders/orders.py <<'BLOCK'
{loader}
BLOCK
echo '{json.dumps(dict(daily_sales=seed))}' >/state/schedule.json
""")

    def start(role):
        if role == 'executor':
            return launch(executor, '--network-alias', 'worker', '-v', mount(0),
                          '-v', mount(3), '-v', mount(4, 'rw'))
        return launch(studio, '-v', mount(0), '-v', mount(1, 'rw'), '-v', mount(2),
                      '-e', 'PIPELARK_STATE_DIR=/state', '-e', 'PIPELARK_BIND=127.0.0.1:7788',
                      '-e', 'PIPELARK_SCHEDULE_FILE=/state/schedule.json',
                      '-e', 'PIPELARK_ROLE='+role, '-e', 'PIPELARK_DEFAULT_EXECUTOR=pool',
                      '-e', 'PIPELARK_EXECUTORS={"pool":[{"host":"worker","project":"/workspace/project"}]}')

    def rows():
        result = docker('exec', anchor, 'python', '-c', """
import sqlite3
with sqlite3.connect('file:/sink/out.db?mode=ro', uri=True) as db:
    for row in db.execute('SELECT partition FROM deliveries ORDER BY rowid'):
        print(row[0])
""", check=False)
        return result.stdout.splitlines() if not result.returncode else []

    def cli(action, settings=None, reject=False, partition=None):
        data = {'partition': partition} if partition else {'input': settings} if settings else None
        result = docker('exec', '-i', web, 'pipelark', 'studio', action, 'daily_sales',
                        *(['--input'] if data else []), check=False,
                        stdin=json.dumps(data) if data else None)
        if reject:
            assert result.returncode and '409' in result.stderr, result
        else:
            assert not result.returncode, result.stderr
            return json.loads(result.stdout)

    def queue():
        return cli('schedules.get')['queue']

    executor_id = start('executor')
    web = start('web')
    wait(lambda: docker('exec', web, 'python', '-c',
         "import socket; socket.create_connection(('worker',2222),1)", check=False).returncode == 0)
    scheduler = start('scheduler')
    first = wait(rows)
    assert len(first) == 1 and cli('runs.status')['partition'] == first[0]
    began = time.monotonic()
    if loss == 'freeze':
        docker('pause', executor_id)
        cleanup.callback(docker, 'unpause', executor_id, check=False)
    elif loss == 'network':
        docker('network', 'disconnect', network, executor_id)
    else:
        docker('kill', {'web': web, 'executor': executor_id, 'scheduler': scheduler}[loss])
    if loss == 'web':
        web = start('web')
        wait(lambda: docker('exec', web, 'pipelark', 'studio', 'runs.active', check=False).returncode == 0)
        active = cli('runs.status')
        assert active['state'] == 'running' and active['partition'] == first[0]
        assert queue()['review_minute'] is None
        cli('runs.start', reject=True)
        cli('runs.stop', partition=first[0])
    if loss in ('freeze', 'network'):
        cli('runs.start', reject=True)
    wait(lambda: queue()['review_minute'] == minute, timeout=22)
    detection = time.monotonic() - began
    if loss == 'freeze':
        time.sleep(max(0, 22 - detection))
        docker('unpause', executor_id)
    elif loss == 'network':
        time.sleep(max(0, 22 - detection))
        print(f'network: after 22s state={cli("runs.status")["state"]}, deliveries={len(rows())}', flush=True)
        assert rows() == first, 'Disconnected worker committed a second write'
        assert queue()['review_minute'] == minute
        docker('network', 'connect', '--alias', 'worker', network, executor_id)
    state = cli('runs.status')['state']
    assert state == {'web':'cancelled', 'executor':'failed', 'scheduler':'unknown', 'network':'failed', 'freeze':'failed'}[loss], state
    cli('runs.start', reject=True)
    if loss == 'scheduler':
        # Fence any orphaned remote process before reconciling the sink.
        docker('stop', '-t', '1', executor_id)
    if loss in ('executor', 'scheduler'):
        start('executor')
    if loss == 'scheduler':
        start('scheduler')
    time.sleep(5.5)
    assert rows() == first and queue()['pending'] == [minute+1]
    settings = cli('schedules.get')['settings']
    cli('schedules.set', dict(settings, acknowledge_minute=minute+1), reject=True)
    cli('schedules.set', dict(settings, acknowledge_minute=minute))
    wait(lambda: cli('runs.status')['state'] == 'completed', timeout=25)
    final = rows()
    assert len(set(final)) == len(final) == 2 and final[:1] == first
    assert final[1] == cli('runs.status')['partition']
    assert queue()['last_uncertain'] is None and queue()['pending'] == []
    events = json.loads(docker('exec', web, 'pipelark', 'studio', 'runs.history').stdout)['events']
    expected = ['completed', 'running'] + ([] if loss == 'scheduler' else [state]) + ['running']
    assert [event['state'] for event in events] == expected, events
    for i, event in enumerate(events):
        index = 1 if i < 2 else 0
        assert event['scheduled_minute'] == minute + index and event['partition'] == final[index]
    print(f'{loss}: {state}, review visible in {detection:.2f}s, next partition verified in '
          f'{time.monotonic()-began:.2f}s including forced wait, no replay', flush=True)


if __name__ == '__main__':
    if not __debug__ or len(sys.argv) != 3:
        raise SystemExit('Run with STUDIO_IMAGE EXECUTOR_IMAGE and assertions enabled')
    for loss in ('web', 'executor', 'scheduler', 'network', 'freeze'):
        with ExitStack() as cleanup:
            exercise(*sys.argv[1:], loss, cleanup)
