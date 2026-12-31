# Resume a native Python run

Use a checkpoint for a manual run that can continue from its last completed
block. A new worker restores the outputs still needed by later blocks and
the shared `context`. It skips the completed blocks, including their module
code and `@test` checks. Recovery always requires a separate invocation.
[Smart Retry](#smart-retry) can pick the partition when nothing needs review.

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
success. Set the variable on the command that starts or resumes that batch,
never in a shell profile, `.env` file or service definition. A persistent
setting makes every scheduled or backfill start of that pipeline fail, along
with every later run that reuses the batch.

`pipelark local` clears the setting. The bundled `compose.yaml` and SSH worker
image do not read it from their configuration, and a controller's environment
does not configure an SSH worker. SSH workers do not support checkpoints.

With the bundled Compose service and a local worker, pass the setting to a
single `exec`. The `mage_data` volume keeps the batch when the container is
replaced. Create the directory once:

```sh
docker compose exec pipelark mkdir -m 0700 /home/pipelark/.mage_data/checkpoints
```

Then start the batch. Use your `PIPELARK_PROJECT_NAME` in place of `project`
if you set one. `PIPELARK_VARIABLES` here replaces the service's value, so
include any variables the pipeline already receives from it.

```sh
docker compose exec \
  -e PIPELARK_VARIABLES='{"snapshot":"sales-20261230"}' \
  -e PIPELARK_CHECKPOINTS='{"daily_sales":{"directory":"/home/pipelark/.mage_data/checkpoints","batch":"sales-20261230"}}' \
  pipelark pipelark run /workspace/project daily_sales
```

## Keep large DataFrames

Set `pipelark_output: parquet` on each block that returns a large pandas
DataFrame, before starting the batch. Every worker that runs or resumes it
needs pandas and PyArrow. See [output policies](languages.md#python-output-policies)
for the round-trip limits.

```yaml
blocks:
  - uuid: normalize
    type: transformer
    upstream_blocks: [source]
    pipelark_output: parquet
```

The worker copies the output to a private `output-<position>.parquet` file
in the batch directory, syncs it and swaps it into place atomically. It
checks the size, SHA-256 and Parquet footer before recording the block as
complete in `state.json`. A resumed run repeats these checks before entering
any block, then gives consumers the same file an uninterrupted run would
have used. A missing or damaged file stops recovery.

These files do not count toward the 64 MiB JSON limit and have no size limit
of their own. Reserve space for every live DataFrame in the checkpoint
directory, plus one temporary copy there and one in `TMPDIR`. The worker
deletes a file after the next clean block boundary once no later block needs
it. A stopped run keeps its files until you remove the batch under your
retention policy.

If the worker stops after the Parquet file is in place but before `state.json`
records it, the block stays in `pending` and its inputs remain available.
Recovery ignores the unrecorded file. After you review and authorize the
retry, the block runs again and replaces it. Do not edit `state.json` to
adopt the file.

Batches without Parquet outputs keep the previous JSON format, so existing
ones can still resume. Adding or removing the policy changes the pipeline
metadata and requires a new batch. Older workers with checkpoint support
reject pipelines that combine the two.

## Combine with the block cache

A batch can use the [block cache](block-cache.md) under these rules.

- Keep the two directories separate. The worker rejects a setting where they
  are the same or one contains the other, because cache cleanup could delete
  the files of a batch named after a cached block.
- Keep the `blocks` value of `PIPELARK_BLOCK_CACHE` unchanged for the whole
  batch. Adding, removing or changing it blocks recovery, so that restored
  outputs never mix with results from another cache version. Moving the
  cache directory is allowed.
- A pending cached block still needs review. Selecting a block for the cache
  does not prove that it has no side effects.

Batches started without the block cache keep their previous identity and can
still resume. A batch that an older worker started with the cache on cannot
resume after the upgrade. Finish it on the previous version first.

## Check a batch

Read the recovery position without opening `state.json`, which can contain
sensitive data. Run the command on the worker's host with its service account.

```sh
pipelark checkpoint /var/lib/pipelark/checkpoints daily_sales sales-20261230
```

```json
{"status": "review", "partition": "pipelark_123_456", "completed": 1, "total": 3, "pending": "normalize"}
```

| Status | Meaning |
| --- | --- |
| `active` | A worker holds the batch. Wait for it to stop. |
| `review` | `pending` was interrupted or not confirmed. Reconcile it before a retry. |
| `resumable` | The last block was confirmed. Resume from `partition`. |
| `complete` | Every block was confirmed. The batch cannot resume. |
| `unknown` | The last block was confirmed, but an older worker did not record the total. Compare `completed` with the plan. |
| `error` | The state is missing, damaged or unreadable. The exit code is 2. Keep the run on hold. |

The command changes nothing and never prints outputs, context or variables.
It verifies the checksum of `state.json`. The revision, inputs and Parquet
files are only checked when a run resumes. It cannot detect external writers
that outlive the worker.

## Resume after a failure

1. Stop new starts and confirm the old worker and any external writers have
   stopped. [Check the batch](#check-a-batch) and match its `partition` with
   [run history](history.md).
2. When `pending` is null, supply the recorded partition as `resume` and omit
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

## Smart Retry

On Unix, with the same Git branch and variables as the initial run, use
`pipelark retry /srv/pipelines daily_sales /var/lib/pipelark/checkpoints sales-20261230`.
This sets the checkpoint option for a single local native run.

Alternatively, set `resume` to `auto` to continue a batch without copying its partition. The
worker reads the position under the batch lock and continues only from a
confirmed block. Smart Retry is off unless you request it for that command.

```sh
PIPELARK_GIT_BRANCH=main \
PIPELARK_VARIABLES='{"snapshot":"sales-20261230"}' \
PIPELARK_CHECKPOINTS='{"daily_sales":{"directory":"/var/lib/pipelark/checkpoints","batch":"sales-20261230","resume":"auto"}}' \
pipelark run /srv/pipelines daily_sales
```

| Batch | Smart Retry |
| --- | --- |
| Last block confirmed, same revision and inputs | Continues with the next block |
| A block is pending | Stops. It never accepts `retry_after_review`. Follow the [manual steps](#resume-after-a-failure) |
| Another worker holds the lock | Stops |
| Missing, damaged, changed or complete | Stops. It never starts a new batch |
| Scheduled or backfill start | Stops, like any checkpointed run |
| No Git revision | Stops, because imported project files could have changed unnoticed. Start the batch in Git mode too |

A block that raises an error stays pending, so most block failures still need
review. Smart Retry helps when the run stopped between blocks, for example
because the controller exited.

It skips the comparison with run history, so do not use it after restoring or
rolling back checkpoint storage. It cannot see a write that continues after
its block returns, or changes to installed packages, external data and worker
settings. Resume manually when any of these could apply. Do not store the
setting in a service. Any manual, webhook or agent start could then continue
the batch.

Use a local native worker. The controller refuses checkpointed dispatch to Mage or SSH workers. Upgrade older controllers before retrying, as they can ignore the option and replay the whole pipeline.

## What a checkpoint covers

- The worker compares the pipeline, batch, project and environment settings,
  Git revision (or canonical local project path), both metadata files,
  ordered plan, compiled block sources and merged variables. Git mode
  requires a controller that supplies the revision. Keep imported helpers,
  dependencies, external data and worker settings fixed. The worker cannot
  detect arbitrary changes to these inputs.
- Use Python blocks with `shared`, `copy` or `parquet` outputs. Mixed languages,
  automatic transfers and artifact uploads are excluded. Keep state between
  blocks in outputs or `context`. Leave other variables unchanged. Process
  globals, open files and side effects in imported modules cannot be restored.
- Finish every write before the block returns. The worker cannot see a thread,
  subprocess or remote job that keeps writing after its block is confirmed.
- The context and live `shared` or `copy` outputs must fit in a 64 MiB JSON
  checkpoint. Use plain lists, dictionaries with string keys, strings, finite
  numbers, booleans and null. Custom objects, repeated references to the same
  container and cycles cannot round-trip. DataFrames require the `parquet`
  policy and cannot be stored in `context`. A failed save stops the run.
  The last durable pending marker still requires review.
- Checkpoints contain plaintext data. Keep secrets out of outputs and
  context. Checksums detect corruption, and anyone with write access can
  replace the data. The final record drops the live outputs and context, and
  the worker then deletes the remaining Parquet files.
  No automatic expiration runs. Protect backups and any temporary files left
  by a crash under the same retention policy.

Missing, stale or damaged state blocks recovery. Never delete a batch,
change its name, roll back storage or disable checkpoints to bypass a hold.
Those actions can allow a full replay. Keep destination-side deduplication
keys stable across attempts. Checkpoints cannot guarantee exactly-once delivery.
