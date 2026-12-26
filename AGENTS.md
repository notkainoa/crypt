# Aplos Mail — Agent Guide

**Aplos Mail** is the user's own mail app: a native Rust desktop client on the Rune UI toolkit, forked from Crypt. The user reads their real mail in it every day and improves it through small changes, usually one per thread.

- **Names:** the repo and folder are still called `crypt`, and the crates and binary `inbox-*` / `inbox`. User-facing text says "Aplos Mail", never "Crypt".
- **Remotes:** `fork` is ours (`notkainoa/crypt`, default branch `main`). `origin` is upstream (`anomalyco/crypt`): read-only, never push there. Upstream's `dev` was rewritten from scratch, so its fixes are ported by hand, not merged.
- **Not this project:** `~/Github/aplos-mail` is a separate, earlier TypeScript app, and `/Applications/Crypt.app` is upstream's app, kept as the user's fallback. Leave both alone.
- **Design:** this is our own product, not a Crypt lookalike. Treat upstream UI comments and layout rules as historical context when redesigning, and build on the design tokens (`theme::ink`, `theme::depth`, `theme::craft`) so the UI stays cohesive.
- **Later:** [`docs/vision.md`](docs/vision.md) holds ideas for the future. Don't build them unasked, but don't make them harder.

## Making a Change

1. **Start from current `main`.** `git fetch fork`, then check `git log HEAD..fork/main`; if the worktree is behind, bring it up to date before editing.
2. **Edit and look at it** in the demo mailbox, by still image or live window (next section).
3. **Test.** `cargo test -p inbox-desktop --lib` for desktop-only changes. For changes under `crates/`, the whole workspace: `cargo test --locked --workspace --no-fail-fast`. CI has never run on the fork, so these local runs are the only check.
4. **Commit** in clean, focused commits, and push to `fork` (`git push fork HEAD:main` to land it on `main`).
5. **Install** with `./scripts/install-app.sh` once the user wants it in their app. A change on `main` is not in the app they use until this runs.

When a UI direction is open-ended, use the `ui-variants` approach: render 2–3 genuinely different variants of the real app and show them side by side in chat with T3 Code's `html_preview` + `html_render`, not an external browser server.

## Dev Builds (demo mailbox)

Every `cargo` command uses the shared, already warm target directory. Without it, a worktree-local `target/` costs a multi-minute cold build and 6+ GB:

```sh
export CARGO_TARGET_DIR="$HOME/.cache/crypt-dev-target"
```

**Live window:** `./scripts/dev-relaunch.sh` builds, closes the previous dev window and opens the new build on the demo mailbox. It sets the target directory itself.

**Still image, no window** (about a second; best for checking UI in the background and for before/after shots):

```sh
cargo build -p inbox-desktop
"$CARGO_TARGET_DIR/debug/inbox" --snap "$TMPDIR/shot.png" --scene zen-thread --theme dark --size 1180x760   # --list-scenes names the rest
```

**The setup after adding an account,** to click through in a window with made-up mail: `./scripts/try-onboarding.sh` (its own throwaway folder, no key or account needed).

- **All worktrees share one `debug/inbox`.** Another agent's build replaces yours, and `dev-relaunch.sh` closes whichever dev window is open. Build right before you capture, and if the result doesn't show your change, rebuild before debugging it.
- **Real mail is off limits to dev builds.** `apps/desktop/src/guard.rs` refuses the real profile unless `INBOX_PROFILE`, `RUNE_DIRS_ROOT` or `INBOX_REAL_PROFILE=1` is set. Only pass `REAL=1` to `dev-relaunch.sh` if the user explicitly asks to run against their real profile.

## The Installed App (the user's real mail)

`/Applications/Aplos Mail.app` (`me.kainoa.aplos`) keeps its mailbox in `~/Library/Application Support/me.kainoa.aplos`, separate from the demo profile and from Crypt.app (`ly.anoma.inbox`).

```sh
./scripts/install-app.sh              # optimized build of this checkout, signed, replaces the installed app
./scripts/install-app.sh --rollback   # put the previously installed build back
"/Applications/Aplos Mail.app/Contents/MacOS/inbox" --version   # which commit is installed
```

- It installs whatever is checked out, so install from a clean commit that contains current `fork/main`; an older worktree would take newer fixes out of the user's app. `-dirty` in the version means uncommitted changes went in.
- If the app is open, it is quit (saving the open draft) and reopened. The first build takes about 3 minutes, later ones seconds.
- Signing uses the Developer ID certificate in this Mac's keychain, and only a build signed that way may open real mail. The script finds it; keep the team ID out of the repo.
- A failed build changes nothing. The log is `$TMPDIR/aplos-install-build.log`.
- `--rollback` restores the program, not the mailbox. **Schema changes** (`SCHEMA` and `MIN_READER` in `crates/inbox-store/src/lib.rs`) upgrade the mailbox on first open, and raising `MIN_READER` stops the earlier build from opening it. Tell the user before installing one, and try it on a copy first with `scripts/check-migration.sh`.
- `scripts/bundle-mac.sh`, `scripts/release-check.sh`, `.github/release` and `docs/packaging.md` are upstream's release process, not ours. Upstream's auto-updater stays off, because it would install Crypt.

## Decisions to Keep

- **AI is opt-in.** Auto-triage starts off, and while it is off nothing reaches an AI provider except what the user asks for (Re-triage, Catch up, Ask, a draft).
- **Expired sign-in codes and links auto-archive by default**, and Settings must keep the switch that turns it off.
- **Apple Intelligence is hidden for now** (`APPLE_OFFERED` in `inbox-api`), because its answers, and its drafts, were judged not good enough; the code stays. `APPLE_ANSWERS` and `APPLE_SORTS` are its other two switches, each off until judged.
- **Once offered, Apple Intelligence is a choice**, never preselected, though it is free and private. When it can't answer (off, still downloading, mail too long), the app says so and the rules sort: never another provider instead.
- **No Google client is built in.** Gmail is added with an app password, or with the person's own Google client.

## Known Gaps

- Help › Send Feedback and Report an Issue still go to Crypt's team (`crates/inbox-api/src/feedback.rs`).
- Only macOS is built and tested. The Windows, Linux and web targets were renamed along with the app but have not been run since.

## Desktop UI Map

- `apps/desktop/src/parts/thread.rs` — thread reader, message cards, quote folds, sticky bottom action bar & frosted compose dock
- `apps/desktop/src/parts/compose.rs` — inline Reply / Reply all / Forward composer, recipient rows, forward preview & quote editor
- `apps/desktop/src/shell/zen.rs` — main layout shell and tray chrome
- `apps/desktop/src/theme.rs` — color tokens (`theme::ink`), depth layers (`theme::depth`), and `craft` helpers
- `apps/desktop/src/app.rs` — app state, draft lifecycle, scroll/glide triggers

## Where Things Live

- `crates/inbox-engine` — sync, actions, AI (`src/ai/`, `src/worker/`); `crates/inbox-store` — SQLite mailbox and schema; `crates/source-imap`, `crates/source-gmail` — providers; `crates/inbox-api` — types shared by the app and engine; `crates/inbox-server` — the background service the app talks to.
- `inbox --serve` is a small keeper that starts the background service as a second process, and again after a crash (`crates/inbox-server/src/keeper.rs`). A tool that ends the process it started sets `INBOX_TEST_NO_KEEPER=1`; then it is the service itself.
- The installed app runs the engine in a separate background service (`inbox --serve`, restarted by `install-app.sh`); the demo runs it inside the window's own process. Anything about the service itself needs checking beyond the demo.

Read before working in the area (these are upstream's, so they say "Crypt" or "Inbox"):

- `docs/style.md` — before UI work: surfaces, controls, motion, wording, keys
- `docs/themes.md` — theme files and tokens
- `docs/engine.md` — sync, drafts, sending, undo, search (long: search its headings)
- `docs/html.md` — how sender HTML is rendered
- `docs/api.md` — the service's HTTP and WebSocket API
- `docs/rune-notes.md` — Rune itself

## Rune UI Gotchas

- **`backdrop_blur` inside isolated layers (`clip_rounded` / `scroll_edge_fade`):** Any offscreen layer cleared to transparent (`alpha = 0`) causes `backdrop_blur` to leak sharp text through as a bloom. Paint an opaque `.fill(i.page)` *inside* the isolated layer (e.g., on `conversation-*`, not outside on `viewport`) and avoid overlapping `scroll_edge_fade` with blurred sticky surfaces. `backdrop_blur(sigma)` takes points, not a percentage.
- **Timed UI transitions (`Instant::now()`):** When temporarily altering layout during a timed glide (such as disarming `sticky_bottom` while scrolling to bottom), schedule `tx.wake_at(...)` so `view()` re-runs once the timer elapses.
- **Tooltips with shortcuts:** `.help("Reply all").shortcut_hint("A")` renders the shortcut keycap automatically—do not repeat `(A)` inside `.help(...)`.
