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
