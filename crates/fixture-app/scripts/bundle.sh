#!/usr/bin/env bash
# Builds the fixture-app binary and assembles Fixture.app.
#
# Usage: crates/fixture-app/scripts/bundle.sh [OUTPUT_DIR]
#
# OUTPUT_DIR defaults to <workspace>/target/fixture-app. The bundle is written
# to OUTPUT_DIR/Fixture.app, declares bundle id dev.reflex.fixture and the
# reflexfixture URL scheme, and is ad-hoc signed so `open` can launch it.
# Set PROFILE=release for an optimized build (default: debug).
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
workspace="$(cd "$script_dir/../../.." && pwd)"
out_dir="${1:-$workspace/target/fixture-app}"
profile="${PROFILE:-debug}"
target_dir="${CARGO_TARGET_DIR:-$workspace/target/fixture-app}"
case "$target_dir" in /*) ;; *) target_dir="$workspace/$target_dir" ;; esac

build_flags=()
if [ "$profile" = "release" ]; then build_flags+=(--release); fi

(cd "$workspace" && CARGO_TARGET_DIR="$target_dir" cargo build -p fixture-app --bin fixture-app ${build_flags[@]+"${build_flags[@]}"})

binary="$target_dir/$profile/fixture-app"
[ -x "$binary" ] || { echo "bundle.sh: missing binary $binary" >&2; exit 1; }

app="$out_dir/Fixture.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/fixture-app"

cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleExecutable</key>
    <string>fixture-app</string>
    <key>CFBundleIdentifier</key>
    <string>dev.reflex.fixture</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Fixture</string>
    <key>CFBundleDisplayName</key>
    <string>Fixture</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>LSMinimumSystemVersion</key>
    <string>14.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
    <key>CFBundleURLTypes</key>
    <array>
        <dict>
            <key>CFBundleURLName</key>
            <string>dev.reflex.fixture</string>
            <key>CFBundleURLSchemes</key>
            <array>
                <string>reflexfixture</string>
            </array>
        </dict>
    </array>
</dict>
</plist>
PLIST

plutil -lint "$app/Contents/Info.plist" >/dev/null
codesign --force --sign - "$app"
echo "$app"
