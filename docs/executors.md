# Run a native pipeline over SSH

Pipelark can start one worker on a private VM or in a separate container.
All blocks in a run stay on that worker. The controller sends instructions
and reads progress over SSH stdin and stdout. No Pipelark TCP listener,
port forwarding or remote Pipe Studio instance is required.

## Choose a pool

Add `pipelark_executor` to `pipelines/daily_sales/metadata.yaml` at the same
level as `uuid` and `blocks`.

```yaml
pipelark_executor: sales
```

The pipeline overrides the project-wide setting in `metadata.yaml`. Both
override `PIPELARK_DEFAULT_EXECUTOR`. Combined mode uses a local worker when
all three are unset and accepts `pipelark_executor: local` as an override.
Split mode requires a remote pool and rejects a local override. This is a native runtime feature. Mage's `executor_type`
has separate semantics.

The operator defines the available pools in the **controller's** environment.
This example gives `pipelark serve` two workers in the `sales` pool.

```sh
export PIPELARK_EXECUTORS='{
  "sales": [
    {"host": "sales-a", "project": "/srv/projects/sales"},
    {"host": "sales-b", "project": "/srv/projects/sales"}
  ]
}'
```

The pipeline selects only a pool name. Keep hosts, paths and SSH options
under operator control. Pool names and SSH aliases accept ASCII letters,
digits, underscores and hyphens, with no leading hyphen. Use an absolute
Unix project path containing only ASCII letters, digits, `/`, `.`, `_` and
`-`. Parent directory components (`..`) are rejected. Remote pipeline IDs and
partitions accept letters, numbers, underscores and hyphens, with no leading
hyphen. SSH passes the remote command through the account's shell.

## Set up public-key access

1. Give the controller a dedicated SSH identity. Install only its **public**
   key in the worker account's `~/.ssh/authorized_keys`. Keep the private key
   outside the project and worker images. Use an unprivileged account and
   [restrict the key](https://man.openbsd.org/sshd#AUTHORIZED_KEYS_FILE_FORMAT).
   The `restrict` option alone still allows command execution.
2. Verify each server's host key through a trusted channel and provision
   `known_hosts` for the controller account. Configure both aliases in that
   account's `~/.ssh/config`. Replace the example hostnames with private
   addresses reachable from the controller.

   ```sshconfig
   Host sales-a
       HostName worker-a.example
   Host sales-b
       HostName worker-b.example
   Host sales-a sales-b
       User pipelark
       IdentityFile ~/.ssh/sales_worker
       IdentitiesOnly yes
   ```

3. Deploy the same Pipelark build and project revision on each target.
   Make `pipelark` available on the non-interactive SSH `PATH`. Install
   Python, block dependencies and toolchains there. Configure
   [worker secrets](secrets.md) there as well. Keep stdout free of login
   messages and send diagnostics to stderr.

The controller uses [OpenSSH](https://man.openbsd.org/ssh_config) in batch
mode with public-key authentication and strict host key checking. It
disables TTY allocation, connection sharing, agent, X11, port and tunnel
forwarding. The remote command has the form
`pipelark worker /srv/projects/sales daily_sales PARTITION`.

## Choose where the worker runs

| Target | Setup | Trade-off |
| --- | --- | --- |
| Private VM | Point the alias at the VM's SSH service and deploy the project under the worker account. | A separate kernel gives stronger isolation. Each VM needs OS updates and capacity. |
| Separate container | Mount the project at the configured path **inside** the worker. Use a private SSH endpoint or a restricted SSH command on the host that starts the worker inside a fixed container with stdin attached and no TTY. | Images make dependencies reproducible and workers cheap to replace. Containers share a kernel and need an SSH entry point. |

The default [Pipe Studio image](deployment.md) has no SSH server. For an existing container, use a host-side wrapper. A host-side
wrapper must validate the command, project and identifiers and pass them as
individual arguments. Never evaluate `SSH_ORIGINAL_COMMAND` as shell code.
Keep the host's container socket and controller keys out of workers. Use
separate accounts and controllers for projects that do not trust each other.

## Scheduling and failures

- Round-robin selection is independent per pool, pipeline and controller
  process. For one pipeline, a running controller picks `sales-a`, then
  `sales-b`, then `sales-a`. The next pipeline to use the pool begins one
  entry later. Each new CLI process starts at the first entry. Selection
  ignores worker load, health and capacity, so two pipelines can run on the
  same worker while another is idle.
- Unknown or empty pools and invalid targets fail before SSH starts. A failed
  connection still advances the rotation. Pipelark never tries another target
  within the same attempt or falls back to a local worker. The pipeline's
  next attempt in the same controller process picks the next entry, whatever
  other pipelines started in between. With distinct workers in the pool, one
  unavailable worker cannot hold every retry of a pending scheduled minute.
- Every remote start begins with a [preflight check](#preflight-check).
  Worker initialization then has a 60-second deadline. Shutdown has a separate
  30-second deadline. A shutdown failure can occur after all blocks completed.
- With matching supervisor builds, **Stop run** sends an explicit stop
  request over the existing SSH connection. On Unix the executor signals
  the private process group and waits for the Python process to exit.
  The controller requires an acknowledgement and a clean SSH exit within
  eight seconds before recording cancellation. A missing acknowledgement
  produces a failed run. Inspect the executor and destination before retrying.
- A disconnect or timeout may leave work running. Detached processes, remote
  queries and committed writes can survive a stop. Stopping a process does
  not roll back a transaction that already committed.

### Preflight check

Before sending inputs, the controller connects to the selected worker and
waits up to 30 seconds for a fingerprint, including connection time and any
Git checkout there. It compares:

- Project metadata, pipeline metadata and block files. External block sources
  are unsupported.
- The [`PIPELARK_QUALITY`](quality.md) text, including whether it is set.

The check excludes imported helpers, dependencies, data, connections and
secrets. Deploy those separately and keep files stable during each run.

If the check fails, no inputs are sent and no block runs. What happens next
depends on the start:

| Start | After a failed check |
| --- | --- |
| Scheduled | The minute is not reserved. It stays pending and the scheduler tries again later. History shows no run. |
| [Backfill](backfill.md#how-duplicates-are-prevented) | The minute is not recorded. If the batch stops, that minute and the later ones stay open for a new preview. |
| Manual or CLI | The run has already started, so it is recorded as failed. It is not retried. |

A pending minute expires 24 hours after its **scheduled time**, not after the
first failure. The scheduler then drops it without a run and adds it to
`queue.dropped`. Later minutes of the same pipeline wait behind it, within the
[queue limits](teams.md#queue-limits-and-recovery). To recover expired minutes,
preview a [backfill](backfill.md).

This protection ends when the minute is reserved. A connection lost after that
uses up the minute, even if no block ran. The scheduler does not retry it.

#### Diagnose a failed check

1. Read the reason. For a scheduled start, look for
   `Scheduled minute still pending` in the log of the controller that runs the
   scheduler. SSH and worker errors go to the same log. For a backfill, read
   `reason` in `backfills.get`. For a manual run, open the failed run.
2. Fix the cause.

   | Message | Check |
   | --- | --- |
   | `Remote worker unavailable` | SSH alias, key and `known_hosts`, `pipelark` on the non-interactive `PATH`, the project path, the pipeline plan and any Git objects on the worker. A slow connection or checkout can also exceed 30 seconds. |
   | `Remote project differs` | Deploy the same project revision to every worker in the pool. Also check that login scripts print nothing to stdout. |
   | `Remote quality settings differ` | Use the same JSON text on both sides, or leave it unset on both. This is only compared once the project files match. |

3. To test access alone, run `ssh -T -oBatchMode=yes sales-a pipelark --version`
   as the controller account. The bundled executor image refuses this command
   with `Expected a Pipelark worker request`, which still confirms that SSH works.
4. Leave the schedule active while you fix the worker. Pausing or editing it can
   clear the pending starts. Then check that `queue.pending` in `schedules.get`
   shrinks and that History shows the run.

If only some attempts fail, compare every target in the pool. The rotation can
alternate between a healthy worker and a broken one.

### Lost controller connection

Starting in Beta 9, upgrade the **executors first**. Pause schedules and
drain active runs before switching versions. The new controller requires
a heartbeat acknowledgment after Python initialization and before sending
the first block. A Beta 8 executor cannot provide it. An older controller
can use an updated worker without activating heartbeat monitoring. Roll
back the controller first if necessary.

While awaiting a block result, the controller sends a heartbeat every two
seconds through the existing SSH connection. The executor supervisor ends
the supervised process group after eight seconds without a command or
heartbeat. A quiet Python block can continue as long as the controller
keeps sending heartbeats. These timers assume the supervisor can run.
A suspended VM or delayed packets can change the actual detection time.

In source builds after Beta 10, a separate Unix supervisor checks every
25 ms whether its parent `pipelark worker` is still present. If that
process dies, the supervisor stops the local Python process group. This
requires upgrading the executor. It cannot stop detached tasks or undo
writes already handed to another service.

The SSH client also uses a three-second server check interval with three
missed responses allowed. The bundled SSH server uses the matching client
checks. A custom SSH daemon has its own settings. The controller may report
failure at a different time than the worker stops. **Failure is not proof
that the destination is unchanged.** Keep [review after failure](teams.md#manage-a-local-schedule)
enabled for scheduled writes. Check the original worker, partition and
destination before acknowledging a hold or starting a replacement. Use
destination-side transactions and idempotency for writes that can overlap.

## One controller and three worker services

[Pool Compose](../deploy/pool.compose.yaml) uses two targets of the same
Dockerfile. The `executor` target runs OpenSSH on private port 2222 with a
forced command. Each connection starts the same Rust binary under UID 1000.
The sample sets `PIPELARK_MAX_RUNS=3`, so three different pipelines can
run concurrently. The default is one, with a supported range of 1 to 64.
Each pipeline can have one live run per controller. File edits are locked
until all runs finish. When all slots are busy the controller returns a
conflict for manual runs. [Local schedules](teams.md#queue-limits-and-recovery)
keep starts pending until capacity returns or they expire 24 hours after
their scheduled time.
The controller does not reserve one slot per SSH host.
Use independent pipelines with disjoint output paths and database writes.

1. Use a dedicated project readable by UID 1000. Set `pipelark_executor: pool`
   in project metadata. All mounts of the project are read-only.
2. Prepare an absolute `PIPELARK_SSH_DIR` outside the repository. Under
   `controller/`, supply an SSH identity readable only by UID 1000,
   `config` with user `pipelark` and port `2222` for `worker-a`, `worker-b`
   and `worker-c`, and verified `known_hosts` entries for each
   `[worker-name]:2222`. Each of `a/`, `b/` and `c/` needs a distinct
   root-owned private `host_key` (0600) and an `authorized_keys` file
   (0644, root-owned) containing only the controller public key.
3. Set `PIPELARK_PROJECT` to the absolute project path. From the checkout
   run `docker compose -f deploy/pool.compose.yaml up --build`. Never
   publish the worker ports. Extend the worker image for extra toolchains
   and Python dependencies. SSH sessions do not inherit container secrets.
   Provision the worker account separately for any external connections.

The forced worker command reads two optional operator-mounted files on
each SSH connection. `/run/worker/connections.json` holds the alias map
from [SQL connections](connections.md). `/run/worker/secret-files.json`
holds the [secret reference map](secrets.md). Use read-only mounts
outside the project. Make both files readable by the worker account.
Mount any referenced files separately and install the corresponding
drivers. Keep credential values out of the two JSON maps. Changes are
picked up by new SSH sessions. Existing runs keep their current settings.

This example uses an internal network. For ECS, deploy the two targets as
separate private services with stable worker DNS names, provision SSH keys
at runtime and mount EFS or stage the same verified snapshot on every task.
Configure the pool aliases for those names. The example does not create
cloud resources, autoscale workers or manage SSH identities.


## Separate web, scheduler and executor services

Use the [ECS template](ecs.md) or start two native controllers with
`pipelark serve /workspace/project` and a restricted SSH executor. Choose
one topology for the entire workspace.

| `PIPELARK_ROLE` | Responsibilities |
| --- | --- |
| `combined` (default) | Studio, MCP, manual runs and optional scheduler |
| `web` | Studio, MCP, schedule editing and manual dispatch |
| `scheduler` | Schedule dispatch without an HTTP listener |

Split roles require the same project path, state directory, private
`PIPELARK_SCHEDULE_FILE`, time zone and executor configuration. The shared
filesystem must support advisory locks and atomic replacement. Each role
has its own concurrency limit. The controllers lock a pipeline during a
run and take a shared workspace lock to prevent concurrent Studio edits.
Use one controller per role. Stop both before switching to combined mode.

The scheduler owns scheduled runs. In builds after Beta 2, Studio displays
their progress and can request cancellation using the same **Stop run**
button as a manual run. The controllers store one private status snapshot
and a partition-specific stop request per pipeline beside the schedule.
The scheduler polls for a matching request every 350 ms. The shared
filesystem can add latency. A stale request cannot stop a newer partition.
If a controller disappears, check History and the destination before
restarting a job with an unknown result. Pausing prevents future starts.
It cannot undo a write.

## Git in split mode

Use the same dedicated clone and `PIPELARK_GIT_BRANCH` on both controllers.
Only web fetches. The scheduler reads the accepted revision from
`refs/pipelark-ready/<branch>`. The SSH worker needs read access to the
same Git objects, including the repository metadata. Run matching builds.
Each worker checks out the requested commit into a temporary directory.
Missing objects fail the [preflight check](#preflight-check). A newer accepted
revision does not change helper modules in flight. Use `git revert` and push the correction for
subsequent runs. Reconcile any output already written separately.

Use worker-side secret references instead of `PIPELARK_LOCAL_FILES`.
Keep credentials outside the shared checkout, including Git remote URLs.
See [managed SSH identities](ssh-keys.md) for a single trusted operator.
