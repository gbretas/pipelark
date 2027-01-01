"""Rounds 96–115 and the offline gate. Assess synthetic Mage exports and run only local Python ports."""

import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
from tempfile import TemporaryDirectory
from textwrap import dedent
from time import monotonic
import traceback


DEFAULT_BIN = Path(__file__).resolve().parents[1] / 'target/release/pipelark'
BIN = Path(os.environ.get('PIPELARK_BIN', DEFAULT_BIN)).resolve()


def exercise(home, number):
    root = home / 'warehouse'
    folder = root / 'pipelines' / 'daily_stock'
    folder.mkdir(parents=True)
    output = root / 'result.json'
    env = dict(HOME=str(home), PATH=os.environ['PATH'], TMPDIR=str(home),
               PYTHONNOUSERSITE='1', PYTHONDONTWRITEBYTECODE='1',
               PIPELARK_PYTHON=sys.executable, PIPELARK_RUNTIME='native')

    def cli(*args, error=None, **settings):
        result = subprocess.run([BIN, *args], cwd=home, env=env | settings,
                                text=True, capture_output=True, timeout=30)
        if error:
            assert result.returncode > 0 and error in result.stderr, (args, error, result.stderr)
            assert not output.exists()
        else:
            assert result.returncode == 0, (args, result.stderr)
        return result.stdout

    def write(path, source):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(dedent(source).lstrip(), encoding='utf-8')

    def block(key, kind, source, parents=(), **fields):
        directory = 'custom' if kind == 'custom' else kind + 's'
        write(root / directory / f'{key}.py', source)
        return dict(uuid=key, name=key.replace('_', ' '), type=kind, language='python',
                    status='not_executed', upstream_blocks=list(parents), **fields)

    write(root / 'metadata.yaml', 'project_type: standalone\nvariables_retention_period: 90d\n')
    load = block('inventory', 'data_loader', """
        if 'data_loader' not in globals():
            from mage_ai.data_preparation.decorators import data_loader
        if 'test' not in globals():
            from mage_ai.data_preparation.decorators import test

        @data_loader
        def read_stock(**kwargs):
            return {'north': 17, 'south': 23}

        @test
        def check_stock(stock, **kwargs):
            assert min(stock.values()) >= 0
    """, downstream_blocks=['units'])
    total = block('units', 'transformer', """
        @transformer
        def count(stock, *args, **kwargs):
            return sum(stock.values())
    """, ['inventory'], downstream_blocks=['publish'], timeout=15)
    export = block('publish', 'data_exporter', """
        import json
        from pathlib import Path

        @data_exporter
        def save(report, **kwargs):
            Path('result.json').write_text(json.dumps(report))
    """, ['units'], downstream_blocks=[])
    doc = dict(uuid=folder.name, name='Daily stock', type='python', callbacks=[],
               conditionals=[], extensions={}, widgets=[], tags=['warehouse', 'daily'],
               blocks=[load, total, export])

    def save():
        write(folder / 'metadata.yaml', json.dumps(doc))

    def assess(error=None, reason=None, *, native_only=False, **settings):
        save()
        report = json.loads(cli('inspect', root, **settings))
        row, = report['pipelines']
        assert row['uuid'] == folder.name
        assert row['triggers_file'] == (folder / 'triggers.yaml').is_file()
        args = ('plan', root, folder.name, '--json')
        if error:
            cli(*args, error=error, **settings)
            cli('run', root, folder.name, error=error,
                PIPELARK_PYTHON=str(home / 'must-not-start'), **settings)
            if not native_only:
                assert row['verdict'] == 'not_plannable' and row['executable_blocks'] is None
                assert reason in row['reason'], row
                return
            settings['PIPELARK_RUNTIME'] = 'mage'
        assert row['verdict'] == 'plannable' and row['reason'] is None
        plan = json.loads(cli(*args, **settings))
        assert plan['pipeline'] == folder.name and plan['revision'] is None
        assert len(plan['blocks']) == row['executable_blocks']
        assert not output.exists()
        return plan

    def port(expected=40, order=None):
        plan = assess()
        assert plan['executor'] == 'local'
        keys = order or ['inventory', 'units', 'publish']
        assert [b['uuid'] for b in plan['blocks']] == keys
        by_id = {b['uuid']: b for b in doc['blocks']}
        for entry in plan['blocks']:
            original = by_id[entry['uuid']]
            assert entry['upstream'] == original['upstream_blocks']
            assert entry['kind'] == original['type'] and entry['language'] == 'python'
            assert entry['timeout'] == original.get('timeout')
        report = json.loads(cli('pipelines', 'check', '--cwd', root, '--json'))
        assert report['source_issues'] == {} and not output.exists()
        assert report['pipelines'][0]['exporters_to_review'] == ['publish']
        cli('pipelines', 'run', folder.name, '--cwd', root)
        assert json.loads(output.read_text()) == expected
        events = json.loads(cli('history', root))['events']
        completed, = [e for e in events if e['state'] == 'completed']
        assert completed['completed'] == completed['attempts'] == len(keys)

    if number == 96:
        for b in doc['blocks']:
            del b['language']
            b['all_upstream_blocks_executed'] = True
        save()
        loader = root / 'data_loaders/inventory.py'
        exporter = root / 'data_exporters/publish.py'
        config = 'from mage_ai.io.config import ConfigFileLoader\n'
        sources = {path: path.read_text() for path in (loader, exporter)}
        loader.write_text(config + 'from mage_ai.io.bigquery import BigQuery\n' + sources[loader])
        exporter.write_text(config + sources[exporter])
        findings = json.loads(cli('pipelines', 'check', '--cwd', root, '--json'))['source_issues']
        reasons = {issue['block']: issue['reason'] for issue in findings[folder.name]}
        assert 'driver bigquery' in reasons['inventory'] and 'PIPELARK_CONNECTIONS' in reasons['inventory']
        assert 'PIPELARK_SECRET_FILES' in reasons['publish'] and 'SQL' not in reasons['publish']
        for path, text in sources.items():
            path.write_text(text)
        doc['blocks'].reverse()
        port()
        return 'legacy implicit Python, reverse ETL, guarded decorators and output check'

    if number == 97:
        branches = [block(f'bin_{i}', 'transformer', f"""
            @transformer
            def subtotal(stock):
                return stock['north'] + {i}
        """, ['inventory'], downstream_blocks=['pack']) for i in range(128)]
        load['downstream_blocks'] = [b['uuid'] for b in branches]
        pack = block('pack', 'custom', """
            @custom
            def combine(*values, **kwargs):
                return {'bins': list(values)}
        """, load['downstream_blocks'][::-1], downstream_blocks=['publish'])
        export['upstream_blocks'] = ['pack']
        doc['blocks'] = [export, pack, *branches, load]
        port({'bins': list(range(144, 16, -1))},
             ['inventory', *load['downstream_blocks'], 'pack', 'publish'])
        return '128 warehouse bins joined in reverse argument order'

    if number == 98:
        doc['blocks'].append(dict(uuid='notes', type='markdown', language='markdown'))
        doc['blocks'].append(block('preview', 'scratchpad', "raise AssertionError('editor only')"))
        doc['widgets'] = [dict(uuid='histogram', type='chart', upstream_blocks=['units'])]
        total['downstream_blocks'].append('histogram')
        port()
        return 'chart, scratchpad and Markdown excluded from execution'

    if number == 99:
        write(root / 'helpers.py', 'def pallets(n, size):\n    return (n + size - 1) // size\n')
        write(root / 'transformers/units.py', """
            from warehouse.helpers import pallets
            @transformer
            def count(stock, **kwargs):
                return pallets(sum(stock.values()), kwargs['configuration']['size'])
        """)
        total.update(configuration={'size': 6}, executor_type='local_python_force')
        write(root / 'metadata.yaml', """
            project_type: standalone
            defaults: &defaults
              pipelark_executor: local
              toolchains: {go: '1.23.1'}
            <<: *defaults
        """)
        assert assess()['toolchains'] == {'go': '1.23.1'}
        port(7)
        return 'merged YAML defaults, package import and block configuration'

    if number == 100:
        write(folder / 'triggers.yaml', """
            triggers:
            - name: morning
              schedule_type: time
              schedule_interval: '@daily'
              start_time: '2026-01-01 06:00:00'
              variables: {region: south}
        """)
        doc['variables'] = dict(region='north', unit='boxes')
        write(root / 'transformers/units.py', """
            @transformer
            def select(stock, *, region, unit, ds):
                return [ds, stock[region], unit]
        """)
        assess()
        cli('run', root, folder.name, PIPELARK_VARIABLES='{"__pipelark_trigger":{"name":"morning"}}',
            error='Saved triggers require the Mage runtime')
        env['PIPELARK_VARIABLES'] = '{"region":"south","ds":"2026-01-31"}'
        port(['2026-01-31', 23, 'boxes'])
        return 'saved trigger blocked, explicit date and region override applied'

    if number == 101:
        write(root / 'transformers/units.py', """
            @transformer
            def count(stock, **kwargs):
                return sum(stock.values())
            @test
            def reconcile(units, **kwargs):
                assert units == kwargs['expected'], 'stock discrepancy'
        """)
        doc['variables'] = dict(expected=42)
        assess()
        cli('run', root, folder.name, error='stock discrepancy')
        doc['variables']['expected'] = 40
        port()
        return 'failed Mage @test stopped export, corrected reconciliation passed'

    if number == 102:
        doc.update(cache_block_output_in_memory=True, run_pipeline_in_one_process=False)
        assess('In-memory outputs require', 'run_pipeline_in_one_process')
        doc['run_pipeline_in_one_process'] = True
        port()
        return 'in-memory cache requires a shared process'

    if number == 103:
        write(root / 'metadata.yaml', """
            project_type: standalone
            retry_config: {retries: 3, delay: 5, max_delay: 60, exponential_backoff: true}
        """)
        assess('Project retries require', native_only=True)
        write(root / 'metadata.yaml', 'project_type: standalone\nretry_config: {retries: 0}\n')
        port()
        return 'project backoff policy requires compatibility, single attempt port passed'

    if number == 104:
        export['retry_config'] = dict(retries=2, delay=10)
        assess('Block retries require', native_only=True)
        export['retry_config']['retries'] = 0
        port()
        return 'export retries require compatibility, no replay in native mode'

    if number == 105:
        doc['retry_config'] = dict(retries=1)
        assess('pipeline-level retries', 'Pipeline retries')
        cli('plan', root, folder.name, '--json', error='pipeline-level retries', PIPELARK_RUNTIME='mage')
        return 'pipeline retry policy rejected by both planners'

    if number == 106:
        path = 'shared/stock_reader.py'
        (root / 'shared').mkdir()
        local = root / 'data_loaders/inventory.py'
        local.rename(root / path)
        load['configuration'] = dict(file_source=dict(path=path))
        assess('file_source', native_only=True)
        (root / path).rename(local)
        load['configuration'] = dict(file_source=dict(path='data_loaders/inventory.py'))
        local.write_text('from mage_ai.settings.repo import get_repo_path as root_dir\n'
                         'from pathlib import Path\nassert Path(root_dir()) == Path.cwd()\n' + local.read_text())
        port()
        return 'Mage file_source identified before dispatch and moved to local loader'

    if number == 107:
        total['downstream_blocks'].append('retired_export')
        assess('Unknown downstream block retired_export', 'Unknown downstream block')
        assert 'retired_export' not in cli('inspect', root)
        total['downstream_blocks'].remove('retired_export')
        port()
        return 'stale downstream reference diagnosed without exposing the missing ID'

    if number == 108:
        load['configuration'] = dict(dynamic=True)
        write(root / 'data_loaders/inventory.py', """
            @data_loader
            def regions(**kwargs):
                return [[{'north': 17}, {'south': 23}], [{'block_uuid': 'n'}, {'block_uuid': 's'}]]
        """)
        assess('unsupported block inventory', 'Unsupported execution settings')
        return 'dynamic region fan-out retained on Mage'

    if number == 109:
        total['configuration'] = dict(dynamic=dict(reduce_output_upstream=['inventory']))
        assess('unsupported block units', 'Unsupported execution settings')
        return 'selective dynamic v2 reduction retained on Mage'

    if number == 110:
        gate = block('ready', 'sensor', """
            @sensor
            def check_arrival(**kwargs):
                return kwargs.get('arrived', False)
        """, downstream_blocks=['inventory'])
        doc['blocks'].insert(0, gate)
        load['upstream_blocks'] = ['ready']
        assess('unsupported block ready', 'Unsupported execution settings')
        return 'arrival sensor cannot be skipped during cutover'

    if number == 111:
        doc['callbacks'] = [block('receipt', 'callback', """
            @on_success
            def receipt(**kwargs):
                print('stock received')
        """, ['publish'])]
        export.update(has_callback=True, downstream_blocks=['receipt'])
        assess('pipelines with callbacks', 'Callbacks')
        return 'post-export success callback retained on Mage'

    if number == 112:
        doc['conditionals'] = [block('eligible', 'conditional', """
            @condition
            def eligible(**kwargs):
                return kwargs.get('open_day', False)
        """, ['publish'])]
        export['conditional_blocks'] = ['eligible']
        assess('pipelines with conditionals', 'Conditionals')
        return 'conditional publication gate retained on Mage'

    if number == 113:
        assess('inherited executor', 'Unsupported execution settings', DEFAULT_EXECUTOR_TYPE='k8s')
        env['DEFAULT_EXECUTOR_TYPE'] = 'local_python'
        port()
        return 'inherited Kubernetes executor detected, local copy verified'

    if number == 114:
        doc['uuid'] = 'before_rename'
        assess('Pipeline UUID mismatch', 'must match its directory')
        doc['uuid'] = folder.name
        port()
        return 'renamed pipeline reconciled with its directory'

    if number == 'offline-gate':
        save()
        return offline_gate(home, root, env)

    assert number == 115
    save()
    for i in range(200):
        name = f'location_{i:03}'
        target = folder.parent / name
        location = dict(doc, uuid=name, type='streaming' if i % 4 == 0 else 'python')
        write(target / 'metadata.yaml', json.dumps(location))
        if i % 5 == 0:
            write(target / 'triggers.yaml', 'triggers: []')
    for name in ('.archive', '__pycache__'):
        (folder.parent / name).mkdir()
    report = json.loads(cli('pipelines', 'list', '--cwd', root, '--json'))
    assert report['summary'] == dict(total=201, plannable=151, not_plannable=50)
    daily, *rows = report['pipelines']
    assert daily['uuid'] == folder.name and daily['executable_blocks'] == 3
    for i, row in enumerate(rows):
        assert row['uuid'] == f'location_{i:03}' and row['triggers_file'] == (i % 5 == 0)
        if i % 4 == 0:
            assert 'Unsupported pipeline type' in row['reason']
        else:
            assert row['executable_blocks'] == 3 and row['reason'] is None
    cli('plan', root, 'location_000', '--json', error='Only Python pipelines')
    cli('run', root, 'location_199')
    assert json.loads(output.read_text()) == 40
    return '201 pipelines, 151 static, 50 streaming, 40 trigger files, shared blocks'


def offline_gate(home, root, env):
    exports = home / 'exports'
    exports.mkdir()
    manifest = exports / 'gate.json'
    batch = exports / 'batch.json'
    mage, candidate = exports / 'mage.jsonl', exports / 'candidate.jsonl'
    pair = dict(mage=mage.name, pipelark=candidate.name, key=['id'], allow_empty=True)
    selected = dict(id='daily_stock', checks={'publish': [1]})
    gate = dict(format='pipelark-migration-gate-v1', parity=batch.name, pipelines=[selected])
    manifest.write_text(json.dumps(gate))
    batch.write_text(json.dumps(dict(format='pipelark-parity-v1', checks=[pair])))

    def check(code, reason=None):
        result = subprocess.run([BIN, 'migration-gate', root, manifest], cwd=home, env=env,
                                text=True, capture_output=True, timeout=30)
        report = json.loads(result.stdout)
        assert result.returncode == code and report['status'] == ('ready', 'blocked', 'error')[code], report
        assert not (root / 'result.json').exists()
        assert all(name not in result.stdout for name in ('daily_stock', 'publish', 'private-id', str(home)))
        if 'error' in report:
            assert report['error'] == reason, report
        else:
            assert report['pipelines'][0]['reasons'] == ([reason] if reason else []), report

    mage.write_text('{"id":"private-id"}\n')
    check(2, 'parity_error')
    candidate.write_text('{"id":"other"}\n')
    check(1, 'parity_different')
    candidate.write_text(mage.read_text())
    check(0)

    # Exercise malformed subprocess output with a fresh comparison as the control.
    module = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'scripts/migration_gate.py'))
    report = json.loads(subprocess.check_output([BIN, 'parity', batch], cwd=home, env=env, timeout=30))
    module['validate_parity'](0, report)
    comparison, = report['checks']
    invalid = [
        (2, {}), (0, {'status': 'different'}), (0, {'total': 2}),
        (0, {'summary': {'match': True, 'different': 0, 'error': 0}}),
    ]
    for patch in [
        {'status': 'unknown'}, {'index': 2}, {'candidate': {}},
        {'candidate': {'rows': 2, 'null_fields': 0}},
        {'baseline': {'rows': -1, 'null_fields': 0}},
        {'missing_keys': 1}, {'changed_keys': False},
    ]:
        invalid.append((0, {'checks': [comparison | patch]}))
    for code, changes in invalid:
        try:
            module['validate_parity'](code, report | changes)
        except module['GateError'] as error:
            assert str(error) == 'parity_failed'
        else:
            raise AssertionError((code, changes))

    selected['checks'] = {'units': [1]}
    manifest.write_text(json.dumps(gate))
    check(1, 'exporter_not_covered')
    selected['checks'] = {'publish': [1, 2]}
    manifest.write_text(json.dumps(gate))
    check(2, 'checks_not_assigned')
    selected['checks'] = {'publish': [1]}
    manifest.write_text(json.dumps(gate))
    mage.write_text('')
    candidate.write_text('')
    check(1, 'no_rows_compared')
    batch.unlink()
    check(2, 'parity_failed')
    return 'offline migration gate checks exporter coverage, missing files, differences and empty pairs'


if __name__ == '__main__':
    failures = []
    for number in (*range(96, 116), 'offline-gate'):
        start = monotonic()
        try:
            with TemporaryDirectory(prefix='migration-') as tmp:
                result = exercise(Path(tmp).resolve(), number)
            print(f'{number} {result}: {monotonic()-start:.3f}s', flush=True)
        except Exception:
            traceback.print_exc()
            failures.append(number)
    if failures:
        raise SystemExit(f'Failed rounds: {failures}')
