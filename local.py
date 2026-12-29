"""Start a persistent local editor with a separate home and metadata store."""

import json
import os
from pathlib import Path
import secrets
import sys


def main(binary):
    os.umask(0o077)
    base = Path.home() / ".local" / "share" / "pipelark"
    home, project, data = base / "home", base / "workspace", base / "data"
    for path in (base, home, data):
        if path.is_symlink():
            raise SystemExit(f"Refusing a symbolic link at {path}")
        path.mkdir(parents=True, exist_ok=True)
    if base.stat().st_mode & 0o077:
        raise SystemExit(f"Only the current user should have access to {base}")
    if not project.exists():
        project.mkdir()
        for folder in ("pipelines", "data_loaders", "transformers", "data_exporters", "custom"):
            (project / folder).mkdir()
        (project / "metadata.yaml").write_text(
            "project_type: standalone\nhelp_improve_mage: false\n"
            f"project_uuid: '{secrets.token_hex(16)}'\n",
            encoding="utf-8",
        )
    if project.is_symlink() or not (project / "metadata.yaml").is_file():
        raise SystemExit(f"Expected a local project at {project}")

    password = base / "initial-password"
    if not password.exists():
        with password.open("x", encoding="utf-8") as stream:
            stream.write(secrets.token_urlsafe(24) + "\n")
    if password.is_symlink() or password.stat().st_mode & 0o077:
        raise SystemExit("The initial password must be a private file")
    print(f"Local project: {project}\nSign in as admin@admin.com. Initial password file: {password}", flush=True)
    env = {
        "HOME": str(home),
        "PIPELARK_RUNTIME": "mage",
        "PATH": os.pathsep.join([str(Path(sys.executable).parent), os.defpath]),
        "LANG": "en_US.UTF-8",
        "MAGE_DATA_DIR": str(data),
        "PIPELARK_PYTHON": sys.executable,
        "PIPELARK_SECRET_FILES": json.dumps({"DEFAULT_OWNER_PASSWORD": str(password)}),
    }
    os.chdir(base)
    os.execve(binary, [binary, "serve", str(project)], env)


if __name__ == "__main__":
    main(sys.argv[1])
