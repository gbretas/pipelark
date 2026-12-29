# Pipelark

Self-hosted Python pipeline orchestration for people and agents. The Rust
CLI and built-in MCP server share one planner and worker protocol. Sync
pipeline code from Git without rebuilding the service.

**Early preview.** Use trusted projects. The native worker runs without
Mage. The optional compatibility environment supplies the Mage OSS editor
and runtime.

## Connect an agent

Build the CLI with stable Rust and a C toolchain. Set the project path to
a trusted checkout containing `metadata.yaml` and `pipelines/`.

```sh
./install.sh --native
export PROJECT=/absolute/path/to/my_project
export PATH="$PWD/target/release:$PATH"
export PIPELARK_RUNTIME=native
pipelark inspect "$PROJECT"
pipelark agent-config "$PROJECT"
```

Use the generated configuration in a local stdio MCP client. See
[agent setup](docs/agents.md) for write permissions, Git sync and history.

## Run without Mage

For a standalone CLI, build the Rust binary and select the native Python
worker. Use Python 3.11 with the packages imported by your blocks.

```sh
cargo build --release --locked
PIPELARK_RUNTIME=native target/release/pipelark run /path/to/project orders
```

The Docker equivalent includes Python and the binary. Add your block
dependencies separately. The minimal image omits Git and the editor.

```sh
docker build --target native -t pipelark:standalone .
docker run --rm --network none -v "$PROJECT:/project:ro" pipelark:standalone run /project orders
```

Native mode runs static Python loaders, transformers, exporters and custom
blocks using standard project folders. It injects decorators, supports
ordinary decorator imports, reads inline pipeline variables and passes
outputs in memory. It runs existing output checks. Shared objects can be
mutated by consumers. It does not persist outputs or provide Mage SDKs,
secret helpers, stored global variables, saved triggers or retry policies.
Review imports and side effects before switching. There is no automatic
fallback after execution starts. The default compatibility worker and the
web editor still require Mage.

## Open a local workspace

With Git, stable Rust and uv installed, run these commands in the checkout.

```sh
./install.sh
./.local/bin/pipelark local
```

Open [the editor](http://127.0.0.1:6789) and sign in as `admin@admin.com` using the
initial password in `~/.local/share/pipelark/initial-password`. This creates
an empty project and local metadata store outside the checkout. See the
[local workspace guide](docs/install.md#local-workspace) for details.

## Start with an existing project

With Git, stable Rust and uv installed, run these commands from this checkout.

```sh
./install.sh
export PATH="$PWD/.local/bin:$PATH"
export PROJECT=/absolute/path/to/your_project
pipelark inspect "$PROJECT"
pipelark plan "$PROJECT" my_pipeline
```

[Installation](docs/install.md) covers the Python environment.
[Docker Compose](docs/deployment.md) supports a mounted project and a
prebuilt image. For assisted migration, open this checkout in Codex and
invoke [`$migrate-mage`](.agents/skills/migrate-mage/SKILL.md).

Use a separate copy and data directory when evaluating an existing installation.
Starting Mage can run database migrations. Confirm the
[database target](docs/install.md#start-the-editor) before launching. Project code runs with your local
permissions and exporters can write to live destinations.

```sh
pipelark serve "$PROJECT"
```

Open [127.0.0.1:6789](http://127.0.0.1:6789), sign in through Mage and open
a pipeline editor. For a new owner, use `admin@admin.com` and the initial
password file reported at startup. [Existing users](docs/install.md#owner-login)
keep their passwords. **Run with Pipelark** opens the local execution panel.
Expand the block list to see execution order, completed blocks, repeated
attempts and where execution stopped. The panel keeps only the most recent
run in memory and lets you stop the worker. Stopping cannot undo writes.
The native Mage controls keep their existing execution path. The Mage
scheduler and native Git sync are off at startup.

The panel requires pipeline edit access. It also checks Mage's pipeline
run permissions for the selected pipeline. Starting a run requires create,
stopping requires update and viewing progress requires detail access.
The gateway leaves WebSocket upgrades, API responses and file downloads
outside the editor script injection path.

For an external scheduler or a terminal, use `pipelark run "$PROJECT" my_pipeline`.
Set `PIPELARK_VARIABLES` to a JSON object for non-secret parameter overrides.

In the editor, expand **Run variables** to override individual keys for one
run, for example `{"ds":"2026-01-31","batch_size":500}`. Values entered here
take precedence over `PIPELARK_VARIABLES`, which overrides the project's
defaults. The form clears when the server accepts the run or when you
switch pipelines. Pipelark assigns `execution_partition` and `retry`.
Use [credential references](.agents/skills/migrate-mage/references/credentials.md)
for secrets. Blocks can print any parameter they receive.

### Use a saved trigger for one run

For standalone projects, pass this JSON through **Run variables** or
`PIPELARK_VARIABLES`. Choose a unique name from
`pipelines/<uuid>/triggers.yaml` and the intended logical execution time.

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

The worker uses Mage's variable resolver. Project defaults are overlaid
with trigger variables, then run overrides. Event fields fill absent keys
and merge into `event`. Mage supplies `trigger_name`, a Python datetime for
`execution_date`, `ds`, `hr` and time-trigger interval fields. Supply an
explicit UTC offset for each run. A fixed offset cannot predict daylight
saving changes. Pass explicit interval boundaries when needed.

The required `env` sets the block argument and must match any trigger
environment restrictions. It does not change credentials or isolate writes.
The optional `event` must be an object. This manual invocation can use an
inactive definition. It never activates schedules, evaluates event rules,
or creates Mage run records. `pipeline_run_id` is `None`. Use the original
runner if blocks need a database run ID or scheduler enforcement.
Without `__pipelark_trigger`, ordinary JSON variables retain their types.

## Ship pipeline changes independently

Use a dedicated clone of the pipeline repository with the branch checked out,
the project at the repository root and read access to `origin`.

```sh
export PIPELARK_GIT_BRANCH=main
pipelark sync "$PROJECT" "$PIPELARK_GIT_BRANCH"
pipelark serve "$PROJECT"
```

The server fetches every 60 seconds by default. Set `PIPELARK_SYNC_SECONDS`
to change the interval (minimum 10). Review tracked files for embedded
secrets before enabling sync. Pipelark checks tracked paths before accepting a
revision, even when the clone already matches the remote. It rejects
`.env`, `.pipelark/`, `secrets/`, `id_rsa`, `id_ed25519` and `mage-ai.db` at any depth.
This check reads filenames only. Only clean fast-forwards are applied.
At startup, the server checks the last accepted local revision before
contacting the remote. If it passes the path checks and matches the
checked-out branch and HEAD, it is available during the first fetch.

The open panel refreshes status every five seconds while idle and every
second during a run. It shows the branch revision separately from the
commit pinned to the current or last run. **Refresh** reads status without
fetching. When the branch advances, review the change and select **Use**
with the displayed commit before starting the next run. If the connection
drops, the panel retries status reads only. It never resubmits a run.

On a conflict, check the service log and resolve it in the clone. A failed
fetch keeps the last synchronized commit available only while it matches
the checked-out revision. A divergent local commit cannot run in Git mode. Refresh the editor after
an update. Each Pipelark run in this mode reads a snapshot of one accepted
commit. Uncommitted edits and ignored credential files are excluded.
Use external secret references and persistent data paths. To link ignored
local files into the snapshot, set `PIPELARK_LOCAL_FILES=io_config.yaml,.env`
or select just one. These files remain writable by trusted blocks. Relative
outputs in a snapshot disappear at the end of the run. Export to persistent
storage outside the snapshot. A dependency
change still requires updating the Python environment.

Without `PIPELARK_GIT_BRANCH`, runs read the saved files directly and no
background Git operation runs. Avoid editing those files during execution.

## Compatibility

| Area | Current behavior |
| --- | --- |
| Graph | Static Python loaders, transformers, custom blocks and exporters run sequentially in dependency order. |
| Data | One Python process per run. Mage stores outputs under a shared execution partition by default. With both `run_pipeline_in_one_process` and `cache_block_output_in_memory` enabled, downstream blocks receive cached Python objects. The cache drops each output after its last consumer succeeds. |
| Editor | HTTP, WebSocket and terminal traffic use the local gateway. The Pipelark panel tracks one run at a time in memory. Logs go to the terminal. |
| Failure handling | Project and block retry settings use the Mage retry decorator. A positive block timeout applies to the entire block, including waits between attempts. |
| Advanced workloads | Keep streaming, dynamic fan-out, sensors, callbacks, SQL, R, remote executors and pipeline-level retries on Mage. |
| Migration | Existing schedules, users, credentials and historical runs are not imported automatically. |

Read [Security](SECURITY.md), [CI and images](docs/ci.md) and
[Contributing](CONTRIBUTING.md) before deploying or contributing.

### Passing data between blocks

Before running the first block, the worker compares each planned input list
with the ordered upstream UUIDs loaded by Mage. If a block is missing or
the order differs, reload the pipeline and review its graph. Duplicate
upstream UUIDs are rejected. For static Python blocks, Mage supplies one
argument per upstream block. A single output is passed directly and
multiple outputs from the same parent arrive together as a list.
In memory mode, consumers share Python objects, so mutating an input can
affect a sibling block. A retry retains its inputs until the block succeeds.

When an operator runs a pipeline, existing Python `@test` functions in a
block validate its outputs before downstream blocks start. A failed check
uses the same retry policy as a block error. This can repeat writes already
made by that block. Neither `inspect` nor `plan` executes these functions.

### Retrying a block

Single-process pipelines share their mutable `context` dictionary across
blocks and attempts. Each run starts with a fresh context unless the caller
supplies one.

The worker merges project `retry_config` with the block overrides. Without
a configured retry count it makes one attempt. The editor and terminal show
each attempt. A timeout ends the worker and prevents downstream dispatch.
A retry can repeat external writes, so check exporter idempotency before
enabling it. Stopping the worker cannot cancel work already submitted to an
external system.

## Credits

Pipelark is an independent project built around the open-source work of
[Mage AI and its contributors](https://github.com/mage-ai/mage-ai).
The Python runtime and original interface are supplied by `mage-ai==0.9.78`.
See [NOTICE](NOTICE) and the [Apache 2.0 license](LICENSE).
