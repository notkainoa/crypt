#!/bin/bash
# Checks that a build opens an existing profile without losing anything, before it is installed.
#
#   scripts/check-migration.sh PROFILE_DIR INBOX_APP|INBOXCTL
#   scripts/check-migration.sh --install-plan PROFILE_DIR [INBOX_APP]
#
# PROFILE_DIR is a profile folder (the one holding inbox.sqlite), e.g.
# "~/Library/Application Support/me.kainoa.aplos/profile". The second argument is the build to
# try: a Crypt.app (its Contents/Helpers/inboxctl is used) or an inboxctl binary.
#
# The profile given is never touched: the script refuses while anything has it open, copies its
# files as they are into a private (0700) temporary folder, makes a clean copy from that with
# VACUUM INTO, and opens only the clean copy with the build's inboxctl ("directory": the engine
# opens the profile for writing, which runs its migrations, with automatic sync off, so nothing
# reaches the network). It prints the schema version and its oldest reader, integrity_check, and
# every table's rows before and after, and checks that the profile's files are byte-identical at
# the end.
#
# Each table's kind comes from the build being checked: after it has opened the copy, the same
# build's `inboxctl schema` (read-only, engine round 5; docs/engine.md, "Tables by kind") names
# every table derived, mail, state, precious or unknown. Derived never fails, with its change
# printed; mail, state and precious fail on any loss; a table the build itself calls unknown
# fails. A build too old to have the command falls back to the two lists below (MAIN fails on
# loss, DERIVED never), and a table in neither fails ("unknown table: classify it"), so a new
# table can't slip through unexamined.
#
# --install-plan prints the exact commands to back the profile up before installing and to put
# it back for an older build, and changes nothing.
#
# Exit status: 0 nothing lost; 1 something lost or broken (a main table shrank or vanished, an
# unknown table, integrity_check failed, the schema went backwards, or the tables changed but the
# schema version didn't, against the profile before or against the version's recorded shape) or
# the build refused the copy; 2 bad arguments or the profile is open;
# 3 the given profile changed (never expected).
set -euo pipefail
export LC_ALL=C

die() { printf '%s\n' "$*" >&2; exit 2; }
plan=no
if [ "${1:-}" = --install-plan ]; then plan=yes; shift; fi
if [ "$plan" = yes ]; then
    [ $# -ge 1 ] && [ $# -le 2 ] || die "usage: scripts/check-migration.sh --install-plan PROFILE_DIR [INBOX_APP]"
else
    [ $# -eq 2 ] || die "usage: scripts/check-migration.sh PROFILE_DIR INBOX_APP|INBOXCTL (or --install-plan PROFILE_DIR [INBOX_APP])"
fi
command -v sqlite3 >/dev/null || die "sqlite3 is needed (it comes with macOS)"
[ -d "$1" ] || die "no such folder: $1"
src=$(cd "$1" && pwd)
db="$src/inbox.sqlite"
[ -f "$db" ] || die "no inbox.sqlite in $src: not a profile folder"

# The tables that hold the person's mail and work: the mail and its structure, drafts, the outbox
# and every queued or undoable action, accounts and their settings, and the person's own choices
# (bundles they filed, senders whose pictures they show, folders they assigned). Any loss fails.
MAIN="
accounts google_accounts imap_accounts smtp_settings send_as send_as_signature modify_grant
pending_credential role_override write_policy write_folder image_sender filing profile
schema_compat
entries conversations memberships parts recipients collections invites mime_descriptor
thread_alias retired_google_label
compose_draft compose_headers draft_saved draft_continues draft_cleanup
submission ops patches local_actions local_fields write_group write_job write_patch move_witness
server_attachment
sender_signal adaptive_dismissal pinned_conversation watched_conversation filing_override
"

# Derived tables: rebuilt from the mail, the server or the clock, so a build may prune or rebuild
# them when it opens the profile without anything being lost (round 4's people completion left
# out the person's own addresses and list senders: correspondent 265 -> 255 on a real profile).
# Until the engine's declared list is on main this is kept here; then replace it with the
# engine's own list (the inboxctl command docs/engine.md names for derived tables, engine
# round 5), and keep MAIN and the "unknown table" check as they are.
DERIVED="
correspondent correspondent_sent correspondent_term people_version
mail_fts mail_fts_config mail_fts_data mail_fts_docsize mail_fts_idx search_index search_dirty
entry_fts entry_fts_config entry_fts_content entry_fts_data entry_fts_docsize entry_fts_idx
scope_slot scope_tally slot_change entry_tally current_scope
projection_dirty projection_rev projection_schema projection_zone
mail_signals part_cut part_size_estimate imap_snippet attachment_cache fresh_old
arrival arrival_base discarded_draft
checkpoints account_check_time account_sync_time inventory_estimate server_scan
google_seen google_budget google_cooldown google_warm google_warm_skip google_replica_migration
imap_signin_needed send_as_refresh send_check_floor send_verified smtp_size
draft_migration demo
"

# Each schema version's tables as the build that made the version wrote them (taken from a profile
# that build had just made). A build that writes another table under the same number has changed
# the shape without saying so: older builds that know the number don't expect it. Only tables
# beyond the record count (some tables are made only when an account needs them). Add a line for
# each new version, from a profile its own build made: `inboxctl --profile P schema`.
SHAPE_4="
account_check_time account_sync_time accounts arrival arrival_base attachment_cache checkpoints
collections compose_draft compose_headers conversations correspondent correspondent_sent
correspondent_term current_scope demo discarded_draft draft_cleanup draft_continues
draft_migration draft_saved entries entry_tally filing fresh_old google_accounts google_budget
google_cooldown google_replica_migration google_seen google_warm google_warm_skip image_sender
imap_accounts imap_signin_needed imap_snippet inventory_estimate invites local_actions
local_fields mail_fts mail_fts_config mail_fts_data mail_fts_docsize mail_fts_idx mail_signals
memberships mime_descriptor modify_grant move_witness ops part_cut part_size_estimate parts
patches pending_credential people_version profile projection_dirty projection_rev
projection_schema projection_zone recipients retired_google_label role_override schema_compat
scope_slot scope_tally search_dirty search_index send_as send_as_refresh send_as_signature
send_check_floor send_verified server_attachment server_scan slot_change smtp_settings smtp_size
submission thread_alias write_folder write_group write_job write_patch write_policy
"
# Engine round 6 (schema 6), from a profile its own build had just made (91 tables).
SHAPE_6="
account_check_time account_sync_time accounts arrival arrival_base attachment_cache checkpoints
collections compose_draft compose_headers conversations correspondent correspondent_sent
correspondent_term current_scope demo discarded_draft draft_cleanup draft_continues
draft_migration draft_saved entries entry_tally filing fresh_old google_accounts google_budget
google_cooldown google_replica_migration google_seen google_warm google_warm_skip image_sender
imap_accounts imap_signin_needed imap_snippet inventory_estimate invites label_color label_undo
local_actions local_fields mail_fts mail_fts_config mail_fts_data mail_fts_docsize mail_fts_idx
mail_signals memberships mime_descriptor modify_grant move_witness ops part_cut
part_size_estimate parts patches pending_credential people_version profile profile_repair
projection_dirty projection_rev projection_schema projection_zone recipients
retired_google_label role_override schema_compat scope_slot scope_tally search_dirty
search_index send_as send_as_refresh send_as_signature send_check_floor send_verified
server_attachment server_scan slot_change smtp_settings smtp_size submission thread_alias
unsubscribed write_folder write_group write_job write_patch write_policy
"
# Engine round 7 (schema 7), from a profile its own build had just made (93 tables; inventory_estimate, made when an account first syncs, added: that profile had none).
SHAPE_7="
account_check_time account_sync_time accounts arrival arrival_base attachment_cache checkpoints
collections compose_draft compose_headers conversations correspondent correspondent_sent
correspondent_term current_scope demo discarded_draft draft_cleanup draft_continues
draft_migration draft_saved entries entry_tally filing fresh_old google_accounts google_budget
google_cooldown google_replica_migration google_seen google_warm google_warm_skip image_sender
imap_accounts imap_signin_needed imap_snippet inventory_estimate invites label_color label_undo local_actions
local_fields mail_auth mail_fts mail_fts_config mail_fts_data mail_fts_docsize mail_fts_idx
mail_markup mail_signals markup_scan memberships mime_descriptor modify_grant move_witness ops
part_cut part_size_estimate parts patches pending_credential people_version profile
profile_repair projection_dirty projection_rev projection_schema projection_zone recipients
retired_google_label role_override schema_compat scope_slot scope_tally search_dirty
search_index send_as send_as_refresh send_as_signature send_check_floor send_verified
server_attachment server_scan slot_change smtp_settings smtp_size submission thread_alias
unsubscribed write_folder write_group write_job write_patch write_policy
"
# Engine round 8 (schema 8): schema 7's plus draft_remote and google_clients, both precious;
# read from a Gmail stand-in profile main's build had just made and synced (96 tables).
SHAPE_8="
account_check_time account_sync_time accounts arrival arrival_base attachment_cache checkpoints
collections compose_draft compose_headers conversations correspondent correspondent_sent
correspondent_term current_scope demo discarded_draft draft_cleanup draft_continues
draft_migration draft_remote draft_saved entries entry_tally filing fresh_old google_accounts
google_budget google_clients google_cooldown google_replica_migration google_seen google_warm
google_warm_skip image_sender imap_accounts imap_signin_needed imap_snippet inventory_estimate
invites label_color label_undo local_actions local_fields mail_auth mail_fts mail_fts_config
mail_fts_data mail_fts_docsize mail_fts_idx mail_markup mail_signals markup_scan memberships
mime_descriptor modify_grant move_witness ops part_cut part_size_estimate parts patches
pending_credential people_version profile profile_repair projection_dirty projection_rev
projection_schema projection_zone recipients retired_google_label role_override schema_compat
scope_slot scope_tally search_dirty search_index send_as send_as_refresh send_as_signature
send_check_floor send_verified server_attachment server_scan slot_change smtp_settings
smtp_size submission thread_alias unsubscribed write_folder write_group write_job write_patch
write_policy
"
# Engine rounds 9-10 (schema 9): read from a Gmail stand-in profile main's build had just made and
# synced, with the tables the build's own inboxctl schema declares that the profile hadn't made yet
# (98 tables).
SHAPE_9="
account_check_time account_sync_time accounts arrival arrival_base attachment_cache checkpoints
collections compose_draft compose_headers conversations correspondent correspondent_sent
correspondent_term current_scope demo discarded_draft draft_cleanup draft_continues
draft_migration draft_remote draft_saved entries entry_tally filing fresh_old google_accounts
google_adoption google_budget google_clients google_cooldown google_replica_migration
google_revoke_offer google_seen google_warm google_warm_skip image_sender imap_accounts
imap_signin_needed imap_snippet inventory_estimate invites label_color label_undo local_actions
local_fields mail_auth mail_fts mail_fts_config mail_fts_data mail_fts_docsize mail_fts_idx
mail_markup mail_signals markup_scan memberships mime_descriptor modify_grant move_witness ops
part_cut part_size_estimate parts patches pending_credential people_version profile
profile_repair projection_dirty projection_rev projection_schema projection_zone recipients
retired_google_label role_override schema_compat scope_slot scope_tally search_dirty
search_index send_as send_as_refresh send_as_signature send_check_floor send_verified
server_attachment server_scan slot_change smtp_settings smtp_size submission thread_alias
unsubscribed write_folder write_group write_job write_patch write_policy
"
# Engine round 11 (schema 10, snoozes): read from a Gmail stand-in profile main's build had just made
# and synced, the same list the build's own inboxctl schema declares (99 tables).
SHAPE_10="
account_check_time account_sync_time accounts arrival arrival_base attachment_cache checkpoints
collections compose_draft compose_headers conversations correspondent correspondent_sent
correspondent_term current_scope demo discarded_draft draft_cleanup draft_continues
draft_migration draft_remote draft_saved entries entry_tally filing fresh_old google_accounts
google_adoption google_budget google_clients google_cooldown google_replica_migration
google_revoke_offer google_seen google_warm google_warm_skip image_sender imap_accounts
imap_signin_needed imap_snippet inventory_estimate invites label_color label_undo local_actions
local_fields mail_auth mail_fts mail_fts_config mail_fts_data mail_fts_docsize mail_fts_idx
mail_markup mail_signals markup_scan memberships mime_descriptor modify_grant move_witness ops
part_cut part_size_estimate parts patches pending_credential people_version profile
profile_repair projection_dirty projection_rev projection_schema projection_zone recipients
retired_google_label role_override schema_compat scope_slot scope_tally search_dirty
search_index send_as send_as_refresh send_as_signature send_check_floor send_verified
server_attachment server_scan slot_change smtp_settings smtp_size snoozes submission
thread_alias unsubscribed write_folder write_group write_job write_patch write_policy
"
# Engine round 12 (schema 13): read from a Gmail stand-in profile main's build had just made and
# synced, with the tables the build's own inboxctl schema declares that it hadn't made yet (104 tables).
SHAPE_13="
account_check_time account_sync_time accounts arrival arrival_base attachment_cache checkpoints
collections compose_draft compose_headers conversations correspondent correspondent_sent
correspondent_term current_scope default_from demo discarded_draft draft_cleanup
draft_continues draft_migration draft_remote draft_saved entries entry_problem entry_tally
filing fresh_old google_accounts google_adoption google_budget google_clients google_cooldown
google_replica_migration google_revoke_offer google_seen google_warm google_warm_skip
identity_check identity_seen image_sender imap_accounts imap_signin_needed imap_snippet
inventory_estimate invites label_color label_undo local_actions local_fields mail_auth mail_fts
mail_fts_config mail_fts_data mail_fts_docsize mail_fts_idx mail_markup mail_signals
markup_scan memberships mime_descriptor modify_grant move_witness ops part_cut
part_size_estimate parts patches pending_credential people_version profile profile_repair
projection_dirty projection_rev projection_schema projection_zone provider_count recipients
retired_google_label role_override schema_compat scope_slot scope_tally search_dirty
search_index send_as send_as_refresh send_as_signature send_check_floor send_verified
server_attachment server_scan slot_change smtp_settings smtp_size snoozes submission
thread_alias unsubscribed write_folder write_group write_job write_patch write_policy
"
shape_of() { case "$1" in 4) echo "$SHAPE_4" ;; 6) echo "$SHAPE_6" ;; 7) echo "$SHAPE_7" ;; 8) echo "$SHAPE_8" ;; 9) echo "$SHAPE_9" ;; 10) echo "$SHAPE_10" ;; 13) echo "$SHAPE_13" ;; *) echo "" ;; esac; }

in_list() { case " $(echo $2) " in *" $1 "*) return 0 ;; esac; return 1; }

# Refuse while the app, inboxctl or anything else has the profile open: a copy taken then could
# be torn, and the check must not race a writer.
open_by=$(lsof -t -- "$db" "$db-wal" "$src/owner.lock" 2>/dev/null | sort -u | tr '\n' ' ' || true)

if [ "$plan" = yes ]; then
    # Read-only, on a temporary copy, for the schema numbers only.
    peek=$(mktemp -d "${TMPDIR:-/tmp}/inbox-plan.XXXXXX"); chmod 700 "$peek"; trap 'rm -rf "$peek"' EXIT
    cp -p "$db" "$peek/"; for x in wal shm; do if [ -f "$db-$x" ]; then cp -p "$db-$x" "$peek/"; fi; done
    version=$(sqlite3 "$peek/inbox.sqlite" "PRAGMA user_version")
    reader=$(sqlite3 "$peek/inbox.sqlite" "SELECT min_reader FROM schema_compat" 2>/dev/null || echo none)
    data=$(dirname "$src")
    stamp=$(date +%Y-%m-%d-%H%M)
    backup="$data/profile-backup-$stamp-schema$version"
    sq() { printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"; }
    echo "# Install plan for $src (schema $version, oldest reader $reader)."
    [ -z "$open_by" ] || echo "# The profile is open now (process ${open_by% }): quit Crypt and any inboxctl first."
    echo "# Nothing below has been run. Copy and run each block yourself, in order."
    echo
    echo "# 1. Quit Crypt and make sure nothing holds the profile (no output from lsof):"
    echo "osascript -e 'quit app id \"me.kainoa.aplos\"'"
    echo "lsof -- $(sq "$db") $(sq "$src/owner.lock")"
    echo
    echo "# 2. Back the profile up, whole, beside it (the mail, drafts and the write-ahead log):"
    echo "ditto $(sq "$src") $(sq "$backup")"
    echo "sqlite3 $(sq "$backup/inbox.sqlite") 'PRAGMA integrity_check'   # must print: ok"
    echo
    echo "# 3. Check the new build against it, then install it:"
    echo "scripts/check-migration.sh $(sq "$src") $(sq "${2:-/path/to/new/Crypt.app}")"
    echo
    echo "# To go back to the build you had (only if you need to): quit Crypt, set the opened"
    echo "# profile aside (it's kept, never deleted), put the backup in its place, open the older build."
    echo "osascript -e 'quit app id \"me.kainoa.aplos\"'"
    echo "mv $(sq "$src") $(sq "$data/profile-after-$stamp")"
    echo "ditto $(sq "$backup") $(sq "$src")"
    echo "# Mail that arrived after the backup is fetched again from the server. Drafts written"
    echo "# after it are in the set-aside profile, not in the restored one."
    exit 0
fi
[ -z "$open_by" ] || die "the profile is open (process ${open_by% }): quit Crypt and any inboxctl first"

ctl=$2
build="an inboxctl binary (not a bundle: no build number)"
if [ -d "$ctl" ]; then
    plist="$ctl/Contents/Info.plist"
    build="$(plutil -extract CFBundleShortVersionString raw "$plist" 2>/dev/null || echo '?') ($(plutil -extract CFBundleVersion raw "$plist" 2>/dev/null || echo '?')) · $(plutil -extract InboxGitCommit raw "$plist" 2>/dev/null | cut -c1-7 || echo '?'), $ctl"
    ctl="$ctl/Contents/Helpers/inboxctl"
fi
[ -x "$ctl" ] || die "no inboxctl at $ctl"

fingerprint() {
    (cd "$src" && ls -la && find . -type f -exec shasum -a 256 {} + | sort -k2)
}
before_print=$(fingerprint)

tmp=$(mktemp -d "${TMPDIR:-/tmp}/inbox-migration.XXXXXX")
chmod 700 "$tmp"
trap 'rm -rf "$tmp"' EXIT
mkdir -m 700 "$tmp/raw" "$tmp/copy"

# The files as they are (a closed profile has at most a leftover write-ahead log), then a clean,
# self-contained copy made from them; only the copies are ever opened.
cp -p "$db" "$tmp/raw/"
for x in wal shm; do
    if [ -f "$db-$x" ]; then cp -p "$db-$x" "$tmp/raw/"; fi
done
sqlite3 "$tmp/raw/inbox.sqlite" "VACUUM INTO '$tmp/copy/inbox.sqlite'"
rm -rf "$tmp/raw"
# The profile's other files (drafts kept beside the mail, a test profile's credential files),
# never its lock.
for f in "$src"/*; do
    case "$(basename "$f")" in
        inbox.sqlite|inbox.sqlite-wal|inbox.sqlite-shm|owner.lock) ;;
        *) cp -Rp "$f" "$tmp/copy/" ;;
    esac
done
chmod -R go-rwx "$tmp/copy"

q() { sqlite3 "$tmp/copy/inbox.sqlite" "$1"; }

# "name count" for every table (SQLite's own aside), into the file named.
counts() {
    : > "$1"
    for t in $(q "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name"); do
        printf '%s %s\n' "$t" "$(q "SELECT count(*) FROM \"$t\"")" >> "$1"
    done
}

schema_before=$(q "PRAGMA user_version")
reader_before=$(q "SELECT min_reader FROM schema_compat" 2>/dev/null || echo none)
integrity_before=$(q "PRAGMA integrity_check" | tr '\n' ' ')
counts "$tmp/before"
fixture=$(q "SELECT fixture FROM profile" 2>/dev/null || echo 0)

echo "profile   $src"
echo "build     $build"
echo "inboxctl  $ctl"
if [ -f "$src/last-opened-by.txt" ]; then echo "opened by $(head -1 "$src/last-opened-by.txt")"; fi
echo "before    schema $schema_before, oldest reader $reader_before, integrity: ${integrity_before% }"

flag=()
[ "$fixture" = 1 ] && flag=(--fixture)
opened=0
# The copy is a copy by the engine's rule (round 11: a database opened from another folder than it
# was last started from): directory and schema still work on it and migrate it, but it can make no
# credential call and reach no server (apps/inboxctl/tests/credential_calls.rs proves both commands;
# Mac round 15 ran this script with no network and a counting stand-in: 0 calls).
if ! out=$("$ctl" --profile "$tmp/copy" ${flag[@]+"${flag[@]}"} directory 2>&1); then
    opened=1
fi

# The build's own kinds for the opened copy (read-only, no lock); none from an older build.
kinds="$tmp/kinds"
if "$ctl" --profile "$tmp/copy" schema > "$tmp/schema.out" 2>/dev/null && grep -q '^table=' "$tmp/schema.out"; then
    sed -n 's/^table=\([^ ]*\) kind=\([a-z]*\).*/\1 \2/p' "$tmp/schema.out" > "$kinds"
    kinds_from="the build's own (inboxctl schema: $(head -1 "$tmp/schema.out"))"
else
    : > "$kinds"
    kinds_from="the script's lists (this build has no inboxctl schema)"
fi
kind_of() { awk -v t="$1" '$1 == t {print $2}' "$kinds"; }

schema_after=$(q "PRAGMA user_version")
reader_after=$(q "SELECT min_reader FROM schema_compat" 2>/dev/null || echo none)
integrity_after=$(q "PRAGMA integrity_check" | tr '\n' ' ')
counts "$tmp/after"
echo "after     schema $schema_after, oldest reader $reader_after, integrity: ${integrity_after% }"
echo "kinds     $kinds_from"

status=0
if [ "$opened" != 0 ]; then
    echo "REFUSED   the build couldn't open the copy:"
    printf '%s\n' "$out" | sed 's/^/          /' | head -5
    status=1
fi
[ "${integrity_before% }" = ok ] || { echo "LOSS      integrity_check failed before opening"; status=1; }
[ "${integrity_after% }" = ok ] || { echo "LOSS      integrity_check failed after opening"; status=1; }
[ "$schema_after" -ge "$schema_before" ] || { echo "LOSS      the schema went back from $schema_before to $schema_after"; status=1; }

# The shape: tables added or gone. A change in it must come with a new schema version.
added=$(comm -13 <(cut -d' ' -f1 "$tmp/before") <(cut -d' ' -f1 "$tmp/after") | tr '\n' ' ')
gone=$(comm -23 <(cut -d' ' -f1 "$tmp/before") <(cut -d' ' -f1 "$tmp/after") | tr '\n' ' ')
if { [ -n "$added" ] || [ -n "$gone" ]; } && [ "$schema_after" = "$schema_before" ]; then
    shape="$(for t in $added; do printf '+%s ' "$t"; done)$(for t in $gone; do printf -- '-%s ' "$t"; done)"
    echo "UNMARKED  the shape changed (${shape% }) but the schema stayed $schema_before"
    status=1
fi
recorded=$(shape_of "$schema_after")
if [ -n "$recorded" ]; then
    extra=""
    for t in $(cut -d' ' -f1 "$tmp/after"); do in_list "$t" "$recorded" || extra="$extra +$t"; done
    if [ -n "$extra" ]; then
        echo "UNMARKED  schema $schema_after's recorded tables don't have$extra: this build changed the shape without a new schema version"
        status=1
    fi
fi

printf '\n%-26s %-9s %10s %10s\n' table kind before after
for t in $(cut -d' ' -f1 "$tmp/before" "$tmp/after" | sort -u); do
    n=$(awk -v t="$t" '$1 == t {print $2}' "$tmp/before")
    m=$(awk -v t="$t" '$1 == t {print $2}' "$tmp/after")
    k=$(kind_of "$t")
    if [ -z "$k" ]; then
        # Not in the build's list (an older build, a table it has dropped, or a search index's
        # own shadow tables, which it doesn't list): the script's lists.
        if in_list "$t" "$MAIN"; then k="main*"; elif in_list "$t" "$DERIVED"; then k="derived*"; else k="?"; fi
    fi
    case "$k" in
        derived|derived\*)
            mark=""
            if [ -n "$n" ] && [ -n "$m" ] && [ "$m" != "$n" ]; then mark="  ($((m - n)))"; fi
            [ -n "$n" ] || n="-"
            [ -n "$m" ] || m="gone"
            ;;
        mail|state|precious|main\*)
            mark=""
            if [ -z "$m" ]; then m="gone"; mark="  LOSS"; status=1
            elif [ -z "$n" ]; then n="-"; mark="  new"
            elif [ "$m" -lt "$n" ]; then mark="  LOSS"; status=1
            fi
            ;;
        unknown)
            [ -n "$n" ] || n="-"
            [ -n "$m" ] || m="gone"
            mark="  UNKNOWN to the build itself: the engine must classify it"; status=1
            ;;
        *)
            [ -n "$n" ] || n="-"
            [ -n "$m" ] || m="gone"
            mark="  UNKNOWN table: classify it (MAIN or DERIVED in scripts/check-migration.sh)"; status=1
            ;;
    esac
    printf '%-26s %-9s %10s %10s%s\n' "$t" "$k" "$n" "$m" "$mark"
done
echo "(kinds marked * are the script's own lists, for tables the build didn't name)"

if [ "$(fingerprint)" != "$before_print" ]; then
    echo "CHANGED   the profile given changed during the check (it must never be touched)" >&2
    exit 3
fi
echo
if [ "$schema_after" -gt "$schema_before" ] && [ "$opened" = 0 ]; then
    n=$reader_after; [ "$n" = none ] && n=$schema_after
    echo "NOTE      after this build opens the profile, builds before schema $n will refuse it: keep the backup to go back"
    echo "          (scripts/check-migration.sh --install-plan '$src' prints the backup and restore commands)"
fi
if [ "$status" = 0 ]; then
    echo "ok        nothing lost; the profile given is unchanged"
else
    echo "FAILED    see above; the profile given is unchanged"
fi
exit "$status"
