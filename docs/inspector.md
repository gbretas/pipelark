# Pipeline Inspector

Use the Inspector to find where a pipeline spent time in its visible
[run history](history.md). It reads recorded events without running blocks,
loading pipeline code or contacting a billing service.

## Read the report

1. Check `history_available` and `runs`. A window with no results says
   nothing about older runs or writes made by an interrupted worker.
2. Compare `duration.p50_ms` and `duration.p95_ms` with the number of
   measured runs in `duration.samples`. With fewer than 20 measurements,
   P95 is the largest observed value.
3. Look at `bottlenecks` in descending order of total stage time. Compare
   each block's `samples` and `mean_ms` before deciding what to optimize.
   A frequently executed block can accumulate more time than a slower
   block that runs less often.
4. Review `suggestions` and `limitations`. If the delay from a scheduled
   minute to admission exceeded the run duration, check downtime, polling
   and capacity. History cannot separate those causes. After a failure or
   cancellation, [check the destination](reconciliation.md) before retrying.

## Pipeline Doctor

`doctor` ranks what to check first. It uses only the measurements in the
same report. It never reads code or logs, contacts a worker or changes a run.

```json
{
  "status": "findings",
  "findings": [{
    "code": "python_error",
    "priority": "high",
    "block": "load_sales",
    "line": 12,
    "runs": 3,
    "run": {
      "partition": "example-run", "revision": "0123abc",
      "timestamp_ms": 1767225600000
    },
    "diagnosis": "load_sales raised a Python key error in 3 of 4 failed runs, most recently at line 12. No run has completed since.",
    "action": "Check the input data and schema this line expects. Confirm that the worker stopped and check the destination before retrying."
  }],
  "omitted": 0
}
```

| Status | Meaning |
| --- | --- |
| `findings` | At least one finding, highest priority first. |
| `clear` | Visible runs matched none of the rules below. This does not prove that the pipeline or its output is correct. |
| `no_runs` | History was read but has no finished run for this pipeline. |
| `unavailable` | History could not be read. |

| Code | Evidence | Priority |
| --- | --- | --- |
| `python_error` | A group in [`failure_patterns`](#recurring-failures) | See below |
| `quality_check` | Failed [quality checks](quality.md) on the same block | See below |
| `unknown_failure` | Failed runs with the same last recorded block and no captured cause | See below |
| `startup_failure` | Failed runs with no recorded block | See below |
| `slower_block` | A block in [`stage_regressions.slower`](#stage-regressions) | `medium` |
| `slow_runs` | At least two slow [duration anomalies](#duration-anomalies) in a block without a `slower_block` finding | `low` |
| `start_delay` | Scheduled runs whose start delay exceeded their run time, counted in `delayed_runs` | `low` |
| `bottleneck` | A block with at least half of the stage time, five timings and a mean of one second, in a pipeline with other timed blocks | `low` |

A failure is `high` when no run has completed since. Otherwise it is `medium`
if it occurred in two or more runs and `low` if it occurred once. Within each
priority, failures come first, starting with the newest. Cancelled
runs and unusually fast blocks produce no finding.

### Show it in a client

- Read `status` first. For `clear`, show the number of `runs` checked.
- List `findings` in the order received. There are at most five. If `omitted`
  is above zero, say that lower-ranked findings were left out.
- Show `diagnosis` and `action` as text, never as HTML. They contain block UUIDs.
- `runs` counts the runs or timings behind the finding. `block`, `line` and
  `run` can be null. `line` refers to the source at `run.revision`.
- Always show `limitations`. Findings overlap with `suggestions`, so show one
  of the two lists.
- Treat an unknown `code` like any other finding. Never start or retry a run
  from an `action`.

## What the numbers cover

`runs` is the sum of `completed`, `failed` and `cancelled` for the selected
pipeline. A start alone contributes no timing or cost. For each partition,
the newest terminal event wins. One window can include several Git revisions.

| Field | Measurement |
| --- | --- |
| `duration` | Elapsed run time from `duration_ms`, including failed and cancelled runs. Schedule delay is separate. |
| `runs_with_stages` | Runs with at least one recorded block and timing pair. |
| `bottlenecks[].block` | Block UUID paired with `stage_ms` by position in each event's own `blocks` array. Matching UUIDs are grouped across runs. |
| `bottlenecks[].share_pct` | The block's share of all measured stage time. Worker startup and other time outside stages are excluded. The share is null when all stage times are zero. |
| `worker_usage.cpu` | One cumulative CPU checkpoint per sampled Python worker, in milliseconds. |
| `worker_usage.peak_rss_bytes` | Largest reported process peak across sampled workers. |
| `worker_usage.before_samples` | Number of checkpoints captured before a block, which can miss its entire execution. |

Run, block and CPU summaries report `samples`, `total_ms`, `mean_ms`,
`p50_ms`, `p95_ms` and `max_ms`. Percentiles use nearest rank. Missing
measurements are skipped. With no samples the count is zero and the
measurements are null. A recorded zero is a valid observation.

The final timed stage can be partial on failure or cancellation. Skipped
blocks contribute no samples. [Worker checkpoints](agents.md#observe-runs)
include startup and earlier blocks but exclude subprocesses and the
controller. They cannot assign CPU or memory to individual blocks.

## Recurring failures

`failure_patterns` groups failed runs by block and Python error category,
most frequent first. A cause seen in two or more runs also appears in
`suggestions` with a first check. At most three are suggested.

| Field | Meaning |
| --- | --- |
| `block`, `error_kind` | Block that raised the error and its fixed category, such as `key` or `connection`. |
| `runs` | Failed runs in the visible window with this block and category. |
| `lines` | Distinct lines in the block file, newest first. An edit can move the same error to another line. |
| `latest_partition`, `latest_revision`, `latest_timestamp_ms` | Newest matching failure. Open `latest_revision` before reading `lines[0]`, since the current file can differ. |
| `completed_since` | Completed runs recorded after the newest matching failure. Zero means no later success is visible. A later success does not prove the cause is fixed. |

Two errors with the same block and category can have different causes.
Compare their lines and revisions. `failures_without_cause` counts failed
runs without a valid category, line and block. These include older events,
quality checks, block time limits and lost workers. Unknown categories are counted
there and never returned. `other_failures` groups these runs by their last
recorded `block`, which can be null, and by `quality_failed`. Its remaining
fields match `failure_patterns`. Exception messages, class names and paths are
not part of the report.

## Estimate cost

Supply a finite, nonnegative `hourly_rate` per hour of run time in your
chosen currency. The report returns that rate and computes
`cost.estimated_total = duration.total_ms / 3600000 × hourly_rate`.
Without a rate or measured duration, `cost` is null.

The estimate covers measured run time in this window only. Concurrent
runs each contribute their full duration. Time between runs, billing
increments, storage, data transfer and separate services are excluded.
Compare with actual billing before changing capacity.

## Reuse the analyzer

Call `inspector::analyze(&history, pipeline, hourly_rate)` with a newest-first
`events` object or the event array itself. The caller must check
[view access](teams.md) and supply only authorized history. The analyzer
filters by exact pipeline ID and does no I/O. Propagate storage errors or
pass JSON null for unavailable history. An empty array means a successful
read with no visible events.

## Stage regressions

The inspector compares each block of the newest completed run with its
median across earlier completed runs in the visible window. A slowdown
requires at least five prior timings, an increase of at least one second
and a duration at least 1.5 times the median. Check the revision, input
size and attempts before attributing a change to code. Restored stages
can contribute zero-duration samples.

## Duration anomalies

`duration_anomalies` flags unusual block times anywhere in the visible
window, slow or fast. Stage regressions only check the newest completed run.
The two can report the same slowdown.

Only completed runs of the selected pipeline count. Failed and cancelled
runs are left out because their last stage can be partial. Zero-duration
stages are left out because [restored blocks](checkpoints.md) record zero.
A block needs at least eight remaining timings. Otherwise its UUID goes to
`insufficient_history` and nothing is flagged.

The expected range is the median plus or minus the largest of these values:

- 5.2 times the median absolute deviation, about 3.5 standard deviations
  for normally distributed timings
- Half the median, rounded up
- One second

| Field | Meaning |
| --- | --- |
| `min_samples` | Timings required per block, currently 8. |
| `compared_blocks` | Blocks with enough timings to check. |
| `insufficient_history` | Block UUIDs with too few timings. |
| `blocks` | Blocks with at least one anomaly, ordered by newest anomaly. Empty when none was found. |
| `blocks[].block`, `blocks[].samples` | Block UUID and number of timings used. |
| `blocks[].median_ms`, `blocks[].lower_ms`, `blocks[].upper_ms` | Median and inclusive bounds of the expected range. |
| `blocks[].slow`, `blocks[].fast` | Number of runs above and below the range. |
| `blocks[].runs` | Up to 10 anomalous runs, newest first, with `partition`, `revision`, `timestamp_ms`, `duration_ms` and `direction`. `direction` is `slow` or `fast`. |

The object is always present. If `compared_blocks` is zero, show that there
is not enough history instead of reporting no anomalies. Compare
`blocks[].runs.length` with `slow + fast` to detect a shortened list.
Render UUIDs and revisions as text. For example:

```json
{
  "min_samples": 8,
  "compared_blocks": 1,
  "insufficient_history": ["export_sales"],
  "blocks": [{
    "block": "load_sales", "samples": 20, "median_ms": 4000,
    "lower_ms": 2000, "upper_ms": 6000, "slow": 1, "fast": 0,
    "runs": [{
      "partition": "example-run", "revision": "0123abc",
      "timestamp_ms": 1767225600000, "duration_ms": 9100, "direction": "slow"
    }]
  }]
}
```

An anomaly is a prompt to investigate, not a diagnosis. Stage time includes
retries, and input volume is not recorded. A [cache hit](block-cache.md) or
an empty input can look fast. If a block changed speed for good, runs from
the less common period can be flagged until they leave the window. Highly
variable blocks get a wide range and can hide real slowdowns.
