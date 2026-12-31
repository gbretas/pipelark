"""Run the actual Fargate bootstrap commands in a disposable offline executor image."""
import http.client
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time


def exercise(template, git_mode):
    controller = template.split('      Start: |\n', 1)[1].split('\nResources:', 1)[0]
    joined = template.split('          Command:\n            - !Join\n', 1)[1].split('          MountPoints:', 1)[0]
    _, setup, draining, direct = joined.split('- |\n')
    setup, condition = setup.split('- !If\n')
    assert condition.split()[:2] == ['-', 'LongDrain'], condition
    # The Git case keeps the default command. The default case covers DrainSeconds above 8.
    worker = setup + (direct if git_mode else draining)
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
    keys = workspace / 'identities'
    keys.mkdir(mode=0o700)
    os.chown(keys, 1000, 1000)
    alerts = workspace / 'alerts.json'
    alerts.write_text('{"stall_seconds":1}')
    alerts.chmod(0o600)
    os.chown(alerts, 1000, 1000)

    def start(role):
        if role == 'executor':
            p = subprocess.Popen(['sh', '-ec', worker], env=dict(os.environ,
                SSH_HOST_KEY=host_key, SSH_CLIENT_PUBLIC_KEY=client_pub))
        else:
            env = dict(PATH=os.environ['PATH'], HOME='/home/pipelark', TZ='UTC',
                       PIPELARK_ROLE=role, PIPELARK_SSH_HOME=str(keys), PIPELARK_ALERTS_FILE=str(alerts), PIPELARK_STATE_DIR='/workspace/state',
                       PIPELARK_SCHEDULE_FILE='/workspace/state/schedules/schedule.json',
                       SSH_CLIENT_KEY=client_key, SSH_HOST_PUBLIC_KEY=host_pub, WORKER_DNS='127.0.0.1')
            if git_mode:
                env.update(PIPELARK_GIT_BRANCH='dev', PIPELARK_SYNC_SECONDS='10', GIT_ALLOW_PROTOCOL='file',
                           GIT_AUTHOR_NAME='Demo', GIT_AUTHOR_EMAIL='demo@example.invalid',
                           GIT_COMMITTER_NAME='Demo', GIT_COMMITTER_EMAIL='demo@example.invalid')
                if role == 'web':
                    env['PIPELARK_GIT_WRITE'] = '1'
            p = subprocess.Popen(['sh', '-ec', controller], env=env, user=1000, group=1000)
        processes.append(p)
        return p

    def call(path, method='GET', payload=None, expected=200, revision=None):
        c = http.client.HTTPConnection('127.0.0.1', 7788, timeout=3)
        c.request(method, path, json.dumps(payload) if payload is not None else None,
                  {**({'X-Pipelark-Revision': revision} if revision else {}), 'X-Pipelark': 'stop' if '/cancel/' in path else 'run' if method == 'POST' else 'studio', 'Content-Type': 'application/json'})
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

    def git_case():
        project = workspace / 'project'
        other = workspace / 'other'
        origin = workspace / 'origin.git'
        env = dict(PATH=os.environ['PATH'], HOME='/home/pipelark', GIT_ALLOW_PROTOCOL='file',
                   GIT_AUTHOR_NAME='Demo', GIT_AUTHOR_EMAIL='demo@example.invalid',
                   GIT_COMMITTER_NAME='Demo', GIT_COMMITTER_EMAIL='demo@example.invalid')

        def run(*args, cwd=workspace):
            return subprocess.check_output(args, cwd=cwd, env=env, user=1000, group=1000,
                                           text=True, timeout=10).strip()

        run('pipelark', 'init', project)
        loader = project / 'data_loaders/orders.py'
        loader.write_text(loader.read_text().replace('    return', '''    import os, time
    from pathlib import Path
    assert 'SSH_CONNECTION' in os.environ
    Path('/tmp/inflight').touch()
    for _ in range(400):
        if Path('/tmp/release').exists():
            break
        time.sleep(.1)
    else:
        raise TimeoutError('No Git update observed')
    from price_helper import version
    with open('/tmp/delivered', 'a') as sink:
        sink.write(version + "\\n")
    return'''))
        helper = project / 'price_helper.py'
        helper.write_text("version = 'first'\n")
        run('git', 'init', '-b', 'dev', cwd=project)
        run('git', 'add', '.', cwd=project)
        run('git', 'commit', '-m', 'feat: seed project', cwd=project)
        first = run('git', 'rev-parse', 'HEAD', cwd=project)
        run('git', 'clone', '--bare', project, origin)
        run('git', 'remote', 'add', 'origin', origin, cwd=project)
        run('git', 'clone', origin, other)
        start('web')
        status = '/_pipelark/status/daily_sales'
        wait(lambda: call(status)['sync']['revision'] == first)
        schedule = '/api/schedule/daily_sales'
        config = dict(enabled=True, times=[time.strftime('%H:%M', time.gmtime())],
                      days=list(range(7)), parameters={})
        call(schedule, 'PUT', config, 204)
        start('scheduler')
        wait(Path('/tmp/inflight').exists)
        assert call(status)['revision'] == first
        (other / 'price_helper.py').write_text("version = 'second'\n")
        run('git', 'commit', '-am', 'fix: update helper', cwd=other)
        run('git', 'push', 'origin', 'dev', cwd=other)
        second = run('git', 'rev-parse', 'HEAD', cwd=other)
        wait(lambda: call(status)['sync']['revision'] == second)
        assert call(status)['revision'] == first
        Path('/tmp/release').touch()
        wait(lambda: call(status)['state'] == 'completed')
        sink = Path('/tmp/delivered')
        assert sink.read_text().splitlines() == ['first']
        print('Scheduled SSH run kept the first helper across a live fast-forward', flush=True)
        helper.write_text("raise RuntimeError('dirty workspace')\n")
        route = '/_pipelark/run/daily_sales'
        call(route, 'POST', {}, 412, first)
        call(route, 'POST', {}, 202, second)
        wait(lambda: len(call('/api/history')['events']) == 4)
        events = call('/api/history')['events']
        assert [e['revision'] for e in events] == [second, second, first, first]
        assert sink.read_text().splitlines() == ['first', 'second']
        print('New revision ran over SSH, dirty helper ignored and stale run rejected', flush=True)
        helper.write_text((other / 'price_helper.py').read_text())
        block = '/api/block/daily_sales/revenue'
        saved = call(block)
        edit = dict(original=saved['code'], revision=second, code=saved['code'] + '# published\n')
        result = call(block, 'PUT', edit)
        assert result['synced'] and result['published'] == run('git', 'rev-parse', 'dev', cwd=origin)
        print('Studio published from split mode to the disposable origin', flush=True)

        run('git', 'pull', '--ff-only', 'origin', 'dev', cwd=other)
        run('git', 'revert', '--no-edit', second, cwd=other)
        run('git', 'push', 'origin', 'dev', cwd=other)
        reverted = run('git', 'rev-parse', 'HEAD', cwd=other)
        wait(lambda: call(status)['sync']['revision'] == reverted)
        call(route, 'POST', {}, 202, reverted)
        wait(lambda: len(call('/api/history')['events']) == 6)
        event = call('/api/history')['events'][0]
        assert event['revision'] == reverted and event['state'] == 'completed'
        missing = subprocess.run(['pipelark', 'worker', project, 'daily_sales', 'pipelark_1_1', '0'*40],
                                 user=1000, group=1000, stdin=subprocess.DEVNULL, timeout=5)
        assert missing.returncode and sink.read_text().splitlines() == ['first', 'second', 'first']
        print('Revert restored original output and missing revision was rejected', flush=True)

    try:
        executor = start('executor')
        if git_mode:
            return git_case()
        web = start('web')
        wait(lambda: call('/api/inspect')['role'] == 'web')
        key = call('/api/ssh', 'POST', {'name':'demo'})
        assert key['public_key'].startswith('ssh-ed25519 ') and 'PRIVATE' not in str(key)
        call('/api/ssh', 'POST', {'name':'demo'}, 422)
        with open('/run/worker/authorized_keys', 'a') as f:
            print('restrict', key['public_key'], file=f)
        host = dict(name='isolated', key='demo', host='127.0.0.1', port=2222,
                    user='pipelark', project='/workspace/project', host_key=host_pub)
        registered = call('/api/ssh/hosts', 'POST', host)
        assert registered['fingerprint'].startswith('SHA256:')
        assert call('/api/ssh') == dict(enabled=True, keys=[key], hosts=[registered])
        with open('/workspace/project/metadata.yaml', 'a') as f:
            print('\npipelark_executor: isolated', file=f)
        Path('/run/worker/connections.json').write_text('{"local":{"driver":"sqlite","env":"LOCAL_DB"}}')
        Path('/run/worker/secret-files.json').write_text('{"LOCAL_DB":"/tmp/worker-db"}')
        Path('/tmp/worker-db').write_text(':memory:')
        orders = workspace / 'project/data_loaders/orders.py'
        original = orders.read_text()
        orders.write_text(original.replace('    return', '''    import os, time
    assert os.getuid() == 1000 and 'SSH_CONNECTION' in os.environ
    assert kwargs['unit'] == 'EUR'
    assert os.environ['LOCAL_DB'] == ':memory:'
    assert 'local' in os.environ['PIPELARK_CONNECTIONS']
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
        wait(lambda: any(r['stalled'] and r['stage_ms'][0] >= 1000
                         for r in call('/api/runs/active')['runs'] if r['stage_ms']))
        wait(lambda: call('/api/history')['events'][0]['state'] != 'running')
        first = call('/api/history')['events']
        assert [e['state'] for e in first] == ['completed', 'running'], first
        assert first[0]['stage_ms'][0] >= 1900
        assert len(first[0]['stage_ms']) == len(first[0]['blocks'])
        print('Managed SSH key, live stall detection and block timings passed', flush=True)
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
        print('Combined startup, exclusive topology and preserved history passed', flush=True)
        wait(lambda: not call(status)['busy'])
        Path('/tmp/started').unlink()
        call('/_pipelark/run/cancel_probe', 'POST', {}, 202)
        wait(Path('/tmp/started').exists)
        executor.terminate()

        def refused():
            with socket.socket() as probe:
                return probe.connect_ex(('127.0.0.1', 2222)) != 0

        wait(refused)
        assert executor.poll() is None and call(status)['state'] == 'running'
        wait(lambda: call(status)['state'] != 'running')
        assert call(status)['state'] == 'completed' and Path('/tmp/late-parent').exists()
        assert executor.wait(timeout=4) == 0
        print('Stopping executor refused new sessions, finished the active run and exited', flush=True)
    finally:
        for proc in reversed(processes):
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=4)


if __name__ == '__main__':
    if not __debug__ or not Path('/.dockerenv').exists() or os.listdir('/sys/class/net') != ['lo']:
        raise SystemExit('Use a disposable executor container with --network none')
    if os.getpid() == 1 and (child := os.fork()):
        # Reap orphaned sshd sessions, as InitProcessEnabled does in the task.
        while (ended := os.wait())[0] != child:
            pass
        raise SystemExit(os.waitstatus_to_exitcode(ended[1]))
    exercise(sys.argv[1], sys.argv[2:] == ['--git'])
