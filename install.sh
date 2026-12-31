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

# File locking in std needs Rust 1.89. Ubuntu 24.04 packages 1.75.
rust=$(rustc --version)
minor=${rust#rustc 1.}
minor=${minor%%.*}
case "$minor" in
    ""|*[!0-9]*) ;;
    *) [ "$minor" -ge 89 ] ||
        fail "Pipelark needs Rust 1.89 or later, found $rust. See docs/install.md for prerequisites." ;;
esac

binary=target/release/pipelark
build() {
    previous=
    if [ -x "$binary" ]; then
        version=$(sed -n '/^version = /{s/.*"\(.*\)".*/\1/p;q;}' Cargo.toml)
        previous=$("$binary" --version 2>/dev/null </dev/null) || previous=
        previous=${previous#pipelark }
        case "$previous" in
            ""|*[!0-9A-Za-z.-]*) previous=unknown ;;
        esac
        if [ "$previous" = "$version" ]; then
            previous=
        else
            cp -p "$binary" "$binary-$previous"
        fi
    fi
    cargo build --release --locked --target-dir target
    if [ -n "$previous" ]; then
        printf 'Kept the previous binary for rollback: %s/%s-%s\n' "$PWD" "$binary" "$previous"
    fi
}

case "$*" in
    ""|--native)
        build
        printf 'Pipe Studio, CLI and MCP Code Mode: %s/%s\n' "$PWD" "$binary"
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

build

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
