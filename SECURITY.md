# Security

Use Pipelark with trusted projects and a trusted local operator. Blocks,
project imports and the editor terminal can execute code with the permissions
of the service account. A Git change can change what the next run executes.
Restrict writes to the selected branch, use a read-only deploy identity and
keep the editor on loopback. Do not expose the gateway as a public service.

By default Native Pipe Studio runs without authentication. Anyone who can access
the listener can edit and run Python code as the service account. Use a
single-user host and isolate the container network. The origin and host
checks are browser protections. They do not authenticate local clients.

Configure [team access](docs/teams.md) to require a token on Pipe Studio API
and MCP requests. Keep the policy and notification executable outside
the project and read-only to the service. Code runs under a shared OS
identity, so editors and operators must trust each other. Use separate
workers, identities and credentials for different trust boundaries.

Keep secrets in their existing provider. Exclude credentials and local
project data from images, issues and logs. Review custom block logging before
sharing terminal output.

Report security concerns privately to the repository owner using GitHub
private vulnerability reporting when available. Do not include real
credentials or customer data in a report.
