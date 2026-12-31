# Run a standby scheduler

Set `PIPELARK_SCHEDULER_HA=1` on each native `scheduler` process in a
[split deployment](executors.md#separate-web-scheduler-and-executor-services).
One scheduler dispatches work. The others wait for its lock. Keep one
`web` process and leave the flag unset there. With the flag unset or set
to `0`, a second scheduler still fails at startup.

## Before starting

- Use matching builds, the same project path, time zone, executor pools,
  Git settings and [review cutoff](teams.md#reconcile-a-delayed-start).
  Only web updates the shared Git checkout.
- Mount the **same directory** for every controller, including all hidden
  files next to `PIPELARK_SCHEDULE_FILE`. Use one schedule file per workspace
  outside the project, with directory mode `0700` and file mode `0600`.
- Share the local history directory and canonical project path, or use the
  same [PostgreSQL history](agent-storage.md) database and project ID.
  If using [durable claims](reconciliation.md#durable-scheduled-claims),
  share that separate directory across all candidates too.

The filesystem must enforce advisory locks across all participants, show
the same file contents and support atomic replacement. PostgreSQL history
still requires shared schedule storage. Independent copies, synchronized
folders and mounts with host-local locks cannot coordinate schedulers.
The [ECS template](ecs.md) still uses one scheduler. Validate lock behavior
and recovery on your storage before changing replica counts.

## Start each candidate

With the split deployment's SSH configuration already in place, run the
same command in each scheduler service. Use the existing workspace paths.

```sh
PIPELARK_ROLE=scheduler \
PIPELARK_SCHEDULER_HA=1 \
PIPELARK_STATE_DIR=/workspace/state \
PIPELARK_SCHEDULE_FILE=/workspace/state/schedules/schedule.json \
pipelark serve /workspace/project
```

Look for `Scheduler elected leader` on one process and `Scheduler standby`
on the others. A standby waits in startup without an HTTP listener, queue
scan or alert sender. It holds the shared topology lock, so stop all
candidates and web before entering combined or recovery mode.

## What happens on takeover

1. When the filesystem releases the exclusive `.pipelark-scheduler` lock,
   one waiting process acquires it. There is no lease timeout. A suspended
   leader that retains its lock prevents takeover.
2. The new leader records a fresh owner ID under the queue transaction lock.
   It loads the current schedule, rechecks any required PostgreSQL partition
   and reads the latest scheduled minutes from retained history. If the
   history check fails, dispatch waits and retries every five seconds.
3. Normal [queue limits and holds](teams.md#queue-limits-and-recovery)
   apply. The leader rereads the queue under lock before admission. A minute
   marked `last_uncertain` still requires review. Other pipelines can proceed.

The leader checks the lock, owner ID and filesystem identities during
dispatch and before committing queue updates. If it cannot confirm ownership,
it logs `Scheduler leadership lost` and stops scheduling. Keep lock files
in place. Never delete one to force a handoff.

## Stop or restart the leader

A stopping leader keeps the lock until its active runs finish or
[`PIPELARK_DRAIN_SECONDS`](deployment.md#stop-without-interrupting-a-run)
passes. Until then, **no scheduled run starts for any pipeline**, even with
a standby ready. The standby cannot take over early, because that could run
the same work twice.

The leader keeps queuing due minutes while it drains, and the next leader
starts them. Each pipeline holds 24 waiting starts, so a schedule that runs
every minute begins to lose minutes after about 24 minutes. Set the drain
limit with that in mind.

To restart candidates on the same build:

1. Restart the standbys first. Each one exits at once when told to stop.
2. Confirm `Scheduler standby` in a standby's log.
3. Check active runs. Stop the leader when no long run is in progress.
4. Confirm `Scheduler elected leader` on the standby, then start the old
   leader again. It becomes the standby.

To stop every candidate, stop the standbys first. Otherwise one of them takes
over and starts queued work. To change versions, follow the
[upgrade steps](install.md) instead.

If the drain takes too long, a second `SIGTERM` ends the wait. This interrupts
active runs, and their scheduled minutes stay on hold for review. Give the
service manager at least 10 seconds more than the drain limit, so it does not
kill the leader first.

After an interruption, check the
[remote worker](executors.md#lost-controller-connection), history and
destination before releasing a hold. An external write can still commit
after controller loss. Keep destination-side duplicate protection.
