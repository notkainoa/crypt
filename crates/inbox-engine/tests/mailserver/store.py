"""Mailbox store separated from IMAP/SMTP protocol handling.

Provides a compact, deterministic in-memory store for Aplos Mail's local test
server and external test harnesses (such as chaos/fault kits):
- Plain methods to add, remove, flag, copy, and move messages
- Change a folder's UIDVALIDITY
- Dump a folder's exact state (uid, flags, message-id)
- Compact storage for 20,000+ messages (bulk seeded messages hold only tiny
  metadata slots and synthesize headers/bodies deterministically on demand).
"""

from __future__ import annotations

import email.header
import email.utils
import re
import time
from dataclasses import dataclass
from datetime import datetime, timezone
from typing import Any, Callable, Iterable

from seed import (
    DEFAULT_SEED,
    FLAG_ANSWERED,
    FLAG_DELETED,
    FLAG_DRAFT,
    FLAG_FLAGGED,
    FLAG_SEEN,
    STANDARD_FOLDERS,
    LazyLargeMessage,
    build_bulk_parts,
    build_multipart,
    build_raw_message,
    bulk_meta,
    bulk_rfc822_size,
    fmt_rfc5322_date,
    generate_seed_items,
    qp_encode,
)

# ---------------------------------------------------------------------------
# Flag helpers
# ---------------------------------------------------------------------------

_SYSTEM_FLAG_BITS: dict[str, int] = {
    r"\seen": FLAG_SEEN,
    r"\flagged": FLAG_FLAGGED,
    r"\answered": FLAG_ANSWERED,
    r"\deleted": FLAG_DELETED,
    r"\draft": FLAG_DRAFT,
}

_BIT_TO_FLAG: tuple[tuple[int, str], ...] = (
    (FLAG_SEEN, r"\Seen"),
    (FLAG_FLAGGED, r"\Flagged"),
    (FLAG_ANSWERED, r"\Answered"),
    (FLAG_DELETED, r"\Deleted"),
    (FLAG_DRAFT, r"\Draft"),
)


def parse_flags(flags: int | Iterable[str]) -> tuple[int, tuple[str, ...] | None]:
    """Convert flag bitmask or iterable of IMAP flag strings into (mask, extra)."""
    if isinstance(flags, int):
        return flags, None
    mask = 0
    extras: list[str] = []
    seen_lower: set[str] = set()
    for f in flags:
        if not f:
            continue
        low = f.lower()
        if low == r"\recent":
            continue
        bit = _SYSTEM_FLAG_BITS.get(low)
        if bit is not None:
            mask |= bit
        elif low not in seen_lower:
            seen_lower.add(low)
            extras.append(f)
    return mask, tuple(extras) if extras else None


def format_flags_list(mask: int, extra: tuple[str, ...] | None = None) -> list[str]:
    out = [name for bit, name in _BIT_TO_FLAG if mask & bit]
    if extra:
        out.extend(extra)
    return out


# ---------------------------------------------------------------------------
# Byte-preserving MIME parser (exact wire bytes for BODY[] / BODY[n] / BODYSTRUCTURE)
# ---------------------------------------------------------------------------

_HEADER_NAME_RE = re.compile(rb"^([!#$%&'*+\-.^_`|~0-9A-Za-z]+):[ \t]*(.*)$")
_PARAM_RE = re.compile(
    r';\s*([!#$%&\'*+\-.^_`|~0-9A-Za-z]+)\s*=\s*(?:"((?:[^"\\]|\\.)*)"|([^\s;]+))'
)


def split_header_body(raw: bytes) -> tuple[bytes, bytes]:
    """Split raw RFC 5322 bytes into (header_including_blank_line, body)."""
    idx = raw.find(b"\r\n\r\n")
    if idx != -1:
        return raw[: idx + 4], raw[idx + 4 :]
    idx = raw.find(b"\n\n")
    if idx != -1:
        return raw[: idx + 2], raw[idx + 2 :]
    if raw.endswith(b"\r\n"):
        return raw, b""
    return raw, b""


def iter_raw_headers(header_bytes: bytes) -> list[tuple[str, bytes, bytes]]:
    """Return list of (name, raw_block_bytes, unfolded_value_bytes)."""
    # Strip trailing blank line for header block walking
    work = header_bytes
    if work.endswith(b"\r\n\r\n"):
        work = work[:-2]
    elif work.endswith(b"\n\n"):
        work = work[:-1]
    elif work in (b"\r\n", b"\n"):
        return []

    lines = work.splitlines(keepends=True)
    blocks: list[tuple[str, bytearray, bytearray]] = []
    for line in lines:
        if line in (b"\r\n", b"\n"):
            break
        if line[:1] in (b" ", b"\t") and blocks:
            blocks[-1][1].extend(line)
            stripped = line.rstrip(b"\r\n")
            blocks[-1][2].extend(b" " + stripped.lstrip(b" \t"))
        else:
            m = _HEADER_NAME_RE.match(line.rstrip(b"\r\n"))
            if m:
                name = m.group(1).decode("latin-1")
                val = m.group(2)
                blocks.append((name, bytearray(line), bytearray(val)))
            elif blocks:
                blocks[-1][1].extend(line)
    return [(n, bytes(raw_b), bytes(val_b).strip()) for n, raw_b, val_b in blocks]


def filter_header_fields(header_bytes: bytes, wanted: set[str], negate: bool = False) -> bytes:
    """Return raw header blocks matching (or excluding) field names, plus CRLF."""
    out = bytearray()
    for name, raw_block, _ in iter_raw_headers(header_bytes):
        hit = name.lower() in wanted
        if (not negate and hit) or (negate and not hit):
            out.extend(raw_block)
            if not raw_block.endswith(b"\n"):
                out.extend(b"\r\n")
    out.extend(b"\r\n")
    return bytes(out)


def parse_header_params(value: str) -> tuple[str, dict[str, str]]:
    """Parse 'type/subtype; key="val"; ...' -> (main_lower, {key_lower: val})."""
    if not value:
        return "", {}
    semi = value.find(";")
    if semi == -1:
        return value.strip().lower(), {}
    main = value[:semi].strip().lower()
    params: dict[str, str] = {}
    for m in _PARAM_RE.finditer(value[semi:]):
        key = m.group(1).lower()
        if m.group(2) is not None:
            val = re.sub(r"\\(.)", r"\1", m.group(2))
        else:
            val = m.group(3) or ""
        params[key] = val
    return main, params


def decode_header_text(raw_val: bytes) -> str:
    """Decode an RFC 2047 header value into a plain Python str for search/state."""
    if not raw_val:
        return ""
    text = raw_val.decode("utf-8", errors="replace")
    if "=?" not in text:
        return text
    try:
        parts = email.header.decode_header(text)
        out: list[str] = []
        for chunk, charset in parts:
            if isinstance(chunk, bytes):
                enc = charset or "utf-8"
                try:
                    out.append(chunk.decode(enc, errors="replace"))
                except LookupError:
                    out.append(chunk.decode("utf-8", errors="replace"))
            else:
                out.append(chunk)
        return "".join(out)
    except Exception:
        return text


def parse_address_tuples(raw_val: bytes) -> list[tuple[bytes | None, bytes | None, bytes | None]]:
    """Parse RFC 5322 address header into [(name_bytes|None, mailbox_bytes|None, host_bytes|None)]."""
    if not raw_val:
        return []
    text = raw_val.decode("latin-1", errors="replace")
    pairs = email.utils.getaddresses([text])
    result: list[tuple[bytes | None, bytes | None, bytes | None]] = []
    for disp, addr in pairs:
        if not disp and not addr:
            continue
        name_b = disp.encode("latin-1") if disp else None
        if "@" in addr:
            local, _, host = addr.rpartition("@")
            result.append((name_b, local.encode("latin-1"), host.encode("latin-1")))
        elif addr:
            result.append((name_b, addr.encode("latin-1"), b""))
    return result


@dataclass(slots=True)
class MimePart:
    major: str
    subtype: str
    params: dict[str, str]
    content_id: bytes | None
    description: bytes | None
    encoding: str
    disposition: tuple[str, dict[str, str]] | None
    mime_header_bytes: bytes
    body_bytes: bytes
    children: list["MimePart"]
    embedded: "ParsedMessage | None" = None

    @property
    def is_multipart(self) -> bool:
        return self.major == "multipart"

    @property
    def size(self) -> int:
        return len(self.body_bytes)

    @property
    def lines(self) -> int:
        if not self.body_bytes:
            return 0
        return self.body_bytes.count(b"\n")


@dataclass(slots=True)
class ParsedMessage:
    raw: bytes
    header_bytes: bytes
    body_bytes: bytes
    headers: dict[str, list[bytes]]  # lowercased name -> list of unfolded raw values
    root: MimePart

    def first_header(self, name: str) -> bytes | None:
        vals = self.headers.get(name.lower())
        return vals[0] if vals else None

    def message_id(self) -> str:
        v = self.first_header("message-id")
        return v.decode("utf-8", errors="replace").strip() if v else ""

    def subject_decoded(self) -> str:
        v = self.first_header("subject")
        return decode_header_text(v) if v else ""


def _split_multipart_body(body: bytes, boundary: str) -> list[bytes]:
    """Split a MIME multipart body on exact --boundary delimiters."""
    delim = b"--" + boundary.encode("latin-1")
    parts: list[bytes] = []
    pos = 0
    # Find opening delimiter at start of body or after a newline
    if body.startswith(delim):
        first = 0
    else:
        idx = body.find(b"\n" + delim)
        if idx == -1:
            return []
        first = idx + 1

    pos = first + len(delim)
    # Check immediate close
    if body[pos : pos + 2] == b"--":
        return []
    # Skip transport padding + line ending after opening delimiter
    nl = body.find(b"\n", pos)
    if nl == -1:
        return []
    part_start = nl + 1

    while True:
        # Search for \r\n--boundary or \n--boundary
        search_pos = part_start
        found_at = -1
        line_prefix_len = 0
        while True:
            idx = body.find(delim, search_pos)
            if idx == -1:
                break
            if idx >= 2 and body[idx - 2 : idx] == b"\r\n":
                found_at = idx
                line_prefix_len = 2
                break
            if idx >= 1 and body[idx - 1 : idx] == b"\n":
                found_at = idx
                line_prefix_len = 1
                break
            search_pos = idx + 1

        if found_at == -1:
            parts.append(body[part_start:])
            break

        parts.append(body[part_start : found_at - line_prefix_len])
        after = found_at + len(delim)
        if body[after : after + 2] == b"--":
            break
        nl = body.find(b"\n", after)
        if nl == -1:
            break
        part_start = nl + 1

    return parts


def _parse_part(raw_part: bytes, is_root: bool = False) -> tuple[MimePart, dict[str, list[bytes]]]:
    hdr_bytes, body_bytes = split_header_body(raw_part)
    hdr_map: dict[str, list[bytes]] = {}
    for name, _, val in iter_raw_headers(hdr_bytes):
        hdr_map.setdefault(name.lower(), []).append(val)

    ct_raw = hdr_map.get("content-type", [b""])[0].decode("latin-1", errors="replace")
    ct_main, ct_params = parse_header_params(ct_raw)
    if "/" in ct_main:
        major, subtype = ct_main.split("/", 1)
    else:
        major, subtype = "text", "plain"
        if "charset" not in ct_params:
            ct_params["charset"] = "us-ascii"

    if major == "text" and "charset" not in ct_params:
        ct_params["charset"] = "us-ascii"

    cte_vals = hdr_map.get("content-transfer-encoding")
    encoding = cte_vals[0].decode("latin-1", errors="replace").strip().upper() if cte_vals else "7BIT"
    if not encoding:
        encoding = "7BIT"

    cid_vals = hdr_map.get("content-id")
    content_id = cid_vals[0].strip() if cid_vals and cid_vals[0].strip() else None

    desc_vals = hdr_map.get("content-description")
    description = desc_vals[0].strip() if desc_vals and desc_vals[0].strip() else None

    disp_vals = hdr_map.get("content-disposition")
    disposition: tuple[str, dict[str, str]] | None = None
    if disp_vals and disp_vals[0].strip():
        d_main, d_params = parse_header_params(disp_vals[0].decode("latin-1", errors="replace"))
        if d_main:
            disposition = (d_main.upper(), d_params)

    children: list[MimePart] = []
    embedded: ParsedMessage | None = None
    if major == "multipart":
        boundary = ct_params.get("boundary", "")
        if boundary:
            for child_raw in _split_multipart_body(body_bytes, boundary):
                child_part, _ = _parse_part(child_raw, is_root=False)
                children.append(child_part)
    elif major == "message" and subtype == "rfc822":
        embedded = parse_message(body_bytes)

    part = MimePart(
        major=major,
        subtype=subtype,
        params=ct_params,
        content_id=content_id,
        description=description,
        encoding=encoding,
        disposition=disposition,
        mime_header_bytes=hdr_bytes,
        body_bytes=body_bytes,
        children=children,
        embedded=embedded,
    )
    return part, hdr_map


def parse_message(raw: bytes) -> ParsedMessage:
    root, hdr_map = _parse_part(raw, is_root=True)
    return ParsedMessage(
        raw=raw,
        header_bytes=root.mime_header_bytes,
        body_bytes=root.body_bytes,
        headers=hdr_map,
        root=root,
    )


def resolve_part(parsed: ParsedMessage, section_nums: list[int]) -> MimePart | None:
    """Resolve 1-based IMAP section path like [1], [1, 2] on a ParsedMessage."""
    if not section_nums:
        return parsed.root
    cur = parsed.root
    if not cur.is_multipart:
        # RFC 3501: for a single-part message, section "1" is the message itself.
        if section_nums == [1]:
            return cur
        if cur.embedded is not None and section_nums[0] == 1:
            return resolve_part(cur.embedded, section_nums[1:])
        return None

    for i, idx in enumerate(section_nums):
        if cur.is_multipart:
            if idx < 1 or idx > len(cur.children):
                return None
            cur = cur.children[idx - 1]
        elif cur.embedded is not None:
            return resolve_part(cur.embedded, section_nums[i:])
        else:
            return None
    return cur


# ---------------------------------------------------------------------------
# Compact StoredMessage & FolderState
# ---------------------------------------------------------------------------


class StoredMessage:
    """Ultra-compact message record (~88 bytes per bulk message)."""

    __slots__ = ("uid", "modseq", "flags_mask", "extra_flags", "ts", "source", "_parsed")

    def __init__(
        self,
        uid: int,
        modseq: int,
        flags_mask: int,
        ts: int,
        source: int | bytes | LazyLargeMessage,
        extra_flags: tuple[str, ...] | None = None,
    ) -> None:
        self.uid = uid
        self.modseq = modseq
        self.flags_mask = flags_mask
        self.extra_flags = extra_flags
        self.ts = ts
        self.source = source
        self._parsed: ParsedMessage | None = None

    @property
    def flags(self) -> list[str]:
        return format_flags_list(self.flags_mask, self.extra_flags)

    def clone_for_copy(self, new_uid: int, new_modseq: int) -> "StoredMessage":
        cp = StoredMessage(
            uid=new_uid,
            modseq=new_modseq,
            flags_mask=self.flags_mask,
            ts=self.ts,
            source=self.source,
            extra_flags=self.extra_flags,
        )
        cp._parsed = self._parsed
        return cp

    def parsed(self, user_email: str) -> ParsedMessage:
        """Return ParsedMessage (cached only for small bytes messages; on-demand for bulk/3MB)."""
        if self._parsed is not None:
            return self._parsed
        src = self.source
        if isinstance(src, bytes):
            p = parse_message(src)
            self._parsed = p
            return p
        if isinstance(src, LazyLargeMessage):
            return parse_message(src.build_raw())
        # Bulk int gen_id
        hdr, body, _, _, _ = build_bulk_parts(src, self.ts, user_email)
        return parse_message(hdr + body)

    def raw_bytes(self, user_email: str) -> bytes:
        src = self.source
        if isinstance(src, bytes):
            return src
        if isinstance(src, LazyLargeMessage):
            return src.build_raw()
        hdr, body, _, _, _ = build_bulk_parts(src, self.ts, user_email)
        return hdr + body

    def rfc822_size(self, user_email: str) -> int:
        src = self.source
        if isinstance(src, bytes):
            return len(src)
        if isinstance(src, LazyLargeMessage):
            return src.total_size
        return bulk_rfc822_size(src, self.ts, user_email)

    def header_bytes(self, user_email: str) -> bytes:
        src = self.source
        if isinstance(src, int):
            hdr, _, _, _, _ = build_bulk_parts(src, self.ts, user_email)
            return hdr
        if isinstance(src, LazyLargeMessage):
            return src.header_bytes
        return self.parsed(user_email).header_bytes

    def message_id(self, user_email: str) -> str:
        src = self.source
        if isinstance(src, int):
            return bulk_meta(src, self.ts, user_email)["message_id"]
        if isinstance(src, LazyLargeMessage):
            return src.message_id
        return self.parsed(user_email).message_id()

    def subject(self, user_email: str) -> str:
        src = self.source
        if isinstance(src, int):
            return bulk_meta(src, self.ts, user_email)["subject"]
        if isinstance(src, LazyLargeMessage):
            return src.subject
        return self.parsed(user_email).subject_decoded()

    def fast_search_fields(self, user_email: str) -> tuple[str, str, str, str]:
        """Return (from_hdr, to_hdr, subject, message_id) without parsing full bulk bodies."""
        src = self.source
        if isinstance(src, int):
            m = bulk_meta(src, self.ts, user_email)
            return m["from_hdr"], m["to_hdr"], m["subject"], m["message_id"]
        if isinstance(src, LazyLargeMessage):
            return f"{src.from_name} <{src.from_addr}>", src.user_email, src.subject, src.message_id
        p = self.parsed(user_email)
        f = decode_header_text(p.first_header("from") or b"")
        t = decode_header_text(p.first_header("to") or b"")
        s = p.subject_decoded()
        mid = p.message_id()
        return f, t, s, mid

    def fast_body_text(self, user_email: str) -> str:
        src = self.source
        if isinstance(src, int):
            m = bulk_meta(src, self.ts, user_email)
            return m["plain"].decode("utf-8", errors="replace")
        if isinstance(src, LazyLargeMessage):
            return src.text_body.decode("utf-8", errors="replace")
        return self.parsed(user_email).body_bytes.decode("utf-8", errors="replace")


class FolderState:
    """State of a single IMAP folder."""

    __slots__ = (
        "name",
        "special_use",
        "subscribed",
        "uidvalidity",
        "uidnext",
        "highest_modseq",
        "messages",
        "expunged",
    )

    def __init__(
        self,
        name: str,
        special_use: tuple[str, ...] = (),
        uidvalidity: int = 1,
        subscribed: bool = True,
    ) -> None:
        self.name = name
        self.special_use = special_use
        self.subscribed = subscribed
        self.uidvalidity = uidvalidity
        self.uidnext = 1
        self.highest_modseq = 1
        self.messages: list[StoredMessage] = []
        # List of (uid, expunge_modseq) for QRESYNC VANISHED (EARLIER)
        self.expunged: list[tuple[int, int]] = []

    def unseen_count(self) -> int:
        return sum(1 for m in self.messages if not (m.flags_mask & FLAG_SEEN))

    def first_unseen_seq(self) -> int | None:
        for idx, m in enumerate(self.messages, start=1):
            if not (m.flags_mask & FLAG_SEEN):
                return idx
        return None

    def find_by_uid(self, uid: int) -> tuple[int, StoredMessage] | None:
        """Binary search by ascending UID -> (1-based seq, StoredMessage) or None."""
        msgs = self.messages
        lo, hi = 0, len(msgs) - 1
        while lo <= hi:
            mid = (lo + hi) >> 1
            mu = msgs[mid].uid
            if mu == uid:
                return mid + 1, msgs[mid]
            if mu < uid:
                lo = mid + 1
            else:
                hi = mid - 1
        return None


class UserMailbox:
    """All folders for a single user."""

    __slots__ = ("email", "folders")

    def __init__(self, email_addr: str) -> None:
        self.email = email_addr
        self.folders: dict[str, FolderState] = {}

    def resolve_folder_name(self, name: str) -> str | None:
        if name in self.folders:
            return name
        if name.upper() == "INBOX":
            return "INBOX"
        low = name.lower()
        for k in self.folders:
            if k.lower() == low:
                return k
        return None

    def get_folder(self, name: str) -> FolderState | None:
        key = self.resolve_folder_name(name)
        return self.folders[key] if key is not None else None


# ---------------------------------------------------------------------------
# Event notifications from MailStore -> protocol sessions
# ---------------------------------------------------------------------------


@dataclass(slots=True)
class StoreEvent:
    kind: str  # "exists", "expunge", "flags"
    user: str
    folder: str
    origin_conn: Any = None
    exists: int = 0
    seq: int = 0
    uid: int = 0
    flags: list[str] | None = None
    modseq: int = 0
    expunged_pairs: list[tuple[int, int]] | None = None  # [(seq_at_removal, uid), ...]


class MailStore:
    """Clean, standalone mailbox store independent of IMAP/SMTP wire protocols."""

    def __init__(
        self,
        *,
        mail_mode: str | int = "small",
        seed: int = DEFAULT_SEED,
        now_ts: int | None = None,
    ) -> None:
        self.mail_mode = mail_mode
        self.seed = seed
        self.now_ts = now_ts
        self.users: dict[str, UserMailbox] = {}
        self.sent_log: list[dict[str, Any]] = []
        self._listeners: list[Callable[[StoreEvent], None]] = []
        self._deliver_seq = 0

    def add_listener(self, cb: Callable[[StoreEvent], None]) -> None:
        self._listeners.append(cb)

    def remove_listener(self, cb: Callable[[StoreEvent], None]) -> None:
        try:
            self._listeners.remove(cb)
        except ValueError:
            pass

    def _emit(self, ev: StoreEvent) -> None:
        for cb in list(self._listeners):
            cb(ev)

    @staticmethod
    def normalize_user(user: str) -> str:
        return user.strip().lower()

    def ensure_user(self, user: str) -> UserMailbox:
        key = self.normalize_user(user)
        mb = self.users.get(key)
        if mb is not None:
            return mb

        mb = UserMailbox(key)
        for idx, (fname, special) in enumerate(STANDARD_FOLDERS, start=1):
            mb.folders[fname] = FolderState(
                name=fname,
                special_use=special,
                uidvalidity=idx,
                subscribed=True,
            )

        now = self.now_ts if self.now_ts is not None else int(time.time())
        items = generate_seed_items(
            self.mail_mode,
            user_email=key,
            now_ts=now,
            seed=self.seed,
        )
        for item in items:
            f = mb.folders.get(item.folder)
            if f is None:
                continue
            uid = f.uidnext
            f.uidnext += 1
            f.highest_modseq += 1
            f.messages.append(
                StoredMessage(
                    uid=uid,
                    modseq=f.highest_modseq,
                    flags_mask=item.flags,
                    ts=item.ts,
                    source=item.raw,
                )
            )
        self.users[key] = mb
        return mb

    # -- Plain store API (for protocol handlers, HTTP control, and chaos/tests) --

    def list_folders(self, user: str) -> list[FolderState]:
        mb = self.ensure_user(user)
        return list(mb.folders.values())

    def create_folder(self, user: str, folder: str, special_use: tuple[str, ...] = ()) -> FolderState:
        mb = self.ensure_user(user)
        if mb.resolve_folder_name(folder) is not None:
            raise ValueError(f"folder already exists: {folder}")
        uv = max((f.uidvalidity for f in mb.folders.values()), default=0) + 1
        fs = FolderState(name=folder, special_use=special_use, uidvalidity=uv, subscribed=True)
        mb.folders[folder] = fs
        return fs

    def delete_folder(self, user: str, folder: str) -> bool:
        mb = self.ensure_user(user)
        key = mb.resolve_folder_name(folder)
        if key is None or key == "INBOX":
            return False
        del mb.folders[key]
        return True

    def rename_folder(self, user: str, old_name: str, new_name: str) -> bool:
        mb = self.ensure_user(user)
        key = mb.resolve_folder_name(old_name)
        if key is None or key == "INBOX" or mb.resolve_folder_name(new_name) is not None:
            return False
        fs = mb.folders.pop(key)
        fs.name = new_name
        mb.folders[new_name] = fs
        return True

    def subscribe_folder(self, user: str, folder: str, subscribed: bool = True) -> bool:
        mb = self.ensure_user(user)
        fs = mb.get_folder(folder)
        if fs is None:
            return False
        fs.subscribed = subscribed
        return True

    def set_uidvalidity(self, user: str, folder: str, uidvalidity: int | None = None) -> int:
        """Change a folder's UIDVALIDITY (increments by 1 if uidvalidity is None)."""
        mb = self.ensure_user(user)
        fs = mb.get_folder(folder)
        if fs is None:
            raise KeyError(f"unknown folder: {folder}")
        if uidvalidity is None:
            fs.uidvalidity += 1
        else:
            if uidvalidity < 1:
                raise ValueError("uidvalidity must be >= 1")
            fs.uidvalidity = uidvalidity
        fs.highest_modseq += 1
        return fs.uidvalidity

    def add_message(
        self,
        user: str,
        folder: str,
        raw: bytes | LazyLargeMessage | int,
        *,
        flags: int | Iterable[str] = 0,
        ts: int | None = None,
        origin_conn: Any = None,
    ) -> StoredMessage:
        """Add a message to a user's folder and emit an EXISTS event."""
        mb = self.ensure_user(user)
        fs = mb.get_folder(folder)
        if fs is None:
            raise KeyError(f"unknown folder: {folder}")
        mask, extra = parse_flags(flags)
        msg_ts = int(time.time()) if ts is None else int(ts)
        uid = fs.uidnext
        fs.uidnext += 1
        fs.highest_modseq += 1
        msg = StoredMessage(
            uid=uid,
            modseq=fs.highest_modseq,
            flags_mask=mask,
            ts=msg_ts,
            source=raw,
            extra_flags=extra,
        )
        fs.messages.append(msg)
        self._emit(
            StoreEvent(
                kind="exists",
                user=mb.email,
                folder=fs.name,
                origin_conn=origin_conn,
                exists=len(fs.messages),
                uid=uid,
                modseq=fs.highest_modseq,
            )
        )
        return msg

    def remove_message(
        self,
        user: str,
        folder: str,
        uid: int,
        *,
        origin_conn: Any = None,
    ) -> bool:
        """Remove a message by UID and emit an EXPUNGE event."""
        mb = self.ensure_user(user)
        fs = mb.get_folder(folder)
        if fs is None:
            return False
        hit = fs.find_by_uid(uid)
        if hit is None:
            return False
        seq, _ = hit
        fs.messages.pop(seq - 1)
        fs.highest_modseq += 1
        fs.expunged.append((uid, fs.highest_modseq))
        self._emit(
            StoreEvent(
                kind="expunge",
                user=mb.email,
                folder=fs.name,
                origin_conn=origin_conn,
                seq=seq,
                uid=uid,
                modseq=fs.highest_modseq,
                expunged_pairs=[(seq, uid)],
            )
        )
        return True

    def flag_message(
        self,
        user: str,
        folder: str,
        uid: int,
        *,
        add: Iterable[str] = (),
        remove: Iterable[str] = (),
        replace: Iterable[str] | None = None,
        unchangedsince: int | None = None,
        origin_conn: Any = None,
    ) -> tuple[StoredMessage | None, bool]:
        """Modify flags on a message by UID.

        Returns ``(msg, modified_conflict)``. If ``unchangedsince`` is given and
        ``msg.modseq > unchangedsince``, does not mutate and returns ``(msg, True)``.
        """
        mb = self.ensure_user(user)
        fs = mb.get_folder(folder)
        if fs is None:
            return None, False
        hit = fs.find_by_uid(uid)
        if hit is None:
            return None, False
        seq, msg = hit
        if unchangedsince is not None and msg.modseq > unchangedsince:
            return msg, True

        old_mask = msg.flags_mask
        old_extra = msg.extra_flags

        if replace is not None:
            new_mask, new_extra = parse_flags(replace)
        else:
            new_mask = old_mask
            extras = list(old_extra) if old_extra else []
            if add:
                add_m, add_e = parse_flags(add)
                new_mask |= add_m
                if add_e:
                    existing_low = {e.lower() for e in extras}
                    for e in add_e:
                        if e.lower() not in existing_low:
                            extras.append(e)
                            existing_low.add(e.lower())
            if remove:
                rem_m, rem_e = parse_flags(remove)
                new_mask &= ~rem_m
                if rem_e and extras:
                    rem_low = {e.lower() for e in rem_e}
                    extras = [e for e in extras if e.lower() not in rem_low]
            new_extra = tuple(extras) if extras else None

        if new_mask != old_mask or new_extra != old_extra:
            msg.flags_mask = new_mask
            msg.extra_flags = new_extra
            fs.highest_modseq += 1
            msg.modseq = fs.highest_modseq
            self._emit(
                StoreEvent(
                    kind="flags",
                    user=mb.email,
                    folder=fs.name,
                    origin_conn=origin_conn,
                    seq=seq,
                    uid=msg.uid,
                    flags=msg.flags,
                    modseq=msg.modseq,
                )
            )
        return msg, False

    def copy_messages(
        self,
        user: str,
        src_folder: str,
        dst_folder: str,
        uids: list[int],
        *,
        origin_conn: Any = None,
    ) -> tuple[int, list[int], list[int]]:
        """Copy messages by UID from src_folder to dst_folder.

        Returns ``(dst_uidvalidity, copied_src_uids, new_dst_uids)``.
        """
        mb = self.ensure_user(user)
        src = mb.get_folder(src_folder)
        dst = mb.get_folder(dst_folder)
        if src is None:
            raise KeyError(f"unknown folder: {src_folder}")
        if dst is None:
            raise KeyError(f"unknown folder: {dst_folder}")

        src_uids: list[int] = []
        dst_uids: list[int] = []
        for u in uids:
            hit = src.find_by_uid(u)
            if hit is None:
                continue
            _, msg = hit
            new_uid = dst.uidnext
            dst.uidnext += 1
            dst.highest_modseq += 1
            dst.messages.append(msg.clone_for_copy(new_uid, dst.highest_modseq))
            src_uids.append(u)
            dst_uids.append(new_uid)

        if dst_uids:
            self._emit(
                StoreEvent(
                    kind="exists",
                    user=mb.email,
                    folder=dst.name,
                    origin_conn=origin_conn,
                    exists=len(dst.messages),
                    uid=dst_uids[-1],
                    modseq=dst.highest_modseq,
                )
            )
        return dst.uidvalidity, src_uids, dst_uids

    def move_messages(
        self,
        user: str,
        src_folder: str,
        dst_folder: str,
        uids: list[int],
        *,
        origin_conn: Any = None,
    ) -> tuple[int, list[int], list[int], list[tuple[int, int]]]:
        """Atomically move messages by UID.

        Returns ``(dst_uidvalidity, moved_src_uids, new_dst_uids, expunged_seq_uid_pairs)``.
        Each pair in ``expunged_seq_uid_pairs`` is ``(seq_at_removal, uid)`` ready
        for sequential ``* <seq> EXPUNGE`` emission.
        """
        mb = self.ensure_user(user)
        src = mb.get_folder(src_folder)
        dst = mb.get_folder(dst_folder)
        if src is None:
            raise KeyError(f"unknown folder: {src_folder}")
        if dst is None:
            raise KeyError(f"unknown folder: {dst_folder}")

        uid_set = set(uids)
        if not uid_set:
            return dst.uidvalidity, [], [], []

        if src is dst:
            # RFC 6851: moving within the same mailbox still copies then expunges
            dst_uv, src_uids, dst_uids = self.copy_messages(
                user, src.name, dst.name, uids, origin_conn=origin_conn
            )
        else:
            dst_uv, src_uids, dst_uids = self.copy_messages(
                user, src.name, dst.name, uids, origin_conn=origin_conn
            )

        if not src_uids:
            return dst_uv, [], [], []

        moved_set = set(src_uids)
        expunged_pairs: list[tuple[int, int]] = []
        new_msgs: list[StoredMessage] = []
        # Walk ascending; every removed message shifts subsequent seq numbers down by 1.
        removed_so_far = 0
        for orig_idx, msg in enumerate(src.messages, start=1):
            if msg.uid in moved_set:
                seq_now = orig_idx - removed_so_far
                removed_so_far += 1
                src.highest_modseq += 1
                src.expunged.append((msg.uid, src.highest_modseq))
                expunged_pairs.append((seq_now, msg.uid))
            else:
                new_msgs.append(msg)
        src.messages = new_msgs

        if expunged_pairs:
            self._emit(
                StoreEvent(
                    kind="expunge",
                    user=mb.email,
                    folder=src.name,
                    origin_conn=origin_conn,
                    modseq=src.highest_modseq,
                    expunged_pairs=expunged_pairs,
                )
            )
        return dst_uv, src_uids, dst_uids, expunged_pairs

    def move_message(
        self,
        user: str,
        src_folder: str,
        dst_folder: str,
        uid: int,
        *,
        origin_conn: Any = None,
    ) -> tuple[int, int] | None:
        """Move a single message by UID. Returns (dst_uidvalidity, new_uid) or None."""
        dst_uv, _, dst_uids, _ = self.move_messages(
            user, src_folder, dst_folder, [uid], origin_conn=origin_conn
        )
        if not dst_uids:
            return None
        return dst_uv, dst_uids[0]

    def expunge_deleted(
        self,
        user: str,
        folder: str,
        *,
        only_uids: set[int] | None = None,
        origin_conn: Any = None,
    ) -> list[tuple[int, int]]:
        """Expunge messages with \\Deleted (optionally restricted to only_uids).

        Returns list of ``(seq_at_removal, uid)`` pairs in ascending order.
        """
        mb = self.ensure_user(user)
        fs = mb.get_folder(folder)
        if fs is None:
            return []

        expunged_pairs: list[tuple[int, int]] = []
        kept: list[StoredMessage] = []
        removed = 0
        for orig_idx, msg in enumerate(fs.messages, start=1):
            if (msg.flags_mask & FLAG_DELETED) and (only_uids is None or msg.uid in only_uids):
                seq_now = orig_idx - removed
                removed += 1
                fs.highest_modseq += 1
                fs.expunged.append((msg.uid, fs.highest_modseq))
                expunged_pairs.append((seq_now, msg.uid))
            else:
                kept.append(msg)
        fs.messages = kept

        if expunged_pairs:
            self._emit(
                StoreEvent(
                    kind="expunge",
                    user=mb.email,
                    folder=fs.name,
                    origin_conn=origin_conn,
                    modseq=fs.highest_modseq,
                    expunged_pairs=expunged_pairs,
                )
            )
        return expunged_pairs

    def deliver_composed(
        self,
        *,
        user: str,
        from_addr: str,
        subject: str,
        text: str = "",
        html: str | None = None,
        thread_of: str | None = None,
        ts: int | None = None,
    ) -> dict[str, Any]:
        """Build an RFC 5322 message and deliver it into user's INBOX."""
        mb = self.ensure_user(user)
        inbox = mb.folders["INBOX"]
        msg_ts = int(time.time()) if ts is None else int(ts)
        self._deliver_seq += 1
        msg_id = f"<delivered-{msg_ts}-{self._deliver_seq}@mail.test>"

        in_reply_to: str | None = None
        references: list[str] | None = None
        if thread_of:
            ref_id = thread_of.strip()
            # Allow referencing by UID (integer string) or Message-ID
            parent_msg: StoredMessage | None = None
            if ref_id.isdigit():
                hit = inbox.find_by_uid(int(ref_id))
                if hit:
                    parent_msg = hit[1]
            else:
                bare = ref_id.strip("<>")
                for m in reversed(inbox.messages):
                    mid = m.message_id(mb.email).strip("<>")
                    if mid == bare:
                        parent_msg = m
                        break
            if parent_msg is not None:
                p_mid = parent_msg.message_id(mb.email)
                in_reply_to = p_mid
                if isinstance(parent_msg.source, bytes):
                    parsed = parent_msg.parsed(mb.email)
                    prev_refs = parsed.first_header("references")
                    refs = prev_refs.decode("utf-8", errors="replace").split() if prev_refs else []
                    if p_mid and p_mid not in refs:
                        refs.append(p_mid)
                    references = refs or ([p_mid] if p_mid else None)
                else:
                    references = [p_mid] if p_mid else None
                if not subject:
                    p_subj = parent_msg.subject(mb.email)
                    subject = p_subj if p_subj.lower().startswith("re:") else f"Re: {p_subj}"
            else:
                if not ref_id.startswith("<"):
                    ref_id = f"<{ref_id}>"
                in_reply_to = ref_id
                references = [ref_id]

        if html is not None and text:
            boundary = f"b-aplos-deliver-{self._deliver_seq}"
            body_bytes = build_multipart(
                boundary,
                [
                    (['Content-Type: text/plain; charset="utf-8"', "Content-Transfer-Encoding: quoted-printable"], qp_encode(text)),
                    (['Content-Type: text/html; charset="utf-8"', "Content-Transfer-Encoding: quoted-printable"], qp_encode(html)),
                ],
            )
            raw = build_raw_message(
                from_addr=from_addr,
                to_addrs=[mb.email],
                subject=subject,
                ts=msg_ts,
                message_id=msg_id,
                in_reply_to=in_reply_to,
                references=references,
                content_type=f'multipart/alternative; boundary="{boundary}"',
                body_bytes=body_bytes,
            )
        elif html is not None:
            raw = build_raw_message(
                from_addr=from_addr,
                to_addrs=[mb.email],
                subject=subject,
                ts=msg_ts,
                message_id=msg_id,
                in_reply_to=in_reply_to,
                references=references,
                content_type='text/html; charset="utf-8"',
                transfer_encoding="quoted-printable",
                body_bytes=qp_encode(html),
            )
        else:
            body_norm = text.replace("\r\n", "\n").replace("\n", "\r\n")
            if not body_norm.endswith("\r\n"):
                body_norm += "\r\n"
            raw = build_raw_message(
                from_addr=from_addr,
                to_addrs=[mb.email],
                subject=subject,
                ts=msg_ts,
                message_id=msg_id,
                in_reply_to=in_reply_to,
                references=references,
                content_type='text/plain; charset="utf-8"',
                transfer_encoding="quoted-printable" if not body_norm.isascii() else "7bit",
                body_bytes=qp_encode(text) if not body_norm.isascii() else body_norm.encode("ascii"),
            )

        stored = self.add_message(mb.email, "INBOX", raw, flags=0, ts=msg_ts)
        return {
            "ok": True,
            "user": mb.email,
            "folder": "INBOX",
            "uid": stored.uid,
            "message_id": msg_id,
            "exists": len(inbox.messages),
        }

    def dump_folder(self, user: str, folder: str) -> list[dict[str, Any]]:
        """Dump a folder's exact state: uid, flags, message_id (plus modseq, ts)."""
        mb = self.ensure_user(user)
        fs = mb.get_folder(folder)
        if fs is None:
            raise KeyError(f"unknown folder: {folder}")
        return [
            {
                "uid": m.uid,
                "flags": m.flags,
                "message_id": m.message_id(mb.email),
                "modseq": m.modseq,
                "ts": m.ts,
            }
            for m in fs.messages
        ]

    def get_state(
        self,
        user: str,
        *,
        all_messages: bool = False,
        folder: str | None = None,
    ) -> dict[str, Any]:
        """Return per-folder counts and newest 50 messages (or all when all_messages=True)."""
        mb = self.ensure_user(user)
        folders_summary: dict[str, dict[str, Any]] = {}
        collected: list[tuple[int, int, str, StoredMessage]] = []

        target_folder: str | None = None
        if folder:
            target_folder = mb.resolve_folder_name(folder)

        for fname, fs in mb.folders.items():
            folders_summary[fname] = {
                "exists": len(fs.messages),
                "unseen": fs.unseen_count(),
                "uidvalidity": fs.uidvalidity,
                "uidnext": fs.uidnext,
                "highestmodseq": fs.highest_modseq,
            }
            if target_folder is not None and fname != target_folder:
                continue
            for m in fs.messages:
                collected.append((m.ts, m.uid, fname, m))

        collected.sort(key=lambda item: (item[0], item[1]), reverse=True)
        if not all_messages:
            collected = collected[:50]

        messages_out = [
            {
                "folder": fname,
                "uid": m.uid,
                "flags": m.flags,
                "subject": m.subject(mb.email),
                "message_id": m.message_id(mb.email),
            }
            for _, _, fname, m in collected
        ]
        return {
            "user": mb.email,
            "folders": folders_summary,
            "messages": messages_out,
        }

    def record_sent(
        self,
        *,
        mail_from: str,
        rcpt_to: list[str],
        raw: bytes,
    ) -> dict[str, Any]:
        """Accept an SMTP submission, deliver locally for @mail.test recipients, and log it."""
        parsed = parse_message(raw)
        delivered_to: list[str] = []
        now = int(time.time())
        for rcpt in rcpt_to:
            addr = rcpt.strip().strip("<>").lower()
            if addr.endswith("@mail.test") and "@" in addr and not addr.startswith("@"):
                self.add_message(addr, "INBOX", raw, flags=0, ts=now)
                delivered_to.append(addr)

        entry = {
            "from": mail_from,
            "to": list(rcpt_to),
            "subject": parsed.subject_decoded(),
            "message_id": parsed.message_id(),
            "size": len(raw),
            "date": fmt_rfc5322_date(now),
            "delivered_to": delivered_to,
        }
        self.sent_log.append(entry)
        return entry
