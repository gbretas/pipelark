# Compare two runs

Compare a slow or failed run with an earlier one to see which block accounts
for the difference. The comparison uses events already loaded from
[run history](history.md). It runs no blocks and reads no output.

## Start from a run

1. Open the pipeline and select **History**.
2. Expand a finished run and select **Compare with previous completed run**.

Studio opens **Compare runs** with that run as **B** and the closest earlier
completed run as **A**. Change either side in the dialog. The button is
missing when the loaded history has no earlier completed run.

**Compare runs** in **History** and **Run overview** opens the same dialog
with the two newest finished runs.

## Read the result

**Where the time changed** lists up to five blocks with the largest change.
The remaining blocks are added together under **Other blocks**. The table
below shows both runs side by side, with every block matched by ID.

| Entry | Meaning |
| --- | --- |
| `+` | B spent more time than A. |
| `−` | B spent less time than A. |
| `added in B`, `removed in B` | Only one of the runs planned the block. |
| `not reached in A`, `not reached in B` | The run planned the block but stopped before starting it. |
| **Outside blocks** | Run time not recorded in any block, such as worker startup. |

Blocks run one at a time, so these entries add up to the duration change,
apart from display rounding. Time that a run did not spend on a block counts
as zero. A failed run can look faster because it stopped early.

The list is hidden when either run has no block timings, as in older events.

## Limits

- The dialog covers finished runs of one pipeline in the loaded history,
  which holds up to 50 events. Filtered schedule views have no button.
- Block time includes retries. History stores total attempts for the run,
  not attempts per block.
- Runs can differ in revision, parameters and data volume. A slower block is
  a lead to investigate and does not identify the cause.
- For a baseline from several runs, use the [Inspector](inspector.md).
- Matching timings or states do not prove that the destinations match. Use
  [reconciliation](reconciliation.md) to compare delivered rows.
