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

## Lose the controller during a backfill

[stress_backfill_loss.py](../tests/stress_backfill_loss.py) uses the same
block and isolation for a [backfill](backfill.md) of three minutes. Its cases
run in parallel and take about 15 seconds.

```sh
python3 -B -S tests/stress_backfill_loss.py
```

The separate `web/rules` case uses different quality maps on the controller
and worker. It checks that the refusal leaves all three minutes open without
writes and that a corrected configuration delivers the first minute once.

`SIGKILL` reaches the controller in one of two windows. Each runs in the
`combined` role with a local worker, and in the `web` role with the relay. In
the `web` role only the web process dies, and a separate scheduler stays active.

| Case | Moment of the kill | Batch after the restart |
| --- | --- | --- |
| `worker` | Between the two writes of the second minute | `completed`, `started`, `not_started` |
| `reserved` | After recording the minute, before sending inputs | `started`, `not_started` |

The `reserved` case does not depend on timing. The controller sends inputs only
after its `running` event is saved, and that write waits for the history
lock. The exercise first delivers one minute in its own batch, then takes the
lock and confirms the other two. It waits until the minute is `started`,
checks for no children except the preconnected relay, and kills the controller before
releasing the lock.

After a restart, each case checks that:

1. The interrupted block process stops. In the `reserved` case no block had
   started. Nothing is written during a full scheduling pass, which also
   outlasts the block's pause.
2. The batch is `interrupted`, with the minutes in the table. It does not
   resume by itself.
3. The old confirmation returns `409`. Selecting the started minute returns
   `422`.
4. A new preview and confirmation deliver only the third minute, once, in its
   own partition. Nothing is left to select.
5. In the `reserved` case, history has no event for the lost minute. The
   records in the schedule directory are enough to block a repeat.

## Isolation

Each case has its own temporary directory, removed at the end. Processes get
a new environment with separate controller and executor `HOME` directories,
private state and an ephemeral loopback port. `PATH` contains only the relay,
or nothing in the `combined` role, so the real `ssh` client and its
configuration are out of reach. Only
processes started by the exercise receive signals.

## Limits

- The held minute's first write remains. Pipelark prevents an automatic
  replay but cannot undo or complete a partial write. Check the destination
  before acknowledging, as described in
  [queue recovery](teams.md#queue-limits-and-recovery).
- The relay closes its pipes when killed. A silent network partition, a
  frozen host and real SSH need the Docker exercise in
  [split service recovery](../tests/README.md#split-service-recovery). That
  exercise covers scheduled minutes, not backfills.
- All processes share one machine and local file locks. This says nothing
  about locks on network storage, PostgreSQL history, or scheduled runs without
  `hold_on_failure`. There the queue continues after a recorded failure, but a
  lost scheduler still holds the minute because no outcome was recorded.
- A backfill minute recorded as `started` is never replayed, even when its
  worker did not start. Check the destination. It can hold a partial write or
  nothing at all, so correct it by hand.
- The `reserved` case kills the controller after `reserved` becomes
  `started`. The shorter step between those two states has no point where the
  exercise can hold it, so it is not covered. Both states block a repeat
  through the same check.

### Recovery windows not covered

Neither exercise reaches these windows. The last column describes what the code
is designed to do, not a tested result.

| Window | Designed outcome |
| --- | --- |
| The worker is unreachable, or the controller dies, before the minute is reserved | The minute stays open. No inputs are sent and history has no event. |
| The scheduler dies after taking the minute from the queue, before its `running` event | The minute is held for review with no event in history. |
| The executor or its connection is lost during a backfill | The minute is recorded as `failed` and the batch is `stopped`. Later minutes stay open and the schedule is not held. |
| A controller restarts with a queued minute older than one already backfilled | The scheduler holds the queued minute for review. |
