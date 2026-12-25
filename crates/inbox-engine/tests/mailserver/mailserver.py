#!/usr/bin/env python3
"""Local IMAP + SMTP + HTTP control test server for Aplos Mail.

Standard library only (Python 3.14, asyncio).

Provides:
- IMAP4rev1 with implicit TLS (default 127.0.0.1:1993) and STARTTLS (127.0.0.1:1143)
- SMTP submission with implicit TLS (127.0.0.1:1465) and STARTTLS (127.0.0.1:1587)
- Plain HTTP JSON control API (127.0.0.1:1080)
- Optional async hook interface (on_connect / on_command / on_reply) for fault/chaos testing
- Importable in-process on free ports (port=0) and runnable from the command line
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import email
import email.utils
import ipaddress
import json
import os
import re
import shutil
import signal
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.parse
from dataclasses import dataclass, field
from datetime import date, datetime, timezone
from pathlib import Path
from typing import Any

# Ensure sibling imports work whether imported as module or run as script
_THIS_DIR = str(Path(__file__).resolve().parent)
if _THIS_DIR not in sys.path:
    sys.path.insert(0, _THIS_DIR)

from seed import (  # noqa: E402
    DEFAULT_SEED,
    FLAG_ANSWERED,
    FLAG_DELETED,
    FLAG_DRAFT,
    FLAG_FLAGGED,
    FLAG_SEEN,
    LazyLargeMessage,
    build_bulk_parts,
    bulk_meta,
)
from store import (  # noqa: E402
    FolderState,
    MailStore,
    MimePart,
    ParsedMessage,
    StoreEvent,
    StoredMessage,
    UserMailbox,
    decode_header_text,
    filter_header_fields,
    format_flags_list,
    parse_address_tuples,
    parse_flags,
    resolve_part,
)

# Re-export store symbols for callers importing from mailserver
__all__ = [
    "CutReply",
    "DropConnection",
    "DEFAULT_CAPS",
    "DEFAULT_PASSWORD",
    "MAIL_DOMAIN",
    "MAX_MESSAGE_SIZE",
    "FolderState",
    "MailServer",
    "MailStore",
    "ServerConnection",
    "StoredMessage",
    "ensure_cert",
]

MAIL_DOMAIN = "mail.test"
DEFAULT_PASSWORD = "app-pass-1234"
MAX_MESSAGE_SIZE = 25 * 1024 * 1024  # 25 MiB

DEFAULT_CAPS: tuple[str, ...] = (
    "IMAP4rev1",
    "IDLE",
    "UIDPLUS",
    "MOVE",
    "SPECIAL-USE",
    "NAMESPACE",
    "ID",
    "LITERAL+",
    "ENABLE",
    "CONDSTORE",
    "QRESYNC",
    "UNSELECT",
    "AUTH=PLAIN",
    "AUTH=LOGIN",
    "SASL-IR",
    f"APPENDLIMIT={MAX_MESSAGE_SIZE}",
)


# ---------------------------------------------------------------------------
# Hook exceptions / control sentinels
# ---------------------------------------------------------------------------


class DropConnection(Exception):
    """Raised by a hook or fault injector to drop the TCP connection immediately."""


class CutReply:
    """Returned by a hook from on_command/on_reply to send truncated bytes and then drop."""

    __slots__ = ("data",)

    def __init__(self, data: bytes) -> None:
        self.data = data


# ---------------------------------------------------------------------------
# Certificate management (openssl, generated once into --state)
# ---------------------------------------------------------------------------


def _find_openssl() -> str:
    candidates = [
        shutil.which("openssl"),
        r"C:\Program Files\Git\usr\bin\openssl.exe",
        r"C:\Program Files\Git\mingw64\bin\openssl.exe",
    ]
    for path in candidates:
        if path and os.path.isfile(path):
            return path
    raise RuntimeError(
        "openssl executable not found; install OpenSSL or Git for Windows"
    )


def ensure_cert(state_dir: str | Path) -> tuple[Path, Path]:
    """Ensure self-signed cert.pem and key.pem for localhost / 127.0.0.1 exist in state_dir."""
    sdir = Path(state_dir)
    sdir.mkdir(parents=True, exist_ok=True)
    cert_path = sdir / "cert.pem"
    key_path = sdir / "key.pem"
    if cert_path.is_file() and key_path.is_file():
        return cert_path, key_path

    openssl = _find_openssl()
    cmd = [
        openssl,
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
        "-keyout",
        str(key_path),
        "-out",
        str(cert_path),
        "-days",
        "3650",
        "-subj",
        "/CN=localhost",
        "-addext",
        "subjectAltName=DNS:localhost,IP:127.0.0.1,IP:::1",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,digitalSignature,keyCertSign",
        "-addext",
        "extendedKeyUsage=serverAuth",
    ]
    res = subprocess.run(
        cmd,
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode != 0:
        raise RuntimeError(f"openssl failed ({res.returncode}): {res.stderr.strip()}")
    return cert_path, key_path


def _is_loopback_host(host: str) -> bool:
    if host.lower() == "localhost":
        return True
    try:
        return ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False


def parse_caps_option(spec: str | None) -> list[str]:
    """Parse --caps option.

    - None: full DEFAULT_CAPS.
    - Tokens starting with '-' (e.g. '-CONDSTORE,-QRESYNC'): remove from DEFAULT_CAPS.
    - Otherwise: explicit comma-separated list (always includes IMAP4rev1).
    """
    if not spec or not spec.strip():
        return list(DEFAULT_CAPS)
    tokens = [t.strip() for t in spec.split(",") if t.strip()]
    if any(t.startswith("-") for t in tokens):
        removals = {t[1:].upper() for t in tokens if t.startswith("-")}
        out: list[str] = []
        for cap in DEFAULT_CAPS:
            cap_up = cap.upper()
            base = cap_up.split("=", 1)[0]
            if cap_up in removals or base in removals:
                continue
            out.append(cap)
        return out
    out = []
    seen: set[str] = set()
    for t in tokens:
        up = t.upper()
        if up not in seen:
            seen.add(up)
            out.append(t)
    if "IMAP4REV1" not in seen:
        out.insert(0, "IMAP4rev1")
    return out


# ---------------------------------------------------------------------------
# Strict RFC 3501 / imap-codec wire formatters
# ---------------------------------------------------------------------------

_MON_NAMES = ("Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec")
_MON_MAP = {m.lower(): idx + 1 for idx, m in enumerate(_MON_NAMES)}


def fmt_internaldate(ts: int) -> bytes:
    """RFC 3501 date-time: "DD-Mon-YYYY HH:MM:SS +0000"."""
    dt = datetime.fromtimestamp(ts, tz=timezone.utc)
    return (
        f'"{dt.day:02d}-{_MON_NAMES[dt.month - 1]}-{dt.year:04d} '
        f'{dt.hour:02d}:{dt.minute:02d}:{dt.second:02d} +0000"'
    ).encode("ascii")


def imap_str(val: bytes | str) -> bytes:
    """Strict RFC 3501 string: printable ASCII quoted, anything else literal."""
    b = val.encode("utf-8") if isinstance(val, str) else val
    if len(b) <= 512 and all(0x20 <= c <= 0x7E for c in b):
        escaped = b.replace(b"\\", b"\\\\").replace(b'"', b'\\"')
        return b'"' + escaped + b'"'
    return f"{{{len(b)}}}\r\n".encode("ascii") + b


def imap_nstr(val: bytes | str | None) -> bytes:
    if val is None:
        return b"NIL"
    return imap_str(val)


def imap_literal(b: bytes) -> bytes:
    return f"{{{len(b)}}}\r\n".encode("ascii") + b


def _fmt_addr_list(addrs: list[tuple[bytes | None, bytes | None, bytes | None]]) -> bytes:
    if not addrs:
        return b"NIL"
    # RFC 3501: "(" 1*address ")" with no space between consecutive tuples
    parts = [
        b"("
        + imap_nstr(name)
        + b" NIL "
        + imap_nstr(mbox)
        + b" "
        + imap_nstr(host)
        + b")"
        for name, mbox, host in addrs
    ]
    return b"(" + b"".join(parts) + b")"


def fmt_envelope_parsed(parsed: ParsedMessage) -> bytes:
    date_b = parsed.first_header("date")
    subj_b = parsed.first_header("subject")
    from_a = parse_address_tuples(parsed.first_header("from") or b"")
    sender_raw = parsed.first_header("sender")
    sender_a = parse_address_tuples(sender_raw) if sender_raw else from_a
    reply_raw = parsed.first_header("reply-to")
    reply_a = parse_address_tuples(reply_raw) if reply_raw else from_a
    to_a = parse_address_tuples(parsed.first_header("to") or b"")
    cc_a = parse_address_tuples(parsed.first_header("cc") or b"")
    bcc_a = parse_address_tuples(parsed.first_header("bcc") or b"")
    irt_b = parsed.first_header("in-reply-to")
    mid_b = parsed.first_header("message-id")
    return (
        b"("
        + imap_nstr(date_b)
        + b" "
        + imap_nstr(subj_b)
        + b" "
        + _fmt_addr_list(from_a)
        + b" "
        + _fmt_addr_list(sender_a)
        + b" "
        + _fmt_addr_list(reply_a)
        + b" "
        + _fmt_addr_list(to_a)
        + b" "
        + _fmt_addr_list(cc_a)
        + b" "
        + _fmt_addr_list(bcc_a)
        + b" "
        + imap_nstr(irt_b)
        + b" "
        + imap_nstr(mid_b)
        + b")"
    )


def fmt_envelope_fast(msg: StoredMessage, user_email: str) -> bytes:
    """Fast ENVELOPE serializer: zero body allocation for bulk and lazy messages."""
    src = msg.source
    if isinstance(src, int):
        m = bulk_meta(src, msg.ts, user_email)
        fn, fl, fd = m["from_tuple"]
        tn, tl, td = m["to_tuple"]
        f_addrs = _fmt_addr_list([(fn.encode("utf-8") if fn else None, fl.encode("utf-8"), fd.encode("utf-8"))])
        t_addrs = _fmt_addr_list([(tn.encode("utf-8") if tn else None, tl.encode("utf-8"), td.encode("utf-8"))])
        return (
            b"("
            + imap_str(m["date_str"])
            + b" "
            + imap_str(m["subject"])
            + b" "
            + f_addrs
            + b" "
            + f_addrs
            + b" "
            + f_addrs
            + b" "
            + t_addrs
            + b" NIL NIL NIL "
            + imap_str(m["message_id"])
            + b")"
        )
    if isinstance(src, LazyLargeMessage):
        fl, _, fd = src.from_addr.partition("@")
        tl, _, td = src.user_email.partition("@")
        f_addrs = _fmt_addr_list([(src.from_name.encode("utf-8"), fl.encode("utf-8"), fd.encode("utf-8"))])
        t_addrs = _fmt_addr_list([(None, tl.encode("utf-8"), td.encode("utf-8"))])
        from seed import fmt_rfc5322_date
        return (
            b"("
            + imap_str(fmt_rfc5322_date(src.ts))
            + b" "
            + imap_str(src.subject)
            + b" "
            + f_addrs
            + b" "
            + f_addrs
            + b" "
            + f_addrs
            + b" "
            + t_addrs
            + b" NIL NIL NIL "
            + imap_str(src.message_id)
            + b")"
        )
    return fmt_envelope_parsed(msg.parsed(user_email))


def _fmt_param_dict(params: dict[str, str]) -> bytes:
    if not params:
        return b"NIL"
    tokens: list[bytes] = []
    for k, v in params.items():
        tokens.append(imap_str(k.upper()))
        tokens.append(imap_str(v))
    return b"(" + b" ".join(tokens) + b")"


def _fmt_disposition(disp: tuple[str, dict[str, str]] | None) -> bytes:
    if disp is None:
        return b"NIL"
    dtype, dparams = disp
    return b"(" + imap_str(dtype) + b" " + _fmt_param_dict(dparams) + b")"


def fmt_bodystructure_part(part: MimePart, extensible: bool = True) -> bytes:
    """Strict RFC 3501 BODYSTRUCTURE / BODY serializer (never emits () for NIL)."""
    if part.is_multipart:
        children_b = b"".join(fmt_bodystructure_part(c, extensible) for c in part.children)
        if not children_b:
            # Synthesize empty text/plain child to stay valid RFC 3501 if degenerate
            children_b = b'("TEXT" "PLAIN" ("CHARSET" "us-ascii") NIL NIL "7BIT" 0 0)'
        out = b"(" + children_b + b" " + imap_str(part.subtype.upper())
        if extensible:
            out += b" " + _fmt_param_dict(part.params) + b" " + _fmt_disposition(part.disposition) + b" NIL NIL"
        return out + b")"

    major_u = part.major.upper()
    sub_u = part.subtype.upper()
    base = (
        b"("
        + imap_str(major_u)
        + b" "
        + imap_str(sub_u)
        + b" "
        + _fmt_param_dict(part.params)
        + b" "
        + imap_nstr(part.content_id)
        + b" "
        + imap_nstr(part.description)
        + b" "
        + imap_str(part.encoding)
        + b" "
        + str(part.size).encode("ascii")
    )
    if major_u == "TEXT":
        base += b" " + str(part.lines).encode("ascii")
    elif major_u == "MESSAGE" and sub_u == "RFC822" and part.embedded is not None:
        base += (
            b" "
            + fmt_envelope_parsed(part.embedded)
            + b" "
            + fmt_bodystructure_part(part.embedded.root, extensible)
            + b" "
            + str(part.lines).encode("ascii")
        )
    if extensible:
        base += b" NIL " + _fmt_disposition(part.disposition) + b" NIL NIL"
    return base + b")"


def fmt_bodystructure_fast(msg: StoredMessage, user_email: str, extensible: bool = True) -> bytes:
    """Fast BODYSTRUCTURE without building the 3 MB payload for LazyLargeMessage."""
    src = msg.source
    if isinstance(src, LazyLargeMessage):
        p1 = f'("TEXT" "PLAIN" ("CHARSET" "utf-8") NIL NIL "7BIT" {len(src.text_body)} {src.text_lines}'
        if extensible:
            p1 += " NIL NIL NIL NIL"
        p1 += ")"
        p2 = (
            f'("APPLICATION" "OCTET-STREAM" ("NAME" "telemetry-bundle-2026.bin") '
            f'NIL NIL "BASE64" {src.attach_b64_len}'
        )
        if extensible:
            p2 += ' NIL ("ATTACHMENT" ("FILENAME" "telemetry-bundle-2026.bin")) NIL NIL'
        p2 += ")"
        if extensible:
            return f'({p1}{p2} "MIXED" ("BOUNDARY" "{src.boundary}") NIL NIL NIL)'.encode("ascii")
        return f'({p1}{p2} "MIXED")'.encode("ascii")
    if isinstance(src, int):
        m = bulk_meta(src, msg.ts, user_email)
        if not m["is_multipart"]:
            plain: bytes = m["plain"]
            lines = plain.count(b"\n")
            if extensible:
                return f'("TEXT" "PLAIN" ("CHARSET" "utf-8") NIL NIL "7BIT" {len(plain)} {lines} NIL NIL NIL NIL)'.encode("ascii")
            return f'("TEXT" "PLAIN" ("CHARSET" "utf-8") NIL NIL "7BIT" {len(plain)} {lines})'.encode("ascii")
        _, _, p1_b, p2_b, boundary = build_bulk_parts(src, msg.ts, user_email)
        assert p1_b is not None and p2_b is not None and boundary is not None
        p1_lines = p1_b.count(b"\n")
        p2_lines = p2_b.count(b"\n")
        if extensible:
            return (
                f'(("TEXT" "PLAIN" ("CHARSET" "utf-8") NIL NIL "7BIT" {len(p1_b)} {p1_lines} NIL NIL NIL NIL)'
                f'("TEXT" "HTML" ("CHARSET" "utf-8") NIL NIL "7BIT" {len(p2_b)} {p2_lines} NIL NIL NIL NIL)'
                f' "ALTERNATIVE" ("BOUNDARY" "{boundary}") NIL NIL NIL)'
            ).encode("ascii")
        return (
            f'(("TEXT" "PLAIN" ("CHARSET" "utf-8") NIL NIL "7BIT" {len(p1_b)} {p1_lines})'
            f'("TEXT" "HTML" ("CHARSET" "utf-8") NIL NIL "7BIT" {len(p2_b)} {p2_lines}) "ALTERNATIVE")'
        ).encode("ascii")
    return fmt_bodystructure_part(msg.parsed(user_email).root, extensible)


def compress_uid_set(uids: list[int]) -> str:
    """Compress UIDs into RFC 3501 sequence-set preserving exact order for COPYUID."""
    if not uids:
        return ""
    ranges: list[str] = []
    start = prev = uids[0]
    for u in uids[1:]:
        if u == prev + 1:
            prev = u
        else:
            ranges.append(f"{start}" if start == prev else f"{start}:{prev}")
            start = prev = u
    ranges.append(f"{start}" if start == prev else f"{start}:{prev}")
    return ",".join(ranges)


def parse_sequence_set(spec: str, max_val: int) -> list[tuple[int, int]]:
    """Parse RFC 3501 sequence set into list of inclusive (lo, hi) ranges."""
    if max_val <= 0:
        return []
    ranges: list[tuple[int, int]] = []
    for part in spec.split(","):
        part = part.strip()
        if not part:
            continue
        if ":" in part:
            a_s, b_s = part.split(":", 1)
            a = max_val if a_s == "*" else int(a_s)
            b = max_val if b_s == "*" else int(b_s)
            lo, hi = (a, b) if a <= b else (b, a)
            ranges.append((lo, hi))
        else:
            v = max_val if part == "*" else int(part)
            ranges.append((v, v))
    return ranges


def match_sequence_set(
    folder: FolderState, spec: str, *, by_uid: bool
) -> list[tuple[int, StoredMessage]]:
    """Return [(1-based seq, StoredMessage)] matching seq or UID set."""
    msgs = folder.messages
    if not msgs:
        return []
    max_val = msgs[-1].uid if by_uid else len(msgs)
    ranges = parse_sequence_set(spec, max_val)
    if not ranges:
        return []
    if not by_uid:
        seen_seq: set[int] = set()
        for lo, hi in ranges:
            c_lo = max(1, lo)
            c_hi = min(len(msgs), hi)
            if c_lo <= c_hi:
                seen_seq.update(range(c_lo, c_hi + 1))
        return [(s, msgs[s - 1]) for s in sorted(seen_seq)]

    # UID mode: binary search / scan efficiently
    out_idx: set[int] = set()
    n = len(msgs)
    for lo, hi in ranges:
        # Fast binary search for first msg with uid >= lo
        left, right = 0, n
        while left < right:
            mid = (left + right) >> 1
            if msgs[mid].uid < lo:
                left = mid + 1
            else:
                right = mid
        i = left
        while i < n and msgs[i].uid <= hi:
            out_idx.add(i)
            i += 1
    return [(i + 1, msgs[i]) for i in sorted(out_idx)]


def parse_imap_date(token: str) -> date:
    """Parse DD-Mon-YYYY (e.g. '23-Dec-2026' or '5-Jan-2026')."""
    s = token.strip().strip('"')
    parts = s.split("-")
    if len(parts) != 3:
        raise ValueError(f"invalid IMAP date: {token!r}")
    day = int(parts[0])
    mon = _MON_MAP[parts[1].lower()]
    year = int(parts[2])
    return date(year, mon, day)


def parse_internaldate_str(token: str) -> int:
    """Parse RFC 3501 APPEND date-time string into UTC unix timestamp."""
    s = token.strip().strip('"').strip()
    # Format: "DD-Mon-YYYY HH:MM:SS +HHMM"
    m = re.match(
        r"^(\d{1,2})-([A-Za-z]{3})-(\d{4})\s+(\d{2}):(\d{2}):(\d{2})\s+([+-]\d{4})$",
        s,
    )
    if not m:
        raise ValueError(f"invalid internaldate: {token!r}")
    day, mon_s, year, hh, mm, ss, tz_s = m.groups()
    mon = _MON_MAP[mon_s.lower()]
    tz_sign = 1 if tz_s[0] == "+" else -1
    tz_off = tz_sign * (int(tz_s[1:3]) * 3600 + int(tz_s[3:5]) * 60)
    dt = datetime(int(year), mon, int(day), int(hh), int(mm), int(ss), tzinfo=timezone.utc)
    return int(dt.timestamp()) - tz_off


# ---------------------------------------------------------------------------
# IMAP command line & literal reader + tokenizer
# ---------------------------------------------------------------------------


@dataclass(slots=True)
class ImapToken:
    kind: str  # "atom", "string", "literal", "lparen", "rparen"
    value: bytes


def tokenize_imap(chunks: list[tuple[bool, bytes]]) -> list[ImapToken]:
    """Tokenize a sequence of (is_literal, data) chunks into IMAP tokens.

    Preserves bracketed FETCH sections like BODY.PEEK[HEADER.FIELDS (From To)]<0.4096>
    as single atoms so FETCH parsing is unambiguous.
    """
    tokens: list[ImapToken] = []
    for is_lit, data in chunks:
        if is_lit:
            tokens.append(ImapToken("literal", data))
            continue
        i = 0
        n = len(data)
        while i < n:
            c = data[i]
            if c in (0x20, 0x09, 0x0D, 0x0A):
                i += 1
                continue
            if c == ord("("):
                tokens.append(ImapToken("lparen", b"("))
                i += 1
                continue
            if c == ord(")"):
                tokens.append(ImapToken("rparen", b")"))
                i += 1
                continue
            if c == ord('"'):
                i += 1
                buf = bytearray()
                while i < n:
                    ch = data[i]
                    if ch == ord("\\") and i + 1 < n:
                        buf.append(data[i + 1])
                        i += 2
                    elif ch == ord('"'):
                        i += 1
                        break
                    else:
                        buf.append(ch)
                        i += 1
                tokens.append(ImapToken("string", bytes(buf)))
                continue
            # Atom (also keep [...] and optional <a.b> together as one token!)
            start = i
            bracket_depth = 0
            while i < n:
                ch = data[i]
                if ch == ord("["):
                    bracket_depth += 1
                    i += 1
                elif ch == ord("]") and bracket_depth > 0:
                    bracket_depth -= 1
                    i += 1
                elif bracket_depth == 0 and ch in (0x20, 0x09, 0x0D, 0x0A, ord("("), ord(")"), ord('"')):
                    break
                else:
                    i += 1
            tokens.append(ImapToken("atom", data[start:i]))
    return tokens


def parse_imap_sexp(tokens: list[ImapToken], pos: int = 0) -> tuple[list[Any], int]:
    """Convert flat IMAP tokens into nested Python lists (atoms/strings/literals as ImapToken)."""
    out: list[Any] = []
    n = len(tokens)
    while pos < n:
        tok = tokens[pos]
        if tok.kind == "lparen":
            sub, pos = parse_imap_sexp(tokens, pos + 1)
            out.append(sub)
        elif tok.kind == "rparen":
            return out, pos + 1
        else:
            out.append(tok)
            pos += 1
    return out, pos


def tok_text(tok: Any) -> str:
    if isinstance(tok, ImapToken):
        return tok.value.decode("utf-8", errors="replace")
    raise ValueError(f"expected IMAP token, got {type(tok).__name__}")


def tok_bytes(tok: Any) -> bytes:
    if isinstance(tok, ImapToken):
        return tok.value
    raise ValueError(f"expected IMAP token, got {type(tok).__name__}")


# ---------------------------------------------------------------------------
# Stats & Fault state
# ---------------------------------------------------------------------------


@dataclass
class ServerStats:
    connections_open: int = 0
    connections_total: int = 0
    bytes_sent: int = 0
    bytes_received: int = 0
    commands: dict[str, int] = field(default_factory=dict)

    def record_cmd(self, name: str) -> None:
        self.commands[name] = self.commands.get(name, 0) + 1

    def to_dict(self) -> dict[str, Any]:
        return {
            "connections_open": self.connections_open,
            "connections_total": self.connections_total,
            "bytes_sent": self.bytes_sent,
            "bytes_received": self.bytes_received,
            "commands": dict(sorted(self.commands.items())),
        }


@dataclass
class FaultConfig:
    refuse_login: bool = False
    drop_after_bytes: int | None = None
    delay_ms: int = 0
    smtp_reject: str | None = None
    # A recipient's address to the answer its mail gets: the others' goes through.
    smtp_reject_to: dict[str, str] = field(default_factory=dict)
    # The addresses it lets a message be from; any other is refused as iCloud does, once the message
    # itself is there. None: any.
    smtp_own: list[str] | None = None
    # The connection is lost once in the middle of the next send: "before" the message is taken,
    # or "after" it is, with the answer never arriving.
    smtp_drop: str | None = None

    def update_from_dict(self, data: dict[str, Any]) -> None:
        self.refuse_login = bool(data.get("refuse_login", False))
        dab = data.get("drop_after_bytes")
        self.drop_after_bytes = int(dab) if dab is not None else None
        dms = data.get("delay_ms")
        self.delay_ms = int(dms) if dms is not None else 0
        sr = data.get("smtp_reject")
        self.smtp_reject = str(sr) if sr else None
        self.smtp_reject_to = {str(k).lower(): str(v) for k, v in (data.get("smtp_reject_to") or {}).items()}
        drop = data.get("smtp_drop")
        self.smtp_drop = drop if drop in ("before", "after") else None

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {}
        if self.refuse_login:
            out["refuse_login"] = True
        if self.drop_after_bytes is not None:
            out["drop_after_bytes"] = self.drop_after_bytes
        if self.delay_ms:
            out["delay_ms"] = self.delay_ms
        if self.smtp_reject:
            out["smtp_reject"] = self.smtp_reject
        if self.smtp_reject_to:
            out["smtp_reject_to"] = self.smtp_reject_to
        if self.smtp_drop:
            out["smtp_drop"] = self.smtp_drop
        return out


# ---------------------------------------------------------------------------
# Base connection with unified command/reply chokepoints for hooks & faults
# ---------------------------------------------------------------------------


class ServerConnection:
    """Shared base for IMAP and SMTP connections.

    Every outbound reply flows through ``send_reply`` and every inbound command
    flows through ``dispatch_command``, invoking optional async hook methods
    ``on_connect``, ``on_command``, and ``on_reply``.
    """

    def __init__(
        self,
        server: "MailServer",
        protocol: str,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        *,
        tls: bool,
    ) -> None:
        self.server = server
        self.protocol = protocol  # "imap" or "smtp"
        self.reader = reader
        self.writer = writer
        self.tls = tls
        self.peer = writer.get_extra_info("peername")
        self.user: str | None = None
        self.selected: str | None = None
        self.bytes_sent = 0
        self.bytes_received = 0
        self._dropped = False

    def drop(self) -> None:
        """Abort/close the underlying TCP connection immediately."""
        self._dropped = True
        transport = self.writer.transport
        if transport is not None and not transport.is_closing():
            transport.abort()

    async def write_raw(self, data: bytes) -> None:
        """Write raw bytes bypassing on_reply (useful for hooks/CutReply)."""
        if not data or self._dropped:
            return
        self.writer.write(data)
        self.bytes_sent += len(data)
        self.server.stats.bytes_sent += len(data)
        await self.writer.drain()

    async def _run_connect_hook(self) -> None:
        hook = self.server.hook
        if hook is not None:
            fn = getattr(hook, "on_connect", None)
            if fn is not None:
                res = await fn(self)
                if res is False or self._dropped:
                    self.drop()
                    raise DropConnection()

    async def send_reply(self, data: bytes) -> None:
        """Single chokepoint for EVERY IMAP and SMTP reply byte."""
        if self._dropped:
            raise DropConnection()

        hook = self.server.hook
        if hook is not None:
            fn = getattr(hook, "on_reply", None)
            if fn is not None:
                res = await fn(self, data)
                if self._dropped or res is False:
                    self.drop()
                    raise DropConnection()
                if isinstance(res, CutReply):
                    if res.data:
                        await self.write_raw(res.data)
                    self.drop()
                    raise DropConnection()
                if isinstance(res, bytes):
                    data = res

        if not data:
            return

        dab = self.server.fault.drop_after_bytes
        if dab is not None:
            remaining = dab - self.bytes_sent
            if remaining <= 0:
                self.drop()
                raise DropConnection()
            if len(data) > remaining:
                await self.write_raw(data[:remaining])
                self.drop()
                raise DropConnection()

        self.writer.write(data)
        self.bytes_sent += len(data)
        self.server.stats.bytes_sent += len(data)
        await self.writer.drain()

    async def dispatch_command(
        self,
        tag: str,
        name: str,
        args: Any,
        handler: Any,
    ) -> Any:
        """Single chokepoint for EVERY IMAP and SMTP command."""
        if self._dropped:
            raise DropConnection()

        self.server.stats.record_cmd(name)

        delay = self.server.fault.delay_ms
        if delay > 0:
            await asyncio.sleep(delay / 1000.0)

        hook = self.server.hook
        if hook is not None:
            fn = getattr(hook, "on_command", None)
            if fn is not None:
                res = await fn(self, tag, name, args)
                if self._dropped or res is False:
                    self.drop()
                    raise DropConnection()
                if isinstance(res, CutReply):
                    if res.data:
                        await self.write_raw(res.data)
                    self.drop()
                    raise DropConnection()
                if isinstance(res, bytes):
                    if res:
                        await self.send_reply(res)
                    return None
                if isinstance(res, tuple) and len(res) == 3:
                    tag, name, args = res

        return await handler(tag, name, args)

    async def read_line(self, max_len: int = 128 * 1024) -> bytes | None:
        line = await self.reader.readline()
        if not line:
            return None
        if len(line) > max_len:
            raise ValueError("line too long")
        self.bytes_received += len(line)
        self.server.stats.bytes_received += len(line)
        return line

    async def read_exact(self, n: int) -> bytes:
        data = await self.reader.readexactly(n)
        self.bytes_received += len(data)
        self.server.stats.bytes_received += len(data)
        return data


# ---------------------------------------------------------------------------
# Authentication helper
# ---------------------------------------------------------------------------


def check_credentials(server: "MailServer", user: str, password: str) -> str | None:
    """Validate <local>@mail.test + DEFAULT_PASSWORD unless refuse_login fault is set."""
    if server.fault.refuse_login:
        return None
    u = user.strip().lower()
    if "@" not in u:
        return None
    local, _, dom = u.rpartition("@")
    if not local or dom != MAIL_DOMAIN:
        return None
    if any(c.isspace() or ord(c) < 0x20 for c in local):
        return None
    if password != DEFAULT_PASSWORD:
        return None
    return u


# ---------------------------------------------------------------------------
# IMAP4rev1 Session
# ---------------------------------------------------------------------------

_LITERAL_END_RE = re.compile(rb"\{(\d+)(\+)?\}\r?\n$")


class ImapSession(ServerConnection):
    """Per-connection IMAP4rev1 protocol handler."""

    def __init__(
        self,
        server: "MailServer",
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        *,
        tls: bool,
    ) -> None:
        super().__init__(server, "imap", reader, writer, tls=tls)
        self.read_only = False
        self.condstore_enabled = False
        self.qresync_enabled = False
        self.idling = False
        self.pending_untagged: list[bytes] = []
        self.idle_event = asyncio.Event()
        self.mailbox: UserMailbox | None = None

    def has_cap(self, cap: str) -> bool:
        up = cap.upper()
        for c in self.server.caps:
            cu = c.upper()
            if cu == up or cu.split("=", 1)[0] == up:
                return True
        return False

    def current_caps(self) -> list[str]:
        if not self.tls:
            return ["IMAP4rev1", "STARTTLS", "LOGINDISABLED"]
        if self.user is None:
            return list(self.server.caps)
        # Post-login: omit AUTH= and STARTTLS/LOGINDISABLED? Actually RFC 3501 permits
        # keeping capabilities; omitting AUTH= after login is standard and clean.
        return [c for c in self.server.caps if not c.upper().startswith("AUTH=") and c.upper() != "SASL-IR"]

    def queue_push(self, lines: bytes) -> None:
        self.pending_untagged.append(lines)
        if self.idling:
            self.idle_event.set()

    async def flush_pending(self, *, allow_expunge: bool = True) -> None:
        if not self.pending_untagged:
            return
        if allow_expunge:
            batch = b"".join(self.pending_untagged)
            self.pending_untagged.clear()
            await self.send_reply(batch)
            return
        # Hold EXPUNGE / VANISHED during FETCH/STORE/SEARCH (RFC 3501 §5.2)
        send_now: list[bytes] = []
        keep: list[bytes] = []
        for item in self.pending_untagged:
            if b" EXPUNGE\r\n" in item or b"* VANISHED " in item:
                keep.append(item)
            else:
                send_now.append(item)
        self.pending_untagged = keep
        if send_now:
            await self.send_reply(b"".join(send_now))

    def _selected_folder(self) -> FolderState | None:
        if self.mailbox is None or self.selected is None:
            return None
        return self.mailbox.get_folder(self.selected)

    async def run(self) -> None:
        try:
            await self._run_connect_hook()
            caps_str = " ".join(self.current_caps())
            await self.send_reply(
                f"* OK [CAPABILITY {caps_str}] Aplos Mail test IMAP server ready\r\n".encode("ascii")
            )
            while not self._dropped:
                chunks = await self._read_imap_command()
                if chunks is None:
                    break
                tokens = tokenize_imap(chunks)
                if not tokens:
                    continue
                if len(tokens) < 2:
                    await self.send_reply(b"* BAD Empty command\r\n")
                    continue
                tag = tok_text(tokens[0])
                cmd_name = tok_text(tokens[1]).upper()
                rest_tokens = tokens[2:]

                # Combine "UID <SUBCMD>" as the command name for stats & hooks
                if cmd_name == "UID" and rest_tokens:
                    sub = tok_text(rest_tokens[0]).upper()
                    full_name = f"UID {sub}"
                    rest_tokens = rest_tokens[1:]
                else:
                    full_name = cmd_name

                should_stop = await self.dispatch_command(
                    tag, full_name, rest_tokens, self._handle_command
                )
                if should_stop:
                    break
        except (DropConnection, asyncio.IncompleteReadError, ConnectionResetError, BrokenPipeError, OSError):
            pass
        finally:
            self.server._unregister_imap(self)
            try:
                if not self.writer.is_closing():
                    self.writer.close()
                    await self.writer.wait_closed()
            except Exception:
                pass

    async def _read_imap_command(self) -> list[tuple[bool, bytes]] | None:
        """Read one complete IMAP command line, including any synchronizing or LITERAL+ literals."""
        chunks: list[tuple[bool, bytes]] = []
        while True:
            line = await self.read_line()
            if line is None:
                return None if not chunks else chunks
            m = _LITERAL_END_RE.search(line)
            if not m:
                chunks.append((False, line.rstrip(b"\r\n")))
                return chunks
            lit_len = int(m.group(1))
            non_sync = m.group(2) == b"+"
            prefix = line[: m.start()]
            if prefix:
                chunks.append((False, prefix))
            if lit_len > MAX_MESSAGE_SIZE + 1024 * 1024:
                # Drain would be unsafe; drop or reject
                if not non_sync:
                    await self.send_reply(b"* BAD [TOOBIG] Literal exceeds maximum size\r\n")
                raise DropConnection()
            if not non_sync:
                await self.send_reply(b"+ Ready for literal data\r\n")
            lit_data = await self.read_exact(lit_len)
            chunks.append((True, lit_data))

    async def _handle_command(self, tag: str, name: str, tokens: list[ImapToken]) -> bool:
        """Execute a single IMAP command. Returns True on LOGOUT."""
        t = tag.encode("ascii", errors="replace")

        if name == "CAPABILITY":
            caps = " ".join(self.current_caps())
            await self.send_reply(f"* CAPABILITY {caps}\r\n{tag} OK CAPABILITY completed\r\n".encode("ascii"))
            return False

        if name == "NOOP":
            await self.flush_pending(allow_expunge=True)
            await self.send_reply(t + b" OK NOOP completed\r\n")
            return False

        if name == "LOGOUT":
            await self.send_reply(b"* BYE Aplos Mail test server logging out\r\n" + t + b" OK LOGOUT completed\r\n")
            return True

        if name == "ID":
            if not self.has_cap("ID"):
                await self.send_reply(t + b" BAD ID not enabled\r\n")
                return False
            await self.send_reply(
                b'* ID ("name" "AplosTestServer" "version" "1.0" "vendor" "Aplos")\r\n'
                + t + b" OK ID completed\r\n"
            )
            return False

        if name == "STARTTLS":
            if self.tls:
                await self.send_reply(t + b" BAD Already using TLS\r\n")
                return False
            await self.send_reply(t + b" OK Begin TLS negotiation now\r\n")
            await self.writer.start_tls(self.server.ssl_context)
            self.tls = True
            return False

        if name == "LOGIN":
            if not self.tls:
                await self.send_reply(t + b" NO [PRIVACYREQUIRED] TLS required before LOGIN\r\n")
                return False
            if len(tokens) < 2:
                await self.send_reply(t + b" BAD LOGIN requires username and password\r\n")
                return False
            user = tok_text(tokens[0])
            pw = tok_text(tokens[1])
            norm = check_credentials(self.server, user, pw)
            if norm is None:
                await self.send_reply(t + b" NO [AUTHENTICATIONFAILED] Invalid credentials\r\n")
                return False
            self._finish_login(norm)
            caps = " ".join(self.current_caps())
            await self.send_reply(f"{tag} OK [CAPABILITY {caps}] Logged in\r\n".encode("ascii"))
            return False

        if name == "AUTHENTICATE":
            if not self.tls:
                await self.send_reply(t + b" NO [PRIVACYREQUIRED] TLS required before AUTHENTICATE\r\n")
                return False
            if not tokens:
                await self.send_reply(t + b" BAD Missing auth mechanism\r\n")
                return False
            mech = tok_text(tokens[0]).upper()
            ir = tok_text(tokens[1]) if len(tokens) > 1 else None
            if mech == "PLAIN":
                if ir is None:
                    await self.send_reply(b"+ \r\n")
                    line = await self.read_line()
                    if line is None:
                        raise DropConnection()
                    ir = line.strip().decode("ascii", errors="replace")
                if ir == "*":
                    await self.send_reply(t + b" BAD Authentication canceled\r\n")
                    return False
                try:
                    raw_auth = base64.b64decode(ir)
                    parts = raw_auth.split(b"\x00")
                    if len(parts) != 3:
                        raise ValueError("bad PLAIN payload")
                    user = parts[1].decode("utf-8")
                    pw = parts[2].decode("utf-8")
                except Exception:
                    await self.send_reply(t + b" NO [AUTHENTICATIONFAILED] Invalid PLAIN credentials\r\n")
                    return False
                norm = check_credentials(self.server, user, pw)
                if norm is None:
                    await self.send_reply(t + b" NO [AUTHENTICATIONFAILED] Invalid credentials\r\n")
                    return False
                self._finish_login(norm)
                caps = " ".join(self.current_caps())
                await self.send_reply(f"{tag} OK [CAPABILITY {caps}] Authenticated\r\n".encode("ascii"))
                return False
            if mech == "LOGIN":
                if ir is None:
                    await self.send_reply(b"+ VXNlcm5hbWU6\r\n")
                    u_line = await self.read_line()
                    if u_line is None:
                        raise DropConnection()
                    ir = u_line.strip().decode("ascii", errors="replace")
                if ir == "*":
                    await self.send_reply(t + b" BAD Authentication canceled\r\n")
                    return False
                await self.send_reply(b"+ UGFzc3dvcmQ6\r\n")
                p_line = await self.read_line()
                if p_line is None:
                    raise DropConnection()
                p_b64 = p_line.strip().decode("ascii", errors="replace")
                if p_b64 == "*":
                    await self.send_reply(t + b" BAD Authentication canceled\r\n")
                    return False
                try:
                    user = base64.b64decode(ir).decode("utf-8")
                    pw = base64.b64decode(p_b64).decode("utf-8")
                except Exception:
                    await self.send_reply(t + b" NO [AUTHENTICATIONFAILED] Invalid LOGIN encoding\r\n")
                    return False
                norm = check_credentials(self.server, user, pw)
                if norm is None:
                    await self.send_reply(t + b" NO [AUTHENTICATIONFAILED] Invalid credentials\r\n")
                    return False
                self._finish_login(norm)
                caps = " ".join(self.current_caps())
                await self.send_reply(f"{tag} OK [CAPABILITY {caps}] Authenticated\r\n".encode("ascii"))
                return False
            await self.send_reply(t + b" NO Unsupported authentication mechanism\r\n")
            return False

        # All remaining commands require authentication
        if self.user is None or self.mailbox is None:
            await self.send_reply(t + b" NO Please authenticate first\r\n")
            return False

        if name == "ENABLE":
            if not self.has_cap("ENABLE"):
                await self.send_reply(t + b" BAD ENABLE not supported\r\n")
                return False
            enabled: list[str] = []
            for tok in tokens:
                cap_u = tok_text(tok).upper()
                if cap_u == "CONDSTORE" and self.has_cap("CONDSTORE"):
                    self.condstore_enabled = True
                    if "CONDSTORE" not in enabled:
                        enabled.append("CONDSTORE")
                elif cap_u == "QRESYNC" and self.has_cap("QRESYNC") and self.has_cap("CONDSTORE"):
                    self.condstore_enabled = True
                    self.qresync_enabled = True
                    if "CONDSTORE" not in enabled:
                        enabled.append("CONDSTORE")
                    if "QRESYNC" not in enabled:
                        enabled.append("QRESYNC")
            resp = b""
            if enabled:
                resp += f"* ENABLED {' '.join(enabled)}\r\n".encode("ascii")
            resp += t + b" OK ENABLE completed\r\n"
            await self.send_reply(resp)
            return False

        if name == "NAMESPACE":
            if not self.has_cap("NAMESPACE"):
                await self.send_reply(t + b" BAD NAMESPACE not supported\r\n")
                return False
            await self.send_reply(b'* NAMESPACE (("" "/")) NIL NIL\r\n' + t + b" OK NAMESPACE completed\r\n")
            return False

        if name in ("LIST", "LSUB"):
            await self._cmd_list(tag, tokens, lsub=(name == "LSUB"))
            return False

        if name == "STATUS":
            await self._cmd_status(tag, tokens)
            return False

        if name == "CREATE":
            if not tokens:
                await self.send_reply(t + b" BAD CREATE missing mailbox\r\n")
                return False
            fname = tok_text(tokens[0]).strip("/")
            if not fname:
                await self.send_reply(t + b" NO Invalid mailbox name\r\n")
                return False
            try:
                self.server.store.create_folder(self.user, fname)
            except ValueError:
                await self.send_reply(t + b" NO [ALREADYEXISTS] Mailbox already exists\r\n")
                return False
            await self.send_reply(t + b" OK CREATE completed\r\n")
            return False

        if name == "DELETE":
            if not tokens:
                await self.send_reply(t + b" BAD DELETE missing mailbox\r\n")
                return False
            fname = tok_text(tokens[0])
            if not self.server.store.delete_folder(self.user, fname):
                await self.send_reply(t + b" NO Cannot delete mailbox\r\n")
                return False
            await self.send_reply(t + b" OK DELETE completed\r\n")
            return False

        if name == "RENAME":
            if len(tokens) < 2:
                await self.send_reply(t + b" BAD RENAME requires old and new names\r\n")
                return False
            if not self.server.store.rename_folder(self.user, tok_text(tokens[0]), tok_text(tokens[1])):
                await self.send_reply(t + b" NO RENAME failed\r\n")
                return False
            await self.send_reply(t + b" OK RENAME completed\r\n")
            return False

        if name in ("SUBSCRIBE", "UNSUBSCRIBE"):
            if not tokens:
                await self.send_reply(t + b" BAD Missing mailbox\r\n")
                return False
            ok = self.server.store.subscribe_folder(self.user, tok_text(tokens[0]), subscribed=(name == "SUBSCRIBE"))
            if not ok:
                await self.send_reply(t + b" NO [TRYCREATE] Mailbox does not exist\r\n")
                return False
            await self.send_reply(f"{tag} OK {name} completed\r\n".encode("ascii"))
            return False

        if name == "APPEND":
            await self._cmd_append(tag, tokens)
            return False

        if name in ("SELECT", "EXAMINE"):
            await self._cmd_select(tag, tokens, read_only=(name == "EXAMINE"))
            return False

        if name == "IDLE":
            if not self.has_cap("IDLE"):
                await self.send_reply(t + b" BAD IDLE not supported\r\n")
                return False
            await self._cmd_idle(tag)
            return False

        if name == "CHECK":
            await self.flush_pending(allow_expunge=True)
            await self.send_reply(t + b" OK CHECK completed\r\n")
            return False

        if name == "UNSELECT":
            self.selected = None
            self.read_only = False
            self.pending_untagged.clear()
            await self.send_reply(t + b" OK UNSELECT completed\r\n")
            return False

        if name == "CLOSE":
            fs = self._selected_folder()
            if fs is not None and not self.read_only:
                self.server.store.expunge_deleted(self.user, fs.name, origin_conn=self)
            self.selected = None
            self.read_only = False
            self.pending_untagged.clear()
            await self.send_reply(t + b" OK CLOSE completed\r\n")
            return False

        # Selected-state commands
        fs = self._selected_folder()
        if fs is None:
            await self.send_reply(t + b" NO No mailbox selected\r\n")
            return False

        if name in ("FETCH", "UID FETCH"):
            await self._cmd_fetch(tag, fs, tokens, by_uid=(name == "UID FETCH"))
            return False

        if name in ("SEARCH", "UID SEARCH"):
            await self._cmd_search(tag, fs, tokens, by_uid=(name == "UID SEARCH"))
            return False

        if name in ("STORE", "UID STORE"):
            await self._cmd_store(tag, fs, tokens, by_uid=(name == "UID STORE"))
            return False

        if name in ("COPY", "UID COPY"):
            await self._cmd_copy(tag, fs, tokens, by_uid=(name == "UID COPY"))
            return False

        if name in ("MOVE", "UID MOVE"):
            if not self.has_cap("MOVE"):
                await self.send_reply(t + b" BAD MOVE not supported\r\n")
                return False
            await self._cmd_move(tag, fs, tokens, by_uid=(name == "UID MOVE"))
            return False

        if name == "EXPUNGE":
            if self.read_only:
                await self.send_reply(t + b" NO Mailbox is read-only\r\n")
                return False
            pairs = self.server.store.expunge_deleted(self.user, fs.name, origin_conn=self)
            out = self._fmt_expunge_responses(pairs)
            await self.flush_pending(allow_expunge=True)
            await self.send_reply(out + t + b" OK EXPUNGE completed\r\n")
            return False

        if name == "UID EXPUNGE":
            if not self.has_cap("UIDPLUS"):
                await self.send_reply(t + b" BAD UID EXPUNGE requires UIDPLUS\r\n")
                return False
            if self.read_only:
                await self.send_reply(t + b" NO Mailbox is read-only\r\n")
                return False
            if not tokens:
                await self.send_reply(t + b" BAD UID EXPUNGE requires UID set\r\n")
                return False
            matched = match_sequence_set(fs, tok_text(tokens[0]), by_uid=True)
            only_uids = {m.uid for _, m in matched}
            pairs = self.server.store.expunge_deleted(
                self.user, fs.name, only_uids=only_uids, origin_conn=self
            )
            out = self._fmt_expunge_responses(pairs)
            await self.flush_pending(allow_expunge=True)
            await self.send_reply(out + t + b" OK UID EXPUNGE completed\r\n")
            return False

        await self.send_reply(f"{tag} BAD Unknown command {name}\r\n".encode("ascii"))
        return False

    def _finish_login(self, norm_user: str) -> None:
        self.user = norm_user
        self.mailbox = self.server.store.ensure_user(norm_user)
        self.server._register_imap(self)

    def _fmt_expunge_responses(self, pairs: list[tuple[int, int]]) -> bytes:
        if not pairs:
            return b""
        if self.qresync_enabled:
            uids = [u for _, u in pairs]
            return f"* VANISHED {compress_uid_set(uids)}\r\n".encode("ascii")
        return b"".join(f"* {seq} EXPUNGE\r\n".encode("ascii") for seq, _ in pairs)

    async def _cmd_list(self, tag: str, tokens: list[ImapToken], *, lsub: bool) -> None:
        assert self.mailbox is not None
        sexp, _ = parse_imap_sexp(tokens)
        idx = 0
        select_special = False
        if idx < len(sexp) and isinstance(sexp[idx], list):
            opts = {tok_text(x).upper() for x in sexp[idx] if isinstance(x, ImapToken)}
            select_special = "SPECIAL-USE" in opts
            idx += 1
        if idx + 1 >= len(sexp):
            await self.send_reply(f"{tag} BAD LIST requires reference and pattern\r\n".encode("ascii"))
            return
        ref = tok_text(sexp[idx])
        pat = tok_text(sexp[idx + 1])
        cmd_word = "LSUB" if lsub else "LIST"
        out = bytearray()

        if pat == "":
            # Hierarchy delimiter query (RFC 3501 §6.3.8)
            out.extend(f'* {cmd_word} (\\Noselect) "/" ""\r\n'.encode("ascii"))
            out.extend(f"{tag} OK {cmd_word} completed\r\n".encode("ascii"))
            await self.send_reply(bytes(out))
            return

        full_pat = (ref + pat) if ref else pat
        regex = _imap_wildcard_regex(full_pat)
        include_special = self.has_cap("SPECIAL-USE")

        for fs in self.mailbox.folders.values():
            if lsub and not fs.subscribed:
                continue
            if select_special and not fs.special_use:
                continue
            if not regex.match(fs.name):
                continue
            attrs = [r"\HasNoChildren"]
            if include_special:
                attrs.extend(fs.special_use)
            attr_s = " ".join(attrs)
            out.extend(
                f'* {cmd_word} ({attr_s}) "/" '.encode("ascii")
                + imap_str(fs.name)
                + b"\r\n"
            )
        out.extend(f"{tag} OK {cmd_word} completed\r\n".encode("ascii"))
        await self.send_reply(bytes(out))

    async def _cmd_status(self, tag: str, tokens: list[ImapToken]) -> None:
        assert self.mailbox is not None
        sexp, _ = parse_imap_sexp(tokens)
        if len(sexp) < 2 or not isinstance(sexp[1], list):
            await self.send_reply(f"{tag} BAD STATUS syntax\r\n".encode("ascii"))
            return
        fname = tok_text(sexp[0])
        fs = self.mailbox.get_folder(fname)
        if fs is None:
            await self.send_reply(f"{tag} NO [TRYCREATE] No such mailbox\r\n".encode("ascii"))
            return
        items_out: list[str] = []
        for item in sexp[1]:
            key = tok_text(item).upper()
            if key == "MESSAGES":
                items_out.append(f"MESSAGES {len(fs.messages)}")
            elif key == "RECENT":
                items_out.append("RECENT 0")
            elif key == "UIDNEXT":
                items_out.append(f"UIDNEXT {fs.uidnext}")
            elif key == "UIDVALIDITY":
                items_out.append(f"UIDVALIDITY {fs.uidvalidity}")
            elif key == "UNSEEN":
                items_out.append(f"UNSEEN {fs.unseen_count()}")
            elif key == "HIGHESTMODSEQ" and self.has_cap("CONDSTORE"):
                items_out.append(f"HIGHESTMODSEQ {fs.highest_modseq}")
            elif key == "APPENDLIMIT":
                items_out.append(f"APPENDLIMIT {MAX_MESSAGE_SIZE}")
        resp = (
            b"* STATUS "
            + imap_str(fs.name)
            + f" ({' '.join(items_out)})\r\n{tag} OK STATUS completed\r\n".encode("ascii")
        )
        await self.send_reply(resp)

    async def _cmd_select(self, tag: str, tokens: list[ImapToken], *, read_only: bool) -> None:
        assert self.mailbox is not None
        sexp, _ = parse_imap_sexp(tokens)
        if not sexp:
            await self.send_reply(f"{tag} BAD Missing mailbox\r\n".encode("ascii"))
            return
        fname = tok_text(sexp[0])
        fs = self.mailbox.get_folder(fname)
        if fs is None:
            await self.send_reply(f"{tag} NO [TRYCREATE] No such mailbox\r\n".encode("ascii"))
            return

        # Optional SELECT/EXAMINE parameters: (CONDSTORE) or (QRESYNC (uv modseq ...))
        qresync_params: list[Any] | None = None
        if len(sexp) > 1 and isinstance(sexp[1], list):
            plist = sexp[1]
            i = 0
            while i < len(plist):
                k = tok_text(plist[i]).upper() if isinstance(plist[i], ImapToken) else ""
                if k == "CONDSTORE" and self.has_cap("CONDSTORE"):
                    self.condstore_enabled = True
                elif k == "QRESYNC" and self.has_cap("QRESYNC") and i + 1 < len(plist) and isinstance(plist[i + 1], list):
                    self.condstore_enabled = True
                    self.qresync_enabled = True
                    qresync_params = plist[i + 1]
                    i += 1
                i += 1

        self.selected = fs.name
        self.read_only = read_only
        self.pending_untagged.clear()

        lines: list[bytes] = [
            f"* {len(fs.messages)} EXISTS\r\n".encode("ascii"),
            b"* 0 RECENT\r\n",
            b"* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)\r\n",
            b"* OK [PERMANENTFLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft \\*)] Flags permitted\r\n",
            f"* OK [UIDVALIDITY {fs.uidvalidity}] UIDs valid\r\n".encode("ascii"),
            f"* OK [UIDNEXT {fs.uidnext}] Predicted next UID\r\n".encode("ascii"),
        ]
        first_unseen = fs.first_unseen_seq()
        if first_unseen is not None:
            lines.append(f"* OK [UNSEEN {first_unseen}] First unseen\r\n".encode("ascii"))
        if self.has_cap("CONDSTORE"):
            lines.append(f"* OK [HIGHESTMODSEQ {fs.highest_modseq}] Highest\r\n".encode("ascii"))

        # Handle QRESYNC select parameter if UIDVALIDITY matches
        if qresync_params and len(qresync_params) >= 2:
            try:
                q_uv = int(tok_text(qresync_params[0]))
                q_ms = int(tok_text(qresync_params[1]))
                if q_uv == fs.uidvalidity:
                    vanished = sorted({u for u, ms in fs.expunged if ms > q_ms})
                    if vanished:
                        lines.append(f"* VANISHED (EARLIER) {compress_uid_set(vanished)}\r\n".encode("ascii"))
                    for seq_i, m in enumerate(fs.messages, start=1):
                        if m.modseq > q_ms:
                            fl_s = " ".join(m.flags)
                            lines.append(
                                f"* {seq_i} FETCH (UID {m.uid} FLAGS ({fl_s}) MODSEQ ({m.modseq}))\r\n".encode("ascii")
                            )
            except Exception:
                pass

        mode_code = "READ-ONLY" if read_only else "READ-WRITE"
        cmd_word = "EXAMINE" if read_only else "SELECT"
        lines.append(f"{tag} OK [{mode_code}] {cmd_word} completed\r\n".encode("ascii"))
        await self.send_reply(b"".join(lines))

    async def _cmd_append(self, tag: str, tokens: list[ImapToken]) -> None:
        assert self.mailbox is not None and self.user is not None
        sexp, _ = parse_imap_sexp(tokens)
        if len(sexp) < 2:
            await self.send_reply(f"{tag} BAD APPEND requires mailbox and message\r\n".encode("ascii"))
            return
        fname = tok_text(sexp[0])
        fs = self.mailbox.get_folder(fname)
        if fs is None:
            await self.send_reply(f"{tag} NO [TRYCREATE] Mailbox does not exist\r\n".encode("ascii"))
            return

        flags: list[str] = []
        ts: int | None = None
        raw: bytes | None = None

        for arg in sexp[1:]:
            if isinstance(arg, list):
                flags = [tok_text(x) for x in arg if isinstance(x, ImapToken)]
            elif isinstance(arg, ImapToken):
                if arg.kind == "literal":
                    raw = arg.value
                elif raw is None:
                    # Could be date-time string or last arg as string literal
                    try:
                        ts = parse_internaldate_str(tok_text(arg))
                    except ValueError:
                        raw = arg.value

        if raw is None:
            await self.send_reply(f"{tag} BAD APPEND missing message literal\r\n".encode("ascii"))
            return
        if len(raw) > MAX_MESSAGE_SIZE:
            await self.send_reply(f"{tag} NO [TOOBIG] Message exceeds APPENDLIMIT\r\n".encode("ascii"))
            return

        stored = self.server.store.add_message(
            self.user, fs.name, raw, flags=flags, ts=ts, origin_conn=self
        )
        # If the appending connection itself has this folder selected, emit EXISTS
        prefix = b""
        if self.selected == fs.name:
            prefix = f"* {len(fs.messages)} EXISTS\r\n".encode("ascii")

        if self.has_cap("UIDPLUS"):
            await self.send_reply(
                prefix + f"{tag} OK [APPENDUID {fs.uidvalidity} {stored.uid}] APPEND completed\r\n".encode("ascii")
            )
        else:
            await self.send_reply(prefix + f"{tag} OK APPEND completed\r\n".encode("ascii"))

    async def _cmd_idle(self, tag: str) -> None:
        self.idling = True
        self.idle_event.clear()
        await self.send_reply(b"+ idling\r\n")
        try:
            # Flush anything already queued before waiting
            await self.flush_pending(allow_expunge=True)

            read_task = asyncio.create_task(self.read_line())
            try:
                while not self._dropped:
                    wait_task = asyncio.create_task(self.idle_event.wait())
                    done, _ = await asyncio.wait(
                        {read_task, wait_task},
                        return_when=asyncio.FIRST_COMPLETED,
                    )
                    if wait_task in done:
                        self.idle_event.clear()
                        await self.flush_pending(allow_expunge=True)
                    else:
                        wait_task.cancel()
                        try:
                            await wait_task
                        except asyncio.CancelledError:
                            pass

                    if read_task in done:
                        line = read_task.result()
                        if line is None:
                            raise DropConnection()
                        if line.strip().upper() == b"DONE":
                            break
                        # Ignore stray empty lines while idling; keep reading
                        read_task = asyncio.create_task(self.read_line())
            finally:
                if not read_task.done():
                    read_task.cancel()
                    try:
                        await read_task
                    except asyncio.CancelledError:
                        pass
        finally:
            self.idling = False

        await self.flush_pending(allow_expunge=True)
        await self.send_reply(f"{tag} OK IDLE terminated\r\n".encode("ascii"))

    async def _cmd_store(
        self, tag: str, fs: FolderState, tokens: list[ImapToken], *, by_uid: bool
    ) -> None:
        assert self.user is not None
        if self.read_only:
            await self.send_reply(f"{tag} NO Mailbox is read-only\r\n".encode("ascii"))
            return
        sexp, _ = parse_imap_sexp(tokens)
        if len(sexp) < 3:
            await self.send_reply(f"{tag} BAD STORE syntax\r\n".encode("ascii"))
            return

        seq_spec = tok_text(sexp[0])
        idx = 1
        unchangedsince: int | None = None
        if isinstance(sexp[idx], list):
            mod = sexp[idx]
            if len(mod) >= 2 and tok_text(mod[0]).upper() == "UNCHANGEDSINCE":
                unchangedsince = int(tok_text(mod[1]))
            idx += 1

        if idx + 1 >= len(sexp):
            await self.send_reply(f"{tag} BAD STORE missing item or flags\r\n".encode("ascii"))
            return

        action = tok_text(sexp[idx]).upper()
        raw_flags = sexp[idx + 1]
        if isinstance(raw_flags, list):
            flag_list = [tok_text(x) for x in raw_flags if isinstance(x, ImapToken)]
        else:
            flag_list = [tok_text(raw_flags)]

        silent = action.endswith(".SILENT")
        base_action = action[:-7] if silent else action
        if base_action not in ("FLAGS", "+FLAGS", "-FLAGS"):
            await self.send_reply(f"{tag} BAD Unsupported STORE item {action}\r\n".encode("ascii"))
            return

        targets = match_sequence_set(fs, seq_spec, by_uid=by_uid)
        out = bytearray()
        modified_ids: list[int] = []

        for seq, msg in targets:
            if base_action == "FLAGS":
                updated, conflict = self.server.store.flag_message(
                    self.user, fs.name, msg.uid, replace=flag_list, unchangedsince=unchangedsince, origin_conn=self
                )
            elif base_action == "+FLAGS":
                updated, conflict = self.server.store.flag_message(
                    self.user, fs.name, msg.uid, add=flag_list, unchangedsince=unchangedsince, origin_conn=self
                )
            else:
                updated, conflict = self.server.store.flag_message(
                    self.user, fs.name, msg.uid, remove=flag_list, unchangedsince=unchangedsince, origin_conn=self
                )
            if conflict:
                modified_ids.append(msg.uid if by_uid else seq)
                continue
            if updated is not None and not silent:
                fl_s = " ".join(updated.flags)
                items = [f"FLAGS ({fl_s})"]
                if by_uid:
                    items.insert(0, f"UID {updated.uid}")
                if self.condstore_enabled or unchangedsince is not None:
                    items.append(f"MODSEQ ({updated.modseq})")
                out.extend(f"* {seq} FETCH ({' '.join(items)})\r\n".encode("ascii"))

        await self.flush_pending(allow_expunge=False)
        if modified_ids:
            out.extend(
                f"{tag} OK [MODIFIED {compress_uid_set(modified_ids)}] STORE completed with conflicts\r\n".encode("ascii")
            )
        else:
            out.extend(f"{tag} OK STORE completed\r\n".encode("ascii"))
        await self.send_reply(bytes(out))

    async def _cmd_copy(
        self, tag: str, fs: FolderState, tokens: list[ImapToken], *, by_uid: bool
    ) -> None:
        assert self.user is not None and self.mailbox is not None
        sexp, _ = parse_imap_sexp(tokens)
        if len(sexp) < 2:
            await self.send_reply(f"{tag} BAD COPY syntax\r\n".encode("ascii"))
            return
        dst_name = tok_text(sexp[1])
        if self.mailbox.get_folder(dst_name) is None:
            await self.send_reply(f"{tag} NO [TRYCREATE] Destination mailbox does not exist\r\n".encode("ascii"))
            return
        targets = match_sequence_set(fs, tok_text(sexp[0]), by_uid=by_uid)
        uids = [m.uid for _, m in targets]
        dst_uv, src_uids, dst_uids = self.server.store.copy_messages(
            self.user, fs.name, dst_name, uids, origin_conn=self
        )
        await self.flush_pending(allow_expunge=True)
        if self.has_cap("UIDPLUS") and src_uids:
            await self.send_reply(
                f"{tag} OK [COPYUID {dst_uv} {compress_uid_set(src_uids)} {compress_uid_set(dst_uids)}] COPY completed\r\n".encode("ascii")
            )
        else:
            await self.send_reply(f"{tag} OK COPY completed\r\n".encode("ascii"))

    async def _cmd_move(
        self, tag: str, fs: FolderState, tokens: list[ImapToken], *, by_uid: bool
    ) -> None:
        assert self.user is not None and self.mailbox is not None
        if self.read_only:
            await self.send_reply(f"{tag} NO Mailbox is read-only\r\n".encode("ascii"))
            return
        sexp, _ = parse_imap_sexp(tokens)
        if len(sexp) < 2:
            await self.send_reply(f"{tag} BAD MOVE syntax\r\n".encode("ascii"))
            return
        dst_name = tok_text(sexp[1])
        if self.mailbox.get_folder(dst_name) is None:
            await self.send_reply(f"{tag} NO [TRYCREATE] Destination mailbox does not exist\r\n".encode("ascii"))
            return
        targets = match_sequence_set(fs, tok_text(sexp[0]), by_uid=by_uid)
        uids = [m.uid for _, m in targets]
        dst_uv, src_uids, dst_uids, exp_pairs = self.server.store.move_messages(
            self.user, fs.name, dst_name, uids, origin_conn=self
        )
        out = bytearray()
        if self.has_cap("UIDPLUS") and src_uids:
            out.extend(
                f"* OK [COPYUID {dst_uv} {compress_uid_set(src_uids)} {compress_uid_set(dst_uids)}] Moved\r\n".encode("ascii")
            )
        out.extend(self._fmt_expunge_responses(exp_pairs))
        await self.flush_pending(allow_expunge=True)
        out.extend(f"{tag} OK MOVE completed\r\n".encode("ascii"))
        await self.send_reply(bytes(out))

    async def _cmd_fetch(
        self, tag: str, fs: FolderState, tokens: list[ImapToken], *, by_uid: bool
    ) -> None:
        assert self.user is not None
        sexp, _ = parse_imap_sexp(tokens)
        if len(sexp) < 2:
            await self.send_reply(f"{tag} BAD FETCH syntax\r\n".encode("ascii"))
            return

        seq_spec = tok_text(sexp[0])
        raw_items = sexp[1]
        if isinstance(raw_items, list):
            item_specs = [tok_text(x) for x in raw_items if isinstance(x, ImapToken)]
        else:
            macro = tok_text(raw_items).upper()
            if macro == "ALL":
                item_specs = ["FLAGS", "INTERNALDATE", "RFC822.SIZE", "ENVELOPE"]
            elif macro == "FAST":
                item_specs = ["FLAGS", "INTERNALDATE", "RFC822.SIZE"]
            elif macro == "FULL":
                item_specs = ["FLAGS", "INTERNALDATE", "RFC822.SIZE", "ENVELOPE", "BODY"]
            else:
                item_specs = [tok_text(raw_items)]

        # Optional FETCH modifiers: (CHANGEDSINCE <n> [VANISHED])
        changedsince: int | None = None
        want_vanished = False
        if len(sexp) > 2 and isinstance(sexp[2], list):
            mods = sexp[2]
            i = 0
            while i < len(mods):
                k = tok_text(mods[i]).upper() if isinstance(mods[i], ImapToken) else ""
                if k == "CHANGEDSINCE" and i + 1 < len(mods):
                    changedsince = int(tok_text(mods[i + 1]))
                    i += 2
                elif k == "VANISHED":
                    want_vanished = True
                    i += 1
                else:
                    i += 1

        if want_vanished and (not by_uid or not self.qresync_enabled or changedsince is None):
            await self.send_reply(f"{tag} BAD VANISHED requires UID FETCH, QRESYNC, and CHANGEDSINCE\r\n".encode("ascii"))
            return

        # Normalize item specs: ensure UID on UID FETCH, MODSEQ on CHANGEDSINCE
        upper_set = {s.upper() for s in item_specs}
        if by_uid and "UID" not in upper_set:
            item_specs.insert(0, "UID")
            upper_set.add("UID")
        if changedsince is not None and "MODSEQ" not in upper_set:
            item_specs.append("MODSEQ")
            upper_set.add("MODSEQ")

        parsed_items = [_parse_fetch_item(spec) for spec in item_specs]

        out = bytearray()

        # RFC 7162 VANISHED (EARLIER) for expunged UIDs in the requested range
        if want_vanished and changedsince is not None and fs.expunged:
            max_uid = max(fs.uidnext - 1, 1)
            uid_ranges = parse_sequence_set(seq_spec, max_uid)
            vanished_uids = sorted(
                {
                    u
                    for u, ms in fs.expunged
                    if ms > changedsince and any(lo <= u <= hi for lo, hi in uid_ranges)
                }
            )
            if vanished_uids:
                out.extend(
                    f"* VANISHED (EARLIER) {compress_uid_set(vanished_uids)}\r\n".encode("ascii")
                )

        targets = match_sequence_set(fs, seq_spec, by_uid=by_uid)
        for seq, msg in targets:
            if changedsince is not None and msg.modseq <= changedsince:
                continue

            # If any non-PEEK BODY[...] or RFC822/RFC822.TEXT is requested in read-write mode, set \Seen
            marks_seen = any(it.sets_seen for it in parsed_items)
            added_seen = False
            if marks_seen and not self.read_only and not (msg.flags_mask & FLAG_SEEN):
                self.server.store.flag_message(
                    self.user, fs.name, msg.uid, add=(r"\Seen",), origin_conn=self
                )
                added_seen = True

            fields_b: list[bytes] = []
            seen_flags_emitted = False
            for it in parsed_items:
                if it.kind == "FLAGS":
                    seen_flags_emitted = True
                fields_b.append(_eval_fetch_item(it, msg, self.user))
            if added_seen and not seen_flags_emitted:
                fl_s = " ".join(msg.flags)
                fields_b.append(f"FLAGS ({fl_s})".encode("ascii"))

            out.extend(f"* {seq} FETCH (".encode("ascii"))
            out.extend(b" ".join(fields_b))
            out.extend(b")\r\n")

            # Flush periodically on very large multi-MB fetches so memory stays bounded
            if len(out) >= 256 * 1024:
                await self.send_reply(bytes(out))
                out.clear()

        await self.flush_pending(allow_expunge=False)
        out.extend(f"{tag} OK FETCH completed\r\n".encode("ascii"))
        await self.send_reply(bytes(out))

    async def _cmd_search(
        self, tag: str, fs: FolderState, tokens: list[ImapToken], *, by_uid: bool
    ) -> None:
        assert self.user is not None
        sexp, _ = parse_imap_sexp(tokens)
        idx = 0
        if idx < len(sexp) and isinstance(sexp[idx], ImapToken) and tok_text(sexp[idx]).upper() == "CHARSET":
            if idx + 1 >= len(sexp):
                await self.send_reply(f"{tag} BAD Missing CHARSET argument\r\n".encode("ascii"))
                return
            cs = tok_text(sexp[idx + 1]).upper()
            if cs not in ("UTF-8", "UTF8", "US-ASCII", "ASCII"):
                await self.send_reply(f"{tag} NO [BADCHARSET (UTF-8 US-ASCII)] Unsupported charset\r\n".encode("ascii"))
                return
            idx += 2

        try:
            pred, consumed = _parse_search_conjunction(sexp[idx:], fs, self.user)
            if consumed != len(sexp) - idx:
                raise ValueError("unexpected trailing tokens in SEARCH")
        except Exception as exc:
            await self.send_reply(f"{tag} BAD SEARCH parse error: {exc}\r\n".encode("ascii"))
            return

        hits: list[str] = []
        for seq, msg in enumerate(fs.messages, start=1):
            if pred(seq, msg):
                hits.append(str(msg.uid if by_uid else seq))

        await self.flush_pending(allow_expunge=False)
        if hits:
            line = f"* SEARCH {' '.join(hits)}\r\n{tag} OK SEARCH completed\r\n".encode("ascii")
        else:
            line = f"* SEARCH\r\n{tag} OK SEARCH completed\r\n".encode("ascii")
        await self.send_reply(line)


# ---------------------------------------------------------------------------
# IMAP FETCH item parser & evaluator
# ---------------------------------------------------------------------------


@dataclass(slots=True)
class FetchItem:
    kind: str  # FLAGS, UID, INTERNALDATE, RFC822.SIZE, ENVELOPE, BODYSTRUCTURE, BODY, MODSEQ, RFC822, RFC822.HEADER, RFC822.TEXT, BODY_SECTION
    section_label: str = ""  # Exact label inside BODY[...] for reply
    nums: list[int] = field(default_factory=list)
    subspec: str = ""  # "", "HEADER", "TEXT", "MIME", "HEADER.FIELDS", "HEADER.FIELDS.NOT"
    header_fields: set[str] = field(default_factory=set)
    partial: tuple[int, int] | None = None
    sets_seen: bool = False


_BODY_SEC_RE = re.compile(
    r"^(BODY(?:\.PEEK)?)\[(.*)\](?:<(\d+)\.(\d+)>)?$",
    re.IGNORECASE,
)


def _parse_fetch_item(spec: str) -> FetchItem:
    up = spec.upper()
    if up in ("FLAGS", "UID", "INTERNALDATE", "RFC822.SIZE", "ENVELOPE", "BODYSTRUCTURE", "BODY", "MODSEQ"):
        return FetchItem(kind=up)
    if up == "RFC822":
        return FetchItem(kind="RFC822", sets_seen=True)
    if up == "RFC822.HEADER":
        return FetchItem(kind="RFC822.HEADER", sets_seen=False)
    if up == "RFC822.TEXT":
        return FetchItem(kind="RFC822.TEXT", sets_seen=True)

    m = _BODY_SEC_RE.match(spec)
    if not m:
        raise ValueError(f"unsupported FETCH item: {spec}")
    head, inner, p_off, p_len = m.groups()
    is_peek = head.upper() == "BODY.PEEK"
    partial = (int(p_off), int(p_len)) if p_off is not None and p_len is not None else None

    inner_s = inner.strip()
    if not inner_s:
        return FetchItem(
            kind="BODY_SECTION",
            section_label="",
            partial=partial,
            sets_seen=not is_peek,
        )

    # Parse optional leading dotted numbers (e.g. "1.2.MIME", "1.HEADER.FIELDS (From)")
    nums: list[int] = []
    rest = inner_s
    num_m = re.match(r"^(\d+(?:\.\d+)*)(?:\.(.*))?$", inner_s)
    if num_m:
        nums = [int(x) for x in num_m.group(1).split(".")]
        rest = (num_m.group(2) or "").strip()

    subspec = ""
    hdr_fields: set[str] = set()
    label_tail = ""
    if rest:
        ru = rest.upper()
        if ru in ("HEADER", "TEXT", "MIME"):
            subspec = ru
            label_tail = ru
        elif ru.startswith("HEADER.FIELDS.NOT") or ru.startswith("HEADER.FIELDS"):
            is_not = ru.startswith("HEADER.FIELDS.NOT")
            subspec = "HEADER.FIELDS.NOT" if is_not else "HEADER.FIELDS"
            lp = rest.find("(")
            rp = rest.rfind(")")
            inner_list = rest[lp + 1 : rp] if lp != -1 and rp != -1 else ""
            raw_names = [w.strip('"') for w in inner_list.split() if w.strip('"')]
            hdr_fields = {w.lower() for w in raw_names}
            # Preserve clean uppercase field list for strict imap-codec matching
            label_tail = f"{subspec} ({' '.join(raw_names)})"
        else:
            raise ValueError(f"unsupported BODY section: {inner_s}")

    if nums and label_tail:
        section_label = f"{'.'.join(str(x) for x in nums)}.{label_tail}"
    elif nums:
        section_label = ".".join(str(x) for x in nums)
    else:
        section_label = label_tail

    return FetchItem(
        kind="BODY_SECTION",
        section_label=section_label,
        nums=nums,
        subspec=subspec,
        header_fields=hdr_fields,
        partial=partial,
        sets_seen=not is_peek,
    )


def _extract_body_section(it: FetchItem, msg: StoredMessage, user_email: str) -> bytes | None:
    src = msg.source
    # Fast path for LazyLargeMessage so HEADER / part 1 / part 1.MIME / part 2.MIME never allocate 3 MB!
    if isinstance(src, LazyLargeMessage):
        if not it.nums and it.subspec == "":
            return src.build_raw()
        if not it.nums and it.subspec == "HEADER":
            return src.header_bytes
        if not it.nums and it.subspec == "TEXT":
            return src.build_raw()[len(src.header_bytes) :]
        if not it.nums and it.subspec == "HEADER.FIELDS":
            return filter_header_fields(src.header_bytes, it.header_fields, negate=False)
        if not it.nums and it.subspec == "HEADER.FIELDS.NOT":
            return filter_header_fields(src.header_bytes, it.header_fields, negate=True)
        if it.nums == [1] and it.subspec == "":
            return src.text_body
        if it.nums == [1] and it.subspec == "MIME":
            return src.part1_mime
        if it.nums == [2] and it.subspec == "MIME":
            return src.part2_mime
        if it.nums == [2] and it.subspec == "":
            return src.build_attachment_b64()
        return None

    # Fast path for bulk int messages
    if isinstance(src, int):
        if not it.nums and it.subspec in ("HEADER", "HEADER.FIELDS", "HEADER.FIELDS.NOT"):
            hdr = msg.header_bytes(user_email)
            if it.subspec == "HEADER":
                return hdr
            return filter_header_fields(hdr, it.header_fields, negate=(it.subspec == "HEADER.FIELDS.NOT"))
        hdr, body, p1, p2, _ = build_bulk_parts(src, msg.ts, user_email)
        if not it.nums and it.subspec == "":
            return hdr + body
        if not it.nums and it.subspec == "TEXT":
            return body
        if p2 is None:
            # Single-part text/plain
            if it.nums == [1] and it.subspec == "":
                return body
            if it.nums == [1] and it.subspec == "MIME":
                return hdr
            return None
        if it.nums == [1] and it.subspec == "":
            return p1
        if it.nums == [1] and it.subspec == "MIME":
            return b'Content-Type: text/plain; charset="utf-8"\r\nContent-Transfer-Encoding: 7bit\r\n\r\n'
        if it.nums == [2] and it.subspec == "":
            return p2
        if it.nums == [2] and it.subspec == "MIME":
            return b'Content-Type: text/html; charset="utf-8"\r\nContent-Transfer-Encoding: 7bit\r\n\r\n'
        return None

    parsed = msg.parsed(user_email)
    if not it.nums:
        if it.subspec == "":
            return parsed.raw
        if it.subspec == "HEADER":
            return parsed.header_bytes
        if it.subspec == "TEXT":
            return parsed.body_bytes
        if it.subspec == "HEADER.FIELDS":
            return filter_header_fields(parsed.header_bytes, it.header_fields, negate=False)
        if it.subspec == "HEADER.FIELDS.NOT":
            return filter_header_fields(parsed.header_bytes, it.header_fields, negate=True)
        return None

    part = resolve_part(parsed, it.nums)
    if part is None:
        return None
    if it.subspec == "":
        return part.body_bytes
    if it.subspec == "MIME":
        return part.mime_header_bytes
    if it.subspec == "HEADER":
        return part.embedded.header_bytes if part.embedded is not None else part.mime_header_bytes
    if it.subspec == "TEXT":
        return part.embedded.body_bytes if part.embedded is not None else part.body_bytes
    if it.subspec in ("HEADER.FIELDS", "HEADER.FIELDS.NOT"):
        target_hdr = part.embedded.header_bytes if part.embedded is not None else part.mime_header_bytes
        return filter_header_fields(target_hdr, it.header_fields, negate=(it.subspec == "HEADER.FIELDS.NOT"))
    return None


def _eval_fetch_item(it: FetchItem, msg: StoredMessage, user_email: str) -> bytes:
    k = it.kind
    if k == "UID":
        return f"UID {msg.uid}".encode("ascii")
    if k == "FLAGS":
        return f"FLAGS ({' '.join(msg.flags)})".encode("ascii")
    if k == "INTERNALDATE":
        return b"INTERNALDATE " + fmt_internaldate(msg.ts)
    if k == "RFC822.SIZE":
        return f"RFC822.SIZE {msg.rfc822_size(user_email)}".encode("ascii")
    if k == "MODSEQ":
        return f"MODSEQ ({msg.modseq})".encode("ascii")
    if k == "ENVELOPE":
        return b"ENVELOPE " + fmt_envelope_fast(msg, user_email)
    if k == "BODYSTRUCTURE":
        return b"BODYSTRUCTURE " + fmt_bodystructure_fast(msg, user_email, extensible=True)
    if k == "BODY":
        return b"BODY " + fmt_bodystructure_fast(msg, user_email, extensible=False)
    if k == "RFC822":
        return b"RFC822 " + imap_literal(msg.raw_bytes(user_email))
    if k == "RFC822.HEADER":
        return b"RFC822.HEADER " + imap_literal(msg.header_bytes(user_email))
    if k == "RFC822.TEXT":
        p = msg.parsed(user_email)
        return b"RFC822.TEXT " + imap_literal(p.body_bytes)

    # BODY_SECTION
    data = _extract_body_section(it, msg, user_email)
    if data is None:
        return f"BODY[{it.section_label}] NIL".encode("ascii")
    if it.partial is not None:
        off, length = it.partial
        sliced = data[off : off + length]
        return f"BODY[{it.section_label}]<{off}> ".encode("ascii") + imap_literal(sliced)
    return f"BODY[{it.section_label}] ".encode("ascii") + imap_literal(data)


# ---------------------------------------------------------------------------
# IMAP SEARCH parser & evaluator
# ---------------------------------------------------------------------------


def _parse_search_conjunction(
    items: list[Any], fs: FolderState, user_email: str
) -> tuple[Any, int]:
    preds = []
    pos = 0
    while pos < len(items):
        p, pos = _parse_search_key(items, pos, fs, user_email)
        preds.append(p)
    if not preds:
        return (lambda seq, msg: True), pos
    if len(preds) == 1:
        return preds[0], pos
    return (lambda seq, msg: all(p(seq, msg) for p in preds)), pos


def _parse_search_key(
    items: list[Any], pos: int, fs: FolderState, user_email: str
) -> tuple[Any, int]:
    cur = items[pos]
    if isinstance(cur, list):
        p, _ = _parse_search_conjunction(cur, fs, user_email)
        return p, pos + 1

    key = tok_text(cur).upper()
    pos += 1

    if key == "ALL":
        return (lambda seq, msg: True), pos
    if key == "SEEN":
        return (lambda seq, msg: bool(msg.flags_mask & FLAG_SEEN)), pos
    if key == "UNSEEN":
        return (lambda seq, msg: not (msg.flags_mask & FLAG_SEEN)), pos
    if key == "FLAGGED":
        return (lambda seq, msg: bool(msg.flags_mask & FLAG_FLAGGED)), pos
    if key == "UNFLAGGED":
        return (lambda seq, msg: not (msg.flags_mask & FLAG_FLAGGED)), pos
    if key == "ANSWERED":
        return (lambda seq, msg: bool(msg.flags_mask & FLAG_ANSWERED)), pos
    if key == "UNANSWERED":
        return (lambda seq, msg: not (msg.flags_mask & FLAG_ANSWERED)), pos
    if key == "DELETED":
        return (lambda seq, msg: bool(msg.flags_mask & FLAG_DELETED)), pos
    if key == "UNDELETED":
        return (lambda seq, msg: not (msg.flags_mask & FLAG_DELETED)), pos
    if key == "DRAFT":
        return (lambda seq, msg: bool(msg.flags_mask & FLAG_DRAFT)), pos
    if key == "UNDRAFT":
        return (lambda seq, msg: not (msg.flags_mask & FLAG_DRAFT)), pos
    if key in ("RECENT", "NEW"):
        return (lambda seq, msg: False), pos
    if key == "OLD":
        return (lambda seq, msg: True), pos

    if key == "NOT":
        sub, pos = _parse_search_key(items, pos, fs, user_email)
        return (lambda seq, msg, s=sub: not s(seq, msg)), pos

    if key == "OR":
        a, pos = _parse_search_key(items, pos, fs, user_email)
        b, pos = _parse_search_key(items, pos, fs, user_email)
        return (lambda seq, msg, x=a, y=b: x(seq, msg) or y(seq, msg)), pos

    if key == "UID":
        spec = tok_text(items[pos])
        pos += 1
        max_uid = fs.messages[-1].uid if fs.messages else 0
        ranges = parse_sequence_set(spec, max_uid)
        return (lambda seq, msg, r=ranges: any(lo <= msg.uid <= hi for lo, hi in r)), pos

    if key in ("SINCE", "SENTSINCE"):
        d = parse_imap_date(tok_text(items[pos]))
        pos += 1
        return (lambda seq, msg, dd=d: datetime.fromtimestamp(msg.ts, tz=timezone.utc).date() >= dd), pos

    if key in ("BEFORE", "SENTBEFORE"):
        d = parse_imap_date(tok_text(items[pos]))
        pos += 1
        return (lambda seq, msg, dd=d: datetime.fromtimestamp(msg.ts, tz=timezone.utc).date() < dd), pos

    if key in ("ON", "SENTON"):
        d = parse_imap_date(tok_text(items[pos]))
        pos += 1
        return (lambda seq, msg, dd=d: datetime.fromtimestamp(msg.ts, tz=timezone.utc).date() == dd), pos

    if key == "LARGER":
        n = int(tok_text(items[pos]))
        pos += 1
        return (lambda seq, msg, lim=n: msg.rfc822_size(user_email) > lim), pos

    if key == "SMALLER":
        n = int(tok_text(items[pos]))
        pos += 1
        return (lambda seq, msg, lim=n: msg.rfc822_size(user_email) < lim), pos

    if key == "KEYWORD":
        kw = tok_text(items[pos]).lower()
        pos += 1
        return (lambda seq, msg, k=kw: any(f.lower() == k for f in msg.flags)), pos

    if key == "UNKEYWORD":
        kw = tok_text(items[pos]).lower()
        pos += 1
        return (lambda seq, msg, k=kw: all(f.lower() != k for f in msg.flags)), pos

    if key == "MODSEQ":
        # MODSEQ <n> or MODSEQ "<entry>" <type> <n>
        tok_v = tok_text(items[pos])
        if tok_v.isdigit():
            n = int(tok_v)
            pos += 1
        else:
            n = int(tok_text(items[pos + 2]))
            pos += 3
        return (lambda seq, msg, lim=n: msg.modseq >= lim), pos

    if key == "HEADER":
        hname = tok_text(items[pos]).lower()
        needle = tok_text(items[pos + 1]).lower()
        pos += 2

        def _match_header(seq: int, msg: StoredMessage, hn: str = hname, nd: str = needle) -> bool:
            if hn in ("message-id", "from", "to", "subject"):
                f_h, t_h, s_h, m_h = msg.fast_search_fields(user_email)
                if hn == "message-id":
                    return nd in m_h.lower()
                if hn == "from":
                    return nd in f_h.lower()
                if hn == "to":
                    return nd in t_h.lower()
                if hn == "subject":
                    return nd in s_h.lower()
            if isinstance(msg.source, int):
                return False
            p = msg.parsed(user_email)
            vals = p.headers.get(hn)
            if not vals:
                return False
            for v in vals:
                if nd in v.decode("utf-8", errors="replace").lower():
                    return True
                if nd in decode_header_text(v).lower():
                    return True
            return False

        return _match_header, pos

    if key in ("FROM", "TO", "CC", "BCC", "SUBJECT"):
        needle = tok_text(items[pos]).lower()
        pos += 1
        hdr_k = key.lower()

        def _match_std_hdr(seq: int, msg: StoredMessage, hk: str = hdr_k, nd: str = needle) -> bool:
            if hk in ("from", "to", "subject"):
                f_h, t_h, s_h, _ = msg.fast_search_fields(user_email)
                target = f_h if hk == "from" else (t_h if hk == "to" else s_h)
                if nd in target.lower():
                    return True
                if isinstance(msg.source, (int, LazyLargeMessage)):
                    return False
            p = msg.parsed(user_email)
            for v in p.headers.get(hk, ()):
                if nd in v.decode("utf-8", errors="replace").lower() or nd in decode_header_text(v).lower():
                    return True
            return False

        return _match_std_hdr, pos

    if key == "BODY":
        needle = tok_text(items[pos]).lower()
        pos += 1
        return (lambda seq, msg, nd=needle: nd in msg.fast_body_text(user_email).lower()), pos

    if key == "TEXT":
        needle = tok_text(items[pos]).lower()
        pos += 1

        def _match_text(seq: int, msg: StoredMessage, nd: str = needle) -> bool:
            f_h, t_h, s_h, m_h = msg.fast_search_fields(user_email)
            if nd in s_h.lower() or nd in f_h.lower() or nd in t_h.lower() or nd in m_h.lower():
                return True
            if nd in msg.fast_body_text(user_email).lower():
                return True
            if isinstance(msg.source, bytes):
                return nd in msg.header_bytes(user_email).decode("utf-8", errors="replace").lower()
            return False

        return _match_text, pos

    # Bare sequence-number set (e.g., "UID SEARCH 1:512 ALL")
    if re.match(r"^[\d:*]+(?:,[\d:*]+)*$", key):
        ranges = parse_sequence_set(key, len(fs.messages))
        return (lambda seq, msg, r=ranges: any(lo <= seq <= hi for lo, hi in r)), pos

    raise ValueError(f"unsupported search key: {key}")


def _imap_wildcard_regex(pattern: str) -> re.Pattern[str]:
    out = ["^"]
    for ch in pattern:
        if ch == "*":
            out.append(".*")
        elif ch == "%":
            out.append("[^/]*")
        else:
            out.append(re.escape(ch))
    out.append("$")
    return re.compile("".join(out), re.IGNORECASE)


# ---------------------------------------------------------------------------
# SMTP Submission Session (implicit TLS 1465 & STARTTLS 1587)
# ---------------------------------------------------------------------------

_SMTP_ADDR_RE = re.compile(r"<([^>]*)>")


class SmtpSession(ServerConnection):
    """Per-connection ESMTP submission handler."""

    def __init__(
        self,
        server: "MailServer",
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        *,
        tls: bool,
    ) -> None:
        super().__init__(server, "smtp", reader, writer, tls=tls)
        self.helo_done = False
        self.mail_from: str | None = None
        self.rcpt_to: list[str] = []

    async def run(self) -> None:
        try:
            await self._run_connect_hook()
            await self.send_reply(f"220 {MAIL_DOMAIN} ESMTP Aplos Mail test server\r\n".encode("ascii"))
            while not self._dropped:
                line = await self.read_line()
                if line is None:
                    break
                text = line.rstrip(b"\r\n").decode("utf-8", errors="replace")
                if not text:
                    continue
                verb, _, rest = text.partition(" ")
                verb_u = verb.upper()
                should_stop = await self.dispatch_command(
                    "", verb_u, rest, self._handle_command
                )
                if should_stop:
                    break
        except (DropConnection, asyncio.IncompleteReadError, ConnectionResetError, BrokenPipeError, OSError):
            pass
        finally:
            self.server._unregister_smtp(self)
            try:
                if not self.writer.is_closing():
                    self.writer.close()
                    await self.writer.wait_closed()
            except Exception:
                pass

    async def _handle_command(self, _tag: str, verb: str, arg: str) -> bool:
        if verb == "EHLO":
            self.helo_done = True
            lines = [
                f"250-{MAIL_DOMAIN}",
                f"250-SIZE {MAX_MESSAGE_SIZE}",
                "250-8BITMIME",
                "250-SMTPUTF8",
            ]
            if not self.tls:
                lines.append("250-STARTTLS")
            lines.append("250 AUTH PLAIN LOGIN")
            await self.send_reply(("\r\n".join(lines) + "\r\n").encode("ascii"))
            return False

        if verb == "HELO":
            self.helo_done = True
            await self.send_reply(f"250 {MAIL_DOMAIN}\r\n".encode("ascii"))
            return False

        if verb == "STARTTLS":
            if self.tls:
                await self.send_reply(b"503 5.5.1 Already using TLS\r\n")
                return False
            await self.send_reply(b"220 2.0.0 Ready to start TLS\r\n")
            await self.writer.start_tls(self.server.ssl_context)
            self.tls = True
            self.helo_done = False
            self.mail_from = None
            self.rcpt_to.clear()
            return False

        if verb == "AUTH":
            if not self.tls:
                await self.send_reply(b"538 5.7.11 Encryption required for authentication\r\n")
                return False
            mech, _, ir = arg.strip().partition(" ")
            mech_u = mech.upper()
            ir = ir.strip()
            if mech_u == "PLAIN":
                if not ir:
                    await self.send_reply(b"334 \r\n")
                    line = await self.read_line()
                    if line is None:
                        raise DropConnection()
                    ir = line.strip().decode("ascii", errors="replace")
                try:
                    raw = base64.b64decode(ir)
                    parts = raw.split(b"\x00")
                    if len(parts) != 3:
                        raise ValueError("bad PLAIN")
                    user = parts[1].decode("utf-8")
                    pw = parts[2].decode("utf-8")
                except Exception:
                    await self.send_reply(b"535 5.7.8 Authentication credentials invalid\r\n")
                    return False
                norm = check_credentials(self.server, user, pw)
                if norm is None:
                    await self.send_reply(b"535 5.7.8 Authentication credentials invalid\r\n")
                    return False
                self.user = norm
                await self.send_reply(b"235 2.7.0 Authentication successful\r\n")
                return False

            if mech_u == "LOGIN":
                if not ir:
                    await self.send_reply(b"334 VXNlcm5hbWU6\r\n")
                    u_line = await self.read_line()
                    if u_line is None:
                        raise DropConnection()
                    ir = u_line.strip().decode("ascii", errors="replace")
                await self.send_reply(b"334 UGFzc3dvcmQ6\r\n")
                p_line = await self.read_line()
                if p_line is None:
                    raise DropConnection()
                p_b64 = p_line.strip().decode("ascii", errors="replace")
                try:
                    user = base64.b64decode(ir).decode("utf-8")
                    pw = base64.b64decode(p_b64).decode("utf-8")
                except Exception:
                    await self.send_reply(b"535 5.7.8 Authentication credentials invalid\r\n")
                    return False
                norm = check_credentials(self.server, user, pw)
                if norm is None:
                    await self.send_reply(b"535 5.7.8 Authentication credentials invalid\r\n")
                    return False
                self.user = norm
                await self.send_reply(b"235 2.7.0 Authentication successful\r\n")
                return False

            await self.send_reply(b"504 5.5.4 Unrecognized authentication type\r\n")
            return False

        if verb == "MAIL":
            if self.user is None:
                await self.send_reply(b"530 5.7.0 Authentication required\r\n")
                return False
            m = _SMTP_ADDR_RE.search(arg)
            if not m:
                await self.send_reply(b"501 5.1.7 Bad sender address syntax\r\n")
                return False
            # Check optional ESMTP parameters (SIZE=..., BODY=..., SMTPUTF8)
            tail = arg[m.end() :].strip()
            for param in tail.split():
                if param.upper().startswith("SIZE="):
                    try:
                        sz = int(param.split("=", 1)[1])
                        if sz > MAX_MESSAGE_SIZE:
                            await self.send_reply(b"552 5.3.4 Message size exceeds fixed limit\r\n")
                            return False
                    except ValueError:
                        pass
            self.mail_from = m.group(1)
            self.rcpt_to.clear()
            await self.send_reply(b"250 2.1.0 OK\r\n")
            return False

        if verb == "RCPT":
            if self.mail_from is None:
                await self.send_reply(b"503 5.5.1 Need MAIL command\r\n")
                return False
            m = _SMTP_ADDR_RE.search(arg)
            if not m:
                await self.send_reply(b"501 5.1.3 Bad recipient address syntax\r\n")
                return False
            addr = m.group(1).strip()
            if not addr:
                await self.send_reply(b"501 5.1.3 Empty recipient\r\n")
                return False
            self.rcpt_to.append(addr)
            await self.send_reply(b"250 2.1.5 OK\r\n")
            return False

        if verb == "DATA":
            if self.mail_from is None or not self.rcpt_to:
                await self.send_reply(b"503 5.5.1 Need MAIL and RCPT commands\r\n")
                return False
            await self.send_reply(b"354 End data with <CR><LF>.<CR><LF>\r\n")
            buf = bytearray()
            too_big = False
            while True:
                line = await self.read_line(max_len=1024 * 1024)
                if line is None:
                    raise DropConnection()
                if line in (b".\r\n", b".\n"):
                    break
                if line.startswith(b".."):
                    line = line[1:]
                if not too_big:
                    buf.extend(line)
                    if len(buf) > MAX_MESSAGE_SIZE:
                        too_big = True
                        buf.clear()

            fault = self.server.fault
            drop = fault.smtp_drop
            fault.smtp_drop = None
            if drop == "before":
                raise DropConnection()
            fault_reject = fault.smtp_reject or next((fault.smtp_reject_to[a.lower()] for a in self.rcpt_to if a.lower() in fault.smtp_reject_to), None)
            if not fault_reject and fault.smtp_own is not None:
                froms = {self.mail_from.lower(), *(a.lower() for _, a in email.utils.getaddresses([str(email.message_from_bytes(bytes(buf)).get("From", ""))]))}
                if not froms <= {a.lower() for a in fault.smtp_own}:
                    fault_reject = "550 5.7.0 From address is not one of your addresses"
            if fault_reject:
                msg_line = fault_reject.rstrip("\r\n") + "\r\n"
                self.mail_from = None
                self.rcpt_to.clear()
                await self.send_reply(msg_line.encode("utf-8"))
                return False
            if too_big:
                self.mail_from = None
                self.rcpt_to.clear()
                await self.send_reply(b"552 5.3.4 Message size exceeds fixed limit\r\n")
                return False

            self.server.store.record_sent(
                mail_from=self.mail_from,
                rcpt_to=list(self.rcpt_to),
                raw=bytes(buf),
            )
            self.mail_from = None
            self.rcpt_to.clear()
            if drop == "after":
                raise DropConnection()
            await self.send_reply(b"250 2.0.0 OK queued\r\n")
            return False

        if verb == "RSET":
            self.mail_from = None
            self.rcpt_to.clear()
            await self.send_reply(b"250 2.0.0 OK\r\n")
            return False

        if verb == "NOOP":
            await self.send_reply(b"250 2.0.0 OK\r\n")
            return False

        if verb == "VRFY":
            await self.send_reply(b"252 2.5.2 Cannot VRFY user\r\n")
            return False

        if verb == "QUIT":
            await self.send_reply(b"221 2.0.0 Bye\r\n")
            return True

        await self.send_reply(f"500 5.5.2 Command unrecognized: {verb}\r\n".encode("ascii"))
        return False


# ---------------------------------------------------------------------------
# Plain HTTP JSON Control Server (127.0.0.1:1080)
# ---------------------------------------------------------------------------


async def _handle_http(server: "MailServer", reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
    try:
        req_line = await reader.readline()
        if not req_line:
            return
        parts = req_line.decode("latin-1").strip().split(" ")
        if len(parts) < 2:
            await _send_http_json(writer, 400, {"error": "bad request"})
            return
        method, target = parts[0].upper(), parts[1]

        headers: dict[str, str] = {}
        while True:
            hline = await reader.readline()
            if not hline or hline in (b"\r\n", b"\n"):
                break
            k, _, v = hline.decode("latin-1").partition(":")
            headers[k.strip().lower()] = v.strip()

        body = b""
        if "content-length" in headers:
            cl = int(headers["content-length"])
            if cl > 0:
                body = await reader.readexactly(cl)

        parsed = urllib.parse.urlsplit(target)
        path = parsed.path
        qs = urllib.parse.parse_qs(parsed.query)

        if method == "GET" and path == "/health":
            await _send_http_json(writer, 200, {"ok": True, "ports": server.ports})
            return

        if method == "GET" and path == "/stats":
            await _send_http_json(writer, 200, server.stats.to_dict())
            return

        if method == "GET" and path == "/sent":
            await _send_http_json(writer, 200, {"messages": server.store.sent_log})
            return

        if method == "GET" and path == "/state":
            user_list = qs.get("user")
            if not user_list or not user_list[0].strip():
                await _send_http_json(writer, 400, {"error": "missing user query parameter"})
                return
            all_flag = qs.get("all", ["0"])[0].lower() in ("1", "true", "yes")
            folder_q = qs.get("folder", [None])[0]
            state = server.store.get_state(user_list[0], all_messages=all_flag, folder=folder_q)
            await _send_http_json(writer, 200, state)
            return

        if method == "POST" and path == "/deliver":
            try:
                payload = json.loads(body.decode("utf-8")) if body else {}
            except json.JSONDecodeError as exc:
                await _send_http_json(writer, 400, {"error": f"invalid json: {exc}"})
                return
            user = payload.get("user")
            from_addr = payload.get("from")
            if not user or not from_addr:
                await _send_http_json(writer, 400, {"error": "user and from are required"})
                return
            result = server.store.deliver_composed(
                user=str(user),
                from_addr=str(from_addr),
                subject=str(payload.get("subject", "")),
                text=str(payload.get("text", "")),
                html=payload.get("html"),
                thread_of=payload.get("thread_of"),
            )
            await _send_http_json(writer, 200, result)
            return

        if method == "POST" and path == "/fault":
            try:
                payload = json.loads(body.decode("utf-8")) if body else {}
            except json.JSONDecodeError as exc:
                await _send_http_json(writer, 400, {"error": f"invalid json: {exc}"})
                return
            if not isinstance(payload, dict):
                await _send_http_json(writer, 400, {"error": "fault payload must be a JSON object"})
                return
            server.fault.update_from_dict(payload)
            await _send_http_json(writer, 200, {"ok": True, "fault": server.fault.to_dict()})
            return

        await _send_http_json(writer, 404, {"error": "not found"})
    except Exception as exc:
        try:
            await _send_http_json(writer, 500, {"error": str(exc)})
        except Exception:
            pass
    finally:
        try:
            if not writer.is_closing():
                writer.close()
                await writer.wait_closed()
        except Exception:
            pass


async def _send_http_json(writer: asyncio.StreamWriter, status: int, obj: Any) -> None:
    reasons = {200: "OK", 400: "Bad Request", 404: "Not Found", 500: "Internal Server Error"}
    raw = json.dumps(obj, ensure_ascii=False).encode("utf-8")
    resp = (
        f"HTTP/1.1 {status} {reasons.get(status, 'OK')}\r\n"
        f"Content-Type: application/json; charset=utf-8\r\n"
        f"Content-Length: {len(raw)}\r\n"
        f"Connection: close\r\n\r\n"
    ).encode("ascii") + raw
    writer.write(resp)
    await writer.drain()


# ---------------------------------------------------------------------------
# Main MailServer orchestrator (in-process & CLI)
# ---------------------------------------------------------------------------


class MailServer:
    """In-process and CLI local IMAP + SMTP + HTTP control test server."""

    def __init__(
        self,
        *,
        host: str = "127.0.0.1",
        imap_tls_port: int = 1993,
        imap_starttls_port: int = 1143,
        smtp_tls_port: int = 1465,
        smtp_starttls_port: int = 1587,
        http_port: int = 1080,
        mail_mode: str | int = "small",
        seed: int = DEFAULT_SEED,
        state_dir: str | Path | None = None,
        caps: str | list[str] | None = None,
        hook: Any = None,
        store: MailStore | None = None,
    ) -> None:
        if not _is_loopback_host(host):
            raise ValueError(f"MailServer must bind loopback only, refused host={host!r}")
        self.host = host
        self._req_ports = {
            "imap_tls": imap_tls_port,
            "imap_starttls": imap_starttls_port,
            "smtp_tls": smtp_tls_port,
            "smtp_starttls": smtp_starttls_port,
            "http": http_port,
        }
        self.ports: dict[str, Any] = {}
        self.caps: list[str] = (
            list(caps) if isinstance(caps, list) else parse_caps_option(caps)
        )
        self.hook = hook
        self.store = store if store is not None else MailStore(mail_mode=mail_mode, seed=seed)
        self.stats = ServerStats()
        self.fault = FaultConfig()

        self._owns_state_dir = state_dir is None
        self.state_dir = Path(state_dir) if state_dir is not None else Path(tempfile.mkdtemp(prefix="aplos-testserver-"))
        self.cert_path: Path | None = None
        self.key_path: Path | None = None
        self.ssl_context: ssl.SSLContext | None = None

        self._servers: list[asyncio.Server] = []
        self._tasks: set[asyncio.Task[Any]] = set()
        self._imap_sessions: set[ImapSession] = set()
        self._smtp_sessions: set[SmtpSession] = set()
        self._started = False

        self.store.add_listener(self._on_store_event)

    def _register_imap(self, sess: ImapSession) -> None:
        self._imap_sessions.add(sess)

    def _unregister_imap(self, sess: ImapSession) -> None:
        self._imap_sessions.discard(sess)

    def _unregister_smtp(self, sess: SmtpSession) -> None:
        self._smtp_sessions.discard(sess)

    def _on_store_event(self, ev: StoreEvent) -> None:
        """Push untagged EXISTS / EXPUNGE / VANISHED / FETCH to every other session of the user."""
        for sess in list(self._imap_sessions):
            if sess is ev.origin_conn:
                continue
            if sess.user != ev.user or sess.selected != ev.folder:
                continue
            if ev.kind == "exists":
                sess.queue_push(f"* {ev.exists} EXISTS\r\n".encode("ascii"))
            elif ev.kind == "expunge" and ev.expunged_pairs:
                sess.queue_push(sess._fmt_expunge_responses(ev.expunged_pairs))
            elif ev.kind == "flags" and ev.flags is not None:
                fl_s = " ".join(ev.flags)
                ms_s = f" MODSEQ ({ev.modseq})" if sess.condstore_enabled else ""
                sess.queue_push(
                    f"* {ev.seq} FETCH (UID {ev.uid} FLAGS ({fl_s}){ms_s})\r\n".encode("ascii")
                )

    def _spawn_conn(self, coro: Any) -> None:
        task = asyncio.create_task(coro)
        self._tasks.add(task)
        task.add_done_callback(self._tasks.discard)

    async def _accept_imap(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter, *, tls: bool) -> None:
        self.stats.connections_open += 1
        self.stats.connections_total += 1
        sess = ImapSession(self, reader, writer, tls=tls)
        try:
            await sess.run()
        finally:
            self.stats.connections_open -= 1

    async def _accept_smtp(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter, *, tls: bool) -> None:
        self.stats.connections_open += 1
        self.stats.connections_total += 1
        sess = SmtpSession(self, reader, writer, tls=tls)
        self._smtp_sessions.add(sess)
        try:
            await sess.run()
        finally:
            self.stats.connections_open -= 1

    async def start(self) -> dict[str, Any]:
        if self._started:
            return self.ports
        self.cert_path, self.key_path = ensure_cert(self.state_dir)
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(certfile=str(self.cert_path), keyfile=str(self.key_path))
        self.ssl_context = ctx

        s_imap_tls = await asyncio.start_server(
            lambda r, w: self._spawn_conn(self._accept_imap(r, w, tls=True)),
            self.host,
            self._req_ports["imap_tls"],
            ssl=ctx,
        )
        s_imap_stls = await asyncio.start_server(
            lambda r, w: self._spawn_conn(self._accept_imap(r, w, tls=False)),
            self.host,
            self._req_ports["imap_starttls"],
        )
        s_smtp_tls = await asyncio.start_server(
            lambda r, w: self._spawn_conn(self._accept_smtp(r, w, tls=True)),
            self.host,
            self._req_ports["smtp_tls"],
            ssl=ctx,
        )
        s_smtp_stls = await asyncio.start_server(
            lambda r, w: self._spawn_conn(self._accept_smtp(r, w, tls=False)),
            self.host,
            self._req_ports["smtp_starttls"],
        )
        s_http = await asyncio.start_server(
            lambda r, w: self._spawn_conn(_handle_http(self, r, w)),
            self.host,
            self._req_ports["http"],
        )
        self._servers = [s_imap_tls, s_imap_stls, s_smtp_tls, s_smtp_stls, s_http]
        self.ports = {
            "host": self.host,
            "imap_tls": s_imap_tls.sockets[0].getsockname()[1],
            "imap_starttls": s_imap_stls.sockets[0].getsockname()[1],
            "smtp_tls": s_smtp_tls.sockets[0].getsockname()[1],
            "smtp_starttls": s_smtp_stls.sockets[0].getsockname()[1],
            "http": s_http.sockets[0].getsockname()[1],
            "cert": str(self.cert_path),
        }
        self._started = True
        return self.ports

    async def stop(self) -> None:
        if not self._started:
            return
        self._started = False
        self.store.remove_listener(self._on_store_event)

        for srv in self._servers:
            srv.close()
        for sess in list(self._imap_sessions):
            sess.drop()
        for sess in list(self._smtp_sessions):
            sess.drop()

        tasks = list(self._tasks)
        for t in tasks:
            t.cancel()
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)

        for srv in self._servers:
            await srv.wait_closed()
        self._servers.clear()
        self._imap_sessions.clear()
        self._smtp_sessions.clear()

        if self._owns_state_dir and self.state_dir.exists():
            shutil.rmtree(self.state_dir, ignore_errors=True)

    async def __aenter__(self) -> "MailServer":
        await self.start()
        return self

    async def __aexit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        await self.stop()


# ---------------------------------------------------------------------------
# CLI entrypoint
# ---------------------------------------------------------------------------


def build_arg_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="Local IMAP + SMTP + HTTP control test server for Aplos Mail."
    )
    p.add_argument("--host", default="127.0.0.1", help="Loopback bind address (default: 127.0.0.1)")
    p.add_argument("--imap-tls-port", type=int, default=1993, help="IMAP implicit TLS port (default: 1993)")
    p.add_argument("--imap-starttls-port", type=int, default=1143, help="IMAP STARTTLS port (default: 1143)")
    p.add_argument("--smtp-tls-port", type=int, default=1465, help="SMTP implicit TLS port (default: 1465)")
    p.add_argument("--smtp-starttls-port", type=int, default=1587, help="SMTP STARTTLS port (default: 1587)")
    p.add_argument("--http-port", type=int, default=1080, help="HTTP control port (default: 1080)")
    p.add_argument("--mail", default="small", help="Seed size: 'small' (~61) or '20000' (or integer count)")
    p.add_argument("--seed", type=int, default=DEFAULT_SEED, help=f"Deterministic RNG seed (default: {DEFAULT_SEED})")
    p.add_argument("--state", default=None, help="Directory for self-signed TLS cert/key (default: temp dir)")
    p.add_argument(
        "--caps",
        default=None,
        help="IMAP capabilities override: comma list, or '-CAP1,-CAP2' to omit from defaults",
    )
    p.add_argument("--quiet", action="store_true", help="Suppress stderr status messages")
    return p


async def _run_cli(args: argparse.Namespace) -> None:
    server = MailServer(
        host=args.host,
        imap_tls_port=args.imap_tls_port,
        imap_starttls_port=args.imap_starttls_port,
        smtp_tls_port=args.smtp_tls_port,
        smtp_starttls_port=args.smtp_starttls_port,
        http_port=args.http_port,
        mail_mode=args.mail,
        seed=args.seed,
        state_dir=args.state,
        caps=args.caps,
    )
    stop_event = asyncio.Event()
    loop = asyncio.get_running_loop()

    for sig in (signal.SIGINT, signal.SIGTERM):
        try:
            loop.add_signal_handler(sig, stop_event.set)
        except NotImplementedError:
            pass

    ports = await server.start()
    # Print listening ports as one JSON line on stdout once ready
    print(json.dumps(ports), flush=True)
    if not args.quiet:
        print(
            f"Aplos test server ready (mail={args.mail}, seed={args.seed}, state={server.state_dir})",
            file=sys.stderr,
            flush=True,
        )
    try:
        await stop_event.wait()
    except (KeyboardInterrupt, asyncio.CancelledError):
        pass
    finally:
        await server.stop()


def main(argv: list[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)
    try:
        asyncio.run(_run_cli(args))
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
