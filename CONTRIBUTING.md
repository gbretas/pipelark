# Contributing to Pipelark

If Pipelark skipped a run, lost an edit or gave you a confusing error, start
with what you saw. A small example that reproduces the problem is useful even
if you don't have a fix.

[Search issues](https://github.com/gbretas/pipelark/issues?q=is%3Aissue) ·
[Search pull requests](https://github.com/gbretas/pipelark/pulls?q=is%3Apr) ·
[Report a bug](https://github.com/gbretas/pipelark/issues/new?template=bug_report.yml) ·
[Propose a feature](https://github.com/gbretas/pipelark/issues/new?template=feature_request.yml)

## Before you write code

| What you want to do | Where to start |
| --- | --- |
| Fix a clear bug, typo or broken example | Open a focused PR directly. A separate issue is optional. |
| Investigate a regression or a larger fix | Open or join an issue. Include the last working version if you know it. |
| Add a feature | Describe the workflow in a feature request and wait for maintainer agreement before building it. See [Vouch](#vouch) for small features. |
| Change authentication, storage formats, execution semantics or a public API | Agree on scope, compatibility and rollback in an issue first. This applies to everyone. |
| Report a security problem | Follow the [private reporting instructions](SECURITY.md). Keep details out of public issues and PRs. |

Search closed work too. If someone already has a fix, try it with a disposable
project and share your results on their PR. For a performance issue, include
the workload, machine, versions and whether the measurement includes startup.

## Vouch

Anyone can submit a fix. The maintainer adds people to the
[Vouch list](.github/VOUCHED.td) by hand after seeing useful contributions
and follow-through in review. You don't need to edit the list in your PR.

Listed contributors can send small, self-contained features directly. For
example, adding a keyboard shortcut to an existing action fits. Adding a new
executor or redesigning Studio needs a discussion first. Vouch grants no
repository permissions and skips no checks.

## Work locally

Fork Pipelark on GitHub. From your fork's clone, start a branch from the
current upstream `main`. Add the upstream remote only once.

```sh
git remote add upstream https://github.com/gbretas/pipelark.git
git fetch upstream
git switch -c fix/schedule-preview upstream/main
```

For code changes, see the [build prerequisites](README.md#build-from-source).
The debug binary embeds Studio and the Python worker. Rebuild after editing
either. Documentation edits need no local build.

```sh
cargo build --locked
target/debug/pipelark --version
```

| Area | Start here |
| --- | --- |
| Pipeline planning and execution | [Planner](src/plan.rs), [run lifecycle](src/runs.rs), [native worker](native.py) |
| Scheduling and recovery | [Scheduler](src/schedule.rs), [claims](src/claims.rs), [backfills](src/backfill.rs) |
| Pipe Studio | [Editor](src/studio.html), [HTTP routes](src/studio.rs), [component examples](storybook/README.md) |
| CLI and agents | [CLI](src/cli.rs), [MCP](src/mcp.rs), [Code Mode](src/code_mode.rs) |

Use a temporary project outside this clone. A block can write to a real
destination even when Studio runs locally. Use fictional data and isolated
destinations. For Git changes, use a local bare repository as the remote.
Keep credentials, internal hostnames and customer records out of screenshots,
logs and commits.

## Open a pull request

1. Solve one problem. Include the related client, worker and documentation
   changes together. Leave unrelated cleanup for another PR.
2. Explain how to reproduce the problem and what changed. For example,
   “I stopped the worker during export. After restart, Studio held the
   scheduled minute for review and the destination still had one row.”
3. List the checks you ran and what remains unverified. Attach before and
   after screenshots for visual changes. A short recording helps with timing
   issues. Upload media to the PR.
4. For Rust edits, run `cargo fmt --all`. Review `git diff` before pushing
   your branch to your fork. Open the PR against `gbretas/pipelark:main`.

If you used a coding agent, review its patch and describe what you verified
yourself. Keep generated work logs and planning notes out of the repository.

## Titles and review

Use a [Conventional Commit](https://www.conventionalcommits.org/en/v1.0.0/)
subject in English for commits and PR titles. Examples include
`fix(scheduler): retain queued starts after restart` and
`docs: clarify the worker upgrade order`. Add `!` before the colon for a
breaking change.

The [validator](.githooks/commit-msg) accepts `build`, `chore`, `ci`, `docs`,
`feat`, `fix`, `perf`, `refactor`, `revert`, `style` and `test`. To opt in
locally, run `git config --local core.hooksPath .githooks`. This replaces
the hooks directory for this clone.

Respond to review comments on the same PR. The maintainers authorized to merge
into `main` are @gbretas, @tlmagno and @LucioAretakis. They use squash merge
after the required [checks](docs/ci.md) pass and review threads are resolved.
