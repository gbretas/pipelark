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
