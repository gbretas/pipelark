"""156–175. Only run in a fresh executor container, with no mounts or network."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import time


def exercise():
    remote = Path('/workspace/project')
    local = Path('/tmp/controller')
    ssh = Path('/root/.ssh')
    ssh.mkdir(mode=0o700)
    host = Path('/run/worker/host_key')
    user = ssh / 'id_ed25519'
    for key in [host, user]:
        subprocess.run(['ssh-keygen', '-qt', 'ed25519', '-N', '', '-f', key], check=True)
    shutil.copyfile(user.with_suffix('.pub'), host.parent / 'authorized_keys')
    (ssh / 'known_hosts').write_text('[127.0.0.1]:2222 ' + host.with_suffix('.pub').read_text())
    (ssh / 'config').write_text('Host alpha beta\n HostName 127.0.0.1\n Port 2222\n User pipelark\n')
    subprocess.run(['pipelark', 'init', local], check=True)
    meta = Path('pipelines/daily_sales/metadata.yaml')
    with (local / meta).open('a') as output:
        output.write('pipelark_executor: pool\n')
    shutil.copytree(local, remote)
    target = dict(host='alpha', project=str(remote))
    default = dict(pool=[target, dict(target, host='beta')])

    def run(n, description, config=default, error=None, name='daily_sales'):
        env = dict(os.environ, PIPELARK_EXECUTORS=json.dumps(config))
        result = subprocess.run(['pipelark', 'run', local, name], env=env,
                                text=True, capture_output=True, timeout=12)
        assert (result.returncode == 0 if not error else
                result.returncode != 0 and error in result.stderr), (n, result.stderr[-600:])
        if n in (163, 174, 175):
            event = json.loads(subprocess.check_output(['pipelark', 'history', local]))['events'][0]
            assert event['state'] == ('failed' if error else 'completed'), event
            usage = event['worker_usage']
            assert usage['phase'] == 'after' and usage['cpu_ms'] > 0 and usage['peak_rss_bytes'] > 0
        if n:
            print(n, 'PASS', description, flush=True)

    for n, (config, error) in enumerate([
        ({}, 'Unknown executor pool'), (dict(pool=[]), 'Empty executor pool'),
        (dict(pool=[dict(target, extra=1)]), 'Invalid PIPELARK_EXECUTORS'),
        (dict(pool=[dict(target, host='')]), 'Expected an SSH host alias'),
        (dict(pool=[target, dict(target, host='bad host')]), 'Expected an SSH host alias'),
        (dict(pool=[dict(target, project='relative')]), 'Expected a safe absolute'),
        (dict(pool=[dict(target, project='/tmp/../project')]), 'Expected a safe absolute'),
    ], 156):
        run(n, error, config, error)

    daemon = subprocess.Popen(['/usr/sbin/sshd', '-D', '-f', '/etc/ssh/worker-sshd.conf'])
    try:
        for _ in range(100):
            try:
                socket.create_connection(('127.0.0.1', 2222), timeout=1).close()
                break
            except OSError:
                time.sleep(.03)
        run(163, 'four-block SSH fan-out and join')
        run(164, 'second SSH alias', dict(pool=[default['pool'][1]]))
        for n, path in enumerate(['metadata.yaml', meta, 'data_loaders/orders.py',
                                  'transformers/revenue.py', 'transformers/customers.py',
                                  'transformers/summary.py'], 165):
            file = remote / path
            source = file.read_bytes()
            file.write_bytes(source + b'\n# changed\n')
            run(n, f'reject drift in {path}', error='Remote project differs')
            file.write_bytes(source)
        run(171, 'restored revision')
        with ThreadPoolExecutor(4) as pool:
            list(pool.map(lambda _: run(None, ''), range(16)))
        print('172 PASS 16 SSH executions, four clients')
        folder = Path('pipelines/check')
        for root in (remote, local):
            (root / folder).mkdir()
            (root / folder / 'metadata.yaml').write_text(json.dumps(dict(
                uuid='check', pipelark_executor='pool', variables=dict(label='café'),
                blocks=[dict(uuid='probe', type='data_loader', language='python', upstream_blocks=[])])))
            (root / 'data_loaders/probe.py').write_text(
                '@data_loader\ndef probe(*, label, repo_path, execution_partition):\n'
                '    assert label == "café" and repo_path == "/workspace/project"\n'
                '    assert execution_partition.startswith("pipelark_")\n')
        run(173, 'remote variables and worker context', name='check')
        for root in (remote, local):
            (root / 'data_loaders/probe.py').write_text('@data_loader\ndef probe():\n    raise ValueError("fixture")\n')
        run(174, 'remote exception propagation', name='check', error='fixture')
        run(175, 'clean session after worker exception')
    finally:
        daemon.terminate()
        daemon.wait(timeout=5)


if __name__ == '__main__':
    if not __debug__ or not Path('/.dockerenv').exists() or os.listdir('/sys/class/net') != ['lo']:
        raise SystemExit('Use an isolated Docker executor image with assertions enabled')
    exercise()
