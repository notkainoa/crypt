# Where Aplos Mail is going

Ideas for later, written down so they can be thought through. Nothing here is a job yet: don't build it unasked. Do keep it in mind, so that today's work doesn't make it harder.

## Your own mail server, with apps that connect to it

Run Aplos's mail service wherever you like: attached to the Mac app, as it is today, or detached, on a computer at home that's always on or on a VPS. The Mac app, an iPhone app and the web page would all be clients of it. T3 Code works much like this.

**Why:** mail keeps coming in, being sorted and reaching your phone while your Mac is asleep. Every device shows the same thing, because there is one place where it's kept. It stays yours: no server of ours in between.

**What's there already**

- In the installed app, the engine runs as a background service of its own (`inbox --serve`), apart from the window.
- Clients talk to it over HTTP and WebSocket, with sign-in, pairing codes and a list of devices ([api.md](api.md)). The web page (`apps/web`) is written as one of them, but the installed app doesn't include it, and it hasn't been run since the fork.
- Several Macs can be linked with each other (`crates/inbox-server/src/mesh`, keys and invitations in `crates/inbox-mesh`). The app can then read through another Mac, and normally only one of them fetches each account. Each Mac still runs its own engine.
- A server for Linux without a screen or the desktop app: `inboxctl serve`, with an installer ([packaging.md](packaging.md), "Headless Linux server"). It comes from Crypt. As far as we know, it hasn't been built or run for Aplos yet, and its installer downloads Crypt.

**What's missing**

1. That Linux server as our own: built, run and tested as Aplos Mail, with an installer that installs Aplos, not Crypt.
2. A safer place for mail passwords on a computer without a keychain. Today, on Linux, they can be kept there in unencrypted files: other ordinary users can't read them, but root, any program running as that user and anyone with an unencrypted backup can.
3. The Mac app as nothing but a client of a service somewhere else: choosing it, moving accounts there, and no engine of its own on the Mac. Linked Macs already do part of this, so build on that.
4. Backing up a server and moving it to another computer in a command or two. The inherited installer already sets one up and updates it that way.
5. Security. This computer holds all your mail and is always reachable: who can get in, and what would they find?
6. The other clients: an iPhone app, notifications on it (the service can't send any yet), and the web page built, run and tested as Aplos.

**Open questions**

- Does the Mac app keep a copy of the mail for working offline, or only what it has shown?
- How should a client reach the server by default: a private network, a tunnel, or an address of its own? The service has a start on each, with limits: a phone's first connection needs the tunnel or an HTTPS proxy ([api.md](api.md), "What a phone cannot do").
- Is it one person's server, or can a family share one?
- What happens to drafts and emails waiting to be sent when the server can't be reached?

**Rules for today's work**

- Put new features behind the service's API, so that every client can have them.
- Don't tie the service to a window, a screen or a Mac without need. If there's no plain way around it, note it here.
- In new code and docs about a phone and the service, don't assume that the service runs on a Mac: call it "the Aplos server". Text in the app follows [style.md](style.md), where "the server" is the account's mail server. Don't rename what is there.
