# Review lineage and change impact

Use lineage before changing a block, table or column to find what else in the
pipeline needs review. The report combines `upstream_blocks` with tables and
columns you declare in metadata. It runs no blocks and contains names only,
without source code, parameters or rows.

## Declare tables and columns

Add `pipelark_lineage` to a block in `pipelines/<pipeline>/metadata.yaml`.

```yaml
blocks:
  - uuid: orders
    type: data_loader
    pipelark_lineage:
      reads:
        - table: raw.orders
          columns: [id, amount]
  - uuid: revenue
    type: data_exporter
    upstream_blocks: [orders]
    pipelark_lineage:
      writes:
        - table: mart.revenue
          columns:
            total: [raw.orders.amount]
            loaded_at: []
```

- `reads` lists tables and, optionally, the columns used.
- `writes` maps each output column to its `table.column` sources. Use an empty
  list for a column without a declared source.
- Omit `columns` when a block uses the whole table or its columns are unknown.
  Any column change in that table then affects each reader.

Table names accept up to four parts separated by dots, such as
`warehouse.sales.raw.orders`. Each part and column name can use letters,
digits, underscores, hyphens and dollar signs. Names are case-sensitive and
must match across blocks. Add a prefix when two connections share a table
name. An unknown field or invalid name stops the report without repeating the
rejected value.

Declarations describe the pipeline for this report only. They do not change
execution or grant database access. Keep credentials out of names.

## Decide whether to publish

In Studio, open the block you are changing and select **Lineage**. The report
starts from that block. To check a table or column instead, choose it from the
list at the top.

1. Read the count of blocks, tables and derived columns to review. A warning
   names blocks on the path without declarations. Their tables are unknown,
   so the count can be too low.
2. Check why each item is listed, such as `After orders` or
   `Reads raw.orders (id, amount)`. Each block also shows its kind. Check data
   exporters first, since they usually write to external destinations. A
   filter appears when there are more than eight items.
3. Select an item to trace its own impact. Use **Back to** to return.
4. Use **Open in editor** to read a traced block. Studio asks before it
   discards unsaved changes.

The report uses metadata from the active revision. It does not read the code
in your editor, so it cannot tell whether your edit changes a column.

## Read the impact

Each entry in `blocks`, `tables` and `columns` has an `impact` object. It
includes indirect effects, and blocks appear in execution order.

| Change | What is followed |
| --- | --- |
| Block | Downstream blocks, tables they write and blocks that use those tables. |
| Table | Blocks that use the table, then the same path as a block change. |
| Column | Blocks that use the column, then the same path. `impact.columns` lists only columns derived through declared sources. |

In the example, changing `raw.orders.amount` affects `orders`, `revenue` and
`mart.revenue`. The derived column is `mart.revenue.total`. For block and
table changes, review every column in each affected table.

A block can read a table written later in the same pipeline. The report
includes that reader because the change can reach it on the next run.

## Check for gaps

- `undeclared_blocks` lists blocks without `pipelark_lineage`. Their block
  dependencies are included, but their tables are unknown.
- `unresolved_sources` lists source columns that no block declares reading or
  writing. Look for a typo or a missing declaration.
- `columns: null` under a block's `reads` or `writes` means the whole table.
- `revision` identifies the Git commit, or is `null` for local files.

Other pipelines are never listed, even when they use the same table. Check
them separately, along with dashboards and other external consumers. An empty
impact means nothing was found in these declarations. It does not prove that
a change is safe. Use a [dry run](dry-run.md) to review potential writes.
