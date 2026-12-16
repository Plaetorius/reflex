#!/usr/bin/env bash
# Builds the speech helper (reflex-voice-coreml, Swift + Core ML) in release.
#
# Usage: crates/reflex-voice/scripts/build-helper.sh [scratch-dir]
# Default scratch dir: <workspace>/target/reflex-voice/swift. The binary lands
# in <scratch-dir>/release/reflex-voice-coreml, which is where
# reflex_voice::locate::locate_helper looks in development. An app bundle
# copies it next to its executable (Contents/MacOS/).
#
# The first build fetches the FluidAudio Swift package (pinned in
# swift/Package.resolved) from GitHub; that is a build step, not run time.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$here/../.." && pwd)"
scratch="${1:-$root/target/reflex-voice/swift}"
swift build -c release --package-path "$here/swift" --scratch-path "$scratch"
echo "built: $scratch/release/reflex-voice-coreml"
