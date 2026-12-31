# Check a block before publishing

In a Mage project, pipelines can share one block file. Publishing an edit to
`transformers/clean.py` changes every pipeline that lists `clean` as a Python
transformer. The impact report finds those pipelines and the blocks that run
after it in each one. It reads metadata only and starts no blocks.

## Request the report

Select **Impact** in the editor or run `pipelark pipelines impact daily_sales revenue`.
Studio CLI accepts `pipelark studio blocks.impact daily_sales --input` with
`{"input":{"block":"revenue"}}` on stdin. HTTP Code Mode accepts the same
input with `action: "blocks.impact"` and `pipeline: "daily_sales"`.

Send a GET request with the pipeline ID and block UUID. On a local Studio
without an access policy, use this command.

```sh
curl -H 'X-Pipelark: 1' \
  http://127.0.0.1:7788/api/impact/daily_sales/revenue
```

For the [demo pipeline](cli.md#try-the-demo), the response includes these
fields. `limitations` is omitted here.

```json
{
  "pipeline": "daily_sales",
  "block": "revenue",
  "revision": null,
  "source": "transformers/revenue.py",
  "mode": "static",
  "executed": false,
  "restricted": false,
  "summary": {"pipelines": 1, "affected_blocks": 2, "exporters": 0},
  "pipelines": [
    {
      "uuid": "daily_sales",
      "executable_blocks": 4,
      "affected": [
        {"uuid": "revenue", "kind": "transformer"},
        {"uuid": "summary", "kind": "transformer"}
      ]
    }
  ],
  "unverified": []
}
```

- `pipelines` includes the requested pipeline and each visible pipeline that
  uses the same source file. Two blocks with the same UUID but a different
  type or language use different files, so they do not match.
- `affected` starts with the edited block, followed by its direct and indirect
  consumers in execution order.
- `summary.affected_blocks` counts a block once per pipeline.
- `summary.exporters` counts affected data exporters, including the edited
  block. Review these first. Other block types can also write externally.
- `revision` is the analyzed Git commit, or `null` for local files. Compare it
  with the revision of your open block. If they differ, reload before deciding.

An unknown block, a missing source file or a custom `file_source` on the
edited block returns status 422 with a short reason.

## Check for gaps

`unverified` lists pipelines that need a manual check, each with a `reason`.
A pipeline appears there when Pipelark cannot plan it, or when one of its
blocks sets a custom `file_source` that may point to the same file. It can
appear in both lists. While `unverified` has entries, the block may be shared
more widely than `pipelines` shows.

The report needs `view` access to the requested pipeline. With an
[access policy](teams.md), `restricted` is `true` and pipelines you cannot
view are omitted from every list and count. The report does not say whether
any exist. Publishing still checks them and refuses a shared block unless you
can edit and publish all its pipelines.

The report does not read block code, so it cannot tell whether your edit
changes an output. It also misses helper modules, blocks that import another
block's file and pipelines that read a table written by this one. Use
[Lineage](lineage.md) for declared tables and a [dry run](dry-run.md) to
review potential writes.
