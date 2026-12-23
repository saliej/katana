#!/usr/bin/env bash
# Cross-build Katana for Windows (x86_64-pc-windows-msvc) and run it under Wine.
#
# This is a testing aid, not a release build. Three things stop a stock GPUI
# Windows build from running here, and all are handled in a scratch copy
# under target/wine so the real checkout and Cargo.lock are never modified:
#
#   1. D3D11 shaders are compiled with fxc.exe, which only exists on Windows.
#      The official precompiled shaders for the exact HLSL source are fetched
#      from the GPUI releases and checked against their published SHA-256.
#   2. Wine does not implement Direct Manipulation (touchpad gestures), which
#      GPUI treats as fatal. script/wine/gpui-wine.patch makes it optional in
#      a patched copy of GPUI used only by this build.
#   3. Wine stubs IDWriteFontSet::GetMatchingFonts, so GPUI cannot select any
#      font. The same patch falls back to the font family API.
#
# Wine also lacks DirectComposition, so GPUI_DISABLE_DIRECT_COMPOSITION=1 is
# set when running. Katana runs git/jj as Windows programs, so a portable
# MinGit is downloaded into the Wine prefix and put on its PATH.
#
# Usage:
#   script/windows-wine.sh build            build target/wine/katana.exe
#   script/windows-wine.sh run [ARGS...]    build, then run under Wine
#                                           (repo paths: Z:\home\you\repo)
#
# Requires: cargo-xwin, clang-cl, lld-link, llvm-rc, wine, curl, patch, rsync,
# python3, unzip.

set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK="$ROOT/target/wine"
TARGET=x86_64-pc-windows-msvc
GPUI_GIT=https://github.com/zed-industries/gpui
MINGIT_VERSION=2.47.1
MINGIT_URL="https://github.com/git-for-windows/git/releases/download/v${MINGIT_VERSION}.windows.1/MinGit-${MINGIT_VERSION}-64-bit.zip"
export WINEPREFIX="${WINEPREFIX:-$WORK/prefix}"

log() { printf '==> %s\n' "$*" >&2; }

# Locate the GPUI git checkout cargo already fetched for Cargo.lock.
gpui_source() {
    (cd "$ROOT" && cargo metadata --format-version 1 --locked) | python3 -I -c '
import json, os, sys
meta = json.load(sys.stdin)
for pkg in meta["packages"]:
    if pkg["name"] == "gpui" and (pkg.get("source") or "").startswith("git+"):
        # crates/gpui/Cargo.toml -> workspace root
        print(os.path.dirname(os.path.dirname(os.path.dirname(pkg["manifest_path"]))))
        break
'
}

prepare_gpui() {
    local src=$1 dest="$WORK/gpui" stamp
    stamp="$src|$(sha256sum "$ROOT/script/wine/gpui-wine.patch" | cut -c1-64)"
    if [[ -f "$dest/.katana-stamp" && "$(cat "$dest/.katana-stamp")" == "$stamp" ]]; then
        return
    fi
    log "Copying and patching GPUI from $src"
    rm -rf "$dest"
    mkdir -p "$dest"
    rsync -a --exclude target --exclude .git "$src/" "$dest/"
    (cd "$dest" && patch -p1 --quiet < "$ROOT/script/wine/gpui-wine.patch")
    printf '%s' "$stamp" > "$dest/.katana-stamp"
}

prepare_shaders() {
    local hlsl="$WORK/gpui/crates/gpui_renderer_d3d11/src/shaders.hlsl" digest tag dir dl
    digest=$(tr -d '\r' < "$hlsl" | sha256sum | cut -c1-64)
    tag="shaders-d3d11-${digest:0:12}"
    dir="$WORK/$tag"
    if [[ -f "$dir/shaders.sha256" ]]; then
        printf '%s' "$dir"
        return
    fi
    log "Downloading GPUI precompiled shaders ($tag)"
    dl=$(mktemp -d "$WORK/shader-download.XXXXXX")
    curl -fsSL -o "$dl/shaders.tar.gz" "$GPUI_GIT/releases/download/$tag/gpui-shaders-windows-d3d11.tar.gz"
    curl -fsSL -o "$dl/shaders.tar.gz.sha256" "$GPUI_GIT/releases/download/$tag/gpui-shaders-windows-d3d11.tar.gz.sha256"
    local expected actual
    expected=$(cut -c1-64 < "$dl/shaders.tar.gz.sha256")
    actual=$(sha256sum "$dl/shaders.tar.gz" | cut -c1-64)
    if [[ "$expected" != "$actual" ]]; then
        echo "shader archive checksum mismatch: expected $expected, got $actual" >&2
        exit 1
    fi
    mkdir -p "$dir"
    tar -xzf "$dl/shaders.tar.gz" -C "$dir" --no-same-owner --no-same-permissions
    rm -rf "$dl"
    if [[ "$(cut -c1-64 < "$dir/shaders.sha256")" != "$digest" ]]; then
        echo "downloaded shaders do not match shaders.hlsl ($digest)" >&2
        rm -rf "$dir"
        exit 1
    fi
    printf '%s' "$dir"
}

build() {
    local src shaders
    mkdir -p "$WORK"
    src=$(gpui_source)
    [[ -n "$src" ]] || { echo "could not find the GPUI checkout; run cargo fetch" >&2; exit 1; }
    prepare_gpui "$src"
    shaders=$(prepare_shaders)

    # Build from a copy so the [patch] does not rewrite the real Cargo.lock.
    log "Syncing Katana sources"
    mkdir -p "$WORK/katana"
    rsync -a --delete --exclude /target --exclude /.git "$ROOT/" "$WORK/katana/"

    # Every GPUI crate in the lockfile must come from the patched copy, or the
    # build would mix two copies of gpui's types.
    local -a patches=()
    local name dir
    while IFS=$'\t' read -r name dir; do
        patches+=(--config "patch.'$GPUI_GIT'.$name.path='$dir'")
    done < <(python3 -I - "$ROOT/Cargo.lock" "$WORK/gpui/crates" <<'PY'
import os, sys, tomllib
lock = tomllib.load(open(sys.argv[1], "rb"))
used = {p["name"] for p in lock["package"] if "zed-industries/gpui" in p.get("source", "")}
crates = sys.argv[2]
for entry in sorted(os.listdir(crates)):
    manifest = os.path.join(crates, entry, "Cargo.toml")
    if os.path.isfile(manifest):
        name = tomllib.load(open(manifest, "rb"))["package"]["name"]
        if name in used:
            print(f"{name}\t{os.path.dirname(manifest)}")
PY
)

    # The copy has no .git, so stamp the real checkout's build number.
    export KATANA_BUILD_NUMBER="${KATANA_BUILD_NUMBER:-$(git -C "$ROOT" rev-list --count HEAD 2>/dev/null || echo 0)}"
    export KATANA_COMMIT="${KATANA_COMMIT:-$(git -C "$ROOT" rev-parse --short=7 HEAD 2>/dev/null || echo unknown)}"

    log "Building $TARGET"
    (cd "$WORK/katana" && GPUI_SHADERS_DIR="$shaders" CARGO_TARGET_DIR="$WORK/cargo-target" \
        cargo xwin build --target "$TARGET" "${patches[@]}")
    cp "$WORK/cargo-target/$TARGET/debug/katana.exe" "$WORK/katana.exe"
    log "Built $WORK/katana.exe"
}

prepare_prefix() {
    if [[ ! -f "$WINEPREFIX/system.reg" ]]; then
        log "Creating Wine prefix $WINEPREFIX"
        WINEDEBUG=-all wineboot -i >/dev/null 2>&1
    fi
    # Wine's DirectWrite does not resolve fonts registered from memory, so
    # install the bundled fonts into the prefix as system fonts.
    cp -u "$ROOT"/assets/fonts/*.ttf "$WINEPREFIX/drive_c/windows/Fonts/"
    local git_dir="$WINEPREFIX/drive_c/mingit"
    if [[ ! -f "$git_dir/cmd/git.exe" ]]; then
        log "Downloading MinGit $MINGIT_VERSION"
        local dl
        dl=$(mktemp -d "$WORK/mingit-download.XXXXXX")
        curl -fsSL -o "$dl/mingit.zip" "$MINGIT_URL"
        mkdir -p "$git_dir"
        unzip -q "$dl/mingit.zip" -d "$git_dir"
        rm -rf "$dl"
    fi
}

run() {
    build
    prepare_prefix
    log "Running under Wine (prefix $WINEPREFIX)"
    WINEDEBUG="${WINEDEBUG:--all}" \
        WINEPATH='C:\mingit\cmd' \
        GPUI_DISABLE_DIRECT_COMPOSITION=1 \
        wine "$WORK/katana.exe" "$@"
}

case "${1:-}" in
    build) build ;;
    run) shift; run "$@" ;;
    *) sed -n '2,28p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
