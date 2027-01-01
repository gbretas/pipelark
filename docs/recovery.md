# Recover local Pipelark state

Use `pipelark recovery` or [recovery.py](../scripts/recovery.py) with Python 3.11
on Linux or macOS. It uses the standard library, reads explicit local paths
and never starts Studio, runs blocks, contacts services or switches mounts.
The operator controls downtime and promotion.

## Take a backup

1. Block new requests, webhook deliveries and scheduler restarts. Record the
   canonical project path, accepted Git revision, release, time zone, pending
   and held minutes, and last committed destination watermark. **Pausing a
   schedule cancels pending starts.** Stop admission first if preserving them.
2. Drain runs and stop every writer, including standby schedulers, split
   controllers, direct CLI jobs and sign-in services. Confirm that workers
   can no longer commit. Keep the inputs offline until the backup finishes.
3. As the service account, choose an unused name under an existing private
   backup directory outside Git, the project and all input directories.

```sh
snapshot="/mnt/private/backups/pipelark-$(date -u +%Y%m%dT%H%M%SZ)"
pipelark recovery backup "$snapshot" --offline \
  --auth-dir /var/lib/pipelark/auth \
  --schedule-file /var/lib/pipelark/schedules/schedule.json \
  --state-dir /var/lib/pipelark/state
```

Supply at least one option from the table. Omit components this installation
doesn't use. Each selected input must exist. Use separate, dedicated directories.

| Input | Backup contents | Under the restore destination |
| --- | --- | --- |
| `--auth-dir` (`PIPELARK_AUTH_DIR`) | Full SQLite backup of `auth.sqlite3` as `identity.sqlite3` | `auth/auth.sqlite3` with old access removed |
| `--schedule-file` (`PIPELARK_SCHEDULE_FILE`) | Its entire parent directory, including the original filename, queues, hidden minute records, locks and subdirectories | `schedules/` |
| `--state-dir` (`PIPELARK_STATE_DIR`, normally `~/.local/state/pipelark`) | The entire `history/` subdirectory, including other projects sharing it | `history/` |

`--offline` confirms you stopped writers. The script also takes exclusive
locks on the existing lock files for schedule topology, project, history,
approvals and alerts, and stops if any is held. After copying, it reads
every input again. If a file changed, appeared or disappeared, the backup
stops before writing its manifest. These checks can miss an idle writer
or a transaction left uncommitted. The script only reads the inputs.
SQLite processes any [WAL](https://www.sqlite.org/wal.html#the_wal_file)
or rollback journal on a private copy. Keep the database and its sidecars
together until backup completes.

The script creates private directories (0700) and files (0600) owned by the
invoking account. Use trusted storage with no concurrent changes. Symlinks
in copied trees, hard-linked files and special files stop the operation.
Keep unrelated files and secrets out of the selected trees. **The script
does not encrypt backups.** Protect password hashes, grants and run metadata
with encrypted storage and keep a separate protected copy off the host.

Back up the project (including Git metadata and the accepted ref), current
configuration, [webhook claims](webhooks.md), [audit trail](audit.md) and
external databases independently. The history directory already includes
pending proposals and the [alert queue](alerts.md). Keep `PIPELARK_SCHEDULE_CLAIM_DIR` on
independent storage and preserve its latest records across a queue rollback.
Keep credentials in their providers. This tool excludes PostgreSQL
[history](agent-storage.md) and identities (`PIPELARK_AUTH_POSTGRES_FILE`),
pipeline databases and destination writes.

## Schedule and verify

Schedule the command as the last step of a successful offline maintenance
job. Alternatively, use cron on a backup host that receives a complete,
read-only copy taken while all writers were stopped. In this example the
producer publishes a new dated directory before 03:15 UTC each day. Use a
UTC crontab and monitor failures and missing dates.

```cron
15 3 * * * day=$(date -u +\%Y\%m\%d) && /usr/bin/python3 /opt/pipelark/scripts/recovery.py backup "/mnt/private/backups/$day" --offline --auth-dir "/mnt/offline/$day/auth" --schedule-file "/mnt/offline/$day/schedules/schedule.json" --state-dir "/mnt/offline/$day/state"
```

`backup` verifies the new snapshot automatically. Expect exit 0 and a JSON
report with `status` set to `ok`. Check `parts` against the expected components.
Save `manifest_sha256` in a trusted record separate from the snapshot, along
with the original capture time and watermark. A nonzero exit, missing report
or partial directory means stop. Keep the last verified copy and retry with
a new name. The script never rotates or replaces backups.

After transferring the whole snapshot, including hidden entries, set
`snapshot` to that copy and `pin` to the saved digest.

```sh
pipelark recovery verify "$snapshot" --sha256 "$pin"
```

Verification compares the exact file and directory inventory and SHA-256
digests, checks the authentication table names and runs SQLite's
[`integrity_check`](https://www.sqlite.org/pragma.html#pragma_integrity_check).
It also checks the top-level JSON types for the schedule, minute records
and local history. Without `--sha256` the script trusts the local manifest.
A matching digest cannot establish freshness, release compatibility or
successful delivery.

## Review possible interruptions

After an unexpected shutdown, keep admission blocked and inspect a verified
offline snapshot before restarting any scheduler.

```sh
pipelark recovery verify "$snapshot" --sha256 "$pin" --review-runs
```

Exit 0 and `status: ok` mean the snapshot passed verification. **Even an empty
`run_review.findings` list cannot authorize a restart or replay.** Read
`run_review.next_steps` and check `missing_components` for omitted history or
schedules. Consult the original stores separately, including PostgreSQL if
used. Keep the report private because it can identify pipelines and files.

| Finding | What to check |
| --- | --- |
| `missing_outcome` | A start has no matching later result. Confirm the worker and its database sessions can no longer commit. Check the partition for writes made before history stopped. |
| `failed` or `cancelled` | Inspect the last block and destination receipts. A failure or cancellation can follow a successful external write. |
| `uncertain_minute` | The saved queue has a `last_uncertain` Unix minute. Keep the hold. Check claims, pending starts and the current review minute in the isolated controller below. |
| `unmatched_metadata`, `unknown_state` or `unknown_queue` | Resolve incomplete or unfamiliar records against the original controller and audit trail. Keep delivery blocked while evidence is missing. |

For history findings, open `history_file` under the snapshot's `history/`
and look up the zero-based `event_index` in the original JSON array. Within
each project file, the scan pairs a `running` event with one newer
`completed`, `failed` or `cancelled` event by pipeline, partition, start
millisecond and scheduled minute. It reports all retained failures and
cancellations, including previously resolved incidents. Retention, missing
events and stale snapshots can hide work. A saved queue entry alone cannot
establish whether a worker is still active.

Compare the exact input window and business keys with committed destination
records. Skip confirmed writes. For partial or uncertain results, reconcile
with the destination owner. Only consider a separately approved replay after
confirming the old writer is fenced, the missing work is identified and
duplicate effects are prevented. Releasing a hold can dispatch other queued
minutes immediately. This command never releases holds or retries work.

## Rehearse a restore

Prove regularly that a snapshot restores. This command needs no destination
to clean up and never touches the running installation.

```sh
pipelark recovery rehearse "$snapshot" /mnt/private/rehearsals --sha256 "$pin"
```

1. It verifies the snapshot against the digest.
2. It creates a new `pipelark-rehearsal-*` directory inside the existing
   directory you name. That directory must be private, outside Git and the
   snapshot, with room for a full copy. Do not use a live state directory.
3. It runs the same steps and checks as [restore](#restore-in-isolation),
   including the removal of old access.
4. It deletes that copy and verifies that the snapshot is unchanged.

Expect exit 0 and `status` set to `ok`. `restore_seconds` measures the file
restore only, without provisioning, project checkout or reconciliation. A
failure exits nonzero and also deletes the copy. A killed process can leave
the directory behind. Remove it after confirming that no rehearsal is running.

To rehearse each scheduled backup, append this to the cron command above:

```sh
&& /usr/bin/python3 /opt/pipelark/scripts/recovery.py rehearse "/mnt/private/backups/$day" /mnt/private/rehearsals
```

A rehearsal checks files. It does not start Studio, load the project or
compare destinations. Use the recovery controller below for that review.

## Restore in isolation

Choose an unused name under an existing private directory on an isolated
replacement. Block routes to production destinations, workers, senders
and notification services. Keep the original
writer stopped. The command verifies the backup before creating the output,
then checks the restored files. An existing destination, even empty, fails.

```sh
staged=/mnt/private/recovery/incident-01
pipelark recovery restore "$snapshot" "$staged" --sha256 "$pin"
```

**Never mount the backup database as live authentication state.** Restore
clears sessions, personal and OAuth tokens, OAuth grants, login codes and
passwords in memory before writing the new database. Only login rate limits
remain. An unknown set of authentication tables stops recovery. Review the
current allowlist and access policy independently. When restoring
[native sign-in](authentication.md), point `PIPELARK_AUTH_DIR` at
`$staged/auth`, provision current SMTP credentials, require fresh email
sign-in and issue new keys or approvals only as needed. Allow enough RAM
for a complete in-memory copy of the identity database during restore.

For schedule inspection use a separate, private loopback environment with
no sign-in, external access policy, scheduler HA or PostgreSQL settings.
Restore the original project at the same canonical path. Local history
depends on that path. Match the original time zone and, if using Git,
branch and accepted ref. For the example above, run only the
[recovery controller](deployment.md#inspect-a-stale-backup-before-starting-the-scheduler).

```sh
PIPELARK_ROLE=recovery PIPELARK_BIND=127.0.0.1:7788 \
  PIPELARK_STATE_DIR="$staged" \
  PIPELARK_SCHEDULE_FILE="$staged/schedules/schedule.json" \
  pipelark dev --cwd /srv/pipelines
```

Confirm the role with `pipelark studio pipelines.list`. Inspect
`pipelark studio runs.history` and `pipelark studio schedules.get PIPELINE`
for each affected pipeline. The files retain enabled schedules and queued
minutes. A normal restart can dispatch them immediately.

## Roll back or promote

1. Preserve the latest stopped state separately before switching versions.
   For a failed rehearsal, leave the staged copy isolated. Prefer the newest
   compatible state with the previous verified binary, worker environment,
   project revision and configuration. Check [downgrade compatibility](history.md#downgrade-with-named-schedules).
2. Compare pending starts and review holds with newer hidden minute files,
   history, webhook claims and actual [destination receipts](reconciliation.md).
   Preserve newer evidence. Rolling back files never reverses external writes.
   Keep delivery disabled while the last possible start is unknown.
3. If the queue and evidence rolled back, set `PIPELARK_REVIEW_THROUGH_MINUTE`
   to a fixed [review cutoff](teams.md#queue-limits-and-recovery) using the last
   possible start in Unix minutes. Never use the restore time. Resolve missing or
   partial writes before releasing holds or replaying work.
4. Stop the recovery controller. After approval, switch mounts or configuration
   to the reviewed directories, preserve current access revocations and resume
   one scheduler. Verify the next committed partition before allowing other
   triggers. If it differs, stop admission and reconcile again before switching
   back to the preserved state.
