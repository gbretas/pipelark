# Self-hosted run history for agents

The [storage Compose file](../deploy/compose.agents.yaml) starts PostgreSQL
by default. Run the [CLI or MCP server](agents.md) on the same host. This
stack is independent of the [editor deployment](deployment.md) and leaves
Mage metadata and block outputs alone.

Pipelark uses local history until you set `PIPELARK_PG_SERVICE`. Set it for
both the process that runs pipelines and the agent that reads their history.
Switching backends does not copy existing events.

For intermediate block data, see [automatic block transfers](#automatic-block-transfers).
This worker setting is independent of the history backend.

## Start PostgreSQL

Use Docker Compose 2.23.1 or newer for
[inline configs](https://docs.docker.com/reference/compose-file/configs/).
Install OpenSSL and the PostgreSQL `psql` client on the host. Run the commands
from the Pipelark checkout on macOS or Linux with `pipelark` on your `PATH`.

1. Create separate administrator and application credentials **once** outside
   the checkout. This stops if the private directory already exists.

   ```sh
   (
     set -eu
     umask 077
     mkdir -p "$HOME/.config/pipelark"
     mkdir "$HOME/.config/pipelark/agents"
     cd "$HOME/.config/pipelark/agents"
     openssl rand -hex 32 > postgres_password
     openssl rand -hex 32 > pipelark_password
     printf '127.0.0.1:15432:pipelark:pipelark:' > pgpass
     cat pipelark_password >> pgpass
     chmod 0444 postgres_password pipelark_password
   )
   ```

   Keep the directory at `0700` so other host users cannot reach the files.
   Compose bind-mounts individual secret files. Mode `0444` lets the service
   users read those files inside the containers even when their UIDs differ.
   Keep the host-only [password file](https://www.postgresql.org/docs/current/libpq-pgpass.html)
   at `0600`. Never put passwords in command arguments or MCP configuration.

2. Start the dedicated Compose project.

   ```sh
   docker compose -p pipelark-agents -f deploy/compose.agents.yaml up -d --wait
   ```

   On an empty volume, PostgreSQL applies [events.sql](../deploy/events.sql)
   to the `pipelark` database and creates the `pipelark` login. It grants
   `SELECT` and `INSERT` on `public.pipelark_events` and `USAGE` on its
   ID sequence. The administrator owns the table.

## Connect Pipelark

Create `~/.config/pipelark/agents/pg_service.conf` with this
[libpq service](https://www.postgresql.org/docs/current/libpq-pgservice.html).

```ini
[pipelark_agents]
host=127.0.0.1
port=15432
dbname=pipelark
user=pipelark
```

Use the section name as `PIPELARK_PG_SERVICE`. Pipelark passes it to
`psql` through `PGSERVICE` and disables password prompts. The two file
paths below keep these settings separate from `~/.pg_service.conf` and
`~/.pgpass`.

```sh
export PGSERVICEFILE="$HOME/.config/pipelark/agents/pg_service.conf"
export PGPASSFILE="$HOME/.config/pipelark/agents/pgpass"
export PIPELARK_PG_SERVICE=pipelark_agents
export PROJECT=/absolute/path/to/my_project
pipelark status "$PROJECT"
pipelark history "$PROJECT"
```

For MCP, add `PGSERVICEFILE`, `PGPASSFILE` and `PIPELARK_PG_SERVICE` to the
server's `env` using absolute file paths and restart the client. The server
needs `psql` on its `PATH` and only the two client files. Blocks run with
the same OS permissions, so use trusted code or a separate account that
cannot read the administrator password.

A successful read reports `history_backend` as
`postgresql` and `history_available` as `true` in `status`. An empty history
returns `{"events":[]}`. A failed write logs a warning and the pipeline
continues. There is no automatic fallback to local history.

Each PostgreSQL operation has a seven-second client deadline, including
connection setup. If a server stops responding after accepting a write,
check the partition in history before retrying. The insert may have committed
before the connection stalled.

## Require a known event after a restore

A stale database can answer history queries. Before a planned cutover,
drain writers and record the partition of a recent terminal event outside
the backup. For an unplanned outage, use an independently recorded partition
from the same project. Do not choose it from the restored history.

Set `PIPELARK_PG_REQUIRED_PARTITION` to that exact ID alongside the PostgreSQL
service and project ID on each controller and direct CLI runner. Use
`pipelark status "$PROJECT"` to check `required_partition_verified`. The same
field appears in Code Mode status when configured. A start event alone
does not count. The check looks beyond the latest 50 events.

- Normal `serve` startup (including web and scheduler roles) and direct
  `run` commands stop if the check fails. Inspect with `history` or start
  native Studio with `PIPELARK_ROLE=recovery` to keep execution disabled.
- Confirm the archive coverage, pending exports, scheduler files and
  actual destination writes independently. A matching event establishes
  only that this project retains that terminal partition. It does not prove
  that later or concurrent writes survived.
- This is an opt-in startup check. It does not monitor a live database
  switch. Restart controllers after restoring. Rotate the reference before
  retention prunes it or remove it after completing the recovery review.
  Do not remove the check to bypass a missing event.

## Share and retain events

Each row stores a project key (`project text`), run metadata (`event jsonb`)
and a generated `id bigserial`. By default the key is the canonical project
path. Set the same `PIPELARK_PROJECT_ID` on each writer and reader to share
history across different paths. The key filters queries. Anyone with the
database login can read events across projects.

By default `history` returns the latest 50 **events** by descending ID. Start and
terminal events for one run share a partition. PostgreSQL keeps older rows
unless you enable [per-project cleanup](history.md). Back up the table separately.

## Automatic block transfers

To give `daily_sales` a 64 MiB budget for intermediate tables, install pandas
and PyArrow in the native worker's `PIPELARK_PYTHON` environment. Set the
following on each worker before starting `serve` or `run`.

```sh
export PIPELARK_OUTPUT_MEMORY_BYTES='{"daily_sales":67108864}'
```

Use a JSON map of pipeline IDs to nonnegative integer byte counts. Zero
requests Parquet for every eligible table. Omitted pipelines keep the
existing defaults. Explicit [output policies](languages.md#python-output-policies)
always take precedence. Leave `pipelark_output` unset on automatic producers.
The plan still shows the static default. Only the worker knows the result size.
Upgrade all workers first. Older workers ignore the budget. The isolated
`local` command clears inherited settings. SSH workers need their own
environment.

1. Each run shares one budget across live automatic outputs. The worker
   estimates a DataFrame with pandas deep memory usage, including its index.
   For records it counts the list, dictionaries and non-null values. A table
   that fits stays in memory as one shared object. Treat inputs as read-only.
2. A table that exceeds the remaining budget goes to one temporary Parquet
   file. Ten consumers reuse that file and each reads a fresh value. Use a
   private `TMPDIR` with enough space for simultaneous files.
3. After the last direct consumer the worker releases the budget or closes
   the file before storing the next output. Failure also closes open files.
   Terminal outputs are never cached.

**Supported values.** A pandas DataFrame comes back as a DataFrame. For
automatic Parquet, use unique string column names and a flat index. Object
columns and object indexes may contain text or bytes of one kind plus
`None`. Nested fields and changes to the frame shape, column types or index
type stop the run. Choose `shared` or `copy` for other Python objects.

SQL and other blocks can pass nonempty lists of dictionaries with the same
ordered string keys. Each column can contain `None` and one of text, bytes,
signed 64-bit integers, floats or booleans. These return as lists of
dictionaries, including single-row SQL results. Other values, including
empty lists and records with mixed or nested types, stay shared outside
the budget. Explicit policies, working memory during a block, retained user
references and conversion buffers also fall outside it. Allow headroom for
the largest input and for concurrent runs.

### Archive selected tables

Use the existing [S3 or R2 settings](languages.md#keep-selected-intermediate-outputs-in-s3-or-r2)
for the same pipeline. For example, with the budget above and a bucket
configured for seven-day expiration, select only `normalize`.

```sh
export PIPELARK_S3_ARTIFACTS='{"daily_sales":{"bucket":"private-example","region":"us-west-2","days":7,"max_bytes":104857600,"blocks":["normalize"]}}'
```

Selection forces Parquet even for a small table. The worker uploads the
same file once with a conditional write. Consumers read it locally.
Unlisted outputs stay local. An unsupported selected value, a size violation
or an unconfirmed upload fails the run. Bucket lifecycle rules expire the
remote object even if a later block fails. The worker never deletes it.

To roll back, remove automatic producers from the archive selection first
or give compatible Python DataFrames an explicit `parquet` policy. Remove
the pipeline from `PIPELARK_OUTPUT_MEMORY_BYTES` and restart the workers.

## Optional services

The `cache` profile adds Redis on `127.0.0.1:16379`. The `analytics` profile
adds ClickHouse HTTP on `127.0.0.1:18123` with user `pipelark`. Redis is available for your own clients. The optional
[terminal event exporter](#export-terminal-events-to-clickhouse) runs separately
from Studio.

The example creates both secrets once and enables both profiles. To skip a
service, omit the commands for its file and the corresponding `--profile` flag.

```sh
(
  set -euC
  umask 077
  cd "$HOME/.config/pipelark/agents"
  printf 'requirepass ' > redis.conf
  openssl rand -hex 32 >> redis.conf
  chmod 0444 redis.conf
  openssl rand -hex 32 > clickhouse_password
  chmod 0444 clickhouse_password
)
docker compose -p pipelark-agents -f deploy/compose.agents.yaml \
  --profile cache --profile analytics up -d
```

## Export terminal events to ClickHouse

Use this opt-in integration for run analytics on PostgreSQL 14+ history.
It captures new completed, failed and cancelled runs. It does not invoke
Mage callbacks, export block outputs, infer row counts or backfill old runs.
Keep custom business actions on the original runner until reconciled.

1. Apply [terminal-outbox.sql](../deploy/terminal-outbox.sql) after
   `events.sql` as the trusted history owner. Keep the public schema
   restricted to trusted creators. Create a separate login for the exporter
   and grant it only the following queue permissions. Replace `sales-dev`
   with the exact `PIPELARK_PROJECT_ID` of the writer. Use different project
   IDs for different environments.

   ```sql
   GRANT USAGE ON SCHEMA public TO pipelark_export;
   GRANT SELECT, DELETE ON public.pipelark_terminal_outbox TO pipelark_export;
   INSERT INTO public.pipelark_export_projects (project) VALUES ('sales-dev');
   ```

   A trigger inserts the pending event in the history transaction. A queue
   write error therefore fails the history insert. History cleanup does not
   delete pending events. Keep the queue and project selection in backups.

2. Apply [terminal-clickhouse.sql](../deploy/terminal-clickhouse.sql) in the
   default database of a dedicated ClickHouse account. Grant the exporter
   SELECT and INSERT on `pipelark_terminal_events`. Use a single destination
   with read-after-write consistency. Every enabled project in this history
   database goes to that destination. Do not mix tenants.

3. Run the [exporter](../scripts/export_terminal.py) with Python 3.11 and
   Psycopg 3 on a trusted host. Keep its environment and files separate
   from all workers. The PostgreSQL service must use a direct connection
   or session pooling for the advisory lock. The example assumes an existing
   libpq service and a private password file. Use HTTPS outside loopback.

   ```sh
   export PIPELARK_EXPORT_PG_SERVICE=pipelark_export
   export PIPELARK_CLICKHOUSE_URL=http://127.0.0.1:18123
   export PIPELARK_CLICKHOUSE_USER=pipelark_export
   export PIPELARK_CLICKHOUSE_PASSWORD_FILE=/run/secrets/export_password
   python3 scripts/export_terminal.py --limit 100
   ```

4. Schedule that command with one supervisor. Alert on nonzero exits and
   on growth in the number or age of pending events. There is no automatic
   expiry. Monitor available disk space on both databases.

   ```sql
   SELECT count(*), min(queued_at) FROM public.pipelark_terminal_outbox;
   ```

The exporter checks the full payload for the project, pipeline and partition
before sending it and again before removing the pending item. A restart
can confirm a previous insert even after ClickHouse's deduplication window
expires. A conflicting payload stops the batch. Inspect the indicated queue
row and the destination before retrying. Do not discard pending items to
clear an alert. This is at-least-once delivery. Concurrent writers outside
the advisory lock, replication lag and independent restores need separate
reconciliation. Read the logical result with `FINAL`.

```sql
SELECT event_id, JSONExtractString(payload, 'project') AS project,
       JSONExtractString(payload, 'event', 'pipeline') AS pipeline,
       JSONExtractString(payload, 'event', 'state') AS state
FROM pipelark_terminal_events FINAL LIMIT 20;
```

For rollback, pause writers, remove the project from
`public.pipelark_export_projects`, drain its pending rows and stop the
exporter when no projects remain. Preserve both tables for reconciliation.
The trigger can remain installed with an empty project list. A worker
sample marked `before` is partial. Confirm actual writes at the destination
even if the last event indicates failure or cancellation.

## Stop and resume

```sh
docker compose -p pipelark-agents -f deploy/compose.agents.yaml --profile '*' stop
```

Each service has its own named volume. Reuse the project name and selected
profiles with `up -d` to resume. PostgreSQL runs its initialization scripts
only on the first start with an empty data directory. To rotate a password,
change it in PostgreSQL and update the matching files, including `pgpass`
for the application login. Replacing a file alone leaves the stored role
password unchanged.
