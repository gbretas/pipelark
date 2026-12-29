# Security

Use Pipelark with trusted projects and a trusted local operator. Blocks,
project imports and the editor terminal can execute code with the permissions
of the service account. A Git change can change what the next run executes.
Restrict writes to the selected branch, use a read-only deploy identity and
keep the editor on loopback. Do not expose the gateway as a public service.

Keep secrets in their existing provider. Exclude credentials and local
project data from images, issues and logs. Review custom block logging before
sharing terminal output.

Report security concerns privately to the repository owner using GitHub
private vulnerability reporting when available. Do not include real
credentials or customer data in a report.
