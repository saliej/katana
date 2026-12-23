#!/usr/bin/env bash
# Install Katana on Linux: the binary, a desktop entry and the app icons.
#
# Usage:
#   script/install-linux.sh [OPTIONS]
#
# Options:
#   --prefix DIR     Install under DIR (default: ~/.local, or /usr/local when
#                    run as root). DIR must be writable; use sudo for system
#                    prefixes.
#   --binary PATH    Install this already-built katana binary instead of
#                    building (e.g. a CI artifact).
#   --no-build       Install the existing target/release/katana without
#                    rebuilding.
#   --uninstall      Remove the files a previous install under the prefix
#                    recorded in its manifest.
#   -h, --help       Show this help.
#
# By default the script runs `cargo build --release --locked` in this checkout.
# For a system-wide install, build as your user first, then run with sudo and
# --no-build (the script will not build as root).
# DESTDIR is honoured for staged (packaging) installs: files go under
# $DESTDIR$PREFIX while the desktop entry points at $PREFIX/bin/katana, and
# desktop caches are not refreshed.

set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
APP_ID=katana

usage() { sed -n '2,25p' "$0" | sed 's/^# \{0,1\}//'; }
log() { printf '==> %s\n' "$*"; }
die() { printf 'install-linux: %s\n' "$*" >&2; exit 1; }

prefix=""
binary=""
build=1
action=install
while [[ $# -gt 0 ]]; do
    case "$1" in
        --prefix) [[ $# -ge 2 ]] || die "--prefix needs a directory"; prefix=$2; shift 2 ;;
        --prefix=*) prefix=${1#*=}; shift ;;
        --binary) [[ $# -ge 2 ]] || die "--binary needs a path"; binary=$2; build=0; shift 2 ;;
        --binary=*) binary=${1#*=}; build=0; shift ;;
        --no-build) build=0; shift ;;
        --uninstall) action=uninstall; shift ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; die "unknown option: $1" ;;
    esac
done

if [[ -z "$prefix" ]]; then
    if [[ $EUID -eq 0 ]]; then prefix=/usr/local; else prefix="$HOME/.local"; fi
fi
[[ "$prefix" == /* ]] || die "--prefix must be an absolute path: $prefix"
prefix=${prefix%/}
destdir=${DESTDIR:-}
destdir=${destdir%/}

stage="$destdir$prefix"
bin_dir="$prefix/bin"
share="$prefix/share"
manifest_rel="share/$APP_ID/install-manifest"
manifest="$stage/$manifest_rel"

# Quote a path for a desktop entry Exec key (spec: "Exec key" quoting rules,
# with the string-level backslash escaping applied on top).
desktop_exec_path() {
    local path=$1
    if [[ "$path" =~ ^[A-Za-z0-9/._+-]+$ ]]; then
        printf '%s' "$path"
        return
    fi
    local out='"' c i
    for ((i = 0; i < ${#path}; i++)); do
        c=${path:i:1}
        case "$c" in
            '"'|'`'|'$'|'\') out+='\\'"$c" ;;
            '%') out+='%%' ;;
            *) out+=$c ;;
        esac
    done
    printf '%s"' "$out"
}

refresh_caches() {
    [[ -z "$destdir" ]] || return 0
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database -q "$share/applications" 2>/dev/null || true
    fi
    if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -f "$share/icons/hicolor/index.theme" ]]; then
        gtk-update-icon-cache -q -t -f "$share/icons/hicolor" 2>/dev/null || true
    fi
    # Plasma resolves Wayland app ids through its sycoca cache.
    if [[ "${XDG_CURRENT_DESKTOP:-}" == *KDE* ]]; then
        for tool in kbuildsycoca6 kbuildsycoca5; do
            if command -v "$tool" >/dev/null 2>&1; then
                "$tool" >/dev/null 2>&1 || true
                break
            fi
        done
    fi
}

# Katana writes its own entry into the user's data dir when run without an
# install (see src/desktop_entry.rs). That copy would shadow a system-wide
# install, so remove it; entries without the marker are not ours to touch.
remove_generated_user_entry() {
    [[ -z "$destdir" && -n "${HOME:-}" ]] || return 0
    local user_data=${XDG_DATA_HOME:-$HOME/.local/share}
    local entry="$user_data/applications/$APP_ID.desktop"
    [[ "$entry" != "$stage/share/applications/$APP_ID.desktop" ]] || return 0
    if [[ -f "$entry" ]] && grep -q '^X-Katana-Generated=true$' "$entry"; then
        log "Removing the auto-generated desktop entry $entry"
        rm -f "$entry"
    fi
}

install_katana() {
    local src_bin
    if [[ -n "$binary" ]]; then
        src_bin=$binary
    else
        src_bin="$ROOT/target/release/katana"
        if [[ $build -eq 1 ]]; then
            # Building as root would leave root-owned files in target/.
            [[ $EUID -ne 0 ]] || die "not building as root; run 'cargo build --release' as your user, then 'sudo $0 --no-build ...'"
            command -v cargo >/dev/null 2>&1 || die "cargo not found; install Rust or pass --binary"
            log "Building Katana (release)"
            (cd "$ROOT" && cargo build --release --locked)
        fi
    fi
    [[ -f "$src_bin" && -x "$src_bin" ]] || die "no executable at $src_bin (build first or pass --binary)"
    local version
    version=$("$src_bin" --version 2>/dev/null) || die "$src_bin does not run on this system"
    version=${version%%$'\n'*}
    [[ "$version" == katana\ * ]] || die "$src_bin does not look like Katana: $version"

    mkdir -p "$stage" 2>/dev/null || true
    [[ -w "$stage" ]] || die "$stage is not writable (use sudo or a different --prefix)"

    if [[ -f "$manifest" ]]; then
        log "Replacing the previous install under $prefix"
        uninstall_files quiet
    fi

    local -a installed=()
    put() { # put MODE SOURCE DEST_REL
        install -Dm"$1" "$2" "$stage/$3"
        installed+=("$3")
    }

    log "Installing $version to $prefix"
    put 755 "$src_bin" "bin/$APP_ID"
    put 644 "$ROOT/assets/brand/katana-app-icon.svg" "share/icons/hicolor/scalable/apps/$APP_ID.svg"
    put 644 "$ROOT/assets/brand/katana-app-icon-512.png" "share/icons/hicolor/512x512/apps/$APP_ID.png"
    put 644 "$ROOT/assets/brand/katana-app-icon-128.png" "share/icons/hicolor/128x128/apps/$APP_ID.png"

    local entry_tmp exec_path
    entry_tmp=$(mktemp)
    exec_path=$(desktop_exec_path "$bin_dir/$APP_ID")
    # Point Exec at the installed binary so the entry works without PATH.
    while IFS= read -r line; do
        if [[ "$line" == Exec=* ]]; then
            printf 'Exec=%s %%F\n' "$exec_path"
        else
            printf '%s\n' "$line"
        fi
    done < "$ROOT/packaging/linux/$APP_ID.desktop" > "$entry_tmp"
    put 644 "$entry_tmp" "share/applications/$APP_ID.desktop"
    rm -f "$entry_tmp"

    mkdir -p "$(dirname "$manifest")"
    {
        printf '# Katana install manifest: files relative to %s\n' "$prefix"
        printf '%s\n' "${installed[@]}"
    } > "$manifest"

    remove_generated_user_entry
    refresh_caches

    log "Installed. Launch Katana from your application menu or run $bin_dir/$APP_ID"
    case ":${PATH}:" in
        *":$bin_dir:"*) ;;
        *) log "Note: $bin_dir is not on your PATH" ;;
    esac
}

uninstall_files() {
    local quiet=${1:-}
    local rel
    while IFS= read -r rel; do
        [[ -z "$rel" || "$rel" == \#* ]] && continue
        # Only ever remove relative paths inside the prefix.
        [[ "$rel" != /* && "$rel" != *..* ]] || die "refusing suspicious manifest entry: $rel"
        if [[ -e "$stage/$rel" || -L "$stage/$rel" ]]; then
            [[ -n "$quiet" ]] || log "Removing $prefix/$rel"
            rm -f "$stage/$rel"
        fi
        # Drop icon size directories this left empty, but never the standard
        # bin/share/applications/hicolor directories other software uses.
        local dir
        dir=$(dirname "$stage/$rel")
        while [[ "$dir" == "$stage"/share/icons/hicolor/?* ]] && rmdir "$dir" 2>/dev/null; do
            dir=$(dirname "$dir")
        done
    done < "$manifest"
    rm -f "$manifest"
    rmdir "$(dirname "$manifest")" 2>/dev/null || true
}

uninstall_katana() {
    [[ -f "$manifest" ]] || die "no Katana install found under $prefix (missing $manifest)"
    [[ -w "$(dirname "$manifest")" ]] || die "$stage is not writable (use sudo)"
    uninstall_files
    refresh_caches
    log "Uninstalled Katana from $prefix"
}

case "$action" in
    install) install_katana ;;
    uninstall) uninstall_katana ;;
esac
