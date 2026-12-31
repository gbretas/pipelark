# Pipelark CLI

Use `pipelark --help` to see all commands. Add `--help` to a group or
command for its arguments and an example. Help and version information
work outside a project.

```sh
pipelark --version
pipelark pipelines --help
pipelark pipelines run --help
```

## Start an empty project

```sh
pipelark init my-pipelines --empty
cd my-pipelines
pipelark dev
```

Without `--empty`, the CLI creates the demo below. Both forms require a new
directory inside an existing folder and leave existing projects untouched.
After either form, the CLI prints the next commands with the full project
path, so you can paste them into any terminal.

Leave Studio running and create the first pipeline from a second terminal,
or choose **Create pipeline** in [Pipe Studio](http://127.0.0.1:7788):

```sh
cd my-pipelines
pipelark studio pipelines.create orders
pipelark pipelines plan orders
```

This adds `pipelines/orders/metadata.yaml` and a Python starter block in
`data_loaders/load_orders.py`. It does not run or schedule anything.
`pipelines.create` works on local projects only. With `PIPELARK_GIT_BRANCH`
set, [create the pipeline in Studio](git-create.md) instead.

The empty project contains `metadata.yaml`, a root `.gitignore` and a
comment-only `pipelines/.gitignore`. Commit all three so Git preserves the
required directory in a fresh checkout. The CLI leaves Git initialization
and remote selection to you. Use a private remote for internal pipelines.
Keep secrets and runtime data outside the checkout. Review staged files
before pushing, even with ignore rules in place.

## Try the demo

Put the [installed binary](install.md) on your `PATH`. Choose a directory
that does not exist yet. The demo uses fictional orders and Python's
standard library.

```sh
pipelark init sales-demo
cd sales-demo
pipelark pipelines list
pipelark pipelines plan daily_sales
```

The plan shows how `orders` feeds `revenue` and `customers`, then how
`summary` combines their results. Listing and planning do not run blocks.
Run only trusted code. Blocks inherit your OS permissions and can write
to external systems.

```sh
pipelark pipelines run daily_sales
pipelark runs list --json
```

When running against a scheduled project, set `PIPELARK_SCHEDULE_FILE`
to the same absolute path as Studio. Both CLI run forms then refuse to
start a busy pipeline or one awaiting review. Check the destination and
[review the held minute](teams.md) before running again. A direct run is
manual and does not replace a pending slot. Use `pipelark studio runs.start`
for server permissions, capacity limits and saved parameters.

## Select a project

Project commands default to the current directory, which should contain
`metadata.yaml` and `pipelines/`. From another directory, pass `--cwd`
before or after the command. It selects the project without changing
your shell's working directory.

```sh
pipelark --cwd ./sales-demo pipelines list --json
pipelark pipelines plan daily_sales --cwd=./sales-demo
pipelark dev --cwd ./sales-demo
```

Open [Pipe Studio](http://127.0.0.1:7788) and stop it with Ctrl+C.
Use `pipelark local` to start a separate persistent workspace without
selecting a project. Neither `local` nor `init` accepts `--cwd`.

## Operate a running Pipe Studio

Start native Pipe Studio with `pipelark dev --cwd ./sales-demo`. From a
second terminal, use `pipelark studio <action> [pipeline] [--input] [--json]`.
Studio selects the workspace and enforces its [team permissions](teams.md).
The client works from any directory and does not accept `--cwd`.

```sh
pipelark studio pipelines.list
pipelark studio pipelines.plan daily_sales
printf '%s\n' '{"parameters":{"batch_size":100}}' | pipelark studio runs.start daily_sales --input
pipelark studio runs.status daily_sales
pipelark studio runs.history --json
```

`runs.start` submits work to Studio. Check `runs.status` for the outcome.
To stop a run, copy its current `partition` from the status response
and replace the example value below. Stopping a run cannot undo writes.

```sh
printf '%s\n' '{"partition":"pipelark_123_456"}' | pipelark studio runs.stop daily_sales --input
```

With `--input`, supply one JSON object on stdin. Pass `action` and `pipeline`
only on the command line. Keep secrets out of parameters and settings.

| Action and arguments | JSON fields for `--input` |
| --- | --- |
| `runs.active`, `runs.history`, `runs.status <id>` | None |
| `runs.history <id>` | `{"input":{"scheduled_minute":30000000}}` filters retained events before the 50-event limit. |
| `runs.start <id>` | Optional `parameters` object. In Git mode, include the `revision` returned by `pipelines.plan`. |
| `runs.stop <id>` | `partition` of the run to stop |
| `pipelines.list`, `pipelines.check`, `pipelines.plan <id>` | None |
| `pipelines.create <id>` | Optional `input` object with `language` and, for SQL, a `connection` alias |
| `blocks.show <id>` | `{"input":{"block":"orders"}}` |
| `edges.get <id>` | Read local dependencies and their version |
| `edges.set <id>` | Supply `version` and `upstream` as in [Edit inputs](edges.md) |
| `backfills.get <id>` | None. Returns [batch history](backfill.md), including `stop_requested`. |
| `backfills.run <id>` | [Preview a range before confirming](backfill.md) |
| `backfills.stop <id>` | `{"input":{"batch":"<batch ID>"}}` prevents the [remaining minutes](backfill.md#stop-the-remaining-minutes). The current run continues. |
| `blocks.edit <id>` | `input` with `block` and `edit`, as shown below |
| `schedules.get <id>` | None. Returns `settings` and `queue`, including `preflight_error` and `retry_at`. |
| `schedules.set <id>` | Pass the [schedule](teams.md#manage-a-local-schedule) `settings` object as `input`, retaining its numeric `revision`. For a held run, follow the [review procedure](teams.md#queue-limits-and-recovery). |
| `connections.list` | None. Lists controller aliases and drivers. |
| `connections.check` | `{"alias":"warehouse"}` for a [fixed connectivity check](connections.md#check-connectivity-from-studio) |
| `alerts.get`, `ssh.list` | None |
| `alerts.retry` | `input` with an exhausted alert `id` from `alerts.get`. Check provider receipts before retrying. |
| `alerts.set` | `input` with `stall_seconds` plus optional `notify_cancelled` and the `email` or `phone` for each configured [alert channel](alerts.md) |
| `ssh.generate` | `{"input":{"name":"sales-controller"}}` |
| `ssh.register` | `input` with `name`, `key`, `host`, `user`, numeric `port`, `project` and the [verified host public key](ssh-keys.md#register-a-worker) in `host_key` |
| `git.sync` | None. Updates the configured checkout. |

Use these response fields to check waiting work:

- `queue.preflight_error` in `schedules.get` is `null` or explains why the
  last scheduled start failed before running. The minute stays queued for up
  to 24 hours.
- `queue.retry_at` in `schedules.get` is `null` or the earliest automatic
  retry, in Unix seconds.
- `stop_requested` on each batch in `backfills.get` is `true` while a running
  batch waits to stop after its current run. Do not send `backfills.stop` again.

For `blocks.edit`, copy the exact `original` and `revision` from `blocks.show`
and supply the full replacement `code`. Replace the placeholders in this
example before sending it. [Git publishing](deployment.md#publish-block-edits)
pushes the change immediately when enabled.

```json
{"input":{"block":"orders","edit":{"original":"...","revision":null,"code":"..."}}}
```

The client sends one POST to `http://127.0.0.1:7788/api/operate`. Set
`PIPELARK_STUDIO_PORT` to a different local port (1–65535), for example
when using an SSH tunnel. For team access, set `PIPELARK_TOKEN_FILE` to
the path of a private file outside the project containing the raw token.
The client adds the Bearer header. Never pass a token as an argument.

The client writes errors to stderr and exits with a nonzero status. It
follows no redirects and makes no automatic retries. If the 90-second
timeout expires, check Studio before repeating an operation.

## Diagnose a failed or stuck pipeline

These commands only read state. Run them against the Studio that owns the
schedule, in this order. Replace `daily_sales` with the pipeline ID.

1. `pipelark studio runs.active` lists runs in progress.
2. `pipelark studio runs.status daily_sales` shows the current or latest
   run, its `partition` and whether Studio is `draining` before a restart.
3. `pipelark studio schedules.get daily_sales` explains waiting work. See
   the table below.
4. `pipelark studio runs.history daily_sales` lists recent starts and
   outcomes. A `running` event records a start. If no outcome follows and
   the partition is absent from `runs.active`, treat its writes as unknown.

| Field in `queue` | Meaning | Next step |
| --- | --- | --- |
| `review_minute` | A start is held after an interruption or failure | Reconcile the destination, then [release the hold](teams.md#queue-limits-and-recovery). Releasing skips that minute and may start queued work. |
| `preflight_error`, `retry_at` | The last start failed before running | Fix the reported cause. The minute stays queued and retries. |
| `coverage_gap` | Some minutes were never checked | Check deliveries, then [preview a backfill](backfill.md). |

**Do not use `pipelines run` to clear a queue or a hold.** It starts a new
manual run and can repeat writes. Without the same `PIPELARK_SCHEDULE_FILE`
as Studio, it cannot see a hold or a run in progress.

Live actions need the `studio` prefix and a dot. If you type `pipelark runs
stop` or `pipelark schedules get`, the CLI prints the matching Studio action
without running it.

## Command reference

Existing scripts can keep passing a project path. Use either a positional
project or `--cwd` in those commands. In the table, `.` means the current
project.

| Command | Equivalent with a project path | Result |
| --- | --- | --- |
| `pipelines list` | `inspect .` | Pipeline IDs, planning verdicts and project inventory |
| `pipelines plan <id>` | `plan . <id>` | Block order as text or a full plan with `--json` |
| `pipelines show <id> <block>` | `show . <id> <block>` | Read the original source and revision |
| `pipelines edit <id> <block>` | `edit . <id> <block>` | [Save a JSON edit](agents.md#edit-a-block) from stdin. Git publishing pushes immediately when enabled. |
| `pipelines run <id>` | `run . <id>` | Execute the pipeline and report progress on stderr |
| `runs list` | `history .` | 50 recent events by default, [configurable](history.md) |
| `dev` | `serve .` | Start Pipe Studio and its HTTP MCP endpoint (read-only by default) in native mode |
| `status` | `status .` | Runtime, Git revision, history backend and latest event |
| `sync <branch>` | `sync . <branch>` | Fetch from origin and fast-forward a [dedicated checkout](deployment.md#optional-git-sync) |
| `mcp --studio` | Local Studio bridge | Use the running [Studio MCP endpoint](agents.md#connect-a-stdio-client-to-the-running-studio) over stdio (from Beta 5) |
| `mcp` | `mcp .` | Start a stdio MCP server, read-only by default |
| `agent-config` | `agent-config --http` | Print Pipe Studio’s [Code Mode URL](agents.md) as client JSON |

## Output for scripts

`pipelines list`, `pipelines check`, `pipelines show`, `pipelines edit`,
`runs list`, `studio` actions, `status` and `agent-config` already print
JSON to stdout. The optional `--json` flag makes that choice explicit
and preserves the same output as `inspect`, `history`, `status` and
`agent-config`. Use `pipelines plan <id> --json` for the executor, versions and graph. Other commands reject `--json`. The stdio MCP server
reserves stdout for JSON-RPC messages.

## Connect a local agent

Run `pipelark agent-config` for [Code Mode](agents.md#code-mode) over HTTP.
Pass a project path for stdio. Commands print
client JSON without tokens. Supply team authorization through
the client's secure header settings. Use `pipelark workspace --help` for
[storage operations](workspaces.md).

## Review a pipeline

From a project directory, replace `daily_sales` with the pipeline ID.

```sh
pipelark pipelines dry-run daily_sales
pipelark pipelines inspector daily_sales
pipelark pipelines revisions daily_sales
```

The [dry run](dry-run.md) reads the native plan. The [Inspector](inspector.md)
summarizes recorded runs. Neither starts a worker. In Git mode, use
[block snapshots and restore](git-create.md#restore-a-block) to review an
earlier version before publishing.
