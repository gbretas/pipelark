"""Signal a combined Studio during a run. It must end once, or stay held without repeating if cut short."""
from concurrent.futures import ThreadPoolExecutor
import http.client
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

from stress_chaos import BIN, LOADER, PIPELINE as ACTIVE, alive, wait

QUEUED = 'queued_sales'
TICK = 5  # Seconds between scheduling passes.
LIMIT = 2  # Drain seconds when the limit cuts the run.
STOP = 2  # Seconds Studio may add to stop a run it no longer waits for.

# Stands in for PostgreSQL history. Recording the interruption then needs a live async runtime,
# which local history does not, so an exit that records too late hangs here as it would in production.
# With `stall`, the server never answers the interruption. The client leaves without recording it when
# Studio does, or after 30s, well past the 7s Studio allows a history query.
PSQL = '''#!{python} -IS
import json, os, sys, time
values = dict(value.split('=', 1) for flag, value in zip(sys.argv, sys.argv[1:]) if flag == '-v')
sql = sys.stdin.read()
if sql.startswith('INSERT INTO public.pipelark_events'):
    if {stall} and json.loads(values['event'])['state'] == 'cancelled':
        with open({events!r} + '.stalled', 'a') as out:
            print(values['event'], file=out)
        studio, end = os.getppid(), time.monotonic() + 30
        while os.getppid() == studio and time.monotonic() < end:
            time.sleep(.05)
        sys.exit(2)
    with open({events!r}, 'a') as out:
        print(values['event'], file=out)
    sys.exit()
rows = [json.loads(line) for line in open({events!r})] if os.path.exists({events!r}) else []
if 'AS latest' in sql:
    print(json.dumps({{row['pipeline']: row['scheduled_minute'] for row in rows}}))
else:
    assert 'AS recent' in sql, sql
    print(json.dumps(rows[::-1]))
'''


def exercise(cut, base):
    state, temp, tools = base / 'state', base / 'tmp', base / 'bin'
    for folder in (state, temp, tools):
        folder.mkdir(mode=0o700)
    stall = cut == 'slow history'
    sink, gate, project, schedule = base / 'effects', base / 'gate', base / 'project', state / 'schedule.json'
    # A clean environment, so no executor, alert or credential setting is inherited.
    env = dict(PATH=os.defpath, HOME=str(base), TMPDIR=str(temp), TZ='UTC', PIPELARK_PYTHON=sys.executable,
               PIPELARK_STATE_DIR=str(state / 'history'), PIPELARK_SCHEDULE_FILE=str(schedule),
               PIPELARK_BIND='127.0.0.1:0', PIPELARK_MAX_RUNS='2', PIPELARK_ROLE='combined',
               PIPELARK_DRAIN_SECONDS=str(LIMIT if cut == 'limit' or stall else 30))
    if cut:
        psql = tools / 'psql'
        psql.write_text(PSQL.format(python=sys.executable, events=str(base / 'events'), stall=stall))
        psql.chmod(0o700)
        env.update(PATH=f'{tools}:{os.defpath}', PIPELARK_PG_SERVICE='synthetic')
    subprocess.run([BIN, 'init', project], env=env, check=True, capture_output=True, timeout=10)
    # The first run lasts until the gate opens. Later runs do not wait.
    loader = LOADER.format(sink=str(sink))
    assert loader.count('time.sleep(3)') == 1, 'The shared loader changed'
    (project / 'data_loaders/orders.py').write_text(
        loader.replace('time.sleep(3)', f'while not os.path.exists({str(gate)!r}): time.sleep(.05)'))
    metadata = (project / 'pipelines' / ACTIVE / 'metadata.yaml').read_text()
    (project / 'pipelines' / QUEUED).mkdir()
    (project / 'pipelines' / QUEUED / 'metadata.yaml').write_text(
        metadata.replace(f'uuid: {ACTIVE}', f'uuid: {QUEUED}', 1))

    seconds = int(time.time())
    now, due = seconds // 60, seconds + 8
    first, held = now - 12, now - 11
    # The second pipeline has a free slot and comes due only after the signal.
    queues = (
        (ACTIVE, [first], {}),
        (QUEUED, [held], dict(last_attempt_at=seconds, retry_at=due, preflight_error='Remote worker unavailable')))
    if cut:
        # The next minute of the same pipeline must wait behind the interrupted one.
        queues = ((ACTIVE, [first, held], {}),)
    schedule.write_text(json.dumps({pipeline: dict(
        enabled=True, days=list(range(7)), parameters={}, last=now,
        # Half a day away, so the exercise never comes due by itself.
        times=[time.strftime('%H:%M', time.gmtime((now - 720) * 60))],
        queue=dict(checked_through=now, pending=pending, **retry)) for pipeline, pending, retry in queues}))
    schedule.chmod(0o600)
    processes = []

    def start():
        log = base / f'studio-{len(processes)}.log'
        with log.open('w') as err:
            processes.append(subprocess.Popen([BIN, 'serve', project], stdin=subprocess.DEVNULL,
                                              stdout=err, stderr=err, env=env, start_new_session=True))
        wait(lambda: 'Pipe Studio ready at' in log.read_text(), 'Studio')
        return processes[-1], int(log.read_text().split('http://127.0.0.1:', 1)[1].split()[0])

    def effects():
        return [tuple(line.split()) for line in sink.read_text().splitlines()] if sink.exists() else []

    def steps():
        return [(int(r[0]), r[2]) for r in effects()]

    def queue(pipeline):
        return json.loads(schedule.read_text())[pipeline]['queue']

    def settled(pipeline, minute):
        q = queue(pipeline)
        return (q['last_accepted'], q['last_uncertain'], q['pending']) == (minute, None, [])

    def history():
        # Read from disk by the CLI, so it also works with Studio stopped.
        output = subprocess.check_output([BIN, 'history', project], env=env, timeout=10)
        return [(e['pipeline'], e['state'], e['scheduled_minute']) for e in reversed(json.loads(output)['events'])]

    def delivered(pipeline, minute):
        return [(pipeline, outcome, minute) for outcome in ('running', 'completed')]

    def call(method, path, payload=None):
        connection = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        try:
            connection.request(method, path, None if payload is None else json.dumps(payload),
                               {'X-Pipelark': 'run' if method == 'POST' else 'studio',
                                'Content-Type': 'application/json'})
            response = connection.getresponse()
            return response.status, response.read()
        except ConnectionError:
            return None, b''  # The listener is already closed.
        finally:
            connection.close()

    def interrupt():
        # Ctrl+C reaches the whole foreground process group, not only Studio.
        os.killpg(studio.pid, signal.SIGINT)

    # An interruption that history never confirmed must still hold the minute for review.
    interrupted = [(ACTIVE, outcome, first) for outcome in (('running',) if stall else ('running', 'cancelled'))]

    def held_once():
        assert steps() == [(first, 'first')], 'Late or repeated effect: ' + str(effects())
        assert history() == interrupted, history()
        q = queue(ACTIVE)
        assert (q['last_uncertain'], q['pending']) == (first, [held]), q

    try:
        studio, port = start()
        wait(effects, 'the first effect')
        block = int(effects()[0][3])
        if cut:
            interrupt()
            signalled, allowed = time.monotonic(), LIMIT + STOP
            least = LIMIT + STOP if stall else LIMIT if cut == 'limit' else 0
            if cut == 'second signal':
                time.sleep(1)
                assert studio.poll() is None, f'The first SIGINT ended Studio with {studio.returncode}'
                assert alive(block), 'The first SIGINT interrupted the active block'
                interrupt()
                signalled, allowed = time.monotonic(), STOP
            try:
                studio.wait(timeout=allowed + 3)
            except subprocess.TimeoutExpired:
                raise AssertionError(f'{cut}: Studio still running {allowed + 3}s after the signal') from None
            took = time.monotonic() - signalled
            assert studio.returncode == 0, f'Expected a clean exit, got {studio.returncode}'
            assert took >= least, f'Studio left after {took:.1f}s, before its {least}s limit'
            if stall:
                # Proves the forced exit ran, and that the operator is told which run to check.
                log = (base / 'studio-0.log').read_text()
                assert f'Stop unconfirmed. Runs in progress: {ACTIVE}.' in log, 'The stop was reported as confirmed'
                attempts = (base / 'events.stalled').read_text().splitlines()
                assert len(attempts) == 1, f'Expected one attempt to record the interruption, got {len(attempts)}'
            wait(lambda: not alive(block), 'the block process to stop', 2)
            # From here a surviving or repeated block would reach its last effect.
            gate.touch()
            held_once()

            studio, port = start()
            # Longer than one full scheduling pass.
            time.sleep(TICK + .5)
            held_once()
            route = f'/api/schedule/{ACTIVE}'
            status, body = call('GET', route)
            assert status == 200, (status, body)
            view = json.loads(body)
            assert view['queue']['review_minute'] == first, view
            status, body = call('PUT', route, dict(view['settings'], acknowledge_minute=first))
            assert status == 204, (status, body)
            wait(lambda: settled(ACTIVE, held), 'the next minute after the review')
            assert steps() == [(first, 'first'), (held, 'first'), (held, 'last')], effects()
            assert history() == interrupted + delivered(ACTIVE, held), history()
            return f'{cut}: stopped in {took:.1f}s, held for review, never repeated, next minute delivered once'

        time.sleep(max(0, due - 1 - time.time()))
        assert time.time() < due, 'Setup was too slow: the queued start came due before the signal'
        assert steps() == [(first, 'first')], effects()

        studio.send_signal(signal.SIGTERM)
        signalled = time.monotonic()
        # Long enough for one full scheduling pass after the queued start comes due.
        time.sleep(due + TICK + .5 - time.time())
        assert studio.poll() is None, f'Studio exited with {studio.returncode} before its run finished'
        assert alive(block), 'The active block was interrupted'
        assert steps() == [(first, 'first')], 'A scheduled run started after the signal: ' + str(effects())
        status, _ = call('POST', f'/_pipelark/run/{QUEUED}', {})
        assert status in (None, 409, 503), f'Expected a refused manual run after the signal, got {status}'

        gate.touch()
        try:
            studio.wait(timeout=15)
        except subprocess.TimeoutExpired:
            raise AssertionError('Studio did not stop after its last run') from None
        drained = time.monotonic() - signalled
        assert studio.returncode == 0, f'Expected a clean exit, got {studio.returncode}'
        assert not alive(block), 'The block process outlived Studio'
        assert steps() == [(first, 'first'), (first, 'last')], effects()
        assert history() == delivered(ACTIVE, first), history()
        assert settled(ACTIVE, first), queue(ACTIVE)
        q = queue(QUEUED)
        # A refused start must stay queued, neither rejected nor held for review.
        assert (q['pending'], q['last_accepted'], q['last_rejected'], q['last_uncertain']) == (
            [held], None, None, None), q

        studio, port = start()
        wait(lambda: settled(QUEUED, held), 'the queued start after the restart')
        # Longer than one full scheduling pass.
        time.sleep(TICK + .5)
        assert steps() == [(m, step) for m in (first, held) for step in ('first', 'last')], (
            'Late or repeated effect: ' + str(effects()))
        assert len({r[1] for r in effects()}) == 2, 'Expected one partition per minute: ' + str(effects())
        assert history() == delivered(ACTIVE, first) + delivered(QUEUED, held), history()

        # With nothing to drain, Studio must not sit out its deadline.
        studio.send_signal(signal.SIGTERM)
        try:
            studio.wait(timeout=5)
        except subprocess.TimeoutExpired:
            raise AssertionError('An idle Studio did not stop within 5s') from None
        assert studio.returncode == 0, f'Expected a clean idle exit, got {studio.returncode}'
        return f'drain: the active run ended once in a {drained:.1f}s drain, the queued start waited for the restart'
    except BaseException:
        for log in (*sorted(base.glob('*.log')), sink, schedule):
            print(f'--- {cut or "drain"}/{log.name}\n{log.read_text() if log.exists() else "(missing)"}', file=sys.stderr)
        raise
    finally:
        # Workers exit with their controller.
        for process in processes:
            process.kill()
            process.wait(timeout=5)


def scenario(cut):
    with TemporaryDirectory(prefix='pipelark-shutdown-') as tmp:
        return exercise(cut, Path(tmp).resolve())


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    if not BIN.is_file():
        raise SystemExit(f'Build first or set PIPELARK_BIN. Missing {BIN}')
    began = time.monotonic()
    with ThreadPoolExecutor() as pool:
        for line in pool.map(scenario, (None, 'limit', 'second signal', 'slow history')):
            print('PASS', line)
    print(f'Finished in {time.monotonic() - began:.1f}s')
