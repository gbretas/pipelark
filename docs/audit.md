# Audit trail

Record who changed or ran what through Studio and MCP, and which MCP proposals
an operator approved or rejected. The trail is off by default and lives in a
private SQLite file. It is separate from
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
| `surface` | `studio` (browser and `pipelark studio`), `mcp`, `webhook` or `cli`. |
| `action` | Name such as `runs.start`, `blocks.edit` or `schedules.set`. |
| `target` | Pipeline ID, followed by the block, partition, backfill batch or connection alias when there is one. For `keys.revoke`, the key ID. A proposed change, and the call that uses its approval, end with the proposal ID. A decision contains only that ID. Empty when the action has no target. |
| `result` | `succeeded`, `proposed`, `denied`, `failed` or `pending`. |
| `status` | HTTP status. Null while `pending` and for `cli` events. |

The trail covers every Studio request that is not a GET, every
`pipelark studio` action and every MCP `execute` call, including reads.
With native sign-in it also covers issuing and revoking personal keys.
`pipelark approve` and `pipelark reject` are recorded as `proposals.approve`
and `proposals.reject`. See [Trace an approval](#trace-an-approval).

Some requests share an API action but carry different risks. The trail names
them separately on every surface:

| Recorded action | Request |
| --- | --- |
| `backfills.preview` | `backfills.run` without `confirm`. Nothing runs. |
| `backfills.run` | A confirmed batch. |
| `schedules.release_hold` | `schedules.set` with `acknowledge_minute`. It releases a schedule held for review and can change settings in the same request. |
| `schedules.check_now` | `schedules.set` with `check_now`. A queued run can start immediately. |
| `schedules.review_gap` | `schedules.set` with only `review_gap`. |
| `schedules.set` | Any other schedule change, including a pause. |

These are audit names. Keep sending `backfills.run` and `schedules.set` to
Studio. The confirmation value and the minutes are not stored. Input that is not
a JSON object keeps the general name.

The trail never stores source code, JavaScript expressions, run parameters,
schedule settings, connection strings, tokens, email addresses, IP addresses or error
messages. A pipeline, block, partition, batch or alias that does not look like
an ID is stored as `invalid`.

## Read the results

- `succeeded` means that Studio accepted the request. For `runs.start` the run
  may still fail. Check its outcome in run history.
  For `backfills.stop` the current minute may still be running. Check the batch
  with `backfills.get`.
- `proposed` means that the change needs [approval](approval.md) and did not
  run.
- `denied` means HTTP 401 or 403. MCP and `pipelark studio` report a missing
  permission as a tool or action error, so it appears as `failed`.
- `pending` means that no outcome was recorded, for example after a crash or a
  client disconnect. The action may have taken effect. Check it before retrying.

## Trace an approval

An approved change leaves three events:

1. The MCP call, with result `proposed` and the proposal ID at the end of
   `target`.
2. The operator's `proposals.approve` or `proposals.reject`, with the same ID.
3. After an approval, the repeated MCP call with its own result and the same ID
   at the end of `target`.

The third event gets the ID when the approval is spent, before the change
starts. It keeps the ID if the change fails or stays `pending`. A repeated call
refused before that point, for example because its arguments differ, is `failed`
without the ID. The trail never stores an unverified ID that a client submits.
If the link cannot be saved, the change proceeds and Studio logs the problem.

A `proposals.approve` event starts before the review prompt. It is `failed` if
the operator declines or the proposal has expired, and stays `pending` if the
review is interrupted. Proposals that expire without a decision add no event.

Set the same `PIPELARK_AUDIT_FILE` in the operator's terminal as on the server.
Without it, the decision takes effect but is not recorded.

The proposal ID does not reveal the arguments. The trail does not record them,
so review them before approving.

## Identify an actor

| Actor | Source |
| --- | --- |
| `user:<16 hex digits>` | Email from [native sign-in](authentication.md), in lowercase, as the start of its SHA-256 digest. |
| `token:<16 hex digits>` | Start of the matching `tokens_sha256` digest in the [access policy](teams.md#define-the-policy). |
| `local` | No sign-in or policy is configured, so anyone who can reach Studio is recorded this way. CLI decisions also use it, because they run under the server's OS account. |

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

For the same reason, `pipelark approve` stops if it cannot record the event,
while `pipelark reject` proceeds and logs the problem. Neither creates the
file. Start Studio once with the variable set to create it.

Deleting the file while Studio is running blocks further actions. Restart
Studio to begin a new trail.

## Limits

- Requests without a valid session or token are not recorded. Neither are
  requests refused by the sign-in guard, such as those from a signed-in user
  with no grant in the environment.
- Sign-in, password changes, OAuth approvals, scheduled starts and Studio GET
  requests are not recorded.
- Direct CLI commands other than `approve` and `reject`, and stdio MCP without
  `--studio`, bypass Studio and the trail.
- `backfills.run` records the pipeline, not the ID of the batch it creates.
  `backfills.stop` records both. Match them through `backfills.get`.
- Older trails may contain `edges.edit` for input edits made in the Studio
  dialog. New events use `edges.set` on every surface.
- Trails from earlier versions record previews as `backfills.run` and hold
  releases as `schedules.set`. Include both old and new names in filters.
- Rows are never pruned. To archive the trail, stop Studio, move the file and
  start again.
- The service account can modify the file. Copy it to another system if you
  need evidence against tampering.
