#!/usr/bin/env zsh
# Opens the first run as a new person meets it, from the very first screen, to click through by
# hand: made-up mail in a folder of its own that's deleted when its window's app quits (Command-Q).
# Nothing typed there goes anywhere: an address, a password or an AI key is answered inside the app,
# no server is asked, no page opens, and nothing about this Mac changes. It never opens real mail or
# the installed app's folders.
#
#   ./scripts/try-onboarding.sh          builds this checkout first when it has changed
set -euo pipefail

cd "${0:A:h}/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/crypt-dev-target}"
KEPT="$HOME/.cache/crypt-dev/try-onboarding"
NOW="$(git rev-parse HEAD)$(git status --porcelain -- apps crates | shasum | cut -c1-8)"

if [[ ! -x "$KEPT/inbox" || "$(cat "$KEPT/built-from" 2>/dev/null)" != "$NOW" ]]; then
  echo "Building it first (a minute, or up to 15 when nothing is built yet)…"
  cargo build -q -p inbox-desktop
  mkdir -p "$KEPT"
  # A new file each time: macOS stops a program whose file is written over.
  cp "$CARGO_TARGET_DIR/debug/inbox" "$KEPT/inbox.new"
  mv -f "$KEPT/inbox.new" "$KEPT/inbox"
  echo "$NOW" > "$KEPT/built-from"
fi

OWN="$(mktemp -d "${TMPDIR:-/tmp}/aplos-try-onboarding.XXXXXX")"
trap 'rm -rf "$OWN"' EXIT
echo "Opening the onboarding from its first screen. It's a try-out: whatever you type goes nowhere, nobody"
echo "is signed in, and links to Google and others don't open. Any address and any 16 letters will do."
echo "Quit it with Command-Q when you're done."
env -u INBOX_REAL_PROFILE RUNE_DIRS_ROOT="$OWN/dirs" INBOX_PROFILE="$OWN/mail" INBOX_DEMO=1 INBOX_TRY_SETUP=1 MallocLargeCache=0 "$KEPT/inbox" 2>"$OWN/log" || { tail -5 "$OWN/log"; exit 1; }
