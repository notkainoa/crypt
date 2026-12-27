#!/usr/bin/env python3
"""A mail server that misbehaves on request, on top of mailserver.py.

A test starts it, reads one JSON line (the ports and the certificate), then writes one JSON
command a line to its stdin and reads one JSON answer a line from its stdout. Closing stdin ends
it. Everything random comes from --seed, so a run can be played again.

Commands (every answer has "ok"):
  {"do":"chaos", "drop_before":p, "drop_after":p, "cut":p, "stall":p, "stall_ms":n, "slow_ms":n,
   "busy":p, "bye":p, "smtp_drop_before":p, "smtp_drop_after":p}
      Chances per command, 0 to 1; those left out are 0. "drop_before": the connection goes and
      the command was not done. "drop_after": it was done, and the answer is lost. "cut": it was
      done, and the answer stops part way. "stall": silence for stall_ms, then the connection
      goes. "busy": NO [UNAVAILABLE]. "bye": BYE, then the connection goes.
  {"do":"calm"}                     every fault above off
  {"do":"login", "as":"gmail-app-password" | ... | null}
                                    LOGIN is refused in that provider's words; null: normal.
                                    "once_after_ms": only the next one, and so long after it
  {"do":"quirk", "refuse":[folder], "read_only":[folder], "unlisted":[folder], "list_extra":[line],
   "one_list":n}
      "refuse": EXAMINE and SELECT say NO. "unlisted": left out of LIST though it is there, for
      the next n LISTs ("one_list", 0 for always). "list_extra": extra untagged LIST lines, as
      Latin-1 text. "read_only": SELECT says READ-ONLY. Replaces the quirks set before.
  {"do":"others", "user":u, "n":n}  n random changes, as another device makes them
  {"do":"deliver", "user":u, "n":n} n new messages in INBOX
  {"do":"put", "user":u, "in":folder, "raw":text}  this very message, by another device
                                    ("{now}" in it: the date of this moment; "ago": it came
                                    so many seconds earlier)
  {"do":"take", "user":u, "in":folder, "mid":id}  the message with this Message-ID goes from there,
                                    by another device (none there: nothing)
  {"do":"read", "user":u, "in":folder, "mid":id}  the message with this Message-ID is read there,
                                    by another device
  {"do":"mark", "user":u, "in":folder, "seen":bool}  the newest message there, by another device
  {"do":"silent", "user":u, "in":folder}  the read mark of the newest message there turns, and
                                    nothing says that it changed
  {"do":"swap", "user":u}           the oldest message in INBOX deleted, a new one delivered
  {"do":"folder", "user":u, "make":name} / "drop":name / "validity":name
                                    / "rename":[old, new]; "make" with "use":["\\Sent"], what it is for
  {"do":"dump", "user":u}           every folder: its UIDVALIDITY and [uid, seen, flagged, Message-ID];
                                    and of the messages made here, those "lost" (no other device
                                    deleted them), "doubled", and "cut_and_changed": twice for the one
                                    reason that is known (class Cut)
  {"do":"smtp", "reject":line|null} what SMTP answers to every message ("451 4.3.0 Try later")
  {"do":"smtp", "own":[address]}    any other From is refused in iCloud's words
  {"do":"smtp", "sends_as":address}  every message is taken, and its copy in Sent is from that address
  {"do":"smtp", "file_as":address}  the next message is taken, filed in Sent from that address,
                                    and the connection goes before the answer
  {"do":"smtp", "new_id":true, "late":bool}  the next message is taken, its copy in Sent gets a
                                    Message-ID of the server's own, and the connection goes before
                                    the answer. "late": the copy only comes with
                                    {"do":"file", "words":[old, new]}, with other words if some are given.
                                    "twice": two copies at once, both with the Message-ID it was sent with
  {"do":"hold", "asked":regex, "after":regex, "in":folder, "user":u, "seen":bool}
                                    the answer to the next command like this (its name and words) in
                                    that folder is made now and kept back, on its connection alone,
                                    ("after": only where the command before it there was like this)
                                    until {"do":"let_go"}. "seen": another device has just read
                                    the newest message there, which is the news in that answer
  {"do":"deny", "asked":regex, "says":text}   NO to every command like this, in these words; null: to none
  {"do":"copy_one_less"}            the next COPY of several leaves the last one out, and says that
                                    it copied them all
  {"do":"mark_deleted", "user":u, "in":folder, "n":n}   another program only marks the newest n there
  {"do":"tidy", "user":u, "in":folder}  another program takes away what is marked deleted there
  {"do":"same_name", "mailbox":path, "account":id, "name":name}
                                    in the closed mailbox of the app: this account's name from now on
  {"do":"next", "asked":regex, "how":"busy"|"warn"|"lose"|"lose_marked"|"lose_twice"|"lose_dropped"|"cut", "times":n,
   "then":[asked, how, n]}
                                    the next n commands like this: NO [UNAVAILABLE], not done; or done,
                                    with a warning ("* NO [UNAVAILABLE]") before the answer; or done, and
                                    the connection goes before the answer ("lose_marked": and another
                                    device marks the newest message in Archive as deleted; "lose_twice":
                                    copies it there once more; "lose_dropped": deletes Archive);
                                    "cut": the connection goes and it isn't done. "then": once those
                                    are through, these
  {"do":"sent"}                     what SMTP accepted: from, to, Message-ID
  {"do":"stats"}                    connections, commands by name, faults made, each sign-in,
                                    and how many each user has made ("users") and has "open",
                                    and who tried a "wrong" password
  {"do":"order"}                    the commands since this was last asked, each with its folder
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import contextlib
import json
import random
import re
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
from collections import Counter
from email.utils import formatdate
from pathlib import Path
from typing import Any

from mailserver import CutReply, MailServer, _find_openssl
from store import FLAG_FLAGGED, FLAG_SEEN

# What each provider's IMAP server answers to LOGIN. {t} is the command's tag.
REFUSALS = {
    "wrong-password": "{t} NO [AUTHENTICATIONFAILED] Authentication failed.\r\n",
    "gmail-wrong-password": "{t} NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)\r\n",
    "gmail-app-password": "{t} NO [ALERT] Application-specific password required: https://support.google.com/accounts/answer/185833 (Failure)\r\n",
    "gmail-web-sign-in": "* NO [WEBALERT https://accounts.google.com/signin/continue] Web login required.\r\n{t} NO [ALERT] Please log in via your web browser: https://support.google.com/mail/accounts/answer/78754 (Failure)\r\n",
    "gmail-imap-off": "{t} NO [ALERT] Your account is not enabled for IMAP use. Please visit your Gmail settings page and enable your account for IMAP access. (Failure)\r\n",
    "gmail-too-many": "{t} NO [ALERT] Too many simultaneous connections. (Failure)\r\n",
    "microsoft-blocked": "{t} NO LOGIN failed.\r\n",
    "busy": "{t} NO [UNAVAILABLE] Temporary authentication failure.\r\n",
}
CHANCES = ("drop_before", "drop_after", "cut", "stall", "busy", "bye", "smtp_drop_before", "smtp_drop_after")
# Never answered with a made-up NO: a refused LOGIN is its own test.
SIGNING_IN = {"CAPABILITY", "LOGIN", "AUTHENTICATE", "STARTTLS", "LOGOUT", "ID", "ENABLE"}


BEGAN = time.time()


class Cut:
    """A move on a server without MOVE, between its copy and the end of its original.

    A mail may be there twice for one reason alone: the connection went in between, and before the app came
    back another device moved or deleted the fresh copy, or changed a folder of the two (numbered anew,
    renamed, deleted). Then nobody can prove any more that the copy is the app's own. It copies again, or
    leaves both: twice rather than lost. Without that second change the next try has to finish the move, and
    a mail that is there twice is a fault.

    Or another device moved the original on once the copy was made: then there are two, whatever the app does
    ("moved_on"), also with no cut at all."""

    def __init__(self, mid: str, src: tuple[str, int, int], to: str, uid: int, conn: Any) -> None:
        self.mid, self.src, self.to, self.uid, self.conn = mid, src, to, uid, conn
        self.over = self.again = False  # The original is gone; copied anew.
        self.changed = self.late = self.looked = self.moved_on = False


class Cuts:
    def __init__(self) -> None:
        self.all: list[Cut] = []

    @staticmethod
    def _numbers(said: str) -> list[int]:
        out: list[int] = []
        for part in said.split(","):
            a, _, b = part.partition(":")
            if a.isdigit() and (b or a).isdigit():
                out += range(int(a), int(b or a) + 1)
        return out

    @staticmethod
    def _folder(conn: Any, name: str) -> Any:
        return conn.server.store.ensure_user(conn.user).get_folder(name)

    def _of(self, conn: Any) -> list[Cut]:
        """The open moves out of the folder this connection has open, as it is numbered now."""
        box = self._folder(conn, conn.selected) if getattr(conn, "selected", None) else None
        return [c for c in self.all if box and not c.over and not c.again and c.src[:2] == (conn.selected, box.uidvalidity)]

    def asked(self, conn: Any, name: str) -> None:
        """The app looks at the original again, or goes on with it: what was changed till now counts."""
        if name not in ("UID FETCH", "UID STORE", "UID COPY", "UID EXPUNGE") or not conn.words:
            return
        if name == "UID FETCH":
            conn.at = conn.words[0]
            if not conn.at.isdigit():
                return
        uids = set(self._numbers(conn.words[0]))
        for c in self._of(conn):
            if c.src[2] in uids:
                c.changed, c.late, c.looked = c.changed or c.late, False, False

    def done(self, conn: Any, name: str, data: bytes) -> None:
        """Done on the server, whether or not the app hears of it."""
        if name == "UID COPY" and (m := re.search(rb"\[COPYUID \d+ (\S+) (\S+)\]", data)):
            to = conn.words[-1]
            here, there = self._folder(conn, conn.selected), self._folder(conn, to)
            mids = {x.uid: x.message_id(conn.user).strip().strip("<>") for x in there.messages}
            old, new = self._numbers(m[1].decode()), self._numbers(m[2].decode())
            for c in self._of(conn):
                c.again |= c.src[2] in old
            self.all += [Cut(mids.get(n, ""), (conn.selected, here.uidvalidity, o), to, n, conn) for o, n in zip(old, new)]
        elif name == "UID EXPUNGE" and b" OK" in data:
            uids = set(self._numbers(conn.words[0]))
            for c in self._of(conn):
                c.over |= c.src[2] in uids

    def heard(self, conn: Any, name: str) -> None:
        """It has heard what is in the other folder: what is changed from now on is no excuse, unless it asks again."""
        if name == "UID SEARCH" and re.fullmatch(r"UID \d+:\*", " ".join(conn.words)):
            for c in self.all:
                if c.conn is not conn and c.to == conn.selected and getattr(conn, "at", "") == str(c.src[2]):
                    c.looked = True

    def changed(self, folder: str, uid: int | None = None) -> None:
        """Another device moves or deletes that message, or (None) does something to the whole folder."""
        for c in self.all:
            if c.over or c.again:
                continue
            if folder == c.src[0] and uid == c.src[2]:
                c.moved_on = True
            elif folder == c.src[0] and uid is None:
                # (Whenever it was: the app doesn't find the original by its number any more.)
                c.changed = True
            elif folder == c.to and uid in (None, c.uid):
                if c.looked:
                    c.late = True
                else:
                    c.changed = True

    def count(self) -> list[int]:
        """Moves cut off between the two and not finished as they were, and those with a change before the next look."""
        return [sum(not c.over for c in self.all), sum(c.moved_on or c.changed and not c.over for c in self.all)]

    def allowed(self) -> Counter[str]:
        return Counter(c.mid for c in self.all if c.moved_on or c.changed and not c.over)


class Chaos:
    """mailserver.py's hook: one place every command and every answer passes."""

    def __init__(self, seed: int) -> None:
        # Two streams, so faults (which follow the client's timing) don't change what the other
        # device does.
        self.faults = random.Random(seed)
        self.others = random.Random(seed ^ 0x5EED)
        self.p: dict[str, float] = {}
        self.login: str | None = None
        self.login_late: float | None = None
        self.refuse: set[str] = set()
        self.read_only: set[str] = set()
        self.order: list[str] = []
        self.unlisted: set[str] = set()
        self.lists_left = 0
        self.list_extra: list[str] = []
        # The next message SMTP takes: filed in Sent under this sender, its answer lost.
        self.file_as: str | None = None
        # Every one: from this address, as Gmail does with a From it doesn't know.
        self.sends_as: str | None = None
        # The next one: filed under a Message-ID of the server's own, at once or when told ("late").
        self.new_id = ""
        self.late: list[tuple[str, bytes]] = []
        self.deny: str | None = None
        self.deny_says = ""
        # The next COPY of several says more than it did.
        self.copy_less = False
        self.next: tuple[str, str] = ("", "")
        self.next_left = 0
        self.then: list[Any] | None = None
        # One answer kept back, as it was when it was asked for.
        self.hold: tuple[str, str, str] | None = None
        # A folder whose messages can't be read whole.
        self.unread: str | None = None
        self.gone = asyncio.Event()
        self.made: Counter[str] = Counter()
        self.cuts = Cuts()
        # Each sign-in: when, how much was asked on it, until when, and the last of it.
        self.signed_in: list[dict[str, Any]] = []
        self.conns: list[tuple[str, Any]] = []
        self.wrong: list[str] = []

    def hit(self, name: str) -> bool:
        chance = self.p.get(name, 0.0)
        if chance and self.faults.random() < chance:
            self.made[name] += 1
            return True
        return False

    async def on_command(self, conn: Any, tag: str, name: str, args: Any) -> Any:
        conn.now = name
        conn.words = [self._name(a) for a in args] if isinstance(args, list) else []
        self.cuts.asked(conn, name)
        if name in ("LOGIN", "AUTHENTICATE"):
            conn.who = {"at": round(time.time() - BEGAN, 2), "asked": 0, "last": ""}
            self.signed_in.append(conn.who)
            self.conns.append((self._name(args[0]) if args else "", conn))
            if name == "LOGIN" and len(args) > 1 and self._name(args[1]) != "app-pass-1234":
                self.wrong.append(self._name(args[0]))
        elif getattr(conn, "who", None):
            words = " ".join(self._name(a) for a in args) if isinstance(args, list) else ""
            conn.who.update(asked=conn.who["asked"] + 1, until=round(time.time() - BEGAN, 2), last=f"{name} {words}"[:90])
        if name == "AUTHENTICATE" and "XOAUTH2" in self._name(args[0]).upper():
            # As Microsoft's: whoever a token names is let in.
            who = base64.b64decode(self._name(args[1])).decode().split("\x01")[0].removeprefix("user=")
            conn._finish_login(who.lower())
            return f"{tag} OK Signed in\r\n".encode()
        conn.before = getattr(conn, "asked", "")
        conn.asked = f"{name} " + " ".join(self._name(a) for a in args) if isinstance(args, list) else name
        self.order.append(f"{getattr(conn, 'selected', None) or '-'}: {conn.asked}"[:120])
        if self.p.get("slow_ms"):
            await asyncio.sleep(self.p["slow_ms"] / 1000)
        if conn.protocol == "smtp":
            if self.hold is not None and self.hold[1] == "smtp" and re.search(self.hold[0], getattr(conn, "asked", "")):
                self.hold = None
                self.made["held"] += 1
                await self.gone.wait()
            return False if self.hit("smtp_drop_before") else None
        if name == "LOGIN" and self.login is not None:
            said = REFUSALS[self.login].format(t=tag).encode()
            self.made["login:" + self.login] += 1
            if self.login_late is not None:
                late, self.login, self.login_late = self.login_late, None, None
                await asyncio.sleep(late)
            return said
        if self.login is not None and name not in SIGNING_IN:
            return False  # A password no longer taken ends what was signed in with it.
        if name in ("EXAMINE", "SELECT") and args and self._name(args[0]) in self.refuse:
            self.made["refused folder"] += 1
            return f"{tag} NO [NOPERM] Permission denied\r\n".encode()
        conn.lose = conn.warn = False
        if self.next_left and re.search(self.next[0], conn.asked):
            self.next_left -= 1
            self.made["next"] += 1
            how = self.next[1]
            if not self.next_left and self.then:
                (*self.next, self.next_left), self.then = self.then, None
            if how == "cut":
                return False
            if how == "busy":
                return f"{tag} NO [UNAVAILABLE] Server busy, try again later\r\n".encode()
            conn.lose, conn.warn, conn.marks = how.startswith("lose"), how == "warn", how
        if self.deny is not None and re.search(self.deny, conn.asked):
            self.made["denied"] += 1
            return f"{tag} NO {self.deny_says}\r\n".encode()
        if self.unread and getattr(conn, "selected", None) == self.unread and "PEEK[]" in conn.asked.replace(" ", ""):
            self.made["unread"] += 1
            return f"{tag} NO [SERVERBUG] Can't read it\r\n".encode()
        if self.hit("stall"):
            await asyncio.sleep(self.p.get("stall_ms", 1000) / 1000)
            return False
        if self.hit("drop_before"):
            return False
        if self.hit("bye"):
            return CutReply(b"* BYE Server shutting down\r\n")
        if name not in SIGNING_IN and self.hit("busy"):
            return f"{tag} NO [UNAVAILABLE] Server busy, try again later\r\n".encode()
        return None

    async def on_reply(self, conn: Any, data: bytes) -> Any:
        self.cuts.done(conn, getattr(conn, "now", ""), data)
        reply = await self._reply(conn, data)
        if reply is not False and not isinstance(reply, CutReply):
            self.cuts.heard(conn, getattr(conn, "now", ""))
        return reply

    async def _reply(self, conn: Any, data: bytes) -> Any:
        name = getattr(conn, "now", "")
        if conn.protocol == "smtp":
            if self.file_as and data.startswith(b"250 2.0.0 OK queued"):
                self._file(conn.server.store)
                return False
            if self.sends_as and data.startswith(b"250 2.0.0 OK queued"):
                self.file_as = self.sends_as
                self._file(conn.server.store)
                return None
            if self.new_id and data.startswith(b"250 2.0.0 OK queued"):
                self._renamed(conn.server.store)
                return False
            return False if self.hit("smtp_drop_after") else None
        if self.hold is not None and not data.startswith(b"+ ") and conn.selected == self.hold[1] and re.search(self.hold[0], getattr(conn, "asked", "")) and re.search(self.hold[2], getattr(conn, "before", "")):
            self.hold = None
            self.made["held"] += 1
            await self.gone.wait()
        if getattr(conn, "lose", False):
            store = conn.server.store
            if conn.marks == "lose_dropped":
                store.delete_folder(conn.user, "Archive")
            elif conn.marks != "lose":
                newest = store.ensure_user(conn.user).get_folder("Archive").messages[-1].uid
                if conn.marks == "lose_twice":
                    store.copy_messages(conn.user, "Archive", "Archive", [newest])
                else:
                    store.flag_message(conn.user, "Archive", newest, add=["\\Deleted"])
            return False
        if getattr(conn, "warn", False):
            data = b"* NO [UNAVAILABLE] Busy, try again later\r\n" + data
        if name == "LIST":
            data = self._list(data)
        if self.copy_less and name == "UID COPY" and (m := re.search(rb"(\[COPYUID \d+ \S*[,:]\S* )(\d+)([,:])(\d+)\]", data)):
            self.copy_less = False
            self.made["copied one less"] += 1
            first, last = int(m[2]), int(m[4])
            conn.server.store.remove_message(conn.user, conn.asked.split()[-1], last)
            data = data.replace(m[0], m[1] + (b"%d:%d" % (first, last - 1) if last - 1 > first else b"%d" % first) + b"]")
        if name == "SELECT" and conn.selected in self.read_only:
            data = data.replace(b"[READ-WRITE]", b"[READ-ONLY]")
        # "+" asks for the rest of a command: nothing has been done yet.
        if name in SIGNING_IN or name == "IDLE" or data.startswith(b"+ "):
            return data
        if self.hit("drop_after"):
            return False
        if len(data) > 8 and self.hit("cut"):
            return CutReply(data[: self.faults.randrange(1, len(data) - 1)])
        return data

    def _file(self, store: Any) -> None:
        sent = store.sent_log[-1]
        to = sent["delivered_to"][0]
        raw = store.ensure_user(to).folders["INBOX"].messages[-1].raw_bytes(to)
        raw = re.sub(rb"(?im)^From:.*(\r?\n[ \t].*)*", f"From: {self.file_as}".encode(), raw, count=1)
        store.add_message(self.sends_as or sent["from"].strip("<>"), "Sent", raw, flags=["\\Seen"])
        self.file_as = None
        self.made["filed as another"] += 1

    def _renamed(self, store: Any) -> None:
        sent = store.sent_log[-1]
        to = sent["delivered_to"][0]
        raw = store.ensure_user(to).folders["INBOX"].messages[-1].raw_bytes(to)
        if self.new_id != "twice":
            raw = re.sub(rb"(?im)^Message-ID:.*(\r?\n[ \t].*)*", b"Message-ID: <own-%d@host.example>" % len(store.sent_log), raw, count=1)
        self.late.append((sent["from"].strip("<>"), raw))
        for _ in range({"late": 0, "now": 1, "twice": 2}[self.new_id]):
            self.file(store)
        self.new_id = ""
        self.made["filed under another id"] += 1

    def file(self, store: Any, words: Any = None) -> None:
        for user, raw in self.late:
            if words:
                assert words[0].encode() in raw, raw
                raw = raw.replace(words[0].encode(), words[1].encode())
            store.add_message(user, "Sent", raw, flags=["\\Seen"])

    @staticmethod
    def _name(token: Any) -> str:
        value = getattr(token, "value", token)
        return value.decode("utf-8", "replace") if isinstance(value, bytes) else str(value)

    def _list(self, data: bytes) -> bytes:
        lines = data.split(b"\r\n")
        if self.unlisted:
            ends = {(f'"{n}"').encode() for n in self.unlisted} | {f" {n}".encode() for n in self.unlisted}
            lines = [line for line in lines if not (line.startswith(b"* LIST") and any(line.endswith(e) for e in ends))]
            self.made["short list"] += 1
            if self.lists_left:
                self.lists_left -= 1
                if not self.lists_left:
                    self.unlisted = set()
        extra = [line.encode("latin-1") for line in self.list_extra]
        return b"\r\n".join(extra + lines)


class Driver:
    def __init__(self, server: MailServer, chaos: Chaos) -> None:
        self.server, self.chaos, self.count = server, chaos, 0
        # The Message-IDs made here that nothing but the client could have lost.
        self.alive: set[str] = set()

    def _new(self, folder: str, user: str, seen: bool = False) -> None:
        self.count += 1
        n = self.count
        raw = (
            f"From: Sender {n % 7} <sender{n % 7}@shop.example>\r\nTo: {user}\r\nSubject: Message {n}\r\n"
            f"Message-ID: <chaos-{n}@shop.example>\r\nDate: Wed, 23 Dec 2026 12:00:00 +0000\r\n"
            f"MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nBody of message {n}.\r\n"
        ).encode()
        self.server.store.add_message(user, folder, raw, flags=["\\Seen"] if seen else [], ts=int(time.time()))
        self.alive.add(f"chaos-{n}@shop.example")

    def _mid(self, message: Any, user: str) -> str:
        return message.message_id(user).strip().strip("<>")

    def _whole(self, user: str) -> dict[str, list[str]]:
        """What the mailbox as a whole lost, and what it has twice."""
        have = Counter(self._mid(m, user) for f in self.server.store.list_folders(user) for m in f.messages)
        known = self.chaos.cuts.allowed()
        twice = {m: n for m, n in have.items() if n > 1 and m in self.alive}
        return {"lost": sorted(self.alive - set(have)), "doubled": sorted(m for m, n in twice.items() if n > 1 + known[m]),
                "cut_and_changed": sorted(m for m, n in twice.items() if n <= 1 + known[m]), "cuts": self.chaos.cuts.count()}

    def _other(self, user: str) -> str:
        """One change by another device."""
        r, store = self.chaos.others, self.server.store
        folders = [f for f in store.list_folders(user) if f.name not in ("Sent", "Drafts")]
        full = [f for f in folders if f.messages]
        what = r.choices(["new", "read", "star", "move", "delete", "validity", "folder"], [30, 25, 12, 20, 10, 1, 2])[0]
        if what == "new" or not full:
            self._new("INBOX", user)
            return "new"
        if what == "folder":
            made = [f.name for f in folders if f.name.startswith("Made ")]
            pick = r.random()
            if made and pick < 0.3:
                name = r.choice(made)
                self.chaos.cuts.changed(name)
                self.alive -= {self._mid(m, user) for f in folders if f.name == name for m in f.messages}
                store.delete_folder(user, name)
            elif made and pick < 0.6:
                name = r.choice(made)
                self.chaos.cuts.changed(name)
                store.rename_folder(user, name, f"Made {r.randrange(10_000)}")
            elif len(made) < 6:
                name = f"Made {r.randrange(10_000)}"
                if store.ensure_user(user).resolve_folder_name(name) is None:
                    store.create_folder(user, name)
            return what
        folder = r.choice(full)
        if what == "validity":
            self.chaos.cuts.changed(folder.name)
            store.set_uidvalidity(user, folder.name)
            return what
        message = r.choice(folder.messages)
        if what in ("move", "delete"):
            self.chaos.cuts.changed(folder.name, message.uid)
        if what in ("read", "star"):
            flag, mask = ("\\Seen", FLAG_SEEN) if what == "read" else ("\\Flagged", FLAG_FLAGGED)
            on = bool(message.flags_mask & mask)
            store.flag_message(user, folder.name, message.uid, **({"remove": [flag]} if on else {"add": [flag]}))
        elif what == "move":
            store.move_message(user, folder.name, r.choice([f for f in folders if f is not folder]).name, message.uid)
        else:
            self.alive.discard(self._mid(message, user))
            store.remove_message(user, folder.name, message.uid)
        return what

    def answer(self, c: dict[str, Any]) -> dict[str, Any]:
        what, user, store = c.get("do"), c.get("user", ""), self.server.store
        if what == "chaos":
            unknown = set(c) - set(CHANCES) - {"do", "stall_ms", "slow_ms"}
            if unknown:
                raise ValueError(f"unknown faults: {sorted(unknown)}")
            self.chaos.p = {k: float(v) for k, v in c.items() if k != "do"}
        elif what == "calm":
            self.chaos.p = {}
        elif what == "login":
            if c.get("as") is not None and c["as"] not in REFUSALS:
                raise ValueError(f"unknown refusal: {c['as']}")
            self.chaos.login = c.get("as")
            self.chaos.login_late = c["once_after_ms"] / 1000 if "once_after_ms" in c else None
        elif what == "quirk":
            self.chaos.refuse = set(c.get("refuse", []))
            self.chaos.read_only = set(c.get("read_only", []))
            self.chaos.unlisted = set(c.get("unlisted", []))
            self.chaos.lists_left = int(c.get("one_list", 0))
            self.chaos.list_extra = list(c.get("list_extra", []))
        elif what == "others":
            return {"did": Counter(self._other(user) for _ in range(int(c.get("n", 1))))}
        elif what == "deliver":
            for _ in range(int(c.get("n", 1))):
                self._new("INBOX", user, bool(c.get("seen")))
        elif what == "put":
            raw = c["raw"].replace("{now}", formatdate())
            store.add_message(user, c["in"], raw.encode(), flags=[], ts=int(time.time()) - c.get("ago", 0))
        elif what == "take":
            for m in list(store.ensure_user(user).get_folder(c["in"]).messages):
                if m.message_id(user).strip("<>") == c["mid"]:
                    store.remove_message(user, c["in"], m.uid)
        elif what == "send_draft":
            # Another program sends the newest of Drafts as it stands: into Sent, gone from Drafts.
            m = store.ensure_user(user).folders["Drafts"].messages[-1]
            raw = m.raw_bytes(user)
            if c.get("marks"):
                # It only marks the draft deleted, and tidies up some other time.
                store.flag_message(user, "Drafts", m.uid, add=["\\Deleted"])
            else:
                store.remove_message(user, "Drafts", m.uid)
            for was, now in c.get("changed", []):
                assert was.encode() in raw, was
                raw = raw.replace(was.encode(), now.encode())
            store.add_message(user, "Sent", raw, ts=int(time.time()))
        elif what == "read":
            for m in list(store.ensure_user(user).get_folder(c["in"]).messages):
                if m.message_id(user).strip("<>") == c["mid"]:
                    store.flag_message(user, c["in"], m.uid, add=["\\Seen"])
        elif what == "mark":
            uid = store.ensure_user(user).get_folder(c["in"]).messages[-1].uid
            store.flag_message(user, c["in"], uid, **({"add": ["\\Seen"]} if c.get("seen") else {"remove": ["\\Seen"]}))
        elif what == "silent":
            m = store.ensure_user(user).get_folder(c["in"]).messages[-1]
            m.flags_mask ^= FLAG_SEEN
        elif what == "swap":
            first = store.ensure_user(user).folders["INBOX"].messages[0]
            self.alive.discard(self._mid(first, user))
            store.remove_message(user, "INBOX", first.uid)
            self._new("INBOX", user)
        elif what == "folder":
            if "make" in c:
                store.create_folder(user, c["make"], tuple(c.get("use", ())))
            elif "drop" in c:
                store.delete_folder(user, c["drop"])
            elif "rename" in c:
                store.rename_folder(user, *c["rename"])
            else:
                store.set_uidvalidity(user, c["validity"])
        elif what == "dump":
            return {
                **self._whole(user),
                "folders": {
                    f.name: {
                        "validity": f.uidvalidity,
                        "messages": [
                            [m.uid, bool(m.flags_mask & FLAG_SEEN), bool(m.flags_mask & FLAG_FLAGGED), m.message_id(user)]
                            for m in f.messages
                        ],
                    }
                    for f in store.list_folders(user)
                }
            }
        elif what == "smtp":
            self.server.fault.smtp_reject = c.get("reject")
            self.server.fault.smtp_own = c.get("own")
            self.chaos.file_as = c.get("file_as")
            self.chaos.sends_as = c.get("sends_as")
            self.chaos.new_id = "twice" if c.get("twice") else "" if not c.get("new_id") else "late" if c.get("late") else "now"
        elif what == "deny":
            self.chaos.deny, self.chaos.deny_says = c.get("asked"), c.get("says", "[CANNOT] Not this one")
        elif what == "copy_one_less":
            self.chaos.copy_less = True
        elif what == "mark_deleted":
            for m in store.ensure_user(user).get_folder(c["in"]).messages[-c["n"]:]:
                store.flag_message(user, c["in"], m.uid, add=["\\Deleted"])
        elif what == "tidy":
            if store.ensure_user(user).get_folder(c["in"]):
                store.expunge_deleted(user, c["in"])
        elif what == "same_name":
            with contextlib.closing(sqlite3.connect(c["mailbox"])) as db, db:
                db.execute("UPDATE accounts SET name=? WHERE id=?", (c["name"], c["account"]))
        elif what == "next":
            self.chaos.next, self.chaos.then = (c["asked"], c["how"]), c.get("then")
            self.chaos.next_left = int(c.get("times", 1))
        elif what == "file":
            self.chaos.file(store, c.get("words"))
        elif what == "unread":
            self.chaos.unread = c.get("in")
        elif what == "hold":
            self.chaos.hold, self.chaos.gone = (c["asked"], c["in"], c.get("after", "")), asyncio.Event()
            if c.get("seen"):
                store.flag_message(user, c["in"], store.ensure_user(user).get_folder(c["in"]).messages[-1].uid, add=["\\Seen"])
        elif what == "let_go":
            self.chaos.gone.set()
        elif what == "sent":
            return {"sent": [{k: s[k] for k in ("from", "to", "message_id")} for s in store.sent_log]}
        elif what == "order":
            order, self.chaos.order = self.chaos.order, []
            return {"order": order}
        elif what == "stats":
            return {"stats": self.server.stats.to_dict(), "faults": self.chaos.made, "signed_in": self.chaos.signed_in,
                    "wrong": self.chaos.wrong,
                    "users": Counter(user for user, _ in self.chaos.conns),
                    "open": Counter(user for user, conn in self.chaos.conns if not conn.writer.is_closing())}
        else:
            raise ValueError(f"unknown command: {what}")
        return {}


def server_cert(state: Path) -> None:
    """A certificate the app takes: mailserver.py uses the one it finds. Its own says CA:TRUE, and
    rustls refuses a certificate authority's certificate as a server's."""
    if (state / "cert.pem").is_file():
        return
    state.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        [_find_openssl(), "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
         "-keyout", str(state / "key.pem"), "-out", str(state / "cert.pem"), "-days", "3650", "-subj", "/CN=localhost",
         "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1,IP:::1", "-addext", "basicConstraints=critical,CA:FALSE",
         "-addext", "keyUsage=critical,digitalSignature", "-addext", "extendedKeyUsage=serverAuth"],
        check=True, capture_output=True,
    )


async def run(args: argparse.Namespace) -> None:
    chaos = Chaos(args.seed)
    args.state = args.state or tempfile.mkdtemp(prefix="aplos-chaos-")
    server_cert(Path(args.state))
    server = MailServer(
        imap_tls_port=0, imap_starttls_port=0, smtp_tls_port=0, smtp_starttls_port=0, http_port=0,
        mail_mode=args.mail, seed=args.seed, state_dir=args.state, caps=args.caps, hook=chaos,
    )
    ports = await server.start()
    driver = Driver(server, chaos)
    lines: asyncio.Queue[str | None] = asyncio.Queue()
    loop = asyncio.get_running_loop()

    def read() -> None:
        for line in sys.stdin:
            loop.call_soon_threadsafe(lines.put_nowait, line)
        loop.call_soon_threadsafe(lines.put_nowait, None)

    threading.Thread(target=read, daemon=True).start()
    print(json.dumps(ports), flush=True)
    while (line := await lines.get()) is not None:
        if not line.strip():
            continue
        try:
            answer = {"ok": True, **driver.answer(json.loads(line))}
        except Exception as e:  # noqa: BLE001 - the test shows it
            answer = {"ok": False, "error": f"{type(e).__name__}: {e}"}
        print(json.dumps(answer), flush=True)
    await server.stop()


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--seed", type=int, default=1)
    p.add_argument("--mail", default="small")
    p.add_argument("--state", default=None)
    p.add_argument("--caps", default=None)
    asyncio.run(run(p.parse_args()))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
