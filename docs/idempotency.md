# Idempotent SQL exporters

A lost connection, a stopped worker or a restored queue can leave you unsure
whether an export committed. With this option, replaying the same logical
write skips it if it already committed. The worker saves a claim in the
destination database, in the same transaction as your write.

The option is off by default. Blocks without `idempotency` run as before.

## Requirements

- A native SQL block of type `data_exporter`.
- A [connection alias](connections.md#configure-a-connection) using the
  `postgresql`, `mysql` or file-backed `sqlite` driver. The worker rejects
  `bigquery`, `sqlalchemy` and `:memory:` before running any block.
- One `INSERT`, `UPDATE`, `DELETE`, `REPLACE`, `MERGE` or `WITH` statement that
  returns no rows. Your database must support the statement. Only `--`
  comments can precede it, and a semicolon can appear only at the end. Bind a
  value that contains a semicolon as a parameter.
- Transactional destination tables. On MySQL, use InnoDB for every table the
  statement or its triggers change.

## Set it up

1. Upgrade every worker that runs the pipeline. An older worker rejects the
   new setting and fails before running any block.
2. Create the claim table once in each destination database. The worker never
   creates it. Its database user needs `SELECT`, `INSERT` and `UPDATE` on it.

   PostgreSQL and SQLite 3.24 or later:

   ```sql
   CREATE TABLE pipelark_idempotency (
     id CHAR(64) PRIMARY KEY,
     scope VARCHAR(200) NOT NULL,
     fingerprint CHAR(64) NOT NULL,
     affected BIGINT NOT NULL,
     created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
   );
   ```

   On MySQL, run the same statement with `ENGINE=InnoDB` after the closing
   parenthesis.

3. Add `idempotency` to the exporter in `pipelines/<pipeline>/metadata.yaml`.

   ```yaml
   - uuid: append_daily_total
     type: data_exporter
     language: sql
     configuration:
       connection: warehouse
       idempotency:
         scope: daily-sales-production
         key: [pipelark_scheduled_minute]
     upstream_blocks: [daily_total]
   ```

The table name has no schema prefix, so it resolves in the session's default
schema or database. Avoid changing `search_path` or the selected database in
an earlier block when the alias uses `reuse`.

## Choose the scope and key

The worker identifies a write by `scope`, block UUID and the values of the run
variables listed in `key`.

- **`scope`** is a fixed label of up to 200 characters. Use a different one for
  each pipeline and environment that shares a destination. Change it when you
  clone a pipeline, or the clone can skip a write the original already made.
- **`key`** lists 1 to 16 run variables that identify one logical write. Each
  must be a nonempty string or an integer. `7` and `"7"` are different keys.
  A missing value fails the block before it connects.

[`pipelark_scheduled_minute`](languages.md#stable-keys-for-scheduled-writes-after-beta-9)
suits scheduled exports. Manual runs don't receive it, so they fail with this
key. If you also start the pipeline by hand, pass a business key such as
`batch_id`. Never use a value that changes on each attempt.

Renaming the block, scope or key variables creates new identities. Replays of
older writes will run again.

## What happens on a replay

| State of the key | Result |
| --- | --- |
| Not committed | The worker inserts the claim, runs your statement and commits both together. |
| Committed with the same content | Your statement doesn't run. The block succeeds with the original `rowcount` and logs that it skipped the write. |
| Committed with different content | The block fails without writing. |
| Claimed by a transaction still open | PostgreSQL and MySQL wait for it, up to your lock timeout. SQLite waits up to 5 seconds. A timeout fails the block. |
| Write failed before commit | The claim rolls back with the write, so a later attempt can run. |

"Content" means the SQL text, every scalar run variable and every upstream
input, including values the statement doesn't use. If an upstream block returns
the current time or unordered rows, a legitimate replay fails as different.
Make upstream results deterministic for the same key.

## Recover from an unknown commit

1. Confirm that the previous worker has stopped.
2. [Review the scheduled minute](teams.md#queue-limits-and-recovery) and check
   the other blocks. This option protects only the exporters that enable it.
3. Replay with the same variables. The exporter writes once or skips.

If the block reports different content, the first write did commit. Reconcile
the destination. To apply a corrected write on purpose, include a variable such
as `revision` in `key` from the start and increase it for each correction.
Your SQL must then replace or reverse the earlier rows.

## Limits

- The worker still never retries SQL by itself. Schedule holds and commit
  errors behave as before.
- The claim covers changes in one database transaction. Remote calls from
  database functions, foreign tables, nontransactional tables and other blocks
  are outside it.
- Every attempt must reach the same primary database. Losing committed
  transactions in a failover or restore also loses their claims, so check the
  destination before replaying.
- The key makes a write happen once. It doesn't validate the data or merge
  rows with the same business key from different runs.
- Claims have no expiry. Deleting one allows its write to run again. Prune by
  `created_at` only past your longest replay or [backfill](backfill.md) window.
- The table stores the scope in plain text, plus SHA-256 hashes of the key and
  content. Someone with access could guess short values from the hashes. Keep
  secrets out of run variables and restrict access to the table.
- Each write adds two short statements to its transaction, plus an explicit
  `BEGIN` on MySQL. Hashing also reads the full upstream input.
- The backfill preview looks for `pipelark_scheduled_minute` in the source file.
  It can still ask you to review an exporter that uses it only in `key`.
