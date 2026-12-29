"""One loader, one transform and ten Python exporters in a fresh native CLI."""
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

from cli import PIPELARK

LOADER = """@data_loader
def load(**kwargs):
    import pandas as pd
    from pathlib import Path
    Path('loaded').touch(exist_ok=False)
    return pd.DataFrame({'order': range(1_000_000)})
"""

TRANSFORM = """@transformer
def transform(df, **kwargs):
    import atexit, resource, sys, weakref
    from pathlib import Path
    Path('transformed').touch(exist_ok=False)
    frame = df.assign(cents=df.order * 3)
    ref = weakref.ref(frame)
    kwargs['context']['original'] = ref
    def report():
        peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
        mib = peak / (1024**2 if sys.platform == 'darwin' else 1024)
        Path('released').write_text(f'{ref() is None} {mib:.2f}')
    atexit.register(report)
    return frame
"""

EXPORT = """@data_exporter
def export(frame, **kwargs):
    import json
    from pathlib import Path
    original = kwargs['context']['original']()
    result = [len(frame), int(frame.cents.sum()), frame is original, original is None]
    Path(kwargs['block_uuid'] + '.json').write_text(json.dumps(result))
    if kwargs['block_uuid'] == 'destination_0' and MUTATE:
        frame.iloc[0, 1] = -1
"""


def trial(policy, mutate=False):
    with TemporaryDirectory() as tmp:
        root = Path(tmp).resolve() / 'project'
        root.mkdir()
        (root / 'metadata.yaml').write_text('project_type: standalone\n')
        folder = root / 'pipelines/fanout'
        folder.mkdir(parents=True)
        blocks = []
        def add(name, kind, parents, code):
            directory = root / (kind + 's')
            directory.mkdir(exist_ok=True)
            (directory / (name + '.py')).write_text(code)
            blocks.append(dict(uuid=name, type=kind, upstream_blocks=parents))
        add('source', 'data_loader', [], LOADER)
        add('normalize', 'transformer', ['source'], TRANSFORM)
        if policy != 'shared':
            blocks[-1]['pipelark_output'] = policy
        for i in range(10):
            add(f'destination_{i}', 'data_exporter', ['normalize'], EXPORT.replace('MUTATE', str(mutate)))
        (folder / 'metadata.yaml').write_text(json.dumps(dict(uuid='fanout', blocks=blocks)))
        env = dict(PATH=os.defpath, HOME=tmp, TMPDIR=tmp, PIPELARK_PYTHON=sys.executable)
        start = time.perf_counter_ns()
        proc = subprocess.run([os.environ.get('PIPELARK_BIN', PIPELARK), 'run', root, 'fanout'],
                              env=env, cwd=root, capture_output=True, timeout=45)
        elapsed = (time.perf_counter_ns() - start) / 1e6
        if proc.returncode:
            raise RuntimeError(proc.stderr.decode()[-1400:])
        if b'Cannot record run history' in proc.stderr:
            raise RuntimeError('History write failed')
        for i in range(10):
            row = json.loads((root / f'destination_{i}.json').read_text())
            changed = mutate and policy == 'shared' and i > 0
            if row != [1_000_000, 1499998500000 - changed, policy == 'shared', policy == 'parquet']:
                raise ValueError((policy, i, row))
        released, peak = (root / 'released').read_text().split()
        if released != 'True':
            raise ValueError('Producer retained until interpreter shutdown')
        return round(elapsed, 2), float(peak)


if __name__ == '__main__':
    samples = {key: [] for key in ['shared', 'copy', 'parquet']}
    for key in samples:
        trial(key, True)
        print(key, 'mutation check passed', flush=True)
    print('policy trial elapsed_ms worker_peak_mib')
    for i in range(6):
        for key in list(samples)[::1 if i % 2 == 0 else -1]:
            ms, peak = trial(key)
            samples[key].append((ms, peak))
            print(key, i, ms, peak, flush=True)
    for key, values in samples.items():
        times, peaks = zip(*values)
        print(key, 'median_ms', round(statistics.median(times), 2),
              'median_peak_mib', round(statistics.median(peaks), 2))
