"""Scale ECS executor tasks from the Pipelark queue. Simulates unless --apply is set."""
import argparse
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import time

WINDOW_MINUTES = 24 * 60
ALERT_SECONDS = 300


def log(message):
    print(message, flush=True)


def aws(command, *options):
    reply = subprocess.run(['aws', 'ecs', command, *options, '--output', 'json', '--no-cli-pager'],
                           stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, timeout=60)
    if reply.returncode:
        raise RuntimeError(f'aws ecs {command} failed')
    return json.loads(reply.stdout)


def executor(args):
    """Return the service and whether it is steady. Refuse anything but an executor."""
    found = aws('describe-services', '--cluster', args.cluster, '--services', args.service)['services']
    if len(found) != 1 or found[0]['status'] != 'ACTIVE':
        raise ValueError('Expected one active ECS service')
    service = found[0]
    task = aws('describe-task-definition', '--task-definition', service['taskDefinition'])
    containers = task['taskDefinition']['containerDefinitions']
    if not any(c['name'] == 'executor' for c in containers) or any(
            item['name'] == 'PIPELARK_ROLE' for c in containers for item in c.get('environment', [])):
        raise ValueError('Refusing a service that is not a dedicated executor')
    deployments = service['deployments']
    steady = (len(deployments) == 1
              and deployments[0].get('rolloutState', 'COMPLETED') == 'COMPLETED'
              and service['pendingCount'] == 0
              and service['runningCount'] == service['desiredCount'])
    return service, steady


def running(args):
    return set(aws('list-tasks', '--cluster', args.cluster, '--service-name', args.service,
                   '--desired-status', 'RUNNING')['taskArns'])


def describe(args, tasks):
    return aws('describe-tasks', '--cluster', args.cluster, '--tasks', *tasks)['tasks'] if tasks else []


def resize(args, count):
    aws('update-service', '--cluster', args.cluster, '--service', args.service,
        '--desired-count', str(count))


def lock(schedule, name, mode):
    # Same flock files as the controllers in src/schedule.rs and src/leader.rs.
    fd = os.open(schedule.with_name(name), os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    file = os.fdopen(fd, 'r+b')
    try:
        fcntl.flock(file, mode | fcntl.LOCK_NB)
    except OSError:
        file.close()
        raise
    return file


def workload(schedule):
    """Return pipeline IDs with due starts, live runs and starts awaiting review."""
    if not schedule.with_name('.pipelark-topology').is_file():
        raise ValueError('Expected the schedule directory of a split deployment')
    entries = json.loads(schedule.read_bytes()) if schedule.exists() else {}
    now = int(time.time() // 60)
    waiting, active, review = set(), set(), set()
    for pipeline, entry in entries.items():
        queue = entry['queue']
        if queue['last_uncertain'] is not None:
            review.add(pipeline)
        elif entry['enabled'] and any(now - WINDOW_MINUTES < m <= now for m in queue['pending']):
            waiting.add(pipeline)
    for path in schedule.parent.glob('.pipelark-status-*'):
        if path.suffix == '.stop':  # Stop requests from the other controller hold only a partition.
            continue
        run = json.loads(path.read_bytes())
        # A lost controller leaves "running" behind. Keep treating it as live work.
        if run['state'] in ('running', 'stopping'):
            active.add(run['pipeline'])
    return waiting, active, review


def settle(args, seen):
    """Wait until ECS has stopped every removed task. Alert when late, but never give up the lock."""
    calm = 0
    started = alerted = time.monotonic()
    while calm < 4:  # 15 quiet seconds outlast the template's 10-second DNS TTL.
        time.sleep(5)
        try:
            desired = executor(args)[0]['desiredCount']
            current = running(args)
            seen |= current
            stopped = all(task['lastStatus'] == 'STOPPED' for task in describe(args, seen - current))
            calm = calm + 1 if stopped and len(current) <= desired else 0
            reason = 'ECS has not stopped the removed tasks'
        except Exception as error:
            calm = 0
            reason = f'Cannot confirm stopped tasks: {error}'
            log(f'Runs remain paused. {reason}')
        now = time.monotonic()
        if not calm and now - alerted >= ALERT_SECONDS:
            alerted = now
            log(f'ALERT. Runs paused for {int(now - started) // 60} minutes. {reason}. '
                'Check ECS and AWS access. Do not stop this process')


def shrink(args, size, target):
    """ECS picks which tasks to stop, so exclude every run until they are gone."""
    try:
        guard = lock(args.schedule, '.pipelark-project', fcntl.LOCK_EX)
    except BlockingIOError:
        return 'Holding. A run or a Studio edit is in progress'
    with guard:
        # Web always owns this lock. Acquiring it means locks do not reach this host.
        try:
            lock(args.schedule, '.pipelark-web', fcntl.LOCK_SH).close()
            return 'Holding. Web is stopped or its locks are not visible here'
        except BlockingIOError:
            pass
        if any(workload(args.schedule)):
            return 'Holding. Work arrived'
        service, steady = executor(args)
        if not steady or service['desiredCount'] != size:
            return 'Holding. The service changed'
        seen = running(args)
        if len(seen) != size:
            return 'Holding. ECS did not list every task'
        log(f'Scaling in from {size} to {target}. New runs are paused until ECS stops the tasks')
        try:
            resize(args, target)
        except Exception as error:
            log(f'Unconfirmed update, checking the service: {error}')
        settle(args, seen)
    return 'Scale-in finished. Runs can start again'


def tick(args, clock):
    waiting, active, review = workload(args.schedule)
    service, steady = executor(args)
    # Prove the reads that settle() needs while nothing is paused, also in simulation.
    describe(args, running(args))
    size = service['desiredCount']
    demand = len(waiting | active)
    target = min(max(-(-demand // args.runs_per_task), args.min_tasks), args.max_tasks)
    now = time.monotonic()
    if waiting or active or review:
        clock['quiet'] = now
    if size == 0:
        action = 'Holding. The service was stopped by an operator'
    elif target == size:
        action = 'Steady'
    elif not steady:
        action = 'Holding. The service is changing'
    elif target > size:
        if now - clock['changed'] < args.scale_out_cooldown:
            action = 'Holding. Scale-out cooldown'
        else:
            if args.apply:
                resize(args, target)
            clock['changed'] = now
            action = f'Scaling out from {size} to {target}'
    elif waiting or active or review:
        action = 'Holding. Scale-in needs an idle workspace'
    elif now - max(clock['changed'], clock['quiet']) < args.scale_in_cooldown:
        action = 'Holding. Scale-in cooldown'
    elif args.apply:
        action = shrink(args, size, target)
        if action.startswith('Scale-in finished'):
            clock['changed'] = time.monotonic()
    else:
        clock['changed'] = now
        action = f'Scaling in from {size} to {target}, if the workspace lock is free'
    names = ','.join(sorted(review)) or 'none'
    return f'waiting={len(waiting)} active={len(active)} review={names} tasks={size} target={target} · {action}'


def main():
    parser = argparse.ArgumentParser(prog='pipelark autoscale', description=__doc__)
    parser.add_argument('--cluster', required=True)
    parser.add_argument('--service', required=True, help='executor service, never web or scheduler')
    parser.add_argument('--schedule', type=Path, default=os.environ.get('PIPELARK_SCHEDULE_FILE'),
                        help='shared schedule file (default: PIPELARK_SCHEDULE_FILE)')
    parser.add_argument('--max-tasks', type=int, required=True)
    parser.add_argument('--min-tasks', type=int, default=1)
    parser.add_argument('--runs-per-task', type=int, default=1)
    parser.add_argument('--scale-out-cooldown', type=int, default=60, metavar='SECONDS')
    parser.add_argument('--scale-in-cooldown', type=int, default=600, metavar='SECONDS')
    parser.add_argument('--interval', type=int, default=15, metavar='SECONDS')
    parser.add_argument('--apply', action='store_true', help='change the desired count')
    args = parser.parse_args()
    if not args.schedule or not args.schedule.is_absolute():
        parser.error('Set --schedule to the absolute path of the shared schedule file')
    if not 1 <= args.min_tasks <= args.max_tasks <= 50:
        parser.error('Choose 1 <= --min-tasks <= --max-tasks <= 50')
    if not 1 <= args.runs_per_task <= 64:
        parser.error('Choose --runs-per-task between 1 and 64')
    if args.scale_out_cooldown < 30 or args.scale_in_cooldown < 60 or args.interval < 5:
        parser.error('Use at least 30, 60 and 5 seconds for scale-out, scale-in and interval')

    held = []
    if args.apply:
        try:
            workload(args.schedule)
            if args.schedule.parent.stat().st_uid != os.geteuid():
                sys.exit('Run as the owner of the schedule directory')
            # Combined mode holds the topology lock exclusively and does not lock runs.
            held.append(lock(args.schedule, '.pipelark-topology', fcntl.LOCK_SH))
            held.append(lock(args.schedule, '.pipelark-autoscaler', fcntl.LOCK_EX))
        except BlockingIOError:
            sys.exit('Combined mode, a backup or another autoscaler is using this workspace')
        except Exception as error:
            sys.exit(f'Cannot read the workspace: {error}')

    # A restart waits for a full cooldown, so no state file is needed.
    clock = dict.fromkeys(('changed', 'quiet'), time.monotonic())
    mode = 'apply' if args.apply else 'simulation'
    previous = None
    while True:
        try:
            line = tick(args, clock)
        except Exception as error:
            clock['quiet'] = time.monotonic()
            line = f'No change. {type(error).__name__}: {error}'
        if line != previous:
            log(f'[{mode}] {line}')
            previous = line
        time.sleep(args.interval)


if __name__ == '__main__':
    try:
        main()
    except KeyboardInterrupt:
        pass
