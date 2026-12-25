# Where Aplos Mail is going

Ideas for later, written down so they can be thought through. Nothing here is a job yet: don't build it unasked. Do keep it in mind, so that today's work doesn't make it harder.

## Your own mail server, with apps that connect to it

Run Aplos's mail service wherever you like: attached to the Mac app, as it is today, or detached, on a computer at home that's always on or on a VPS. The Mac app, the iPhone app and the web page are clients of it. T3 Code works much like this.

**Why:** mail keeps coming in, being sorted and reaching your phone while your Mac is asleep. Every device shows the same thing, because there is one place where it's kept. It stays yours: no server of ours in between.

**What's there already**

- The engine runs as a background service of its own (`inbox --serve`), apart from the window.
- Clients talk to it over HTTP and WebSocket, with sign-in, pairing codes and a list of devices ([api.md](api.md)). The web page is one of them.
- Several Macs can be linked with each other (`crates/inbox-mesh`).

**What's missing**

1. A server program without the desktop app in it, that builds and runs on Linux without a screen. Only macOS is built and tested today.
2. A safe place for mail passwords on a computer without a keychain.
3. The Mac app as a client of a service somewhere else: choosing it, moving accounts there, and no second engine fetching the same mail.
4. Setting up, updating, backing up and moving a server in a command or two.
5. Security. This computer holds all your mail and is always reachable: who can get in, and what would they find?

**Open questions**

- Does the Mac app keep a copy of the mail for working offline, or only what it has shown?
- How does a client reach the server: a private network, a tunnel, or an address of its own?
- Is it one person's server, or can a family share one?
- What happens to drafts and emails waiting to be sent when the server can't be reached?

**Until then**

- Put new features behind the service's API, so that every client can have them.
- Don't tie the service to a window, a screen or a Mac without need. If there's no plain way around it, note it here.
- Between a phone and the service, think "server", not "this Mac".
