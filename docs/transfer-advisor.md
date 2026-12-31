# Transfer advisor

When one block feeds several others, use **Transfers** in Pipe Studio to
choose between sharing one object, copying it and using temporary Parquet.
The advisor reads the current plan and [run history](history.md). It runs
no blocks and never edits the pipeline.

## Review a fan-out

The **Transfers** button appears beside the other reports when a native
Python block has more than one reader.

1. Read **Highest worker peak**. Enter the worker's memory limit in MiB to
   compare it with that peak.
2. For each output, open the readers and check whether any of them changes
   its input. Include blocks that receive the same object through a reader.
   Then answer **How do the readers use it?**
3. If the output is one pandas DataFrame without nested values, select the
   checkbox. Parquet is recommended only after you confirm this.
4. Use **Copy YAML** and add the line to the producer in the pipeline's
   `metadata.yaml`. Replace an existing `pipelark_output` line.
5. Run the same input before and after the change. Compare worker peak,
   producer time and reader time.

Answers are discarded when the dialog closes. For a single block, the
[Strategy](languages.md#get-a-strategy-suggestion) dialog remains available.

## How it decides

Memory counts as tight when the highest recorded peak reaches 80% of the
limit you entered, or when a matching run failed with a Python memory error.
The 80% mark is a rule of thumb, not a measured threshold.

| Readers | Memory | Recommendation |
| --- | --- | --- |
| None use Python | Any | `shared` |
| Not checked | Any | The plan's suggestion. An existing `parquet` policy stays. |
| Leave it unchanged | Not known to be tight | `shared` |
| Leave it unchanged | Tight | `parquet` for a flat DataFrame held during steps that do not read it. Otherwise `shared`. |
| Change it | Not known to be tight | `copy` |
| Change it | Tight | `parquet` for a flat DataFrame. Otherwise `copy`. |

Parquet can release a frame between readers, but each reader still loads all
of it. When every step until the last reader uses the output, Parquet is
unlikely to lower the peak. In the [fan-out benchmark](../benchmarks/README.md#one-transform-ten-exporters)
it used more memory at peak than either alternative.

## What the numbers mean

| Field | Meaning |
| --- | --- |
| Work per run | Copies or Parquet operations under the current policy. Each reader costs one copy or one Parquet read, including SQL and external programs. |
| Steps until released | Blocks that run after the producer, up to its last direct reader. Steps that hold the output without reading it are counted separately. |
| Most outputs live at once | Largest number of block outputs retained during those steps, including this one. It is a count, not a size. |
| Producer median | Median time over completed runs. It includes writing Parquet. |
| Sum of reader medians | Each reader's median time, added together. It includes copying or loading the input. |

History is limited to runs you can view whose blocks and order match the
current plan. Those runs can span code, policy and input changes.

## Limits

- Peak memory belongs to the whole Python process. It cannot be assigned to
  one output and excludes subprocesses. A worker killed by the system may
  leave no final sample or memory error.
- History has no output sizes, so the advisor cannot predict savings.
- The plan reports `shared` when no policy is set, even if the worker uses an
  [automatic transfer budget](agent-storage.md#automatic-block-transfers).
  An explicit policy takes that output out of the budget.
- Worker settings for [checkpoints](checkpoints.md) and
  [S3 or R2 archives](languages.md#keep-selected-intermediate-outputs-in-s3-or-r2)
  are also absent from the plan. Check them before leaving `parquet`.
- Outputs with one reader are not listed.
