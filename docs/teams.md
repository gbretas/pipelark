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
| `publish` | Push a tracked block to the configured branch. Include `view` and `edit` for every pipeline sharing it. |
| `edit` | Save changes to a visible pipeline's blocks. Include `view`. |
| `run` | Start and cancel runs of a visible pipeline. Include `view`. |
| `schedule` | View the queue and manage schedules and saved defaults. Include `view` and `run`. |
| `create` | Create a pipeline with an exact ID listed in the group. Include `view` to see it afterward. |

Names and IDs match exactly. There are no wildcards or implicit grants.
Git sync disables creation. Publishing existing blocks also requires
`PIPELARK_GIT_WRITE=1` and the `publish` action. When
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

Start one native Studio instance on macOS or Linux. Give each workspace
a dedicated, private directory on persistent local storage outside the
project. Studio locks the directory while running and replaces the schedule
file atomically. A second scheduler using the same directory cannot start.
Studio refuses to start if group or other users have any access to the
directory or the schedule file. Use modes `0700` and `0600`.
Keep the same path and time zone across restarts.

```sh
mkdir -p "$HOME/.local/state/pipelark/sales"
chmod 700 "$HOME/.local/state/pipelark/sales"
TZ=America/Sao_Paulo \
PIPELARK_SCHEDULE_FILE="$HOME/.local/state/pipelark/sales/schedules.json" \
pipelark dev --cwd ./sales-demo
```

With team access enabled, grant `view`, `run` and `schedule` together.

Choose one recurrence per pipeline. Use the same settings in the CLI and
MCP with `schedules.set`. Read the current revision with `schedules.get` first.

| Repeat | Fields in settings |
| --- | --- |
| Daily | `"days":[0,1,2,3,4,5,6]`, omit `calendar` |
| Monday to Friday | `"days":[1,2,3,4,5]`, omit `calendar` |
| Monthly on the 29th | `"days":[],"calendar":{"kind":"monthly","day":29}` |
| Last day of each month | `"days":[],"calendar":{"kind":"last_day"}` |
| Every other day starting January 3 | `"days":[],"calendar":{"kind":"interval","every":2,"start":"2027-01-03"}` |

A fixed date (1–31) skips months without that date. Last day follows the
actual month length, including leap years. Intervals count 1–65535 local
calendar days from the inclusive start date. Pausing does not shift the
anchor. No rule creates backfills before activation. Upgrade all controller
roles before using calendar rules. Older versions reject the new field.


Use **Run → Set schedule** to choose a recurrence, up to 24 daily start times
and non-secret defaults. Choose **Edit fields** to add text, numbers,
booleans or nested JSON. **Apply fields** updates the draft. Choose
**Save changes** to persist the schedule, or use the same field editor in
**Run variables** for one run only. Values such as identifiers with leading
zeros should use Text. Saved values are stored as plain
JSON and apply to scheduled and manual Studio runs. One-run variables take
precedence. In a local workspace, queued starts use the files on disk at dispatch time.
With Git sync enabled, each start takes an isolated snapshot of the accepted
commit when a worker slot is available. Local edits are excluded. If no
accepted snapshot is available, the start stays queued until recovery or
expiry. A failed fetch may leave the previous accepted commit available.
Check the revision in History before reconciling output. Use a dedicated
schedule file for each workspace and branch.

In combined mode, **Pause** waits for any start decision in progress and cancels pending
starts. Use **Stop run** to request termination of an active partition. In [split mode](executors.md#separate-web-scheduler-and-executor-services), retry a busy schedule edit after reloading the latest revision. Changing the times,
recurrence or defaults also clears pending starts, including any that came
due since the last pass. Edits and resumes take
effect from the next minute. A new active schedule includes the current
minute. A paused schedule never accumulates work.

Expand **Pending starts** to review waiting times in UTC. Studio checks
the list before clearing it. If the queue changed, reopen the schedule
and review it again. CLI and MCP clients can pass `expected_pending` in
`schedules.set` using the exact `queue.pending` array from `schedules.get`,
including an empty array. Omitting it keeps the previous behavior.
Recovery mode compares the stored queue only, since its scheduler is stopped.

Schedules outlive the operator who saved them. Pause before revoking a team
grant. Scheduled runs do not inherit individual notification recipients.
The scheduler requires native Pipe Studio on macOS or Linux.

### Queue limits and recovery

- Studio checks again five seconds after each pass. It persists the last
  minute checked and the waiting starts together. On restart it scans
  unprocessed minutes within the last 24 hours, including the current
  minute. Older files without a cursor start at the current minute.
- Studio matches server-local dates and times. Each Unix minute is a
  distinct slot. A skipped local time has no slot and a repeated time
  during a daylight saving transition can run twice.
- Each pipeline holds up to 24 starts, oldest first. The workspace holds
  up to 1,024. Waiting starts expire at 24 hours. When full, Studio drops
  new arrivals. It considers one start per pipeline and up to 64 pipelines
  per pass, prioritizing those least recently attempted.
- Scheduled and manual runs share [run slots](executors.md#one-controller-and-three-worker-services).
  A busy slot or a running pipeline leaves the start pending. If capacity
  changes during dispatch, a `409` conflict returns the start to the queue. A `507` during claim
  preparation keeps the start pending with increasing retry delays and a
  preflight alert. Restore claim storage before using **Check now**. Manual requests still return conflicts directly.

**Interrupted scheduled runs require review starting in Beta 5.**
Before dispatch, the scheduler removes the minute from the queue and
persists it as `last_uncertain`. It keeps that marker until it observes
a terminal outcome allowed by the policy below. If the controller dies, later
scheduled starts stay queued and manual starts through Studio return
a conflict for this pipeline. Other pipelines continue. Queue limits and
expiry still apply. Configure the [direct CLI](cli.md) with the same schedule
file to enforce the hold outside Studio.

1. In **Schedule**, look for **Review required**. With a schedule file,
   a local supervisor holds the pipeline lock and stops the worker process
   group when it detects controller loss. Writes can still commit before
   detection. Check for detached processes and remote workers separately
   and stop any remaining work before reconciling the destination.
2. Choose **Check history** to see recent partitions for this pipeline
   and the held UTC minute. Match each partition to committed writes at
   the destination. A failure or an empty history cannot rule out a write.
   Reconcile partial results first. Return to the run tab to review the hold.
3. Choose **Confirm review**. This never retries the interrupted minute.
   Later queued starts may run immediately. To keep the schedule disabled,
   pause it before confirming. Pausing clears waiting starts.

From the CLI, run `pipelark studio schedules.get daily_sales`. After review,
copy its current `settings` object and add `acknowledge_minute` equal to
the exact integer from `queue.review_minute`. Include `expected_pending` with
the complete `queue.pending` array, even when empty. If that list has changed,
read the schedule and review it again. Older clients that omit this field
only check the revision and held minute when releasing. Pass the object as
`{"input": ...}` on stdin to `pipelark studio schedules.set daily_sales --input`.
MCP uses the same input with action `schedules.set` and the pipeline ID.
Studio rejects stale revisions, mismatched minutes and runs it can still
detect as active. Never automate acknowledgment on restart.

**After a storage network failure**, the old controller can lose its file
lock while a worker keeps writing over a separate network. An available
lock or empty destination at one instant cannot prove that writer stopped.

1. Keep the minute on hold. Identify the previous controller and all workers,
   including detached processes and remote jobs.
2. Shut them down or deny their writes at every destination. Verify that
   open sessions and submitted jobs cannot still commit.
3. Reconcile each destination against the scheduled minute, partition and
   last committed watermark. Check partial writes before any backfill.
4. Confirm only one controller owns the schedule before releasing the hold.
   If the old writer cannot be isolated, leave the hold in place.

**Protect pipelines that can leave partial writes (Beta 7).**
In **Edit schedule**, select **Require review after failure or cancellation**.
For CLI or MCP, set `hold_on_failure` to `true` in the settings returned by
`schedules.get` and submit them through `schedules.set`. Use this for exporters
that append rows or call external services. An operator needs to be available
to reconcile the destination before queued work expires.

- The policy applies at admission. A failed or cancelled scheduled run
  keeps the same hold as a controller interruption. Success clears it.
  Disabling the policy never releases an existing hold.
- Existing schedules default to off. When off, a reported failure or
  cancellation releases the queue even if some writes succeeded. Omitting
  the field preserves its current value. Send `false` to turn it off.
- Manual runs do not create holds. No mode rolls back writes or retries
  the failed minute. This guard cannot infer missing markers from older runs.

Before downgrading to Beta 6, stop all schedule writers, reconcile holds
and preserve a backup. Older binaries reject the new field. Use a compatible
copy with `hold_on_failure` removed and keep schedules paused until review.

- If the clock moves back, Studio waits until it passes `checked_through`
  instead of repeating minutes. If the clock had run more than 24 hours
  ahead, correct it, then pause and resume the schedule. Check History first:
  minutes already used while the clock was ahead can run again.

### Reconcile a delayed start

History records the original `scheduled_minute` (Unix minutes) on start
and terminal events. Pipe Studio shows this as **Scheduled for** in UTC.
Match the pipeline and minute to the queue, then use `partition` to look
up the write at the destination. Manual and older events have no scheduled
minute. The event timestamp records when the worker was started or finished,
which may be later than the scheduled minute.

In source builds after Beta 10, the scheduler checks retained history at
startup before dispatching. For each pipeline it finds the latest scheduled
minute in the 24-hour window. A queued minute at or before that point
enters **Review required**, even when retention removed its own events.
The queue runs in order, so an older pending minute may indicate a stale
restore. It does not prove the delivery happened. Check the destination
for each held minute. Confirming review skips that minute without rerunning it.
If the history check fails, dispatch waits and retries every five seconds.

After startup, scheduled runs also require confirmation of the start
record before worker dispatch. If recording fails, the worker does not
start and the scheduled minute stays in **Review required**. If the final
record cannot be confirmed, the worker may already have committed its
output. Studio preserves the worker result in live status and holds the
minute for review even when `hold_on_failure` is off. The hold blocks
later scheduled and Studio starts for that pipeline across restarts.

Restore history access and check the destination before acknowledging the
minute. Acknowledgement skips the held minute. Arrange a separate backfill
only if the destination shows a missing delivery. Direct CLI runs that use the same
`PIPELARK_SCHEDULE_FILE` respect the review hold and share the per-pipeline
lock with Studio. They do not consume queued minutes or inherit team
permissions. Without that shared file and working filesystem locks, the
CLI cannot see the hold. Coordinate independent writers separately.

Before launching a scheduled worker, the scheduler also records the minute
in a private `.pipelark-minutes-<pipeline>` file next to the schedule. This
survives history cleanup and replacement of the schedule JSON alone. On
each admission it trims minutes outside the 24-hour catch-up window. A
repeat, an unreadable record or a failed save keeps the minute on hold.
A record means the worker could have started. Verify the actual delivery.

Back up the entire schedule directory, including hidden files. Preserve
newer minute files when restoring an older queue. A missing file counts as
empty. Older releases did not record minutes separately. Restoring both
the schedule directory and history to a point before a write can hide it.
Restore with the scheduler stopped and reconcile against the destination
in recovery mode before resuming. Keep destination-side duplicate protection.

If history and minute files both rolled back, stop the old writer and record
the last minute it could have started work, in Unix minutes (epoch seconds
divided by 60, rounded down). On the replacement scheduler or combined
controller, set `PIPELARK_REVIEW_THROUGH_MINUTE` to that fixed number before
resuming. Keep it across restarts until reconciliation finishes. The value
must be positive and cannot be in the future. Do not recompute it on boot.

This optional cutoff applies to every pipeline. It holds each pending minute
through that value for review, including catch-up minutes. More recent
retained history still takes precedence. Check each destination before
acknowledging. Later work can proceed after the holds clear. The cutoff
does not stop manual runs, restore expired slots or detect an unannounced
rollback. Use recovery mode when the old writer's stopping point is unknown.

After Beta 9, native blocks can also use the
[original scheduled minute](languages.md#stable-keys-for-scheduled-writes-after-beta-9)
to deduplicate a replay after restoring an older queue snapshot.

**Check history** searches retained events for the pipeline and minute
before applying the 50-event limit. For the same lookup through Studio CLI,
replace the example number with `queue.review_minute`.

```sh
printf '%s\n' '{"input":{"scheduled_minute":30000000}}' | pipelark studio runs.history daily_sales --input
```

With Studio operations enabled, MCP Code Mode accepts
`{"action":"runs.history","pipeline":"daily_sales","input":{"scheduled_minute":30000000}}`.
Filtering the JavaScript `history` snapshot alone only searches recent events.
Neither lookup recovers events removed by retention.
A start without a terminal result can mean an interrupted controller or
a lost history write. A failed run can already have committed data. Confirm
the actual destination state in both cases before rerunning.

### Inspect a schedule

Send `GET /api/schedule/{id}` with `X-Pipelark: 1` and the same team
credentials as Studio. The response includes `settings`, `zone` and a
read-only `queue`. For updates, send only `settings` with its current
`revision` to the same URL using `PUT` and `Content-Type: application/json`.
Queue activity leaves the settings revision unchanged. `settings.last`
tracks the last matching minute, even when the queue was full.

| Queue fields | Meaning |
| --- | --- |
| `depth`, `pending`, `checked_through` | Count, waiting Unix minutes and last minute scanned. |
| `last_attempt_at`, `last_status` | Most recent dispatch attempt in Unix **seconds**, including failed worker checks. The HTTP status is null when there was no response. |
| `preflight_error`, `retry_at` | Reason the worker check failed and next eligible attempt in Unix seconds. Retry delays double from 30 seconds to 15 minutes. The first failure opens an incident and triggers configured alerts. |
| `last_accepted`, `last_rejected` | Most recent scheduled Unix minute for each outcome, or null. A `202` confirms admission only. |
| `last_uncertain`, `review_minute` | The outstanding minute and the minute requiring operator review. During execution only the first is set. |
| `coverage_gap` | Envelope of unreviewed intervals outside the recovery window, in inclusive Unix minutes. Check the destination before backfilling. Gaps over seven days may include no scheduled starts. |
| `dropped`, `cancelled` | Cumulative expired or overflowed starts, and starts cleared by a pause or edit. Minutes outside the recovery window are never scanned or counted. Configured alerts report drops at most once every six hours per pipeline while the scheduler stays up. |
| `unsaved` | The workspace has a pending storage write. Studio stops dispatching until a save succeeds. Check stderr, permissions and free space. |

The file contains both configuration and live queue state. Back it up
with Studio stopped before upgrading. Older versions that reject unknown
fields cannot read the new queue. Restoring an older copy can replay slots
already processed. Reconcile external writes before restoring or downgrading.

## Recheck a worker or dismiss a reviewed gap

With schedule and run permissions, use **Check now** to end a worker retry
delay. The next scheduler check can start the queued run immediately.
**Mark as reviewed** clears the displayed gap after you reconcile deliveries.
It does not replay or cancel any runs.

From CLI or MCP, read `schedules.get` and send the unchanged settings to
`schedules.set` with either `check_now: true` or `review_gap` set to the
exact pair from `queue.coverage_gap`. Both operations preserve the schedule
revision. Refresh after a conflict and check the current queue before acting.
