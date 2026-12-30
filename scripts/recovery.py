"""Back up, verify or stage a stopped Pipelark installation's local state."""

import argparse
from contextlib import ExitStack, closing
from datetime import datetime, timezone
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import stat
import sys
from tempfile import TemporaryDirectory


FORMAT = "pipelark-local-v1"
IDENTITY = "identity.sqlite3"
CREDENTIALS = ("sessions", "tokens", "oauth_grants", "login_codes", "passwords")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def regular(path):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1, "Expected a regular file without links")


def directory(path):
    require(stat.S_ISDIR(path.lstat().st_mode), "Expected a directory without symlinks")
    return path.resolve(strict=True)


def reserve(path, sources):
    target = directory(path.parent) / path.name
    require(not any(target.is_relative_to(src) for src in sources), "Output inside input directory")
    require(not any((p / ".git").exists() for p in target.parents), "Keep recovery data outside Git")
    target.mkdir(mode=0o700)
    return target


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def tree(source, target=None):
    """Inventory every entry, including dotfiles and empty directories."""
    entries = {}

    def visit(folder):
        for item in folder.iterdir():
            name = item.relative_to(source).as_posix()
            if stat.S_ISDIR(item.lstat().st_mode):
                entries[name] = None
                if target:
                    (target / name).mkdir(mode=0o700)
                visit(item)
            else:
                regular(item)
                entries[name] = digest(item)
                if target:
                    with item.open("rb") as src, (target / name).open("xb") as dst:
                        shutil.copyfileobj(src, dst)

    if target:
        target.mkdir(mode=0o700)
    visit(source)
    return entries


def check_identity(db):
    tables = {name for (name,) in db.execute(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT GLOB 'sqlite_*'"
    )}
    require(tables == {*CREDENTIALS, "login_limits"}, "Unsupported authentication schema")
    require(not db.execute("SELECT 1 FROM sqlite_master WHERE type='trigger'").fetchone(),
            "Unexpected authentication trigger")
    require(db.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "SQLite integrity failure")


def snapshot_identity(source, target):
    # Let SQLite recover journals only on a private offline copy.
    with TemporaryDirectory(dir=target.parent) as scratch:
        for suffix in ("", "-wal", "-journal"):
            file = source / ("auth.sqlite3" + suffix)
            if not suffix or os.path.lexists(file):
                regular(file)
                shutil.copyfile(file, Path(scratch) / file.name)
        with closing(sqlite3.connect(Path(scratch) / "auth.sqlite3")) as db:
            check_identity(db)
            with closing(sqlite3.connect(target)) as out:
                db.backup(out)
                out.execute("PRAGMA journal_mode=DELETE")


def readonly(path):
    return closing(sqlite3.connect(path.as_uri() + "?mode=ro&immutable=1", uri=True))


def restore_identity(source, target):
    # No old credential reaches the service's database, even on interruption.
    with readonly(source) as db, closing(sqlite3.connect(":memory:")) as clean:
        db.backup(clean)
        check_identity(clean)
        clean.execute("PRAGMA secure_delete=ON")
        with clean:
            for table in CREDENTIALS:
                clean.execute(f"DELETE FROM {table}")
        clean.execute("VACUUM")
        target.mkdir(mode=0o700)
        with closing(sqlite3.connect(target / "auth.sqlite3")) as out:
            clean.backup(out)
            check_identity(out)
            for table in CREDENTIALS:
                require(not out.execute(f"SELECT 1 FROM {table}").fetchone(), "Credential reset failed")


def check_tree(root, name, expected, schedule_file):
    folder = directory(root / name)
    actual = tree(folder)
    require(actual == expected, f"Changed or missing {name} entries")
    if name == "schedules":
        require(isinstance(schedule_file, str) and "/" not in schedule_file
                and actual.get(schedule_file), "Missing schedule file")
        require(isinstance(json.loads((folder / schedule_file).read_bytes()), dict), "Invalid schedule")
    for file, checksum in actual.items():
        if not checksum or "/" in file:
            continue
        if name == "history" and file.endswith(".json"):
            events = json.loads((folder / file).read_bytes())
            require(isinstance(events, list) and all(isinstance(e, dict) for e in events),
                    "Invalid history")
        if name == "schedules" and file.startswith(".pipelark-minutes-"):
            minutes = json.loads((folder / file).read_bytes())
            require(isinstance(minutes, list) and all(type(m) is int for m in minutes),
                    "Invalid schedule minutes")


def backup(args):
    sources = {}
    if args.auth_dir:
        sources[IDENTITY] = directory(args.auth_dir)
    if args.schedule_file:
        regular(args.schedule_file)
        sources["schedules"] = directory(args.schedule_file.parent)
    if args.state_dir:
        sources["history"] = directory(args.state_dir / "history")
    require(sources, "Select --auth-dir, --schedule-file or --state-dir")
    for name, path in sources.items():
        require(not any(path.is_relative_to(other) for key, other in sources.items() if key != name),
                "Use separate input directories")

    parts = {}
    schedule_file = args.schedule_file.name if args.schedule_file else None
    with ExitStack() as locks:
        if "schedules" in sources:
            for lock in (".pipelark-topology", ".pipelark-project"):
                file = sources["schedules"] / lock
                if os.path.lexists(file):
                    regular(file)
                    handle = locks.enter_context(file.open("rb"))
                    fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        root = reserve(args.snapshot, sources.values())
        for name, source in sources.items():
            if name == IDENTITY:
                snapshot_identity(source, root / name)
                parts[name] = digest(root / name)
            else:
                parts[name] = tree(source, root / name)
        manifest = {"format": FORMAT, "created_utc": datetime.now(timezone.utc).isoformat(),
                    "schedule_file": schedule_file, "parts": parts}
        with (root / "manifest.json").open("x", encoding="utf-8") as out:
            json.dump(manifest, out, sort_keys=True, indent=2)
            out.write("\n")


def verify(root, pin):
    path = root / "manifest.json"
    regular(path)
    data = path.read_bytes()
    checksum = hashlib.sha256(data).hexdigest()
    require(pin is None or pin == checksum, "Manifest digest mismatch")
    manifest = json.loads(data)
    require(isinstance(manifest, dict) and manifest.get("format") == FORMAT, "Unknown backup format")
    parts = manifest.get("parts")
    require(isinstance(parts, dict) and parts and parts.keys() <= {IDENTITY, "schedules", "history"},
            "Invalid backup components")
    require({f.name for f in root.iterdir()} == {*parts, "manifest.json"}, "Unexpected backup layout")
    for name, expected in parts.items():
        if name == IDENTITY:
            regular(root / name)
            require(digest(root / name) == expected, "Authentication digest mismatch")
            with readonly(root / name) as db:
                check_identity(db)
        else:
            check_tree(root, name, expected, manifest.get("schedule_file"))
    return manifest, checksum


def restore(root, manifest, destination):
    target = reserve(destination, [root])
    for name, expected in manifest["parts"].items():
        if name == IDENTITY:
            restore_identity(root / name, target / "auth")
        else:
            tree(root / name, target / name)
            check_tree(target, name, expected, manifest.get("schedule_file"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    create = commands.add_parser("backup", allow_abbrev=False, help="create and verify a new private snapshot")
    create.add_argument("snapshot", type=Path)
    create.add_argument("--offline", action="store_true", required=True, help="confirm all writers are stopped")
    create.add_argument("--auth-dir", type=Path, help="directory containing auth.sqlite3")
    create.add_argument("--schedule-file", type=Path, help="include the entire enclosing directory")
    create.add_argument("--state-dir", type=Path, help="include the history subdirectory")
    for action in ("verify", "restore"):
        command = commands.add_parser(action, allow_abbrev=False)
        command.add_argument("snapshot", type=Path)
        command.add_argument("--sha256", help="expected SHA-256 of manifest.json")
        if action == "restore":
            command.add_argument("destination", type=Path, help="new isolated directory")
    args = parser.parse_args()
    os.umask(0o077)
    try:
        if args.action == "backup":
            backup(args)
        root = directory(args.snapshot)
        manifest, checksum = verify(root, getattr(args, "sha256", None))
        if args.action == "restore":
            restore(root, manifest, args.destination)
        print(json.dumps({"status": "ok", "action": args.action, "manifest_sha256": checksum,
                          "parts": sorted(manifest["parts"])}))
    except FileExistsError:
        sys.exit("Destination already exists. Choose a new directory.")
    except BlockingIOError:
        sys.exit("State is locked. Stop all writers before backup.")
    except (OSError, sqlite3.Error, UnicodeError, json.JSONDecodeError, RecursionError) as exc:
        sys.exit(f"Recovery stopped ({type(exc).__name__}). Check paths, permissions and data integrity.")
    except ValueError as exc:
        sys.exit(str(exc))


if __name__ == "__main__":
    main()
