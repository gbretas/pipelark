"""Two-way publishing with a disposable file-only origin and two independent clones."""
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import socket
import subprocess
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
    published = json.loads(run(*edit, cwd=a, data=data))
    assert published['synced'] and published['published'] == published['revision']
    assert run('git', 'diff', '--name-only', first, 'HEAD', cwd=a) == 'transformers/revenue.py'
    assert not run('git', 'status', '--porcelain', cwd=a)
    print('CLI published one block with a clean checkout')
    doc['code'] += '# conflicting edit\n'
    run(*edit, cwd=b, data=json.dumps(doc), error='push failed')
    assert run('git', 'rev-parse', 'HEAD', cwd=b) == first
    assert run(BIN, 'sync', 'dev', cwd=b) == published['published']
    run(*edit, cwd=b, data=data, error='Revision changed')
    print('Remote conflict and stale local revision rejected')
    env['PIPELARK_MCP_WRITE'] = '1'
    args = dict(pipeline=block[0], block=block[1])
    source = json.loads(run(*show, cwd=b))
    assert source['original'] == json.loads(data)['code']
    source['code'] = source['original'] + '# edited via MCP\n'
    requests = [('initialize', dict(protocolVersion='2025-11-25')),
                ('tools/call', dict(name='execute', arguments=args)),
                ('tools/call', dict(name='execute', arguments=dict(args, edit=source)))]
    lines = ''.join(json.dumps(dict(jsonrpc='2.0', id=i, method=m, params=p)) + '\n'
                    for i, (m, p) in enumerate(requests))
    replies = run(BIN, 'mcp', cwd=b, data=lines).splitlines()
    read, saved = [json.loads(json.loads(line)['result']['content'][0]['text'])
                   for line in replies[1:]]
    assert read['original'] == source['original'] and saved['synced']
    assert run(BIN, 'sync', 'dev', cwd=a) == saved['published']
    assert json.loads(run(*show, cwd=a))['original'] == source['code']
    print('Code Mode published back to first clone with identical content')

    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    env['PIPELARK_BIND'] = f'127.0.0.1:{port}'
    server = subprocess.Popen([BIN, 'dev'], cwd=a, env=env)
    try:
        path = '/api/block/' + '/'.join(block)

        def request(method, body=None, expected=200):
            conn = HTTPConnection('127.0.0.1', port, timeout=10)
            try:
                conn.request(method, path, json.dumps(body) if body else None,
                             {'X-Pipelark': 'studio', 'Content-Type': 'application/json'})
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
        result = request('PUT', update)
        assert result['synced'] and result['published'] != saved['published']
        assert b'Revision changed' in request('PUT', update, 422)
        assert run(BIN, 'sync', 'dev', cwd=b) == result['published']
        assert json.loads(run(*show, cwd=b))['original'] == update['code']
        print('Studio published via HTTP and rejected stale editor state')
    finally:
        server.terminate()
        server.wait(timeout=5)


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Run with assertions enabled')
    with TemporaryDirectory() as tmp:
        exercise(Path(tmp).resolve())
