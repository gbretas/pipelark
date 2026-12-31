# Pause new starts for maintenance

Maintenance mode refuses every new run in a workspace. Active runs continue
to the end. Schedules keep queuing due minutes, and those starts resume when
you turn maintenance off. The setting survives controller restarts.

Use it before a database migration, a worker upgrade or a storage change.
To pause one pipeline, use its [schedule](teams.md#manage-a-local-schedule)
instead. Pausing a schedule cancels its queued starts. Maintenance keeps them.

## Requirements

- Set `PIPELARK_SCHEDULE_FILE`. Its directory holds the maintenance state,
  so every controller and direct CLI call of the workspace must use the same
  file. Without it, maintenance is unavailable.
- Upgrade every controller and CLI first. Older versions ignore maintenance
  and keep starting runs.
- Use native Pipe Studio. Runs started in the Mage server are not covered.

## Turn it on and off

On the host, run the command as the same user as the controllers. Otherwise
they cannot read the private state file, and starts stay blocked. The command
also works while the controllers are stopped.

```sh
export PIPELARK_SCHEDULE_FILE=/workspace/state/schedules/schedule.json
pipelark maintenance /workspace/project on
pipelark maintenance /workspace/project
pipelark maintenance /workspace/project off
```

1. Turn maintenance on. When the command succeeds, no later start is admitted.
2. Repeat the status command until `active` is empty. Use **Stop** in Studio
   only if you accept partial writes.
3. Do the maintenance work.
4. Turn maintenance off. The scheduler starts queued minutes on its next pass,
   oldest first, within the usual run slots.

With a running Studio, the same operations are available as
`pipelark studio maintenance.get` and `maintenance.set`, and over HTTP:

```sh
curl -H 'x-pipelark: 1' http://127.0.0.1:7788/api/maintenance
curl -X PUT -H 'x-pipelark: 1' -H 'content-type: application/json' \
  -d '{"enabled":true}' http://127.0.0.1:7788/api/maintenance
```

Each call returns the current state:

```json
{
  "enabled": true,
  "since_ms": 1790000000000,
  "active": ["daily_sales"],
  "queued": 3,
  "oldest_queued_minute": 29833333
}
```

`active` lists pipelines whose run lock is held, including direct CLI runs
with the same schedule file. It is `null` while maintenance is off. Repeating
`on` keeps the original `since_ms`.

## Who can change it

Only an operator can. With [team access](teams.md) or
[native sign-in](authentication.md), Studio has no operator role, so `PUT`
returns `403` for everyone and the host command is the only way. With team
access, a token can still read the state, limited to pipelines it can view.
[Recovery mode](recovery.md) also refuses changes from Studio.

## What each start does

| Start | During maintenance |
| --- | --- |
| Schedule | Stays queued. No worker is contacted |
| Backfill | The batch waits and continues afterward. A new batch is accepted and waits too |
| Studio, MCP and webhook | `409`. Nothing starts. A webhook can be sent again with the same event ID |
| `pipelark run` | Exits with an error |

Source edits, Git sync, previews and **Stop** still work. `runs.active` and
`runs.status` report `maintenance: true`.

## Limits

- **Queued starts still expire after 24 hours**, and each pipeline holds up to
  24 of them. A schedule that runs every minute starts losing minutes after
  about 24 minutes. See [queue limits](teams.md#queue-limits-and-recovery).
  Check `oldest_queued_minute` during long work and
  [backfill](backfill.md) what expired.
- An empty `active` list covers runs whose lock is still held. After a
  controller loss, check the
  [remote worker](executors.md#lost-controller-connection) and destination too.
- If the state file is unreadable or damaged, starts stay blocked and the
  controller logs the cause. Turning maintenance on or off replaces the file.
- Restarting a controller closes its active backfill batches as interrupted,
  as in any [restart](deployment.md#stop-without-interrupting-a-run).

## How it stays consistent

The state is `.pipelark-maintenance`, next to the schedule file. Each start
checks it under a shared lock on `.pipelark-maintenance-lock` and holds that
lock until the run owns its pipeline lock. A change takes the same lock
exclusively. This covers combined Studio, separate `web` and `scheduler`
processes, [standby schedulers](scheduler-ha.md) and the CLI. The shared
filesystem must support advisory locks across all of them. Never delete the
lock file.

A backup of the schedule directory includes the state. If it was on, starts
stay blocked after a restore until you turn it off. Before downgrading, turn
maintenance off or stop the controllers, because older versions ignore it.
