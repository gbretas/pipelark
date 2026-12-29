# CLI benchmark

This measures the time a developer waits for a new CLI process to finish a
small local pipeline. It includes interpreter startup, imports, planning,
execution, each engine's own bookkeeping and shutdown. Most of the observed
gap was already present by the first block.

## Reproduce

Use a separate virtual environment with Python 3.11 and the repository's
pinned Mage dependencies. Run from the repository root on macOS or Linux.

```sh
cargo build --release --locked
envdir=$(mktemp -d)
uv venv --python 3.11 "$envdir/env"
uv pip install --python "$envdir/env/bin/python" -r requirements.txt
"$envdir/env/bin/python" -B benchmarks/cli.py
```

The recorded macOS run used the following final command to block network
access for both CLIs and their children.

```sh
sandbox-exec -p '(version 1)(allow default)(deny network*)' "$envdir/env/bin/python" -B benchmarks/cli.py
```

## Method

- Apple M4 Pro, macOS 27.0.1 arm64, CPython 3.11.18, Mage AI 0.9.78,
  Pipelark native release build at `0b8faf8`. Both CLIs use the same Python environment.
  This revision syncs local history to disk before returning.
- Each trial creates a fresh project before the timer starts. Both receive
  the same four Python blocks and metadata, including single-process execution
  and in-memory caching flags. The commands are `pipelark run PROJECT orders`
  and `mage run PROJECT orders`.
- The loader produces a dictionary containing a list of sequential integers.
  Two branches sum the integers and count even values. A fourth block writes
  both results to local JSON. Any incorrect output or nonzero exit aborts the run.
- The parent starts a monotonic clock before spawning each process. The loader
  records a timestamp at entry. Total time ends when the CLI exits, before
  result validation. Each size uses one discarded warm-up per engine followed
  by six timed runs per engine, alternating which CLI runs first.
- [Raw timings](cli-results.txt) list input size, trial number, engine,
  first-block milliseconds and total milliseconds. Trial zero is the warm-up.
  Median rows add a final column for elapsed time from loader entry to
  process exit, computed per trial before taking the median. This interval
  includes execution, bookkeeping and shutdown. It cannot isolate Python
  computation time. The five-million-row workload generates only integers
  and writes two aggregates, with no remote transfers.

These numbers describe short CLI jobs with warm filesystem caches. Long-running
workers, database queries, remote services, scheduler latency and production
throughput need their own measurements. The two engines provide different
runtime features. A successful benchmark does not establish migration parity.

## Migration parity

Using the same Python environment as the timing run, run the following
command on macOS. It disables network access for both CLIs and their children.

```sh
sandbox-exec -p '(version 1)(allow default)(deny network*)' "$envdir/env/bin/python" -B benchmarks/parity.py
```

[The comparison](parity.py) ran 13 synthetic cases against the native
engine at `0b8faf8` and Mage AI 0.9.78. Each engine ran the same four-block
graph in a separate disposable project with its own output file. Both
matched the expected results in all 13 cases.

- The pandas cases cover an empty partition, one order, a refund with a
  missing region, a duplicate delivery, a late correction and out-of-order
  versions. The transform keeps the latest revision per order. The comparison
  checks column order, dtypes, rows including IDs, input count, null count
  and total cents. A seventh case requires a missing amount to stop the
  pipeline with the expected error before the exporter creates a file.
- The other six cases check the positional arguments delivered to both
  branches for lists, tuples, singleton lists, empty lists, None and lists
  of records. Results are compared after JSON serialization.

These are CLI replays with in-memory output caching. They do not establish
equivalence for persisted Mage variables, production datasets, database
transactions, external services or recovery after a partial write.
