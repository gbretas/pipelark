"""Let a scheduled retry come due while a backfill of the same pipeline holds the slot, then check who goes next."""
from concurrent.futures import ThreadPoolExecutor
import http.client
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

from stress_chaos import BIN, LOADER, PIPELINE, RELAY, wait

CASES = [(role, worker) for role in ('combined', 'web') for worker in ('recovered', 'failing')]
TICK = 5  # Seconds between scheduling passes.
# Drops a single connection, the first one after the marker appears.
REFUSE = '''try:
    os.remove({refuse!r})
    os._exit(1)
except FileNotFoundError:
    pass
'''


def swap(text, old, new):
    assert text.count(old) == 1, 'A shared fixture changed: ' + old
    return text.replace(old, new)


def exercise(role, worker, base):
    controller, remote, tools, state, temp = (base / n for n in ('controller', 'remote', 'bin', 'state', 'tmp'))
    for folder in (controller, remote, tools, state, temp):
        folder.mkdir(mode=0o700)
    sink, gate, refuse = base / 'effects', base / 'gate', base / 'refuse'
    # Only the relay is on PATH, so a real ssh client can never be reached.
    common = dict(PATH=str(tools), TMPDIR=str(temp), TZ='UTC', PIPELARK_PYTHON=sys.executable)
    relay = RELAY.format(python=sys.executable, binary=str(BIN), link=str(base / 'link.json'),
                         env=dict(common, HOME=str(remote)))
    (tools / 'ssh').write_text(swap(relay, 'assert args[:3]', REFUSE.format(refuse=str(refuse)) + 'assert args[:3]'))
    (tools / 'ssh').chmod(0o700)
    project = controller / 'project'
    env = dict(common, HOME=str(controller), PIPELARK_STATE_DIR=str(state / 'history'),
               PIPELARK_SCHEDULE_FILE=str(state / 'schedule.json'), PIPELARK_BIND='127.0.0.1:0',
               PIPELARK_MAX_RUNS='1', PIPELARK_DEFAULT_EXECUTOR='pool', PIPELARK_EXECUTORS=json.dumps(
                   dict(pool=[dict(host='chaos-worker', project=str(remote / 'project'))])))
    subprocess.run([BIN, 'init', project], env=env, check=True, capture_output=True, timeout=10)
    # The first run lasts until the gate opens. Later runs do not wait.
    (project / 'data_loaders/orders.py').write_text(swap(
        LOADER.format(sink=str(sink)), 'time.sleep(3)', f'while not os.path.exists({str(gate)!r}): time.sleep(.05)'))
    shutil.copytree(project, remote / 'project')

    seconds = int(time.time())
    now, due = seconds // 60, seconds + 12
    first, second, scheduled = range(now - 12, now - 9)
    schedule = state / 'schedule.json'
    # An open incident, as a controller restarted during an outage finds it.
    schedule.write_text(json.dumps({PIPELINE: dict(
        enabled=True, days=list(range(7)), parameters={}, last=now,
        times=sorted(time.strftime('%H:%M', time.gmtime(m * 60)) for m in (first, second, scheduled)),
        queue=dict(checked_through=now - 1, pending=[scheduled], last_attempt_at=seconds, retry_at=due,
                   preflight_error='Remote worker unavailable'))}))
    schedule.chmod(0o600)
    processes = {}

    def start(name, role, ready):
        log = base / (name + '.log')
        with log.open('w') as err:
            processes[name] = subprocess.Popen([BIN, 'serve', project], stdin=subprocess.DEVNULL, stdout=err,
                                               stderr=err, env=dict(env, PIPELARK_ROLE=role))
        wait(lambda: ready in log.read_text(), f'{name}: {ready}')
        return log.read_text()

    def effects():
        return [tuple(line.split()) for line in sink.read_text().splitlines()] if sink.exists() else []

    def queue():
        return json.loads(schedule.read_text())[PIPELINE]['queue']

    def call(path, payload=None, expected=200):
        connection = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        connection.request('GET' if payload is None else 'POST', path,
                           None if payload is None else json.dumps(payload),
                           {'X-Pipelark': 'studio', 'Content-Type': 'application/json'})
        response = connection.getresponse()
        body = response.read()
        connection.close()
        assert response.status == expected, (path, payload, response.status, body)
        return json.loads(body)

    route = f'/api/backfill/{PIPELINE}'
    try:
        text = start('studio', role, 'Pipe Studio ready at')
        port = int(text.split('http://127.0.0.1:', 1)[1].split()[0])
        if role == 'web':
            start('scheduler', 'scheduler', 'Scheduler')
        wait(lambda: queue()['checked_through'] >= now, 'the first scheduling pass')
        chosen = {'from': first, 'to': second, 'minutes': [first, second]}
        confirm = call(route, chosen)['confirm']
        call(route, dict(chosen, accept_current_data=True, confirm=confirm), 202)
        wait(effects, 'the first backfill run')
        assert time.time() < due, 'Setup was too slow: the retry came due before the backfill took the slot'

        # Only a scheduling pass writes this file here. Release the slot right after a pass, so the backfill
        # reaches it seconds before the next one and an ignored retry cannot win by luck.
        tick = schedule.stat().st_mtime
        time.sleep(tick + TICK * math.ceil((due + 1 - tick) / TICK) + .5 - time.time())
        assert [(int(r[0]), r[2]) for r in effects()] == [(first, 'first')], effects()
        q = queue()
        assert q['pending'] == [scheduled] and q['retry_at'] == due, q
        if worker == 'failing':
            refuse.touch()
        gate.touch()
        wait(lambda: not call(route)['active'], 'the batch to end', 45)
        # Longer than one full scheduling pass.
        time.sleep(TICK + .5)

        order = [first, scheduled, second] if worker == 'recovered' else [first, second]
        rows = effects()
        assert [(int(r[0]), r[2]) for r in rows] == [
            (m, step) for m in order for step in ('first', 'last')], f'Expected {order}: {rows}'
        assert len({r[1] for r in rows}) == len(order), 'Expected one partition per minute: ' + str(rows)
        events = [(e['state'], e['scheduled_minute']) for e in reversed(call('/api/history')['events'])]
        assert events == [(outcome, m) for m in order for outcome in ('running', 'completed')], events
        batch = call(route)['batches'][0]
        assert (batch['state'], [m['state'] for m in batch['minutes']]) == ('completed', ['completed'] * 2), batch
        q = queue()
        assert (q['last_uncertain'], q['last_rejected'], q['dropped'], q['cancelled']) == (None, None, 0, 0), q
        if worker == 'recovered':
            assert q['last_accepted'] == scheduled and not q['pending'], q
            assert 'preflight_error' not in q and 'retry_at' not in q, q
            return f'{role}/{worker}: the due retry ran before the next backfill minute, each delivered once'
        # The scheduler, not the backfill, must have used the refused connection.
        assert not refuse.exists() and q['last_attempt_at'] >= due, q
        assert q['pending'] == [scheduled] and q['retry_at'] - q['last_attempt_at'] == 30, q
        return f'{role}/{worker}: the retry failed once, the backfill went on and the start stayed queued'
    except BaseException:
        for log in (*base.glob('*.log'), sink, schedule, *state.glob('.pipelark-backfill-*.json')):
            print(f'--- {role}/{worker}/{log.name}\n{log.read_text() if log.exists() else "(missing)"}', file=sys.stderr)
        raise
    finally:
        # Workers sit behind the relay and exit when its input closes.
        for process in processes.values():
            process.kill()
            process.wait(timeout=5)


def scenario(case):
    with TemporaryDirectory(prefix='pipelark-priority-') as tmp:
        return exercise(*case, Path(tmp).resolve())


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    if not BIN.is_file():
        raise SystemExit(f'Build first or set PIPELARK_BIN. Missing {BIN}')
    began = time.monotonic()
    with ThreadPoolExecutor() as pool:
        for line in pool.map(scenario, CASES):
            print('PASS', line)
    print(f'Finished in {time.monotonic() - began:.1f}s')
