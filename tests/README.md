# Offline stress rounds

Run from a trusted checkout on macOS or Linux. These scenarios create their
own projects and synthetic data. They never need a Mage installation, cloud
account, database service or production environment. Use Python 3.11 with
`cryptography` installed, a local Go compiler, rustc, a linker, Node with
native TypeScript support, POSIX sh and Docker. The build can fetch packages.

```sh
cargo build --locked --release
python3 -B -S tests/stress_sql.py
python3 -B tests/stress_secrets.py
python3 -B tests/stress_native.py
python3 -B tests/stress_cli.py
docker build -t pipelark:stress25 .
docker run --rm --network none -i --entrypoint python pipelark:stress25 - < tests/stress_studio.py
```

Run with Python assertions enabled. The last command runs Pipe Studio and
its client in the same disposable container with no exposed ports. The CLI
rounds start six concurrent clients. Use a development machine with spare
capacity. Timings are diagnostic, not performance guarantees.

| Rounds | Scope |
| --- | --- |
| 1–5 | Registry reuse, SQLite data transfer and rollback, MySQL configuration validation and simulated driver failures |
| 6–10 | Mounted files, invalid references, encrypted local vault rotation, simulated AWS and atomic environment setup |
| 11–15 | Mage-style inputs, reusable Python modules, decorators, fan-out and variable precedence |
| 16–20 | Reverse dependency order, migration inventory, six-language execution, concurrent history and stdio Code Mode |
| 21–25 | Team access, stale writes, concurrent plan requests, cancellation and HTTP Code Mode recovery |

The scripts exercise supported Mage conventions on synthetic blocks. They
do not compare output with a running Mage server. The SQL suite uses
SQLite and driver doubles. Live database integration is separate.

## Extended rounds

| Rounds | Scope |
| --- | --- |
| 26–33 | Local snapshot integrity, concurrent publication and simulated S3/R2 |
| 34–41 | Mixed Python, SQLite and shell data, module reuse and serialization |
| 42–49 | Vault rotation, mounted files and simulated providers |
| 50–57 | Local Git sync, revision isolation, bad updates and recovery |
| 58–69 | HTTP MCP protocol, authorization, queue pressure and history outages |
| 70–75 | Editor writes, six source formats and concurrent SQLite runs |
| 76–95 | Chromium, 203 pipelines, source review, graph, edits, runs and tabs |
| 96–115 | Synthetic Mage migration, Python ports and rejected execution policies |
| 116–135 | Official MCP client over both stdio and HTTP |
| 136–155 | Disposable PostgreSQL 16, MySQL 8 and PostgreSQL run history |
| 156–175 | Real SSH on container loopback, mismatch rejection and recovery |

Use a Python 3.11 environment with cryptography, Git, Docker, Node and
Playwright with Chromium. Run from the repository root. Reserve loopback
port 7793 for the browser scenarios. See [SDK instructions](../docs/agents.md#query-with-the-python-mcp-sdk)
for both transports. Each numbered case counts once across transports.

```sh
cargo build --release --locked
python3 -B -S tests/stress_workspaces.py
python3 -B -S tests/stress_data.py
python3 -B tests/stress_rotation.py
python3 -B -S tests/stress_git.py
docker build -t pipelark:stress75 .
docker run --rm --network none -i --entrypoint python pipelark:stress75 - < tests/stress_mcp.py
docker run --rm --network none -i --entrypoint python pipelark:stress75 - < tests/stress_editor.py
node tests/stress_ui.mjs target/release/pipelark
python3 -B -S tests/stress_migration.py
docker build --target executor -t pipelark:worker175 .
docker run --rm --network none -i --entrypoint python pipelark:worker175 - < tests/stress_workers.py
```

For 136–155, stage the images and drivers before starting the isolated runs.
The containers share only the disposable database's network namespace.
The executor scenarios create short-lived SSH keys inside the container.
Never mount a host SSH directory or a real project into these tests.

```sh
docker pull postgres:16-alpine
docker pull mysql:8.0
drivers=$(mktemp -d)
uv pip install --target "$drivers" --python-version 3.11 'psycopg>=3,<4' PyMySQL typing_extensions
python3 -B tests/stress_databases.py "$drivers"
```

## Two-way Git publishing

Run `python3 -B -S tests/stress_publish.py` after a release build. It creates
two disposable clones and a file-only origin. It checks CLI, stdio Code Mode
and Studio HTTP edits, remote divergence and stale saves. Studio uses an
ephemeral loopback port. The final step schedules the synthetic pipeline and
checks that history records the published revision even with local edits.
No user Git configuration or cloud account is needed.

With local Studio and executor images, run
`python3 tests/stress_git_ssh.py pipelark:local pipelark:executor`.
Two disposable containers share an internal network. The executor image
hosts a bare SSH origin. The client uses temporary keys and a pinned host
key. The exercise covers read-only access, revocation, rotation, a failed
fetch after a successful push, MCP recovery and a revert. No host directories
are mounted and no ports are published.

### Offline Studio restore

Run `python3 -B -S tests/stress_offline_restore.py` after a debug build.
The exercise stops a temporary controller, copies its private home and
checks what is visible at a different project path before restoring at
the original path. It uses the CLI, HTTP MCP and stdio bridge. See the
[restore steps](../docs/deployment.md#restore-a-stopped-studio).

Run `python3 -B -S tests/stress_recovery_role.py` to restore an older
queue after a scheduled write has already committed to a separate SQLite
file and the disposable Git origin has advanced. The sink intentionally
allows duplicates. The test checks the restored SHA, MCP action schema,
blocked starts, cancelled queue and next manual delivery.

### PostgreSQL history recovery

With a locally built Studio image and a cached `postgres:17-alpine`, run
`python3 tests/stress_recovery.py pipelark:local`. The test starts its own
temporary PostgreSQL server on an isolated loopback network. It revokes
write access, pauses the server before and during a query, restores a dump
to a separate database and verifies both histories. It needs Docker pause
support. No host database or project is mounted.

### Interrupted scheduled writes

```sh
docker run --rm --network none -i --entrypoint python pipelark:local -B - < tests/stress_partial_write.py
```

The Studio image starts with a queued minute seven minutes in the past.
The synthetic loader commits a SQLite row, then the worker exits abruptly
or the controller is killed. The test restarts Studio with the same state,
waits for another scheduling pass, checks the destination for a single row
and compares the original minute and partition across CLI, HTTP and MCP.
After controller loss, or worker loss and cancellation with
`hold_on_failure` enabled, the next queued minute and manual starts stay
blocked. A stale acknowledgment fails. Acknowledging the exact
minute releases only the next queued start.

### Split service recovery

Build both images from the same checkout. This Linux Docker exercise
uses an internal network, disposable anonymous volumes, generated SSH
identities and no published ports or host data mounts.

```sh
docker build --target studio -t pipelark:local .
docker build --target executor -t pipelark:executor .
python3 tests/stress_split_recovery.py pipelark:local pipelark:executor
```

The SSH loader commits a SQLite row before the exercise kills one service.
The replacement web process must find and cancel the same active partition.
Losing the executor must report failure. Losing the scheduler must report an
unknown outcome. In that case the exercise explicitly stops the old executor
before allowing review. Each case verifies the hold, stale acknowledgment
rejection, two distinct deliveries, schedule minutes and event history.

The fourth case disconnects the executor from the test network without
stopping its container. The first block tries a second SQLite insert after
20 seconds. The test checks that the disconnected worker cannot reach it,
reconnects the same executor and acknowledges the exact held minute. The
next block stays quiet for 14 seconds, longer than the heartbeat deadline,
and must still finish with a healthy controller.

### ECS roles

Build an executor image locally and run the template commands in a single
offline container. The test uses temporary SSH identities, separate web,
scheduler and SSH server processes, and a synthetic project. It checks
leader exclusion, duplicate run prevention, pause, stale edits and the
transition to a combined controller. It also stops a scheduled SSH worker,
rejects a stale partition and checks for delayed writes from both Python
and a subprocess. It does not contact AWS or mount EFS.

```sh
docker build --target executor -t pipelark:executor .
docker run --rm --network none -i --entrypoint python pipelark:executor -B - "$(cat deploy/ecs/studio.yaml)" < tests/stress_roles.py
```

The default case also generates a managed key, registers a pinned SSH
worker and checks the live warning and per-block timings. For the Git
case, exercise a fast-forward during execution, Studio publication,
revert and rejection of a missing commit. All remotes are local.

```sh
docker run --rm --network none -i --entrypoint python pipelark:executor -B - "$(cat deploy/ecs/studio.yaml)" --git < tests/stress_roles.py
python3 -I -B -S tests/stress_alerts.py
```

## Scheduler outage

Run `cargo build --locked` then `python3 -B -S tests/stress_schedule_outage.py`.
A local relay stalls one executor while a healthy pipeline shares the only slot.
Both the combined and split controllers must keep the healthy pipeline moving,
respect retry delays and recover the blocked minute without duplicate effects.
The relay does not use real SSH credentials or contact external hosts.

Run `python3 -B -S tests/stress_schedule_priority.py` to check a scheduled
retry competing with a backfill on the same pipeline. A recovered worker
must serve the scheduled minute first. A failed check must leave that minute
queued without blocking the rest of the batch.

Run `python3 -B -S tests/stress_shutdown.py` to send SIGTERM during a
synthetic scheduled run. It checks a 30-second drain budget, admission
during shutdown, queued work after restart and idle exit.

The shutdown scenarios also cover SIGINT at the deadline and a second
signal using a simulated local psql command. Run
`python3 -B -S tests/stress_claim_outage.py` as a non-root user for the
missing and read-only claim directory scenarios. They use temporary files
and check retry intervals, alert count and single delivery after recovery.
