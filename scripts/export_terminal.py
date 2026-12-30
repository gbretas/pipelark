"""Drain a bounded batch of PostgreSQL run events into ClickHouse."""
import argparse
import hashlib
import http.client
import json
import os
from pathlib import Path
import sys
from urllib.parse import urlencode, urlsplit

import psycopg


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(',', ':'), allow_nan=False)


def request(query, body='', **params):
    url = urlsplit(os.environ['PIPELARK_CLICKHOUSE_URL'])
    if not url.hostname or url.username is not None or url.path not in ('', '/') or url.query or url.fragment:
        raise ValueError('Invalid ClickHouse endpoint')
    if url.scheme == 'https':
        client = http.client.HTTPSConnection
    elif url.scheme == 'http' and url.hostname in ('127.0.0.1', '::1'):
        client = http.client.HTTPConnection
    else:
        raise ValueError('Use HTTPS or loopback HTTP')
    headers = {
        'X-ClickHouse-User': os.environ['PIPELARK_CLICKHOUSE_USER'],
        'X-ClickHouse-Key': Path(os.environ['PIPELARK_CLICKHOUSE_PASSWORD_FILE']).read_text().rstrip('\r\n'),
    }
    conn = client(url.hostname, url.port, timeout=10)
    try:
        path = '/?' + urlencode(dict(query=query, wait_end_of_query=1, **params))
        conn.request('POST', path, body.encode(), headers)
        response = conn.getresponse()
        if response.status != 200:
            raise RuntimeError('ClickHouse request failed')
        return response.read()
    finally:
        conn.close()


def deliver(project, event):
    identity = [project, event['pipeline'], event['partition']]
    if not all(isinstance(v, str) and v for v in identity):
        raise ValueError('Incomplete run identity')
    event_id = hashlib.sha256(encode(identity).encode()).hexdigest()
    payload = encode(dict(project=project, event=event))

    def present():
        result = request(
            'SELECT count(), countIf(SHA256(payload) != unhex({digest:String})) '
            'FROM pipelark_terminal_events WHERE event_id = {id:String} FORMAT TabSeparated',
            param_id=event_id, param_digest=hashlib.sha256(payload.encode()).hexdigest())
        count, conflicts = map(int, result.split())
        if conflicts:
            raise Conflict
        return count > 0

    if not present():
        reply = request('INSERT INTO pipelark_terminal_events FORMAT JSONEachRow',
                        encode(dict(event_id=event_id, payload=payload)) + '\n',
                        insert_deduplication_token=event_id, async_insert=0)
        if reply.strip() or not present():
            raise RuntimeError('Unconfirmed delivery')


class Conflict(Exception):
    pass


def drain(limit):
    with psycopg.connect(service=os.environ['PIPELARK_EXPORT_PG_SERVICE'],
                         connect_timeout=5, autocommit=True) as db:
        if not db.execute("SELECT pg_try_advisory_lock(706970, 101)").fetchone()[0]:
            raise RuntimeError('Exporter already active')
        for i in range(limit):
            row = db.execute('SELECT id, project, event FROM public.pipelark_terminal_outbox '
                             'ORDER BY id LIMIT 1').fetchone()
            if not row:
                return i
            item, project, event = row
            try:
                deliver(project, event)
            except Conflict:
                sys.exit(f'Conflicting ClickHouse payload for queue item {item}. Reconcile before retrying.')
            if db.execute('DELETE FROM public.pipelark_terminal_outbox WHERE id = %s',
                          (item,)).rowcount != 1:
                raise RuntimeError('Queue changed')
        return limit


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--limit', type=int, default=100)
    args = parser.parse_args()
    if not 1 <= args.limit <= 10000:
        parser.error('Choose a limit between 1 and 10000')
    try:
        print(f'Confirmed {drain(args.limit)} terminal events')
    except Exception as exc:
        sys.exit(f'Export stopped ({type(exc).__name__}). Check queue, service access and destination before retrying.')
