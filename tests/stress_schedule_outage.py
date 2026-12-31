"""Hang one executor while a healthy pipeline shares the only run slot, then recover it and look for repeated effects."""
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

from stress_chaos import BIN, LOADER, PIPELINE as HEALTHY, RELAY, alive, wait

STUCK = 'stuck_sales'
# The hung host accepts the connection and never answers. It exits with its controller.
HANG = '''with open({calls!r}, 'a') as f:
    print(args[0], args[4], os.getpid(), file=f)
if args[0] == 'stuck-worker':
    if not os.path.exists({repaired!r}):
        os.read(0, 1)
        os._exit(1)
    args[0] = 'chaos-worker'
'''


def exercise(role, base):
    controller, remote, tools, state, temp = (base / n for n in ('controller', 'remote', 'bin', 'state', 'tmp'))
    for folder in (controller, remote, tools, state, temp):
        folder.mkdir(mode=0o700)
    sink, calls, repaired = base / 'effects', base / 'calls', base / 'repaired'
    # Only the relay is on PATH, so a real ssh client can never be reached.
    common = dict(PATH=str(tools), TMPDIR=str(temp), TZ='UTC', PIPELARK_PYTHON=sys.executable)
    relay = RELAY.format(python=sys.executable, binary=str(BIN), link=str(base / 'link.json'),
                         env=dict(common, HOME=str(remote)))
    assert relay.count('assert args[:3]') == 1, 'The shared relay changed'
    (tools / 'ssh').write_text(relay.replace(
        'assert args[:3]', HANG.format(calls=str(calls), repaired=str(repaired)) + 'assert args[:3]'))
    (tools / 'ssh').chmod(0o700)
    project = controller / 'project'
    env = dict(common, HOME=str(controller), PIPELARK_STATE_DIR=str(state / 'history'),
               PIPELARK_SCHEDULE_FILE=str(state / 'schedule.json'), PIPELARK_BIND='127.0.0.1:0',
               PIPELARK_MAX_RUNS='1', PIPELARK_DEFAULT_EXECUTOR='pool', PIPELARK_EXECUTORS=json.dumps({
                   pool: [dict(host=host, project=str(remote / 'project'))]
                   for pool, host in (('pool', 'chaos-worker'), ('stuck', 'stuck-worker'))}))
    subprocess.run([BIN, 'init', project], env=env, check=True, capture_output=True, timeout=10)
    (project / 'data_loaders/orders.py').write_text(LOADER.format(sink=str(sink)))
    metadata = (project / 'pipelines' / HEALTHY / 'metadata.yaml').read_text()
    (project / 'pipelines' / STUCK).mkdir()
    (project / 'pipelines' / STUCK / 'metadata.yaml').write_text(
        metadata.replace(f'uuid: {HEALTHY}', f'uuid: {STUCK}', 1) + 'pipelark_executor: stuck\n')
    shutil.copytree(project, remote / 'project')

    now = int(time.time() // 60)
    # The hung pipeline has the oldest minute, so it is always first in line.
    lost, *minutes = range(now - 12, now - 8)
    schedule = state / 'schedule.json'
    schedule.write_text(json.dumps({pipeline: dict(
        enabled=True, days=list(range(7)), parameters={}, last=now,
        # Half a day away, so the exercise never comes due by itself.
        times=[time.strftime('%H:%M', time.gmtime((now - 720) * 60))],
        queue=dict(checked_through=now, pending=pending)) for pipeline, pending in ((HEALTHY, minutes), (STUCK, [lost]))}))
    schedule.chmod(0o600)
    processes = {}

    def start(name, role, ready):
        log = base / (name + '.log')
        with log.open('w') as err:
            processes[name] = subprocess.Popen([BIN, 'serve', project], stdin=subprocess.DEVNULL, stdout=err,
                                               stderr=err, env=dict(env, PIPELARK_ROLE=role))
        wait(lambda: ready in log.read_text(), f'{name}: {ready}')
        return log.read_text()

    def rows(path):
        return [tuple(line.split()) for line in path.read_text().splitlines()] if path.exists() else []

    def connections(pipeline):
        return [int(pid) for _, name, pid in rows(calls) if name == pipeline]

    def queue(pipeline):
        return json.loads(schedule.read_text())[pipeline]['queue']

    def settled(pipeline, last):
        q = queue(pipeline)
        return q.get('last_accepted') == last and q['last_uncertain'] is None and not q['pending']

    def history():
        connection = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        connection.request('GET', '/api/history', headers={'X-Pipelark': 'studio'})
        response = connection.getresponse()
        body = response.read()
        connection.close()
        assert response.status == 200, (response.status, body)
        return [(e['pipeline'], e['state'], e['scheduled_minute']) for e in reversed(json.loads(body)['events'])]

    def delivered(pipeline, chosen):
        return [(pipeline, outcome, minute) for minute in chosen for outcome in ('running', 'completed')]

    try:
        text = start('studio', role, 'Pipe Studio ready at')
        port = int(text.split('http://127.0.0.1:', 1)[1].split()[0])
        if role == 'web':
            start('scheduler', 'scheduler', 'Scheduler')
        hung, = wait(lambda: connections(STUCK), 'the hung connection')
        began = time.monotonic()
        wait(lambda: settled(HEALTHY, minutes[-1]), 'the healthy pipeline', 28)
        drained = time.monotonic() - began
        # Same first connection, still open: the healthy starts did not wait for its timeout.
        assert alive(hung) and connections(STUCK) == [hung], rows(calls)
        waiting = queue(STUCK)
        assert waiting['pending'] == [lost] and 'preflight_error' not in waiting, waiting
        assert history() == delivered(HEALTHY, minutes), history()
        assert [(int(r[0]), r[2]) for r in rows(sink)] == [
            (m, step) for m in minutes for step in ('first', 'last')], rows(sink)

        os.kill(hung, signal.SIGKILL)
        wait(lambda: 'preflight_error' in queue(STUCK), 'the recorded failure')
        failed = queue(STUCK)
        assert failed['preflight_error'] == 'Remote worker unavailable', failed
        assert failed['pending'] == [lost] and failed['last_uncertain'] is None, failed
        assert failed['retry_at'] - failed['last_attempt_at'] == 30, failed
        # Repair at once. The wait must still be honored, then end without an operator.
        repaired.touch()
        wait(lambda: len(connections(STUCK)) > 1, 'the retry', 45)
        assert time.time() >= failed['retry_at'], 'The retry ignored its wait'
        wait(lambda: settled(STUCK, lost), 'the recovered pipeline')

        # Longer than one full five-second scheduling pass.
        time.sleep(5.5)
        effects = rows(sink)
        order = [*minutes, lost]
        assert [(int(r[0]), r[2]) for r in effects] == [
            (m, step) for m in order for step in ('first', 'last')], 'Late or repeated effect: ' + str(effects)
        assert len({r[1] for r in effects}) == len(order), 'Expected one partition per minute: ' + str(effects)
        assert history() == delivered(HEALTHY, minutes) + delivered(STUCK, [lost]), history()
        assert (len(connections(HEALTHY)), len(connections(STUCK))) == (len(minutes), 2), rows(calls)
        for q in map(queue, (HEALTHY, STUCK)):
            assert (q['dropped'], q['cancelled'], q['last_rejected']) == (0, 0, None), q
            assert 'preflight_error' not in q and 'retry_at' not in q, q
        return (f'{role}: {len(minutes)} healthy minutes in {drained:.1f}s beside a hung executor, '
                'one slot, recovered minute delivered once')
    except BaseException:
        for log in (*base.glob('*.log'), calls, sink, schedule):
            print(f'--- {role}/{log.name}\n{log.read_text() if log.exists() else "(missing)"}', file=sys.stderr)
        raise
    finally:
        # Workers sit behind the relay and exit when its input closes.
        for process in processes.values():
            process.kill()
            process.wait(timeout=5)


def scenario(role):
    with TemporaryDirectory(prefix='pipelark-outage-') as tmp:
        return exercise(role, Path(tmp).resolve())


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    if not BIN.is_file():
        raise SystemExit(f'Build first or set PIPELARK_BIN. Missing {BIN}')
    began = time.monotonic()
    with ThreadPoolExecutor() as pool:
        for line in pool.map(scenario, ('combined', 'web')):
            print('PASS', line)
    print(f'Finished in {time.monotonic() - began:.1f}s')
