"""Send SIGTERM to a combined Studio during a run, then check that it ends once and nothing new starts."""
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


def exercise(base):
    state, temp = base / 'state', base / 'tmp'
    for folder in (state, temp):
        folder.mkdir(mode=0o700)
    sink, gate, project, schedule = base / 'effects', base / 'gate', base / 'project', state / 'schedule.json'
    # A clean environment, so no executor, alert or credential setting is inherited.
    env = dict(PATH=os.defpath, HOME=str(base), TMPDIR=str(temp), TZ='UTC', PIPELARK_PYTHON=sys.executable,
               PIPELARK_STATE_DIR=str(state / 'history'), PIPELARK_SCHEDULE_FILE=str(schedule),
               PIPELARK_BIND='127.0.0.1:0', PIPELARK_MAX_RUNS='2', PIPELARK_ROLE='combined', PIPELARK_DRAIN_SECONDS='30')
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
    schedule.write_text(json.dumps({pipeline: dict(
        enabled=True, days=list(range(7)), parameters={}, last=now,
        # Half a day away, so the exercise never comes due by itself.
        times=[time.strftime('%H:%M', time.gmtime((now - 720) * 60))],
        queue=dict(checked_through=now, pending=[minute], **retry)) for pipeline, minute, retry in (
            (ACTIVE, first, {}),
            (QUEUED, held, dict(last_attempt_at=seconds, retry_at=due, preflight_error='Remote worker unavailable')))}))
    schedule.chmod(0o600)
    processes = []

    def start():
        log = base / f'studio-{len(processes)}.log'
        with log.open('w') as err:
            processes.append(subprocess.Popen([BIN, 'serve', project], stdin=subprocess.DEVNULL,
                                              stdout=err, stderr=err, env=env))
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

    def manual_start():
        connection = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        try:
            connection.request('POST', f'/_pipelark/run/{QUEUED}', '{}',
                               {'X-Pipelark': 'run', 'Content-Type': 'application/json'})
            return connection.getresponse().status
        except ConnectionError:
            return None  # The listener is already closed.
        finally:
            connection.close()

    try:
        studio, port = start()
        wait(effects, 'the first effect')
        block = int(effects()[0][3])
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
        status = manual_start()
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
        return f'the active run ended once in a {drained:.1f}s drain, the queued start waited for the restart'
    except BaseException:
        for log in (*sorted(base.glob('*.log')), sink, schedule):
            print(f'--- {log.name}\n{log.read_text() if log.exists() else "(missing)"}', file=sys.stderr)
        raise
    finally:
        # Workers exit with their controller.
        for process in processes:
            process.kill()
            process.wait(timeout=5)


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    if not BIN.is_file():
        raise SystemExit(f'Build first or set PIPELARK_BIN. Missing {BIN}')
    began = time.monotonic()
    with TemporaryDirectory(prefix='pipelark-shutdown-') as tmp:
        print('PASS', exercise(Path(tmp).resolve()))
    print(f'Finished in {time.monotonic() - began:.1f}s')
