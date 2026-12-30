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

Upgrade all controllers before naming schedules. Older controllers reject
unknown settings. Before rolling back, clear the names with the current
version, read the settings back and confirm `schedule_name` is absent.
Preserve the latest queue and its hidden minute records. Restoring an older
queue to remove names risks replaying deliveries.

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

## Opt in to PostgreSQL cleanup

With [PostgreSQL storage](agent-storage.md), the local file maximum has no
effect. Leave `PIPELARK_PG_HISTORY_MAX_EVENTS` unset on shared installations
to keep the existing insert and select grants and manage retention separately.

To enable cleanup, back up the table, verify the project key and give the
writer `DELETE` permission on `public.pipelark_events`. A table-wide grant
lets that login delete other projects' rows. Use a dedicated database or
restrict access at the database level.

Set the same `PIPELARK_PG_HISTORY_MAX_EVENTS` on each writer, for example `10000`.
After each insert, Pipelark keeps the newest IDs for the current
`PIPELARK_PROJECT_ID` (the canonical project path by default). The first
write can permanently remove older rows, including those from other writers
using that key. The insert commits before cleanup, so a timeout or a permission
error can leave extra rows until a later write succeeds.
