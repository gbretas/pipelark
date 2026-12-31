# Install Pipelark on macOS or Linux

## Prebuilt binaries

For Ubuntu 24.04 (x86-64 or ARM64) and Apple Silicon Macs, download
the [Beta 13 installer](https://github.com/gbretas/pipelark/releases/download/v0.1.0-beta.13/install-binary.sh)
and review it before running. It needs curl, tar and sha256sum or shasum.
It checks the pinned SHA-256 and version, then replaces the executable
in `~/.local/bin` or `PIPELARK_BIN_DIR`. No Rust build is required.

```sh
curl -fsSLO https://github.com/gbretas/pipelark/releases/download/v0.1.0-beta.13/install-binary.sh
sh install-binary.sh
"$HOME/.local/bin/pipelark" --version
"$HOME/.local/bin/pipelark" local
```

Open [Pipe Studio](http://127.0.0.1:7788). Set `PIPELARK_PYTHON` to your
Python 3.11 interpreter for blocks. The archive does not include Python,
project dependencies, Git or the optional PostgreSQL client. The binaries
are unsigned. For unattended installs, pin the reviewed installer in your
image. The release page also provides individual archives and checksums.

The installer replaces the existing executable without keeping a copy. Before
an upgrade, save the current one under its version, for example
`cp -p ~/.local/bin/pipelark ~/.local/bin/pipelark-0.1.0-beta.13`.

Linux archives target Ubuntu 24.04. They may require a newer glibc than
your distribution provides. For example, the Ubuntu ARM64 build of Beta 8
required GLIBC_2.39 and could not run on Debian Bookworm. Use the
[project Dockerfile](../Dockerfile) to build the Debian-based images or
build from source on the target system.

## Upgrading to Beta 14

These steps apply once you have a Beta 14 build. The commands above install Beta 13.

1. Let any [backfills](backfill.md) finish and record pending minutes. Pausing
   cancels both. Pause schedules, let active runs finish and reconcile uncertain
   writes. Back up the project revision, history and the entire schedule
   directory, including hidden files. Keep the prior binaries or images available.
   A source update [keeps the previous binary](#install-or-update).
   **Beta 13 does not wait for active runs when it stops.** First check that
   `pipelark studio runs.active` lists no run as `running` or `stopping`, and
   reconcile any run shown as `unknown`.
2. Prepare the host for the new [shutdown wait](deployment.md#stop-without-interrupting-a-run).
   An existing systemd unit needs `KillMode=mixed` and `systemctl daemon-reload`.
   Without it, a stop still ends the workers at once. For PostgreSQL history,
   [add the two indexes](history.md#index-an-existing-postgresql-history).
   Beta 13 works with both changes.
3. Leave `PIPELARK_QUALITY` unset while replacing binaries. Upgrade remote
   workers first, then every controller and scheduler. With
   [standby schedulers](scheduler-ha.md), stop the standbys before the leader.
   Confirm the versions.
4. To enable [quality rules](quality.md), keep schedules paused and set the
   same JSON on every controller, scheduler and remote worker, then restart
   them. Key order and internal whitespace must match. To run without rules,
   leave the variable unset on both sides, not empty. For ECS, follow the
   [deployment guide](ecs.md).
5. Test a disposable remote job before resuming schedules or starting a backfill.

A remote run stops before its first block if only one side has rules or the
maps differ. This includes a worker with rules and a controller without them.
For scheduled starts and backfills, the controller checks this before reserving
the minute, so a mismatch does not use it up. A scheduled minute stays pending
for up to 24 hours, then leaves the queue. A backfill stops with its remaining
minutes still open.

Do not rely on this check to coordinate a rollout. It compares the maps but does
not validate them. An invalid map that matches on both sides, or a connection
lost after the check, can still use up the minute. Repeat steps 1, 4 and 5 when
changing rules. After resuming, preview a [backfill](backfill.md) for the
minutes missed during the pause.

To roll back:

1. Record pending minutes, pause schedules, drain runs and backfills, and
   reconcile uncertain writes. Beta 13 does not start if the schedule file
   contains fields added in Beta 14. Pausing in Beta 14 clears them. Check the
   file before switching back. This command must print nothing:

   ```sh
   grep -nE '"(preflight_error|last_rejection_reason|rejection_notice_pending|retry_at|coverage_gap)":' "$PIPELARK_SCHEDULE_FILE"
   ```

   If it prints a line, pause that schedule again in Beta 14, even if it is
   already paused. If a rename hid the old ID in Studio, use
   `pipelark studio schedules.get OLD_ID` and [schedules.set](teams.md)
   with the original ID, current revision, pending minutes and `enabled=false`.
2. If you use [alerts](alerts.md), keep Beta 14 running until the delivery queue
   is empty. Beta 13 cannot send the scheduling and backfill notices added in
   Beta 14. It spends their five attempts and leaves them in the queue, where
   they count toward the 1,000 alert limit. Run `pipelark studio alerts.get`
   and wait for `queue.pending` to reach 0. This can take about 25 minutes per
   alert if the provider keeps failing. Then review `queue.exhausted` and either
   retry each entry or [clear it](alerts.md#delivery-and-recovery). With team
   access, inspect the private `*.alerts.json` file instead.
3. Turn off `PIPELARK_MCP_OPERATE`, `PIPELARK_MCP_WRITE` and
   `PIPELARK_MCP_ADMIN` if you rely on [approval](approval.md). Beta 13 ignores
   `PIPELARK_MCP_APPROVAL` and would run those changes without review.
4. Remove `PIPELARK_QUALITY` from both sides, then restore controllers before
   workers. Beta 13 ignores these rules, so keep schedules that depend on them
   paused. It also stops writing the [audit trail](audit.md).
5. Keep the current schedule directory. Restoring the copy from before the
   upgrade can repeat minutes that already ran. Leave the `.pipelark-backfill-*`
   files in place. Beta 13 does not read them, but Beta 14 needs them to avoid
   repeating minutes after a later upgrade.
6. Do not resume [checkpoints with Parquet outputs](checkpoints.md) on Beta 13.
   It rejects them. Verify the destination, then resume a single scheduler.

## Upgrading to Beta 13

1. Preserve the project revision, identity store, schedule queue, claims and
   history. Drain active work and keep the prior image available.
2. Upgrade controllers and workers together before opting into
   [checkpoints](checkpoints.md). Leave the setting off for workflows that
   cannot safely restore their intermediate state.
3. Review [lineage declarations](lineage.md) and [cost assumptions](costs.md).
   Gate migrations with [offline parity](reconciliation.md#batch-parity).
   Keep a single writer for each destination during cutover.
4. To revert, stop new starts, reconcile any interrupted writes and remove
   checkpoint configuration before restoring the prior controller and workers.
   Older workers can ignore checkpoint settings and start at the first block.

## Upgrading to Beta 11

Beta 11 adds native [Studio sign-in](authentication.md), personal MCP keys,
OAuth, calendar schedules and recovery holds. Native sign-in is for an
editor-only deployment. Keep execution and webhook admission separate.

1. Complete the [Beta 10 migration](#upgrading-to-beta-10) if coming from an
   older version. Pause schedules, drain writes and record the last committed
   destination partition before replacing a controller.
2. Preserve the entire schedule directory including hidden files, history,
   queue, Git revision and configuration. Back up the identity directory with
   Studio stopped. Never point two active schedulers at the same workload.
3. Inspect held minutes and reconcile destination writes before resuming.
   Follow the [rollback checklist](release-readiness.md#rollback) if needed.

## Upgrading to Beta 10

1. Pause schedules and drain active runs. Save the project revision, history,
   schedule file and destination watermark. If coming from Beta 8 or earlier,
   also follow the [worker upgrade order](#upgrading-to-beta-9).
2. Rename any user parameter called `pipelark_scheduled_minute` in schedules,
   metadata, environment variables and callers before upgrading. The name is
   now reserved. A saved override with that name can cause a rejected start.
3. Update workers, then web and scheduler processes. Confirm their versions.
   Verify a delayed start against a disposable destination before adopting
   [scheduled keys](languages.md#stable-keys-for-scheduled-writes-after-beta-9).
   Resume only after reconciling the original watermark.

To roll back, pause and drain again. Restore the previous pipeline revision
before switching controllers and then workers to
[Beta 9](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.9).
Beta 9 cannot supply the new parameter. Keep destination constraints intact.
Inspect older snapshots in [recovery mode](deployment.md#inspect-a-stale-backup-before-starting-the-scheduler)
and reconcile outstanding minutes before allowing writes.

## Upgrading to Beta 9

1. Pause schedules, drain current runs and preserve the accepted revision,
   schedule file and history. Keep the previous binaries available.
2. Upgrade all SSH executors before updating controllers. An old controller
   can use the new worker without monitoring heartbeats. A Beta 9 controller
   rejects a Beta 8 worker before running the first block.
3. Upgrade the controller and scheduler. Verify the versions, check the
   destination and test a disposable remote job before resuming schedules.
   Enable [review after failure](teams.md#manage-a-local-schedule) for
   scheduled pipelines that can leave partial writes.

To roll back, pause starts, drain or reconcile active runs, and restore
[Beta 8](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.8)
controllers before workers. Confirm the last committed output before
resuming. Beta 8 does not monitor [remote heartbeats](executors.md#lost-controller-connection).

## Upgrading to Beta 8

Pause schedules and drain runs before switching all services to the same
version. Back up the schedule file, history and active project revision.
For a restored backup, use [recovery mode](deployment.md#inspect-a-stale-backup-before-starting-the-scheduler)
before starting the normal controller. Use the same paths and Git checkout.
Confirm which queued minutes have already reached the destination.

For rollback to [Beta 7](https://github.com/gbretas/pipelark/releases/tag/v0.1.0-beta.7),
stop Beta 8, restore compatible paused state and the previous executable,
and remove the recovery role and `PIPELARK_GIT_REQUIRED_PIPELINES` setting.
Beta 7 does not enforce these controls. Check the accepted revision and
destination before allowing any new starts.

The [review policy](teams.md#manage-a-local-schedule) introduced in Beta 7 is optional.
Beta 6 cannot read schedule files containing `hold_on_failure`, even when
false. Before rollback, reconcile committed writes and pending minutes.
Restore compatible state with schedules paused and verify the destination
before resuming a single scheduler.

## First launch

Choose **Workspace settings** on the welcome screen or **Settings** in
the sidebar. The default graph view and first block language are saved
in this browser. Open **Runtime** to check the deployment mode and block
limits. Use **Git sync** for the active revision and **Access** for
permissions. Under **Agent · MCP**, copy the server URL or client JSON.
Configure authentication separately. Server settings such as the role,
policy path and Git branch require an operator restart.

![Workspace settings](studio-settings.png)

## Build from source

Use a trusted clone of Pipelark and keep your Mage project outside it. Install
Rust 1.89 or later (`cargo` and `rustc`), a C toolchain (`cc`) and
Python 3.11 with any packages imported by your blocks.
On macOS, the Xcode Command Line Tools provide `cc`. On Linux, use your
distribution's build tools. You also need Git to clone the repository or
sync a project. The first install needs network access.

On Ubuntu, `sudo apt-get install build-essential git` provides the C toolchain
and Git. Ubuntu 24.04 packages Rust 1.75, which cannot build Pipelark, so
install Rust with [rustup](https://rustup.rs) and open a new shell. Its
`python3` is 3.12. Create a Python 3.11 environment for your blocks and set
`PIPELARK_PYTHON` to its absolute path before starting Pipelark.

## Install or update

Run this command from the root of the Pipelark clone as your regular user.

```sh
./install.sh
```

The script builds `target/release/pipelark` with `cargo build --release --locked`.

To update, stop processes that use this binary, update the clone and run the
script again. When the version changes, the script first copies the old binary
to `target/release/pipelark-<version>` and prints its path. Rebuilding the same
version keeps no copy, and `cargo clean` removes saved ones.

To return to the saved version, complete the rollback steps for your release
above, then start that file directly. Do not copy it over
`target/release/pipelark`. Cargo can treat the replaced file as current and
skip the next rebuild. For the compatibility installation, check out the prior
release and run `./install.sh --compat` again so Python packages match.

Run `target/release/pipelark local` to open Pipe Studio on
[127.0.0.1:7788](http://127.0.0.1:7788). It creates a separate workspace
in `~/.local/share/pipelark/studio`. It keeps `HOME`, `PATH`, `LANG`,
`PIPELARK_PYTHON`, `PIPELARK_TOOLCHAINS`, `PIPELARK_MAX_RUNS`,
`PIPELARK_ACCESS_FILE` and `PIPELARK_ENVIRONMENT`. It clears inherited
secret mappings, Git sync and remote worker pools. To work on an existing
project, use `target/release/pipelark serve /absolute/project`. This inherits
the calling environment. Pipe Studio assumes a trusted, single-user machine.
By default it requires no login. Configure [team access](teams.md) for
trusted operators. Keep the listener private. The native
path does not install Mage, Node or a database.

## Explore a working graph

Create a new directory outside the checkout. The command refuses an
existing path. The generated `daily_sales` pipeline uses only Python's
standard library. It reads three fictional orders, calculates revenue and
unique customers in separate blocks and combines both in a summary.
No files are exported. Open the terminal running Pipe Studio to see the report.

```sh
target/release/pipelark init ../sales-demo
target/release/pipelark serve ../sales-demo
```

## Optional compatibility installation

Install [uv](https://docs.astral.sh/uv/getting-started/installation/) and run
`./install.sh --compat` for projects that still need Mage. Only the
compatibility wrapper below selects that runtime automatically.
It uses uv to create a Python 3.11 environment in `.local/venv` and install
[requirements.txt](../requirements.txt). If uv needs to download Python, it
stores it in `.local/python`. Cargo and uv can reuse their usual caches.

Run the same command after updating the clone. The installer reuses only a
virtual environment it marked with `.pipelark-managed`. If another environment
occupies `.local/venv`, use a clean clone. The installer leaves an existing
`.venv`, your shell configuration and your Mage project alone.

## Legacy local workspace

Run `./.local/bin/pipelark local` from the checkout to open the persistent
workspace without selecting a data project. This mode is provided by the
installer wrapper. It uses the managed Python interpreter, a dedicated home
and an explicit environment. It starts without inherited database settings,
Git sync, production credentials or active schedules.

The project lives in `~/.local/share/pipelark/workspace` and its local
metadata and variables in `~/.local/share/pipelark/data`. The first
launch generates a private `~/.local/share/pipelark/initial-password` file.
Sign in at [127.0.0.1:7788](http://127.0.0.1:7788) as `admin@admin.com`. After a
password change, use the new password. The bootstrap file does not reset
the account. Stop with Ctrl+C and use the same command to resume.

This separates settings, not operating system permissions. Blocks and the
terminal still run as your OS user. Use only trusted code.

## Start the editor

Use the wrapper directly. It finds the binary and Python without activation
and resolves relative project paths from your current working directory.
When evaluating an existing installation, use a copy of the project and a
separate Mage data directory. Starting Mage can run database migrations.
Confirm the target before launch. Inherited `MAGE_DATABASE_CONNECTION_URL`,
`AWS_DB_SECRETS_NAME`, `AZURE_SECRET_DB_CONN_URL` or `DB_*` settings can
select an external database even with a separate `MAGE_DATA_DIR`.
For a local evaluation, start from a clean environment without production
identities and use a new directory for the local metadata database.

```sh
MAGE_DATA_DIR="$PWD/.local/evaluation-data" ./.local/bin/pipelark serve ../my-mage-project
```

Replace `../my-mage-project` with a trusted Mage project containing
`metadata.yaml` and `pipelines/`. Once Mage is ready, open
[http://127.0.0.1:7788](http://127.0.0.1:7788). Use Ctrl+C to stop.
Editor changes write to the project and running blocks can affect external
systems.

## Optional project dependencies

If your blocks need extra packages, review the project's requirements first.
From the Pipelark clone, install both sets together so uv checks the project's
requirements against Pipelark's pins.

```sh
uv pip install --python .local/venv/bin/python \
  -r requirements.txt -r ../my-mage-project/requirements.txt
```

To use a separate interpreter that already has both sets of dependencies,
set `PIPELARK_PYTHON` for that invocation.

```sh
PIPELARK_PYTHON=/absolute/path/to/venv/bin/python \
  MAGE_DATA_DIR="$PWD/.local/evaluation-data" ./.local/bin/pipelark serve ../my-mage-project
```

## Owner login

For a new password-based installation, sign in as `admin@admin.com` unless
you configured `DEFAULT_OWNER_EMAIL`. Before importing Mage, `serve` creates
a random initial password in
`$MAGE_DATA_DIR/.pipelark/<project-name>.initial-password`. The default
data root is `~/.mage_data`. Keep it outside the project. The startup log
shows the path. Open the file privately, then change the password in Mage.
The separate `local` workspace uses the file described above.

To supply a bootstrap password from a secret provider, map
`DEFAULT_OWNER_PASSWORD` through `PIPELARK_SECRET_FILES` before first launch.
An explicit password skips file generation. An existing database keeps
its users and passwords, even if a new bootstrap file is generated.
Rotate any previous default password through Mage before allowing access.
