"""Exercise the embedded alert sender with synthetic inputs and offline transports."""

from base64 import b64decode
from contextlib import redirect_stderr, redirect_stdout
from io import BytesIO, StringIO, TextIOWrapper
import json
import os
from pathlib import Path
import smtplib
import ssl
import sys
from tempfile import TemporaryDirectory
from unittest.mock import patch
from urllib.parse import parse_qs


SOURCE = compile((Path(__file__).resolve().parents[1] / "alerts.py").read_text(), "<alerts>", "exec")
SMTP = {
    "host": "smtp.example.org", "port": 587, "tls": "starttls",
    "from": "bot@example.org", "to": "ops@example.org", "user": "bot",
}
SMS = {"account_sid": "AC" + "1" * 32, "from": "+12025550100", "to": "+12025550101"}


def send(config, state="failed", partition="pipelark_1", block="load_orders"):
    event = {
        "config": config, "state": state, "pipeline": "sales", "partition": partition,
        "block": block, "stall_seconds": 300, "logs": "fake-private-output",
    }
    output = StringIO()
    with TextIOWrapper(BytesIO(json.dumps(event).encode())) as stdin:
        with patch.object(sys, "stdin", stdin), redirect_stdout(output), redirect_stderr(output):
            try:
                exec(SOURCE, {"__name__": "__main__"})
            except SystemExit as result:
                assert not output.getvalue()
                return result.code
    raise AssertionError("missing delivery status")


def verify_tls(options):
    assert 0 < options["timeout"] <= 5
    context = options["context"]
    assert context.check_hostname and context.verify_mode == ssl.CERT_REQUIRED


def deliveries(smtp, secure, https):
    sms = https.return_value
    sms.getresponse.return_value.__enter__.return_value.status = 201
    for i in range(24):
        mail = (secure if i % 2 else smtp).return_value
        mail.reset_mock()
        mode = SMTP | {"tls": "tls", "port": 465} if i % 2 else SMTP
        state = ("stalled", "failed", "unknown", "cancelled")[i % 4]
        block = None if state == "unknown" else "load_orders"
        partition = f"pipelark_{i}"
        assert send({"smtp": mode, "sms": SMS}, state, partition, block) == 0

        if i % 2:
            verify_tls(secure.call_args.kwargs)
            mail.starttls.assert_not_called()
        else:
            verify_tls(mail.starttls.call_args.kwargs | smtp.call_args.kwargs)
            assert mail.method_calls[0][0] == "starttls"
        mail.login.assert_called_once_with("bot", "fake-password")
        message = mail.send_message.call_args.args[0]
        assert mail.send_message.call_args.kwargs["to_addrs"] == [SMTP["to"]]
        assert https.call_args.args == ("api.twilio.com",)
        verify_tls(https.call_args.kwargs)
        method, path, data, headers = sms.request.call_args.args
        assert method == "POST" and path == f"/2010-04-01/Accounts/{SMS['account_sid']}/Messages.json"
        auth = headers["Authorization"].removeprefix("Basic ")
        assert b64decode(auth).decode() == SMS["account_sid"] + ":fake-token"
        body = message.get_content().strip()
        assert parse_qs(data) == {"From": [SMS["from"]], "To": [SMS["to"]], "Body": [body]}
        assert state in body and "sales" in body and partition in body
        assert ("300s" in body) == (state == "stalled")
        assert ("load_orders" in body) == bool(block)
        assert "fake-" not in str(message)
    assert sms.request.call_count == 24 and smtp.call_count == secure.call_count == 12


def failures(smtp, https):
    mail, sms = smtp.return_value, https.return_value
    response = sms.getresponse.return_value.__enter__.return_value
    config = {"smtp": SMTP, "sms": SMS}
    mail.starttls.side_effect = TimeoutError("fake-private-error")
    mail.reset_mock()
    sms.reset_mock()
    assert send(config) == 1
    mail.login.assert_not_called()
    sms.request.assert_called_once()
    mail.starttls.side_effect = None
    response.status = 302
    assert send(config) == 2
    mail.send_message.assert_called_once()
    assert sms.request.call_count == 2
    # Both SMTP.quit() and the context manager issue QUIT.
    mail.quit.side_effect = mail.__exit__.side_effect = smtplib.SMTPResponseException(
        500, b"QUIT failed"
    )
    assert send(config) == 2
    response.status = 201
    assert send(config) == 0
    mail.quit.side_effect = mail.__exit__.side_effect = None
    mail.send_message.side_effect = smtplib.SMTPDataError(550, b"DATA rejected")
    assert send(config) == 1
    mail.send_message.side_effect = None
    smtp.reset_mock()
    https.reset_mock()
    assert send({"smtp": SMTP | {"tls": "off"}}) == 1
    assert send({"sms": SMS | {"to": "invalid"}}) == 2
    assert send(config, state="completed") == 4
    with patch.dict(os.environ, clear=True):
        assert send(config) == 3
    smtp.assert_not_called()
    https.assert_not_called()


if __name__ == "__main__":
    if not __debug__:
        sys.exit("Run without Python optimization to enable checks")
    with (
        TemporaryDirectory() as tmp,
        patch.dict(os.environ, clear=True),
        patch("socket.getaddrinfo", side_effect=AssertionError),
        patch("socket.socket.connect", side_effect=AssertionError),
        patch("smtplib.SMTP") as smtp,
        patch("smtplib.SMTP_SSL") as secure,
        patch("http.client.HTTPSConnection") as https,
    ):
        for name, value in (("SMTP_PASSWORD", "fake-password"), ("TWILIO_TOKEN", "fake-token")):
            path = Path(tmp) / name
            path.write_text(value + "\r\n")
            os.environ[f"PIPELARK_{name}_FILE"] = str(path)
        deliveries(smtp, secure, https)
        failures(smtp, https)
        bad = Path(tmp) / 'invalid.pem'
        bad.write_text('invalid')
        with patch.dict(os.environ, PIPELARK_SMTP_CA_FILE=str(bad)):
            https.return_value.getresponse.return_value.__enter__.return_value.status = 201
            assert send({"smtp": SMTP, "sms": SMS}) == 1
            smtp.assert_not_called()
            verify_tls(https.call_args.kwargs)
    print("PASS 24 dual-channel alerts, TLS, timeout isolation, redirects and invalid inputs")
