# ![Pipelark — Build pipelines with your own AI agent](docs/hero.svg)

[![CI](https://github.com/gbretas/pipelark/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/gbretas/pipelark/actions/workflows/ci.yml)
[![Conventional Commits](https://github.com/gbretas/pipelark/actions/workflows/commits.yml/badge.svg?branch=main)](https://github.com/gbretas/pipelark/actions/workflows/commits.yml)
[![License Apache 2.0](https://img.shields.io/badge/license-Apache_2.0-168579)](LICENSE)
[![Built with Rust](https://img.shields.io/badge/built_with-Rust-b45328?logo=rust&logoColor=white)](docs/install.md)
[![Python 3.11](https://img.shields.io/badge/Python-3.11-3776AB?logo=python&logoColor=white)](docs/languages.md)
[![Self-hosted with Docker](https://img.shields.io/badge/Docker-self--hosted-1676cc?logo=docker&logoColor=white)](docs/deployment.md)
[![MCP Code Mode](https://img.shields.io/badge/MCP-Code_Mode-168579?logo=modelcontextprotocol&logoColor=white)](docs/agents.md)

**Build pipelines in Pipe Studio, from the CLI or with your own AI agent.**

Pipelark is a self-hosted pipeline orchestrator written in Rust. Connect an
MCP client to investigate a failed run, edit a block or propose a fix. Start
with read-only access and enable editing and execution separately.
Pipelark checks for stale edits and holds interrupted scheduled runs for review.

[Quickstart](#quickstart) · [Benchmarks](#cli-benchmarks) · [CLI](docs/cli.md) · [MCP](#connect-an-agent) · [Sign-in](docs/authentication.md) ·
[Webhooks](docs/webhooks.md) · [Git sync](#ship-pipeline-changes-without-redeploying) · [Docker](docs/deployment.md) · [AWS Fargate](docs/ecs.md) ·
[Coming from Mage](#coming-from-mage) · [Contribute](#contributing)

> **Beta 17** · Start with the included demo or a disposable project.
> Native [schedules](docs/teams.md#manage-a-local-schedule) require one scheduler
> per workspace. Starts wait up to 24 hours for a busy pipeline or worker,
> then expire. Keep production schedules on their existing runner while
> validating migrations.

## Before you change a pipeline

Use [Dry run](docs/dry-run.md) to check block order, inputs and possible
writes. [Lineage](docs/lineage.md) shows which tables depend on a block or
declared column. In a writable Git workspace, [Compare revisions](docs/git-create.md#restore-a-block)
lets you review an earlier block before publishing a change.

To investigate a slow run, start with [Inspect runs](docs/inspector.md).
[Costs](docs/costs.md) estimates the time and money spent on failed runs.
Your MCP client can read these reports with read-only access.

- [Compare exported partitions offline](docs/reconciliation.md#batch-parity) · [Resume from a checkpoint](docs/checkpoints.md) · [Pool SQL connections](docs/connections.md)

## Beta 16 candidate · build from source

Start with [guided setup](docs/setup.md) or open a [temporary branch preview](docs/preview.md).
[Shadow Mode](docs/shadow.md) compares captured Mage and Pipelark outputs across partitions.
Open the report in **Migrate from Mage** to see where results first diverge.

- **Design** · [Drag dependencies](docs/edges.md) and [simulate upcoming starts](docs/calendar-view.md) before saving.
- **Diagnose** · [Pipeline Doctor](docs/inspector.md) ranks findings from run history. [Costs](docs/costs.md) breaks down recent runs by block.
- **Recover** · [Inspect retained Parquet outputs](docs/time-travel.md) and use [Smart Retry](docs/checkpoints.md#smart-retry) between confirmed blocks. Uncertain writes still require review.

## Beta 15 features

- **Before a change**, check [downstream impact](docs/impact.md) and [push a review branch](docs/branches.md) without updating the running revision.
- **During maintenance**, [hold new starts](docs/maintenance.md), let active runs finish and [rehearse a restore](docs/recovery.md) offline. Queue limits still apply.
- **After a failure**, inspect [incidents](docs/incidents.md), [compare runs](docs/compare.md) and [check a batch](docs/checkpoints.md) before retrying. [SQL exporters](docs/idempotency.md) can record a write and its deduplication key in one transaction.
- **When planning work**, preview [calendar rules](docs/calendar-view.md), [review memory use](docs/transfer-advisor.md) and [cache pure transformations](docs/block-cache.md) by selected variables.

Upgrade all controllers and workers together. Finish batches with cached checkpoints
before upgrading. Earlier versions ignore maintenance and cannot read the new cache
settings. Keep external triggers stopped during rollback.

## New in Beta 17

[Build from source](#build-from-source) and check for `pipelark 0.1.0-beta.17` with `pipelark --version`.

| Before switching schedulers | Where to look | What remains to verify |
| --- | --- | --- |
| Check the controller | Run `pipelark readiness --json` in its environment, open Migration Center or use [MCP](docs/agents.md) | The report checks configuration. Review warnings even if `blocked` is false. |
| Find incompatible pipelines | Filter blocked pipelines in Migration Center | Inspect live triggers separately from files in Git. |
| Compare outputs | Open a [Shadow Mode](docs/shadow.md) or parity JSON report in Migration Center. The file stays in your browser. | Compare every exporter on the same input snapshot using [the migration gate](docs/migration-gate.md). |
| Investigate an interruption | [Review runs in a verified backup](docs/recovery.md) | Check the destination before retrying. A stopped worker may have committed a write. |

## Earlier features

| When this happens | Beta 14 can | Know the limit |
| --- | --- | --- |
| A schedule missed runs | [Preview and backfill](docs/backfill.md) the minutes you select | 200 scheduled minutes per preview. Blocks must use the scheduled minute, not today's date |
| A Python block fails | [Show the error category and line](docs/diagnostics.md) in Studio without exposing the message | Native runtime only. The traceback stays in the worker log |
| A block returns bad data | [Stop before the next block](docs/quality.md) on missing columns, nulls, duplicates or row counts | Cannot undo writes made by the block itself |
| An agent wants to change or run something | [Wait for approval in your terminal](docs/approval.md) and keep an [audit trail](docs/audit.md) | Both are off by default and configured separately |
| You restart Studio | [Let active runs finish](docs/deployment.md#stop-without-interrupting-a-run) and keep queued starts | Waits 8 seconds by default. Longer runs are stopped and can leave partial writes |

- **Build and review.** [Edit dependencies](docs/edges.md) · [Preview a Git revision](docs/preview.md) · [Reuse transformer outputs](docs/block-cache.md)
- **Migrate and operate.** [Gate a Mage migration](docs/migration-gate.md) · [Rehearse a lost service](docs/chaos.md) · [Scale ECS executors](docs/autoscale.md) (experimental, not validated on live ECS)

Upgrading an existing workspace? Read the [Beta 14 upgrade and rollback steps](docs/install.md#upgrading-to-beta-14)
first. Beta 13 ignores approval and quality settings, so a rollback removes
those protections.

## From a failed run to the line of code

Select **Inspect regional_sales** to open the failed transformer alongside
the graph, stage timings and skipped exports. The shortcut appears when
the run matches the current plan and revision.

![Pipe Studio showing a failed transformer and its Python source](docs/studio-failure.png)

If a scheduled exporter can leave partial writes, enable
[review after failure or cancellation](docs/teams.md#manage-a-local-schedule).
The next start waits until an operator checks the destination.

This synthetic example shows Pipe Studio in Beta 7.
Explore the [Storybook catalog](storybook/README.md) or read the
[design notes](docs/design.md).

## Load once. Transform once. Feed ten exporters.

One million rows, one pandas transformation and ten exporters in **297 ms**
on an Apple M4 Pro. All ten Python blocks read the same DataFrame in
sequence. The worker released its reference after the last consumer.

| Output policy | What each exporter gets | Median CLI time | Median worker peak RSS |
| --- | --- | ---: | ---: |
| Shared memory · default | The same object, suitable for read-only consumers | 297 ms | 126 MiB |
| Copy | A separate copy of the numeric DataFrame | 316 ms | 156 MiB |
| Temporary Parquet | A fresh DataFrame from one worker-managed file | 417 ms | 175 MiB |

These local exporters each sum a column and write a small JSON report.
The CLI timer includes local run history. Peak memory covers the Python
worker. Parquet released the original frame earlier but used more memory
at peak on this workload. External delivery is outside the measurement.
Copy and Parquet require Beta 6 or later on every worker.
[Choose a policy](docs/languages.md#python-output-policies) · [Reproduce the benchmark](benchmarks/README.md#one-transform-ten-exporters)

## See the block that needs attention

Open **Run overview** to watch live pipelines, expand block timings and
compare a slow run with recent successes. Stop a specific run without
pausing its schedule. Configure [SMTP and Twilio alerts](docs/alerts.md)
to hear about failures and missing progress when the browser is closed.
Use [SSH executors](docs/ssh-keys.md) to run blocks on a separate machine.

![Live monitor showing a slow block, stage durations and the P95 of three synthetic runs](docs/run-overview.png)

## One graph, six languages

Load records with **SQL**, transform them in **Python** and pass the result
to **Go**, **Rust**, **TypeScript** or **Shell**. Choose a loader in Pipe Studio
or define a [mixed pipeline](docs/languages.md) in Git. The worker needs
Python and the tools for the languages you select.

- **Databases.** Use [named connections](docs/connections.md) for SQLite,
  PostgreSQL, MySQL or a SQLAlchemy dialect. The experimental
  [BigQuery adapter](docs/connections.md#bigquery) requires a billing cap
  per query and uses the worker identity. Keep credentials out of SQL.
- **Secrets.** Point to [AWS Secrets Manager or mounted files](docs/secrets.md).
  An encrypted local vault with a separate key is optional.
- **Teams.** Group pipelines, grant access by environment and route
  [run notifications](docs/teams.md) to your own delivery command.

## CLI benchmarks

### PostgreSQL to MySQL with late corrections

Both engines read the same PostgreSQL source and wrote to separate MySQL
instances. We checked every order after every run, including refunds, nulls
and out-of-order revisions. Replaying the changes left all 55,000 orders
intact. The sample uses a version-aware upsert.

| Batch | Pipelark Beta 10 | Mage AI 0.9.78 | Mage time ÷ Pipelark time |
| --- | ---: | ---: | ---: |
| 50,000 initial orders | 706 ms | 1,642 ms | 2.33× |
| 20,000 changes | 556 ms | 1,489 ms | 2.68× |
| Same changes again | 539 ms | 1,460 ms | 2.71× |
| Empty partition | 488 ms | 1,412 ms | 2.89× |

These are median **fresh CLI** times over six runs after warm-up. Most
of the gap was outside the database work. From opening the source through
closing the destination, the initial load took **258 ms vs 267 ms**.
On the empty batch Mage was slightly faster in that interval, 28 ms vs
31 ms. Both databases used memory-backed storage on one Docker host.
[Method and phase timings](benchmarks/README.md#postgresql-to-mysql) · [Raw samples](benchmarks/transfer-results.txt)

### From CSV to a committed database report

One million orders, two pandas branches and a SQLite transaction.
**Pipelark finished in 415 ms** on an Apple M4 Pro. We checked
the net sales, order count and missing regions for all 10,000 customers.

| Orders | Pipelark `db46863` | Mage AI 0.9.78 | Mage time ÷ Pipelark time |
| --- | ---: | ---: | ---: |
| 100,000 | 322 ms | 1,280 ms | 4.0× |
| 1,000,000 | 415 ms | 1,517 ms | 3.7× |

Each number is the median of six fresh CLI processes after a warm-up.
On one million rows, CSV read through database close took 130 ms and
253 ms respectively. Pipelark spent another 216 ms importing pandas
inside the loader. Mage loaded it before entering the block.
[Method](benchmarks/README.md#csv-to-sqlite) · [Raw timings](benchmarks/orders-results.txt)

### How fast can an agent start a run?

With Pipe Studio already running, the HTTP MCP endpoint at `db46863` returned a
partition ID in **0.49 ms** on the same Mac. Processing one million CSV
orders and committing the SQLite report took **378 ms** from submission.

| Client | Start accepted | Database closed | Completion visible in history |
| --- | ---: | ---: | ---: |
| Studio CLI | 4.51 ms | 381 ms | 419 ms |
| HTTP MCP | 0.49 ms | 378 ms | 414 ms |

Medians of 20 local runs per client after warm-up. Each column starts at
submission. Both paths verified all 10,000 customer rows. MCP timings
exclude model inference and tool discovery.
[Method and P95](benchmarks/README.md#running-studio-to-sqlite) · [Raw samples](benchmarks/studio-results.txt)

With [four pipelines running together](benchmarks/README.md#concurrent-studio-submissions),
each processing one million orders, all four results appeared in history
in a median **712 ms** across ten local batches. Two clients used the CLI
and two used HTTP MCP. All four wrote to the same SQLite database.

### What does reusing a database session save?

In Beta 4, optional [session reuse](docs/connections.md) keeps one connection open
for 40 SQL blocks in a run. Each block commits separately. We verified
the server session IDs and all 40 writes on a private Docker network.

| Database | 40 connections | One connection | Reduction in total CLI time |
| --- | ---: | ---: | ---: |
| PostgreSQL 16.16 | 321 ms | 227 ms | 29% |
| MySQL 8.0.46 | 140 ms | 133 ms | 5% |

With **four concurrent runs**, the same 160 commits used four sessions
instead of 160. Median time until the last process exited fell from
378 to 259 ms on PostgreSQL (32%) and 166 to 153 ms on MySQL (8%).
[Six paired trials](benchmarks/README.md#four-concurrent-runs) used local
databases on memory-backed storage. Each run kept its own session.

[Reproduce the comparison](benchmarks/README.md#database-session-reuse) · [Raw timings](benchmarks/sessions-results.txt) · [VPC and private DNS](docs/networking.md)

### Small jobs and startup cost

How long does it take to run four Python blocks from a fresh terminal process?
On an Apple M4 Pro, Pipelark reached the first block in **about 33 ms**.
Both CLIs produced the same verified sum and even-number count.

| Input | Pipelark native | Mage AI 0.9.78 | Mage time ÷ Pipelark time |
| --- | ---: | ---: | ---: |
| 100 integers | 45.59 ms | 1,259.15 ms | 27.6× |
| 100,000 integers | 47.64 ms | 1,259.59 ms | 26.4× |
| 5,000,000 integers | 196.61 ms | 1,909.38 ms | 9.7× |

Median wall time across six runs after one warm-up per CLI, using Python
3.11.18. Startup accounts for most of the gap. On five million integers,
the median time from loader entry through process exit was **163.59 ms**
for Pipelark and **814.06 ms** for Mage, including shutdown. These local jobs
do not measure production throughput or performance on a running server.

[Reproduce the benchmark](benchmarks/README.md) · [Raw timings](benchmarks/cli-results.txt)

## Choose where each pipeline runs

Keep Pipe Studio on one machine. Run blocks locally or select an
[executor pool](docs/executors.md) per pipeline. Pin [Go and Rust versions](docs/languages.md#pin-go-and-rust-versions)
in the project and override them in a pipeline. Use local files, a mounted
volume or [verified snapshots from S3 and R2](docs/workspaces.md).

**Upgrading SSH workers from Beta 8?** Deploy workers before controllers.
Since Beta 9, the controller checks for [heartbeat support](docs/executors.md#lost-controller-connection)
before starting the first remote block. Beta 8 binaries lack this protection.

| Setup | Best fit | Cost to consider |
| --- | --- | --- |
| Local files and one process group | Development and small private jobs | Blocks share the service account |
| Shared volume or EFS | Multiple hosts that need the same files | Mount permissions and concurrent changes |
| S3 or R2 snapshots | Reproducing a release on independent workers | Explicit upload and restore before a run |
| [Pipe Studio and three workers](deploy/pool.compose.yaml) | Separate controller and execution environments | SSH identities and matching releases. Set concurrency for independent pipelines |
| [Amazon ECS on Fargate](docs/ecs.md) | One combined task or three private services for web, scheduler and executor | Experimental. Split needs shared locks, SSH identities and Cloud Map. Updates interrupt service. |

## Quickstart

**[Download the Beta 14 binaries](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.14)** for Ubuntu 24.04 (x86-64 or ARM64) and Apple Silicon.
The [binary installer](docs/install.md#prebuilt-binaries) verifies the archive before installing Pipe Studio, CLI and MCP. Bring Python and your block dependencies.
Upgrading to Beta 14? Read the [upgrade and rollback notes](docs/install.md#upgrading-to-beta-14) before resuming schedules.
See the [Ubuntu VM template](docs/deployment.md#ubuntu-vm-template) for a persistent deployment.

### Build from source

On macOS or Linux, you need Git, Rust 1.89 or later, a C compiler and Python 3.11.
The native install works without uv, Mage or a database.

```sh
git clone https://github.com/gbretas/pipelark.git
cd pipelark
./install.sh
target/release/pipelark local
```

<details>
<summary>Preview the first launch and workspace settings</summary>

![Pipe Studio setup in an empty local workspace](docs/studio-setup.png)

![Pipe Studio settings with language and plan preferences](docs/studio-settings.png)

</details>

1. Open [Pipe Studio](http://127.0.0.1:7788). The first launch creates an empty workspace.
2. Choose **Create pipeline** and name it `orders`. Pipe Studio creates an editable Python block in `data_loaders/load_orders.py`.
3. Select **Run pipeline**. Follow block order and status, cancel with **Stop run**, or review the result in **History**.

`./install.sh --native` builds the same binary. To override `python3`, set
`PIPELARK_PYTHON` to the absolute path of your project's interpreter.
The [default Docker build](docs/deployment.md) also runs natively.

> **Early preview.** Pipe Studio starts without a login unless you configure [team access](docs/teams.md). Keep it on loopback with one trusted
> operator. Blocks run with your OS permissions. Cancelling a run stops the
> worker but cannot undo external writes. See [Security](SECURITY.md).

## Start an empty project

With the CLI on your `PATH`, choose a directory that does not exist yet.

```sh
pipelark init my-pipelines --empty
cd my-pipelines
git init -b main
git add .gitignore metadata.yaml pipelines/.gitignore
git commit -m "chore: initialize empty pipeline project"
```

Open it locally with `pipelark dev`. The project has no pipelines or
schedules. See the [CLI guide](docs/cli.md#start-an-empty-project) before
connecting a private remote.

## Try a four-block pipeline

From a second terminal in the Pipelark checkout, create a demo in a new
directory. It uses three fictional orders and only the Python standard library.

```sh
export PATH="$PWD/target/release:$PATH"
export PROJECT="$PWD/../sales-demo"
pipelark init "$PROJECT"
pipelark inspect "$PROJECT"
pipelark pipelines check --cwd "$PROJECT" --json
pipelark plan "$PROJECT" daily_sales
pipelark run "$PROJECT" daily_sales
pipelark history "$PROJECT"
```

`inspect` and `plan` read the graph without running Python. The plan shows
`orders` feeding both `revenue` and `customers`. The final block, `summary`,
combines their outputs and prints **2 customers · 85 USD**.

To explore the demo in Pipe Studio, stop the first server with Ctrl+C and run
`target/release/pipelark serve ../sales-demo` in that terminal. For your own
project, replace `../sales-demo` with the folder containing `metadata.yaml`
and `pipelines/`.

## Connect an agent

Open **Connect agent · MCP** in Pipe Studio. Copy `http://127.0.0.1:7788/mcp`
into a local MCP client using **Streamable HTTP**. The endpoint starts and
stops with Pipe Studio and reads the same project. No second process is needed.
For stdio-only clients, Beta 5 includes a
[local bridge](docs/agents.md#connect-a-stdio-client-to-the-running-studio)
via `pipelark mcp --studio`.

[Code Mode](docs/agents.md#code-mode) exposes only `search` and `execute`.
Run `pipelark agent-config` to print the client JSON. Agents can filter
authorized metadata with JavaScript. Enable [block edits](docs/agents.md#edit-a-block)
to let trusted agents propose code and publish it through the same Git workflow as Pipe Studio.

> Did the last `daily_sales` run finish? Which blocks feed `summary`?

History shows the last 50 events with duration, attempts, last block and
Git revision when available. Parameters, outputs and logs stay out of history.
Local storage keeps 1,000 events by default. [Adjust retention and query older runs](docs/history.md) or use [PostgreSQL](docs/agent-storage.md).

## Ship pipeline changes without redeploying

Stop any local Pipe Studio session first. Use a dedicated, clean clone of your
pipeline repository with the project at its root, `main` checked out and
read access to `origin`.

```sh
export PROJECT=/absolute/path/to/pipeline-repo
export PIPELARK_GIT_BRANCH=main
target/release/pipelark sync "$PROJECT" "$PIPELARK_GIT_BRANCH"
target/release/pipelark serve "$PROJECT"
```

The server checks `origin` every 60 seconds by default and only fast-forwards
clean checkouts. Enable [two-way Git sync](docs/deployment.md#publish-block-edits)
to commit one block from Pipe Studio, the CLI or MCP. Publishing stops if
the remote branch has moved. Each plan and run uses a temporary
snapshot of one accepted commit. **If `main` moves after the loader starts,
the exporter still runs the loader's revision.**

Set `PIPELARK_GIT_REQUIRED_PIPELINES=daily_sales`
to [check selected plans and block files](docs/deployment.md#require-pipelines-to-pass-before-syncing)
before publishing or accepting a commit. A rejected update leaves the
previous revision available for runs.

**Restoring a backup?** Start with
`PIPELARK_ROLE=recovery pipelark dev --cwd /srv/pipelines` to keep the
restored Git revision and pending starts on hold. Compare the queue to
committed deliveries before pausing or restarting. Follow the
[recovery procedure](docs/deployment.md#inspect-a-stale-backup-before-starting-the-scheduler).

Keep [credentials](.agents/skills/migrate-mage/references/credentials.md)
and persistent outputs outside the snapshot. Update the Python environment
when dependencies change. Without [Git sync](docs/deployment.md#optional-git-sync),
Pipelark reads saved files directly.

## What runs natively

| Area | Behavior |
| --- | --- |
| Execution | Static loaders, transformers, exporters and custom blocks run sequentially in dependency order. Existing `@test` checks run before downstream blocks. |
| Data | One Python worker per run. Python outputs pass in memory. External programs exchange JSON over stdin and stdout. Python consumers share mutable objects by default. Outputs expire after their last consumer. |
| Variables | Inline pipeline defaults, then `PIPELARK_VARIABLES` as JSON, then Pipe Studio's **Run variables** for one run. Use non-secret values such as `{"batch_size":500}`. |
| Limits | One attempt per block. Set `PIPELARK_BLOCK_LIMIT` in seconds. A shorter positive timeout in block metadata takes precedence. |

## Coming from Mage

Before switching schedulers, [compare the committed rows](docs/reconciliation.md) from the same partition.

Use the [migration skill](.agents/skills/migrate-mage/SKILL.md) or start with `inspect` and `plan` on a copy. Run `pipelark pipelines check --cwd ./project --json` to find unsupported
native settings, missing files, incompatible Mage imports and SQL blocks
that need connection aliases. In a local native Pipe Studio workspace,
choose **Check sources** next to the refresh button. Use **Review** to filter
issues, or select a pipeline and open **Settings** to see its
declared exporters. The CLI and MCP report them under `exporters_to_review`.
[Verify replay safety](docs/reconciliation.md#before-replaying-a-write) before retrying a failed export.
The check uses an isolated Python interpreter to compile saved blocks without
running them. It checks local files, including unsynchronized Git edits.
It does not install packages, verify credentials or test business results.

The native worker and Mage AI 0.9.78 matched the expected results in
[13 synthetic migration cases](benchmarks/README.md#migration-parity),
including pandas corrections, nullable values and failed validation before export.
**Check validation settings before migrating.** Pipelark runs Python
`@test` checks automatically. The Mage AI 0.9.78 CLI skips them by default.
Use `mage run PROJECT PIPELINE --test` on a disposable copy to compare
validation behavior. Verify the settings of your scheduled runner separately.

Standard block decorators and the documented [repository and secret helpers](docs/languages.md)
work natively. Other Mage SDK imports, stored variables, saved triggers,
persisted outputs and project or block retries require compatibility mode.

Keep streaming, dynamic fan-out, sensors, callbacks, legacy Mage SQL templates, R, remote executors
and pipeline-level retries on their existing runner. Pipelark does not
automatically migrate schedules, credentials, users or past runs.

For the [legacy editor and worker](docs/install.md#optional-compatibility-installation),
install uv and run `./install.sh --compat`. The `./.local/bin/pipelark` wrapper
selects `PIPELARK_RUNTIME=mage`. For Docker, build with `--target compatibility`.
Mage can run database migrations. [Check the target](.agents/skills/migrate-mage/SKILL.md) before launch.

<details>
<summary>Saved trigger example for Mage compatibility mode</summary>

### Use a saved trigger for one run

On a standalone project in compatibility mode, pass this JSON through
`PIPELARK_VARIABLES` or **Run variables**. Choose a unique trigger from
`pipelines/<uuid>/triggers.yaml` and supply an explicit UTC offset.

```json
{
  "__pipelark_trigger": {
    "name": "daily_orders",
    "execution_date": "2026-01-31T09:00:00-03:00",
    "env": "dev",
    "event": {"region": "south"}
  },
  "batch_size": 500
}
```

Mage resolves trigger variables for that invocation. Run overrides take
precedence. This does not activate a schedule or create a Mage run record.
`env` does not isolate credentials or writes.

</details>

## Operations reference

- [Automatic block transfers](docs/agent-storage.md#automatic-block-transfers) · [Database connections](docs/connections.md)
- [Sign-in with PostgreSQL](docs/identity-postgres.md) · [Scheduler failover](docs/scheduler-ha.md) · [Scheduled claims](docs/reconciliation.md#durable-scheduled-claims) · [Offline recovery](docs/recovery.md)

## Contributing

Found a bug? [Report it with a small example](https://github.com/gbretas/pipelark/issues/new?template=bug_report.yml)
or send a focused fix. For new features, [discuss the workflow](https://github.com/gbretas/pipelark/issues/new?template=feature_request.yml)
before you build it.

The [contribution guide](CONTRIBUTING.md) covers local setup, where to find
the code, how review works and the [Vouch policy](CONTRIBUTING.md#vouch).
Report security problems [privately](SECURITY.md).

## Credits

Pipelark is independent. The project layout and block conventions come from
[Mage AI and its contributors](https://github.com/mage-ai/mage-ai).
The optional compatibility mode uses `mage-ai==0.9.78` for the original editor,
server, worker integration and variable storage.

[Apache 2.0](LICENSE) · [Notice](NOTICE) · [CI and images](docs/ci.md)
