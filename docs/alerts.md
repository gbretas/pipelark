# Run alerts in Pipe Studio

Send workspace alerts to one email address, one phone number or both.
Each message identifies the pipeline, run partition and last known block
when available. It ends with the UTC time when Studio queued the alert,
because retries or a restart can delay delivery. Keep sensitive data out of
these identifiers. Alerts omit run variables, block output, exception text
and logs.

| State | What to check |
| --- | --- |
| `failed` | Open History for the partition and check which writes completed before retrying. |
| `cancelled` | Optional. Verify any writes made before the stop was confirmed. |
| `stalled` | No block progress was reported for the configured interval. A long block can still be healthy. Check the worker before stopping it. |
| `unknown` | Studio shows this in the dashboard when a controller disconnects. Check the worker and destination before retrying. |
| `preflight` | A scheduled run is waiting because a check failed before start. Review `preflight_error` in the [schedule queue](teams.md). One notice per incident. |
| `rejected` | A scheduled minute was refused at admission and skipped. Nothing started. One notice per incident. See below. |
| `expired` | A scheduled run waited 24 hours and left the queue without starting. See below. |
| `backfill_stopped` | A backfill stopped before confirming its next run. Check the batch reason under **Backfill** before starting the remaining minutes. |
| `held` | Scheduled starts for the pipeline are on hold until someone reviews the last scheduled run. See below. |

`preflight`, `rejected`, `expired` and `backfill_stopped` have no run to open, so their
partition is `not_started`. For `held` it is `unconfirmed`, because the run may
have started. These five never include the error, host or scheduled minutes.

The controller sends one stall warning per block and a separate alert if
the run fails. A disconnected controller cannot send its own warning.
An alert does not cancel or retry a run. These destinations apply across
the workspace, independently of [team notifications](teams.md#route-run-notifications).
Choose recipients authorized to see identifiers from every pipeline.

### Rejected scheduled runs

A rejection happens before any block runs, for example when the pipeline was
renamed or its plan became invalid. Unlike `preflight`, the minute leaves the
queue and is not retried. The schedule stays enabled, so later minutes can be
skipped too. If the notice could not be queued, the next rejection retries the notice.
Once queued, another notice requires an accepted start or a schedule save.

1. Read `queue.last_rejection_reason` and `queue.last_rejected` in
   `schedules.get`, or the last rejection under **Schedule** in Pipe Studio.
2. Fix the pipeline or controller setting. Pause the schedule if the fix will
   take time.
3. Preview a [backfill](backfill.md) from the first missed minute. Rejected
   minutes do not start on their own.

### Expired scheduled runs

During a long worker outage, a frequent schedule can lose a run every
minute. Each controller process queues at most one `expired` notice per
pipeline every six hours, so one message can stand for many runs. A
controller restart resets that interval. If the notice cannot be queued,
the next expiry tries again.

1. Compare `queue.dropped` in `schedules.get` with its earlier value. It is
   cumulative and also counts starts rejected by a full queue.
2. Fix the cause shown in `queue.preflight_error`. It can be empty when the
   queue has cleared or the runs were waiting for a free slot.
3. Preview a [backfill](backfill.md) for the missed interval. Expired runs
   do not start on their own.

### Schedules on hold

A controller that stops during a scheduled run leaves its result unconfirmed.
With **Require review after failure or cancellation**, a run that ends that way
also holds the schedule. The scheduler checks for holds after startup and while running.
It queues a `held` notice and records the minute to suppress repeats on restart. Later scheduled starts stay queued and expire after 24 hours, and
manual starts are refused, so review the hold promptly.

1. Stop leftover workers and sessions that can still write.
2. Open **Schedule** in Pipe Studio and compare **Check history** with the
   destination. An empty history does not rule out a write.
3. Reconcile partial results, then choose **Confirm review**. This skips the
   held minute, and later queued starts may run immediately.

For CLI and MCP steps, see
[Queue limits and recovery](teams.md#queue-limits-and-recovery).
Never confirm a review automatically in response to this notice.

### Cancellation notices

Enable **Notify on cancelled runs** in Pipe Studio or send
`notify_cancelled: true` with the required fields in `alerts.set` via
CLI or MCP. It defaults to false. Omitting it on update keeps the current
setting. A stop request alone does not send a notice. The controller
queues one event when a Studio run ends as cancelled. An unconfirmed
remote stop that ends as failed uses the failure path instead.

Before rolling back to a build without this setting, drain pending
cancellation notices and remove the `notify_cancelled` key from the file.
Older controllers reject unknown keys, even when the value is false.
Drain `preflight`, `rejected`, `expired`, `backfill_stopped` and `held` notices
too. Beta 13 cannot deliver them and marks them exhausted after five attempts.

During migration, compare each Mage callback with the actual action you
need. These notices do not run callback code, capture custom snapshots
or recreate a Slack thread. Keep the original schedule paused during
a handover and check for overlapping team notifications.

For a durable copy of run metadata, see the optional
[PostgreSQL to ClickHouse exporter](agent-storage.md#export-terminal-events-to-clickhouse).
Keep notification delivery and business callbacks separate from analytics.

## Configure delivery

1. Save the JSON below in a private directory outside the workspace and
   Git repositories. Use a regular file with mode `0600`. Replace the
   sample values and omit any unused channel.

```json
{
  "stall_seconds": 900,
  "notify_cancelled": false,
  "smtp": {
    "host": "smtp.example.org",
    "port": 587,
    "tls": "starttls",
    "user": "alerts@example.org",
    "from": "alerts@example.org",
    "to": "ops@example.org"
  },
  "sms": {
    "account_sid": "AC00000000000000000000000000000000",
    "from": "+12025550100",
    "to": "+12025550101"
  }
}
```

2. Mount a separate private file for each enabled channel. Store the SMTP
   password and Twilio Auth Token as single lines of printable ASCII. A final
   newline is optional. Keep the values out of JSON, command arguments,
   project files and run variables.
3. Set absolute paths on the Studio service before starting it. For example,
   with both channels enabled, run the following as the service account.

```sh
export PIPELARK_ALERTS_FILE=/var/lib/pipelark/private/alerts.json
export PIPELARK_SMTP_PASSWORD_FILE=/run/secrets/smtp-password
export PIPELARK_TWILIO_TOKEN_FILE=/run/secrets/twilio-token
pipelark serve /absolute/path/to/project
```

For an internal SMTP relay, set `PIPELARK_SMTP_CA_FILE` to the absolute
path of a trusted, read-only PEM CA bundle on the controller. This replaces
the default trust roots for SMTP only. The relay hostname must match its
certificate. Missing or invalid bundles fail email delivery before login.
Leave it unset to use system roots. Twilio always uses its own default TLS
context.

Use an integer from 1 to 604800 for `stall_seconds`. With
`PIPELARK_ALERTS_FILE` unset, the progress warning uses 900 seconds and
direct delivery is off. To change only the threshold, set `stall_seconds`
and omit both channels.

SMTP requires authentication and one plain email address per field.
Use `starttls` for a required TLS upgrade or `tls` for TLS on connection
(commonly port 465). The sender checks the server certificate in both modes.
For [Twilio SMS](https://www.twilio.com/docs/messaging/api/message-resource),
use an SMS-capable sender and international numbers with `+` and 8–15 digits.
Messages go to `api.twilio.com` over HTTPS. Provider charges may apply.

## Operate and troubleshoot

In single-operator Studio, you can change the interval and existing
destinations in the UI. The service needs write access to the configuration
directory to replace the JSON file. With [team access](teams.md) enabled,
manage these settings through the operator file. Restrict who can modify
the file or its directory. The SMTP host receives the SMTP credentials.
As with other [secrets](secrets.md), use trusted blocks and separate OS
identities where workloads must be isolated.

## Delivery and recovery

Studio queues alerts in a private `*.alerts.json` file
under the [history directory](history.md), even with PostgreSQL history.
Mount persistent state on every sender. Split processes sharing the same
queue need working file locks, atomic replacement, the same canonical
workspace path and matching delivery settings. Recovery mode does not send.
The queue holds event identifiers, a destination fingerprint and retry state.
It contains no recipient addresses, passwords, tokens or block output.

The sender attempts delivery up to five times. The earliest retry times
are 15 seconds, one minute, five minutes and 15 minutes after the preceding
attempt started. A confirmed success removes that channel from retries.
The first attempt sends email and SMS together. If neither is confirmed,
later attempts send and record each channel separately, so a slow SMTP host
cannot keep repeating an SMS that Twilio accepted. That first SMS can still
arrive twice. Automatic email retries keep the same `Message-ID`, so some mail
systems hide the duplicate. A manual **Retry** uses a new one. The controller
log names the channel that failed.
If a controller dies after sending but before recording the result, a
recipient may receive a duplicate. A timeout also leaves delivery uncertain.
Check the partition before taking action. Changing channel settings blocks
old messages from going to a new destination. The retry budget still applies.

Check **Delivery queue** in Studio or `alerts.get` through the authorized
CLI or MCP client. Review the provider receipt for each exhausted notification
before selecting **Retry**. A duplicate is possible if the provider accepted
the message but the response was lost.

For a terminal session, copy the ID from `queue.exhausted` and run the
following commands against the same Studio.

```sh
pipelark studio alerts.get
printf '%s\n' '{"input":{"id":"REPLACE_WITH_ALERT_ID"}}' | pipelark studio alerts.retry --input
```

MCP operators can submit `alerts.retry` with the same `input` through
Code Mode. The action starts a new retry cycle for the outstanding channels
only. It replaces the ID to prevent reuse and never starts the pipeline.
A changed destination, a pending notification or a busy sender prevents
the retry. Team clients and recovery controllers cannot trigger delivery.

Monitor stderr independently for disk and queue failures.
At 1,000 entries, including exhausted ones, new alerts are rejected and
logged. To clear exhausted entries, stop all senders, back up the private
queue, investigate undelivered events and remove only records with
`attempts >= 5` from the JSON array. Preserve mode 0600 and restart.
A restored backup can contain old alerts. Check the queue before resuming.

Provider acceptance does not guarantee receipt. The Python sender uses a
five-second socket timeout and a twelve-second controller deadline. Code 1 means SMTP failed,
2 means SMS failed, 3 means both failed and 4 means invalid input.

For an offline check from the source checkout, run
`python3 -I -B -S tests/stress_alerts.py`. It replaces both transports
with local simulations and uses temporary dummy credentials.
