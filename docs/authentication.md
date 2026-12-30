# Native sign-in for editor-only Pipe Studio

Run one native Studio process behind a trusted HTTPS proxy. Everyone on the
email allowlist can edit the same workspace. Keep execution, scheduling,
team token files and MCP write, operate and admin flags off. Use a separate
deployment for workers. This mode does not migrate passwords from another provider.

Set these variables on the Studio process before starting it.

- `PIPELARK_RUNTIME=native`, `PIPELARK_BIND=127.0.0.1:7788`, `PIPELARK_DISABLE_RUNS=1`
- `PIPELARK_AUTH_DIR` points to a persistent absolute directory outside the
  workspace (0700). Back up the SQLite database with the service stopped.
- `PIPELARK_AUTH_USERS` lists permitted email addresses separated by commas.
- `PIPELARK_SMTP_FILE` points to a private JSON file (0600) outside the workspace.
  Supply string fields `host`, `user`, `password`, `sender` and numeric `port`
  (465 for implicit TLS or 587 for STARTTLS).
- `PIPELARK_STUDIO_ORIGIN` is the private HTTPS origin without a trailing slash.
  Set `PIPELARK_MCP_ORIGIN` for a separate externally reachable HTTPS origin.

Forward Host as 127.0.0.1:7788 and preserve the browser Origin and cookies.
Disable query and body logging. Keep the UI, /auth and /oauth/authorize private.
On the external origin allow only GET for /.well-known/oauth-authorization-server,
/.well-known/oauth-protected-resource and /.well-known/oauth-protected-resource/mcp
and POST for /oauth/token and /mcp. Forward Authorization, strip cookies, disable caching.

Sign in with a single-use email code within ten minutes. Under **Settings → API keys & MCP**,
set a password of at least 15 characters, issue personal read-only keys (up to 90 days),
or revoke a key or OAuth grant. Changing a password ends browser sessions. Revoke agent
access separately. Remove departed users from the allowlist and restart the service.

For Claude's remote connector use the displayed MCP URL, client ID `pipelark-claude`
and no client secret. Your browser needs private access during approval. The registered
callback is https://claude.ai/api/mcp/auth_callback. The client must use S256 PKCE
and request the exact MCP URL as resource. The mcp:read grant uses 15-minute access
tokens and rotating refresh tokens for up to 30 days.
