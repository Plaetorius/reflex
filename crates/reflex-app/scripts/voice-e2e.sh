#!/usr/bin/env bash
# Voice to action, end to end, in dry run: runs tests/voice_e2e.rs and shows
# its table (transcript, routine, outcome, key-up-to-decision time per
# phrase). The audio is made at test time with `say` in a temporary folder
# and never kept; the microphone is never opened; nothing is delivered to
# any app. Skips (with a line saying why) without the speech models or the
# speech helper.
#
# Usage: crates/reflex-app/scripts/voice-e2e.sh
set -euo pipefail
root="$(cd "$(dirname "$0")/../../.." && pwd)"
cd "$root"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/reflex-app}"
exec cargo test -p reflex-app --test voice_e2e -- --nocapture
