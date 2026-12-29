# Pipelark CLI

Use `pipelark --help` to see all commands. Add `--help` to a group or
command for its arguments and an example. Help and version information
work outside a project.

```sh
pipelark --version
pipelark pipelines --help
pipelark pipelines run --help
```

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
| `runs list` | `history .` | Up to 50 recent events, including starts and outcomes |
| `dev` | `serve .` | Start Pipe Studio and its HTTP MCP endpoint (read-only by default) in native mode |
| `status` | `status .` | Runtime, Git revision, history backend and latest event |
| `sync <branch>` | `sync . <branch>` | Fetch from origin and fast-forward a [dedicated checkout](deployment.md#optional-git-sync) |
| `mcp` | `mcp .` | Start a stdio MCP server, read-only by default |
| `agent-config` | `agent-config --http` | Print Pipe Studio’s [Code Mode URL](agents.md) as client JSON |

## Output for scripts

`pipelines list`, `pipelines check`, `pipelines show`, `pipelines edit`,
`runs list`, `status` and `agent-config` already print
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
