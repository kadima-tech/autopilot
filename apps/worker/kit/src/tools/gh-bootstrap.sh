#!/bin/sh
# Written by the Autopilot worker into $AUTOPILOT_TOOLCHAIN_HOME/bin: a computer without gh gets the official release, unpacked beside this file, on first use.
set -u
version='@GH_VERSION@'
home=$(cd "$(dirname "$0")/.." && pwd)
dir="$home/gh/$version"
gh="$dir/bin/gh"

fail() {
    echo "gh is not installed on this computer, and installing gh $version into $dir failed: $1. Tried: $2. Install gh yourself into $home/bin (no sudo) or name what blocked the download." >&2
    exit 127
}

if [ ! -x "$gh" ]; then
    case "$(uname -s)" in
        Darwin) os=macOS ext=zip ;;
        Linux) os=linux ext=tar.gz ;;
        *) fail "no gh release is published for $(uname -s)" "nothing" ;;
    esac
    case "$(uname -m)" in
        x86_64 | amd64) arch=amd64 ;;
        arm64 | aarch64) arch=arm64 ;;
        *) fail "no gh release is published for $(uname -m)" "nothing" ;;
    esac
    name="gh_${version}_${os}_${arch}"
    base="https://github.com/cli/cli/releases/download/v$version"
    tried="downloading $base/$name.$ext"
    command -v curl >/dev/null 2>&1 || fail "curl is not on PATH" "$tried"
    tmp=$(mktemp -d "${TMPDIR:-/tmp}/autopilot-gh.XXXXXX") || fail "no temporary folder" "$tried"
    trap 'rm -rf "$tmp"' EXIT
    echo "gh is not installed on this computer; installing gh $version into $dir" >&2
    curl -fsSL --retry 2 -o "$tmp/$name.$ext" "$base/$name.$ext" || fail "the download failed" "$tried"
    curl -fsSL --retry 2 -o "$tmp/checksums.txt" "$base/gh_${version}_checksums.txt" || fail "the checksum download failed" "$tried"
    expected=$(awk -v file="$name.$ext" '$2 == file { print $1 }' "$tmp/checksums.txt")
    if command -v shasum >/dev/null 2>&1; then
        actual=$(shasum -a 256 "$tmp/$name.$ext" | awk '{ print $1 }')
    else
        actual=$(sha256sum "$tmp/$name.$ext" | awk '{ print $1 }')
    fi
    [ -n "$expected" ] && [ "$expected" = "$actual" ] || fail "the archive's SHA-256 does not match the release's checksums" "$tried"
    case "$ext" in
        zip) unzip -q "$tmp/$name.$ext" -d "$tmp" ;;
        *) tar -xzf "$tmp/$name.$ext" -C "$tmp" ;;
    esac || fail "unpacking the archive failed" "$tried"
    mkdir -p "$home/gh" || fail "cannot create $home/gh" "$tried"
    # A concurrent run may have finished first; its copy is the same release.
    mv "$tmp/$name" "$dir" 2>/dev/null || [ -x "$gh" ] || fail "cannot move the release into $dir" "$tried"
    [ -x "$gh" ] || fail "the archive has no bin/gh" "$tried"
    rm -rf "$tmp"
    trap - EXIT
fi
exec "$gh" "$@"
