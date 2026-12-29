# ![Pipelark — Python pipelines for you and your agents](docs/hero.svg)

**Build in Studio. Run from the terminal. Ask your agent what happened.**

[![CI](https://github.com/gbretas/pipelark/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/gbretas/pipelark/actions/workflows/ci.yml)
[Apache 2.0](LICENSE) · Rust + Python · Self-hosted

Pipelark is a self-hosted Python pipeline orchestrator. One Rust binary
ships with Studio, a CLI and an MCP server. They share a planner, a Python
worker and run history. Give your agent read-only access to investigate
a failure, then ship the fix through Git without redeploying the runner.

[Quickstart](#quickstart) · [CLI demo](#try-a-four-block-pipeline) · [MCP](#connect-an-agent) ·
[Git sync](#ship-pipeline-changes-without-redeploying) · [Docker](docs/deployment.md) ·
[Coming from Mage](#coming-from-mage)

## Quickstart

On macOS or Linux, use Git, stable Rust, a C compiler and Python 3.11.
The native install works without uv, Mage or a database.

```sh
git clone https://github.com/gbretas/pipelark.git
cd pipelark
./install.sh
target/release/pipelark local
```

1. Open [Pipelark Studio](http://127.0.0.1:6789). The first launch creates an empty workspace.
2. Choose **Create pipeline** and name it `orders`. Studio creates an editable Python block in `data_loaders/load_orders.py`.
3. Select **Run pipeline**. Follow block order and status, cancel with **Stop run**, or review the result in **History**.

`./install.sh --native` builds the same binary. To override `python3`, set
`PIPELARK_PYTHON` to the absolute path of your project's interpreter.
The [default Docker build](docs/deployment.md) also runs natively.

> **Early preview.** Studio has no login. Keep it on loopback with one trusted
> operator. Blocks run with your OS permissions. Cancelling a run stops the
> worker but cannot undo external writes. See [Security](SECURITY.md).

## Try a four-block pipeline

From a second terminal in the Pipelark checkout, create a demo in a new
directory. It uses three fictional orders and only the Python standard library.

```sh
export PATH="$PWD/target/release:$PATH"
export PROJECT="$PWD/../sales-demo"
pipelark init "$PROJECT"
pipelark inspect "$PROJECT"
pipelark plan "$PROJECT" daily_sales
pipelark run "$PROJECT" daily_sales
pipelark history "$PROJECT"
```

`inspect` and `plan` read the graph without running Python. The plan shows
`orders` feeding both `revenue` and `customers`. The final block, `summary`,
combines their outputs and prints **2 customers · 85 USD**.

To explore the demo in Studio, stop the first server with Ctrl+C and run
`target/release/pipelark serve ../sales-demo` in that terminal. For your own
project, replace `../sales-demo` with the folder containing `metadata.yaml`
and `pipelines/`.

## Connect an agent

Generate a read-only configuration for the [demo](#try-a-four-block-pipeline)
or substitute your own project path.

```sh
target/release/pipelark agent-config ../sales-demo
```

Add the `mcpServers.pipelark` entry to your MCP client and restart it.
Each server works with one project over stdio.

> Did the last `daily_sales` run finish? Which blocks feed `summary`?

| MCP access | Tools |
| --- | --- |
| Read-only by default | `inspect`, `plan`, `status`, `history` |
| Trusted clients with `PIPELARK_MCP_WRITE=1` | Also `configure`, `sync`, `run` |

History shows the last 50 events with duration, attempts, last block and
Git revision when available. Parameters, outputs and logs stay out of history.
Storage is local by default, with optional [PostgreSQL](docs/agent-storage.md).
[MCP runs](docs/agents.md) wait for completion and cannot be cancelled over stdio.

## Ship pipeline changes without redeploying

Stop any local Studio session first. Use a dedicated, clean clone of your
pipeline repository with the project at its root, `main` checked out and
read access to `origin`.

```sh
export PROJECT=/absolute/path/to/pipeline-repo
export PIPELARK_GIT_BRANCH=main
target/release/pipelark sync "$PROJECT" "$PIPELARK_GIT_BRANCH"
target/release/pipelark serve "$PROJECT"
```

The server checks `origin` every 60 seconds by default and only fast-forwards
clean checkouts. Studio makes code read-only. Each plan and run uses a temporary
snapshot of one accepted commit. **If `main` moves after the loader starts,
the exporter still runs the loader's revision.**

Keep [credentials](.agents/skills/migrate-mage/references/credentials.md)
and persistent outputs outside the snapshot. Update the Python environment
when dependencies change. Without [Git sync](docs/deployment.md#optional-git-sync),
Pipelark reads saved files directly.

## What runs natively

| Area | Behavior |
| --- | --- |
| Execution | Static Python loaders, transformers, exporters and custom blocks run sequentially in dependency order. Existing `@test` checks run before downstream blocks. |
| Data | One Python process per run. Upstream outputs pass in memory, in declared input order. Consumers share mutable objects. Outputs expire after their last consumer. |
| Variables | Inline pipeline defaults, then `PIPELARK_VARIABLES` as JSON, then Studio's **Run variables** or MCP overrides for one run. Use non-secret values such as `{"batch_size":500}`. |
| Limits | One attempt per block. Set `PIPELARK_BLOCK_LIMIT` in seconds. A shorter positive timeout in block metadata takes precedence. |

## Coming from Mage

Use the [migration skill](.agents/skills/migrate-mage/SKILL.md) or start with `inspect` and `plan` on a copy. Review imports separately. Standard
block decorators work natively. Mage SDK helpers, stored variables, saved
triggers, persisted outputs and project or block retries require compatibility mode.

Keep streaming, dynamic fan-out, sensors, callbacks, SQL, R, remote executors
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

## Credits

Pipelark is independent. The project layout and block conventions come from
[Mage AI and its contributors](https://github.com/mage-ai/mage-ai).
The optional compatibility mode uses `mage-ai==0.9.78` for the original editor,
server, worker integration and variable storage.

[Apache 2.0](LICENSE) · [Notice](NOTICE) · [Contributing](CONTRIBUTING.md) · [CI and images](docs/ci.md)
