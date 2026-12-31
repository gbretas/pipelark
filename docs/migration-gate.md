# Gate a Mage migration

Check a batch of pipelines before switching schedulers. The gate joins three
existing offline checks into one decision.

| Evidence | Command it runs | What must hold |
| --- | --- | --- |
| Inventory | `pipelark pipelines check` | Every pipeline is listed. Selected ones are plannable without source issues. |
| Static plan | `pipelark pipelines dry-run` | The [plan](dry-run.md) loads and matches the inventory's block count. |
| Offline parity | `pipelark parity` | Every declared exporter has [export pairs](reconciliation.md#batch-parity). All pairs match and each block has at least one with rows. |

The gate never runs a pipeline or changes a schedule. It calls these commands
with a clean environment, so Git sync, database settings and inherited
credentials do not reach them. It needs Python 3.11 or later. Set
`PIPELARK_PYTHON` if `python3` is an older version.

## Run the gate

1. Copy the Mage project to a trusted local directory. Keep its schedules on Mage.
2. Prepare the exports and the [parity manifest](reconciliation.md#batch-parity)
   in a private directory outside the project and any Git checkout.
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
| 0 | `ready` | Continue with the [cutover checks](reconciliation.md#cutover-and-rollback). |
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

A top-level `error` means no decision was made.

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

## Limits

`exporters` counts declared exporters. The gate requires coverage only for
those. Other blocks can also write. The manifest mapping is your declaration.
The gate cannot tell which block, run or destination produced an export,
whether a partition was left out, or whether credentials, packages, triggers
and alerts work. Review those separately before cutover.
