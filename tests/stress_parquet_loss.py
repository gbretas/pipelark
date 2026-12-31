"""Kill a native worker around the Parquet and state renames, then resume its batch."""

import json
from pathlib import Path
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory

WORKER = Path(__file__).resolve().parents[1] / 'native.py'
INPUTS = [('load', []), ('normalize', ['load']), ('deliver', ['normalize'])]
BLOCKS = {
    'load': dict(uuid='load', type='data_loader', pipelark_output='parquet'),
    'normalize': dict(uuid='normalize', type='transformer', pipelark_output='parquet'),
    'deliver': dict(uuid='deliver', type='data_exporter'),
}
SOURCES = {
    'data_loaders/load.py': """
import pandas as pd
@data_loader
def load():
    with open('entered', 'a') as out:
        print('load', file=out)
    return pd.DataFrame({'id': range(1000)})
""",
    # Each attempt returns different rows, so reusing an unconfirmed file is visible.
    'transformers/normalize.py': """
@transformer
def normalize(frame):
    with open('entered', 'a') as out:
        print('normalize', file=out)
    with open('entered') as rows:
        return frame.assign(attempt=rows.read().split().count('normalize'))
""",
    'data_exporters/deliver.py': """
@data_exporter
def deliver(frame):
    with open('entered', 'a') as out:
        print('deliver', file=out)
    with open('delivered', 'a') as out:
        print(len(frame), int(frame['id'].sum()), *frame['attempt'].unique(), file=out)
""",
}
# SIGKILL skips every cleanup handler, like the kernel's out-of-memory killer.
FAULT = """
import os, runpy, signal, sys
worker, target, count, edge, *sys.argv[1:] = sys.argv[1:]
sys.argv[0] = worker
left, rename = int(count), os.replace
def replace(source, path):
    global left
    left -= os.path.basename(path) == target
    hit = not left and os.path.basename(path) == target
    if hit and edge == 'before':
        os.kill(os.getpid(), signal.SIGKILL)
    rename(source, path)
    if hit:
        os.kill(os.getpid(), signal.SIGKILL)
os.replace = replace
runpy.run_path(worker, run_name='__main__')
"""


def exercise(target, count, edge, losses=1):
    with TemporaryDirectory(prefix='pipelark-parquet-loss-') as tmp:
        root, store = Path(tmp) / 'demo', Path(tmp) / 'checkpoints'
        store.mkdir(mode=0o700)
        for name, source in SOURCES.items():
            (root / name).parent.mkdir(parents=True)
            (root / name).write_text(source)
        (root / 'pipelines/probe').mkdir(parents=True)
        (root / 'metadata.yaml').write_text('project_type: standalone\n')
        (root / 'pipelines/probe/metadata.yaml').write_text(json.dumps(dict(uuid='probe', blocks=[*BLOCKS.values()])))
        folder = store / 'probe.batch'
        commands = ''.join(json.dumps(item) + '\n' for item in [[{}, INPUTS, {}, BLOCKS, {}], *BLOCKS])

        def run(partition, fault=(), **resume):
            spec = {'probe': dict(directory=str(store), batch='batch', **resume)}
            start = ['-c', FAULT, WORKER, *map(str, fault)] if fault else [WORKER]
            return subprocess.run([sys.executable, '-I', '-B', *start, root, 'probe', partition],
                                  input=commands, text=True, capture_output=True, timeout=30, cwd=root,
                                  env=dict(HOME=tmp, TMPDIR=tmp, PIPELARK_CHECKPOINTS=json.dumps(spec)))

        def entered():
            return (root / 'entered').read_text().split()

        confirmed = target == 'state.json' and edge == 'after'
        resume = {}
        for loss in range(1, losses + 1):
            result = run(f'part_{loss}', (target, count, edge), **resume)
            assert result.returncode == -signal.SIGKILL, result.stderr
            state = json.loads((folder / 'state.json').read_bytes())
            assert state['partition'] == f'part_{loss}'
            assert (state['completed'], state['pending']) == ((2, None) if confirmed else (1, 'normalize')), state
            assert [*state['frames']] == (['normalize'] if confirmed else ['load'])
            # The consumed input must survive until the state stops referencing it.
            assert (folder / 'output-0.parquet').exists()
            assert (folder / 'output-1.parquet').exists() == ((target, edge) != ('output-1.parquet', 'before'))
            resume = dict(resume=f'part_{loss}')
            if not confirmed:
                before = (folder / 'state.json').read_bytes(), entered()
                refused = run('refused', **resume)
                assert refused.returncode and 'Reconcile unconfirmed block' in refused.stderr, refused.stderr
                assert before == ((folder / 'state.json').read_bytes(), entered())
                resume['retry_after_review'] = 'normalize'

        result = run('final', **resume)
        assert result.returncode == 0, result.stderr
        attempts = 1 if confirmed else losses + 1
        assert entered() == ['load', *['normalize'] * attempts, 'deliver'], entered()
        assert (root / 'delivered').read_text() == f'1000 499500 {attempts}\n'
        state = json.loads((folder / 'state.json').read_bytes())
        assert (state['completed'], state['pending'], state['frames']) == (3, None, {})
        assert not [*folder.glob('output-*')]
        print('PASS', edge, target, f'({losses} loss, {attempts} normalize)', flush=True)


if __name__ == '__main__':
    exercise('output-1.parquet', 1, 'before')
    exercise('output-1.parquet', 1, 'after')
    exercise('output-1.parquet', 1, 'after', losses=2)
    # The fifth state write confirms normalize. The next step deletes its input.
    exercise('state.json', 5, 'before')
    exercise('state.json', 5, 'after')
