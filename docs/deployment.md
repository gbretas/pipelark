# Deploy Pipelark with Docker Compose

Use Docker with Linux containers, BuildKit and Compose v2 or later. The
default deployment needs no external Docker network or database service.

## Build and start locally

1. From the Pipelark repository, point Compose at an existing, **trusted**
   Pipelark or Mage project outside this checkout. Its root must contain `metadata.yaml`
   and `pipelines/`. The container runs as UID and GID 1000 and needs write
   access. Editor changes go straight to the host and blocks can make
   external writes.

   ```sh
   export PIPELARK_PROJECT=/absolute/path/to/my_project
   export PIPELARK_PROJECT_NAME="$(basename "$PIPELARK_PROJECT")"
   ```

   Alternatively, copy [.env.example](../.env.example) to a private `.env`
   and edit the paths and Compose project name there.

2. Build and start the service.

   ```sh
   docker compose up -d --build
   docker compose logs -f pipelark
   ```

3. Once Pipe Studio is ready, open [http://127.0.0.1:7788](http://127.0.0.1:7788).
   Use that exact address for the gateway's host and origin checks.
   Pipe Studio defaults to one trusted operator. Mount an external
   [access policy](teams.md) for token authentication. Keep the container network
   private. The default target includes Python, Git and the native worker.
   Install extra block dependencies in a derived image.

### Enable MCP controls in Compose

The default MCP session is read-only. For a trusted agent to run pipelines
and manage schedules, set `PIPELARK_MCP_OPERATE=1` in the Compose `.env`.
Source editing requires its own `PIPELARK_MCP_WRITE=1` switch. Team permissions
still apply. Only single-operator installations can add `PIPELARK_MCP_ADMIN=1`
alongside live controls for Git refresh, SSH identities and alert destinations.

Check the shell environment for overrides before starting Compose. After
draining active runs, use `docker compose up -d pipelark` to apply changed
settings and reconnect the agent. See [MCP permissions](agents.md).

### Choose an image target

| Target | Contents |
| --- | --- |
| `studio` (default) | Pipe Studio, HTTP MCP, Git, SSH client, Python and PostgreSQL client |
| `native` | CLI and Python. Supply extra tools in a derived image |
| `executor` | [Restricted SSH worker](executors.md#one-controller-and-three-worker-services) with operator-mounted keys |
| `compatibility` | Legacy Mage editor and runtime |

Compose forwards [secret references](secrets.md), connection aliases and
toolchain settings. Provide a private override for actual mounts. The
remote worker must resolve its own references. Neither the Compose file
nor the image transfers credentials to an executor.

### Optional compatibility image

For the original editor, set the Compose build target to `compatibility`
and `PIPELARK_RUNTIME=mage` and rebuild. Only that image includes Mage.
On a fresh volume, sign in as `admin@admin.com`. Read the generated
password in a private terminal and change it in Mage. This command
displays the secret. Keep it out of logs and shared sessions.

```sh
docker compose exec pipelark cat /home/pipelark/.mage_data/.pipelark/my_project.initial-password
```

Replace `my_project` with your project name or use the exact file path
printed in the startup log.
Existing users keep their passwords. See [owner login](install.md#owner-login)
for explicit password mounts.

Compose preserves the package name through `PIPELARK_PROJECT_NAME` (default
`project`). The image runs `pipelark serve /workspace/<name>` with
`PIPELARK_BIND=0.0.0.0:7788` inside the container. Compose publishes only
`127.0.0.1:7788` on the host. In compatibility mode, Mage stays on container loopback at port 6790.
Keep the editor off public networks.

## Deploy a prebuilt image

The public repository does not publish a package. For a private deployment,
the [manual publish workflow](ci.md#publish-a-private-image) tags private
images with the full Pipelark commit SHA. Authenticate Docker to GHCR on
the host with package read access and keep `PIPELARK_PROJECT` set. Use this
command if your current commit has been published for your platform.

```sh
export PIPELARK_IMAGE="ghcr.io/gbretas/pipelark:$(git rev-parse HEAD)"
docker compose up -d --no-build --pull always
```

This overrides the local pull policy and skips compilation. It also stops the
running controller, so [check active runs first](#before-replacing-the-container).
To roll back, complete the [rollback steps](install.md#upgrading-to-beta-14)
first. Beta 13 does not start while the schedule file contains Beta 14 fields.
Then set `PIPELARK_IMAGE` to the previous published tag and repeat the Compose
command. An image digest (`ghcr.io/gbretas/pipelark@sha256:…`) also works.
Unset `PIPELARK_IMAGE` before returning to local builds.

## Update code and keep data

- The writable project mount supplies the pipelines. Editing them requires
  no image rebuild. The build context excludes projects, credentials and
  local virtual environments.
- Rebuild after changing Rust, the embedded editor, `server.py` or `worker.py`.
  BuildKit caches Cargo downloads and compilation output. The Python 3.11
  environment has a separate layer and a uv cache. Include any extra block
  dependencies in a project-specific image before deployment.
- The `mage_data` volume stores Pipelark history and, in compatibility mode, Mage variables and its default SQLite database
  under `/home/pipelark/.mage_data`. Use `docker compose stop` to stop the
  service. Keep the same Compose project name to reuse the volume across
  upgrades. Use a different `COMPOSE_PROJECT_NAME` for each Mage project.

## Stop without interrupting a run

On the first `SIGTERM` or `SIGINT`, native Studio and the standalone scheduler
stop accepting manual, scheduled, webhook and backfill starts, along with source
edits. Active runs can finish within `PIPELARK_DRAIN_SECONDS` (default 8, maximum
86400). An idle controller exits immediately. Studio keeps serving progress and
**Stop** while it waits. A second signal or the deadline requests Stop for active runs. The controller
allows up to two more seconds for confirmation. Check the destination before
releasing any interrupted minute. A missing terminal event is not proof of
cancellation.

Set the limit to cover your longest run, and give the service manager at least
10 seconds more. Otherwise it kills the controller first.

| Manager | Setting |
| --- | --- |
| Docker Compose | `PIPELARK_STOP_GRACE_PERIOD` in `.env` (default `20s`) |
| `docker run` | `--stop-timeout 20` or more. Docker's 10s default leaves no margin over the default limit |
| systemd | `TimeoutStopSec` and `KillMode=mixed` |
| Amazon ECS | `stopTimeout` (default 30s, maximum 120s on Fargate) |

With systemd, the default `KillMode=control-group` also signals the Python
workers, which ends their runs at once. `mixed` signals only the controller.

To allow two minutes with the supplied Compose file, set both values in `.env`.
The grace period needs a unit. Raising only the first one has no effect past
20 seconds, because Docker kills the controller then.

```sh
PIPELARK_DRAIN_SECONDS=120
PIPELARK_STOP_GRACE_PERIOD=130s
```

The [pool Compose file](../deploy/pool.compose.yaml) does not read these
settings. Set `stop_grace_period: 20s` or more on its controller in an override.

Queued minutes stay in the schedule file and start after the restart, within
the normal [queue limits](teams.md#queue-limits-and-recovery). A backfill closes
as interrupted. Preview its remaining minutes to continue.

At the limit, the log lists the runs still in progress and the controller exits.
Their workers stop and their writes may be partial. An interrupted scheduled
minute stays on hold for review and is never repeated automatically. Check the
destination before releasing it. `SIGKILL` and host loss skip this wait.

### Before replacing the container

Both limits are fixed when a container is created. `docker compose up -d` stops
the old container with its **old** limits, and `docker compose restart` does not
apply changes from `.env`. Containers from Beta 13 do not wait for runs at all.

1. Check that `docker compose exec pipelark pipelark studio runs.active` lists
   no run as `running` or `stopping`. With team access, check Studio instead.
2. Run `docker compose up -d`, with the image options you normally use. Studio
   is unavailable from the end of the old container until the new one is ready.
3. Confirm the new limit in seconds:

   ```sh
   docker inspect --format '{{.Config.StopTimeout}}' "$(docker compose ps -q pipelark)"
   ```

To end a long wait early, run `docker compose kill -s SIGTERM pipelark` from
another terminal. As a second signal, it interrupts the active runs.

## Optional Git sync

Mount a dedicated clone owned by UID 1000 with the Mage project at its root.
Set `PIPELARK_GIT_BRANCH` to the checked-out branch before starting Compose.
Pipelark fetches from `origin` every 60 seconds by default. Set
`PIPELARK_SYNC_SECONDS` to change the interval (minimum 10 seconds).
Fast-forwards update the host checkout. Pipelark runs use committed snapshots,
so uncommitted editor changes are excluded in this mode.

Each fetch has a 60-second timeout, including authentication. Set
`PIPELARK_GIT_FETCH_TIMEOUT_SECONDS` to a positive integer to change it.
The default Compose file forwards this setting and the optional Git and MCP
write flags. For schedules, mount a dedicated persistent directory accessible
only to the service owner (mode 0700) and set `PIPELARK_SCHEDULE_FILE` to
a path inside that mount. See [schedule recovery](teams.md#queue-limits-and-recovery).
On macOS and Linux, a timeout stops Git and helpers in its process group.
A failed fetch leaves local edits and the accepted revision untouched.
Pipe Studio reports the error and retries after the sync interval.

Run `pipelark sync "$PIPELARK_PROJECT" "$PIPELARK_GIT_BRANCH"` before
the first CLI plan. Check the accepted commit with
`pipelark status "$PIPELARK_PROJECT"`. The migration inventory from
`inspect` reads the working directory, so it can include local edits.

Keep project and pipeline `metadata.yaml` files as regular files in Git.
A candidate with symbolic links for metadata or tracked local state such
as `.env`, `.pipelark` or `secrets/` is rejected before the checkout moves.
After a failed update, plans can still use the previous accepted commit
while the checked-out branch and HEAD match it. Fix the source in a new
commit and sync again.

To share local configuration with snapshots, set `PIPELARK_LOCAL_FILES`
to `io_config.yaml`, `.env` or both separated by a comma. Keep the files
untracked and ignored in the dedicated clone. These links refer to the
live files, so local configuration changes are independent of Git revisions.

Git sync runs without terminal or askpass prompts. Configure a non-interactive
credential helper or SSH identity before starting the service. Pipelark
respects custom SSH commands. Git and the OpenSSH client are installed.

For a private SSH remote, use a local Compose override to mount a dedicated
SSH directory read-only at
`/home/pipelark/.ssh`. Provide a repository-scoped read-only deploy key and
verified `known_hosts` entries readable by the container user. Keep credentials
outside both repositories. Project code can read files mounted into the service.

### Check edits before publishing

Studio, CLI and MCP compile an edited Python block with the configured
Python interpreter before pushing it to Git. This checks syntax without
executing the block. A syntax error reports the line number and leaves
the remote branch unchanged. Local drafts can still be saved. To validate
incoming commits or other blocks, configure the required pipelines below.

### Require pipelines to pass before syncing

In Beta 8, opt in to native checks for the pipelines that must
remain runnable. This lets a project keep incomplete migration drafts.
Set the same list in each controller and every standalone publisher.
The standard Compose service forwards this variable.

```sh
export PIPELARK_GIT_REQUIRED_PIPELINES=daily_sales,monthly_invoices
pipelark sync "$PIPELARK_PROJECT" "$PIPELARK_GIT_BRANCH"
```

Start with a clean, trusted checkout. Confirm the initial sync succeeds
before enabling schedules. Enabling the check does not revoke an already
accepted revision. Omitting the variable retains the previous tree checks.
An empty list, missing ID or non-native runtime fails the configured check.

Before fast-forwarding, Pipelark checks the candidate snapshot. It also
checks commits created by Studio, CLI and MCP before pushing them. A check
covers the selected native plans, regular local block files, Python source
compilation and SQL alias presence. It never imports project modules or
opens a database. It cannot validate driver availability, credentials,
business logic or non-Python compilation. Studio reuses a successful
check while the same commit remains current in the same process.

A rejected update leaves the working tree and accepted revision in place.
The remote tracking ref can advance. Studio shows a short candidate SHA
and a general reason without exposing other pipelines' IDs or code.
Check `pipelark studio runs.status daily_sales` or the MCP `runs.status`
action for the same sync state. Run `pipelark pipelines check` in a
separate checkout of the rejected commit for details. Push a correction
and use `pipelark studio git.sync` or wait for the next poll. A rejected
local edit has not been pushed and needs to be corrected and saved again.

## Credentials

Keep the original SDK identity or provide read-only secret mounts through a
local Compose override. For blocks that require an environment variable,
`PIPELARK_SECRET_FILES` maps its name to an absolute path in the container.
See [credential handling](../.agents/skills/migrate-mage/references/credentials.md)
for the supported sources, environment visibility and rotation behavior.
Never pass a secret value as a Docker build argument or pipeline variable.

### Private HTTPS for native Studio and MCP

For a team that already uses NGINX, the optional
[NGINX example](../deploy/studio.nginx.conf) gives Studio and `/mcp` one
HTTPS endpoint. It requires a client certificate at the proxy and a
[team token](teams.md) for the API. Use a trusted host and a private network.
This example assumes Studio and NGINX share the same loopback interface.

1. Start native Studio on `127.0.0.1:7788` with `PIPELARK_ACCESS_FILE` and
   `PIPELARK_ENVIRONMENT`. Confirm an unauthenticated API request with
   `X-Pipelark: studio` gets HTTP 401. Stop if it succeeds.
2. Include the example under NGINX's `http` section. Replace every occurrence
   of `studio.internal` with the DNS name on your server certificate. The
   listener starts on loopback. For remote clients, bind only the proxy to
   a dedicated private address and restrict its firewall to your clients.
3. Configure the server certificate chain, protected private key and a CA
   dedicated to your client certificates outside the project. Run `nginx -t`
   before reloading. Keep the Host and Origin checks before the proxy
   rewrites those headers. Clients without an Origin header still need
   both credentials for API calls.
4. Open `https://studio.internal:8443` with your client certificate and
   enter your team token. For agents, use a client that supports mutual
   TLS and a bearer token at `https://studio.internal:8443/mcp`. The
   `pipelark studio` CLI stays local.

Verify that missing and untrusted client certificates are rejected, a
viewer can list pipelines and a viewer cannot start a run. To roll back,
disable the proxy listener, validate and reload NGINX, then use local
Studio. Keep the access policy in place.

### A second local Studio

Use `PIPELARK_BIND=127.0.0.1:7793 pipelark dev --cwd ./another-project`
to leave the default port free. Open the exact URL printed on startup and
append `/mcp` for Code Mode. Studio checks Host and Origin against the
selected loopback port. The container wildcard bind remains limited to
`0.0.0.0:7788`. The static client configuration uses the default 7788.

## Publish block edits

Keep the deployment checkout read-only by default. To let trusted editors
publish changes, use a dedicated clean clone with the branch checked out.
Configure a Git author name and email and a single write destination for
`origin` pointing at the same repository you fetch from. Use a dedicated
identity with access only to that repository. Prefer a development branch
with review before merging to production.

```sh
export PIPELARK_GIT_BRANCH=development
export PIPELARK_GIT_WRITE=1
pipelark sync "$PIPELARK_GIT_BRANCH"
pipelark dev
```

In Pipe Studio, edit an existing block and choose **Commit & push**.
[CLI and MCP edits](agents.md#edit-a-block) use the same publisher.
MCP also requires `PIPELARK_MCP_WRITE=1`. Supply these settings in the
service environment when deploying with containers. Keep publishing
disabled on untrusted listeners and use [team permissions](teams.md).

Pipelark creates a single-parent commit with a temporary index and updates
only the configured branch if it still points to the original commit.
Only tracked, regular block files with unchanged raw contents are eligible.
New pipelines, metadata changes and files transformed by checkout filters
must go through the repository. The publisher creates unsigned commits.
Branch protection may reject direct updates.

The result includes `published` (the pushed commit), `revision` (the commit
accepted by the follow-up sync, or null), and `synced` (whether they match).
When `published` is set and `synced` is false, keep the SHA. Do not repeat
the edit. The editor locks the displayed draft and disables manual runs
until you switch revisions or reload the active source. Schedules still
use the accepted checkout. Restore read access, run `pipelark studio git.sync`
with operator access, then compare the returned revision to the pushed SHA.
If the branch advanced again, review the newer commit before running.

If the push times
out, verify the remote before sending another edit. For a conflict, reopen
the latest revision and reapply the change. To undo a published edit,
revert the commit through your normal review process.

## Ubuntu VM template

For one Ubuntu 24.04 Compute Engine VM, use the [example systemd unit](../deploy/pipelark.service)
with a dedicated persistent disk. It serves Pipe Studio and MCP on loopback.
It does not provision cloud resources or enable schedules.

1. Bake the [verified binary](install.md#prebuilt-binaries) into the image
   with `PIPELARK_BIN_DIR=/usr/local/bin`. Create the `pipelark` system user
   and group. Prepare a Python 3.11 venv with pip at `/opt/pipelark/venv`.
   Install the project's locked dependencies and verify required imports
   during the image build. The unit checks package consistency at startup.
2. Attach and mount the existing persistent disk at `/var/lib/pipelark`
   before starting the service. Give the service account write access to
   this directory. The mount condition prevents a silent switch to ephemeral
   storage. Keep disk snapshots and use only one writer.
3. Stage a trusted checkout in `/srv/pipelark/project` owned by the service
   user. Use a disposable copy without production credentials for a pilot.
   For private connections, provision only the required [secret files](secrets.md)
   under `/run` before startup. Keep values out of VM metadata and images.
4. Install the unit in `/etc/systemd/system`, run `sudo systemctl daemon-reload`
   and `sudo systemctl enable --now pipelark`. Check `systemctl status pipelark`
   and `journalctl -u pipelark`. From the operator's laptop, use
   `ssh -N -L 7788:127.0.0.1:7788 USER@VM` and open http://127.0.0.1:7788.
   Do not expose the unauthenticated listener to the internet.

Keep the old scheduler authoritative until output parity and rollback are
verified. For a binary rollback, restore the previous verified executable
and matching Python environment before restarting the unit. Back up edits
or push them to Git before replacing the VM. Only the state directory is
on the persistent disk in this example.

## Restore a stopped Studio

For a single controller using local files, record the canonical project
path and volume mounts before moving a deployment. Local history uses the
resolved project path as its key. If the schedule appears but history is
empty, check the mount path before starting another run. A symlink to a
different directory resolves to the new location. For PostgreSQL, preserve
the original `PIPELARK_PROJECT_ID` or the original project path if unset.

1. Pause schedules, drain active runs and stop the controller. Record the
   accepted revision and last committed destination watermark separately.
2. Preserve the project, private schedule directory and history directory
   under `PIPELARK_STATE_DIR` (default `~/.local/state/pipelark`). Keep
   ownership and permissions. Protect backups like the original data.
3. Restore to the same canonical project path on an isolated replacement
   with the original controller stopped. Restore secret references through
   the configured provider. Keep schedules paused.
4. Check `pipelark studio runs.history`, `pipelark studio schedules.get PIPELINE`
   and the active source against the snapshot. Reconcile the destination
   watermark and any interrupted writes before resuming one scheduler.

### Inspect a stale backup before starting the scheduler

Available since Beta 8. Start the restored **native** controller
in recovery mode first, especially if a backup contains an enabled schedule.
Keep the original controller stopped and isolate the replacement from live
destinations. Restore the original environment and paths. In Git mode include
the checkout's Git directory and accepted revision ref. A missing or mismatched
ref prevents startup. Do not fetch a newer branch to bypass that check.

```sh
PIPELARK_ROLE=recovery pipelark dev --cwd /srv/pipelines
```

For Docker Compose, use the current repository Compose file. Older files
can silently drop the recovery setting. With the old writer stopped and
the restored project and schedule directory mounted, verify the rendered
role **before** starting a replacement. This example requires Python 3.
Keep `PIPELARK_ROLE=recovery` in the replacement's private Compose environment
until inspection is complete, including across container recreation.

```sh
export PIPELARK_ROLE=recovery
docker compose config --format json | python3 -c '
import json, sys
env = json.load(sys.stdin)["services"]["pipelark"]["environment"]
if env.get("PIPELARK_ROLE") != "recovery":
    sys.exit("Recovery role missing. Do not start this controller.")
' && docker compose up -d --no-build pipelark
```

Run the commands below with `docker compose exec pipelark` as a prefix
inside Compose. If the last possible start is known, configure the fixed
[review cutoff](teams.md#queue-limits-and-recovery) in the replacement
environment before returning to normal scheduling. Never derive it from
the restore time. The cutoff alone does not block manual starts.

From a second terminal, confirm the controller role before making changes.

```sh
pipelark studio pipelines.list
pipelark studio runs.status daily_sales
pipelark studio runs.history
pipelark studio schedules.get daily_sales
```

The recovery controller takes the combined controller lock when a schedule
file is configured. It does not start the scheduler or Git watcher. It rejects
manual starts, source edits, Git sync and schedule activation. An enabled
schedule is suspended only while this role is active. **Restarting normally
can immediately dispatch pending work.**

Compare the restored queue, accepted commit and last recorded partition with
the actual destination. An empty history cannot prove that no writes landed.
Record pending minutes before pausing. Pause cancels **all** queued starts
for that schedule. Record any missing batches for separate reconciliation.
Use Pause in Studio or send the existing settings with only `enabled` changed
to false through [CLI or MCP](agents.md). A pause does not acknowledge an
uncertain write. Verify the cancellation count and pause state.

Stop the recovery process before returning to the normal role. Check the
newly synchronized revision and use the next verified input watermark.
The role applies to this process only. It cannot fence another controller
on independent storage or prevent a separate writer from changing the sink.
