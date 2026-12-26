# Connecting an iPhone: who could do what, and what comes next

How it works and the calls: [api.md](api.md), "Connecting a phone from the app". The first way is Tailscale, through Aplos's own private entrance.

## Who could do what

| Who | What they can do | What stops them |
| --- | --- | --- |
| Somebody who photographs the code | Ask once, within five minutes, and only from inside the person's Tailscale network | The person sees another device's name and digits that their own phone doesn't show. Without a yes, nothing is given. The person's own phone then hears that the code was used. Both sides fix what they add to the digits before either can know them, so they can't be made to match, except by a guess of one in a million |
| Another device in the same Tailscale network | See that something answers at the port, while a phone is connected or a code is shown, and for up to 30 days after a phone was disconnected, until it has heard so | No code and no key: `401` or `404`, and no name, address or mail |
| Somebody on the internet | Nothing | The entrance is on the Tailscale address alone, never on every address |
| Somebody with the unlocked phone | Read and send mail, like the person | Disconnect that phone on the Mac: its open connection ends within a second, and its key is out for good. The mail that phone had already copied is taken off once it reaches the Mac and hears that it is out; a phone kept offline keeps it. A phone can't disconnect others, make codes, read the password or change these settings |
| Somebody with a copy of the phone's storage | Nothing lasting | The key is made in the iPhone's Secure Enclave and doesn't leave it |
| Tailscale, the company | See which devices there are and when they talk | The mail is encrypted twice: by Tailscale, and by Aplos to the Mac's own key |
| Somebody who takes over the person's Tailscale account | Add a device, and reach the entrance | Still no code and no key |
| Another program that runs as the person on the Mac | Everything | It can read the profile's files, as today. This doesn't change that |

The code, the digits and what a phone waits with are never written to a file or the log. No certificate is asked for, so the Mac's name isn't added to the public list of certificates. What is there from before stays.

## What the phone has to keep to

The six digits are only worth something if the phone does its part:

- It speaks to nobody but the key in the code it scanned.
- It sends what its nonce comes to first, and shows the nonce only once it has the Mac's.
- **One scan, one asking.** Each scan performs one pairing attempt with a committed nonce; retries require a new scan.
- When the answer to `open` is lost, it asks `wait`, and doesn't open again.
- It takes everything off only on the word `removed`, asked twice. On any other `401`, asked twice, it may sign out and take off what can be fetched again. Drafts, what waits to be sent and spoken words stay, and it says how many emails are waiting.

## The phone that is connected today (the script's way)

It has a web address served by Tailscale on a port of its own, and a session with a key. **None of that is changed by the update:** the address, the allowed name and the session stay, and the phone goes on working.

1. The page lists it with `old_way`. It can be used and disconnected like any other.
2. The person connects it anew, when they like, with the new code. The phone makes a new key, so it is in the list twice for a moment: the old entry and the new one.
3. When the new one has read mail, the Mac asks whether to remove the old connection. Only after a yes, and in this order: sign out the old entry; take away the allowed name; and take away Tailscale's entry on that port, only if it leads to exactly this service. Any other Tailscale serve entries stay untouched.
4. Without a yes, everything stays.

Step 3 is `DELETE /api/phone/old_way`. It is refused until a phone connected the new way has signed in by its key, so nobody is locked out, and it takes exactly the devices the person was shown. A browser that signed in at the same address goes with it, and has to be named in the question. When Tailscale doesn't take its entry away (`address_gone` false), the entry leads to nothing: the name isn't answered to any more.

An idea for later: a phone that is connected the old way can ask the Mac for its key and its private address over the connection it has already checked. It could then move over by itself, without a new code. Its drafts and waiting changes hang on the old address, so they would have to move in the same step, or be lost.

## The Mac's key in the keychain (not part of this change; it needs the person's yes)

Today the Mac's key (`mesh-key`) and the service's password (`service-auth.json`) are files that only the person's account can read. The key file is bound to the computer: a copy on another Mac is refused.

What moving the key has to get right:

- **Going back to an older version.** An older version looks for the file. Without it, the list is there and the key isn't, so it says `unreadable`, and every phone and Mac has to be connected again. So: one version that reads both and writes both, and only a later one that takes the file away.
- **Macs that are linked.** The key is the Mac's name to the others. It has to be moved, never made again.
- **A question out of nowhere.** The service runs without a window. A keychain item made by the app opens without a question only for programs signed the same way. A build signed otherwise would bring up a question, or fail. So: read without asking (no question allowed), and when that fails, go on with the file and say so in the app.
- **A locked keychain** after a restart, before the person has signed in: the service has to wait and try again, not make a new key.

What it would gain is small: a program that runs as the person can't read the key from a file any more, but the mail itself is still in files. It helps most against a copied backup, and there the key is already refused on another Mac. So it is worth doing, but not urgent.

## A Mac that sleeps

An app can't keep a Mac awake when its lid is closed; Apple allows a delay at most. The page says what it can know beforehand: a laptop, on battery, and whether closing the lid puts it to sleep. `keep_awake` only stops the Mac from falling asleep by itself, only while it is plugged in and a phone is connected, and it is off at first. An always-on server ([vision.md](vision.md)) is the real answer.

## Kept open for later

- **The same Wi-Fi:** the entrance can already listen there (`reach.lan`, off), and the link takes several addresses. Missing: finding the Mac again when its address changes, and the iPhone's question about the local network.
- **An always-on server:** the link names a key and addresses, not a Mac.
