"""Recover a stopped, synthetic Studio at its original canonical path."""
from pathlib import Path
from shutil import copytree
from tempfile import TemporaryDirectory
from time import monotonic

from stress_operations import server, wait


def exercise(base):
    home = base / 'original'
    home.mkdir(mode=0o700)
    pipeline = 'daily_sales'
    block = dict(block='orders')
    with server(home, 'write') as (cli, mcp, bridge):
        settings = cli('schedules.get', pipeline)['settings']
        settings.update(enabled=False, times=['05:14'], days=[1, 5], hold_on_failure=True,
                        parameters={'region': 'west'})
        mcp('schedules.set', pipeline, input=settings)
        saved = bridge('schedules.get', pipeline)['settings']
        assert saved['enabled'] is False and saved['parameters'] == settings['parameters']
        source = cli('blocks.show', pipeline, input=block)
        edit = dict(source, code=source['original'] + '\n# restored loader\n')
        cli('blocks.edit', pipeline, input=dict(block, edit=edit))
        for submit in (cli, mcp, bridge):
            partition = submit('runs.start', pipeline)['partition']
            wait(lambda: any(e['partition'] == partition and e['state'] == 'completed'
                             for e in cli('runs.history')['events']))
        history = bridge('runs.history')['events']
        assert len({e['partition'] for e in history}) == 3
    backup = copytree(home, base / 'snapshot')
    relocated = home.rename(base / 'offline')
    with server(relocated, 'write', restore=True) as (cli, _, _):
        assert cli('schedules.get', pipeline)['settings'] == saved
        assert not cli('runs.history')['events'], 'File history is keyed by canonical project path'
    start = monotonic()
    copytree(backup, home)
    with server(home, 'write', restore=True) as (cli, mcp, bridge):
        assert mcp('schedules.get', pipeline)['settings'] == saved
        assert bridge('blocks.show', pipeline, input=block)['original'] == edit['code']
        assert cli('runs.history')['events'] == history
        assert not mcp('runs.active')['runs']
        elapsed = monotonic() - start
        partition = mcp('runs.start', pipeline)['partition']
        wait(lambda: any(e['partition'] == partition and e['state'] == 'completed'
                         for e in bridge('runs.history')['events']))
        events = cli('runs.history')['events']
        assert [e for e in events if e['partition'] != partition] == history
        assert cli('schedules.get', pipeline)['settings'] == saved
        print(f'Restored source, schedule and {len(history)} events in {elapsed:.3f}s. '
              'One new manual partition completed. Schedule still paused.')


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    with TemporaryDirectory() as tmp:
        exercise(Path(tmp))
