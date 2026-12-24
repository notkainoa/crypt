# Packaging Crypt

> **Aplos Mail is not packaged this way.** `scripts/install-app.sh` builds, signs and installs it on this Mac (see `AGENTS.md`). The rest of this page is upstream Crypt's release process, kept for reference.

## Crypt desktop releases

The repository, the downloads and the application are **Crypt** (`Crypt.app`, bundle ID
`ly.anoma.inbox`, executables `inbox` and `inboxctl`). The local personal-signing
instructions below are separate from distribution.

Only `anomalyco/crypt`’s **dev** branch releases the app. Each push publishes the
dev channel. Dispatch **Release** from dev with `channel=check` (the default),
`dev` or `stable`. Check signs and verifies the dev build without uploading to the
release service or changing a feed. Stable is the production cut. Every job uses
the run’s commit; no ref input selects another one. All three modes use the same
workflow run number as their build number (including CFBundleVersion); dev and
check use `0.0.0-dev-<run number>`. Dispatch a fresh run rather than rerunning a job.

### Headless Linux server

On Linux with systemd, replace the hostname with your HTTPS proxy’s name:

```sh
curl -fsSL https://anoma.ly/crypt/install | sh -s -- --server --host mail.example.com
```

Open the printed one-use link within five minutes and press **Connect**. Continue to mail, or set a password for **inbox**. Bookmark the password setup page to return to it from the same browser. The installer never prints the password. It installs only `inboxctl` (also the service process), the browser assets and a restarting user unit. It asks logind to enable lingering without a prompt; if system policy refuses, the one-line error gives the administrator command. Crypt never needs to run as root.

Without `--host`, Enter accepts this machine’s tailnet DNS name, or loopback if none is detected. A named host needs an existing HTTPS reverse proxy (including a Tailscale Serve proxy for a tailnet name), forwarding WebSockets and preserving Host and overwriting X-Forwarded-Proto. The backend stays on loopback; its actual port is in `inboxctl service status`. For loopback, use an SSH local forward on that port. The installer does not issue certificates, publish DNS, open public ports or replace existing proxy routes.

In a terminal questions use `/dev/tty`; on a headless machine without a keyring, Enter accepts owner-only files. With `--yes`, accept the same defaults without a terminal. Without a terminal or `--yes`, choose `--file-credentials` or `--keyring-only` when there is no keyring. Rerun to upgrade: previous answers, allowed hosts, mail, password and browser sessions are kept. If no browser has connected, the installer prints a fresh link. Run with `--uninstall` to remove the service and executable but keep mail and settings. Lingering belongs to the user and is left alone.

**Credential storage:** only the server installer offers files. A locked keyring or a denied write does not select files. Crypt stores each account
credential under a generated handle in `profile/credential-files` (0700), in an atomic 0600
file. These are plaintext: processes running as this user, root and anyone reading an unencrypted
backup can read them. Use a dedicated Unix account and encrypted storage/backups, or use an
unlocked Secret Service. Systemd credentials are provisioned before a service starts; they do
not provide writable per-account slots for a browser add or token rotation. A session kernel
keyring does not retain the credentials across a reboot. Protect or exclude this directory in backups; do not share the profile.
If a Secret Service becomes available later, it takes precedence: sign the account in again to
put its credential there; removal clears the local item. Files and tokens are never mesh data.

The local MCP client can run `~/.local/bin/inboxctl mcp` on this Linux server (or use
`--profile PATH mcp` for a chosen profile); use stdio over SSH from another computer.
There is no public MCP endpoint. See [client authentication and sign-in](api.md#account-credentials-from-a-client).

### Cutting a production release

1. Raise `[package].version` in `apps/desktop/Cargo.toml` to a new X.Y.Z (update
   the lockfile too), write `changelog/X.Y.Z.md`, and merge the reviewed commit to dev.
2. Test that commit’s **signed dev build**. On Apple silicon, install
   [the dev DMG](https://anoma.ly/release/crypt/desktop/dev/macos-arm64-dmg)
   (Intel: [dev DMG](https://anoma.ly/release/crypt/desktop/dev/macos-x64-dmg)).
   The binary is built for dev; there is no Settings channel switch. Use the
   [keychain transition](#move-existing-sign-ins-to-anomaly) before replacing a personal-team build.
3. On a clean dev checkout at the tested SHA, run `scripts/release-cut check`
   (Python 3.11+ and a current GitHub CLI). Follow the run link, check that SHA,
   and check the platform summary. Check exercises the tag permission by creating
   and deleting `v0.0.0-test-<run number>`; it creates no GitHub release.
4. With the same tested commit still at the tip of dev, run `scripts/release-cut stable`.
   The command dispatches only. After CI, all platform checks and the atomic stable
   publish succeed, the final job tags that run’s commit `vX.Y.Z` and creates the
   GitHub release with the changelog summary first, followed by its Markdown without
   frontmatter or Icon/Media/Links directives. Signed downloads are
   served by the release service. If dev moved, test the new candidate first.

**Homepage links** (302 redirects, available after the first stable publish):

| Platform | Latest stable |
| --- | --- |
| macOS, Apple silicon | https://anoma.ly/release/crypt/desktop/stable/macos-arm64-dmg |
| macOS, Intel | https://anoma.ly/release/crypt/desktop/stable/macos-x64-dmg |
| Windows x64 | https://anoma.ly/release/crypt/desktop/stable/windows-x64-setup |
| Linux x64 | https://anoma.ly/release/crypt/desktop/stable/linux-x64-appimage |
| Linux arm64 | https://anoma.ly/release/crypt/desktop/stable/linux-arm64-appimage |

On Linux the corresponding `linux-{x64,arm64}-deb` targets install with the system
package manager. For a user-owned, self-updating installation, download
https://anoma.ly/release/crypt/desktop/stable/linux-install and run it with Bash.
It needs curl, jq, xxd, flock, OpenSSL with Ed25519 support and squashfs-tools. It writes
`~/.local/bin/inbox` and an install receipt. Windows also has a portable ZIP at
`windows-x64`. Append `/info` to a download link for its size, version and SHA-256.

**Update contract.** As in current Hex and Rune Desktop (unlike Spaceman), every
platform reads `https://anoma.ly/release/crypt/desktop/{dev,stable}.json`, not a
Sparkle appcast. Both channels use the **production** release service. Its JSON
controls rollout over HTTPS. Its immutable `update-json` and `update-sig` targets
authenticate the app, artifact, channel, version, build and platform digests with
Crypt's Ed25519 key; the client checks the selected download's length and SHA-256
as it writes. Only a signed build number strictly greater than the number compiled into
the running binary can be offered or staged, regardless of channel or version label.
To ship a revert, rebuild the reverted source with a new number. The service's outer
rollout manifest is not itself Ed25519-signed.

An officially stamped GUI starts checking after its profile guard, then hourly; debug,
lab, unstamped, headless and service processes do not check. Settings offers a manual
check. A directly installed update waits for a normal quit or restart, with the draft
save and service shutdown first. On Mac, the bundle must be replaceable; the new app
is checked against Anomaly's Developer ID and Gatekeeper before an atomic bundle swap.
On Windows the default per-user installation uses the signed, timestamped setup. The installed Windows GUI and the downloaded setup must both pass Authenticode verification. On
Linux the installer-owned AppImage is replaced atomically. A managed, portable or
read-only install opens its verified release's download on a manual check when an
update exists, instead of overwriting the package manager's files.

**Workflow boundaries.** Build jobs run repository code without secrets or an OIDC
token. The macOS signing job accepts only the expected Crypt tar entries, preserves the
transitional GUI/CLI designated requirement, checks the actual Anomaly signer (`5NZ4Q7NXJ4`), and signs the
network helper with its separate identity. It notarizes and staples the app before
creating the update ZIP, then signs, notarizes and staples the DMG. A separate job
runs the existing release guard checks on the stapled app. Windows signs the two
binaries via Azure Artifact Signing, packages them on a fresh unprivileged runner
using `bundle-win.ps1 -SkipBuild`, then signs the installer. A fresh runner installs it under a temporary directory and
registry key, compares the installed files with the signed ZIP, then uninstalls it.
Downstream jobs request the immutable artifact IDs reported by their producers. There is no unsigned
release fallback. Linux uses `bundle-linux.sh`. One publishing job waits for CI and
every included platform, signs and verifies the digest map, uploads the targets, reads
each immutable file back and checks its hash, then changes the feed in one operation.
On check the same job stops after local signature verification. Missing signing values
omit the affected platforms from dev/check and are listed in the run summary; a
configured signer or verification that fails blocks the run. Stable requires all
platforms. Every platform needs Crypt’s feed signature: without the shared feed key
or its role there are no eligible downloads. The final tag job alone has
`contents: write`, no environment and no OIDC. Its built-in token does not trigger
tag-push workflows; do not substitute a PAT.

**One-time setup** (no Apple or Azure credential goes into this app repository):

1. Release-service owner: deploy the `crypt` registration on `anomalyco/release`
   to the production service. Scope the registry publisher (desktop channels dev/stable)
   and the secrets role entry in `anomalyco/secrets` to `refs/heads/dev` and
   `release.yml` in the `release` environment. Its deployment policy admits **dev
   only**. Protect dev, require code-owner review for `.github/`, deploy the scoped
   `crypt-release` IAM role, and allow the final job’s built-in token to create
   release tags and delete its test tag. Publishing uses GitHub OIDC; it needs no
   service API key.
2. Apple owner: authorize the shared AWS secrets `shared/APPLE_SIGNING_CERTIFICATE`
   and `shared/APPLE_NOTARY_KEY` (the same names as Hex). Set GitHub release-environment
   variables `APPLE_NOTARY_KEY_ID`, `APPLE_NOTARY_ISSUER_ID`, and `CRYPT_RELEASE_ROLE_ARN`.
   The personal Developer ID and its local notary profile are not distribution credentials.
   For the two existing Macs, follow [Move existing sign-ins to Anomaly](#move-existing-sign-ins-to-anomaly) before starting the new app.
3. Update-key owner: provision Crypt's Ed25519 private PEM in AWS Secrets Manager
   at `crypt/release/RELEASE_SIGNING_KEY`. Set the repository Actions variable
   `CRYPT_UPDATE_PUBLIC_KEY` to the corresponding 32 raw public bytes as 64 lowercase
   hex digits. Build jobs must be able to read this **public** variable. Preserve the
   keypair across releases; do not substitute another app's signing key.
4. Windows owner: authorize the `crypt` release environment in Azure's GitHub OIDC
   federation for the Anomaly certificate profile. Set release variables
   `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_SUBSCRIPTION_ID`,
   `AZURE_TRUSTED_SIGNING_ENDPOINT`, `AZURE_TRUSTED_SIGNING_ACCOUNT_NAME`, and
   `AZURE_TRUSTED_SIGNING_CERTIFICATE_PROFILE` as in Hex. Windows signs before any
   Windows target is published.

The separate `anomalyco/release-signing` service is a **manual** signer for already
successful runs; it does not publish a feed. This workflow uses Hex's protected
signing-role pattern, so it requires no entry in that manual signer's policy.


## Unsigned installs (until signing exists)

Until the signed channel above is provisioned, `.github/workflows/packages.yml` builds unsigned
packages on each system's own runner (on a `v*` tag, or by hand), installs each from the artifact
there, uninstalls it, and attaches everything with one `SHA256SUMS` to a **draft** GitHub release.
Publishing that draft is what makes these one-liners work; each also takes
`CRYPT_FROM=<folder or https base>` to install from a local build.

| System | Install | Uninstall |
| --- | --- | --- |
| macOS | `curl -fsSL https://github.com/anomalyco/crypt/releases/latest/download/install-mac.sh \| sh` | the same with `\| sh -s -- --uninstall` |
| Windows | `irm https://github.com/anomalyco/crypt/releases/latest/download/install-windows.ps1 \| iex` | `$env:CRYPT_UNINSTALL=1` first, or Settings › Apps › Crypt |
| Linux | `curl -fsSL https://github.com/anomalyco/crypt/releases/latest/download/install-linux.sh \| sh` | the same with `\| sh -s -- --uninstall` |

Each checks the download's SHA-256 against `SHA256SUMS` (which detects a damaged download, not
a forged release: the list comes from the same place), installs for the current user without an
administrator, registers the background service (`inbox --serve`) to start at login, starts it,
and on uninstall stops it and removes everything except the mail. Running one again upgrades it.

| | Started at login by | Files | The mail (never removed) |
| --- | --- | --- | --- |
| macOS | `~/Library/LaunchAgents/ly.anoma.inbox.service.plist` (RunAtLoad, no KeepAlive) | `/Applications/Crypt.app`, or `~/Applications` | `~/Library/Application Support/ly.anoma.inbox/profile` |
| Windows | HKCU `…\CurrentVersion\Run` value `Inbox service` | `%LOCALAPPDATA%\Programs\Inbox`, a Start menu shortcut | `%APPDATA%\ly.anoma.inbox\profile` |
| Linux | systemd user unit `ly.anoma.inbox.service`, else `~/.config/autostart/ly.anoma.inbox.service.desktop` | `~/.local/share/crypt/app`, `~/.local/bin/inbox` and `inboxctl`, a menu entry | `~/.local/share/ly.anoma.inbox/profile` |

What each system asks a person, by path:
- **macOS:** the curl install, nothing (curl sets no quarantine). A DMG or zip from a browser:
  "“Crypt” Not Opened", then System Settings › Privacy & Security › Open Anyway. An unsigned
  Crypt.app doesn't open a mail profile ("This copy of Crypt isn't signed yet, so it can't open
  your mail."), and its installer doesn't register the service.
- **Windows:** the one-liner, nothing (Invoke-WebRequest leaves no Mark of the Web). setup.exe
  from a browser: the browser's "isn't commonly downloaded", then SmartScreen's "Windows
  protected your PC" › More info › Run anyway. No UAC, no firewall prompt while the service
  listens on loopback only.
- **Linux:** nothing to answer. The app needs Vulkan (the installer names the packages when
  `libvulkan.so.1` is missing) and normally uses a Secret Service such as gnome-keyring for passwords. For a machine without a desktop, see [Headless Linux server](#headless-linux-server). The
  `.deb` and `.rpm` install system-wide without the service; the AppImage needs squashfs-tools.

None of these builds updates itself: the updater requires the signed release. Running the
one-liner again is the upgrade. The signed channel's Linux installer (`linux-install` above)
and this one both own `~/.local/bin/inbox`; each refuses to replace the other's.

## Studio build, local signing

From the checkout whose commit you want to ship:

```sh
./scripts/bundle-mac.sh --studio --preflight          # compile on the Studio, fetch and check here
./scripts/bundle-mac.sh --from-studio --notarize     # sign here, notarize, staple and assess
```

The second command produces **`target/Crypt.app`**. For a signed local-only build, use `./scripts/bundle-mac.sh --from-studio` instead. No Cargo build runs in either `--from-studio` mode. To compile and sign entirely on an authorized build Mac, the original `./scripts/bundle-mac.sh` command still works (add `--notarize` for distribution).

`--studio` uses `~/.config/inbox-dev/bin/studio-cargo` to sync this worktree and obtain Cargo metadata. On a clean build it checks the synced file tree against Git before compiling, so stale or skipped Ferry files cannot be stamped as that commit. It then runs one `nice -n 19 cargo build --locked -j 1` over Ferry in the same Studio checkout with `MACOSX_DEPLOYMENT_TARGET=13.0`. All three binaries come back into a temporary local stage; only verified inputs are kept under `target/studio/release` or `target/studio/debug`. A saved revision and SHA-256 checksums prevent accidentally signing a stale build or mixing binaries. Build release and debug **sequentially**. The local signer needs macOS command-line tools and Python 3.

The bundle version comes from the desktop Cargo package. The signed plist also records the full source commit: `plutil -extract InboxGitCommit raw target/Crypt.app/Contents/Info.plist`. By default any tracked, staged or nonignored untracked changes stop the build. For deliberate development builds only, pass `--allow-dirty` at both build and signing time: the stamp then reads `<HEAD>-dirty`, explicitly not a reproducible clean commit. If HEAD changes between build and signing (including a merge), run the Studio build again.

**Architecture:** native only, arm64 on this Studio. Minimum **macOS 13.0** matches the pinned Rune checkout’s `scripts/mac_app_install.py`. Packaging checks the architecture, Mach-O minimum and system-only linked libraries of each executable. No third-party dylibs are embedded; the icon is embedded once there is one (below).

## Before installing a build: the profile check

Each round the engine may add tables or columns, and opening a profile migrates it in place. Before installing a new build over one that has mail, with the app quit:

```sh
scripts/check-migration.sh --install-plan "$HOME/Library/Application Support/ly.anoma.inbox/profile" /path/to/new/Crypt.app
scripts/check-migration.sh "$HOME/Library/Application Support/ly.anoma.inbox/profile" /path/to/new/Crypt.app
```

- **`--install-plan`** changes nothing. It prints the exact commands for that profile: quit Crypt and check nothing holds it, back the profile up whole beside it with `ditto` (then `integrity_check`), run the check, and how to go back. Going back means quitting, setting the opened profile aside (kept, never deleted), and putting the backup in its place.
- **The check** never touches the profile it's given:
  - It refuses while anything has the profile open (exit 2).
  - It copies the files into a private 0700 folder, makes a clean copy with `VACUUM INTO`, and opens only that with the build's `inboxctl directory`. That runs the migrations with sync off: no network, no keychain.
  - It prints the schema version and its oldest reader (`schema_compat.min_reader`) and `integrity_check`, before and after, then every table's rows before and after.
  - It checks the profile's files are byte-identical at the end (exit 3 if not).
- **Each table's kind comes from the build being checked.** After it opens the copy, the same build's `inboxctl schema` (read-only; docs/engine.md, "Tables by kind") names every table:
  - **derived:** shown with its change, never fails;
  - **mail, state, precious:** any loss fails, and the kind is printed;
  - **unknown to the build itself:** fails ("the engine must classify it").
  - A build too old for the command falls back to the script's own two lists, and a table in neither fails with "unknown table: classify it".
  - Tables a build doesn't list (a search index's shadow tables) take the script's lists, marked `*`.
- **It also fails** (exit 1) when:
  - the schema goes backwards;
  - the integrity check fails;
  - the build refuses the copy (a profile from a newer version says so in the build's own words);
  - tables appear or vanish while the version stays the same ("UNMARKED the shape changed (+t -u) but the schema stayed N");
  - the opened profile has tables beyond its version's recorded shape (recorded in the script for each version a round changed: `SHAPE_4`, round 4's 87 tables; `SHAPE_6`, 91; `SHAPE_7`, 94; `SHAPE_8`, 96, schema 7's plus the precious `draft_remote` and `google_clients`; `SHAPE_9`, 98; `SHAPE_10`, 99; `SHAPE_13`, 104, adding `default_from`, `entry_problem`, `identity_check`, `identity_seen`, `provider_count`; each the same list the build's own `inboxctl schema` declares): a build added tables without a new version, which a profile that starts at an older version would never show the first way.
- **When the version rises**, it says "after this build opens the profile, builds before schema N will refuse it: keep the backup to go back". That's the case `--install-plan` is for.

## The icon

Put the icon at **`apps/desktop/assets/Inbox.icns`**, or a 1024×1024-pixel square PNG at **`apps/desktop/assets/Inbox.png`** (the script makes the `.icns` from it with `sips` and `iconutil`, 16 to 1024 pixels). A release bundle then carries `Contents/Resources/Inbox.icns` and `CFBundleIconFile`; the script prints `Icon: <path>`. With neither file the bundle is as before, with the system's generic icon. A PNG of another size stops the build.

The same drawing ships in two more shapes, all three written from one source (`Inbox.svg` is the Mac one). **`apps/desktop/assets/Inbox-512.png`** and **`Inbox-192.png`** are the rounded square filling the canvas with clear corners: Windows and Linux show an icon as it is, so `scripts/bundle-win.ps1` wraps the 512 as `Inbox.ico` and `scripts/bundle-linux.sh` installs both. **`apps/web/site/icons/icon-180.png`**, **`icon-192.png`** and **`icon-512.png`** are the full square with no rounding, because a phone's home screen rounds a web page's icon itself.

## Mac behaviour

What the app does as a Mac app (`apps/desktop/src/native/`, and `crates/inbox-mac` for the few AppKit calls Rune doesn't make):

- **One copy per profile.** A second launch (`open -n`, the binary started again, a second copy of the bundle) asks the running copy to bring its window forward, activates it and exits before opening a window. Double-clicks, Spotlight and the Dock already reach the running app through Launch Services.
- **Closing the window keeps the app running**, as Mail does: the engine keeps syncing, the window-only menu items disable, and the Dock icon, launching the app again, File › New Message or Settings… bring the window back. ⌘W (File › Close Window) and the red button close it; ⌘Q quits.
- **Quitting** (⌘Q, Crypt › Quit Crypt, the Dock's Quit, logout, restart, shutdown) never loses writing: the message being written is saved first and the engine's answer waited for (up to 1 s, a few milliseconds in practice), then the window leaves the screen and the engine gets up to 1.5 s to finish, checkpoint the database (no `inbox.sqlite-wal` left) and let the profile go. ⌘Q is the app's own Quit item, which takes the key through the window like any other key, so what was typed just before it is in its field when the draft is saved; AppKit's Quit, used by the Dock, logout and shutdown, runs the same save. ⌘W saves the open draft too, before the window hides.
- **The menu bar**: Crypt (About Crypt with the bundle's version and the build's commit, Settings… ⌘,, Quit Crypt ⌘Q), File (New Message ⌘N, Close Window ⌘W), Edit (Undo ⌘Z and Redo ⇧⌘Z named for the mail action they take back or do again, "Undo Archive", "Redo Archive", and the field's own in a text field; Cut, Copy, Paste, Select All; Find… ⌘F opens the search place), View (Hide or Show Sidebar ⌘\\, Bundles, Enter Full Screen ⌃⌘F, Make Text Bigger ⌘=, Make Text Smaller ⌘−, Actual Size ⌘0, appearance), Mailbox (the sidebar's places, Switch Mailbox… G, Check for New Mail ⇧⌘N, Next and Previous Conversation J and K), Message (Reply R, Reply All A, Forward F, Send ⌘↩, Discard Draft; Next and Previous Message N and P, Show or Hide Message O, Show or Hide Quoted Text Q, Message Details I, Copy Sender's Address ⇧C; Archive E, Delete ⌫, Label… L, Move to… V; Star S, Mark as Unread ⇧U; Show Plain Text, Open in Browser), Window (Minimize, Zoom, the system's tiling items, the window by its title, Bring All to Front). Items are enabled exactly when their command applies, and show the key that runs them. A key without ⌘ belongs to its item only while the item can act and no text field has the keys, so a letter or a Backspace typed in a field, even an empty one, never reaches the menu.
- **The window** opens the first time at 92% of the display's visible area, up to a 1680×1050 page (the sidebar, the list and the conversation at their designed widths; at least 1000×700, never more than the display), centred: nearly all of a laptop's screen, a page on a large display; afterwards where it was left, unless that display is gone. AppKit keeps the frame in the app's defaults (`NSWindow Frame Inbox`). The smallest window is 900×600. Its title (Mission Control, the Window menu) is the list's own name, word for word as the band above the list shows it.

- **The Dock icon** shows the inboxes' unread count (Settings › This Mac › Dock badge: Unread count or Off), following mail as it arrives and is read, and nothing at zero.
- **Notifications** for new inbox mail (Settings › This Mac › New mail: All mail, People, Off; People is the default): the sender as the title and the subject below, one per conversation (a newer message replaces the older), with Archive and Mark as Read where the account allows them. A click opens the conversation. Mail that arrives already read, or that the bundles call Promotions, Notifications, Updates, Newsletters or Social, never notifies; People notifies only what the bundles call People. Nothing posts while Crypt is in front, and a notification leaves Notification Center once its conversation is read. Only accounts of the person's own notify, and macOS asks to allow notifications when new mail could first notify: once the first of them has finished its first check for new mail (the frame's `Mail::ready_to_notify`), never at launch, never on demo mail and never while the first account is still being added. If the person says no, Settings says so in one line with a button to System Settings. A first sync or a backfill never sets off a burst: only what the engine's arrivals feed reports (mail that arrived after its account was first caught up) counts, at most three notifications post at once, and more become one summary ("12 more new conversations") that opens the inbox.
- **mailto: links** open a new message with the link's To, Cc, Bcc, Subject and Body. The bundle declares the `mailto` scheme, so Crypt appears in the list of mail apps; it never makes itself the default. To choose it, a person opens Mail › Settings › General › Default email reader and picks Crypt.
- **The window comes back as it was left**, after a quit or a crash: the list's `mail::Place` (the mailbox, the open conversation or the row under the cursor, which pane had the keys, the list's scroll, and a draft being written, with its caret). It is in `prefs.json` under `session`, written at most every 2 s while it changes. A crash can't reach the engine, so the panic hook writes the open draft as last typed beside the profile (`unsaved-draft.json`), and the next launch puts those words back into the draft when it opens. The sidebar, the list's width and bundles are kept with the frame settings.
- **With the window closed** the engine keeps checking mail at its usual interval and the app draws nothing. On the Mac Studio (debug build, one account, window closed for ten minutes): 0.09 s of CPU in all, 0.0% in every 30 s sample, footprint 80 to 81 MB, no measurable power.
- **After sleep**, waking (`NSWorkspaceDidWakeNotification`) makes every account look for new mail at once and the clock catch up on the next poll, so "Today", times and the mail check are right within a second rather than after the timers Rune paused during sleep.
- **Open at login** (Settings › This Mac, off by default) registers the app with `SMAppService.mainApp` (macOS 13 and later), the supported way for a signed app outside the App Store; the system lists it in System Settings › General › Login Items. If the system asks the person to approve it there, Settings says so with a button to that page.
- **When something fails**, a report goes to `~/Library/Logs/Inbox/inbox-<date>-<pid>.log` (what failed, where, the version and commit, a backtrace; never mail content), and on the main thread an alert says "Crypt ran into a problem and has to close. Your mail is safe." with the report's place. The system's own crash report is `~/Library/Logs/DiagnosticReports/inbox-<date>.ips`. Either can be sent as it is.

## Standard Mac behaviour: what's in, what isn't yet, and why

- **Accent: deliberately the app's own, not the system's.** Rune already reads the system accent (`NSColor.controlAccentColor`, `crates/rune/src/platform/accent.rs`), so following it would be a few lines. It isn't done on purpose. docs/style.md keeps one sparing accent for three things only (the unread dot, keyboard focus, selected text), and each of the nine accents is tuned separately for light and dark to meet the contrast targets on all four page tones (4.5:1 as text, 3:1 as the dot). The system's accents aren't tuned that way, and Graphite has no hue at all, which would leave the unread dot as a grey among greys. The person picks one of the nine in Settings › Appearance. If following the system is wanted later, the honest form is a tenth choice, "System", that maps the system accent to the nearest tuned one, never the raw colour.
- **Text size: the app's own, because macOS offers no way to follow it.** macOS 14's Accessibility › Display › Text size changes Apple's own apps, but no public API exposes it to other apps (`NSFont.preferredFont(forTextStyle:)` doesn't change with it). Crypt has its own text size (Settings › Appearance: 90 to 125%, Rune's UI zoom, so type, rows and controls scale together) and View › Make Text Bigger ⌘= / Make Text Smaller ⌘− / Actual Size ⌘0. When Apple documents the setting, it would set the default.
- **Services on selected text (not yet; needs Rune).** For Services (Look Up, Translate, a note, a search) on text selected in the reader, AppKit asks the first responder, which is winit's view. That view must answer `validRequestorForSendType:returnType:` for plain text when there is a selection, and `writeSelectionToPasteboard:types:` with that text. Rune knows the selection (it handles ⌘C on selected text) but adds only the standard Edit actions to the view (`crates/rune/src/native_menu/standard_macos.rs`, `hook_view_class`). The ask for Rune: those two methods on the view, fed by its own text selection. The app needs no change: the Services menu is already in the Crypt menu.
- **Share (not yet; Rune has no share picker).** Rune has no `NSSharingServicePicker`. A File › Share… item could still be built in `inbox-mac` (about 50 lines): the picker shown from the key window's content view, given a file URL (a message as `.eml`, or an attachment the engine has saved to a temporary folder) or its text. It needs the `.eml` export below for messages and the engine's `SaveAttachment` for attachments. Not built this round.
- **Drag a conversation out as `.eml` (not yet; needs the engine and the list).** Rune's `drag_out` hands other apps files that already exist when the drag starts (`DragItem::file(path)`; README "Dragging out to other apps"). It has no file promises (`NSFilePromiseProvider`), which would let the file be written only when dropped. Two asks:
  - **Engine:** `Command::ExportMessages { key: Key, dir: PathBuf } -> Answer::Files(Vec<PathBuf>)`. It writes each message of the conversation as an RFC 5322 `.eml` (Gmail `format=raw`, IMAP `BODY.PEEK[]`, so nothing is marked read), named for its subject and date, into `dir`, fetching whatever isn't stored yet. It refuses with `attachmentTooLarge`-style reasons for oversized ones. A single message by `message: Option<String>` would serve Share.
  - **List (frame agent):** with that call, the list row's `drag_out` offers the files the app exported ahead, when the row got the cursor, into a private temporary folder. Finder takes `.eml` files; Notes takes them as attachments. With Rune file promises the export would wait for the drop instead.
- Handoff and Spotlight are out of scope.

## Checklist for a person at the Mac

**Written for:** Inbox 0.1.0 from main with the Mac agent's round 14 (signed; build 941 has the same rows except A6's "has this profile open" line, which it words "This profile is open in another writer."), on Ryan's real profile: schema 7, last opened by a development build, with one Google account signed in through the old configuration file. About must show that build or a higher one.

**Part A is Ryan's first real launch, in the order he'll do it (about twenty minutes).** It's the first time the keychain part runs for real: the profile goes from 7 to 8, the configuration-file client is adopted into the keychain as a named client, a real token is refreshed, a second account is added with a pasted client, and mail goes both ways. Tick pass or fail; on a fail, do what the last column says and write one line about what was seen.

| # | Do | You should see | If not | Pass / fail |
| --- | --- | --- | --- | --- |
| A0a | Before opening the new Crypt, in Terminal: `"/Applications/Crypt.app/Contents/Helpers/inboxctl" --profile "$HOME/Library/Application Support/ly.anoma.inbox/profile" keychain-orphans` (the listing only). | Exactly one line `item account=5abb2ec7… state=in-use` (his account's sign-in), eight `state=orphan` (four of them from 25 November, the afternoon of the older `~/Library/Application Support/Inbox/profiles/workspace-readonly` sign-in), and last `keychain-orphans items=9 in_use=1 orphans=8 removed=0 left=0`. No keychain question; the keychain doesn't change. | `in_use=0`, or more or fewer than nine items: stop and send the listing. "quit Crypt first" or "only the released, signed inboxctl": quit, and use exactly the path above. | ☐ pass ☐ fail |
| A0b | **Don't run `keychain-orphans --remove` yet.** It treats every item this profile doesn't name as an orphan, and removes, without asking, any item a signed Crypt build wrote. On the Studio it removed a second profile's live sign-in and client (Mac round 15). Ryan has that second profile (the 25 November one), so wait until the engine tags each item with its profile and `--remove` takes only this profile's own. | Nothing to do now: tick pass once you've read it. | If `--remove` was run anyway: the second profile's account will ask to sign in again; nothing of the real profile is touched (its items are in use). | ☐ pass ☐ fail |
| A1 | Install the build and open Crypt from the Dock or Finder. | No keychain question. His mail in the list. The sidebar's foot says it's syncing, then nothing (up to date) within a minute or two. | A keychain question: note its exact words, choose **Always Allow** with the Mac's password, and write it down here (it means an item's access list doesn't name the signed app). An empty Inbox, or "Signing in didn't finish": stop and send the line. | ☐ pass ☐ fail |
| A2 | Crypt › About Crypt. | "Version 0.1.0 (<build>)" with the build installed, then "·" and the commit. | An older build: quit and reinstall. | ☐ pass ☐ fail |
| A3 | Settings (⌘,): his account, then **Google clients**. | His account by its address. One client, "Google project <number>", used by his account: the old configuration file, adopted into the keychain. | No client, or the account says it needs a client: stop; the adoption didn't happen (send the log, `INBOX_METRICS=1` from Terminal). | ☐ pass ☐ fail |
| A4 | (Google's sign-in for a new account is off unless Crypt runs with `CRYPT_GOOGLE_SIGN_IN=1`: `launchctl setenv CRYPT_GOOGLE_SIGN_IN 1`, then reopen Crypt; without it A4 and A5 add the second address with an app password.) **Add account**, his Gmail address, **Other ways to connect › Use your own Google client**: drop or paste his Desktop app client, then Continue, and Esc without signing in. | The client in the list under its name, no keychain question. | A sentence under a field: it says which (malformed ID, wrong secret, the Gmail API off). Fix it in Google Cloud and paste again. | ☐ pass ☐ fail |
| A5 | **Add account** › Google, choose the pasted client, sign in in the browser with the second address. | "Continue in your browser", then back in Crypt the second account in the sidebar and its mail downloading. | "Access blocked" in the browser: the client's consent screen is in testing; add the address as a test user, then try again. | ☐ pass ☐ fail |
| A6 | Quit Crypt (⌘Q). In Terminal: `CTL=/Applications/Crypt.app/Contents/Helpers/inboxctl; P="$HOME/Library/Application Support/ly.anoma.inbox/profile"`, then `"$CTL" --profile "$P" directory | grep kind=google` (each line starts with the account's name: use those for A and B), then `"$CTL" --profile "$P" mail send-check A B` and `"$CTL" --profile "$P" mail send-check B A`. (One account alone: `mail send-check A A`, to its own address.) | Each prints `action_id=N state=checking`, `state=confirmed`, then `action_id=N state=checked sent_match=true inbox_match=true conversation_match=true`, exit 0; `directory` then shows `can_send=true` for both. | "Crypt (or another inboxctl) has this profile open. Quit Crypt (⌘Q), then run this again.": quit and run it again. `fail …`, a `false`, or `can_send=false`: stop and send the output (engine-notes-r9.md, "Ryan's two accounts"). | ☐ pass ☐ fail |
| A7 | Open Crypt. ⌘N from A to B, a subject and a line, ⌘↩. | "Sending" with Undo for ten seconds, then it's in A's Sent and in B's Inbox within a minute. | Still "Waiting to send" after two minutes: note the line's reason. | ☐ pass ☐ fail |
| A8 | The same from B to A (From: B). | In B's Sent and A's Inbox. | As above. | ☐ pass ☐ fail |
| A9 | In B, reply to A's message; in A, reply to that reply. | Each reply arrives in the same conversation, threaded under the first. | A reply as a new conversation: note which way. | ☐ pass ☐ fail |
| A10 | ⌘N, a subject and a line, then close the composer (Escape or ⌘W). | Within a minute the draft is in Gmail's Drafts on the web, once. | Not there after two minutes, or twice: note which. | ☐ pass ☐ fail |
| A11 | Quit (⌘Q) and open Crypt again. | No keychain question. Both accounts, the draft in Drafts, the window where it was. | A keychain question now: as in row A1. | ☐ pass ☐ fail |

### The keychain, in five minutes (what the test Mac couldn't show)

Signed builds were not available to the agent, so this is the part only Ryan can confirm. On the Studio, with a test keychain and the Gmail stand-in, a debug build showed the rest. An item written by one build was refused to another unsigned build (-25293: the prompt, with prompts off). Adding a client wrote one item and removing it took that item away. The account's token item was never rewritten. Adoption wrote one item.

1. Before row A1: open Keychain Access (⌘Space, "Keychain Access"), choose the login keychain and search `ly.anoma.inbox.imap`. Note how many items there are (one per account and client; the development build's run may have added nothing).
2. After row A1: one more item, for the adopted client. Double-click the account's item, open Access Control, and check that "Inbox" is listed. If a development `inbox` is listed too (it's there if "Always Allow" was clicked for it on the 26th), select it, click −, and Save Changes.
3. After row A4: one more item. After removing that client in Settings › Google clients (not now, if he keeps it): the item goes.
4. When the next signed build is installed: open it. No keychain question, same as row A1. A question here means the release's signing changed (it shouldn't): Deny, and send the words.
5. If he ever runs a development build on purpose (`INBOX_REAL_PROFILE=1`), macOS asks before it reads an item. That question is right; Deny it unless he means it.

**Part B: the rows only a person at a real Mac can check (any time after part A).**

| # | Do | Look for | Pass / fail |
| --- | --- | --- | --- |
| B1 | Reply to something, type a sentence and press ⌘Q at once. Open Crypt. | The reply is open with the whole sentence. | ☐ pass ☐ fail |
| B2 | Close the window (⌘W); send yourself a message from your other address or phone; click the banner when it comes. | Within a minute a banner, and the Dock's count goes up; the click opens that conversation at its newest message. | ☐ pass ☐ fail |
| B3 | Open a thread with a formatted message whose pictures you've shown and one whose pictures you haven't; File › Print…, then PDF › Save as PDF, and open the PDF. | The pictures you showed are there and the others aren't; subject once, From/To/Date over each message, folded ones as one line; even margins (about 16 mm beside, 18 mm above), no header alone at a page's foot. | ☐ pass ☐ fail |
| B4 | Open a message with two or more files; click a file's row and press Space; press → and ←; press Space. | Quick Look opens, zooming from the row, with the file's own name; the arrows step through that message's files; Space closes it and the keys are back in the message (↓ moves). | ☐ pass ☐ fail |
| B5 | ⌘N, File › Attach File…, pick a small file, send it to your other address. | It arrives there with the file, which opens. | ☐ pass ☐ fail |
| B6 | **Laptop:** View › Enter Full Screen on the built-in (notched) display, then Exit. | Nothing of Crypt's band sits behind the notch or the menu bar; it comes back to its frame. | ☐ pass ☐ fail |
| B7 | **Laptop:** in full screen, press ⌃⌘F twice quickly; then, windowed, twice quickly again. | Each time it ends where it started (full screen, then windowed). Three quick presses during one animation end in the wrong state: a known Rune issue (docs/rune-notes.md), not to be filed again. | ☐ pass ☐ fail |
| B8 | **Laptop:** with a large account still downloading, close the lid for two minutes, open it. | The times and "Today" are right at once and new mail arrives without waiting a minute; the download carries on. | ☐ pass ☐ fail |
| B9 | The thread from row B3: File › Print All Messages…, then Cancel. | The preview shows the folded messages whole. | ☐ pass ☐ fail |
| B10 | Open a conversation, click into it, Edit › Find…, type a word that's in it twice, press Return. | The find bar opens in the conversation; the count goes to "2 of 2". | ☐ pass ☐ fail |
| B11 | Right-click a conversation in the list. | The menu bar's words in the same case: Reply All, Mark as Read. | ☐ pass ☐ fail |
| B12 | Click one of your own Gmail labels in the sidebar, then Mailbox › Rename Label…, type a new name, Return; then Mailbox › Delete Label… and Escape. | The label is renamed; Delete asks first, saying how many conversations lose it; Escape keeps it. | ☐ pass ☐ fail |
| B13 | With a conversation open: File › Save Original… and Save. | An .eml named after the subject; double-clicking it opens the message in Mail. | ☐ pass ☐ fail |
| B14 | On a mailing-list message: Message › Unsubscribe from This List, then Cancel. | A question came first; nothing new is in Sent. | ☐ pass ☐ fail |
| B15 | Drag the window's corner as small as it goes; then tile it left beside another app and drag the divider to a third. | It stops at about 640 × 440, and every size is laid out at once (or note if macOS won't offer a third). | ☐ pass ☐ fail |
| B16 | **Laptop:** scroll the list quickly on the built-in display (120 Hz). | Smooth, no tearing or stutter; at rest nothing moves. | ☐ pass ☐ fail |
| B17 | **Two displays:** drag the window onto an external display, then unplug it. | The window comes back on the built-in display, laid out for its size, not stretched or blank. | ☐ pass ☐ fail |
| B18 | **Stage Manager:** turn it on (Control Center), switch to another app and back to Crypt; turn it off. | Crypt comes back laid out, not stretched or cut off. | ☐ pass ☐ fail |
| B19 | **Larger Text:** System Settings › Displays › Larger Text (or More Space), then back. | Crypt redraws sharp at once, laid out for the new size. | ☐ pass ☐ fail |
| B20 | **Laptop, on battery, Low Power Mode on:** leave Crypt in front for five minutes; Activity Monitor › Energy. | Preventing Sleep: No; Crypt near the bottom of Energy Impact. | ☐ pass ☐ fail |
| B21 | **Terminal:** `cat | /Applications/Crypt.app/Contents/Helpers/inbox-network-path | ☐ pass ☐ fail |
| B22 | **Terminal:** quit Crypt, run `INBOX_METRICS=1 /Applications/Crypt.app/Contents/MacOS/inbox 2>&1 | grep --line-buffered frames`, leave it untouched for a minute, ⌘Q. | ☐ pass ☐ fail |
| B23 | **Terminal:** `open -n --env RUNE_DIRS_ROOT=$HOME/Desktop/inbox-newer -a Crypt`, wait for the demo, ⌘Q; `sqlite3 ~/Desktop/inbox-newer/data/ly.anoma.inbox/profile/inbox.sqlite 'PRAGMA user_version=99; UPDATE schema_compat SET min_reader=99'`; the same `open` again. Then move ~/Desktop/inbox-newer to the Trash. | One plain window, "This mail was last opened by a newer version of Crypt.", with Quit, and nothing else. | ☐ pass ☐ fail |
| B24 | **Terminal:** `/Applications/Crypt.app/Contents/MacOS/inbox --version` | "real profile: may open it (this is the released, Developer ID-signed Crypt.app)", and nothing opens. | ☐ pass ☐ fail |
| B25 | Open a long conversation with a formatted message; drag the window's corner down to its smallest (about 640 × 440), then grow it back to about 1440 wide in one drag. Then quit, reopen Crypt at that size and open the same message. | The message's text and pictures sit exactly where they sit in the freshly opened window: same left edge, nothing shifted about 60 pt to one side, no blank strip on the right. | ☐ pass ☐ fail |

Not here: the windows for a store that can't be opened (each made for real on test copies, words in inbox-styles/build/m25-mac-*.png and m26-mac-newer-version.png), and composing's own list for input methods (note-mac-from-compose-8).

## On a second machine: what differs from the test Mac, and what has been exercised

Everything native was verified on one Mac Studio with a locked console and one 4K display at 2×. Ryan's laptop differs as below. "Checklist" names the row above that covers it.

| What differs | The code path | Exercised? By what | Checklist |
| --- | --- | --- | --- |
| A notched built-in display | The band is drawn under a full-size-content title bar (traffic lights at 18 pt); macOS keeps windows below the menu bar, and full screen below the notch, unless an app opts in (it doesn't). | No: the Studio has no notch. Headless layouts at every size. | B6 |
| A 120 Hz panel | Rune's display link takes the display's own period; motion is time-based, so it runs at 120 frames a second. At rest nothing is drawn (round 5). | Only at 60 Hz, and only headless (`--fps 120` traces): the locked console draws nothing. | B16, B22 |
| Battery and Low Power Mode | Neither the app nor the engine reads them. Rune caps its display link at 60 Hz on a built-in display in Low Power Mode. No power assertion is ever held (round 5). Gmail checks run every 15 s in front and every 60 s otherwise, whatever the power source. | Energy and assertions measured at rest (rounds 5 and 6). Low Power Mode itself not: the Studio has no built-in display, and the cap needs one. | B20 |
| The lid closing mid-sync | System sleep cuts connections; the engine retries (it was SIGKILLed 111 times mid-work in its round 5 without loss). On wake the app's handler sends Check for New Mail and catches the clock up. | The wake handler, by a debug switch posting the system's own wake notification (INBOX_TEST_WAKE): a history check reached the stand-in 1.2 s after it. Real sleep not: the Studio is shared. | B8 |
| Wi-Fi roaming | The network helper prints only changes of class; roaming on one network usually prints nothing. A connection that drops is retried by the engine. | The helper's class changes, by its self-test and a scripted stand-in (rounds 8–9: metered pause in 317 ms). Real roaming not. | B21 |
| A second display attached and removed with the window on it | AppKit moves the window to a remaining display. At launch, a saved frame on a display that's gone isn't used (`saved_frame_shows`): the window opens at the first-launch size on the main display. Rune redraws for the new display's scale. | The launch half: a saved frame 4300 pt right (a display that isn't there) opened at 144,66, 1632 × 816 on the main display. Unplugging live, not. | B17 |
| Stage Manager | A window AppKit resizes and moves: the same live-resize path as dragging a corner. | Headless resizes from 1280 × 820 to the 640 × 440 minimum and back. Stage Manager itself not. | B18 |
| Larger Text (display scaling) | A change of backing scale: Rune redraws at the new scale and sizes. | Headless at scale 1 (1280 × 820 pt into 1280 pixels) and 2: both laid out. | B19 |
| Accessibility › Display › Text size (per app, macOS 14) | Not offered to apps outside Apple's (no public API, round 4). Crypt has its own: View › Make Text Bigger. | n/a | none (expected to do nothing) |

## At rest: memory and energy (measured)

Debug build in a test bundle on the Mac Studio, console locked, 25 Nov 2026 (round 5). Each figure is 60 s of `powermetrics --samplers tasks` and `top`, with `footprint` for memory. The two apps ran side by side: one with demo mail, one with an account on the Gmail stand-in (a local test server) polling every 60 s.

| State | CPU ms/s | Wakeups/s (interrupt, package idle) | Footprint |
| --- | --- | --- | --- |
| Demo, window shown | 0.85 | 0.85, 0.02 | 98 MB |
| Demo, window closed (⌘W) | 0.06 | 0.47, 0.18 | 102 MB |
| Demo, an hour later, closed | 0.03 | 0.42, 0.05 | 102 MB |
| Stand-in account, shown | 1.07 | 0.88, 0.08 | 76 MB |
| Stand-in account, closed | 0.16 | 0.55, 0.07 | 80 MB |
| Stand-in account, an hour later, closed | 0.15 | 0.52, 0.17 | 80 MB |

- **Whole hour:** 0.81 s of CPU (demo) and 1.28 s (stand-in account); no memory growth.
- **Power assertions:** none from either process, so polling for mail never holds the Mac awake.
- **The network helper** (`inbox-network-path`, run only for a real profile): 2.4 MB footprint, 0.01 s of CPU in 75 s. It is too quiet to appear in powermetrics' task list.
- **Main thread, window closed:** `poll` runs once a minute, on the minute, for the clock, and at no other time.
- **Window shown on a locked or sleeping screen:** `poll` runs every 2 s. This is Rune re-checking a drawable the system refuses: its occluded-drawable backoff caps at 2 s, and each re-check runs `poll`. It draws nothing.
- **Frames:** the locked console can't show whether frames are drawn at rest; checklist row B22 does.
- **Not measured:** "behind another app" is indistinguishable from "in front" on a locked console, because loginwindow is frontmost.

Round 6, with the engine's 15-second checks while a window is in front (`SetForeground`). Stand-in account; the locked console never focuses the window, so debug-only `INBOX_TEST_FRONT=1` stood in for it:

| State | CPU ms/s | Wakeups/s (interrupt, package idle) | Footprint | Checks (the stand-in's request log) |
| --- | --- | --- | --- | --- |
| In front | 1.27 | 1.28, 0.03 | 76 MB | every 15 s |
| Closed (⌘W) | 0.17 | 0.55, 0.03 | 80 MB | every 60 s, after one more at 15 s |
| Closed, the next minute | 0.17 | 0.47, 0.08 | 80 MB | every 60 s |

## Memory: malloc's large cache is off

macOS's allocator keeps freed large blocks resident for reuse. Formatted mail's tiles are large blocks, so after reading through an inbox that is 90 to 100 MB the app will never use again (the HTML agent's profile). `MallocLargeCache=0` at launch turns that cache off:
- Info.plist's `LSEnvironment` sets it for every Launch Services launch.
- `main` relaunches once with it for any other launch (`apps/desktop/src/main.rs`).
- A value set by hand wins: `MallocLargeCache=1` puts the cache back for a comparison.

Measured on the Mac Studio, 26 November 2026: release build with Rune's tooling, headless `--realtime --fps 120 --size 1280x820`, the Gmail stand-in with 220 formatted messages, a 200-conversation walk (`j` every 0.4 s). Two runs each, alternating, from the same profile copy.

| | Cache on | Cache off |
| --- | --- | --- |
| RSS at rest, before | 115, 116 MB | 112, 113 MB |
| RSS after 200 conversations | 152, 152 MB | 115, 117 MB |
| RSS a minute later | 164, 162 MB | 149, 151 MB |
| CPU over the walk | 43.5, 35.1 s | 37.5, 36.2 s |
| Walk frame CPU p50 / p95 / max | 0.24 / 0.99 / 3.5, 0.23 / 0.89 / 3.3 ms | 0.22 / 0.92 / 3.3, 0.22 / 0.91 / 3.2 ms |
| Changing frames p50 / p95 | 0.81 / 1.96, 0.96 / 1.80 ms | 0.94 / 1.75, 0.97 / 1.78 ms |
| Frames over 8.33 ms | 0, 0 | 0, 0 |

- **The cost:** none measurable in frames or CPU. The walk's CPU varies more between runs than between the two settings.
- **The rise in the minute after the walk** (both settings): the last conversation's tiles still being painted. `vmmap` shows IOAccelerator graphics going from 57 to 109 MB and live Malloc Large from 0.35 to 25 MB. With the cache off, no "Malloc Large (empty)" region remained.
- **Footprint:** a headless run's `phys_footprint` (413–493 MB here) is mostly Rune's offscreen graphics, about 430 MB even with HTML off (docs/rune-notes.md), so the table reads RSS.
- **Not measured:** a native window's memory. The Studio's console is locked, so it paints no tiles.

## Hardened runtime and privacy

The app and its helpers are signed with the hardened runtime and **no entitlements**, which is the minimum: nothing it does needs one outside the App Store sandbox.

| Would need an entitlement | Why Crypt doesn't |
| --- | --- |
| JIT, unsigned executable memory, DYLD environment | Native Rust and Metal; no JavaScript engine or code generation (sender HTML is laid out by Blitz in Rust). |
| Disabled library validation | No plug-ins or third-party dylibs; every linked library is the system's (the script checks `otool -L`). |
| Apple Events | It sends none. Links and files open through Launch Services. |
| Keychain access groups | The credentials are in the login keychain, shared by a designated requirement (above), not an access group. |
| Network client/server, user-selected files | Sandbox-only entitlements; the app isn't sandboxed. |

Usage descriptions in Info.plist: `NSLocalNetworkUsageDescription` ("Crypt connects to mail servers on your local network when one of your accounts uses one."), since macOS asks before an app reaches a device on the local network and an IMAP or SMTP server at home or in an office is one. Notifications need no description (the system's own question names the app). Nothing else the system asks about (contacts, calendars, camera, microphone, files, automation) is used.

## Windows and Linux: what the Mac layer does that they don't have yet

Written in Mac round 12, before anything is built. The order is macOS first, then Windows, Linux and iOS. The engine and inboxctl already build for Linux and Windows targets, and inbox-html-rune does after a feature fix. This section covers the app around them: `apps/desktop/src/native/` and `crates/inbox-mac`, which today do nothing off a Mac.

| Part (where on the Mac) | Windows | Linux | What Rune offers |
| --- | --- | --- | --- |
| Menu bar and its key equivalents (`native/menu.rs`, `native/keys.rs`) | No menu bar. ⌘ chords become Ctrl chords, already handled by `app::on_key`; the command menu (⌘K) carries the rest. Needs an in-window menu (Alt opens it), or nothing. | The same. | `native_menu` is macOS only (others return Unsupported). `popup_menu` works on Windows (win32) for right-clicks. |
| Notifications and the badge (`native/watch.rs`, rune-notify) | Toasts, under an AppUserModelID registered at install; a click comes back through an activation link. The badge becomes a taskbar overlay icon. | None yet: needs `org.freedesktop.Notifications` over D-Bus (zbus is already in the tree). No badge, except Unity's launcher count on some desktops. | `rune-notify` posts toasts on Windows, nothing on Linux; `taskbar.rs` is Windows. |
| Credential store (the engine, source-imap) | Credential Manager: `windows-native-keyring-store` is already a dependency. | Secret Service: `zbus-secret-service-keyring-store` is already a dependency. Needs a running keyring (GNOME Keyring or KWallet); say so plainly when there's none. | Nothing needed. |
| Open at login (`inbox_mac::set_login_item`) | `HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run`, or a StartupTask in an MSIX package. | A desktop file in `~/.config/autostart`. | Nothing. |
| One copy per profile (`native/instance.rs`) | Rune's `single_instance` (named pipe), which the app already uses off macOS. | The same (a Unix socket in `$XDG_RUNTIME_DIR`). | Done. |
| Network kind for the backfill pause (`platform/network-path.c`, the engine) | `NetworkInformation` connection cost (unrestricted, fixed, variable) through the Windows crate, as a second helper. | NetworkManager's `Metered` property over D-Bus, or none (report Unknown, as fixtures do). | Nothing. |
| Printing (`native/print.rs`, `inbox-mac/print.rs`) | WebView2's print or print-to-PDF; until then the reader's browser page (`crate::print::page`), which the app already opens where there's no panel. | WebKitGTK printing, or the same browser page. | Nothing; `open_url` opens the page. |
| Quick Look (`inbox-mac/quicklook.rs`) | None built in: open the file (the reader's fallback when `quick_look` returns false). | GNOME's previewer over D-Bus (`org.gnome.NautilusPreviewer`) where it runs, else open. | Nothing. |
| Crash log (`native/crash.rs`) | The panic hook is portable; the folder becomes `%LOCALAPPDATA%\\Inbox\\Logs`. The system's own crash dumps are in Windows Error Reporting. | `$XDG_STATE_HOME/inbox/logs`; core dumps per distribution. | `dirs.rs` gives the folders. |
| Save Original, the file panels, mailto: (`native/original.rs`, `native/mailto.rs`) | Rune's file dialogs; `mailto:` registered at install (the registry's URL association). | Rune's dialogs (portal); `mailto:` through the desktop file's `MimeType=x-scheme-handler/mailto`. | `file_dialog` and `open_url` (incoming links) on all three. |
| Updating (the proposal above) | Velopack or WinSparkle reading the same signed feed; MSIX through winget or the Store updates itself. | Flatpak (Flathub) updates itself; an AppImage can use zsync; a .deb needs a repository. | `quit/relaunch.rs` restarts the app after an update. |
| Signing (`scripts/bundle-mac.sh`) | Authenticode (Azure Trusted Signing or an EV certificate), or SmartScreen warns every new build. | Flatpak signs its repository; AppImage and .deb by GPG. | Nothing. |

**The order I would do them in, per platform:**
1. **Build and sign an installable app.** Windows: an MSIX, or an installer that registers the AppUserModelID and `mailto:`, signed with Authenticode. Linux: a Flatpak first, since it brings sandboxed Secret Service and notification portals with it.
2. **Credentials, single instance and the crash log.** Most of it is already there: checking it is the work.
3. **Notifications.** New mail with the window closed is the reason to keep the app running. Windows is a few calls; Linux needs a D-Bus sender.
4. **Updating,** before anyone uses a second build.
5. **Open at login and the network kind.** Small, and only useful once the app runs all day.
6. **Printing through the platform's web view.** The browser page covers it until then.
7. **An in-window menu, and Quick Look.** The command menu and Open already cover what they do.

**Round 14, the first step taken (credentials).** Of the order above, the installable app (step 1) needs installers and signing, which this round excludes. So the first real step is the credential store (step 2). It already sits behind the same trait as the Mac's (`source_imap::secrets::SecretStore`, `open`), backed by `windows-native-keyring-store` (Credential Manager). What was missing was saying its failures as the Mac's are said. `secrets::reason` now names the store's own errors on every platform:
- no entry: "keychainMissing";
- the store not reachable (Windows' ERROR_NO_SUCH_LOGON_SESSION, a locked or absent Secret Service on Linux): "keychainUnavailable";
- anything else: "keychainError".

There's a unit test for it in the same file.
- **Checked on the Studio:** `cargo check --target x86_64-pc-windows-gnu -p source-imap -p inbox-engine -p inboxctl --tests` is clean. It uses a stand-in C compiler that writes empty objects (`~/qa/tools/fakecc`, passed by `--config env.CC_x86_64_pc_windows_gnu=…`), as the engine's cross-check did, because ring and libsqlite3-sys need one. The unit test passes on the Mac.
- **What doesn't exist:** a Windows runner on the Studio (no mingw linker, no Wine), so nothing built for Windows can link or run there. exon-desk has Rust (cargo, rustup) and Git, so `cargo test -p source-imap` would run there as it stands. It wasn't used, because a Rune window hasn't been proven to open there yet (the lead's condition).
- **For the Windows store:** Credential Manager keeps a secret of at most 2,560 bytes. A Google refresh token and a client's KEY=VALUE text are far under that.

iOS is a different shape. It has no menu bar, printing goes through `UIPrintInteractionController` and Quick Look through `QLPreviewController`, notifications need APNs to reach a phone that isn't running the app, and it has no login item or single-instance question. It deserves its own page once Windows and Linux are planned.

## Updates: a proposal (historical)

The implemented release-service path is documented above. The following was the original local packaging proposal.

Crypt can't update itself, and builds come every few days. Two honest ways, both outside the App Store (which would need the sandbox and a different home for credentials). Nothing below has been built, no key exists, and no host has been contacted.

**First, in either case: a build number that only goes up.** Today every build is `CFBundleVersion` 0.1.0, so nothing can tell two builds apart. `bundle-mac.sh` would set `CFBundleVersion` to the commit count (`git rev-list --count HEAD`, 1,000-something) and keep `CFBundleShortVersionString` from Cargo; About already shows the commit.

### A. Sparkle 2 with an appcast on a static host (recommended)

What a person sees: Crypt checks once a day (and on Crypt › Check for Updates…); when a build is newer it says so in Sparkle's standard window with the release notes, downloads, verifies, replaces the app and relaunches it in place. Drafts are saved by the quit it does, as on any quit.

What it costs:
- **Size:** `Sparkle.framework` adds about 3 MB (its Autoupdate tool, Updater.app and two XPC services, many localizations). The XPC services are for sandboxed apps; Crypt isn't sandboxed, so they stay unused (they still have to be signed, or be removed from the copy we embed).
- **Entitlements:** none. A non-sandboxed app under the hardened runtime loads a framework signed with the same Team ID without any exception, and Sparkle's own helpers need none.
- **Code:** a few lines in `inbox-mac`: load `Contents/Frameworks/Sparkle.framework` with `NSBundle` at launch (a release bundle only, so debug builds and `cargo run` are unaffected and `check_binary`'s "system libraries only" rule for the executables stands), create `SPUStandardUpdaterController` with `startingUpdater: YES`, and call `checkForUpdates:` from a new Crypt › Check for Updates… item. Info.plist gains `SUFeedURL` (the appcast's HTTPS address), `SUPublicEDKey`, and `SUEnableAutomaticChecks` true.
- **The key:** Sparkle signs every update with an EdDSA (ed25519) key. `generate_keys` (in Sparkle's release) creates it once and keeps the private half in the signing Mac's login keychain; it prints the public half, which goes in Info.plist. Back the private half up once (`generate_keys -x <file>`, then into Deadbolt, and delete the file); it never goes in the repository or on the host. Losing it means a build signed with a new key can't be installed by Sparkle: people would download that one by hand. A stolen key alone can't ship an update: the download must also carry our Developer ID signature and notarization, which Sparkle and Gatekeeper both check.
- **Signing and notarization:** sign inside out with the hardened runtime and `--timestamp`, never `--deep`: `Sparkle.framework/Versions/B/Autoupdate`, `…/Updater.app`, the two XPC services, the framework, then `inboxctl`, the network helper and the app (the script's existing order, with the framework first). Notarize and staple the app, then make the ZIP with `ditto -c -k --sequesterRsrc --keepParent`, and only then sign that ZIP for Sparkle (`sign_update Inbox-<build>.zip`, or `generate_appcast <folder>`, which also writes delta updates). The EdDSA signature covers the archive's bytes, so nothing may re-zip it afterwards.
- **The host:** any static HTTPS host serving two kinds of file: `appcast.xml` and the ZIPs (Cloudflare R2 or Pages, or GitHub Releases for the archives). No server code.

Steps, once:
1. Download the Sparkle 2 release (the `.tar.xz` with `bin/` and `Sparkle.framework`); keep the framework under `apps/desktop/vendor/Sparkle.framework` (or fetch a pinned version in the script, checking its SHA-256).
2. On the signing Mac: `bin/generate_keys`; note the public key; back up the private key as above.
3. Choose the host and the appcast's address.
4. In the code: the `inbox-mac` loader and the menu item; in `bundle-mac.sh`: copy the framework into `Contents/Frameworks`, sign it first, the build number, and the three Info.plist keys.

Steps, each release (added to `bundle-mac.sh --notarize`): sign, notarize, staple; `ditto` the ZIP; `generate_appcast` over the folder of ZIPs (with a short release note per build); upload the new ZIP, its deltas and `appcast.xml`.

Effort: about a day, most of it the first signed round trip.

### B. A plain "a newer build is available" check

What a person sees: once a day Crypt reads a small JSON file (`{"build": 1234, "version": "0.1.0", "commit": "…", "url": "https://…/Inbox-1234.zip"}`); when the build is newer, one quiet line in Settings and a Crypt › Check for Updates… item say so with a Download button that opens the URL in the browser. Installing is then by hand: quit Crypt, open the ZIP, drag Crypt to Applications, replace.

What it costs: no framework, no key (the download is notarized and Developer ID-signed, and Gatekeeper checks it on first open; HTTPS covers the JSON), half a day: the fetch with the `reqwest` client the app already has, the build comparison, the line, the menu item, and a release step that uploads the ZIP and rewrites the JSON. It is honest but leaves the person four manual steps every release, which is the friction to remove for builds that come weekly.

### Recommendation

Sparkle 2 (A). For builds every few days, a one-click, verified, in-place update is worth one more framework and one key to look after; it is what Mac apps outside the App Store use, it needs no entitlement, and it fits the existing sign, notarize and staple order. B is the fallback if a third-party framework inside the bundle is unwelcome. Either way the build number comes first.

## Signing and the login keychain

The builder needs the pinned Rust toolchain. The local signer uses **Developer ID Application: Ryan Vogel (9G68SMNHEU)**; the distribution signer uses Anomaly (5NZ4Q7NXJ4). Both need Apple’s timestamp service. The script signs the nested executables first, then the app bundle, all with hardened runtime and a secure timestamp. No entitlements are needed: Rune uses native rendering, the engine uses ordinary networking, and the credentials are in the file-based login keychain. There is no ad hoc or unsigned fallback.

| Code | Signing identifier |
| --- | --- |
| `Contents/MacOS/inbox` (and the standalone debug GUI) | `ly.anoma.inbox` |
| `Contents/Helpers/inboxctl` (and the standalone debug CLI) | `ly.anoma.inbox.inboxctl` |
| `inbox-network-path` (release and debug) | `ly.anoma.inbox.network-path` |

The engine looks for `inbox-network-path` beside `current_exe()`. Release installs byte-identical copies in `Contents/MacOS` and `Contents/Helpers`; the script signs one and copies its signed bytes, verifies each path, then checks the sealed bundle. In debug, one monitor beside both executables suffices. This native Network.framework process reports path changes and needs **no mail keychain access**. Its DR matches only its own identifier.

The two mail binaries carry **one explicit designated requirement (DR)**: an Apple-anchored Developer ID Application certificate (Developer ID CA OID `1.2.840.113635.100.6.2.6`, leaf OID `1.2.840.113635.100.6.1.13`), **either team `9G68SMNHEU` or `5NZ4Q7NXJ4`**, and **either of the two mail identifiers**. The local signer, CI signer, release checks and both Rust binaries read the same [requirement](../.github/release/macos-mail.req). This trusts neither an arbitrary tool from the same team nor an ad hoc tool with the right name. Debug and release use the same policy. Each binary must satisfy the requirement and embed it.

[Apple's Code Signing Guide, “Sharing a Designated Requirement”](https://developer.apple.com/library/archive/documentation/Security/Conceptual/CodeSigningGuide/Procedures/Procedures.html) specifically recommends distinct identifiers and a common DR for a main app and helpers that must share keychain items. [TN3127](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements) explains how macOS recognizes later builds by their DR. Crypt's credential broker uses `apple_native_keyring_store::keychain::Store::new()` (the user/login keychain) for IMAP passwords and Gmail refresh tokens. [Apple's ACL documentation](https://developer.apple.com/documentation/security/access-control-lists) explains trusted applications and **Always Allow**; [Apple's access-group documentation](https://developer.apple.com/documentation/security/sharing-access-to-keychain-items-among-a-collection-of-apps) limits that mechanism on macOS to data-protection/synchronizable items. A keychain-sharing entitlement would not fix these ACLs.

- **New items:** on an unlocked login keychain with the default creator ACL, the shared DR covers both mail binaries. Rebuilds under the same signer should not prompt for a new identity; changing team can still require consent because file-based keychains can also record the creator’s team in a partition list. A locked keychain or an item configured to ask every time can still prompt.
- **Existing items:** the login keychain saved the *creator’s old requirement*. A personal-team-only ACL still rejects Anomaly code; a CLI-only ACL may also reject the GUI. Changing either binary’s embedded DR does not edit an existing ACL.

### Move existing sign-ins to Anomaly

**Do this on each Mac separately**, in Ryan’s logged-in session. Use the first notarized, Anomaly-signed transition release. No old-team rebuild is required. The new bundled helper requests ordinary access to the existing items; choosing **Always Allow** tells macOS to remember its shared mail DR. The item, password/token, profile handle and other ACL entries stay in place. macOS grants access *per item*, not once for the whole keychain.

1. Quit the old Inbox. If its background service is running, stop it with the **old** bundled helper (`/Applications/Inbox.app/Contents/Helpers/inboxctl --profile "$HOME/Library/Application Support/ly.anoma.inbox/profile" service stop`). Keep the old signed bundle for rollback. Install the verified new bundle in `/Applications/Crypt.app`; do not open it yet. Unlock the login keychain in your own macOS session.
2. **Check without prompting.** In Terminal on that Mac:
   ```sh
   ctl=/Applications/Crypt.app/Contents/Helpers/inboxctl
   profile="$HOME/Library/Application Support/ly.anoma.inbox/profile"
   "$ctl" --profile "$profile" keychain-transition --check
   ```
   It reports counts only. It checks mail items this profile references, including Gmail refresh tokens, saved Google clients and IMAP/SMTP passwords. It does not enumerate the keychain, contact a provider or touch orphan items. Missing items are counted while remaining items are checked; the command exits nonzero and replaces nothing. If there are connected accounts but the command finds no mail credentials, stop and check which profile is installed.
3. **Grant once per item that needs it.** Run `"$ctl" --profile "$profile" keychain-transition --allow`. In the macOS dialog naming **inboxctl** and the **ly.anoma.inbox.imap** item, choose **Always Allow** and enter the login-keychain password in the system dialog if asked. **Allow** is temporary. **Deny** or Cancel stops the run; previous approvals remain and a retry skips accessible items. A locked keychain can ask to unlock separately. The grant comes from macOS; Crypt never deletes/recreates the credential or asks for its value.
4. **Prove it persists.** Run the step 2 check as a fresh process; expect the correct item count and **Still need approval: 0. Missing: 0.** with no dialog. Open Crypt, sync each Gmail and IMAP account, check sending if it has a separate SMTP password, quit and relaunch. There should be no credential prompt or new provider sign-in. If approval does not stick, stop: keep the old bundle and the original items. In **Keychain Access → login → the affected Crypt item → Access Control**, add only the verified Anomaly Crypt app or bundled helper, save using the system prompt, then repeat the check. If the fresh check still fails, that Mac has not migrated. Preserve the old build for rollback; do not remove an account, select “Allow all applications” or change the whole keychain’s partition list.

**Retire Ryan’s team** only after step 4 passes on **both Macs**, the Anomaly build has survived a quit/relaunch on each, and neither needs a personal-team rollback. Then remove the personal OU from the shared requirement, retire the personal signing path for real-mail builds, and verify a fresh Anomaly-only app and helper on both machines. That change narrows *future* ACLs; existing items can still retain old-team or transitional entries. To revoke that historical access, use each item’s Access Control with the final Anomaly-only build: retain other intentional grants, replace the old/transition Inbox grants with the final signed app/helper, then repeat step 4. Do not count source cleanup alone as revocation.

**Signing account matters.** Using the personal login keychain is incompatible with a no-login-keychain build session. Even `codesign --keychain <file>` consults the normal search list for the certificate chain (see `man codesign`). For unattended signing use a separate signing account with the authorized identity and noninteractive private-key access. For a no-keychain check on the development Mac use `./scripts/bundle-mac.sh --from-studio --preflight` after the Studio build: it stages, lints the plist, checks the binaries' architectures, minimum OS and `otool -L` dependencies, and runs only `inboxctl --help`, which exits before opening any profile. It reports unsigned sizes and removes the temporary stage.

## Which builds may open the real profile

Only the released app opens a person's real mail by default. With no profile given (no `INBOX_PROFILE`, no `RUNE_DIRS_ROOT`, and not a headless run, which always gets a throwaway profile), the app first checks its own signature (`apps/desktop/src/guard.rs`, `inbox_mac::release_signed`):

```
identifier "ly.anoma.inbox" AND the shared mail DR above
```

On macOS, the app also has to be a release build without `lab`, running inside an `.app` bundle identified `ly.anoma.inbox`. So only the Developer ID-signed `Crypt.app` qualifies. `cargo run`, `target/debug/inbox`, `target/release/inbox`, a test bundle and an ad-hoc signed bundle don't. The unsigned release (`scripts/package-mac-unsigned.sh`: that bundle signed ad hoc, recognised by `inbox_mac::adhoc_release`) is refused too, and says so plainly: "this Crypt.app isn't signed yet, so it can't open a mail profile" on stderr and in `--version`, and opened from the Finder, one window, "This copy of Crypt isn't signed yet, so it can't open your mail.", with Quit. Nor does `target/signed-debug/inbox`, which is signed by the same team with the same identifier but is a debug build outside a bundle. They exit at once with code 77 and one line on stderr (saying to pass a profile, except the unsigned release's), before any window, store or keychain call. `INBOX_PROFILE=FOLDER` names a profile (windowed runs too); `RUNE_DIRS_ROOT=FOLDER` isolates a whole run, settings included. Off macOS there is no code signature yet, so a release build compiled without the `lab` feature (`--no-default-features`) counts as allowed, while every `lab` (development) build is still refused with exit code 77; when Authenticode signing exists on Windows, it replaces that check there.

**The override:** `INBOX_REAL_PROFILE=1` lets another build open the real profile. It's for a person at a terminal, deliberately, and no script in the repo sets it.

**Options:** `inbox --version` prints the version, commit, profile schema and whether this binary may open the real profile. `inbox --help` lists the options. Any option the app doesn't take exits 64 before anything starts. Rune's tooling options and `--html-batch` are taken as before.

Released `inboxctl` defaults to the same user data folder as the app. Development/lab helpers still require `--profile PATH`; on macOS the release helper must also satisfy its own Developer ID requirement. An implicit profile refuses test overrides, test databases and redirected profile directories. An explicit `--profile PATH` still uses the existing copy, fixture and credential guards.

## The release has no test mode (the `lab` feature)

Everything that exists for tests is compiled only with the cargo feature `lab`. It covers:
- test profiles and what they relax: loopback servers, file credentials, a certificate authority named in INBOX_FIXTURE_CA;
- the INBOX_FIXTURE_*, INBOX_TEST_*, INBOX_GOOGLE_API_BASE, INBOX_GOOGLE_OAUTH_CONFIG, INBOX_MS_*, INBOX_POLL_SECS, INBOX_DEMO and clock variables;
- inboxctl's `--fixture`, `--api-base`, `--test-ca` and `--fixture-secret-file`;
- the headless runs: `--snap`, `--script`, `--html-batch` and the rest.

`lab` is a default feature of inbox-desktop, inboxctl, inbox-engine, inbox-store, source-imap and source-gmail, so every development build has it: cargo build, test and run, studio-cargo, `--release` builds, and `bundle-mac.sh --sign-debug`. Only `scripts/bundle-mac.sh`'s release is built without it (`--no-default-features`). Without it:
- the variables' names aren't in the binaries (`inbox_source::lab_var!` reads them only with the feature);
- the engine refuses to make or open a test profile;
- the credential store refuses a test profile's files;
- inboxctl refuses its test options;
- the app refuses INBOX_PROFILE, RUNE_DIRS_ROOT and every headless option, before any window, store or keychain call (exit 64). `inbox --version` says "test mode: no".

**Why INBOX_PROFILE is refused rather than kept as "another real profile":** a second real profile would share the keychain's service with the first. That is the case keychain-orphans had to be taught about, and nothing in the product needs it.

**For the other agents:** nothing changes in their own runs, since all their builds have `lab`. What changes is the installed, released app and its helper: they no longer take INBOX_PROFILE, RUNE_DIRS_ROOT, a headless option or `--fixture`. A walk that drove the installed app on a test profile needs a development build (`--sign-debug`, or studio-cargo's). check-migration.sh runs only `directory` and `schema` on a copy of a real profile, which a release build still takes.

`scripts/release-check.sh` proves it on the bundle: the test-mode names are absent (by strings), `--version` says "test mode: no", and each switch is refused with nothing made.

## Debug builds

```sh
./scripts/bundle-mac.sh --studio --sign-debug --preflight
./scripts/bundle-mac.sh --from-studio --sign-debug
```

The signed copies land in `target/signed-debug/`: `inbox`, `inboxctl` and `inbox-network-path`. For a fully local debug build, use `./scripts/bundle-mac.sh --sign-debug`. Use the signed CLI for authorized real-account checks. Debug Crypt includes Rune’s headless tooling, but headless profiles are fixtures. Release does not enable that tooling. Packaging never launches Crypt.

## Releasing: the notarized path, rehearsed

Rehearsed on 26 November 2026, round 7: everything up to, but not including, signing and submission. Nothing was signed or submitted, and no key or profile was made.

### What has to be true, and how it was checked

- **Every Mach-O on the hardened runtime, with a secure timestamp and Developer ID.** There are four: `Contents/MacOS/inbox`, `Contents/MacOS/inbox-network-path` (the app's copy of the network helper), `Contents/Helpers/inboxctl` and `Contents/Helpers/inbox-network-path`.
  - `sign` in `bundle-mac.sh` passes `--options runtime --timestamp` for each.
  - `check_signature` fails the run on a missing `flags=…(runtime)`, a missing `Timestamp=` or a wrong designated requirement.
  - On the installed signed build (440): each shows `flags=0x10000(runtime)`, a `Timestamp`, `Authority=Developer ID Application: Ryan Vogel (9G68SMNHEU)`, and `codesign --verify --deep --strict` is valid.
- **Entitlements: none, on all four, on purpose** (`codesign -d --entitlements -` prints nothing):
  - The app isn't sandboxed, so it needs none to reach the network, the keychain or files.
  - It doesn't run JIT code: printing's web view runs in WebKit's own processes.
  - It sends no Apple Events.
  - With none, there's no `get-task-allow`. That entitlement appears only when Xcode signs for debugging, and notarization refuses it.
- **Signed inside out.** The helper is signed once and its signed bytes are copied beside the app; then `inboxctl`, then the bundle. The bundle's `_CodeSignature/CodeResources` seals each nested program by its cdhash: `MacOS/inbox-network-path`, `Helpers/inbox-network-path`, `Helpers/inboxctl`. Never `--deep` for signing.
- **Info.plist sealed, `LSEnvironment` with it.** The plist is written before the bundle is signed and its hash is part of the signature (`codesign -dvvv` shows `Info.plist entries=…`). An edit afterwards fails `codesign --verify` with "invalid Info.plist (plist or signature have been modified)". The preflight checks `LSEnvironment.MallocLargeCache` is `0` in the plist it builds, the one that is then signed.
- **The keys a notarized app needs:**
  - `CFBundleIdentifier` ly.anoma.inbox, matching the signature's identifier.
  - `CFBundleExecutable` inbox, `CFBundlePackageType` APPL.
  - `CFBundleVersion`: the build number, digits only, always going up.
  - `CFBundleShortVersionString` 0.1.0, `LSMinimumSystemVersion` 13.0 (the Mach-Os' own minimum, checked), `NSHighResolutionCapable`.
  - The usage description for the local network.
  - Notarization itself asks nothing more of the plist.
- **The icon slot: empty and valid.** No `CFBundleIconFile` and no `Contents/Resources`, so the Finder shows the generic app icon and nothing points at a missing file. Once `apps/desktop/assets/Inbox.icns` or a 1024-pixel `Inbox.png` exists, the script adds `Resources/Inbox.icns` and `CFBundleIconFile`, both sealed.
- **Permissions:** the whole bundle readable and runnable by every account (`u=rwX,go=rX`), set before the seal and checked by the preflight. The installed build 440 had its folders at 0700.
- **The signing Mac has what it needs:**
  - `security find-identity -v -p codesigning` lists "Developer ID Application: Ryan Vogel (9G68SMNHEU)".
  - `security find-generic-password -a com.apple.gke.notary.tool.saved-creds.isocast-notary` finds notarytool's `isocast-notary` profile. That reads metadata only and contacts nobody.

**The rehearsal's run** (36e5ce2, build 491):
- `--studio --preflight` passed: Info.plist OK with `LSEnvironment`; `inbox`, `inboxctl` and `inbox-network-path` arm64 for macOS 13.0 with system libraries only; the two helper copies identical; permissions readable by every account; 87 MB. Nothing signed.
- Its first run had stopped at "Contents/Helpers/inbox-network-path: unexpected deployment target 27.2": a build without `MACOSX_DEPLOYMENT_TARGET` had left its helper in the Studio's `target/release`. The engine's build.rs now always passes the minimum and reruns when it changes. This is why the preflight runs before every release.

### The commands, in order, and what each failure looks like

1. **`git status` clean, on the commit to release** (main, merged). Otherwise the script refuses: "Dirty worktree; commit changes or pass --allow-dirty." Never release with `--allow-dirty`.
2. **`./scripts/bundle-mac.sh --studio --preflight`**: builds the release on the Mac Studio from a verified copy of this tree, assembles `Crypt.app`, checks it, and signs nothing. It ends with "Preflight only: no Developer ID signature; temporary bundle discarded." Failures:
   - "Studio source tree mismatch: … Check for stale files": the Studio's copy differs from git; remove the stray files it names.
   - A Cargo error: the build itself.
   - "Wrong build number" / "Wrong build revision" / "Missing LSEnvironment MallocLargeCache": the plist wasn't written as the script expects.
   - "Unexpected dependency: …": a binary links something outside /usr/lib or /System; the bundle embeds no libraries, so that dependency must go.
   - "unexpected deployment target": a binary was built for a different macOS minimum than the plist claims.
   - "Bundle files not readable by other accounts".
3. **`./scripts/bundle-mac.sh --from-studio --notarize`**: takes that verified build (it checks the checksums and that the revision is still HEAD). It signs inside out, verifies each signature, zips the app with `ditto -c -k --keepParent`, submits it with `xcrun notarytool submit … --keychain-profile isocast-notary --wait`, requires "Accepted", staples, validates, verifies deep and strict, and asks Gatekeeper. Failures:
   - "errSecInternalComponent" or a keychain prompt that never shows: the login keychain is locked or the key needs its access confirmed. Unlock it at the Mac, then run again.
   - "The timestamp service is not available": Apple's timestamp server; run again (a signature without a timestamp is never accepted).
   - "resource fork, Finder information, or similar detritus not allowed": extended attributes in the bundle; the script builds into a fresh folder, so this means a file was copied in by hand.
   - "no hardened runtime" / "no secure timestamp" / "wrong designated requirement": the script's own checks after signing; nothing was submitted.
   - "No Keychain password item found for profile: isocast-notary", or an HTTP 401: the notary profile is missing or its app-specific password was revoked. Recreate it with `xcrun notarytool store-credentials isocast-notary` (Ryan's Apple ID); this rehearsal didn't.
   - "Notarization was not accepted", with status Invalid: `xcrun notarytool log <submission id> --keychain-profile isocast-notary` lists each problem with its file. The usual ones are "The executable does not have the hardened runtime enabled", "The signature does not include a secure timestamp" and "The binary is not signed with a valid Developer ID certificate"; the checks above make each unlikely.
   - From stapler, "Could not validate ticket" or error 65: the ticket hasn't reached Apple's servers yet. Wait a minute and run `xcrun stapler staple target/Crypt.app` again.
   - "Gatekeeper assessment failed": with `--notarize`, anything but "source=Notarized Developer ID" fails the run.
4. **Distribute the stapled app**: `ditto -c -k --keepParent target/Crypt.app Inbox-<build>.zip`, made after stapling. A ZIP made before stapling carries no ticket.
5. **Before installing over mail**: `scripts/check-migration.sh "$HOME/Library/Application Support/ly.anoma.inbox/profile" target/Crypt.app` ("Before installing a build: the profile check").

## Notarizing: what the one command needs (checked 2026-11-26)

The command stands: `./scripts/bundle-mac.sh --studio --preflight && ./scripts/bundle-mac.sh --from-studio --notarize`. It signs on this Mac, which has the identity, then submits with `xcrun notarytool submit … --keychain-profile isocast-notary --wait`, staples, and checks Gatekeeper. Nothing is published: an update feed or Homebrew is a separate step.

Checked without signing or submitting:
- **The signing identity:** "Developer ID Application: Ryan Vogel (9G68SMNHEU)" is in this Mac's keychain. The Studio has none, and needs none: `--from-studio` signs here.
- **notarytool 1.1.4 and stapler** are here (Xcode).
- **The notary profile `isocast-notary` exists, but Apple refuses it:** `xcrun notarytool history --keychain-profile isocast-notary` (read-only) answers "HTTP status code: 401. Invalid credentials… Use the app-specific password generated at appleid.apple.com". The app-specific password behind it was revoked or has expired, so `--notarize` would fail at the upload.

**What Ryan does once, before "go":** store fresh credentials under the same profile name (the script uses it). Either way works:
- **An app-specific password:** make one at appleid.apple.com (Sign-In and Security › App-Specific Passwords), then run `xcrun notarytool store-credentials isocast-notary --apple-id <his Apple ID> --team-id 9G68SMNHEU` and paste it when asked.
- **An App Store Connect API key (preferred, doesn't expire with password changes):** in App Store Connect › Users and Access › Integrations › Team Keys, make a Developer key and download the .p8. Then run `xcrun notarytool store-credentials isocast-notary --key AuthKey_XXXX.p8 --key-id XXXX --issuer <issuer UUID>`.

Then `xcrun notarytool history --keychain-profile isocast-notary` lists past submissions instead of the 401, and the command above is the one step.

## Before "go": scripts/release-check.sh

`scripts/release-check.sh [path to Crypt.app]` runs every check the release needs on a bundle bundle-mac.sh has built and signed, short of submitting. One line per check, and the first failure ends it with a non-zero code. The signing stays the person's step (`./scripts/bundle-mac.sh --studio --preflight && ./scripts/bundle-mac.sh --from-studio`, which leaves `target/Crypt.app`).

It checks:
- the bundle identifier, version, build number and commit;
- `codesign --verify --deep --strict`;
- the app's, the helper's and the network helper's designated requirements, the same as bundle-mac.sh signs;
- the team, hardened runtime and secure timestamp on every binary;
- no debugging or code-loading entitlement;
- that the app meets the requirement its own guard checks, and the helper the one keychain-orphans checks;
- that no debug-only variable name (20 of them, INBOX_TEST_KEYCHAIN and INBOX_TEST_PICTURE_HOST among them) is in any shipped binary, by `strings`;
- that `inbox --version` says it may open the real profile;
- Gatekeeper's "Developer ID, not yet notarized";
- that the notary profile answers (a read-only history call).

When every line passes, the one command left is `./scripts/bundle-mac.sh --studio --preflight && ./scripts/bundle-mac.sh --from-studio --notarize`.

## Notarization and Gatekeeper

For the other Mac, run **`./scripts/bundle-mac.sh --from-studio --notarize`** on the signing account with its existing `isocast-notary` keychain profile. It signs the fetched build, submits a ZIP with `xcrun notarytool submit … --keychain-profile isocast-notary --wait`, requires **Accepted**, staples the returned ticket to Crypt.app, validates it, and assesses that final bundle. A successful run includes the following (paths, submission ID and timestamps vary):

```text
ly.anoma.inbox.network-path: verified Developer ID, hardened runtime, secure timestamp
... "status": "Accepted" ...
The staple and validate action worked!
The validate action worked!
.../Crypt.app: valid on disk
.../Crypt.app: satisfies its Designated Requirement
.../Crypt.app: accepted
source=Notarized Developer ID
Signed output: .../target/Crypt.app
```

An unnotarized local build normally reports **rejected / source=Unnotarized Developer ID**. That is not a Gatekeeper pass. Transfer the **stapled** app for distribution; no quarantine removal or Gatekeeper exception is needed.

## First launch on the Air only

1. **Copy the notarized, stapled bundle.** On the signing machine, from the checkout, send a ZIP to the Air's configured SSH alias. Archive the app **after** stapling, so the ticket travels with it.

   ```sh
   ditto -c -k --sequesterRsrc --keepParent target/Crypt.app target/Inbox-air.zip
   scp target/Inbox-air.zip exonbook:Inbox-air.zip
   ```

   If the Air is paired in Ferry, use `ferry cp target/Inbox-air.zip <air-peer>:Inbox-air.zip` instead. The ZIP preserves the executables and nested signature through transfer.

2. **On the Air**, in a fresh user account or with a known-empty Crypt profile, confirm the OS/CPU match, then unpack and verify. Do not unpack over an older installation. A signed app copy carries no mailbox, keychain item or OAuth config.

   ```sh
   uname -m; sw_vers -productVersion
   app="$HOME/Applications/Crypt.app"
   mkdir -p "$HOME/Applications"
   test ! -e "$app" && ditto -x -k "$HOME/Inbox-air.zip" "$HOME/Applications"
   codesign --verify --deep --strict --verbose=2 "$app"
   spctl --assess --type execute --verbose=4 "$app"
   ```

   The assessment should say **accepted / source=Notarized Developer ID**, regardless of how the ZIP arrived. If it does not, stop and check that this is the copy archived after stapling.

3. **Double-click Crypt in Finder on the Air.** A normal Crypt window with traffic lights should appear. On a fresh profile the default Column layout fills with synthetic mail, with five demo accounts and no sign-in or keychain prompt. Select a conversation and confirm the reader populates. The replica is `~/Library/Application Support/ly.anoma.inbox/profile/inbox.sqlite`; changes to settings go in `prefs.json` one directory above the profile. Quit and relaunch; the same profile and saved settings should load.

4. **Remove the test installation on the Air.** Quit Crypt first. If you added any real test accounts, remove **each one before deleting the profile**, using the signed CLI so the credential is removed too:

   ```sh
   support="$HOME/Library/Application Support/ly.anoma.inbox"
   ctl="$HOME/Applications/Crypt.app/Contents/Helpers/inboxctl"
   "$ctl" --profile "$support/profile" account list
   # Repeat only for real accounts you added to this test profile:
   "$ctl" --profile "$support/profile" account remove 'test-account-name'
   ```

   No account removal is necessary for a demo-only run. Move `~/Applications/Crypt.app`, `~/Inbox-air.zip`, and the **test account's** `~/Library/Application Support/ly.anoma.inbox` folder to the Trash. If present, remove `~/Library/Caches/ly.anoma.inbox` and `~/Library/Saved Application State/ly.anoma.inbox.savedState`, and forget the window's place with `defaults delete ly.anoma.inbox`. Do not remove unrelated profiles under `~/Library/Application Support/Inbox`.
