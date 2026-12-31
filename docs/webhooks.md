# Trigger a pipeline by webhook

Pipe Studio can accept an authenticated, empty HTTP POST for a specific
pipeline. The route is absent by default and in recovery mode. The scheduler
role has no HTTP listener.

## Enable on a trusted controller

1. Configure [team access](teams.md). Create a separate sender identity
   with only `view` and `run` grants on the intended pipeline IDs in this
   environment. Mount the policy outside the project, set
   `PIPELARK_ACCESS_FILE` and `PIPELARK_ENVIRONMENT`, and store only the
   token digest in the policy. Have the sender read the bearer token from
   its secret manager at delivery time.
2. Create a private, persistent directory outside the checkout. Dedicate it
   to one project and environment. The Studio service account needs read
   and write access. Use a filesystem supporting exclusive file creation
   and directory sync. Preserve it across updates, restores and restarts.
3. Set both variables on the controller and restart Studio. A partial
   configuration or missing access policy prevents normal startup.

```sh
export PIPELARK_WEBHOOK_PIPELINES=daily_sales,weekly_sales
export PIPELARK_WEBHOOK_DIR=/var/lib/pipelark/webhook-claims
```

Keep Studio private. Expose only the required webhook paths to the sender
through a TLS proxy with rate limits. Preserve the Studio loopback Host
header (for example `127.0.0.1:7788`). The bearer has regular Studio run
permissions, so exposing other routes could allow manual starts outside
webhook deduplication. Restrict access to the backing controller.

## Request

Send a stable, unique event ID for each logical delivery. Reuse it for
every retry, including after a timeout. Each ID accepts 1–128 ASCII
letters, digits, periods, underscores, colons or hyphens. Namespace IDs
by producer when several senders share a pipeline. Keep secrets out of
IDs and redact authorization headers in proxy logs.

```http
POST /api/webhooks/daily_sales HTTP/1.1
Host: 127.0.0.1:7788
Authorization: Bearer <sender-token>
X-Pipelark: webhook
Idempotency-Key: billing.batch-123
Content-Length: 0

```

In Git mode also send `X-Pipelark-Revision` with the full approved active
commit SHA. Omit it for local projects. Cookies and payloads are rejected.
The run inherits the same defaults, permissions, concurrency limits and
review holds as a manual Studio start. Disable any overlapping external
or time-based trigger before enabling a sender. Pausing a time-based
schedule alone does not disable manual starts or webhooks.

## Delivery and recovery

- **202** returns the pipeline, partition and revision. Save this receipt
  and check History for the terminal outcome.
- **409** starting with `Event already claimed` means an earlier request
  reserved the ID. The rest of the message tells you what to do next:
  - `Started partition …` is the run that this event started. Find that
    partition in History. If it has no terminal outcome and is no longer
    active, the run was interrupted. Check the destination.
  - `Start not confirmed` means no receipt was saved. The first request may
    still be in progress, so retry once with the same ID. If the message
    persists, reconcile active runs, History and the destination.
    Claims created before receipts were introduced also report this.
- **409** with any other body started nothing. Decide from its text:
  - `This pipeline is already running`: back off and retry with the same ID.
  - `Scheduled start in progress or awaiting review`: check the schedule in
    Studio. If it needs review, retries keep failing until someone resolves it.
  - Empty: another controller may be running this pipeline or changing the
    project. Back off, and check active runs if it persists.
- **429** means capacity is busy. Back off and retry with the same ID.
  Webhook events do not enter the time-based schedule backlog.
- **503** with a `Retry-After` header means Studio is restarting and this
  request started nothing. Wait at least that many seconds, then retry with
  the same ID. A long `PIPELARK_DRAIN_SECONDS` can require several retries.
  Events already claimed still return their 409 receipt during shutdown.
- **503** without `Retry-After` is a controller or storage failure. Investigate
  before retrying.
- **No response**, or a gateway error from the proxy, can happen once Studio
  stops. The outcome is unknown. Retry with the same ID after it returns: an
  earlier start is reported as `Event already claimed`, never repeated.
- **412** means the expected revision differs. Review the new revision.
  For other failures, investigate before retrying with the same ID.

The controller persists one claim per pipeline and event ID before
dispatch, then saves the 202 receipt in it. A sender that disconnects or
times out after the claim begins does not interrupt the start. Retry with
the same ID to get the partition. A rejected admission can release the
claim. A controller crash between claim and dispatch can leave an
unexecuted claim, and a crash just after dispatch can leave a started run
without a receipt. Both report `Start not confirmed` and never start again
automatically. Even a successful start can leave a partially written
destination. Never issue a fresh ID merely to bypass a previous claim.

Each claim uses one file named after the SHA-256 digest of the pipeline
ID, a zero byte and the event ID. It holds the pipeline, partition and
revision, never the event ID or token. Claims have no automatic expiry.
Monitor available inodes and retain claims for the full replay horizon.
If claim storage is lost or rolled back, keep delivery disabled until
you reconcile it with the sender and destination. Use idempotent writes
at the destination as well.
