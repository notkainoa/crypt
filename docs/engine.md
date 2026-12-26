# Embedded inbox engine

Link `inbox-engine` into the host. It owns the profile writer; Rune owns windows, preferences, selection and rendering. No query in this API needs a disk read, network call, keychain operation or wait **on the calling thread**.

## Shared test servers (round 13: every agent's, never removed at the end of a round)

- Dovecot on exos, tailnet only: `scripts/dovecot-shared.sh` starts it (safe to run twice): IMAPS `100.76.251.88:39993`, submission `:39465` (TLS) and `:39587` (STARTTLS); any user name with the password `r12-dovecot-test`; the test CA is `~/.config/inbox-dev/test-certs/ca.pem` (`--test-ca`). The Microsoft stand-in runs in front of it (`--backend-imap`).
- Reset a test mailbox: `scripts/dovecot-shared.sh reset USER` (empties its folders); mail taken by submission lands in the INBOX of the recipient's local part (`bea@outlook.test`: user `bea`).
- Your own experiments go in a container of your own name on other ports (the engine's: `inbox-dovecot-engine`, IMAPS `:39983`), never in the shared one's place.

## Start, submit, drain

`Engine::start(Options::new(profile), wake) -> Result<Engine, Fault>` starts one owner thread. Pass Rune's cross-thread waker from setup; the callback only requests a poll. Wakes coalesce while the client is not draining. `Ready` means the profile is open and its projections are usable. Opening/migration/first-time demo seeding runs in the background. A competing owner gets `StartupFailed(Fault::Busy)`, even in another process.

```rust
// Setup, then keep engine and the outstanding request IDs in the client state.
let mut engine = Engine::start(Options::new(profile), move || rune_waker())?;

// Between frames, not inside the view:
for _ in 0..8 {
    let Some(event) = engine.try_event() else { break };
    match event {
        Event::Ready | Event::RefreshRequired { .. } => {
            ui.clear_continuations();
            ui.track(engine.submit(Command::Directory));
            let mut q = ViewQuery::new(ui.settings.preset);
            q.route = ui.route.clone();
            q.epoch = ui.navigation_epoch;
            ui.track(engine.submit(Command::View(q)));
            if let Some(key) = ui.open_key.clone() {
                ui.track(engine.submit(Command::Reader { key, after: None }));
            }
        },
        Event::Authorization(challenge) => ui.open_browser_and_offer_completion(challenge),
        Event::Reply { id, result } => ui.accept_if_still_requested(id, result),
        Event::Notice(Notice::Changed { accounts, threads, directory, list, reader, .. }) =>
            ui.refresh_affected(&mut engine, accounts, threads, directory, list, reader),
        Event::Notice(Notice::Account { account, state, delta }) => ui.set_sync(account, state, delta),
        Event::StartupFailed(reason) => ui.show_error(reason),
        Event::Stopped => ui.engine_stopped(),
    }
}
// If the drain budget was exhausted, request another frame.
// At window teardown: engine.shutdown(); observe Stopped. join() is for blocking CLI hosts.
```

`submit(Command) -> Result<u64, Fault>` is nonblocking. A successful ID gets one terminal reply. Read and write replies may arrive out of order: match their request IDs. A loading/failed reader notice need not advance the mail revision. Keep at most 16 outstanding; a 17th returns `Full` without accepting the command. Never replay a saved action merely because a notification was missed. Replies are separate from the 32-slot notification ring. On overflow the client receives **one** `RefreshRequired`: discard obsolete continuations, then request directory, current view and open reader. An empty changed-account set means visibility changed globally. `whole_account` means the named accounts supersede a potentially incomplete key list. A revision gap across *unrelated* notices need not trigger a repaint.

## Calls the Rune app needs

| Current data/transition | Command → answer |
|---|---|
| Navigator, switcher, account marks, scope names and badges | `Directory → DirectoryPage`: account ID/name/owner/address/hue/kind, sync status, rights, ordered mailboxes and roles, per-mailbox and unified total/unread counts. Five synthetic accounts appear only without a connected non-demo source. |
| Column attention, More and stacks; Runway split tabs; Editorial fresh/seen and masthead; Shelf day headers, inline bundle members | `View(ViewQuery) → ListPage`. Pass the existing `PresetId` and `Route`. Rows have stable conversation, header, stack or More keys; totals, sections, tabs and stack counts cover the **whole scope**. A row carries participants, lead, sender, preview, flags, message count, memberships and latest date. Shelf's bundle preview can page the inline members after opening the bundle. |
| Command menu mail hits | `Search(text) → Search(Vec<Summary>)`, up to six local FTS hits. Keep immediate command-name filtering in the client. |
| Reader, folded headers, quoted text, invites and attachment rows | `Reader { key, after } → ReaderPage`, oldest first, up to 16 headers/page. Each message has From/To/Cc, date, preview, quote, invite, attachment metadata and `NotLoaded / Loading / Loaded / Failed(Fault)`. `Hydrate { key, message }` fetches missing display text and referenced local raster CID parts, caches originals, prefers plain display text and emits a reader change. Returned display text is capped at 65,536 characters/message with an explicit `clipped` bit. |
| Open, implicit read-on-open, row hover, keyboard actions and stack actions | `Open { key, view, revision }`, or `Act { target, view, revision, edit }`. Edits are desired values (`Read(bool)`, `Star(bool)`), `Archive` and soft `Trash`. Use the displayed revision: stale targets are refused. The journal freezes actual entries; stack actions cover all eligible members, not the loaded page. An already-satisfied edit returns \`NoChange\`. Keep the returned local action ID for `Undo(id)`; a no-op needs no undo. |
| Add account settings and status | `Test(AccountInput)` validates without saving. `Add(AccountInput)` moves the password once into a verified IMAP connection flow and saves through the credential broker. `Remove(id)` deletes the local replica/credential. `Sync(id)` reports page and change counts. `Offline`, `AuthRequired`, `Certificate`, `ServerRefused`, `Credentials` and `Busy` are distinct displayable errors. |

**Paging and freshness:** default 64 list rows; hard limit 100. Continue with `after = page.next`, `at_revision = Some(page.revision)`, same view/epoch. A stale continuation returns `Stale`; request the first page and preserve selection by `Key { account, id }`, never a row index. Increment `epoch` for a new navigation/refresh. Editorial's opened mail remains in its original fresh section within an epoch even after its unread count falls.

**Authority:** synthetic read/star/archive/trash are durable, undoable **local-only** changes; nothing is transmitted. Opening or hydrating provider mail never marks it read. Provider mutations use the separate mail journal described below; the synthetic Act/Undo journal cannot write a provider. Use `Account.rights` for both visible controls and keyboard commands. Appearance, pane widths, focus, text edits, shortcuts and notice expiry remain host state. A host may preview an accepted intent during the short interval before its durable reply; revert on rejection.

## Sidebar, rows and bundles

Every mailbox lists through `View`, newest first. Outside an inbox (Starred, Drafts, Sent, All mail, Spam, Trash, any label or folder) every preset answers one plain list with day headings: no sections, tabs or bundles. An inbox with `route.all = true` is the same plain list, which is how a client keeps bundles off.

| Sidebar entry | Scope to pass | Name, role, parent and counts |
|---|---|---|
| Inbox, every account | `MailScope::Inboxes` | `DirectoryPage.unified` entry `@inboxes` (also `DirectoryPage.inbox`) |
| Starred | `MailScope::Starred` | `unified` `@starred` |
| Drafts | `Command::DraftRows { account: None, limit }` (local and provider drafts, newest first); provider drafts alone also list as `@drafts` | `unified` `@drafts`: `count.total` includes local drafts |
| Sent | `MailScope::Mailbox(MailboxId::new("@sent"))` | `unified` `@sent` |
| All mail (archive) | `"@live"` the same way | `unified` `@live` |
| Spam | `"@junk"` | `unified` `@junk` |
| Trash | `"@trash"` | `unified` `@trash` |
| One account's Inbox, Starred, Drafts, Sent, All mail or Archive, Spam, Trash | that account's `BoxInfo.id` from `DirectoryPage.boxes` with role `inbox`, `flagged`, `drafts`, `sent`, `all` or `archive`, `junk`, `trash` (Drafts: `DraftRows { account: Some(id) }`) | `BoxInfo.name`, `.role`, `.count` |
| Labels and folders | `BoxInfo.id` (role `custom`) | `.name` is the whole path ("Projects/Inbox app"); nest by `.parent` (the nearest existing ancestor's ID) and show `.leaf` ("Inbox app") at `.depth` |
| Leave out | boxes with `hidden == true` | Gmail categories, Unread, Important, Chat and other system labels; their scopes still list |

`DirectoryPage.unified` lists only roles some visible account has, in sidebar order. `boxes` come per account in sidebar order: Inbox, Starred, Drafts, Sent, Archive/All mail, Spam, Trash, then labels and folders by path without case, children after their parent, hidden ones last. Gmail system labels get their usual words ("Sent", "Spam", "Primary"); IMAP folder names are decoded from modified UTF-7 and use "/" for the server's hierarchy delimiter. An IMAP server without special-use attributes (GreenMail) gives no Sent or Trash role: those folders list as plain folders, because a role is never inferred from a name. `SubmitMail.scope` accepts the unified IDs too. Each `DraftRow` has `account`, `id`, `local` (false for a provider draft, opened as its conversation), `revision`, `conversation`, `to` (display names), `subject`, `preview` and `date`.

**Row facts.** `Summary.facts` (`Card`) carries `date` (the newest message, UTC ms), `unread` and `unread_count`, `messages` (a provider draft counts for none of these, nor for `sender`, `preview`, the subject or the row's place, unless drafts are all the conversation has), `starred`, `attachment` (a named part, or for Gmail mail synced with signals a top-level multipart/mixed), `draft` (a local reply or a provider draft in it), `invite`, `sender` (clean name, else the whole address, never shortened), `sender_address`, `preview` (whitespace collapsed; no invisible padding, tags or character references; up to 300 characters, no ellipsis), `category` and `basis`. `Summary.people` is a list of `Participant { name, address, me, sender }`: senders in order of first appearance, or, when every message is the person's own (Sent, provider drafts), the newest message's recipients with `sender: false`. Word `me: true` as "me". A From rewritten by a forwarding group ("Someone via Group" at one of the person's own addresses) is not the person. `lead` is the person the row is about, never "me". `participants` stays as a ready-made string for older views. Reader headers get the same clean preview.

**Bundles.** `category` is the bundle (`People` is never bundled) and `basis` says why, in short phrases joined by "; " ("Gmail filed it under Promotions", "per-conversation reply address; [tagged] subject", "List-Unsubscribe; List-Id", "you wrote in it", "no sign it was sent in bulk"). Provider mail is filed again whenever its conversation changes, from: whether the person wrote in it or has written to the sender (then always People), Gmail's own category labels, List-Id, List-Unsubscribe, Precedence, Auto-Submitted / X-Auto-Response-Suppress, Feedback-ID, a per-conversation Reply-To token, the sender address's shape (no-reply, notification and broadcast mailboxes, bulk-mail sending subdomains) and receipt, delivery, offer and alert words in the subject. Mail with no such evidence is People. Synthetic demo mail keeps the category it was made with. Keep bundles off by default (`route.all = true` for an inbox) and offer them as a choice.

**Helper and quit.** `inbox-network-path` exits by itself when its parent is gone, however the parent ended (end of file on its stdin pipe and a process-exit watch on the parent's PID), so a quit or crash leaves no helper and a second launch has exactly one. From the host's quit path call `engine.stop_within(Duration::from_millis(1500))`: it signals shutdown and waits for the owner to stop network work, checkpoint the write-ahead log to zero bytes and release the profile. The writer also caps the log at 4 MiB after each checkpoint. `INBOX_TEST_NATIVE_PATH=1` lets a marked test profile start the native helper, for checking this on a test server.

## What runs where

The owner serializes SQLite commits and local journal edits. A separate sleeping query thread serves directory/list/search/reader requests directly from a read-only WAL connection. Each answer reads its revision and data in one database snapshot; canonical changes, index updates and revision publish in one writer transaction. The initial Editorial epoch exchanges a freshness barrier with the owner; subsequent pages do not wait behind writes. A single Tokio I/O worker drives up to four independent account syncs; credential reads can use Tokio's blocking pool. Keychain save/removal is on the background owner, never Rune. Account generations reject late results after removal. Each committed page produces scoped invalidations and progress; reconnect resumes from the durable cursor. Polling defaults to 60 seconds, backs off exponentially to five minutes on failure, and schedules **no timer** when there is no account to poll. `shutdown()` signals out of band, cancels network tasks, and releases the profile before `Stopped`.

The SQLite scope index stores conversation membership, grouping fields, dates and counts, not bodies. Only changed conversation keys are reindexed; the dirty set survives interruption. First-time index creation or a timezone change is distinct from warm profile start. List requests fetch only their visible rows. No background thread rebuilds an idle view.

## Google read-only handoff

`AccountInput::Google(GoogleInput { name, oauth_config, api_base, paste })` uses the same `Command::Add`/ `Test` as IMAP. Pass a path to the KEY=VALUE config, not the client secret. Production uses the fixed Google HTTPS endpoints. For automated verification, create the profile with `Options.fixture = true`. Gmail then requires a loopback API origin with its own token endpoint; an unmarked profile refuses the override. Both IMAP and Gmail always use private credential files in marked profiles, even after restart. The configured Web application redirect is exact; no arbitrary-port substitution.

Keep the original request ID. `Event::Authorization(Authorization { request, url, mode })` is a **reliable** event, not completion of the command. Open the URL in the system browser, without logging it. In `CompletionMode::Loopback`, the engine handles the callback. In `CompletionMode::Paste`, send `Command::GoogleRedirect { request, url: Zeroizing<String> }` with the whole redirected URL once. The redirect command's `Answer::RedirectReceived` acknowledges handoff only; the original command's `Reply` reports success or failure. Attempts expire after five minutes; shutting down cancels pending attempts. Authorization URL Debug is redacted.

Directory kind is `google`; capabilities expose labels, native threading and history, with write authority determined by verified Gmail consent and the account’s local write switch. `SyncPages { account, max_pages }` counts completed provider pages. Gmail publishes committed newest-first slices earlier: refresh on `Notice::Changed` even while `Delta.pages` is still zero. Each slice stores its unconsumed IDs and next token in the same transaction as its headers, so restart resumes that page. Submit `Hydrate` requests for different visible messages together (three active Gmail bodies, six shared HTTP requests per account). `Delta.complete` distinguishes stopped backfill from a completed round. `Delta.labels` counts observed label-set changes without double-counting read/star as separate edits. Reader headers expose per-entry observed mailbox IDs and `PartMeta { id, mime, bytes, attachment, cached }`. A metadata-only message starts NotLoaded. Hydrating it replaces the delayed manifest atomically; plain is preferred for the text projection; RichBody exposes HTML and its referenced inline images. Other attachments carry metadata only. `Locate(thread_id)` resolves a client key; `Probe(key)` reads provider flags directly.

`SyncState::SignInNeeded` is durable and suppresses automatic polls. Re-run Add with the existing name for fresh consent; the verified address and API origin must match. The credential handle is rotated and the old one retired. Real profiles use the OS keychain; fixture refresh tokens remain in mode-0600 files throughout their lifecycle. `Fault::RateLimited(seconds)` carries a provider retry hint; short delays are waited out on the I/O worker, never in a Rune callback. The profile records the account’s remaining quota window on graceful transport shutdown. An interrupted transport starts the next owner with one full window already spent; there is no per-message quota database write.

**Coordinator follow-up — macOS signing:** Sign the CLI and the desktop client with stable identities before using real accounts across rebuilds. A login-keychain item’s ACL evaluates the requesting executable’s code identity for the requested operation, not just its name or path. An unsigned or ad hoc rebuild can cease to match the trusted build and trigger a user prompt. Each client must be authorized for the item; stable signing does not bypass a locked keychain or item policy.

## Reading, freshness and prefetch

One weighted budget and six HTTP slots serve each Gmail account. Interactive opens, explicit hydrations and manual checks come first; visible-view freshness is next, followed by speculative text and deep inventory. Low-priority work leaves 20 of the 100 rolling-window units and two HTTP slots available. Deep metadata is admitted in bursts of up to 40 units per 565 ms, leaving room for a full-message read within 455 ms when only inventory has spent quota. Waiting requests hold neither quota nor network slots. A cheap check can run while a larger read cannot fit; after four interactive admissions a waiting freshness check takes the next turn. Already dispatched provider requests still count. Search is a local WAL read and spends no provider quota.

- **Open:** submit `Open` with the selected key and displayed revision. Gmail returns the local reader immediately and hydrates missing messages, unread first and then newest. `reader.focus` is the preferred message; its chronological window is `reader.start`. On each reader change, submit `Reader { key, after: reader.start }`; consume per-message `ContentState` immediately. `ready` is the whole-thread loaded count, `failure` exposes a failed member outside the current window. Another open replaces the eager target; `CloseReaderFor { open }` stops eager reads only for that exact `submit(Open)` request ID, even on reopening the same key. Save the returned ID with the open intent; an obsolete or repeated close is `NoChange`. The legacy unit `CloseReader` is a no-op because its owner cannot be determined. Explicit `Hydrate` joins/promotes speculative work on the same message.
- **Refresh:** `CheckNew(account)` checks the current history head. A manual `Sync` or `SyncPages` during Gmail backfill does the same, rather than rejecting the request or waiting for inventory. A no-change check takes one history GET on a warm connection; changed messages may require metadata GETs. `Delta.visible_check` identifies the result: it does **not** mean backfill has finished. Changed head pages are committed separately. Late inventory results are rejected and the original request resumes from its last committed suffix.
- **Inventory:** Inbox newest first, then starred newest first, then account-wide mail including archived, spam and trash. The last pass is authoritative. IDs already seen in this generation do not require another metadata GET; history replay still covers changes during the scan. Existing continuations retain their old account-wide meaning.
- **Prefetch:** send `VisibleScope { account, scope }` on navigation, and every account's `RowsInView { account, conversations }` (on screen and the next screenful) as they change: a conversation sorted into another tab or folder while it is among them stays where it is until it isn't (at most 30 minutes). An unknown network path is fetched ahead on as an unmetered one. An IMAP account reads list previews for the rows in view first, then the newest 20 of the place (one connection, a folder's in one fetch, on the background readers' shared clock; the newest 1,000 kept). On a metered or constrained path nothing is fetched in bulk: previews for the rows in view alone. Offline, nothing. Only the long-running service and the app's engine fetch ahead: a one-shot process (`Options::prefetch` false, every inboxctl command but `preview-timing` and `--unmetered` test runs) reads what's stored. The default working set is the newest 20 Inbox conversations by date, with starred filling unused slots. Within the selected set, unread conversations warm first; older unread mail cannot displace a newer read conversation. An explicitly visible scope takes precedence. `Account.prefetch` reports path, target/ready conversations, speculative messages/bytes, active and capped. Readiness covers *all currently indexed members*, so new thread members can reopen work. One speculative message at a time; at most 20 conversations, 640 messages, 512 KiB per message and 8 MiB combined original + display bytes per account. Only speculative rows are evicted on view rotation. An opened conversation is retained as demand content. No binary attachment bytes are prefetched.
- **Network:** unknown, offline, metered and constrained paths disallow prefetch. `NetworkChanged(NetworkPath)` cancels queued/in-flight speculation; successful connectivity or an unmetered path resumes it. Long-lived macOS engines use a sleeping Network.framework path monitor. Cargo puts `inbox-network-path` beside the binary; bundle/sign that helper beside the executable in a distribution. An explicit host `NetworkChanged` takes over path reporting and stops that helper. Hosts on other platforms should supply their native cost/path signal (Windows ConnectionCost, Linux NetworkManager); unknown stays paused. Marked fixtures inject path transitions and never start the native monitor. Short-lived CLI reads do not start speculative work.

## Account settings and stack previews

- **Cancel Google:** `CancelGoogle { request }` takes the original Test/Add ID, removes the pending name immediately, aborts the listener/exchange and returns `Configured`. The original request gets exactly one `Err(Stale)`; an already finished attempt cannot be cancelled retroactively. Do not send an empty redirected URL.
- **Name and identity:** pass the display name verbatim in `GoogleInput.name` or `ImapInput.name`, not a slug. Names are nonblank, up to 4 KiB, and cannot contain NUL. Stable internal IDs remain separate: compatible short names keep their previous key convention; free-form names get provider-qualified UUIDs. Use `Directory.accounts[].info.id` for future requests and `.name` for display. For IMAP use `AccountInput::ImapWithIdentity { connection, identity: MailIdentity { name, address } }`. The old `Imap` input still works; an email-shaped login is a fallback, a bare username is not an email address. `SetImapIdentity` repairs an old account without reconnecting. Directory `.info.owner` and `.info.address` are retained independently of login; render “Me” when `ReaderMessage.from_me` is true. Comparisons are case-insensitive and scoped to that message’s account.
- **Last successful sync:** `Account.last_synced_ms: Option<i64>` is UTC Unix milliseconds read from the profile, including successful bounded or no-change rounds and live-head checks. A new account has `None`; a failure does not advance the previous value. The app no longer needs its own clock or settings file to reconstruct this field.
- **Test → Add:** use `PrepareImap { connection, identity }` instead of Test when the person may save the result. `Prepared(ticket)` means TLS/login/discovery succeeded but no account or credential was saved. `AddPrepared(ticket)` consumes the tested settings and secret exactly once. `DiscardPrepared(ticket)` on edit/cancel. Tickets are confined to one engine, expire after 120 seconds, and at most four are retained; shutdown drops and zeroizes them. Legacy Test/Add remain supported.
- **New IMAP password:** move a zeroizing string into `SetImapPassword { account, password, outgoing }` (`outgoing`: whether the outgoing server's own was asked for; left out, the engine goes by the account's trouble). The engine verifies it against the saved host, TLS policy and username before replacing the secret; account ID, checkpoint, messages, bodies and journal are unchanged. A failed check leaves the old credential untouched. The outgoing server that shares it is asked too and stays, with what waits to be sent; only one that turns the new password down twice, and that a lookup of the address finds again, is dropped and set up anew.
- **Bundle/stack preview:** submit `StackPreview { view, stack, limit }` using the current scope, preset, epoch and `at_revision`. `StackMembers { total, members }` returns the newest matching conversation summaries, up to 12, from one WAL snapshot. It does not fetch bodies, change the selected stack or page its entire membership.
- **Provider errors:** `Fault::Provider(p)` includes `p.kind`, optional HTTP status and retry delay, plus sanitized machine reason/domain. Use `p.sentence()` for the user. `Fault::retry_after()` supports both existing rate-limit faults and detailed provider throttles. Invalid local response data and reader limits are distinct from provider rejections. Unknown provider symbols are not copied into logs.

**Packaging:** on macOS a long-lived automatic engine with Google accounts and no host-supplied path tries the `inbox-network-path` executable beside the process executable. Debug builds can also use the build-time helper path. A missing/unlaunchable helper leaves the path **Unknown**, so speculative body fetches stay off; manual reads and ordinary header sync still work. If the helper exits, the engine returns to Unknown. A host can set `Options.network_path` or send `NetworkChanged(path)` itself; an explicit update stops the native helper and takes over. Bundling the helper is optional when the host supplies trustworthy path changes.

**UI build adjustment:** the exhaustive `mail::dir::sentence` match needs `Fault::Provider(p) => p.sentence(),`. Existing `ImapInput` literals, ordinary `Test`/`Add`, and `GoogleRedirect` remain valid. To use the improvements, stop slugging the form label, pass the separate IMAP identity, keep only the prepared ticket after testing, and use `CancelGoogle` instead of a fabricated callback.

A failed Gmail member has its own `ContentState::Failed`. Eager reading continues to the other members; `ready` and `failed` are conversation totals. Reopening retries failed members. A valid base64url body in a complete HTTP response uses its actual decoded byte count. Gmail's declared size does not attest transport completeness. Root and nested text share the manifest/depth planner; external display text follows the attachment endpoint. Byte and nesting caps still apply. With `--diagnose-http`, one sanitized line per observed MIME part reports depth, allowlisted type (`other` otherwise), filename/attachment-ID presence, declared and decoded sizes, inline presence and a fixed check name.

On an unmetered path, IMAP warms **snippets**, not bodies: the newest member of each of the first 20 conversations in the visible scope. IMAP uses a separate cancellable connection, `EXAMINE`, UIDVALIDITY, UID/section/origin checks and at most 4,096 transfer bytes via partial `BODY.PEEK`. Interactive reads displace that work; changing scope or network fences obsolete completions. The durable 20-entry cache holds at most 220 characters per snippet. List and reader projections can show it while content stays `NotLoaded`; full hydration still fetches the whole part. Unsupported transfer encodings skip the preview; text decoding honors declared charsets and falls back for missing/unknown ones. Use `inboxctl --profile "$P" --fixture preview-timing ACCOUNT [--cancel]` on a fixture to observe the lane.

`ReaderMessage.header.size_estimate: Option<u32>` comes from Gmail metadata `sizeEstimate` or IMAP `RFC822.SIZE`, with no body request. Older headers without an estimate remain `None`. `header.unread: bool` is the individual entry's current read flag, independent of the thread total and body cache. Source implementations constructing an `inbox_source::Entry` supply `size_estimate: None` if unavailable.

Directory snapshots derive `Account.backfill` (`NotStarted`, `Partial`, `Complete`, or `Local`) from the durable main inventory cursor / folder checkpoints, including on the first read at launch. Gmail freshness history does not finish the inventory. Pair this with `sync` for current activity. `last_checked_ms` records when a check started, including failed attempts; `last_synced_ms` still means success. Pre-upgrade accounts use their last known successful check until the next attempt.

Thread and member `Row::key()` now return `Key::row_key()`: an opaque account-qualified string. Use `summary.key.id` for a provider conversation ID, and `key.row_key()` for reveal/selection. Headings, stacks and More rows keep their existing keys. Arbitrary ordinal seek is deferred: the current index still walks OFFSET. Bounded jumps require a per-filter, revision-consistent rank index (or sparse rank anchors with bounded keyset scans), including section headings and expanded bundles.

### Small interactive Gmail reads
For an explicit open/hydrate with an unknown message estimate or a known estimate ≤256 KiB, use one `messages.get(format=full,fields=id,threadId,payload)` with a 512 KiB wire cap. Discard non-display parts. External display text and referenced raster CID images can require a bounded attachment GET; unrelated files are not separately fetched. Oversized responses fall back to the bounded manifest; known larger messages and speculation keep the targeted planner. History and inventory repair a missing estimate from metadata they already need to fetch; no quota-consuming migration scan. Identity is verified once per pooled account/grant, not once per open. Reauthorization retires the pool.

[Google Gmail quotas, **Per-method quota usage**](https://developers.google.com/workspace/gmail/api/reference/quota#per-method_quota_usage): messages.get costs 20 for metadata/minimal and 60 for full/raw/html; a narrower fields mask is not a discount. Profile costs 1, attachments.get 20. The published user limit is 6,000/minute, not a hard 100/second. Bulk requests still obey the 100-unit short window. Explicit reader requests, including masked fallback stages, can bypass that window while the account is healthy. All lanes debit a shared 300-unit bucket refilling at 95 units/s (at most 6,000 in any rolling minute). Graceful handoff persists the refill deadline; after a crash or migration without a saved deadline credit starts empty. Rate-limit recovery still enforces the reduced short window. A cold process may still need a refresh and identity lookup.

For comparable latency use a loopback stand-in with 425 ms RTT ±75 ms and rolling 6,000/min quota; compare two **different uncached** conversations, never a reopened cached message: `read-timing ACCOUNT --uncached --pair --diagnose-http`. Cold includes engine startup; warm includes foreground scheduling in that same process. With only one uncached candidate the second measurement is unavailable.


## Provider mail actions

Read `Account.write_rights` from `Command::Directory`. It lists read, star, Archive/Trash destinations, mutable Gmail label IDs, IMAP move destinations and per-folder flag permissions. Google accounts start read-only on every profile. Only a fresh, successful modify authorization for that same mailbox enables writes. The initial token response must explicitly include `gmail.modify`; a later refresh may omit unchanged scopes, but cannot add write authority. Real IMAP remains read-only; fixture IMAP accounts start without a write policy.

| Desktop intent | Engine call |
|---|---|
| Mark read / unread | `SubmitMail { key, scope, revision, action: MailAction::Read(true / false) }` |
| Star / unstar | Same command, `MailAction::Star(true / false)` |
| Archive / move to trash | Same command, `MailAction::Archive` / `MailAction::Trash` |
| Apply / remove a Gmail label | Same command, `MailAction::Label { collection: id, apply: true / false }` |
| Move an IMAP occurrence | Same command, `MailAction::Move { collection: id }` |
| Undo / inspect per-message result | `UndoMail(op)` / `MailReceipt(op)`. Compensation returns its own `Action(inverse_op)`. |
| Allow Gmail changes | `AuthorizeGoogleModify { account, paste }`, then the normal Authorization/GoogleRedirect flow above. Match `Fault::Provider(p)` with `p.kind == Permission && p.reason == "modifyScopeRequired"` to offer it. |
| Turn off Google changes locally | `DisableGoogleWrites { account }`: cancel unsent actions and release their overlays atomically. The existing grant remains usable for reads. Already-issued requests cannot be recalled; an unresolved sending receipt becomes `disabled-unknown` and is never replayed. A fresh modify authorization is required to re-enable. |
| Enable IMAP changes / choose destinations | `ConfigureImapWrites { account, archive, trash }`; pass existing collection IDs or None to use a unique discovered special-use role. |

Use the displayed revision and opening collection ID (or `@inboxes`, `@live`, `@starred`). `Action(op)` means the frozen targets, undo preimages and visible projection are durable; it does not mean the server accepted them. `NoChange` has no undo. A writer with automatic sync enabled interrupts backfill at its durable cursor and drains the account queue before resuming. Manual-sync clients submit `Sync(account)` to drain; offline clients can leave the queue on disk indefinitely.

The writer probes one frozen member, claims it in SQLite, sends only the desired field delta, then rereads that member before releasing its overlay. Receipts distinguish queued, sending, uncertain (needs a probe), applied, satisfied (already true on server; no inverse), gone, conflict, waiting and canceled. Same-entry commands keep FIFO order. A five-second UI notice does not shorten the 24-hour durable undo window. Read-only consent or a locally disabled write policy is refused before enqueue with `modifyScopeRequired`; an expired grant pauses the queue, which resumes after fresh consent for the same address. An IMAP login refusal also pauses the queue across restart; `SetImapPassword { account, password }` verifies the replacement before resuming. Undo skips a member whose touched field has a newer edit and reports its conflict separately from successful members. See [CLI checks](inboxctl.md#provider-actions-on-test-servers).


For an exact-message Gmail first-use check use `CompareGoogleStar { account, message }` → `GoogleStar { local, server }`, then `StarGoogleMessage { account, message }` → `Action(op)`. Both require a locally bound Gmail message and an otherwise idle mail queue. `inboxctl mail star-check` drives these with bounded sync, receipt inspection and guarded undo; it never acts on the whole thread.

## Compose, hold and submission

Drafts are local SQLite records, never provider drafts. No compose command accepts attachment or HTML parts. Fields contain a subject, UTF-8 plain body, and separate To/Cc/Bcc mailbox lists. Each list element can be an address or a display-name mailbox. Draft fields can be incomplete; freeze validates addresses, control characters, count and byte limits. The MIME builder fixes Date, Message-ID, encoded headers, transfer encoding and envelope once. SMTP excludes Bcc from the delivery headers; Gmail receives the Bcc header for routing. The private sender copy retains Bcc.

| Host operation | Engine command and result |
|---|---|
| Start composing | `BeginDraft { account, mode: New / Reply / ReplyAll / Forward, parent, from }` → `Draft`. Parent is the **entry ID** of the original. Hydrate it first if its text is not local (`hydrateOriginal`); legacy missing threading headers are fetched on demand. |
| Save as typed | `SaveDraft { id, revision, fields, from }` → updated draft and revision. None retains its From choice. Serialize saves; a stale revision cannot overwrite a newer edit. |
| Reopen / discard | `GetDraft(id)`, `ListDrafts(account)`, `DiscardDraft { id, revision }`. |
| Send / undo during hold | `SendDraft { id, revision }` → `Submission(Outgoing)`. Show its ID and `due_ms`; `UndoSend(id)` before the deadline returns the exact editable draft without a transmission. After it too, for as long as nothing of the message has left (the server is only being connected to); refused once it has begun. |
| Outgoing UI | `Outgoing(id)` / `ListOutgoing(account)`; subscribe to committed outgoing changes before the initial list. `held` → `submitting` → `accepted` or `rejected`; `uncertain` needs a Sent lookup. `unconfirmed` means the lookup did not find the ID. Filing state is independent of submission state. |
| Check or retry an unclear result | A sync or `DriveOutgoing(id)` checks Sent. Only for `unconfirmed` offer explicit `RetrySend(id)`: probe again, accept a unique match or re-arm the same frozen MIME for another ten-second hold if absent. Ambiguous/multiple matches never authorize a resend. |
| Capability / account setup | `Directory` → `Account.rights.can_send`, `Account.identities`. Google requires modify consent. `TestSmtp { account, host, port, tls, user, password, sent, append }` verifies SMTP authentication and the selected IMAP Sent folder before saving settings. Omitted credentials explicitly link to IMAP. |
| Developer diagnostic | `inboxctl mail send-check` explicitly sends between configured accounts. It never enables sending or sets the filing policy. |

For replies, Reply-To takes precedence over From; so it does for mail from the person to nobody but the person (their website's contact form), while a reply to mail they sent to others goes on with those others. Reply-all deduplicates the original participants and omits account-owned addresses, also with a +tag; an address that only the delivery headers name may be a group and stays. Forwards start with no recipients and a quoted plain-text original. Both replies and forwards keep the original subject, parent Message-ID, bounded References and Gmail thread ID to stay in the original conversation.

Send-as discovery uses Gmail `users.settings.sendAs.list` during setup and on the first sync after six hours. The pinned Gmail discovery specification permits both **gmail.readonly** and **gmail.modify**; no additional scope is requested. Reader ownership includes all saved send-as addresses. For composing, only verified identities are eligible: explicit From wins, then the first verified addressed To/Cc alias for a reply/forward (then a matching Bcc/Delivered-To/X-Original-To identity where available), then the provider default. Delivery-only addresses select an identity; they never become reply-all recipients. Unknown or pending From returns `fromNotVerified`; recheck at freeze and release. IMAP has its single stored identity.

The ten-second deadline and frozen payload survive process death. An automatic owner interrupts background inventory when the hold expires; manual owners drain with Sync or DriveOutgoing. Offline, signed-out or closed processes cannot release the hold until an owner can run. An interrupted submitting claim is **never** converted back into a send job. Gmail sends one `messages.send` POST without transport retries. SMTP uses authenticated implicit TLS or required STARTTLS; any refused recipient aborts before DATA rather than sending a partial envelope. A missing post-DATA/POST acknowledgement means “could not confirm,” not rejection. Delivery to a recipient can have happened even if Sent has no match; manual retry can therefore duplicate mail.

Acceptance publishes a readable local copy in the sender conversation in one writer transaction. Sync replaces it in the same transaction that inserts the matched provider Sent occurrence, preserving the body. IMAP filing is explicit: use server filing or a separate journaled APPEND to the mapped Sent folder. Lost APPEND acknowledgements are probed; filing failures never retry SMTP.

Gmail snippets are escaped **text**: decode named and numeric references once, without interpreting tags. Existing Gmail rows and their FTS previews are corrected in one local, bounded-memory migration. IMAP plain-text snippets remain literal; HTML MIME previews already decode character references during text conversion.


Attachments would require immutable local blobs pinned through draft/hold/retry, MIME multipart/mixed with safe filenames, and transfer-size or resumable-upload limits. HTML composition would require an editor/sanitization policy plus multipart/alternative with a plain-text fallback; quoted source HTML is not sent verbatim.

## Compose and HTML reader API handoff

**People.** `People { account: Option<String>, query, limit }` → `Answer::People`. Pass an account ID, or None for all visible accounts. The first writer builds a local correspondent index; new mail and accepted submissions update it. Prefixes match names, words or addresses. Empty input gives top suggestions. Previously written recipients rank first, then recency and address. Results deduplicate across accounts and cap at 32. Omit no-reply/do-not-reply/bounce/list-owner-style addresses, common newsletter/notification/list mailboxes and lists.* domains. This is an address heuristic; no network lookup or body hydration.

**Outgoing.** Subscribe with `Engine::subscribe_outgoing()` before `ListOutgoing(account)`. Each record includes the frozen draft fields, sender, optional conversation, state, filing, failure and absolute hold deadline. New unbound sends have no conversation yet; replies retain their parent, and acceptance adds the provider binding. The list includes all active/unclear rows plus recent history. The engine exports `OutgoingSubscription`, `SendCheckSubscription`, and `SubscriptionError` so a host need not depend on Tokio directly. Drain with `try_recv()` on engine wake; each change has account, action ID, state and filing. On lag re-list. No one-second timer is necessary.

**Rejection.** An explicit rejection saves `Outgoing.failure: Option<SendFailure>` and restores `Outgoing.draft.id` with the same revision and conversation in one transaction. Variants: `RecipientRefused`, `MessageTooLarge`, `SignInNeeded`, `SenderNotAllowed`, `RateLimited { retry_after }`, `ServerSaidNo { code, text }`. Treat the bounded, single-line server text as untrusted plain text. An unclear result instead follows the existing Sent lookup; it does not restore a draft and implicitly send again.

**Drafts.** Use `draft.authored_body()` and `draft.quote`. `SaveDraftParts { id, revision, fields, quote, from }` takes authored-only `fields.body` and the independently editable quote. Legacy `SaveDraft` and the combined `fields.body` remain usable. Old generated quotes are imported once; ambiguous legacy text remains authored. After `DiscardDraft { id, revision }`, `UndoDiscardDraft { id, revision }` consumes that specific discard within ten seconds and restores the same draft ID with a new revision.

**Settings.** `RenameAccount { account, name }` changes only the display label. Account setup tests SMTP authentication without submitting mail.

**HTML.** `RichBody { key, message }` → `Answer::RichBody(Option<HtmlBody>)`. Use `html` (valid UTF-8 markup) and map each `inline_images` entry’s `content_id`, `mime` and `bytes` to a renderer inline part. The lookup is scoped to account/conversation/message. If `legacy_metadata` is true, explicit `Hydrate` repairs old metadata transactionally when online. Both body queries themselves are local-only. `Body` still returns `Option<Vec<u8>>`, now the UTF-8 encoding of the decoded HTML.

Only message-local PNG/JPEG/GIF/WebP/BMP/AVIF referenced by image/source attributes, backgrounds or CSS URLs are eligible. Normalize MIME brackets and CID URI escaping. Skip oversized, duplicate-ID and unrelated resources. The existing unsafe mixed-depth Gmail restriction remains; speculation defers messages requiring binary resources to an explicit open. Bounds: 8 MiB/part, 16 MiB/materialization, 512 MiB/profile and at most 32 inline images. Preserve original MIME bytes. Decode by BOM or declared charset, then early HTML meta, valid UTF-8 or Windows-1252 fallback. Gmail may return already-transcoded non-ASCII UTF-8 under the original legacy MIME label. IMAP decodes the actual transfer-decoded octets.

**Action receipts and dates.** Read `MailReceipt.reason` for `ServerRejected`, `UndoConflict` or `StateConflict` rather than interpreting the legacy state string. Old receipts without a saved cause have None. Gmail accepts integer or fractional milliseconds as JSON numbers or strings; fractions truncate toward zero and integers retain full precision.

**Compatibility.** The current desktop compiles unchanged. Existing commands, `DraftFields` literals, notice matches and store save/discard/settle calls remain usable. Downstream adapter literals: set `Part.charset`, `Part.cid` and `FetchedPart.binary` to None unless supplied. Set `Draft.quote` to an empty string for a new draft and `Job.reason` to None; consume expanded `Outgoing` from the engine (new fields: conversation, sender, draft, failure). Handle new variants in exhaustive `Command`, `Answer`, and `SourceError` matches, including `SendRejected`. `Body` is now renderer-ready UTF-8, not a byte-preserving MIME export.

## Robustness (engine round 2)

### Old mail, backfill and mailbox state
- **Header repair.** Mail synced before header evidence was kept is re-read quietly (Gmail metadata, IMAP header fields, never bodies) in batches of 12 (Gmail) or 48 (IMAP), at backfill priority, only with automatic sync on an unmetered path while the account is idle. Progress: `Account.repair { pending, active }`; nothing to show while `pending` is 0.
- **Backfill.** `Account.inventory { messages, of_about }` ("3,200 of about 41,000"; `of_about` is Gmail's own count, None for IMAP). A Gmail history gap (404) relists IDs instead of downloading again and fetches only new or changed messages. `BoxInfo.backfill` per mailbox and unified scope: `Complete` (an empty mailbox is empty for good), `Pending` or `Unknown`.
- **Sent and Drafts rows** never read as unread (`unread` false, `unread_count` 0, list and directory unread 0) and name who the mail went to ("to:" people, from the newest message filed in Sent), or the person when it went only to their own addresses.

### Reading
- `ReaderMessage.text`: `Here`, `NotFetched { parts_known }` (show the preview and offer to fetch; offline, say so; `parts_known` is false while even its attachments are unknown) or `NoText` (no text part).
- `Header.problem`: None when the message read whole, else a reason to show beside it: `headerTooLarge` (over 256 KiB, read to the limit), `unreadableHeader` (listed as "(no subject)" from "Unknown"), `unreadableStructure` (its first part offered as plain text), `unreadableMessage` (only flags could be read), `encrypted` (PGP/MIME or S/MIME enveloped). Opening can still fail for one message with `Fault::Provider` reason `responseLimit` (a text part over the reader's limit) or `unreadablePart`. One bad message never fails its neighbours' sync.
- Raw 8-bit header bytes that are not UTF-8 read as Windows-1252.

### Attachments
`Attachment { key, message, part }` fetches one part into `<profile>/attachments` (512 MiB LRU, 64 MiB per file) or answers from the cache offline; `SaveAttachment { …, to, overwrite }`; `CancelAttachment`. Progress comes through `subscribe_transfers` (`TransferProgress`; totals are the declared size, for IMAP the encoded size). Refusals: `attachmentTooLarge`, `attachmentUnavailable`, `fileExists`, `noSuchFolder`, `Offline`, `Stale`. `FileInfo { id, name (safe), inline, cached, detected }`.

### Search
`SearchMail { text, scope, limit, after }` → `SearchPage { hits (row and byte ranges), total (up to 1,000), more, next, indexing }`. Words (the last as a prefix), "phrases", from:, to:, subject:, has:attachment, is:, in:, before:/after:, older_than:/newer_than:. Diacritics fold, CJK matches per character, emoji match. A profile from an older build indexes existing mail in the background; while `indexing` is above 0 results may be incomplete.

### Bad networks and local trouble
- Reads (never writes) retry a dropped connection, a cut-off body or a 5xx up to 4 times (0.5–4 s) and a rate limit up to 5 times, so a page no longer fails on one bad request.
- `DirectoryPage.disk_full`: a write failed because the disk is full. Mail already here still reads; the sync fails with `Storage`; the next round that saves clears it.
- `check_profile(dir)` → `ProfileCheck { Missing, Ready, NewerVersion { schema, supported }, Unreadable }`, before starting: a newer profile is refused and never changed.
- A second writer gets `Busy`. A clock set back no longer holds a send past its 10 s window.

### Undo
Every mail action's receipt (`Answer::Action(op)`) can be undone on its own (`UndoMail(op)`) for 24 h, in any order, while later actions stand. An undo conflicts only when a later action changed the same field of the same message. The app keeps the stack. `Answer::NoChange` means nothing changed and there is no receipt, so do not say "Archived". Archiving a Gmail draft is such a case: the draft is not in the Inbox. On IMAP, archiving a draft moves it.

### Labels
A label whose parent label does not exist is a top-level row named by its whole path ("Projects/2024"), so nothing is hidden. A parent that exists nests it.

### Drafts on the server
`ContinueDraft { account, entry }` turns a provider draft (a DraftRow with `local` false) into this app's draft (To, Cc, subject, text; a reply stays a reply). While it exists the provider draft leaves DraftRows. When it is sent and the provider accepts it, or discarded and the 10 s undo has passed, the provider's copy is deleted (Gmail drafts.delete; IMAP `\Deleted` and UID EXPUNGE of that message only, which needs UIDPLUS) and its row goes. `CleanDrafts(account)` does that now.

### IMAP at Gmail's level
- **Prefetch:** after previews, the newest 20 conversations' whole text, as for Gmail (8 MiB budget, unmetered only).
- **Roles:** `SetMailboxRole { account, role, mailbox }` names the Sent, Drafts, Archive, Trash or Junk folder where the server has no SPECIAL-USE (None clears it). It wins over the server's role and survives rediscovery. See `BoxInfo.assigned` and `BoxInfo.suggested_role` (by name, in about 20 languages). Gmail refuses.
- **Sending over IMAP needs:** an authenticated outgoing server and a From address. Folder write grants are independent.
- **Changes over IMAP need:** a writable SELECT (not READ-ONLY, not UIDNOTSTICKY); PERMANENTFLAGS with `\Seen` (read), `\Flagged` (star) and `\Deleted` (draft removal); MOVE and UIDPLUS for archive, trash and move (refused without them, never copy-and-expunge); UIDPLUS for draft removal. CONDSTORE, when present, makes flag changes conflict-safe.
- **Shown on GreenMail** (IMAP4rev1 LITERAL+ UIDPLUS SORT IDLE MOVE; no SPECIAL-USE, no CONDSTORE): read, unread, star, unstar, archive and trash on the server; undo in any order; SMTPS send with append into an assigned Sent and a send check across two accounts; Drafts by assigned role; draft removal by UID EXPUNGE.
- **Not shown:** CONDSTORE conflict detection (GreenMail lacks it), STARTTLS SMTP, servers that file Sent themselves, and any real server. IMAP writes are still enabled only for marked fixture profiles on loopback (`ConfigureImapWrites`). Turning them on for real accounts is a product decision plus credentials held in the keychain, not more engine work.

## List-Unsubscribe (round 3; shape fixed first so the reader can build against it)

`ReaderMessage.header.unsubscribe: Option<Unsubscribe>`. None when the message has no usable List-Unsubscribe header.

```rust
pub struct Unsubscribe {
    /// https targets from List-Unsubscribe, in header order (http and other schemes are dropped).
    pub https: Vec<String>,
    /// mailto targets, parsed: the address and the subject and body the URL asks for.
    pub mailto: Vec<UnsubscribeMail>,
    /// RFC 8058: "List-Unsubscribe-Post: List-Unsubscribe=One-Click" is present and there is
    /// an https target. The engine cannot check the DKIM signature RFC 8058 also asks for.
    pub one_click: bool,
}
pub struct UnsubscribeMail { pub to: String, pub subject: String, pub body: String }
```

Command:

```rust
Command::Unsubscribe { key: Key, message: String, how: UnsubscribeHow }
pub enum UnsubscribeHow { OneClick, Mail }
```

- `OneClick` POSTs `List-Unsubscribe=One-Click` (application/x-www-form-urlencoded, no cookies, no redirects followed) to the first https target and answers `Answer::Configured`. A refusal is `Fault::Provider` with reason `unsubscribeRefused` (any non-2xx) or `Offline`.
- `Mail` sends to the first mailto target when the person chooses email unsubscribe. It returns `Answer::Submission` and uses the normal hold and Undo.
- Only the mail form needs an outgoing transport. A link-only header opens in the browser.


## Round 3

### Search
- `SearchMail` pages from a snapshot taken on the first page (up to 1,000 conversations, `more` beyond): no page repeats or skips. Cursors are `search:<snapshot>:<offset>`; the 8 newest snapshots stay pageable, an older cursor answers `Stale` (search again). `SearchPage.changed`: mail changed since the first page (order kept, rows current, gone ones left out).
- `SearchPage.rejected: [Rejected { token, reason }]`: `badDate`, `badAge`, `unknownIs`, `unknownHas`, `noSuchMailbox`, `orNeedsText`, `leftOut` (`-acme`: words can't be left out yet, so what's found may have it), `noWords` (signs alone: `$`). Those are left out of the query; when nothing else is asked for, nothing is found. An action on everything a search finds is refused while anything is rejected.
- `Matches.addresses: [AddressMatch { name, address, ranges }]` and `Matches.body: Option<Excerpt { text, ranges }>`.
- The scope is applied in the query before the limit. The command menu's `Search` (six best, All mail) has no scope: "This mailbox" uses `SearchMail`.

### New mail and sync
- `CheckNow(Option<account>)` checks at once and clears the backoff ("Try now"). `SetForeground(bool)`: while a window is active, every 15 s (Gmail: one history.list, 2 units); otherwise the 60 s poll. IMAP servers with IDLE report new mail as it arrives (one more connection per account, renewed every 25 minutes).
- Coming forward (`SetForeground(true)` after false) and the network coming back (`NetworkChanged` from Offline) have a quick look for new mail (`worker/live.rs` `freshen`): per account, skipped if a round or look ended well in the last 15 s (an IDLE push's look included), if one is under way, or if the account is cooling down, failing, signed out or writing; no backoff is cleared. Gmail: one history.list. IMAP: the inbox's UIDs above the last known one, 32 at most, on a connection of its own (a round follows at once for more), and IDLE set up again if it went. Agents and inboxctl get the same with `SetForeground`, or an undebounced look with `CheckNow`.
- `Account.trouble: Option<Trouble { kind, since_ms, attempts, next_attempt_ms }>`, with kinds Offline, SignIn, Certificate, ServerRefusing, RateLimited, Unavailable, Storage and Other. `Fault::trouble_kind()` maps any failure.
- `NewMail { after, limit }` → `Arrivals(ArrivalPage { items: [Arrival { seq, key, message, from, address, subject, preview, arrived_ms, date_ms }], last })`: messages that arrived after the account was first caught up, unread, in an inbox, not the person's own. Keep `last`.
- `Outgoing.waiting: Option<Waiting { reason, next_try_ms }>` (held, checking, or the account's trouble kind).
- Gmail cost: since May 2026 a metadata read costs 20 units and a user gets 6,000 a minute, so 3,000 new messages take at least 10 minutes. The first page of each round reads 16, so the newest arrive within seconds.

### Attachments and files
- IMAP: types and names are decoded (encoded words, RFC 2231 continuations). `FileInfo.size_estimated` marks a decoded size estimated from the encoded one (exact once fetched). `FileInfo.too_large` and `ATTACHMENT_LIMIT` (64 MiB). Parts come in message order. A cancelled fetch leaves no file. An attached .eml is fetched with its header.
- `FileInfo.calendar: Option<CalendarFacts { method, title, start, end, start_ms, end_ms, all_day, location, organizer, organizer_address }>` and `FileInfo.message: Option<MessageFacts { subject, from, date, date_ms }>` once the file is fetched.

### Reading and writing
- `ReaderMessage.text_cut: Option<TextCut { part, shown_bytes, total_bytes }>`: an IMAP text part over 8 MB shows its first 256 KB; pass `part` to Attachment/SaveAttachment for the whole text. Gmail still answers `responseLimit` for such a body.
- `ReaderMessage.from_raw`; `header.from`, To and Cc names are cleaned of stray quotes.
- `Header.unsubscribe` and `Command::Unsubscribe { key, message, how }` (above). `Header.images_allowed`; `ImageSenders`, `AllowImages { sender, account, added_ms }` (undo with the removed entry's time) and `ForbidImages(sender)`, each answering `ImageSenders`.
- Replies: the person is every address of the account, the From is compared by address, recipients are one per address (named form kept), and a reply to one's own mail goes to its To. `ContinueDraft` keeps Bcc. A discarded continued draft's server copy goes when the undo window ends.

### Scale (release build, 500,000 messages, 125,000 conversations, 300 labels)
Open to the directory 9.6 ms (first rows 17 ms). List pages 16–20 ms at any depth. A reader opens in 0.4 ms (2.2 ms for 400 messages). Search: first page 40–174 ms, deep pages 11–28 ms. Archive 3 ms, undo 1.4 ms. Memory 15–35 MB. Database 944 MB (385 MB at 200,000).
- **The app should change:** each list change reloads up to 600 rows from the top (`mail/mod.rs` `changed` → `LoadKind::Buffer`, `REFRESH_CAP`), about six pages of 20 ms at this size, for every sync page. Coalesce reloads during a sync (at most every 0.5–1 s) and reload only what is visible plus the read-ahead.

## Backfill time left (round 4; the name fixed first for the first-run wording)

`Account.inventory.eta: Option<BackfillEta>`

```rust
pub struct BackfillEta {
    /// Seconds until the mailbox is whole at the current pace ("about 2 hours"). Round it in
    /// words; it moves as the pace changes.
    pub seconds: u64,
    /// Messages still to download, and the provider's quota units they will cost.
    pub messages_left: u64,
    pub units_left: u64,
    /// When this was worked out (UTC ms). Refreshed after each backfill page.
    pub updated_ms: i64,
    /// False until a few pages have run: the first figure comes from the quota alone.
    pub measured: bool,
}
```

None when the account has nothing left to download (backfill Complete or Local) or its size is unknown (IMAP before the first folder listing). For Gmail, `messages_left` is the profile's message count minus the messages here, and `seconds` is `units_left` divided by the units the account actually spent per second over the last pages (at first the quota's sustained rate). For IMAP, both come from the folders' message counts and the measured messages per second.


## Round 4

### Schema versions
- `user_version` is the profile's shape and rises with every change to it (table, column, index, trigger or meaning). `schema_compat.min_reader` is the oldest shape a build must know to open it: it rises only with a change an older build would trip over. A build opens a profile it knows, or a newer one whose min_reader it knows; otherwise `check_profile` says `NewerVersion` and nothing is changed.
- 3: round 3 (entry_fts removed: breaking, min_reader 3). 4: round 4 (tables added that a version-3 build ignores: min_reader stays 3). Profiles are stamped when a writer opens them. The round-3 app reads only up to 2, so it refuses a profile this build has opened, as intended.

### Sending
- **Files.** `AttachFile { draft, path, name, mime }`, `AttachBytes { draft, name, mime, bytes }` → `Attached { attachment, draft }`: the engine copies the file into `<profile>/outgoing-blobs/` now, so moving or editing the original changes nothing sent. 64 MiB a file (`OUTGOING_FILE_LIMIT`, "attachmentTooLarge"), 100 a draft (`FILES_PER_DRAFT`, "tooManyAttachments"), 2 GiB of copies ("diskFull"). `AttachPart { draft, key, message, part }` answers at once with the row `Fetching`; it turns `Ready` or `Failed` without a new revision. `AttachCopy { draft, file }` puts a file another draft holds on this one too, by its ID, for a message begun again under another account or edited after it may have been sent. `RemoveAttachment`, `ReorderAttachments` → `Draft`. Attach, remove and reorder bump the revision; saves keep the files.
- `Draft.attachments: [DraftAttachment { id, name, mime, size, blob, taken_ms, state, source }]`. A forward (BeginDraft Forward) and a continued server draft (ContinueDraft) bring the original's files themselves. A fetch cut off by quitting restarts at launch.
- **Limits before Send.** `Account.send_limit`: what one message may carry in files: Gmail 25 MiB; SMTP from the server's SIZE at the SMTP test, less base64 and headers; None until known. Over it, or over the raw limit (Gmail 35 MiB, SMTP SIZE), Send is refused with Provider Limit "messageTooLarge". Every file must be Ready ("attachmentsNotReady").
- **Large Gmail sends** go by resumable upload in 4 MiB chunks and resume after a dropped chunk. `Outgoing.progress: Option<(sent, total)>` and `OutgoingChange.progress` report it; `CancelSend(op)` stops it between chunks (nothing sent; the message is a draft again, state "canceled"; "cancelTooLate" otherwise). SMTP has no progress or cancel.
- **The message itself.** MIME-Version; text in 7bit or quoted-printable; Date in the person's zone; Message-ID at the sender's domain; References each id once; multipart/mixed with names in RFC 2047 and RFC 2231; a forwarded message as message/rfc822. A reply quotes "On <date>, <name> wrote:"; a forward has a header block. Re: and Fwd: are added once. Reply-To keeps its names. A message with no Message-ID can be answered (without threading).
- `SendAs.signature_html` (Gmail's own) and `SendAs.signature` (plain text) on every identity.
- `ExportMessages { key, message: Option, dir }` → `Files(paths)`: .eml files with the provider's own bytes, nothing marked read.

### People
Completion folds accents ("unal" finds "Ünal"), ranks written-to, then how often in 90 days (`PersonHit.written_recently`), then recency, never offers the person's own addresses, and leaves out someone only ever heard from through a list, a bulk sender, a Gmail Promotions/Updates/Forums/Social sender or a role mailbox (support@, info@ …).

### Quota, new mail, backfill
- Google's table (2026-11-24): messages.get 20 (60 full/raw), threads.get 40 (120 full), messages.list 5, threads.list 10, history.list 2, messages.send 100; 6,000 units a user a minute, 1,200,000 a project a minute. Batches count each request.
- Background work (prefetch, backfill) never takes the last 100 units of the minute's credit; opens, Check now and new mail (Fresh) may, and burst past the per-second ceiling. Backfill runs at 95 units a second (4.75 messages).
- While an account downloads a backlog, its new-mail check lists the newest 16 inbox messages (5 units) and reads what isn't here, ahead of the backlog.
- `Account.inventory.eta: Option<BackfillEta { seconds, messages_left, units_left, updated_ms, measured }>`.
- Once per Gmail account, after a round that catches up, Gmail's own has:attachment marks the mail with files (5 units per 500); has:attachment and the paperclip count it.
- `QuotaProbe { account, max_units_per_s }` → `QuotaProbed`: diagnostics, read-only.

### Lists and search
- `SubmitMailAll { scope, revision, action, except }` → `Bulk { op, conversations }`: every conversation in a mailbox, one write group per account, bundled; one `UndoMail(op)` undoes all; all or nothing.
- A change of named conversations (`SubmitMail`, `SubmitMailKeys`, `Snooze`, `Act`) can say what the person saw: `seen: [Shown { key, messages, date_ms, stays }]`. With `stays` (a star, a read mark, a label added) it is done whatever came, and a read mark only on what they saw. For the others: A conversation that got unread, newer mail since is left alone: Provider "cameMeanwhile" when that is all of them, else named in `Bulk.left`. Told this of every conversation it names, a change is taken at any `revision`; without `seen` only at the newest, and nothing is checked. A service that does this says so in `DirectoryPage.leaves_replies`.
- `ListChanges { scope, since, limit }` → `Changes(Option<ChangeFeed { revision, changes: [RowChange { key, kind: Appeared|Left|Moved|Changed, date_ms, old_date_ms }] }>)`: patch rows in place; None means reload.
- `ReaderWithBodies { key, after, bodies }` → `ReaderWithBodies { page, bodies }`: the page and its unfolded formatted bodies in one read.
- Search: "a OR b" joins words, phrases, from:, to: and subject:; an OR beside another filter is rejected as "orNeedsText". before: is exclusive (local midnight).
- A multipart with no boundary shows its words; an encrypted message lists no files (`Header.problem` "encrypted").
- `BoxBackfill` is exported.

### Faults and disk
- A write action (SubmitMail, SubmitMailAll, Act) is refused with Storage before anything changes when the disk can't take a megabyte (checked at most every 10 s, and at launch); `DirectoryPage.disk_full` says so from launch.
- IMAP: a server that accepts the connection and says nothing for 15 s is Provider Unavailable "noAnswer"; one that can't be reached stays Offline.
- A held message due where automatic sync doesn't run says `waiting: "manual"`.
- Free pages an older shape left (at least 64 MB and a fifth of the file) are given back once a launch after a minute with no command (VACUUM: 5 s at 200,000 messages).

## Adding an account (round 5; the shape fixed first for the first-run rebuild)

`Command::Discover { address: String }` → `Answer::Discovered(Discovery)`. Read-only, no account is made. It answers within 2 seconds: what it could not find by then is left out and `complete` is false.

```rust
pub struct Discovery {
    pub address: String,
    pub provider: ProviderKind,          // Google | Microsoft | Imap | Unknown
    /// The provider's own name when known ("iCloud Mail", "Fastmail", "Yahoo Mail").
    pub provider_name: Option<String>,
    pub sign_in: SignIn,
    /// IMAP and SMTP settings (for Imap, and Gmail's for an app password), best first.
    pub imap: Vec<ServerSetting>,
    pub smtp: Vec<ServerSetting>,
    /// Where the answer came from: KnownProvider, Autoconfig, Mx, Srv, Guess.
    pub source: DiscoverySource,
    /// False when the lookups ran out of time or the network was down: say "couldn't tell"
    /// and offer the manual form (whatever was found is still here).
    pub complete: bool,
    /// Why not complete, or what to say: "offline" | "timeout" | "notFound" |
    /// "invalidAddress" (complete, nothing to look up) | "bridgeRequired" (Proton: only
    /// through Proton Mail Bridge).
    pub reason: Option<&'static str>,
}
pub enum ProviderKind { Google, Microsoft, Imap, Unknown }
pub enum SignIn {
    /// Google's own sign-in in the browser (AccountInput::Google).
    Google,
    /// Microsoft 365 / Outlook.com: needs OAuth (not built; see below). The app says so.
    Microsoft,
    /// A password for IMAP and SMTP. For the large consumer providers it must be an
    /// app-specific password: `app_password` names the provider and the page where one is made.
    Password { app_password: Option<AppPassword> },
}
pub struct AppPassword { pub provider: String, pub page: String, pub needs_two_factor: bool }
pub struct ServerSetting {
    pub host: String,
    pub port: u16,
    pub security: Security,       // Implicit | Starttls (plain is never offered)
    /// What to type as the user name: the whole address, its local part, or a given form.
    pub username: UsernameForm,   // Address | LocalPart | Literal(String)
}
```

Order of lookups: the known providers by domain (Gmail, Google Workspace by MX, iCloud, Yahoo, AOL, Outlook.com/Hotmail/Live/MSN, Fastmail, Proton (Bridge only: Unknown with a reason), Zoho, GMX, Mail.ru, Yandex); then the provider's autoconfig (https://autoconfig.<domain>/mail/config-v1.1.xml and https://<domain>/.well-known/autoconfig/mail/config-v1.1.xml), then Thunderbird's central database (https://autoconfig.thunderbird.net/v1.1/<domain>), then MX: an MX at Google means Google, at Microsoft (*.mail.protection.outlook.com) means Microsoft, at a known host means that provider; then DNS SRV (_imaps._tcp, _imap._tcp, _submissions._tcp, _submission._tcp; RFC 6186/8314); then guesses (imap.<domain>, mail.<domain>, the domain itself) marked Guess: those that take a connection come first, and `reason` is None when both an incoming and an outgoing one do (this may add 0.6 s to the two). Microsoft's Autodiscover is used only to say "Microsoft"; its XML settings are not.

## Tables by kind, and the oldest reader (round 5)

`inboxctl --profile P schema` (read-only, no lock, works on any profile) prints `schema=N min_reader=M this_build=B` and one line per table, `table=NAME kind=derived|mail|state|precious|unknown rows=N`. `inboxctl --profile P schema --derived` prints only the derived tables' names, one a line, for scripts. The list is `inbox_store::TABLES`.

- **derived**: worked out from the mail here (search index, list projection, completion, caches, the change feed, has-attachment marks, entry_fts of round 2). The engine may rebuild, shrink or drop them; a shrink is never a loss. correspondent (completion) is derived: round 4 removed the person's own addresses from it.
- **mail**: the local copy of the provider's mail (entries, parts, recipients, conversations, memberships, collections, compose_headers, thread_alias, invites). Re-downloadable, but a shrink without a matching server change is a loss.
- **state**: sync positions and things read from the provider (checkpoints, send_as, signatures, SMTP SIZE, quota budget). Rebuilt by syncing.
- **precious**: the person's own work and settings that exist nowhere else: accounts and their settings, drafts (compose_draft, discarded_draft), the outbox (submission), pending and journaled actions (write_group, write_job, write_patch, write_bundle, move_witness, ops, patches, local_actions, local_fields), image senders. Any shrink not explained by sending or by the person is a loss.
- **unknown**: a table this build doesn't know (a newer build's): treat it as precious.

Oldest reader by version (`schema_compat.min_reader`; versions 1 and 2 have no record, a build reads its own and older):

| version | made by | oldest reader | why |
|---|---|---|---|
| 1 | round 1 | 1 | |
| 2 | round 2 | 2 | a round-1 build doesn't know its tables |
| 3 | round 3 | 3 | entry_fts removed, which round-2 builds write |
| 4 | round 4 | 3 | tables added that a version-3 build ignores |
| 5 | round 5 | 3 | label_undo, profile_repair, role_override (round 5 shipped them under 4; a build of round 5 opening a version-5 profile reads it) |

Later versions are described beside `inbox_store::SCHEMA`. 15: `imap_accounts.public_only` (nullable; bit 1: another device named the mail server, bit 2: the sending server). Those servers are looked up afresh for every connection and reached only while every address is public (`Unavailable`, "serverNotPublic" otherwise; what waits goes on waiting). An older build ignores the column: the oldest reader stays 3.

The version rises with every change to the table set; the oldest reader is what may stay. `inbox_store::SHAPES` records each version's table set as a fingerprint of `TABLES`' names; a debug build whose `TABLES` doesn't match its `SCHEMA`'s entry, or whose profile holds a table `TABLES` doesn't classify, panics at start with what to do (a table made later than start is caught at the next start). Release builds don't check.


## Round 5

### Gmail labels and Move to Inbox

- Move to Inbox, and archive's undo from a label view: `MailAction::Label { collection: "<account>:g:l:INBOX", apply: true }` (apply false takes the Inbox label off, like Archive). Gmail only; IMAP's Move stays as it was.
- `CreateLabel { account, name }`: "A/B" nests it under A. `RenameLabel { account, label, name }`: the labels nested under it move with it ("A/x" becomes "B/x"). `DeleteLabel { account, label }`: the label goes; its conversations keep everything else. Each answers `Label { undo, label }`; `UndoLabel(undo)` takes it back (a deleted label is made again with a new id and put back on the messages that had it, as one queued write). Errors: Provider Permission "labelsGmailOnly" on IMAP, "modifyScopeRequired" without changes allowed; `Stale` for a label that's gone.
- Before a delete, `LabelImpact { account, label }` → `LabelImpact { conversations, messages, only_here }`: say "Deleting "Receipts" removes it from 212 conversations; 40 of them are in no other mailbox and will be only in All Mail."
- IMAP folders aren't created, renamed or deleted (real IMAP writes are off). When they are: a deleted folder takes its messages with it (some servers refuse a folder that isn't empty), so the confirmation must say messages will be deleted, not unlabelled; renaming a parent renames its children on the server; undo of a delete can't bring messages back unless they were moved first.

### Gmail checks

A quiet check is one history.list (2 units): the profile and label list are kept for 10 minutes on the account's connection (read again sooner after the app changes a label, or when a message carries a label not in the list). `SetForeground(false)` moves a check due 15 s after the last round to the background interval after it.

### Long conversations

Reader pages hold 200 messages. `ReaderTail { key }` gives the newest 50 with `ReaderPage.earlier`; `ReaderEarlier { key, before: earlier }` the 200 before (until `earlier` is None). Open long conversations with ReaderTail: a 5,000-message IMAP conversation shows in 8 ms (all of it by Reader pages: 732 ms; was 11.2 s).

### IMAP names and files

- A "/" inside an IMAP folder name, on a server whose separator isn't "/", shows as "∕" (U+2215), so "Projects/Alpha" with separator "." isn't nested under "Projects".
- `FileInfo.original_name`: the sender's file name when the safe one differs ("a/b:c.txt" saved as "a-b_c.txt"); show it, save under `name`.
- An attached .eml opened from IMAP is the whole message (the CRLF before the next boundary is the boundary's, RFC 2046).

### Search

- Each field marks the words that searched it: plain words everywhere; from: only the sender (and addresses); to: only the people; subject: only the subject.
- `FindInConversation { key, text }` → `ConversationMatches(Vec<MessageMatch { message, sender, text, loaded }>)`: the conversation's matching messages, oldest first, ranges into the header's sender and the Reader text. `loaded` false: the message's text isn't here; it matched by its preview (open it to see where).
- IMAP text decodes forgivingly: base64 with stray characters, whitespace or no padding; QP with LF or space-before-CRLF soft breaks, lowercase hex, a bad escape (kept as written), raw 8-bit bytes. Attachments stay strict. Gmail decodes transfer encodings itself.
- Save Original (ExportMessages) marks nothing read on either provider (checked in round 4).

### Networks that cost

The Mac's network-path helper (Contents/Helpers/inbox-network-path) is the truth for Offline, Constrained (Low Data Mode), Metered (expensive) and Unmetered. On Metered or Constrained the backfill stops before a page of older mail and `Account.inventory.paused` says why: "meteredNetwork" or "lowDataMode" (None otherwise). New mail (Gmail by history, IMAP in the first page of each folder's round), opening, sending, and filling a Gmail inbox that shows under 20 go on. Back on Unmetered it resumes at once. Speculative prefetch and the header repair already waited for Unmetered.

Other platforms only need to send `NetworkChanged(path)`: Windows from INetworkCostManager / NetworkInformation (NetworkCostType, ApproachingDataLimit), Linux from NetworkManager's Metered property, iOS from NWPathMonitor (isExpensive, isConstrained), Android from ConnectivityManager (isActiveNetworkMetered, Data Saver). Without it the path stays Unknown and backfill runs.

### Attachment copies

Each copy of a file attached to a draft has its SHA-256 (`DraftAttachment.sha256`), taken while it is copied, from rustls's ring provider (no hashing crate). Before a send the copy is checked: a changed copy is refused with Provider InvalidRequest "attachmentDamaged" (say "The copy of "report.pdf" attached at 21:40 is damaged; attach the file again"); a missing or resized one "attachmentMissing" as before. Copies from before round 5 have no hash and are checked by size.

### Store trust

How the person's own work is kept:

- The database runs in WAL mode with synchronous=FULL: a transaction the engine reported done is on disk; one cut short by a crash, a kill or a full disk is not there at all (never half there).
- **Drafts**: each save is one transaction of the whole draft (body, recipients, files) with a new revision; a save killed midway leaves the previous revision whole. File copies are written beside the folder, flushed, then renamed in, and carry their SHA-256.
- **The outbox** (submission): a send is marked `submitting` before it is handed over. A crash leaves it `uncertain`; the next start looks for its Message-ID at the provider (Gmail rfc822msgid: in Sent; IMAP SEARCH in the Sent folder) before anything else, and sends only if it isn't there. More than one match, or one that doesn't agree, stays uncertain and is said, never sent again. A held send that the person didn't cancel goes when its hold ends, after the restart.
- **Pending actions** (write_group, write_job, write_patch): a job is `sending` only while its request is in flight; a crash turns it into `uncertain`, and the next attempt first reads the message at the provider: already as wanted ("applied"), still to do (sent once), or changed meanwhile ("conflict", said). Label and read changes are idempotent; a move is checked against its witness.

When the database is damaged:

- At the writer's open, after an unclean stop (the write-ahead log isn't empty) or when corruption was seen while running (the `check-on-open` marker in the profile folder), SQLite's quick check runs (milliseconds; skipped after an orderly stop). If it fails the engine repairs before starting: when every table still reads whole, it rebuilds the indexes (nothing lost); otherwise it makes a new file from every row that can be read, keeps the damaged one as `inbox.sqlite.damaged-<ms>`, rebuilds the derived tables (search, people, list rows), asks every account to list its mail again when mail was lost (it comes back from the server), and names any precious table that lost rows.
- `DirectoryPage.repaired: Option<Repair { at_ms, kind, tables, kept, resync, precious_lost }>` says what happened, until `DismissRepair`. Wording: kind "indexes": nothing to say, or "Inbox repaired its mail store; nothing was lost." "rebuilt" with resync: "Inbox repaired its mail store and is downloading some mail again." precious_lost: name the tables' meaning: compose_draft/discarded_draft "a draft", submission "a message waiting to send", write_* "a change not yet made on the server", accounts and settings "an account's settings". The damaged file stays for support.
- `DirectoryPage.damaged`: corruption was seen while running (an open or a list failed with SQLite's "malformed"). Say "Inbox found a problem in its mail store. Quit and reopen Inbox to repair it."
- A damaged page nothing reads stays unnoticed until something reads it or the next unclean stop.


## Round 6

### Schema versions and the shape check

`inboxctl schema` also names the tables this build drops from older profiles (`inbox_store::RETIRED`, all derived) as `table=NAME kind=derived rows=gone`, so a migration check can tell them from unknown tables.

Version 5 is round 5's shape (label_undo, profile_repair, role_override), version 6 adds label_color (mail) and unsubscribed (precious); both have oldest reader 3. See "Tables by kind, and the oldest reader" for the check that keeps the version honest.

### Bulk actions (SubmitMailAll, SubmitMailKeys)

- `SubmitMailKeys { scope, revision, action, keys }`: hand-picked conversations or search results, the same way as SubmitMailAll (one write group per account, bundled; one UndoMail undoes it). Both are durable before they answer: the whole action is in the outbox in one transaction, and a quit or crash a second later loses nothing (the next start carries on).
- Gmail changes go by `messages.batchModify`: up to 1,000 messages a call, 50 units (Google's price), for read, star, label and archive (the Inbox label). Trash and untrash go by batch too since round 7 (Trash is a label); Gmail has no moves. History afterwards doesn't read each changed message again: a label event names the message's labels.
- `Account.pending_changes`: changes still to reach the provider: "2,400 changes still to send" while it isn't 0.
- Z during the catch-up (UndoMail of the bulk op): what hasn't been sent is cancelled, what has is reversed (also in batches).

| | before (one at a time) | after (batchModify) |
|---|---|---|
| per conversation | messages.get + modify + get, ~15 units, 3 round trips | 50 units per 1,000 |
| 300 conversations | 156.6 s, 4,515 units | — |
| 2,400 conversations | ~21 min, ~36,000 units (from 300) | answered 0.59 s; 3 calls; 3.4 s end to end |
| 8,000 conversations (release) | ~70 min, ~120,000 units | answered 0.82 s; 6.4 s, 655 units |
| 32,000 conversations (40,000 messages, release) | ~4.6 h, ~480,000 units | answered 3.5 s; 83 s, 2,611 units (32 calls, 1,600 units; the rest history) |

The "before" column is measured at 300 and scaled (the look-alike paces like Google). Killed one second after SubmitMailAll answered, at 32,000: every conversation archived locally at the next open, 29,000 changes still to send, the server's Inbox empty 83 s after the restart.

### Sending through a bad network

- A send that never reached the server (refused, the name not found, no route, no connection in time, TLS failing before the session, a rate limit, an SMTP 4xx) stays waiting (`held`, `waiting.reason` the account's trouble) and goes by itself with the account's backoff, and at once when the network path returns (`NetworkChanged`).
- Gmail after an uncertain try (a cut connection, a 5xx, a captive portal's page): looked for in Sent by its Message-ID, then by its subject, recipients and time, as Gmail can file it under an ID of its own. Found by its ID, it was sent. Only a look-alike there: the person is told it may already have been sent, and decides. Neither: "unconfirmed", and it goes again only when the person asks, looked for first each time. SMTP after DATA stays "unconfirmed": a lost reply after DATA can't be known.
- Only what the person must fix is "couldn't send" (`rejected` with its `failure`): SignInNeeded, RecipientRefused, MessageTooLarge, SenderNotAllowed, ServerSaidNo (Gmail 4xx, SMTP 5xx). RateLimited no longer rejects.
- Other queued changes: archive, label, read and star retry with the account's backoff on anything transient and stop as conflict on a permanent refusal (one at a time and in batches); drafts are saved locally; one-click unsubscribe is a direct command; unsubscribe by mail goes through the outbox.
- `Trouble.reason`: "networkGone" (kind Offline, only when the Mac's network path is gone), "serverUnreachable" (kind Unavailable: the path is up but the server refuses, isn't found or doesn't answer: say "Can't reach imap.example.com"), "diskFull". A store failure on a full disk says so in the fault's words.

### Lists and the reader

- `ChangeFeed.rows`: the changed rows as they are now (patch in place). `Summaries { scope, keys }` for any keys.
- `FoundAmong { text, keys }`: which of those conversations a search finds, with no end at 1,000 (what an agent's limits are held to); `None` while a message of one of them isn't indexed yet.
- `ListPage.first_ordinal`: the position of the first row in the whole list.
- Go to date: `ViewQuery.after = "date:<local midnight, UTC ms>"` lands on that day's heading or first conversation (or the next older) without loading what lies between. Sectioned layouts land too since round 7 (see Round 7, Go to date in sections).
- `MonthCounts { scope }`: conversations per local month, newest first, for the scroll bar's date bubble.
- `BoxInfo.color`: Gmail's own label colour (background, text).
- `Header.automated`: a program sent the message: "list", "autoSubmitted", "bulk", "noReply", "category", or None.
- `Unsubscribe.done_ms / done_how`: the person already unsubscribed from this sender's list ("oneClick" | "mail"), across relaunches.
- Change notices name up to 512 conversations; `whole_account` only when they can't be named (the launch sync's notices name what changed).

### Search and completion

- `SearchPage.ranked`: words worth ranking (not filters alone, not one or two letters, not the person's own name) come best first, `top` 0: each conversation by who it is with (written to, written back, how often and lately: `intent::Cache`), its split (Important, then Feed, then the rest, promotions last), where the words matched (a sender they name, the subject, the text) and how recent it is. The words also match their other forms ("invoices" for "invoice") and, when a word is rare in the index, its near spellings. Otherwise newest first, `ranked` false. Nothing is stored for it: the people index is derived in the reader's memory.
- `SearchPage.entities`: up to three people and organisations the plain words name (by name, address or domain: a word's start, inside a word, or a letter or two off), the people written to above those who only send in bulk, an organisation standing for its people; first page only, none with from: or to:. `from:` and `EntityHit.address` scopes the search to one.
- People completion offers people who only ever wrote in, below the people written to; only header evidence (List-Id, List-Unsubscribe, Precedence, Feedback-ID), Gmail's Promotions or a role mailbox leaves someone out. An address matches on a prefix of any part between dots, @, + or - ("smith" finds jo.smith@; "mith" doesn't: letters from the middle of a part are left out on purpose, they match too much).
- To, Cc, Bcc and Reply-To fold at 78 octets between addresses.

### Adding a Google account

The sign-in opens on the right account (`login_hint`): the account's own address when signing in again, else a name that is an address, else the address Discover named as Google in the last 10 minutes.

### Damage nobody reads; metered IMAP

- The idle scrub: one table a quiet minute checked by SQLite (quick_check of the table and its indexes, on its own read-only connection), every table in turn; damage found is reported like damage met while reading (`DirectoryPage.damaged`, repaired at the next start). Not in Low Power Mode or on battery below half: the engine reads `pmset` at most every 10 minutes; off the Mac it can't tell and runs (it is one table a minute).
- IMAP on a metered or low-data path takes new mail only: the round's first page per folder fetches only what is above the newest UID already here.

### Turning sending and IMAP writes on

Per account, today:

- **Gmail changes** (archive, labels, read, star, trash, labels made): on when the account's modify grant is enabled (the person allowed changes: `account authorize NAME --access modify` or the first consent with modify). Off with `account read-only NAME`.
- **IMAP writes**: only for a marked fixture profile (the outbox's own query asks `profile.fixture`, and `ConfigureImapWrites` sets the folders). To turn them on for real accounts: drop that condition in `Store::next_write` (outbox.rs) after the decision below; the write policy (archive and trash folders) is already per account.
- **Sending**: on when the transport is ready (Gmail: modify and a verified From; IMAP: authenticated SMTP).

Before deciding, run from the signed app's inboxctl, with the second account added and synced:

    inboxctl --profile <profile> delivery-check <first account> <second account> --allow-send

and look for: `pass` on all eight lines (plain, file, non-ASCII and reply, each way); `result=pass`; `test_conversations_left=0` (or the number it couldn't trash, by hand). A `fail` line names what differed (did not arrive, arrived twice, Message-ID, subject, body, To, file bytes, threading, copies in the sender's mail).

## Round 7

### An undo never undoes what was done elsewhere (A1)

- Before an undo's batch, and before a batch whose action waited more than two minutes (offline, a long queue), the engine reads the messages' state on the server now. Gmail: `messages.list` by label (Trash and Spam included, 5 units per 500) and, for a waiting batch, `history.list` label events since the last sync, less this account's own writes. IMAP: one `UID FETCH` of the set's flags.
- An undo reverses only messages still as the action left them; a waiting batch leaves alone any message changed elsewhere meanwhile; one already as wanted is done without a write. What is left alone settles as `conflict` (`ActionFailure::UndoConflict` / `StateConflict`, as before).
- `MailSummary(op)` -> `ActionSummary { done, changed_elsewhere, refused, gone, pending }` over the op's whole bundle (every account): "Undone for 2,381; 19 had changed elsewhere". Pass the op `UndoMail` answered (`Action(id)`) to summarise the undo.
- `BulkParts(op)` -> `BulkPart { account, op, conversations, summary }` per account of a bundled SubmitMailAll / SubmitMailKeys, to follow each (`Answer::Bulk` is unchanged). Its `conversations` are those with a change to send.

| Look-alike (Gmail) / GreenMail (IMAP) | Result |
|---|---|
| 270 marked read; 19 marked unread elsewhere, 17 of them in the action; undo | done 253, changed_elsewhere 17; 2 label lists, 1 batchModify |
| archive of 240 queued offline; 10 archived and 9 archived-and-put-back elsewhere | done 231, changed_elsewhere 9; the 9 still in the Inbox |
| IMAP: 60 read in one set; 7 marked unseen by another client; undo | done 53, changed_elsewhere 7 |

### Trash and moves in batches (A2)

- Gmail: Trash is a label (Google's labels guide lists TRASH and SPAM as applied by hand), so trash and its undo go by `messages.batchModify` (add TRASH, remove INBOX; untrash the reverse). `messages.batchDelete` deletes for ever and is never used. Gmail has no moves (labels). 20 trashed by one call: Trash 20, Inbox 230 -> 210; undo: Trash 0, Inbox 230.
- IMAP (for when writes turn on; today they exist only for a loopback fixture): the messages of one folder at once, up to 1,000. Read and star: `UID STORE` of the set (after one `UID FETCH` of its flags). Moves: `UID MOVE` of the set (RFC 6851), else `UID COPY`, `UID STORE +FLAGS.SILENT (\Deleted)` and `UID EXPUNGE` of that set (UIDPLUS, RFC 4315, which touches nothing someone else flagged); refused without UIDPLUS. New UIDs come from COPYUID. A batch of moves keeps each message's witness first (identities read by set, the destination's UIDNEXT), so a move cut short is found again one at a time as before. GreenMail (MOVE, UIDPLUS): archive of 60 in one `UID MOVE`, and the same with MOVE hidden (`INBOX_TEST_NO_MOVE`); undo puts all 60 back.

### Go to date in sections (A3)

`after = "date:<ms>"` lands on the first row, in the page's own order, dated at or before the end of that day: a run of conversations by its count, a conversation or member by its date, a bundle by its newest mail; in Column, a bundle or a section's More row whose older mail reaches the day (counted, not loaded), and with sections open (`route.more`) the day itself. GreenMail, 180 days: 1 October and 4 July land on the day in Editorial, Runway and Shelf; Column on Needs your attention's More row, open on the day.

### Download anyway (B4)

`Command::DownloadAnyway { on }`: for this session only, older mail, fetch-ahead and repair go on a metered or Low Data Mode path as on an unmetered one, and `Inventory.paused` stays None; `DirectoryPage.download_anyway` says it's on (offer to stop it). Nothing is saved. 400 messages on a metered path with it: 93 s (unmetered: 94 s); without it, paused at 20.

### Google sign-in (B5)

- The engine keeps all of this. The app, `inboxctl` and the agents' add_account offer it for new accounts only with `CRYPT_GOOGLE_SIGN_IN=1` (`inbox_api::google_sign_in_offered`); without it new Gmail and Workspace accounts are added with IMAP and an app password. Signing an existing Google account in again and `AuthorizeGoogleModify` are offered either way.

- Adding (or signing in again) asks for gmail.modify alone, the scope the app is verified for (before google/scopes it asked gmail.readonly with it). A grant that lists only gmail.readonly, from an earlier consent to this client, adds the account read-only (`write_rights.upgrade`; `AuthorizeGoogleModify` asks again) and the reply is `Answer::ConnectedReadOnly`, not a failure. Accounts that granted both refresh as before, with no new consent. Nothing ticked: Provider Permission "readDenied". An organisation's block that comes back to Inbox (admin_policy_enforced, org_internal): "adminPolicy". A refusal: "consentDenied".
- `Engine::subscribe_sign_in()` -> `SignInProgress { request, stage: Finishing }` once the browser has come back (or the address was pasted) and the code is being exchanged: "Finishing sign-in…". CancelGoogle still stops it at once. (A subscription, not an Event: the app matches Event exhaustively.)
- The loopback page in plain words, each ending "You can close this page": signed in (Inbox is finishing), refused, an organisation's block, the sheet closed in Inbox (a stopped flow keeps the address up to two minutes for a late browser, and hands it to the next sign-in at once), and any other path ("Inbox isn't waiting for this page", 404). "Invalid callback" is gone.

### For the app agents (B6-B9)

- `LabelImpact` counts the label as the person sees it: queued adds count, queued removes don't (3 queued adds: 3; one queued remove: 2).
- `SentCounts { account }` -> (address, messages in Sent from it), most first, for Settings' "in use most".
- `FindInConversation` matches as the search does: every term (AND), OR groups, a phrase is its words in a row, in the sender or the body; from: in the sender. One 40-message conversation: "quarterly report" 10, quarterly report 20, report 30, lunch OR draft 20, from:ann quarterly 10.
- A profile whose repair failed: `inbox_engine::unrepairable(dir)` -> Some("check" | "sqlite" | "io") from a repair-failed marker (removed by the next open that works). StartupFailed stays `Fault::Invalid` (the app matches Fault exhaustively and its window keys on it).
- People who only wrote in (real copy, the Google account): 172; 37 role mailboxes and 51 list, bulk or Promotions senders are left out by the rule; all 84 others are offered by their address, 81 by four letters of name or address (3 are below the 8 shown). The composing agent's misses were the demo accounts' people (left out once a real account exists).

### schema.org facts (C)

- At ingest (Gmail's `google_manifest`, IMAP's `cache_message_parts`) and by an idle pass over HTML already here (50 messages a quiet turn), the first text/html part that isn't a file is read, when it names schema.org: JSON-LD blocks (8 a message, 64 KB each, parsed as data with serde_json's nesting limit; an entity-escaped block decoded once) and microdata items (64, read 64 elements deep). html5ever's tokenizer only: nothing is run, fetched, laid out or built into a tree.
- Kept: ViewAction, TrackAction, ConfirmAction, SaveAction, Order, ParcelDelivery, FlightReservation, EventReservation, Invoice. `ReaderMessage.markup`: `Markup { kind, name, target, domain, sender_match }`. The name has no controls or direction marks (120 chars). The target (an action's target, an EntryPoint's urlTemplate or url, else url) is kept only when https, without credentials, on port 443, not an address literal, not localhost or a local name, and an ASCII host (punycode as written); `domain` is its registrable domain. `sender_match` is Some(true) only when that is the message's authenticated domain, None when either is unknown. Nothing builds or offers an action.
- `ReaderMessage.authenticated_domain`: from the topmost Authentication-Results only, and only when the receiving server wrote it: DMARC pass (header.from), else a DKIM pass aligned with the From domain, else an SPF pass aligned (relaxed). Gmail, by sign-in or app password: only the copy Google seals (ARC-Authentication-Results) above the handover to mx.google.com, never the topmost Authentication-Results (`domain::google_results`); mail brought over from another server has none. IMAP: the server's line when its authserv-id is under the server's own registrable domain (weaker: a server that adds none leaves the sender's own line on top; one that signs as another domain gives none). Mail synced before round 7 has none.
- Registrable domains without a public suffix list: two labels, three under a country code's public second level (co.uk, com.au, ne.jp), one more under shared hosts (github.io, pages.dev).
- Tables mail_markup, markup_scan, mail_auth (derived); SCHEMA 7, oldest reader 3.
- Real-profile copy (counts only): 272 HTML messages read in 86 ms; 170 carry kept markup, every one a ViewAction with a safe target, on 2 domains, 169 of 170 on the sender's own address domain; no Order, ParcelDelivery, Reservation or Invoice. Kind of sender and authenticated domain unknown on that copy (synced before header signals and Authentication-Results were read).

### Dovecot (D)

Not run: the Mac Studio has no container runtime (no Docker, Podman, OrbStack, Colima or `container`). exos (Linux, paired) runs Docker and could host it.

## Portability (round 7)

The engine and its crates (inbox-engine, inbox-store, inbox-source, source-gmail, source-imap, source-synthetic, inbox-mail, inbox-core) and inboxctl are Rust with three platform seams. inbox-mac is macOS by design and not part of the engine.

| What | macOS today | Windows | Linux |
|---|---|---|---|
| Network path (metered, Low Data Mode, offline) | a helper built from `platform/network-path.c` (NWPathMonitor), started by the engine (`worker/network.rs`) | `Windows.Networking.Connectivity.NetworkInformation`: the internet profile's ConnectionCost (Unrestricted / Fixed / Variable, ApproachingDataLimit, Roaming) and NetworkStatusChanged | NetworkManager over D-Bus: the primary connection's `Metered` (YES / GUESS_YES) and `Connectivity`, and its StateChanged signal |
| Power, for the idle scrub | `pmset`: on battery below half or Low Power Mode, no scrub | `GetSystemPowerStatus` (ACLineStatus, BatteryLifePercent, the battery saver flag) | `/sys/class/power_supply` (online, capacity) and power-profiles-daemon's "power-saver" |
| Passwords and tokens | Keychain (keyring-core + apple-native-keyring-store) | Credential Manager (windows-native-keyring-store), already wired | Secret Service (zbus-secret-service-keyring-store), already wired |

Elsewhere the engine already behaves: without a helper the path is what the app says (`Options.network_path`, then `NetworkChanged`; while it's Unknown, fetch-ahead and repair wait as on a metered one), and the scrub assumes mains power. Fixture secret files are Unix only (mode 0600); saved attachments get mode 0644 on Unix and the folder's own permissions on Windows. The owner lock is `File::try_lock` (LockFileEx or flock). TLS is rustls with rustls-platform-verifier (Security.framework, CryptoAPI, or the system's bundle). Profile paths are the app's choice. Another Unix (a BSD) would need a credential store: the source-imap `secrets` module has none for it and won't compile there.

**Does it build?** `cargo check --locked --target T -p inbox-engine -p inboxctl` on the Studio (rustc 1.99.1; the two std targets added with rustup):

| | x86_64-unknown-linux-gnu | x86_64-pc-windows-gnu |
|---|---|---|
| as the Studio is | stops in C build scripts: ring (rustls's crypto) and libsqlite3-sys (bundled SQLite) find no C cross compiler, and with clang no target headers (`assert.h`) | the same |
| inbox-core, inbox-source, inbox-mail, source-synthetic | clean | clean |
| every engine crate and inboxctl, with a stand-in C compiler that writes empty objects (check links nothing) | 0 errors, 0 warnings | 0 errors, 0 warnings |
| inbox-html-rune (the HTML renderer, not the engine) | E0432: fontique 0.13's fontconfig backend imports functions fontconfig-sys doesn't provide as configured (a dependency feature, not fixed here) | clean |

So the Rust needs no change for either system; nothing needed fixing. A real build needs the C side: on Linux natively (or a glibc sysroot with clang or zig), for windows-gnu mingw-w64 (for ring and SQLite). Then the network path and power seams above decide how well it behaves; without them it is correct but cautious (waits for an unmetered path it is never told about).

## Round 8

### Wire changes

Listed first from now on, with the fixtures changed in the same commit.

- Round 7 (b273331) changed the first Google consent to ask `gmail.readonly gmail.modify` together, without updating the fixtures. Every harness's look-alike refused that two-scope request, and sign-in failed with `invalidResponse`. Fixed in the repo fixture (`scripts/gmail-fixture.ts`); the exact lines for other look-alikes are in the round's notes.
- A token answer with no `scope` is now taken as granted as asked (RFC 6749 `5.1). Required: `access_token`, `token_type` Bearer, `expires_in` > 0. Refresh is unchanged from before round 7.
- A person's own client: the token endpoint's `deleted_client`, `disabled_client` and `invalid_client` are client reasons (below); the authorize redirect's `org_internal` is now "internalClient" (was "adminPolicy"), and `invalid_scope` is "scopeNotAllowed". The Gmail API's 403 `accessNotConfigured` / `SERVICE_DISABLED` is "apiNotEnabled".
- Fixtures: client IDs are Google-shaped (`NUMBER-KEY.apps.googleusercontent.com`), and an unknown client or a wrong secret gets 401 `invalid_client`, as Google answers (checked against Google with a made-up client: "The OAuth client was not found.").

### A sign-in that saves nothing

- `DirectoryPage.failed_sign_in: Option<FailedSignIn { at_ms, kind, fault, words }>`: the last sign-in to add an account failed while the profile had no account. `kind` is "google" or "imap"; `fault` is `Fault::code()` (`invalidResponse`, `consentDenied`, `internalClient`, `apiNotEnabled`, `authRequired`, `offline`…). It is cleared when an account is added. A cancel, or another address not kept, isn't recorded.
- `inbox_engine::profile_facts(dir) -> ProfileFacts { accounts, failed_sign_in }`, read-only, without starting the engine. `accounts` counts Google and IMAP accounts; the demo isn't one.
- The app, with `accounts == 0` and `failed_sign_in` set: say "Signing in didn't finish" with the reason, instead of opening on the demo.

### Your own Google client (Ryan's decision: no app-wide verified client)

Each person brings their own Google OAuth client, normally a **desktop** client from their own Google Cloud project. For a Workspace account whose organisation blocks other apps, it is a client in that organisation's own project, marked Internal.

**What is kept where.** The profile keeps the name, the ID shortened (`client_hint`, "1234567890-abcd…wxyz"), the project number and an internal client's organisation (`domain`, as the person says). The full client ID and the secret are one item in the system credential store (Keychain), in the same KEY=VALUE form as a configuration file. A configuration file (`GoogleInput.oauth_config`: GOOGLE_CLIENT_ID, GOOGLE_CLIENT_SECRET, GOOGLE_REDIRECT_URI) keeps working, for tests and the development client.

```rust
pub struct GoogleClient { id, name, client_hint, project, domain: Option<String>, added_ms, accounts: Vec<String> }
pub enum GoogleClientSource { Download(String /* client_secret_….json */), Parts { client_id, secret } }
pub enum ClientToCheck { Added(String /* id or name */), New(GoogleClientSource) }
pub struct GoogleClientCheck { problem: Option<GoogleClientProblem>, project: Option<String>, asked_google: bool }
pub enum GoogleClientProblem { MalformedId, WrongType { found }, RedirectNotAllowed, NotFound, Deleted, Disabled, WrongSecret }
pub struct GoogleClientInput { name, client /* id or name */, api_base, paste }   // AccountInput::GoogleClient
pub struct ClientFit { client: GoogleClient, internal: bool }
```

| Command | Answers |
|---|---|
| `AddGoogleClient { name, source, domain, api_base }` | `GoogleClientAdded(GoogleClient)`; `GoogleClientChecked(check)` with the problem (nothing added); `GoogleClientExists { name }` (the same client is already here). Checked first, as below. Offline: added after the local checks (`asked_google` false). |
| `ListGoogleClients` | `GoogleClients(Vec<GoogleClient>)` (never the secret; the ID shortened) |
| `RenameGoogleClient { client, name }` | `Configured`; `Stale` (no such client); `Invalid` (empty or taken) |
| `RemoveGoogleClient { client }` | `Removed` (its credential-store item goes too), or `GoogleClientInUse { accounts }`: nothing removed, say which accounts |
| `CheckGoogleClient { client, api_base }` | `GoogleClientChecked` |
| `Add(AccountInput::GoogleClient(input))` | as `Add(Google(..))`: an authorization URL, then `Connected` / `ConnectedReadOnly` |
| `MoveGoogleAccount { account, client, paste }` | A new consent on Google's page with the other client (say so). The account keeps its mail. `Connected` / `ConnectedReadOnly` |
| `DiscoverAccount { address }` | `DiscoveredAccount { discovery, google_clients: Vec<ClientFit> }`. For a Google address: an internal client of its organisation first, then external ones; empty means a client is needed. `Discover` is unchanged, because the app builds a `Discovery` itself. |

**The check, before any browser opens.**

- From the ID: `MalformedId` (not NUMBER-KEY.apps.googleusercontent.com).
- From Google's downloaded file: `WrongType { found: "web" }`. "installed" is a desktop client; a web client is accepted only when this app's loopback address is registered in it.
- From Google's token endpoint, by exchanging a code that can't exist: `invalid_grant` means the client and secret were taken. Otherwise `NotFound`, `WrongSecret`, `Deleted`, `Disabled`, `RedirectNotAllowed`.
- Not checkable before the browser: the consent screen's test users and scopes, and an organisation's policy.

**Each account's client.** `Account.google_client: Option<String>` is the client's name (None: a configuration file). Sign-in, the API and every refresh use that client, so two accounts on two clients work side by side. A client removed while accounts use it is refused.

**Google's errors for a person's own client.** Each is a Provider Permission reason (`ProviderFailure.reason`), at sign-in or as `Trouble.reason`. The client refusals put the account in "sign in again" (`TroubleKind::SignIn`), and the reason is kept across launches.

| Reason | When | What the app says to do |
|---|---|---|
| `apiNotEnabled` | Gmail API 403 accessNotConfigured / SERVICE_DISABLED, at sign-in or any call | Turn on the Gmail API in project `GoogleClient.project` (console.cloud.google.com/apis/library/gmail.googleapis.com?project=…) |
| `internalClient` | An internal client and an address outside its `domain`: refused **before** the browser. Also Google's `org_internal` redirect | Use a client of that address's organisation, or an external one |
| `adminPolicy` | `admin_policy_enforced`: the organisation blocks the client | The admin allows the app, or the account uses its organisation's own client |
| `scopeNotAllowed` | `invalid_scope` redirect | Add the Gmail scopes to the client's consent screen |
| `readDenied` / `ConnectedReadOnly` | The token lists no Gmail scope / readonly only (also when the consent screen lacks gmail.modify) | Tick the boxes, or add the scope to the consent screen |
| `clientDeleted`, `clientDisabled`, `clientNotFound` | The token endpoint (sign-in, or a refresh) | Restore the client, or add another and move the account to it |
| `clientInvalid` | `invalid_client` on a refresh months later: the secret changed or was deleted | Add the client again with its new secret, then sign in again |
| `clientRemoved` | The account's client is no longer in the profile | Move the account to another client |
| (none comes back) | The consent screen is in Testing and the address isn't a test user: Google shows "Access blocked" on its own page and never redirects | When the person cancels a wait on their own client, say: add this address as a test user on the consent screen |

Table `google_clients` (precious), SCHEMA 8, oldest reader 3. `google_accounts.needs_auth` now keeps the reason as a code above 1 (builds before round 8 read any non-zero as "sign in again").

### Repair in the session that meets damage (A1)

- Damage met in a session (a read, or the worker) is repaired at once: `Store::repair_in_place` closes the writer's connection, keeps the owner lock, repairs and reopens; the queries thread gets its store back (`Meta.store`). While it runs, `DirectoryPage.repairing` is true and the last good page is answered. A `Changed` notice follows, with `DirectoryPage.repaired` saying what was done.
- `Engine::subscribe_repair()` → `RepairProgress::Repairing`, then `Repaired(report)` or `Refused { kind }`. A start that meets damage repairs and starts again once, before Ready. A refused repair ends the engine with `StartupFailed`.
- `start_failure(dir)` after `StartupFailed`: `DiskFull`, `Unrepairable { kind }`, `NewerVersion`, `NotAStore` (the Fault stays `Storage` / `Invalid`).
- A quiet `salvage::whole_ok` check once a day after Ready (a `last-check` file).
- Damage campaign (look-alike, 15 tables across precious, mail, state and derived): every table repaired in the first session; a destroyed header is unrepairable (`repair-failed` kept).

### The estimate (A2)

`Inventory.eta` is None while the account isn't downloading (metered, paused, waiting for the network), and the pace is measured over download time only. A metered 30 s gave None; then over 311 s the estimate went from 766 s to 389 s, as measured.

### Sign-in facts (A3)

- A new account signed in as another address than typed is held: `Answer::SignedInAs { request, address, asked }`, then `KeepSignIn { request }` or `CancelGoogle`. Gmail addresses compare without dots or a +tag.
- A sign-in that saves nothing: `DirectoryPage.failed_sign_in`, `profile_facts` (above).

### Sends the server refuses (B4)

A refused or unreachable server is `TroubleKind::Unavailable` with reason `serverUnreachable`, unless the Mac's own path is offline. `next_attempt_ms` is always set. While a message waits to send, the account is tried at most 30 s apart for as long as it waits: a long outage too, so the send goes within 30 s of the server's return. Refused for 43 s: accepted at 47 s, one copy.

### Drafts saved to the account (B5)

- After about 10 s of quiet, at once on `FlushDraft { id }` (the composer closed), and at quit for 2 s at most; the rest go at the next launch. Gmail: `drafts.create` once, then `drafts.update` (PUT) of the same draft. IMAP (when writes are on): APPEND to Drafts, then UID EXPUNGE of the previous copy (UIDPLUS needed).
- One server copy per draft ever. Each write's Message-ID is kept before it is sent, so a create or update whose answer was lost is recognised.
- Changed elsewhere: `Conflict { remote_at_ms }`, nothing overwritten, and the server's version is listed in Drafts (`local` false). `ResolveDraft { id, keep: DraftKeep::Local }` overwrites it. Deleted elsewhere: `DeletedElsewhere`. Sent elsewhere: `SentElsewhere`, and the local draft goes.
- Removed after the send, or after discard's undo window. Never saved for an empty draft or a demo account; read-only accounts are `Off`.
- `Draft.server: DraftServer` (Local, Pending, Saving, Saved { revision, at_ms }, Waiting { reason, next_try_ms }, Off { why }, Conflict { remote_at_ms }, DeletedElsewhere, SentElsewhere), `DraftRow.on_server`, `Engine::subscribe_drafts()` → `DraftChange`.
- Only with automatic sync (the app), like sending; `FlushDraft` saves regardless.
- Over 4 MB: `Off { why: "tooLarge" }`, kept on this Mac.

### Smaller asks (C6, C7)

`ListPage.first_conversation` counts conversation rows only. `DirectoryPage.network` is the Mac's path as told. Clippy runs with the workspace's deny set: no errors.

### Public suffix list (D9)

The new crate `inbox-domain` bundles the public suffix list (VERSION 2026-11-25_10-02-46_UTC). `inbox_domain::registrable(host)` gives the registrable domain and passes all 78 published test vectors. `inbox_source::domain::registrable` uses it.

### schema.org facts, round 8 (D10)

Only the top-level HTML part counts (not one inside a forwarded message/rfc822), and quoted parts are skipped (blockquote, gmail_quote, yahoo_quoted, moz-cite-prefix, type=cite, and everything after Outlook's divRplyFwdMsg / appendonsend). The authenticated domain of mail synced earlier is filled lazily: Gmail metadata headers, 5 units a message, only for messages with facts. An IMAP Authentication-Results line is believed only when its authserv-id's registrable domain is the server's.

### Dovecot (E)

Dovecot 2.4.5 (official image) on exos, synthetic mail only, reached through a loopback forwarder:

- SPECIAL-USE roles; MOVE and UIDPLUS batch archive with undo.
- Another client's reads, flags and expunges, and changes during an absence: all picked up.
- UIDVALIDITY changed: no leftovers or duplicates.
- Folders renamed or deleted: forgotten (fixed this round).
- 50,000 messages in one folder: 470 s (peak 117 MB), a second sync with nothing new 1.4 s, another client's 10 reads and 5 expunges 1.5 s.
- The same with the connection cut every minute: 570 s once a cut after progress retries in 5 s (fixed this round).
- Draft saving on IMAP.

The engine reads each folder whole (UID SEARCH), not by CONDSTORE/QRESYNC.

Elsewhere, as documented (not run here):

- **Cyrus:** delayed expunge is the default (since 2.5); index records are kept for QRESYNC until `cyr_expire`.
- **Gmail IMAP:** labels are folders, so one message appears in several; special-use attributes are on every LIST (`\All`, `\Important`…); `X-GM-EXT-1`. On a server with that capability Starred and Important are left out (`Imap::list_folders`): each shows messages that are in other folders too. All Mail is the account's Archive ("Done"): Archive moves the conversation's Inbox copies there (`WriteRights.archive_from`, wherever it was asked, so a label's copy keeps its label), and only what was put there from here is listed (`all_mail_plan`: the messages known, their flags, gone when gone; one that comes back into the Inbox elsewhere is listed there instead). Undo copies it back to the Inbox (UID COPY); nothing in All Mail is ever flagged deleted, expunged or moved out, except by a move to Trash or Spam. A move whose answer named no new UID is found by its Message-ID there.
- **Microsoft 365:** Authentication-Results without an authserv-id, so this engine finds no authenticated domain there.
- **iCloud and Yahoo:** capabilities not checked here.



## Round 9

### A configuration-file account becomes a named client
At start (and right after a configuration-file add), each Google account on a configuration file gets a named client, "Google project NNNN", made from that file's exact KEY=VALUE text in the credential store; one client per client ID. The account's `config_path` becomes `client:<id>`. A file that can't be read, isn't a Google-shaped ID, or (a marked test profile pointing at real Google) has no credential host is left as it is and logged. `google_clients.client_id` holds the whole ID (`GoogleClient.client_id`). `domain` is NULL for an external client, `"*"` for an internal one whose domain isn't known, or the domain itself. It is learned from Google's `org_internal` refusal (the domain the client's accounts share), then from the next address that signs in. `GoogleClient.internal`.

### Moving an account to another client
`account move-client NAME --client CLIENT` (a new consent) keeps the account's ID, mail, labels, stars, drafts and send permission; only the client that signs in changes. The old client's grant at Google isn't revoked.

### Token scopes
Accepted and ignored in a token answer: gmail.compose, gmail.send, gmail.labels, gmail.metadata, openid, email, userinfo.email, userinfo.profile. Any other scope is refused as Permission `unexpectedScope` (`INBOX_LOG=1` names it). The change permission comes from gmail.modify alone.

### Outgoing transport and Sent filing
Account setup authenticates to SMTP without sending mail. A blank outgoing server leaves the account receive-only. Old verification rows are not consulted. Gmail's API and recognized Gmail, iCloud, Outlook/Microsoft 365, Fastmail and Yahoo SMTP endpoints file their own copies. For other SMTP servers Crypt records acceptance first, then looks in Sent for the real message. If it finds the copy it remembers provider filing. After a bounded wait with conclusive misses, it records append intent, checks again, and files the copy. An interrupted filing job resumes without repeating SMTP.

### Drafts
Over 4 MB a Gmail draft goes by resumable upload (`/upload/…/drafts`, POST to create, PUT to update, 4 MB chunks); over 35 MB it stays `Off{tooLarge}`. An IMAP save whose APPEND never answered (state `saving`) is looked for by Message-ID before the next one; if it landed it becomes the copy and the older is expunged by UID.

### Earlier messages first
A body the person asks for, in a Gmail conversation with 3 or more messages still without text, comes with the rest of the conversation by one `threads.get` (format=full, 120 units), on the interactive lane; the Hydrates for that conversation wait on it. A message the call couldn't make, or a failed call, goes alone by `messages.get`, and that conversation is read one by one for the session. 60 earlier bodies: median 78 ms idle, 519 ms during a 20,000-message download (16.6 s and 18.7 s before).

### Gmail writes
A Move is one write: from 4 messages one `batchModify` (add the label, take Inbox off); under 4, a per-message modify with both halves. A refusal by the server ends in state `rejected` with `MailReceipt.detail` = the server's reason. `ActionSummary.conversations` counts conversations.

### IMAP CONDSTORE
With CONDSTORE and ENABLE, `ENABLE CONDSTORE` follows login; the complete checkpoint is `generation:high:modseq`. An unchanged folder (modseq and count) fetches nothing. Otherwise new UIDs come by `UID SEARCH UID high+1:*` and changed flags by `UID FETCH 1:high (UID FLAGS) (CHANGEDSINCE m)`. A count that doesn't add up (an expunge) reads the folder whole. Without CONDSTORE nothing changes.

### Markup
`inbox_domain::web_target` is the one link rule (reader and store). Targets come only from ViewAction and TrackAction; `name` is always None; at most 64 properties. RCDATA, RAWTEXT and plaintext elements are tokenized as a browser does; rows kept under older rules are rescanned at open.

### The engine log
`crates/inbox-engine/src/log.rs`: `note`, `ok_or_note`, `recent_log()`; `INBOX_LOG=1` copies lines to stderr. Every result the engine and store throw away is logged, or carries a one-line reason.


## Round 10

### The first launch: safe to be wrong
Adopting a configuration file's client (round 9) is all or nothing and runs only on the app's own start (automatic sync on) or `inboxctl account adopt`; never on inboxctl's other commands or check-migration. Per account on a file:
1. Its sign-in item is read with the keychain's user interaction off (`source_imap::secrets::without_prompts`). If macOS would have asked, it is held as `keychainWouldAsk` and nothing is written.
2. The client's item is written and read back, prompts off. The reasons: `keychainWouldAsk`, `keychainDenied`, `keychainUnavailable`, `keychainMissing` and `keychainError`, from the OSStatus.
3. One token refresh with the new client follows. Only when it works does the account name the client (`google_adoption` state "done"); until then it stays on its file ("trying").
4. A refusal removes what was written and holds it with the reason. Offline, rate-limited or Google unavailable holds it as `refreshWaits`, with the client kept. Every start tries again.

The file and the account's sign-in item are never changed or removed. `Account.client_adoption { trying, reason, tries }` is shown while not done.

The removal of unfinished sign-ins' items at start (`pending_credential`) runs on the app's start (or a test profile) only, prompts off, best effort. It used to fail the whole start on any keychain error.

#### Keychain items a first launch reads and writes
Every item is a generic password in the login keychain, service `ly.anoma.inbox.imap`, account a UUID. Items made by this build trust both `ly.anoma.inbox` and `ly.anoma.inbox.inboxctl` through their shared designated requirement.

| Item (account) | When | Prompts |
|---|---|---|
| each Google account's sign-in (`google_accounts.credential`) | read by the adoption (prompts off), then by sync at the first refresh (prompts allowed, as always) | the sync's read may ask once if an older build or the CLI made the item (Always Allow) |
| the adopted client (a new UUID, `google_clients.credential`) | written and read back by the adoption, read by each refresh after | none: this build made it; a locked keychain holds the adoption instead |
| each IMAP account's password (`imap_accounts.credential`) | read when it syncs | as before |
| unfinished sign-ins (`pending_credential`) | removed at the app's start, prompts off | none; one that won't go is kept |

Nothing else is written; nothing is removed at first launch.

#### inboxctl first-launch-plan
Prints what the next start does to a profile, without writing anything and without touching the keychain:
- schema from and to, and the oldest readers;
- tables and columns added, tables dropped;
- what last opened the profile: the engine now writes `last-opened` at each start (version, debug or release, bundled, binary);
- each account's items and the adoption step by step.

The database is opened immutable when it has no write-ahead log (so not even `-wal`/`-shm` files appear), otherwise read-only. `schema_info`, `schema_report` and `account_count` use the same quiet open.

### Going back to an older build
- The database comes from the install's backup (`scripts/check-migration.sh --install-plan`). An older build refuses schema 9; schema 3 and newer builds can't read schema 2's shape back, so the backup is the way.
- Credentials stay in the keychain. The older build needs each account's configuration file at its path and its sign-in item (the credential UUID in the backup's `google_accounts`). Adoption changes or removes neither; it only adds the client's item, which an older build ignores.
- After a move to another client (`account move-client`), the previous sign-in item is kept (`google_revoke_offer`), so the older build still signs in. A re-sign-in with the same client replaces the item (the older build then asks to sign in again).
- After the old grant is revoked or forgotten, the older build can't refresh: it says the credential store is unavailable, and signing in again in it fixes that.

### The previous client's grant
`Account.old_grant { client, since_ms }`: after a move, the previous client's sign-in is still valid at Google.
- `Command::RevokeOldGrant` posts it to `https://oauth2.googleapis.com/revoke` (`token=`; a 400 `invalid_token` counts as revoked), then forgets it.
- `Command::KeepOldGrant` forgets it here without revoking.
- Offer once, quietly; never automatic. One is kept at a time; removing the account removes it.

### Token and profile answers
`oauth::token_answer` and `profile_answer` read every documented shape. Checked by `inboxctl parse-check`: 200 cases, no panic, no unknown shape taken as a success.
- `expires_in` may be a string of digits.
- `token_type` missing or not Bearer is `invalidResponse`, not a sign-in.
- A read-only account whose refresh lists modify is taken as read.
- 429 is RateLimited wherever it comes from; `temporarily_unavailable` is Unavailable.
- `historyId` and `messagesTotal` may be numbers or strings.

### Quota: a read the person waits for may borrow
Correction to round 9 (18d59ce): the reader's thread call did wait behind a download, by about half a second, and not for the background's reserve. Catching up thousands of new messages is first-class work (Fresh) and may fill the minute's credit. Measured: the budget held the reader's call 367 ms, with the credit about 215 of 300 units deep; raising RESERVE changed nothing.

An interactive demand read may now go up to `BORROW` = 120 units (one threads.get) past the credit. Everything else waits until the credit is back under its limit. Result: the thread call reaches Google 1–2 ms after the first Hydrate (was 367–450 ms); the first body arrives in 70–121 ms during a 20,000-message catch-up (was 461–519 ms).

### One-click unsubscribe
- **The rule:** `inbox_domain::public_target` and `refused_address` are the one rule for where mail may make the app connect, shared with the HTML reader's picture downloads.
- **The post:** `source_gmail::one_click_post` posts only to a public https target on port 443 whose name resolves to public addresses, checked before sending and again by the client's resolver.
- **How it posts:** no redirects, no proxy, no referer, no cookies or credentials, 12 s to connect and 30 s in all, the body never read. The loopback exception is for a test profile in a debug build only.
- **RFC 8058:** Google's sealed copy of its results (`domain::google_results`) must have `dkim=pass` for a signature whose `h=` lists both List-Unsubscribe and List-Unsubscribe-Post (`inbox_source::domain::one_click_signed`). Otherwise `oneClickUnsigned`. IMAP accounts get `oneClickUnverified`.

### IMAP: QRESYNC and APPENDLIMIT
- **QRESYNC:** with QRESYNC enabled, an expunge is named by `VANISHED (EARLIER)` on the `CHANGEDSINCE` fetch and removed, without reading the folder whole. New UIDs are asked for whenever anything changed. `INBOX_LOG=1` says when a folder is read whole.
- **APPENDLIMIT=N:** a draft over it is `Off{tooLarge}` before any APPEND, and the server keeps its previous copy. A Sent copy over it isn't attempted (filing "failed"; the message itself was delivered).

| Server, after login | CONDSTORE | QRESYNC | MOVE | UIDPLUS | SPECIAL-USE | IDLE | APPENDLIMIT |
|---|---|---|---|---|---|---|---|
| Dovecot 2.4.5 (tested) | yes | yes | yes | yes | yes | yes | if configured |
| Fastmail (published list) | yes | yes | yes (seen before login) | yes | yes | yes | no |
| iCloud (secondary reports: a Nextcloud Mail issue, a Mozilla bug) | yes | yes | **no** (moves by COPY, STORE, UID EXPUNGE) | yes | unknown | yes | unknown |
| Yahoo (before login) | no | no | yes | yes | yes | yes | 41,697,280 |
| Outlook (before login) | no | no | yes | yes | — | yes | — |


## Round 11: snooze

**What the person gets.** A conversation leaves the inbox until a time they choose, then comes back to the inbox unread, at the top, as if it had just arrived. Nothing in the app's interface yet: the engine's commands and facts are ready for it.

**Where it lives.** In this profile's store (`snoozes`: account, conversation, until, the label it waits in, state), so it lasts across restarts. Neither Gmail's API nor IMAP has snooze (Gmail's own snooze is not in its API), so the time is known only on this Mac.

**On the account.** The conversation is moved to a label (Gmail) or folder (IMAP) of the app's own, **"Snoozed by Inbox"**: on Gmail that is one write (the one-write Move: add the label, take Inbox off), and the label is made the first time it is needed. On IMAP the server must already have a folder of that name; without it the snooze is refused (`snoozeFolderMissing`: the app can say "Make a folder named Snoozed by Inbox on the server to snooze here"). The phone and the web then show the conversation out of the inbox, under "Snoozed by Inbox": the person can see where it went and why.

**Coming back.** At its time, the app puts it back: Inbox on, the label off, unread (three writes, one per change, the account's queue as for any action), and its place in the list is the return time (the list's date for that conversation is the later of its last message and its return). The app's timer wakes for it while the app runs; **when the app isn't running at that time** (the Mac asleep, the app quit), it comes back at the app's next start, at once, and the phone shows it in "Snoozed by Inbox" until then. That is the honest limit of a snooze no server knows about; it is said in the app as "Comes back at 9:00 when Inbox is open".

**Ended elsewhere.** If the person moves it back to the inbox on the phone before the time (or a reply arrives there and their phone's rules put it back), the next sync sees a message of it in the inbox and the snooze ends without a write. Unsnooze (the person, here) puts it back now, keeping its read state.

**Facts and commands.** `Command::Snooze { key, until_ms, seen }` → Action (the move); `Command::Unsnooze(key)`; `Command::Snoozes(Option<account>)` → `Answer::Snoozes(Vec<Snooze { a, conversation, until_ms, at_ms, label, state, returned_ms }>)`; `Command::LaterNow` (tooling: do what is due now). `SNOOZE_LABEL` is the label's name. inboxctl: `mail snooze A T UNTIL_MS`, `mail unsnooze A T`, `mail snoozed [A]`, `mail later-now`.

**Schema 10** adds `snoozes` (precious). An older build ignores it: a snoozed conversation stays under "Snoozed by Inbox" until this build runs again.

## Round 11: send later

**What the person gets.** A message written now goes at a time they choose. Until then it waits in the outbox, can be opened, rescheduled or taken back to a draft.

**How it waits.** It is frozen at once, exactly as a send is (the same bytes, Message-ID and From), and held in the outbox in state **`scheduled`** with `due` its time (`Outgoing.scheduled_ms`; waiting reason `scheduled`, `next_try_ms` its time). `UndoSend` takes it back to a draft until it goes; `Reschedule { op, at_ms }` moves it. Gmail's API has no scheduled send (the web's is not in it), so the time is known only on this Mac.

**When it goes.** At its time the app moves it into the ordinary send: `scheduled` → `held` with `due` now, by one compare-and-set (`release_scheduled`: only if it is still `scheduled`), and the send then goes as every send does (the claim `held` → `submitting`, a cut send looked for in Sent before it goes again). **Never twice**: only one turn can win the release, only one the claim, and a send cut in the middle is found in Sent by its Message-ID before anything is sent again.

**When the Mac was asleep or the app closed.** It goes when the app next runs after its time, at once at start. `Outgoing.released_ms` says when its time was acted on, so the app can say "Sent at 9:14, 2 hours after it was planned: the Mac was asleep." It is not held back for a decision: the person asked for it to go, and a late send is what Apple Mail and Outlook do in the same case. (If that should change, a threshold past which it waits as "overdue" for the person is a one-line rule in `later_tick`.)

**Older builds.** A build of schema 9 or older never sends a `scheduled` message (it sends only `held` and `uncertain` ones), so going back to one leaves it waiting, not sent early.

**Facts and commands.** `Command::SendLater { id, revision, at_ms }` (at least 10 s ahead) → Submission; `Command::Reschedule { op, at_ms }`; `UndoSend(op)` as before; `Outgoing.scheduled_ms`, `Outgoing.released_ms`. inboxctl: `mail send-later DRAFT REV AT_MS`, `mail reschedule OP AT_MS`, `mail later-now`; `mail outgoing OP` prints `scheduled_ms= released_ms= late_ms=`.


## Round 11 (the rest)

### Drafts: never sent twice
Before the first transmission of every send, the engine checks the draft's copies on the account: its own saved copy, or a provider draft it continues. It also checks their Message-IDs and how each copy looked (subject, To, date), recorded when the draft was continued and again when it was frozen, because a sync can remove a copy sent elsewhere before the send runs.
- **Still sends:** any copy is still a draft.
- **Refuses:** every copy is gone and Sent holds a message carrying one of the Message-IDs, or, failing that, a message after the copy's date with the same subject and exactly the same recipients. The submission ends rejected with `SendFailure::SentElsewhere { entry }` (the sent message, for the app to open), and the local draft goes.
- **Saving a draft whose provider draft is gone:** checked the same way and marked sent elsewhere or deleted elsewhere. It is never made anew without a word.

Other draft changes:
- A draft names a thread only when its conversation holds a real message: Google refuses a new draft's own thread with `Invalid thread_id` once that draft is replaced, and a refused thread is dropped and the save or send goes again.
- "Keep it" after a deletion elsewhere makes a new copy.
- A conflict names the other version (`DraftChange.other`, `Draft.other_version`).
- A draft that was sent from elsewhere, or was made from the words of one, says so in `Draft.went` (`DraftRow.went`; in a `DraftChange`, `other` with any state but Conflict) for as long as it stands. Sending it is refused as MaybeSentElsewhere each time, until SendAnyway. A client that begins such a draft itself says `BeginDraft { went: true }`.

### What may touch the credential store
- **Declared:** every inboxctl command declares whether it makes no credential-store call, reads, or writes. `source_imap::secrets` enforces it (a refused call is counted, and errors).
- **Tested:** `apps/inboxctl/tests/credential_calls.rs` counts calls through a stand-in (`INBOX_TEST_CREDENTIAL_LOG`, debug builds only) and proves that `directory`, `schema`, `first-launch-plan`, `profile-facts` and the other read-only commands make none on a non-test profile.
- **The engine's own start** (adoption, client IDs, the unfinished-sign-in sweep) touches the store only with automatic sync on.
- **A copy of a profile:** `last-opened` records the folder a profile was started from. A database opened from another folder is a copy: read-only commands work, and anything that would use credentials or a server refuses (`profileCopy`) unless `--this-is-the-profile` is given.
- **Reserved handles:** every item the engine writes is reserved in `pending_credential` first. The start removes only reserved items no table names (`pending_credentials_unreferenced`), with prompts off; an item it can't account for is never removed without the person asking.

### inboxctl keychain-orphans [--remove]
Lists the items of service `ly.anoma.inbox.imap` that no table of the profile names: account and created date, never a secret. `--remove` deletes them with prompts off; an item that would prompt is left and listed with its reason.

It runs only:
- in the released, signed helper (requirement: identifier `ly.anoma.inbox.inboxctl` plus the [transitional Developer ID requirement](packaging.md#signing-and-the-login-keychain));
- on the real profile path;
- never on a test profile or a copy;
- with `--remove`, only while nothing else holds the profile.

### Keychain codes, with prompts off and on
| OSStatus | prompts off (without_prompts) | prompts allowed |
|---|---|---|
| -25308 errSecInteractionNotAllowed | keychainWouldAsk | keychainWouldAsk |
| -25293 errSecAuthFailed | keychainWouldAsk (round 11: what a signed build sees for an item another program made, or a locked keychain) | keychainDenied |
| -128 userCanceled, -61, -25244, -25292 | keychainDenied | keychainDenied |
| -25291, -25294, -25295, -25307 | keychainUnavailable | keychainUnavailable |
| -25300 | keychainMissing | keychainMissing |

### Adopt now, because the person asked
`Command::AdoptClientNow { account }` (inboxctl `account adopt-now NAME`) reads the account's sign-in item with prompts allowed, off the worker's thread, then adopts as at start. It answers Configured, or the reason it is held. A held `keychainWouldAsk` is the app's cue to offer "Try again" on a button press.

### Repairs heard late
A repair under way is kept with the broadcast: a subscriber that comes after it began gets `Repairing` at once, and the finished repair is in `DirectoryPage.repaired`.

### One-click unsubscribe on IMAP
`Source::one_click_check`: Gmail (by sign-in or app password) trusts only the copy of its results that Google seals (`domain::google_results`); an IMAP account trusts Authentication-Results whose authserv-id is under its server's registrable domain (a test profile's loopback server: its own host or localhost). Otherwise `oneClickUnsigned`.

### Proxies
The engine ignores proxy settings on purpose: the Gmail client is built with `no_proxy()` (since the first source), so an environment variable can't divert account traffic, and IMAP and SMTP connect directly. System and corporate proxies (PAC) are a known gap.

## Round 12: Microsoft accounts with a person's own client

**What the person gets.** A Microsoft account (an organisation's Microsoft 365 / Exchange Online mailbox, or a personal outlook.com, hotmail.com or live.com one) reads and sends in Inbox on the same footing as Google: with an app registration of their own (Microsoft Entra "App registrations"), named in Inbox by its application ID, no secret.

**IMAP and SMTP with XOAUTH2, not Graph.** Reading is IMAP at outlook.office365.com:993 (implicit TLS), sending is SMTP at smtp.office365.com:587 (STARTTLS), both authenticating with an OAuth 2 access token (SASL XOAUTH2). Microsoft ended basic authentication, so there is no password path: OAuth is the only way in. Why this and not Microsoft Graph:
- **Consent:** a person's own registration can be granted the delegated scopes `https://outlook.office.com/IMAP.AccessAsUser.All`, `https://outlook.office.com/SMTP.Send` and `offline_access` by the person themselves, with no administrator, in both kinds of account. Only a tenant that has turned off user consent needs an administrator, and Graph's `Mail.ReadWrite` and `Mail.Send` would need the same.
- **Reuse:** it reuses the engine's whole IMAP source (sync, threading, flags, moves, IDLE, unreadable messages, one-click on IMAP) and its SMTP sender (the send check, Sent filing, refusals). Graph would be a third source to build and keep: delta queries, its own message model.
- **The cost, said:** many organisations turn SMTP AUTH off for the tenant (Microsoft's default for new tenants), so sending fails there with its own reason (below) while reading works. Graph `sendMail` (scope `Mail.Send`) is the fallback to build for those tenants: recorded, not built in this round.

**The registration a person makes** (Inbox says these steps):
- **Supported account types:** "Accounts in any organizational directory and personal Microsoft accounts" (works for both), or the organisation's tenant only (then the sign-in uses that tenant).
- **Platform "Mobile and desktop applications":** redirect URI `http://localhost`. Microsoft accepts any port on a loopback redirect, so Inbox listens on a free port. "Allow public client flows": Yes.
- **API permissions (delegated):** Office 365 Exchange Online's IMAP.AccessAsUser.All and SMTP.Send, plus offline_access, openid, email. No secret: a desktop app is a public client and proves the sign-in with PKCE (S256).

**The flow:**
- **Sign-in:** the browser goes to `https://login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize` (tenant `common`, or `organizations`, `consumers`, or the tenant's ID or domain for a single-tenant registration) with `response_type=code`, the scopes above, `code_challenge` (S256), `state`, `login_hint` when the address is known and `prompt=select_account`. Microsoft comes back to the loopback with `code` (or `error`). As with Google, a pasted address works when the loopback can't.
- **Token:** `POST .../oauth2/v2.0/token` (`grant_type=authorization_code`, `code_verifier`, no secret) answers an access token (about an hour), a refresh token and an id_token. The account's address is the id_token's `email` or `preferred_username`. Its `tid` says organisation or personal (the consumer tenant 9188040d-6c67-4c5b-b112-36a304b66dad).
- **Refresh:** `grant_type=refresh_token`. Microsoft rotates refresh tokens: each answer's new one replaces the old in the keychain, written before the old is forgotten. A refresh token lives 90 days from its last use (24 hours for one first used from a single-page app, not this case).
- **Storage:** the refresh token is the account's keychain item, tagged with its profile like every item. The access token is kept in memory only.

**Errors, each its own reason** (the sheet or the account's row says it, with what to do):
| Microsoft says | Reason | What it means |
|---|---|---|
| AADSTS65001 consent_required, AADSTS90094 "needs admin approval" | msConsentNeedsAdmin | the tenant lets only an administrator consent: ask one to grant the permissions (a link to the admin consent page for this application ID) |
| AADSTS53003 (Conditional Access), AADSTS7000112 (application disabled), AADSTS50105 (user not assigned) | msTenantBlocksApp | the organisation blocks this app for this person |
| AADSTS50020 (account not in this tenant), AADSTS700016 (application not found in this directory), "not enabled for consumers" | msWrongAccountType | the registration's supported account types don't include this kind of account (a personal account on a work-only registration, or the wrong tenant) |
| AADSTS50011 (redirect URI mismatch) | msRedirectNotRegistered | add `http://localhost` under Mobile and desktop applications |
| AADSTS7000218 (client_secret required) | msNotPublicClient | turn on "Allow public client flows" |
| access_denied / AADSTS65004 (declined) | msDeclined | the person said no on Microsoft's page |
| invalid_grant AADSTS70008, AADSTS700082, AADSTS50173 (refresh token expired or revoked) | signInNeeded | sign in again |
| IMAP "NO AUTHENTICATE failed." | msImapRefused | IMAP turned off for this mailbox (Set-CASMailbox -ImapEnabled), or a token without the IMAP scope: Exchange says the same for both |
| SMTP 535 5.7.139 "SmtpClientAuthentication is disabled for the Tenant" (or "for the Mailbox") | msSmtpAuthDisabled | the organisation turned SMTP AUTH off: reading works, sending needs an administrator to allow it for this mailbox (or, later, Graph) |
| SMTP 535 5.7.3 | signInNeeded | the token was refused |
| SMTP 554 5.2.252 SendAsDenied | senderNotAllowed | sending as an address the mailbox may not use |
| SMTP 432 4.3.2 / 421 4.4.2 (concurrency, throttling) | rateLimited | waits and goes again |

**Personal outlook.com accounts:** the same hosts and scopes (outlook.office365.com and smtp.office365.com serve them; imap-mail.outlook.com and smtp-mail.outlook.com are the older names), the `consumers` or `common` tenant, and a registration that includes personal accounts. No administrator exists, so msConsentNeedsAdmin and msTenantBlocksApp don't occur. Outlook.com files sent mail in Sent itself.

**Sent:** Exchange Online saves a copy of what SMTP AUTH sends in Sent Items itself, so Inbox does not APPEND one (filing "provider", as Gmail).

**Proved how:** no real Microsoft account exists to test with. A stand-in (as the Gmail look-alike is for Google) answers Microsoft's authorize and token endpoints with their shapes and errors, and fronts IMAP and SMTP with XOAUTH2 over a real IMAP server. Only a real account can show the real AADSTS texts, Conditional Access, an administrator's consent page, the 90-day refresh lifetime, Exchange's own IMAP and SMTP quirks and throttling.

### Two sources of a registration (round 12)

A personal outlook.com account can't register an app without an Azure subscription, so a
registration may come from two places, which are the same thing to the engine: the one Inbox
carries (`MicrosoftClient::BuiltIn`, for personal accounts) and the person's own
(`MicrosoftClient::Own { app, tenant }`, for work accounts). Sign-in, refresh, IMAP and SMTP
don't tell them apart; the account keeps which it was (`imap_accounts.oauth`: `"source":
"builtIn"` or `"own"`). This build carries none: `microsoft_built_in()` is false and BuiltIn
is refused `msNoBuiltInClient`. A build names one at compile time (`INBOX_MICROSOFT_APP_ID`,
`INBOX_MICROSOFT_TENANT`, "consumers" when unset); a test profile of a debug build may name one
in `INBOX_FIXTURE_MS_BUILT_IN` ("APP-ID[/TENANT]"). `inboxctl account add microsoft --name N`
without `--app` asks for the built-in one.

## Round 12: the provider's own counts during a first pass

During an account's first pass, `BoxInfo.count` and `DirectoryPage.inbox` count only what has
been downloaded so far: for a large mailbox the unread figure climbs for hours and is never the
truth until the pass ends (on the look-alike, 57 unread after the first page of 64, 2,121 near the
end, where Gmail said 2,150 from the start). The provider knows the true figure at once, so the
engine carries it beside its own:

- `BoxInfo.provider` (`Option<Count>`: total and unread) and `BoxInfo.provider_unit` (`"conversations"` for Gmail, as `count` counts; `"messages"` for
  IMAP; `"mixed"` for a unified scope summing both). Given only while the place's `backfill` is
  Pending and the provider gave a figure; None once it is Complete (then `count` is true).
- A unified scope (`DirectoryPage.unified`: Inbox, Starred, All mail, Spam, Trash) sums its
  accounts: the provider's figure where a pass runs, the local one elsewhere; given only when
  some account's pass gives one.
- `DirectoryPage.provider_inbox` and `DirectoryPage.provider_starred` (`Option<Count>`): the
  unified Inbox's and Starred's.

Show the provider's unread instead of the local one wherever it is given, and "N of about M"
from `count.total` and `provider.total`; hide a number only where neither is complete nor
given (an IMAP folder before its first look, a provider that gave nothing).

Where they come from: Gmail labels.get (threadsTotal, threadsUnread; 1 unit each) for every
label once, three at a time beside the pass's pages from the first one on (no page waits for them;
the Inbox's comes first, the others are kept together), then the Inbox at most once a minute with
the pass's pages and the new-mail look; IMAP, the folder's EXISTS and the size of UID SEARCH UNSEEN when a folder's
plan still has mail to fetch. Kept in `provider_count` (schema 12, compatible). When a place's
pass ends the two are compared once: a difference is logged ("provider count differs at the end
of a pass", both numbers) and the provider's figure is forgotten.

## Round 12: invitations

**What the person gets.** A message carrying a calendar invitation (a `text/calendar` part, as Google Calendar, Outlook and Apple Calendar send them, or an `.ics` file) shows what it is:
- **The event:** what (summary), when (in the person's time zone, with the original zone kept: "9:30 your time, 18:30 in Europe/Berlin"), where, a meeting link, the description (at most 4 KB);
- **People:** who organises; who is invited and each one's answer;
- **The kind:** a new invitation, an update (sequence above 0, or one instance of a series), a cancellation, or someone's reply;
- **Recurrence:** in words for the common rules ("Every weekday", "Every 2 weeks on Friday, 10 times", "Every month on the second Tuesday"), else "repeats".

The person answers Accepted, Maybe or Declined, and that goes back to the organiser as a correct iMIP REPLY. No calendar is written to: Inbox reads invitations and answers them, and the organiser's calendar (and the person's, through their provider) does the rest.

**Reading** (`inbox_mail::invite::parse`):
- **Input:** RFC 5545 with RFC 5546's methods (REQUEST, REPLY, CANCEL, PUBLISH, COUNTER and the rest); lines unfolded (CRLF or LF); quoted parameters and escaped text; case-insensitive names; invalid UTF-8 read lossily.
- **Time zones:** a VTIMEZONE in the file is used first (Outlook's Windows names such as "Pacific Standard Time" with their yearly rules, Google's and Apple's IANA names); an IANA name without one from the system's zone database; UTC; floating times shown as written; all-day dates.
- **Bounded and hostile-input-safe, as the markup scanner is:** 1 MiB in, 64 events, 500 attendees, 64 KiB a line, 64 zones looked up. No panic on any input, in bounded time: 5,000 seeded mutations and hand-made hostile files are in its tests.
- **Where the bytes come from:** `Command::Invitation { key, message }` reads the message's original bytes from the provider (Gmail raw, IMAP BODY.PEEK[]: nothing marked read) and parses every `text/calendar` part and `.ics` file in it. Answers `Invitations`: each invitation with its start and end in the person's local time.

**Answering** (`inbox_mail::invite::reply`, `Command::RespondInvitation { key, message, uid, instance, answer }`):
- **Which one:** a series and a moved date of it share a UID in one message. `instance` is what `InvitationFacts.instance` said (the RECURRENCE-ID in UTC milliseconds, "" for the event itself); left out, it is the first event with that UID.
- **Taken back:** while its REPLY is held, `DiscardHeldSend` forgets the answer, and the one it replaced, which the organizer has, stands again.
- **The REPLY:** METHOD:REPLY, one VEVENT with the same UID and SEQUENCE (and RECURRENCE-ID for one instance), DTSTAMP now, DTSTART as the request gave it (with its VTIMEZONE), the ORGANIZER as given, and exactly one ATTENDEE: the person's address that the invitation names, with PARTSTAT and their name as the invitation wrote it. CRLF line ends, folded at 75 octets without splitting a character.
- **Refused:** an invitation that isn't a REQUEST (or a plain event), one with no organizer, one that doesn't name any of the account's addresses.
- **How it goes:** choosing Accepted, Maybe or Declined submits the iMIP reply to the organizer from the attendee’s address. It returns `Submission` and uses the normal hold and Undo.

**Not done:** writing to a calendar; COUNTER (propose a new time); DELEGATED; answering for one instance of a series from the series' invitation (the person answers the message they got).

## Round 12: the rest of the API, in brief

- **Answers that don't fit** (366fe9d): `invalidJsonShape` carries where, never a value:
  `ProviderFailure::at()` ("messages.get payload.headers[3]: missing field value"), shown as
  `at=…`; an account's `Trouble.reason` carries it too.
- **IMAP and Microsoft writes** (3c98dd1): `ConfigureImapWrites { account, archive, trash }` works
  for any IMAP or Microsoft account the person lets Inbox change (None: the server's special-use
  \\Archive and \\Trash, or the person's `SetMailboxRole`). Archive or Trash with none known is
  refused `noArchiveFolder` / `noTrashFolder`; nothing is ever expunged in its place. A move
  without MOVE removes only what the server's COPYUID confirms it copied.
- **Sending from IMAP** (eddfb63): the send check finds out a server that keeps no Sent copy and
  turns the account's filing to append.
- **Check messages** (c490ceb): a check's test messages go to Trash at every start and when a send
  check confirms; a check message held when the app quit is canceled at the next start.
- **Sign-in reasons** (7be9447): `Trouble.reason` "grantEnded" (Google's invalid_grant: expired or
  revoked) beside the client reasons.
- **Signing in again as someone else** (4311482): `Answer::SignedInAs` also for an existing account
  (asked: its own address); nothing kept, no Keep.
- **Rows** (2e2f0ab): `Summary.facts.arrived_at`, the address the newest message arrived at.
- **Default From** (24bc65e): `Command::SetDefaultFrom { account, address }` (None: the provider's
  own); Gmail's setting is not changed.
- **What an invitation still asks** (schema 31, `invite_fact`): the calendar file of a mail of the last
  60 days is read once, in the background, as the mail or its text comes. Accept stands on a row only
  while there is something to accept: not on an event that is over, called off (in a mail of its own
  too) or for somebody else, nor before its file is read. As an answer is sent it is checked once
  more (`invitationOver`, `invitationOff`). When an event is over is one rule for the app and the engine
  (`inbox_mail::invite::over_ms`), by the person's own clock. A mail with several open events is
  answered from the mail only (`invitationSeveral`). On a copy of another computer's mailbox nothing is read,
  and the row is as it was. The table is derived: older builds ignore it, and it fills again.
- **An IMAP account's other addresses** (schema 30, `account_address`): no server lists an account's
  aliases or custom-domain addresses, so the person says which are theirs.
  `Command::SuggestedAddresses { account }` answers those the account's own mail points to (sent from,
  or written to alone by three senders' domains or more; lists, spam and private relay addresses left
  out), `ChangeAddresses { account, confirm, drop }` decides, all or none. A
  confirmed one is in `Account.identities` (so in From, "me", and what a reply leaves out), a mail that
  came to it is answered from it, and nothing is ever sent from one not confirmed. A server that
  refuses a From (`SendFailure::SenderNotAllowed`) leaves the draft as it was. Gmail with an app
  password doesn't refuse one but puts the sign-in address there, so nothing is suggested or taken
  there (`fromRewritten`); any other server whose copy in Sent is from another address than the one
  chosen is said in `Account.identity_facts` (`passed` false, why "rewritten"). One the server turned a message down for is said there too (why
  "refused"); it can still be sent from, and the first message that goes takes it back. The
  last message says: a later one whose copy is right takes that back. Recent conversations are sorted
  again in portions after the answer; `addresses-to-sort.json` in the profile's folder says what a quit
  cut off, and the next start finishes it.
- **The same for an account just added**: `Command::LookForAddresses { account, within_ms }`. Its
  sign-in's connection goes on to read the address lines alone (From, To, Cc, Delivered-To, List-Id) of
  the newest 200 in Sent, 300 in the inbox and 300 in the archive while its sending server is tried, so
  they are there about when it is added. Answers what has come in time, nothing included; the app asks once more, later, from
  the mail here.
- **Send size** (89960d2): `Account.send_limit` is what fits once encoded: Gmail about 18.2 MB of
  files in a 25 MB message.
- **Twin drafts** (b33b1de): `SendFailure::MaybeSentElsewhere { entry }` and `Command::SendAnyway(op)`.
- **Microsoft** (eae6f64, 20eb038): `SendFailure::SubmissionDisabled` (SMTP AUTH off for the tenant).


## Round 13: the API, in brief (wire first)

- **Microsoft accounts** (87190cd): `AccountInfo.kind` is `"microsoft"` (was `"imap"`) and
  `Account.microsoft_registration` names its registration ("Inbox" for the built-in one).
  `Command::Add(AccountInput::Microsoft)` with the name of a Microsoft account already here signs it
  in again (Microsoft's page opens on its own address; another mailbox is refused `msOtherAccount`;
  its sending settings stay). Registrations are kept by name: `Command::SignInClients` ->
  `Answer::SignInClients(Vec<SignInClient>)`, Google's clients and Microsoft's registrations in one
  list (`provider` "google" | "microsoft"); `RenameGoogleClient` and `RemoveGoogleClient` take
  either kind (removal refused `GoogleClientInUse` while used). SMTP AUTH turned off
  (`SendFailure::SubmissionDisabled`) is also the account's trouble: `Trouble { ServerRefusing,
  reason "submissionDisabled" }`, until a send goes through.
- **Search on the server** (1b9f9ff): `Command::SearchServer { text, scope, limit }` ->
  `Answer::ServerSearch { hits, searched, not_searched }`: IMAP and Microsoft accounts' own SEARCH
  (words and phrases as TEXT, from:/to:/subject:, before:/after:, is:), messages not here yet read
  first; each hit `SearchHit.server = true` (new field; false from SearchMail). Merge with
  SearchMail's page by key. Not searched: Gmail ("notImap"), OR ("orNotOnServer"), has:/in:
  ("filterNotOnServer"). SearchMail itself is this Mac's index only, for every account.
- **Step check** (5168db3): `Account.step_check: Option<StepCheck { at_ms, in_step, differences }>`,
  the account's Inbox against the provider's own counts after a first pass and every six hours once
  caught up; `Command::CheckStep { account }` -> `Answer::StepChecked`. One log line each time.
- **Invitations** (51d3a86): `InvitationFacts.answer: Option<KeptAnswer { answer, at_ms, sequence,
  held, stands, changed }>`, kept across restarts; a later version says whether it stands (only its
  words changed) or wants a new answer (`changed`: "time", "place"). The REPLY threads with the
  invitation (In-Reply-To, References; Gmail: its thread). A new answer takes back one still held;
  `Command::DiscardHeldSend(op)` takes a held send back leaving no draft (Undone, or Stale).
- **Drafts** (2ccc76c, 0f91490, 54ac8f7): one Message-ID for a draft's life; each save carries
  `X-Inbox-Draft-Revision`, by which a change elsewhere or a lost answer is told; the send gets a
  Message-ID of its own and never the marker. A draft with a half-typed address, or none, is saved
  to the account as typed.
- **Bulk undo** (854fae8): undoing an action over several accounts undoes every account's part as
  one bundle: `MailSummary` and `BulkParts` of the answered op count it all (refused: the account
  can't change mail now).
- **IMAP moves** (048267b): on any UIDPLUS server (MOVE optional); a COPY the server doesn't confirm
  (no COPYUID) is refused, `ServerRejected` with the detail "Copied, but this server couldn't
  confirm it, so the original was left where it was" (`Outcome::CopiedUnconfirmed` in the source).
- **Provider facts** (5e554ae): `Command::ProviderFacts { account }` -> `Answer::ProviderFacts(Vec<(key, value)>)`:
  an IMAP or Microsoft account's servers as they behave (capabilities before and after login,
  folders and special-use, APPENDLIMIT, MOVE/UIDPLUS on a UID that doesn't exist, the exact
  refusals for a wrong password and a disabled protocol, the token endpoint's error code); no
  message content, addresses only at the account's own domain; read-only.
- **Sent rows** (14de443): the local copy of a message just sent carries its files, so the row says
  "with attachments" at once.
- **Schema 14** (compatible; the oldest reader stays 3): step_check, send_blocked, ms_registrations,
  invite_answer.

## Actions, their echoes, Trash and Spam (schema 16)

- **An action's own words coming back.** Gmail's history arrives after the fact, oldest first. Each
  label a write changed is kept (`label_due`) until the history names that change; until the last
  one of a label is named, the label here stays as the person last left it. After that the history
  rules, so a change made elsewhere wins. A change the history never names stops counting 120 s
  after it was made, at the first round that reads the history to its end; the label is then as the
  history last said. `label_seen` is where in the history each message stands, so events read twice,
  or older than a read of the message, change nothing. Profiles of schema 15 and before open
  as they are (compatible; the oldest reader stays 3).
- **Trash and Spam (Gmail).** Outcomes, the same for one message (messages.modify), many
  (batchModify) and from any scope:

| asked | of mail in Trash | of mail in Spam |
|---|---|---|
| `Archive` | refused `archiveInTrash` | refused `archiveInSpam` |
| `Trash` | refused `alreadyInTrash` | TRASH on, SPAM off (`Action`) |
| `Label { INBOX, true }`, `Move { INBOX }` | TRASH off, INBOX on, one change (`Action`) | SPAM off, INBOX on (`Action`) |
| `Move { label }` | TRASH off, the label on (`Action`) | SPAM off, the label on (`Action`) |
| `Spam(true)` | TRASH off, SPAM on (`Action`) | `NoChange` |
| `Spam(false)` | TRASH off, INBOX on (`Action`) | SPAM off, INBOX on (`Action`) |
| `Label { label }`, `Read`, `Star` | as elsewhere; stays in Trash | as elsewhere; stays in Spam |

  Refusals are `Fault::Provider` InvalidRequest with that reason; nothing is queued. A bulk action
  leaves refused conversations out of `Bulk.conversations` and is refused only when nothing else is
  left. Every `Action` undoes to exactly the labels before. IMAP: `Trash` of mail in the Trash
  folder is refused the same way; `Archive` moves from any folder, Trash and Junk too. A message
  with TRASH (or SPAM) and INBOX both lists in Trash (or Spam) only, as in Gmail.
- **Search.** `Matches.addresses` never holds one of the person's own addresses; who wrote in the
  conversation comes first (`AddressMatch.sender`), then who it went to. A query of only the
  person's own names or addresses lists newest first, unranked, with no entities.
- **Drafts.** A provider draft doesn't date, name, count in or move its conversation (the feed says
  `Changed`, not `Moved`); its place in Drafts is its own date. A sent reply moves it, as before.

## The front of a first pass

A Gmail first pass lists mail as it stood when it began and goes on from its page token however long
the app was closed. What came since is in no page of it: it arrived only when the pass ended and the
history from its start was read, oldest first (or, that expired, when the mailbox was listed again).
Until then the list had a hole: everything that came while the app was closed but the newest 16.

- Before the pass goes on, its sync job walks the newest mail back to what is here (`FRONT_STREAM`):
  the Inbox, then (once the pass has begun on all mail) everything, newest first, 500 IDs a list call
  (5 units), reading only what isn't here (20 units each), ten messages a commit. It ends at mail
  dated before the pass's listing began (the first message it kept) or the last walk's newest. Then
  the history is followed from where it was, else from the pass's start, so labels and deletions
  since are right now. What it reads carries the pass's mark: the pass, its history replay and its
  sweep don't read it again.
- When: at every start of a job while a pass is under way, if the walk or the history wasn't
  finished, and again after a start of the app, a failed round (offline, the server down) or two
  minutes without a look for new mail (a sleep). What is here costs only its place in a list, so an
  interrupted walk starts again from the newest; where it goes to is kept.
- Once walked, new mail during the pass comes by the history (2 units a look), to any mailbox, not
  only the Inbox's newest 16.
- A pass that never stopped has no walk: its new mail comes by the look at the Inbox's newest 16, the
  rest at its end.
- A place in a history page is the last record of the message last taken (`Cursor::History.after`),
  not a count: pages hold 500 records and the last one grows.
- Pace: Google's quota, about 285 messages a minute, at new mail's priority (opens and sends first,
  older mail last).
- `Inventory.missing_since: Option<i64>`: mail that came after this time is still being read, newest
  first (only when more than one commit's worth was missing). `Inventory.of_about`, `eta` and
  `BoxInfo.provider` count the mailbox as it is from the walk's first page.
- History older than Gmail keeps (about a week): the walk still brings the mail; labels changed
  elsewhere before it are right at the pass's end, when the mailbox is listed again.
- No schema change (a row in `checkpoints`). The pass's own cursor reads both ways between builds: an
  older one ignores `after` and reads that history page from its top.

## What you wrote you'd do, on someone's page

`Know(Between { address })` heads everything with someone: what the person wrote to them that they'd do ("I'll send it on Friday"), newest first, and how many files they've sent. The app shows each as a note ("You wrote on Dec 12: …"), never as still to do and never with a count: on conversations nobody had tuned on, about half of what had been done was still taken for open. For the same reason nothing about it is shown over the inbox or in a conversation. `Know(Promises)` answers all of them. It's worked out from the sent mail here each time it's asked, with no model: `inbox_core::promise` reads a message's own words (never what it quotes), and `inbox_store::promises` decides which still stand.

- **Counts:** a sentence where the person commits themselves ("I'll", "I will", "let me … and get back to you", "I owe you") to something they'd do for the reader. **Doesn't:** one that hangs on the reader ("if you like"), asks, refuses, guesses, or is politeness. In doubt it isn't one.
- **The day** is read from the day the message was sent, in the person's zone. None when the words name none.
- **Let go** when the conversation, read to its end, shows it was kept or isn't needed: the thing itself sent (a file or words about something else isn't it), the person saying they did it ("I called them", "all rotated"), the other side having it, thanking them for doing it or calling it off. "Nothing was attached" or "wrong file" opens it again, and writing there about being late keeps nothing. The thing sent to the same person in another conversation counts too. Otherwise 7 days after its day, or 14 days after it was made when it has none.
- `Know(PromiseDone { key, quote, done })` marks one done, or takes that back (the only thing kept). It's kept by the conversation and the words, so a message given a new id keeps its mark.
- **Never unasked in a hard conversation** (`tender`): one whose subject or messages speak of a death, an illness, a break-up, a dispute at law or at work, or a quarrel (`inbox_core::tender`). The person's page leaves it out; the search still finds the conversation.
- `is:promised` finds their conversations, beside `is:waiting` and `is:unanswered`.

`crates/inbox-core/tests/promise_corpus.rs` scores the rules on 240 made-up messages labelled by someone who hadn't seen them; half are held out, and only their score is printed.

No change to the profile's shape: the marks are rows of `adaptive_dismissal` with a kind of their own (`promise`), which older builds never read, since they look rows up only by their whole key.
