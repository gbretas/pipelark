"""Measure fresh CLI runs from CSV ingestion to a committed SQLite report."""
import os
from pathlib import Path
import sqlite3
import statistics
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

from cli import MAGE, setup


LOADER = """@data_loader
def load(**kwargs):
    import time, os
    from pathlib import Path
    Path(os.environ['START']).write_text(str(time.perf_counter_ns()))
    before = time.perf_counter_ns()
    import pandas as pd
    elapsed = time.perf_counter_ns() - before
    Path(os.environ['IMPORT']).write_text(str(elapsed))
    Path(os.environ['READ']).write_text(str(time.perf_counter_ns()))
    return pd.read_csv(os.environ['SOURCE'])
"""
TOTAL = """@transformer
def aggregate(frame, **kwargs):
    return frame.groupby('customer', as_index=False).agg(
        net_cents=('cents', 'sum'), orders=('cents', 'size'))
"""
MISSING = """@transformer
def missing(frame, **kwargs):
    return frame[frame.region.isna()].groupby('customer').size().reset_index(name='missing')
"""
EXPORT = """@data_exporter
def export(total, missing, **kwargs):
    import os, sqlite3, time
    from pathlib import Path
    from contextlib import closing
    rows = total.merge(missing, how='left', on='customer').fillna(0).astype('int64')
    with closing(sqlite3.connect(os.environ['DEST'])) as db, db:
        db.execute('CREATE TABLE report(customer INTEGER PRIMARY KEY, net_cents INTEGER, orders INTEGER, missing INTEGER)')
        db.executemany('INSERT INTO report VALUES (?,?,?,?)', rows.itertuples(index=False, name=None))
    Path(os.environ['END']).write_text(str(time.perf_counter_ns()))
"""


def generate(path, size):
    expected = {}
    with path.open('w') as stream:
        stream.write('customer,cents,region\n')
        for i in range(size):
            customer = i % 10000
            cents = (i * 137 % 100_000) * (-1 if i % 11 == 0 else 1)
            region = 'São Paulo' if i % 17 else ''
            stream.write(f'{customer},{cents},{region}\n')
            row = expected.setdefault(customer, [0, 0, 0])
            row[0] += cents
            row[1] += 1
            row[2] += not region
    return [(key, *values) for key, values in sorted(expected.items())]


def trial(engine, home, source, expected):
    root = home / 'project'
    setup(root, 0)
    for filename, body in [('data_loaders/generate_orders.py', LOADER),
                           ('transformers/total_amount.py', TOTAL),
                           ('transformers/even_count.py', MISSING),
                           ('data_exporters/report.py', EXPORT)]:
        (root / filename).write_text(body)
    dest, start, end = home / 'report.db', home / 'start', home / 'end'
    env = dict(HOME=str(home), PATH=str(MAGE.parent) + os.pathsep + os.defpath,
               PIPELARK_PYTHON=sys.executable, PIPELARK_RUNTIME='native',
               MAGE_DATA_DIR=str(home / 'mage_data'), SOURCE=str(source), DEST=str(dest),
               START=str(start), END=str(end), IMPORT=str(home/'import'), READ=str(home/'read'), PYTHONNOUSERSITE='1', LANG='en_US.UTF-8')
    before = time.perf_counter_ns()
    proc = subprocess.run([engine, 'run', root, 'orders'], cwd=home, env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
    after = time.perf_counter_ns()
    if proc.returncode or not dest.exists() or not end.exists():
        raise RuntimeError(proc.stdout.decode(errors='replace')[-1800:])
    with sqlite3.connect(dest.as_uri() + '?mode=ro', uri=True) as db:
        actual = db.execute('SELECT * FROM report ORDER BY customer').fetchall()
    db.close()
    if actual != expected:
        raise ValueError(f'{engine.name} produced an incorrect report')
    entered, committed = int(start.read_text()), int(end.read_text())
    imported = int((home / 'import').read_text())
    read = int((home / 'read').read_text())
    intervals = entered-before, imported, committed-read, after-committed, after-before
    return [round(t / 1e6, 2) for t in intervals]


if __name__ == '__main__':
    engines = [Path(sys.argv[1]).resolve(), MAGE]
    print('rows trial cli startup_ms pandas_import_ms read_to_commit_ms shutdown_ms total_ms')
    with TemporaryDirectory() as tmp:
        for size in (100_000, 1_000_000):
            source = Path(tmp) / 'orders.csv'
            expected = generate(source, size)
            samples = {e: [] for e in engines}
            for i in range(7):
                for engine in engines[::1 if i % 2 == 0 else -1]:
                    home = Path(tmp) / f'{size}_{i}_{engine.name}'
                    times = trial(engine, home, source, expected)
                    print(size, i, engine.name, *times, flush=True)
                    if i:
                        samples[engine].append(times)
            for engine, rows in samples.items():
                print(size, 'median', engine.name,
                      *(round(statistics.median(col), 2) for col in zip(*rows)), flush=True)
