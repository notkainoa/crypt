# Notifications on the iPhone: the format

What the mail service (`crates/inbox-server/src/push*`) and the iPhone app (`mobile/ios`) agree on. Change both sides and the shared test vector together.

The service decides, encrypts and sends straight to Apple. It needs no window, no screen and nothing only macOS has. There is no server of ours in between. Deciding happens in one place for the browser's push and for Apple's; those two only carry.

## The phone asks (`PUT /api/push`, a signed-in device)

    {"apple":{"token":"<hex>","topic":"me.kainoa.aplos.ios","sandbox":true,"key":"<32 random bytes, base64url>"},
     "what":"needs_you" | "all" | "none",
     "codes":true, "show":"words" | "who" | "nothing", "badge":false, "muted":["<account id>"], "offset":-480}

- `apple` stands in place of the browser's `endpoint`; exactly one of the two is there.
- `key` is made on the phone and kept in the Keychain the app shares with its helper. Each Mac gets its own key for a phone, not one shared key per pairing. The phone sends the same registration again at each start and whenever the token changes.
- `codes` is login codes and sign-in links; `what: "none"` with it is those alone. `muted` are accounts that never notify.
- `sandbox` comes from the app's own provisioning profile (an app put on by Xcode is `true`).
- `GET /api/push` adds `"apple":{"on":true,"ready":true,"trouble":null}`. `ready` is false while the service has no push key; `trouble` is `"key"` when Apple refused the key or the service couldn't read it from the keychain, `"app"` when Apple refused the topic, or `"apart"` for a key-signed-in phone on a linked Mac while notifications pause because a linked Mac hasn't been in touch for over a day. A keychain miss (`"key"`) and `"apart"` are worked out when asked and never written into `push.json`; a stored trouble goes before a keychain miss, and that goes before `"apart"`. When Apple refuses the key or topic, the phone rests and is tried once a day and once after a restart (or at once on a new key, token or topic), keeping `trouble` until a push goes through and skipping mail that came while resting; when the keychain can't be read, it backs off (up to hourly) without asking the engine in between, and clears `"key"` on the next successful read.
- `DELETE /api/push` ends it. A phone that couldn't say so when it was signed out has no session any more, and keeps none. It says it later with `POST /api/push/stop` `{"stop":"<word>"}`, open to everybody and always answered `204` (requests carrying an `Origin` header get `403`, and misses slow down): base64url(HMAC-SHA256(key, `"aplos push stop 1\n"`)) ends the registration that has this key, and can do nothing else. A phone that is signed out hears nothing more within seconds.

## What Apple gets

`POST /3/device/<token>` on `api.push.apple.com`, or `api.sandbox.push.apple.com`.

| | Shown | Taken back |
|---|---|---|
| `apns-push-type` | `alert` | `background` |
| `apns-priority` | 10 | 5 |
| `apns-expiration` | a day from now, always | an hour from now |
| `apns-collapse-id` | the conversation's tag | none |

    {"aps":{"alert":{"title":"Aplos Mail","body":"New mail"},"sound":"default","mutable-content":1},"a":{"k":"<key id>","e":"<sealed>"}}
    {"aps":{"content-available":1},"a":{"k":"<key id>","e":"<sealed>"}}

Apple can see the service's internet address, whose developer account sends (every push is signed with the team ID), the phone, the time, that two notifications are about the same conversation (or are both summaries), and which pushes are silent, so roughly when mail is dealt with elsewhere. It can't see who, what, how many or which account. A mail and a login code look the same: kind, size and expiry, though in quiet hours only login codes come, so the hour itself can suggest one. Apple could deliver one again or not at all; it can't make one up or change it.

## Sealing

- `k`: the first 16 hex digits of SHA-256(`"aplos push key 1\n"` + key).
- The conversation's tag: the first 22 characters of base64url(HMAC-SHA256(key, `"aplos push tag 1\n"` + account + `"\n"` + conversation)). iOS uses it as the notification's identifier.
- `e`: base64url, no padding, of `0x01`, a 12-byte random nonce, and AES-256-GCM(key, nonce, plaintext) with its 16-byte tag. Additional data: `"aplos push 1\n"` + k.
- The plaintext is always 2,400 bytes: the JSON's length (2 bytes, big-endian), the JSON, zeros. Long words are cut on the service so that it fits.

## Inside

    {"v":1, "id":"<this push>", "kind":"mail" | "code" | "link" | "summary" | "gone", "sent":<ms>,
     "account":"<id>", "account_name":"Work", "conversation":"<id>", "message":"<id>", "date":<ms>,
     "from":"Hannah Okafor", "subject":"Alder signage proof", "preview":"Hey Jordan, ...",
     "code":"482913", "ends":<ms>,
     "count":7, "badge":3, "quiet":true, "gone":["<tag>", ...]}

- Fields that don't apply are left out. An unknown `kind` or a higher `v` shows the plain "New mail".
- `account_name` only with two accounts or more. `date` is the newest mail in the conversation the notification speaks for: an action never puts away anything newer.
- `domain`, with a login code only, and only where it is proven: the phone then shows it under the name, which is whatever its sender likes. This service doesn't send it yet: the Mac offers a code without asking for that proof, and so does the phone.
- `kind: "signed_out"` (silent): this phone was signed out on the person's own computer. It takes off what this key's notifications show, throws the key away and asks the service itself; that answer alone wipes mail and drafts. A reply that could never be sent stays. It is an extra that nobody may promise: iOS drops silent pushes, and never wakes an app that was swiped away. It is tried once; for that the service has the address and the key in memory alone.
- `show` decides what leaves the service at all. The iPhone sends its choice with every registration, starting with `words` (sender, subject and first words). `who`: `from` alone, and a login code itself. `nothing`: neither, and a code says only "Login code" and has no Copy. If a registration leaves `show` out, the service itself defaults to `nothing`.
- Mail about something hard (the app's own rule, `inbox_core::tender`, over the whole conversation; recognised in English only) never says more than `who`. Neither does one whose text isn't here yet. With `codes` off, any mail that has a code or is a sign-in mail also says no more than `who`.
- The phone keeps what its person chose beside the key, and shows the lesser of that and what comes: showing less counts at once, also while the service can't be told.
- `summary` (after sleep or quiet hours, or too many at once) carries `count` and opens Needs you. Its tag is that of an empty account and the conversation `summary`.
- `quiet`: shown without a sound.
- `gone`: tags to take off the phone. Each push carries the newest 40, so one that is lost does no harm. Pushes can overtake each other: only a notification whose own `sent` is earlier than this push's is taken off (the helper keeps `sent` in `userInfo`).
- `badge` only when the phone asked for it: how many are in Needs you.

## What decides

- Needs you and login codes. Nothing for mail with a scam warning, nor its code. Nothing already read, archived or put off. Nothing downloaded as old mail.
- What counts as a login code's mail is the Mac's own rule (`inbox_engine::announced`), and the code is the new mail's own `code_to_copy`, as on the Mac: read from all of the mail or not at all, never from its preview or from the row, which can still have the conversation's last one. Where it isn't there in time, the phone says "Login code" without it. A sign-in link's mail (`kind: "link"`) is told of by the same rule: who and the subject, never the link. A tap opens the mail, and the link is opened there or not at all.
- One for each conversation. The same mail never twice, also after a restart. New mail in a conversation told of less than a minute ago replaces it without a sound.
- Nothing the app itself has shown. The one sign of life is its answer, within three seconds, to a ping the service sent at least four seconds after the mail came (the app may keep its connection for three after it has left the screen), or after the mail was sorted into Needs you, for a phone that hears only of that. With a connection open and no such sign the service waits, at most until it closes the dead connection after a minute, and then sends. A login code waits seven seconds: better one that also stands in the open app than one that comes too late. More than five new ones at once, or more than one that is older than ten minutes when the service gets to it, become one summary, which makes a sound once in half an hour and otherwise only sets its number right; a code that has run out is never sent.
- Quiet hours hold everything but a code that was sent less than five minutes ago.
- An iPhone hears from the one Mac it is connected to; accounts that only another linked Mac fetches don't notify. Notifications for a phone that signs in by its key pause while a linked Mac hasn't been in touch for over a day (`trouble: "apart"`, only on a Mac linked to another Mac), and resume once the Macs meet again.

## One notification, not two

A phone is connected to one Aplos server at a time. Until the one before has heard the goodbye, its pushes are sealed with a key this phone has thrown away: the helper then shows them without a sound, a banner or a word ("New mail"), and the app takes them off.

## Taking back is a best effort

iOS lets a closed app take a notification off only when it wakes it for the silent push. It does that a few times an hour, and never after the person swiped the app away. Otherwise it goes with the next notification, or when the app is opened.

## What you need from Apple

- A paid Apple Developer membership.
- An APNs key file (`AuthKey_….p8`) created in your Apple Developer account under **Keys** (**Team Scoped**). Choose **Sandbox & Production** when Apple offers it so one key works for every build; if you choose a single environment, an iPhone app installed by cable from Xcode needs **Sandbox** and one from TestFlight or the App Store needs **Production** ([Apple's guide](https://developer.apple.com/documentation/usernotifications/establishing-a-token-based-connection-to-apns)).
- Give the key to the Mac service once with `inboxctl service push-key add AuthKey_….p8 TEAM_ID` (and take it away with `inboxctl service push-key remove --confirm`).
- The iPhone app signed by the same team with the Push Notifications capability.
- The Mac app signed so macOS grants access to its Keychain entry.

## The push key

A `.p8` from the person's Apple developer account, its key ID and team ID. `KeyPlace` in `push/key.rs` is the one place that stores it: the keychain on a Mac, a private file for a test profile, something else on a server later. It is never logged, answered, or written to `push.json`.
