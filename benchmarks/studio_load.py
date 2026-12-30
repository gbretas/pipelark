"""Four simultaneous Studio submissions, each processing a million orders."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
from pathlib import Path
import sqlite3
from statistics import median
import sys
from tempfile import TemporaryDirectory
import time

from studio import MISSING, TOTAL, generate, server, setup

LOADER = """@data_loader
def load(offset, **kwargs):
    import os
    import pandas as pd
    frame = pd.read_csv(os.environ['SOURCE'])
    frame['customer'] += offset
    return frame
"""
EXPORT = """@data_exporter
def export(total, missing, execution_partition, **kwargs):
    from contextlib import closing
    import os, sqlite3
    rows = total.merge(missing, how='left', on='customer').fillna(0).astype('int64')
    with closing(sqlite3.connect(os.environ['DEST'])) as db, db:
        db.executemany('INSERT INTO report VALUES (?,?,?,?,?)',
                       ((execution_partition, *row) for row in rows.itertuples(index=False, name=None)))
"""


def benchmark(home):
    root = home / 'project'
    setup(root, 0)
    (home / 'settings').mkdir(mode=0o700)
    names = [f'orders_{i}' for i in range(4)]
    template = json.loads((root / 'pipelines/orders/metadata.yaml').read_text())
    for name in names:
        folder = root / 'pipelines' / name
        folder.mkdir()
        (folder / 'metadata.yaml').write_text(json.dumps(dict(template, uuid=name, name=name)))
    for path, body in [('data_loaders/generate_orders.py', LOADER),
                       ('transformers/total_amount.py', TOTAL),
                       ('transformers/even_count.py', MISSING),
                       ('data_exporters/report.py', EXPORT)]:
        (root / path).write_text(body)
    source, dest = home / 'orders.csv', home / 'report.db'
    expected = generate(source, 1_000_000)
    config = dict(PIPELARK_MAX_RUNS='4', PIPELARK_PYTHON=sys.executable, PYTHONNOUSERSITE='1',
                  SOURCE=str(source), DEST=str(dest))
    with closing(sqlite3.connect(dest)) as db, server(home, 'write', restore=True, config=config) as clients:
        db.execute('CREATE TABLE report(partition TEXT, customer INTEGER, net INTEGER, orders INTEGER, '
                   'missing INTEGER, PRIMARY KEY(partition, customer))')
        cli, mcp, _ = clients
        samples = []
        with ThreadPoolExecutor(max_workers=4) as pool:
            for wave in range(11):
                start = time.perf_counter()
                jobs = [(cli if (wave+i)%2 else mcp, name, (4*wave+i)*10000)
                        for i, name in enumerate(names)]
                futures = [pool.submit(call, 'runs.start', name, parameters={'offset': offset})
                           for call, name, offset in jobs]
                runs = {f.result()['partition']: (name, offset)
                        for f, (_, name, offset) in zip(futures, jobs)}
                assert len(runs) == 4
                while time.perf_counter() - start < 30:
                    events = [e for e in mcp('runs.history')['events']
                              if e['partition'] in runs and e['state'] != 'running']
                    if len(events) == 4:
                        break
                    time.sleep(.01)
                else:
                    raise TimeoutError('Missing terminal events')
                elapsed = time.perf_counter() - start
                assert {e['partition'] for e in events} == runs.keys()
                overlap = min(e['started_ms'] + e['duration_ms'] for e in events) - max(e['started_ms'] for e in events)
                assert overlap > 0
                for event in events:
                    name, offset = runs[event['partition']]
                    assert event['pipeline'] == name and event['state'] == 'completed', event
                    rows = db.execute('SELECT customer-?, net, orders, missing FROM report WHERE partition=? '
                                      'ORDER BY customer', (offset, event['partition'])).fetchall()
                    assert rows == expected, name
                assert db.execute('SELECT count(*) FROM report').fetchone()[0] == (wave+1)*40000
                print(wave, round(elapsed*1000, 2), overlap, flush=True)
                if wave:
                    samples.append(elapsed)
        print('median_ms', round(median(samples)*1000, 2), 'runs_per_second', round(40/sum(samples), 2))


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    with TemporaryDirectory() as tmp:
        benchmark(Path(tmp).resolve())
