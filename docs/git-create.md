# Create a pipeline from a Git checkout in Pipe Studio

Start from a dedicated clean checkout with a local branch tracking a writable
`origin`. An empty project needs a committed `metadata.yaml` and a tracked
file such as `pipelines/.gitignore` to preserve the directory. Leave
`PIPELARK_GIT_REQUIRED_PIPELINES` unset until the named pipelines exist.

1. Configure the publisher's Git identity and noninteractive credentials
   outside the checkout. Set `PIPELARK_GIT_BRANCH` and opt in with
   `PIPELARK_GIT_WRITE=1`. Recovery mode blocks creation.
2. Set an optional `PIPELARK_GIT_DISPLAY_NAME` such as `example/orders`.
   Studio shows this label and the branch even before the first pipeline.
   Use a public-safe label of up to 96 ASCII letters, digits, spaces,
   underscores, periods, slashes or hyphens. Invalid labels fall back to
   `origin`. Studio never derives this label from the remote URL.
3. With [team access](teams.md), grant `view`, `create`, `edit` and
   `publish` on the exact new pipeline ID. A conflicting loader reference
   or unverifiable pipeline blocks creation under team access.
4. Refresh after Git sync, select **New pipeline**, choose a starter
   language and confirm **Create & push**. Studio publishes only the
   metadata and starter loader. It does not run or schedule the pipeline.

The Studio request pins the accepted SHA via `X-Pipelark-Revision`.
An existing pipeline or loader, a dirty checkout or a moved branch blocks
publication. The candidate uses an isolated index and one parent. The push
requires the remote branch to remain at that parent. On timeout or delayed
sync, check the remote commit and refresh before retrying. Git creation
requires the Studio request with a revision. The existing agent operation
for creation remains local-only.

For an editing controller, set `PIPELARK_DISABLE_RUNS=1` to reject run admission in Studio. Leave scheduling and independent CLI execution disabled separately.

## Restore a block

From the synchronized project root, list up to 50 recent first-parent commits
that changed the pipeline metadata or one of its current local block paths.
Each entry contains a full commit ID and a Unix timestamp in milliseconds.
The top-level `revision` identifies the accepted checkout. It can be newer
than the first entry if another pipeline changed.

```sh
pipelark pipelines revisions daily_sales
```

Set `old_sha` to the full ID you want to inspect.

```sh
pipelark pipelines snapshot daily_sales revenue "$old_sha"
```

The comparison returns the historical `code` and `revision` alongside
the current `original` and `current_revision`. The commit must be an ancestor
of the accepted revision. Both plans must reference the same block ID and
local path. A path can have history from before the block joined this pipeline.
Those earlier versions are unavailable through this comparison.

Review both texts. To restore the whole file, set `expected_sha` to the
`current_revision` you reviewed. With [publishing enabled](deployment.md#publish-block-edits),
this command **pushes immediately**.

```sh
pipelark pipelines restore daily_sales revenue "$old_sha" "$expected_sha"
```

This creates a new commit on top of the reviewed revision. It preserves the
other files, the current plan and the branch history. Every pipeline sharing
the file sees the change. The local CLI uses your OS account. With team
access, Studio checks edit and publish grants on all affected pipelines.
Restoring code does not undo a run or its external writes.

For [MCP source access](agents.md#edit-a-block), call `execute` with
`{"pipeline":"daily_sales","block":"revenue","at":"<old_sha>"}`. After
review, send a normal edit with the same pipeline and block. Copy
`current_revision` into `edit.revision`, `original` into `edit.original`
and the desired text into `edit.code`. Omit `at` when saving.

## Resolve a conflicting edit

When Git does not confirm a push, Pipelark reads the branch on `origin` for
up to 10 seconds. If the tip is the new commit, the edit succeeds and you do
not need to repeat it. Otherwise the error tells you what to do next. It never
includes the remote URL or Git output.

| Error starts with | Meaning | Next step |
|---|---|---|
| Revision changed, or The accepted revision changed | The checkout moved before the push. Nothing was published. | Follow the steps below. |
| Origin has a different commit | Someone else pushed, or a newer commit followed yours. | Look for the commit ID in the error, then follow the steps below. |
| Origin still has the revision you edited | The push was rejected or has not arrived. | Check write access, branch protection and Git hooks. Sync, then publish again. |
| Git push was not confirmed | `origin` could not be read either. | Restore credentials or network access, sync and look for the commit ID. |
| The branch is missing on origin | The branch was deleted or renamed. | Ask the repository owner to restore it. |
| The Git checkout has local edits | Nothing was published. | Ask the operator to review `git status` in the checkout. |

Studio keeps your draft in the open editor after these errors. Copy it before
you reload the block or the page.

1. Keep your draft and its original revision outside the checkout. If the
   error names a commit or the result has `published` with `synced: false`,
   first check whether the remote already contains your change.
2. Sync the checkout. Run `pipelark studio git.sync` as an operator or
   wait for the next successful poll. In a standalone checkout, run
   `pipelark sync "$PIPELARK_GIT_BRANCH"`.
3. Set `draft_base` to the full revision you started editing. In a private
   terminal, compare the draft with both
   `code` (the base) and `original` (the latest accepted text).

   ```sh
   comparison=$(pipelark pipelines snapshot daily_sales revenue "$draft_base")
   printf '%s\n' "$comparison"
   ```

4. Combine the changes in `../merged.py`. After review, publish with the
   exact text and revision from that comparison.

   ```sh
   printf '%s\n' "$comparison" |
     jq --rawfile merged ../merged.py '{original, revision: .current_revision, code: $merged}' |
     pipelark pipelines edit daily_sales revenue
   ```

If the branch moves again, repeat the comparison. The publisher requires
the remote tip to match the parent of the new commit. Never force-push to
resolve a conflict.

## Recover a paused sync

Active runs keep the snapshot they started with while the branch moves.
Closing Studio during a sync does not interrupt the checkout update.

If a rejected commit is removed from `origin`, the next sync accepts a
replacement that descends from the local commit. If `origin` no longer
contains the local commit, sync pauses, reports its short ID and leaves the
checkout unchanged. Restore that commit on `origin` and add a revert when you
need to undo it. Otherwise, ask the operator to realign the checkout.

Stopping the controller or host can still interrupt Git. If later updates
fail, ask the operator to check for a running Git process, a stale
`.git/index.lock` and partial changes in `git status` before repairing it.
