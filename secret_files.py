"""Resolve operator-selected file mounts before Mage loads its settings."""


def load_secret_files():
    import json
    import os
    from pathlib import Path

    is_server = "PIPELARK_INTERNAL_TOKEN" in os.environ
    raw = os.environ.pop("PIPELARK_SECRET_FILES", None)
    if raw is None:
        return
    try:
        refs = json.loads(raw)
    except ValueError:
        raise SystemExit("Invalid PIPELARK_SECRET_FILES JSON") from None
    if not isinstance(refs, dict):
        raise SystemExit("Expected an object mapping environment names to files")
    for key, location in refs.items():
        if key == "DEFAULT_OWNER_PASSWORD" and not is_server:
            continue
        if (
            not key.isascii()
            or not key.isidentifier()
            or key.startswith("PIPELARK_")
            or key in os.environ
            or not isinstance(location, str)
            or not Path(location).is_absolute()
        ):
            raise SystemExit("Invalid or conflicting secret file mapping")
        try:
            path = Path(location)
            if not path.is_file():
                raise ValueError
            value = path.read_bytes().decode("utf-8").removesuffix("\n").removesuffix("\r")
            if not value or "\0" in value:
                raise ValueError
            os.environ[key] = value
        except (OSError, ValueError):
            raise SystemExit(f"Cannot load secret file for {key}") from None


load_secret_files()
