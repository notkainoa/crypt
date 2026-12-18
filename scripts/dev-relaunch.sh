#!/usr/bin/env zsh
# Rebuild inbox-desktop incrementally using the shared persistent Cargo target cache,
# quit any previous dev window, and launch the new one.
#
# Usage:
#   ./scripts/dev-relaunch.sh              # demo mailbox in ~/.cache/crypt-dev/profile
#   REAL=1 ./scripts/dev-relaunch.sh       # open real profile (only when explicitly requested)
#   ./scripts/dev-relaunch.sh /path/to/wt  # build from a specific worktree
set -euo pipefail

WT="${1:-$PWD}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/crypt-dev-target}"
PROFILE_DIR="${RUNE_DIRS_ROOT:-$HOME/.cache/crypt-dev/profile}"
BUILD_LOG="/tmp/crypt-dev-build.log"
APP_LOG="/tmp/crypt-dev.log"

cd "$WT"
start=$(date +%s)
if ! cargo build -p inbox-desktop >"$BUILD_LOG" 2>&1; then
  grep -E -A12 "^error" "$BUILD_LOG" | head -60 || tail -40 "$BUILD_LOG"
  echo "BUILD FAILED (old window left running; full log: $BUILD_LOG)"
  exit 1
fi
echo "build: $(( $(date +%s) - start ))s (target: $CARGO_TARGET_DIR)"

pkill -f "$CARGO_TARGET_DIR/debug/inbox" 2>/dev/null || true
sleep 0.3

# Pre-set MallocLargeCache=0 before launching so main.rs skips its macOS double-execve()
# of the debug binary while preserving any caller-supplied override.
export MallocLargeCache="${MallocLargeCache:-0}"

if [[ "${REAL:-0}" == "1" ]]; then
  pid=$(INBOX_REAL_PROFILE=1 python3 -c '
import os, subprocess, sys
with open(sys.argv[1], "wb") as log:
    p = subprocess.Popen([sys.argv[2]], stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
    print(p.pid)
' "$APP_LOG" "$CARGO_TARGET_DIR/debug/inbox")
else
  mkdir -p "$PROFILE_DIR"
  pid=$(RUNE_DIRS_ROOT="$PROFILE_DIR" INBOX_DEMO=1 python3 -c '
import os, subprocess, sys
with open(sys.argv[1], "wb") as log:
    p = subprocess.Popen([sys.argv[2]], stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
    print(p.pid)
' "$APP_LOG" "$CARGO_TARGET_DIR/debug/inbox")
fi
echo "launched pid $pid (log: $APP_LOG)"
