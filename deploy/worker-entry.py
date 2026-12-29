"""Forced command for the dedicated, single-project SSH worker image."""
import os
import re

match = re.fullmatch(
    r"pipelark worker /workspace/project ([\w][\w-]*) (pipelark_[0-9]+_[0-9]+)(?: ([a-f0-9]{40}|[a-f0-9]{64}))?",
    os.environ.pop("SSH_ORIGINAL_COMMAND", ""),
)
if not match:
    raise SystemExit("Expected a Pipelark worker request")
os.execv("/usr/local/bin/pipelark", ["pipelark", "worker", "/workspace/project", *filter(None, match.groups())])
