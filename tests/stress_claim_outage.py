"""Take claim storage away between two scheduled minutes, then check that the second waits and runs once."""
from concurrent.futures import ThreadPoolExecutor
import http.client
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

from stress_chaos import BIN, LOADER, PIPELINE, wait

ROUTE = f'/api/schedule/{PIPELINE}'
PASS = 5.5  # Longer than one full five-second scheduling pass.


def exercise(fault, base):
    state, temp, claims, offline = (base / n for n in ('state', 'tmp', 'claims', 'claims-offline'))
    for folder in (state, temp, claims):
        folder.mkdir(mode=0o700)
    sink, project, schedule, alerts = base / 'effects', base / 'project', state / 'schedule.json', base / 'alerts.json'
    # There is no password file, so the sender fails before opening a connection and the alert stays queued.
    alerts.write_text(json.dumps(dict(stall_seconds=900, sms=None, smtp={
        'host': '127.0.0.1', 'port': 1, 'tls': 'tls', 'user': 'bot', 'from': 'bot@example.org', 'to': 'ops@example.org'})))
    alerts.chmod(0o600)
    # A clean environment, so no executor, alert or credential setting is inherited.
    env = dict(PATH=os.defpath, HOME=str(base), TMPDIR=str(temp), TZ='UTC', PIPELARK_PYTHON=sys.executable,
               PIPELARK_STATE_DIR=str(state / 'history'), PIPELARK_SCHEDULE_FILE=str(schedule),
               PIPELARK_SCHEDULE_CLAIM_DIR=str(claims), PIPELARK_ALERTS_FILE=str(alerts),
               PIPELARK_BIND='127.0.0.1:0', PIPELARK_ROLE='combined')
    subprocess.run([BIN, 'init', project], env=env, check=True, capture_output=True, timeout=10)
    (project / 'data_loaders/orders.py').write_text(LOADER.format(sink=str(sink)))
    now = int(time.time() // 60)
    first, held = now - 12, now - 11
    schedule.write_text(json.dumps({PIPELINE: dict(
        enabled=True, days=list(range(7)), parameters={}, last=now,
        # Half a day away, so the exercise never comes due by itself.
        times=[time.strftime('%H:%M', time.gmtime((now - 720) * 60))],
        queue=dict(checked_through=now, pending=[first, held]))}))
    schedule.chmod(0o600)
    processes = []

    def start():
        log = base / f'studio-{len(processes)}.log'
        with log.open('w') as err:
            processes.append(subprocess.Popen([BIN, 'serve', project], stdin=subprocess.DEVNULL,
                                              stdout=err, stderr=err, env=env))
        wait(lambda: 'Pipe Studio ready at' in log.read_text(), 'Studio')
        return int(log.read_text().split('http://127.0.0.1:', 1)[1].split()[0])

    def call(path, method='GET', payload=None, expected=200):
        connection = http.client.HTTPConnection('127.0.0.1', port, timeout=5)
        connection.request(method, path, None if payload is None else json.dumps(payload),
                           {'X-Pipelark': 'studio', 'Content-Type': 'application/json'})
        response = connection.getresponse()
        body = response.read()
        connection.close()
        assert response.status == expected, (method, path, response.status, body)
        return json.loads(body) if expected == 200 else None

    def effects():
        return [tuple(line.split()) for line in sink.read_text().splitlines()] if sink.exists() else []

    def queue():
        return json.loads(schedule.read_text())[PIPELINE]['queue']

    def settled():
        q = queue()
        return (q['last_accepted'], q['last_uncertain'], q['pending']) == (held, None, [])

    def alerted():
        return [(a['event']['pipeline'], a['event']['state'])
                for path in (state / 'history').rglob('*.alerts.json') for a in json.loads(path.read_text())]

    def recorded():
        return json.loads((state / f'.pipelark-minutes-{PIPELINE}').read_text())

    def check(folder, minutes):
        """Each of these minutes ran once under its own claim, and no other minute left a trace."""
        rows = effects()
        assert [(int(r[0]), r[2]) for r in rows] == [
            (m, step) for m in minutes for step in ('first', 'last')], 'Missing, late or repeated effect: ' + str(rows)
        # Listing the folder also catches temporary files left by failed attempts.
        found = {path.name: json.loads(path.read_text())['partition'] for path in folder.iterdir()}
        assert found == {f'{r[0]}-{PIPELINE}.claim': r[1] for r in rows}, (found, rows)
        assert len(set(found.values())) == len(minutes), 'Expected one partition per minute: ' + str(found)
        assert recorded() == minutes, recorded()
        events = [(e['state'], e['scheduled_minute']) for e in reversed(call('/api/history')['events'])]
        assert events == [(outcome, m) for m in minutes for outcome in ('running', 'completed')], events

    def waiting():
        """The held minute is queued with its reason, neither rejected nor held for review."""
        q = queue()
        assert (q['pending'], q['last_accepted'], q['last_rejected'], q['last_uncertain'], q['dropped']) == (
            [held], first, None, None, 0), q
        shown = call(ROUTE)['queue']
        assert 'Claim storage unavailable' in (shown['preflight_error'] or ''), shown
        assert str(base) not in shown['preflight_error'], 'The reason exposes a private path'
        assert (shown['depth'], shown['review_minute'], shown['retry_at']) == (1, None, q['retry_at']), shown
        assert alerted() == [(PIPELINE, 'preflight')], 'Expected one alert per incident: ' + str(alerted())
        assert fault != 'missing' or not claims.exists(), 'Studio recreated the missing claim directory'
        check(offline if fault == 'missing' else claims, [first])
        return q

    try:
        port = start()
        wait(effects, 'the first effect')
        # The first minute is already claimed and must finish. Only the next one needs the storage.
        if fault == 'missing':
            claims.rename(offline)
        else:
            claims.chmod(0o500)
        wait(lambda: queue().get('preflight_error'), 'the storage failure to be recorded', 25)
        wait(alerted, 'the alert')
        failed = waiting()
        assert failed['retry_at'] - failed['last_attempt_at'] == 30, failed

        if fault == 'missing':
            # Losing the controller during the outage must not lose the minute, its wait or repeat the alert.
            processes[-1].kill()
            processes[-1].wait(timeout=5)
            port = start()
            time.sleep(PASS)
            assert all(waiting()[key] == failed[key] for key in ('retry_at', 'last_attempt_at')), (queue(), failed)
            offline.rename(claims)
            assert time.time() < failed['retry_at'], 'Setup was too slow: the retry came due before the repair'
            wait(settled, 'the recovered minute', 50)
            assert queue()['last_attempt_at'] >= failed['retry_at'], 'The retry ignored its wait'
            how = 'recovered alone after a restart'
        else:
            wait(lambda: queue().get('retry_at', 0) > failed['retry_at'], 'the second attempt', 45)
            again = waiting()
            assert again['last_attempt_at'] >= failed['retry_at'], 'The retry ignored its wait'
            assert again['retry_at'] - again['last_attempt_at'] == 60, again
            claims.chmod(0o700)
            call(ROUTE, 'PUT', dict(call(ROUTE)['settings'], check_now=True), 204)
            wait(settled, 'the minute released by Check now', 25)
            assert queue()['last_attempt_at'] < again['retry_at'], 'Check now did not end the wait'
            how = 'waited 30s then 60s, recovered with Check now'

        time.sleep(PASS)
        check(claims, [first, held])
        q = queue()
        assert (q['dropped'], q['cancelled'], q['last_rejected'], q['last_uncertain']) == (0, 0, None, None), q
        assert 'preflight_error' not in q and 'retry_at' not in q, q
        assert alerted() == [(PIPELINE, 'preflight')], alerted()
        return f'{fault}: one alert, {how}, each minute delivered once'
    except BaseException:
        for log in (*sorted(base.glob('*.log')), sink, schedule):
            print(f'--- {fault}/{log.name}\n{log.read_text() if log.exists() else "(missing)"}', file=sys.stderr)
        raise
    finally:
        # Workers exit with their controller.
        for process in processes:
            process.kill()
            process.wait(timeout=5)
        if claims.exists():
            claims.chmod(0o700)


def scenario(fault):
    with TemporaryDirectory(prefix='pipelark-claims-') as tmp:
        return exercise(fault, Path(tmp).resolve())


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    if not BIN.is_file():
        raise SystemExit(f'Build first or set PIPELARK_BIN. Missing {BIN}')
    if os.geteuid() == 0:
        raise SystemExit('Run as a regular user. Root can write to a read-only directory')
    began = time.monotonic()
    with ThreadPoolExecutor() as pool:
        for line in pool.map(scenario, ('missing', 'read-only')):
            print('PASS', line)
    print(f'Finished in {time.monotonic() - began:.1f}s')
