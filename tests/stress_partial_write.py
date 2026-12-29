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
    pending = [minute, minute + 1] if crash == 'controller' else [minute]
    queue.write_text(json.dumps(dict(daily_sales=dict(
        enabled=True, days=list(range(7)), times=[time.strftime('%H:%M', time.gmtime(minute * 60))],
        parameters={}, last=pending[-1], queue=dict(checked_through=pending[-1], pending=pending)))))
    queue.chmod(0o600)
    with sqlite3.connect(sink) as db:
        db.execute('CREATE TABLE deliveries (partition TEXT)')
    (root / 'data_loaders/orders.py').write_text(f'''
@data_loader
def orders(*, execution_partition):
    import os, sqlite3, time
    with sqlite3.connect("{sink}") as db:
        db.execute("INSERT INTO deliveries VALUES (?)", (execution_partition,))
    if "{crash}" == "controller":
        time.sleep(1)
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
        return db.execute('SELECT partition FROM deliveries').fetchall()

    def start():
        return subprocess.Popen(['pipelark', 'serve', root], env=env)

    server = start()
    try:
        until(deliveries)
        if crash == 'worker':
            until(lambda: read('/api/history')['events'][0]['state'] == 'failed')
        server.kill()
        server.wait(5)
        server = start()
        until(lambda: read('/api/schedule/daily_sales')['queue']['last_accepted'] == minute)
        time.sleep(5.2)
        history = read('/api/history')
        events = history['events']
        expected = ['failed', 'running'] if crash == 'worker' else ['running']
        assert [e['state'] for e in events] == expected, events
        assert all(e['scheduled_minute'] == minute for e in events)
        assert deliveries() == [(events[0]['partition'],)]
        assert all(e['partition'] == deliveries()[0][0] for e in events)
        report = read('/api/schedule/daily_sales')
        assert report['queue']['pending'] == pending[1:]
        assert report['queue']['review_minute'] == (minute if crash == 'controller' else None)
        cli = subprocess.check_output(['pipelark', 'history', root], env=env)
        assert json.loads(cli) == history
        reply = read('/mcp', dict(jsonrpc='2.0', id=1, method='tools/call',
                     params=dict(name='execute', arguments=dict(code='history'))))
        assert json.loads(reply['result']['content'][0]['text']) == events, reply
        if crash == 'controller':
            def cli(*args, data=None):
                return subprocess.run(['pipelark', 'studio', *args], env=env, timeout=5,
                                      input=json.dumps(data), text=True, capture_output=True)
            assert '409' in cli('runs.start', 'daily_sales').stderr
            settings = report['settings']
            edit = ('schedules.set', 'daily_sales', '--input')
            wrong = cli(*edit, data={'input': dict(settings, acknowledge_minute=minute+1)})
            assert '409' in wrong.stderr, wrong.stderr
            assert deliveries() == [(events[0]['partition'],)]
            accepted = cli(*edit, data={'input': dict(settings, acknowledge_minute=minute)})
            assert not accepted.returncode, accepted.stderr
            until(lambda: len(deliveries()) == 2)
            until(lambda: read('/api/schedule/daily_sales')['queue']['last_uncertain'] is None)
            assert len(set(deliveries())) == 2
            after = read('/api/history')['events']
            assert [r['scheduled_minute'] for r in after] == [minute+1, minute+1, minute]
            print('Manual and automatic starts held. Review released only the next scheduled minute.')
        print(crash, 'loss: one write, no replay, matching CLI, Studio and MCP events', flush=True)
    finally:
        server.terminate()
        server.wait(5)
        db.close()


if __name__ == '__main__':
    if not __debug__ or not Path('/.dockerenv').exists() or os.listdir('/sys/class/net') != ['lo']:
        raise SystemExit('Use a disposable Studio container with --network none')
    for mode in ('worker', 'controller'):
        with tempfile.TemporaryDirectory() as directory:
            exercise(Path(directory), mode)
