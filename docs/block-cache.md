# Reuse transformer outputs

Use the block cache when a slow, pure Python transformer often receives the
same inputs. On a hit, the worker loads the saved output and skips the block's
module code, function and `@test` checks. Caching is off by default. Data
loaders, exporters, custom blocks, SQL and other languages are rejected.

## Turn it on

Create a directory owned by the worker's service account with mode `0700`,
outside the project and Git checkouts. Set `PIPELARK_BLOCK_CACHE` on the
native worker. The map uses the exact pipeline ID, and each selected block
needs a version string.

```sh
install -d -m 700 /var/lib/pipelark/block-cache

PIPELARK_BLOCK_CACHE='{"daily_sales":{"directory":"/var/lib/pipelark/block-cache","blocks":{"normalize":"1"}}}' \
pipelark run /srv/pipelines daily_sales
```

Invalid settings stop the run before any block starts. A controller's
environment does not configure an SSH worker. The worker log reports each hit
and the reason an output was not saved.

## Select only pure blocks

A cached block must depend only on its inputs, variables and configuration.
Its only effect must be the returned value. The worker cannot verify this.
Do not select a block that writes to a destination, calls an API, reads a
file, clock or environment variable, or uses random values.

The worker withholds `execution_partition`, `pipelark_scheduled_minute` and
`repo_path` from selected blocks, because they change between runs. It rejects
a block whose source mentions one of those names, `get_secret_value` or
`__file__`, even in a comment.

## What invalidates an entry

The key is a SHA-256 digest of these values.

- The upstream outputs, in order, and the upstream block IDs.
- The block's source file and its entry in the pipeline's metadata, including
  `configuration`.
- The version string you set for the block.
- The merged variables and the shared `context`. Any change causes a miss,
  including a variable that the block does not use.
- The pipeline and block IDs, `PIPELARK_PROJECT_ID`, `PIPELARK_ENVIRONMENT`,
  the Python version and the cache format.

Imported helpers and installed packages are not part of the key. **Change the
version string whenever you change either one.** To clear the cache, stop the
workers that use it and remove the entries.

## Supported values

Entries use JSON or Parquet and never pickle. Other values run normally
without being cached.

- Plain lists, dictionaries with string keys, strings, numbers, booleans and
  null.
- A single pandas DataFrame with unique string column names and a single-level
  index. Columns can hold numbers, booleans, dates, or text or bytes with
  nulls. This requires `pyarrow` in `PIPELARK_PYTHON`. Categories, nullable
  numeric types, nested values, `attrs` and index frequencies are not cached.

An output is saved only after the block and its checks succeed, and a
DataFrame only if it reads back unchanged. A block that modifies its inputs or
`context` is not cached. The worker encodes inputs before and after a miss, so
the cache can slow down a fast block with large inputs.

## Storage

Each entry holds at most 64 MiB, and each block keeps its 16 most recently
used entries. Concurrent runs can share the directory. They may compute the
same entry twice. A damaged entry is recomputed, and a failed cache write does
not fail the run.

Entries contain plaintext outputs, so keep secrets out of them. A checksum
detects corruption but does not authenticate the data. Anyone who can write to
the directory can change results. Entries have no expiration date.
