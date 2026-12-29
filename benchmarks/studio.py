"""Measure Studio submission through SQLite commit and visible run history."""
from contextlib import closing
from pathlib import Path
import sqlite3
from statistics import median
import sys
from tempfile import TemporaryDirectory
import time

from orders import EXPORT, LOADER, MISSING, TOTAL, generate, setup

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tests'))
from stress_operations import server


def trial(submit, observe, home, expected):
    dest = home / 'report.db'
    before = time.perf_counter_ns()
    partition = submit('runs.start', 'orders')['partition']
    admitted = time.perf_counter_ns()
    while time.perf_counter_ns() - before < 30_000_000_000:
        events = observe('runs.history')['events']
        terminal = next((e for e in events if e['partition'] == partition and e['state'] != 'running'), None)
        if terminal:
            break
        time.sleep(.01)
    else:
        raise TimeoutError('No terminal event')
    visible = time.perf_counter_ns()
    if terminal['state'] != 'completed':
        raise RuntimeError(terminal)
    committed = int((home / 'end').read_text())
    if not before < committed <= visible:
        raise ValueError('Commit marker outside trial')
    with closing(sqlite3.connect(dest.as_uri() + '?mode=ro', uri=True)) as db:
        actual = db.execute('SELECT * FROM report ORDER BY customer').fetchall()
    if actual != expected:
        raise ValueError('Customer report mismatch')
    dest.unlink()
    return [(stamp - before) / 1e6 for stamp in (admitted, committed, visible)]


def benchmark(home):
    root = home / 'project'
    setup(root, 0)
    (home / 'settings').mkdir(mode=0o700)
    for filename, body in [('data_loaders/generate_orders.py', LOADER),
                           ('transformers/total_amount.py', TOTAL),
                           ('transformers/even_count.py', MISSING),
                           ('data_exporters/report.py', EXPORT)]:
        (root / filename).write_text(body)
    config = {name: str(home / name.lower()) for name in ('START', 'END', 'IMPORT', 'READ')}
    config.update(PIPELARK_PYTHON=sys.executable, SOURCE=str(home / 'orders.csv'),
                  DEST=str(home / 'report.db'), PYTHONNOUSERSITE='1')
    expected = generate(Path(config['SOURCE']), 1_000_000)
    with server(home, 'write', restore=True, config=config) as (cli, mcp, _):
        print('Studio', cli('pipelines.list')['version'], 'Python', sys.version.split()[0])
        print('round client accepted_ms committed_ms history_ms')
        samples = {'cli': [], 'mcp': []}
        clients = [('cli', cli), ('mcp', mcp)]
        for i in range(21):
            for name, submit in clients:
                values = trial(submit, mcp, home, expected)
                print(i, name, *(round(v, 2) for v in values), flush=True)
                if i:
                    samples[name].append(values)
            clients.reverse()
        for name, rows in samples.items():
            for label, stat in [('median', median), ('p95', lambda xs: sorted(xs)[18])]:
                print(label, name, *(round(stat(col), 2) for col in zip(*rows)))


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Enable assertions')
    with TemporaryDirectory() as tmp:
        benchmark(Path(tmp).resolve())
