# Contributing to Pipelark

Search existing issues before reporting a bug or proposing a feature. Use a
small example with dummy data. Keep credentials, project files and generated
variables out of issues and pull requests.

## Making changes

1. Create a branch from `main` and keep the change focused on one problem.
2. Run `cargo fmt` for Rust changes and `cargo build --locked` to rebuild the binary.
   The binary embeds the editor and Python worker.
3. Describe what changed, how you checked it and what you left unverified.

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
