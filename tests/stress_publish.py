"""Two-way publishing with a disposable file-only origin and two independent clones."""
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time
from tempfile import TemporaryDirectory

BIN = Path(os.environ.get('PIPELARK_BIN', Path(__file__).resolve().parents[1] / 'target/release/pipelark')).resolve()


def exercise(home):
    env = dict(HOME=str(home), TMPDIR=str(home), PATH=os.environ['PATH'],
               GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM='1',
               GIT_ALLOW_PROTOCOL='file', GIT_TERMINAL_PROMPT='0',
               GIT_AUTHOR_NAME='Demo', GIT_AUTHOR_EMAIL='demo@example.invalid',
               GIT_COMMITTER_NAME='Demo', GIT_COMMITTER_EMAIL='demo@example.invalid',
               PIPELARK_GIT_BRANCH='dev')
    origin, a, b = (home / name for name in ['origin.git', 'first', 'second'])

    def run(*args, cwd=home, data='', error=None):
        p = subprocess.run(args, cwd=cwd, env=env, input=data, text=True,
                           capture_output=True, timeout=15)
        if error:
            assert p.returncode and error in p.stderr, p.stderr
        else:
            assert p.returncode == 0, p.stderr
        return p.stdout.strip()

    run(BIN, 'init', a)
    run('git', 'init', '-b', 'dev', cwd=a)
    run('git', 'add', '.', cwd=a)
    run('git', 'commit', '-m', 'feat: seed pipeline', cwd=a)
    run('git', 'clone', '--bare', a, origin)
    run('git', 'remote', 'add', 'origin', origin, cwd=a)
    run('git', 'clone', origin, b)
    env['PIPELARK_GIT_REQUIRED_PIPELINES'] = 'daily_sales,missing'
    run(BIN, 'sync', 'dev', cwd=a, error='missing required pipeline')
    assert json.loads(run(BIN, 'status', cwd=a))['sync_required']
    env['PIPELARK_GIT_REQUIRED_PIPELINES'] = 'daily_sales'
    first = run(BIN, 'sync', 'dev', cwd=a)
    assert run(BIN, 'sync', 'dev', cwd=b) == first
    block = ['daily_sales', 'revenue']
    show = [BIN, 'pipelines', 'show', *block]
    edit = [BIN, 'pipelines', 'edit', *block]
    doc = json.loads(run(*show, cwd=a))
    doc['code'] = doc['original'] + '# edited locally\n'
    data = json.dumps(doc)
    run(*edit, cwd=a, data=data, error='disabled')
    env['PIPELARK_GIT_WRITE'] = '1'
    del env['PIPELARK_GIT_REQUIRED_PIPELINES']
    broken = dict(doc, code='# draft\ndef private_example(:\n')
    run(*edit, cwd=a, data=json.dumps(broken), error='Python syntax error at line 2')
    assert run('git', 'rev-parse', 'dev', cwd=origin) == first
    assert json.loads(run(*show, cwd=a))['original'] == doc['original']
    print('Invalid Python blocked before push without a required pipeline list')
    env['PIPELARK_GIT_REQUIRED_PIPELINES'] = 'daily_sales'
    invalid = dict(doc, code='def broken(:\n')
    run(*edit, cwd=a, data=json.dumps(invalid), error='Python syntax error')
    assert run('git', 'rev-parse', 'dev', cwd=origin) == first
    published = json.loads(run(*edit, cwd=a, data=data))
    assert published['synced'] and published['published'] == published['revision']
    assert run('git', 'diff', '--name-only', first, 'HEAD', cwd=a) == 'transformers/revenue.py'
    assert not run('git', 'status', '--porcelain', cwd=a)
    print('CLI published one block with a clean checkout')
    doc['code'] += '# conflicting edit\n'
    run(*edit, cwd=b, data=json.dumps(doc), error='Origin has a different commit')
    assert run('git', 'rev-parse', 'HEAD', cwd=b) == first
    assert run(BIN, 'sync', 'dev', cwd=b) == published['published']
    run(*edit, cwd=b, data=data, error='Revision changed')
    print('Remote conflict and stale local revision rejected')
    env['PIPELARK_MCP_WRITE'] = '1'
    args = dict(pipeline=block[0], block=block[1])
    source = json.loads(run(*show, cwd=b))
    assert source['original'] == json.loads(data)['code']
    invalid_source = dict(source, code=broken['code'])
    source['code'] = source['original'] + '# edited via MCP\n'
    requests = [('initialize', dict(protocolVersion='2025-11-25')),
                ('tools/call', dict(name='execute', arguments=args)),
                ('tools/call', dict(name='execute', arguments=dict(args, edit=invalid_source))),
                ('tools/call', dict(name='execute', arguments=dict(args, edit=source)))]
    lines = ''.join(json.dumps(dict(jsonrpc='2.0', id=i, method=m, params=p)) + '\n'
                    for i, (m, p) in enumerate(requests))
    replies = run(BIN, 'mcp', cwd=b, data=lines).splitlines()
    assert json.loads(replies[2])['result']['isError']
    assert 'Python syntax error at line 2' in replies[2] and 'private_example' not in replies[2]
    read, saved = [json.loads(json.loads(line)['result']['content'][0]['text'])
                   for line in (replies[1], replies[3])]
    assert read['original'] == source['original'] and saved['synced']
    assert run(BIN, 'sync', 'dev', cwd=a) == saved['published']
    assert json.loads(run(*show, cwd=a))['original'] == source['code']
    print('Code Mode published back to first clone with identical content')

    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    env['PIPELARK_BIND'] = f'127.0.0.1:{port}'
    env.update(PIPELARK_MCP_OPERATE='1', PIPELARK_MCP_ADMIN='1', PIPELARK_STUDIO_PORT=str(port))
    state = home / 'schedule'
    state.mkdir(mode=0o700)
    env.update(PIPELARK_SCHEDULE_FILE=str(state / 'state.json'),
               PIPELARK_PYTHON=sys.executable, TZ='UTC')
    server = subprocess.Popen([BIN, 'dev'], cwd=a, env=env)
    try:
        path = '/api/block/' + '/'.join(block)

        def request(method, body=None, expected=200):
            conn = HTTPConnection('127.0.0.1', port, timeout=10)
            try:
                headers = {'X-Pipelark': 'studio'}
                if body is not None:
                    headers['Content-Type'] = 'application/json'
                conn.request(method, path, json.dumps(body) if body is not None else None, headers)
                response = conn.getresponse()
                raw = response.read()
                assert response.status == expected, (response.status, raw)
                return json.loads(raw) if expected == 200 else raw
            finally:
                conn.close()

        for _ in range(100):
            try:
                opened = request('GET')
                break
            except ConnectionRefusedError:
                assert server.poll() is None
                time.sleep(0.02)
        else:
            raise RuntimeError('Studio failed to start')
        assert opened['code'] == source['code']
        update = dict(original=opened['code'], revision=opened['revision'],
                      code=opened['code'] + '# edited via Studio\n')
        rejected = request('PUT', dict(update, code=broken['code']), 422)
        assert b'Python syntax error at line 2' in rejected and b'private_example' not in rejected
        assert run('git', 'rev-parse', 'dev', cwd=origin) == saved['published']
        result = request('PUT', update)
        assert result['synced'] and result['published'] != saved['published']
        assert b'Revision changed' in request('PUT', update, 422)
        assert run(BIN, 'sync', 'dev', cwd=b) == result['published']
        assert json.loads(run(*show, cwd=b))['original'] == update['code']
        print('Studio published via HTTP and rejected stale editor state')
        path = '/mcp'
        synced = request('POST', dict(jsonrpc='2.0', id=3, method='tools/call',
                         params=dict(name='execute', arguments=dict(action='git.sync'))))
        assert json.loads(synced['result']['content'][0]['text'])['revision'] == result['published']
        assert json.loads(run(BIN, 'studio', 'git.sync'))['revision'] == result['published']
        run(BIN, 'studio', 'runs.start', 'daily_sales', '--input',
            data=json.dumps({'revision':first}), error='412')
        print('Studio CLI and MCP agree on Git sync and reject a stale run')
        path = '/api/inspect'
        version = request('GET')['version']
        assert version == json.loads(replies[0])['result']['serverInfo']['version']
        assert version == run(BIN, '--version').split()[-1]
        # A scheduled run must use the committed snapshot, never the dirty workspace.
        (a / 'transformers/revenue.py').write_text('raise RuntimeError("dirty")')
        path = '/api/schedule/daily_sales'
        schedule = dict(enabled=True, times=[time.strftime('%H:%M', time.gmtime(time.time() + n)) for n in (0, 60)],
                        days=list(range(7)), parameters={}, revision=0)
        request('PUT', schedule, 204)
        path = '/api/history'
        for _ in range(100):
            events = request('GET')['events']
            if events and events[0]['state'] != 'running':
                break
            time.sleep(0.1)
        assert events and events[0]['state'] == 'completed', events
        assert events[0]['revision'] == result['published']
        path = '/api/schedule/daily_sales'
        settings = request('GET')['settings']
        request('PUT', dict(settings, enabled=False), 204)
        print('Scheduled run used the published SHA despite a dirty checkout')
        (a / 'transformers/revenue.py').write_text(update['code'])
        loader = b / 'data_loaders/orders.py'
        previous = loader.read_text()
        metadata = b / 'pipelines/daily_sales/metadata.yaml'
        original = metadata.read_text()

        def publish_candidate():
            run('git', 'add', '-A', cwd=b)
            run('git', 'commit', '-m', 'test: update candidate', cwd=b)
            run('git', 'push', 'origin', 'dev', cwd=b)
            return run('git', 'rev-parse', 'HEAD', cwd=b)

        path = '/mcp'
        sync_call = dict(jsonrpc='2.0', id=4, method='tools/call',
                         params=dict(name='execute', arguments=dict(action='git.sync')))
        for reason, file, content in [
            ('invalid native plan', metadata, 'blocks: [invalid'),
            ('missing or non-regular block file', loader, None),
            ('Python syntax error', loader, 'def private_example(:'),
        ]:
            metadata.write_text(original)
            if content is None:
                file.unlink()
            else:
                file.write_text(content)
            bad = publish_candidate()
            run(BIN, 'sync', 'dev', cwd=a, error=reason)
            rejected = request('POST', sync_call)['result']
            assert rejected['isError'] and reason in str(rejected), rejected
            sync = json.loads(run(BIN, 'studio', 'runs.status', 'daily_sales'))['sync']
            assert sync['revision'] == result['published'] and bad[:12] in sync['error']
            assert 'private_example' not in str(sync) and 'daily_sales' not in str(sync)
            assert run('git', 'rev-parse', 'HEAD', cwd=a) == result['published']
            assert json.loads(run(*show, cwd=a))['original'] == update['code']
        run(BIN, 'studio', 'runs.start', 'daily_sales', '--input',
            data=json.dumps({'revision': result['published']}))
        for _ in range(100):
            latest = json.loads(run(BIN, 'studio', 'runs.status', 'daily_sales'))
            if latest['state'] == 'completed':
                break
            time.sleep(.05)
        assert latest['state'] == 'completed' and latest['revision'] == result['published']
        loader.write_text(previous)
        draft = b / 'pipelines/unfinished'
        draft.mkdir()
        (draft / 'metadata.yaml').write_text('blocks: [invalid')
        repaired = publish_candidate()
        reply = request('POST', sync_call)['result']
        assert json.loads(reply['content'][0]['text'])['revision'] == repaired
        sync = json.loads(run(BIN, 'studio', 'runs.status', 'daily_sales'))['sync']
        assert sync['revision'] == repaired and sync['error'] is None
        print('Required pipeline protected on publish and fetch, repaired revision accepted')

    finally:
        server.terminate()
        server.wait(timeout=5)


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Run with assertions enabled')
    with TemporaryDirectory() as tmp:
        exercise(Path(tmp).resolve())
