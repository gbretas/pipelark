"""Check the packaged executable with an empty HOME and a loopback-only Studio."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from urllib.error import URLError
from urllib.request import Request, urlopen


def check(binary, version, home):
    env = dict(HOME=str(home), PATH=os.environ['PATH'], PIPELARK_BIND='127.0.0.1:17788',
               PIPELARK_PYTHON=sys.executable, PIPELARK_STATE_DIR=str(home / 'state'))
    root = home / 'demo'

    def cli(*args, **kwargs):
        return subprocess.run([binary, *args], env=env, cwd=home, text=True,
                              capture_output=True, timeout=15, **kwargs)

    assert cli('--version', check=True).stdout.strip() == 'pipelark ' + version
    cli('init', root, check=True)
    studio = subprocess.Popen([binary, 'serve', root], env=env, cwd=home)

    def request(path, data=None):
        headers = {'X-Pipelark': 'studio', 'Accept': 'application/json, text/event-stream'}
        if data:
            headers['Content-Type'] = 'application/json'
        req = Request('http://' + env['PIPELARK_BIND'] + path,
                      json.dumps(data).encode() if data else None, headers)
        with urlopen(req, timeout=5) as response:
            return json.load(response)

    try:
        for _ in range(100):
            if studio.poll() is not None:
                raise RuntimeError('Studio stopped during startup')
            try:
                info = request('/api/inspect')
                break
            except URLError:
                time.sleep(.05)
        else:
            raise RuntimeError('Studio startup timed out')
        assert info['version'] == version and info['runtime'] == 'native'
        assert not info['team_access'] and not info['mcp_write']
        hello = request('/mcp', dict(jsonrpc='2.0', id=1, method='initialize',
                        params=dict(protocolVersion='2025-11-25', capabilities={},
                                    clientInfo=dict(name='smoke', version='1'))))
        assert hello['result']['serverInfo']['version'] == version
        print('CLI, Studio and MCP agree on', version)
    finally:
        studio.terminate()
        studio.wait(timeout=5)

    secret = home / 'private'
    secret.write_text('dummy-value-for-release-smoke')
    secret.chmod(0o600)
    env['PIPELARK_SECRET_FILES'] = json.dumps({'EXAMPLE': str(secret)})
    (root / 'data_loaders/orders.py').write_text(
        'from mage_ai.data_preparation.shared.secrets import get_secret_value\n'
        '@data_loader\ndef orders(**kwargs):\n'
        '    get_secret_value("EXAMPLE")\n    return get_secret_value("MISSING")\n')
    failure = cli('run', root, 'daily_sales')
    assert failure.returncode and 'Map the requested secret' in failure.stderr
    history = cli('history', root, check=True).stdout
    assert json.loads(history)['events'][0]['state'] == 'failed'
    assert secret.read_text() not in failure.stdout + failure.stderr + history
    print('Missing alias rejected without exposing the mapped value')


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), sys.argv[2], Path(tmp).resolve())
