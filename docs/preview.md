# Preview a Git revision

Open any local commit, branch or tag in Pipe Studio without changing your
checkout.

```sh
pipelark preview ./sales-demo HEAD~1
```

The project must be the root of a Git repository with `metadata.yaml` and
`pipelines/`. The revision must already exist locally because the command
never fetches. Uncommitted changes are not included.

To preview a local branch, pass its exact name with `--branch`. You don't need
to switch to it.

```sh
pipelark preview ./sales-demo --branch feat/daily-sales
```

Run `git branch` to list the names. `--branch` never matches a tag, a remote
branch or an expression such as `main~1`. Use it when a tag and a branch share
a name, because a plain revision selects the tag. For a remote branch you
already fetched, pass it as a revision, such as `origin/feat/daily-sales`.

The branch resolves to a full commit ID once, and the terminal prints both.
Later commits do not change an open preview. Stop it and start again to see
them.

1. Open the `http://127.0.0.1:<port>` address printed in the terminal. Each
   preview picks a free port, so it can run beside your usual Studio.
2. Browse pipelines, edit blocks or create a pipeline. Saving writes only to
   the temporary copy.
3. Copy anything you want to keep from the `Temporary copy` path in the
   terminal.
4. Press Ctrl+C. **The copy and all its edits are deleted.** Closing the
   terminal, a `SIGTERM` or a Studio failure does the same.

On exit, the command kills Studio and its child processes, then deletes the
copy. It retries for about two seconds and prints the path if files remain.
Requests still in progress are cut off, so wait for a save to finish before
copying files.

## What is isolated

- **Data and config files.** The copy keeps only `metadata.yaml`,
  `triggers.yaml` and code files (`.py`, `.sql`, `.rs`, `.go`, `.ts`, `.sh`).
  Everything else, such as `io_config.yaml`, CSV files, keys and `.env.*`, is
  removed before Studio starts. So is anything inside a hidden directory,
  including the block outputs Mage saves in `.variables`. The terminal prints
  how many files were left out. The source repository is not changed.
- **Files.** The copy lives in a temporary directory that only your OS
  account can open. It is not a Git checkout and has no remote, so Studio
  cannot commit or push.
- **Git configuration.** Checkout ignores the source repository's
  configuration and skips hooks and content filters. Line endings stay as
  committed. The command stops if
  `GIT_CONFIG_COUNT` or `GIT_CONFIG_PARAMETERS` is set, because those settings
  could turn hooks back on. Unset them first.
- **Execution.** Studio rejects every run. No schedule, webhook, executor or
  alert is configured. **Check sources** still starts Python to compile code
  without running it.
- **Credentials.** Studio receives only `PATH`, `LANG` and `PIPELARK_PYTHON`
  from your environment, with an empty home directory. Connections, tokens,
  SSH keys and past run history are unavailable.

The command sets `PIPELARK_PREVIEW=1` for its Studio process so the interface
can identify a disposable copy. The variable is internal. Setting it yourself
does not isolate a regular Studio.

A revision that tracks `.env`, `.pipelark`, `secrets`, `id_rsa`,
`id_ed25519` or `mage-ai.db` is rejected. To find the file, run
`git ls-tree -r --name-only <revision>` in the project.

Kept files are copied as committed. Credentials or customer data written
directly in block code, metadata or trigger variables remain visible.

## Review a migration

A preview suits a first look at a Mage project because it needs no access to
your data. Open **Migrate from Mage** in Studio to see which pipelines the
native runtime can plan and which need review. The preview shows no rows and
does not check connections, dependencies or helper files in other formats.

## Limits

- Studio makes no external requests in this mode because no destination is
  configured. This is not an operating system network sandbox.
- The page has no sign-in. Other accounts on the same computer can reach its
  local port while the preview is open.
- The copy is plain project files. Running `pipelark run` against its path
  from another terminal bypasses these protections.
- `kill -9`, Ctrl+\ or a power loss can leave the temporary directory behind.
  On macOS and Linux, Studio still stops. Delete the leftover directory
  yourself: it is the parent of the one that holds the `Temporary copy` path.
- Deletion is a normal file removal, not a secure erase.
- Partial clones work only if the revision's files were already downloaded.
