# Mix block languages in a native pipeline

Keep `type: python` at the pipeline level. Set `language` on each block in
`pipelines/<pipeline>/metadata.yaml`. Use the lowercase names below. A missing
or empty language defaults to Python. Mixed pipelines require the native runtime.

| Language | File | What the worker needs |
| --- | --- | --- |
| `python` | `.py` | Python 3.11 and the packages your block imports |
| `rust` | `.rs` | `rustc` with a linker. One entry file compiled as Rust 2021 without Cargo |
| `go` | `.go` | `go` with a local toolchain. One `package main` file and locally available dependencies |
| `typescript` | `.ts` | `node` with built-in type stripping enabled, such as Node.js 24. Use erasable types. Node skips type checking and ignores `tsconfig.json` |
| `shell` | `.sh` | `sh` and any commands used by the script. Write POSIX shell syntax |
| `sql` | `.sql` | A named [connection](connections.md) in `configuration.connection` and its Python driver |

Use the block UUID as the filename stem. The block type selects the directory
(`data_loaders/`, `transformers/`, `data_exporters/` or `custom/`). Install the
tools on the worker. For Docker deployments, include them in the image.
By default the worker looks up executables on `PATH`.

## Pin Go and Rust versions

Set exact versions in the project root's `metadata.yaml` to share defaults
across native pipelines.

```yaml
toolchains:
  go: "1.24.2"
  rust: "1.86.0"
```

Override either language at the top level of `pipelines/<pipeline>/metadata.yaml`.
This pipeline uses Go 1.24.3 and inherits Rust 1.86.0.

```yaml
toolchains:
  go: "1.24.3"
```

Set `PIPELARK_TOOLCHAINS` in the worker's environment. For a remote executor,
configure it on the remote host. Map each version to the absolute path of
the installed `go` or `rustc` binary. Keep these paths out of project metadata.

```sh
export PIPELARK_TOOLCHAINS='{
  "go": {
    "1.24.2": "/opt/go/1.24.2/bin/go",
    "1.24.3": "/opt/go/1.24.3/bin/go"
  },
  "rust": {"1.86.0": "/opt/rust/1.86.0/bin/rustc"}
}'
```

Before any block runs, the worker checks the pinned compilers used by the
pipeline with `go version` or `rustc --version`. A missing or invalid mapping,
an unavailable executable or a version mismatch stops the run. The worker
does not download toolchains or fall back to `PATH` for pinned versions.
Languages without a pin still use `PATH`.

## Pass a Python result to TypeScript

In `pipelines/quote/metadata.yaml`, declare the dependency in `upstream_blocks`.

```yaml
uuid: quote
type: python
variables:
  quantity: 3
blocks:
  - uuid: price
    type: data_loader
    language: python
    upstream_blocks: []
  - uuid: total
    type: transformer
    language: typescript
    upstream_blocks: [price]
```

In `data_loaders/price.py`, return a Python dictionary.

```python
@data_loader
def price():
    return {"cents": 250}
```

The worker sends this JSON object to `transformers/total.ts` on stdin.

```json
{"inputs":[{"cents":250}],"variables":{"quantity":3}}
```

Read stdin once and write the result to stdout in `transformers/total.ts`.

```ts
import { readFileSync } from 'node:fs'

const { inputs, variables } = JSON.parse(readFileSync(0, 'utf8'))
const cents: number = inputs[0].cents * variables.quantity
console.log(JSON.stringify({ cents }))
```

Each direct consumer of `total` receives `{"cents":750}` as one input.

## Reuse Python blocks from Mage

Use one function decorated with the block type and any number of `@test`
checks. The worker supplies these decorators. Block files can also import
them from `mage_ai.data_preparation.decorators`, including with aliases or
inside a `globals()` guard. A direct import of `get_repo_path` from
`mage_ai.settings.repo` returns the absolute project directory as a string
when called without arguments. This also works with an import alias.

For a block that calls `get_secret_value`, map the exact name to a
[Pipelark secret reference](secrets.md) on the worker. For example, mount a
read-only file and set this variable before starting Pipelark.

```sh
export PIPELARK_SECRET_FILES='{"WAREHOUSE_PASSWORD":"/run/secrets/warehouse_password"}'
```

The block can keep its direct import, including an optional alias.

```python
from mage_ai.data_preparation.shared.secrets import get_secret_value as secret

password = secret("WAREHOUSE_PASSWORD")
```

The native helper accepts a single name, either positional or as `name=`.
It reads only references resolved at worker startup. An unmapped name fails
even if a matching environment variable exists. Keep the value out of logs
and block outputs. Source checks validate the import without loading secrets.
Mage's secret database, scoped lookups and other Mage SDK imports require
compatibility mode or a port.

The native worker accepts a `configuration.file_source` mapping containing
only `path` when it exactly matches the standard local path, such as
`data_loaders/orders.py` for the Python loader `orders`. Review redirected
sources manually. SQL blocks still require a connection alias as their
only configuration field.

```python
from mage_ai.data_preparation.decorators import transformer as transform, test as check

@transform
def total(price, **kwargs):
    return price["cents"] * kwargs["quantity"]

@check
def positive(result):
    assert result > 0
```

Inputs arrive as positional arguments in `upstream_blocks` order. During
block execution and checks, the same objects are available as `df_1`,
`df_2` and so on, and by upstream UUID. Numbered names, decorators, Python
built-ins and names starting with `__` take precedence over UUIDs. Consumers
share mutable inputs. Copy an object before changing it if other branches
need the original.

Functions with `**kwargs` receive merged variables and runtime values such as
`block_uuid`, `pipeline_uuid`, `execution_partition` and a shared `context`.
Runtime values take precedence over run variables. A positional input or
test output takes precedence over a variable with the same parameter name.
Checks receive each item of a returned list or tuple as a separate argument.

To request specific variables without accepting `**kwargs`, declare keyword-only
parameters in the block or check. For example, `def scale(rows, *, factor, offset=1)`
receives the upstream rows and the run variable `factor`. The default for `offset`
applies when the variable is absent.

### Stable keys for scheduled writes (after Beta 9)

Native scheduled blocks receive `pipelark_scheduled_minute`, the integer
Unix minute originally queued, including delayed starts. It matches
`scheduled_minute` in History. Manual runs omit it. Rename any existing
variable with this reserved name before upgrading. Studio rejects it in
saved parameters and run requests, and the native runner ignores defaults
with that name. Upgrade the scheduler and workers before relying on it.

For a destination with one delivery per pipeline per minute, enforce a
unique constraint on `(pipeline, scheduled_minute)`. For multiple exporters
or multiple rows include the exporter and business key as appropriate.
For example, a scheduled-only Python exporter using SQLite can write:

```python
@data_exporter
def deliver(total, *, pipeline_uuid, pipelark_scheduled_minute):
    import sqlite3
    with sqlite3.connect("deliveries.db") as db:
        db.execute(
            "INSERT INTO totals (pipeline, scheduled_minute, total) VALUES (?, ?, ?) "
            "ON CONFLICT(pipeline, scheduled_minute) DO NOTHING",
            (pipeline_uuid, pipelark_scheduled_minute, total),
        )
```

This requires an existing table with that constraint. All writers must
reach the same database. Use a transaction for related writes. This example
keeps the first total on replay, so reconcile corrections separately.
A manual run lacks the required argument and fails before writing.
Keep `execution_partition` for tracing individual attempts.

The project directory and its parent are on the Python import path. For a
project named `demo`, import a helper as `from helpers import clean` or
`from demo.helpers import clean`. Use the same import path throughout the
run so Python reuses one module instance. Keep Mage decorators in block
files, since ordinary helper modules use Python's standard import process.

### Move Mage queries to native SQL blocks

Run `pipelark pipelines check --cwd ./project --json` or choose **Check sources**
in Pipe Studio. For each affected Python block, the check groups recognized
Mage imports in one finding, even when the block uses import aliases. It
reads the block's syntax tree without running imports or opening `io_config.yaml`.

If a query uses `ConfigFileLoader`, map its connection profile to a
[named connection](connections.md#configure-a-connection) in
`PIPELARK_CONNECTIONS` on the worker. Choose the driver for the imported client.

| Mage client | Pipelark driver |
| --- | --- |
| `BigQuery` | [`bigquery`](connections.md#bigquery) with a per-query billing cap |
| `MySQL` | `mysql` |
| `Postgres` | `postgresql` |

Move each statement to a `.sql` file, set `language: sql` on its block and
put the alias in `configuration.connection`. Keep Python transformations in
a downstream block. Review [parameter binding and result types](connections.md#bind-values)
before switching runtimes. The check does not rewrite blocks or verify aliases
against the worker environment.

## Data and execution

Rust, Go, TypeScript and shell run as local processes in the project root.
Each receives one UTF-8 JSON object followed by a newline and EOF. `inputs`
contains one value per upstream block in declared order, or `[]` for a loader
with no parents. `variables` merges pipeline defaults, `PIPELARK_VARIABLES` and
run overrides in that order. Keep secrets out of variables and logs.

Exit successfully and write exactly one UTF-8 JSON value to stdout. Use
`null` for no result and stderr for logs. An array stays one value, including
a single-element array. Empty output, extra log lines on stdout, invalid JSON
or a nonzero exit status fail the block. Floating-point output must be finite.
The worker rejects numbers such as `1e999` that overflow a Python float.
The worker buffers inputs and outputs in memory. Convert data frames, dates
and other non-JSON values before passing them to an external process.

Python-to-Python values use shared memory by default. See [output policies](#python-output-policies). SQL uses
the [connection driver and bound parameters](connections.md).

Before the first block runs, the worker checks local files and required
executables, compiles Python source and prepares SQL blocks. External source
errors can still surface when a block runs. Rust and Go build temporary
executables during the block. Build time counts toward the shorter positive
limit from `timeout` and `PIPELARK_BLOCK_LIMIT`, in seconds. Stopping the
worker cannot undo external writes.

From the Pipelark checkout with Python 3.11 active, run
`python tests/stress_native.py` to reproduce rounds 11–15 with temporary
Python projects. The script calls
`native.py` directly and checks the worker protocol without a Rust build,
Mage installation or external services.

Run `python3 -B -S tests/stress_data.py` for mixed-block rounds 34–41.
It assembles the same Python sources as the embedded worker and uses temporary
projects, in-memory SQLite and POSIX sh. It prints the load and elapsed time
for each round and returns a nonzero exit status on failure.


## Python output policies

Starting in Beta 6, set `pipelark_output` on the **producer**
in `pipelines/<id>/metadata.yaml`. Existing Python blocks default to
`shared`. No exporter code or intermediate file path is required.
Upgrade every worker before setting this field. Older workers can ignore
it and silently share mutable data. For rollback, pause scheduled work,
remove the field and verify that every consumer can safely share its input
before reverting the binaries.

```yaml
blocks:
  - uuid: source
    type: data_loader
  - uuid: normalize
    type: transformer
    upstream_blocks: [source]
    pipelark_output: parquet
  - uuid: warehouse
    type: data_exporter
    upstream_blocks: [normalize]
  - uuid: report
    type: data_exporter
    upstream_blocks: [normalize]
```

- **shared** passes the same Python object to each downstream block.
  A mutation is visible to later readers. Use for read-only consumers.
- **copy** calls Python's `copy.deepcopy` for each consumer. This requires
  extra memory. For a top-level pandas DataFrame, the worker also copies
  cells in object columns, including nested lists and dictionaries.
  Custom Python classes still control their own deepcopy behavior.
- **parquet** writes one pandas DataFrame to a temporary file and reads it
  back separately for each consumer. Nested Arrow fields are rejected to
  avoid silently converting Python collections. Use `copy` for nested
  payloads or flatten them upstream. Install pandas and PyArrow in the
  worker interpreter. Use a private temporary directory on suitable storage
  and configure `TMPDIR` on the worker. The worker closes the file after
  the final consumer. Process exit also closes it. Validate schema and
  index round trips before switching an existing pipeline.

The native worker runs these blocks sequentially. It drops cached outputs
after the last direct consumer. User references, shared buffers and Python
allocators can retain memory. Parquet reduces retained data between blocks
but still materializes the frame for each read. Encoding and decoding
can increase [peak memory](../benchmarks/README.md#one-transform-ten-exporters). It does not stream oversized
inputs or persist a checkpoint. By default, files remain local to one worker and run.

Open the block in Studio or run `pipelark pipelines plan <id> --json`.
For native Python producers with consumers, `output.policy` and
`output.consumers` also appear in the MCP plan. External programs still
require JSON-compatible inputs.

### Keep selected intermediate outputs in S3 or R2

Use `serve` or `run` with pandas, PyArrow and a current boto3 on each
native worker. Choose one store per pipeline. Both maps can coexist on
a worker for different pipelines. Omitted pipelines keep their normal
output policy. The `local` command clears these settings.

These examples archive the `normalize` output for seven days with a
100 MiB limit per object. Use a private, dedicated bucket and trusted
workers. Configure one enabled expiration rule with the exact prefix
`pipelark-artifacts/7d/` and a lifetime of seven days. Match both to
`days` (1–365). Before running any block, the worker reads the rules
and stops if it cannot verify expiration. It never changes bucket
settings or deletes objects. Expiration is asynchronous.

**Amazon S3** uses `PIPELARK_S3_ARTIFACTS` or
`/run/worker/s3-artifacts.json` on the SSH worker.

```json
{"daily_sales":{"bucket":"private-example","region":"us-west-2","days":7,"max_bytes":104857600,"blocks":["normalize"]}}
```

Use an encrypted, never-versioned bucket with no other rules. Grant the worker
role `s3:GetBucketVersioning` and `s3:GetLifecycleConfiguration` on the
bucket and `s3:PutObject` on the selected prefix.

**Cloudflare R2** uses `PIPELARK_R2_ARTIFACTS` or
`/run/worker/r2-artifacts.json` on the SSH worker.

```json
{"daily_sales":{"bucket":"private-example","account_id":"0123456789abcdef0123456789abcdef","days":7,"max_bytes":104857600,"blocks":["normalize"]}}
```

Replace `account_id` with your 32-character lowercase hexadecimal
[account ID](https://developers.cloudflare.com/r2/examples/aws/boto3/).
The worker uses `https://<account_id>.r2.cloudflarestorage.com` with region
`auto`. Custom endpoints and credentials in the JSON are rejected.
The worker checks expiration with `GetBucketLifecycleConfiguration`.
[R2 does not implement `GetBucketVersioning`](https://developers.cloudflare.com/r2/api/s3/api/).
The [default cleanup rule for incomplete multipart uploads](https://developers.cloudflare.com/r2/buckets/object-lifecycles/)
can stay alongside the expiration rule.

Supply dedicated [R2 S3 API credentials](https://developers.cloudflare.com/r2/api/tokens/)
that allow `GetBucketLifecycleConfiguration` and `PutObject`. Map both names
through [`PIPELARK_SECRET_FILES`](secrets.md) or `/run/worker/secret-files.json`
on the SSH worker. For example, mount two read-only files outside the project.

```json
{
  "R2_ARTIFACTS_ACCESS_KEY_ID": "/run/secrets/r2_access_key_id",
  "R2_ARTIFACTS_SECRET_ACCESS_KEY": "/run/secrets/r2_secret_access_key"
}
```

The native worker reserves these names and removes them from the environment
and secret helper before loading blocks. Missing R2 credentials stop the run.
The worker never falls back to AWS credentials for R2 artifacts.

**Writing artifacts** works the same way on both stores. Each selected
intermediate producer must use `pipelark_output: parquet`.
One conditional PUT with [`If-None-Match: *`](https://developers.cloudflare.com/r2/api/s3/conditional-operations/)
creates `<prefix><pipeline>/<partition>/<block>.parquet` before consumers
read their local copy. An existing object, an oversized file or an unconfirmed
write fails the run. The limit is per object (up to 5,000,000,000 bytes),
so budget separately for run frequency and retries. A later block can fail
after upload. Check run history before using an artifact. These files are
not restart checkpoints.

Run `python3 -B tests/stress_artifacts.py` to check both stores offline with
synthetic data and a stubbed S3 client.

### Get a strategy suggestion

Select a Python producer in Pipe Studio and open **Strategy** in the editor
footer. The default suggestion uses the graph only. It favors sharing for
a single consumer or when no Python block receives the object directly.
For multiple consumers including Python, it suggests copies until you
verify that readers leave the object unchanged.

Choose a usage pattern to refine the suggestion. Confirmed read-only
consumers can share a value. A writer may need a copy. For a flat DataFrame
retained between blocks, consider temporary Parquet and measure the peak
before changing the policy. **Copy YAML** copies one line for the producer.
Replace any existing policy line instead of duplicating it.

The CLI JSON plan and MCP expose the same recommendation and reason in
`output.suggestion`. For example, ask your agent to inspect the graph with
this Code Mode expression and report assumptions before proposing changes.

```js
plan.blocks.filter(b => b.output).map(b => ({block: b.uuid, ...b.output}))
```

This local rule uses no AI model. It cannot detect mutations, measure
available memory or infer a DataFrame schema from the graph. It never
rewrites the pipeline.
