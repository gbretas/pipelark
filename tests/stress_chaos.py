"""Kill an executor, its connection or the leading scheduler, then look for repeated effects."""
from concurrent.futures import ThreadPoolExecutor
import http.client
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

BIN = Path(os.environ.get('PIPELARK_BIN', Path(__file__).parents[1] / 'target/debug/pipelark')).resolve()
PIPELINE = 'daily_sales'

# Stands in for ssh: a separate session with a clean environment behind two pipes.
RELAY = '''#!{python} -IS
import json, os, subprocess, sys, threading
args = sys.argv[sys.argv.index('--') + 1:]
assert args[:3] == ['chaos-worker', 'pipelark', 'worker'], args
worker = subprocess.Popen([{binary!r}, *args[2:]], env={env!r}, start_new_session=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE)
with open({link!r} + '.tmp', 'w') as f:
    json.dump(dict(connection=os.getpid(), executor=worker.pid), f)
os.replace({link!r} + '.tmp', {link!r})
def forward():
    try:
        while data := os.read(0, 65536):
            os.write(worker.stdin.fileno(), data)
    except OSError:
        pass
    worker.stdin.close()
threading.Thread(target=forward, daemon=True).start()
while data := os.read(worker.stdout.fileno(), 65536):
    os.write(1, data)
os._exit(worker.wait() and 1)
'''

# Append-only, with no duplicate protection, so any replay leaves another line.
LOADER = '''@data_loader
def orders(*, execution_partition, pipelark_scheduled_minute, **kwargs):
    import os, time
    def effect(step):
        with open({sink!r}, 'a') as out:
            print(pipelark_scheduled_minute, execution_partition, step, os.getpid(), file=out)
    effect('first')
    time.sleep(3)
    effect('last')
    return {{'orders': [{{'customer': 'A', 'amount': 42}}]}}
'''


def wait(condition, what, timeout=15):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if result := condition():
            return result
        time.sleep(.05)
    raise AssertionError('Timed out waiting for ' + what)


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


def exercise(loss, base):
    controller, remote, tools, state, temp = (base / n for n in ('controller', 'remote', 'bin', 'state', 'tmp'))
    for folder in (controller, remote, tools, state, temp):
        folder.mkdir(mode=0o700)
    sink, link = base / 'effects', base / 'link.json'
    # Only the relay is on PATH, so a real ssh client can never be reached.
    common = dict(PATH=str(tools), TMPDIR=str(temp), TZ='UTC', PIPELARK_PYTHON=sys.executable)
    relay = tools / 'ssh'
    relay.write_text(RELAY.format(python=sys.executable, binary=str(BIN), link=str(link),
                                  env=dict(common, HOME=str(remote))))
    relay.chmod(0o700)
    project = controller / 'project'
    env = dict(common, HOME=str(controller), PIPELARK_STATE_DIR=str(state / 'history'),
               PIPELARK_SCHEDULE_FILE=str(state / 'schedule.json'), PIPELARK_BIND='127.0.0.1:0',
               PIPELARK_DEFAULT_EXECUTOR='pool', PIPELARK_EXECUTORS=json.dumps(
                   dict(pool=[dict(host='chaos-worker', project=str(remote / 'project'))])))
    subprocess.run([BIN, 'init', project], env=env, check=True, capture_output=True, timeout=10)
    (project / 'data_loaders/orders.py').write_text(LOADER.format(sink=str(sink)))
    shutil.copytree(project, remote / 'project')
    now = int(time.time() // 60)
    minute = now - 8
    schedule = state / 'schedule.json'
    schedule.write_text(json.dumps({PIPELINE: dict(
        enabled=True, hold_on_failure=True, days=list(range(7)), parameters={},
        # Half a day away, so the exercise never comes due by itself.
        times=[time.strftime('%H:%M', time.gmtime((now - 720) * 60))], last=minute+1,
        queue=dict(checked_through=minute+1, pending=[minute, minute+1]))}))
    schedule.chmod(0o600)
    processes = {}

    def start(name, role, ready):
        log = base / (name + '.log')
        with log.open('w') as err:
            processes[name] = subprocess.Popen(
                [BIN, 'serve', project], stdin=subprocess.DEVNULL, stdout=err, stderr=err,
                env=dict(env, PIPELARK_ROLE=role, **({'PIPELARK_SCHEDULER_HA': '1'} if role == 'scheduler' else {})))
        wait(lambda: ready in log.read_text(), f'{name}: {ready}')
        return log

    def effects():
        return [tuple(line.split()) for line in sink.read_text().splitlines()] if sink.exists() else []

    def call(path, method='GET', payload=None, expected=200):
        connection = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        connection.request(method, path, None if payload is None else json.dumps(payload),
                           {'X-Pipelark': 'run' if method == 'POST' else 'studio',
                            'Content-Type': 'application/json'})
        response = connection.getresponse()
        body = response.read()
        connection.close()
        assert response.status == expected, (method, path, response.status, body)
        return json.loads(body) if expected == 200 else None

    route, status, run = f'/api/schedule/{PIPELINE}', f'/_pipelark/status/{PIPELINE}', f'/_pipelark/run/{PIPELINE}'
    try:
        web = start('web', 'web', 'Pipe Studio ready at')
        port = int(web.read_text().split('http://127.0.0.1:', 1)[1].split()[0])
        start('leader', 'scheduler', 'Scheduler elected leader')
        standby = start('standby', 'scheduler', 'Scheduler standby')
        first, = wait(effects, 'the first effect')
        assert first[0] == str(minute) and first[2] == 'first', first
        assert call(status)['partition'] == first[1]

        pids = dict(json.loads(link.read_text()), scheduler=processes['leader'].pid)
        os.kill(pids[loss], signal.SIGKILL)
        began = time.monotonic()
        wait(lambda: not alive(int(first[3])), 'the block process to stop', 2)
        wait(lambda: call(route)['queue']['review_minute'] == minute, 'the hold')
        detected = time.monotonic() - began
        if loss == 'scheduler':
            wait(lambda: 'Scheduler elected leader' in standby.read_text(), 'takeover')
        # Longer than the block's pause and one full five-second scheduling pass.
        time.sleep(5.5)
        assert effects() == [first], 'Late or repeated effect: ' + str(effects())
        outcome = call(status)['state']
        assert outcome == ('unknown' if loss == 'scheduler' else 'failed'), outcome
        call(run, 'POST', {}, 409)
        view = call(route)
        assert view['queue']['pending'] == [minute+1], view
        call(route, 'PUT', dict(view['settings'], acknowledge_minute=minute+1), 409)
        assert effects() == [first]

        call(route, 'PUT', dict(view['settings'], acknowledge_minute=minute), 204)
        wait(lambda: call(status)['state'] == 'completed', 'the next minute')
        rows = effects()
        second = call(status)['partition']
        assert second != first[1]
        # The next run proves that an uninterrupted block does reach its last effect.
        assert [r[:3] for r in rows] == [first[:3], (str(minute+1), second, 'first'),
                                         (str(minute+1), second, 'last')], rows
        wait(lambda: call(route)['queue']['last_uncertain'] is None, 'the queue to settle')
        assert call(route)['queue']['pending'] == []
        events = [(e['state'], e['scheduled_minute'], e['partition']) for e in call('/api/history')['events']]
        ended = [] if loss == 'scheduler' else [('failed', minute, first[1])]
        assert events == [('completed', minute+1, second), ('running', minute+1, second),
                          *ended, ('running', minute, first[1])], events
        return f'{loss}: {outcome}, held in {detected:.2f}s, no repeated effect, next minute delivered once'
    except BaseException:
        for log in base.glob('*.log'):
            print(f'--- {loss}/{log.name}\n{log.read_text()}', file=sys.stderr)
        raise
    finally:
        # Workers sit behind the relay and exit when its input closes.
        for process in processes.values():
            process.kill()
            process.wait(timeout=5)


def scenario(loss):
    with TemporaryDirectory(prefix='pipelark-chaos-') as tmp:
        return exercise(loss, Path(tmp).resolve())


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    if not BIN.is_file():
        raise SystemExit(f'Build first or set PIPELARK_BIN. Missing {BIN}')
    began = time.monotonic()
    with ThreadPoolExecutor() as pool:
        for line in pool.map(scenario, ('executor', 'connection', 'scheduler')):
            print('PASS', line)
    print(f'Finished in {time.monotonic() - began:.1f}s')
