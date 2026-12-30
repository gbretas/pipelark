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
    state.write_bytes(snapshot)
    with server(home, 'write', restore=True, config=config) as (cli, mcp, bridge):
        wait(lambda: cli('schedules.get', pipeline)['queue']['review_minute'] == minute)
        report = mcp('schedules.get', pipeline)
        assert report['queue']['pending'] == []
        cli('runs.start', pipeline, fail=True)
        bridge('schedules.set', pipeline, input=dict(report['settings'], acknowledge_minute=minute))
        assert cli('schedules.get', pipeline)['queue']['last_uncertain'] is None
        assert mcp('runs.history')['events'] == events
    print('PASS restored schedule held and released without a second partition')
    print('PASS calendar validation, cross-client persistence, skipped day and restart catch-up')
