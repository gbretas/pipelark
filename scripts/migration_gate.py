"""Gate a Mage migration from local files, without running a pipeline."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


FORMAT = "pipelark-migration-gate-v1"
PARITY_FORMAT = "pipelark-parity-v1"
MAX_MANIFEST = 1024 * 1024
EXIT_CODES = {"ready": 0, "blocked": 1, "error": 2}


class GateError(Exception):
    pass


class Parser(argparse.ArgumentParser):
    def error(self, message):
        # argparse normally echoes paths and unknown arguments.
        raise GateError("invalid_arguments")


def unique_object(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError
    return obj


def is_name(value):
    return isinstance(value, str) and value and not any(c in value for c in "/\\\0")


def read_manifest(path):
    try:
        with open(path, "rb") as source:
            data = source.read(MAX_MANIFEST + 1)
    except OSError:
        raise GateError("read_failed") from None
    if len(data) > MAX_MANIFEST:
        raise GateError("manifest_too_large")
    try:
        doc = json.loads(data.decode("utf-8"), object_pairs_hook=unique_object)
    except (ValueError, RecursionError):
        raise GateError("invalid_manifest") from None
    if (not isinstance(doc, dict) or doc.keys() - {"hold"} != {"format", "parity", "pipelines"}
            or doc["format"] != FORMAT or not is_name(doc["parity"])
            or not isinstance(doc["pipelines"], list) or not doc["pipelines"]):
        raise GateError("invalid_manifest")
    hold = doc.setdefault("hold", [])
    if not isinstance(hold, list) or not all(map(is_name, hold)):
        raise GateError("invalid_manifest")
    names, checks = list(hold), []
    for item in doc["pipelines"]:
        if (not isinstance(item, dict) or item.keys() != {"id", "checks"}
                or not is_name(item["id"]) or not isinstance(item["checks"], dict)
                or not item["checks"]):
            raise GateError("invalid_manifest")
        names.append(item["id"])
        for numbers in item["checks"].values():
            if (not isinstance(numbers, list) or not numbers
                    or not all(type(n) is int for n in numbers)):
                raise GateError("invalid_manifest")
            checks += numbers
    # Each pipeline has one decision and each parity check proves one block.
    if len(set(names)) != len(names) or len(set(checks)) != len(checks):
        raise GateError("invalid_manifest")
    return doc, sorted(checks)


def run_json(binary, *args):
    # A clean environment keeps Git sync, databases and credentials out of reach.
    env = {"PIPELARK_RUNTIME": "native", "PIPELARK_PYTHON": sys.executable,
           "PATH": os.environ.get("PATH", os.defpath)}
    try:
        result = subprocess.run([binary, *args], env=env, stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        return result.returncode, json.loads(result.stdout)
    except (OSError, ValueError):
        return None, None


def review(item, row, issues, checks, binary, project):
    blocks = {uuid: [checks[n - 1] for n in numbers] for uuid, numbers in item["checks"].items()}
    pairs = [pair for group in blocks.values() for pair in group]
    states = {pair["status"] for pair in pairs}
    # A failed comparison has no row counts.
    empty = sum(pair["status"] != "error" and not pair["baseline"]["rows"] for pair in pairs)
    reasons = []
    exporters = uncovered = None
    if row is None:
        reasons.append("not_in_inventory")
    elif row["verdict"] != "plannable":
        reasons.append("not_plannable")
    else:
        if item["id"] in issues:
            reasons.append("source_issues")
        code, plan = run_json(binary, "pipelines", "dry-run", "--cwd", project,
                              "--json", "--", item["id"])
        if code != 0 or plan["executed"] is not False:
            reasons.append("plan_failed")
        elif len(plan["steps"]) != row["executable_blocks"]:
            reasons.append("plan_changed")
        else:
            declared = [step for step in plan["steps"] if step["kind"] == "data_exporter"]
            exporters = len(declared)
            # Plan positions locate the gap without printing block names.
            uncovered = [step["order"] for step in declared if step["uuid"] not in blocks]
            if uncovered:
                reasons.append("exporter_not_covered")
            if blocks.keys() - {step["uuid"] for step in plan["steps"]}:
                reasons.append("block_not_in_plan")
    if "different" in states:
        reasons.append("parity_different")
    if "error" in states:
        reasons.append("parity_error")
    elif not all(any(pair["baseline"]["rows"] for pair in group) for group in blocks.values()):
        reasons.append("no_rows_compared")
    status = "error" if "error" in states else "blocked" if reasons else "ready"
    return {"status": status, "pairs": len(pairs), "empty_pairs": empty,
            "exporters": exporters, "uncovered_exporters": uncovered, "reasons": reasons}


def gate(project, manifest, binary):
    binary = shutil.which(binary)
    if not binary:
        raise GateError("pipelark_not_found")
    doc, assigned = read_manifest(manifest)
    project, folder = project.resolve(), manifest.resolve().parent
    if folder.is_relative_to(project) or any(
            (path / ".git").exists() for path in (folder, *folder.parents)):
        raise GateError("exports_not_isolated")

    code, inventory = run_json(binary, "pipelines", "check", "--cwd", str(project), "--json")
    if code != 0:
        raise GateError("inventory_failed")
    code, parity = run_json(binary, "parity", str(folder / doc["parity"]))
    if code not in (0, 1, 2) or parity.get("format") != PARITY_FORMAT or "checks" not in parity:
        raise GateError("parity_failed")
    if assigned != list(range(1, len(parity["checks"]) + 1)):
        raise GateError("checks_not_assigned")

    rows = {row["uuid"]: row for row in inventory["pipelines"]}
    issues = inventory["source_issues"]
    results = [
        {"index": index, **review(item, rows.get(item["id"]), issues, parity["checks"],
                                  binary, str(project))}
        for index, item in enumerate(doc["pipelines"], 1)
    ]
    listed = {item["id"] for item in doc["pipelines"]} | set(doc["hold"])
    states = [result["status"] for result in results]
    coverage = {
        "selected": len(results), **{state: states.count(state) for state in EXIT_CODES},
        "hold": len(doc["hold"]),
        "unlisted": len(rows.keys() - listed),
        "unknown": len(listed - rows.keys()),
    }
    if coverage["unlisted"] or coverage["unknown"]:
        states.append("blocked")
    return {
        "status": max(states, key=EXIT_CODES.get),
        "inventory": inventory["summary"], "coverage": coverage,
        "parity": parity["summary"], "pipelines": results,
    }


def main():
    parser = Parser(prog="pipelark migration-gate", description=__doc__, allow_abbrev=False)
    parser.add_argument("project", type=Path, help="trusted local copy of the Mage project")
    parser.add_argument("manifest", type=Path, help="gate manifest next to the parity exports")
    parser.add_argument("--pipelark", default="pipelark", help="path to the pipelark binary")
    try:
        args = parser.parse_args()
        report = gate(args.project, args.manifest, args.pipelark)
    except GateError as error:
        report = {"status": "error", "error": str(error)}
    except (OSError, RuntimeError):
        report = {"status": "error", "error": "read_failed"}
    except (AttributeError, IndexError, KeyError, TypeError):
        report = {"status": "error", "error": "unexpected_report"}
    print(json.dumps({"format": FORMAT, **report}))
    return EXIT_CODES[report["status"]]


if __name__ == "__main__":
    raise SystemExit(main())
