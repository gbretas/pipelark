"""Start Mage behind the Pipelark gateway."""

import hmac
import os
import sys
from types import SimpleNamespace


def main():
    token = os.environ.pop("PIPELARK_INTERNAL_TOKEN", "").encode()
    if not token:
        raise SystemExit("PIPELARK_INTERNAL_TOKEN is required")
    ready_file = os.environ.pop("PIPELARK_READY_FILE")
    os.environ["INSTANCE_TYPE"] = "web_server"
    os.environ["DISABLE_AUTORELOAD"] = "True"

    from mage_ai.settings.repo import set_repo_path

    # Match Mage's start command before importing the server and its database.
    project = os.path.abspath(sys.argv[2])
    set_repo_path(project)

    from mage_ai import settings
    from mage_ai.cli import main as cli
    from mage_ai.server import server
    from mage_ai.api.middleware import OAuthMiddleware
    from mage_ai.api.operations.constants import UPDATE
    from mage_ai.api.policies.PipelinePolicy import PipelinePolicy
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

        async def get(self, pipeline_uuid):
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
                (r"/_pipelark/authorize/([a-zA-Z0-9_-]+)", AuthorizeHandler),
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
