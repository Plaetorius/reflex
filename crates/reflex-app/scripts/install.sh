#!/usr/bin/env bash
# Installs Reflex.app into /Applications.
#
# Usage: crates/reflex-app/scripts/install.sh [--yes] [PATH]
#   PATH     a Reflex-<version>.dmg or a Reflex.app to install. Without it,
#            scripts/bundle.sh builds the app first (same environment
#            variables, SIGN_IDENTITY included).
#   --yes    replace an existing /Applications/Reflex.app without asking.
#
# Environment:
#   INSTALL_DIR=...  install somewhere else than /Applications.
#
# Only Reflex.app is replaced. Your settings, routes, history and logs in
# ~/Library/Application Support/Reflex, and anything in the Keychain, are
# never read, moved or deleted.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
workspace="$(cd "$script_dir/../../.." && pwd)"
install_dir="${INSTALL_DIR:-/Applications}"
dest="$install_dir/Reflex.app"

yes=""
src=""
for arg in "$@"; do
    case "$arg" in
        -y|--yes) yes=1 ;;
        -h|--help) sed -n '2,/^set -/p' "$0" | grep '^#' | sed 's/^# \{0,1\}//'; exit 0 ;;
        -*) echo "install.sh: unknown option $arg" >&2; exit 2 ;;
        *) [ -z "$src" ] || { echo "install.sh: one path only" >&2; exit 2; }; src="$arg" ;;
    esac
done

mount_point=""
cleanup() {
    if [ -n "$mount_point" ]; then
        hdiutil detach -quiet "$mount_point" 2>/dev/null || true
        rmdir "$mount_point" 2>/dev/null || true
    fi
}
trap cleanup EXIT

built_here=0
if [ -z "$src" ]; then
    built_here=1
    echo "install.sh: building Reflex.app with bundle.sh" >&2
    "$script_dir/bundle.sh" >&2
    app="$workspace/target/reflex-app/Reflex.app"
else
    src="${src%/}"
    case "$src" in
        *.dmg)
            [ -f "$src" ] || { echo "install.sh: no file $src" >&2; exit 1; }
            mount_point="$(mktemp -d "${TMPDIR:-/tmp}/reflex-install.XXXXXX")"
            hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mount_point" "$src"
            app="$mount_point/Reflex.app"
            ;;
        *.app) app="$src" ;;
        *) echo "install.sh: expected a .dmg or a .app, got $src" >&2; exit 2 ;;
    esac
fi
[ -f "$app/Contents/Info.plist" ] || { echo "install.sh: $app is not an app bundle" >&2; exit 1; }
[ -d "$install_dir" ] && [ -w "$install_dir" ] || {
    echo "install.sh: cannot write to $install_dir (an admin account can; or set INSTALL_DIR)" >&2
    exit 1
}

if [ -e "$dest" ]; then
    if pgrep -x ReflexShell >/dev/null 2>&1; then
        echo "install.sh: Reflex is running; quit it from the menu bar, then rerun" >&2
        exit 1
    fi
    if [ -z "$yes" ]; then
        if [ ! -t 0 ]; then
            echo "install.sh: $dest exists; rerun with --yes to replace it" >&2
            exit 1
        fi
        read -r -p "Replace the existing $dest? [y/N] " answer
        case "$answer" in y|Y|yes|YES) ;; *) echo "install.sh: nothing changed" >&2; exit 1 ;; esac
    fi
    rm -rf "$dest"
fi

ditto "$app" "$dest"
# Only an app this script built itself skips the quarantine prompt. A .dmg
# or .app that was handed in keeps its quarantine mark, so Gatekeeper still
# checks it at first launch.
if [ "$built_here" = 1 ]; then
    xattr -dr com.apple.quarantine "$dest" 2>/dev/null || true
fi

version="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$dest/Contents/Info.plist" 2>/dev/null || echo '?')"
cat <<EOF
Installed Reflex $version at $dest
Your data in ~/Library/Application Support/Reflex was not touched.

Start it:  open "$dest"
Then grant, in System Settings > Privacy & Security:
  - Accessibility     (required: Reflex reads and acts in the front app)
  - Input Monitoring  (for the hold-to-talk key)
  - Microphone        (for speech; asked the first time you talk)
The command field (Option+Space) needs no permission.
An ad-hoc signed build (no SIGN_IDENTITY) loses these grants at every
reinstall: remove Reflex from each list and add it again.
To start at login: System Settings > General > Login Items > add Reflex.
EOF
