# Share a project snapshot

Use `pipelark workspace push ALIAS SOURCE` to publish a complete project
and `pipelark workspace pull ALIAS DEST [SHA256]` to restore a verified copy
in a **new** directory. Both commands print one JSON object with `alias`
and `sha256` on success. Only an explicit `push` writes to snapshot storage.
Editing, planning, running and pulling never publish changes.

Use Python 3.11 on macOS or Linux. From a Pipelark checkout, replace
`pipelark workspace` with `python3 workspace.py` for the same commands.
The binary embeds [workspace.py](../workspace.py) at build time.

## Publish once

1. Prepare a private, stable export with `metadata.yaml` and `pipelines/`
   at the root. Include the blocks, imports, configuration templates and
   other files the project needs. Review the entire tree, including
   untracked files. The publisher does not apply Git ignore rules.
2. Set `PIPELARK_WORKSPACES` in the publisher's environment, outside the
   project. Each alias points to **one** file or object. Duplicate aliases
   or repeated JSON settings invalidate the map. For a local copy, use an
   existing private parent directory.

   ```sh
   export PIPELARK_WORKSPACES='{
     "sales-v1": {"driver":"file","path":"/srv/snapshots/sales-v1.tar"}
   }'
   pipelark workspace push sales-v1 /srv/exports/sales
   ```

3. Record the returned SHA-256 in a trusted release record. Publish the
   next revision under a new key or path, for example `sales-v2.tar`.
   Pipelark refuses to replace an existing snapshot. Restrict other
   writers and deletion at the storage layer as well.

Keep the export idle throughout publication. Pipelark checks each file's
size and modification and status-change timestamps while reading it. If a
change is detected, export a stable copy and retry. These checks cannot
guarantee that every file came from the same revision.

## Pull from an agent

Give the agent read access to the selected snapshot and a private parent
directory for its copy. Supply the alias map through the launcher. Use a
digest from the publisher's trusted record, independent of the download.

```sh
pipelark workspace pull sales-v1 /srv/jobs/sales-42 "$RELEASE_SHA256" &&
  pipelark inspect /srv/jobs/sales-42 &&
  pipelark plan /srv/jobs/sales-42 daily_sales
```

Set `RELEASE_SHA256` to the 64 hexadecimal digits from the release record.
Alternatively, add a `sha256` field to the alias and omit the last
argument. A command-line digest cannot override this pin. A pin also
constrains what a publisher can push. The digest verifies the archive
bytes. Review the publisher and project code before authorizing a run.

An [MCP server](agents.md) can point at the restored directory. Transfers
are CLI operations. An agent with shell access inherits its OS and storage
permissions, so keep the publishing identity separate. For an
[SSH worker](executors.md), pull the same digest on each machine before
selecting that copy. Install dependencies and supply [secrets](secrets.md)
on each worker separately. [Run history](agent-storage.md) stays external.
For rollback, pull a previous approved digest into another new directory.

## Choose storage

```sh
export PIPELARK_WORKSPACES='{
  "local-v1": {"driver":"file","path":"/srv/snapshots/sales-v1.tar"},
  "shared-v1": {"driver":"efs","path":"/mnt/efs/snapshots/sales-v1.tar"},
  "aws-v1": {"driver":"s3","bucket":"example-releases","key":"sales/v1.tar","region":"us-east-1"},
  "edge-v1": {"driver":"r2","bucket":"example-releases","key":"sales/v1.tar","account_id":"0123456789abcdef0123456789abcdef"}
}'
```

| Driver | Useful for | Trade-off |
| --- | --- | --- |
| `file` | Offline use with just Python | Other hosts need access to the same file |
| `efs` | Machines sharing an existing EFS mount, with just Python | Operators manage the mount, permissions and availability |
| `s3` | AWS workloads with separate reader and publisher roles | Requires network access, an existing bucket and Boto3 |
| `r2` | Hosts sharing an object through Cloudflare's S3 API | Requires network access, an R2 account, a bucket and Boto3 |

For `file` and `efs`, specify an absolute file path outside the project.
Pipelark publishes a private, read-only file using a hard link in the
same directory. The filesystem must support hard links. For EFS, verify
the mount before transfer. Pipelark treats the path as local and cannot
detect an absent mount with an existing directory underneath.

For object storage, install a current `boto3` in the interpreter selected by
`PIPELARK_PYTHON`. Provide credentials through the
[SDK credential chain](https://docs.aws.amazon.com/boto3/latest/guide/credentials.html).
The alias map accepts neither credentials nor custom URLs. Use the SDK's
default region or set `region` for S3. For R2, supply the 32-character
lowercase hexadecimal [account ID](https://developers.cloudflare.com/r2/examples/aws/boto3/).
Pipelark derives the HTTPS endpoint and uses region `auto`.

Readers use `GetObject`. Publishers use a single conditional `PutObject`
with `If-None-Match: *` on [S3](https://docs.aws.amazon.com/boto3/latest/reference/services/s3/client/put_object.html)
and [R2](https://developers.cloudflare.com/r2/api/s3/api/). A failed write
never falls back to an unconditional upload.

## What the snapshot contains

- One uncompressed USTAR archive, buffered in memory. Use archives made by
  this command. Limits are 64 MiB including headers, 16 MiB per file,
  4,096 entries and 32 path components. Names must fit USTAR headers.
- Regular files and directories, including empty directories. The archive
  preserves the executable flag and normalizes ownership, modes and times.
  Local paths must avoid symlinks and `..`. Links, special files, absolute
  archive paths, traversal and duplicate entries are rejected.
- Both directions reject hidden entries except `.gitignore`, common
  credential and state names such as `io_config.yaml`, `secrets/`, `*.pem`
  and `*.db`, and some recognizable credential values. These checks cannot
  detect every secret. Keep data, credentials, caches, Git metadata and
  virtual environments outside the export. A rejected entry fails the
  whole transfer.

Pull rejects files and objects with a reported size over 64 MiB before
reading their contents. It collects short reads up to the archive limit
and checks the byte count against the reported size when available.
It checks the digest and validates the archive before creating the
destination. Existing directories, even empty ones, are refused. An I/O
failure during extraction can leave a partial directory. Use only a copy
from a successful pull and choose a fresh destination for a retry.

## Reproduce the offline stress rounds

Run `python3 -B -S tests/stress_workspaces.py` from the checkout with
Python 3.11. Rounds 26–33 use temporary projects, concurrent local writers
and simulated S3 and R2 clients. They require no credentials or network.
