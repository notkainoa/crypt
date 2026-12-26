# inboxctl: local profiles and read-only accounts

Always pass `--profile PATH`. Each invocation is a separate process. The profile owns its SQLite replica and one exclusive writer. Read commands work without starting a sync.

## Automated verification: loopback IMAP

```sh
inboxctl --profile "$FIXTURE_PROFILE" --fixture account add imap --name lab --host 127.0.0.1 --port "$IMAPS_PORT" \
  --tls implicit --user fixture --read-only --test-ca "$CA"
inboxctl --profile "$FIXTURE_PROFILE" --fixture account list
inboxctl --profile "$FIXTURE_PROFILE" --fixture capabilities lab --expect remote_writes=false
```

The CLI prompts without echo on a terminal or reads one password from stdin. There is no password argument or environment variable. Ordinary accounts use the OS credential store and system certificate verification. `--tls starttls` requires a positive STARTTLS capability and a successful verified upgrade **before login**; no downgrade. GreenMail 2.1.14's IMAP port did not advertise STARTTLS. This gate exercised the implicit TLS path and STARTTLS refusal, not a successful upgrade.

Use a fresh, disposable `FIXTURE_PROFILE`. `--fixture` marks it at creation and refuses an existing unmarked profile. The marker persists on reopen. Every fixture uses one mode-0600 file per credential on Unix: there is no keychain fallback, including refresh, reauthorization, recovery and removal. Recreate old verification profiles that saved credentials in the keychain; Crypt does not read those credentials to migrate them. The older IMAP `--fixture-secret-file` flag is redundant; test CAs and fixture secrets require loopback. `account remove NAME` removes the credential and replica locally; it does not contact the server.

## Automated verification: sync and read

```sh
inboxctl --profile "$FIXTURE_PROFILE" --fixture sync lab --once --pages 1
inboxctl --profile "$FIXTURE_PROFILE" --fixture sync lab --until-caught-up
inboxctl --profile "$FIXTURE_PROFILE" --fixture list lab --scope inbox --offline
inboxctl --profile "$FIXTURE_PROFILE" --fixture show "$CONVERSATION" --hydrate
inboxctl --profile "$FIXTURE_PROFILE" --fixture probe "$CONVERSATION" --direct --expect unread=true
inboxctl --profile "$FIXTURE_PROFILE" --fixture account remove lab
```

A page imports at most 64 new message headers, highest UID first. Each mailbox page commits data and cursor together. At restart the adapter compares an EXAMINE/UID+FLAGS inventory with committed bindings; it prioritizes the saved frontier without treating old UIDs as valid after UIDVALIDITY changes. Incomplete inventories fail without inferring removals. `sync NAME --once` runs a full reconciliation unless given a page bound. This baseline is O(messages) for flags/removals; IDLE, CONDSTORE and QRESYNC are reported as server capabilities only. The current mailbox inventory limit is 100,000 entries.

List accepts a scope ID, a mailbox wire name, or `inbox`. Message bindings include the account, encoded mailbox name, UIDVALIDITY and UID. Reply links are resolved within the account, including parents arriving on later pages. The client never infers an archive destination from a display name.

Sync downloads headers and BODYSTRUCTURE, not MIME bodies. Show fetches explicit text sections using BODY.PEEK, keeps their transfer-decoded original octets separately from readable text and prefers plain over HTML for display. Attachment sizes are the server's declared IMAP octet counts (not necessarily decoded file size); bytes are not downloaded. A direct probe rereads FLAGS from the server. Read-only accounts do not issue mailbox writes; explicitly enabled fixture accounts can use the separate mail commands below.

With a demo-only profile, the existing `demo init`, `sync --once`, `search --offline`, archive and undo commands remain available. Account-scoped IMAP sync is separate from demo sync. Ordinary list/search/count projections hide the demo when a non-demo account exists.

## Automated verification: loopback Gmail

Use a fresh directory, a **generated fixture OAuth config**, and the stand-in's loopback origin. All subsequent commands keep the same marked profile. Never point automation at a Workspace profile or the development client config. Google's sign-in for a new account needs `CRYPT_GOOGLE_SIGN_IN=1`: without it `account add|test google` says how to add Gmail with an app password instead (`account add imap` on imap.gmail.com) and exits 1, except for a name that is already a Google account (signed in again).

```sh
CRYPT_GOOGLE_SIGN_IN=1 inboxctl --profile "$FIXTURE_PROFILE" --fixture account add google --name lab \
  --oauth-config "$FIXTURE_OAUTH_CONFIG" --api-base "$FIXTURE_ORIGIN" --access read-only --paste
inboxctl --profile "$FIXTURE_PROFILE" --fixture sync lab --once --pages 2
inboxctl --profile "$FIXTURE_PROFILE" --fixture list lab --scope inbox --counts-only --offline
inboxctl --profile "$FIXTURE_PROFILE" --fixture account remove lab
```

## Manual only: Ryan’s first read-only Workspace connection

Run these yourself on the Mac that has the Web application OAuth config and keychain. Use the same CLI build for the sequence; until release signing is in place, a later rebuild may prompt for access to its predecessor’s keychain item. Use the redirect registered for the configured client. The inbox-sdk development client uses **http://localhost:8788/v1/oauth/google/callback**. The first command below deliberately uses pasted completion, so another program can keep the callback port. No client ID, client secret, authorization code or token goes in a shell argument. Do not source the config into the environment.

```sh
cd ~/dev/.worktrees/inbox-core
nice -n 19 cargo build --locked -j 1 -p inboxctl
CTL="$PWD/target/debug/inboxctl"
P="$HOME/Library/Application Support/Inbox/profiles/workspace-readonly"
CFG="$HOME/.config/inbox-dev/google-oauth.env"

CRYPT_GOOGLE_SIGN_IN=1 "$CTL" --profile "$P" account add google --name workspace \
  --oauth-config "$CFG" --access read-only --paste
```

Open **the URL printed by Crypt** in your browser. Choose the intended Workspace account and grant read-only Gmail access. Paste the **full redirected URL** beginning with the configured redirect (for inbox-sdk: `http://localhost:8788/v1/oauth/google/callback?`) into the waiting CLI. Keep both `code` and `state` intact. If the program on that port replaces the address bar, enable the browser's Network panel with “Preserve log” before consent, then copy the **request URL of that callback**. The CLI hides input on a terminal. The original add command must report `saved=true` before proceeding.

```sh
"$CTL" --profile "$P" capabilities workspace --expect remote_writes=false
"$CTL" --profile "$P" sync workspace --once --pages 2
"$CTL" --profile "$P" labels workspace --safe
"$CTL" --profile "$P" list workspace --scope inbox --counts-only --offline
THREAD=$("$CTL" --profile "$P" list workspace --scope "workspace:g:all" --ids-only --limit 1 --offline)
if [ -n "$THREAD" ]; then
  "$CTL" --profile "$P" show "$THREAD" --hydrate --safe --limit 1
fi
```

Counts are for the **locally synced** portion; the two-page command does not promise full coverage. Safe show prints identifiers, label IDs, MIME types, sizes, counts and cache status, never subjects, senders, filenames or message text. It retrieves text for one message without marking it read. Without `--safe`, show is the normal plaintext reader. To continue backfill later: `"$CTL" --profile "$P" sync workspace --until-caught-up`. To reauthorise, rerun the **same add command with the same name**. Crypt checks the provider address and replaces the keychain grant without creating a second mailbox.

The config consists of `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET` and `GOOGLE_REDIRECT_URI` as individual `KEY=VALUE` lines. Only the path is stored in the profile. Every sign-in requests `https://www.googleapis.com/auth/gmail.modify` alone (a read-only account is the app's setting, not a narrower grant); `users.getProfile` supplies the address, so no OpenID, email or settings scopes are needed. Refresh tokens live in the OS credential store; access tokens live only in memory. Omitting `--paste` tries the exact registered loopback listener first and falls back to pasted completion if that port is occupied.

`--api-base` requires a marked fixture profile; a marked Gmail profile requires this override. The alternate origin is loopback-only: it serves `/gmail/v1/users/me/…`, `/oauth/authorize` and `/oauth/token`. Omit the override for Google. The read-only Gmail source uses only GET mail methods: metadata first, native thread IDs, read-on-open text parts, and account-wide history. A stale history ID starts a paged inventory with a new baseline, history catch-up and confirmation of unseen IDs; observed labels change underneath any queued overlay. A separate fresh modify grant enables Google mail actions on either type of profile.

A sync round multiplexes at most six reads per account on a pooled HTTP/2 connection where the origin supports it. Weighted admission allows up to 100 units per rolling 1.02 s (under 6,000/min/user); the process also paces project admission. A rate error pauses the account for the server hint, halves its allowance, and then recovers 10 units per admission window. A metadata page with three or more hits in one thread uses a bounded thread metadata GET; oversized threads fall back to individual metadata GETs. HTTP batches are not required. Text hydration reads a byte-free manifest, then only data-bearing depths safe to request. If inline attachment bytes cannot be excluded at a required text depth, hydration fails rather than downloading them. Separate attachment endpoints are used only for externally stored display text.

For a counts-and-timings-only measurement on an existing named account, run the **updated, stably signed** CLI:

```sh
"$CTL" --profile "$P" sync workspace --once --pages 2 --timing
```

Read `first_visible_ms` and `first_messages` for the first newly committed headers, `first_page_ms` for the first completed provider page containing additions, and `elapsed_ms`, `added_per_s`, `max_commit_ms`, and `added` for the whole run. A caught-up account with no additions has no first-visible line. This resumes the existing checkpoint; it does not reset the account. A page-limited new scan requests 64 IDs per provider page, but publishes quota-sized slices before each whole page finishes. A bounded manual scan can show four independent messages in its first slice. An automatic initial scan or resumed deep scan can publish just one before spending further quota. Unbounded backfill lists up to 256 IDs at a time.

For latency verification over HTTPS on a marked loopback fixture, place the generated DER CA certificate beside the fixture OAuth config, replacing its extension with `.ca.der`. It is used **only** for that loopback origin; nothing is installed in the OS trust store. Plain HTTP loopback fixtures still work.

## Counts-only reader timing on an existing account

Use the updated, stably signed CLI. This picks the newest unread-first Inbox conversation with missing display content, starts a resumable backfill and measures the actual reader projection. It prints only counts and elapsed milliseconds. Shutdown stops the extra backfill at its durable checkpoint.

```sh
"$CTL" --profile "$P" read-timing workspace --uncached --during-backfill
```

For a paired cold-process and warm-process measurement run `"$CTL" --profile "$P" read-timing workspace --uncached --pair`. It opens two different uncached conversations in one process. Read `cold_process_ms` and `warm_open_ms`; two eligible conversations must exist. On the 425 ms ±75 ms stand-in the single-message baseline was 2,395 ms versus 1,268 ms cold / 439 ms warm after 4fd8584. With legacy NULL estimates at fixed 425 ms RTT, the multipart fixture improved from 2,464 / 2,043 ms cold/warm to 1,307 / 438 ms; 110,406-byte single-part HTML measured 461 ms warm.

The first line with `readable>0` is first readable; the line with `readable=total` is fully loaded. `cached_at_open` distinguishes a partial cache hit. If there is no matching local conversation the command reports `matching_conversations=0`. For an offline cache measurement use `"$CTL" --profile "$P" read-timing workspace --offline`; missing content is reported, never fetched. `Open` does not mark anything read.

Safe single-part text has a one-GET reader path when immutable metadata verifies its MIME type and disposition. The targeted planner for larger mail or speculation uses a data-free manifest and text-only selection. On explicit opens, a missing size estimate takes the same bounded single-request path as a small estimate. The 512 KiB wire cap falls back to the masked planner. History progressively fills missing estimates without an extra pass. Explicit opens can borrow from the minute budget instead of waiting a second between full-format reads. The reader publishes each cached message as it completes.

For a Workspace reader failure, add `--diagnose-http` to `read-timing workspace --uncached` or `show "$THREAD" --hydrate --safe`. Both commands then print counts/timings, sanitized HTTP lines, and a structure line for each observed MIME part. The latter has depth, allowlisted MIME type, filename/attachment-ID presence, declared size, inline presence, decoded length (or `-` if not decoded), and a fixed check name. `sizeHintDiffers` reports a discrepancy that was accepted. A reader-plan line distinguishes unknown size, known size, and targeted reads; `reader_fallback=wire-cap` means the bounded attempt exceeded 512 KiB. The trace contains method, templated path, query names, allowlisted format/fields/maxResults, status and allowlisted machine reason/domain, never headers, body/error text, tokens, addresses or identifiers. A 200 followed by a local interpretation/size error is not a provider refusal. Unknown provider symbols are represented as `unrecognized`. There is no instrumentation or network access on an already cached open. Use separate shell words for `--uncached --during-backfill`; a quoted group of these boolean options is also accepted.

## Account controls and stack previews

`account identity NAME` prints the saved display name, owner, mailbox address and `last_synced_ms` (UTC epoch milliseconds, absent until a successful round). On IMAP Add or Test pass `--address EMAIL --identity-name "Personal Name"` independently of `--user LOGIN` and the account’s `--name "Display label"`. To correct an existing one: `account identity NAME --address EMAIL --identity-name "Personal Name"`.

`account test-add imap ...` reads one password, tests TLS/login/discovery, and consumes the test ticket to save. `account test-discard imap ...` verifies without saving. `account password NAME` reads a replacement securely and installs it only after verifying it. `account cancel-check google ...` exercises cancelling before and after a challenge and reusing the name in the same engine without saving. `stack-preview receipts --preset shelf --limit 3` requests up to three account/conversation keys; the UI gets their full summaries through `StackPreview`.


## Mailboxes, rows and launch

`directory --boxes [--names]` prints the unified scopes and every mailbox with role, depth, parent, hidden and counts (names only with `--names`; label IDs are hidden without it). `drafts [ACCOUNT]` prints the Drafts list as counts. `view ... --check` walks every page of a scope and prints `newest_first`, `unique` against `expected` and the first and slowest later page latency; `view ... --dump` prints each row's facts including names and text, so point it only at test mail or redirect it into a private folder. `launch [--idle-s N]` prints the time from process start to Ready, the directory and the first list, then after N idle seconds with automatic sync on: RSS, CPU time, events and the write-ahead log size.

## Provider actions on test servers

All examples use `CTL=/path/to/inboxctl`, a marked disposable profile `P`, an account **ID** `A` and a synced conversation ID `T`. Use a collection ID for `BOX`, not its display name. No GUI is required.

```sh
"$CTL" --profile "$P" --fixture mail rights "$A"
# Gmail only: complete a fresh loopback modify flow for the same account.
"$CTL" --profile "$P" --fixture account authorize "$A" --access modify --paste
# IMAP only: enable writes, optionally specifying --archive ID and/or --trash ID.
"$CTL" --profile "$P" --fixture mail policy "$A" --archive "$ARCHIVE" --trash "$TRASH"
"$CTL" --profile "$P" --fixture capabilities "$A" --expect remote_writes=true

"$CTL" --profile "$P" --fixture mail act "$A" "$T" @inboxes archive --offline
"$CTL" --profile "$P" --fixture mail receipt "$OP"
"$CTL" --profile "$P" --fixture list "$A" --scope inbox --ids-only --offline
"$CTL" --profile "$P" --fixture sync "$A" --once
"$CTL" --profile "$P" --fixture probe "$T" --direct --expect "no-box=$INBOX"
"$CTL" --profile "$P" --fixture mail undo "$OP"
"$CTL" --profile "$P" --fixture probe "$T" --direct --expect "box=$INBOX"
```

`mail act ACCOUNT THREAD SCOPE VERB [BOX] [--offline]` accepts read, unread, star, unstar, archive, trash, label-add BOX, label-remove BOX and move BOX. Online act/undo commits locally and waits for an account drain; pass `--offline` to inspect the optimistic result or cancel an unsent action. The receipt is per frozen member; inspect it for conflicts or missing targets. Direct probes also accept unread=true/false and starred=true/false. A pending write never expires merely because the account was offline.


## Deliberately allow Google changes on an existing real account

Use the updated, re-signed CLI and the existing profile path. Stop any other writer for this profile. The following command reuses the saved sign-in configuration and registered redirect. Open the printed authorization URL yourself, grant Gmail modify access, then paste the full returned redirect URL into the same waiting CLI. Nothing is enabled until both the returned scope and the existing mailbox identity are verified.

```sh
"$CTL" --profile "$P" account authorize workspace --access modify --paste
```

For the first write, choose **one currently unstarred, locally synced Gmail message ID** (native API ID or the full `ACCOUNT:g:m:ID`; not a conversation ID or RFC Message-ID). This one command checks local/server agreement, stars only that member, syncs and directly verifies the star, then undoes, syncs and directly verifies the original state:

```sh
"$CTL" --profile "$P" mail star-check workspace "$MESSAGE_ID"
```

Expect `state=after-star local_starred=true server_starred=true match=true` and `state=after-undo local_starred=false server_starred=false match=true`. The command prints only operation IDs, states and comparisons. It refuses to start with other pending actions on the account, an already-starred message, or a local/server disagreement. Each sync drains the action and at most one normal provider page. Other messages in the conversation are never targets.

To switch this account back to read-only **locally**:

```sh
"$CTL" --profile "$P" account read-only workspace
```

This cancels unsent actions, removes their optimistic state, and keeps mail, cursor and read access. It does not revoke the grant at Google or reverse a write Google already received. Neither restart nor a later consent upgrade revives canceled work. Real IMAP accounts cannot enable flag or filing actions; SMTP submission and its Sent-copy policy are configured separately below.


## First send between two accounts you control

Use the re-signed CLI with the existing profile. FROM_ACCOUNT and TO_ACCOUNT are **two distinct configured account IDs or names**, not arbitrary destination addresses. Both must have stored mailbox addresses. For Google senders first complete `account authorize NAME --access modify --paste`. For each IMAP sender first test its SMTP submission settings:

```sh
"$CTL" --profile "$P" mail smtp "$ACCOUNT" --host "$SMTP_HOST" --port 465 --tls implicit --filing server
# For a server that does not file Sent itself:
"$CTL" --profile "$P" mail smtp "$ACCOUNT" --host "$SMTP_HOST" --port 587 --tls starttls --filing append --sent "$SENT_FOLDER_ID"
```

Choose the real server's port/TLS and **one** filing policy. Without `--sent`, a unique special-use Sent role is required. No display-name guessing or folder creation. By default the test links the IMAP login and credential; for separate credentials add `--user LOGIN --password-stdin` (hidden input on a terminal). Credentials stay in the account credential store. An SMTP settings change clears the real-send check; changing a linked IMAP password requires another SMTP test.

```sh
"$CTL" --profile "$P" mail send-check "$FROM_ACCOUNT" "$TO_ACCOUNT"
"$CTL" --profile "$P" mail send-check "$FROM_ACCOUNT" "$TO_ACCOUNT" --reply
```

Keep the arguments **in the same order**. The first command sends the fixed subject **[Inbox test] Account-to-account delivery**. The second replies from the recipient to the original sender. Each waits ten seconds, submits, syncs a bounded page on both accounts, then probes the two provider folders directly. Expect `sent_match=true inbox_match=true conversation_match=true`; reply requires both sides to match the original thread. Output has only action IDs, states and match results. A new check refuses unrelated pending work on either account, missing addresses or an off-profile recipient. Missing/stale Google identities are refreshed without sending queued mail. There is no general-purpose CLI send on real profiles.

## Headless submission fixtures

`bun scripts/gmail-fixture.ts "$EMPTY_DIR"` runs the two-account Gmail look-alike on a random loopback port. It prints its origin, and creates private alpha.env and beta.env sign-in configurations. Use each with a separate `account add google --name alpha|beta ... --api-base "$ORIGIN" --access read-only --paste` in the **same** marked profile, then authorize modify. Each has a cross-domain alias. The server routes only to its own mailboxes; it never sends to the internet. For GreenMail use two distinct logins, set `--address` on both, and test SMTP with `--filing append` and a real writable folder. Fixture SMTP uses the IMAP fixture CA on loopback only.

```sh
"$CTL" --profile "$FIXTURE_PROFILE" --fixture mail identities alpha
"$CTL" --profile "$FIXTURE_PROFILE" --fixture mail compose alpha new --from "$VERIFIED_ALIAS"
"$CTL" --profile "$FIXTURE_PROFILE" --fixture mail draft-save "$DRAFT" 1 --to "$ADDRESS" --subject "Fixture" --body-stdin
"$CTL" --profile "$FIXTURE_PROFILE" --fixture mail submit "$DRAFT" 2
"$CTL" --profile "$FIXTURE_PROFILE" --fixture mail undo-send "$OP"   # during hold
```

`mail compose ACCOUNT reply|reply-all|forward ENTRY [--from ADDRESS]` starts with the quote. `draft-save --prepend-stdin` adds text before it; repeat `--to`, `--cc`, or `--bcc` for multiple recipients. `draft-list ACCOUNT`, `draft-show ID`, `draft-discard ID REV`, and `outgoing OP` work across restart. Fixture-only `mail release OP` waits until the deadline and drives one stage; `sync ACCOUNT --once` also drains due work and pending filing. `mail retry-send OP` requests a fresh Sent lookup before explicitly re-arming an unconfirmed submission. `reader ACCOUNT THREAD --preview` shows only the stored preview.

## Round 2 commands

All of these run on marked fixture profiles against test servers. `--unmetered` tells a fixture engine its path is unmetered, so repair and prefetch run. Without it no inboxctl command fetches ahead (list previews, offline copies): one reads what's stored and exits; the service fetches ahead for the app.

| Command | What it prints |
|---|---|
| `repair ACCOUNT [--timeout-s N]` | waits for the quiet header repair; pending and timings |
| `attachment ACCOUNT THREAD MESSAGE PART [--save PATH [--overwrite]] [--cancel-after-ms N]` | progress steps, name, type, detected type, bytes, cache path |
| `search-mail TEXT [--scope S] [--limit N] [--pages N] [--show] [--keys]` | page timings, hits, total, next; `--keys` whether ranked, the entities named (kind, address, conversations, name) and each hit's account and conversation |
| `search-mail TEXT --typing [--reps N] [--raw] [--scope S] [--limit N]` | each prefix of TEXT asked as a keystroke, N times over: keystroke p50, p95 and max ms; `--raw` each keystroke's length and ms |
| `reader ACCOUNT THREAD` | adds `problem=` and `text=` for each message |
| `directory`, `directory --boxes` | adds `disk_full=`; per mailbox `assigned=`, `suggested=`, `backfill=` |
| `mail role ACCOUNT sent\|drafts\|archive\|trash\|junk BOX\|--clear` | assigns an IMAP folder's role |
| `mail draft-continue ACCOUNT ENTRY` | the local draft continuing a provider draft |
| `mail draft-cleanup ACCOUNT` | deletes the provider copies that are due now; `Action(n)` |
| `sync ACCOUNT …` | on failure also prints `disk_full=true` when that was the cause |

A profile from a newer build is refused before the engine starts: "profile is from a newer version (schema N; this build reads up to 2); it was not changed".

## Round 3 commands

| Command | What it prints |
|---|---|
| `search-mail TEXT … [--sync-between ACCOUNT]` | adds returned/distinct, changed, rejected, address and body match counts |
| `watch … [--foreground] [--check-now-at-ms N] [--trouble-at-ms N,M]` | t_ms on account lines; CheckNow and trouble at those times |
| `new-mail [--after N]` | arrivals and last (test mail only) |
| `mail outgoing OP [--sync-first]` | waiting reason and time to the next try |
| `mail draft-show ID --recipients` | To, Cc, Bcc addresses (test mail only) |
| `senders` | Cleanup's groups (account, sender, conversations, unread, whether one can be unsubscribed from), then `groups= ms=`; mail that needs the person and mail with a day still to come are left out |
| `screener on\|off` | the screener: on holds a first-time sender's mail to Important out of the inbox from now on; off puts back all it holds |
| `screened` | the senders the screener holds, then `screener= senders=` |
| `sender ACCOUNT ADDRESS keep\|yes\|no\|none` | the person's choice about a sender (Cleanup's keep, the screener's yes and no) |
| `unsubscribe ACCOUNT THREAD MESSAGE one-click\|mail\|agent` | the answer, or the refusal (agent: OpenCode's agent finishes the list's page; needs OpenCode connected) |
| `images list \| allow SENDER [--account A] [--added-ms N] \| forbid SENDER` | the list |
| `reader ACCOUNT THREAD` | adds cut=, images_allowed, unsubscribe facts; parts add estimated=, too_large=, calendar/message facts |
| `attachment …` | adds path= |
| `scale-build --conversations N --messages M --labels L --seed S` | builds a marked scale profile (offline account) |
| `scale-measure --offline [--long CONVERSATION] [--pages N]` | open, lists, readers, search, archive/undo, memory |

## Round 4 commands

| Command | What it prints |
|---|---|
| `mail attach DRAFT PATH [--name N] [--mime M]` | the row and the new revision |
| `mail attach-part DRAFT ACCOUNT MESSAGE PART` | the row (Fetching) |
| `mail detach DRAFT ID` | the draft |
| `mail draft-show ID --files [--wait]` | each file: name, type, size, state (--wait until none is Fetching) |
| `mail send-watch OP [--cancel-at-percent P]` (fixture) | progress lines, the cancel answer, the final state |
| `mail cancel-send OP` | the answer |
| `mail act-all SCOPE ACTION [--except A/T,…] [--offline]` | Bulk { op, conversations } and ms |
| `mail identities ACCOUNT` | adds send_limit= and signature= |
| `export ACCOUNT THREAD DIR [--message M]` | files, sizes, ms |
| `changes SCOPE --since R [--limit N]` | the feed, or "reload" |
| `reader-bodies ACCOUNT THREAD [--samples N]` | two round trips against one read, ms |
| `quota-probe ACCOUNT [--max-units-per-s N]` | requests, statuses, where the limit began |
| `directory` | adds "eta …" per account |
| `watch … --eta-every-ms N` | the estimate as the app would see it |
| `sync …` with `INBOXCTL_LINGER_MS=N` | keeps the engine running after the answer |


## Round 5 commands

| Command | What it prints |
|---|---|
| `schema [--derived]` (no engine, read-only) | version, oldest reader, each table's kind and rows (`--derived`: derived names only) |
| `discover ADDRESS` | provider, sign-in, servers, source, complete, reason, ms |
| `account add google … --access read-only\|modify` | asks gmail.modify in the first consent either way; prints `read_only=` |
| `label create ACCOUNT NAME`, `label rename ACCOUNT LABEL NAME`, `label delete ACCOUNT LABEL` | `Label { undo, label }` (Gmail) |
| `label impact ACCOUNT LABEL` | conversations, messages, only_here |
| `label undo N` | `Label { undo, label }` |
| `watch … --foreground --background-at-ms N` | sends SetForeground(false) at N ms |
| `reader-pages ACCOUNT THREAD` | Reader pages whole, ReaderTail's first page and ReaderEarlier back to the start, with ms |
| `reader ACCOUNT THREAD` | adds `original=` per file |
| `find-in ACCOUNT THREAD TEXT` | each matching message with sender and text ranges |
| `--fixture --path metered\|constrained COMMAND…` | the engine is told that network path |
| `sync …` | adds `paused=` |
| `mail attach`, `mail draft-show --files` | add `sha256=` |
| `integrity` (no engine, read-only) | `ok=`, SQLite's integrity check, unreadable tables with their kind, foreign key violations, kept damaged files and a pending check marker |
| `compact` (no engine) | VACUUM now, ms |
| `directory` | adds `damaged=` and `repaired=` |
| `repair-dismiss` | DismissRepair |


## Round 6 commands

| Command | What it prints |
|---|---|
| `mail act-keys SCOPE ACTION A/T,… [--offline]` | SubmitMailKeys: Bulk { op, conversations } and ms |
| `directory` | adds `pending=` (changes still to send) per account |
| `--fixture --path unmetered\|offline COMMAND…` | the engine is told that network path (also metered, constrained) |
| `view … --after CURSOR` | starts at a page's next or `date:<ms>`; prints first_ordinal, rows_total, the first row's date |
| `months SCOPE` | conversations per month, newest first |
| `summaries SCOPE A/T,…` | the rows for those conversations |
| `changes SCOPE --since R` | adds the changed rows (unread, starred) |
| `directory --boxes` | adds `color=` |
| `reader ACCOUNT THREAD` | adds `automated=`; `unsubscribe` shows done_ms and done_how |
| `delivery-check FROM TO --allow-send` | four messages each way, pass or fail per message with what differed, result=, test_conversations_left= |
| `schema` (no engine) | adds `table=NAME kind=derived rows=gone` for tables this build drops |
| `db-repair` (no engine) | asks for and runs the start-time check and repair |
| `INBOX_TEST_NO_BATCH=1`, `INBOX_TEST_TIMING=1`, `INBOX_TEST_SCRUB_NOW=1` (marked fixtures) | one at a time; phase timings on stderr; the idle scrub without waiting |

## Round 7 commands

| Command | What it prints |
|---|---|
| `mail summary OP` | ActionSummary over the op's bundle: done, changed_elsewhere, refused, gone, pending (pass the undo's op to summarise an undo) |
| `mail parts OP` | one line per account of a bundled action: account, op, conversations, its ActionSummary |
| `mail sent-counts ACCOUNT` | `address= sent=` per address of the account, most first |
| `--download-anyway COMMAND…` (before the command) | Download anyway for this run; `directory` prints `download_anyway=` |
| `account add google …` | "Finishing sign-in." on stderr once the browser is back; `read_only=true` when the change box was unticked |
| `account cancel-check google …` with `INBOX_TEST_LINGER_MS=N` | keeps the stopped flow's loopback page up N ms (prints `loopback= authorize=`) |
| `find-in ACCOUNT THREAD TEXT` | now as the search matches (phrases, AND, OR, from:) |
| `db-repair` (no engine) | adds `unrepairable=` (the repair-failed marker) on failure |
| `markup-pass` (no engine) | reads every message's HTML still unread for schema.org facts: `read= facts= ms=` |
| `markup-count` (no engine) | messages read and with markup, then facts by kind, kind of sender and `target_is_authenticated_domain=yes\|no\|unknown\|no target` (structure only) |
| `markup ACCOUNT MESSAGE` (no engine) | the message's authenticated domain and facts |
| `INBOX_TEST_BATCH_WAITED=1`, `INBOX_TEST_NO_MOVE=1` (marked fixtures) | treat every batch as having waited (check the server first); act as an IMAP server without MOVE |

## Round 8 commands

| Command | What it prints |
|---|---|
| `google-client add NAME (--json FILE \| --id ID --secret-stdin) [--domain DOMAIN]` | `added client= name= id= project= domain=`; exit 1 with the problem, or "already here as NAME". The secret only from standard input |
| `google-client list` | `clients=N`, then `client= name= id=(shortened) project= domain= accounts=` |
| `google-client rename CLIENT NAME`, `google-client remove CLIENT` | `state=renamed` / `state=removed`; remove exits 1 naming the accounts signed in with it |
| `google-client check (CLIENT \| --json FILE \| --id ID --secret-stdin)` | `problem= project= asked_google=` |
| `account add google --name N --client CLIENT [--paste]` | sign in with one of your clients (no `--oauth-config` or `--access` needed) |
| `account move-client NAME --client CLIENT [--paste]` | a new consent with another client; the account keeps its mail |
| `discover-account ADDRESS` | `provider= complete= reason= fitting_clients=` (internal ones marked) |
| `profile-facts` (no engine) | `accounts=N failed_sign_in=…` |
| `directory` | adds `failed_sign_in=`, and per account `client=` and `trouble=KIND:REASON` |
| `mail send-check FROM TO [--reply] [--automatic]` | unchanged; `FROM FROM` and unknown options now say what to use |

Fixture: `--api-base ORIGIN` goes after any of these that talk to Google (`google-client add` / `check`, `account add`).
| `app-launch [--watch-s N]` | the app's read order on launch, then notices; `repair=repairing\|repaired\|refused` lines |
| `start-failure` (no engine) | `start_failure=…` |
| `eta-follow` | the estimate as the download goes (A2) |
| `account add google … --keep-other` | keep an account signed in as another address (A3) |
| `mail send-follow OP --secs N` | a held send's state, trouble and next try as they change (B4) |
| `mail draft-type ID [--times N --every-ms M --then-wait S --word W]`, `draft-follow SECS`, `draft-flush ID`, `draft-resolve ID`, `draft-rows ACCOUNT` | draft sync (B5); `draft-show` prints `server=` |
| `psl-check FILE` (no engine) | the public suffix list's published test vectors (D9) |



## Round 9 commands

| Command | Prints |
|---|---|
| `delivery-check A A --allow-send` | one account by itself: four messages to its own address (plain, file, non-ASCII, reply), each once in Inbox and once in Sent; `pass self …` lines, `result=pass messages=4 failed=0 test_conversations_left=0` |
| `delivery-check A B --allow-send` | unchanged: both ways, `result=pass messages=8 failed=0 test_conversations_left=0` |
| `mail send-check A A` | a send to the account's own address; `state=checked sent_match=true inbox_match=true conversation_match=true` turns sending on for A |
| `earlier-timing ACCOUNT THREAD [--count N] [--during-backfill]` | the reader's earlier-messages path: `hydrate asked= answered= failed= first_ms= median_ms= last_ms=` |
| `directory` | Google accounts show `client=`, `can_send=` and `write_rights=` |
| `google-client list` | each client with `internal=`, `domain=` and `client_id=` |

On the installed app (quit Crypt first; the profile is locked while it runs):

```sh
CTL=/Applications/Crypt.app/Contents/Helpers/inboxctl
P="$HOME/Library/Application Support/ly.anoma.inbox/profile"
"$CTL" --profile "$P" delivery-check ACCOUNT ACCOUNT --allow-send
"$CTL" --profile "$P" delivery-check ACCOUNT_A ACCOUNT_B --allow-send
"$CTL" --profile "$P" mail send-check ACCOUNT_A ACCOUNT_B
```


## Round 10 commands

| Command | What it does |
|---|---|
| `first-launch-plan` | what the next start does to this profile: schema, tables, adoption, keychain items read and written, what last opened it; writes nothing, no keychain |
| `account adopt` | adopt configuration files' clients now, as the app's start does; waits up to a minute; `account=… client=… adoption=done|held|trying reason=… tries=…` |
| `account old-grant NAME revoke|keep` | after a move, revoke the previous client's sign-in at Google, or forget it here |
| `parse-check FILE` | Google token and profile answers read by the engine's parsers, one case a line (KIND, STATUS, MODIFY, REFRESH, BODY-AS-HEX) |
| `one-click-check URL [--test]` | may one-click unsubscribe post to URL under this build's rule (nothing posted) |
| `delivery-check A A --allow-send` on IMAP | works with SMTP set; a read-only IMAP account can't trash its test mail (`test_conversations_left=`) |
| `earlier-timing …` | now also prints `start_epoch_ms=` (a look-alike's request log's clock) |
| `directory` | each line starts with the account's ID; now also `name=`, `adoption=`, `old_grant=` |

Run `first-launch-plan` on the real profile with the app closed or open; it changes nothing.


## Round 11 commands

| Command | What it does |
|---|---|
| `keychain-orphans [--remove]` | the released signed helper only, the real profile only: keychain items no table names; `--remove` deletes them, prompts off |
| `account adopt-now NAME` | adopt the configuration file's client now, keychain prompts allowed (the person asked) |
| `--this-is-the-profile` (anywhere) | a copy of a profile used as the profile itself |
| `mail snooze A T UNTIL_MS` · `mail unsnooze A T` · `mail snoozed [A]` | snooze |
| `mail send-later DRAFT REV AT_MS` · `mail reschedule OP AT_MS` | send later |
| `mail later-now` | what is due now (snoozes back, scheduled sends released), as the app's timer does |
| `app-launch --subscribe-after-ms N` | subscribe to repairs late, as a window that comes up after the engine started |

Every command declares what it may do with the credential store (`main.rs` `credential_policy`): read-only commands make no call at all.

For Ryan, after round 9's adoption left items in the keychain (quit Crypt first):

```sh
"/Applications/Crypt.app/Contents/Helpers/inboxctl" --profile "$HOME/Library/Application Support/ly.anoma.inbox/profile" keychain-orphans
"/Applications/Crypt.app/Contents/Helpers/inboxctl" --profile "$HOME/Library/Application Support/ly.anoma.inbox/profile" keychain-orphans --remove
```

## Round 12 commands

| Command | What it does |
|---|---|
| `parse-check FILE` | Kinds now include every Gmail answer the engine reads (getProfile, labels.list, labels.create, messages.list, messages.get, messages.get.raw, messages.attachments.get, messages.send, threads.get, history.list, drafts.create, settings.sendAs.list). |
| `delivery-check A [B] --cleanup` | Every check's test messages to Trash; exits non-zero when it left something. |
| `mail send-anyway OP` | Send a message refused as MaybeSentElsewhere. |
| `mail invitation A MESSAGE`, `mail invitation-answer A MESSAGE UID accepted\|tentative\|declined [INSTANCE]` | Read and answer an invitation. A series and its moved dates can share a UID in one message: INSTANCE, as `invitation` prints it, says which. |
| `mail default-from A ADDRESS\|--clear` | The address new mail starts from. |
| `mail addresses A [--ask-server]` | Addresses in an IMAP account's own mail that may be the person's too; with `--ask-server`, by the address lines of its newest mail on the server. |
| `mail address-add A ADDRESS [NAME]`, `mail address-remove A ADDRESS` | Confirm one as theirs (From, "me", replies), or take it off. |
| `mail policy A [--archive BOX] [--trash BOX]` | Writes on for an IMAP or Microsoft account. |
| `account add microsoft --name N [--app ID [--tenant T]] [--paste]` | A Microsoft account (without --app: the built-in registration). |
| `directory`, `directory --boxes` | Also print `provider_inbox`, `provider_starred`, and each place's `provider`. |


## Round 13 commands

| Command | What |
|---|---|
| `provider-facts A` | How an IMAP or Microsoft account's servers behave (no message content; addresses only at its own domain; read-only). |
| `mail step-check A` | The account against the provider's own counts now; `directory` prints `step=in-step\|differs:N`. |
| `mail search-server SCOPE TEXT [--limit N]` | The providers' own search for the IMAP and Microsoft accounts of the scope. |
| `mail sign-in-clients` | Google's clients and Microsoft's registrations; `google-client rename\|remove` take either. |
| `mail discard-send OP` | Take a held send back, leaving no draft. |
| `mail invitation A MESSAGE` | Also prints the kept answer (`answered=… stands=… changed=…`). |
| `account add microsoft --name EXISTING …` | Signs a Microsoft account in again. |
| `directory` | Also prints `ms_registration`; a Microsoft account's kind is `microsoft`. |

## Agents

| Command | What |
|---|---|
| `mcp [--client ID]` | MCP over stdio for an agent that starts it as its server, carried to the running service (docs/api.md "Agents (MCP)") |
| `tool NAME [JSON\|-]` | one MCP tool, as the client "inboxctl"; prints its structured answer, or why it was refused (exit 1) |
| `agents` | the clients that have connected: `client= name= send= manage= scope= seen_ms=` |
| `agents scope CLIENT [JSON\|all\|-]` | which mail one may see (docs/api.md "Data scopes"): shows it, or sets the whole scope; showing it more mail asks you to type the client's name at a terminal |
| `agents allow CLIENT send\|manage` | lets one send mail, or change the setup (hooks that run commands as you included); only at a terminal, where it asks you to type the client's name |
| `agents stop CLIENT send\|manage` · `agents forget CLIENT --confirm` | takes it back; forgets the client |


## Desktop controls

`inboxctl help` lists the groups offline; `inboxctl help Views` lists their arguments, descriptions and grants. `inboxctl --profile P control NAME [JSON|-]` talks to the running service using the **inboxctl** agent grant. Use `-` to read JSON from stdin; it is required for any command that can take credentials and for the generic engine/service commands. No password goes on a command line. `inboxctl help GROUP --json` prints the same full definitions and nested schemas as MCP’s `tools/list`.

```sh
inboxctl help Accounts
inboxctl --profile "$P" control get_appearance
inboxctl --profile "$P" control set_density '{"value":"compact"}'
inboxctl --profile "$P" control set_account_role '{"account":"ACCOUNT_ID","role":"archive","mailbox":"FOLDER_ID"}'
```

The Dock badge accepts `important` (the default), `all_unread`, or `off`. For example: `inboxctl control set_badge '{"value":"all_unread"}'`. `get_badge` returns the selected value.

An account is removed, and the server its mail goes out through is set, only in the app: `remove_account` says where, and `run_command` refuses both.

Reading and organizing need no additional grant. A desktop, view or account change needs **Manage**; sending and unsubscribing need **Send**. A destructive tool also needs `"confirm":true`. The terminal's older destructive commands (including `account remove`, `label delete`, and `mail draft-discard`) take a final `--confirm`. Agent grants, OS approvals, executable automation setup, pairing codes and credential display remain owner operations.

<!-- Generated from the service command catalog (tools/list). -->
| Group | Commands (see `inboxctl help GROUP` for arguments) |
|---|---|
| Mail | `list_mailboxes`, `list_conversations`, `search_mail`, `read_conversation`, `new_mail`, `update_conversations`, `undo`, `write_draft`, `send_email`, `reply`, `forward`, `send_draft`, `undo_send`, `snooze_conversation`, `list_snoozes`, `unsnooze_conversation`, `list_drafts`, `read_draft`, `discard_draft`, `send_later`, `reschedule_send`, `list_attachments`, `attach_bytes`, `attach_file`, `save_attachments`, `remove_attachment`, `unsubscribe`, `create_label`, `rename_label`, `delete_label`, `label_impact`, `undo_label`, `list_quiet`, `mute_conversation`, `set_follow_up`, `cancel_follow_up`, `list_follow_ups`, `set_screener`, `list_screened`, `choose_sender`, `list_outgoing`, `cancel_scheduled_send`, `browse_files`, `read_attachment` |
| General | `status`, `get_notify`, `set_notify`, `get_badge`, `set_badge`, `get_keep_running`, `set_keep_running`, `get_spellcheck`, `set_spellcheck`, `get_quiet_hours`, `set_quiet_hours`, `get_system_settings`, `set_open_at_login`, `request_default_mail_app`, `feedback_draft`, `issue_url` |
| Advanced | `run_command`, `service` |
| Accounts | `add_account`, `sign_in_status`, `list_accounts`, `account_state`, `set_account_role`, `rename_account`, `remove_account`, `sync_account`, `allow_account_writes`, `set_imap_password`, `add_imap_account`, `sign_in_again`, `list_sign_in_clients`, `move_google_account`, `set_imap_identity` |
| Agents | `list_hooks`, `set_hooks`, `upsert_hook`, `remove_hook`, `test_hook`, `hook_runs`, `get_agent_scope`, `set_agent_scope`, `list_actions`, `set_actions`, `list_agents` |
| Appearance | `get_appearance`, `set_appearance`, `get_theme`, `set_theme`, `list_themes`, `install_theme`, `get_accent`, `set_accent`, `get_text_size`, `set_text_size`, `reset_appearance` |
| Inbox | `get_done_after_copy`, `set_done_after_copy`, `get_fold_senders`, `set_fold_senders`, `get_ai_row_summaries`, `set_ai_row_summaries`, `get_row_buttons`, `set_row_buttons`, `get_inbox_tabs`, `set_inbox_tabs`, `get_auto_images`, `set_auto_images`, `get_morning_brief`, `set_morning_brief` |
| Views | `get_reader`, `set_reader`, `get_open_motion`, `set_open_motion`, `get_view_layout`, `set_view_layout`, `get_split_width`, `set_split_width`, `get_contact_pictures`, `set_contact_pictures`, `get_gravatar`, `set_gravatar`, `get_density`, `set_density`, `get_bundles`, `set_bundles`, `get_splits`, `set_splits`, `get_tab`, `set_tab`, `get_nav_hidden`, `set_nav_hidden`, `current_mailbox`, `open_mailbox`, `list_views`, `get_pinned_labels`, `set_pinned_labels`, `open_split` |
| Addresses you send from | `get_signatures`, `set_signatures` |
| Snippets | `get_snippets`, `set_snippets` |
| Rules | `list_rules`, `dry_run_rule`, `put_rule`, `delete_rule`, `run_rule`, `undo_rule_run`, `parse_rule` |
| Senders | `block_sender`, `unblock_sender`, `list_image_senders`, `allow_images`, `forbid_images` |
| OpenCode | `opencode_status`, `connect_opencode`, `disconnect_opencode`, `set_opencode_model` |
| Addresses | `set_default_from`, `refresh_identities` |
| Servers | `list_macs`, `get_mac_reach`, `rename_mac`, `set_mac_reach`, `remove_mac`, `list_nearby_servers`, `set_preferred_server` |
| Remote access | `get_remote_access`, `set_remote_access`, `list_devices`, `remove_device` |
| Google clients | `list_google_clients`, `add_google_client`, `rename_google_client`, `remove_google_client`, `adopt_google_clients` |
