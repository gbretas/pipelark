# Rehearse a lost service offline

[stress_chaos.py](../tests/stress_chaos.py) kills one part of a split
deployment in the middle of a scheduled write and looks for repeated
effects. It uses an existing local build on macOS or Linux and Python 3.11
or newer, with no Docker, SSH server, network access or real project.

```sh
python3 -B -S tests/stress_chaos.py
```

It reads `target/debug/pipelark`. Set `PIPELARK_BIN` to test another build,
and rebuild first if the source changed. The three cases run in parallel and
take about 15 seconds.

## What each case does

Each case starts a web process, a leading scheduler and a
[standby](scheduler-ha.md), with two overdue minutes queued and
`hold_on_failure` enabled. The first block appends a line to a file, pauses
for three seconds and appends another. The file accepts duplicates, so a
replay or a late write stays visible. `SIGKILL` arrives during the pause.

| Case | Process killed | Run state |
| --- | --- | --- |
| `executor` | `pipelark worker` | `failed` |
| `connection` | The relay standing in for `ssh` | `failed` |
| `scheduler` | The leader. The standby must take over | `unknown` |

Every case then checks that:

1. The block process stops, and nothing is written during the rest of its
   pause and a full scheduling pass.
2. The interrupted minute is held. A manual start and an acknowledgment of
   the wrong minute both return `409`.
3. Acknowledging the exact minute delivers only the next one, once, in a new
   partition. History has no extra start.

## Isolation

Each case has its own temporary directory, removed at the end. Processes get
a new environment with separate controller and executor `HOME` directories,
private state and an ephemeral loopback port. `PATH` contains only the relay,
so the real `ssh` client and its configuration are out of reach. Only
processes started by the exercise receive signals.

## Limits

- The held minute's first write remains. Pipelark prevents an automatic
  replay but cannot undo or complete a partial write. Check the destination
  before acknowledging, as described in
  [queue recovery](teams.md#queue-limits-and-recovery).
- The relay closes its pipes when killed. A silent network partition, a
  frozen host and real SSH need the Docker exercise in
  [split service recovery](../tests/README.md#split-service-recovery).
- All processes share one machine and local file locks. This says nothing
  about locks on network storage, PostgreSQL history, or runs without
  `hold_on_failure`, where the queue continues after a recorded failure.
