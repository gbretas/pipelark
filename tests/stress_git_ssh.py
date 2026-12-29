"""Two-way Git, key rotation and post-push recovery on a disposable SSH origin."""
from contextlib import ExitStack
import json
import secrets
import subprocess
import sys
import time


def docker(*args, data=None, check=True):
    result = subprocess.run(['docker', *args], input=data, text=True, capture_output=True,
                            timeout=30, check=check)
    return result.stdout.strip() if check else result


def exercise(studio, executor, stack):
    network = 'pl-git-' + secrets.token_hex(8)
    docker('network', 'create', '--internal', network)
    stack.callback(docker, 'network', 'rm', network)

    def launch(image, *options):
        cid = docker('run', '--rm', '--pull=never', '-d', '--network', network,
                     *options, '--entrypoint', 'tail', image, '-f', '/dev/null')
        stack.callback(docker, 'stop', '-t', '1', cid)
        return cid

    remote = launch(executor, '--network-alias', 'origin.internal')
    client = launch(studio, '-e', 'PIPELARK_GIT_BRANCH=dev', '-e', 'PIPELARK_GIT_WRITE=1',
                    '-e', 'PIPELARK_GIT_REQUIRED_PIPELINES=daily_sales',
                    '-e', 'PIPELARK_MCP_WRITE=1', '-e', 'PIPELARK_MCP_OPERATE=1',
                    '-e', 'PIPELARK_MCP_ADMIN=1', '-e', 'PIPELARK_BIND=127.0.0.1:7788',
                    '-e', 'PIPELARK_SYNC_SECONDS=3600', '-e', 'GIT_ALLOW_PROTOCOL=ssh')
    host_key = docker('exec', '-i', remote, 'sh', '-eu', data="""
ssh-keygen -qt ed25519 -N '' -f /run/worker/host_key
mkdir /srv/git
chown pipelark:pipelark /srv/git
cat >/run/worker/git-only <<'SH'
#!/bin/sh
case "$SSH_ORIGINAL_COMMAND" in
  git-upload-pack*) test ! -e /srv/git/hold-fetch || exit 1 ;;
  git-receive-pack*) test ! -e /srv/git/read-only || exit 1 ;;
esac
exec git-shell -c "$SSH_ORIGINAL_COMMAND"
SH
chmod 755 /run/worker/git-only
cat /run/worker/host_key.pub
""")
    docker('exec', '-u', '1000', remote, 'git', 'init', '--bare', '-b', 'dev', '/srv/git/demo.git')
    docker('exec', remote, '/usr/sbin/sshd', '-p', '2222', '-h', '/run/worker/host_key',
           '-o', 'AuthorizedKeysFile=/run/worker/authorized_keys', '-o', 'AllowUsers=pipelark',
           '-o', 'AuthenticationMethods=publickey', '-o', 'ForceCommand=/run/worker/git-only')
    docker('exec', '-i', client, 'sh', '-eu', data=f"""
umask 077
mkdir ~/.ssh
cd ~/.ssh
ssh-keygen -qt ed25519 -N '' -f current
ssh-keygen -qt ed25519 -N '' -f replacement
printf '%s' '[origin.internal]:2222 {host_key}' >known_hosts
cat >config <<'CONFIG'
Host origin.internal
  User pipelark
  Port 2222
  BatchMode yes
  StrictHostKeyChecking yes
  IdentitiesOnly yes
  IdentityFile ~/.ssh/current
CONFIG
git config --global user.name Demo
git config --global user.email demo@example.invalid
""")

    def authorize(name):
        public = docker('exec', client, 'cat', '/home/pipelark/.ssh/' + name + '.pub')
        docker('exec', '-i', remote, 'sh', '-ec',
               'cat > /run/worker/authorized_keys && chmod 644 /run/worker/authorized_keys',
               data='restrict ' + public + '\n')

    def remote_head():
        return docker('exec', '-u', '1000', remote, 'git', '-C', '/srv/git/demo.git',
                      'rev-parse', 'dev')

    authorize('current')
    docker('exec', '-i', client, 'sh', '-eu', data="""
pipelark init /tmp/author
cd /tmp/author
git init -b dev
git add .
git commit -m 'feat: seed project'
git remote add origin origin.internal:/srv/git/demo.git
git push origin dev
git clone origin.internal:/srv/git/demo.git /tmp/studio
""")
    first = remote_head()
    docker('exec', '-d', client, 'pipelark', 'serve', '/tmp/studio')

    def cli(action, pipeline=True, error=None, **kwargs):
        result = docker('exec', '-i', client, 'pipelark', 'studio', action,
                        *(['daily_sales'] if pipeline else []), *(['--input'] if kwargs else []),
                        data=json.dumps({'input':kwargs}) if kwargs else None, check=False)
        if error:
            assert result.returncode and error in result.stderr, result.stderr
            return
        assert not result.returncode, result.stderr
        return json.loads(result.stdout)

    for _ in range(60):
        if not docker('exec', client, 'pipelark', 'studio', 'runs.active', check=False).returncode:
            break
        time.sleep(.1)
    assert cli('git.sync', False)['revision'] == first
    block = 'revenue'
    original = cli('blocks.show', block=block)
    change = dict(original, code=original['original'] + '# SSH publication\n')
    docker('exec', remote, 'touch', '/srv/git/read-only')
    assert cli('git.sync', False)['revision'] == first
    cli('blocks.edit', block=block, edit=change, error='push failed')
    assert remote_head() == first
    docker('exec', remote, 'mv', '/srv/git/read-only', '/srv/git/writable')
    print('Read-only origin allowed fetch and refused publication.', flush=True)
    authorize('replacement')
    cli('git.sync', False, error='fetch failed')
    cli('blocks.edit', block=block, edit=change, error='push failed')
    assert cli('runs.status')['sync']['revision'] == remote_head() == first
    assert cli('blocks.show', block=block) == original
    print('Revoked client could neither fetch nor publish. Accepted revision preserved.', flush=True)
    docker('exec', client, 'sed', '-i', 's@ssh/current@ssh/replacement@', '/home/pipelark/.ssh/config')
    assert cli('git.sync', False)['revision'] == first
    # Simulate an origin that accepts the push, then temporarily stops serving fetches.
    docker('exec', '-i', '-u', '1000', remote, 'sh', '-eu', data="""
cd /srv/git/demo.git/hooks
printf '%s\\n' '#!/bin/sh' 'touch /srv/git/hold-fetch' >post-receive
chmod +x post-receive
""")
    pushed = cli('blocks.edit', block=block, edit=change)
    second = remote_head()
    assert second != first and pushed == dict(published=second, revision=None, synced=False), pushed
    assert cli('runs.status')['sync']['revision'] == first
    assert cli('blocks.show', block=block) == original
    print('Rotated client published. Failed follow-up fetch kept the old revision active.', flush=True)
    docker('exec', '-u', '1000', remote, 'sh', '-ec',
           'mv /srv/git/hold-fetch /srv/git/recovered && chmod -x /srv/git/demo.git/hooks/post-receive')
    requests = [
        dict(jsonrpc='2.0', id=1, method='initialize', params=dict(protocolVersion='2025-11-25')),
        dict(jsonrpc='2.0', method='notifications/initialized'),
        dict(jsonrpc='2.0', id=2, method='tools/call',
             params=dict(name='execute', arguments=dict(action='git.sync'))),
    ]
    replies = docker('exec', '-i', client, 'pipelark', 'mcp', '--studio',
                     data=''.join(json.dumps(req)+'\n' for req in requests))
    result = json.loads(replies.splitlines()[-1])['result']
    assert json.loads(result['content'][0]['text'])['revision'] == second
    assert cli('runs.status')['sync']['error'] is None
    assert cli('blocks.show', block=block)['original'] == change['code']
    docker('exec', '-i', client, 'sh', '-eu', data="""
cd /tmp/author
git pull --ff-only origin dev
git revert --no-edit HEAD
git push origin dev
""")
    reverted = remote_head()
    assert reverted not in (first, second)
    assert cli('git.sync', False)['revision'] == reverted
    assert cli('blocks.show', block=block)['original'] == original['original']
    print('Sync recovered without republishing. Revert restored the original source.', flush=True)


if __name__ == '__main__':
    if not __debug__ or len(sys.argv) != 3:
        raise SystemExit('Run with STUDIO_IMAGE EXECUTOR_IMAGE and assertions enabled')
    with ExitStack() as cleanup:
        exercise(*sys.argv[1:], cleanup)
