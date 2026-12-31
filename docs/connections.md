# Native SQL connections

Give each SQL block a connection alias. The operator selects the database
through the worker environment. The same pipeline can use different databases
in development and production without changing its SQL or metadata.

## Configure a connection

Set `PIPELARK_CONNECTIONS` to a JSON object before starting `pipelark run`,
`pipelark serve` or the MCP server. Each alias requires a `driver` and an `env`
variable name pointing to its connection settings. PostgreSQL and MySQL also
accept an optional boolean [`reuse`](#reuse-a-session-within-one-run) and can
[share a proxy across worker processes](#pool-connections-across-worker-processes).
SQLite aliases accept [`require_existing`](#protect-an-existing-sqlite-file).
Only the aliases used by the pipeline need to be configured.

```sh
export PIPELARK_CONNECTIONS='{
  "sales": {"driver": "sqlite", "env": "SALES_DB"},
  "warehouse": {"driver": "postgresql", "env": "WAREHOUSE_DSN"},
  "orders": {"driver": "mysql", "env": "ORDERS_OPTIONS"},
  "analytics": {"driver": "sqlalchemy", "env": "ANALYTICS_URL"}
}'
export SALES_DB=/absolute/path/to/sales.sqlite
```

Install the packages for your selected drivers in the interpreter selected
by `PIPELARK_PYTHON`. SQLite works with Python's standard library.

| Driver | Python dependency | Value of the referenced variable |
| --- | --- | --- |
| `sqlite` | [sqlite3](https://docs.python.org/3.11/library/sqlite3.html) | Absolute file path or `:memory:`. A missing file can be created. Each in-memory database lasts one block. |
| `postgresql` | [Psycopg 3](https://www.psycopg.org/psycopg3/docs/basic/usage.html) (`psycopg[binary]`) | PostgreSQL connection URI or libpq connection string. |
| `mysql` | [PyMySQL](https://pymysql.readthedocs.io/en/latest/modules/connections.html) | JSON object with nonblank strings for `host`, `user`, `password` and `database`. Optional fields include an integer `port` from 1 to 65535, `ssl_ca` and [timeouts](#private-dns-tls-and-timeouts). |
| `bigquery` | [Google Cloud BigQuery](https://docs.cloud.google.com/python/docs/reference/bigquery/latest) (`google-cloud-bigquery>=3.14`) | [JSON options](#bigquery) with a billing project and a per-query byte limit. The worker supplies the identity. |
| `sqlalchemy` | [SQLAlchemy](https://docs.sqlalchemy.org/en/20/core/engines.html) plus a synchronous dialect and driver | SQLAlchemy URL for the installed dialect. Use this adapter for other databases. |

Inject the referenced values through the deployment environment or use
[secret references](secrets.md) in `PIPELARK_SECRET_FILES`. For example,
`{"WAREHOUSE_DSN":"/run/secrets/warehouse_dsn"}` reads the entire DSN from a file.
Keep credentials out of Git, block files, run variables and the alias map.
Use `serve PROJECT` for a configured workspace. The isolated `local` command
clears inherited connection settings. Run history has [separate storage](agent-storage.md).

## Protect an existing SQLite file

For a database on a separate volume, provision the database first and set
`require_existing` on its alias in each worker environment.

```json
{"sales": {"driver": "sqlite", "env": "SALES_DB", "require_existing": true}}
```

Keep `SALES_DB` as an absolute path. The adapter opens it in SQLite
read/write mode without permission to create the database. If the volume
is missing, the block fails instead of leaving a new file at the mount
point. Check the mount and the last committed output before retrying.
This option rejects `:memory:`. Omit it or set it to false to retain
automatic creation. An existing file at the wrong mount can still open.
Verify volume identity and schema separately.

**Settings → Connections** and the authorized `connections.list` operation
show the controller's alias policy. They do not inspect the worker's disk.

## SQLite commit durability

Native SQL blocks using a file-backed `sqlite` alias set
[`synchronous=EXTRA`](https://www.sqlite.org/pragma.html#pragma_synchronous)
on each connection. With a DELETE journal, SQLite also syncs the directory
after removing the journal. This can increase write latency. The adapter
leaves the journal mode unchanged. In WAL mode EXTRA behaves like FULL.

Python blocks opening their own connections and SQLAlchemy users control
their own settings. After an interruption, [check the destination](reconciliation.md#before-replaying-a-write)
before releasing a scheduled minute. A durable commit can still lack a
corresponding completion event.

## Check connectivity from Studio

In a single-operator deployment, open **Settings → Connections**. The list
shows aliases, drivers and session reuse. SQL pipeline creation suggests
these aliases. Use **Check connection** to open a fresh PostgreSQL or MySQL
session, run the fixed query `SELECT 1 AS probe`, commit and disconnect.
It can create database audit entries. The elapsed time includes connection
setup and query execution. Python startup and resolving secret references
are outside the measurement. Each check has a 15-second overall deadline.

```sh
pipelark studio connections.list
printf '%s\n' '{"alias":"warehouse"}' | pipelark studio connections.check --input
```

With [operator actions](agents.md#studio-actions) enabled, call MCP
`execute` with `{"action":"connections.check","alias":"warehouse"}`.
Credentials, SQL text, hostnames and driver errors are excluded from the
response. The server resolves the selected secret reference on each check.
Keep driver packages in the configured Python environment. The check
runs Python in isolated mode and ignores `PYTHONPATH`.

A failed check names the step that stopped it, using fixed text.

| The check says | Where to look |
| --- | --- |
| Could not read the secret | The file path and permissions seen by the controller, or the vault or AWS reference. A private subnet needs a route to AWS Secrets Manager. |
| Settings are missing or invalid | The variable named by `env`, its format and `PIPELARK_SQL_PROXIES`. |
| The hostname did not resolve | The name, the private zone association and any [forwarding rule](networking.md). |
| No answer in time or no route | Routes in both directions, security groups, network ACLs and firewalls that drop packets. An unreachable DNS resolver or proxy upstream can also stall here. |
| The address refused the connection | The port and the server's listen address. The host answered, so DNS and routing work. |
| TLS failed | The CA file, the certificate's hostname and the server's TLS support. |
| The server refused the session | The user, password, database, `pg_hba.conf` or MySQL host rules, and the connection limit. |
| The test query failed | The server or the proxy's link to its upstream. |

A step still waiting after 12 seconds is reported before the overall deadline.
Failures the check cannot classify keep the general message.

**Scope matters.** This checks the Studio controller. An executor on
another host can have different [DNS and routing](networking.md), secrets
and dependencies. Verify remote access separately before scheduling work.

## Reuse a session within one run

By default each SQL block opens a fresh connection. For many short queries
against one PostgreSQL or MySQL database, set `reuse` to `true` on that alias
to avoid repeated connection setup and authentication.

```sh
export PIPELARK_CONNECTIONS='{
  "warehouse": {"driver": "postgresql", "env": "WAREHOUSE_DSN", "reuse": true},
  "orders": {"driver": "mysql", "env": "ORDERS_OPTIONS", "reuse": true}
}'
```

The native worker connects on first use and by default closes the session at
the end of the run, including when a later block fails. Each alias has its own session,
even if two aliases point to the same database. Concurrent runs use separate
workers. Allow one open connection per reused alias per active run.

Each block gets a new cursor and commits independently. Session settings such
as the current role or time zone can persist across blocks. Leave `reuse` off
when each block needs a clean session or long gaps can exceed an idle timeout.
If a query or commit fails, the worker attempts a rollback, discards the
connection and stops. It never replays the SQL. If the connection drops
during a commit, check the database before retrying the run.

## Pool connections across worker processes

CLI, Studio and SSH runs each start a fresh Python worker. Run a persistent
[PgBouncer](https://www.pgbouncer.org/config.html) or
[ProxySQL](https://proxysql.com/documentation/multiplexing/) service near
the workers to reuse database connections after those processes exit.
Each worker still authenticates to the proxy. No Python process or block
data needs to survive a run.

Rebuild the binary or image on each worker and controller before enabling
the map. Older binaries ignore it and could still connect directly. Keep
`PIPELARK_CONNECTIONS` and the [secret references](secrets.md) above.
After deploying the proxies, set this JSON map on the worker host. For
Studio checks, configure the controller separately with reachable endpoints.

```sh
export PIPELARK_SQL_PROXIES='{
  "warehouse": {"host": "127.0.0.1", "port": 6432},
  "orders": {"host": "127.0.0.1", "port": 6033}
}'
```

- Each key must name a configured PostgreSQL or MySQL alias. Use one TCP
  hostname or IP address and an integer port from 1 to 65535. The worker
  validates the map during SQL preparation. Unlisted aliases connect as
  before. A failed proxy connection never falls back to the database.
- The proxy replaces only the host and port. Supply the usual DSN or MySQL
  JSON, including the required MySQL host. The proxy receives the client's
  login and database selection. Only trusted operators should set this map.
  Configure TLS for the proxy name and protect its separate upstream link.
- Use Psycopg 3.1 or later for a PostgreSQL proxy. The worker disables
  automatic statement preparation and rejects `hostaddr`, `service`,
  `PGHOSTADDR` and `PGSERVICE` to prevent alternate routing. Check PgBouncer
  support before adding startup parameters such as `options` to the DSN.
- `reuse: true` shares a **client** connection within one run. Proxied
  aliases skip the Python idle pool even when `PIPELARK_SQL_POOL_SIZE` is set.
  Each block still commits separately. Avoid session-dependent SQL with
  multiplexing. Temporary tables, locks and session variables can pin a
  backend or prevent reuse. Disable query replay on the proxy.

### Deploy the proxies on a worker host

The [standalone Compose file](../deploy/sql-pool/compose.yaml) publishes
only loopback ports for workers running on the host. Use a trusted host
and Docker network. The examples assume a local client link without TLS.
For remote clients, configure authenticated TLS on both links and use
private addresses reachable from each executor. Inside a worker container,
`127.0.0.1` refers to that container. Pass `PIPELARK_SQL_PROXIES` explicitly
in a private Compose override and use a shared private network.

1. Choose an absolute private directory outside both checkouts for
   `PIPELARK_SQL_POOL_DIR`. Prepare only the services you need. Restrict
   each file to its service account and ensure the container can read it.
2. For PostgreSQL, copy [pgbouncer.ini.example](../deploy/sql-pool/pgbouncer.ini.example)
   to `pgbouncer/pgbouncer.ini` under that directory. Set the database name
   and upstream host. Put the upstream CA in `pgbouncer/ca.pem` and provision
   `pgbouncer/userlist.txt` with the role and its exact PostgreSQL
   [SCRAM verifier](https://www.pgbouncer.org/config.html#authentication-file-format).
   Session mode returns the backend on disconnect and runs `DISCARD ALL`
   before reuse. The example allows eight backends per database.
3. For MySQL, copy [proxysql.cnf.example](../deploy/sql-pool/proxysql.cnf.example)
   to `proxysql.cnf` under the same directory. Set the upstream address and
   schema. Replace all angle-bracket fields privately with the application
   login and separate admin and stats credentials. The example uses one
   backend with eight connections, disables query retries and requests
   [upstream TLS](https://proxysql.com/documentation/ssl-support/).
   Require TLS on MySQL and configure certificate verification for your
   deployment. The admin port stays inside the container.
4. From the source root, start the selected services, omitting either name
   to run just one. Apply the alias map above to the workers that use them.

   ```sh
   export PIPELARK_SQL_POOL_DIR=/etc/pipelark/sql-pool
   docker compose -f deploy/sql-pool/compose.yaml up -d pgbouncer proxysql
   ```

Drain active runs before rotating credentials. Update both the worker
secrets and private proxy files, then recreate the affected proxy container
to refresh bind mounts and discard old sessions. ProxySQL keeps its runtime
database on tmpfs. Make lasting changes in the private configuration file.
To restore direct access, remove the alias from `PIPELARK_SQL_PROXIES`,
restore the database's own TLS settings and restart affected launchers.

## Pool connections across runs in a persistent Python host

The in-process pool only helps a host that keeps the same Python process
and SQL module loaded for multiple runs in one trusted workspace. Use the
[external proxies](#pool-connections-across-worker-processes) for CLI,
Studio and SSH workers.

Keep `"reuse": true` on the selected PostgreSQL or MySQL aliases and set
the process-wide idle limit before starting that host.

```sh
export PIPELARK_SQL_POOL_SIZE=4
```

The default is `0` (disabled). Values from `1` to `64` cap **idle** connections
across all aliases. Budget separately for one connection per active run per
reused alias. Concurrent runs never borrow the same connection at once.
The pool keeps at most one idle session per working directory, project ID
(`PIPELARK_PROJECT_ID`) and alias. It evicts the oldest returns first.
After 60 seconds idle or 15 minutes from opening, a session is ineligible
for reuse. Cleanup runs on pool activity. No timer interrupts active blocks
or closes sockets while the host is inactive.

Run the host from the workspace root. Resolve secrets and prepare blocks
again inside a new `sql_sessions()` context for each run. Let errors propagate
out of the context so a failed run closes its connections. For example,
the host can prepare a single SQL block per run like this.

```python
from sql_blocks import prepare_sql, sql_sessions

def run_block(path, block, inputs, variables):
    with sql_sessions() as sessions:
        execute = prepare_sql(path, block, sessions)
        return execute(inputs, variables)
```

On successful return, PostgreSQL runs
[`DISCARD ALL`](https://www.postgresql.org/docs/current/sql-discard.html)
outside a transaction. The pool disables Psycopg's
[automatic preparation](https://www.psycopg.org/psycopg3/docs/advanced/prepare.html).
MySQL uses [`COM_RESET_CONNECTION`](https://dev.mysql.com/doc/dev/mysql-server/latest/page_protocol_com_reset_connection.html)
and restores the character set, default roles, database and transaction mode.
Use MySQL 8 with PyMySQL. If the server or driver lacks the required reset
operations, the worker closes that connection. A failed reset never replays
a committed block.

Before the first block for an alias, the pool checks a matching idle
connection with `SELECT 1` or a MySQL ping with reconnect disabled. A failed
check opens a fresh connection before user SQL starts. Once the worker sends
the block statement, it never retries the statement or commit.

## Rotating a mounted database password

With native SQL blocks, each new worker reads the file mapped by
`PIPELARK_SECRET_FILES`. Keep the alias and path stable. Replace the file
atomically and verify a new connection from the executor. Changing the
password while a run is active can leave its existing session able to write.

In a persistent host, refresh the resolved environment between runs. The
startup secret loader reads mounted files only once. The pool compares the
driver, resolved connection value, alias map and, for PostgreSQL, `PG*`
environment settings before reuse. A mismatch discards the old connection.
Changes inside a CA file, service file or password file at an unchanged
path can go undetected. Drain active runs and call
`sql_blocks.close_sql_pool()` or restart the host after such changes.

For immediate revocation, pause new starts, isolate the previous writer
and verify that its database sessions and outstanding jobs have stopped.
Check committed output before resuming. With `reuse` enabled, a terminated
session can fail the next block after an earlier block committed.
[Review the schedule hold](teams.md#queue-limits-and-recovery) before
retrying any missing work.

## Private DNS, TLS and timeouts

Use a private database hostname that resolves from the worker and matches the
server certificate. Check routing, firewall rules and access to the CA file
from the actual executor, including remote workers and containers.

**PostgreSQL.** Include [libpq options](https://www.postgresql.org/docs/current/libpq-connect.html)
in the DSN. For example, these settings verify the certificate and hostname,
allow five seconds to connect per address and set [server time limits](https://www.postgresql.org/docs/current/runtime-config-client.html)
of 30 seconds per statement and three seconds per lock acquisition.

```text
host=warehouse.internal dbname=sales user=reader sslmode=verify-full sslrootcert=/run/secrets/db-ca.pem connect_timeout=5 options='-c statement_timeout=30s -c lock_timeout=3s'
```

**MySQL.** Add the following fields to the JSON object in `ORDERS_OPTIONS`.
`ssl_ca` accepts a nonblank CA certificate path and enables certificate and
hostname verification. [Require encrypted connections](https://dev.mysql.com/doc/refman/8.4/en/using-encrypted-connections.html)
on the server as well.

```json
{
  "ssl_ca": "/run/secrets/db-ca.pem",
  "connect_timeout": 5,
  "read_timeout": 30,
  "write_timeout": 10
}
```

The three optional timeouts apply to socket operations. Use positive numbers
in seconds up to 31,536,000. A read timeout can leave a query running on the
server. For either driver, leave room in `PIPELARK_BLOCK_LIMIT` for DNS,
connection setup, results and cleanup.

## Diagnose a failed block

SQLite, PostgreSQL and MySQL failures name the driver's error type and how
far the block got. PostgreSQL and MySQL add the error code when the driver
supplies one. Driver messages, SQL, values and hostnames stay out of the output.

```text
postgresql block failed (QueryCanceled). SQLSTATE 57014. Failed before the worker requested a commit. Check SQL, parameters and time limits.
```

| Output | What it means for a retry |
| --- | --- |
| `this block sent no SQL` | The session never opened. This block changed nothing. Earlier blocks may have committed. |
| `Failed before the worker requested a commit` | A transactional write should roll back. DDL, nontransactional MySQL tables and SQL that commits by itself can still leave changes. |
| `The commit outcome is unknown` | The write may have committed. Check the database first. |

Common codes in long jobs:

| PostgreSQL | MySQL | Next step |
| --- | --- | --- |
| `57014` | `3024` | The statement was canceled or hit a server time limit. Reduce the work per block or raise that limit. |
| `55P03` | `1205` | A lock wait expired. Find the blocking transaction. |
| `40P01` | `1213` | The database chose this transaction as a deadlock victim. |
| `57P01`, `57P05` | `2006`, `2013`, `4031` | The session ended. With `reuse`, a long gap between blocks can exceed the server's idle timeout, so turn `reuse` off for that alias. `2013` can also mean that `read_timeout` expired while the statement keeps running on the server. |

The worker never retries SQL, whatever the code. A PostgreSQL connection
dropped by the network can have no SQLSTATE.

## Bind values

In `pipelines/<pipeline>/metadata.yaml`, set the [block language](languages.md)
to `sql` and set `connection` in its configuration. Exporters can also opt into [transactional idempotency](idempotency.md).

```yaml
type: python
variables:
  region: south
blocks:
  - uuid: regional_orders
    type: data_loader
    language: sql
    configuration:
      connection: sales
    upstream_blocks: []
```

Put one UTF-8 statement in `data_loaders/regional_orders.sql`. SQLite and
[SQLAlchemy](https://docs.sqlalchemy.org/en/20/core/sqlelement.html#sqlalchemy.sql.expression.text)
use `:name` placeholders.

```sql
SELECT id, amount FROM orders WHERE region = :region
```

[PostgreSQL](https://www.psycopg.org/psycopg3/docs/basic/params.html) and
[MySQL](https://pymysql.readthedocs.io/en/latest/modules/cursors.html#pymysql.cursors.Cursor.execute)
use `%(name)s`. Write `%%` for a literal percent sign with these drivers.

```sql
SELECT id, amount FROM orders WHERE region = %(region)s
```

Use unquoted placeholders for values. Keep identifiers and SQL syntax in
the file. Pipelark passes parameters separately to the driver and does no
template expansion.

- Scalar run variables bind by name. BigQuery requires a [type declaration](#bigquery)
  for each parameter. Objects and arrays in run variables are skipped.
  Floating-point parameters must be finite. Convert NaN or infinity to `None`
  in Python if the intended SQL value is `NULL`.
- Upstream outputs bind as `input_0`, `input_1` and so on in `upstream_blocks`
  order. These names take precedence over matching run variables. Lists,
  tuples and dictionaries become compact JSON text and must be JSON-serializable.
  Unicode text is preserved directly. Parse the JSON instead of relying on
  whitespace or character escapes.
- Queries return a list of dictionaries, including `[]` for zero rows.
  Give each result column a unique name. Statements without a result set
  return `{"rowcount": n}` using the driver's count, which can be `-1` when unknown.

## BigQuery

Install `google-cloud-bigquery>=3.14` only on workers that use this driver.
The native worker uses the official Python client without Mage or SQLAlchemy.
Give the worker a least-privilege service account or federated identity through
[Application Default Credentials](https://docs.cloud.google.com/docs/authentication/application-default-credentials).
For reads, allow it to create jobs in the billing project and read the required
tables. Keep keys, tokens and credential paths out of the connection options.

To use the `sales` alias above with BigQuery, set these variables on the worker.

```sh
export PIPELARK_CONNECTIONS='{"sales":{"driver":"bigquery","env":"SALES_BQ"}}'
export SALES_BQ='{
  "project": "example-billing",
  "location": "US",
  "maximum_bytes_billed": 1073741824,
  "timeout_seconds": 60,
  "parameter_types": {"region": "STRING"}
}'
```

Use GoogleSQL with [named parameters](https://docs.cloud.google.com/bigquery/docs/parameterized-queries)
in `data_loaders/regional_orders.sql`.

```sql
SELECT id, amount FROM `example-data.sales.orders` WHERE region = @region
```

- `project` and `maximum_bytes_billed` are required. The example sets a 1 GiB
  [on-demand billing limit](https://docs.cloud.google.com/bigquery/docs/best-practices-costs#restrict_the_number_of_bytes_billed_per_query)
  per job. Choose a positive integer in bytes. A SQL `LIMIT` controls returned
  rows and can still incur a full scan.
- If specified, `location` must match the data location. The worker rejects
  option names outside the example.
- `timeout_seconds` is a positive integer, defaulting to 60. It sets the
  submission timeout, result wait and server-side job timeout. The worker
  requests cancellation on a wait timeout. Cancellation is best effort.
  Leave time in the outer block limit for authentication, downloads and cleanup.
  A stopped worker can leave a running job. Check its state before retrying.
- `parameter_types` lists exactly which values the alias sends. Omit it for
  queries without parameters. Each declared name must be an ASCII identifier
  and have a matching run variable or upstream input, such as `input_0`.
  Use separate aliases for different parameter sets. A supplied `null` retains
  its declared type.

Use `BOOL` for booleans, `INT64` for integers, `FLOAT64` for floats and `BYTES`
for Python bytes. Use strings for `STRING`, `DATE`, `TIME`, `DATETIME`,
`TIMESTAMP` and `NUMERIC`. BigQuery validates their format. Upstream JSON text
binds as `STRING`. DML returns the affected row count, including zero. A statement
without a result set or a reported count returns `{"rowcount": -1}`.

## Operational limits

The native worker reuses the parsed alias map while `PIPELARK_CONNECTIONS`
is unchanged. It resolves each referenced variable, checks MySQL and BigQuery
option types and imports drivers before the first block runs. Empty SQL files and
files containing a NUL byte stop the run at this stage. The worker opens
connections only during execution. A plan does not verify credentials,
connectivity or SQL syntax.

- The worker loads the entire result into memory. Limit large queries.
  Convert driver-specific values such as decimals, timestamps or binary
  data before passing them to a block that requires JSON.
- Use one statement and one result set per block. Scripts, bulk execution
  and temporary tables shared between blocks are unsupported. The driver
  controls which statements it accepts.
- Successful blocks commit independently. Errors trigger rollback where
  supported. The SQLite, PostgreSQL and MySQL adapters preserve the original
  error type even if rollback or closing the cursor or connection also fails.
  Some DDL commits implicitly.
  Cancellation and downstream failures cannot undo completed writes.
  Check the database before retrying.
- Use trusted projects and least-privilege accounts. Aliases do not isolate
  secrets from other code in the worker. Pipelark suppresses driver error
  details. Review logging in drivers, on the database server and in downstream
  blocks before processing sensitive data.

## Reproduce the offline stress rounds

Run `python3 -B -S tests/stress_sql.py` from the source checkout with Python 3.11.
The script uses a temporary SQLite directory and Python doubles for PyMySQL
and Psycopg. It checks alias resolution, JSON transfer, transaction recovery,
MySQL option validation and driver cleanup. It prints timings and exits
with a nonzero status on failure. No server or credentials are required.

For Python and SQL together, run `python3 -B -S tests/stress_data.py`.
[Mixed-block rounds 34–41](languages.md#data-and-execution) include Unicode
JSON, binary parameters, signed integer limits and failures during cleanup.
