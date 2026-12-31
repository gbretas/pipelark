"""Cross-check Studio CLI and MCP operations on synthetic loopback projects."""
from contextlib import contextmanager
import hashlib
import http.client
import json
import os
from pathlib import Path
import secrets
import subprocess
from tempfile import TemporaryDirectory
import time

BIN = Path(os.environ.get('PIPELARK_BIN', 'target/debug/pipelark')).resolve()


@contextmanager
def server(home, mode, *, restore=False, config=None):
    env = dict(PATH=os.environ['PATH'], HOME=str(home), PIPELARK_BIND='127.0.0.1:0',
               PIPELARK_SCHEDULE_FILE=str(home / 'settings/schedules.json'))
    env.update(config or {})
    if mode != 'default':
        env.update(PIPELARK_MCP_OPERATE='1', PIPELARK_MCP_WRITE='1', PIPELARK_MCP_ADMIN='1')
    if not restore:
        (home / 'settings').mkdir(mode=0o700)
    if mode == 'team':
        token = secrets.token_hex(32)
        (home / 'token').write_text(token)
        policy = dict(groups={'one':dict(pipelines=['daily_sales'])}, teams={
            'readers':dict(tokens_sha256=[hashlib.sha256(token.encode()).hexdigest()],
                           grants=[dict(environment='test', group='one', actions=['view'])])})
        (home / 'policy').write_text(json.dumps(policy))
        env.update(PIPELARK_ACCESS_FILE=str(home / 'policy'), PIPELARK_ENVIRONMENT='test')
    if mode == 'operator':
        (home / 'keys').mkdir(mode=0o700)
        (home / 'alerts').write_text('{"stall_seconds":900}')
        (home / 'alerts').chmod(0o600)
        env['PIPELARK_CONNECTIONS'] = json.dumps({'internal':dict(driver='postgresql',env='MISSING_DSN',reuse=True)})
        env.update(PIPELARK_SSH_HOME=str(home / 'keys'), PIPELARK_ALERTS_FILE=str(home / 'alerts'))
    root = home / 'project'
    if not restore:
        subprocess.run([BIN, 'init', root], env=env, check=True, capture_output=True)
    with subprocess.Popen([BIN, 'serve', root], env=env, stderr=subprocess.PIPE, text=True) as proc:
        try:
            line = proc.stderr.readline()
            while line.startswith('Unconfirmed scheduled start for '):
                line = proc.stderr.readline()
            assert 'Pipe Studio ready' in line, line
            port = int(line.rsplit(':', 1)[1])

            client = dict(PATH=env['PATH'], HOME=str(home), PIPELARK_STUDIO_PORT=str(port))
            if mode == 'team':
                client['PIPELARK_TOKEN_FILE'] = str(home / 'token')

            def cli(action, pipeline=None, fail=False, **kwargs):
                args = [BIN, 'studio', action] + ([pipeline] if pipeline else [])
                if kwargs:
                    args.append('--input')
                result = subprocess.run(args, input=json.dumps(kwargs), text=True, timeout=10,
                                        env=client, capture_output=True)
                assert bool(result.returncode) == fail, (args, result.stderr)
                return None if fail else json.loads(result.stdout)

            def mcp(action, pipeline=None, fail=False, **kwargs):
                conn = http.client.HTTPConnection('127.0.0.1', port, timeout=10)
                headers = {'Content-Type':'application/json'}
                if mode == 'team':
                    headers['Authorization'] = 'Bearer ' + token
                if pipeline:
                    kwargs['pipeline'] = pipeline
                payload = dict(jsonrpc='2.0', method='tools/call', id=1,
                               params=dict(name='execute', arguments=dict(action=action, **kwargs)))
                conn.request('POST', '/mcp', json.dumps(payload), headers)
                result = json.load(conn.getresponse())['result']
                conn.close()
                assert result.get('isError', False) == fail, (action, result)
                return None if fail else json.loads(result['content'][0]['text'])
            def bridge(action, pipeline=None, fail=False, **kwargs):
                if pipeline:
                    kwargs['pipeline'] = pipeline
                call = dict(jsonrpc='2.0', method='tools/call',
                            params=dict(name='execute', arguments=dict(action=action, **kwargs)))
                requests = [dict(call, id=0),
                            dict(jsonrpc='2.0', id=1, method='initialize',
                                 params=dict(protocolVersion='2025-11-25')),
                            dict(jsonrpc='2.0', method='notifications/initialized'),
                            dict(jsonrpc='2.0', id=2, method='tools/list'), call, dict(call, id='run')]
                lines = ''.join(json.dumps(r) + '\n' for r in requests)
                out = subprocess.run([BIN, 'mcp', '--studio'], input=lines, env=client, cwd=home,
                                     capture_output=True, text=True, check=True, timeout=10)
                replies = [json.loads(line) for line in out.stdout.splitlines()]
                assert [r['id'] for r in replies] == [0, 1, 2, 'run']
                assert replies[0]['error']['code'] == -32002
                assert replies[1]['result']['serverInfo']['name'] == 'pipelark'
                assert {t['name'] for t in replies[2]['result']['tools']} == {'search', 'execute'}
                if env.get('PIPELARK_ROLE') == 'recovery':
                    execute = next(t for t in replies[2]['result']['tools'] if t['name'] == 'execute')
                    assert set(execute['inputSchema']['properties']['action']['enum']) == {
                        'runs.active', 'runs.history', 'runs.status', 'pipelines.list',
                        'pipelines.plan', 'schedules.get', 'schedules.set',
                        'blocks.impact', 'maintenance.get'}
                result = replies[3]['result']
                assert result.get('isError', False) == fail, (action, result)
                return None if fail else json.loads(result['content'][0]['text'])
            yield cli, mcp, bridge
        finally:
            proc.terminate()
            proc.wait(timeout=5)


def wait(check):
    for _ in range(100):
        if check():
            return
        time.sleep(.04)
    raise TimeoutError('Run did not reach the expected state')


def exercise():
    pipeline = 'daily_sales'
    with TemporaryDirectory() as tmp, server(Path(tmp), 'default') as (cli, mcp, bridge):
        mcp('runs.start', pipeline, fail=True)
        bridge('runs.start', pipeline, fail=True)
        assert not cli('runs.history')['events']
    with TemporaryDirectory() as tmp, server(Path(tmp), 'team') as (cli, mcp, bridge):
        for request in [cli, mcp, bridge]:
            assert not request('runs.active')['runs']
            assert request('pipelines.plan', pipeline)['pipeline'] == pipeline
            request('runs.status', 'other', fail=True)
            request('runs.history', 'other', input={'scheduled_minute': 30000000}, fail=True)
            request('runs.start', pipeline, fail=True)
            request('schedules.get', pipeline, fail=True)
            request('alerts.get', fail=True)
            request('alerts.retry', input={'id':'old'}, fail=True)
            request('connections.list', fail=True)
            request('connections.check', alias='internal', fail=True)
            request('ssh.list', fail=True)
            request('git.sync', fail=True)
            request('blocks.show', pipeline, input={'block':'orders'}, fail=True)
    print('Default MCP run denial and team scope passed')
    with TemporaryDirectory() as tmp, server(Path(tmp), 'operator') as (cli, mcp, bridge):
        aliases = cli('connections.list')
        assert aliases == mcp('connections.list')
        assert aliases['connections'] == [dict(name='internal',driver='postgresql',reuse=True,can_check=True)]
        cli('connections.check', alias='unknown', fail=True)
        mcp('connections.check', alias='internal', fail=True)
        assert cli('pipelines.list') == mcp('pipelines.list')
        assert cli('pipelines.check') == mcp('pipelines.check')
        mcp('pipelines.create', 'slow')
        block = 'load_slow'
        original = cli('blocks.show', 'slow', input={'block':block})
        code = '@data_loader\ndef load(**kw):\n    import time\n    time.sleep(kw["seconds"])\n    return 1\n'
        data = dict(block=block, edit=dict(original, code=code))
        mcp('blocks.edit', 'slow', input=data)
        cli('blocks.edit', 'slow', input=data, fail=True)
        defaults = mcp('schedules.get', 'slow')['settings']
        defaults.update(enabled=False, times=['06:12'], days=[1, 2], parameters={'seconds':0})
        cli('schedules.set', 'slow', input=defaults)
        mcp('schedules.set', 'slow', input=defaults, fail=True)
        saved = cli('schedules.get', 'slow')['settings']
        assert saved['times'] == ['06:12']
        forged = {'pipelark_scheduled_minute': 123}
        for client in (cli, mcp, bridge):
            client('schedules.set', 'slow', input=dict(saved, parameters=forged), fail=True)
            client('runs.start', 'slow', parameters=forged, fail=True)
        assert not cli('runs.history')['events']
        mcp('schedules.set', 'slow', input=dict(saved, hold_on_failure=True))
        assert cli('schedules.get', 'slow')['settings']['hold_on_failure'] is True
        mcp('alerts.set', input=dict(stall_seconds=1))
        assert cli('alerts.get')['config']['stall_seconds'] == 1
        if Path('/.dockerenv').exists():
            public = mcp('ssh.generate', input={'name':'probe'})
            assert cli('ssh.list')['keys'] == [public] and 'PRIVATE' not in str(public)
        for submit, observe in [(cli, mcp), (mcp, cli), (bridge, cli), (mcp, bridge)]:
            submit('runs.start', 'slow', fail=True, code='unexpected')
            run = submit('runs.start', 'slow', parameters={'seconds':15})
            wait(lambda: any(r['stalled'] and r['partition'] == run['partition']
                             for r in observe('runs.active')['runs']))
            observe('runs.stop', 'slow', partition='wrong', fail=True)
            observe('runs.stop', 'slow', partition=run['partition'])
            wait(lambda: submit('runs.status', 'slow')['state'] == 'cancelled')
            submit('runs.start', 'slow')
            wait(lambda: observe('runs.status', 'slow')['state'] == 'completed')
            assert submit('runs.history') == observe('runs.history')
    print('Cross-client create, edit, stale updates, schedule, alerts, overrides, live stop and history passed')


if __name__ == '__main__':
    exercise()
