#!/usr/bin/env bash
# Keeps cargo's build output from growing without limit.
#
# When `target/` is larger than BUILD_LIMIT_GB (default 20) and no build is
# running, deletes all of it except the bundled app (target/reflex-app/
# Reflex.app). Everything deleted is compiler output and is rebuilt on demand.
# `--force` deletes whatever the size. Safe to run at any time; prints one
# line only when it deleted something.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
target="$root/target"
limit_gb="${BUILD_LIMIT_GB:-20}"
force=0
[ "${1:-}" = "--force" ] && force=1
[ -d "$target" ] || exit 0
if pgrep -x cargo >/dev/null || pgrep -x rustc >/dev/null; then exit 0; fi
size_kb=$(du -sk "$target" 2>/dev/null | awk '{print $1}')
if [ "$force" = 0 ] && [ "$size_kb" -lt $((limit_gb * 1024 * 1024)) ]; then exit 0; fi
for d in "$target"/*; do
    case "$d" in
        "$target/reflex-app"|"$target/CACHEDIR.TAG") ;;
        *) rm -rf "$d" ;;
    esac
done
if [ -d "$target/reflex-app" ]; then
    for d in "$target/reflex-app"/*; do
        case "$d" in
            "$target/reflex-app/Reflex.app"|"$target/reflex-app/CACHEDIR.TAG") ;;
            *) rm -rf "$d" ;;
        esac
    done
fi
echo "prune-build.sh: build output was $((size_kb / 1024 / 1024)) GB; deleted (kept Reflex.app)" >&2
