# Aplos Mail (Crypt Fork) — Agent Guide

This repo is **Aplos Mail**, forked from Crypt (`origin` is upstream `anomalyco/crypt`; `fork` is `notkainoa/crypt`, default branch `main`). Never push fork work to `origin`. Branch from and merge into `fork/main`; upstream's `dev` was rewritten from scratch, so its fixes are ported by hand, not merged.

## Product Direction

We are turning this fork into our own **Aplos Mail** client, not trying to stay visually identical to upstream Crypt. Treat upstream UI comments and layout rules as historical context rather than untouchable constraints when redesigning features, while continuing to build on Rune's design tokens (`theme::ink`, `theme::depth`, `theme::craft`) so the UI stays cohesive.

## Fast Dev Builds & Live Relaunch

Do **not** run a plain `cargo build` or `cargo run` into a worktree-local `target/` directory—that triggers a multi-minute cold build and duplicates ~6+ GB per worktree.

Instead, reuse the shared persistent Cargo target directory at `~/.cache/crypt-dev-target` so incremental dev builds of `inbox-desktop` take a few seconds across all worktrees:

```sh
./scripts/dev-relaunch.sh
```

What `./scripts/dev-relaunch.sh` does:
- Exports `CARGO_TARGET_DIR="$HOME/.cache/crypt-dev-target"` (already warm with compiled dependencies).
- Builds `inbox-desktop` incrementally (`cargo build -p inbox-desktop`).
- Closes the previous dev window and launches the new binary with an isolated demo profile (`RUNE_DIRS_ROOT="$HOME/.cache/crypt-dev/profile" INBOX_DEMO=1`).

For manual `cargo` commands (tests, checks, etc.), keep using the shared cache:

```sh
CARGO_TARGET_DIR="$HOME/.cache/crypt-dev-target" cargo check -p inbox-desktop
CARGO_TARGET_DIR="$HOME/.cache/crypt-dev-target" cargo test -p inbox-desktop --lib
```

### Rules for Dev Runs
- **Profile guard (`apps/desktop/src/guard.rs`):** Dev builds refuse to open the user's real mail profile unless `INBOX_PROFILE`, `RUNE_DIRS_ROOT`, or `INBOX_REAL_PROFILE=1` is set. Default to the isolated demo profile (`./scripts/dev-relaunch.sh`). Only pass `REAL=1` if the user explicitly asks to run against their real profile.
- **Skip upstream's release packaging:** `scripts/bundle-mac.sh`, `scripts/release-check.sh` and `.github/release` build and sign upstream's Crypt.app, not this app.

## The Installed App (the user's real mail)

`/Applications/Aplos Mail.app` (`me.kainoa.aplos`) is what the user reads mail in every day. Its profile, `~/Library/Application Support/me.kainoa.aplos`, is separate from both the demo profile and upstream's Crypt.app (`ly.anoma.inbox`).

```sh
./scripts/install-app.sh              # optimized build, sign, replace the installed app, reopen it if it was open
./scripts/install-app.sh --rollback   # put the previously installed build back
```

- Try a change in the demo first (`./scripts/dev-relaunch.sh`), then run `install-app.sh` once it is tested and the user wants it in their app: it quits and reopens the app they may be using.
- `--rollback` restores the program, not the mailbox. If a change raises the profile schema, say so before installing, because the earlier build may refuse the upgraded mailbox.
- User-facing text says "Aplos Mail", never "Crypt" (the "Crypt" shortcut preset is the exception).

## Iteration & Git Workflow

- **UI exploration & visual proof:** When a UI direction is open-ended or comparing options, use the `ui-variants` approach—render 2–3 genuinely different variants and/or capture real before/after screenshots of the running app (via `./scripts/dev-relaunch.sh` / headless capture / `cua-driver`) and present them side-by-side directly in chat using T3 Code's `html_preview` + `html_render`. Do not spin up external browser calibration servers.
- **Verification & commits:** Run `CARGO_TARGET_DIR="$HOME/.cache/crypt-dev-target" cargo test -p inbox-desktop --lib` before committing. Split work into clean, focused commits rather than one giant commit, and push fork work to `fork` (e.g., `git push fork HEAD:main`).

## Desktop UI Map

- `apps/desktop/src/parts/thread.rs` — thread reader, message cards, quote folds, sticky bottom action bar & frosted compose dock
- `apps/desktop/src/parts/compose.rs` — inline Reply / Reply all / Forward composer, recipient rows, forward preview & quote editor
- `apps/desktop/src/shell/zen.rs` — main layout shell and tray chrome
- `apps/desktop/src/theme.rs` — color tokens (`theme::ink`), depth layers (`theme::depth`), and `craft` helpers
- `apps/desktop/src/app.rs` — app state, draft lifecycle, scroll/glide triggers

## Rune UI Gotchas

- **`backdrop_blur` inside isolated layers (`clip_rounded` / `scroll_edge_fade`):** Any offscreen layer cleared to transparent (`alpha = 0`) causes `backdrop_blur` to leak sharp text through as a bloom. Paint an opaque `.fill(i.page)` *inside* the isolated layer (e.g., on `conversation-*`, not outside on `viewport`) and avoid overlapping `scroll_edge_fade` with blurred sticky surfaces. `backdrop_blur(sigma)` takes points, not a percentage.
- **Timed UI transitions (`Instant::now()`):** When temporarily altering layout during a timed glide (such as disarming `sticky_bottom` while scrolling to bottom), schedule `tx.wake_at(...)` so `view()` re-runs once the timer elapses.
- **Tooltips with shortcuts:** `.help("Reply all").shortcut_hint("A")` renders the shortcut keycap automatically—do not repeat `(A)` inside `.help(...)`.
