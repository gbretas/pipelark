"""Run synthetic native CLI jobs in one disposable project (requires psutil).

    .venv/bin/python benchmarks/concurrent_runs.py --runs 4 --rows 250000

Set PIPELARK_BIN to select a different build. Timing includes CLI startup
and a file barrier that aligns the workers before data generation.
The sampled RSS sum includes CLIs and registered workers, counts shared
pages per process and can miss short peaks. Worker peaks come from getrusage.
"""
import argparse
import json
import os
from pathlib import Path
import platform
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

import psutil

DEFAULT_BIN = Path(__file__).resolve().parents[1] / 'target/debug/pipelark'

LOADER = """@data_loader
def generate(**kwargs):
    import os, time
    from pathlib import Path
    ready = Path(os.environ['READY'])
    (ready / str(os.getpid())).touch()
    deadline = time.monotonic() + 10
    while len(list(ready.iterdir())) < int(os.environ['RUNS']):
        if time.monotonic() > deadline:
            raise TimeoutError('Waiting for the other loaders')
        time.sleep(.001)
    kwargs['context']['start'] = time.monotonic_ns()
    start = int(os.environ['OFFSET'])
    return list(range(start, start + int(os.environ['ROWS'])))
"""

TRANSFORM = """@transformer
def price(orders, **kwargs):
    return [order * 3 + 7 for order in orders]
"""

EXPORT = """@data_exporter
def report(prices, **kwargs):
    import json, os, resource, sys, time
    from pathlib import Path
    result = dict(rows=len(prices), total=sum(prices), start=kwargs['context']['start'],
                  end=time.monotonic_ns())
    peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    result['peak_mib'] = peak / (1024**2 if sys.platform == 'darwin' else 1024)
    Path(os.environ['OUTPUT']).write_text(json.dumps(result))
"""


def setup(root, names):
    (root / 'metadata.yaml').write_text('project_type: standalone\n')
    blocks = []
    for name, kind, code in [('generate', 'data_loader', LOADER),
                             ('price', 'transformer', TRANSFORM),
                             ('report', 'data_exporter', EXPORT)]:
        directory = root / (kind + 's')
        directory.mkdir()
        (directory / (name + '.py')).write_text(code)
        parents = [blocks[-1]['uuid']] if blocks else []
        blocks.append(dict(uuid=name, type=kind, upstream_blocks=parents))
    for name in names:
        folder = root / 'pipelines' / name
        folder.mkdir(parents=True)
        (folder / 'metadata.yaml').write_text(json.dumps(dict(uuid=name, blocks=blocks)))


def sample_rss(jobs, ready):
    pids = [job.pid for job in jobs if job.poll() is None]
    pids.extend(int(path.name) for path in ready.iterdir())
    total = 0
    for pid in pids:
        try:
            total += psutil.Process(pid).memory_info().rss
        except psutil.NoSuchProcess:
            pass
    return total


def benchmark(home, binary, runs, rows):
    root = home / 'project'
    root.mkdir()
    names = [f'orders_{i}' for i in range(runs)]
    setup(root, names)
    (home / 'ready').mkdir()
    env = dict(PATH=os.defpath, HOME=str(home), TMPDIR=str(home),
               READY=str(home / 'ready'), RUNS=str(runs),
               PIPELARK_PYTHON=sys.executable, PYTHONNOUSERSITE='1', ROWS=str(rows))
    version = subprocess.check_output([binary, '--version'], env=env, cwd=root, text=True)
    print(version.strip(), platform.system(), platform.machine(), 'Python', platform.python_version(),
          'psutil', psutil.__version__, 'runs', runs, 'rows_per_run', rows, flush=True)
    jobs = []
    peak = 0
    start = time.monotonic()
    try:
        for i, name in enumerate(names):
            config = dict(env, OFFSET=str(i * rows), OUTPUT=str(home / name))
            with (home / f'{name}.log').open('w') as log:
                jobs.append(subprocess.Popen([binary, 'run', root, name], cwd=root, env=config,
                                             stdout=log, stderr=subprocess.STDOUT, start_new_session=True))
        while any(job.poll() is None for job in jobs):
            peak = max(peak, sample_rss(jobs, home / 'ready'))
            if time.monotonic() - start > 60:
                raise TimeoutError('Batch exceeded 60 seconds')
            time.sleep(.001)
    finally:
        for job in jobs:
            if job.poll() is None:
                try:
                    os.killpg(job.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                job.wait()
    elapsed = time.monotonic() - start
    results = []
    for i, (name, job) in enumerate(zip(names, jobs)):
        log = (home / f'{name}.log').read_text()
        if job.returncode or 'Cannot record run history' in log:
            raise RuntimeError(f'{name} exited {job.returncode}: {log[-1400:]}')
        result = json.loads((home / name).read_text())
        expected = 3 * (i * rows * rows + rows * (rows - 1) // 2) + 7 * rows
        if (result['rows'], result['total']) != (rows, expected):
            raise ValueError(f'{name}: expected {rows} rows totaling {expected}, got {result}')
        results.append(result)
    overlap = min(r['end'] for r in results) - max(r['start'] for r in results)
    print(f'completed={len(results)}/{runs} correct={len(results)} elapsed_s={elapsed:.3f}',
          f'sampled_peak_rss_mib={peak / 2**20:.2f} common_work_ms={max(0, overlap) / 1e6:.2f}',
          'worker_peak_mib=', [round(r['peak_mib'], 2) for r in results])
    if overlap <= 0:
        raise RuntimeError('No common processing interval, increase --rows')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--runs', type=int, default=4)
    parser.add_argument('--rows', type=int, default=250_000)
    args = parser.parse_args()
    if min(args.runs, args.rows) < 1:
        parser.error('runs and rows must be positive')
    with TemporaryDirectory() as tmp:
        benchmark(Path(tmp).resolve(), Path(os.getenv('PIPELARK_BIN', DEFAULT_BIN)).resolve(),
                  args.runs, args.rows)
