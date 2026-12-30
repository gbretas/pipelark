"""Rounds 16–20. Only generated projects in a fresh temporary home."""
from pathlib import Path
from tempfile import TemporaryDirectory
from concurrent.futures import ThreadPoolExecutor
import json
import os
import subprocess
import time

BIN = Path(os.environ.get('PIPELARK_BIN', Path(__file__).resolve().parents[1] / 'target/release/pipelark')).resolve()


def exercise(home):
    root = home / 'sales'
    env = dict(HOME=str(home), PATH=os.environ['PATH'], GOTOOLCHAIN='local',
               GOPROXY='off', PYTHONNOUSERSITE='1', GOMAXPROCS='2')

    def run(*argv, fail=False, stdin=None):
        p = subprocess.run([BIN, *argv], cwd=home, env=env, text=True,
                           input=stdin, capture_output=True, timeout=60)
        assert (p.returncode != 0) == fail, (argv, p.stderr[-800:])
        return p.stderr if fail else p.stdout

    def pipeline(name, blocks):
        folder = root / 'pipelines' / name
        folder.mkdir()
        (folder / 'metadata.yaml').write_text(json.dumps(dict(uuid=name, blocks=blocks)))

    run('init', root)
    start = time.monotonic()
    blocks = [dict(uuid=f'b{i}', type='transformer', upstream_blocks=[f'b{i-1}'] if i else [])
              for i in range(4000)]
    pipeline('deep', blocks[::-1])
    plan = json.loads(run('pipelines', 'plan', 'deep', '--cwd', root, '--json'))
    assert [b['uuid'] for b in plan['blocks']] == [b['uuid'] for b in blocks]
    print(f'16 reverse chain 4000: {time.monotonic()-start:.3f}s', flush=True)
    for i in range(100):
        pipeline(f'valid{i}', blocks[:5])
    for i in range(20):
        pipeline(f'cycle{i}', [dict(uuid='loop', type='transformer', upstream_blocks=['loop'])])
    report = json.loads(run('inspect', root))
    assert report['summary']['not_plannable'] == 20 and report['summary']['plannable'] == 102
    assert all('cycle' in row['reason'] for row in report['pipelines'] if row['uuid'].startswith('cycle'))
    assert 'cycle' in run('plan', root, 'cycle0', fail=True)
    print('17 inventory 122 pipelines and cycle diagnostics', flush=True)

    env.update(PIPELARK_CONNECTIONS='{"demo":{"driver":"sqlite","env":"DEMO_DB"}}', DEMO_DB=':memory:')
    programs = [
        ('sql','sql','SELECT 42 AS value'),
        ('python','py','@transformer\ndef f(rows):\n    assert rows == [{"value":42}]\n    return 42\n'),
        ('typescript','ts','import {readFileSync} from "node:fs"; const n:number=JSON.parse(readFileSync(0,"utf8")).inputs[0]; console.log(n+1)'),
        ('go','go','package main\nimport ("fmt";"os";"encoding/json")\nfunc main(){var v struct{Inputs []int};json.NewDecoder(os.Stdin).Decode(&v);fmt.Println(v.Inputs[0]+1)}'),
        ('rust','rs','use std::io::{self, Read}; fn main(){let mut s=String::new();io::stdin().read_to_string(&mut s).unwrap();assert!(s.contains("[44]"));println!("45");}'),
        ('shell','sh','grep -q "45" && echo 46'),
        ('python','py','@transformer\ndef finish(n):\n    assert n == 46\n    return n\n')]
    graph = []
    for i, (language, ext, source) in enumerate(programs):
        (root / 'transformers' / f'step{i}.{ext}').write_text(source)
        graph.append(dict(uuid=f'step{i}', type='transformer', language=language,
                          configuration={'connection':'demo'} if not i else {},
                          upstream_blocks=[f'step{i-1}'] if i else []))
    pipeline('mix',graph)
    run('pipelines','run','mix','--cwd',root)
    print('18 six-language chain, 7 blocks', flush=True)
    with ThreadPoolExecutor(6) as pool:
        list(pool.map(lambda _: run('run', root, 'daily_sales'), range(32)))
    events = json.loads(run('history',root))['events']
    assert len(events)==50 and len({(e['partition'], e['state']) for e in events})==50
    assert all(e['state'] in ('completed','running') for e in events)
    print('19 concurrent history, 32 runs, 6 clients, 50 retained events', flush=True)
    messages = [('initialize',{'protocolVersion':'2025-11-25'}),('tools/list',{})]
    messages += [('tools/call',dict(name='execute', arguments={'code':'pipelines.length'}))]*40
    stdin = ''.join(json.dumps(dict(id=i,jsonrpc='2.0',method=m,params=p))+'\n'
                    for i,(m,p) in enumerate(messages))
    replies = [json.loads(line)['result'] for line in run('mcp',root,stdin=stdin).splitlines()]
    assert {t['name'] for t in replies[1]['tools']} == {'search','execute'}
    assert len(replies)==42 and all(r['content'][0]['text']=='123' for r in replies[2:])
    print('20 stdio 40 Code Mode evaluations', flush=True)


if __name__ == '__main__':
    with TemporaryDirectory() as tmp:
        exercise(Path(tmp).resolve())
