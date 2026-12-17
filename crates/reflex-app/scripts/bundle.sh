#!/usr/bin/env bash
# Builds the engine (Rust), the menu-bar shell (Swift) and the speech helper
# and assembles Reflex.app, ad-hoc signed.
#
# Usage: crates/reflex-app/scripts/bundle.sh [OUTPUT_DIR]
#
# OUTPUT_DIR defaults to <workspace>/target/reflex-app. Layout:
#   Reflex.app/Contents/MacOS/ReflexShell          the Swift shell (bundle executable)
#   Reflex.app/Contents/MacOS/reflex               the engine; the shell runs `reflex serve`
#   Reflex.app/Contents/MacOS/reflex-voice-coreml  the speech helper, found beside the engine
# All three live in one bundle (id dev.reflex.app), so Accessibility, Input
# Monitoring and Microphone attach to Reflex.app. Typed use in dry run needs
# Accessibility only; the command-field shortcut (Option+Space) needs no
# permission. The speech helper is optional: without it Reflex starts and
# typed requests work.
#
# The bundle runs from the output folder as it is:
#   open target/reflex-app/Reflex.app
#
# Environment:
#   PROFILE=debug      debug engine and shell (default: release)
#   NO_SPEECH=1        skip building the speech helper (speech then reports
#                      itself unavailable)
#   NO_ANTHROPIC=1     build the engine without the fallback's Anthropic transport
#   NO_OPENAI=1        build the engine without the OpenAI-compatible transport
#   NO_OCR=1           build the engine without screen capture (`ocr_locate`
#                      is then not offered)
#
# Nothing is installed. To install: cp -R target/reflex-app/Reflex.app /Applications/
# To start at login: System Settings > General > Login Items > add Reflex.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
crate="$(cd "$script_dir/.." && pwd)"
workspace="$(cd "$crate/../.." && pwd)"
out_dir="${1:-$workspace/target/reflex-app}"
profile="${PROFILE:-release}"
target_dir="${CARGO_TARGET_DIR:-$workspace/target/reflex-app}"
case "$target_dir" in /*) ;; *) target_dir="$workspace/$target_dir" ;; esac
swift_scratch="$target_dir/swift"

cargo_flags=()
if [ "$profile" = "release" ]; then cargo_flags+=(--release); fi
if [ -z "${NO_ANTHROPIC:-}" ]; then cargo_flags+=(--features anthropic); fi
if [ -z "${NO_OPENAI:-}" ]; then cargo_flags+=(--features openai); fi
if [ -z "${NO_OCR:-}" ]; then cargo_flags+=(--features ocr); fi
(cd "$workspace" && CARGO_TARGET_DIR="$target_dir" cargo build -p reflex-app --bin reflex ${cargo_flags[@]+"${cargo_flags[@]}"})
engine="$target_dir/$profile/reflex"
[ -x "$engine" ] || { echo "bundle.sh: missing engine $engine" >&2; exit 1; }

swift build -c "$profile" --package-path "$crate/swift" --scratch-path "$swift_scratch"
shell="$swift_scratch/$profile/Reflex"
[ -x "$shell" ] || { echo "bundle.sh: missing shell $shell" >&2; exit 1; }

helper=""
if [ -z "${NO_SPEECH:-}" ]; then
    voice_scratch="$workspace/target/reflex-voice/swift"
    if "$workspace/crates/reflex-voice/scripts/build-helper.sh" "$voice_scratch"; then
        helper="$voice_scratch/release/reflex-voice-coreml"
    else
        echo "bundle.sh: the speech helper did not build; Reflex.app will report speech unavailable" >&2
    fi
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$workspace/Cargo.toml" | head -1)"
# The commit, for Copy diagnostics (empty outside a git checkout).
commit="$(git -C "$workspace" rev-parse --short HEAD 2>/dev/null || true)"
app="$out_dir/Reflex.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$shell" "$app/Contents/MacOS/ReflexShell"
# The app icon (regenerate with scripts/make-icon.sh).
cp "$crate/assets/AppIcon.icns" "$app/Contents/Resources/AppIcon.icns"
cp "$engine" "$app/Contents/MacOS/reflex"
if [ -n "$helper" ] && [ -x "$helper" ]; then
    cp "$helper" "$app/Contents/MacOS/reflex-voice-coreml"
fi

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleExecutable</key>
    <string>ReflexShell</string>
    <key>CFBundleIdentifier</key>
    <string>dev.reflex.app</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Reflex</string>
    <key>CFBundleDisplayName</key>
    <string>Reflex</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${version:-0.1.0}</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>ReflexCommit</key>
    <string>${commit}</string>
    <key>LSMinimumSystemVersion</key>
    <string>14.0</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
    <key>NSMicrophoneUsageDescription</key>
    <string>Reflex listens only while you hold the talk key, and turns speech into text on this Mac. Audio is not stored or sent anywhere.</string>
    <key>NSAccessibilityUsageDescription</key>
    <string>Reflex reads the windows of the app you are talking to and acts in it: clicks, keys and menu commands you asked for.</string>
    <key>NSAppleEventsUsageDescription</key>
    <string>Reflex asks apps to open documents and links you asked for.</string>
</dict>
</plist>
PLIST

plutil -lint "$app/Contents/Info.plist" >/dev/null
# Sign the inner executables first, then the bundle. Ad hoc by default
# (like Fixture.app). An ad-hoc app is identified by its code hash, so macOS
# drops its privacy grants (Accessibility, Input Monitoring) at every
# rebuild. Set SIGN_IDENTITY to a code-signing identity from
# `security find-identity -v -p codesigning` (its name or hash) to keep the
# grants across rebuilds. The identity is never written anywhere.
sign="${SIGN_IDENTITY:--}"
# HARDENED=1 signs with the hardened runtime, a secure timestamp and the
# microphone and Apple Events entitlements: what Apple's notary service
# needs. It is off by default so a development build is unchanged, and it
# needs a real identity (not ad hoc).
sign_args=(--force --sign "$sign")
if [ "${HARDENED:-0}" = 1 ]; then
    [ "$sign" != "-" ] || { echo "bundle.sh: HARDENED=1 needs SIGN_IDENTITY" >&2; exit 2; }
    sign_args+=(--options runtime --timestamp --entitlements "$(dirname "$0")/Reflex.entitlements")
fi
for bin in "$app/Contents/MacOS/reflex" "$app/Contents/MacOS/reflex-voice-coreml"; do
    if [ -e "$bin" ]; then codesign "${sign_args[@]}" "$bin"; fi
done
codesign "${sign_args[@]}" "$app"
echo "$app"
echo "bundle.sh: launch with: open \"$app\" (nothing was installed)" >&2
