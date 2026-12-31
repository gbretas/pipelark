# Run history

Pipelark counts **events** per project. A start and its outcome normally
use two slots. The oldest retained event can be an outcome without its start.
Events contain run metadata such as the pipeline, partition, revision and
timings. Parameters, outputs and logs stay out of history.

Set **Schedule name** in Pipe Studio or pass `schedule_name` in the settings
for `schedules.set` through the CLI or MCP. Use a public label of up to 96
characters. Omit it to keep the current value or send an empty string to clear
it. Scheduled starts capture the name at admission, including queued starts.
Renaming leaves earlier events unchanged. Manual runs and unnamed schedules
have a null name. Older records can omit it. Use the pipeline and partition
to identify a run because names can repeat.

Upgrade all controllers before naming schedules. For older binaries,
follow the [downgrade procedure](#downgrade-with-named-schedules).

| Environment variable | Where to set it | Default |
| --- | --- | --- |
| `PIPELARK_HISTORY_MAX_EVENTS` | Every local file writer | Keep 1,000 events |
| `PIPELARK_PG_HISTORY_MAX_EVENTS` | PostgreSQL writers that should prune rows | Keep all rows |
| `PIPELARK_HISTORY_LIMIT` | Direct CLI reads from either backend | Return up to 50 events |

Use integers from 1 to 100000. Leave a variable unset for its default.
Invalid retention settings stop `serve` and `run` before dispatch. A remote worker leaves history to its controller. An invalid read limit fails the CLI query. History write errors
go to stderr. Manual runs can continue. Scheduled runs require a confirmed
start record and hold the minute for review after an unconfirmed terminal
write. Keep the [schedule directory](teams.md#reconcile-a-delayed-start)
when trimming or restoring history.

## Read more events

Use the same project and storage settings as the writer. Both [CLI](cli.md)
commands return the newest events first in the same JSON `events` array.

```sh
PIPELARK_HISTORY_LIMIT=200 pipelark history ./sales-demo
PIPELARK_HISTORY_LIMIT=200 pipelark runs list --cwd ./sales-demo --json
```

Reading never changes retention or recovers discarded events. Direct CLI
access uses the operating system account and its database credentials.
Pipe Studio, `pipelark studio runs.history` and MCP keep their 50-event
window before [team filtering](teams.md).

## Investigate a missing result

In **Run overview**, paste the partition from the CLI or MCP, or search by
schedule name. Search covers the visible history window. **No result** means
a start has no matching outcome in that window and Studio has no matching
live run to show. It does not establish whether the destination changed.

The raw `runs.history` event keeps its original `running` state. Match the
partition against `runs.active`, check the worker and reconcile the destination
before retrying. Acknowledging a schedule hold releases the queue without
inventing an outcome for the interrupted partition.

### Find the failing line

When native Python reports where a block failed, the outcome event includes
two optional fields beside `block`.

| Field | Meaning |
| --- | --- |
| `error_line` | Line number in that block's source at the event's `revision` |
| `error_kind` | Fixed category such as `key`, `type` or `connection` |

Exception messages, class names and file paths stay out of history. Null or
missing means the cause was not captured, as in older records. A captured
line does not establish what the block already wrote. Check the destination
before retrying. An older binary removes both fields from local history the
next time it writes the file.

## Downgrade with named schedules

A controller built from `372eba1` rejects a schedule file containing
`schedule_name`. Rehearse this procedure on a private copy before changing
versions. It assumes the older controller supports the other settings.

1. Stop dispatch and prevent manual starts. Drain workers and reconcile
   outstanding writes. **Pause cancels queued starts.** To preserve them,
   stop the scheduler in a split deployment or keep the affected schedule
   on its existing review hold. Record the pending and review minutes.
2. With writers stopped, privately back up history and the entire schedule
   directory, including hidden files. Keep the original names for later.
3. Use the current version to read `schedules.get` and send the returned
   settings through `schedules.set` with only `schedule_name` changed to
   `""`. Keep the revision and leave any review hold in place. A split web
   controller can edit schedules while its scheduler is stopped. Recovery
   mode only permits pausing. Verify the field is absent on disk and the
   pending and review minutes still match before stopping the controller.
4. Start a single compatible controller with the latest schedule directory.
   Verify the destination before releasing any hold. Reapply names only
   after all controllers support them again.

**Local JSON history.** The first write by `372eba1` strips names from
earlier events as it rewrites the file. For reporting, fill missing names
from the private backup by matching project, pipeline, partition and
scheduled minute. Leave unmatched events unnamed. This lookup does not
restore labels in Studio. Replacing live history with the backup would
discard newer events.

**PostgreSQL history.** With the same project ID and pruning disabled,
the older writer appended events without changing earlier names. Verify
retention and backups before relying on those rows.

## Keep more events locally

```sh
PIPELARK_HISTORY_MAX_EVENTS=1000 pipelark serve ./sales-demo
```

Set the same maximum on every writer, including separate CLI runs. A writer
using the default trims the file to 1,000 events on its next write. Back up
history before lowering the maximum or reverting to an older binary.

Local files live under `$PIPELARK_STATE_DIR/history` or
`~/.local/state/pipelark/history`, keyed by the canonical project path.
Keep the directory private and outside Git. Each write replaces the entire
JSON file under a lock. For large histories, use PostgreSQL.

## Index an existing PostgreSQL history

New databases get these indexes from [events.sql](../deploy/events.sql).
Databases created with an earlier version need them added once. Without
them, pipeline history and the scheduler's startup check can scan the whole
project and reach the three-second statement limit. If the startup check
fails, the scheduler repeats `Scheduled starts paused. Cannot check run
history` and starts nothing.

1. Connect with `psql` as the table owner. Run each statement on its own,
   outside a transaction. `CONCURRENTLY` lets runs keep recording events
   while the index builds.

   ```sql
   CREATE INDEX CONCURRENTLY IF NOT EXISTS pipelark_pipeline_events
       ON public.pipelark_events (project, (event->>'pipeline'), id DESC);
   CREATE INDEX CONCURRENTLY IF NOT EXISTS pipelark_scheduled_events
       ON public.pipelark_events (project, ((event->>'scheduled_minute')::bigint));
   ANALYZE public.pipelark_events;
   ```

2. Run `\d public.pipelark_events`. If an interrupted build left an index
   marked `INVALID`, remove it with `DROP INDEX CONCURRENTLY` and create it
   again. `IF NOT EXISTS` skips an invalid index.

No restart is needed. The indexes use extra disk space and leave events
unchanged. Older binaries work with them.

## Opt in to PostgreSQL cleanup

With [PostgreSQL storage](agent-storage.md), the local file maximum has no
effect. Leave `PIPELARK_PG_HISTORY_MAX_EVENTS` unset on shared installations
to keep the existing insert and select grants and manage retention separately.

To enable cleanup, back up the table, verify the project key and give the
writer `DELETE` permission on `public.pipelark_events`. A table-wide grant
lets that login delete other projects' rows. Use a dedicated database or
restrict access at the database level.

Set the same `PIPELARK_PG_HISTORY_MAX_EVENTS` on each writer, for example `10000`.
After each terminal event, Pipelark keeps the newest IDs for the current
`PIPELARK_PROJECT_ID` (the canonical project path by default). The first
write can permanently remove older rows, including those from other writers
using that key.

Cleanup runs on a second connection after the insert commits, with its own
seven-second deadline. If it fails, the event stays confirmed and scheduled
runs continue. Stderr shows `Older PostgreSQL history was not pruned` and
extra rows remain until a later cleanup succeeds. Check the `DELETE` grant
first if the message repeats.

## Diagnose PostgreSQL history errors

Messages omit the `psql` output because it can name private hosts.

| Message | Check |
| --- | --- |
| `PostgreSQL connection failed or was lost` | The libpq service, password file, network and server availability. |
| `PostgreSQL rejected the history operation` | [events.sql](../deploy/events.sql), grants, locks, [missing indexes](#index-an-existing-postgresql-history), the three-second statement limit and whether the server is a read-only replica. |
| `PostgreSQL history operation timed out after 7s` | Server load and network stalls. |

After a lost connection or timeout on a write, the event may already be
stored. Look for its partition in history before releasing a held minute.
Pipelark never repeats the insert, which could duplicate the event.
