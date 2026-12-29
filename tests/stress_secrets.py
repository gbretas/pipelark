"""Run offline secret stress rounds 6–10 with Python 3.11 and cryptography."""

import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import perf_counter
from types import SimpleNamespace
from unittest.mock import patch

from cryptography.fernet import Fernet

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import secret_files


def load(refs):
    os.environ["PIPELARK_SECRET_FILES"] = refs if isinstance(refs, str) else json.dumps(refs)
    secret_files.load_secret_files()


def reject(refs, reason):
    try:
        load(refs)
    except SystemExit as error:
        assert reason in str(error) and "fake-" not in str(error)
        return
    raise AssertionError("invalid input accepted")


def mounts(root):
    refs = {f"F{i}": str(root / str(i % 16)) for i in range(512)}
    for version in range(2):
        for i in range(16):
            (root / str(i)).write_bytes(f"fake-{version}-{i}-π\r\n".encode())
        with patch.object(Path, "read_bytes", autospec=True, side_effect=Path.read_bytes) as reads:
            load(refs)
            assert reads.call_count == 16
        for i in range(512):
            assert os.environ.pop(f"F{i}") == f"fake-{version}-{i % 16}-π"
    return "512 mappings, 16 reads per load, rotation visible"


def invalid_inputs(root):
    good = root / "good"
    good.write_bytes(b"fake-valid")
    bad = root / "bad"
    refs = {f"OK{i}": str(good) for i in range(128)}
    for data in (b"", b"\r\n", b"fake-\0", b"fake-\xff"):
        bad.write_bytes(data)
        reject({**refs, "BAD": str(bad)}, "Cannot load secret for BAD")
        assert not refs.keys() & os.environ.keys()
    path = json.dumps(str(good))
    reject('{"DUP":' + path + ',"DUP":' + path + '}', "duplicate key")
    reject('{"DUP":{"aws":"fake-a","aws":"fake-b"}}', "duplicate key")
    assert "DUP" not in os.environ
    return "4 invalid files after 128 valid mappings, 2 duplicate keys rejected"


def vault(root):
    key, path = root / "key", root / "vault"
    key.write_bytes(Fernet.generate_key())
    cipher = Fernet(key.read_bytes())
    entries = {str(i): f"fake-{i}" for i in range(256)}
    path.write_bytes(cipher.encrypt(json.dumps(entries).encode()))
    settings = {"PIPELARK_VAULT_KEY_FILE": str(key), "PIPELARK_VAULT_FILE": str(path)}
    refs = {f"V{i}": {"vault": str(i)} for i in range(256)}
    for mode in (0o700, 0o640):
        key.chmod(mode)
        os.environ.update(settings)
        reject(refs, "private file")
    key.chmod(0o600)
    result = subprocess.run(
        [sys.executable, "-B", secret_files.__file__, "put", "7"],
        env=settings, input=b"fake-rotated\r\n", capture_output=True, timeout=10,
    )
    assert result.returncode == 0 and not result.stdout and not result.stderr
    assert path.stat().st_mode & 0o777 == 0o600
    key.chmod(0o400)
    os.environ.update(settings)
    load(refs)
    entries["7"] = "fake-rotated"
    for name, value in entries.items():
        assert os.environ.pop("V" + name) == value
    path.write_bytes(path.read_bytes()[:64])
    os.environ.update(settings)
    reject(refs, "Cannot load secret for V0")
    return "256 entries, rotation preserved all others, invalid modes and truncated vault rejected"


def aws(root):
    clients = []
    requests = []

    def client(service, region_name):
        assert service == "secretsmanager"
        clients.append(region_name)

        def get_secret_value(SecretId):
            requests.append((region_name, SecretId))
            fields = {str(i): f"fake-{region_name}-{SecretId}-{i}" for i in range(16)}
            return {"SecretString": json.dumps(fields)}

        return SimpleNamespace(get_secret_value=get_secret_value)

    refs = {
        f"A{r}_{s}_{f}": {"region": str(r), "aws": str(s), "json_key": str(f)}
        for r in range(4) for s in range(12) for f in range(16)
    }
    refs["RAW"] = {"region": "0", "aws": "0"}
    with patch.dict(sys.modules, boto3=SimpleNamespace(client=client)):
        with patch.object(json, "loads", wraps=json.loads) as parses:
            load(refs)
            assert parses.call_count == 1 + 48
    assert len(clients) == len(set(clients)) == 4
    assert len(requests) == len(set(requests)) == 48
    assert json.loads(os.environ.pop("RAW"))["0"] == "fake-0-0-0"
    for name in refs.keys() - {"RAW"}:
        assert os.environ[name] == "fake-" + name[1:].replace("_", "-")
    return "768 fields and raw string, 4 fake clients, 48 requests, 48 JSON parses"


def rollback(root):
    path = root / "mount"
    path.write_bytes(b"fake-value")
    refs = {f"M{i}": str(path) for i in range(64)}
    putenv = os.putenv

    def fail_last(key, value):
        if key == b"M63":
            raise OSError("fake-error")
        putenv(key, value)

    os.environ["KEEP"] = "fake-original"
    with patch.object(os, "putenv", fail_last):
        reject(refs, "Cannot set secret environment variables")
    assert dict(os.environ) == {"KEEP": "fake-original"}
    load(refs)
    assert all(os.environ[name] == "fake-value" for name in refs)
    return "failure on variable 64, zero partial exports, retry succeeded"


def main():
    if not __debug__:
        sys.exit("Run without Python optimization to enable checks")
    for number, scenario in enumerate((mounts, invalid_inputs, vault, aws, rollback), 6):
        start = perf_counter()
        with TemporaryDirectory() as tmp, patch.dict(os.environ, clear=True):
            with patch.dict(sys.modules, boto3=None):
                result = scenario(Path(tmp))
        print(f"{number} {scenario.__name__} {perf_counter() - start:.3f}s PASS {result}")


if __name__ == "__main__":
    main()
