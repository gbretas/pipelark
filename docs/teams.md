# Team access in Pipe Studio

Use native Pipe Studio with **trusted operators and trusted projects only**.
Blocks can execute arbitrary code as the service account. Pipelines can
share block files, credentials and outputs. Editing a shared block can
change what another team runs. Pipe Studio filters requests but provides no
sandbox or tenant isolation. Avoid multi-tenant deployments. Keep Pipe Studio
on loopback and use separate service accounts and workspaces across
trust boundaries.

## Issue a token

Give each operator or client a separate opaque token. Generate at least
32 random bytes with a secure generator such as Python's
[`secrets.token_hex(32)`](https://docs.python.org/3/library/secrets.html#secrets.token_hex).
Store the resulting 64 characters in a password manager. Anyone holding
the token can use its permissions. Pipe Studio checks for at least 32 ASCII
characters before any trailing padding, using the
[Bearer token syntax](https://www.rfc-editor.org/rfc/rfc6750.html#section-2.1).
Only the issuer can ensure the token was generated randomly.

To get the value for the policy, paste the token into this private prompt.
It hashes the exact token text, without a trailing newline, and prints only
the SHA-256 digest.

```sh
python3 -c 'from getpass import getpass
from hashlib import sha256
print(sha256(getpass("Pipe Studio token: ").encode("ascii")).hexdigest())'
```

## Define the policy

Save the YAML outside both repositories, for example at
`/etc/pipelark/access.yaml`. Give the service read-only access and restrict
writes to the administrator. Replace each placeholder with a different
64-digit hexadecimal digest. Keep the original tokens out of YAML, Git,
URLs, pipeline variables and logs.

```yaml
groups:
  sales:
    pipelines: [daily_sales, weekly_sales]
    recipients: [sales-ops@example.org]
  reporting:
    pipelines: [daily_sales]
    recipients: [reports@example.org]
teams:
  analysts:
    tokens_sha256:
      - "<analyst token digest>"
    grants:
      - environment: staging
        group: sales
        actions: [view, edit, run, create]
      - environment: production
        group: reporting
        actions: [view]
  operators:
    tokens_sha256:
      - "<operator token digest>"
    grants:
      - environment: production
        group: sales
        actions: [view, run]
```

In staging, analysts can create `weekly_sales` if it does not exist.
In production, analysts can only view `daily_sales`. Operators can view
and run both sales pipelines in production and have no staging access.

| Action | Access |
| --- | --- |
| `view` | See the pipeline, its graph, block source, status and history. |
| `edit` | Save changes to a visible pipeline's blocks. Include `view`. |
| `run` | Start and cancel runs of a visible pipeline. Include `view`. |
| `create` | Create a pipeline with an exact ID listed in the group. Include `view` to see it afterward. |

Names and IDs match exactly. There are no wildcards or implicit grants.
Git sync keeps editing and creation disabled even with a grant. When
multiple groups match a team, environment and pipeline, their actions
combine. Pipe Studio collects each matching group name and notification
recipient once. Omit `recipients` for a group with no destinations.
Listing a recipient grants no access.

## Start Pipe Studio

```sh
export PIPELARK_ACCESS_FILE=/etc/pipelark/access.yaml
export PIPELARK_ENVIRONMENT=production
target/release/pipelark serve /absolute/path/to/pipeline-project
```

Open [Pipe Studio](http://127.0.0.1:7788) and enter the original token. Pipe Studio
holds it in memory until you reload the page. HTTP clients, including
those using [MCP](agents.md) at `/mcp`, can send
`Authorization: Bearer <token>`. The server also accepts the same token
in a `pipelark_access` cookie. It rejects requests with both methods,
repeated credentials or an invalid token.

Pipe Studio reads the policy at startup. An unreadable or invalid policy,
duplicate token digests, unknown groups or actions, and an environment
with no grants prevent startup. **Leaving `PIPELARK_ACCESS_FILE` unset
disables team authentication.** The policy does not restrict direct CLI
commands, MCP over stdio or filesystem access.

To revoke one token, remove its digest and restart Pipe Studio. If it was
the team's last token, remove the team or replace the digest. To rotate
with an overlap period, add the new digest to the same team's
`tokens_sha256` list, restart, switch clients, then revoke the old token.

## Route run notifications

Set `PIPELARK_NOTIFY` to the absolute path of a trusted executable before
starting Pipe Studio. After an authenticated Pipe Studio run ends, Pipelark passes
one JSON object on standard input and closes the stream. The executable
receives an empty process environment and has 10 seconds to finish.

```json
{
  "pipeline": "daily_sales",
  "partition": "pipelark_123_456",
  "state": "completed",
  "environment": "production",
  "recipients": ["sales-ops@example.org"]
}
```

This example follows a run by `operators`. The `reporting` group also
lists `daily_sales`, but that team has no grant for `reporting`. Only
`sales` contributes a recipient. The executable handles delivery for
`completed`, `failed` and `cancelled` runs. Pipe Studio skips delivery when
there are no recipients or no executable is configured.

## Manage a local schedule

Start a single native Studio instance on macOS or Linux with a dedicated
private state directory outside the project. Use one schedule file per
workspace. Choose the server time zone before starting Studio.

```sh
mkdir -p "$HOME/.local/state/pipelark/sales"
chmod 700 "$HOME/.local/state/pipelark/sales"
TZ=America/Sao_Paulo \
PIPELARK_SCHEDULE_FILE="$HOME/.local/state/pipelark/sales/schedules.json" \
pipelark dev --cwd ./sales-demo
```

With team access enabled, grant `view`, `run` and `schedule` together.
Use **Run → Set schedule** to choose weekdays, up to 24 daily start times
and a JSON object of non-secret defaults. Saved values are stored as plain
JSON and apply to scheduled and manual Studio runs. One-run variables take
precedence. Pausing disables automatic starts. Use **Stop run** to cancel
work already in progress.

Studio must stay running. A slot is claimed before dispatch. Busy, missed
and failed starts are not queued or replayed. Schedule files are managed
by the operator and persist independently of the user who saved them.
Pause schedules before revoking a team grant. Scheduled starts do not
inherit individual team notification recipients. Git sync and Mage
compatibility mode do not support this scheduler.
