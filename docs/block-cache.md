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

A block can also take an object instead of the version string, to
[keep hits when unrelated variables change](#limit-a-block-to-its-variables).

Invalid settings stop the run before any block starts. A controller's
environment does not configure an SSH worker. The worker log reports each hit
and the reason an output was not saved.

## Select only pure blocks

A cached block must depend only on its inputs, variables and configuration.
Its only effect must be the returned value. The worker cannot fully verify this.
Do not select a block that writes to a destination, calls an API, reads a
file, clock or environment variable, or uses random values.

The worker withholds `execution_partition`, `pipelark_scheduled_minute` and
`repo_path` from selected blocks, because they change between runs. It rejects
a block whose source mentions one of those names, `get_secret_value` or
`__file__`, even in a comment. These rules also apply to the project helpers
that the block imports.

## What invalidates an entry

The key is a SHA-256 digest of these values.

- The upstream outputs, in order, and the upstream block IDs.
- The block's source file and its entry in the pipeline's metadata, including
  `configuration`.
- The name and contents of each project module that the block imports, directly
  or through other helpers. An edit to one of them causes a miss.
- The version string you set for the block.
- The merged variables and the shared `context`. Any change causes a miss,
  including a variable that the block does not use, unless you
  [list the variables it needs](#limit-a-block-to-its-variables).
- The pipeline and block IDs, `PIPELARK_PROJECT_ID`, `PIPELARK_ENVIRONMENT`,
  the Python version and the cache format.
- The names and versions of the packages installed in `PIPELARK_PYTHON`. Any
  install, upgrade or removal causes a miss for every cached block.

**Change the version string when a package changes without a new version**,
such as an editable install or a local rebuild. Do the same after a change to
a system library or a data file that the block uses. To clear the cache, stop
the workers that use it and remove the entries.

### Limit a block to its variables

By default, a daily variable such as `ds` recomputes every cached block. List
the variables that a block depends on to keep its entries when others change.

```json
{
  "daily_sales": {
    "directory": "/var/lib/pipelark/block-cache",
    "blocks": {
      "clean_regions": {"version": "1", "variables": ["country"]},
      "normalize": "1"
    }
  }
}
```

Here, a new `ds` recomputes `normalize` but can still hit `clean_regions`. If
`clean_regions` recomputes and returns the same value, the cached blocks after
it can still hit, because keys use upstream outputs rather than run IDs. Use
`[]` for a block that needs no variables. Both keys are required.

- The block and its `@test` checks receive only the listed variables, plus
  `pipeline_uuid`, `block_uuid`, `configuration` and `retry`. List `context` if
  the block uses it.
- If the block or a project helper it imports mentions another variable of the
  run by name, even in a comment, the block runs normally with every variable
  and nothing is loaded or saved. The worker log names the variable. Add it to
  the list or rename the unrelated word.
- The worker cannot see names built at run time, such as `kwargs['d' + 's']`,
  or code that reads all of `kwargs`. That code finds unlisted variables
  missing. Do not list variables for such a block.
- The names `execution_partition`, `pipelark_scheduled_minute` and `repo_path`
  cannot be listed.

A version string keeps its earlier meaning and its existing entries. Update
every worker before using the object form. Beta 14 rejects it and stops the run.

### How helpers are found

Before any block starts, the worker follows the `import` statements in the
block and its helpers without running them. It reads only the `.py` files
those statements resolve to in the project directory or its parent. It does
not scan either directory or read `.env`, YAML or other data files.

When the worker cannot trace the code, the block runs normally and nothing
is loaded or saved. The worker log says so. This happens when the block or a
project helper does one of the following.

- Reads environment variables through `os.environ` or `os.getenv`. Pass the
  value as a pipeline variable instead, so that it becomes part of the key.
- Uses `importlib`, `pkgutil`, `runpy`, `zipimport`, `builtins`, `eval`,
  `exec`, `__import__` or `sys.path`.
- Uses `from package import *` with a project package.
- Imports a compiled project module, or a helper that is unreadable or has a
  syntax error.
- Is a helper that mentions a name the cache withholds or rejects.

The same applies after another block changes `sys.path`. An output is also not
saved if a helper changes while the run is in progress.

Import every project module that the code uses. The worker cannot detect a
submodule that is available only because another block imported it, code that
an installed package loads from the project, or an environment variable that
an installed package reads.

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
