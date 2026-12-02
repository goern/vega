#!/bin/sh
# herdr-app generates these files even when a check fails.
set -u
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
mod=
staged=
cleanup() {
    if [ -n "$staged" ]; then
        rm -rf -- "$staged" || return 1
        staged=
    fi
    if [ -n "$mod" ]; then
        rm -f -- "$mod/gpui-kit.d.ts" "$mod/jsconfig.json"
    fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
status=0
mods="$root/config/herdr-app/mods"
for mod in "$mods"/*; do
    [ -f "$mod/mod.json" ] || continue
    if [ "$mod" = "$mods/vega" ]; then
        # Match config apply: Herdr needs its own copy of the sidebar helper.
        staged=$(mktemp -d) || exit 1
        cp -R "$mod" "$staged/vega" || exit 1
        mod="$staged/vega"
        cp "$mods/vega-sidebar/project-window.js" "$mod/" || exit 1
    fi
    herdr-app check "$mod" || status=$?
    cleanup || exit 1
done
exit "$status"
