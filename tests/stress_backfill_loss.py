"""Lose the controller or change remote quality rules around a backfill, then look for repeated effects."""
from concurrent.futures import ThreadPoolExecutor
import fcntl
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

from stress_chaos import BIN, LOADER, PIPELINE, RELAY, alive, wait

CASES = [*((r, w) for r in ('combined', 'web') for w in ('worker', 'reserved')), ('web', 'rules')]
RULES, OTHER_RULES = (json.dumps({PIPELINE: dict(orders=dict(min_rows=n))}) for n in (1, 0))


def children(pid):
    rows = subprocess.run(['/bin/ps', '-A', '-o', 'ppid=,pid=,command='], check=True, capture_output=True,
                          text=True, timeout=10).stdout.splitlines()
    return [row for row in rows if int(row.split(None, 1)[0]) == pid]


def exercise(role, window, base):
    controller, remote, tools, state, temp = (base / n for n in ('controller', 'remote', 'bin', 'state', 'tmp'))
    for folder in (controller, remote, tools, state, temp):
        folder.mkdir(mode=0o700)
    sink, project = base / 'effects', controller / 'project'
    # Nothing but the relay is on PATH, so a real ssh client can never be reached.
    common = dict(PATH=str(tools), TMPDIR=str(temp), TZ='UTC', PIPELARK_PYTHON=sys.executable)
    env = dict(common, HOME=str(controller), PIPELARK_STATE_DIR=str(state / 'history'),
               PIPELARK_SCHEDULE_FILE=str(state / 'schedule.json'), PIPELARK_BIND='127.0.0.1:0')
    subprocess.run([BIN, 'init', project], env=env, check=True, capture_output=True, timeout=10)
    (project / 'data_loaders/orders.py').write_text(LOADER.format(sink=str(sink)))

    def connect(**extra):
        relay = tools / 'ssh'
        relay.write_text(RELAY.format(python=sys.executable, binary=str(BIN), link=str(base / 'link.json'),
                                      env=dict(common, HOME=str(remote), **extra)))
        relay.chmod(0o700)

    if window == 'rules':
        env['PIPELARK_QUALITY'] = RULES
    if role == 'web':
        connect(**(dict(PIPELARK_QUALITY=OTHER_RULES) if window == 'rules' else {}))
        shutil.copytree(project, remote / 'project')
        env.update(PIPELARK_DEFAULT_EXECUTOR='pool', PIPELARK_EXECUTORS=json.dumps(
            dict(pool=[dict(host='chaos-worker', project=str(remote / 'project'))])))
    now = int(time.time() // 60)
    minutes = first, lost, last = [now - 12, now - 11, now - 10]
    schedule = state / 'schedule.json'
    # Enabled and already past the three minutes, so an active scheduler could still interfere.
    schedule.write_text(json.dumps({PIPELINE: dict(
        enabled=True, days=list(range(7)), parameters={}, last=now,
        times=sorted(time.strftime('%H:%M', time.gmtime(m * 60)) for m in minutes),
        queue=dict(checked_through=now, pending=[]))}))
    schedule.chmod(0o600)
    processes = {}

    def start(name, role, ready):
        log = base / (name + '.log')
        with log.open('w') as err:
            processes[name] = subprocess.Popen([BIN, 'serve', project], stdin=subprocess.DEVNULL, stdout=err,
                                               stderr=err, env=dict(env, PIPELARK_ROLE=role))
        wait(lambda: ready in log.read_text(), f'{name}: {ready}')
        return log.read_text()

    def serve(name):
        text = start(name, role, 'Pipe Studio ready at')
        return int(text.split('http://127.0.0.1:', 1)[1].split()[0])

    def effects():
        return [tuple(line.split()) for line in sink.read_text().splitlines()] if sink.exists() else []

    def call(path, payload=None, expected=200):
        connection = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        connection.request('GET' if payload is None else 'POST', path,
                           None if payload is None else json.dumps(payload),
                           {'X-Pipelark': 'studio', 'Content-Type': 'application/json'})
        response = connection.getresponse()
        body = response.read()
        connection.close()
        assert response.status == expected, (path, payload, response.status, body)
        return json.loads(body) if expected < 300 else None

    def kill():
        os.kill(processes['before'].pid, signal.SIGKILL)
        processes['before'].wait(timeout=5)

    route = f'/api/backfill/{PIPELINE}'

    def request(expected=200, **fields):
        return call(route, {'from': first, 'to': last, **fields}, expected)

    def latest():
        view = call(route)
        batch = view['batches'][0]
        return view['active'], batch['state'], [m['state'] for m in batch['minutes']]

    try:
        port = serve('before')
        if role == 'web':
            start('scheduler', 'scheduler', 'Scheduler')
        assert request(minutes=minutes)['selected'] == minutes and effects() == [], 'A preview wrote to the destination'

        def begin(chosen):
            plan = request(minutes=chosen)
            if plan['current_data_blocks']:
                request(409, minutes=chosen, confirm=plan['confirm'])
            accepted = request(202, minutes=chosen, accept_current_data=True, confirm=plan['confirm'])
            assert accepted['selected'] == chosen, accepted
            return plan['confirm']

        if window == 'rules':
            begin(minutes)
            wait(lambda: not latest()[0], 'the refused batch')
            # The relay writes this file, so the refusal came from a real worker answer.
            link = json.loads((base / 'link.json').read_text())
            wait(lambda: not alive(link['executor']), 'the refused worker to stop', 2)
            # Longer than a batch retry and one full five-second scheduling pass.
            time.sleep(5.5)
            refused = call(route)['batches'][0]
            assert latest() == (False, 'stopped', ['not_started'] * 3), refused
            assert 'Remote quality settings differ' in refused['reason'], refused
            assert json.loads((base / 'link.json').read_text()) == link, 'The batch or scheduler tried again'
            assert effects() == [] and call('/api/history')['events'] == [], 'The refused batch left a trace'
            assert all(s['status'] in ('gap', 'unverified') and not s['evidence'] for s in request()['slots'])

            connect(PIPELARK_QUALITY=RULES)
            begin([first])
            wait(lambda: latest() == (False, 'completed', ['completed']), 'the reopened minute')
            assert [(r[0], r[2]) for r in effects()] == [(str(first), 'first'), (str(first), 'last')], effects()
            assert [(e['state'], e['scheduled_minute']) for e in call('/api/history')['events']] == [
                ('completed', first), ('running', first)]
            assert [s['status'] == 'recorded' for s in request()['slots']] == [True, False, False]
            return f'{role}/{window}: refused before the reservation, no effect, reopened minute delivered once'

        if window == 'worker':
            batch, states = minutes, ['completed', 'started', 'not_started']
            confirm = begin(batch)
            # The second minute is between its two effects. The third has not started.
            wait(lambda: len(effects()) == 3, 'the second minute')
            before = effects()
            assert [(r[0], r[2]) for r in before] == [
                (str(first), 'first'), (str(first), 'last'), (str(lost), 'first')], before
            kill()
            wait(lambda: not alive(int(before[-1][3])), 'the block process to stop', 2)
        else:
            batch, states = [lost, last], ['started', 'not_started']
            begin([first])
            wait(lambda: latest() == (False, 'completed', ['completed']), 'the first minute')
            before = effects()
            assert [(r[0], r[2]) for r in before] == [(str(first), 'first'), (str(first), 'last')], before
            # Payload delivery starts only after its "running" event, and that write waits for this lock.
            # The kill therefore lands before block execution, however long the steps take.
            history_lock, = (state / 'history/history').glob('*.lock')
            with history_lock.open('r+') as held:
                fcntl.flock(held, fcntl.LOCK_EX)
                confirm = begin(batch)
                wait(lambda: latest() == (True, 'running', states), 'the reservation')
                expected = [json.loads((base / 'link.json').read_text())['connection']] if role == 'web' else []
                assert [int(row.split()[1]) for row in children(processes['before'].pid)] == expected
                assert effects() == before
                kill()

        port = serve('after')
        # Longer than the block's pause and one full five-second scheduling pass.
        time.sleep(5.5)
        assert effects() == before, 'Late or repeated effect: ' + str(effects())
        assert latest() == (False, 'interrupted', states), latest()

        # Neither the old confirmation nor an explicit selection can repeat a started minute.
        request(409, minutes=batch, confirm=confirm)
        request(422, minutes=[lost])
        slots = {s['scheduled_minute']: s['status'] for s in request()['slots']}
        assert slots.pop(last) in ('gap', 'unverified') and set(slots.values()) == {'recorded'}, slots
        assert effects() == before

        confirm = request(minutes=[last])['confirm']
        request(202, minutes=[last], accept_current_data=True, confirm=confirm)
        wait(lambda: latest() == (False, 'completed', ['completed']), 'the remaining minute')
        rows = effects()
        assert rows[:len(before)] == before and [(r[0], r[2]) for r in rows[len(before):]] == [
            (str(last), 'first'), (str(last), 'last')], rows
        assert len({r[1] for r in rows}) == len({r[0] for r in rows}), 'Expected one partition per minute: ' + str(rows)
        view = request()
        assert view['summary']['recorded'] == 3 and view['selected'] == [], view
        events = [(e['state'], e['scheduled_minute']) for e in call('/api/history')['events']]
        # Without a worker there is no event. Records in the schedule directory protect the lost minute.
        interrupted = [('running', lost)] if window == 'worker' else []
        assert events == [('completed', last), ('running', last), *interrupted,
                          ('completed', first), ('running', first)], events
        return f'{role}/{window}: batch interrupted, started minute never repeated, remaining minute delivered once'
    except BaseException:
        for log in base.glob('*.log'):
            print(f'--- {role}/{window}/{log.name}\n{log.read_text()}', file=sys.stderr)
        raise
    finally:
        # Workers exit when their input closes.
        for process in processes.values():
            process.kill()
            process.wait(timeout=5)


def scenario(case):
    with TemporaryDirectory(prefix='pipelark-backfill-') as tmp:
        return exercise(*case, Path(tmp).resolve())


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    if not BIN.is_file():
        raise SystemExit(f'Build first or set PIPELARK_BIN. Missing {BIN}')
    # Optional window names, such as "rules", select part of the cases.
    if unknown := set(sys.argv[1:]) - {w for _, w in CASES}:
        raise SystemExit(f'Unknown cases: {", ".join(sorted(unknown))}')
    began = time.monotonic()
    with ThreadPoolExecutor() as pool:
        for line in pool.map(scenario, [c for c in CASES if not sys.argv[1:] or c[1] in sys.argv]):
            print('PASS', line)
    print(f'Finished in {time.monotonic() - began:.1f}s')
