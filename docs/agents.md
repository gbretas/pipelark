# Operate Pipelark from an agent

Each MCP process serves one trusted project. No external service, public
port or Mage installation is required for native mode. Use an OS account
with access only to the intended project and its data.

## Connect through Pipe Studio

Start native Pipe Studio with `pipelark local` or `pipelark serve PROJECT`. Choose
**Connect agent · MCP** and copy the URL into a Streamable HTTP client.

```json
{"mcpServers":{"pipelark":{"url":"http://127.0.0.1:7788/mcp"}}}
```

Pipe Studio supports stateless JSON responses through MCP 2025-11-25.
The default [Code Mode](#code-mode) offers `search` and `execute`. The
old `/mcp/code` URL remains an alias. For clients that call `inspect`,
`plan`, `status` or `history` directly, use `/mcp/tools`. Both endpoints
are read-only regardless of stdio settings.
With [team access](teams.md), set the client's Authorization header to
`Bearer <token>`. Never put the token in the URL. Keep the endpoint local. It shares Pipe Studio's trust boundary.

## Optional stdio client

Run `./install.sh --native` from the checkout. Set `PIPELARK_PYTHON` to
the absolute path of the project's Python interpreter with its dependencies.
Use `target/release/pipelark agent-config /absolute/project` to print a
JSON configuration. Merge its `mcpServers.pipelark` entry into the client.
For clients with other formats, use the printed executable, arguments and
environment. Restart the client after changing the environment.

The generated configuration selects native Code Mode and disables writes.
The server uses newline-delimited JSON-RPC on stdio. Diagnostics and block
output go to stderr. Avoid logging client traffic or block output containing
sensitive data. Tools are processed sequentially. A run waits for completion.
There is no remote cancellation or live subscription on this transport.

### Individual tools

For individual tools over stdio, change `PIPELARK_MCP_MODE` to `tools` in
the client environment. Only this mode supports opt-in writes. Code Mode
uses `execute` to evaluate expressions, never to start pipelines.

| Tool | CLI | Purpose |
| --- | --- | --- |
| configure | `PIPELARK_RUNTIME` and `PIPELARK_BLOCK_LIMIT` | Set session options without editing project files |
| inspect | `pipelark inspect PROJECT` | Inventory project files and graph compatibility |
| plan | `pipelark plan PROJECT UUID` | Review ordered blocks and dependencies |
| status | `pipelark status PROJECT` | Read runtime, Git state, backend and latest recorded event |
| history | `pipelark history PROJECT` | Read the 50 most recent run events |
| sync | `pipelark sync PROJECT BRANCH` | Fetch and fast-forward a dedicated clone |
| run | `pipelark run PROJECT UUID` | Execute trusted Python code |

For `plan` and `run`, send `{"pipeline":"orders"}`. Only `run` accepts an
additional `variables` object. For `configure`, send
`{"runtime":"native","block_limit_seconds":300}` or either field alone.
The limit applies per block, including retries. The shorter of a positive
metadata timeout and the session cap wins. Agents can tighten this cap
but cannot raise it. Changes expire when the MCP server exits.
Other tools take `{}`. Set
`PIPELARK_GIT_BRANCH` in the MCP environment for Git mode. Inspect reads
the working tree. Plan and run use the accepted commit. The server never
takes a project path, interpreter or Git remote from a tool call.

Enable `PIPELARK_MCP_WRITE=1` only for trusted clients. This permits
configure, sync and run. Blocks and Git filters can execute code as the server user.
Review the repository and use isolated credentials. CLI permissions are
independent. Never retry a failed or disconnected run blindly.

## Observe runs

Run events identify the partition, pipeline, revision, last block, completed
count, attempt count, Unix timestamp and elapsed milliseconds. A start
event without a terminal event can indicate an interrupted process.
History does not contain parameters, results or stderr. Storage errors
are reported on stderr and do not retry block writes.

Local history uses a private directory under `$PIPELARK_STATE_DIR/history`
or `~/.local/state/pipelark/history`. Use an absolute path outside Git.
Mount persistent storage for containers. Local history is keyed by the
canonical project path. The minimal native image uses ephemeral storage
under `/tmp` unless you mount a volume.

See [the self-hosted storage guide](agent-storage.md) for Compose setup.
For PostgreSQL, install the `psql` client, configure a libpq service,
apply [events.sql](../deploy/events.sql) once as the database owner and
set `PIPELARK_PG_SERVICE` in the CLI or MCP environment. Use
`PIPELARK_PROJECT_ID` for a stable project key across machines. Its
default is the project path. Grant only insert, select and sequence use
to the writer. The database retains events until your retention policy
removes them. Reads return the latest 50. No fallback is attempted if a
configured database is unavailable.

## Code Mode

Leave **Code Mode** selected under **Connect agent · MCP** or connect to
`http://127.0.0.1:7788/mcp`. Inspired by [Cloudflare Code Mode](https://blog.cloudflare.com/code-mode-mcp/),
this endpoint presents two read-only tools.

1. Call `search` with `{}` or `{"query":"history"}` to discover available fields.
2. Call `execute` with a synchronous JavaScript expression. Supply `pipeline`
   to include its plan.

```json
{"pipeline":"daily_sales","code":"({files:plan.blocks.map(b=>b.uuid+'.'+b.extension), executor:plan.executor, failures:history.filter(e=>e.pipeline===plan.pipeline && e.state==='failed').length})"}
```

Each call sees a fresh view of the authorized inventory, recent history,
status and optional plan. The history window covers up to 50 project events
before authorization filtering. Counts apply only to that window.
QuickJS receives data in a separate process with an empty environment
and no host bindings for network, files, commands or pipeline writes.
The JavaScript heap limit is 16 MiB. The interrupt deadline is 300 ms,
with a two-second process timeout and a 64 KiB JSON result limit.
Use trusted local clients only. A subprocess shares the service OS identity.
