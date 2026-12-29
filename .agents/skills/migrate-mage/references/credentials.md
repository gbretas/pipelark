# Preserve credentials by reference

Record only the provider, delivery mechanism, runtime identity and blockers.
Never open credential files, render templates, dump
the environment, query secret stores or request values. Keep secrets out of
Git, images, reports, logs and `PIPELARK_VARIABLES`. A successful plan
does not validate credentials.

## Identify the resolver

Preserve the loader, file path, profile and field names. In Mage OSS 0.9.78,
`ConfigFileLoader` defaults to the project's `io_config.yaml` and the
`default` profile. It renders the **whole file** before selecting a profile.
Even an unused profile can trigger a lookup. Plain YAML readers do not
expand Mage templates.

| Source | What to preserve |
| --- | --- |
| Environment | Keep `{{ env_var('NAME') }}` or the existing Python environment lookup. Supply the same variable name at startup. |
| Local files | Preserve the path and format of key files, certificates and SDK profiles. Keep path variables such as `GOOGLE_APPLICATION_CREDENTIALS` pointing to files. |
| Mage secrets | Keep `{{ mage_secret_var('name') }}` or `get_secret_value` from `mage_ai.data_preparation.shared.secrets`. Preserve scope and identifiers. |
| AWS Secrets Manager | Keep `{{ aws_secret_var('id') }}`, region, identity and any `json_value` field selection. The helper needs `boto3` and `aws-secretsmanager-caching`. The separate Python `AWSSecretLoader` uses boto3 directly. |
| Azure Key Vault | Keep `{{ azure_secret_var('name') }}`, `AZURE_KEY_VAULT_URL` and a working `DefaultAzureCredential` chain. Requires `azure-identity` and `azure-keyvault-secrets`. |

AWS and Azure helpers can be absent if initialization fails. Check optional
packages in the target interpreter or image. The base requirements do not
guarantee them.

**Google Secret Manager and HashiCorp Vault** have Pro-only helpers
(`gcp_secret_var` and `vault_secret_var`) absent from this OSS build.
Flag those references as blocked until an approved replacement exists.
Preserve existing SDK calls or external injection, including Google project,
secret and version, or Vault mount, path, field and auth method. For custom
clients, retain dependencies, endpoint and workload identity bindings.
Confirm the target provides the same role, token mount or credential chain
and read access. Never substitute a static key.

## Choose a native reference

For environment-based blocks, use [Pipelark secret references](../../../../docs/secrets.md).
Supply one `PIPELARK_SECRET_FILES` map to the worker. Preserve names and
never copy the referenced values. Treat provider changes as a separate
migration decision.

| Original delivery | Native mapping for one environment name |
| --- | --- |
| File or Vault Agent rendering a single value | `{"DB_PASSWORD":"/run/secrets/db_password"}` |
| AWS Secrets Manager with a JSON field | `{"DB_PASSWORD":{"aws":"service/db","region":"us-east-1","json_key":"password"}}` |
| Existing Pipelark encrypted vault | `{"DB_PASSWORD":{"vault":"warehouse"}}` |

The `vault` field selects the optional local encrypted store. It cannot
resolve a HashiCorp Vault path. Preserve the Vault Agent mount or approved SDK.
Direct AWS references require boto3 and an authorized workload identity.
The [reader template](../../../../deploy/aws-reader.yaml) is optional and
creates IAM resources only when explicitly deployed. The local vault needs
`cryptography`, a separate key file and a vault file. Do not provision
keys, assume roles or read secrets during assessment.

## Connect the target runtime

1. **Local processes.** Supply the environment to Pipelark before launch.
   Use `serve PROJECT` for inherited references. The isolated `local` launcher clears them. In compatibility mode the Mage server and run worker are separate Python processes using
   `PIPELARK_PYTHON` (default `python3`). Server-only changes do not reach
   workers. Do not assume automatic `.env` loading. Workers start in the
   project directory.
2. **Mage storage.** Encrypted rows in the orchestration DB require matching
   `key` and `uuid` files under `$MAGE_DATA_DIR/secrets` (default
   `~/.mage_data/secrets`), including scoped subdirectories. Identify the
   DB source (SQLite `mage-ai.db` in the variables directory by default,
   `MAGE_DATABASE_CONNECTION_URL` or other DB settings). Legacy rows may
   depend on the repository path. For isolated staging, have the owner
   provision equivalent names in Mage. Never point staging at the live DB.
3. **Git snapshots.** With `PIPELARK_GIT_BRANCH`, Pipelark plans and runs
   use a temporary checkout of the last accepted commit matching HEAD. Ignored local files, untracked
   files and pending edits stay behind. Use a tracked reference-only template
   and stable external paths. For ignored local files, explicitly select
   `io_config.yaml`, `.env` or both with `PIPELARK_LOCAL_FILES` (comma-separated).
   They are linked, not copied. Links provide the worker the same write access
   as the source file. Mount read-only where appropriate. Flag other missing
   fixed paths as blockers.
4. **Compose.** The stock service mounts the project at `/workspace/project`
   and `mage_data` at `/home/pipelark/.mage_data`. A fresh volume has no
   prior Mage state. Use a private override for explicit service environment
   or `env_file` and read-only credential mounts readable by UID 1000.
   Use container paths outside the checkout for snapshot runs. For SSH pools, map references on each executor. Never send secrets as run overrides.

## Adapt a mounted secret to an environment lookup

When the original block expects an environment variable and the deployment
uses Vault Agent, a secrets-store volume or another file injector, pass an
explicit map of variable names to absolute runtime paths. For example,

```sh
export PIPELARK_SECRET_FILES='{"WAREHOUSE_PASSWORD":"/run/secrets/warehouse_password"}'
```

Use a read-only mount outside the project. The Python bootstrap reads each
UTF-8 file at process startup, strips one trailing line ending and refuses
empty values, invalid names or existing variables. No values go into the
command line. Both the server and its subprocesses can see these variables, except
`DEFAULT_OWNER_PASSWORD`, which is reserved for server initialization.
Processes running as the same OS user can still access readable mounts.
A new Pipelark run reads fresh files. Restart the editor to refresh its
environment after rotation. For certificates and clients that accept a
filename, pass the path directly using the original SDK configuration.
