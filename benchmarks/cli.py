"""Compare fresh CLI processes on identical local Python blocks."""
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

BASE = Path(__file__).resolve().parents[1]
PIPELARK = BASE / "target/release/pipelark"
MAGE = Path(sys.executable).with_name("mage")


def setup(root, size):
    folder = root / "pipelines" / "orders"
    folder.mkdir(parents=True)
    (root / "metadata.yaml").write_text("project_type: standalone\nhelp_improve_mage: false\n")
    blocks = []
    for name, kind, parents, body in [
        ("generate_orders", "data_loader", [], f"import time, os\nfrom pathlib import Path\nPath(os.environ['READY']).write_text(str(time.perf_counter_ns()))\nreturn dict(rows=list(range({size})))"),
        ("total_amount", "transformer", ["generate_orders"], "return sum(args[0]['rows'])"),
        ("even_count", "transformer", ["generate_orders"],
         "return sum(n % 2 == 0 for n in args[0]['rows'])"),
        ("report", "data_exporter", ["total_amount", "even_count"],
         "import os, json\nfrom pathlib import Path\nPath(os.environ['RESULT']).write_text(json.dumps(args))"),
    ]:
        directory = root / (kind + "s")
        directory.mkdir(exist_ok=True)
        code = f"@{kind}\ndef compute(*args, **kwargs):\n    " + body.replace("\n", "\n    ")
        (directory / (name + ".py")).write_text(code + "\n")
        blocks.append(dict(uuid=name, name=name, type=kind, language="python",
                           upstream_blocks=parents, downstream_blocks=[]))
        for parent in blocks:
            if parent["uuid"] in parents:
                parent["downstream_blocks"].append(name)
    (folder / "metadata.yaml").write_text(json.dumps(dict(
        uuid="orders", name="orders", type="python", blocks=blocks,
        run_pipeline_in_one_process=True, cache_block_output_in_memory=True)))


def trial(home, engine, size, index):
    root = home / f"project_{index}"
    setup(root, size)
    result = home / f"result_{index}.json"
    ready = home / f"start_{index}.txt"
    env = dict(READY=str(ready), HOME=str(home), PATH=str(MAGE.parent) + os.pathsep + os.defpath,
               PIPELARK_PYTHON=sys.executable, PIPELARK_RUNTIME="native",
               MAGE_DATA_DIR=str(home / "mage_data"), RESULT=str(result),
               PYTHONNOUSERSITE="1", LANG="en_US.UTF-8")
    start = time.perf_counter_ns()
    proc = subprocess.run([engine, "run", root, "orders"], cwd=home, env=env,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=120)
    elapsed = time.perf_counter_ns() - start
    expected = [size * (size - 1) // 2, (size + 1) // 2]
    if proc.returncode or not result.exists() or json.loads(result.read_text()) != expected:
        raise RuntimeError(proc.stdout.decode(errors="replace")[-1800:])
    return round((int(ready.read_text()) - start) / 1e6, 2), round(elapsed / 1e6, 2)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        for size in (100, 100_000, 5_000_000):
            samples = {PIPELARK: [], MAGE: []}
            for i in range(7):
                for engine in list(samples)[::1 if i % 2 == 0 else -1]:
                    home = Path(tmp) / engine.name
                    home.mkdir(exist_ok=True)
                    first, total = trial(home, engine, size, f"{size}_{i}")
                    print(size, i, engine.name, first, total, flush=True)
                    if i:
                        samples[engine].append((first, total, total - first))
            for engine, pairs in samples.items():
                print("Median ms", size, engine.name,
                      *(round(statistics.median(col), 2) for col in zip(*pairs)), flush=True)
