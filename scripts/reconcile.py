"""Compare two JSONL exports for one pipeline partition, offline."""

import argparse
from contextlib import closing
from decimal import Decimal, DecimalException, Inexact, localcontext
from hashlib import blake2b
import json
import os
import sqlite3
import sys


MAX_LINE = 8 * 1024 * 1024
EXIT_CODES = {"match": 0, "different": 1, "error": 2}


class InputError(Exception):
    def __init__(self, code, **location):
        self.report = {"status": "error", "error": code, **location}


class Parser(argparse.ArgumentParser):
    def error(self, message):
        # argparse normally echoes paths, field names and unknown arguments.
        raise InputError("invalid_arguments")


def ordered_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError
    return dict(sorted(obj.items()))


def decimal_number(token):
    # Remove insignificant zeros without rounding through a binary float.
    with localcontext() as ctx:
        ctx.prec = len(token)
        ctx.traps[Inexact] = True
        value = Decimal(token)
        return value.normalize() if value else Decimal(0)


def reject_constant(token):
    raise ValueError


def fingerprint(value, salt):
    # Sorted objects and typed Python literals distinguish 1, 1.0, true and "1".
    return blake2b(repr(value).encode(), key=salt, digest_size=32).digest()


def open_export(path, side):
    try:
        return open(path, "rb")
    except OSError:
        raise InputError("read_failed", side=side) from None


def load(db, side, source, keys, salt, allow_empty):
    # NULL means absent. An empty blob marks a duplicate, regardless of order.
    insert = f"""
        INSERT INTO entries (id, {side}) VALUES (?, ?)
        ON CONFLICT(id) DO UPDATE SET {side} =
            CASE WHEN {side} IS NULL THEN excluded.{side} ELSE x'' END
    """
    rows = nulls = 0
    try:
        while line := source.readline(MAX_LINE + 1):
            rows += 1
            if len(line) > MAX_LINE:
                raise InputError("line_too_long", side=side, line=rows)
            try:
                row = json.loads(
                    line.decode("utf-8"), object_pairs_hook=ordered_object,
                    parse_float=decimal_number, parse_constant=reject_constant,
                )
                if not isinstance(row, dict):
                    raise InputError("expected_object", side=side, line=rows)
                key = tuple(row.get(name) for name in keys)
                if any(v is None or isinstance(v, (dict, list)) for v in key):
                    raise InputError("invalid_key", side=side, line=rows)
                nulls += sum(v is None for v in row.values())
                db.execute(insert, (fingerprint(key, salt), fingerprint(row, salt)))
            except (ValueError, DecimalException, RecursionError):
                raise InputError("invalid_json", side=side, line=rows) from None
    except OSError:
        raise InputError("read_failed", side=side) from None
    if not rows and not allow_empty:
        raise InputError("empty_export", side=side)
    return {"rows": rows, "null_fields": nulls}


def compare(baseline_file, candidate_file, keys, allow_empty=False):
    salt = os.urandom(32)
    with closing(sqlite3.connect("")) as db:
        db.row_factory = sqlite3.Row
        db.execute("PRAGMA cache_size = -4096")
        db.execute("""
            CREATE TABLE entries (
                id BLOB PRIMARY KEY, baseline BLOB, candidate BLOB
            ) WITHOUT ROWID
        """)
        baseline = load(db, "baseline", baseline_file, keys, salt, allow_empty)
        candidate = load(db, "candidate", candidate_file, keys, salt, allow_empty)
        counts = dict(db.execute("""
            SELECT count(*) FILTER (WHERE candidate IS NULL) AS missing_keys,
                   count(*) FILTER (WHERE baseline IS NULL) AS extra_keys,
                   count(*) FILTER (WHERE baseline = x'') AS baseline_duplicate_keys,
                   count(*) FILTER (WHERE candidate = x'') AS candidate_duplicate_keys,
                   count(*) FILTER (WHERE baseline <> candidate AND
                       baseline <> x'' AND candidate <> x'') AS changed_keys
            FROM entries
        """).fetchone())
    return {
        "status": "different" if any(counts.values()) else "match",
        "baseline": baseline, "candidate": candidate, **counts,
    }


def main():
    parser = Parser(prog="reconcile.py", description=__doc__, allow_abbrev=False)
    parser.add_argument("baseline")
    parser.add_argument("candidate")
    parser.add_argument("--key", action="append", required=True, help="repeat for each key field")
    parser.add_argument("--allow-empty", action="store_true", help="accept empty input files")
    try:
        args = parser.parse_args()
        if "" in args.key or len(set(args.key)) != len(args.key):
            raise InputError("invalid_arguments")
        with (
            open_export(args.baseline, "baseline") as baseline,
            open_export(args.candidate, "candidate") as candidate,
        ):
            report = compare(baseline, candidate, args.key, args.allow_empty)
    except InputError as error:
        report = error.report
    except (OSError, sqlite3.Error):
        report = {"status": "error", "error": "storage_failed"}
    print(json.dumps(report))
    return EXIT_CODES[report["status"]]


# The CLI prepends this module to parity.py under python -c.
if __name__ == "__main__" and sys.argv[0] != "-c":
    raise SystemExit(main())
