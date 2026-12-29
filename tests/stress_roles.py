"""Run the actual Fargate bootstrap commands in a disposable offline executor image."""
import http.client
import json
import os
from pathlib import Path
import subprocess
import sys
import time


def exercise(template):
    controller = template.split('      Start: |\n', 1)[1].split('\nResources:', 1)[0]
    worker = template.split('          Command:\n            - |\n', 1)[1].split('          MountPoints:', 1)[0]
    workspace = Path('/workspace')
    workspace.mkdir()
    os.chown(workspace, 1000, 1000)

    def keypair(name):
        key = Path('/tmp') / name
        subprocess.run(['ssh-keygen', '-qt', 'ed25519', '-N', '', '-f', key], check=True)
        return key.read_text().strip(), key.with_suffix('.pub').read_text().strip()

    client_key, client_pub = keypair('client')
    host_key, host_pub = keypair('host')
    processes = []

    def start(role):
        if role == 'executor':
            p = subprocess.Popen(['sh', '-ec', worker], env=dict(os.environ,
                SSH_HOST_KEY=host_key, SSH_CLIENT_PUBLIC_KEY=client_pub))
        else:
            env = dict(PATH=os.environ['PATH'], HOME='/home/pipelark', TZ='UTC',
                       PIPELARK_ROLE=role, PIPELARK_STATE_DIR='/workspace/state',
                       PIPELARK_SCHEDULE_FILE='/workspace/state/schedules/schedule.json',
                       SSH_CLIENT_KEY=client_key, SSH_HOST_PUBLIC_KEY=host_pub, WORKER_DNS='127.0.0.1')
            p = subprocess.Popen(['sh', '-ec', controller], env=env, user=1000, group=1000)
        processes.append(p)
        return p

    def call(path, method='GET', payload=None, expected=200):
        c = http.client.HTTPConnection('127.0.0.1', 7788, timeout=3)
        c.request(method, path, json.dumps(payload) if payload is not None else None,
                  {'X-Pipelark': 'stop' if '/cancel/' in path else 'run' if method == 'POST' else 'studio', 'Content-Type': 'application/json'})
        r = c.getresponse()
        data = r.read()
        c.close()
        assert r.status == expected, (r.status, data)
        return json.loads(data) if expected == 200 else None

    def wait(condition):
        for _ in range(150):
            try:
                if condition():
                    return
            except ConnectionRefusedError:
                pass
            time.sleep(.08)
        raise AssertionError('Timed out waiting for role')

    try:
        start('executor')
        web = start('web')
        wait(lambda: call('/api/inspect')['role'] == 'web')
        orders = workspace / 'project/data_loaders/orders.py'
        original = orders.read_text()
        orders.write_text(original.replace('    return', '''    import os, time
    assert os.getuid() == 1000 and 'SSH_CONNECTION' in os.environ
    assert kwargs['unit'] == 'EUR'
    time.sleep(2)
    return'''))
        route = '/api/schedule/daily_sales'
        run = '/_pipelark/run/daily_sales'
        config = dict(enabled=True, days=list(range(7)), times=[time.strftime('%H:%M', time.gmtime())],
                      parameters={'unit': 'EUR'})
        call(route, 'PUT', config, 204)
        assert not call('/api/history')['events']
        scheduler = start('scheduler')
        wait(lambda: call(route)['queue']['last_accepted'] is not None)
        assert start('scheduler').wait(timeout=4) != 0
        call(run, 'POST', {}, 409)
        print('Separate scheduler, leader exclusion and concurrent run rejection passed', flush=True)
        wait(lambda: call('/api/history')['events'][0]['state'] != 'running')
        first = call('/api/history')['events']
        assert [e['state'] for e in first] == ['completed', 'running'], first
        assert first[0]['scheduled_minute'] == call(route)['queue']['last_accepted']
        current = call(route)['settings']
        call(route, 'PUT', dict(current, enabled=False), 204)
        call(route, 'PUT', current, 409)
        scheduler.terminate()
        scheduler.wait(timeout=3)
        replacement = start('scheduler')
        assert not call(route)['settings']['enabled']
        call(run, 'POST', {}, 202)
        wait(lambda: len(call('/api/history')['events']) == 4)
        events = call('/api/history')['events']
        assert events[0]['scheduled_minute'] is None and events[0]['state'] == 'completed'
        assert events[2:] == first and web.poll() is None
        print('SSH execution, web pause, stale edit rejection and manual execution passed', flush=True)
        # A scheduled SSH block and its subprocess would both write after a false cancellation.
        probe = workspace / 'project/pipelines/cancel_probe'
        probe.mkdir()
        (probe / 'metadata.yaml').write_text(
            'uuid: cancel_probe\nblocks: [{uuid: slow, type: data_loader, language: python}]\n')
        (workspace / 'project/data_loaders/slow.py').write_text('''@data_loader
def slow(**kwargs):
    import subprocess, sys, time
    from pathlib import Path
    subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(3); open("/tmp/late-child","w").close()'])
    Path('/tmp/started').write_text(str(__import__('os').getpid()))
    time.sleep(3)
    Path('/tmp/late-parent').touch()
''')
        status = '/_pipelark/status/cancel_probe'
        stop = '/_pipelark/cancel/cancel_probe/'
        config['times'] = [time.strftime('%H:%M', time.gmtime())]
        call('/api/schedule/cancel_probe', 'PUT', config, 204)
        wait(Path('/tmp/started').exists)
        active = call(status)
        assert active['state'] == 'running' and active['attempts'] == [1], active
        call(stop + 'old_partition', 'POST', {}, 409)
        call(stop + active['partition'], 'POST', {}, 202)
        wait(lambda: call(status)['state'] == 'cancelled')
        assert not Path('/proc', Path('/tmp/started').read_text()).exists()
        call(stop + active['partition'], 'POST', {}, 409)
        time.sleep(3.2)
        assert not Path('/tmp/late-parent').exists() and not Path('/tmp/late-child').exists()
        events = call('/api/history')['events']
        assert events[0]['state'] == 'cancelled' and events[0]['partition'] == active['partition']
        print('Scheduled SSH cancellation confirmed, stale request rejected, no late writes', flush=True)
        web.terminate()
        web.wait(timeout=4)
        assert start('combined').wait(timeout=4) != 0
        replacement.terminate()
        replacement.wait(timeout=4)
        orders.write_text(original)
        start('combined')
        wait(lambda: call('/api/inspect')['role'] == 'combined')
        assert not call(route)['settings']['enabled']
        call(run, 'POST', {}, 202)
        wait(lambda: len(call('/api/history')['events']) == 8)
        after = call('/api/history')['events']
        assert after[0]['state'] == 'completed' and after[2:] == events
        print('Combined startup, exclusive topology and preserved history passed')
    finally:
        for proc in reversed(processes):
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=4)


if __name__ == '__main__':
    if not __debug__ or not Path('/.dockerenv').exists() or os.listdir('/sys/class/net') != ['lo']:
        raise SystemExit('Use a disposable executor container with --network none')
    exercise(sys.argv[1])
