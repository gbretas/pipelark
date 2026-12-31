# Inspect saved intermediates

Look at the DataFrames a stopped [checkpoint batch](checkpoints.md) still
holds, for example to check the input of a block that failed. The command
works offline, runs no block and changes nothing.

It reads outputs of blocks with `pipelark_output: parquet`. Runs without
checkpoints leave nothing to inspect.

## List the saved steps

Run the command on the worker's host with its service account. The Python
selected by `PIPELARK_PYTHON` needs version 3.11 and PyArrow 15 or later.

```sh
pipelark timeline /var/lib/pipelark/checkpoints daily_sales sales-20261230
```

```json
{"status": "ok", "partition": "pipelark_123_456", "completed": 2, "total": 4, "pending": "export", "steps": [{"block": "normalize", "bytes": 48211, "available": true, "rows": 1200, "columns": 6}], "other_outputs": 0}
```

Steps appear in execution order. `available` is false when the file is
missing or does not match its recorded size and SHA-256. `other_outputs`
counts live outputs stored as JSON, which this command does not show.

## Preview one step

1. Read the column names and types. This prints no values.

   ```sh
   pipelark timeline /var/lib/pipelark/checkpoints daily_sales sales-20261230 --step normalize
   ```

2. Name every column you want to see. Values are printed only for these.

   ```sh
   pipelark timeline /var/lib/pipelark/checkpoints daily_sales sales-20261230 \
     --step normalize --column order_id --column amount --rows 10
   ```

The preview starts at the first row. `--rows` accepts 1 to 50 and defaults
to 5. Text is cut at 200 characters and ends with `…`. Binary values show
only their size. Dates, decimals and non-finite numbers are printed as text.
A saved pandas index can appear as a column such as `__index_level_0__`.

Previewed values are plaintext in your terminal, and in any log that
captures it. Leave out columns with personal data or secrets.

## Limits

- Only the latest state is available. The worker deletes an output once no
  later block needs it, and a completed batch keeps none.
- A batch in use by a worker returns an error. Wait for the worker to stop.
  The command locks the batch briefly while it opens the files. A resume
  attempted in that instant fails before entering any block and can be
  started again.
- Listing reads each saved file in full to verify it, so large outputs take
  longer. A preview verifies only the selected step.
- Files that `state.json` does not record are ignored, including the output
  of a block interrupted before confirmation.
- The command never loads pickle data and opens no network connection.
- Seeing an output does not prove that a pending block is safe to repeat.
  Follow the [resume steps](checkpoints.md#resume-after-a-failure).

Errors are printed as JSON with exit code 2.
