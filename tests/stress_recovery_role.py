"""Restore a stale queue after the original controller committed its delivery."""
import json
import os
from pathlib import Path
from shutil import copytree
import sqlite3
import subprocess
from tempfile import TemporaryDirectory
import time

from stress_operations import BIN, server, wait


def exercise(base):
    home, origin = base / 'controller', base / 'origin.git'
    home.mkdir(mode=0o700)
    root = home / 'project'
    pipeline = 'daily_sales'
    config = dict(GIT_ALLOW_PROTOCOL='file', GIT_CONFIG_GLOBAL=os.devnull,
                  GIT_CONFIG_NOSYSTEM='1', PIPELARK_GIT_BRANCH='dev', TZ='UTC',
                  GIT_AUTHOR_NAME='Demo', GIT_AUTHOR_EMAIL='demo@example.invalid',
                  GIT_COMMITTER_NAME='Demo', GIT_COMMITTER_EMAIL='demo@example.invalid')
    env = dict(config, HOME=str(home), PATH=os.environ['PATH'])

    def git(*args):
        return subprocess.run(['git', *args], cwd=root, env=env, text=True, timeout=10,
                              check=True, capture_output=True).stdout.strip()

    sink = base / 'destination.db'
    with sqlite3.connect(sink) as db:
        db.execute('CREATE TABLE deliveries (batch INTEGER, partition TEXT)')

    def deliveries():
        with sqlite3.connect(sink) as db:
            return db.execute('SELECT * FROM deliveries ORDER BY rowid').fetchall()

    subprocess.run([BIN, 'init', root], env=env, check=True, capture_output=True)
    loader = root / 'data_loaders/orders.py'
    loader.write_text(f'''@data_loader
def orders(*, batch, execution_partition):
    import sqlite3
    with sqlite3.connect({str(sink)!r}) as db:
        db.execute("INSERT INTO deliveries VALUES (?, ?)", (batch, execution_partition))
    return {{"orders": [{{"customer": "A", "amount": 42}}]}}
''')
    git('init', '-b', 'dev')
    git('add', '.')
    git('commit', '-m', 'feat: seed')
    git('clone', '--bare', '.', str(origin))
    git('remote', 'add', 'origin', str(origin))
    first = git('rev-parse', 'HEAD')
    subprocess.run([BIN, 'sync', root, 'dev'], env=env, check=True, capture_output=True)
    schedule = home / 'settings/schedules.json'
    schedule.parent.mkdir(mode=0o700)
    minute = int(time.time() // 60) - 5
    schedule.write_text(json.dumps({pipeline: dict(
        enabled=True, times=[time.strftime('%H:%M', time.gmtime(minute * 60))],
        days=list(range(7)), parameters={'batch': 1}, last=minute, hold_on_failure=True,
        queue=dict(checked_through=minute, pending=[minute]))}))
    schedule.chmod(0o600)
    snapshot = copytree(home, base / 'snapshot')
    with server(home, 'write', restore=True, config=config) as (cli, _, _):
        wait(lambda: any(e['state'] == 'completed' and e['scheduled_minute'] == minute
                         and e['revision'] == first for e in cli('runs.history')['events']))
    committed = deliveries()
    assert len(committed) == 1 and committed[0][0] == 1
    loader.write_text(loader.read_text() + '# next revision\n')
    git('commit', '-am', 'feat: update loader')
    git('push', 'origin', 'dev')
    second = git('rev-parse', 'HEAD')
    assert first != second
    home.rename(base / 'offline')
    copytree(snapshot, home)
    # No history or minute files survived. Review only through the old writer's last minute.
    restored = json.loads(schedule.read_text())
    restored[pipeline].update(last=minute+1, queue=dict(checked_through=minute+1, pending=[minute, minute+1]))
    schedule.write_text(json.dumps(restored))
    guarded = dict(config, PIPELARK_REVIEW_THROUGH_MINUTE=str(minute))
    with server(home, 'write', restore=True, config=guarded) as (cli, mcp, bridge):
        wait(lambda: cli('schedules.get', pipeline)['queue']['review_minute'] == minute)
        report = bridge('schedules.get', pipeline)
        assert report['queue']['pending'] == [minute+1]
        assert not mcp('runs.history')['events'] and deliveries() == committed
        release = dict(report['settings'], acknowledge_minute=minute)
        for request in (cli, mcp, bridge):
            request('schedules.set', pipeline, input=dict(release, expected_pending=[]), fail=True)
        assert cli('schedules.get', pipeline) == report and deliveries() == committed
        mcp('schedules.set', pipeline, input=dict(release, expected_pending=report['queue']['pending']))
    with server(home, 'write', restore=True, config=guarded) as (cli, _, _):
        wait(lambda: any(e['state'] == 'completed' and e['scheduled_minute'] == minute+1
                         for e in cli('runs.history')['events']))
        completed, = [e for e in cli('runs.history')['events'] if e['state'] == 'completed']
        assert deliveries() == committed + [(1, completed['partition'])]
        print('Full rewind held the old minute and delivered only the next scheduled partition.')
    committed = deliveries()
    home.rename(base / 'reviewed')
    copytree(snapshot, home)
    start = time.monotonic()
    recovery = dict(config, PIPELARK_ROLE='recovery', PIPELARK_GIT_WRITE='1')
    with server(home, 'write', restore=True, config=recovery) as (cli, mcp, bridge):
        assert cli('pipelines.list')['role'] == 'recovery'
        assert not mcp('runs.history')['events']
        status = bridge('runs.status', pipeline)
        assert status['sync']['revision'] == first and status['role'] == 'recovery'
        assert status['editing_locked']
        saved = mcp('schedules.get', pipeline)
        assert saved['queue']['depth'] == 1 and saved['settings']['enabled']
        for call in (cli, mcp, bridge):
            call('runs.start', pipeline, revision=first, fail=True)
            call('git.sync', fail=True)
            call('schedules.set', pipeline, input=saved['settings'], fail=True)
            call('schedules.set', pipeline, input=dict(saved['settings'], enabled=False,
                                                       expected_pending=[minute-1]), fail=True)
        assert cli('schedules.get', pipeline) == saved
        pause = dict(saved['settings'], enabled=False, expected_pending=saved['queue']['pending'])
        cli('schedules.set', pipeline, input=dict(pause, parameters={}), fail=True)
        assert deliveries() == committed and git('rev-parse', 'HEAD') == first
        bridge('schedules.set', pipeline, input=pause)
        paused = cli('schedules.get', pipeline)
        assert not paused['settings']['enabled'] and paused['queue']['depth'] == 0
        assert paused['queue']['cancelled'] == 1
    with server(home, 'write', restore=True, config=config) as (cli, mcp, bridge):
        wait(lambda: cli('runs.status', pipeline)['sync']['revision'] == second)
        assert deliveries() == committed and not cli('runs.history')['events']
        cli('runs.start', pipeline, revision=first, fail=True)
        partition = mcp('runs.start', pipeline, revision=second, parameters={'batch': 2})['partition']
        wait(lambda: any(e['state'] == 'completed' and e['revision'] == second
                         for e in bridge('runs.history')['events']))
        assert deliveries() == committed + [(2, partition)]
        assert not cli('schedules.get', pipeline)['settings']['enabled']
        print(f'Restored, reconciled and delivered the next batch in {time.monotonic()-start:.3f}s. '
              'One cancelled start. No duplicate writes.')


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    with TemporaryDirectory() as tmp:
        exercise(Path(tmp))
