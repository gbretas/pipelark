"""Rounds 50–57. Only temporary local Git repositories and synthetic metadata."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic

DEFAULT_BIN = Path(__file__).resolve().parents[1] / 'target/release/pipelark'
BIN = Path(os.environ.get('PIPELARK_BIN', DEFAULT_BIN)).resolve()
BRANCH = 'release/sales'


def exercise(home):
    origin, source, root = home / 'origin.git', home / 'source', home / 'sales clone'
    snapshots = home / 'snapshots'
    snapshots.mkdir()
    source.mkdir()
    env = dict(HOME=str(home), TMPDIR=str(snapshots), PATH=os.environ['PATH'],
               GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM='1',
               GIT_ALLOW_PROTOCOL='file', GIT_TERMINAL_PROMPT='0',
               GIT_AUTHOR_NAME='Demo', GIT_AUTHOR_EMAIL='demo@example.invalid',
               GIT_COMMITTER_NAME='Demo', GIT_COMMITTER_EMAIL='demo@example.invalid',
               PIPELARK_GIT_BRANCH=BRANCH, PYTHONNOUSERSITE='1')

    def run(*args, error=None):
        result = subprocess.run(args, cwd=home, env=env, capture_output=True,
                                text=True, timeout=60)
        if error:
            assert result.returncode > 0 and error in result.stderr, (args, result.stderr)
        else:
            assert result.returncode == 0, (args, result.stderr)
        return result.stdout.strip()

    def publish(message):
        git = ['git', '--git-dir', origin, '--work-tree', source]
        run(*git, 'add', '-A', '--', source)
        run(*git, 'commit', '-qm', message)
        return run(*git, 'rev-parse', 'HEAD')

    def graph(i, prefix, cycle=False):
        directory = source / 'pipelines' / f'p{i}'
        directory.mkdir(parents=True, exist_ok=True)
        blocks = [dict(uuid=f'{prefix}{j}', type='transformer',
                       upstream_blocks=[f'{prefix}{j-1}'] if j else [])
                  for j in range(16)]
        if cycle:
            blocks[0]['upstream_blocks'] = [blocks[-1]['uuid']]
        (directory / 'metadata.yaml').write_text(json.dumps(dict(uuid=f'p{i}', blocks=blocks)))

    def plan(i):
        return json.loads(run(BIN, 'pipelines', 'plan', f'p{i}', '--json', '--cwd', root))

    def status():
        return json.loads(run(BIN, 'status', root))

    def sync(error=None):
        return run(BIN, 'sync', BRANCH, f'--cwd={root}', error=error)

    def done(number, description):
        nonlocal start
        assert not list(snapshots.iterdir()), 'Leaked snapshot'
        print(f'{number} {description}: {monotonic()-start:.3f}s', flush=True)
        start = monotonic()

    run('git', 'init', '--bare', '-q', '-b', BRANCH, origin)
    (source / 'metadata.yaml').write_text('project_type: standalone\n')
    (source / '.gitignore').write_text('.env\nio_config.yaml\n')
    for i in range(160):
        graph(i, 'v1_', i >= 120)
    first = publish('Initial inventory')
    run('git', 'clone', '-q', origin.as_uri(), root)
    start = monotonic()
    assert status()['sync_required']
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(lambda i: run(BIN, 'plan', root, f'p{i}', error='sync required'), range(12)))
    assert run(BIN, 'sync', root, BRANCH) == first
    done(50, '12 plans blocked before first sync, 160 pipelines')

    for _ in range(8):
        assert sync() == first and status()['revision'] == first
    done(51, '8 unchanged syncs and status checks on a nested branch')

    edited = root / 'pipelines/p0/metadata.yaml'
    original = edited.read_bytes()
    edited.write_bytes(original.replace(b'v1_', b'local_').replace(b'{', b'{"pipelark_executor":"dirty",', 1))
    with ThreadPoolExecutor(6) as pool:
        plans = list(pool.map(plan, [0] * 24))
    assert all(p['revision'] == first and p['executor'] == 'local' and p['blocks'][0]['uuid'] == 'v1_0' for p in plans)
    done(52, '24 isolated plans with a dirty checkout, 6 clients')

    before = json.loads(run(BIN, 'inspect', root))['summary']
    assert before == dict(total=160, plannable=120, not_plannable=40)
    for i in range(160):
        graph(i, 'v2_')
    second = publish('Migrate graphs')
    for _ in range(5):
        sync('Local edits present')
    assert status()['revision'] == first and b'local_' in edited.read_bytes()
    edited.write_bytes(original)
    done(53, '5 blocked updates preserve local edits and accepted SHA')

    assert sync() == second
    after = json.loads(run(BIN, 'pipelines', 'list', '--cwd', root, '--json'))['summary']
    assert after == dict(total=160, plannable=160, not_plannable=0)
    migrated = plan(159)
    assert migrated['revision'] == second and migrated['blocks'][-1]['uuid'] == 'v2_15'
    done(54, '2560 blocks migrated, 40 cycles resolved')

    state = source / 'nested'
    state.mkdir()
    for name in ['.pipelark', 'secrets', 'id_rsa', 'id_ed25519', 'mage-ai.db']:
        marker = state / name
        marker.write_text('synthetic marker')
        publish('Include reserved path')
        sync('Remove tracked secret')
        assert status()['revision'] == second and not (root / 'nested' / name).exists()
        marker.unlink()
    done(55, '5 rejected candidate trees retain the previous revision')

    env['PIPELARK_LOCAL_FILES'] = '.env, io_config.yaml'
    (root / '.env').write_text('DEMO=1\n')
    (root / 'io_config.yaml').write_text('{}\n')
    with ThreadPoolExecutor(4) as pool:
        assert all(p['revision'] == second for p in pool.map(plan, range(16)))
    del env['PIPELARK_LOCAL_FILES']
    done(56, '16 snapshots with two local file links, 4 clients')

    for relative in ['metadata.yaml', 'pipelines/p0/metadata.yaml']:
        metadata = source / relative
        alternate = metadata.with_name('alternate.yaml')
        metadata.rename(alternate)
        metadata.symlink_to(alternate.name)
        publish('Use a symbolic link for ' + relative)
        for _ in range(2):
            sync('regular file')
        assert status()['revision'] == second and not (root / relative).is_symlink()
        metadata.unlink()
        alternate.rename(metadata)
    graph(0, 'fixed_')
    repaired = publish('Restore project metadata')
    assert sync() == repaired
    assert plan(0)['blocks'][0]['uuid'] == 'fixed_0'
    done(57, '4 rejected metadata links and recovery on a regular revision')


if __name__ == '__main__':
    if not __debug__:
        raise SystemExit('Run with Python assertions enabled')
    with TemporaryDirectory() as tmp:
        exercise(Path(tmp).resolve())
