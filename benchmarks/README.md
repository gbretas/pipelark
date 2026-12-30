# CLI benchmark

This measures the time a developer waits for a new CLI process to finish a
small local pipeline. It includes interpreter startup, imports, planning,
execution, each engine's own bookkeeping and shutdown. Most of the observed
gap was already present by the first block.

## Reproduce

Use a separate virtual environment with Python 3.11 and the repository's
pinned Mage dependencies. Run from the repository root on macOS or Linux.

```sh
cargo build --release --locked
envdir=$(mktemp -d)
uv venv --python 3.11 "$envdir/env"
uv pip install --python "$envdir/env/bin/python" -r requirements.txt
"$envdir/env/bin/python" -B benchmarks/cli.py
```

The recorded macOS run used the following final command to block network
access for both CLIs and their children.

```sh
sandbox-exec -p '(version 1)(allow default)(deny network*)' "$envdir/env/bin/python" -B benchmarks/cli.py
```

## Method

- Apple M4 Pro, macOS 27.0.1 arm64, CPython 3.11.18, Mage AI 0.9.78,
  Pipelark native release build at `0b8faf8`. Both CLIs use the same Python environment.
  This revision syncs local history to disk before returning.
- Each trial creates a fresh project before the timer starts. Both receive
  the same four Python blocks and metadata, including single-process execution
  and in-memory caching flags. The commands are `pipelark run PROJECT orders`
  and `mage run PROJECT orders`.
- The loader produces a dictionary containing a list of sequential integers.
  Two branches sum the integers and count even values. A fourth block writes
  both results to local JSON. Any incorrect output or nonzero exit aborts the run.
- The parent starts a monotonic clock before spawning each process. The loader
  records a timestamp at entry. Total time ends when the CLI exits, before
  result validation. Each size uses one discarded warm-up per engine followed
  by six timed runs per engine, alternating which CLI runs first.
- [Raw timings](cli-results.txt) list input size, trial number, engine,
  first-block milliseconds and total milliseconds. Trial zero is the warm-up.
  Median rows add a final column for elapsed time from loader entry to
  process exit, computed per trial before taking the median. This interval
  includes execution, bookkeeping and shutdown. It cannot isolate Python
  computation time. The five-million-row workload generates only integers
  and writes two aggregates, with no remote transfers.

These numbers describe short CLI jobs with warm filesystem caches. Long-running
workers, database queries, remote services, scheduler latency and production
throughput need their own measurements. The two engines provide different
runtime features. A successful benchmark does not establish migration parity.

## Migration parity

Using the same Python environment as the timing run, run the following
command on macOS. It disables network access for both CLIs and their children.

```sh
sandbox-exec -p '(version 1)(allow default)(deny network*)' "$envdir/env/bin/python" -B benchmarks/parity.py
```

The script also checks a deliberate policy difference separately from
the 13 cases. A synthetic transformer returns a total of three and has
an `@test` that rejects totals of three or more. The Mage AI 0.9.78 CLI
without flags wrote the result to the disposable output. With `--test`,
Mage and native Pipelark Beta 10 both reported the specific assertion
and left the output absent. This describes CLI behavior only. A check
cannot reverse a write already made by the block it validates.

[The comparison](parity.py) ran 13 synthetic cases against the native
engine at `0b8faf8` and Mage AI 0.9.78. Each engine ran the same four-block
graph in a separate disposable project with its own output file. Both
matched the expected results in all 13 cases. The expanded comparison
also replays all seven pandas cases on Pipelark with both `copy` and
`parquet` on the loader and first transformer. It checks each against
the same independent expectations.

- The pandas cases cover an empty partition, one order, a refund with a
  missing region, a duplicate delivery, a late correction and out-of-order
  versions. The transform keeps the latest revision per order. The comparison
  checks column order, dtypes, rows including IDs, input count, null count
  and total cents. A seventh case requires a missing amount to stop the
  pipeline with the expected error before the exporter creates a file.
- The other six cases check the positional arguments delivered to both
  branches for lists, tuples, singleton lists, empty lists, None and lists
  of records. Results are compared after JSON serialization.

Two additional SQLite cases interrupt the exporter before or after commit,
then run the same batch again. Both engines report a failure in both cases.
Before commit the table stays empty. After commit it already contains the
report. Retrying leaves one row because the exporter uses a stable batch key
and ignores conflicts. That policy would also ignore a corrected value for
the same batch. Choose an explicit correction policy before migration.

These CLI replays do not establish equivalence for persisted Mage variables,
production datasets, other database transactions or external services.

## CSV to SQLite

[orders.py](orders.py) used a local macOS ARM64 release build
(`8dbfe6a`, identical source tree to `db46863`) and Mage AI 0.9.78 on the same M4 Pro and Python 3.11.18
environment as above, with pandas 2.3.3 and SQLite 3.53.1. From the
repository root, pass the absolute path to the installed binary.

```sh
sandbox-exec -p '(version 1)(allow default)(deny network*)' "$envdir/env/bin/python" -B benchmarks/orders.py "$HOME/.local/bin/pipelark"
```

Both engines read the same synthetic CSV of orders with refunds and
nullable regions. Two pandas branches sum integer cents, count orders and
count missing regions. The exporter joins them and commits a fresh SQLite
table of 10,000 customers. An independent Python accumulator checks every
customer ID, total and both counts after the process exits. Generation and
verification are outside the timer. The file cache is warm.

[Raw times](orders-results.txt) are milliseconds. Trial 0 is discarded.
The next six pairs alternate order. Each column has its own median.
Startup runs through entry into the loader. Import measures the explicit
`import pandas` inside the loader. Mage has already imported it by then.
Read-to-commit covers CSV ingestion, both branches, intermediate handling,
the join and database commit and close. Shutdown includes the end marker
and remaining bookkeeping. The full wall clock includes all phases.
Clock markers add a small amount of file I/O.

## PostgreSQL to MySQL

[transfer.py](transfer.py) runs fresh CLI processes against one PostgreSQL
source and a separate MySQL destination per engine. Build the comparison
image from the repository root. Keep the database images available locally.
Only the benchmark image needs Mage and both drivers.

```sh
docker build --target compatibility -t pipelark:compare .
docker build -f benchmarks/transfer.Dockerfile -t pipelark:transfer benchmarks
docker pull postgres:16-alpine
docker pull mysql:8.0
python3 benchmarks/transfer.py pipelark:transfer
```

The [recorded run](transfer-results.txt) used the source at
[Beta 10](https://github.com/gbretas/pipelark/commit/17d85974a0c724d01f3971776bf97f35db39c265)
on Linux ARM64 Docker on an Apple M4 Pro. Both engines ran the same four
Python blocks under CPython 3.11.18 with pandas 2.3.3, psycopg 3.3.3
and PyMySQL 1.1.2. Mage AI 0.9.78 had single-process execution and
in-memory caching enabled. Pipelark used its native worker.

1. Load 50,000 revision-two orders with refunds, Unicode and nullable regions.
2. Send 20,000 changes. One branch keeps the highest revision per key and
   another counts inputs. Of 10,000 stale versions, 5,000 overlap corrections
   in the batch and 5,000 must be rejected by the destination update rule.
   The remaining 5,000 records are new orders. The destination now has 55,000 keys.
3. Resend the same changes and then an empty partition. Each transaction
   appends an audit record. Both leave the business rows unchanged.

After every process exits, the harness reads every destination row in key
order and compares IDs, revisions, integer cents and nullable regions with
an independent expected sequence. It also checks every audit count.
The sample transform and conditional MySQL upsert implement deduplication.
Replaying an arbitrary exporter can still repeat side effects.

Trial zero warms each engine. Six measured cycles alternate which engine
goes first. Each cycle starts with empty destination tables. Each phase
has a fresh project and CLI. Total wall time includes startup through
process exit. The inner interval starts after imports in the loader,
before connecting to PostgreSQL, and ends after MySQL commit and close.
It includes both connections, pandas, driver work in the exporter and
intermediate data handling. Each column has its own median.

| Phase | Pipelark read to close | Mage read to close | Pipelark total | Mage total |
| --- | ---: | ---: | ---: | ---: |
| Initial load | 258.03 ms | 266.97 ms | 705.63 ms | 1,642.07 ms |
| Changes | 104.56 ms | 112.74 ms | 555.99 ms | 1,489.20 ms |
| Replay | 92.19 ms | 97.68 ms | 538.81 ms | 1,460.19 ms |
| Empty partition | 30.81 ms | 27.98 ms | 488.01 ms | 1,411.70 ms |

The Beta 10 run used the Studio image's Rust executable in the existing
benchmark dependency image. The [previous measurements](https://github.com/gbretas/pipelark/blob/v0.1.0-beta.10/benchmarks/transfer-results.txt)
came from a separate session. Host load was not controlled between sessions.

The databases use tmpfs on one internal Docker network without published
ports. Setup, table resets and independent verification are outside the
timers. These numbers exclude durable disk latency, WAN traffic and
long-running services. Both pipelines open their own driver connections.
This comparison does not measure Pipelark's optional SQL session reuse.

## Database session reuse

[sessions.py](sessions.py) compares two Pipelark configurations on the
same Linux ARM64 Docker host. Use the repository root with local images
`postgres:16-alpine` and `mysql:8.0`. The Dockerfile installs the drivers
into a disposable image. The benchmark creates an internal network per
database, publishes no ports and uses synthetic credentials.

```sh
docker build --target studio -t pipelark:studio .
docker build -f benchmarks/database.Dockerfile -t pipelark:dbbench .
python3 -B benchmarks/sessions.py pipelark:dbbench
```

Each new CLI process runs 40 SQL blocks using one private DNS name and a
non-admin database user. Each block inserts one row and commits. Every row
includes its server session ID. A separate connection checks all 40 row
IDs and counts distinct sessions after the timer stops. The comparison
uses a fresh session per block versus one session per alias for that run.
Trial 0 warms each setting. The next six pairs alternate order.
[Raw times](sessions-results.txt) are total milliseconds including worker
startup. The databases use memory-backed volumes. These are local network
measurements, with no WAN, managed database or durability benchmark implied.

### Four concurrent runs

Run `python3 -B benchmarks/sessions.py pipelark:dbbench 4` with the
images above. [Beta 4 measurements](parallel-results.txt) use four CLI
processes on the same project and a distinct batch key for each process.
The timer starts before launching the group and ends when the last process
exits. The verifier checks all 160 committed rows and rejects a server
session ID appearing in two runs. The count is cumulative over the burst,
not peak open connections. The verification connection is excluded.
These measurements compare Pipelark with and without session reuse.
They do not compare database drivers against Mage.

## One transform, ten exporters

Build with `cargo build --release --locked` and run
`python3 -B benchmarks/fanout.py` in a Python environment with pandas and
PyArrow. The [recorded samples](fanout-results.txt) used Python 3.11.18,
pandas 2.3.3 and PyArrow 19.0.1 on Apple Silicon with networking disabled.

Each fresh CLI process builds a million integer order IDs, adds a cents
column and runs ten sequential exporters. Each exporter sums the column
and writes a local JSON report. The timer includes interpreter startup,
imports and shutdown. Project generation and verification are outside it.

The loader and transformer each create an exclusive marker. A second
invocation fails. A weak reference checks whether exporters see the
original DataFrame, whether Parquet released it before the first read,
and whether it was gone by process exit. The warm-up deliberately mutates
the first row in one exporter and checks the effect on the other nine.
The six timed runs per policy alternate forward and reverse order and
verify all ten sums without mutation. Local history writes use a directory
outside the project. The benchmark fails if the CLI reports a history
write error. Older samples had the home directory inside the project,
which prevented history writes. The current table replaces those samples.

Each worker records its own peak resident set size at interpreter exit
with `getrusage(RUSAGE_SELF).ru_maxrss`. Convert bytes on macOS and KiB
on Linux to MiB. Each number is the median of six process peaks, including
imports, input generation, transformations and serialization. This is
neither aggregate host memory nor a measure of remote database writes.

## Running Studio to SQLite

Run from the repository root with a release binary, Python 3.11 and
pandas 2.3.3. No Mage installation, credentials or existing server is needed.

```sh
PIPELARK_BIN=/path/to/pipelark python3 -B benchmarks/studio.py
```

The [recorded run](studio-results.txt) used the same `8dbfe6a` release
build on an M4 Pro and Python 3.11.18. One Studio process listened
on an ephemeral loopback port. The script generated a million orders once
and reused the [CSV to SQLite](#csv-to-sqlite) blocks. Each run started
a Python worker, imported pandas, loaded the CSV, grouped sales and missing
regions in two branches and wrote a fresh SQLite report. After each run
the script compared every field for all 10,000 customers with independent
integer totals, then removed the temporary report outside the timed interval.

Each row measures elapsed milliseconds from immediately before submitting
`runs.start`. The three columns are cumulative. Do not add them.

| Client | Statistic | Accepted | Database closed | Terminal history visible |
| --- | --- | ---: | ---: | ---: |
| Studio CLI | Median | 4.51 | 381.32 | 419.36 |
| Studio CLI | P95 | 4.71 | 401.86 | 438.27 |
| HTTP MCP | Median | 0.49 | 378.10 | 413.79 |
| HTTP MCP | P95 | 0.52 | 403.17 | 444.04 |

The CLI column includes starting a client process. MCP sends one direct
HTTP tool call using a new connection. It excludes agent inference, SDK
initialization and discovery. The exporter records the database close
time after commit. Both clients observe completion through HTTP MCP
`runs.history` with a 10 ms sleep between queries, matching the returned
partition. This includes worker shutdown, history recording and polling delay.

Client order alternates each round. Round zero warms each path. Each P95
is the 19th sorted value from 20 serial measurements, so it is sensitive
to individual samples. The input may be cached. This measures local latency,
not concurrent throughput, networked storage or a comparison to a live Mage
server.

## Concurrent Studio submissions

Run [studio_load.py](studio_load.py) with the same environment as the
[sequential Studio benchmark](#running-studio-to-sqlite).

```sh
PIPELARK_BIN=/path/to/pipelark python3 -B benchmarks/studio_load.py
```

On the same M4 Pro with the release build from `8dbfe6a`, four pipelines
each read one million orders from the same local CSV. Two started through
the CLI and two through HTTP MCP, alternating clients between waves. Each
used a distinct customer ID range and wrote to the same SQLite table.

The [ten measured waves](studio-load-results.txt) took a median **712.49 ms**
from submission until all four terminal events were visible over HTTP MCP.
The four run intervals overlapped for at least 550 ms in every wave, based
on recorded start times and durations. SQLite serializes the writes.

After each wave the script checked partition IDs, pipeline names, all
customer totals and counts, and the cumulative table size. All 440,000
rows matched across 44 runs including warm-up. The rate of 5.62 runs per
second divides 40 completions by the sum of the measured wave durations.
It excludes verification between waves. This short local run does not
measure sustained capacity, remote storage or a live Mage server.
