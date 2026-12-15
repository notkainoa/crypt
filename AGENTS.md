# Aplos Mail (Crypt Fork) — Agent Guide

This repo is **Aplos Mail**, forked from Crypt (`origin` is upstream `anomalyco/crypt`; `fork` is `notkainoa/crypt`, main fork branch `aplos`). Never push fork work to `origin`.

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
CARGO_TARGET_DIR="$HOME/.cache/crypt-dev-target" cargo test -p inbox-desktop
```

### Rules for Dev Runs
- **Profile guard (`apps/desktop/src/guard.rs`):** Dev builds refuse to open the user's real mail profile unless `INBOX_PROFILE`, `RUNE_DIRS_ROOT`, or `INBOX_REAL_PROFILE=1` is set. Default to the isolated demo profile (`./scripts/dev-relaunch.sh`). Only pass `REAL=1` if the user explicitly asks to run against their real profile.
- **Skip release packaging:** Do not run `scripts/bundle-mac.sh` for normal UI/dev iteration.
