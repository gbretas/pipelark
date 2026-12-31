# Check block outputs

Use quality rules to stop a native run when a block returns missing columns,
wrong types, nulls, duplicates or an unusual number of rows. Checks run in
the worker after the block and its `@test` functions, before Pipelark stores
the output or starts the next block. Blocks without rules are unaffected.

## Add rules

Set `PIPELARK_QUALITY` on the worker. The map uses exact pipeline and block
IDs.

```sh
export PIPELARK_QUALITY='{
  "daily_sales": {
    "orders": {
      "columns": {"id": "integer", "email": "string", "total": "number"},
      "not_null": ["id", "total"],
      "unique": ["id"],
      "min_rows": 800,
      "max_rows": 5000
    }
  }
}'
```

The worker rejects the run before the first block if the map names a pipeline
that is missing from the project, or a block that is missing from the pipeline
being run. One misspelled pipeline ID stops every native run on that worker,
so a typo cannot turn checks off unnoticed. Rules for other existing pipelines
are fine. Add a pipeline to the project before its rules, and remove the rules
before you delete or rename it. With Git runs, the pipeline must exist in the
revision being run.

Every rule is optional. Include at least one per block.

| Rule | Fails when |
| --- | --- |
| `columns` | A column is absent or holds another type. Extra columns are allowed |
| `not_null` | A column is absent or contains null, `NaN`, `NaT` or `pandas.NA` |
| `unique` | Two rows share the same combination of these columns. Rows with a null in the key are skipped, so list the key in `not_null` too |
| `min_rows`, `max_rows` | The row count falls outside the inclusive range |

Types are `string`, `integer`, `number`, `boolean` and `datetime`. `number`
accepts integers, floats and decimals. `datetime` accepts dates and
timestamps, not date strings. Nulls pass a type check. pandas turns an
integer column with nulls into floats, so declare it as `number` or use the
`Int64` dtype. Convert categorical columns before returning them.

Choose the row range from recent successful runs. Pipelark keeps no volume
history and does not adjust the limits.

## Supported outputs

Return one pandas DataFrame or a list of JSON objects. A single object counts
as one row, and a Python block that returns nothing counts as zero rows. An
empty list has no columns to check, so set `min_rows` to reject it. Other
outputs fail if the block has rules. A SQL statement that returns no rows
reports one `rowcount` object, so put rules on queries instead.

## When a check fails

The run stops and later blocks do not start. The error names the block,
columns and counts. It never includes cell values.

```text
orders failed quality checks: nulls in total; 3 duplicate rows by id; 120 rows, expected 800 to 5000
```

A check cannot undo what its own block wrote. Put rules on the loader or
transformer before an exporter, and
[review delivery safety](reconciliation.md#before-replaying-a-write) before
running the pipeline again. Resuming a [checkpoint](checkpoints.md) does not
recheck completed blocks.

Row lists are scanned in Python, and `unique` keeps every key in memory
during the check. Account for both in the block timeout and worker memory.

For the SSH worker image, mount the quality map read-only at
`/run/worker/quality.json`. Configure each worker separately. Use the same JSON on the controller and worker.
Before sending inputs, the controller checks a digest of the entire map.
Differences in key order or internal whitespace also stop the run.
The controller does not forward its environment. Other optional files in that directory
include `block-cache.json`, `output-memory-bytes.json`,
`sql-proxies.json` and `sql-pool-size` (a decimal integer from 0 to 64).
