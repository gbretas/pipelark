# Resume a native Python run

Use a checkpoint for a manual run that can continue from its last completed
block. A new worker restores the outputs still needed by later blocks and
the shared `context`. It skips the completed blocks, including their module
code and `@test` checks. Recovery always requires a separate invocation.

## Start a batch

Use an updated controller and worker. Older binaries can ignore the setting
and run the entire pipeline. Choose a trusted **local native Python worker**
and an existing absolute directory owned by its service account, with mode
`0700`, outside the project and Git checkouts. Use dedicated persistent
storage per project and environment with directory locks, atomic replacement
and file and directory sync.

Set `PIPELARK_CHECKPOINTS` on the worker for one command. The map uses the
exact pipeline ID. Omitted pipelines run normally. Choose a unique `batch`
for the immutable input snapshot, using 1–80 letters, digits, underscores
or hyphens. Pin that snapshot in the pipeline's own inputs as well.

```sh
PIPELARK_VARIABLES='{"snapshot":"sales-20261230"}' \
PIPELARK_CHECKPOINTS='{"daily_sales":{"directory":"/var/lib/pipelark/checkpoints","batch":"sales-20261230"}}' \
pipelark run /srv/pipelines daily_sales
```

The worker reserves `daily_sales.sales-20261230/` exclusively and locks it
for the run. Starting that batch again without `resume` fails, even after
success. Keep these settings out of long-lived services. Scheduled starts
with checkpoints are rejected. `pipelark local` clears the setting and a
controller's environment does not configure an SSH worker.

## Resume after a failure

1. Stop new starts and confirm the old worker and any external writers have
   stopped. Match the last recorded `partition` in the batch's private
   `state.json` with [run history](history.md). Inspect only the fields you
   need. The file can contain sensitive data.
2. Check `completed` (the number of confirmed blocks) and `pending`. When
   `pending` is null, supply the recorded partition as `resume` and omit
   `retry_after_review`. A fully completed batch cannot resume.
3. If `pending` names a block, [reconcile its effects](reconciliation.md#before-replaying-a-write)
   first. A failure, timeout or missing confirmation can follow a successful
   write, even in a loader or a check. Keep the run on hold if delivery is
   uncertain, partial or already complete. Only authorize a retry if you
   have verified it is safe to execute the entire block again.

For example, after confirming that the interrupted `normalize` block was
read-only, use its exact ID and the previous partition. Keep the batch,
source and variables unchanged.

```sh
PIPELARK_VARIABLES='{"snapshot":"sales-20261230"}' \
PIPELARK_CHECKPOINTS='{"daily_sales":{"directory":"/var/lib/pipelark/checkpoints","batch":"sales-20261230","resume":"pipelark_123_456","retry_after_review":"normalize"}}' \
pipelark run /srv/pipelines daily_sales
```

The new execution gets its own history entry and `execution_partition`.
Restored blocks count as completed without a new attempt. Before entering
any block, the worker persists the new partition and pending block ID.
The previous authorization then expires. Only after the block, checks and
output handling succeed does the worker persist the next position, clear
`pending` and acknowledge completion. There is no option to mark an
unconfirmed block successful.

## What a checkpoint covers

- The worker compares the pipeline, batch, project and environment settings,
  Git revision (or canonical local project path), both metadata files,
  ordered plan, compiled block sources and merged variables. Git mode
  requires a controller that supplies the revision. Keep imported helpers,
  dependencies, external data and worker settings fixed. The worker cannot
  detect arbitrary changes to these inputs.
- Use Python blocks with `shared` or `copy` outputs. Mixed languages, Parquet,
  automatic transfers and artifact uploads are excluded. Keep state between
  blocks in outputs or `context`. Leave other variables unchanged. Process
  globals, open files and side effects in imported modules cannot be restored.
- The live outputs and context must fit in a 64 MiB JSON checkpoint. Use
  plain lists, dictionaries with string keys, strings, finite numbers,
  booleans and null. DataFrames, custom objects, repeated references to the
  same container and cycles cannot round-trip. A failed save stops the run.
  The last durable pending marker still requires review.
- Checkpoints contain plaintext data. Keep secrets out of outputs and
  context. A checksum detects corruption, and anyone with write access can
  replace the data. The final record drops the live outputs and context.
  No automatic expiration runs. Protect backups and any temporary files left
  by a crash under the same retention policy.

Missing, stale or damaged state blocks recovery. Never delete a batch,
change its name, roll back storage or disable checkpoints to bypass a hold.
Those actions can allow a full replay. Keep destination-side deduplication
keys stable across attempts. Checkpoints cannot guarantee exactly-once delivery.
