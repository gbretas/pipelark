# Reconcile two pipeline exports

Compare one pipeline, destination and partition per pair of exports. Use the same
input snapshot, parameters, time window and validation policy for both runs.
Keep the current scheduler in charge. Direct the candidate replay to an
isolated destination. Export the committed rows from each destination
independently, using the same columns and JSON encodings. Use
[batch parity](#batch-parity) to check several pairs in one migration gate.

## Compare a single pair

From the Pipelark checkout, run the standalone script with Python 3.11
and its standard library (SQLite 3.30 or later). It reads local files
without starting a worker, connecting to a service or changing either export.

```sh
python3 scripts/reconcile.py /private/baseline.jsonl /private/candidate.jsonl \
  --key store_id --key order_id
```

Repeat `--key` for each top-level field in the unique business key. Use
one UTF-8 JSON object per line, up to 8 MiB including the line ending.
Blank lines, repeated object fields, non-finite numbers and missing, null
or structured key components invalidate the export. Use `--allow-empty`
only for a verified empty partition. Two empty files can then match.
One empty file against a populated file still fails.

## Interpret the report

Capture the exit code and the single JSON object on stdout. For example,
a correction to one order could produce this report.

```json
{
  "status": "different",
  "baseline": {"rows": 120, "null_fields": 4},
  "candidate": {"rows": 120, "null_fields": 4},
  "missing_keys": 0,
  "extra_keys": 0,
  "baseline_duplicate_keys": 0,
  "candidate_duplicate_keys": 0,
  "changed_keys": 1
}
```

| Exit | Status | Action |
| --- | --- | --- |
| 0 | `match` | Record the result for this partition and continue the other cutover checks. |
| 1 | `different` | Hold the switch. Investigate the affected output privately. |
| 2 | `error` | Fix the arguments, input or temporary storage. No comparison was completed. |

- `rows` includes duplicates. `null_fields` counts explicit top-level nulls
  across all rows. A missing field differs from an explicit null.
- `missing_keys` occur only in the baseline. `extra_keys` occur only in the
  candidate. Changing a key's type can produce one of each.
- Duplicate counts measure distinct keys repeated on each side. Even identical
  duplicates on both sides fail. A repeated key can also be missing or extra.
- `changed_keys` counts keys found exactly once on each side with different
  rows. Line order and object field order are ignored. Array order matters.
  Strings, booleans, integers and decimals are distinct. Decimal comparisons
  are exact, so `1.0` and `1.00` agree while `1` and `1.0` differ.

Errors use a fixed code and, where applicable, a side and one-based line
number, for example `{"status":"error","error":"invalid_key","side":"candidate","line":3}`.
Treat a missing or unreadable report as a failed check. Keep the run IDs,
revisions, partition and watermark in a private record alongside the report.
The script cannot verify which runs produced the files.

Keep exports outside Git. Use private local storage for temporary files
and avoid sensitive names in shell arguments. The script reads one line
at a time and indexes keyed fingerprints in a temporary SQLite database
with a 4 MiB cache target. Disk use grows with distinct keys. SQLite
discards the database on close. Reports omit paths, field names, values
and fingerprints. Counts can still reveal business volume.

## Batch parity

Run `pipelark parity` on a trusted local directory of finished exports.
The command works offline with Python 3.11 and SQLite 3.30 or later. It
never starts Mage, Studio or a worker, and leaves schedules untouched.

1. Export each committed Mage result and its isolated Pipelark counterpart
   to separate JSONL files. Keep the directory private and outside Git.
2. Save a UTF-8 manifest alongside them. List every expected pair, including
   empty partitions. Keep the mapping to runs and watermarks privately.
3. Run the command once per manifest. Capture stdout and the process exit
   code together. Leave the input files unchanged until it finishes.

For example, `/private/migration/batch.json` can cover an initial delivery
and a verified empty partition.

```json
{
  "format": "pipelark-parity-v1",
  "checks": [
    {
      "mage": "mage-initial.jsonl",
      "pipelark": "pipelark-initial.jsonl",
      "key": ["store_id", "order_id"]
    },
    {
      "mage": "mage-empty.jsonl",
      "pipelark": "pipelark-empty.jsonl",
      "key": ["store_id", "order_id"],
      "allow_empty": true
    }
  ]
}
```

```sh
pipelark parity /private/migration/batch.json
```

From a source checkout the equivalent command is
`python3 -I -B scripts/parity.py /private/migration/batch.json`.

The manifest is limited to 1 MiB and requires at least one check. Use
unique, nonempty field names in each `key` array. The optional boolean
`allow_empty` defaults to false and follows the single-pair rules above.
Unknown fields and repeated JSON object keys are errors. Each export must
be a plain `.jsonl` filename in the manifest directory. Use regular files
without symbolic links. Reusing a file, even through a hard link or across
checks, blocks the gate.

The single JSON report identifies checks by one-based `index` in manifest
order. Each entry in `checks` contains the [single-pair result](#interpret-the-report)
with Mage as `baseline` and Pipelark as `candidate`. The report omits
filenames, key names, row values and fingerprints. For example, if the
second export pair has a missing candidate file, its entry looks like this.

```json
{"index":2,"status":"error","error":"read_failed","side":"candidate"}
```

The command continues after a failed pair. The top-level `total` counts
checks and `summary` counts each status (`match`, `different`, `error`).
Invalid arguments and unreadable or malformed manifests produce a top-level
`error` code without pair results.

| Exit | Batch status | Meaning |
| --- | --- | --- |
| 0 | `match` | Every listed pair matched. |
| 1 | `different` | All comparisons completed and at least one differed. |
| 2 | `error` | At least one check could not complete. Errors take priority over differences. |

Accept only exit 0 with a fresh `pipelark-parity-v1` report whose `status`
is `match` and whose `total`, `summary.match` and number of results equal the
expected number of pairs. Hold the migration if the report is missing,
incomplete or inconsistent. The command cannot detect an omitted partition,
copied data or a shared destination. Verify coverage and provenance separately.

## Cutover and rollback

1. Compare representative partitions, including late corrections and
   expected empty batches. Check destination schemas, business totals,
   rejected deliveries and external effects separately. Matching exports
   alone cannot authorize a switch or prove that both exports are complete.
2. At the approved cutover, drain the previous writer, confirm the last
   committed watermark at the destination and enable one scheduler for the
   next partition. Compare its first committed output against an isolated
   reference replay before moving another pipeline.
3. For rollback, preserve queued minutes, revisions, history and commit IDs
   before pausing new starts. Drain in-flight writes and reconcile partial
   deliveries at the destination. Restore the known-good runner and
   configuration. Resume only one scheduler from the first uncommitted
   partition after checking replay safety. A failed run may have written data.

## Before replaying a write

A failed run can leave committed data. Run `pipelark pipelines check --cwd PROJECT --json`
on a trusted local copy. Each plannable pipeline with declared exporters
lists their block IDs in `exporters_to_review`. This is an inventory.
Check loaders, custom blocks, database triggers and callbacks separately.

1. Stop new attempts and confirm the previous writer has stopped. Look up
   the logical batch in each destination. Check committed rows, audit entries,
   the input watermark and notification receipts separately.
2. If the batch is complete, reconcile the recorded outcome without resending.
   If any effect is uncertain or partial, hold the retry until the owner
   reconciles it. Retry a missing effect only when it can be isolated safely.
3. In a disposable copy, fail the exporter just after commit and replay
   the same input. Verify each intended effect once, including the audit.
   Record attempts separately if the audit must track every try.

For a transactional sink, use a unique key scoped to the destination,
pipeline, logical input partition and source revision of the data. Keep
that key stable across attempts. Store a content digest with the receipt.
Claim the key and write the rows, delivery audit and watermark in one
transaction. On conflict, skip a confirmed identical delivery and stop
on a digest mismatch. Give a genuine correction a new input revision.
A run ID that changes on retry cannot protect a delivery. For external
calls, verify the provider's deduplication and receipt lookup separately.

## Durable scheduled claims

To guard against replay when **both the queue and history roll back**, give
the scheduler or combined controller a separate persistent directory. Create
it in advance with mode `0700`, owned by the service account. Use an absolute
path outside the project, Git checkouts, the schedule directory and local
history. Use one directory per workspace and environment. Every replacement
scheduler must see the same files, with exclusive creation and file and
directory sync. Back them up independently and preserve newer claims on restore.

```sh
export PIPELARK_SCHEDULE_CLAIM_DIR=/var/lib/pipelark/sales-claims
```

The setting is optional and checked at scheduled admission. It covers new
starts only. When enabled, the scheduler persists
`<scheduled_minute>-<pipeline>.claim` before dispatch.
For example, `30000000-daily_sales.claim` holds JSON with the pipeline,
original Unix minute, partition and Git revision (null for local runs).
Changing the revision or schedule name leaves the key unchanged. If preparing a claim fails before reservation, the scheduler keeps the
minute pending within its recovery window. Restore the mount, permissions
or free space promptly. A collision or failure to commit a prepared claim
holds the minute for review. Check the destination before releasing it.
Claims survive completion, cancellation, failure and review. They never
expire automatically. Monitor free space and inodes.

1. Stop or isolate every previous writer. Compare `queue.review_minute` with
   the claim and [history for that minute](teams.md#reconcile-a-delayed-start).
   A crash can leave a claim before a worker starts. Check each destination
   for committed effects, including partial deliveries and external calls.
2. If evidence is missing or inconsistent, keep the hold. If storage was
   lost or rolled back, use [recovery mode](deployment.md#inspect-a-stale-backup-before-starting-the-scheduler)
   and reconcile all exposed minutes before resuming. An empty directory
   cannot distinguish new storage from a lost mount.
3. After reconciliation, [confirm the exact held minute](teams.md#queue-limits-and-recovery).
   This skips it and may release later starts immediately. Leave the claim
   in place. Arrange a separate backfill only for verified missing effects.

This guard covers scheduled admission only. It cannot guarantee exactly-once
delivery or prevent manual runs and webhooks from writing the same batch.
Keep destination-side keys and enable `hold_on_failure` when reported failures
or cancellations should also block later minutes.
