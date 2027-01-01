# Gate a Mage migration

Check a batch of pipelines before switching schedulers. The gate joins three
existing offline checks into one decision.

| Evidence | Command it runs | What must hold |
| --- | --- | --- |
| Inventory | `pipelark pipelines check` | Every pipeline is listed. Selected ones are plannable without source issues. |
| Static plan | `pipelark pipelines dry-run` | The static [plan](dry-run.md) names the selected pipeline and has unique blocks in order with the expected count. |
| Offline parity | `pipelark parity` | Every declared exporter has [export pairs](reconciliation.md#batch-parity). All pairs match and each block has at least one with rows. |

The gate never runs a pipeline or changes a schedule. It calls these commands
with a clean environment, so Git sync, database settings and inherited
credentials do not reach them. It needs Python 3.11 or later. Set
`PIPELARK_PYTHON` if `python3` is an older version.

## Collect exports without duplicate jobs

Mage stays the only scheduler and the only production writer. Each partition
needs one extra run, on Pipelark, into an isolated destination.

1. Choose a closed partition that a scheduled Mage run already delivered.
   Export its committed rows as the Mage side. Do not trigger, retry or
   backfill Mage to create a baseline.
2. Confirm that the inputs for that partition have not changed since the Mage
   run, or use a snapshot. Otherwise a difference proves nothing.
3. Never start Mage on the project copy. It loads `triggers.yaml` and can
   start every active trigger a second time.
4. Point every write in the copy at an isolated destination, including audit
   tables, callbacks and notifications. Use credentials that cannot write
   to production.
5. With the owner's approval to execute blocks, run the pipeline once by hand.
   Set the same time window explicitly and do not create a schedule for it.

   ```sh
   pipelark pipelines run daily_sales --cwd /private/mage-copy
   ```

6. Export the isolated rows as the Pipelark side. To repeat a run, clear the
   isolated destination first, or appended rows appear as duplicates.

## Run the gate

1. Copy the Mage project to a trusted local directory. Keep its schedules on Mage.
2. [Collect both exports](#collect-exports-without-duplicate-jobs) and write the
   [parity manifest](reconciliation.md#batch-parity) in a private directory
   outside the project and any Git checkout.
3. Save the gate manifest in that same directory. In `checks`, map each block
   ID to its parity checks by one-based position, using each check once.
   Include every `data_exporter` in the plan. Add other blocks that write.
   List pipelines staying on Mage in `hold`.

   ```json
   {
     "format": "pipelark-migration-gate-v1",
     "parity": "batch.json",
     "pipelines": [
       {"id": "daily_sales", "checks": {"export_orders": [1, 2], "export_totals": [3]}},
       {"id": "daily_refunds", "checks": {"export_refunds": [4]}}
     ],
     "hold": ["streaming_orders"]
   }
   ```

4. Run the gate. Capture stdout and the exit code together.

   ```sh
   pipelark migration-gate /private/mage-copy /private/migration/gate.json
   ```

Leave the project copy and exports unchanged until it finishes. The three
checks use the same binary that runs the gate. Pass `--pipelark` to use another.

## Read the report

| Exit | Status | Action |
| --- | --- | --- |
| 0 | `ready` | Continue with the [cutover checks](reconciliation.md#cutover-and-rollback), then [switch one schedule](#switch-one-schedule-without-overlap). |
| 1 | `blocked` | Hold the switch and resolve the reasons below. |
| 2 | `error` | Fix the input. At least one check could not complete. |

The report is one JSON object. `pipelines` uses the one-based `index` from the
gate manifest. Pipeline names, filenames, keys and values are omitted, but
counts can still reveal business volume. Keep the report private.

`coverage` counts pipelines by decision. `unlisted` pipelines exist in the
project but not in the manifest. `unknown` ones are listed but missing from
the project. Either count above zero blocks the gate.

| Reason | Meaning |
| --- | --- |
| `not_in_inventory` | The project copy has no such pipeline. |
| `not_plannable` | The native planner rejects it. Run `pipelark pipelines check` for the cause. |
| `source_issues` | A block file is missing or needs changes. The same command lists it. |
| `plan_failed`, `plan_changed` | The plan could not load, or the project changed during the check. |
| `parity_different` | At least one export pair differs. |
| `parity_error` | At least one export pair could not be compared. |
| `exporter_not_covered` | A declared exporter has no parity check. See [Fix missing exporter coverage](#fix-missing-exporter-coverage). |
| `block_not_in_plan` | `checks` names a block that the pipeline does not execute. |
| `no_rows_compared` | At least one block has only pairs that are empty on the Mage side. Add a partition with rows or move the pipeline to `hold`. |

An empty pair is accepted only with `allow_empty` in the parity manifest.
Otherwise it is a `parity_error`. `empty_pairs` counts pairs without Mage
rows. Confirm each one was expected, even when the status is `ready`.

A missing export produces `parity_error` for its pipeline. A missing parity
manifest produces a top-level `parity_failed`. Both exit with code 2.

The gate checks that comparison indexes run from 1 through the reported total
in order. A match requires row and null counts on both sides to agree and all
five difference counts to be zero. Missing counts, inconsistent summaries or
a parity exit code that disagrees with the checks invalidate the report.
Regenerate the evidence before retrying. A top-level `error` means no
decision was made.

| Error | Fix |
| --- | --- |
| `invalid_arguments`, `invalid_manifest`, `manifest_too_large`, `read_failed` | Correct the command or the gate manifest (up to 1 MiB). List each pipeline and check once. |
| `exports_not_isolated` | Move the manifests and exports outside the project and any Git checkout. |
| `checks_not_assigned` | Assign every parity check to one block. |
| `pipelark_not_found` | Correct the path passed with `--pipelark`. |
| `inventory_failed`, `parity_failed`, `unexpected_report` | Run the matching command from the first table directly. Use one Pipelark version throughout. |

### Fix missing exporter coverage

`uncovered_exporters` locates each gap by its `order` in the static plan. It is
empty when every declared exporter is covered and `null` when the plan was not
checked. This entry has one gap, at step 4:

```json
{"index": 1, "status": "blocked", "pairs": 2, "empty_pairs": 0, "exporters": 2,
 "uncovered_exporters": [4], "reasons": ["exporter_not_covered"]}
```

1. Find the pipeline at that `index` in the gate manifest.
2. Preview its plan and read the `uuid` of the step with that `order`.

   ```sh
   pipelark pipelines dry-run daily_sales --cwd /private/mage-copy --json
   ```

3. If `block_not_in_plan` is also listed, look for a misspelled block ID in `checks`.
   Otherwise, export both sides for that block and append the pair to the parity manifest.
   Appending keeps existing check positions unchanged.
4. Map the block to its check positions in `checks` and run the gate again.

## Switch one schedule without overlap

A `ready` report does not authorize this step. Get approval for the pipeline
and its time window first. Mage details below were checked in the source of
0.9.78 and 0.9.81. Confirm them on your version.

1. Save the [Pipelark schedule](teams.md#manage-a-local-schedule) **paused**, with
   the same times and time zone. A schedule first saved as active includes the
   current minute, which Mage may also have started. Resuming a paused one takes
   effect from the next minute.
2. Pause the Mage trigger. If the pipeline has a `triggers.yaml`, also set
   `status: inactive` in the branch that Mage deploys or syncs. Mage copies that
   file over the trigger state, so a later sync can turn it on again. Disable API
   and event triggers and any external caller too.
3. Wait for running Mage runs to finish and cancel the queued ones. Pausing
   stops neither. Queued runs start when the trigger is enabled again.
4. Record the last partition committed at the destination.
5. Resume the Pipelark schedule before the next partition is due. Minutes that
   passed while it was paused are not queued.

**Check Mage deliveries before any backfill.** Pipelark history does not include
Mage runs. A [backfill preview](backfill.md) can show a minute that Mage delivered
as `gap`, which is selected by default. Pass only `minutes` that you confirmed are
missing at the destination.

To roll back, pause the Pipelark schedule, drain its active run and reconcile
the destination. Check for queued Mage runs, then enable the trigger in Mage
with **create initial pipeline run** off. Restoring an old `triggers.yaml` instead
keeps its earlier `last_enabled_at`, so Mage can run the current interval again
even if Pipelark already delivered it.

## Limits

`exporters` counts declared exporters. The gate requires coverage only for
those. Other blocks can also write. The manifest mapping is your declaration.
The gate cannot tell which block, run or destination produced an export,
whether a partition was left out, or whether credentials, packages, triggers
and alerts work. Review those separately before cutover.
