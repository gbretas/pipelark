# Run Pipe Studio on Amazon ECS

[studio.yaml](../deploy/ecs/studio.yaml) runs one native Pipe Studio and its
local worker on Linux Fargate. Use it for a private pilot with one trusted
operator. The first boot creates the built-in `daily_sales` demo without
running it. Replacing the task preserves both project edits and run history.

The service has no public IP or load balancer. **Studio has no login in this
template.** Anyone able to connect from the operator security group can run
code as the task user. Reserve that group and the forwarding host for the
operator. Restrict who can start sessions on it. The last hop from the host
to Studio is HTTP inside the VPC. Review [Security](../SECURITY.md) before
loading any private data.

## Prepare the account

Use the same AWS account and Region for all resources. Bring the following.

- An existing private ECR repository and a clean Pipelark checkout. Install
  Docker Buildx, AWS CLI v2 and the Session Manager plugin locally.
- A private IPv4 subnet in a VPC with DNS resolution and DNS hostnames enabled.
  Provide outbound HTTPS through NAT or private endpoints for ECR API, ECR
  Docker, S3 (image layers) and CloudWatch Logs. Allow inbound HTTPS on
  interface endpoints from the task subnet. See [ECR networking](https://docs.aws.amazon.com/AmazonECR/latest/userguide/vpc-endpoints.html).
- An existing [Session Manager managed node](https://docs.aws.amazon.com/systems-manager/latest/userguide/session-manager-working-with-sessions-start.html#sessions-remote-port-forwarding)
  in that VPC with remote host forwarding enabled. Its dedicated security
  group must allow outbound TCP 7788 to the task subnet.
- Permission to push to the repository and deploy the stack, including IAM
  role creation and passing those roles to ECS. Operators need stack output
  access, ECS task listing and inspection, and permission to start the tunnel.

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

## Review and deploy

The following command creates a CloudFormation change set. Replace the VPC,
subnet and security group IDs with your own.

```sh
STACK=pipelark-pilot
aws cloudformation deploy --no-execute-changeset \
  --stack-name "$STACK" --template-file deploy/ecs/studio.yaml \
  --capabilities CAPABILITY_IAM --parameter-overrides \
  VpcId=vpc-0123456789abcdef0 PrivateSubnetId=subnet-0123456789abcdef0 \
  OperatorSecurityGroupId=sg-0123456789abcdef0 \
  RepositoryName="$REPOSITORY" ImageDigest="$DIGEST"
```

Review the change set in CloudFormation and execute it there when ready.
Running the stack incurs charges for Fargate, EFS, backups, storage, logging
and applicable network traffic. Wait for the stack to complete. The execution
role can pull this ECR repository and write to the stack's log group. The
task role can mount and write this file system through its access point.
No AWS permissions for other data sources are included. The task allows
outbound HTTPS and NFS to its mount target. Limit HTTPS destinations using
the subnet routes and endpoint policies.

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
  initializes only a missing project. It does not import an existing clone.
- Native schedules stay disabled. Keep `PIPELARK_SCHEDULE_FILE` unset and
  leave scheduling on the existing runner. Pipelark's directory lock has
  not been validated on EFS. Keep one writer, with no autoscaling or
  additional standalone tasks.
- Drain active runs before updating the same stack with a new image digest.
  The [deployment limits](https://docs.aws.amazon.com/AWSCloudFormation/latest/TemplateReference/aws-properties-ecs-service-deploymentconfiguration.html)
  allow zero healthy tasks and cap running or pending tasks at one.
  Expect downtime. This single-subnet service has no cross-zone failover.
- A failed deployment can roll back to the last completed deployment.
  For manual rollback, redeploy the previous digest. This changes the
  executable only. Reconcile interrupted writes and verify the stored
  project and history before resuming work.
- The stack enables EFS backups and retains the file system on stack
  deletion or replacement. Record the `FileSystemId` output and check
  backups before either operation. A new stack creates fresh storage.
  Retained storage and backups continue to incur charges. Stack deletion
  removes the log group, whose normal retention is 14 days.
