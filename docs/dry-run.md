# Preview a native pipeline

Use a dry run to review block order, required inputs and potential writes
before starting a pipeline. The report identifies the pipeline and its Git
`revision` (`null` for local files). A dry run returns `mode: "static"` and
`executed: false`. It creates no run, partition or history event.

## Read the graph

The native planner validates the project and pipeline metadata. A cycle,
missing parent or unsupported setting stops the preview. The planner
skips non-executable blocks and selects the earliest declared ready block
at each step.

Three errors need a fix outside the block graph. `pipelark plan` can still
pass for the first two because it does not check native settings.

| Dry run error | Fix |
| --- | --- |
| Invalid native settings | Make `variables` a mapping, quote [toolchain versions](languages.md#pin-go-and-rust-versions) and give `pipelark_executor` a pool alias or `local`. |
| No worker pool for this controller role | Select a pool with `pipelark_executor` or `PIPELARK_DEFAULT_EXECUTOR`. [Split roles](executors.md) reject local execution. |
| Invalid `pipelark_output` | Use an [output policy](languages.md#python-output-policies) on a Python block only. |

For the [demo pipeline](cli.md#try-the-demo), the `steps` array describes
this sequence.

| `order` | `level` | `uuid` | `upstream` | `downstream` |
| ---: | ---: | --- | --- | --- |
| 1 | 1 | orders | — | revenue, customers |
| 2 | 2 | revenue | orders | summary |
| 3 | 2 | customers | orders | summary |
| 4 | 3 | summary | revenue, customers | — |

`order` is the planned sequential execution order. `level` starts at 1
and increases by one from the deepest parent. Blocks on the same level
can be independent even though the worker runs them one at a time.
`upstream` preserves positional input order. `downstream` lists direct
consumers in execution order. `timeout_seconds` is the shorter positive
block or controller limit, or `null` if neither applies.

## Declare required parameters

Add `pipelark_required_parameters` to a block in
`pipelines/<pipeline>/metadata.yaml`. Use parameter names only, with
letters, digits, underscores or hyphens. For example, a loader can
require two parameters and supply a default for one.

```yaml
variables:
  region: south
blocks:
  - uuid: orders
    type: data_loader
    pipelark_required_parameters: [region, batch_size]
```

The step lists both names in `required_parameters`. At the pipeline level,
`required_parameters` combines all declarations, `default_parameter_names`
lists the string keys of `variables`, and `parameters_without_defaults`
contains only `batch_size` in this example. A key with a null default still
counts as present. The report omits values and connection details.

These declarations guide the preview only. They do not change worker
behavior or enforce inputs on a real run. An empty list means no requirements
were declared. The preview does not infer parameters from source, inspect
worker variables, consult schedules or apply run overrides.

## Review write risk

Each step includes `write_risk` and `write_reason`. A declared exporter
gets `expected`. All other blocks get `possible`, including SQL loaders.
SQL steps also carry a `warning` if the configuration lacks a single
non-empty connection alias. The preview never contacts the database.

The simulation reads only regular project and pipeline metadata files.
It does not read or compile block sources, launch workers, resolve secrets
or make network requests. It cannot predict outputs, validate packages
or prove that a real run will succeed or avoid writes.
[Check sources](../README.md#coming-from-mage) separately and
[review delivery safety](reconciliation.md#before-replaying-a-write)
before replaying a pipeline.
