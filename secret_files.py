"""Resolve operator-selected secrets before starting a worker or Mage."""

import json
import os
from pathlib import Path
import stat
import sys


class _SecretError(ValueError):
    """Carry a fixed message that is safe to print."""


# System and provider messages can quote paths and identifiers. Print only this text.
_REASONS = {
    "FileNotFoundError": "file not found. Use the path visible inside the worker",
    "NotADirectoryError": "file not found. Use the path visible inside the worker",
    "PermissionError": "the runtime user cannot read the file",
    "ResourceNotFoundException": "AWS secret not found. Check its name or ARN, region and account",
    "AccessDeniedException": "AWS denied access. Check secretsmanager:GetSecretValue and kms:Decrypt",
    "DecryptionFailure": "AWS could not decrypt the secret. Check its KMS key",
    "InvalidRequestException": "AWS cannot return this secret now. Check for a scheduled deletion",
    "NoCredentialsError": "AWS credentials not found for this process",
    "NoRegionError": "set region in the reference or configure the SDK default",
    "EndpointConnectionError": "cannot reach AWS. Check the region and network route",
    "ConnectTimeoutError": "cannot reach AWS. Check the region and network route",
}


def _reason(error):
    if isinstance(error, _SecretError):
        return str(error)
    # Match names because boto3 is optional and may not be importable here.
    response = getattr(error, "response", None)
    details = response.get("Error") if isinstance(response, dict) else None
    code = details.get("Code") if isinstance(details, dict) else type(error).__name__
    return _REASONS.get(code) if isinstance(code, str) else None


def _secret_text(value):
    if not isinstance(value, str) or not value or "\0" in value:
        raise ValueError
    value.encode("utf-8")
    return value


def _secret_input(data):
    return _secret_text(data.decode("utf-8").removesuffix("\n").removesuffix("\r"))


def _secret_file(ref):
    path = Path(ref)
    if not path.is_absolute():
        raise _SecretError("use an absolute path")
    if not stat.S_ISREG(path.stat().st_mode):
        raise _SecretError("the path is not a regular file")
    data = path.read_bytes()
    try:
        return _secret_input(data)
    except ValueError:
        raise _SecretError("the file must contain non-empty UTF-8 text without NUL bytes") from None


def _unique_object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError
    return result


def _aws_secret(ref, clients, cache):
    if ref.keys() - {"aws", "region", "json_key"}:
        raise _SecretError("AWS references accept only aws, region and json_key")
    try:
        import boto3
    except ImportError:
        raise SystemExit("AWS secret references require boto3 in PIPELARK_PYTHON") from None

    region = ref.get("region")
    lookup = (region, ref["aws"])
    if lookup not in cache:
        if region not in clients:
            clients[region] = boto3.client("secretsmanager", region_name=region)
        response = clients[region].get_secret_value(SecretId=ref["aws"])
        if "SecretString" not in response:
            raise _SecretError("binary AWS secrets are unsupported")
        cache[lookup] = {"raw": _secret_text(response["SecretString"])}
    secret = cache[lookup]
    if "json_key" not in ref:
        return secret["raw"]
    if "fields" not in secret:
        secret["fields"] = json.loads(secret["raw"], object_pairs_hook=_unique_object)
    fields = secret["fields"]
    if isinstance(fields, dict) and ref["json_key"] not in fields:
        raise _SecretError("json_key is not a field of the AWS secret")
    return fields[ref["json_key"]]


def _vault_paths():
    path = Path(os.environ.pop("PIPELARK_VAULT_FILE", ""))
    key = Path(os.environ.pop("PIPELARK_VAULT_KEY_FILE", ""))
    if not path.is_absolute() or not key.is_absolute() or path == key:
        raise SystemExit(
            "Set distinct absolute PIPELARK_VAULT_FILE and PIPELARK_VAULT_KEY_FILE paths"
        )
    return path, key


def _open_vault(path, key, *, create=False):
    try:
        from cryptography.fernet import Fernet
    except ImportError:
        raise SystemExit("The local vault requires the cryptography package") from None

    info = key.stat()
    if not stat.S_ISREG(info.st_mode) or stat.S_IMODE(info.st_mode) not in (0o400, 0o600):
        raise SystemExit("The vault key must be a private file with mode 0400 or 0600")
    cipher = Fernet(key.read_bytes().rstrip(b"\r\n"))
    if create and path.is_symlink():
        raise SystemExit("Refusing to write a vault through a symbolic link")
    if create and not path.exists():
        return cipher, {}
    if not path.is_file():
        raise ValueError
    entries = json.loads(cipher.decrypt(path.read_bytes()), object_pairs_hook=_unique_object)
    if not isinstance(entries, dict):
        raise ValueError
    return cipher, entries


def _update_vault(name, value):
    import fcntl
    from tempfile import NamedTemporaryFile

    path, key = _vault_paths()
    # The directory stays stable across replacements of the vault inode.
    directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        fcntl.flock(directory, fcntl.LOCK_EX)
        cipher, entries = _open_vault(path, key, create=True)
        entries[name] = value
        token = cipher.encrypt(json.dumps(entries).encode("utf-8"))
        output = NamedTemporaryFile(dir=path.parent, delete=False)
        try:
            with output:
                output.write(token)
            os.replace(output.name, path)
        finally:
            Path(output.name).unlink(missing_ok=True)
    finally:
        os.close(directory)


def _put_secret():
    if len(sys.argv) != 3 or sys.argv[1] != "put" or not sys.argv[2]:
        raise SystemExit("Usage: python3 secret_files.py put NAME < private-file")
    if sys.stdin.isatty():
        raise SystemExit("Pipe or redirect the value to stdin")
    try:
        value = _secret_input(sys.stdin.buffer.read())
        _update_vault(sys.argv[2], value)
    except Exception:
        raise SystemExit("Cannot update vault. Check input, paths, permissions and key.") from None


def load_secret_files(only=None):
    is_server = "PIPELARK_INTERNAL_TOKEN" in os.environ
    raw = os.environ.pop("PIPELARK_SECRET_FILES", None)
    if raw is None:
        return
    try:
        refs = json.loads(raw, object_pairs_hook=_unique_object)
    except (ValueError, RecursionError):
        raise SystemExit("Invalid PIPELARK_SECRET_FILES JSON or duplicate key") from None
    if not isinstance(refs, dict):
        raise SystemExit("Expected an object mapping environment names to secret references")
    if only is not None:
        refs = {only: refs[only]} if only in refs else {}
    if not is_server:
        refs.pop("DEFAULT_OWNER_PASSWORD", None)
    for key in refs:
        if (
            not key.isascii()
            or not key.isidentifier()
            or key.startswith("PIPELARK_")
        ):
            raise SystemExit("Invalid or conflicting secret mapping")
        if key in os.environ:
            raise SystemExit(f"{key} is already set. Remove the variable or its secret mapping")

    files = {}
    clients = {}
    aws = {}
    vault = None
    resolved = {}
    for key, ref in refs.items():
        try:
            if isinstance(ref, str):
                if ref not in files:
                    files[ref] = _secret_file(ref)
                resolved[key] = files[ref]
                continue
            if not isinstance(ref, dict) or not all(
                isinstance(item, str) and item for item in ref.values()
            ):
                raise _SecretError("use a path or an object with non-empty text values")
            if "aws" in ref:
                value = _aws_secret(ref, clients, aws)
            elif ref.keys() == {"vault"}:
                if vault is None:
                    _, vault = _open_vault(*_vault_paths())
                if ref["vault"] not in vault:
                    raise _SecretError("entry not found in the vault. Add it with put")
                value = vault[ref["vault"]]
            else:
                raise _SecretError("use a path, an aws reference or a vault reference")
            resolved[key] = _secret_text(value)
        except Exception as error:
            reason = _reason(error)
            suffix = f": {reason}" if reason else ""
            raise SystemExit(f"Cannot load secret for {key}{suffix}") from None
    # A mapped variable must not change the SDK identity during resolution.
    try:
        os.environ.update(resolved)
    except (OSError, ValueError):
        for key in resolved:
            os.environ.pop(key, None)
        raise SystemExit("Cannot set secret environment variables") from None
    return resolved


if __name__ == "__main__":
    # The binary prepends this file to each Python entry point via python -c.
    if sys.argv[0] == "-c":
        _pipelark_secrets = load_secret_files() or {}
    else:
        _put_secret()
