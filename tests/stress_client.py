"""116–135. Official MCP Python SDK against a disposable native project.

Use stdio by default. Run --http only inside the offline Studio container.
See docs/agents.md for both commands.
"""
import asyncio
from contextlib import asynccontextmanager
from datetime import timedelta
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from mcp import ClientSession, McpError, StdioServerParameters, types
from mcp.client.stdio import stdio_client
from mcp.client.streamable_http import streamable_http_client


@asynccontextmanager
async def connect(root, env, mode):
    binary = Path(os.environ.get('PIPELARK_BIN', Path(__file__).resolve().parents[1] / 'target/release/pipelark')).resolve()
    if mode == ['--studio']:
        env['PIPELARK_BIND'] = '127.0.0.1:0'
        server = await asyncio.create_subprocess_exec(
            binary, 'serve', root, env=env, stderr=asyncio.subprocess.PIPE)
        try:
            line = await asyncio.wait_for(server.stderr.readline(), 5)
            assert b'Pipe Studio ready' in line, line
            env['PIPELARK_STUDIO_PORT'] = line.decode().strip().rsplit(':', 1)[1]
            entry = StdioServerParameters(command=str(binary), args=['mcp', '--studio'], env=env)
            async with stdio_client(entry) as streams:
                yield streams
        finally:
            if server.returncode is None:
                server.terminate()
            await server.wait()
        return
    if not mode:
        config = subprocess.check_output([binary, 'agent-config', root], env=env, timeout=5)
        entry = json.loads(config)['mcpServers']['pipelark']
        entry['env'].update(env)
        async with stdio_client(StdioServerParameters(**entry)) as streams:
            yield streams
        return

    if mode != ['--http']:
        raise ValueError('Expected --studio or --http')
    if not Path('/.dockerenv').exists() or os.listdir('/sys/class/net') != ['lo']:
        raise RuntimeError('HTTP requires docker run --rm --network none')
    server = await asyncio.create_subprocess_exec(
        'pipelark', 'serve', root, env=env, stderr=asyncio.subprocess.PIPE)
    try:
        async with asyncio.timeout(5):
            while line := await server.stderr.readline():
                if b'Pipe Studio ready' in line:
                    break
            else:
                raise RuntimeError('Studio exited before binding its listener')
        async with streamable_http_client('http://127.0.0.1:7788/mcp') as (reader, writer, _):
            yield reader, writer
    finally:
        if server.returncode is None:
            server.terminate()
        await server.wait()


def seed_history(root, state):
    # Match the local history key in src/history.rs without executing blocks.
    key = 0xcbf29ce484222325
    for byte in bytes(root):
        key = ((key ^ byte) * 0x100000001b3) % (1 << 64)
    folder = state / 'history'
    folder.mkdir(mode=0o700, parents=True)
    path = folder / f'{key:016x}.json'
    rows = []
    for partition, pipeline, outcome, completed, block, duration in [
        ('a', 'orders', 'completed', 4, 'ship', 120),
        ('b', 'orders', 'failed', 1, 'price', 35),
        ('c', 'metrics', 'completed', 1, 'count', 11),
        ('d', 'orders', 'completed', 4, 'ship', 180),
        ('d', 'metrics', 'running', 0, None, 0),
    ]:
        start = 1_800_000_000_000 + len(rows) * 1000
        event = dict(pipeline=pipeline, partition=partition, state='running', revision=None,
                     timestamp_ms=start, attempts=0, completed=0, block=None, duration_ms=0)
        rows.append(event)
        if outcome != 'running':
            rows.append(dict(event, state=outcome, timestamp_ms=start + duration,
                             attempts=completed + (outcome == 'failed'), completed=completed,
                             block=block, duration_ms=duration))
    path.touch(mode=0o600)
    path.write_text(json.dumps(rows[::-1]))


async def exercise(client, root, state):
    failed = []

    def check(number, label, actual, expected):
        if actual != expected:
            failed.append(number)
            print(number, 'FAIL', label, repr(actual), 'expected', repr(expected), flush=True)
        else:
            print(number, 'PASS', label, flush=True)

    async def query(code, pipeline=None):
        args = {'code': code}
        if pipeline:
            args['pipeline'] = pipeline
        result = await client.call_tool('execute', args)
        if result.isError:
            raise RuntimeError(result.content[0].text)
        return json.loads(result.content[0].text)

    hello = await client.initialize()
    check(116, 'SDK identifies a stable tool catalog',
          (hello.serverInfo.name, hello.capabilities.tools.listChanged), ('pipelark', False))
    catalog = await client.list_tools()
    signatures = {
        t.name: (t.annotations.readOnlyHint, sorted(t.inputSchema['properties']),
                 t.inputSchema.get('required', []))
        for t in catalog.tools
    }
    check(117, 'read-only tool signatures and pagination', (catalog.nextCursor, signatures),
          (None, {'search': (True, ['query'], []),
                  'execute': (True, ['code', 'pipeline'], ['code'])}))
    fields = await client.call_tool('search')
    check(118, 'discover all snapshot namespaces with omitted arguments',
          sorted(s.split(':')[0] for s in json.loads(fields.content[0].text)),
          ['history', 'pipelines', 'plan', 'status'])
    error = None
    try:
        await client.list_resources()
    except McpError as exc:
        error = exc.error.code
    check(119, 'unsupported resources raise an SDK exception and preserve ping',
          (error, isinstance(await client.send_ping(), types.EmptyResult)), (-32601, True))
    denied = await client.call_tool('run', {'pipeline': 'orders'})
    check(120, 'unavailable action returns an in-band tool error',
          (denied.isError, isinstance(denied.content[0], types.TextContent),
           await query('history.length')), (True, True, 0))

    check(121, 'runtime identity agrees with initialization before first run',
          await query('[status.version,status.runtime,status.history_backend,status.last_event]'),
          [hello.serverInfo.version, 'native', 'local', None])
    check(122, 'rank viable pipelines by executable size',
          await query("""pipelines.filter(p=>p.verdict==='plannable')
              .sort((a,b)=>b.executable_blocks-a.executable_blocks)
              .map(p=>[p.uuid,p.executable_blocks])"""), [['orders', 4], ['metrics', 1]])
    check(123, 'triage a cycle without disclosing raw block metadata',
          await query("""pipelines.filter(p=>p.verdict==='not_plannable')
              .map(p=>[p.uuid,p.reason.includes('cycle'),p.reason.includes('internal_loop')])"""),
          [['draft', True, False]])
    draft = root / 'pipelines/draft/metadata.yaml'
    draft.write_text('blocks: [{uuid: preview, type: custom}]')
    check(124, 'repair becomes plannable in the same session',
          await query("[pipelines.find(p=>p.uuid===plan.pipeline).verdict,plan.blocks[0].uuid]",
                      'draft'), ['plannable', 'preview'])
    check(125, 'Unicode and multiline text survive SDK framing',
          await query(r"`Sales 📦\n${plan.pipeline} → ${plan.blocks[0].uuid}`", 'orders'),
          'Sales 📦\norders → load')
    check(126, 'resolve pipeline executor and merge compiler versions',
          await query('[plan.executor,plan.toolchains]', 'orders'),
          ['batch', {'go': '1.24.0', 'rust': '1.85.0'}])
    check(127, 'identify cross-language inputs to the exporter',
          await query("""plan.blocks.find(b=>b.kind==='data_exporter').upstream
              .map(id=>plan.blocks.find(b=>b.uuid===id).language)""", 'orders'), ['go', 'rust'])
    check(128, 'locate blocks over the configured time budget',
          await query('plan.blocks.filter(b=>b.timeout>30).map(b=>b.uuid)', 'orders'), ['price'])
    check(129, 'compute transitive impact of changing the loader',
          await query("""plan.blocks.reduce((affected,b)=>
              b.upstream.some(id=>affected.includes(id)) ? [...affected,b.uuid] : affected,
              ['load']).slice(1).sort()""", 'orders'), ['price', 'ship', 'tax'])
    check(130, 'correlate mixed in-flight requests on one SDK session',
          await asyncio.gather(*(query('plan && [plan.pipeline,plan.executor]', name)
                                 for name in ['metrics', None, 'orders', 'draft'])),
          [['metrics', 'local'], None, ['orders', 'batch'], ['draft', 'local']])

    seed_history(root, state)
    check(131, 'observe the newest event without reconnecting',
          await query('[status.last_event.pipeline,status.last_event.state,history.length]'),
          ['metrics', 'running', 9])
    check(132, 'pair starts with terminal events by pipeline and partition',
          await query("""history.filter(s=>s.state==='running' && !history.some(e=>
              e.pipeline===s.pipeline && e.partition===s.partition && e.state!=='running'))
              .map(s=>[s.pipeline,s.partition])"""), [['metrics', 'd']])
    check(133, 'join failed attempts to block language and remaining work',
          await query("""history.filter(e=>e.pipeline===plan.pipeline && e.state==='failed')
              .map(e=>[e.block,plan.blocks.find(b=>b.uuid===e.block).language,
                       e.attempts,plan.blocks.length-e.completed])""", 'orders'),
          [['price', 'go', 2, 3]])
    check(134, 'mean duration of successful runs excluding other pipelines and starts',
          await query("""history.filter(e=>e.pipeline===plan.pipeline && e.state==='completed')
              .reduce((avg,e,i,rows)=>avg+e.duration_ms/rows.length,0)""", 'orders'), 150)
    check(135, 'find viable pipelines absent from recent history',
          await query("""pipelines.filter(p=>p.verdict==='plannable' &&
              !history.some(e=>e.pipeline===p.uuid)).map(p=>p.uuid)"""), ['draft'])
    if failed:
        raise AssertionError(failed)


async def main(home, mode):
    root, state = home / 'agent project', home / 'state'
    root.mkdir()
    (root / 'metadata.yaml').write_text('toolchains: {go: "1.23.0", rust: "1.85.0"}')
    for name, metadata in {
        'metrics': 'blocks: [{uuid: count, type: data_loader}]',
        'draft': 'blocks: [{uuid: internal_loop, type: custom, upstream_blocks: [internal_loop]}]',
        'orders': """pipelark_executor: batch
toolchains: {go: "1.24.0"}
blocks:
  - {uuid: load, type: data_loader, timeout: 30}
  - {uuid: price, type: transformer, language: go, timeout: 45, upstream_blocks: [load]}
  - {uuid: tax, type: transformer, language: rust, upstream_blocks: [load]}
  - {uuid: ship, type: data_exporter, upstream_blocks: [price, tax]}
""",
    }.items():
        folder = root / 'pipelines' / name
        folder.mkdir(parents=True)
        (folder / 'metadata.yaml').write_text(metadata)
    env = dict(HOME=str(home), PATH=os.environ['PATH'], PIPELARK_STATE_DIR=str(state))
    async with connect(root, env, mode) as streams:
        async with ClientSession(*streams, read_timeout_seconds=timedelta(seconds=8)) as client:
            await exercise(client, root, state)


if __name__ == '__main__':
    with TemporaryDirectory() as tmp:
        asyncio.run(main(Path(tmp).resolve(), sys.argv[1:]))
