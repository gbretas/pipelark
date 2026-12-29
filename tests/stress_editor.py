"""70–75. Start only inside the ephemeral Studio image on an isolated network."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import urllib.request
import urllib.error


def exercise(home):
    project = home / 'demo'
    subprocess.run(['pipelark','init',project],check=True)
    env = dict(PATH=os.environ['PATH'], HOME=str(home), PIPELARK_MAX_RUNS='4',
               PIPELARK_CONNECTIONS='{"sample":{"driver":"sqlite","env":"DB"}}', DB=':memory:')
    server = subprocess.Popen(['pipelark','dev','--cwd',project],env=env)

    def api(path, method='GET', data=None, action='studio'):
        req = urllib.request.Request('http://127.0.0.1:7788/'+path, method=method,
            headers={'Content-Type':'application/json','X-Pipelark':action},
            data=json.dumps(data).encode() if data is not None else None)
        try:
            response=urllib.request.urlopen(req,timeout=5)
        except urllib.error.HTTPError as e:
            response=e
        with response:
            body=response.read()
            return response.status,json.loads(body) if response.status==200 else None

    try:
        for _ in range(100):
            try:
                api('api/inspect')
                break
            except urllib.error.URLError:
                time.sleep(.05)
        for lang,ext in zip('python go rust shell typescript sql'.split(),'py go rs sh ts sql'.split()):
            for i in range(4):
                name=f'{lang}{i}'
                code,_=api('api/create','POST',dict(pipeline=name,language=lang,connection='sample'))
                assert code==204
                block=api('api/plan/'+name)[1]['blocks'][0]
                assert block['extension']==ext and block['language']==lang
                source=api(f'api/block/{name}/load_{name}')[1]['code']
                assert source==(project/f'data_loaders/load_{name}.{ext}').read_text()
        print('70 PASS 24 pipelines created and sources matched in six languages')
        with ThreadPoolExecutor(8) as pool:
            codes=list(pool.map(lambda _:api('api/create','POST',{'pipeline':'single'})[0],range(32)))
        assert codes.count(204)==1 and set(codes)<={204,409,422}
        print('71 PASS duplicate creation, one of 32 writers')
        path='api/block/single/load_single'
        original=api(path)[1]['code']
        with ThreadPoolExecutor(8) as pool:
            codes=list(pool.map(lambda i:api(path,'PUT',dict(original=original,code=original+f'# {i}'))[0], range(48)))
        assert codes.count(200)==1 and set(codes)<={200,409,422},codes
        assert api(path)[1]['code']==original+f'# {codes.index(200)}'
        print('72 PASS 48 competing saves, winner persisted')
        for i in range(20):
            assert api('api/create','POST',dict(pipeline=f'invalid{i}',language='sql'))[0]==422
            assert not (project/f'data_loaders/load_invalid{i}.sql').exists()
        print('73 PASS incomplete SQL setup leaves no partial loader')
        for i in range(4):
            assert api(f'_pipelark/run/sql{i}','POST',{},'run')[0]==202
        for _ in range(100):
            states=[api(f'_pipelark/status/sql{i}')[1]['state'] for i in range(4)]
            if states==['completed']*4: break
            time.sleep(.05)
        assert states==['completed']*4,states
        print('74 PASS four Studio to SQLite runs')
        for i in range(40):
            key=['execution_partition','retry','pipelark_scheduled_minute'][i%3]
            assert api('_pipelark/run/single','POST',{key:i},'run')[0]==422
        assert len(api('api/history')[1]['events'])==8
        print('75 PASS 40 reserved overrides refused without extra history')
    finally:
        server.terminate()
        server.wait(timeout=5)


if __name__=='__main__':
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(tmp))
