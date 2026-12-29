# Self-hosted run history for agents

The [storage Compose file](../deploy/compose.agents.yaml) starts PostgreSQL
by default. Run the [CLI or MCP server](agents.md) on the same host. This
stack is independent of the [editor deployment](deployment.md) and leaves
Mage metadata and block outputs alone.

Pipelark uses local history until you set `PIPELARK_PG_SERVICE`. Set it for
both the process that runs pipelines and the agent that reads their history.
Switching backends does not copy existing events.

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

## Share and retain events

Each row stores a project key (`project text`), run metadata (`event jsonb`)
and a generated `id bigserial`. By default the key is the canonical project
path. Set the same `PIPELARK_PROJECT_ID` on each writer and reader to share
history across different paths. The key filters queries. Anyone with the
database login can read events across projects.

By default `history` returns the latest 50 **events** by descending ID. Start and
terminal events for one run share a partition. PostgreSQL keeps older rows
unless you enable [per-project cleanup](history.md). Back up the table separately.

## Optional services

The `cache` profile adds Redis on `127.0.0.1:16379`. The `analytics` profile
adds ClickHouse HTTP on `127.0.0.1:18123` with user `pipelark`. Pipelark
currently uses neither service. Any cache client, analytics schema or event
export must be supplied separately.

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
