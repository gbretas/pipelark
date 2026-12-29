"""Publish or retrieve a single, operator-selected project snapshot."""

import argparse
from contextlib import closing
import hashlib
import io
from itertools import islice
import json
import os
from pathlib import Path
import re
import stat
import sys
import tarfile
from tempfile import NamedTemporaryFile


MAX_ARCHIVE = 64 * 1024 * 1024
MAX_FILE = 16 * 1024 * 1024
MAX_ENTRIES = 4096
BLOCK = tarfile.BLOCKSIZE
END = bytes(2 * BLOCK)
RESERVED = re.compile(
    r"(^|[._-])(env|credentials?|secrets?|passwords?|tokens?|service[_-]?account|"
    r"private[_-]?key|id_rsa|id_ed25519|id_dsa|id_ecdsa|io_config|pgpass|vault)([._-]|$)"
    r"|\.(pem|key|p12|pfx|jks|db|sqlite3?|pyc)$|^__pycache__$"
)
SENSITIVE = re.compile(
    rb"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----|(?:AKIA|ASIA)[A-Z0-9]{16}"
    rb"|://[^/\s:@]+:[^/\s@]+@"
    rb"""|(?i:(?:\b|_)(?:password|api[_-]?key|token|secret|secret[_-]?(?:access[_-]?)?key)["']?"""
    rb"""[ \t]*[:=][ \t]*(?:["'][^"'\s]+["']|[\w+-]+[ \t]*(?:\r?\n|$)))"""
)


def local_path(value):
    path = Path(value).absolute()
    if not value or ".." in path.parts or any(p.is_symlink() for p in (path, *path.parents)):
        raise SystemExit("Use a path without symbolic links or '..'")
    return path


def unique_settings(pairs):
    settings = dict(pairs)
    if len(settings) != len(pairs):
        raise SystemExit("Duplicate workspace alias or setting")
    return settings


def workspace(alias):
    try:
        aliases = json.loads(os.environ["PIPELARK_WORKSPACES"], object_pairs_hook=unique_settings)
        config = aliases[alias]
    except (KeyError, TypeError, ValueError):
        raise SystemExit("Set PIPELARK_WORKSPACES to a JSON object containing this alias") from None
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", alias) or not isinstance(config, dict):
        raise SystemExit("Invalid workspace alias or configuration")
    driver = config.get("driver")
    fields = {
        "file": {"path"},
        "efs": {"path"},
        "s3": {"bucket", "key", "region"},
        "r2": {"bucket", "key", "account_id"},
    }
    if not all(isinstance(v, str) and v for v in config.values()) or driver not in fields:
        raise SystemExit("Expected a file, efs, s3 or r2 workspace with string settings")
    if config.keys() - fields[driver] - {"driver", "sha256"}:
        raise SystemExit("Unknown workspace setting. Keep credentials outside the alias map.")
    if driver in ("file", "efs"):
        if not Path(config.get("path", "")).is_absolute():
            raise SystemExit("Set an absolute snapshot file path")
        config["path"] = local_path(config["path"])
    else:
        if not re.fullmatch(r"[a-z0-9][a-z0-9.-]*[a-z0-9]", config.get("bucket", "")):
            raise SystemExit("Invalid workspace bucket")
        key = config.get("key", "")
        if not re.fullmatch(r"[A-Za-z0-9_./-]+", key) or any(
            part in ("", ".", "..") for part in key.split("/")
        ):
            raise SystemExit("Set a relative object key without traversal")
        if driver == "r2" and not re.fullmatch(r"[0-9a-f]{32}", config.get("account_id", "")):
            raise SystemExit("Set the R2 account_id")
    return config


def check_path(name):
    parts = name.split("/")
    if len(parts) > 32 or not name.isprintable() or "\\" in name or ":" in name:
        raise SystemExit("Invalid or too deeply nested snapshot path")
    for part in parts:
        if not part or part in (".", "..") or part != part.strip():
            raise SystemExit("Unsafe snapshot path")
        if (part.startswith(".") and part != ".gitignore") or RESERVED.search(part.casefold()):
            raise SystemExit("Remove hidden files, credentials and local state before publishing")


def header(name, directory, size, executable):
    item = tarfile.TarInfo(name)
    item.type = tarfile.DIRTYPE if directory else tarfile.REGTYPE
    item.mode = 0o700 if directory or executable else 0o600
    item.size = size
    return item.tobuf(tarfile.USTAR_FORMAT, encoding="utf-8", errors="strict")


def snapshot(project):
    output = io.BytesIO()
    count = 0

    def visit(folder, prefix):
        nonlocal count
        with os.scandir(folder) as entries:
            names = sorted(entry.name for entry in islice(entries, MAX_ENTRIES + 1))
        count += len(names)
        if count > MAX_ENTRIES:
            raise SystemExit("Too many snapshot entries")
        for name in names:
            path = prefix + name
            check_path(path)
            info = os.stat(name, dir_fd=folder, follow_symlinks=False)
            directory = stat.S_ISDIR(info.st_mode)
            if not directory and (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1):
                raise SystemExit("Only directories and regular files without links are supported")
            size = 0 if directory else info.st_size
            if size > MAX_FILE or output.tell() + BLOCK + size + len(END) > MAX_ARCHIVE:
                raise SystemExit("Snapshot or file too large")
            output.write(header(path, directory, size, info.st_mode & 0o111))
            flags = os.O_RDONLY | os.O_NOFOLLOW | (os.O_DIRECTORY if directory else os.O_NONBLOCK)
            fd = os.open(name, flags, dir_fd=folder)
            try:
                if not os.path.samestat(info, os.fstat(fd)):
                    raise SystemExit("Source changed while reading")
                if directory:
                    visit(fd, path + "/")
                else:
                    with os.fdopen(fd, "rb", closefd=False) as source:
                        data = source.read(size + 1)
                    after = os.fstat(fd)
                    if (
                        len(data) != size or after.st_size != size
                        or after.st_mtime_ns != info.st_mtime_ns
                        or after.st_ctime_ns != info.st_ctime_ns
                    ):
                        raise SystemExit("Source changed while reading")
                    output.write(data)
                    output.write(bytes(-size % BLOCK))
            finally:
                os.close(fd)

    root = os.open(project, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        visit(root, "")
    finally:
        os.close(root)
    output.write(END)
    return output.getvalue()


def validate(data):
    # Accept only the plain USTAR records we produce. Never apply archive metadata.
    entries = {}
    directories = {""}
    offset = 0
    while offset < len(data) - len(END):
        block = data[offset:offset + BLOCK]
        item = tarfile.TarInfo.frombuf(block, "utf-8", "strict")
        name, size = item.name, item.size
        check_path(name)
        directory = item.isdir()
        executable = bool(item.mode & 0o111)
        if not 0 <= size <= MAX_FILE or (directory and size):
            raise SystemExit("Invalid snapshot file size")
        if block != header(name, directory, size, executable):
            raise SystemExit("Unsupported snapshot entry or link")
        parent = name.rpartition("/")[0]
        if len(entries) >= MAX_ENTRIES or name in entries or parent not in directories:
            raise SystemExit("Too many entries, duplicate path or missing parent directory")
        if directory:
            directories.add(name)
        offset += BLOCK
        content = memoryview(data)[offset:offset + size]
        if SENSITIVE.search(content):
            raise SystemExit("Possible embedded credential. Keep secrets outside the project.")
        entries[name] = (item, content)
        offset += size
        padding = -size % BLOCK
        if any(data[offset:offset + padding]):
            raise SystemExit("Invalid snapshot padding")
        offset += padding
    if data[offset:] != END:
        raise SystemExit("Incomplete or invalid workspace archive")
    if "metadata.yaml" not in entries or "metadata.yaml" in directories or "pipelines" not in directories:
        raise SystemExit("Expected a project with metadata.yaml and pipelines/")
    return entries.values()


def read_snapshot(source, size):
    if size is not None and size > MAX_ARCHIVE:
        raise SystemExit("Snapshot too large")
    limit = MAX_ARCHIVE if size is None else size
    output = io.BytesIO()
    while output.tell() <= limit:
        chunk = source.read(min(1024 * 1024, limit + 1 - output.tell()))
        if not chunk:
            break
        output.write(chunk)
    if output.tell() > MAX_ARCHIVE:
        raise SystemExit("Snapshot too large")
    if size is not None and output.tell() != size:
        raise SystemExit("Incomplete or inconsistent snapshot transfer")
    return output.getvalue()


def transfer(config, data=None):
    if "path" in config:
        path = config["path"]
        if data is None:
            if not path.is_file():
                raise SystemExit("Expected a regular snapshot file")
            flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
            with os.fdopen(os.open(path, flags), "rb") as source:
                info = os.fstat(source.fileno())
                if not stat.S_ISREG(info.st_mode):
                    raise SystemExit("Expected a regular snapshot file")
                return read_snapshot(source, info.st_size)
        with NamedTemporaryFile(dir=path.parent) as output:
            output.write(data)
            output.flush()
            os.fchmod(output.fileno(), 0o400)
            os.link(output.name, path)
        return

    try:
        import boto3
        from botocore.config import Config
        from botocore.exceptions import ClientError
    except ImportError:
        raise SystemExit("Install boto3 in the Python interpreter used for S3 or R2") from None
    options = {"region_name": config.get("region")}
    if config["driver"] == "r2":
        options["endpoint_url"] = f"https://{config['account_id']}.r2.cloudflarestorage.com"
        options["region_name"] = "auto"
    sdk = Config(ignore_configured_endpoint_urls=True, request_checksum_calculation="when_required")
    client = boto3.client("s3", config=sdk, **options)
    target = {"Bucket": config["bucket"], "Key": config["key"]}
    if data is None:
        response = client.get_object(**target)
        with closing(response["Body"]) as body:
            return read_snapshot(body, response.get("ContentLength"))
    try:
        client.put_object(**target, Body=data, IfNoneMatch="*")
    except ClientError as error:
        if error.response["ResponseMetadata"]["HTTPStatusCode"] in (409, 412):
            raise SystemExit("Snapshot key already exists or a concurrent write conflicted") from None
        raise


def main(argv):
    prog = "pipelark workspace" if sys.argv[0] == "-c" else "python3 workspace.py"
    parser = argparse.ArgumentParser(prog=prog, description="Transfer an immutable project snapshot.")
    commands = parser.add_subparsers(dest="action", required=True)
    push = commands.add_parser("push", help="Publish a project to a new file or object")
    push.add_argument("alias", metavar="ALIAS", help="Name in PIPELARK_WORKSPACES")
    push.add_argument("path", metavar="SOURCE")
    pull = commands.add_parser("pull", help="Verify a snapshot and create a new project directory")
    pull.add_argument("alias", metavar="ALIAS", help="Name in PIPELARK_WORKSPACES")
    pull.add_argument("path", metavar="DEST")
    pull.add_argument("sha256", metavar="SHA256", nargs="?", help="Required unless pinned in the alias")
    args = parser.parse_args(argv)
    config = workspace(args.alias)
    project = local_path(args.path)
    expected = config.get("sha256")
    if args.action == "pull" and args.sha256 is not None:
        if expected and args.sha256.lower() != expected.lower():
            raise SystemExit("SHA-256 conflicts with the configured pin")
        expected = args.sha256
    if (args.action == "pull" or expected) and not re.fullmatch(r"[0-9a-fA-F]{64}", expected or ""):
        raise SystemExit("Supply a trusted SHA-256 digest of 64 hex digits")
    if args.action == "push":
        if "path" in config and config["path"].is_relative_to(project):
            raise SystemExit("Store snapshots outside the source project")
        data = snapshot(project)
    else:
        if os.path.lexists(project):
            raise SystemExit("Choose a new destination directory")
        data = transfer(config)
    if len(data) > MAX_ARCHIVE:
        raise SystemExit("Snapshot too large")
    sha256 = hashlib.sha256(data).hexdigest()
    if expected and sha256 != expected.lower():
        raise SystemExit("Snapshot SHA-256 mismatch")
    entries = validate(data)
    if args.action == "push":
        transfer(config, data)
    else:
        project.mkdir(mode=0o700)
        for item, content in entries:
            target = project / item.name
            if item.isdir():
                target.mkdir(mode=0o700)
            else:
                with target.open("xb") as output:
                    output.write(content)
                    if item.mode & 0o100:
                        os.fchmod(output.fileno(), 0o700)
    print(json.dumps({"alias": args.alias, "sha256": sha256}))


if __name__ == "__main__":
    os.umask(0o077)
    try:
        main(sys.argv[1:])
    except FileExistsError:
        raise SystemExit("Snapshot or destination already exists") from None
    except (ValueError, tarfile.TarError, KeyError):
        raise SystemExit("Invalid workspace configuration or unsupported USTAR archive") from None
    except Exception:
        raise SystemExit("Workspace transfer failed. Check paths, permissions and storage settings.") from None
