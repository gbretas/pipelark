# CI and private images

## Automated checks

Every PR targeting `main` runs these checks, including documentation PRs.

| Check | What it verifies |
| --- | --- |
| [validate](../.github/workflows/commits.yml) | The PR title follows the [commit format](../CONTRIBUTING.md#titles-and-review). The validator comes from the base branch. |
| [build](../.github/workflows/ci.yml) | Installer and Compose configuration, embedded scripts, Rust formatting and build, calendar tests, Python dependency pins and isolated stress scenarios. |
| [images](../.github/workflows/ci.yml) | Both Studio and executor images build and report their version with networking disabled at runtime. |

On pushes to `main`, the commit check reads each new commit subject. The
build and image jobs skip pushes confined to `docs/` and Markdown files.
A newer CI run supersedes the previous run for the same branch or PR.

The build job uses temporary projects and a debug binary. It covers worker
loss, scheduling, recovery, CLI and MCP operations, Git sync and migration.
See the [workflow](../.github/workflows/ci.yml) for the exact scenarios.
Live cloud deployments, external database services and the browser are
outside these checks. The image job does not publish images.

## Updating Python dependencies

The Python 3.11 runtime is declared in [pyproject.toml](../pyproject.toml).
The local installer and Docker build share the generated dependency pins in
[requirements.txt](../requirements.txt). After editing `pyproject.toml`, use the same uv version as CI
and the [Dockerfile](../Dockerfile). Review and commit the regenerated pins.

```sh
uv pip compile --python 3.11 --universal --no-annotate --no-header pyproject.toml -o requirements.txt
git diff -- requirements.txt
```

## Publish a private image

The public upstream repository skips this private-only job. No image
is published automatically. The steps below apply to a private deployment
after configuring the repository and package owner in the workflow.

1. Open **Actions → Publish private image → Run workflow**.
2. Select `main` and click **Run workflow**.
3. After the run succeeds, use its full commit SHA to
   [deploy the prebuilt image](deployment.md#deploy-a-prebuilt-image).

The [publish job](../.github/workflows/publish-image.yml) runs only on manual
dispatch from `main` in the private `gbretas/pipelark` repository. It builds
the root Dockerfile for `linux/amd64` with BuildKit, reuses layers through
the GitHub Actions cache and pushes only `ghcr.io/gbretas/pipelark:<sha>`.
It never updates `latest`.

Only this job gets `packages: write` alongside `contents: read`. It uses the
repository's `GITHUB_TOKEN`. If an existing package denies the push, check
the repository's write access under **Package settings → Manage Actions access**.

[GHCR creates new packages as private](https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-container-registry#pushing-container-images).
Before building, the job checks the package metadata and stops if it finds a
public package. A 404 permits the first publication or an existing private
package hidden from the lookup. The workflow never changes package visibility.
