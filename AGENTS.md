# Pipelark

Read [README.md](README.md) and [CONTRIBUTING.md](CONTRIBUTING.md). Keep user-facing
project files in English. Preserve independent branding and upstream credits.

- Build with `cargo build`. Format Rust with `cargo fmt`.
- The editor and worker are embedded at build time. Rebuild after changing either.
- Keep the Mage project outside the repository. Never commit credentials,
  project data, generated variables or virtual environments.
- The Rust planner must reject unsupported semantics before dispatching workers.
  The Mage server remains responsible for its own native actions.
- Use [isolated checks](docs/ci.md) when verification is requested. Never run
  a real pipeline as a build check. Blocks can make external writes.
