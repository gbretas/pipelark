"""58–69. Run in the disposable Studio image with --network none."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
from tempfile import TemporaryDirectory
import time
from urllib.request import Request, urlopen
from urllib.error import HTTPError, URLError

def exercise(home):
    root = home / 'demo'
    subprocess.run(['pipelark', 'init', root], check=True)
    for i in range(40):
        folder = root / 'pipelines' / f'other{i}'
        folder.mkdir()
        (folder / 'metadata.yaml').write_text('blocks: [{uuid: items, type: data_loader}]')
    token = secrets.token_hex(32)
    policy = home / 'policy.yaml'
    policy.write_text(json.dumps({
        'groups': {'sales': {'pipelines': ['daily_sales']}},
        'teams': {'reader': {'tokens_sha256': [hashlib.sha256(token.encode()).hexdigest()],
                             'grants': [{'environment': 'dev', 'group': 'sales', 'actions': ['view']}]}}
    }))
    env = dict(PATH=os.environ['PATH'], HOME=str(home), PIPELARK_ACCESS_FILE=str(policy),
               PIPELARK_ENVIRONMENT='dev', PIPELARK_STATE_DIR=str(home / 'state'))
    server = subprocess.Popen(['pipelark', 'serve', root], env=env)
    failed = []

    def check(number, result, label):
        print(number, 'PASS' if result else 'FAIL', label, flush=True)
        if not result:
            failed.append(number)

    def rpc(method, params=None, ident=1, headers=None, raw=None):
        body = dict(jsonrpc='2.0', method=method, params={} if params is None else params)
        if ident is not None:
            body['id'] = ident
        h = {'Authorization':'Bearer '+token, 'Content-Type':'application/json',
             'Accept':'application/json, text/event-stream', **(headers or {})}
        req = Request('http://127.0.0.1:7788/mcp', raw if raw is not None else json.dumps(body).encode(), h)
        try:
            response = urlopen(req, timeout=8)
        except HTTPError as e:
            response = e
        with response:
            data = response.read()
            return response.status, json.loads(data) if data.startswith(b'{') else None

    def tool(name, **args):
        return rpc('tools/call', {'name':name, 'arguments':args})[1]['result']

    def execute(code, **args):
        return tool('execute', code=code, **args)

    def read(result):
        assert not result.get('isError'), result
        return json.loads(result['content'][0]['text'])

    try:
        for _ in range(100):
            try:
                rpc('ping')
                break
            except URLError:
                time.sleep(.04)
        versions = ['2025-03-26','2025-06-18','2025-11-25']
        check(58, all(rpc('initialize',{'protocolVersion':v})[1]['result']['protocolVersion']==v
                      for v in versions*10), '30 negotiations')
        check(59, all(rpc('notifications/initialized',ident=None)==(202,None) for _ in range(50)),
              '50 notifications without responses')
        cases = [({'Content-Type':'text/plain'},415),({'Origin':'https://example.invalid'},403),
                 ({'MCP-Protocol-Version':'unsupported'},400),({'Authorization':'Bearer invalid'},401)]
        check(60, all(rpc('ping',headers=h)[0]==status for h,status in cases*12), '48 transport rejections')
        check(61, all(rpc('ping',raw=b'{')[1]['error']['code']==-32700 and
                      rpc('ping',ident=str(i))[1]['id']==str(i) for i in range(25)), 'parse recovery and string IDs')
        check(62, all(read(tool('search',query='UPSTREAM')) and not read(tool('search',query=f'none{i}'))
                      for i in range(30)), '60 schema searches')
        bad = [('search', {'query':42}), ('search',{'extra':1}), ('execute',{'code':'1','extra':1}),
               ('execute',{'code':False}), ('execute',{'code':'1','pipeline':3})]
        check(63, sum(bool(tool(name,**args).get('isError')) for name,args in bad*4)==20,
              '20 schema violations')
        check(64, all(read(execute('pipelines.map(p=>p.uuid)'))==['daily_sales'] and
                      execute('plan',pipeline=f'other{i}').get('isError') for i in range(20)), 'scoped plans')
        check(65, all(read(execute('({n:plan.blocks.length, deps:plan.blocks.at(-1).upstream})',
                                   pipeline='daily_sales'))=={'n':4,'deps':['revenue','customers']}
                      for _ in range(16)), '16 plan projections')
        check(66, all(execute(expr).get('isError') for expr in ['1'*8193, "'a'.repeat(70000)", 'undefined',
                     '(()=>{while(true){}})()']*3) and read(execute('42'))==42, 'resource limits and recovery')
        start=time.monotonic()
        with ThreadPoolExecutor(12) as pool:
            results=list(pool.map(lambda i:execute(str(i)),range(96)))
        successes=sum(not r.get('isError') and read(r)==i for i,r in enumerate(results))
        check(67, successes==96, f'{successes}/96 evaluations, 12 clients, {time.monotonic()-start:.3f}s')
        check(68, all(read(execute("['process','require','fetch'].map(n=>typeof globalThis[n])"))==
                      ['undefined']*3 for _ in range(12)), '12 isolated contexts')
        history = home/'state/history'
        history.mkdir(parents=True,exist_ok=True)
        history.chmod(0o755)
        result=execute('[status.history_available, pipelines.length, history.length]')
        check(69, not result.get('isError') and read(result)==[False,1,0], 'inventory during history outage')
    finally:
        server.terminate()
        server.wait(timeout=5)
    assert not failed, failed

if __name__=='__main__':
    with TemporaryDirectory() as tmp:
        exercise(Path(tmp))
