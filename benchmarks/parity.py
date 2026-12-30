"""Compare a disposable pandas migration against Mage and independent expected rows."""
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory

from cli import MAGE, PIPELARK, setup

# (order ID, revision, amount in cents, nullable region)
SALE = ['A', 1, 1790, 'São Paulo']
REFUND = ['B', 1, -300, None]
FIX = ['A', 2, 1400, 'São Paulo']
CASES = {
    'empty': ([], []),
    'single': ([SALE], [SALE]),
    'refund_and_null': ([SALE, REFUND], [SALE, REFUND]),
    'duplicate_delivery': ([SALE, SALE, REFUND], [SALE, REFUND]),
    'late_correction': ([SALE, REFUND, FIX], [FIX, REFUND]),
    'out_of_order': ([FIX, REFUND, SALE], [FIX, REFUND]),
    'invalid': ([['A', 1, None, 'East']], None),
}

LOADER = """import pandas as pd
import json, os
from pathlib import Path

@data_loader
def read_orders(**kwargs):
    data = json.loads(Path(os.environ['ORDERS']).read_text())
    return pd.DataFrame(data, columns=['id','revision','cents','region']).astype(
        {'id':'string', 'revision':'int64', 'cents':'Int64', 'region':'string'})
"""

TRANSFORM = """@transformer
def current_orders(frame, **kwargs):
    if frame['cents'].isna().any():
        raise ValueError('missing synthetic amount')
    return frame.sort_values(['id','revision']).drop_duplicates('id', keep='last')
"""

EXPORT = """import json, os
from pathlib import Path

@data_exporter
def report(frame, count, **kwargs):
    result = dict(columns=list(frame.columns), types=list(map(str,frame.dtypes)),
                  rows=json.loads(frame.to_json(orient='values')), input_count=count,
                  total=int(frame['cents'].sum()), null_regions=int(frame.region.isna().sum()))
    with Path(os.environ['RESULT']).open('x') as out:
        json.dump(result, out)
"""


OUTPUTS = [
    ('list', [1, 2], [1, 2]),
    ('tuple', (1, 2), [1, 2]),
    ('singleton', [1], 1),
    ('empty_list', [], []),
    ('none', None, []),
    ('records', [{'a': 1}, {'a': 2}], [{'a': 1}, {'a': 2}]),
]


def replay(home, engine, case, rows, policy="shared"):
    root = home / 'project'
    setup(root, 0)
    if policy != 'shared':
        metadata = root / 'pipelines/orders/metadata.yaml'
        doc = json.loads(metadata.read_text())
        for block in doc['blocks'][:2]:
            block['pipelark_output'] = policy
        metadata.write_text(json.dumps(doc))
    if case in CASES:
        (root / 'data_loaders/generate_orders.py').write_text(LOADER)
        (root / 'transformers/total_amount.py').write_text(TRANSFORM)
        (root / 'transformers/even_count.py').write_text(
            '@transformer\ndef count_rows(frame, **kwargs):\n    return len(frame)\n')
        (root / 'data_exporters/report.py').write_text(EXPORT)
    else:
        (root / 'data_loaders/generate_orders.py').write_text(
            f'@data_loader\ndef load(**kwargs):\n    return {rows!r}\n')
        for branch in ['total_amount', 'even_count']:
            (root / f'transformers/{branch}.py').write_text(
                '@transformer\ndef capture(*args, **kwargs):\n    return dict(values=args)\n')
    source, sink = home / 'orders.json', home / 'report.json'
    source.write_text(json.dumps(rows))
    env = dict(HOME=str(home), PATH=str(MAGE.parent) + os.pathsep + os.defpath,
               PIPELARK_PYTHON=sys.executable, PIPELARK_RUNTIME='native',
               MAGE_DATA_DIR=str(home / 'mage_data'), ORDERS=str(source), RESULT=str(sink),
               PYTHONNOUSERSITE='1', LANG='en_US.UTF-8')
    proc = subprocess.run([engine, 'run', root, 'orders'], cwd=home, env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
    if case == 'invalid':
        if proc.returncode and not sink.exists() and b'missing synthetic amount' in proc.stdout:
            return None
    elif not proc.returncode and sink.exists():
        return json.loads(sink.read_text())
    raise RuntimeError(f'{case} {engine.name}: {proc.stdout.decode(errors="replace")[-1500:]}')


def check_validation_mode(home, engine, *flags):
    root = home / 'project'
    setup(root, 3)
    with (root / 'transformers/total_amount.py').open('a') as block:
        block.write("""
@test
def reject_total(total, *args, **kwargs):
    assert total < 3, 'synthetic total exceeds budget'
""")
    sink = home / 'report.json'
    env = dict(HOME=str(home), PATH=str(MAGE.parent) + os.pathsep + os.defpath,
               PIPELARK_PYTHON=sys.executable, PIPELARK_RUNTIME='native',
               MAGE_DATA_DIR=str(home / 'mage_data'), RESULT=str(sink),
               READY=str(home / 'ready'), PYTHONNOUSERSITE='1', LANG='en_US.UTF-8')
    proc = subprocess.run([engine, 'run', root, 'orders', *flags], cwd=home, env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
    if engine == MAGE and not flags:
        if not proc.returncode and sink.exists() and json.loads(sink.read_text()) == [3, 2]:
            return
    elif proc.returncode and not sink.exists() and b'synthetic total exceeds budget' in proc.stdout:
        return
    raise RuntimeError(f'Unexpected validation behavior for {engine.name} {flags}: {proc.stdout[-500:]!r}')


def check_export_retry(home, engine, fault):
    root = home / 'project'
    setup(root, 100)
    sink = home / 'report.db'
    with sqlite3.connect(sink) as db:
        db.execute('CREATE TABLE report (batch INTEGER PRIMARY KEY, total INTEGER, even_count INTEGER)')
    (root / 'data_exporters/report.py').write_text("""import os, sqlite3

@data_exporter
def deliver(total, even_count, **kwargs):
    with sqlite3.connect(os.environ['DEST']) as db:
        db.execute('INSERT INTO report VALUES (1, ?, ?) ON CONFLICT(batch) DO NOTHING', (total, even_count))
        if os.environ['FAULT'] == 'before':
            raise RuntimeError('synthetic interrupt')
    if os.environ['FAULT'] == 'after':
        raise RuntimeError('synthetic interrupt')
""")
    env = dict(HOME=str(home), PATH=str(MAGE.parent) + os.pathsep + os.defpath,
               PIPELARK_PYTHON=sys.executable, PIPELARK_RUNTIME='native',
               MAGE_DATA_DIR=str(home / 'mage_data'), DEST=str(sink),
               READY=str(home / 'ready'), PYTHONNOUSERSITE='1', LANG='en_US.UTF-8')
    for stage in (fault, 'retry'):
        proc = subprocess.run([engine, 'run', root, 'orders'], cwd=home, env=dict(env, FAULT=stage),
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
        if stage == 'retry':
            proc.check_returncode()
        elif not proc.returncode or b'synthetic interrupt' not in proc.stdout:
            raise RuntimeError(f'{engine.name} missed the {fault}-commit failure')
        with sqlite3.connect(sink) as db:
            rows = db.execute('SELECT * FROM report').fetchall()
        expected = [] if stage == 'before' else [(1, 4950, 50)]
        if rows != expected:
            raise ValueError(f'{engine.name} {fault} {stage}: {rows!r} != {expected!r}')


def main():
    with TemporaryDirectory() as tmp:
        for fault in ('before', 'after'):
            for engine in (PIPELARK, MAGE):
                check_export_retry(Path(tmp) / fault / engine.name, engine, fault)
            print(f'{fault}-commit failure and retry PASS', flush=True)
        check_validation_mode(Path(tmp) / 'native_checks', PIPELARK)
        check_validation_mode(Path(tmp) / 'mage_default', MAGE)
        check_validation_mode(Path(tmp) / 'mage_checks', MAGE, '--test')
        print('Validation policy verified. Only Mage CLI without --test reached the exporter.', flush=True)
        for case, rows, expected in [(k, *v) for k, v in CASES.items()] + OUTPUTS:
            reference = None if case not in CASES or expected is None else dict(
                columns=['id','revision','cents','region'], types=['string','int64','Int64','string'],
                rows=expected, input_count=len(rows), total=sum(row[2] for row in expected),
                null_regions=sum(row[3] is None for row in expected))
            if case not in CASES:
                reference = [{'values': [expected]}] * 2
            for engine in (PIPELARK, MAGE):
                actual = replay(Path(tmp) / case / engine.name, engine, case, rows)
                if actual != reference:
                    raise ValueError(f'{case} {engine.name}: {actual!r} != {reference!r}')
            if case in CASES:
                for policy in ('copy', 'parquet'):
                    actual = replay(Path(tmp) / case / policy, PIPELARK, case, rows, policy)
                    if actual != reference:
                        raise ValueError(f'{case} {policy}: {actual!r} != {reference!r}')
            print(case, 'PASS', flush=True)


if __name__ == '__main__':
    main()
