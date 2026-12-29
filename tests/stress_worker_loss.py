"""Exercise the remote worker protocol directly with a disposable local sink."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

binary = Path(os.environ['PIPELARK_BIN']).resolve()


def exercise(mode):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        marker = root / 'deliveries'
        block = dict(uuid='probe', type='data_loader', language='python', upstream_blocks=[])
        folder = root / 'pipelines/probe'
        folder.mkdir(parents=True)
        (root / 'metadata.yaml').write_text('project_type: standalone\n')
        (folder / 'metadata.yaml').write_text(json.dumps(dict(uuid='probe', blocks=[block])))
        (root / 'data_loaders').mkdir()
        (root / 'data_loaders/probe.py').write_text("""
@data_loader
def probe():
    import time
    with open('deliveries', 'a') as out:
        print('first', file=out, flush=True)
        time.sleep(1)
        print('late', file=out, flush=True)
""")
        env = dict(HOME=tmp, PATH=os.environ['PATH'], PIPELARK_PYTHON=sys.executable)
        with subprocess.Popen([binary, 'worker', root, 'probe', 'pipelark_1_1'],
                              env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True) as worker:
            try:
                assert worker.stdout.readline().strip()
                payload = [{}, [['probe', []]], {}, {'probe': block}, {}]
                for command, expected in [(json.dumps(payload), 'ready'), ('!watch', 'watching'),
                                          ('"probe"', '1')]:
                    print(command, file=worker.stdin, flush=True)
                    assert worker.stdout.readline().strip() == expected
                for _ in range(200):
                    if marker.exists() and marker.stat().st_size:
                        break
                    time.sleep(.005)
                assert marker.read_text() == 'first\n'
                if mode == 'kill':
                    worker.kill()
                elif mode == 'disconnect':
                    worker.stdin.close()
                elif mode == 'stop':
                    print('!stop', file=worker.stdin, flush=True)
                    assert worker.stdout.readline().strip() == 'stopped'
                code = worker.wait(timeout=4)
                assert (code == 0) == (mode in ('complete', 'stop')), code
                if mode != 'complete':
                    time.sleep(1.2)
                rows = marker.read_text().splitlines()
                assert rows == (['first', 'late'] if mode == 'complete' else ['first']), (mode, rows)
                print('PASS', mode, rows)
            finally:
                if worker.poll() is None:
                    worker.kill()


if __name__ == '__main__':
    for scenario in ('complete', 'stop', 'disconnect', 'kill'):
        exercise(scenario)
