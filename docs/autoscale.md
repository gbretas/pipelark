# Scale ECS executors from the queue

`pipelark autoscale` adjusts the desired count of the **executor** service in
a [split ECS deployment](ecs.md). It reads due starts and live runs from the
shared schedule directory. It simulates by default and changes ECS only with
`--apply`. The binary embeds [autoscale.py](../scripts/autoscale.py), so no
repository checkout is needed.

**Experimental.** It has not been validated against a live ECS service or EFS.
Web and scheduler always stay at their current counts.

## Before starting

- Run one copy on a private Unix host or a separate task with the `pipelark`
  binary, Python 3.11, AWS CLI v2 and Region configured. It uses `python3`
  unless `PIPELARK_PYTHON` selects another interpreter. The Studio image has
  no AWS CLI and the template does not provision this process, its network
  access or its role.
- Mount the same schedule directory as web and scheduler, including hidden
  files. `--apply` needs write access as the directory owner, UID 1000 in
  the template. Advisory locks must work [across hosts](scheduler-ha.md).
- Raise `PIPELARK_MAX_RUNS` on web and scheduler first. It defaults to one
  run each, so more than two executors would stay unused. The current
  template does not expose this setting.
- Remove any other autoscaling policy from the executor service.

Grant only these actions. Limiting `UpdateService` to the executor ARN
also makes AWS reject a change to web or scheduler.

| Action | Resource |
| --- | --- |
| `ecs:DescribeServices`, `ecs:UpdateService` | ARN of the executor service |
| `ecs:DescribeTasks` | Tasks in that cluster |
| `ecs:ListTasks` | `*` with an `ecs:cluster` condition |
| `ecs:DescribeTaskDefinition` | `*` |

Every check, including in simulation, calls all four read actions. If one is
denied, the log says `No change` and the script neither scales nor pauses runs.
`DescribeTasks` is only proven while at least one executor task is running.
Simulation cannot prove `UpdateService`, because calling it changes the service.

## Simulate, then apply

Set `STACK` to your stack name.

```sh
output() {
  aws cloudformation describe-stacks --stack-name "$STACK" \
    --query "Stacks[0].Outputs[?OutputKey=='$1'].OutputValue | [0]" --output text
}
pipelark autoscale --max-tasks 2 \
  --cluster "$(output ClusterName)" --service "$(output ExecutorServiceName)" \
  --schedule /workspace/state/schedules/schedule.json
```

The process keeps running and prints a line whenever its decision changes.
Simulation reads ECS and the schedule directory without taking locks. Review
a full busy and idle period, then restart the same command with `--apply`.
Run `pipelark autoscale --help` to list every option.

| Option | Default | Meaning |
| --- | --- | --- |
| `--max-tasks` | Required | Upper limit, at most 50 |
| `--min-tasks` | 1 | Lower limit. Zero is rejected because runs fail without an executor |
| `--runs-per-task` | 1 | Pipelines to plan for on each task |
| `--scale-out-cooldown` | 60 | Seconds since the last change |
| `--scale-in-cooldown` | 600 | Seconds since the last change or the last observed work |
| `--interval` | 15 | Seconds between checks |

Each pipeline counts once, since it can have only one live run. The target is
that count divided by `--runs-per-task`, rounded up and kept within the limits.
Cooldowns restart with the process.

## How scale-in protects work

ECS chooses which task to stop. The script therefore removes tasks only when
the whole workspace is idle, never while part of it is busy.

1. It waits for the cooldown with no due start, live run or held review.
2. It confirms that it can list and describe the executor tasks.
3. It takes the exclusive workspace lock that every split controller run
   shares, then checks the queue, service and task list again. A busy lock
   or an incomplete task list cancels the attempt.
4. It lowers the desired count and keeps the lock until the removed tasks
   have stopped and their DNS records have expired. During this time manual
   runs and Studio edits return a conflict. Scheduled starts stay queued.

If AWS cannot confirm the stop, the lock stays held and the log says runs
remain paused. After 5 minutes, and every 5 minutes until it is confirmed, the
script prints a line containing `ALERT. Runs paused for`. It has no other
notification, so create a log alarm on that text. Restore AWS access or check
the tasks in ECS and the script continues by itself.

**Do not stop the script during a scale-in.** Exiting releases the lock and a
new run could reach a task that is shutting down.

It makes no change when files or AWS responses cannot be read, a deployment is
in progress or the desired count is zero. It refuses a service whose task has
no `executor` container or sets `PIPELARK_ROLE`. A run left behind by a lost
controller and a [start awaiting review](teams.md#queue-limits-and-recovery)
both block scale-in until resolved.

## Limits

- Scaling out does not move live runs. New SSH connections resolve the shared
  DNS name, with no guarantee of even distribution. The resolver can prefer
  one address. Check task CPU before relying on extra tasks.
- All pools count toward one service. Use this only when a single executor
  service handles every pool.
- Direct CLI runs with the same schedule file block scale-in but do not
  add demand. Runs started without that file are invisible. Do not use them
  against these executors.
- A lost EFS connection can release the lock without notice.
- Stop the script and drain runs before a stack update, backup or topology
  change. A stack update can reset the desired count to one.
