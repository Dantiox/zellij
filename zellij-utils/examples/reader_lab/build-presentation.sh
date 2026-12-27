#!/usr/bin/env bash
# Build the optional local Wayland probe without starting a surface.
set -euo pipefail
exec </dev/null
for tool in pkg-config wayland-scanner timeout clang; do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }
done
src=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'find "$tmp" -depth -delete' EXIT
registry="${CARGO_HOME:-$HOME/.cargo}/registry/src"
stable=("$registry"/*/wayland-protocols-0.32.13/protocols/stable)
wlr=("$registry"/*/wayland-protocols-wlr-0.3.12/wlr-protocols/unstable)
stable_dir="${STABLE_XML_DIR:-${stable[0]}}"
wlr_dir="${WLR_XML_DIR:-${wlr[0]}}"
generate() {
    local xml="$1" name="$2"
    [[ -r "$xml" ]] || { echo "Missing protocol XML: $xml" >&2; exit 1; }
    timeout 6 wayland-scanner client-header "$xml" "$tmp/$name.h"
    timeout 6 wayland-scanner private-code "$xml" "$tmp/$name.c"
}
generate "$stable_dir/presentation-time/presentation-time.xml" presentation
generate "$stable_dir/xdg-shell/xdg-shell.xml" xdg
generate "$wlr_dir/wlr-layer-shell-unstable-v1.xml" layer
flags=(-I"$tmp" -std=c17 -Wall -Wextra -Werror -Wno-unused-parameter -O2
       -fstack-protector-strong -Wl,-z,relro,-z,now -fPIE -pie)
if [[ ${SANITIZE:-0} == 1 ]]; then
    flags+=(-fsanitize=address,undefined -fno-omit-frame-pointer)
fi
libs=$(timeout 8 pkg-config --cflags --libs wayland-client)
read -r -a wayland <<<"$libs"
timeout 30 clang "${flags[@]}" "$src/presentation.c" "$tmp"/{presentation,xdg,layer}.c \
    "${wayland[@]}" -o "${1:?provide an output path}"
