"""Rounds 21–25. Run inside the disposable Pipe Studio image with --network none."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import time
import urllib.error
import urllib.request

def exercise(home):
    project = home / 'demo'
    subprocess.run(['pipelark','init',project],check=True)
    token = secrets.token_hex(32)
    readonly = secrets.token_hex(32)
    ids = [f'pipe{i}' for i in range(20)]
    teams = {}
    for name, key, actions in [('owner',token,['view','edit','create','run']),('reader',readonly,['view'])]:
        teams[name] = dict(tokens_sha256=[hashlib.sha256(key.encode()).hexdigest()],
                           grants=[dict(group=name,environment='dev',actions=actions)])
    policy = home/'access.yaml'
    policy.write_text(json.dumps(dict(groups=dict(owner=dict(pipelines=ids),
                                                reader=dict(pipelines=ids[:1])), teams=teams)))
    env = dict(HOME=str(home),PATH=os.environ['PATH'],PIPELARK_ACCESS_FILE=str(policy),
               PIPELARK_ENVIRONMENT='dev',PIPELARK_MAX_RUNS='3')
    def request(path, method='GET', body=None, auth=token, expected=200, action='studio'):
        h={'Content-Type':'application/json','Authorization':'Bearer '+auth}
        if not path.startswith('/mcp'):
            h['X-Pipelark']=action
        req=urllib.request.Request('http://127.0.0.1:7788'+path,method=method,headers=h,
                                   data=json.dumps(body).encode() if body is not None else None)
        try:
            res=urllib.request.urlopen(req,timeout=8)
        except urllib.error.HTTPError as e:
            res=e
        with res:
            data=res.read()
            assert res.status==expected,(path,res.status,expected,data[:140])
            return json.loads(data) if data and expected==200 else None

    def mcp(name,args,auth=token):
        msg=dict(jsonrpc='2.0',id=1,method='tools/call',params=dict(name=name,arguments=args))
        return request('/mcp','POST',msg,auth)['result']

    server=subprocess.Popen(['pipelark','dev','--cwd',project],env=env)
    try:
        for _ in range(80):
            try:
                request('/api/inspect')
                break
            except urllib.error.URLError:
                time.sleep(.05)
        for id in ids:
            request('/api/create','POST',{'pipeline':id},expected=204)
        assert len(request('/api/inspect')['pipelines'])==20
        assert len(request('/api/inspect',auth=readonly)['pipelines'])==1
        request('/api/plan/pipe1',auth=readonly,expected=403)
        request('/api/inspect',auth='invalid',expected=401)
        print('21 team scopes, 20 created pipelines',flush=True)

        path='/api/block/pipe0/load_pipe0'
        original=request(path)['code']
        change=dict(original=original,code=original+'\n')
        request(path,'PUT',change,readonly,403)
        assert request(path,'PUT',change)=={'revision':None,'saved':True}
        assert request(path)['code']==change['code']
        for _ in range(20):
            request(path,'PUT',change,expected=422)
        print('22 permission and 20 stale saves',flush=True)

        with ThreadPoolExecutor(8) as pool:
            results=list(pool.map(lambda _:request('/api/plan/pipe0'),range(160)))
        assert all(r['blocks'][0]['uuid']=='load_pipe0' for r in results)
        print('23 160 plan requests across 8 clients',flush=True)

        for id in ids[:4]:
            path=f'/api/block/{id}/load_{id}'
            saved=request(path,'PUT',dict(original=request(path)['code'],code='import time\n@data_loader\ndef f():\n    time.sleep(1)\n    return 1\n'))
            assert saved=={'revision':None,'saved':True}
        for i,expected in [(0,202),(0,409),(1,202),(2,202),(3,409)]:
            request('/_pipelark/run/pipe'+str(i),'POST',{},expected=expected,action='run')
        status=lambda i: request('/_pipelark/status/pipe'+str(i))
        partition=status(0)['partition']
        request('/_pipelark/cancel/pipe0/'+partition,'POST',expected=202,action='stop')
        for _ in range(80):
            states=[status(i)['state'] for i in range(3)]
            if states==['cancelled','completed','completed']:
                break
            time.sleep(.05)
        assert states==['cancelled','completed','completed'],states
        assert {e['pipeline'] for e in request('/api/history',auth=readonly)['events']}=={'pipe0'}
        print('24 3 slots, duplicate and overflow refused, isolated cancellation',flush=True)

        for url in ['/mcp/code','/mcp/tools']:
            request(url,'POST',{},expected=404)
        assert mcp('execute',dict(code='plan',pipeline='pipe1'),readonly)['isError']
        assert mcp('run',dict(pipeline='pipe0'))['isError']
        assert mcp('execute',dict(code='(()=>{while(true){}})()'))['isError']
        for _ in range(20):
            result=mcp('execute',dict(code='pipelines.map(p=>p.uuid)'),readonly)
            assert json.loads(result['content'][0]['text'])==['pipe0']
        print('25 Code Mode only, timeout recovery and 20 scoped evaluations',flush=True)
    finally:
        server.terminate()
        server.wait(timeout=5)

if __name__=='__main__':
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(tmp))
