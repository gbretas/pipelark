# Propose a block edit on a new branch

Pipelark can push one block edit to a new branch on `origin` and return a
link that opens a GitHub pull request. The configured branch, the checkout
and running pipelines do not change. Merging stays in your normal review.

## Enable it

1. Prepare a dedicated clean clone with a Git identity and one write
   destination, as in [Publish block edits](deployment.md#publish-block-edits).
2. Set the variables on the controller and restart it.

   ```sh
   export PIPELARK_GIT_BRANCH=main
   export PIPELARK_GIT_PROPOSE=1
   ```

3. With [team access](teams.md), grant `view`, `edit` and `publish` on every
   pipeline that shares the block. A missing grant or an unverifiable
   pipeline blocks the edit.

The feature is off by default. It does not need `PIPELARK_GIT_WRITE`, which
controls direct pushes to the configured branch. Leave that variable unset
to make branches the only way to publish. Recovery mode blocks both.

Pipelark never merges. Use a repository rule to protect the configured
branch, because the publisher's credentials can still write to it outside
Pipelark. Pushing a branch can start CI workflows with your code, so review
which secrets those workflows expose to branch pushes.

## Send an edit for review

In Studio, open a block and choose **Impact** to check downstream readers.
Edit the source and choose **Propose**. The draft stays open while you review
the branch. **Commit & push** writes directly to the configured branch when
that option is enabled.

From a dedicated checkout, run `pipelark pipelines show daily_sales revenue > ../edit.json`
with the output outside the checkout. Add a `code` field with the proposed
source, keeping `original` and `revision` unchanged. Submit it with
`pipelark pipelines propose daily_sales revenue < ../edit.json`.

For Studio CLI, pipe `{"input":{"block":"revenue","edit":{...}}}` with the
three edit fields to `pipelark studio blocks.propose daily_sales --input`.
For HTTP Code Mode, use the same payload with `action: "blocks.propose"` and
`pipeline: "daily_sales"`. This requires both `PIPELARK_MCP_OPERATE=1` and
`PIPELARK_MCP_WRITE=1` and is subject to the controller's approval policy.

## What happens

The request carries the `original` text, the new `code` and the full
`revision` you opened. Pipelark then:

1. Requires that revision to be the accepted one and the checkout to be clean.
2. Compares `original` with the raw Git blob and checks Python syntax.
3. Builds a commit with a temporary index. Its only parent is that revision.
4. Runs the `PIPELARK_GIT_REQUIRED_PIPELINES` preflight, if configured.
5. Pushes to `pipelark/<block>-<hash>` only if that branch does not exist.

The hash covers the revision, path and code. Repeating the same edit selects
the same branch, so a retry after a timeout cannot create a duplicate.

```json
{
  "proposed": "<commit>",
  "branch": "pipelark/revenue-3f2a9c0d1e4b",
  "base": "main",
  "revision": "<the revision you edited>",
  "pull_request": "https://github.com/example/orders/compare/main...pipelark%2Frevenue-3f2a9c0d1e4b?expand=1"
}
```

Open `pull_request` to review the diff and create the pull request. Pipelark
does not call the GitHub API. The link contains the repository owner and name
but no credentials. It is `null` when `origin` is not on github.com or uses
an SSH host alias. The push still succeeded, so open the branch on your host.

`proposed` does not mean active. Runs and schedules keep the accepted
revision until someone merges the branch and Git sync accepts the result.

## Errors

| Error starts with | Next step |
|---|---|
| Branch edits are disabled | Ask the operator to set `PIPELARK_GIT_PROPOSE=1`. |
| Revision changed, or The accepted revision changed | Keep your draft, reload the block and compare. |
| Another branch edit is in progress | Try again when it finishes. |
| `refs/heads/pipelark/...` already exists on origin | Review that branch. It usually holds this same edit from an earlier attempt. |
| The new branch did not reach origin | Check write access, branch rules and Git hooks. |
| Git push was not confirmed | Restore access to `origin`, then look for the commit before trying again. |

## Limits

- One tracked, regular block file per branch. Pipeline metadata, new
  pipelines and files changed by checkout filters go through the repository.
- A later edit creates another branch. It does not add a commit to the first.
- Commits are unsigned and use the publisher's Git identity.
- An existing remote branch named exactly `pipelark` prevents Git from
  creating `pipelark/...` branches.
- Delete merged or abandoned branches on GitHub.
