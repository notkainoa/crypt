#!/bin/bash
# Build Aplos Mail, sign it and install it as /Applications/Aplos Mail.app: the app for real mail.
# If it was running, it is quit first (which saves the open draft) and opened again after.
#
#   ./scripts/install-app.sh              build this checkout and install it
#   ./scripts/install-app.sh --rollback   put the previously installed build back
#
# Signing uses the "Developer ID Application" certificate in this Mac's keychain, so every build is
# the same app to macOS and the keychain never asks again. Nothing about it is kept in the repo.
# For trying a change on the demo mailbox instead, use ./scripts/dev-relaunch.sh.
set -euo pipefail
export LC_ALL=C

name="Aplos Mail"
id=me.kainoa.aplos
app="/Applications/$name.app"
previous="$HOME/.cache/aplos-mail/previous/$name.app"
binary="$app/Contents/MacOS/inbox"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/crypt-dev-target}"

die() { printf '%s\n' "$*" >&2; exit 1; }
# The first line of what an installed build says about itself.
version_of() { local said; said=$("$1" --version); printf '%s\n' "${said%%$'\n'*}"; }
[ "$(uname -s)" = Darwin ] || die 'This installs the Mac app; it needs macOS.'
cd "$(dirname "$0")/.."

# Processes of the installed app, by its exact path: the window's, or its background service's.
running() {
    ps -axo pid=,command= | awk -v bin="$binary" -v kind="$1" '
        { pid = $1; sub(/^ *[0-9]+ /, "") }
        index($0, bin) == 1 {
            rest = substr($0, length(bin) + 1)
            if (rest != "" && rest !~ /^ /) next
            serve = rest ~ /--serve/
            if ((kind == "service") == (serve != 0)) print pid
        }'
}
wait_gone() {
    for _ in $(seq 1 100); do [ -n "$(running "$1")" ] || return 0; sleep 0.1; done
    return 1
}
# Swap the bundle at $1 in for the installed one, which becomes the rollback copy.
swap_in() {
    local new=$1 was_open=no pids pid aside="$previous.old"
    if [ -n "$(running window)" ]; then
        was_open=yes
        osascript -e "tell application id \"$id\" to quit" >/dev/null 2>&1 || true
        wait_gone window || die "$name didn't quit, so nothing was changed. Close it, then run this again."
    fi
    # The background service would keep running the old build otherwise.
    # (Asked again and again: its keeper may start one just then.)
    for _ in $(seq 1 100); do
        pids=$(running service)
        [ -n "$pids" ] || break
        for pid in $pids; do kill -TERM "$pid" 2>/dev/null || true; done
        sleep 0.1
    done
    wait_gone service || die "$name's background service didn't stop, so nothing was changed."
    mkdir -p "$(dirname "$previous")"
    rm -rf "$aside"
    if [ -d "$app" ]; then mv "$app" "$aside"; fi
    if ! mv "$new" "$app"; then
        [ ! -d "$aside" ] || mv "$aside" "$app"
        die 'The new build could not be put in place; the old one is back.'
    fi
    if [ -d "$aside" ]; then rm -rf "$previous"; mv "$aside" "$previous"; fi
    if [ "$was_open" = yes ]; then open -g "$app"; echo "$name is open again."; else echo "Open it with: open -a \"$name\""; fi
}

stage=$(mktemp -d "/Applications/.aplos-install.XXXXXX")
trap 'rm -rf "$stage"' EXIT

case "${1:-}" in
    --rollback)
        [ -d "$previous" ] || die 'There is no earlier build to go back to.'
        ditto "$previous" "$stage/$name.app"
        swap_in "$stage/$name.app"
        echo "Back on the build before: $(version_of "$binary")"
        exit 0 ;;
    '') ;;
    *) die 'usage: scripts/install-app.sh [--rollback]' ;;
esac

identity=$(security find-identity -v -p codesigning | awk '/"Developer ID Application: / {print; exit}')
[ -n "$identity" ] || die 'No "Developer ID Application" certificate in this keychain, so the app could not open real mail.'
certificate=$(awk '{print $2}' <<< "$identity")
APLOS_TEAM_ID=$(sed -E 's/.*\(([A-Z0-9]{10})\)".*/\1/' <<< "$identity")
[[ $APLOS_TEAM_ID =~ ^[A-Z0-9]{10}$ ]] || die 'The certificate names no team.'
export APLOS_TEAM_ID

started=$SECONDS
# No `lab` feature: this build has no test mode, and it opens your own mail and nothing else.
log="${TMPDIR:-/tmp}/aplos-install-build.log"
echo 'Building. The first time this can take 10 minutes, later ones are much quicker.'
# A dot every ten seconds: nothing else is written until it's done.
(while sleep 10; do printf .; done) & dots=$!
# (Waited for, or bash says "Terminated" in the middle of the good news.)
stop_dots() { kill "$dots" 2>/dev/null || true; wait "$dots" 2>/dev/null || true; }
trap 'stop_dots; rm -rf "$stage"' EXIT
if ! cargo build --locked --profile daily --no-default-features -p inbox-desktop -p inboxctl >"$log" 2>&1; then
    echo
    grep -E -A12 '^error' "$log" | head -60 || tail -40 "$log"
    die "The build failed, so nothing was changed. Full log: $log"
fi
stop_dots
echo
echo "Built in $((SECONDS - started))s"

bundle="$stage/$name.app"
out="$CARGO_TARGET_DIR/daily"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Helpers" "$bundle/Contents/Resources"
install -m 755 "$out/inbox" "$out/inbox-network-path" "$bundle/Contents/MacOS/"
install -m 755 "$out/inboxctl" "$out/inbox-network-path" "$bundle/Contents/Helpers/"
# Asks Apple Intelligence. Without the Swift tools the build has none, and Settings › AI says so.
# (Beside inboxctl too, which can run the engine itself.)
apple_ai="$bundle/Contents/MacOS/inbox-apple-ai"
if [ -f "$out/inbox-apple-ai" ]; then install -m 755 "$out/inbox-apple-ai" "$bundle/Contents/MacOS/"; install -m 755 "$out/inbox-apple-ai" "$bundle/Contents/Helpers/"; else echo 'Note: this build has no Apple Intelligence (its helper did not compile; the log says why).'; fi

icon=apps/desktop/assets/Aplos.png
mkdir "$stage/Aplos.iconset"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$icon" --out "$stage/Aplos.iconset/icon_${size}x${size}.png" >/dev/null
    sips -z $((size * 2)) $((size * 2)) "$icon" --out "$stage/Aplos.iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$stage/Aplos.iconset" -o "$bundle/Contents/Resources/Aplos.icns"

commit=$(git rev-parse HEAD)
[ -z "$(git status --porcelain)" ] || commit=$commit-dirty
version=$(cargo metadata --locked --no-deps --format-version 1 \
    | python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"]=="inbox-desktop"))')
python3 - "$bundle/Contents/Info.plist" "$name" "$id" "$version" "$(git rev-list --count HEAD)" "$commit" <<'PY'
import plistlib, sys
path, name, app_id, version, build, commit = sys.argv[1:]
with open(path, "wb") as f:
    plistlib.dump(dict(
        CFBundleInfoDictionaryVersion="6.0", CFBundlePackageType="APPL",
        CFBundleExecutable="inbox", CFBundleIdentifier=app_id,
        CFBundleName=name, CFBundleDisplayName=name, CFBundleIconFile="Aplos",
        CFBundleVersion=build, CFBundleShortVersionString=version, InboxGitCommit=commit,
        LSMinimumSystemVersion="13.0", NSHighResolutionCapable=True,
        LSApplicationCategoryType="public.app-category.productivity",
        # mailto: only. The `inbox:` invitation links stay Crypt's while both are installed; an
        # invitation can still be pasted.
        CFBundleURLTypes=[dict(CFBundleURLName="Email Address URL", CFBundleURLSchemes=["mailto"], CFBundleTypeRole="Editor")],
        NSLocalNetworkUsageDescription=f"{name} connects to mail servers on your local network when one of your accounts uses one.",
        NSContactsUsageDescription=f"{name} shows the pictures you've set for people in Contacts beside their messages.",
        # The app sets this itself and relaunches once when it is missing (main.rs).
        LSEnvironment=dict(MallocLargeCache="0"),
    ), f)
PY

mail=$(sed "s/@TEAM@/$APLOS_TEAM_ID/" scripts/aplos-mail.req)
monitor="${mail%% and (identifier*} and identifier \"$id.network-path\""
sign() { codesign --force --sign "$certificate" --identifier "$2" --options runtime --timestamp=none -r="designated => $3" "$1" 2>/dev/null || die "Could not sign $1"; }
# Inside out.
sign "$bundle/Contents/Helpers/inbox-network-path" "$id.network-path" "$monitor"
sign "$bundle/Contents/MacOS/inbox-network-path" "$id.network-path" "$monitor"
if [ -f "$apple_ai" ]; then
    for copy in "$apple_ai" "$bundle/Contents/Helpers/inbox-apple-ai"; do sign "$copy" "$id.apple-ai" "${mail%% and (identifier*} and identifier \"$id.apple-ai\""; done
fi
sign "$bundle/Contents/Helpers/inboxctl" "$id.inboxctl" "$mail"
sign "$bundle" "$id" "$mail"
codesign --verify --deep --strict "$bundle" || die 'The signature does not verify; nothing was installed.'
# The app's own launch check, before it replaces a working build. --version opens nothing.
said=$("$bundle/Contents/MacOS/inbox" --version)
grep -q '^real profile: may open it' <<< "$said" || die 'This build would refuse to open real mail; nothing was installed.'

swap_in "$bundle"
echo "Installed: $(version_of "$binary")"
