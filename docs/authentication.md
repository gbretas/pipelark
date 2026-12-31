# Native sign-in for Pipe Studio

## Start with the editor only

Run `pipelark serve PROJECT` behind a trusted HTTPS proxy. Leave
`PIPELARK_ROLE` at its default (`combined`) and omit `PIPELARK_SCHEDULE_FILE`.
Without a policy, everyone on the email allowlist can view and edit the
workspace. Add an [email policy](#restrict-access-by-email) to restrict
individual pipelines, even when execution is disabled.

Set these variables on the Studio process before starting it.

- `PIPELARK_RUNTIME=native`, `PIPELARK_BIND=127.0.0.1:7788`, `PIPELARK_DISABLE_RUNS=1`
- `PIPELARK_AUTH_DIR` points to a persistent absolute directory outside the
  workspace (0700). Back up the SQLite database with the service stopped.
  For [PostgreSQL identity storage](identity-postgres.md), use
  `PIPELARK_AUTH_POSTGRES_FILE` instead of the directory setting.
- `PIPELARK_AUTH_USERS` lists permitted email addresses separated by commas.
- `PIPELARK_SMTP_FILE` points to a private JSON file (0600) outside the workspace.
  Supply string fields `host`, `user`, `password`, `sender` and numeric `port`
  (465 for implicit TLS or 587 for STARTTLS).
- `PIPELARK_STUDIO_ORIGIN` is the private HTTPS origin without a trailing slash.
  Set `PIPELARK_MCP_ORIGIN` for a separate externally reachable HTTPS origin.

Keep `PIPELARK_MCP_WRITE`, `PIPELARK_MCP_OPERATE` and `PIPELARK_MCP_ADMIN`
off. Native sign-in rejects these flags when set to `1`. Set
`PIPELARK_DISABLE_RUNS` explicitly. A missing or invalid value stops startup.

Forward Host as `127.0.0.1:7788` and preserve the browser Origin and cookies.
Disable query and body logging. Keep the UI, `/auth`, `/oauth/authorize`,
`/api/*` and `/_pipelark/*` private. On the external origin allow only GET for
`/.well-known/oauth-authorization-server`, `/.well-known/oauth-protected-resource`
and `/.well-known/oauth-protected-resource/mcp` and POST for `/oauth/token`
and `/mcp`. Forward Authorization, strip cookies and disable caching.

Passwords from other providers are not migrated. Sign in with a single-use
email code within ten minutes. Under **Settings → API keys & MCP**,
set a password of at least 15 characters, issue personal read-only keys (up to 90 days),
or revoke a key or OAuth grant. Changing a password ends browser sessions. Revoke agent
access separately. Remove departed users from the allowlist and restart the service.

## When the sign-in service is unavailable

If Studio cannot read or write its identity database, it denies access and
answers HTTP 503 with `Retry-After: 5`. It does not report an expired session
or a wrong password. This applies to Studio requests, `/mcp`, sign-in, email
code requests, password changes and personal keys. The answer is the same for
every address, so it does not show who has access.

- Keep the Studio tab open. Existing sessions, keys and unsaved text are not
  discarded. Try again once the service is back. Do not replace keys.
- The Studio log has one line when identity storage becomes unavailable and one
  when it recovers. Neither includes an address or database error. Check the
  database, or free space and permissions in `PIPELARK_AUTH_DIR`.
- HTTP 401 still means that the credential, session or key was refused, or that
  there were too many attempts. HTTP 429 at sign-in means Studio is busy.
- A failed email delivery is only logged, because reporting it would reveal
  that the address has access. If no code arrives, check the SMTP settings.

If the connection fails while saving, a password change, sign-in or new key
[may still have been saved](identity-postgres.md#configure-studio).

## Restrict access by email

Set `PIPELARK_ACCESS_FILE=/etc/pipelark/users.yaml` and
`PIPELARK_ENVIRONMENT=staging` on Studio. Keep the file outside the workspace
and read-only to the service. Use [team grants](teams.md#define-the-policy)
with `users` for native sign-in. Team token hashes cannot be used in this mode.

```yaml
groups:
  sales:
    pipelines: [daily_sales]
teams:
  authors:
    users: [author@example.org]
    grants:
      - environment: staging
        group: sales
        actions: [view, edit]
  operators:
    users: [operator@example.org]
    grants:
      - environment: staging
        group: sales
        actions: [view, run, schedule]
```

List both addresses in `PIPELARK_AUTH_USERS`. The allowlist controls sign-in.
With a policy, the Studio API and MCP also require a matching grant in the
selected environment. Each email can appear in one team, ignoring ASCII case.
Use multiple grants in that team for different pipelines. Restart Studio after
changes. Removing the policy in editor-only mode restores shared editing.

## Enable authenticated runs and schedules

1. Keep the sign-in settings and email policy on the web controller. Set
   `PIPELARK_ROLE=web` and `PIPELARK_DISABLE_RUNS=0`. A combined controller
   with sign-in cannot execute blocks.
2. Configure a private `PIPELARK_SCHEDULE_FILE` and [SSH executor pools](executors.md#choose-a-pool)
   through `PIPELARK_EXECUTORS`. Select a pool with `PIPELARK_DEFAULT_EXECUTOR`
   or `pipelark_executor` in the metadata. Split roles reject local execution,
   including a pipeline override of `local`. Keep sign-in files, SMTP credentials
   and controller keys off workers. Use a separate worker account.
3. For scheduled dispatch, start a [separate scheduler](executors.md#separate-web-scheduler-and-executor-services)
   with `PIPELARK_ROLE=scheduler` and the same project, schedule file, state,
   time zone and pools. Omit the sign-in settings and email policy there.
   Web alone handles manual runs and schedule edits.

In this example the operator can start and stop `daily_sales` with `view` and
`run`. Reading or changing its schedule, queue and saved defaults also requires
`schedule`. The author can change code that future runs execute. Grant editing
only to people trusted with the worker's data and credentials.

The policy governs requests. Saved schedules belong to the workspace and
continue after logout or revocation. [Pause schedules](teams.md#manage-a-local-schedule)
and stop active runs separately. Review any existing queue before starting the
scheduler. A stop cannot undo external writes.

## Agent and CLI limits

Personal keys and OAuth tokens work only at `/mcp` with read-only access.
With a policy they see only pipelines the owner can view. A browser session
and matching Origin are required for Studio writes. Native tokens cannot
authorize `pipelark studio` actions. Leave webhooks disabled. Direct CLI
commands and standalone stdio MCP use the OS account outside this policy.

For Claude's remote connector use the displayed MCP URL, client ID `pipelark-claude`
and no client secret. Your browser needs private access during approval. The registered
callback is https://claude.ai/api/mcp/auth_callback. The client must use S256 PKCE
and request the exact MCP URL as resource. The mcp:read grant uses 15-minute access
tokens and rotating refresh tokens for up to 30 days.
