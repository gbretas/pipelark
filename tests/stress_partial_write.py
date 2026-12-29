"""Lose a worker or Studio after a committed write in a disposable container."""
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen


def exercise(home, crash):
    root = home / 'demo'
    queue = home / 'schedule.json'
    sink = home / 'sink.db'
    env = dict(PATH=os.environ['PATH'], HOME=str(home), PIPELARK_STATE_DIR=str(home / 'state'),
               PIPELARK_SCHEDULE_FILE=str(queue), TZ='UTC')
    subprocess.run(['pipelark', 'init', root], env=env, check=True)
    minute = int(time.time() // 60) - 7
    guarded = crash in ('guarded', 'cancel')
    pending = [minute] if crash == 'worker' else [minute, minute + 1]
    policy = {'hold_on_failure': True} if guarded else {}
    queue.write_text(json.dumps(dict(daily_sales=dict(
        enabled=True, days=list(range(7)), times=[time.strftime('%H:%M', time.gmtime(minute * 60))],
        parameters={}, **policy, last=pending[-1],
        queue=dict(checked_through=pending[-1], pending=pending)))))
    queue.chmod(0o600)
    snapshot = queue.read_bytes()
    with sqlite3.connect(sink) as db:
        db.execute('CREATE TABLE deliveries (partition TEXT, slot INTEGER PRIMARY KEY)')
    (root / 'data_loaders/orders.py').write_text(f'''
@data_loader
def orders(*, execution_partition, pipelark_scheduled_minute):
    import os, sqlite3, time
    with sqlite3.connect("{sink}") as db:
        inserted = db.execute("INSERT INTO deliveries VALUES (?, ?) ON CONFLICT(slot) DO NOTHING",
                              (execution_partition, pipelark_scheduled_minute))
        if not inserted.rowcount:
            return {{"orders": [{{"customer":"A","amount":42}}]}}
        if db.execute("SELECT COUNT(*) FROM deliveries").fetchone()[0] > 1:
            return {{"orders": [{{"customer":"A","amount":42}}]}}
    if "{crash}" == "controller":
        time.sleep(2)
        with db:
            db.execute("INSERT INTO deliveries VALUES (?, ?)", (execution_partition, -1))
    if "{crash}" == "cancel":
        time.sleep(25)
    os._exit(23)
''')

    def read(path, payload=None):
        req = Request('http://127.0.0.1:7788' + path, json.dumps(payload).encode() if payload else None,
                      {'X-Pipelark': 'studio', 'Content-Type': 'application/json',
                       'Accept': 'application/json, text/event-stream'})
        with urlopen(req, timeout=3) as response:
            return json.load(response)

    def until(condition):
        for _ in range(150):
            try:
                if condition():
                    return
            except HTTPError:
                raise
            except URLError:
                pass
            time.sleep(.04)
        raise AssertionError('Timed out waiting for ' + condition.__name__)

    def deliveries():
        return db.execute('SELECT partition, slot FROM deliveries ORDER BY slot').fetchall()

    def start():
        return subprocess.Popen(['pipelark', 'serve', root], env=env)

    server = start()
    try:
        until(deliveries)
        terminal = 'cancelled' if crash == 'cancel' else 'failed'
        if crash == 'cancel':
            subprocess.run(['pipelark', 'studio', 'runs.stop', 'daily_sales', '--input'],
                           input=json.dumps(dict(partition=deliveries()[0][0])), text=True,
                           env=env, check=True, timeout=5)
        if crash != 'controller':
            until(lambda: read('/api/history')['events'][0]['state'] == terminal)
        server.kill()
        server.wait(5)
        server = start()
        until(lambda: read('/api/schedule/daily_sales')['queue']['last_accepted'] == minute)
        time.sleep(5.2)
        history = read('/api/history')
        events = history['events']
        expected = [terminal, 'running'] if crash != 'controller' else ['running']
        assert [e['state'] for e in events] == expected, events
        assert all(e['scheduled_minute'] == minute for e in events)
        assert deliveries() == [(events[0]['partition'], minute)]
        assert all(e['partition'] == deliveries()[0][0] for e in events)
        report = read('/api/schedule/daily_sales')
        assert report['queue']['pending'] == pending[1:]
        assert report['queue']['review_minute'] == (None if crash == 'worker' else minute)
        cli = subprocess.check_output(['pipelark', 'history', root], env=env)
        assert json.loads(cli) == history
        reply = read('/mcp', dict(jsonrpc='2.0', id=1, method='tools/call',
                     params=dict(name='execute', arguments=dict(code='history'))))
        assert json.loads(reply['result']['content'][0]['text']) == events, reply
        if crash == 'worker':
            server.terminate()
            server.wait(5)
            queue.write_bytes(snapshot)
            server = start()
            until(lambda: read('/api/history')['events'][0]['state'] == 'completed')
            replay = read('/api/history')['events'][0]
            assert replay['partition'] != events[0]['partition']
            assert replay['scheduled_minute'] == minute
            assert deliveries() == [(events[0]['partition'], minute)]
            print('Stale queue restored. Destination deduplicated two partitions for one minute.')
        else:
            def cli(*args, data=None):
                return subprocess.run(['pipelark', 'studio', *args], env=env, timeout=5,
                                      input=json.dumps(data), text=True, capture_output=True)
            assert '409' in cli('runs.start', 'daily_sales').stderr
            settings = report['settings']
            edit = ('schedules.set', 'daily_sales', '--input')
            wrong = cli(*edit, data={'input': dict(settings, acknowledge_minute=minute+1)})
            assert '409' in wrong.stderr, wrong.stderr
            assert deliveries() == [(events[0]['partition'], minute)]
            if guarded:
                del settings['hold_on_failure']  # Older clients omit this field.
            accepted = cli(*edit, data={'input': dict(settings, acknowledge_minute=minute)})
            assert not accepted.returncode, accepted.stderr
            until(lambda: len(deliveries()) == 2)
            until(lambda: read('/api/schedule/daily_sales')['queue']['last_uncertain'] is None)
            assert len(set(deliveries())) == 2
            after = read('/api/history')['events']
            assert after[2:] == events
            assert deliveries()[1] == (after[0]['partition'], minute+1)
            assert [r['scheduled_minute'] for r in after[:2]] == [minute+1, minute+1]
            if guarded:
                assert after[0]['state'] == 'completed', after
                assert read('/api/schedule/daily_sales')['settings']['hold_on_failure']
            print('Manual and automatic starts held. Review released only the next scheduled minute.')
        print(crash, 'one initial write, matching CLI, Studio and MCP events', flush=True)
    finally:
        server.terminate()
        server.wait(5)
        db.close()


if __name__ == '__main__':
    if not __debug__ or not Path('/.dockerenv').exists() or os.listdir('/sys/class/net') != ['lo']:
        raise SystemExit('Use a disposable Studio container with --network none')
    for mode in ('guarded', 'cancel', 'worker', 'controller'):
        with tempfile.TemporaryDirectory() as directory:
            exercise(Path(directory), mode)
