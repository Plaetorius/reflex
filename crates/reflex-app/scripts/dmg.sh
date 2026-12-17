#!/usr/bin/env bash
# Packs the Reflex.app that bundle.sh produced into a disk image:
#   target/reflex-app/Reflex-<version>.dmg
# holding Reflex.app and a link to /Applications, then prints its SHA-256.
#
# Usage: crates/reflex-app/scripts/dmg.sh
#   (run scripts/bundle.sh first; this script does not build)
#
# Environment:
#   APP_PATH=...        the app to pack (default: target/reflex-app/Reflex.app)
#   OUT_DIR=...         where the DMG goes (default: the app's folder)
#   SIGN_IDENTITY=...   a code-signing identity (name or hash, as for
#                       bundle.sh) to sign the DMG with. Unset: the DMG is
#                       not signed.
#   NOTARY_PROFILE=...  a keychain profile made with
#                       `xcrun notarytool store-credentials`. Set: the DMG is
#                       submitted for notarization, waited on and stapled.
#                       Unset: no notarization. Notarization also needs the
#                       app signed with a Developer ID and the hardened runtime.
# No identity, profile or account name is written anywhere.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
workspace="$(cd "$script_dir/../../.." && pwd)"
app="${APP_PATH:-$workspace/target/reflex-app/Reflex.app}"
app="${app%/}"

[ -d "$app" ] || { echo "dmg.sh: no app at $app (run scripts/bundle.sh first)" >&2; exit 1; }
plist="$app/Contents/Info.plist"
[ -f "$plist" ] || { echo "dmg.sh: $app has no Contents/Info.plist" >&2; exit 1; }

version="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist" 2>/dev/null || true)"
[ -n "$version" ] || { echo "dmg.sh: no CFBundleShortVersionString in $plist" >&2; exit 1; }
out_dir="${OUT_DIR:-$(dirname "$app")}"
mkdir -p "$out_dir"
dmg="$out_dir/Reflex-$version.dmg"

staging="$(mktemp -d "${TMPDIR:-/tmp}/reflex-dmg.XXXXXX")"
trap 'rm -rf "$staging"' EXIT
# ditto keeps the code signature, extended attributes and symlinks intact.
ditto "$app" "$staging/Reflex.app"
ln -s /Applications "$staging/Applications"

rm -f "$dmg"
hdiutil create -quiet -volname "Reflex $version" -srcfolder "$staging" \
    -fs HFS+ -format UDZO -ov "$dmg"

if [ -n "${SIGN_IDENTITY:-}" ]; then
    codesign --force --sign "$SIGN_IDENTITY" --timestamp "$dmg"
    echo "dmg.sh: DMG signed" >&2
else
    echo "dmg.sh: SIGN_IDENTITY not set; the DMG is NOT signed" >&2
fi

if [ -n "${NOTARY_PROFILE:-}" ]; then
    if [ -z "${SIGN_IDENTITY:-}" ]; then
        echo "dmg.sh: NOTARY_PROFILE needs SIGN_IDENTITY (a Developer ID); not notarizing" >&2
        exit 1
    fi
    if ! codesign -dv "$app" 2>&1 | grep -q 'flags=.*runtime'; then
        echo "dmg.sh: warning: the app is not signed with the hardened runtime (build with HARDENED=1); notarization will likely be refused" >&2
    fi
    xcrun notarytool submit "$dmg" --keychain-profile "$NOTARY_PROFILE" --wait
    xcrun stapler staple "$dmg"
    echo "dmg.sh: DMG notarized and stapled" >&2
else
    echo "dmg.sh: NOTARY_PROFILE not set; the DMG is NOT notarized (Gatekeeper will warn on other Macs)" >&2
fi

echo "$dmg"
echo "SHA-256: $(shasum -a 256 "$dmg" | cut -d' ' -f1)"
