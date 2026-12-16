#!/bin/sh
# Regenerates assets/AppIcon.icns from scripts/make-icon.swift.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
swift "$here/make-icon.swift" "$tmp/icon.png"
set="$tmp/AppIcon.iconset"
mkdir "$set"
for s in 16 32 128 256 512; do
    sips -z "$s" "$s" "$tmp/icon.png" --out "$set/icon_${s}x${s}.png" >/dev/null
    d=$((s * 2))
    sips -z "$d" "$d" "$tmp/icon.png" --out "$set/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$set" -o "$here/../assets/AppIcon.icns"
cp "$tmp/icon.png" "${1:-/dev/null}" 2>/dev/null || true
echo "$here/../assets/AppIcon.icns"
