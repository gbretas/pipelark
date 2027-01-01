"""Deliver one Studio alert. Only exit codes leave this process."""

from base64 import b64encode
from concurrent.futures import ThreadPoolExecutor
from contextlib import suppress
from datetime import datetime, timezone
from email.headerregistry import Address
from email.message import EmailMessage
from email.utils import formatdate, make_msgid
from http.client import HTTPSConnection
import json
import os
from pathlib import Path
import re
import smtplib
import ssl
import sys
from urllib.parse import urlencode


TIMEOUT = 5
# States without a confirmed run: label and next step.
NOT_STARTED = {
    "preflight": (
        "scheduled run waiting",
        "Preflight check failed before start. Review the schedule queue in Pipe Studio.",
    ),
    "rejected": (
        "scheduled run rejected",
        "Nothing started and this minute will not retry. Later minutes may be skipped too."
        " Fix the last rejection in the schedule queue, then preview a backfill in Pipe Studio.",
    ),
    "expired": (
        "schedule needs review",
        "Starts were dropped or the scheduler could not check the full interval."
        " Fix the cause, then preview a backfill in Pipe Studio.",
    ),
    "backfill_stopped": (
        "backfill stopped",
        "The next run was not confirmed. Check the reason under Backfill in Pipe Studio"
        " before starting the remaining minutes.",
    ),
    "held": (
        "schedule on hold",
        "Review required. The last scheduled run did not finish cleanly and may have written data."
        " Stop leftover workers, compare History with the destination,"
        " then confirm the review in Pipe Studio.",
    ),
}


def secret(name):
    path = Path(os.environ[name])
    if not path.is_absolute() or not path.is_file():
        raise ValueError
    value = path.read_bytes().removesuffix(b"\n").removesuffix(b"\r").decode("ascii")
    if not value or not value.isprintable():
        raise ValueError
    return value


def send_email(config, subject, body, alert_id):
    if config.keys() != {"host", "port", "tls", "user", "from", "to"}:
        raise ValueError
    host, port, tls, user = (config[key] for key in ("host", "port", "tls", "user"))
    if not re.fullmatch(r"[a-zA-Z0-9._:-]+", host):
        raise ValueError
    if type(port) is not int or not 1 <= port <= 65535:
        raise ValueError
    if tls not in ("starttls", "tls") or not user or not user.isascii() or not user.isprintable():
        raise ValueError
    message = EmailMessage()
    for key in ("from", "to"):
        value = config[key]
        if len(value) > 254 or not value.isascii() or not value.isprintable():
            raise ValueError
        address = Address(addr_spec=value)
        if not address.domain or not address.username or address.addr_spec != value:
            raise ValueError
        message[key.title()] = address
    message["Date"] = formatdate(usegmt=True)
    # Some mail hosts refuse messages without an ID, and not every relay adds one.
    domain = message["From"].addresses[0].domain
    message["Message-ID"] = f"<{alert_id}@{domain}>" if alert_id else make_msgid(domain=domain)
    message["Subject"] = subject
    message.set_content(body)

    password = secret("PIPELARK_SMTP_PASSWORD_FILE")
    ca = os.environ.get("PIPELARK_SMTP_CA_FILE")
    if ca is not None and (not Path(ca).is_absolute() or not Path(ca).is_file()):
        raise ValueError
    context = ssl.create_default_context(cafile=ca)
    if tls == "tls":
        client = smtplib.SMTP_SSL(host, port, timeout=TIMEOUT, context=context)
    else:
        client = smtplib.SMTP(host, port, timeout=TIMEOUT)
    try:
        if tls == "starttls":
            client.starttls(context=context)
            client.ehlo()
        client.login(user, password)
        client.send_message(message, from_addr=config["from"], to_addrs=[config["to"]])
        # The relay accepted DATA. A failed QUIT must not trigger a duplicate.
        with suppress(OSError):
            client.quit()
    finally:
        client.close()


def send_sms(config, _subject, body, _alert_id):
    if config.keys() != {"account_sid", "from", "to"}:
        raise ValueError
    sid = config["account_sid"]
    if not re.fullmatch(r"AC[0-9a-fA-F]{32}", sid):
        raise ValueError
    for key in ("from", "to"):
        if not re.fullmatch(r"\+[1-9][0-9]{7,14}", config[key]):
            raise ValueError

    token = secret("PIPELARK_TWILIO_TOKEN_FILE")
    auth = b64encode(f"{sid}:{token}".encode("ascii")).decode("ascii")
    headers = {
        "Authorization": f"Basic {auth}",
        "Content-Type": "application/x-www-form-urlencoded",
    }
    data = urlencode({"From": config["from"], "To": config["to"], "Body": body})
    client = HTTPSConnection("api.twilio.com", timeout=TIMEOUT, context=ssl.create_default_context())
    try:
        client.request("POST", f"/2010-04-01/Accounts/{sid}/Messages.json", data, headers)
        with client.getresponse() as response:
            if not 200 <= response.status < 300:
                raise ValueError
    finally:
        client.close()


def deliver(event):
    state, seconds = event["state"], event["stall_seconds"]
    if state not in ("failed", "stalled", "unknown", "cancelled", *NOT_STARTED):
        raise ValueError
    if type(seconds) is not int or not 1 <= seconds <= 604800:
        raise ValueError
    pipeline, partition, block = event["pipeline"], event["partition"], event.get("block")
    if not re.fullmatch(r"[\w-]+", pipeline) or not re.fullmatch(r"[\w-]+", partition):
        raise ValueError
    alert_id = event.get("id")
    if alert_id is not None and not re.fullmatch(r"[\w-]+", alert_id, re.ASCII):
        raise ValueError
    label, next_step = NOT_STARTED.get(state, (state, None))
    subject = f"Pipelark {label} - {pipeline}"
    body = subject
    if state == "stalled":
        body += f" (no progress for {seconds}s)"
    if next_step:
        body += f" - {next_step}"
    else:
        body += f" - run {partition}"
    if event.get('quality_failed') is True:
        body += ' - QUALITY_FAILED'
    if block is not None:
        if not block or not block.isprintable():
            raise ValueError
        body += f" - block {block[:255]}"
    # Alerts queued by older builds have no time.
    if (recorded_at := event.get("recorded_at")) is not None:
        body += f" - {datetime.fromtimestamp(recorded_at, timezone.utc):%Y-%m-%d %H:%M} UTC"

    config = event["config"]
    if config.keys() - {"smtp", "sms", "stall_seconds"}:
        raise ValueError
    failures = 0
    with ThreadPoolExecutor(max_workers=2) as pool:
        jobs = {}
        for name, send, code in (("smtp", send_email, 1), ("sms", send_sms, 2)):
            if config.get(name) is not None:
                jobs[pool.submit(send, config[name], subject, body, alert_id)] = code
        for job, code in jobs.items():
            if job.exception() is not None:
                failures |= code
    return failures if jobs else 4


if __name__ == "__main__":
    try:
        sys.exit(deliver(json.load(sys.stdin.buffer)))
    except Exception:
        sys.exit(4)
