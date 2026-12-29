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
    queue.write_text(json.dumps(dict(daily_sales=dict(
        enabled=True, days=list(range(7)), times=[time.strftime('%H:%M', time.gmtime(minute * 60))],
        parameters={}, last=minute, queue=dict(checked_through=minute, pending=[minute])))))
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
        assert read('/api/schedule/daily_sales')['queue']['depth'] == 0
        cli = subprocess.check_output(['pipelark', 'history', root], env=env)
        assert json.loads(cli) == history
        reply = read('/mcp', dict(jsonrpc='2.0', id=1, method='tools/call',
                     params=dict(name='execute', arguments=dict(code='history'))))
        assert json.loads(reply['result']['content'][0]['text']) == events, reply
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
