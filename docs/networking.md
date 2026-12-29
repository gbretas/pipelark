# Connect workers to private databases

Use the database hostname in the worker's [connection settings](connections.md).
The machine running the block needs both DNS resolution and a private route
to the returned address. With [SSH executors](executors.md), configure each
worker in the pool. The controller's network settings stay on the controller.

## Amazon ECS

1. Place the [Fargate services](ecs.md) in a private subnet that can reach
   the database. For separate VPCs in the same account and Region, use
   non-overlapping address ranges, active VPC peering and
   [routes in both subnet route tables](https://docs.aws.amazon.com/vpc/latest/peering/vpc-peering-routing.html).
2. Use `AmazonProvidedDNS` in the VPC DHCP options and enable both
   [`enableDnsSupport` and `enableDnsHostnames`](https://docs.aws.amazon.com/vpc/latest/userguide/AmazonDNS-concepts.html).
   [Fargate](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/task_definition_parameters.html)
   takes its DNS settings from the VPC. Task-level `dnsServers` is unsupported.
3. For a custom name in a Route 53 private hosted zone,
   [associate the zone with the worker VPC](https://docs.aws.amazon.com/Route53/latest/DeveloperGuide/hosted-zone-private-associate-vpcs.html),
   even when peering is active. For a domain served by corporate DNS,
   associate a [Resolver forwarding rule](https://docs.aws.amazon.com/Route53/latest/DeveloperGuide/resolver-forwarding-outbound-queries.html)
   with that VPC and route its outbound endpoint to the corporate resolvers.
4. Enable only the [database ports you need](ecs.md#optional-private-databases).
   The template supports destination groups in the same VPC or a
   [directly peered VPC in the same Region](https://docs.aws.amazon.com/vpc/latest/peering/vpc-peering-security-groups.html).
   It leaves peering, routes and DNS infrastructure to the network owner.

## Docker Compose

Start with the [default Compose setup](deployment.md#build-and-start-locally).
If the container already resolves private names, keep its existing DNS.
Otherwise, supply a trusted resolver IP reachable from the container over
the private network. Replace the example address and keep both files in
subsequent Compose commands.

```sh
export PIPELARK_DNS_SERVER=10.20.30.53
docker compose -f compose.yaml -f deploy/private-network.compose.yaml up -d --build
```

The [override](../deploy/private-network.compose.yaml) sets
[`dns`](https://docs.docker.com/reference/compose-file/container-spec/#dns)
only for the `pipelark` service. The resolver must handle all names that
service uses, including Git hosts. The override creates no VPN or routes.
For Route 53 from outside AWS, use a VPN or Direct Connect and have your
resolver forward the private domain to a
[Resolver inbound endpoint](https://docs.aws.amazon.com/Route53/latest/DeveloperGuide/resolver-forwarding-inbound-queries.html).
Allow TCP and UDP 53 from the forwarding resolver to that endpoint.

## Check the connection

- **Name lookup fails** — Check the database hostname from the worker
  network, the private zone association and any forwarding rule.
- **Connection times out** — Check both routes, network ACLs, worker
  egress and the database inbound rule for the selected port.
- **Certificate verification fails** — Use a hostname covered by the
  server certificate and mount the trusted CA on the worker. Set `ssl_ca`
  for MySQL or [`sslmode=verify-full`](https://www.postgresql.org/docs/current/libpq-ssl.html)
  and `sslrootcert` for PostgreSQL.
