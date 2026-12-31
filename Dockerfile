# syntax=docker/dockerfile:1
FROM rust:1-slim-bookworm AS rust-build
WORKDIR /build
COPY Cargo.toml Cargo.lock alerts.py secret_files.py server.py worker.py native.py quality.py block_cache.py sql_blocks.py workspace.py ./
COPY src/ src/
COPY scripts/reconcile.py scripts/parity.py scripts/autoscale.py scripts/migration_gate.py scripts/recovery.py scripts/timeline.py scripts/
ARG TARGETARCH
# Rebuild the embedded sources even when a checkout predates the cached target.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=pipelark-target-${TARGETARCH},target=/build/target,sharing=locked \
    touch src/main.rs \
    && cargo build --locked --release --bin pipelark \
    && install -m 755 target/release/pipelark /usr/local/bin/pipelark

FROM python:3.11-slim-bookworm AS native
ENV PIPELARK_RUNTIME=native PYTHONDONTWRITEBYTECODE=1 PIPELARK_STATE_DIR=/tmp/pipelark-state
COPY --from=rust-build /usr/local/bin/pipelark /usr/local/bin/
COPY LICENSE NOTICE /usr/local/share/doc/pipelark/
WORKDIR /tmp
USER 1000:1000
ENTRYPOINT ["pipelark"]
CMD ["--help"]

FROM python:3.11-slim-bookworm AS python-build
COPY --from=ghcr.io/astral-sh/uv:0.13.8 /uv /usr/local/bin/
RUN --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    apt-get update && apt-get install -y --no-install-recommends build-essential
COPY requirements.txt /build/requirements.txt
RUN --mount=type=cache,target=/root/.cache/uv \
    uv venv --python /usr/local/bin/python /opt/venv \
    && uv pip install --python /opt/venv/bin/python --link-mode=copy \
        --compile-bytecode -r /build/requirements.txt

FROM python:3.11-slim-bookworm AS compatibility
ENV PIPELARK_RUNTIME=mage
RUN --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git openssh-client libgomp1 postgresql-client \
    && groupadd --gid 1000 pipelark \
    && useradd --uid 1000 --gid pipelark --create-home pipelark \
    && install -d -o pipelark -g pipelark /workspace /home/pipelark/.mage_data
ENV PATH="/opt/venv/bin:${PATH}" \
    PYTHONDONTWRITEBYTECODE=1 \
    MAGE_DATA_DIR=/home/pipelark/.mage_data \
    PIPELARK_BIND=0.0.0.0:7788
COPY --from=python-build /opt/venv /opt/venv
COPY LICENSE NOTICE /usr/local/share/doc/pipelark/
COPY --from=rust-build /usr/local/bin/pipelark /usr/local/bin/
USER pipelark
WORKDIR /workspace
EXPOSE 7788
STOPSIGNAL SIGINT
ENTRYPOINT ["pipelark"]
CMD ["serve", "/workspace/project"]

FROM native AS executor
USER root
RUN apt-get update && apt-get install -y --no-install-recommends git openssh-server \
    && rm -f /etc/ssh/ssh_host_* \
    && groupadd --gid 1000 pipelark && useradd -p '*' --uid 1000 --gid pipelark --create-home pipelark \
    && install -d -m 0755 /run/sshd /run/worker
COPY deploy/worker-entry.py /usr/local/lib/
COPY deploy/worker-sshd.conf /etc/ssh/
EXPOSE 2222
ENTRYPOINT ["/usr/sbin/sshd", "-D", "-e", "-f", "/etc/ssh/worker-sshd.conf"]
CMD []

FROM native AS studio
USER root
RUN --mount=type=cache,target=/var/lib/apt/lists,sharing=locked \
    apt-get update && apt-get install -y --no-install-recommends ca-certificates git openssh-client postgresql-client \
    && groupadd --gid 1000 pipelark && useradd --uid 1000 --gid pipelark --create-home pipelark \
    && install -d -o pipelark -g pipelark /workspace /home/pipelark/.mage_data
ENV PIPELARK_BIND=0.0.0.0:7788 PIPELARK_STATE_DIR=/home/pipelark/.mage_data/pipelark-state
USER pipelark
WORKDIR /workspace
EXPOSE 7788
CMD ["serve", "/workspace/project"]
