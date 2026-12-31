# Backfill missed scheduled minutes

Run scheduled minutes that never started, such as those lost while a schedule
was paused or a controller was offline. Requests preview by default. Execution
requires the `confirm` value from an identical, current preview.

## In Pipe Studio

Open the pipeline schedule and select **Backfill**. Enter a UTC window,
preview it and select the minutes to recover. Recheck the selection after
changing it. Review any blocks that might read current data before accepting
that risk. If the connection drops during submission, refresh recent batches
and check the destination before trying again.

## Before you start

- Run native Pipe Studio in the combined or web role with
  [a schedule file](teams.md#manage-a-local-schedule). Team access requires
  `view`, `run` and `schedule`.
- Save the schedule with the times and recurrence to replay. It can stay
  paused. Pipelark plans with the current rule and does not know earlier ones.
- Make each block use the [original scheduled minute](languages.md#stable-keys-for-scheduled-writes-after-beta-9)
  as its time window and destination key. A block that reads the current date
  processes today's data on every replay. The preview
  [lists likely cases](#accept-blocks-that-ignore-the-minute).

## Preview an interval

`from` and `to` are inclusive Unix minutes in the past, as in history. Convert
a local time with an explicit offset.

```sh
python3 -c 'from datetime import datetime as d; print(int(d.fromisoformat("2026-12-01T00:00:00-03:00").timestamp() // 60))'
```

```sh
printf '%s\n' '{"input":{"from":29934900,"to":29944979}}' \
  | pipelark studio backfills.run daily_sales --input
```

An interval covers up to 366 days and 200 scheduled minutes. Each slot shows
its server-local time, status and evidence.

| Status | Meaning | Selected |
| --- | --- | --- |
| `gap` | Retained history covers this minute and shows no start. | By default |
| `unverified` | No start found, but the minute predates the oldest history event read. | Only when listed in `minutes` |
| `pending` | Queued, or the active scheduler can still reach it. | Never |
| `recorded` | A start was accepted, claimed or recorded, whatever its outcome. | Never |

An `unverified` minute may have been delivered before
[retention](history.md) removed the event. Check the destination first. With
PostgreSQL, raise `PIPELARK_HISTORY_LIMIT` on the controller to read further back.

To choose specific minutes, pass them in the preview.

```json
{"input":{"from":29934900,"to":29944979,"minutes":[29935440,29936880]}}
```

## Confirm and run

Review `selected`, then repeat the same input with the returned `confirm`.

```json
{"input":{"from":29934900,"to":29944979,"minutes":[29935440,29936880],"confirm":"<value from the preview>"}}
```

The value covers the pipeline, code, saved schedule, interval and selected
minutes. If any of them changed, the request fails without starting a run.
With Git sync, the code check is the accepted commit SHA.
For local files, the code check covers pipeline metadata and block sources.
It excludes shared modules, packages and connection settings, and it rejects
external source files. Use Git sync to pin the whole project.

The response returns a `batch` ID while runs continue in the background, oldest
minute first and one at a time. A busy pipeline or run slot delays the next
start. Backfills share run slots with scheduled and manual runs.

### Accept blocks that ignore the minute

The preview returns `current_data_blocks`. It names each block whose source does
not mention `pipelark_scheduled_minute`, except transformers with upstream
blocks. These blocks can load today's data or write the same key on every replay.
Sources that cannot be read are listed too.

When the list is not empty, confirmation fails with `409` until the input also
contains `accept_current_data`. Fix the blocks and preview again, or accept the
risk after checking the destination.

```json
{"input":{"from":29934900,"to":29944979,"confirm":"<value from the preview>","accept_current_data":true}}
```

The batch stores the input value of `accept_current_data` and the
`current_data_blocks` found at confirmation. [`backfills.get`](#follow-or-stop-a-batch)
returns both. A `null` value means the batch predates this record, not that it
had no such blocks.

This is a text search. A block that receives the minute through a helper is
listed, and a mention in a comment hides a block. An empty list does not prove
that a replay is safe.

### Git revision changes

Every start requires the accepted commit to equal the confirmed SHA. Any newly
accepted commit stops the batch before its next minute, even one that changes
another pipeline. The active run keeps its own snapshot and finishes. Preview
again to confirm the remaining minutes on the new commit.

Pipelark does not continue on the older SHA, because the new commit may fix or
withdraw that code. For long batches, pause merges to the synchronized branch.

## Follow or stop a batch

```sh
pipelark studio backfills.get daily_sales
```

This returns the last 20 batches with the state and partition of each minute,
plus the accepted risk of each batch.

- A failed, cancelled or unconfirmed run stops the batch. Later minutes do not start.
- Saving any schedule change, including a pause, prevents the remaining starts.
- A controller restart leaves the batch `interrupted`. It never resumes by
  itself. Preview again to select what is still open.
- A backfill failure does not place the schedule on hold, even with
  `hold_on_failure`. The scheduler can continue with later minutes.

### Stop the remaining minutes

A running batch can wait for a scheduled start or a free slot. Check
`retry_reason` before intervening. A null `retry_at` means there is no fixed
retry time. Otherwise it gives the next attempt in Unix seconds. Leave the
batch running to resume automatically.

Copy the `batch` ID from `backfills.get` and replace the example value.

```sh
printf '%s\n' '{"input":{"batch":"backfill_1796094000000"}}' \
  | pipelark studio backfills.stop daily_sales --input
```

This prevents later minutes from starting, including one waiting for a busy
pipeline or run slot. It does not interrupt the current run. The response only
confirms the request, so check `backfills.get` until the batch is no longer
`running`. If the last minute had already started, the batch can still end as
`completed`.

Minutes that never started stay open for a new preview. Started minutes stay
`recorded`. A batch that is no longer active returns `409`.

To end the current run too, use **Stop run** on its partition. That also stops
the batch, but cannot undo writes.

## How duplicates are prevented

Before each start, Pipelark repeats the plan and checks the queue, run history,
the 24-hour minute file, [durable claims](reconciliation.md#durable-scheduled-claims)
when configured, and earlier backfills. For remote execution, the controller connects
to the chosen worker and checks the project and quality settings before
recording the minute. A mismatch stops the batch with the minute still open.
If the worker is unavailable, the batch retries up to six times for that
minute. A mismatch stops the batch immediately. During a wait you can request
a stop. Check `stop_requested` in `backfills.get` for a pending request.

Only after recording the minute does the controller send inputs over that
same connection. Admission takes the same pipeline lock and minute
claim as the scheduler.

A minute with an attempt stays `recorded`, including after failure, because it
may have written part of its output. There is no option to force a repeat.
Reconcile the destination and correct it outside this command.

Records live next to the schedule in `.pipelark-backfill-<pipeline>.json` and
never expire. Back up the entire schedule directory, including hidden files.
Deleting or restoring an older copy removes this protection. Manual runs carry
no scheduled minute and cannot be matched to a slot. These checks do not
provide exactly-once delivery. Keep unique keys at the destination.

After a restart, the scheduler holds a queued minute for review if a more recent
minute from the last 24 hours was already backfilled.

## HTTP

Send `POST /api/backfill/{id}` with the object inside `input`, or `GET` the same
path for batches. Use the same headers and credentials as the schedule API. A
preview returns `200`, an accepted batch `202` and a refused confirmation `409`.
To stop a batch, use `backfills.stop` through the [Studio client](cli.md#operate-a-running-pipe-studio).
