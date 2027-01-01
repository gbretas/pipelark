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
PARITY_CODES = {"match": 0, "different": 1, "error": 2}
DIFFERENCES = ("missing_keys", "extra_keys", "changed_keys",
               "baseline_duplicate_keys", "candidate_duplicate_keys")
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
                or not item["checks"] or not all(map(is_name, item["checks"]))):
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
        return result.returncode, json.loads(result.stdout, object_pairs_hook=unique_object)
    except (OSError, ValueError, RecursionError):
        return None, None


def count(value):
    return type(value) is int and value >= 0


def validate_parity(code, report):
    # Positions bind comparisons to blocks. Never infer a match from missing fields.
    if (not isinstance(report, dict) or report.get("format") != PARITY_FORMAT
            or "error" in report or not isinstance(report.get("checks"), list)
            or not report["checks"] or not count(report.get("total"))
            or report["total"] != len(report["checks"])):
        raise GateError("parity_failed")
    summary = dict.fromkeys(PARITY_CODES, 0)
    for index, pair in enumerate(report["checks"], 1):
        if (not isinstance(pair, dict) or not count(pair.get("index"))
                or pair["index"] != index):
            raise GateError("parity_failed")
        if pair.get("status") == "error":
            if not isinstance(pair.get("error"), str) or not pair["error"]:
                raise GateError("parity_failed")
        else:
            a, b = pair.get("baseline"), pair.get("candidate")
            if ("error" in pair or not all(count(pair.get(k)) for k in DIFFERENCES)
                    or not all(isinstance(side, dict) and count(side.get("rows"))
                               and count(side.get("null_fields")) for side in (a, b))):
                raise GateError("parity_failed")
            different = any(pair[k] for k in DIFFERENCES)
            if (pair.get("status") != ("different" if different else "match")
                    or not different and (a["rows"] != b["rows"]
                                          or a["null_fields"] != b["null_fields"])):
                raise GateError("parity_failed")
        summary[pair["status"]] += 1
    status = max(filter(summary.get, summary), key=PARITY_CODES.get)
    if (report.get("summary") != summary or not all(map(count, report["summary"].values()))
            or report.get("status") != status or code != PARITY_CODES[status]):
        raise GateError("parity_failed")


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
        if (code != 0 or plan["executed"] is not False or plan["pipeline"] != item["id"]
                or plan["mode"] != "static" or not isinstance(plan["steps"], list)):
            reasons.append("plan_failed")
        elif (not count(row["executable_blocks"]) or len(plan["steps"]) != row["executable_blocks"]
              or len({step["uuid"] for step in plan["steps"]}) != len(plan["steps"])
              or any(not is_name(step["kind"]) or not count(step["order"]) or step["order"] != i
                     for i, step in enumerate(plan["steps"], 1))):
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
    validate_parity(code, parity)
    if assigned != list(range(1, len(parity["checks"]) + 1)):
        raise GateError("checks_not_assigned")

    rows = {row["uuid"]: row for row in inventory["pipelines"]}
    issues = inventory["source_issues"]
    plannable = sum(row["verdict"] == "plannable" for row in rows.values())
    summary = {"total": len(rows), "plannable": plannable,
               "not_plannable": len(rows) - plannable, "source_issues": len(issues)}
    if (len(rows) != len(inventory["pipelines"]) or not isinstance(issues, dict)
            or issues.keys() - rows.keys() or inventory["summary"] != summary
            or not all(map(count, inventory["summary"].values()))):
        raise GateError("inventory_failed")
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
