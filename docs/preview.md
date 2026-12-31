# Preview a Git revision

Open any local commit, branch or tag in Pipe Studio without changing your
checkout.

```sh
pipelark preview ./sales-demo HEAD~1
```

The project must be the root of a Git repository with `metadata.yaml` and
`pipelines/`. The revision must already exist locally because the command
never fetches. Uncommitted changes are not included.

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

- **Files.** The copy lives in a temporary directory that only your OS
  account can open. It is not a Git checkout and has no remote, so Studio
  cannot commit or push.
- **Git configuration.** Checkout ignores the source repository's
  configuration and skips hooks and content filters. Git LFS files appear as
  pointers and line endings stay as committed. The command stops if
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
`id_ed25519` or `mage-ai.db` is rejected. Other tracked files are copied as
committed, including any credentials inside them.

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
