# Diagnose a block

Select a block in Studio and open **Diagnose** below its details to see its
latest state, possible causes and next steps. The panel uses run status and
block metadata. It does not run code, read the worker log or show tracebacks,
variables or block output.

The panel describes the latest run in this controller. If the pipeline
revision or block list has changed since that run, it says so and gives no
cause.

## Python errors

When a Python block raises an exception in the native runtime, the worker
reports a fixed category and the line in the block file. The panel then shows,
for example, `Python error (key) at line 12`, what that category usually means
and what to check. It does not suggest a lost connection or a killed worker,
because the error came first.

- The error text, class name, variables and traceback are never sent. Read them
  in the worker log.
- If the line calls other code, the traceback shows where that code failed.
- If the category is missing or unknown, the panel shows only the line. If the
  line is missing or invalid, it shows the general causes for a failed block.
- A syntax error in the block file stops the worker before the first block, so
  it has no line here.

An exception does not undo writes. Check the destination before running again,
and confirm that a [remote worker](#remote-workers-that-may-still-be-running)
has stopped.

Failed runs in **History** show the same guidance when the event includes
`error_line`. `error_kind` is optional. The line refers to the revision of that
run, so compare it with that version of the file.

## Share a failure safely

When a run failed, stalled or lost its controller, open **Support details** in
the panel and select **Copy**. Paste the text into a bug report and add the OS
and Python version of the worker.

It contains the Pipelark version, runtime, controller and executor type, source
type, block kind, language and position, state, a fixed diagnosis label, the
Python error category and line, attempts, duration and time limit. It leaves out pipeline and block names,
executor aliases, hosts, paths, variables, revisions and error text. Studio
sends nothing. The text only goes to your clipboard.

## Remote workers that may still be running

A failed run does not prove that a remote worker stopped. The panel asks you to
confirm that no worker from the run is active when:

- **Stop run** was not confirmed by the executor (`Stop unconfirmed`).
- A remote block timed out or ended without confirmation.
- The controller disconnected during the run.

Check the executor first, then the destination. A second run started too early
can write at the same time as the first.
See [lost controller connection](executors.md#lost-controller-connection).

## Remote startup failures

Before sending inputs to a [remote executor](executors.md), the controller
compares its project files and quality settings with the executor. If this
check fails, no block runs. The panel tells these messages apart:

| Message | Meaning | What to do |
| --- | --- | --- |
| `Remote project differs` | The executor has different files for this pipeline | Sync both sides to the same source |
| `Remote quality settings differ` | `PIPELARK_QUALITY` is not identical, or only one side sets it | Use the [same JSON text](quality.md) on both sides, including key order and whitespace |
| `Remote worker unavailable` | The executor did not return a valid project check | Check SSH access, the Pipelark installation and the project path, then read the controller log |

Earlier versions report these cases in one combined message. For those runs,
the panel lists all of them as possible causes.

## Scheduled starts waiting for a check

A scheduled start is checked before it leaves the queue. If the check fails,
no block runs and the minute stays queued. The queue summary in Studio shows
the cause, the next steps, the time of the next automatic check and when the
oldest queued start expires, in your browser's time zone. The message disappears after a later start passes.

| Queue field | Content |
| --- | --- |
| `preflight_error` | One of the messages above, `Claim storage unavailable`, or a general message for Git sync, the pipeline plan and executor settings. It omits hosts, paths and raw errors |
| `retry_at` | Next automatic check, in Unix seconds. Empty when no retry is planned |

1. For a general message or `Remote worker unavailable`, find
   `Scheduled minute still pending` in the scheduler's service log. The log
   can contain hosts and paths. Review it before sharing.
2. Correct the cause and wait for the next check. Pausing the schedule or
   changing its times, recurrence or parameters cancels queued starts.
3. Queued starts expire 24 hours after their scheduled time, not after the
   first failure. Review expired minutes with [Backfill](backfill.md).

### Claim storage unavailable

The scheduler could not prepare a [durable claim](reconciliation.md#durable-scheduled-claims),
so it did not start the run. This is a problem on the scheduler host, not with
SSH or the executor. It affects every schedule that uses the same
`PIPELARK_SCHEDULE_CLAIM_DIR`.

1. Find `Claim storage unavailable` in the scheduler's service log for the
   exact error.
2. Check that the original directory is mounted, has free space and inodes,
   belongs to the service account and has mode `0700`.
3. Do not replace it with an empty directory or unset the variable. Earlier
   claims would no longer prevent repeated starts. If claims were lost or
   rolled back, follow the [claim recovery steps](reconciliation.md#durable-scheduled-claims)
   before resuming.

The directory is checked at each start, so a repaired mount, permission or full
disk needs no Pipelark restart. The next check can start the queued run.

## Scheduled starts that were rejected

A rejected start passed its checks but was refused at admission. No block ran.
Unlike a [waiting start](#scheduled-starts-waiting-for-a-check), it left the
queue and is not retried. The schedule stays active, so later starts can be
rejected too.

The queue summary shows the skipped time in UTC, the cause and the next steps.
It uses `queue.last_rejected` and `queue.last_rejection_reason`, which has a
fixed text without paths, parameters or raw errors:

| `last_rejection_reason` | What to do |
| --- | --- |
| `Pipeline missing, or its plan or schedule parameters are invalid` | Check that the pipeline exists under this ID, then correct its plan or parameters. With Git sync, confirm that the scheduler accepted the corrected commit |
| `Runs are disabled on this controller` | If the scheduler should run pipelines, set `PIPELARK_DISABLE_RUNS=0` and restart it |
| `Cannot share live progress. Check schedule storage` | Check the mount, free space and permissions of the folder that contains the schedule file |
| `Start rejected. Check the controller log` | Find `Schedule rejected` in the scheduler's service log |

1. Correct the cause. The reason clears when a scheduled start is accepted or
   the schedule is saved, so note the skipped time first.
2. Preview a [backfill](backfill.md) from the last accepted start through the
   last rejected one. The summary shows both times when they are known.
3. After `Cannot share live progress`, the minute can already be claimed.
   Backfill then lists it as `recorded` and cannot start it. Check the
   destination and recover its data with a manual run.

If the pipeline was renamed, the schedule stays under the old ID and Studio no
longer lists it. Set a schedule for the new ID.

Without a reason, the summary shows only the skipped time. This happens after
the reason clears, and for rejections recorded by earlier versions.

## Quality check failures

When the run message contains the code `QUALITY_FAILED`, the panel reports
that the block returned but its output broke a [quality rule](quality.md). The
code does not say which rule failed. Read the worker log for the failed
checks, columns and counts. Neither the panel nor the quality error includes
cell values.

| Check | Rules | What to review |
| --- | --- | --- |
| Schema | `columns`, `not_null` | Renamed or missing fields, changed types and new nulls at the source |
| Duplicates | `unique` | Joins that multiply rows, repeated inputs and overlapping extraction windows |
| Volume | `min_rows`, `max_rows` | Filters, dates and source size compared with a recent successful run |

Correct the data or the block first. Change a rule only if the new output is
expected.

The check runs after the block, so it cannot undo what that block or earlier
exporters wrote. [Review the destination](reconciliation.md#before-replaying-a-write)
before running the pipeline again.

### Earlier runs

Open a failed run in **History** to see which block failed a quality check,
with the same causes and next steps. This uses the `quality_failed` field and
block names in [run history](history.md), so it does not need the worker log.
History does not record the rule, columns or counts. Runs recorded before this
field existed show no quality details.

### Missing code

If the message has no code, for example from an older worker, the panel shows
the general causes for a failed block. Check the worker log for
`failed quality checks`.
