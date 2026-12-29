# Pipe Studio in Storybook

Preview the actual embedded editor, graph and monitor without a Pipelark
installation, Python worker, credentials or project checkout beyond this repo.

```sh
cd storybook
npm ci
npm run dev
```

Use the [local catalog](http://127.0.0.1:6006/). Run `npm run build` for
a static site in `storybook-static/`. Serve it with an HTTP server.
Storybook is a development dependency only. The Rust binary still embeds
its own frontend and needs no Node.js process at runtime.

## What to review

| Story group | What to look for |
| --- | --- |
| Pipe Studio | Trace the selected block into the editor. In Review Commit, compare the loader filename before and after accepting the incoming revision. Switch to Mobile, inspect the empty workspace and check the suggested transfer policy. |
| Run monitor | Locate a failed block, compare elapsed times, distinguish a stalled run from a held schedule and inspect recent history. |
| Controls | Review action priority, disabled controls, graph tools and state labels against the real Studio stylesheet. |

The workspace stories read `src/studio.html` and `src/overview.html` with
Vite. The preview uses an isolated frame with network access disabled.
`fixture.js` supplies synthetic API responses. Requests to start, edit,
cancel or save never reach a server. The editor can hold an unsaved draft.
Use the runtime acceptance checks in [tests](../tests/README.md) to verify
writes, team authorization and Git behavior.

Keep fixture fields aligned with the Studio API. When adding a new
control, reuse its actual markup or open the relevant Studio view.
Verify that the selected story renders on its own, including after a
browser refresh. See the [design notes](../docs/design.md) for rationale.
