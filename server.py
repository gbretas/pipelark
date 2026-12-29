"""Start Mage behind the Pipelark gateway."""

import hmac
import os
import secrets
import stat
import sys
from pathlib import Path
from types import SimpleNamespace


def bootstrap_owner(project):
    if os.environ.get("DEFAULT_OWNER_PASSWORD"):
        return
    data = Path(os.environ.get("MAGE_DATA_DIR") or "~/.mage_data").expanduser().resolve()
    folder = data / ".pipelark"
    if folder.is_symlink() or folder.is_relative_to(project):
        raise SystemExit("Choose a private MAGE_DATA_DIR outside the project")
    folder.mkdir(mode=0o700, parents=True, exist_ok=True)
    info = folder.stat()
    if info.st_uid != os.getuid() or info.st_mode & 0o077:
        raise SystemExit("The Pipelark bootstrap directory must be private")
    path = folder / f"{project.name}.initial-password"
    try:
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    except FileExistsError:
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise SystemExit("Expected a private owner password file")
    else:
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            stream.write(secrets.token_urlsafe(24) + "\n")
    password = path.read_text(encoding="utf-8").strip()
    if not password:
        raise SystemExit("Empty owner password file")
    os.environ["DEFAULT_OWNER_PASSWORD"] = password
    print(f"Initial password file for a new Mage owner: {path}", file=sys.stderr)


def main():
    token = os.environ.pop("PIPELARK_INTERNAL_TOKEN", "").encode()
    if not token:
        raise SystemExit("PIPELARK_INTERNAL_TOKEN is required")
    ready_file = os.environ.pop("PIPELARK_READY_FILE")
    os.environ["INSTANCE_TYPE"] = "web_server"
    os.environ["DISABLE_AUTORELOAD"] = "True"

    bootstrap_owner(Path(sys.argv[2]).resolve())
    from mage_ai.settings.repo import set_repo_path

    # Match Mage's start command before importing the server and its database.
    project = os.path.abspath(sys.argv[2])
    set_repo_path(project)

    from mage_ai import settings
    from mage_ai.cli import main as cli
    from mage_ai.server import server
    from mage_ai.api.middleware import OAuthMiddleware
    from mage_ai.api.operations.constants import CREATE, DETAIL, UPDATE
    from mage_ai.api.policies.PipelinePolicy import PipelinePolicy
    from mage_ai.api.policies.PipelineRunPolicy import PipelineRunPolicy
    from mage_ai.api.resources.PipelineResource import PipelineResource
    from mage_ai.data_preparation.models.pipeline import Pipeline
    from mage_ai.server.api.constants import HEADER_API_KEY
    from tornado.routing import Matcher
    from tornado.web import ErrorHandler, HTTPError

    # Mage has captured its bootstrap settings. Kernels and terminals do not need the password.
    os.environ.pop("DEFAULT_OWNER_PASSWORD", None)

    class UntrustedRequest(Matcher):
        def match(self, request):
            supplied = request.headers.pop("x-pipelark-internal", "")
            return None if hmac.compare_digest(supplied.encode(), token) else {}

    class AuthorizeHandler(OAuthMiddleware):
        def prepare(self):
            self.request.headers.setdefault(
                HEADER_API_KEY, settings.OAUTH2_APPLICATION_CLIENT_ID
            )
            try:
                super().prepare()
            except Exception:
                raise HTTPError(403) from None

        async def get(self, action, pipeline_uuid):
            user = self.request.current_user
            if (
                self.request.error
                or (settings.REQUIRE_USER_AUTHENTICATION and not user)
                or settings.is_disable_pipeline_edit_access()
            ):
                raise HTTPError(403)

            try:
                pipeline = await Pipeline.get_async(pipeline_uuid, repo_path=project)
                resource = PipelineResource(pipeline, user)
                await PipelinePolicy(resource, user).authorize_action(UPDATE)
                operation = {"run": CREATE, "cancel": UPDATE, "status": DETAIL}[action]
                policy = PipelineRunPolicy(None, user, query={"pipeline_uuid": [pipeline_uuid]})
                await policy.authorize_action(operation)
            except Exception:
                raise HTTPError(403) from None
            self.set_status(204)

    make_app = server.make_app

    def make_internal_app(*args, **kwargs):
        app = make_app(*args, **kwargs)
        # Match before all Mage routes, including WebSocket upgrades.
        app.add_handlers(
            r".*",
            [
                (UntrustedRequest(), ErrorHandler, {"status_code": 403}),
                (r"/_pipelark/authorize/(run|cancel|status)/([a-zA-Z0-9_-]+)", AuthorizeHandler),
            ],
        )
        listen = app.listen

        def listen_on_gateway_port(port, *args, **kwargs):
            if port != 6790:
                raise RuntimeError("Mage port 6790 was taken during startup")
            listener = listen(port, *args, **kwargs)
            with open(ready_file, "x"):
                pass
            return listener

        app.listen = listen_on_gateway_port
        return app

    # Mage 0.9.78 uses this module-local binding only for Git setup on startup.
    server.get_preferences = lambda: SimpleNamespace(sync_config=None)
    server.make_app = make_internal_app
    cli.app()


if __name__ == "__main__":
    main()
