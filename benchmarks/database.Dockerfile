ARG BASE=pipelark:studio
FROM ${BASE}
USER root
RUN python -m pip install --no-cache-dir 'psycopg[binary]==3.3.3' 'PyMySQL[rsa]==1.1.2'
USER 1000:1000
