"""Interrupt scheduled history writes before and after an isolated delivery."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import time

from stress_operations import server, wait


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
    lock.chmod(0o600)
    with server(home, 'write', restore=True, config={'TZ':'UTC'}) as (cli, mcp, bridge):
        assert bridge('schedules.get', pipeline)['queue']['review_minute'] == minute
        cli('runs.start', pipeline, fail=True)
        events = [e for e in mcp('runs.history')['events'] if e['scheduled_minute'] == minute]
        assert [e['state'] for e in events] == (['running'] if phase == 'finish' else [])
        assert (marker.read_text() if marker.exists() else '') == ('delivery\n' if phase == 'finish' else '')


if __name__ == '__main__':
    for phase in ('start', 'finish'):
        with TemporaryDirectory() as tmp:
            exercise(Path(tmp), phase)
