# Pipeline costs

Use the `costs` report to see which stages take the most time, how much time
went to failed runs and what each block and run may have cost. It reads
[run history](history.md) without running blocks or contacting a billing
service.

## Read the report

Open **Costs** in Studio, or set the rate in the environment for the CLI:

```sh
PIPELARK_HOURLY_RATE=0.5 pipelark pipelines costs daily_sales
```

1. Check `runs` and `limitations`. The report covers only finished runs
   visible to you, and one window can span several revisions.
2. Read `measured` first. These values come from recorded events.
3. Supply an hourly rate for your worker to fill `estimated`. Studio repeats
   the rate above the amounts and marks each estimate with `≈`.
4. Review `suggestions`, then work through `stages` from the top. They are
   ranked by total recorded time. Compare samples and mean time to tell a
   slow block from a short one that runs often.
5. Expand a run under **Runs** in Studio, or read `recent_runs`, to see how
   its cost splits between blocks and time outside them.
6. Compare the estimate with your actual bill before changing capacity.

Studio rounds estimates to three significant digits, and the 30-day
projection to two. The report JSON keeps the unrounded values.

## Measured values

| Field | Meaning |
| --- | --- |
| `measured.duration` | Run time across completed, failed and cancelled runs, with the statistics described in the [Inspector](inspector.md#what-the-numbers-cover). |
| `measured.failed_ms`, `failed_pct` | Full duration of failed runs and their share of all run time. Blocks that finished before the failure are included. |
| `measured.cancelled_ms` | Full duration of cancelled runs, kept apart from failures. |
| `measured.outside_blocks_ms` | Run time spent outside blocks, such as worker startup. Null when no measured run recorded its block list. |
| `measured.extra_attempts` | Minimum number of block attempts beyond the first. History does not time each attempt separately. |
| `measured.worker_usage` | CPU and peak memory checkpoints of the Python worker, when available. |
| `measured.cpu_pct`, `cpu_pct_runs` | CPU time divided by run time, over completed runs with a checkpoint after their last sampled block. It can exceed 100% with several threads. |
| `stages[]` | Time, mean, share and samples per block. `failed_runs` counts failures where it was the last attempted block. `executions` leaves out samples of zero, which [restored blocks](checkpoints.md) record. |
| `recent_runs[]` | The latest 20 measured runs, newest first, with `partition`, `revision`, `state`, `started_ms`, `duration_ms` and the time of each entry in `blocks`. |

CPU and memory cover the Python process and cannot be assigned to blocks.
They exclude subprocesses and work done by a remote database. Runs without
a checkpoint are missing from those values, not counted as zero.

## Estimated values

`estimated` is null without a finite, nonnegative rate or a measured run.
The rate is the price of one hour of run time in your chosen currency.

| Field | Calculation |
| --- | --- |
| `total` | Total run time in hours × hourly rate. |
| `mean_run` | Mean run time in hours × hourly rate. |
| `failed_runs`, `cancelled_runs` | Their run time in hours × hourly rate. |
| `outside_blocks` | `measured.outside_blocks_ms` in hours × hourly rate. |
| `projection_30d.runs` | (Measured runs − 1) ÷ days between the first and last start × 30. |
| `projection_30d.cost` | Projected runs × mean run cost. |
| `stages[].estimated_cost` | Recorded stage time in hours × hourly rate. |
| `stages[].cost_per_execution` | `estimated_cost` ÷ `executions`. Null without a rate or when the block never ran. |
| `recent_runs[].estimated_cost` | Duration of that run in hours × hourly rate. |
| `recent_runs[].blocks[].estimated_cost` | Time of that block in the run, in hours × hourly rate. |
| `recent_runs[].outside_blocks_cost` | Run time left after its blocks, in hours × hourly rate. |

The projection is null with fewer than three measured runs or less than one
day between the first and last start. It assumes the visible pace continues,
so a backfill, a pause or a new schedule can distort it. Studio shows how
many runs and days it was projected from. Trust it less when that window is
short.

## Avoid double counting

Blocks run one at a time inside a run. For each entry in `recent_runs`, the
blocks plus `outside_blocks_ms` equal `duration_ms`. Use the run amount or its
parts, never their sum.

- Retries and the waits between them are already in the block's time.
  `extra_attempts` adds no cost.
- `failed_runs` and `cancelled_runs` are parts of `total`.
- Worker CPU time is part of run time and is not priced separately.
- Each partition counts once, using its newest finished event.

`outside_blocks_ms` is null for a run without a block list, or when its block
times exceed its duration. The time of that run stays in `total` without
a complete split.

## Know what is excluded

All estimates exclude idle capacity, billing increments, storage, data
transfer and separate services such as a warehouse. Concurrent runs each
contribute their full duration.

## Set a budget

In Studio, enter a 30-day budget in the currency of your hourly rate. Studio
compares it with `projection_30d.cost` and shows the amount left or over.
A gap under 5% of the budget is reported as close, because the projection
is too rough to separate the two.
The budget is saved in this browser for each pipeline ID. Clear the field to
remove it. It is a visual check: it sends no alert, stops no run and is
absent from the report JSON.

## Reuse the analyzer

Call `costs::analyze(&history, pipeline, hourly_rate)` with a newest-first
`events` object or the event array itself. The caller must check
[view access](teams.md) and supply only authorized history. The analyzer
does no I/O. Pass JSON null when history is unavailable.
