# Run alerts in Pipe Studio

Send workspace alerts to one email address, one phone number or both.
Each message identifies the pipeline, run partition and last known block
when available. Keep sensitive data out of these identifiers. Alerts omit
run variables, block output, exception text and logs.

| State | What to check |
| --- | --- |
| `failed` | Open History for the partition and check which writes completed before retrying. |
| `stalled` | No block progress was reported for the configured interval. A long block can still be healthy. Check the worker before stopping it. |
| `unknown` | Studio shows this in the dashboard when a controller disconnects. Check the worker and destination before retrying. |

The controller sends one stall warning per block and a separate alert if
the run fails. A disconnected controller cannot send its own warning.
An alert does not cancel or retry a run. These destinations apply across
the workspace, independently of [team notifications](teams.md#route-run-notifications).
Choose recipients authorized to see identifiers from every pipeline.

## Configure delivery

1. Save the JSON below in a private directory outside the workspace and
   Git repositories. Use a regular file with mode `0600`. Replace the
   sample values and omit any unused channel.

```json
{
  "stall_seconds": 900,
  "smtp": {
    "host": "smtp.example.org",
    "port": 587,
    "tls": "starttls",
    "user": "alerts@example.org",
    "from": "alerts@example.org",
    "to": "ops@example.org"
  },
  "sms": {
    "account_sid": "AC00000000000000000000000000000000",
    "from": "+12025550100",
    "to": "+12025550101"
  }
}
```

2. Mount a separate private file for each enabled channel. Store the SMTP
   password and Twilio Auth Token as single lines of printable ASCII. A final
   newline is optional. Keep the values out of JSON, command arguments,
   project files and run variables.
3. Set absolute paths on the Studio service before starting it. For example,
   with both channels enabled, run the following as the service account.

```sh
export PIPELARK_ALERTS_FILE=/var/lib/pipelark/private/alerts.json
export PIPELARK_SMTP_PASSWORD_FILE=/run/secrets/smtp-password
export PIPELARK_TWILIO_TOKEN_FILE=/run/secrets/twilio-token
pipelark serve /absolute/path/to/project
```

Use an integer from 1 to 604800 for `stall_seconds`. With
`PIPELARK_ALERTS_FILE` unset, the progress warning uses 900 seconds and
direct delivery is off. To change only the threshold, set `stall_seconds`
and omit both channels.

SMTP requires authentication and one plain email address per field.
Use `starttls` for a required TLS upgrade or `tls` for TLS on connection
(commonly port 465). The sender checks the server certificate in both modes.
For [Twilio SMS](https://www.twilio.com/docs/messaging/api/message-resource),
use an SMS-capable sender and international numbers with `+` and 8–15 digits.
Messages go to `api.twilio.com` over HTTPS. Provider charges may apply.

## Operate and troubleshoot

In single-operator Studio, you can change the interval and existing
destinations in the UI. The service needs write access to the configuration
directory to replace the JSON file. With [team access](teams.md) enabled,
manage these settings through the operator file. Restrict who can modify
the file or its directory. The SMTP host receives the SMTP credentials.
As with other [secrets](secrets.md), use trusted blocks and separate OS
identities where workloads must be isolated.

Delivery is best effort. Studio starts both channels independently, with
a five-second socket timeout and a twelve-second overall deadline. There
is no retry queue. A provider accepting a request does not guarantee receipt.
The sender reports failures by exit code only. Code 1 means SMTP failed,
2 means SMS failed, 3 means both failed and 4 means invalid input.

For an offline check from the source checkout, run
`python3 -I -B -S tests/stress_alerts.py`. It replaces both transports
with local simulations and uses temporary dummy credentials.
