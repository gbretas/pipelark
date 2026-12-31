# Shadow Mode

Compare captured results across several partitions without starting a second writer.
The command reads JSONL locally and uses a temporary SQLite index. It does not
execute a project, connect to a database, switch triggers or publish results.

1. Keep a single writer. Export the same immutable input window from each
   system's isolated results. Give the candidate no production write credentials.
2. Create one directory per partition. Put both sides of each check in it,
   using the same names across directories. Use distinct regular files, even
   if two partitions have identical results.
3. List checks in dependency order in a shared parity manifest. For example,
   each directory below contains four files.

```json
{
  "format": "pipelark-parity-v1",
  "checks": [
    {"mage":"mage-clean.jsonl","pipelark":"new-clean.jsonl","key":["order_id"]},
    {"mage":"mage-totals.jsonl","pipelark":"new-totals.jsonl","key":["day","region"]}
  ]
}
```

Pass directories from oldest to newest. Write the report outside the input directories.

```sh
pipelark shadow checks.json day1 day2 day3 > report.json
```

Exit 0 means all supplied checks matched, 1 means differences and 2 means
incomplete evidence or an input error. Review the report even on a nonzero exit.
In Studio open **Migrate from Mage → Shadow Mode** and select the report
(up to 8 MiB). The browser reads it locally. Never select raw exports.

The JSON uses one-based directory and check positions. Each partition reports
the first non-matching check, counts of changed, missing, extra and duplicate keys,
and input errors. The first issue is a lead, not proof of causality. The final
streak counts only consecutive matches at the end. A later match cannot clear
an earlier failure. No row values, filenames or keys appear in the report.

Use non-null unique keys. Empty exports fail unless the check explicitly sets
`allow_empty` to true. The limit is 10,000 checks across all directories.
The command cannot detect omitted partitions, mislabeled snapshots or
differences in external side effects. Verify those separately before cutover.
