# Supply secrets to Pipelark

Keep secrets in your existing provider when possible. Set
`PIPELARK_SECRET_FILES` on the process that starts Pipelark. This JSON map
contains **references only**. Each key names an environment variable the
block already reads, such as `os.environ["WAREHOUSE_PASSWORD"]`.

Use `pipelark serve /absolute/project`, `pipelark run` or the MCP process.
The isolated `local` launcher clears inherited secret settings. Rebuild the
binary or image after changing [the embedded loader](../secret_files.py).
Install optional packages in the interpreter selected by `PIPELARK_PYTHON`
or in a derived image.

## Read-only mounts

Existing absolute file paths work with the Python standard library.

```sh
export PIPELARK_SECRET_FILES='{"WAREHOUSE_PASSWORD":"/run/secrets/warehouse_password"}'
```

Mount the file read-only outside the project. Use the path visible **inside**
the worker. File input is UTF-8 with one trailing line ending removed. The
loader reads each distinct path once per startup, so variables mapped to
the same path receive the same value even during rotation. If a client
expects a certificate filename, pass the path directly to that client.

## AWS Secrets Manager

Install `boto3` and grant the workload identity access to the required secret.
Pipelark uses the [Boto3 credential chain](https://docs.aws.amazon.com/boto3/latest/guide/credentials.html).
Use a non-interactive IAM role. Keep access keys out of the map.

```sh
export PIPELARK_SECRET_FILES='{
  "WAREHOUSE_DSN": {"aws":"orders/warehouse","region":"us-east-1","json_key":"dsn"}
}'
```

`aws` takes a name or complete secret ARN. Set `region` or configure the SDK
default region. At startup the loader reuses one client per configured
region and fetches the current `SecretString` once per region and identifier.
Omit `json_key` for the entire string or select one top-level string field
from a JSON object. Multiple fields share one JSON parse. Binary secrets are
unsupported. Field selection happens in Python. IAM grants access to the
whole secret. For a [native SQL connection](connections.md), set the
connection's `env` field to `WAREHOUSE_DSN` to use the example above.

### Optional reader role

The template grants access to **one** existing secret through a dedicated
role. Skip it if the workload already has the required read access.

1. Deploy [aws-reader.yaml](../deploy/aws-reader.yaml) in the secret's
   account with [IAM acknowledgement](https://docs.aws.amazon.com/AWSCloudFormation/latest/UserGuide/control-access-with-iam.html)
   (`CAPABILITY_IAM`). Supply the existing workload's IAM role ARN as
   `WorkloadRoleArn` and the complete secret ARN, including its suffix, as
   `SecretArn`. The template creates one role and no keys or secrets.
2. Allow the workload role to call `sts:AssumeRole` on the stack output
   `ReaderRoleArn`. The reader grants only `secretsmanager:GetSecretValue`
   on `SecretArn`. For a customer-managed KMS key, separately authorize
   [`kms:Decrypt` on that key](https://docs.aws.amazon.com/secretsmanager/latest/apireference/API_GetSecretValue.html).
3. Configure the SDK to assume the reader role. For an ECS task, put this
   [profile](https://docs.aws.amazon.com/sdkref/latest/guide/feature-assume-role-credentials.html)
   in the worker's AWS config file, substitute the output ARN and set
   `AWS_PROFILE=pipelark-reader` in the worker environment.

   ```ini
   [profile pipelark-reader]
   role_arn = <ReaderRoleArn>
   credential_source = EcsContainer
   ```

## Optional local vault

Install `cryptography` for the writer and the runtime. The vault is one
authenticated [Fernet](https://cryptography.io/en/latest/fernet/) token
containing the encrypted JSON map of names to values.

1. Provision an external Fernet key through your key manager. Its file
   must contain 32 random bytes encoded as URL-safe base64 and allow only
   owner access. Both reader and writer require mode `0400` or `0600`
   exactly, including on mounted keys. Keep the key separate from the
   vault and its backups. Anyone with both can read and change all entries.
2. Choose an existing private directory outside the checkout for the vault.
   From the Pipelark checkout, use the standalone writer with a protected
   input file or a pipe from your secret provider.

   ```sh
   export PIPELARK_VAULT_FILE=/var/lib/pipelark/private/orders.vault
   export PIPELARK_VAULT_KEY_FILE=/run/secrets/pipelark-vault-key
   python3 secret_files.py put orders < /run/secrets/orders-token
   ```

   Only the entry name goes on the command line. The writer refuses terminal
   input, reads UTF-8 from stdin with one trailing line ending removed and
   prints no value. It creates the vault on first use or authenticates the
   existing vault before replacing it atomically with a private encrypted
   file. Repeat `put` to rotate an entry. On a local filesystem that supports
   `flock` on directories, concurrent `put` processes take turns updating
   vaults in the same directory. Updates to different entries survive. For
   the same entry, the last successful write wins. Readers see a complete
   version without taking the lock. Use this writer for all updates since
   the lock is advisory.

   Run `put` with the same UID as the runtime. Each update replaces the
   vault with a mode `0600` file owned by the user who ran it, so rotating
   as root leaves a worker with UID 1000 unable to read the vault.
3. Pass both absolute paths to Pipelark and map the entry to a variable.
   Mount the key and vault read-only for the runtime.

   ```sh
   export PIPELARK_SECRET_FILES='{"API_TOKEN":{"vault":"orders"}}'
   ```

## Runtime boundaries

- Combine mounts, AWS and vault references in **one** JSON object. Each
  example above replaces the previous map. Use ASCII environment identifiers
  outside the reserved `PIPELARK_` prefix. The loader checks all active
  variable names for conflicts before contacting providers or reading
  files. Existing variables are never overwritten. Duplicate keys in the
  mapping, reference objects, vault or AWS JSON used for field selection
  stop startup. Missing references, empty values and NUL bytes also stop
  startup. The loader resolves all values
  before exporting them and rolls back partial exports if an assignment fails.
- Workers resolve references before block imports and SQL connection setup.
  The Mage server also resolves them at startup. Only the server loads
  `DEFAULT_OWNER_PASSWORD`. New runs pick up rotations. Restart long-lived
  processes and refresh any file mounts pinned to an older file.
- [Compose](deployment.md) needs a private override for mounts and any AWS
  profile settings. Make files readable by the runtime user (UID 1000).
  Keep values out of Git, images, run variables, logs and MCP requests.
- [Trusted code](../SECURITY.md) and subprocesses can read the environment.
  A process with the same file access or IAM role can also query the source.
  Isolate workloads with different access requirements.

## Fix a reference that does not load

A failed reference stops startup before any block runs. The error names the
variable and, for the causes below, the reason. It never includes the path,
secret identifier, value or provider message.

| Reason after `Cannot load secret for NAME` | Fix |
| --- | --- |
| `file not found` | Use the path inside the worker or container and check the mount. For a vault entry, also check the key path. |
| `the runtime user cannot read the file` | Grant read access to the user that runs the worker. Check vault ownership after a rotation. |
| `the file must contain non-empty UTF-8 text` | Rewrite the file. Replace it atomically when rotating so a new run cannot read a partial value. |
| `AWS secret not found` | Check the name or ARN, `region` and account. Use the complete ARN across accounts. |
| `AWS denied access` | Grant `secretsmanager:GetSecretValue`, plus `kms:Decrypt` for a customer-managed key. |
| `json_key is not a field` | Match the top-level field name exactly, including after a rotation that changes the JSON. |
| `entry not found in the vault` | Add the entry with `put` or correct its name in the map. |

`NAME is already set` means the process already has that variable. Remove
one of the two sources. An error with no reason is an unrecognized failure.
For AWS, test the same identity with the AWS CLI. For the vault, check that
the key file is the one that encrypted it.

To rotate, update the source first, start a new run and confirm it succeeds,
then revoke the old credential. Runs already in progress keep the old value.

## Reproduce the offline stress rounds

From the checkout, use Python 3.11 with `cryptography` available.

```sh
python3 -B tests/stress_secrets.py
python3 -B tests/stress_rotation.py
```

Rounds 6–10 cover repeated file reads and rotation, invalid inputs, vault
updates, AWS field selection and a failed environment update followed by a
retry. The script uses disposable files, a generated vault key and an
in-memory substitute for Boto3. It needs no AWS credentials or network.

Rounds 42–49 use the same offline setup. Run on a local filesystem with
directory locking and symbolic links. The script reports elapsed time
and workload per round.

| Round | Check |
| --- | --- |
| 42 | Twelve concurrent writers add distinct entries to a vault with 2,048 existing entries. |
| 43 | During 80 encrypted vault replacements, 96 aliases agree on one version per load. |
| 44 | 200 simulated SDK client and fetch failures expose no provider details or partial exports. |
| 45 | 240 malformed provider responses fail without exposing the payload. |
| 46 | A reserved variable at position 513 prevents all provider calls. |
| 47 | 64 vaults encrypted with another key fail to load, each followed by a successful recovery. |
| 48 | During 80 mounted symlink replacements, 96 aliases agree on one version per load. |
| 49 | 64 failed atomic replacements preserve the original vault and leave no temporary files. |
