# Release and migration gates

The GitHub prerelease identifies a source revision. It does not authorize a
production cutover. Record the candidate SHA and attach evidence for that
same SHA. Keep private pipeline IDs, credentials and production outputs out
of public reports.

## Beta candidate

1. Build from a clean checkout and verify the CLI, Studio and MCP report the
   expected version. Check the lockfiles, Conventional Commits and CI for
   that commit. Document optional SDKs separately from native prerequisites.
2. Exercise an isolated schedule across a worker-capacity conflict, pause,
   resume and restart. Account for each scheduled minute as executed, queued,
   skipped or unresolved. Never silently repeat a write after an ambiguous
   crash. Confirm that a viewer cannot change the schedule.
3. Confirm that a missing secret alias fails without disclosing its value.
   Validate optional warehouse connections with a disposable dataset and a
   cost cap before advertising them as supported in a production deployment.
4. Verify one successful run, one failure and one cancellation in the editor
   and in the agent's authorized history. The History panel calculates P95
   by nearest rank over visible terminal runs for the selected pipeline,
   including failed and cancelled runs. A partial history window cannot
   establish an availability target.
5. Document unsupported Mage settings and the exact steps for reverting
   the candidate. Publish known limitations alongside the release.

## Production cutover per pipeline

- Inventory the live schedule separately from Git. Record timezone, daylight
  saving behavior, backfills, inputs, secrets, callbacks, retry limits,
  dependencies and the watermark that identifies the last committed output.
- Replay the same representative input snapshots in both engines against
  separate disposable sinks. Compare schemas, keys, nulls, row counts,
  business totals, failure paths and side effects. Include empty partitions,
  late arrivals and corrections. Investigate every unexpected difference.
- Rehearse worker loss, database loss, duplicate delivery, credential
  rotation, cancellation and source rollback. Demonstrate restore from a
  backup and record the measured recovery time and data loss.
- Require an operator-approved service objective, monitoring, an on-call
  owner and an explicit cutover window. Protect access with TLS and isolate
  trusted worker identities. Confirm only one scheduler owns each partition.
- During an authorized handover, drain the previous writer, verify its last
  committed watermark and enable the new writer for the next partition.
  Reconcile the first committed output before migrating another pipeline.

## Rollback

Pause new starts and drain or explicitly reconcile in-flight work. Preserve
history, pending jobs, the accepted Git revision and downstream commit IDs.
Restore the previous known-good release and configuration. Confirm the
last successful partition directly at the destination before re-enabling
exactly one scheduler. Never infer that a failed worker made no writes.

## Development candidate evidence

Revision [6af1c4d](https://github.com/gbretas/pipelark/commit/6af1c4d1c2e2c32fdad27417fd9a27eef640a96b)
is a development build. Its CLI, Studio and MCP all report
`0.1.0-preview.1`. Use the commit ID to distinguish it from the preview tag.
The [CI build](https://github.com/gbretas/pipelark/actions/runs/52546814435)
and [commit checks](https://github.com/gbretas/pipelark/actions/runs/52546814406)
passed. The following observations used synthetic data.

| Scope | Observed result |
| --- | --- |
| Chromium on macOS | 20 editor scenarios passed, including typed parameters, stale saves across tabs, cancelling a run and opening a failed block from the overview. |
| Linux Studio image, no external network | 30 rounds of three concurrent runs, with success, failure and cancellation. Studio and MCP returned the same last 50 events. 628 checks passed with 1,078 concurrent history reads. |
| Git | Two disposable clones exchanged edits through CLI, MCP and Studio. A stale save and a remote conflict were rejected. A scheduled run used the accepted commit despite a modified working file. |
| Queue | A viewer could not modify the schedule. A busy worker left three starts pending. Two were cancelled by pausing, one of those schedules was resumed, and the remaining start ran once after restart. |
| Secrets | A missing reference failed the run. A separately mapped synthetic value was absent from stdout, stderr and history. |

These checks cover a single controller and local Git remotes. Hosted Git
authentication, cloud warehouses, restore under infrastructure loss and
output parity on representative production workloads remain unverified.
No production schedule should be moved on this evidence alone.

For a disposable evaluation, pause schedules, drain workers, stop Studio and
preserve a copy of the state directory and schedule file. Restore the previous
binary with its matching pre-upgrade state in a separate workspace. The
preview tag predates the durable queue. Reconcile pending and uncertain
starts before enabling a scheduler. Never run both controllers against
the same project inputs during rollback.
