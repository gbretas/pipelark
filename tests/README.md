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
