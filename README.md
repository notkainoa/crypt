# Aplos Mail

A personal mail app, forked from [Crypt](https://github.com/anomalyco/crypt). `./scripts/install-app.sh` installs it on a Mac that has a Developer ID certificate; `./scripts/dev-relaunch.sh` opens a demo mailbox. Upstream's description follows.

A universal inbox client on synthetic mail: a native desktop app built with [Rune](https://github.com/anomalyco/rune) for macOS, Linux and Windows (only macOS has been built and run so far). `crates/inbox-core` holds the mail model, the seeded mailbox, the four layout presets and the actions; `apps/desktop` is the Rune app over it. `web/` is the earlier web prototype.

```sh
cargo run -p inbox-desktop                 # the app
cargo run -p inbox-desktop -- --large      # about 4,000 conversations
cargo run -p inbox-desktop --example list  # the message list on its own (also: thread)
```

Keys: J and K (or the arrows) move, Return opens, E archives, # deletes, S stars, Shift-U marks unread, R replies, Z undoes, Escape goes back, Cmd-K (Ctrl-K on Linux and Windows) opens the command menu and Cmd-, settings. Settings are saved in the platform's config folder (`me.kainoa.aplos/prefs.json`).

Stills come from Rune's headless renderer, with no window: `target/debug/inbox --snap out.png --scene classic --theme dark --size 1180x760` (`--list-scenes` names the rest). `docs/progress` holds stills and short recordings made this way (`--script` with `--video`), with a log of what each shows. Notes on Rune are in `docs/rune-notes.md`.
