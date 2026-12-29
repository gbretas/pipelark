# Manage SSH executors in Pipe Studio

Use a dedicated SSH identity to run a native pipeline on one private
worker. Pipe Studio can generate the controller key, display its public
half and register the worker's verified host key. It does not install keys,
open a terminal or accept a custom SSH command.

## Enable key management

Use native Pipe Studio on a single-user Mac or Linux controller with
OpenSSH `ssh` and [`ssh-keygen`](https://man.openbsd.org/ssh-keygen) on
`PATH`. Keep the listener on loopback. With `PIPELARK_ACCESS_FILE` set,
managed keys and hosts are disabled. Use operator-provisioned
[executor pools](executors.md) for team deployments.

Create a dedicated directory outside the pipeline project, Git checkouts
and `~/.ssh`. Use an absolute path owned by the controller account.

```sh
export PIPELARK_SSH_HOME="$HOME/.local/state/pipelark/ssh"
mkdir -p -m 700 "$PIPELARK_SSH_HOME"
pipelark serve /absolute/path/to/project
```

For CLI runs, export the same variable in the CLI environment. In split
mode, give both web and scheduler controllers access to the same managed
directory and use the same numeric user ID. Keep the directory off workers.
If you use Docker, mount persistent private storage in the Studio container.

## Register a worker

1. Generate an Ed25519 key in Pipe Studio's SSH settings, for example
   `sales-controller`. Copy the public key.
2. Authorize that public key on a dedicated, unprivileged worker account.
   Restrict the account to the worker command. The [executor image](executors.md#one-controller-and-three-worker-services)
   uses a [forced command](../deploy/worker-entry.py) for `/workspace/project`.
   Install a matching Pipelark build, project and block dependencies.
3. Obtain the worker's **host public key** from a trusted provisioning
   system or the server console. For a typical OpenSSH host, read
   `/etc/ssh/ssh_host_ed25519_key.pub`. Verify its fingerprint there with
   `ssh-keygen -l -E sha256 -f /etc/ssh/ssh_host_ed25519_key.pub`.
4. Register an alias such as `sales-vm`. Select `sales-controller`, enter
   the hostname or IP address, SSH user, port and absolute worker project
   path, and paste the verified `ssh-ed25519 …` line. Compare the displayed
   SHA-256 fingerprint with the one from the trusted console.
5. Select the alias by adding this top-level field to the pipeline's
   `metadata.yaml` or the project's `metadata.yaml`.

   ```yaml
   pipelark_executor: sales-vm
   ```

Key names and aliases accept 1–64 ASCII letters, digits, underscores or
hyphens, with no leading hyphen. The alias `local` is reserved. Remote
project paths follow the [pool rules](executors.md#choose-a-pool).
An alias in `PIPELARK_EXECUTORS` takes precedence. Registration refuses
existing aliases. A failed connection stops the run.

Registration makes no network connection. At dispatch, [OpenSSH](https://man.openbsd.org/ssh_config)
uses the selected identity and one pinned host key with strict checking.
Managed connections skip user and system SSH configuration, other
known-hosts files and the SSH agent. Environment pools keep their existing
SSH configuration. Both paths launch only `pipelark worker` and carry the
selected commit when split Git sync supplies a revision.

## Storage and rotation

A `key-NAME/` directory holds the private identity and its public key.
A `host-ALIAS/` directory holds the target and its `known_hosts` file.
Directories use mode 0700 and files use 0600. Private keys have no
passphrase so unattended runs can use them. Local blocks run as the
controller account and can read its files. Use only trusted projects.

To rotate a controller key, generate a new name, authorize the new public
key, register a fresh alias and update the pipeline. Revoke the old public
key on the worker once old runs finish. For a server key change, verify
the new host key independently before registering a fresh alias. Studio
does not overwrite existing entries or automatically accept a new host key.
