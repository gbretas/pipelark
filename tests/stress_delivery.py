"""Exercise the real alert queue across a restart with an offline transport."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from stress_operations import server, wait

with TemporaryDirectory() as tmp:
    home = Path(tmp)
    config = home / 'alerts.json'
    config.write_text(json.dumps(dict(
        stall_seconds=900,
        smtp=dict(host='smtp.invalid', port=587, tls='starttls', user='test',
                  **{'from':'from@example.org', 'to':'to@example.org'}),
        sms={'account_sid':'test', 'from':'+12025550100', 'to':'+12025550101'})))
    config.chmod(0o600)
    wrapper = home / 'python'
    wrapper.write_text('''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
if not any(arg.startswith('"""Deliver one Studio alert.') for arg in sys.argv):
    os.execvp('python3', ['python3', *sys.argv[1:]])
event = json.load(sys.stdin)
channels = [key for key in ('smtp','sms') if event['config'][key]]
with Path(__file__).with_name('attempts').open('a') as f:
    print(','.join(channels), file=f)
sys.exit(2 if 'smtp' in channels else 0)
''')
    wrapper.chmod(0o700)
    settings = dict(PIPELARK_ALERTS_FILE=str(config), PIPELARK_PYTHON=str(wrapper),
                    PIPELARK_STATE_DIR=str(home/'state'))
    with server(home, 'write', config=settings) as (cli, mcp, bridge):
        (home/'project/data_loaders/orders.py').write_text(
            '@data_loader\ndef load(**kwargs):\n    raise ValueError("private-marker")\n')
        cli('runs.start', 'daily_sales')
        def retry_saved():
            files = list((home/'state/history').glob('*.alerts.json'))
            if not files:
                return False
            items = json.loads(files[0].read_text())
            return items and items[0]['channels'] == 2
        wait(retry_saved)
        queue, = (home/'state/history').glob('*.alerts.json')
        assert not queue.stat().st_mode & 0o077
        assert all(s not in queue.read_text() for s in ['private-marker','example.org','12025550100'])
        assert mcp('alerts.get')['queue'] == {'pending':1, 'failed':0, 'exhausted':[]}
    items = json.loads(queue.read_text())
    assert items[0]['attempts'] == 1
    items[0]['due'] = 0
    queue.write_text(json.dumps(items))
    with server(home, 'write', restore=True, config=settings) as (cli, mcp, bridge):
        wait(lambda: cli('alerts.get')['queue'] == {'pending':0, 'failed':0, 'exhausted':[]})
        assert (home/'attempts').read_text().splitlines() == ['smtp,sms','sms']
    print('PASS persisted failed SMS only, restart, no SMTP replay, private metadata')

    items[0]['attempts'] = 5
    queue.write_text(json.dumps(items))
    with server(home, 'write', restore=True, config=settings) as (cli, mcp, bridge):
        alert, = cli('alerts.get')['queue']['exhausted']
        assert alert['sms'] and not alert['smtp'] and alert['same_destination']
        data = dict(id=alert['id'])
        original = config.read_text()
        config.write_text(original.replace('12025550101', '12025550102'))
        assert not mcp('alerts.get')['queue']['exhausted'][0]['same_destination']
        cli('alerts.retry', input=data, fail=True)
        config.write_text(original)
        result = bridge('alerts.retry', input=data)
        assert result['queued'] and result['id'] != alert['id']
        mcp('alerts.retry', input=data, fail=True)
        wait(lambda: json.loads(queue.read_text()) == [])
        assert (home/'attempts').read_text().splitlines() == ['smtp,sms','sms','sms']
    print('PASS operator retry, recipient binding and stale retry rejection')

    with server(home, 'write', restore=True, config=settings) as (cli, mcp, bridge):
        (home/'project/data_loaders/orders.py').write_text(
            '@data_loader\ndef load(**kwargs):\n    import time\n    time.sleep(20)\n')
        def cancel():
            run = cli('runs.start', 'daily_sales')
            mcp('runs.stop', 'daily_sales', partition=run['partition'])
            wait(lambda: cli('runs.status', 'daily_sales')['state'] == 'cancelled')
            return run['partition']

        assert not mcp('alerts.get')['config']['notify_cancelled']
        cancel()
        assert not json.loads(queue.read_text())
        update = dict(stall_seconds=900, email='to@example.org', phone='+12025550101')
        bridge('alerts.set', input=dict(update, notify_cancelled=True))
        cli('alerts.set', input=update)
        assert mcp('alerts.get')['config']['notify_cancelled']
        partition = cancel()
        wait(retry_saved)
        item, = json.loads(queue.read_text())
        assert item['event']['state'] == 'cancelled'
        assert item['event']['partition'] == partition
        assert (home/'attempts').read_text().splitlines()[3:] == ['smtp,sms']
    print('PASS opt-in cancellation, legacy update, single event and SMS-only retry')
