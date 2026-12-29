"""Run rounds 11–15 directly against native.py with disposable Python projects."""

import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from textwrap import dedent


WORKER = Path(__file__).resolve().parents[1] / 'native.py'


def mage_inputs(add, root):
    for i in range(32):
        add(f'source_{i}', 'data_loader', f"""
            if 'data_loader' not in globals():
                from mage_ai.data_preparation.decorators import data_loader
            @data_loader
            def load():
                return {{'id': {i}}}
        """)
    add('combine', 'custom', """
        assert df_1 is source_31 and df_32 is source_0
        @custom
        def combine(*rows):
            assert all(row is globals()[f'df_{i}'] for i, row in enumerate(rows, 1))
            assert [row['id'] for row in rows] == list(reversed(range(32)))
    """, [f'source_{i}' for i in reversed(range(32))])


def local_modules(add, root):
    (root / 'helpers.py').write_text('seen = []\n')
    (root / 'shared').mkdir()
    (root / 'shared' / '__init__.py').write_text('from .state import seen\n')
    (root / 'shared' / 'state.py').write_text('seen = []\n')
    for i in range(128):
        add(f'use_{i}', 'custom', f"""
            from helpers import seen
            from demo.shared import seen as qualified
            @custom
            def use():
                assert len(seen) == len(qualified) == {i}
                seen.append({i})
                qualified.append({i})
        """)


def decorators(add, root):
    for i in range(64):
        add(f'load_{i}', 'data_loader', """
            from mage_ai.data_preparation.decorators import data_loader as load, test as check
            @load
            def read(**kwargs):
                return kwargs['block_uuid'], 42
            @check
            def first(key, number, **kwargs):
                assert key == kwargs['block_uuid'] and number == 42
                kwargs['context'][key] = number
            @check
            def second(key, number, **kwargs):
                context = kwargs['context']
                assert context.pop(key) == number
                context['checked'] = context.get('checked', 0) + 1
        """)
    add('finish', 'data_exporter', """
        @data_exporter
        def finish(*rows, **kwargs):
            assert rows == tuple([f'load_{i}', 42] for i in range(64))
            assert kwargs['context'] == {'checked': 64}
    """, [f'load_{i}' for i in range(64)])


def fanout(add, root):
    add('seed', 'data_loader', """
        import weakref
        class Row(dict):
            pass
        @data_loader
        def seed(**kwargs):
            row = Row(visits=0)
            kwargs['context']['row'] = weakref.ref(row)
            return row
    """)
    for i in range(512):
        add(f'branch_{i}', 'transformer', f"""
            @transformer
            def branch(row):
                assert row['visits'] == {i}
                row['visits'] += 1
                return row['visits']
        """, ['seed'])
    add('join', 'data_exporter', """
        @data_exporter
        def collect(*counts, **kwargs):
            assert counts == tuple(range(512, 0, -1))
            assert kwargs['context']['row']() is None
    """, [f'branch_{i}' for i in reversed(range(512))])


def variables(add, root):
    add('start', 'data_loader', """
        @data_loader
        def start(**kwargs):
            assert kwargs['data'] == 'variable'
            assert kwargs['block_uuid'] == 'start'
            kwargs['context']['start'] = 1
            return 99
    """)
    add('end', 'transformer', """
        @transformer
        def transform(data, **kwargs):
            assert data == 99 and kwargs['context']['start'] == 1
            assert kwargs['region'] == 'run' and kwargs['limit'] == 20
            assert kwargs['enabled'] is False and kwargs['block_uuid'] == 'end'
            assert kwargs['pipeline_uuid'] == 'stress' and kwargs['execution_partition'] == 'part'
            assert all(kwargs[f'k{i}'] == i for i in range(1000))
            return data
        @test
        def verify(data, **kwargs):
            assert data == 99 and kwargs['limit'] == 20
    """, ['start'])
    return ({'region': 'default', 'limit': 10, 'enabled': False, 'data': 'variable'},
            {'region': 'env', 'limit': 20},
            {'region': 'run', 'block_uuid': 'ignored', **{f'k{i}': i for i in range(1000)}})


def run(scenario, root):
    root.mkdir()
    blocks, inputs = {}, []

    def add(key, kind, source, parents=()):
        folder = root / ('custom' if kind == 'custom' else kind + 's')
        folder.mkdir(exist_ok=True)
        (folder / f'{key}.py').write_text(dedent(source), encoding='utf-8')
        blocks[key] = dict(uuid=key, type=kind)
        inputs.append((key, parents))

    defaults, env, overrides = scenario(add, root) or ({}, {}, {})
    payload = [overrides, inputs, defaults, blocks, {}]
    commands = ''.join(json.dumps(item) + '\n' for item in [payload, *blocks])
    result = subprocess.run(
        [sys.executable, '-I', '-S', '-B', WORKER, root, 'stress', 'part'],
        input=commands, text=True, capture_output=True, timeout=20, cwd=root,
        env={'PIPELARK_VARIABLES': json.dumps(env)},
    )
    if result.returncode or result.stdout.splitlines() != ['ready'] + ['1', 'done'] * len(blocks):
        raise RuntimeError(result.stderr or 'Unexpected worker protocol')
    return len(blocks)


if __name__ == '__main__':
    failed = 0
    for number, scenario in enumerate((mage_inputs, local_modules, decorators, fanout, variables), 11):
        with TemporaryDirectory(prefix='pipelark-stress-') as folder:
            try:
                count = run(scenario, Path(folder) / 'demo')
                print(f'{number} {scenario.__name__} PASS ({count} blocks)')
            except (RuntimeError, subprocess.TimeoutExpired) as error:
                print(f'{number} {scenario.__name__} FAIL\n{error}')
                failed += 1
    sys.exit(bool(failed))
