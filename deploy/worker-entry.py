"""Forced command for the dedicated, single-project SSH worker image."""
import os
import re
from pathlib import Path

match = re.fullmatch(
    r"pipelark worker /workspace/project ([\w][\w-]*) (pipelark_[0-9]+_[0-9]+)(?: ([a-f0-9]{40}|[a-f0-9]{64}))?",
    os.environ.pop("SSH_ORIGINAL_COMMAND", ""),
)
if not match:
    raise SystemExit("Expected a Pipelark worker request")
# OpenSSH does not forward the controller environment. Read only worker-owned settings.
for filename, variable in [('connections.json', 'PIPELARK_CONNECTIONS'),
                           ('s3-artifacts.json', 'PIPELARK_S3_ARTIFACTS'),
                           ('r2-artifacts.json', 'PIPELARK_R2_ARTIFACTS'),
                           ('quality.json', 'PIPELARK_QUALITY'),
                           ('block-cache.json', 'PIPELARK_BLOCK_CACHE'),
                           ('checkpoints.json', 'PIPELARK_CHECKPOINTS'),
                           ('output-memory-bytes.json', 'PIPELARK_OUTPUT_MEMORY_BYTES'),
                           ('sql-pool-size', 'PIPELARK_SQL_POOL_SIZE'),
                           ('sql-proxies.json', 'PIPELARK_SQL_PROXIES'),
                           ('secret-files.json', 'PIPELARK_SECRET_FILES')]:
    config = Path('/run/worker') / filename
    if config.exists():
        os.environ[variable] = config.read_text(encoding='utf-8').strip()
os.execv("/usr/local/bin/pipelark", ["pipelark", "worker", "/workspace/project", *filter(None, match.groups())])
