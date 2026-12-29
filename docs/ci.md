# CI and private images

## Automated checks

[CI](../.github/workflows/ci.yml) runs on pushes to `main` and pull requests
targeting `main`. It skips changes confined to `docs/` and Markdown files.
A new run cancels the previous run for the same branch or pull request.

One read-only Ubuntu job checks installer syntax and resolves both Compose
files with placeholder paths, without starting services. It also checks both the inline Pipe Studio JavaScript and the
legacy editor script for syntax errors. Its other commands include the following.

```sh
node --check src/editor.js
cargo fmt --all --check
cargo build --locked
uv run --no-project --python 3.11 python -m py_compile local.py server.py worker.py native.py sql_blocks.py workspace.py secret_files.py deploy/worker-entry.py
uv pip compile --python 3.11 --universal --no-annotate --no-header pyproject.toml -o requirements.txt
git diff --exit-code -- requirements.txt
```

The Cargo cache groups downloads and build output by runner OS, architecture,
Rust version and `Cargo.lock`. The uv cache tracks `requirements.txt`. Keep the
uv version in CI aligned with the [Dockerfile](../Dockerfile).

The Python 3.11 runtime is declared in [pyproject.toml](../pyproject.toml).
The local installer and Docker build share the generated dependency pins in
[requirements.txt](../requirements.txt). After changing dependencies, run
the compile command above and commit the updated pins. CI fails if regenerating
them changes the file. CI runs nine stress scripts with the debug binary and Python 3.11
without site packages. These cover alerts, live controls across CLI, HTTP MCP and the stdio bridge, native blocks, SQL, workspace transfers,
mixed data, two-way Git sync over file-only remotes and synthetic migration. Only temporary fixtures
are executed. Cloud services, deployment environments, database containers
and the browser are outside this job. CI does not publish an image.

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
