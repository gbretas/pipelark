"""Offline secret rotation stress rounds 42–49. Run with Python 3.11 and cryptography."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import redirect_stderr, redirect_stdout
from io import BytesIO, StringIO
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Barrier
from time import perf_counter
from traceback import format_exception
from types import SimpleNamespace
from unittest.mock import patch

from cryptography.fernet import Fernet

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import secret_files


def vault(root, entries):
    key, path = root / "key", root / "vault"
    key.write_bytes(Fernet.generate_key())
    key.chmod(0o400)
    cipher = Fernet(key.read_bytes())
    path.write_bytes(cipher.encrypt(json.dumps(entries).encode()))
    settings = {"PIPELARK_VAULT_FILE": str(path), "PIPELARK_VAULT_KEY_FILE": str(key)}
    return path, cipher, settings


def load(refs):
    os.environ["PIPELARK_SECRET_FILES"] = json.dumps(refs)
    secret_files.load_secret_files()


def rejected(refs, message):
    output = StringIO()
    with redirect_stdout(output), redirect_stderr(output):
        try:
            load(refs)
        except SystemExit as error:
            assert str(error) == message
            assert "fake-" not in "".join(format_exception(error))
        else:
            raise AssertionError("unexpected secret export")
    assert not output.getvalue() and not refs.keys() & os.environ.keys()


def concurrent_put(root):
    seed = {str(i): "fake-" + "x" * 128 for i in range(2048)}
    path, cipher, settings = vault(root, seed)
    barrier = Barrier(12, timeout=10)

    def put(i):
        barrier.wait()
        result = subprocess.run(
            [sys.executable, "-B", secret_files.__file__, "put", f"entry{i}"],
            input=f"fake-{i}\n".encode(), env=settings, capture_output=True, timeout=20,
        )
        assert result.returncode == 0 and not result.stdout and not result.stderr

    with ThreadPoolExecutor(12) as pool:
        list(pool.map(put, range(12)))
    entries = json.loads(cipher.decrypt(path.read_bytes()))
    assert len(entries) == len(seed) + 12, f"{len(entries) - len(seed)}/12 writes retained"
    assert entries == seed | {f"entry{i}": f"fake-{i}" for i in range(12)}
    assert path.stat().st_mode & 0o777 == 0o600
    return "12 concurrent writers, 2048 original entries preserved"


def snapshots(ref, settings, rotate):
    refs = {f"VAR{i}": ref for i in range(96)}
    barrier = Barrier(2, timeout=5)
    rotate(0)

    def writer():
        for i in range(1, 81):
            barrier.wait()
            rotate(i)
            barrier.wait()

    with ThreadPoolExecutor(1) as pool:
        job = pool.submit(writer)
        for i in range(1, 81):
            os.environ.update(settings)
            barrier.wait()
            load(refs)
            barrier.wait()
            values = {os.environ.pop(k) for k in refs}
            assert len(values) == 1 and values <= {f"fake-{i-1}", f"fake-{i}"}
        job.result()
    os.environ.update(settings)
    load(refs)
    assert {os.environ[k] for k in refs} == {"fake-80"}
    return "80 atomic rotations, 96 aliases per load, final version visible"


def vault_snapshots(root):
    path, cipher, settings = vault(root, {})

    def rotate(i):
        staged = root / "staged"
        staged.write_bytes(cipher.encrypt(json.dumps({"token": f"fake-{i}"}).encode()))
        staged.replace(path)

    return snapshots({"vault": "token"}, settings, rotate)


def provider_failures(root):
    mount = root / "mount"
    mount.write_text("fake-mounted")
    refs = {"MOUNT": str(mount), "AWS": {"aws": "fake-id", "region": "fake-region"}}

    failures = 0

    def fail(*args, **kwargs):
        nonlocal failures
        failures += 1
        raise RuntimeError("fake-provider-payload")

    for client in (fail, lambda *a, **kw: SimpleNamespace(get_secret_value=fail)):
        with patch.dict(sys.modules, boto3=SimpleNamespace(client=client)):
            for _ in range(100):
                rejected(refs, "Cannot load secret for AWS")
    assert failures == 200
    return "200 SDK failures, no payload or partial exports"


def malformed_responses(root):
    refs = {"AWS": {"aws": "fake-id", "json_key": "token"}}
    responses = (
        '{"token":"fake-a","token":"fake-b"}',
        '["fake-a"]',
        "fake-json",
        '{"token":42}',
        '{"token":null}',
        '{"token":"fake-\\u0000"}',
    )
    calls = 0

    def fetch(**kwargs):
        nonlocal calls
        calls += 1
        return {"SecretString": raw}

    sdk = SimpleNamespace(client=lambda *a, **kw: SimpleNamespace(get_secret_value=fetch))
    with patch.dict(sys.modules, boto3=sdk):
        for raw in responses:
            for _ in range(40):
                rejected(refs, "Cannot load secret for AWS")
    assert calls == 240
    return "240 malformed SDK responses rejected without disclosure"


def late_conflict(root):
    calls = 0

    def fetch(**kwargs):
        nonlocal calls
        calls += 1
        return {"SecretString": "fake-result"}

    sdk = SimpleNamespace(client=lambda *a, **kw: SimpleNamespace(get_secret_value=fetch))
    refs = {f"VAR{i}": {"aws": f"fake-{i}"} for i in range(512)}
    refs["PIPELARK_RESERVED"] = {"aws": "fake-last"}
    with patch.dict(sys.modules, boto3=sdk):
        rejected(refs, "Invalid or conflicting secret mapping")
    assert calls == 0, f"{calls} unnecessary provider calls"
    return "invalid mapping 513 rejected before any provider reads"


def key_recovery(root):
    path, _, settings = vault(root, {"token": "fake-valid"})
    original = path.read_bytes()
    other = Fernet(Fernet.generate_key())
    refs = {"TOKEN": {"vault": "token"}}
    for i in range(64):
        path.write_bytes(other.encrypt(f'{{"token":"fake-{i}"}}'.encode()))
        os.environ.update(settings)
        rejected(refs, "Cannot load secret for TOKEN")
        path.write_bytes(original)
        os.environ.update(settings)
        load(refs)
        assert os.environ.pop("TOKEN") == "fake-valid"
    return "64 foreign-key vaults rejected, 64 recoveries"


def mount_snapshots(root):
    def rotate(i):
        target = root / str(i)
        target.write_text(f"fake-{i}\n")
        link = root / "next"
        link.symlink_to(target)
        link.replace(root / "current")

    return snapshots(str(root / "current"), {}, rotate)


def interrupted_put(root):
    path, _, settings = vault(root, {"token": "fake-existing"})
    original = path.read_bytes()
    files = set(root.iterdir())
    with (
        patch.object(sys, "argv", ["secret_files.py", "put", "token"]),
        patch.object(os, "replace", side_effect=OSError("fake-write-error")) as replace,
    ):
        for _ in range(64):
            os.environ.update(settings)
            stream = SimpleNamespace(isatty=lambda: False, buffer=BytesIO(b"fake-next"))
            with patch.object(sys, "stdin", stream):
                try:
                    secret_files._put_secret()
                except SystemExit as error:
                    assert "Cannot update vault" in str(error) and "fake-" not in str(error)
                else:
                    raise AssertionError("unexpected write success")
            assert path.read_bytes() == original and set(root.iterdir()) == files
        assert replace.call_count == 64
    return "64 failed replacements, original intact, no temporary files"


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Run without Python optimization to enable checks")
    scenarios = (
        concurrent_put, vault_snapshots, provider_failures, malformed_responses,
        late_conflict, key_recovery, mount_snapshots, interrupted_put,
    )
    failures = 0
    for number, scenario in enumerate(scenarios, 42):
        start = perf_counter()
        with (
            TemporaryDirectory() as tmp,
            patch.dict(os.environ, clear=True),
            patch.dict(sys.modules, boto3=None),
        ):
            try:
                result = "PASS " + scenario(Path(tmp))
            except AssertionError as error:
                failures += 1
                result = f"FAIL {error}"
        print(f"{number} {scenario.__name__} {perf_counter() - start:.3f}s {result}")
    sys.exit(bool(failures))
