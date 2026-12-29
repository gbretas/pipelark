#!/bin/sh
set -eu

tag=v0.1.0-beta.1-rc.1
case "$(uname -s)-$(uname -m)" in
    Linux-x86_64)
        platform=linux-x86_64
        digest=f19c5f0f938bc20e862516e5f646a534901a436133e06e2f47c741cb8c0637ac ;;
    Linux-aarch64|Linux-arm64)
        platform=linux-arm64
        digest=44f6e9232862f1fb51c6ccdb0e035723b999ae7899a36aae4eb5493889d783fb ;;
    Darwin-arm64)
        platform=macos-arm64
        digest=7255df8ff49773c7c485e6bfd4342a0e01985ac53fc55ed58d1f2990c54fceaa ;;
    *) echo 'Supported platforms: Ubuntu 24.04 x86_64 or ARM64, macOS Apple Silicon.' >&2; exit 1 ;;
esac

bin=${PIPELARK_BIN_DIR:-"$HOME/.local/bin"}
mkdir -p "$bin"
tmp=$(mktemp -d "$bin/.pipelark.XXXXXXXX")
trap 'rm -f "$tmp/archive" "$tmp/pipelark"; rmdir "$tmp"' EXIT
url="https://github.com/gbretas/pipelark/releases/download/$tag/pipelark-$tag-$platform.tar.gz"
curl --proto '=https' --proto-redir '=https' -fsSL --retry 2 "$url" -o "$tmp/archive"
if command -v sha256sum >/dev/null; then
    actual=$(sha256sum < "$tmp/archive")
else
    actual=$(shasum -a 256 < "$tmp/archive")
fi
[ "${actual%% *}" = "$digest" ] || { echo 'SHA-256 mismatch' >&2; exit 1; }
tar -xzf "$tmp/archive" -C "$tmp" pipelark
chmod 755 "$tmp/pipelark"
[ "$("$tmp/pipelark" --version)" = "pipelark ${tag#v}" ] || exit 1
[ ! -d "$bin/pipelark" ] || exit 1
mv -f "$tmp/pipelark" "$bin/pipelark"
printf 'Installed %s at %s/pipelark\n' "$tag" "$bin"
