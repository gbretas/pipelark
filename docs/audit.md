# Audit trail

Record who changed or ran what through Studio and MCP. The trail is off by
default and lives in a private SQLite file. It is separate from
[run history](history.md), which records how each run ended.

## Turn it on

Create a private directory outside the project, then set the file before
starting Studio:

```sh
mkdir -p "$HOME/.local/state/pipelark/audit"
chmod 700 "$HOME/.local/state/pipelark/audit"
export PIPELARK_AUDIT_FILE="$HOME/.local/state/pipelark/audit/audit.sqlite3"
pipelark serve /absolute/path/to/pipeline-project
```

Studio creates the file with mode `0600`. It refuses to start if the path is
relative, inside the project, a symbolic link or readable by other users. Keep
the file on a local disk and use one file per workspace.

## What is recorded

| Field | Meaning |
| --- | --- |
| `id` | Increasing number. A gap means that rows were removed. |
| `timestamp_ms` | Time the request arrived, in Unix milliseconds. |
| `actor` | Who asked. See [Identify an actor](#identify-an-actor). |
| `surface` | `studio` (browser and `pipelark studio`), `mcp` or `webhook`. |
| `action` | Name such as `runs.start`, `blocks.edit` or `schedules.set`. |
| `target` | Pipeline ID, followed by the block, partition or connection alias when there is one. For `keys.revoke`, the key ID. Empty when the action has no target. |
| `result` | `succeeded`, `denied`, `failed` or `pending`. |
| `status` | HTTP status. Null while `pending`. |

The trail covers every Studio request that is not a GET, every
`pipelark studio` action and every MCP `execute` call, including reads.
With native sign-in it also covers issuing and revoking personal keys.

It never stores source code, JavaScript expressions, run parameters, schedule
settings, connection strings, tokens, email addresses, IP addresses or error
messages. A pipeline, block, partition or alias that does not look like an ID
is stored as `invalid`.

## Read the results

- `succeeded` means that Studio accepted the request. For `runs.start` the run
  may still fail. Check its outcome in run history.
- `denied` means HTTP 401 or 403. MCP and `pipelark studio` report a missing
  permission as a tool or action error, so it appears as `failed`.
- `pending` means that no outcome was recorded, for example after a crash or a
  client disconnect. The action may have taken effect. Check it before retrying.

## Identify an actor

| Actor | Source |
| --- | --- |
| `user:<16 hex digits>` | Email from [native sign-in](authentication.md), in lowercase, as the start of its SHA-256 digest. |
| `token:<16 hex digits>` | Start of the matching `tokens_sha256` digest in the [access policy](teams.md#define-the-policy). |
| `local` | No sign-in or policy is configured, so anyone who can reach Studio is recorded this way. |

To find a person, compute the same value from their address:

```sh
printf %s 'author@example.org' | shasum -a 256 | cut -c1-16
```

Anyone who can guess an address can do the same. Treat the file as personal
data.

## If the trail is unavailable

Studio commits each event before the action starts. If that write fails, it
answers 503 and does not start the action. The exception is `runs.stop`, which
proceeds and logs the problem, so that a full disk cannot keep a run alive.
If only the outcome cannot be saved, the event stays `pending`.

Deleting the file while Studio is running blocks further actions. Restart
Studio to begin a new trail.

## Limits

- Requests without a valid session or token are not recorded. Neither are
  requests refused by the sign-in guard, such as those from a signed-in user
  with no grant in the environment.
- Sign-in, password changes, OAuth approvals, scheduled starts and Studio GET
  requests are not recorded.
- Direct CLI commands and stdio MCP without `--studio` bypass Studio and the
  trail.
- Rows are never pruned. To archive the trail, stop Studio, move the file and
  start again.
- The service account can modify the file. Copy it to another system if you
  need evidence against tampering.
