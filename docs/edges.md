# Edit pipeline dependencies

Use **Edit inputs** in Studio to change which blocks feed each other. The
editor works on a draft and writes `pipelines/<pipeline>/metadata.yaml` only
when you select **Save inputs**. It never runs a block.

The button appears for local projects. It is hidden when Git sync is enabled,
in recovery mode and for teams without the `edit` action. In those cases,
change the metadata in the source repository. With Git sync, the API, CLI and
MCP can still [read dependencies](#read-with-git-sync).

## Change inputs

- **Drag.** Drag a block onto the block that should receive its output. Over a
  valid block, the line snaps to it in teal and the text below the graph names
  the input that will be added. A dashed red line means the input will be
  refused, and the text gives the reason. Release outside a block to cancel.
- **Keyboard.** Move to the receiving block with Tab and press Enter. Choose a
  block under **New input**, then select **Add input**. Use **Remove** beside
  an input to disconnect it. Use these controls too when the receiving block is
  scrolled out of view, because dragging does not scroll the graph.

New connections are teal and removed ones are dashed red. Every change is also
listed as text before you save. Closing the dialog with unsaved changes asks
for confirmation.

A block receives inputs as positional arguments in the listed order. New
inputs go last. To reorder, remove an input and add it again. Update the block
code when its arguments change, because the editor does not modify source.

## What is checked

Studio refuses duplicate inputs and loops while you edit. On save, the server
applies the native planner rules to the new metadata before replacing the
file. A cycle, missing block or unsupported setting leaves the file unchanged.
A pipeline that already fails planning must be repaired by hand first.

Only the affected `upstream_blocks` and `downstream_blocks` lists are
rewritten. Other lines keep their comments and formatting. The result must
match the requested change exactly, or the save stops. Edit the file by hand
when a list contains comments, uses anchors or belongs to an inline mapping.

## Concurrency and permissions

- Saving requires that no run or other edit is active in this Studio. Split
  roles also use the project lock.
- The save fails if the metadata changed after the dialog opened. Reopen it to
  start from the current file.
- The new file is written beside the original and then renamed, so readers see
  either the old or the new version.
- File mode and ownership are preserved. The save fails if the file is
  read-only or its owner cannot be kept. Extended attributes and access control
  lists are not copied.
- Text editors, Mage and runs started from the command line do not use these
  locks. Avoid changing or running the same pipeline there while saving.

## API

Both requests need the `X-Pipelark: studio` header and the usual Studio
credentials.

| Request | Result |
| --- | --- |
| `GET /api/edges/{pipeline}` | `{pipeline, revision, version, blocks: [{uuid, upstream}]}` |
| `PUT /api/edges/{pipeline}` | `204` after saving |

`PUT` accepts the `version` from the read and the complete ordered inputs of
each changed block. Omitted blocks stay as they are.

```json
{"version": "<sha256>", "upstream": {"summary": ["revenue", "customers"]}}
```

`409` means a run or edit is active. `422` returns the reason the change was
refused, including a stale `version`. `403` means the caller lacks `view` or
`edit`.

## Read with Git sync

`GET` needs only `view` and works with Git sync enabled. It reads the pipeline
from the last accepted commit and returns that commit as `revision`. Local
projects return `null`. Uncommitted changes in the checkout are never returned.

The read does not fetch or write to the repository. It returns `422` before the
first successful sync, or when the checkout no longer matches the accepted
commit. Saving stays refused with Git sync, even with a current `version`.
Recovery mode refuses both requests.

## CLI and MCP

`edges.get` and `edges.set` use the same checks and locks as the dialog. Both
need a running native Studio. `edges.set` also needs a local project without
Git sync.

| Action | Arguments | Team actions | Result |
| --- | --- | --- | --- |
| `edges.get` | `pipeline` | `view` | `{pipeline, revision, version, blocks: [{uuid, upstream}]}` |
| `edges.set` | `pipeline` and `input` with `version` and `upstream` | `view` and `edit` | `{"status": 204}` after saving |

Read the current inputs first, then send the returned `version` with the
complete ordered inputs of each block you want to change. An empty list
disconnects a block from all its inputs.

```sh
pipelark studio edges.get daily_sales
printf '%s\n' '{"input":{"version":"<sha256>","upstream":{"summary":["revenue","customers"]}}}' | pipelark studio edges.set daily_sales --input
```

Over MCP, send the same fields to `execute`.

```json
{"action":"edges.set","pipeline":"daily_sales","input":{"version":"<sha256>","upstream":{"summary":["revenue","customers"]}}}
```

MCP needs `PIPELARK_MCP_OPERATE=1` for both actions and `PIPELARK_MCP_WRITE=1`
for `edges.set`. With [approval](approval.md) enabled, `edges.set` returns a
proposal first. A save refused after approval, such as one with a stale
`version`, still spends that approval.

The `version` changes on every save. Call `edges.get` again before the next
edit, and after any error or timeout to see whether the change was saved.
