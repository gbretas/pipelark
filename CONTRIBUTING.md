# Contributing to Pipelark

Search existing issues before reporting a bug or proposing a feature. Use a
small example with dummy data. Keep credentials, project files and generated
variables out of issues and pull requests.

## Your first contribution

Anyone can open an issue or a pull request, including first-time contributors.
Check [open PRs](https://github.com/gbretas/pipelark/pulls) for overlapping
work. For a small fix, docs improvement or focused test, open a PR directly.
For a new feature, connector or change to execution semantics, open a
[proposal](https://github.com/gbretas/pipelark/issues/new/choose) first
so we can agree on scope. Report security problems via [SECURITY.md](SECURITY.md).

## Contributor trust

We use a [Vouch](https://github.com/mitchellh/vouch)-compatible list inspired
by [T3 Code](https://github.com/pingdotgg/t3code). GitHub labels issues and
pull requests using the author's login and the list on `main`.

| Label | Meaning |
| --- | --- |
| `vouch:unvouched` | The author is unlisted. New contributors start here and are welcome. |
| `vouch:trusted` | The maintainer recognizes this contributor's work. |
| `vouch:denounced` | The maintainer has flagged the account for closer review. |

These labels help triage. They never grant permissions, skip checks, or
automatically close contributions. The owner reviews changes to
[the list](.github/VOUCHED.td) through a pull request. Add `github:username`
for recognition, remove the entry to return to unlisted, or use
`-github:username reason` for an explicit flag. Keep reasons factual and
public-safe. Use one entry per login. After a list change, the workflow
refreshes all open issues and PRs. The owner can also run **Contributor trust**
from Actions to refresh labels.

## Making changes

1. Fork the repository and create a branch from `main` and keep the change focused on one problem.
2. Run `cargo fmt` for Rust changes and `cargo build --locked` to rebuild the binary.
   The binary embeds the editor and Python worker.
3. Describe what changed, how you checked it and what you left unverified.
4. Open the PR against `gbretas/pipelark:main`. Resolve review threads and
   update your branch if the base changes. Only @gbretas merges into `main`,
   using squash after the `build` and `validate` checks pass.

Keep your Mage project outside this repository. Running a pipeline can write
to external systems, so use a disposable project with isolated resources if
you need to check execution.

## Commits and pull requests

Use [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/)
for commit subjects and PR titles. Write `type: summary` in English. You can
add a scope in parentheses and a `!` before the colon for breaking changes.

- `feat: show block progress`
- `fix(planner): reject missing dependencies`
- `refactor(cli)!: rename the project argument`

Allowed types are `build`, `chore`, `ci`, `docs`, `feat`, `fix`, `perf`,
`refactor`, `revert`, `style` and `test`.

CI checks PR titles and every new commit on `main`. When squashing a PR,
use its title as the commit subject.

To enable the same check locally, run `git config --local core.hooksPath .githooks`.
This optional setting replaces the hooks directory for this clone.
