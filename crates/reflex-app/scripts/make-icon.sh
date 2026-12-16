#!/bin/sh
# Regenerates assets/AppIcon.icns from scripts/make-icon.swift, built with
# the shell's CatShape.swift (the same cat as the pill and the menu bar).
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
cp "$here/make-icon.swift" "$tmp/main.swift"
swiftc -O "$tmp/main.swift" "$here/../swift/Sources/ReflexShellCore/CatShape.swift" -o "$tmp/make-icon"
"$tmp/make-icon" "$tmp/icon.png"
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
