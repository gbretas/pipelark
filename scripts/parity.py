"""Compare isolated Mage and Pipelark JSONL exports from a local manifest."""

from contextlib import contextmanager
import json
import os
from pathlib import Path
import sqlite3
import stat
import sys


# Under python -c the binary embeds reconcile.py before this script.
if __name__ != "__main__" or sys.argv[0] != "-c":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from reconcile import EXIT_CODES, InputError, Parser, compare, ordered_object, reject_constant


FORMAT = "pipelark-parity-v1"
MAX_MANIFEST = 1024 * 1024


@contextmanager
def snapshot(path, side, seen):
    def open_local(name, flags):
        return os.open(name, flags | os.O_NOFOLLOW | os.O_NONBLOCK)

    try:
        with open(path, "rb", opener=open_local) as source:
            info = os.fstat(source.fileno())
            if not stat.S_ISREG(info.st_mode):
                raise InputError("invalid_file", side=side)
            identity = (info.st_dev, info.st_ino)
            if identity in seen:
                raise InputError("reused_file", side=side)
            seen.add(identity)
            yield source
            current = os.fstat(source.fileno())
            if (info.st_size, info.st_ctime_ns) != (current.st_size, current.st_ctime_ns):
                raise InputError("file_changed", side=side)
    except OSError:
        raise InputError("read_failed", side=side) from None


def read_manifest(path, seen):
    with snapshot(path, "manifest", seen) as source:
        data = source.read(MAX_MANIFEST + 1)
    if len(data) > MAX_MANIFEST:
        raise InputError("manifest_too_large")
    try:
        doc = json.loads(
            data.decode("utf-8"), object_pairs_hook=ordered_object, parse_constant=reject_constant,
        )
    except (ValueError, RecursionError):
        raise InputError("invalid_manifest") from None
    if (not isinstance(doc, dict) or doc.keys() != {"format", "checks"}
            or doc["format"] != FORMAT or not isinstance(doc["checks"], list)
            or not doc["checks"]):
        raise InputError("invalid_manifest")
    return doc["checks"]


def check_pair(root, item, seen):
    if not isinstance(item, dict) or item.keys() - {"mage", "pipelark", "key", "allow_empty"}:
        raise InputError("invalid_check")
    keys = item.get("key")
    allow_empty = item.get("allow_empty", False)
    if (not isinstance(keys, list) or not keys
            or not all(isinstance(key, str) and key for key in keys)
            or len(set(keys)) != len(keys) or not isinstance(allow_empty, bool)):
        raise InputError("invalid_check")
    for field in ("mage", "pipelark"):
        name = item.get(field)
        if (not isinstance(name, str) or not name.endswith(".jsonl")
                or "/" in name or "\\" in name or "\0" in name):
            raise InputError("invalid_check")
    with (
        snapshot(root / item["mage"], "baseline", seen) as mage,
        snapshot(root / item["pipelark"], "candidate", seen) as pipelark,
    ):
        return compare(mage, pipelark, keys, allow_empty)


def parity(path):
    seen = set()
    checks = read_manifest(path, seen)
    return compare_checks(path.parent, checks, seen)


def compare_checks(root, checks, seen):
    results = []
    summary = dict.fromkeys(EXIT_CODES, 0)
    for index, item in enumerate(checks, 1):
        try:
            result = check_pair(root, item, seen)
        except InputError as error:
            result = error.report
        except UnicodeError:
            result = {"status": "error", "error": "invalid_check"}
        except (OSError, sqlite3.Error):
            result = {"status": "error", "error": "storage_failed"}
        results.append({"index": index, **result})
        summary[result["status"]] += 1
    status = max((result["status"] for result in results), key=EXIT_CODES.get)
    return {"status": status, "total": len(checks), "summary": summary, "checks": results}


def shadow(manifest, partitions):
    seen = set()
    checks = read_manifest(manifest, seen)
    if len(checks) * len(partitions) > 10000:
        raise InputError("too_many_checks")
    windows = []
    streak = 0
    for index, root in enumerate(partitions, 1):
        result = compare_checks(root, checks, seen)
        first = next((row["index"] for row in result["checks"] if row["status"] != "match"), None)
        streak = streak + 1 if first is None else 0
        windows.append({"partition": index, "first_issue": first, **result})
    return {
        "status": max((w["status"] for w in windows), key=EXIT_CODES.get),
        "consecutive_matches": streak, "partitions": windows,
    }


def parity_main(shadow_mode=False):
    parser = Parser(
        prog="pipelark shadow" if shadow_mode else "parity", description="Compare local Mage and Pipelark exports.", allow_abbrev=False,
    )
    parser.add_argument("manifest", type=Path)
    if shadow_mode:
        parser.add_argument("partitions", type=Path, nargs="+",
                            help="isolated export directories in chronological order")
    try:
        args = parser.parse_args()
        report = shadow(args.manifest, args.partitions) if shadow_mode else parity(args.manifest)
    except InputError as error:
        report = error.report
    print(json.dumps({"format": "pipelark-shadow-v1" if shadow_mode else FORMAT, **report}))
    return EXIT_CODES[report["status"]]


if __name__ == "__main__":
    raise SystemExit(parity_main(globals().get("SHADOW_MODE", False)))
