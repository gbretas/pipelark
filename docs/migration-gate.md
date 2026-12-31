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
credentials do not reach them. It needs Python 3.11 and the `pipelark` binary.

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

4. From the Pipelark checkout, run the gate. Capture stdout and the exit code together.

   ```sh
   python3 -I -B scripts/migration_gate.py /private/mage-copy /private/migration/gate.json \
     --pipelark target/release/pipelark
   ```

Leave the project copy and exports unchanged until it finishes. Omit
`--pipelark` if the binary is on `PATH`.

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
| `exporter_not_covered` | A declared exporter has no parity check. `pipelark pipelines check` lists them in `exporters_to_review`. |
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
| `pipelark_not_found` | Pass the binary with `--pipelark`. |
| `inventory_failed`, `parity_failed`, `unexpected_report` | Run the matching command from the first table directly. Use one Pipelark version throughout. |

## Limits

`exporters` counts declared exporters. The gate requires coverage only for
those. Other blocks can also write. The manifest mapping is your declaration.
The gate cannot tell which block, run or destination produced an export,
whether a partition was left out, or whether credentials, packages, triggers
and alerts work. Review those separately before cutover.
