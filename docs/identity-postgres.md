# PostgreSQL for native sign-in

Use PostgreSQL when Pipe Studio needs to keep identity data off the local
filesystem. This setting covers passwords, email sign-in codes, rate limits,
browser sessions, personal keys and OAuth grants. Run history has its own
[storage settings](agent-storage.md). Workspace files, scheduling and
execution state are separate.

## Configure Studio

1. Create a dedicated database and application login for one Studio deployment.
   Give the login permission to connect and create schemas in that database.
   Studio creates the `pipelark_identity` schema, tables and indexes at startup.
   Use a non-superuser and keep other applications out of this database.
2. Put the connection settings in a private JSON file outside the workspace.
   Use an absolute path and mode `0600` on Unix. Replace the placeholders
   below in the private file. Keep it off workers and out of source control.

   ```json
   {
     "host": "db.example.org",
     "port": 5432,
     "database": "pipelark_identity",
     "user": "pipelark_identity",
     "password": "<database password>",
     "ca_file": "/etc/pipelark/postgres-ca.pem"
   }
   ```

   Use a TCP host that matches the server certificate. TLS and certificate
   verification are mandatory. Omit `port` to use 5432. Omit `ca_file` to
   use the bundled public roots. When provided, this absolute path must
   point to a PEM bundle outside the workspace. Only those roots are trusted.
3. Follow the [native sign-in guide](authentication.md). Replace its SQLite
   directory setting with the path to this file on Studio.

   ```sh
   unset PIPELARK_AUTH_DIR
   export PIPELARK_AUTH_POSTGRES_FILE=/etc/pipelark/identity.json
   ```

   Keep the email allowlist, HTTPS origins, SMTP settings and access policy
   consistent across controllers that share this database. Synchronize their
   clocks. Restart Studio after changing credentials or trust roots.

Setting both storage variables stops startup. Invalid configuration or a
failed database connection at startup also stops Studio. If PostgreSQL
becomes unavailable later, authentication fails closed. Studio never
switches to a local identity database automatically.

Studio opens a new connection for each identity operation, so it recovers
without a restart once PostgreSQL is back. For each server address, it allows
5 seconds to open the TCP connection and 10 seconds for everything after it:
TLS, login, queries and commit. A server or proxy that accepts connections but
stops answering therefore fails the request and does not hold it open. DNS
lookup time is not included. Set proxy queue timeouts below 10 seconds.

If the deadline passes during a commit, the change may still have been saved.
After a failed sign-in, request a new code. Reconnect an OAuth client if its refresh
is rejected. Check the key list before you create a personal key again.

## Switch storage or restore a backup

With only `PIPELARK_AUTH_DIR` set, Studio continues to use the existing
`auth.sqlite3` file in the private directory. Changing backends does not copy
any records. Stop Studio before switching, back up the original store and
keep it private. For a fresh database, sign in by email, set new passwords,
replace personal keys and reconnect OAuth clients.

Back up the entire identity schema together. Passwords use Argon2 hashes.
Studio stores hashes of sign-in codes, session secrets, personal keys and
OAuth credentials. The database also contains email addresses and grant
metadata. Treat backups as sensitive. Restoring an older store can bring
back revoked access or an earlier password. Review the allowlist and
invalidate stale access before reopening Studio.
