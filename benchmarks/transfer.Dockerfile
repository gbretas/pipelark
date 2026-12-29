ARG BASE=pipelark:compare
FROM ${BASE}
USER root
RUN --mount=from=ghcr.io/astral-sh/uv:0.13.8,source=/uv,target=/usr/local/bin/uv \
    uv pip install --python /opt/venv/bin/python 'psycopg[binary]==3.3.3' 'PyMySQL[rsa]==1.1.2'
COPY cli.py /tmp/cli.py
USER 1000:1000
