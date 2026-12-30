"""Interrupt scheduled history writes before and after an isolated delivery."""
import json
import os
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory
import time

from stress_operations import BIN, server, wait


def exercise(home, phase):
    pipeline = 'daily_sales'
    with server(home, 'write') as (cli, _, _):
        cli('runs.start', pipeline)
        wait(lambda: cli('runs.status', pipeline)['state'] == 'completed')
    lock, = (home / '.local/state/pipelark/history').glob('*.lock')
    marker = home / 'delivery'
    if phase == 'start':
        lock.chmod(0o644)
    (home / 'project/data_loaders/orders.py').write_text(f"""
@data_loader
def orders(**kwargs):
    from pathlib import Path
    with open({str(marker)!r}, 'a') as sink:
        sink.write('delivery\\n')
    Path({str(lock)!r}).chmod(0o644)
    return {{"orders": [{{"customer":"A","amount":42}}]}}
""")
    minute = int(time.time() // 60) - 3
    schedule = home / 'settings/schedules.json'
    schedule.write_text(json.dumps({pipeline: dict(
        enabled=True, parameters={}, days=list(range(7)), times=[time.strftime('%H:%M', time.gmtime(minute*60))],
        last=minute, queue=dict(checked_through=minute, pending=[minute]))}))
    schedule.chmod(0o600)
    with server(home, 'write', restore=True, config={'TZ':'UTC'}) as (cli, mcp, bridge):
        wait(lambda: cli('runs.status', pipeline).get('state') in ('completed', 'failed'))
        status = cli('runs.status', pipeline)
        review = mcp('schedules.get', pipeline)['queue']['review_minute']
        print(phase, status['state'], 'delivery', marker.exists(), 'held', review == minute)
        assert marker.exists() == (phase == 'finish') and review == minute
        assert status['state'] == ('failed' if phase == 'start' else 'completed')
        assert 'history' in status['message'].lower()
        bridge('runs.start', pipeline, fail=True)
    env = dict(HOME=str(home), PATH=os.environ['PATH'], PIPELARK_SCHEDULE_FILE=str(schedule))
    command = [BIN, 'run', home / 'project', pipeline]
    held = subprocess.run(command, env=env, capture_output=True, text=True, timeout=10)
    assert held.returncode and 'awaiting review' in held.stderr, held.stderr
    lock.chmod(0o600)
    with server(home, 'write', restore=True, config={'TZ':'UTC'}) as (cli, mcp, bridge):
        assert bridge('schedules.get', pipeline)['queue']['review_minute'] == minute
        cli('runs.start', pipeline, fail=True)
        held = subprocess.run(command, env=env, capture_output=True, text=True, timeout=10)
        assert held.returncode and 'awaiting review' in held.stderr, held.stderr
        events = [e for e in mcp('runs.history')['events'] if e['scheduled_minute'] == minute]
        assert [e['state'] for e in events] == (['running'] if phase == 'finish' else [])
        assert (marker.read_text() if marker.exists() else '') == ('delivery\n' if phase == 'finish' else '')

        settings = cli('schedules.get', pipeline)['settings']
        bridge('schedules.set', pipeline, input=dict(settings, acknowledge_minute=minute))
        (home / 'project/data_loaders/orders.py').write_text(
            '@data_loader\ndef orders(**kwargs):\n    return {"orders":[{"customer":"A","amount":42}]}\n')
        subprocess.run(command, env=env, check=True, capture_output=True, timeout=10)
        assert cli('runs.history')['events'][0]['state'] == 'completed'


def concurrent(home):
    pipeline = 'daily_sales'
    with server(home, 'write') as (cli, mcp, _):
        root = home / 'project'
        env = dict(HOME=str(home), PATH=os.environ['PATH'],
                   PIPELARK_SCHEDULE_FILE=str(home / 'settings/schedules.json'))
        command = [BIN, 'pipelines', 'run', pipeline, '--cwd', root]
        marker = home / 'started'
        release = home / 'release'
        (root / 'data_loaders/orders.py').write_text(f"""
@data_loader
def orders(**kwargs):
    import time
    from pathlib import Path
    Path({str(marker)!r}).touch()
    for _ in range(300):
        if Path({str(release)!r}).exists():
            return {{"orders": [{{"customer":"A","amount":42}}]}}
        time.sleep(.02)
    raise TimeoutError()
""")
        with subprocess.Popen(command, env=env, stderr=subprocess.PIPE) as proc:
            try:
                wait(marker.exists)
                mcp('runs.start', pipeline, fail=True)
                busy = subprocess.run(command, env=env, capture_output=True, timeout=5)
                assert busy.returncode and b'Pipeline is busy' in busy.stderr
            finally:
                release.touch()
            assert proc.wait(timeout=10) == 0, proc.stderr.read()
        assert [e['state'] for e in cli('runs.history')['events']] == ['completed', 'running']
        release.rename(home / 'previous')
        cli('runs.start', pipeline)
        wait(lambda: mcp('runs.status', pipeline)['attempts'][0] == 1)
        busy = subprocess.run(command, env=env, capture_output=True, timeout=5)
        release.touch()
        assert busy.returncode and b'Pipeline is busy' in busy.stderr
        wait(lambda: cli('runs.status', pipeline)['state'] == 'completed')
        print('PASS direct CLI and Studio exclude overlapping runs in both directions')


if __name__ == '__main__':
    with TemporaryDirectory() as tmp:
        concurrent(Path(tmp))
    for phase in ('start', 'finish'):
        with TemporaryDirectory() as tmp:
            exercise(Path(tmp), phase)
