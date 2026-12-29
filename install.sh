#!/bin/sh
set -eu

fail() {
    printf 'install.sh: %s\n' "$1" >&2
    exit 1
}

CDPATH= cd -P "$(dirname "$0")"
[ -f Cargo.lock ] && [ -f src/main.rs ] ||
    fail "Run ./install.sh from a trusted Pipelark checkout."

for tool in cargo rustc cc; do
    command -v "$tool" >/dev/null 2>&1 ||
        fail "Missing $tool on PATH. See docs/install.md for prerequisites."
done

case "$*" in
    ""|--native)
        cargo build --release --locked --target-dir target
        printf 'Pipe Studio, CLI and MCP Code Mode: %s/target/release/pipelark\n' "$PWD"
        exit 0
        ;;
    --compat) ;;
    *) fail "Usage: ./install.sh [--native|--compat]" ;;
esac

[ -f requirements.txt ] || fail "Compatibility mode requires requirements.txt."
command -v uv >/dev/null 2>&1 || fail "Compatibility mode requires uv. See docs/install.md."

venv=.local/venv
wrapper=.local/bin/pipelark
for path in .local .local/python .local/bin "$venv" "$wrapper"; do
    [ ! -L "$path" ] || fail "Refusing to write through symlink $path."
done
[ ! -f .local/pyvenv.cfg ] || fail "The .local directory is already a virtual environment."

unset VIRTUAL_ENV UV_TARGET UV_PREFIX UV_SYSTEM_PYTHON
export UV_PYTHON_INSTALL_DIR="$PWD/.local/python" UV_PYTHON_INSTALL_BIN=0
if [ -e "$venv" ]; then
    [ -f "$venv/.pipelark-managed" ] && [ -f "$venv/pyvenv.cfg" ] && [ -x "$venv/bin/python" ] ||
        fail "Cannot reuse $venv. Use a clean checkout to preserve the existing environment."
else
    uv venv --python 3.11 "$venv"
    touch "$venv/.pipelark-managed"
fi
uv pip install --no-config --python "$venv/bin/python" -r requirements.txt

cargo build --release --locked --target-dir target

mkdir -p .local/bin
cat > "$wrapper" <<'WRAPPER'
#!/bin/sh
set -eu
root=$(CDPATH= cd -P "$(dirname "$0")/../.." && pwd -P)
if [ "$#" -eq 1 ] && [ "$1" = local ]; then
    exec "$root/.local/venv/bin/python" -I "$root/local.py" "$root/target/release/pipelark"
fi
export PIPELARK_RUNTIME="${PIPELARK_RUNTIME:-mage}"
export PIPELARK_PYTHON="${PIPELARK_PYTHON:-$root/.local/venv/bin/python}"
exec "$root/target/release/pipelark" "$@"
WRAPPER
chmod +x "$wrapper"
printf 'Installed %s/%s\n' "$PWD" "$wrapper"
