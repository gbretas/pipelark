# Run Pipe Studio on Amazon ECS

[studio.yaml](../deploy/ecs/studio.yaml) offers two Linux Fargate layouts.
Use a private pilot with one trusted operator. The first boot creates the
`daily_sales` demo without running it or enabling any pipeline schedule.

| `Topology` | ECS services | Where blocks run |
| --- | --- | --- |
| `combined` (default) | One task runs Studio, MCP and the scheduler | Local worker in the same task |
| `split` | Three services with one task each. Web serves Studio and MCP, the scheduler dispatches due runs, and the executor accepts SSH jobs | Dedicated executor with a read-only project |

**Experimental.** Both layouts store schedule state on EFS. The controller
requires advisory locks on regular files. [EFS lock semantics](https://docs.aws.amazon.com/efs/latest/ug/features.html)
and recovery after task loss still need validation with this release.
Keep production schedules on their existing runner.

The service has no public IP or load balancer. **Studio has no login in this
template.** Anyone able to connect from the operator security group can run
code as the task user. Reserve that group and the forwarding host for the
operator. Restrict who can start sessions on it. The last hop from the host
to Studio is HTTP inside the VPC. Review [Security](../SECURITY.md) before
loading any private data.

## Optional Git sync

Leave `GitBranch` empty for the demo. Before enabling a branch, stage a
dedicated clone at `/workspace/project` on EFS, checked out to that branch.
Give web access to the origin over the permitted network. Supply private
Git authentication separately to web, outside the shared checkout. Do not
put tokens in Git URLs. The template does not provision Git credentials.
The [split controllers](executors.md#git-in-split-mode) use the same accepted
commit for dispatch. Publishing from Studio requires an explicit web-only
`PIPELARK_GIT_WRITE=1`, a Git identity and authorized write access.

## Prepare the account

Use the same AWS account and Region for all resources.

- An existing private ECR repository and a clean Pipelark checkout. Install
  Docker Buildx, AWS CLI v2 and the Session Manager plugin locally.
- A private IPv4 subnet in a VPC with DNS resolution and DNS hostnames enabled.
  Provide outbound HTTPS through NAT or private endpoints for ECR API, ECR
  Docker, S3 (image layers) and CloudWatch Logs. Split also needs Secrets
  Manager connectivity. Allow inbound HTTPS on
  interface endpoints from the task subnet. See [ECR networking](https://docs.aws.amazon.com/AmazonECR/latest/userguide/vpc-endpoints.html).
- An existing [Session Manager managed node](https://docs.aws.amazon.com/systems-manager/latest/userguide/session-manager-working-with-sessions-start.html#sessions-remote-port-forwarding)
  in that VPC with remote host forwarding enabled. Its dedicated security
  group must allow outbound TCP 7788 to the task subnet.
- Permission to push to the repository and deploy the stack, including IAM
  role creation and passing those roles to ECS. Operators need stack output
  access, ECS task listing and inspection, and permission to start the tunnel.

## Optional private databases

Use the [VPC resolver and private routes](networking.md#amazon-ecs) to reach
the database hostname from the task subnet. The stack adds no database
access by default. To enable it, add one or both parameters to
`--parameter-overrides` in [Review and deploy](#review-and-deploy).

| Parameter | Existing destination security group | Allowed outbound traffic |
| --- | --- | --- |
| `MySQLSecurityGroupId` | MySQL server or proxy | TCP 3306 |
| `PostgreSQLSecurityGroupId` | PostgreSQL server or proxy | TCP 5432 |

For example, add `MySQLSecurityGroupId=sg-0123456789abcdef1` for MySQL
alone. Use a group dedicated to that destination. The rule covers every
network interface in the group. The stack attaches a separate client group
to the combined task or just the split executor. Web and scheduler in
split mode receive no database rules.

After deployment, allow the matching TCP port on each database group
from the stack output `DatabaseClientSecurityGroupId`. The stack leaves
these inbound rules under the database owner's control. Remove those
references before clearing the last database parameter or deleting the
stack, since [references can prevent group deletion](https://docs.aws.amazon.com/AWSEC2/latest/APIReference/API_DeleteSecurityGroup.html).

Install [SQL drivers](connections.md) in the image that runs blocks and
configure aliases and [secret references](secrets.md) for its worker account.
In split mode, SSH sessions do not inherit the task environment. The
template provisions neither database credentials nor database IAM grants.

## Publish the image

From the checkout, replace the sample values. Use an unused tag for every
build. The task pulls the immutable digest from your repository.

```sh
export AWS_REGION=us-east-1
REPOSITORY=pipelark
TAG=$(git rev-parse HEAD)
URI=$(aws ecr describe-repositories --repository-names "$REPOSITORY" \
  --query 'repositories[0].repositoryUri' --output text)
aws ecr get-login-password | docker login --username AWS --password-stdin "${URI%%/*}"
docker buildx build --platform linux/amd64 --target studio --push -t "$URI:$TAG" .
DIGEST=$(aws ecr describe-images --repository-name "$REPOSITORY" \
  --image-ids "imageTag=$TAG" --query 'imageDetails[0].imageDigest' --output text)
```

Check that the push succeeded and record `$DIGEST` with the source revision.
Keep prior digests available for rollback. The [studio target](deployment.md#choose-an-image-target)
includes Python 3.11. Build a derived image for extra block dependencies.
Keep project data and credentials out of the image.

## Prepare split mode only

Skip this section for `combined`. Build the [executor](executors.md#one-controller-and-three-worker-services)
from the same checkout and publish it to the same repository.

```sh
docker buildx build --platform linux/amd64 --target executor --push -t "$URI:executor-$TAG" .
EXECUTOR_DIGEST=$(aws ecr describe-images --repository-name "$REPOSITORY" \
  --image-ids "imageTag=executor-$TAG" --query 'imageDetails[0].imageDigest' --output text)
```

Provide two distinct, existing Secrets Manager JSON secrets under the default
AWS managed key. Use two dedicated Ed25519 key pairs. Store private keys as
unprotected OpenSSH text with real line breaks after JSON decoding. Each
public field holds a single `ssh-ed25519 …` line without options.

| Secret | `private_key` | Other field |
| --- | --- | --- |
| Controller | Client private key | `host_public_key` holds the executor's verified public key |
| Executor | Host private key | `client_public_key` holds the controller's public key |

Pass only the final part of each ARN, including the six-character suffix.
For example, the ID in `…:secret:pilot/controller-Ab12Cd` is
`pilot/controller-Ab12Cd`. Retrieve the identifiers without reading values.

```sh
CLIENT_ARN=$(aws secretsmanager describe-secret --secret-id pilot/controller --query ARN --output text)
HOST_ARN=$(aws secretsmanager describe-secret --secret-id pilot/executor --query ARN --output text)
```

Each [task execution role](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/secrets-envvar-secrets-manager.html)
can fetch just its own secret. The bootstrap writes keys to the task's
ephemeral filesystem and unsets the key variables before starting Studio
or SSH. Restrict task inspection and debug access. Rotation requires
replacing all three tasks after both secrets have been updated.

[Cloud Map](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/service-discovery.html)
registers `executor.<stack-name>.pipelark.internal` in the VPC. Use a unique
lowercase stack name up to 63 characters and allow Cloud Map private DNS
creation. Only web and scheduler can reach the executor on TCP 2222.
Both use the `worker` SSH alias and the `pool` default executor. Keep
`pipelark_executor` unset or select `pool` in project and pipeline metadata.
Split requires remote execution. SSH failures do not fall back to local work.

## Review and deploy

The following command creates a CloudFormation change set. Replace the VPC,
subnet and security group IDs with your own. Set `TOPOLOGY=split` below
after preparing the executor and SSH identities.

```sh
STACK=pipelark-pilot
TOPOLOGY=combined
set --
if [ "$TOPOLOGY" = split ]; then
  set -- "ExecutorImageDigest=$EXECUTOR_DIGEST" \
    "ControllerSecretId=${CLIENT_ARN##*:secret:}" "ExecutorSecretId=${HOST_ARN##*:secret:}"
fi
aws cloudformation deploy --no-execute-changeset \
  --stack-name "$STACK" --template-file deploy/ecs/studio.yaml \
  --capabilities CAPABILITY_IAM --parameter-overrides \
  VpcId=vpc-0123456789abcdef0 PrivateSubnetId=subnet-0123456789abcdef0 \
  OperatorSecurityGroupId=sg-0123456789abcdef0 \
  RepositoryName="$REPOSITORY" ImageDigest="$DIGEST" Topology="$TOPOLOGY" "$@"
```

Review the change set in CloudFormation and execute it there when ready.
Running the stack incurs charges for Fargate, EFS, backups, storage, logging
and network traffic. Split also uses Secrets Manager and Cloud Map.
Wait for the stack to complete before submitting work. In split mode the
web service initializes the project first, the executor mounts it next
and the scheduler starts last.

Execution roles can pull this ECR repository and write to the stack's log
group. Application task roles grant only EFS client permissions. For
external data sources, configure the worker's network and credentials
separately. Outbound HTTPS is allowed. Limit destinations through the
subnet routes and endpoint policies.

## Open Pipe Studio

In the same shell, set the ID of the managed forwarding host. Get the
current task IP each time ECS replaces the task.

```sh
NODE=i-0123456789abcdef0
CLUSTER=$(aws cloudformation describe-stacks --stack-name "$STACK" \
  --query "Stacks[0].Outputs[?OutputKey=='ClusterName'].OutputValue | [0]" --output text)
SERVICE=$(aws cloudformation describe-stacks --stack-name "$STACK" \
  --query "Stacks[0].Outputs[?OutputKey=='ServiceName'].OutputValue | [0]" --output text)
TASK=$(aws ecs list-tasks --cluster "$CLUSTER" --service-name "$SERVICE" \
  --query 'taskArns[0]' --output text)
TASK_IP=$(aws ecs describe-tasks --cluster "$CLUSTER" --tasks "$TASK" \
  --query "tasks[0].containers[?name=='studio'].networkInterfaces[].privateIpv4Address | [0]" \
  --output text)
aws ssm start-session --target "$NODE" \
  --document-name AWS-StartPortForwardingSessionToRemoteHost \
  --parameters "host=$TASK_IP,portNumber=7788,localPortNumber=7788"
```

Open [http://127.0.0.1:7788](http://127.0.0.1:7788) and look for **Daily
sales**. Use that exact address for Studio's Host and Origin checks. MCP
uses `http://127.0.0.1:7788/mcp` through the same tunnel. Close it with
Ctrl+C. For a task startup failure, inspect ECS service events and the
stack's `LogGroup` output. The container health check reads the home page
without running blocks.

## Persistence and updates

- The [EFS access point](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/efs-volumes.html)
  maps `/studio` to `/workspace` as UID and GID 1000. The file system is
  encrypted at rest and mounted with TLS and IAM authorization. The project
  lives in `/workspace/project` and history in `/workspace/state`. The stack
  initializes only a missing project. The executor mounts a second access
  point rooted at `/studio/project`, with no EFS write grant or state access.
- [Schedules](teams.md#manage-a-local-schedule) use
  `/workspace/state/schedules/schedule.json` in a private directory (0700).
  Only `combined` or `scheduler` runs the dispatch loop. Keep each service at
  one task. Do not add standalone controllers or autoscaling.
- Drain active runs before updating the same stack with a new image digest.
  [`DrainSeconds`](#let-active-runs-finish) covers short runs only.
  The [deployment limits](https://docs.aws.amazon.com/AWSCloudFormation/latest/TemplateReference/aws-properties-ecs-service-deploymentconfiguration.html)
  allow zero healthy tasks and cap running or pending tasks at one per service.
  Expect downtime. This single-subnet service has no cross-zone failover.
- A failed deployment can roll back to the last completed deployment.
  For manual rollback, redeploy the previous digest or matching digest pair.
  This changes the executable only. Reconcile interrupted writes and verify the stored
  project and history before resuming work.
- The stack enables EFS backups and retains the file system on stack
  deletion or replacement. Record the `FileSystemId` output and check
  backups before either operation. A new stack creates fresh storage.
  Retained storage and backups continue to incur charges. Stack deletion
  removes the log group, whose normal retention is 14 days.

## Let active runs finish

ECS sends `SIGTERM` when it replaces or stops a task, then `SIGKILL` at the
stop timeout. `DrainSeconds` sets how long active runs may
[finish first](deployment.md#stop-without-interrupting-a-run). The template
picks a stop timeout that leaves at least 10 seconds to stop workers and save state.

| `DrainSeconds` | ECS stop timeout | Use it when |
| --- | --- | --- |
| `8` (default) | 30s, the Fargate default | You drain by hand before every update |
| `60` | 75s | Runs normally finish within a minute |
| `110` | 120s, the [Fargate maximum](https://docs.aws.amazon.com/AWSCloudFormation/latest/TemplateReference/aws-properties-ecs-taskdefinition-containerdefinition.html) | Runs normally finish within 110 seconds |

Add `DrainSeconds=110` to `--parameter-overrides` in
[Review and deploy](#review-and-deploy). Changing the value replaces every
task. The tasks being replaced still use their **old** limit, so drain by hand
for that update. Idle controllers and executors still stop at once.

In split mode CloudFormation updates web, then the executor, then the
scheduler. Above `8`, a stopping executor refuses new SSH connections and stays
up until its open sessions end or the stop timeout passes. A scheduled minute
that cannot connect [stays pending](executors.md#preflight-check). A manual
start in that window is recorded as failed.

Runs longer than the limit are still interrupted, and Fargate allows no more
than 120 seconds. For those, pause schedules and wait for `runs.active` to list
no runs before updating. After an interruption,
[check the destination](reconciliation.md#before-replaying-a-write) before
releasing the hold.

## Change topology

Pause schedules and reconcile the queue before switching. Pausing can
cancel pending starts. Wait for both local and remote work to finish.
Use the same stack to retain the project, state and history. When moving
to split, prepare both secrets and images first.

Before returning from split to combined, stop the dedicated scheduler.
CloudFormation may otherwise start the combined controller before deleting
the old scheduler. Use `STACK` and `CLUSTER` from the commands above.

```sh
SCHEDULER=$(aws cloudformation describe-stacks --stack-name "$STACK" \
  --query "Stacks[0].Outputs[?OutputKey=='SchedulerServiceName'].OutputValue | [0]" --output text)
aws ecs update-service --cluster "$CLUSTER" --service "$SCHEDULER" --desired-count 0
aws ecs wait services-stable --cluster "$CLUSTER" --services "$SCHEDULER"
```

Redeploy with the desired topology. Check the service counts, history and
last committed writes before resuming schedules. If a switch fails and
split remains active, restore the scheduler to one task only after confirming
the combined controller has stopped.

### Worker quality rules

Set the optional `QualitySecretId` to a secret containing the entire
[quality map](quality.md). Leave the parameter empty to run without these
checks. In split mode, a run stops before sending inputs if the controller
and executor have different maps.

#### Rotate the rules

ECS reads the secret only when a task starts. Changing its value does not
update running tasks, and redeploying the stack with the same parameters does
not replace them. If one task restarts alone, split mode has two different maps.
Stop every service before changing the secret. Expect downtime.

In split mode, what happens to a scheduled minute depends on when the
problem occurs:

- **Before the minute is reserved.** The controller connects to the executor
  and compares the maps first. If they differ or the executor is unreachable,
  no inputs are sent and the minute is not used up. A scheduled minute stays
  pending for up to 24 hours, then leaves the queue. Different maps stop a
  backfill batch, with its remaining minutes still open. A manual start has no
  scheduled minute, but its refusal appears as a failed run.
- **After the minute is reserved.** If the executor stops or the connection
  drops, the minute stays recorded, even if no block ran. Blocks may already
  have written data. The scheduler does not retry that minute and
  [backfill](backfill.md#how-duplicates-are-prevented) never repeats it.
  [Check the destination](reconciliation.md#before-replaying-a-write) first.

The first check does not protect active runs or replace draining. Follow every
step below.

1. Stop the [autoscaler](autoscale.md) if you use it. Record each schedule's
   settings and pending minutes, then pause it. Pausing cancels its pending
   starts and prevents the remaining starts of a
   [backfill batch](backfill.md#follow-or-stop-a-batch).
2. Stop manual, webhook and agent starts at their source. A pause does not
   block them. Wait until `pipelark studio runs.active` lists no runs and no
   backfill batch is `running`. Stopping a task interrupts work that outlasts
   [`DrainSeconds`](#let-active-runs-finish).
3. Stop the services. Use `STACK`, `CLUSTER` and `SERVICE` from
   [Open Pipe Studio](#open-pipe-studio).

   ```sh
   output() {
     aws cloudformation describe-stacks --stack-name "$STACK" \
       --query "Stacks[0].Outputs[?OutputKey=='$1'].OutputValue | [0]" --output text
   }
   scale() {
     aws ecs update-service --cluster "$CLUSTER" --service "$1" --desired-count "$2" \
       --query service.desiredCount --output text &&
       aws ecs wait services-stable --cluster "$CLUSTER" --services "$1"
   }
   SCHEDULER=$(output SchedulerServiceName)   # split only
   EXECUTOR=$(output ExecutorServiceName)     # split only
   scale "$SCHEDULER" 0                       # split only
   scale "$SERVICE" 0
   scale "$EXECUTOR" 0                        # split only
   ```

4. Note the current version ID for rollback, then store the new map from a
   private file. These commands do not print the rules.

   ```sh
   QUALITY=pilot/quality
   python3 -m json.tool quality.json > /dev/null &&
     aws secretsmanager list-secret-version-ids --secret-id "$QUALITY" \
       --query 'Versions[].[VersionId,VersionStages]' --output json
   aws secretsmanager put-secret-value --secret-id "$QUALITY" \
     --secret-string file://quality.json --query VersionId --output text
   ```

5. Start the services in this order. Continue only after each one is stable.

   ```sh
   scale "$SERVICE" 1
   scale "$EXECUTOR" 1    # split only
   scale "$SCHEDULER" 1   # split only
   ```

6. Reopen the tunnel with the new task IP. Run a pipeline that is safe to
   repeat. In split mode this checks web and the executor, not the scheduler.
7. Resume one schedule and check its first run in History before resuming the
   others. Schedules restart from the next minute. Use
   [backfill](backfill.md) to preview the minutes missed during the pause.

Adding, replacing or clearing `QualitySecretId` changes the task definitions.
CloudFormation then updates web, the executor and the scheduler one after
another. Complete steps 1 and 2 before executing that change set, and steps 6
and 7 after the stack finishes.

#### Roll back the rules

Pause, drain and stop the services again with steps 1 to 3. Restore the
previous version using the IDs from step 4, then continue from step 5.

```sh
aws secretsmanager update-secret-version-stage --secret-id "$QUALITY" \
  --version-stage AWSCURRENT --move-to-version-id "$PREVIOUS_VERSION" \
  --remove-from-version-id "$NEW_VERSION"
```

A CloudFormation or ECS deployment rollback does not restore the secret value.
If you changed `QualitySecretId`, redeploy its previous value instead. Neither
rollback undoes writes or reopens recorded minutes. Reconcile runs that failed
during the rotation [at the destination](reconciliation.md#before-replaying-a-write)
before resuming.
