# Approve agent changes

Require a person to review each change an MCP client submits. With approval
enabled, a change returns a proposal instead of running. An operator reviews
it in a terminal, then the client repeats the same call once.

## Turn on approval

Set `PIPELARK_MCP_APPROVAL=1` on the Studio or stdio MCP server and restart
it. Any other non-empty value except `0` also enables it. Reconnect clients
to refresh the tool description.

Approval adds a step to the existing switches. It does not replace
`PIPELARK_MCP_OPERATE`, `PIPELARK_MCP_WRITE`, `PIPELARK_MCP_ADMIN` or
[team grants](teams.md). Callers without permission cannot create a proposal.
Their permissions are checked again when the change runs.
[Native sign-in](authentication.md) keeps MCP read-only, so it has nothing
to approve.

| Calls | Approval |
| --- | --- |
| `search`, JavaScript expressions, reports, block reads, `runs.active`, `runs.history`, `runs.status`, `backfills.get`, `backfills.run` without `confirm`, `schedules.get`, `pipelines.list`, `pipelines.check`, `pipelines.plan`, `blocks.show`, `connections.list`, `connections.check`, `alerts.get`, `ssh.list`, `edges.get` | Not needed |
| Block edits, `edges.set`, `runs.start`, `runs.stop`, `backfills.run` with `confirm`, `backfills.stop`, `schedules.set`, `pipelines.create`, `alerts.set`, `alerts.retry`, `ssh.generate`, `ssh.register`, `git.sync` | Required for every call |

To stop a run or a batch urgently, use Studio, `pipelark studio runs.stop` or
`pipelark studio backfills.stop` instead of waiting for a proposal. A batch
keeps starting minutes while its stop waits for review.

## Review a proposal

1. The agent calls `execute` as usual, for example
   `{"action":"runs.start","pipeline":"daily_sales"}`. Nothing runs.
   The response contains `status: "approval_required"`, `executed: false`,
   the `proposal` ID and `expires_at` in Unix seconds.
2. List open proposals, then review one.

   ```sh
   pipelark approvals --cwd ./sales-demo
   pipelark approve PROPOSAL_ID --cwd ./sales-demo
   ```

   The review shows every argument. Block edits show the changed lines.
   Characters outside printable ASCII appear as escapes such as `\u{e9}`,
   so hidden text cannot disguise a change. Type `approve` to accept.
3. The agent repeats the same arguments and adds the ID.

   ```json
   {"action":"runs.start","pipeline":"daily_sales","approval":"PROPOSAL_ID"}
   ```

Use `pipelark reject PROPOSAL_ID` to discard a proposal, including an approved
one that has not been used.

Run these commands as the same OS user as the server, with the same project
path and `PIPELARK_STATE_DIR`. For containers, run them inside the Studio
container with an interactive terminal.

## Approve a backfill

A [backfill](backfill.md) preview runs without approval. To confirm it, the
agent must copy `selected` from the preview into `minutes`, even when it used
the default selection. The `confirm` value stays the same. A team caller needs
`view`, `run` and `schedule`.

```json
{"action":"backfills.run","pipeline":"daily_sales","input":{"from":29934900,"to":29944979,"minutes":[29935440,29936880],"confirm":"<value from the preview>"}}
```

If the preview returns `current_data_blocks`, fix those blocks, or
[accept the risk](backfill.md#accept-blocks-that-ignore-the-minute) by adding
`"accept_current_data": true` to `input`. Otherwise the call is refused before
a proposal is created.

The review lists each minute in the terminal's time zone, the number of runs,
the blocks that can repeat current data and the accepted Git revision. The
server finds these blocks with a text search when it creates the proposal, so
an empty list does not prove that a replay is safe. If the review says
`not checked`, compare `current_data_blocks` in the preview.

In Git mode, the proposal stores the accepted revision its blocks were read
from. Set `PIPELARK_GIT_BRANCH` in that terminal as on the server, or `approve`
refuses the review. If the branch accepts another commit, even for another
pipeline, `approve` and the approved call are both refused. Preview and propose
the backfill again. For local files there is no revision to compare, and the
review shows `local files`.

Pipelark checks the plan when creating a proposal and again before consuming
the approval. Starting the batch repeats those checks under its own lock. It can still be refused, for example if
the schedule or local code changed after the preview, a minute was recorded
meanwhile, a scheduled start is held for review or another batch is active.
Preview again and request a new approval.

One approval covers the whole batch. Rejecting a proposal does not stop a batch
that already started.

### Stop a batch

`backfills.stop` needs the same `view`, `run` and `schedule` grants as
`backfills.run`, on every surface. Through MCP it also needs its own approval.
The one that started the batch does not cover it. Copy the `batch` ID from
`backfills.get`.

```json
{"action":"backfills.stop","pipeline":"daily_sales","input":{"batch":"backfill_1796094000000"}}
```

It prevents later minutes from starting and does not interrupt the current run.
Pipelark checks that the batch is still active when creating the proposal and
again before consuming the approval. If either check fails, the call is refused
and no approval is spent. If the batch ends between the second check and the
stop request, the call is refused and the approval is spent.
See [Stop the remaining minutes](backfill.md#stop-the-remaining-minutes).

## Change a schedule

Read `schedules.get` immediately before `schedules.set` and keep its `revision`.
When the change clears waiting starts or releases a held one, also send
`expected_pending` with the exact `queue.pending` array.

Pipelark checks these values when creating the proposal and again before
consuming the approval:

| Field in `input` | Refused when |
| --- | --- |
| `revision` | The schedule was saved after it was read. |
| `expected_pending` | The waiting starts differ and the change would clear them or release a held start. |
| `acknowledge_minute` | It is not the current `queue.review_minute`. |
| `check_now` | No start is waiting for a retry, or another start is in progress or held. |
| `review_gap` | It is not exactly the current `queue.coverage_gap`. |

The review lists the effects below the arguments: each setting with its old and
new value, the names of changed parameters, and the starts that would be
cancelled or released. Times use the server's time zone. Effects describe the
schedule when the proposal was created. If you omit `expected_pending`, starts
that join the queue later are cancelled too.

Unknown fields, wrong types and callers without the `view`, `run` and
`schedule` grants are refused at the same point. No proposal is created and no
approval is spent. Read the schedule and propose the change again. The old
proposal cannot be corrected, because an approval covers exact arguments.

Saving repeats the checks under the schedule lock. It can still be refused
after the approval is spent, for example if a start becomes due at that moment,
the times are invalid or the pipeline plan no longer loads. Omitting
`expected_pending` skips the queue check, so waiting starts can be cancelled
without a comparison.

### Retry a start or dismiss a gap

Two requests in `input` leave the settings, waiting starts and `revision`
unchanged, so an active backfill continues:

- `"check_now": true` ends the wait before the next retry. The scheduler still
  runs every check, then can start the oldest waiting run.
- `"review_gap": [FIRST, LAST]` dismisses the `coverage_gap` warning after you
  check the destination. Copy both minutes from `queue.coverage_gap`. It does
  not run the missed minutes. Use a [backfill](backfill.md) for that.

Send them with the current `enabled`, `times`, `days`, `calendar`,
`parameters` and `revision` from `settings`, without `acknowledge_minute`:

```json
{"action":"schedules.set","pipeline":"daily_sales","input":{"revision":7,"enabled":true,"times":["08:00"],"days":[1,2,3,4,5],"parameters":{},"check_now":true}}
```

Any other schedule change in the same call is refused. If the start already ran
or the gap grew during the review, the approved call is refused without
spending the approval. In recovery mode, only pauses can be proposed.

## What an approval covers

- **Exact arguments.** Any difference is refused and leaves the proposal intact.
- **15 minutes from the proposal.** Approving does not extend the deadline.
- **One attempt.** The approval is spent before the change starts. If the
  change then fails, or the connection drops, check whether it ran before
  proposing it again.

Up to 20 proposals can be open per project, each up to 1 MB. They are stored
in a private file next to the local run history and contain the submitted
source and parameters until the next approval operation after they expire.

## Limits

- Approval covers the MCP tools only. Studio, its HTTP API and the CLI still
  act directly. An agent with a shell under the server's account, or a team
  token it can send to `/api/operate`, can avoid the gate. Run agents under
  a separate account and expose only `/mcp` to them.
- The terminal check prevents accidental scripting. It does not prove that a
  person typed the answer.
- A proposal does not identify who requested it. Another caller with the ID,
  the same arguments and sufficient permission can use the approval.
- For local files, `runs.start` is not tied to a source version. Code can
  change between approval and start. In Git mode the revision is part of
  the arguments.
- An approved schedule keeps starting runs without further approval.
- Hosts that do not share the state directory do not share proposals.
