# Release and migration gates

The GitHub prerelease identifies a source revision. It does not authorize a
production cutover. Record the candidate SHA and attach evidence for that
same SHA. Keep private pipeline IDs, credentials and production outputs out
of public reports.

## Beta candidate

1. Build from a clean checkout and verify the CLI, Studio and MCP report the
   expected version. Check the lockfiles, Conventional Commits and CI for
   that commit. Document optional SDKs separately from native prerequisites.
   - Use the run on `main`. Squash merging creates a new commit, so a passing
     pull request does not cover it.
   - A push to `main` that changes only `docs/` or Markdown skips CI. Merge
     documentation before or with the last code change, so the candidate has
     its own run.
   - CI runs only the scripts listed in [ci.yml](../.github/workflows/ci.yml).
     Run the others that cover changed behavior by hand and record the results.
     Beta 14 CI includes [shutdown](../tests/stress_shutdown.py) and
     [claim storage loss](../tests/stress_claim_outage.py).
2. Exercise an isolated schedule across a worker-capacity conflict, pause,
   resume and restart. Account for each scheduled minute as executed, queued,
   skipped or unresolved. Never silently repeat a write after an ambiguous
   crash. Confirm that a viewer cannot change the schedule.
3. Confirm that a missing secret alias fails without disclosing its value.
   Validate optional warehouse connections with a disposable dataset and a
   cost cap before advertising them as supported in a production deployment.
4. Verify one successful run, one failure and one cancellation in the editor
   and in the agent's authorized history. The History panel calculates P95
   by nearest rank over visible terminal runs for the selected pipeline,
   including failed and cancelled runs. A partial history window cannot
   establish an availability target. With Git sync, also leave an edit
   unpublished while a new revision arrives that does not change that block.
   Choose **Keep draft on** the new revision, then confirm that the edit is
   intact and nothing was published.
5. Document unsupported Mage settings and the exact steps for reverting
   the candidate. Publish known limitations alongside the release.

### Beta 14 evidence

For [625d9c2](https://github.com/gbretas/pipelark/commit/625d9c2698b082f957e35c2e0fe84b5a77644d4d),
the [Linux workflow](https://github.com/gbretas/pipelark/actions/runs/52887316302)
covers both Docker targets and synthetic workloads. The local debug build
reported the same version through CLI, Studio and MCP and rejected a missing
secret alias without returning the mapped value.

All 20 [browser scenarios](../tests/stress_ui.mjs) passed with a disposable
project, including success, failure, cancellation and history navigation.
A separate two-revision check kept an unpublished edit on an unchanged block.
The working tree stayed clean and the file-only origin stayed at the incoming
commit. These checks do not verify live ECS, PostgreSQL identity TLS or
production data parity.

## Production cutover per pipeline

- Inventory the live schedule separately from Git. Record timezone, daylight
  saving behavior, backfills, inputs, secrets, callbacks, retry limits,
  dependencies and the watermark that identifies the last committed output.
- Replay the same representative input snapshots in both engines against
  separate disposable sinks. Compare schemas, keys, nulls, row counts,
  business totals, failure paths and side effects. Include empty partitions,
  late arrivals and corrections. Investigate every unexpected difference.
- Rehearse worker loss, database loss, duplicate delivery, credential
  rotation, cancellation and source rollback. Demonstrate restore from a
  backup and record the measured recovery time and data loss.
- Require an operator-approved service objective, monitoring, an on-call
  owner and an explicit cutover window. Protect access with TLS and isolate
  trusted worker identities. Confirm only one scheduler owns each partition.
- During an authorized handover, drain the previous writer, verify its last
  committed watermark and enable the new writer for the next partition.
  Reconcile the first committed output before migrating another pipeline.

## Rollback

1. Record pending and held minutes, the accepted Git revision and downstream
   commit IDs. **Pausing a schedule cancels its pending starts.**
2. Check the [rollback steps for your version](install.md). Some releases
   cannot read a newer queue and require a pause first. Reconcile the recorded
   minutes separately. Otherwise leave schedules enabled to keep the queue.
3. Stop standby schedulers, then the active one. Since Beta 14, a stopping
   controller [refuses new starts and waits for active runs](deployment.md#stop-without-interrupting-a-run)
   up to its drain limit. Reconcile anything it interrupts. Never infer that
   a failed worker made no writes.
4. Back up history and the entire schedule directory, including hidden files.
   Restore the previous known-good release and configuration.
5. Confirm the last successful partition directly at the destination before
   starting exactly one scheduler. An enabled schedule can start pending
   minutes immediately. To inspect the queue first, use
   [recovery mode](deployment.md#inspect-a-stale-backup-before-starting-the-scheduler).

## Compose recovery exercise

With the Compose recovery settings forwarded and the native Studio image
built from `d23dfa0`, four separate Linux ARM64 containers used loopback
only. The source processed one pending minute and appended its partition
to a separate synthetic destination. The source container was removed.

- A replacement restored the post-run backup and returned the exact history
  with the schedule still enabled. No additional row appeared.
- Another replacement restored the pre-run backup in recovery mode. It
  retained the pending minute and rejected a manual start.
- A combined controller restored the same old backup with the review cutoff
  set to the original minute. It held that minute until the first partition
  was matched to the destination and acknowledged via MCP. A manual start
  for the second batch left exactly two rows, one per batch.

The backups were taken with Studio stopped. The containers shared one
Docker host. This does not measure host failover, live snapshot consistency
or fencing of a surviving writer.

## Native Docker images at d23dfa0

Both Linux ARM64 targets built from the repository Dockerfile reported
`0.1.0-beta.10` with the native runtime and no importable `mage_ai`.
The [executor exercise](../tests/stress_workers.py) passed 20 scenarios,
including 16 SSH executions with four clients and a fresh session after
an exception. The [Git exercise](../tests/stress_git_ssh.py) verified key
rotation, rejected writes, a successful push followed by a failed fetch,
resynchronization without another push and source rollback.

With the Studio image, [PostgreSQL recovery](../tests/stress_recovery.py)
restored events and permissions in 0.25 seconds and accepted one new
partition. This measures a small local restore, excluding incident detection,
operator response and downstream reconciliation.

Using these binaries with the updated Compose configuration, all eight
combinations of MCP operate, admin and write switches were rendered with
Compose and passed to isolated Studio containers. Studio inspection and
MCP tool discovery agreed on operations and editing. Studio exposed admin
only with both operate and admin enabled. This check covered single-operator
configuration, not team authorization or an upgrade of a running service.

## SQL session rotation at d23dfa0

On Linux ARM64, a native SQL pipeline used two writes separated by a
Python barrier. The disposable PostgreSQL 16 and MySQL 8.0 trials both
used `reuse=true` and a file mapped through `PIPELARK_SECRET_FILES`.
Session IDs and committed rows confirmed the following outcomes.

- Rotating the password after the first commit allowed the open session
  to commit the second write. In a separate trial, explicitly terminating
  that session stopped the second write. The first commit survived.
- A new run using the stale file failed without writing. After atomic file
  replacement, the next run completed both writes on a new session without
  restarting Studio. Neither synthetic password appeared in the inspected
  status or history responses.

These tests used the CLI, HTTP MCP and the stdio bridge on isolated Docker
networks. They did not cover a managed identity provider or a database proxy.
See [rotation and revocation](connections.md#rotating-a-mounted-database-password).

## Concurrent PostgreSQL to MySQL exercise at a01e25c

A Linux ARM64 build from `7c12b1d` (same tree as `a01e25c`) ran Studio
with four execution slots. Two CLI clients and two HTTP MCP clients each
submitted one pipeline repeatedly for 60 seconds. Each waited for its
own partition to complete via MCP status before submitting again. The
timer included the final drain and status polling at 20 ms intervals.

Each run read 20,000 synthetic rows from PostgreSQL 16 with psycopg,
added a distinct batch offset, summed signed amounts for 100 customers
and counted input rows on a second branch. PyMySQL committed the report
to a shared MySQL 8.0 table keyed by partition and customer.

- All 727 starts completed in 60.27 seconds (12.06 runs/s). Per-client
  nearest-rank P95 ranged from 344.73 to 345.55 ms.
- All 72,700 destination rows matched independently calculated totals,
  counts, batch offsets and partition IDs. The final partition from each
  client appeared in the 50 visible history events. This was not a full
  history audit.
- After Studio stopped, neither database showed additional application
  sessions beyond the observers. This does not measure peak connections.

The three containers shared an internal network on one host. Both
databases used temporary memory-backed storage. The Python blocks opened
their own connections. This short run does not measure connector pooling,
cross-host latency, durable disk performance or long-term capacity.

### Database restart after all writers drained

A second run on the same Linux build used Docker volumes for both
databases and stored Studio history in PostgreSQL. PostgreSQL reported
`fsync=on` and `synchronous_commit=on`. MySQL reported
`innodb_flush_log_at_trx_commit=1`. The four clients completed 440 runs
in 40.31 seconds. Every partition had one start and one completion.

After Studio stopped, both database containers restarted with a zero
second stop timeout. Their readiness probes passed after 1.98 seconds.
Before allowing new submissions, the lab verified an identical digest
of all 880 ordered history events and 44,000 destination rows. A fresh
Studio required the last terminal partition at startup and accepted 68
more runs. All 508 partitions reconciled with 1,016 history events and
50,800 destination rows. The lab checked every batch and customer total.

These probes measure database availability only. The drill kept the
same host and volumes, with no in-flight writes at restart. It does not
establish a recovery time for host loss or a cross-database transaction.

### MySQL interruption during a scheduled run

On the same Linux build, a scheduled Python block inserted into InnoDB
without a unique key. The lab restarted MySQL while the session was open,
first before commit and then in a separate run after commit. PostgreSQL
history reported a failed run in both cases. The first write disappeared.
The second remained visible with the original partition.

With `hold_on_failure` enabled, the [review hold](teams.md#queue-limits-and-recovery)
survived a Studio restart and blocked manual starts via the MCP bridge.
After destination inspection and HTTP MCP acknowledgement, only the next
minute ran. The tables contained one and two deliveries respectively.
Acknowledgement skipped the uncommitted minute. Recovering its missing
output requires a separate backfill. Neither trial interrupted the commit
request itself.

## Recovery and migration checks at 8dbfe6a

A clean archive built offline with locked dependencies on macOS ARM64.
CLI, Studio and MCP reported 0.1.0-beta.10. The isolated checks covered
a missing secret alias, two-way Git publishing, 20 local migration cases,
calendar recovery, history loss and a full controller rewind after a
destination commit. The 13 [migration comparisons](../benchmarks/parity.py)
matched Mage 0.9.78 with Python 3.11.18 and network access disabled.

In two further exporter drills, both CLIs returned failure even when
SQLite had already committed the report. Retrying produced one row with
a total of 4,950 and an even count of 50. The destination key and conflict
policy prevented duplicates. A failed run alone cannot establish whether
a retry is safe. These checks did not use live pipelines.

## Candidate validation at 9ed1b15

CI and Conventional Commits passed on the main commit. A clean source
archive built offline with the locked dependencies. The CLI, Studio and
MCP reported 0.1.0-beta.10. Use the commit to distinguish this build from
the earlier release with the same version string.

- A capacity conflict left one queued minute. Pausing cancelled it, and
  resuming and restarting preserved the completed delivery. Viewer edits
  and a missing secret alias were rejected without exposing its value.
- The browser exercise passed 20 cases. A second pass checked schedule
  names across calendar edits and matched four terminal runs across
  Studio, CLI and MCP, including failure, cancellation and the visible P95.
- Two local Git clones exchanged edits through all three clients. A stale
  edit and a broken Python revision were rejected. A scheduled run used
  the accepted revision despite uncommitted changes.
- All 13 synthetic migration comparisons passed against Mage 0.9.78.
  For a million CSV rows, six measured fresh CLI runs per engine after
  warm-up gave median totals of 412.45 ms for Pipelark and 1,571.55 ms
  for Mage. With Studio already running, 20 measured submissions per
  client reached visible history in 471.09 ms at P95 through the CLI and
  473.26 ms through MCP. Each run checked the committed SQLite report.
  These local sequential runs cannot establish production capacity.

The Linux build from the identical source tree used disposable PostgreSQL
16 and MySQL 8.0 for the replay cases below. A separate PostgreSQL backup
restored three queued terminal events. Resending them to ClickHouse after
a simulated connection failure preserved three distinct rows including
both schedule names and a manual run. This small restore used existing
roles. It does not cover a site outage, live warehouse credentials,
business reconciliation or operator approval for a cutover.

### Controller downgrade with a pending start

The [named schedule rollback](history.md#downgrade-with-named-schedules)
used Linux builds matching `9ed1b15` and `372eba1`. A synthetic worker wrote
once and failed with the next minute queued. The older binary rejected the
named file. Clearing the label with the newer controller preserved both
the hold and the pending minute. The older controller denied a manual
start. After reconciliation and acknowledgement, only the next minute
ran. Returning to the newer binary showed four events and two deliveries.

The local JSON trial recovered earlier names in a separate report using
the backup. PostgreSQL 16 retained the original events unchanged. The
PostgreSQL trial used a web controller for the edit and combined mode for
execution. Neither trial exercised remote execution, EFS or a live sink.

### Controller loss followed by an executor VM restart at 66414a1

A macOS ARM64 controller and a Linux x86_64 executor on a separate physical
host ran the same source revision over SSH. A synthetic loader committed
one SQLite row on the VM disk without a uniqueness constraint. A failed
lab precondition stopped the controller before the VM shutdown request.
The test resumed with the same queue and disk, then shut down the guest
normally. The first partition had a start event and no terminal event.

After rotating the SSH keys, the old client key was refused. The new key
worked. SQLite passed its integrity check and still held the first row.
The restarted controller held the minute for review and denied a manual
run. After reconciliation and acknowledgement only the next minute ran.
The two rows matched the two admitted partitions. Neither was duplicated.

The first row was verified 32.25 seconds after the valid shutdown request
and the second at 38.82 seconds. These times exclude the earlier controller
interruption and diagnosis. This drill did not simulate power loss, loss of
the disk, hypervisor failure or EFS recovery.

## Shared storage recovery at f139ce3

Two Ubuntu ARM64 VMs on one Mac used NFS 4.1 with a 12-second lease and
attribute caching disabled. These drills used synthetic deliveries.

- **Client loss.** A competing CLI run was refused. After the client VM
  stopped, a manual run acquired the lock after about 13 seconds. A
  separate scheduled trial kept the original minute on hold and retained
  one delivery. The lock alone cannot deduplicate manual reruns.
- **Storage server loss.** After a synced write, the lab powered off the
  file server and stopped the writer. A fresh VM mounted a copy of the
  crashed ext4 disk. Studio returned the schedule after 15.67 seconds.
  The start record matched the single delivered partition. The minute
  remained on hold through another scheduler pass.
- **Storage network loss.** Both VMs stayed up. Traffic to NFS stopped,
  while a second network still reached an HTTP service backed by SQLite.
  The replacement controller held the minute for review. The previous
  worker committed a row about 24 seconds after the network cut, after
  review was already available. One request reached the service. The
  operator did not release the hold.

Follow the [interrupted run procedure](teams.md#queue-limits-and-recovery)
before allowing another writer. These timings do not establish EFS
behavior, recovery from a stale backup, or an availability objective.

## Restoring a queue older than retained history

At `d7d7338`, two scheduled minutes reached a disposable SQLite destination
without a unique constraint. PostgreSQL 17 retained just the second terminal
event. The required partition check passed, but restoring the entire schedule
directory from before the first delivery led to a third insert for the first
minute. Restoring the queue JSON alone preserved the private minute records
and prevented that duplicate.

With the [per-pipeline history check](teams.md#queue-limits-and-recovery),
the full-directory restore held the first minute even with one retained
event. The CLI and both MCP transports reported the same hold. Reviewing
both old minutes released only the next new minute. The local JSON history
exercise also held a minute older than the retained run. If all evidence
for a pipeline predates the write, reconcile the destination before enabling
the schedule. The scheduler cannot reconstruct missing evidence.

In a separate full rewind at `a5e4517`, restoring the controller to its
pre-delivery snapshot and starting normally wrote batch 1 twice. In
`tests/stress_recovery_role.py`, setting `PIPELARK_REVIEW_THROUGH_MINUTE`
on the replacement held the old minute despite empty history. After MCP
acknowledgement and restart, the only new SQLite row matched the next
scheduled partition. This requires an independently known cutoff.

## Scheduled write recovery after Beta 9

On local ARM64 in isolated Docker containers, `tests/stress_partial_write.py`
restored an old queue after SQLite committed and the worker exited.
Two different partitions reached the same scheduled minute. A unique
destination key and conflict handling preserved the first row. CLI, Studio
and MCP agreed on the initial failed run. The other cases covered controller
loss, guarded worker failure and cancellation. `tests/stress_operations.py`
rejected forged minutes on both schedule edits and manual starts through
CLI, HTTP MCP and the stdio bridge.

At `675f862` the local ARM64 Studio image also passed 22 database checks
with disposable PostgreSQL 16 and MySQL 8.0 on loopback. In each
`scheduled_replay` scenario in `tests/stress_databases.py`, a SQL block
bound `%(pipelark_scheduled_minute)s`. Three Studio starts produced three
partitions. A replay with a changed amount (99) preserved the original
42, and the next minute recorded 84. The primary key and explicit SQL
conflict policy produced those two rows. A correction workflow needs a
separate policy for accepting a changed amount.

In `tests/stress_split_recovery.py`, with failure holds enabled, review
appeared after 11.67 s for a paused executor and 11.46 s for a network
disconnect. Each remained interrupted for at least 22 s. The freeze case
used a unique key on the delayed write. The network case left the delayed
write unguarded and still observed one row. Web, scheduler and executor
loss also passed. Each case released only the next minute after review.
These are single-host observations. A suspended process cannot enforce a
deadline until it runs again. Fence the previous writer before releasing
a hold. No cross-host or exactly-once guarantee follows from this exercise.

## Development candidate evidence

Revision [6af1c4d](https://github.com/gbretas/pipelark/commit/6af1c4d1c2e2c32fdad27417fd9a27eef640a96b)
is a development build. Its CLI, Studio and MCP all report
`0.1.0-preview.1`. Use the commit ID to distinguish it from the preview tag.
The [CI build](https://github.com/gbretas/pipelark/actions/runs/52546814435)
and [commit checks](https://github.com/gbretas/pipelark/actions/runs/52546814406)
passed. The following observations used synthetic data.

| Scope | Observed result |
| --- | --- |
| Chromium on macOS | 20 editor scenarios passed, including typed parameters, stale saves across tabs, cancelling a run and opening a failed block from the overview. |
| Linux Studio image, no external network | 30 rounds of three concurrent runs, with success, failure and cancellation. Studio and MCP returned the same last 50 events. 628 checks passed with 1,078 concurrent history reads. |
| Git | Two disposable clones exchanged edits through CLI, MCP and Studio. A stale save and a remote conflict were rejected. A scheduled run used the accepted commit despite a modified working file. |
| Queue | A viewer could not modify the schedule. A busy worker left three starts pending. Two were cancelled by pausing, one of those schedules was resumed, and the remaining start ran once after restart. |
| Secrets | A missing reference failed the run. A separately mapped synthetic value was absent from stdout, stderr and history. |

These checks cover a single controller and local Git remotes. Hosted Git
authentication, cloud warehouses, restore under infrastructure loss and
output parity on representative production workloads remain unverified.
No production schedule should be moved on this evidence alone.

For a disposable evaluation, pause schedules, drain workers, stop Studio and
preserve a copy of the state directory and schedule file. Restore the previous
binary with its matching pre-upgrade state in a separate workspace. The
preview tag predates the durable queue. Reconcile pending and uncertain
starts before enabling a scheduler. Never run both controllers against
the same project inputs during rollback.

## Recovery evidence after RC1

Revision [0b8faf8](https://github.com/gbretas/pipelark/commit/0b8faf85bcd75b7af49b48f6f2ce85e5da551dcb)
passed [CI](https://github.com/gbretas/pipelark/actions/runs/52550990165)
and [commit checks](https://github.com/gbretas/pipelark/actions/runs/52550990065).
These results apply to the source revision above. The RC1 downloads predate
the PostgreSQL deadline and the additional schedule history field.

| Exercise | Observations on disposable data |
| --- | --- |
| [Scheduled writes](../tests/stress_partial_write.py) | A delayed loader committed one SQLite row before worker loss or controller loss. Each restart retained one row after another scheduling pass. Studio HTTP, CLI and MCP agreed on partition and scheduled minute. Worker loss produced a failure. Controller loss left only a start event. |
| [PostgreSQL 17](../tests/stress_recovery.py) | A revoked write grant produced two warnings without extra events. An unavailable server was detected in 3.21 s. An active query stalled after connecting was bounded at 7.00 s. Restoring the two-event dump and reading it back took 0.22 s. Both events and the writer grants survived. The restored database accepted a new partition independently. |
| [Secret rotation](../tests/stress_rotation.py) | Eight cases passed, including 12 concurrent writers, 80 vault rotations and 80 file rotations using synthetic values. Provider responses were simulated. |
| [Chromium](../tests/stress_ui.mjs) | 20 scenarios passed on macOS with four runs, including cancellation, schedule defaults, concurrent tabs and history navigation. |
| [Mage replay](../benchmarks/parity.py) | Both engines matched expected results across 13 offline cases. Duplicate handling was implemented by the sample transform. |

A single queued minute and a two-event backup do not establish exactly-once
delivery or recovery objectives. A controller crash may leave a worker alive.
Reconcile the destination before starting a replacement. No hosted warehouse,
live identity rotation, production snapshot or fleet failover was tested.

## Shipping a release

1. Set the same version in Cargo.toml and Cargo.lock. Run the candidate
   checks above on a clean checkout and record the full commit ID.
2. Push a tag matching the binary version (for example `v0.1.0-beta.1`) at
   the verified commit. A tag push alone does not publish assets. Build it on
   all three platforms before anyone can download it:

   ```sh
   gh workflow run binaries.yml --ref main -f tag=v0.1.0-beta.1
   ```

   If a job fails, do not publish the release. Fix it under a new version.
3. From a maintainer account, publish a GitHub release or prerelease from
   that tag. Follow [Build release binaries](https://github.com/gbretas/pipelark/actions/workflows/binaries.yml).
   The published release event builds the release commit on Ubuntu 24.04
   x86-64, Ubuntu 24.04 ARM64 and macOS Apple Silicon. Each runner starts
   an isolated Studio, verifies CLI, Studio and MCP versions, and checks
   missing secret handling. Only the final job can write release assets.
4. Check the three archives, three SHA-256 files and `install-binary.sh`.
   The installer is generated from the verified archives. Download it from
   that release and test in an empty `PIPELARK_BIN_DIR`. Assets may take
   several minutes to appear. Keep the previous release available. Update
   the download links in the README and [install guide](install.md) only after
   this check passes.
5. On failure, inspect the jobs and rerun the failed jobs on the release
   event. Identical assets are skipped. A digest mismatch stops publication.
   Use a new version for changed binaries. The manual workflow builds
   inspection artifacts only and never changes an existing release.

Use a maintainer session to publish. A release created by another workflow's
default GitHub token does not start downstream workflows. See the
[GitHub event reference](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#release).

## Beta 2 evidence

[Beta 2](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.2)
uses commit `91c68576c6cfef40ea566775804bc020f290ebd9`.
[CI](https://github.com/gbretas/pipelark/actions/runs/52554393993) and
[commit checks](https://github.com/gbretas/pipelark/actions/runs/52554394055)
passed. The following observations came from an isolated checkout at this revision.

| Area | Observed result |
| --- | --- |
| Installation | CLI, Studio HTTP and MCP reported 0.1.0-beta.2. A missing secret reference failed without the synthetic mapped value appearing in stdout, stderr or history. |
| Studio | 20 Chromium scenarios passed. A separate empty workspace exercised all five settings panels, the MCP URL, browser preferences and mobile layout. |
| Git and history | Two clones exchanged single-block edits via CLI, Studio and MCP. Stale saves and a remote conflict failed. A scheduled run used the accepted revision. A separate 30-round stress run passed 628 checks including success, failure and cancellation. |
| Queue | A viewer could not edit schedules. Three starts waited during a capacity conflict. Pausing cancelled two, resuming one did not replay its slot, and the remaining pending start completed once after restart. |
| Recovery | After a SQLite commit, neither worker loss nor controller loss caused a second delivery in the next scheduling pass. A stalled PostgreSQL operation ended in 7.02 s. Restoring and verifying a two-event dump including writer grants took 0.23 s. |
| Mage parity | In 13 network-disabled synthetic cases, Beta 2 and Mage AI 0.9.78 both matched the expected data and error paths. [Method and scope](../benchmarks/README.md#migration-parity). |
| ECS template | The role test ran the bootstrap commands in a single container without external networking. Real SSH carried scheduled and manual runs. The second scheduler and a concurrent run were rejected. Switching back to combined mode preserved history and pause state. |

The ECS test shared one kernel and filesystem. It did not exercise AWS
networking, IAM, Secrets Manager, EFS lock recovery or a live rolling
update. Keep these layouts in evaluation until validated in your account.

## Beta 3 evidence

[Beta 3](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.3)
uses commit `0d171f0b3d2c5a39672d00bee092faaf3b9cd121`.
[CI](https://github.com/gbretas/pipelark/actions/runs/52559224810) and
[commit checks](https://github.com/gbretas/pipelark/actions/runs/52559224357)
passed. The following checks used a clean clone and disposable data.

| Area | Observed result |
| --- | --- |
| Studio | 20 Chromium cases passed. A separate browser session changed the inactivity threshold, saw the warning and stage durations, and cancelled the run at mobile width. The [screenshot](run-overview.png) uses a one-second threshold and intentional delays. |
| Alerts | 24 synthetic dual-channel events used simulated SMTP and Twilio. An offline controller sent one stall event and one failure event for a delayed failing block to a local capture process. Neither included the exception text. |
| SSH | A server-generated identity and verified host key dispatched scheduled and manual work in an offline container. A cancelled worker and its subprocess produced no delayed writes. |
| Git | Studio pushed an edit to a disposable origin. An in-flight SSH job retained its old helper after a fast-forward, a new job used the update and a revert restored the original result. A missing commit was rejected. |
| Recovery | A pending start survived restart once. Neither worker loss nor controller loss replayed a committed SQLite write. A stalled PostgreSQL operation was bounded at 7.02 s. Restoring two events and grants took 0.22 s in the disposable database. |
| Compatibility | 13 synthetic comparisons with Mage passed. A 30-round Linux run passed 628 checks including failure, cancellation and Studio/MCP history agreement. |

Delivery to live providers, separate cloud hosts, EFS lock recovery and real
warehouse workloads remain unverified. An inactivity warning does not prove
a block is dead. Use independent monitoring for controller outages. These
checks do not authorize a production cutover.

The [binary workflow](https://github.com/gbretas/pipelark/actions/runs/52559611808)
passed on all three platforms. Downloaded archives matched their SHA-256
files. The published installer ran in a temporary directory on Apple
Silicon. CLI, Studio and MCP reported 0.1.0-beta.3. The installed package
also passed missing-secret handling, live warning and cancellation checks.

## Beta 4 evidence

[Beta 4](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.4)
uses commit `2c812fadcbc9a5d92989f8efe18af74fde1f5e7d`.
[CI](https://github.com/gbretas/pipelark/actions/runs/52563361177) and
[commit checks](https://github.com/gbretas/pipelark/actions/runs/52563361551)
passed. A clean checkout used disposable inputs and private networks.

| Area | Result |
| --- | --- |
| Clients | 628 Linux checks, 20 Chromium cases and 13 synthetic Mage comparisons passed. CLI and HTTP MCP shared run state, cancellation and history. Stale edits and unauthorized actions were rejected. |
| Connections | CLI and MCP probed PostgreSQL and MySQL via private DNS. An invalid synthetic password failed without disclosing the host or password. Replacing the mounted secret restored access without restarting Studio. |
| Sessions | [Four concurrent runs](../benchmarks/README.md#four-concurrent-runs) committed 160 distinct rows. Session reuse preserved separation between runs on both databases. |
| Recovery | Controller loss after a write produced no replay. PostgreSQL unavailability surfaced in 3.24 s. A stalled query ended after 7.02 s. Restoring the backed-up events and permissions took 0.25 s. A new partition succeeded on the restored database. |
| Git | Scheduled and manual work ran in isolated containers. Reverting a change restored the original output. A missing revision was rejected. |

The recovery times apply to a small fixture. Controller checks cannot
establish private routing from a remote worker. Real VPC routing, EFS
lock recovery, live delivery and representative business data still need
deployment-specific evidence. For rollback, pause schedules, reconcile
in-flight writes, remove new session options and restore the prior binary
with its matching project and configuration. Check the last committed
partition before resuming one scheduler.

The [binary workflow](https://github.com/gbretas/pipelark/actions/runs/52563880906)
passed on all three platforms. The downloaded archives matched their
SHA-256 files. The published installer ran in a temporary directory on
Apple Silicon. CLI, Studio and MCP reported 0.1.0-beta.4. Missing alias
handling kept the mapped value out of the response.

## Live stdio bridge after Beta 4

[Development build d4ae3f4](https://github.com/gbretas/pipelark/commit/d4ae3f4f2162d305091fa2189b7665df2fbc6368)
still reports the Beta 4 version. The published Beta 4 binary does not
include `mcp --studio`. See the [CI run](https://github.com/gbretas/pipelark/actions/runs/52565225491)
for cross-client operations and the [SDK instructions](agents.md#query-with-the-python-mcp-sdk)
for local reproduction.

- The Python MCP SDK passed scenarios 116–135 on both standalone stdio
  and the loopback Studio bridge. The bridge exposed only search and execute.
- With synthetic team credentials, the viewer could read the permitted
  plan and could not start a run. With operator permissions, the CLI
  stopped a bridged run and the bridge stopped one started over HTTP.
- In a separate file-only Git rehearsal, a bridge launched outside the
  project published a block. A second clone received identical content.
  A scheduled run used that commit with uncommitted edits in the first clone.

This rehearsal excludes hosted Git authentication and cloud failover.

## Beta 5 evidence

[Beta 5](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.5)
uses commit `c485f2c3c79b009bf2f713a83be3e0fa8e1dcad8`.
[CI](https://github.com/gbretas/pipelark/actions/runs/52566768886),
[commit checks](https://github.com/gbretas/pipelark/actions/runs/52566768896)
and [binary builds](https://github.com/gbretas/pipelark/actions/runs/52567063762)
passed. All three archives matched their SHA-256 files. The downloaded
installer passed the Apple Silicon smoke check in a temporary directory.

- A clean checkout passed 628 Linux checks, 20 browser cases, 13 synthetic
  comparisons with Mage and 20 SDK cases per stdio mode.
- After controller loss following a SQLite commit, the next scheduled
  minute stayed queued. Manual starts and a mismatched acknowledgment
  failed. Reviewing the exact minute released only the following slot.
  Confirming a paused schedule at mobile width kept it paused.
- Split services ran with SSH inside an offline container. The Git
  rehearsal verified revert and missing revision handling. Restoring
  the small PostgreSQL history fixture took 0.25 seconds. Disposable
  PostgreSQL and MySQL probes passed private DNS and secret rotation.

Before reverting to Beta 4, drain scheduled work and reconcile outstanding
minutes. Older schedulers do not enforce the hold. These checks exclude
independent cloud hosts, EFS lock failover and production sinks.

## Beta 6 evidence

[Beta 6](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.6)
uses commit `45e3bd9c8abf1fb1233c0fe9761b0d75da72ccb9`.
[CI](https://github.com/gbretas/pipelark/actions/runs/52569492794),
[commit checks](https://github.com/gbretas/pipelark/actions/runs/52569492888)
and [binary builds](https://github.com/gbretas/pipelark/actions/runs/52570665711)
passed. All three downloaded archives matched SHA-256. The installer
passed the CLI, Studio and MCP smoke check on Apple Silicon. The installed
binary displayed the same strategy data in all three clients.

A clean checkout passed 628 Linux checks, 20 Chromium cases, 13 synthetic
Mage comparisons and the seven DataFrame replays in each optional mode.
The ten-exporter workload verified shared and isolated mutation behavior.
Six additional worker runs covered decimal values, nullable integers,
timezone transitions, duplicate index values, categories and nested cells.
Parquet rejected nested data before the exporters ran. SSH role separation,
Git revert, scheduled interruption and database recovery passed on local
fixtures. PostgreSQL restoration took 0.24 seconds for the small history.

This tag predates the Studio redesign. The measurements do not establish
cloud recovery or production workload parity. Upgrade every worker before
using new output policies. Review [rollback](languages.md#python-output-policies)
before returning to an older version.

## Scheduled failure review after Beta 6

Commit [a0acd67](https://github.com/gbretas/pipelark/commit/a0acd67e81453ed09c5a7261d17c9011ef8c62f2)
includes the redesigned Studio and the optional
[review policy](teams.md#manage-a-local-schedule). The Beta 6 downloads
predate both changes. See [CI](https://github.com/gbretas/pipelark/actions/runs/52573724532)
and [commit checks](https://github.com/gbretas/pipelark/actions/runs/52573724526).

The [interruption exercise](../tests/stress_partial_write.py) ran in a
network-disabled Linux container. The first scheduled loader committed
one SQLite row before each interruption. After restarting the controller,
CLI, Studio HTTP and MCP agreed on the event history and partition.

| Interruption | Policy | Observed after restart |
| --- | --- | --- |
| Controller killed | Default | Held for review with no terminal event |
| Worker exited abruptly | Default | Recorded failure and released the hold |
| Worker exited abruptly | Enabled | Recorded failure and held for review |
| Operator cancelled | Enabled | Recorded cancellation and held for review |

In all three held cases, manual starts and a mismatched acknowledgment
were rejected. Confirming the exact minute released one later partition,
which completed. The original row was never replayed. MCP enabled the
policy and CLI read it back. At 375 px, Studio saved and reloaded the
policy, then disabled it without resuming the paused schedule. The 20
Chromium editor cases passed with four synthetic runs and 195 requests.

This policy guards subsequent starts. It cannot reverse a committed write,
verify remote shutdown or make a non-idempotent sink safe to retry.
Review the destination before acknowledging a minute. Preserve compatible
schedule state before rolling back to Beta 6.

## Split service recovery after Beta 6

Revision [d4404e5](https://github.com/gbretas/pipelark/commit/d4404e5e0feba9bc085613809e61315022c2c9b1)
was exercised with separate web, scheduler and SSH executor containers.
The [local recovery exercise](../tests/stress_split_recovery.py) used a
private Docker network, shared local storage, synthetic data and
`hold_on_failure`. The loader committed a SQLite row before each interruption.

| Service killed | Evidence from the web service | Review visible | Next partition verified |
| --- | --- | ---: | ---: |
| Web | Replacement found the original partition and cancelled it on request | 1.00 s | 10.39 s |
| Executor | Scheduler reported failure | 0.18 s | 10.05 s |
| Scheduler | Web reported an unknown outcome | 0.15 s | 11.30 s |

Both intervals start before the kill request. Review visibility was polled
through the Studio CLI. The web figure includes the replacement and explicit
cancellation. The last column includes a deliberate 5.5 s wait, an invalid
acknowledgment and a valid one. After scheduler loss, the harness explicitly
stopped the old executor before releasing the queue. Each case verified
two distinct sink partitions and the corresponding scheduled minutes in
history. Scheduler loss left the first partition without a terminal event.

The [20 browser cases](../tests/stress_ui.mjs) passed. A separate mobile
check confirmed that the start button remained disabled during review and
became available after acknowledgment. The Storybook example showed two
completed blocks, one unknown and two waiting after controller loss.

These are individual observations on one Docker host. They establish no
recovery target for ECS, multiple hosts, network partitions or EFS locks.
The [CI run](https://github.com/gbretas/pipelark/actions/runs/52575191234)
and [commit check](https://github.com/gbretas/pipelark/actions/runs/52575191304)
are separate from the local recovery and browser exercises.

## Check a PostgreSQL restore before startup

A disposable PostgreSQL 17 instance took a physical backup after one
synthetic run. Three further runs committed before the source stopped.
With the final archived WAL segment withheld, the restored server accepted
queries but returned only two history events and one pending export.
The [required partition check](agent-storage.md#require-a-known-event-after-a-restore)
blocked direct execution and normal Studio startup. Recovery Studio started.
Neither history nor pending exports changed during the rejected starts.

Restoring the same base with the complete archive reproduced all eight
events and four pending exports. A different project failed the check.
The correct project accepted a fifth run and queued its terminal event.
Both restores reached a verified read in under a second using local
memory-backed storage. This excludes provisioning and remote transfer.
The exercise covers history and its outbox, not business data or schedule files.

## Abrupt guest shutdown during a SQLite export

A disposable ARM64 Linux VM ran a scheduled loader, native SQL insert and
delayed transformer. SQLite, the schedule and history shared an ext4 virtual
disk with writeback caching. The deliveries table had no uniqueness constraint.
As soon as a second connection read the inserted partition and scheduled
minute, the host killed the VM process. A fresh guest booted the same disk.
Each trial started with a new disk and two queued minutes.

- With [20e32c6](https://github.com/gbretas/pipelark/commit/20e32c6b13a7df0caee9a86828f07d9194ef1859)
  and the default DELETE journal, all three restarts passed SQLite integrity
  checks but lost the visible row. The schedule held for review in each trial.
- With the [native SQLite change](connections.md#sqlite-commit-durability)
  on that base, all three restarts retained the first row. The schedule API
  responded 0.35–0.36 seconds after interruption. Studio, CLI and MCP agreed
  on one start without an outcome. Automatic and manual starts stayed blocked.
  Acknowledging the wrong minute failed. After verifying the row and
  acknowledging its minute, only the following minute ran. Each trial ended
  with two distinct deliveries and a completed second run.

The API interval measures local VM restart, excluding operator review.
The host remained powered. These observations do not establish a recovery
objective for physical failures, cloud volumes or network filesystems.

In three additional trials, the schedule and SQLite destination used
separate virtual disks. The first restart omitted the destination disk.
The unresolved start held the schedule, rejected a manual run and left
the mount point empty. After reattaching the original disk and rebooting,
the first partition was present once. Review released only the next minute.
The hold came from the retained schedule state. It does not detect a missing
mount on an otherwise healthy schedule.

Three further trials used [`require_existing`](connections.md#protect-an-existing-sqlite-file)
without a pending schedule review. A native SQL block inserted a row on the
first boot. The same command failed with the destination disk detached on
the second boot and the mount point stayed empty. On the third boot the
original disk held both successful inserts. History recorded one failure
between the two successes. This tests absence, not a wrong mounted database.

A separate Linux ext4 guest measured the cost of opening a connection,
inserting and committing, then closing it. Median time per transaction
increased from 0.403 to 0.524 ms for one row and from 0.752 to 0.873 ms
for 1,000 rows. Each adapter ran one warm-up and seven measured rounds of
100 transactions per size, alternating order. Batch counts and sums matched.
These timings exclude scheduling and worker startup.

## Export failure after commit

On [4bc770a](https://github.com/gbretas/pipelark/commit/4bc770a),
a local variation of the [transfer exercise](../benchmarks/transfer.py)
raised an exception immediately after the MySQL commit for the corrections
batch. Each engine ran load, failed export, replay and empty input twice
against separate disposable MySQL instances. All four deliberate failures
returned an error after the destination had already reached 55,000 keys.
All 16 invocations matched the expected ordered rows and audit counts.

The revision-aware upsert protected orders. An audit insert per attempt
recorded the 20,000 input changes twice after replay. With a unique batch
key and a no-op on conflict in the same transaction, the audit recorded
that batch once. This [replay check](reconciliation.md#before-replaying-a-write)
used identical input on retry. It did not test reused keys with different
payloads, network failure or external delivery guarantees.

## Database migration rehearsal after Beta 6

At [f7606b1](https://github.com/gbretas/pipelark/commit/f7606b1bbb2fd8ea7d9e9b0b5f86572697518895),
Pipelark native and Mage AI 0.9.78 ran a
[PostgreSQL to MySQL comparison](../benchmarks/README.md#postgresql-to-mysql).
All 56 processes across seven cycles produced the expected order IDs,
revision numbers, signed amounts, nullable regions and audit counts.
The destination contained 50,000 orders after loading and 55,000 after
corrections, replay and an empty batch. Two separate MySQL instances
isolated the engines. The sample's conditional upsert protected business
rows. Its audit table intentionally received a row on every invocation.

This exercise used generated data, independent Python drivers and a shared
schema definition. It does not verify DDL migration, production data,
durable storage recovery or exactly-once delivery of external effects.

## Beta 7 evidence

[Beta 7](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.7)
uses commit `e34f5bf2719dab4ed1b73557a7d91191fb1f7bd2`.
[CI](https://github.com/gbretas/pipelark/actions/runs/52577533640),
[commit checks](https://github.com/gbretas/pipelark/actions/runs/52577533854)
and [packaging](https://github.com/gbretas/pipelark/actions/runs/52577789864)
passed. All three downloaded archives matched SHA-256. Regenerating the
installer from those archives produced identical bytes. The temporary
Apple Silicon installation and the Ubuntu 24.04 ARM64 archive passed the
version and missing-secret checks. Ubuntu x86-64 was checked during packaging.

- A clean checkout passed 20 browser cases, 13 offline Mage comparisons
  and 20 SDK cases in each of standalone and bridged stdio. The installed
  Mac binary also passed mobile review, cancellation and settings checks.
- Studio rejected unauthorized and stale edits. One of 48 competing saves
  succeeded. The Git bridge published to a second local clone. Scheduled
  execution ignored uncommitted changes and used the published revision.
- With one slot occupied, two starts waited. A viewer was denied a schedule
  change. Pausing cancelled one queued start. After resume and restart the
  other ran once. The two partitions had four matching history events.
- Separate web, scheduler and SSH executor containers passed the three
  [recovery cases](../tests/stress_split_recovery.py). After killing the
  scheduler, the web service reported an unknown outcome. The exercise
  stopped the executor before releasing the queue.

The [upgrade and rollback guide](install.md#upgrading-to-beta-7) covers
the new schedule field. Hosted Git, independent hosts, cloud storage locks
and representative private datasets require separate validation.

## Protected Git updates after Beta 7

At [1503ea7](https://github.com/gbretas/pipelark/commit/1503ea79790577900a0ef06631baebb7f066c999),
[CI](https://github.com/gbretas/pipelark/actions/runs/52579150169) passed
with the [two-clone exercise](../tests/stress_publish.py).
With one required pipeline, an invalid local Python edit did not advance
the remote branch. Invalid metadata, a missing loader and a Python syntax
error on the remote left the accepted checkout unchanged. Studio ran the
previous commit successfully. A correction synced even though an unrelated
draft still had invalid metadata.

A separate Chromium session observed the rejected commit ID on a 10-second
poll interval. The previous plan stayed runnable. Once the corrected commit
became active, the open editor disabled manual execution until it loaded
the new plan. Schedules do not wait for an editor to review the change.

These checks used file-only remotes. The [optional setting](deployment.md#require-pipelines-to-pass-before-syncing)
protects future updates on configured clients. It does not replace branch
protection, authorize a release or test business output.

### SSH publication and interrupted sync

In the [isolated SSH exercise](../tests/stress_git_ssh.py), a read-only
origin allowed fetch and denied push. Revoking the client key blocked both.
With a replacement key, the push succeeded while the next fetch failed.
The controller returned the published SHA with `synced: false` and served
the old source. MCP Code Mode synced the pushed revision after read access
returned. A separate revert restored the original loader.

In Chromium with a disposable file origin, a failed fetch after publication
locked the displayed source, Save and Run. After CLI sync and explicit
review, the editor showed the new source and enabled Run. The branch had
exactly one new commit. These checks do not cover hosted GitHub protection
rules or independent hosts.

### Offline controller recovery

The [Studio fix](https://github.com/gbretas/pipelark/commit/a3e1fdf3c538765a910646141960385607b44ef9)
passed [CI](https://github.com/gbretas/pipelark/actions/runs/52580571938).
Five local [restore exercises](../tests/stress_offline_restore.py) against
that release-mode binary each preserved six of six events, an edited loader,
schedule settings and parameters. A fourth manual partition completed and
the schedule stayed paused. Copying the snapshot back, starting Studio and
checking restored state took 14–15 ms on the same machine with warm caches.
At a different canonical project path the schedule appeared but file history
was empty. See [restore steps](deployment.md#restore-a-stopped-studio).

The measured interval excludes taking the backup, provisioning a host,
restoring external systems and checking downstream writes. No writes occurred
between shutdown and snapshot. This does not establish a recovery objective.

### Stale queue after a committed delivery

In five local [recovery drills](../tests/stress_recovery_role.py), a backup
predated one scheduled delivery and a Git update. The original controller
completed the write. The restored history lacked both events for that run,
but the destination still held its batch and partition. The recovery role
kept the earlier SHA and suspended the queued minute. The test compared the
destination independently and paused the schedule through the MCP bridge.
After normal restart the newer SHA synced, the old SHA was rejected and one
new manual batch completed. Each SQLite sink contained exactly two rows,
with no duplicate delivery. Restoration through the next completed batch
took 0.422–0.476 s including scripted reconciliation on one warm host.

Chromium on a separate local project showed the suspended schedule and
disabled editing and execution. A direct start returned HTTP 409. Confirming
Pause changed one queued start to one cancellation. This is operator-assisted
recovery. It does not reconstruct missing events, infer committed outputs
or establish a production recovery time.

## Beta 8 evidence

[Beta 8](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.8)
targets `6e87d7abfe121191d2841d3f70bc28a2709bfbeb`.
[CI](https://github.com/gbretas/pipelark/actions/runs/52583061229),
[commit checks](https://github.com/gbretas/pipelark/actions/runs/52583061492)
and [packaging](https://github.com/gbretas/pipelark/actions/runs/52583417090)
passed. All three downloaded archives matched SHA-256. The installer
regenerated from them matched the published script byte for byte.

- **Packages.** A temporary Apple Silicon install and the downloaded Ubuntu
  ARM64 archive passed CLI, Studio and MCP version checks and rejected a
  missing secret alias without revealing the mapped value. Ubuntu x86-64
  ran these checks on the packaging runner. The installed Mac binary passed
  20 browser scenarios. The operator and HTTP MCP observed the same four
  terminal states including failure and cancellation.
- **Scheduling.** In an offline container with one occupied slot, two
  minutes waited. A viewer could not pause the schedule. An authorized
  pause cancelled one minute. After resume and restart, the remaining
  minute ran once. The two completed partitions had four history events.
- **Recovery.** With the installed Mac binary, the stale queue exercise
  completed in 0.448 s including the next delivery. The destination had
  both expected rows. In a separate local exercise Beta 7 wrote two events,
  Beta 8 inspected them in recovery mode and appended two in combined mode.
  Beta 7 read all four and appended two more. The schedule remained paused
  and retained its settings. See [rollback instructions](install.md#upgrading-to-beta-8).
- **Services.** Separate web, executor and scheduler loss left cancelled,
  failed and unknown outcomes respectively. Each required review before
  the next delivery. No interrupted write was replayed. A PostgreSQL
  history restore took 0.25 s for the small event backup. The restored
  database accepted another partition independently.
- **Compatibility.** The clean checkout passed 13 offline comparisons
  against Mage, 20 synthetic migration scenarios, 20 database scenarios
  across PostgreSQL and MySQL, and 20 SDK cases each in standalone and
  bridged stdio. Disposable SSH Git checks covered read-only access,
  revocation, key rotation, interrupted sync, MCP recovery and revert.

These are isolated exercises on synthetic data. Separate service containers
shared one physical host. No cloud warehouse, live destination, EFS recovery
or production service objective was verified. Recovery requires an operator
to reconcile committed deliveries. Keep unsupported [Mage workloads](../README.md#coming-from-mage)
on their existing runtime until the per-pipeline gates are satisfied.

### Remote connection loss after Beta 8

[01a3b20](https://github.com/gbretas/pipelark/commit/01a3b20f625a319d91fadc263b353f7bcb6a6564)
adds [controller heartbeats](executors.md#lost-controller-connection) and passed
[CI](https://github.com/gbretas/pipelark/actions/runs/52585693412).
The [split recovery exercise](../tests/stress_split_recovery.py) disconnected
the executor network immediately after a SQLite commit. The container
stayed alive. The same Python block attempted another insert 20 seconds
after its first. A second scheduler dispatch was never required to produce
a duplicate.

| Build | Run state after 22 seconds | Committed rows for the first partition |
| --- | --- | ---: |
| Beta 8 | Running | 2 |
| SSH keepalive checks alone | Failed | 2 |
| SSH checks and worker heartbeat supervision | Failed | 1 |

With supervision, three trials showed the held minute after 11.55, 11.72
and 11.72 seconds. Manual starts were denied and the following minute
remained queued. After reconnecting the same worker, a stale acknowledgment
failed. Confirming the actual held minute released the next partition.
A healthy block stayed quiet for 14 seconds and finished successfully.
Each sink ended with two different partitions, one row each.

Twenty offline SSH cases and the Git-enabled split bootstrap passed. The
new controller rejected a Beta 8 worker before the first block. A Beta 8
controller could run and cancel on the new worker without activating
heartbeat protection. Upgrade workers before controllers. These observations
used Docker on one host with `hold_on_failure` enabled. They do not establish
a deadline for frozen machines or protect external work already submitted.

## Beta 9 evidence

[Beta 9](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.9)
targets `e251444aef9e3e60d7ed80e1188a6730123a6b78`.
[CI](https://github.com/gbretas/pipelark/actions/runs/52586035580)
and [commit checks](https://github.com/gbretas/pipelark/actions/runs/52586035609)
passed. The clean checkout produced matching controller and executor images.

- **Remote recovery.** A network interruption after the first commit left
  one row at 22 seconds. Review became visible in 11.11 seconds. Following
  reconnection and acknowledgment, the next partition survived 14 seconds
  without block output and committed once. Web, executor and scheduler
  interruption separately produced cancelled, failed and unknown outcomes.
- **Compatibility.** Twenty SSH cases passed. A Beta 8 controller could
  cancel on a Beta 9 worker. A Beta 9 controller rejected a Beta 8 worker
  before the first delivery. Use the [upgrade order](install.md#upgrading-to-beta-9).
- **Scheduling and Git.** An offline scheduler queued two minutes behind
  one occupied slot. A viewer could not change the schedule. Pause cancelled
  one minute. The remaining minute ran once after resume and restart.
  SSH publication recovered from key rotation and interrupted fetch through
  MCP without repeating the push. A revert restored the original source.
- **Studio and migration.** The local release build passed 20 browser
  scenarios, 20 SDK cases in each of standalone and bridged stdio,
  13 isolated Mage comparisons and 20 synthetic migration cases. CLI,
  Studio and MCP reported Beta 9. A missing alias failed without exposing
  its mapped value.

[Packaging](https://github.com/gbretas/pipelark/actions/runs/52586528777)
passed on Ubuntu 24.04 x86-64 and ARM64 and macOS Apple Silicon. All
three downloaded checksums matched. Regenerating the installer produced
identical bytes. The temporary Mac install and Ubuntu ARM64 archive passed
CLI, Studio, MCP and missing-secret checks. On each platform, the Beta 8
to Beta 9 recovery and rollback exercise preserved the paused schedule,
parameters and history. The installed Mac build passed the browser suite
and returned the same four terminal states through HTTP MCP.

The downloaded Ubuntu ARM64 binary also passed 20 SSH cases and the network
interruption exercise in disposable Ubuntu 24.04 containers. Review became
visible after 11.73 s. The first partition had one delivery after 22 s.
The next partition completed after reconnection and review.

The [PostgreSQL to MySQL replay](../benchmarks/README.md#postgresql-to-mysql)
used the Linux ARM64 Studio build and Mage 0.9.78. All 56 processes matched
expected rows and audit counts. Replaying corrections retained 55,000
business keys. The sample upsert provided this behavior.

The containers shared a Docker host. The interruption test leaves the
supervisor runnable and does not model a frozen host. Neither the benchmark
nor the heartbeat prevents duplicate writes at an arbitrary destination.
Independent hosts, EFS locks and actual workload equivalence remain open.

## Beta 10 evidence

[Beta 10](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.10)
targets `17d85974a0c724d01f3971776bf97f35db39c265`.
[CI](https://github.com/gbretas/pipelark/actions/runs/52588911428)
and [commit checks](https://github.com/gbretas/pipelark/actions/runs/52588911316)
passed. The clean checkout produced the Mac release executable and separate
Linux ARM64 Studio and executor images.

- **Recovery.** With review holds enabled, the network and frozen-worker
  scenarios exposed a review after 11.28 s and 11.72 s respectively.
  The disconnected worker left one row at 22 s. The frozen case used a
  destination constraint. Each ran the next scheduled minute once after
  acknowledgment. Web, executor and scheduler loss also passed. Restoring
  a stale queue against SQLite caused two attempts for one minute, with
  one committed delivery protected by the unique key.
- **Access and scheduling.** The one-slot exercise queued two pending
  minutes. A viewer could not pause a pipeline. The permitted pause,
  resume and restart left four matched events. A missing secret failed
  without disclosing its value.
- **Git and agents.** All 20 SSH cases passed. Read-only access prevented
  publication. Revocation prevented both fetch and push. Following key
  rotation, sync recovered from an interrupted post-push fetch without a
  second publication. Revert restored the original source. The MCP SDK
  exercised 20 cases in each of standalone and bridged mode.
- **Studio and migration.** The browser exercised 20 scenarios and four
  runs including failure and cancellation. Thirteen comparisons against
  Mage 0.9.78 and 20 synthetic migration scenarios passed. Review the
  [unsupported settings](../README.md#coming-from-mage) before cutover.
- **Transfers.** Across 56 fresh CLI invocations the
  [PostgreSQL to MySQL benchmark](../benchmarks/README.md#postgresql-to-mysql)
  verified order contents and audits. The initial load took 706 ms vs
  1,642 ms overall and 258 ms vs 267 ms from source open to destination
  close. These single-host medians include no durable disk or WAN latency.

[Packaging](https://github.com/gbretas/pipelark/actions/runs/52589513358)
passed on macOS ARM64 and Ubuntu 24.04 ARM64 and x86-64. The three
downloaded archives matched their SHA-256 files. Regenerating the installer
produced identical bytes. A temporary Apple Silicon install and the Ubuntu
ARM64 archive passed version and missing-secret checks for CLI, Studio and
MCP. Both platforms retained the paused schedule, parameters and six events
across Beta 9, Beta 10 recovery mode, normal operation and rollback to Beta 9.
The Mac install passed the 20 browser scenarios again. The downloaded
Ubuntu ARM64 worker passed 20 SSH cases. Review appeared 11.60 s after
disconnecting the network and the destination contained one row at 22 s.

The Ubuntu ARM64 package with Python 3.12.3 passed the 22 database cases
above plus two interrupted-session cases added after tagging. In each
disposable database the test terminated its own reused connection after
committing stage one. The second SQL write failed without replay. A new
run opened a fresh session and completed both stages. The new run also
repeated stage one, as expected for an unguarded insert. Use a destination
key or reconcile before retrying. PostgreSQL used psycopg 3.3.11 and
MySQL used PyMySQL 1.2.4. The SQLite partial-write checks also passed.

### Two-VM interruption drill

Two disposable ARM64 QEMU guests ran Ubuntu 24.04 userspace, separate
Linux 6.8 kernels and independent RAM filesystems on the same Mac. A
private socket connected their virtual NICs without a routed uplink.
Each used the downloaded Beta 10 Linux ARM64 binary. The controller pinned
the disposable SSH host key. The worker used the forced command.

1. Run the four-block synthetic pipeline remotely and check the 42 USD
   summary. On the next run, have the worker write one marker, sleep 20 s
   and write a second marker. Use no uniqueness constraint.
2. With both guests healthy, the second marker appeared by 23 s and the
   controller reported successful completion.
3. On fresh boots, terminate the controller VM immediately after the
   first marker. The surviving guest saw only one marker at 23 s in
   each of two trials.
4. On another fresh boot, terminate the executor VM after its first
   marker. The CLI failed after 11.33 s with an unconfirmed remote block
   and requested reconciliation before retry. No automatic retry occurred.

This checks separate kernels and process loss. RAM markers cannot establish
durability. The exercise does not cover separate physical hosts, shared
filesystem locking, EFS failover or external transactions. No production
cutover was performed. Apply the [per-pipeline gates](#production-cutover-per-pipeline)
with a named operator, an agreed recovery objective and representative
inputs before changing a live schedule.

### Validation policy after Beta 10

The downloaded Apple Silicon Beta 10 executable and Mage AI 0.9.78 passed
the 13 [migration comparisons](../benchmarks/README.md#migration-parity)
with networking disabled. An additional negative control showed that an
invalid total reached the synthetic exporter under the default Mage CLI.
Both Mage with `--test` and native Pipelark rejected the same total before
export. For each cutover, record the actual validation policy of the source
scheduler and compare both accepted and rejected deliveries. This check
does not establish production schedule parity or undo earlier side effects.

### Executor process loss after Beta 10

On macOS the [worker interruption drill](../tests/stress_worker_loss.py)
used a temporary file and the worker protocol over local pipes. At
`f5e33df`, killing `pipelark worker` after a flushed write allowed Python
to append another record one second later. With parent supervision, only
the first record remained after executor loss, a closed input stream or
an acknowledged stop. A normal run still appended both records.

This isolates process loss from transport failure. Repeat on the candidate
executor hosts with SSH, a durable test destination and the intended
transaction boundaries before cutover. Acknowledging a stop does not
reconcile the first write.

### Restored schedules with retained history

In the post-Beta 10 Linux ARM64 drill, restoring only the schedule after
a worker failure held the recorded minute for review. The SQLite table in
[the partial write drill](../tests/stress_partial_write.py) had no unique
key and retained one row. The [database drill](../tests/stress_databases.py)
used PostgreSQL history for PostgreSQL and local history for MySQL. Both
held the recorded minute even when a parameter changed.

At 9ed1b15, restoring a stale queue after losing history still held the
minute for review on both databases. The schedule directory retained its
hidden minute record. With a fresh directory and no history, the same
minute ran again. Only the destination key and conflict policy preserved
42 when the repeated delivery supplied 99. The next minute delivered 84.
Back up the entire schedule directory, including hidden files. Reconcile
the destination before releasing a hold or starting from a stale backup.
