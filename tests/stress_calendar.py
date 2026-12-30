"""Calendar rules across CLI, both MCP transports and a Studio restart."""
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from stress_operations import server, wait

pipeline = 'daily_sales'
with TemporaryDirectory() as tmp:
    home = Path(tmp)
    config = {'TZ':'UTC'}
    with server(home, 'write', config=config) as (cli, mcp, bridge):
        saved = cli('schedules.get', pipeline)['settings']
        saved.update(days=[], times=['09:05'], enabled=False)
        cli('schedules.set', pipeline, input=dict(saved, schedule_name='A'*97), fail=True)
        saved['schedule_name'] = 'Fechamento diário'
        for rule in [dict(kind='monthly', day=0), dict(kind='monthly', day=32),
                     dict(kind='interval', every=0, start='2028-02-29'),
                     dict(kind='interval', every=2, start='2027-02-29')]:
            mcp('schedules.set', pipeline, input=dict(saved, calendar=rule), fail=True)
        for client,rule in [(cli,dict(kind='monthly', day=29)), (mcp,dict(kind='last_day')),
                            (bridge,dict(kind='interval', every=2, start='2028-02-29'))]:
            client('schedules.set',pipeline,input=dict(saved,calendar=rule))
            saved = cli('schedules.get',pipeline)['settings']
            assert saved['calendar'] == rule
            assert bridge('schedules.get',pipeline)['settings'] == saved
            cli('schedules.set',pipeline,input=dict(saved,days=[1]),fail=True)
    with server(home,'write',restore=True,config=config) as (cli, mcp, bridge):
        assert mcp('schedules.get',pipeline)['settings'] == saved
    # Replay a real missed minute. Yesterday's start must not have triggered today.
    slot = datetime.now(timezone.utc) - timedelta(minutes=3)
    minute = int(slot.timestamp()//60)
    state = home / 'settings/schedules.json'
    for days, expected in [(1,0),(2,1)]:
        rule = dict(kind='interval',every=2,start=(slot.date()-timedelta(days=days)).isoformat())
        state.write_text(json.dumps({pipeline:dict(saved,enabled=True,calendar=rule,
            times=[slot.strftime('%H:%M')],queue=dict(checked_through=minute-1))}))
        snapshot = state.read_bytes()
        with server(home,'write',restore=True,config=config) as (cli,mcp,bridge):
            wait(lambda: cli('schedules.get',pipeline)['queue']['checked_through'] >= minute)
            if expected:
                wait(lambda: any(e['state']=='completed' for e in cli('runs.history')['events']))
            events = cli('runs.history')['events']
            assert [e['scheduled_minute'] for e in events] == [minute]*(2*expected)
            if expected:
                assert events == mcp('runs.history')['events'] == bridge('runs.history')['events']
                assert events[0]['started_ms'] == events[1]['started_ms']
                for e in events:
                    assert e['schedule_name'] == 'Fechamento diário'
                    assert e['schedule_delay_ms'] == e['started_ms'] - minute * 60000 >= 180000
                    assert e['schedule_elapsed_ms'] == e['schedule_delay_ms'] + e['duration_ms']
    # A restored queue can predate the earliest event still retained.
    stale = json.loads(snapshot)
    stale[pipeline]['last'] = minute
    stale[pipeline]['queue'].update(checked_through=minute, pending=[minute-1, minute])
    state.write_text(json.dumps(stale))
    with server(home, 'write', restore=True, config=config) as (cli, mcp, bridge):
        wait(lambda: cli('schedules.get', pipeline)['queue']['review_minute'] == minute-1)
        assert mcp('schedules.get', pipeline)['queue']['pending'] == [minute]
        assert bridge('runs.history')['events'] == events
    state.write_bytes(snapshot)
    with server(home, 'write', restore=True, config=config) as (cli, mcp, bridge):
        wait(lambda: cli('schedules.get', pipeline)['queue']['review_minute'] == minute)
        report = mcp('schedules.get', pipeline)
        assert report['queue']['pending'] == []
        cli('runs.start', pipeline, fail=True)
        bridge('schedules.set', pipeline, input=dict(report['settings'], acknowledge_minute=minute, schedule_name='Morning'))
        assert cli('schedules.get', pipeline)['queue']['last_uncertain'] is None
        assert cli('schedules.get', pipeline)['settings']['schedule_name'] == 'Morning'
        assert mcp('runs.history')['events'] == events
        current = cli('schedules.get', pipeline)['settings']
        mcp('schedules.set', pipeline, input=dict(current, schedule_name=''))
        assert 'schedule_name' not in bridge('schedules.get', pipeline)['settings']
        assert 'schedule_name' not in json.loads(state.read_text())[pipeline]
    history, = (home / '.local/state/pipelark/history').glob('*.json')
    legacy = json.loads(history.read_text())
    noise = [dict(legacy[0], pipeline='other', partition=f'other_{i}') for i in range(51)]
    history.write_text(json.dumps(noise + legacy))
    with server(home, 'write', restore=True, config=config) as clients:
        for client in clients:
            assert all(e['pipeline'] == 'other' for e in client('runs.history')['events'])
            assert client('runs.history', pipeline, input={'scheduled_minute': minute})['events'] == events
            assert not client('runs.history', pipeline, input={'scheduled_minute': minute-1})['events']
    print('PASS scheduled history filters before the recent event limit')
    for event in legacy:
        for key in ('schedule_name', 'started_ms', 'schedule_delay_ms', 'schedule_elapsed_ms', 'worker_usage'):
            del event[key]
    history.write_text(json.dumps(legacy))
    state.write_bytes(snapshot)
    with server(home, 'write', restore=True, config=config) as (cli, mcp, bridge):
        wait(lambda: cli('schedules.get', pipeline)['queue']['review_minute'] == minute)
        restored = bridge('runs.history')['events']
        assert len(restored) == 2 and restored[0]['partition'] == events[0]['partition']
        assert all(e['schedule_name'] is None and e['started_ms'] is None and e['schedule_elapsed_ms'] is None
                   and e['schedule_delay_ms'] is None and e['worker_usage'] is None for e in restored)
    with server(home, 'write', restore=True, config=dict(config, PIPELARK_HISTORY_MAX_EVENTS='1')) as (cli, mcp, _):
        cli('pipelines.create', 'other')
        mcp('runs.start', 'other')
        wait(lambda: cli('runs.status', 'other').get('state') == 'completed')
        remaining = cli('runs.history')['events']
        assert len(remaining) == 1 and remaining[0]['pipeline'] == 'other'
    state.write_bytes(snapshot)
    with server(home, 'write', restore=True, config=config) as (cli, mcp, bridge):
        wait(lambda: mcp('schedules.get', pipeline)['queue']['review_minute'] == minute)
        bridge('runs.start', pipeline, fail=True)
        assert cli('runs.history')['events'] == remaining
        settings = cli('schedules.get', pipeline)['settings']
        cli('schedules.set', pipeline, input=dict(settings, acknowledge_minute=minute))
        bridge('runs.start', pipeline)
        wait(lambda: cli('runs.status', pipeline).get('state') == 'completed')
        manual = [e for e in mcp('runs.history')['events'] if e['pipeline'] == pipeline]
        assert len(manual) == 2 and all(e['schedule_name'] is None for e in manual)
    print('PASS schedule names survive renaming and stay off manual runs')
    print('PASS queue-only restore after retention removed both scheduled events')
    print('PASS legacy history preserves replay protection without inventing timings')
    print('PASS restored schedule held and released without a second partition')
    print('PASS calendar validation, cross-client persistence, skipped day and restart catch-up')
