"""Offline workspace stress rounds 26–33. Run with Python 3.11 and assertions enabled."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager, redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from threading import Barrier, Lock
from time import perf_counter
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import workspace as ws


def project(root):
    source = root / "source"
    (source / "pipelines").mkdir(parents=True)
    (source / "metadata.yaml").write_bytes(b"name: example\n")
    return source


def local(root):
    path = root / "release.tar"
    os.environ["PIPELARK_WORKSPACES"] = json.dumps({"demo": {"driver": "file", "path": str(path)}})
    return path


def round_trip(root):
    source = project(root)
    for i in range(ws.MAX_ENTRIES - 2):
        file = source / "pipelines" / f"job-{i}.py"
        file.write_bytes(bytes(i % 513))
        if i % 7 == 0:
            file.chmod(0o700)
    path = local(root)
    output = io.StringIO()
    with redirect_stdout(output):
        ws.main(["push", "demo", str(source)])
        digest = json.loads(output.getvalue())["sha256"]
        ws.main(["pull", "demo", str(root / "copy"), digest])
    assert ws.snapshot(root / "copy") == path.read_bytes()
    return f"{ws.MAX_ENTRIES} entries, {path.stat().st_size} bytes reproduced"


def integrity(root):
    data = ws.snapshot(project(root))
    path = local(root)
    digest = hashlib.sha256(data).hexdigest()
    for i in range(128):
        changed = bytearray(data)
        changed[i * 13 % len(data)] ^= 1
        path.write_bytes(changed)
        dest = root / f"copy-{i}"
        try:
            ws.main(["pull", "demo", str(dest), digest])
        except SystemExit as error:
            assert "mismatch" in str(error) and not dest.exists()
        else:
            raise AssertionError("corrupt snapshot restored")
    return "128 single-bit changes rejected before extraction"


def publishers(root):
    path = local(root)
    data = ws.snapshot(project(root))
    gate = Barrier(16)

    def publish(i):
        candidate = data.replace(b"example", f"job{i:04d}".encode())
        gate.wait(timeout=10)
        try:
            ws.transfer({"path": path}, candidate)
            return candidate
        except FileExistsError:
            return None

    with ThreadPoolExecutor(16) as pool:
        winners = list(filter(None, pool.map(publish, range(128))))
    assert winners == [path.read_bytes()] and path.stat().st_mode & 0o777 == 0o400
    assert set(root.iterdir()) == {path, root / "source"}
    return "128 local publications, 16 writers, one intact read-only winner"


def changing_source(root):
    source = project(root)
    file = source / "metadata.yaml"
    original = os.fdopen
    reads = 0

    def rewrite(fd, *args, **kwargs):
        nonlocal reads
        reads += 1
        file.write_bytes(f"name: {reads:07d}\n".encode())
        os.utime(file, (reads, reads))
        return original(fd, *args, **kwargs)

    rejected = 0
    with patch.object(os, "fdopen", rewrite):
        for _ in range(128):
            try:
                ws.snapshot(source)
            except SystemExit as error:
                assert "Source changed" in str(error)
                rejected += 1
    assert reads == rejected == 128, f"{rejected}/{reads} rewrites rejected"
    return "128 same-length rewrites detected during capture"


def large_files(root):
    path = local(root)
    with path.open("wb") as file:
        file.truncate(ws.MAX_ARCHIVE + 1)
    original = os.fdopen
    consumed = []

    @contextmanager
    def measure(fd, mode):
        with original(fd, mode) as source:
            try:
                yield source
            finally:
                consumed.append(source.tell())

    rejected = 0
    with patch.object(os, "fdopen", measure):
        for _ in range(16):
            try:
                ws.transfer({"path": path})
            except SystemExit as error:
                assert "too large" in str(error)
                rejected += 1
    assert rejected == 16 and not sum(consumed), f"{rejected}/16 stopped, {sum(consumed)} bytes read"
    return "16 oversized local files rejected, zero payload bytes read"


def duplicates(root):
    rejected = 0
    for i in range(256):
        config = json.dumps({"driver": "file", "path": str(root / f"example-{i}")})
        for raw in (
            '{"a":' + config + ',"a":' + config + '}',
            '{"a":{"driver":"efs",' + config[1:] + '}',
        ):
            os.environ["PIPELARK_WORKSPACES"] = raw
            try:
                ws.workspace("a")
            except SystemExit as error:
                assert "Duplicate" in str(error)
                rejected += 1
    assert rejected == 512, f"{rejected}/512 duplicate keys rejected"
    return "256 duplicate aliases and 256 duplicate settings rejected"


class Conflict(Exception):
    def __init__(self, status):
        self.response = {"ResponseMetadata": {"HTTPStatusCode": status}}


def storage(client):
    return patch.dict(sys.modules, {
        "boto3": SimpleNamespace(client=client),
        "botocore.config": SimpleNamespace(Config=dict),
        "botocore.exceptions": SimpleNamespace(ClientError=Conflict),
    })


def s3(root):
    data = ws.snapshot(project(root))
    lock = Lock()
    writes = []
    config = {"driver": "s3", "bucket": "example", "key": "v1.tar", "region": "us-east-1"}

    def put(Bucket, Key, Body, IfNoneMatch):
        assert (Bucket, Key, IfNoneMatch) == ("example", "v1.tar", "*")
        with lock:
            writes.append(Body)
            if len(writes) > 1:
                raise Conflict(409 if len(writes) % 2 else 412)

    def client(service, config, region_name):
        assert service == "s3" and region_name == "us-east-1"
        assert config["ignore_configured_endpoint_urls"]
        return SimpleNamespace(put_object=put)

    def publish(i):
        try:
            ws.transfer(config, data)
            return 1
        except SystemExit as error:
            assert "conflicted" in str(error)
            return 0

    with storage(client), ThreadPoolExecutor(16) as pool:
        assert sum(pool.map(publish, range(512))) == 1
    assert writes == [data] * 512
    return "512 conditional S3 writes, 511 conflicts, zero extra calls"


def r2(root):
    data = ws.snapshot(project(root))
    bodies = []
    config = {"driver": "r2", "bucket": "example", "key": "v1.tar", "account_id": "a" * 32}

    class Stream(io.BytesIO):
        def read(self, size):
            return super().read(min(size, 137))

    def get(Bucket, Key):
        assert (Bucket, Key) == ("example", "v1.tar")
        body = Stream(data if len(bodies) % 2 == 0 else data[:-1])
        bodies.append(body)
        return {"Body": body, "ContentLength": len(data)}

    def client(service, config, region_name, endpoint_url):
        assert service == "s3" and region_name == "auto"
        assert endpoint_url == "https://" + "a" * 32 + ".r2.cloudflarestorage.com"
        return SimpleNamespace(get_object=get)

    complete = rejected = 0
    with storage(client):
        for i in range(256):
            try:
                result = ws.transfer(config)
                complete += i % 2 == 0 and result == data
            except SystemExit as error:
                assert i % 2 and "Incomplete" in str(error)
                rejected += 1
    assert all(body.closed for body in bodies)
    assert complete == rejected == 128, f"{complete} complete, {rejected} truncations detected"
    return "128 fragmented R2 reads, 128 truncations rejected, 256 streams closed"


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Run with assertions enabled")
    failed = 0
    rounds = round_trip, integrity, publishers, changing_source, large_files, duplicates, s3, r2
    for number, scenario in enumerate(rounds, 26):
        start = perf_counter()
        with (
            TemporaryDirectory() as tmp,
            patch.dict(os.environ, clear=True),
            patch.dict(sys.modules, boto3=None),
        ):
            try:
                result = "PASS " + scenario(Path(tmp).resolve())
            except AssertionError as error:
                failed += 1
                result = f"FAIL {error}"
        print(f"{number} {scenario.__name__} {perf_counter() - start:.3f}s {result}", flush=True)
    sys.exit(bool(failed))
