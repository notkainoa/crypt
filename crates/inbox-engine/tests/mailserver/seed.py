"""Deterministic made-up mail generator for the Aplos Mail local test server.

Standard library only (Python 3.14). All names, organizations, and domains are
entirely fictional and restricted to .example and .test domains.

Supports:
- ``small`` (~61 messages covering triage, MIME, threading, and rendering cases)
- ``20000`` (20,000 messages over 3 years: the hero set plus compact bulk messages
  whose bodies are generated deterministically on demand).
"""

from __future__ import annotations

import base64
import email.header
import email.utils
import hashlib
import quopri
import random
import struct
import time
import zlib
from dataclasses import dataclass
from datetime import datetime, timezone
from typing import Any

DEFAULT_SEED = 20261223

FLAG_SEEN = 1 << 0
FLAG_FLAGGED = 1 << 1
FLAG_ANSWERED = 1 << 2
FLAG_DELETED = 1 << 3
FLAG_DRAFT = 1 << 4

STANDARD_FOLDERS: tuple[tuple[str, tuple[str, ...]], ...] = (
    ("INBOX", ()),
    ("Archive", (r"\Archive",)),
    ("Drafts", (r"\Drafts",)),
    ("Sent", (r"\Sent",)),
    ("Junk", (r"\Junk",)),
    ("Trash", (r"\Trash",)),
)

# ---------------------------------------------------------------------------
# Binary asset generators (valid PNG and valid PDF 1.4, stdlib only)
# ---------------------------------------------------------------------------


def make_png(width: int = 120, height: int = 80, rgb_top: tuple[int, int, int] = (34, 92, 148), rgb_bot: tuple[int, int, int] = (212, 230, 245)) -> bytes:
    """Create a real, standards-compliant RGB PNG image."""
    def chunk(ctype: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(ctype + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + ctype + data + struct.pack(">I", crc)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    rows = bytearray()
    for y in range(height):
        rows.append(0)  # filter type 0 (None)
        t = y / max(height - 1, 1)
        r = int(rgb_top[0] * (1 - t) + rgb_bot[0] * t)
        g = int(rgb_top[1] * (1 - t) + rgb_bot[1] * t)
        b = int(rgb_top[2] * (1 - t) + rgb_bot[2] * t)
        # Draw a crisp light border and diagonal accent stripe so it looks intentional
        for x in range(width):
            if x < 2 or y < 2 or x >= width - 2 or y >= height - 2:
                rows.extend((255, 255, 255))
            elif abs((x * height) - (y * width)) < width * 3:
                rows.extend((240, 168, 48))
            else:
                rows.extend((r, g, b))
    idat = zlib.compress(bytes(rows), level=6)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", idat)
        + chunk(b"IEND", b"")
    )


def make_pdf(title: str, lines: list[str]) -> bytes:
    """Create a real, valid single-page PDF 1.4 document with exact xref offsets."""
    def pdf_escape(s: str) -> str:
        return s.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")

    stream_cmds = [
        "BT",
        "/F1 16 Tf",
        "56 740 Td",
        f"({pdf_escape(title)}) Tj",
        "/F1 11 Tf",
        "0 -26 Td",
    ]
    for line in lines:
        stream_cmds.append(f"({pdf_escape(line)}) Tj")
        stream_cmds.append("0 -16 Td")
    stream_cmds.append("ET")
    stream_bytes = ("\n".join(stream_cmds) + "\n").encode("latin-1", errors="replace")

    objs: list[bytes] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        f"<< /Length {len(stream_bytes)} >>\nstream\n".encode("ascii") + stream_bytes + b"endstream",
    ]

    out = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
    offsets: list[int] = [0]
    for idx, obj in enumerate(objs, start=1):
        offsets.append(len(out))
        out.extend(f"{idx} 0 obj\n".encode("ascii"))
        out.extend(obj)
        out.extend(b"\nendobj\n")

    xref_pos = len(out)
    out.extend(f"xref\n0 {len(objs) + 1}\n".encode("ascii"))
    out.extend(b"0000000000 65535 f \n")
    for off in offsets[1:]:
        out.extend(f"{off:010d} 00000 n \n".encode("ascii"))
    out.extend(
        f"trailer\n<< /Size {len(objs) + 1} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n".encode("ascii")
    )
    return bytes(out)


_CACHED_INLINE_PNG = make_png(120, 80, (28, 78, 128), (195, 222, 244))
_CACHED_ATTACH_PNG = make_png(96, 64, (42, 118, 86), (218, 240, 228))
_CACHED_INVOICE_PDF = make_pdf(
    "HarborPay Invoice #HP-4819",
    [
        "Billed To: Aplos Mail Test Account",
        "Vendor: Bramblewood Workshop Ltd (bramblewood.example)",
        "Item: Cedar River Field Bench Fabrication      $1,240.00",
        "Item: Hardware Kit & Shipping                    $185.00",
        "Total Due:                                     $1,425.00",
        "Reference: HP-4819-CEDAR",
    ],
)

# ---------------------------------------------------------------------------
# RFC 5322 & MIME formatting helpers
# ---------------------------------------------------------------------------

_DOW = ("Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun")
_MON = ("Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec")


def fmt_rfc5322_date(ts: int) -> str:
    """Fast, exact fixed-length (31-char) UTC RFC 5322 date."""
    dt = datetime.fromtimestamp(ts, tz=timezone.utc)
    return f"{_DOW[dt.weekday()]}, {dt.day:02d} {_MON[dt.month - 1]} {dt.year:04d} {dt.hour:02d}:{dt.minute:02d}:{dt.second:02d} +0000"


def fmt_iso_day(ts: int) -> str:
    dt = datetime.fromtimestamp(ts, tz=timezone.utc)
    return f"{dt.year:04d}-{dt.month:02d}-{dt.day:02d}"


def fmt_human_date(ts: int) -> str:
    dt = datetime.fromtimestamp(ts, tz=timezone.utc)
    return f"{_MON[dt.month - 1]} {dt.day}, {dt.year}"


def encode_rfc2047(text: str) -> str:
    """Encode non-ASCII header text with RFC 2047 UTF-8 Base64 words."""
    if not text:
        return ""
    if text.isascii() and not any(ord(c) < 0x20 or ord(c) == 0x7F for c in text):
        return text
    return email.header.Header(text, "utf-8", maxlinelen=1000).encode()


def fmt_addr(name: str | None, addr: str) -> str:
    if not name:
        return addr
    if name.isascii():
        safe = name.replace("\\", "\\\\").replace('"', '\\"')
        if any(c in safe for c in ',;<>@:"()[]\\'):
            return f'"{safe}" <{addr}>'
        return f"{safe} <{addr}>"
    return f"{encode_rfc2047(name)} <{addr}>"


def b64_wrap(data: bytes) -> bytes:
    """Base64 with 76-char CRLF lines (RFC 2045)."""
    raw = base64.b64encode(data)
    lines = [raw[i : i + 76] for i in range(0, len(raw), 76)]
    return b"\r\n".join(lines) + b"\r\n"


def qp_encode(text: str) -> bytes:
    """Quoted-printable UTF-8 with CRLF line endings."""
    raw = text.replace("\r\n", "\n").replace("\n", "\r\n").encode("utf-8")
    encoded = quopri.encodestring(raw, quotetabs=False)
    # Normalize any bare LF to CRLF
    encoded = encoded.replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")
    if not encoded.endswith(b"\r\n"):
        encoded += b"\r\n"
    return encoded


def _html_shell(
    brand: str,
    accent: str,
    preheader: str,
    heading: str,
    body_html: str,
    footer_text: str,
    banner_url: str | None = None,
) -> str:
    """Clean dark-on-light HTML email using tables and inline styles."""
    banner_row = ""
    if banner_url:
        banner_row = (
            f'<tr><td style="padding:0 0 18px 0;">'
            f'<img src="{banner_url}" alt="{brand}" width="552" height="140" '
            f'style="display:block;width:100%;max-width:552px;height:auto;border:0;border-radius:6px;background:#e8eef4;">'
            f"</td></tr>"
        )
    return (
        '<!DOCTYPE html><html lang="en"><head><meta charset="utf-8">'
        f"<title>{heading}</title></head>"
        '<body style="margin:0;padding:0;background-color:#f3f5f8;font-family:-apple-system,BlinkMacSystemFont,\'Segoe UI\',Roboto,Helvetica,Arial,sans-serif;color:#1b2430;">'
        f'<div style="display:none;max-height:0;overflow:hidden;opacity:0;">{preheader}</div>'
        '<table role="presentation" width="100%" cellspacing="0" cellpadding="0" border="0" style="background-color:#f3f5f8;padding:24px 12px;">'
        '<tr><td align="center">'
        '<table role="presentation" width="600" cellspacing="0" cellpadding="0" border="0" style="width:100%;max-width:600px;background-color:#ffffff;border:1px solid #dfe5ec;border-radius:8px;">'
        f'<tr><td style="padding:20px 24px 14px 24px;border-bottom:2px solid {accent};">'
        f'<span style="font-size:13px;font-weight:700;letter-spacing:0.06em;text-transform:uppercase;color:{accent};">{brand}</span>'
        "</td></tr>"
        '<tr><td style="padding:24px;">'
        '<table role="presentation" width="100%" cellspacing="0" cellpadding="0" border="0">'
        f"{banner_row}"
        f'<tr><td style="padding:0 0 14px 0;font-size:20px;line-height:28px;font-weight:600;color:#111827;">{heading}</td></tr>'
        f'<tr><td style="font-size:15px;line-height:23px;color:#2c3642;">{body_html}</td></tr>'
        "</table></td></tr>"
        '<tr><td style="padding:16px 24px;background-color:#f8fafc;border-top:1px solid #e5ebf1;border-radius:0 0 8px 8px;font-size:12px;line-height:18px;color:#5b6978;">'
        f"{footer_text}"
        "</td></tr></table></td></tr></table></body></html>\r\n"
    )


def build_raw_message(
    *,
    from_addr: str,
    to_addrs: list[str],
    subject: str,
    ts: int,
    message_id: str,
    cc_addrs: list[str] | None = None,
    reply_to: str | None = None,
    in_reply_to: str | None = None,
    references: list[str] | None = None,
    extra_headers: list[tuple[str, str]] | None = None,
    content_type: str,
    body_bytes: bytes,
    transfer_encoding: str | None = None,
) -> bytes:
    """Assemble an exact CRLF RFC 5322 message."""
    hdrs: list[str] = [
        f"From: {from_addr}",
        f"To: {', '.join(to_addrs)}",
    ]
    if cc_addrs:
        hdrs.append(f"Cc: {', '.join(cc_addrs)}")
    if reply_to:
        hdrs.append(f"Reply-To: {reply_to}")
    hdrs.append(f"Subject: {encode_rfc2047(subject)}" if subject else "Subject: ")
    hdrs.append(f"Date: {fmt_rfc5322_date(ts)}")
    hdrs.append(f"Message-ID: {message_id}")
    if in_reply_to:
        hdrs.append(f"In-Reply-To: {in_reply_to}")
    if references:
        hdrs.append(f"References: {' '.join(references)}")
    hdrs.append("MIME-Version: 1.0")
    if extra_headers:
        for k, v in extra_headers:
            hdrs.append(f"{k}: {v}")
    hdrs.append(f"Content-Type: {content_type}")
    if transfer_encoding:
        hdrs.append(f"Content-Transfer-Encoding: {transfer_encoding}")
    header_block = ("\r\n".join(hdrs) + "\r\n\r\n").encode("utf-8")
    return header_block + body_bytes


def build_multipart(boundary: str, parts: list[tuple[list[str], bytes]]) -> bytes:
    out = bytearray()
    b_bytes = boundary.encode("ascii")
    for p_hdrs, p_body in parts:
        out.extend(b"--" + b_bytes + b"\r\n")
        for h in p_hdrs:
            out.extend((h + "\r\n").encode("utf-8"))
        out.extend(b"\r\n")
        out.extend(p_body)
        if not p_body.endswith(b"\r\n"):
            out.extend(b"\r\n")
    out.extend(b"--" + b_bytes + b"--\r\n")
    return bytes(out)


# ---------------------------------------------------------------------------
# Lazy ~3 MB attachment message (zero RAM bloat until actually fetched)
# ---------------------------------------------------------------------------


class LazyLargeMessage:
    """Generates a deterministic ~3 MB multipart/mixed message on demand."""

    __slots__ = (
        "ts",
        "user_email",
        "message_id",
        "subject",
        "from_name",
        "from_addr",
        "boundary",
        "text_body",
        "attach_raw_len",
        "attach_b64_len",
        "header_bytes",
        "part1_mime",
        "part2_mime",
        "total_size",
        "text_lines",
    )

    def __init__(self, ts: int, user_email: str) -> None:
        self.ts = ts
        self.user_email = user_email
        self.message_id = "<hero-large-3mb@oakridge-studio.example>"
        self.subject = "Cedar River field telemetry capture (3 MB archive)"
        self.from_name = "Soren Halvorsen"
        self.from_addr = "soren@oakridge-studio.example"
        self.boundary = "b-aplos-large-3mb-boundary"
        self.text_body = (
            "Hi,\r\n\r\n"
            "Attached is the raw 2.25 MB telemetry capture from Station 4 on Cedar River.\r\n"
            "Everything calibrated within 0.4% across the overnight run.\r\n\r\n"
            "Best,\r\n"
            "Soren\r\n"
        ).encode("utf-8")
        self.text_lines = self.text_body.count(b"\r\n")
        # 2,250,000 raw bytes -> 3,000,000 base64 chars -> 39,474 lines (76 chars + CRLF) -> ~3,078,948 bytes!
        self.attach_raw_len = 2_250_000
        full_lines, rem = divmod((self.attach_raw_len // 3) * 4, 76)
        self.attach_b64_len = full_lines * 78 + (rem + 2 if rem else 0)

        self.part1_mime = (
            'Content-Type: text/plain; charset="utf-8"\r\n'
            "Content-Transfer-Encoding: 7bit\r\n\r\n"
        ).encode("ascii")
        self.part2_mime = (
            'Content-Type: application/octet-stream; name="telemetry-bundle-2026.bin"\r\n'
            "Content-Transfer-Encoding: base64\r\n"
            'Content-Disposition: attachment; filename="telemetry-bundle-2026.bin"\r\n\r\n'
        ).encode("ascii")

        hdrs = [
            f"From: {fmt_addr(self.from_name, self.from_addr)}",
            f"To: {user_email}",
            f"Subject: {self.subject}",
            f"Date: {fmt_rfc5322_date(ts)}",
            f"Message-ID: {self.message_id}",
            "MIME-Version: 1.0",
            f'Content-Type: multipart/mixed; boundary="{self.boundary}"',
        ]
        self.header_bytes = ("\r\n".join(hdrs) + "\r\n\r\n").encode("utf-8")
        b_len = len(self.boundary)
        # --boundary\r\n + part1_mime + text_body + --boundary\r\n + part2_mime + attach_b64 + --boundary--\r\n
        body_len = (
            (2 + b_len + 2) + len(self.part1_mime) + len(self.text_body)
            + (2 + b_len + 2) + len(self.part2_mime) + self.attach_b64_len
            + (2 + b_len + 4)
        )
        self.total_size = len(self.header_bytes) + body_len

    def build_attachment_b64(self) -> bytes:
        # Build deterministic 2,250,000 bytes fast (repeat a 3000-byte hashed pattern 750 times)
        seed_block = bytearray()
        h = b"aplos-cedar-telemetry-v1"
        while len(seed_block) < 3000:
            h = hashlib.sha256(h).digest()
            seed_block.extend(h)
        raw_chunk = bytes(seed_block[:3000])  # 3000 is divisible by 3 -> 4000 b64 chars
        raw = raw_chunk * (self.attach_raw_len // 3000)
        b64 = base64.b64encode(raw)
        # Wrap at 76 chars with CRLF fast using join on memoryview slices
        mv = memoryview(b64)
        lines = [bytes(mv[i : i + 76]) for i in range(0, len(b64), 76)]
        res = b"\r\n".join(lines) + b"\r\n"
        assert len(res) == self.attach_b64_len
        return res

    def build_raw(self) -> bytes:
        b_bytes = self.boundary.encode("ascii")
        raw = (
            self.header_bytes
            + b"--" + b_bytes + b"\r\n"
            + self.part1_mime + self.text_body
            + b"--" + b_bytes + b"\r\n"
            + self.part2_mime + self.build_attachment_b64()
            + b"--" + b_bytes + b"--\r\n"
        )
        assert len(raw) == self.total_size
        return raw


# ---------------------------------------------------------------------------
# Hero messages (~61 rich messages covering all triage / MIME / UI scenarios)
# ---------------------------------------------------------------------------


@dataclass(slots=True)
class SeededItem:
    folder: str
    ts: int
    flags: int
    raw: bytes | LazyLargeMessage | int  # int => deterministic bulk gen_id


def _build_hero_items(now_ts: int, user_email: str) -> list[SeededItem]:
    """Build ~61 deterministic hero messages across all 6 standard folders."""
    # Anchor newest message to today (within the last hour of now_ts)
    day = 86400
    hour = 3600
    minute = 60
    items: list[SeededItem] = []

    def add(folder: str, ts: int, flags: int, raw: bytes | LazyLargeMessage) -> None:
        items.append(SeededItem(folder=folder, ts=ts, flags=flags, raw=raw))

    # 1. Person asking a question (plain text, unread, recent today)
    t_q1 = now_ts - 18 * minute
    add(
        "INBOX",
        t_q1,
        0,
        build_raw_message(
            from_addr=fmt_addr("Maren Lindholm", "maren@bramblewood.example"),
            to_addrs=[user_email],
            subject="Can you confirm the Q1 workshop room by Friday?",
            ts=t_q1,
            message_id="<hero-question-1@bramblewood.example>",
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="7bit",
            body_bytes=(
                "Hi,\r\n\r\n"
                "We have Room 4B held for Tuesday morning, or we can switch to the Timber Annex\r\n"
                "if we expect more than fourteen people. Could you confirm which room you prefer\r\n"
                "before Friday at noon so I can send the final note to the group?\r\n\r\n"
                "Thanks,\r\n"
                "Maren\r\n"
            ).encode("utf-8"),
        ),
    )

    # 2. Invoice due on a future date (designed HTML + plain text + real PDF attachment)
    t_inv = now_ts - 45 * minute
    due_str = fmt_human_date(now_ts + 5 * day)
    inv_alt_b = "b-aplos-inv-alt-4819"
    inv_mix_b = "b-aplos-inv-mix-4819"
    inv_text = (
        f"HarborPay Invoice #HP-4819\r\n\r\n"
        f"Amount due: $1,425.00\r\n"
        f"Due date: {due_str}\r\n"
        f"Vendor: Bramblewood Workshop Ltd\r\n\r\n"
        f"A PDF copy of this invoice is attached for your records.\r\n"
    ).encode("utf-8")
    inv_html = _html_shell(
        brand="HarborPay Billing",
        accent="#1d4ed8",
        preheader=f"Invoice #HP-4819 for $1,425.00 is due {due_str}.",
        heading="Invoice #HP-4819 from Bramblewood Workshop",
        body_html=(
            f'<p style="margin:0 0 14px 0;">A new invoice is ready for review. Payment is due on <strong>{due_str}</strong>.</p>'
            '<table role="presentation" width="100%" cellspacing="0" cellpadding="8" border="0" style="border-collapse:collapse;margin:16px 0;font-size:14px;">'
            '<tr style="background:#f1f5f9;border-bottom:1px solid #cbd5e1;"><th align="left">Description</th><th align="right">Amount</th></tr>'
            '<tr style="border-bottom:1px solid #e2e8f0;"><td>Cedar River Field Bench Fabrication</td><td align="right">$1,240.00</td></tr>'
            '<tr style="border-bottom:1px solid #e2e8f0;"><td>Hardware Kit &amp; Shipping</td><td align="right">$185.00</td></tr>'
            '<tr><td style="font-weight:700;">Total Due</td><td align="right" style="font-weight:700;color:#1d4ed8;">$1,425.00</td></tr>'
            "</table>"
            '<p style="margin:18px 0 0 0;"><a href="https://harborpay.example/invoices/HP-4819" '
            'style="display:inline-block;padding:10px 18px;background:#1d4ed8;color:#ffffff;text-decoration:none;border-radius:6px;font-weight:600;">Review &amp; Pay Invoice</a></p>'
        ),
        footer_text="HarborPay Billing Systems · 410 Pier Road, Harborview · billing@harborpay.example",
        banner_url="https://images.example/harborpay/header-invoice.png",
    ).encode("utf-8")
    inv_alt = build_multipart(
        inv_alt_b,
        [
            (['Content-Type: text/plain; charset="utf-8"', "Content-Transfer-Encoding: 7bit"], inv_text),
            (['Content-Type: text/html; charset="utf-8"', "Content-Transfer-Encoding: quoted-printable"], qp_encode(inv_html.decode("utf-8"))),
        ],
    )
    inv_mix = build_multipart(
        inv_mix_b,
        [
            ([f'Content-Type: multipart/alternative; boundary="{inv_alt_b}"'], inv_alt),
            (
                [
                    'Content-Type: application/pdf; name="invoice-4819.pdf"',
                    "Content-Transfer-Encoding: base64",
                    'Content-Disposition: attachment; filename="invoice-4819.pdf"',
                ],
                b64_wrap(_CACHED_INVOICE_PDF),
            ),
            (
                [
                    'Content-Type: image/png; name="site-plan.png"',
                    "Content-Transfer-Encoding: base64",
                    'Content-Disposition: attachment; filename="site-plan.png"',
                ],
                b64_wrap(_CACHED_ATTACH_PNG),
            ),
        ],
    )
    add(
        "INBOX",
        t_inv,
        FLAG_FLAGGED,
        build_raw_message(
            from_addr=fmt_addr("HarborPay Billing", "billing@harborpay.example"),
            to_addrs=[user_email],
            subject=f"Invoice #HP-4819 ($1,425.00) due {due_str}",
            ts=t_inv,
            message_id="<hero-invoice-4819@harborpay.example>",
            content_type=f'multipart/mixed; boundary="{inv_mix_b}"',
            body_bytes=inv_mix,
        ),
    )

    # 3. Sign-in code (recent, unread) + older expired sign-in code (2 days ago)
    t_otp = now_ts - 8 * minute
    add(
        "INBOX",
        t_otp,
        0,
        build_raw_message(
            from_addr=fmt_addr("Veridian Account", "security@veridian-labs.example"),
            to_addrs=[user_email],
            subject="Your sign-in code is 847291",
            ts=t_otp,
            message_id="<hero-otp-recent@veridian-labs.example>",
            extra_headers=[("Auto-Submitted", "auto-generated")],
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="7bit",
            body_bytes=(
                "Use this one-time verification code to finish signing in to Veridian Labs:\r\n\r\n"
                "    847291\r\n\r\n"
                "This code expires in 10 minutes. If you did not request it, you can ignore this email.\r\n"
            ).encode("utf-8"),
        ),
    )
    t_otp_old = now_ts - 2 * day - 3 * hour
    add(
        "INBOX",
        t_otp_old,
        FLAG_SEEN,
        build_raw_message(
            from_addr=fmt_addr("Veridian Account", "security@veridian-labs.example"),
            to_addrs=[user_email],
            subject="Your sign-in code is 319044",
            ts=t_otp_old,
            message_id="<hero-otp-expired@veridian-labs.example>",
            extra_headers=[("Auto-Submitted", "auto-generated")],
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="7bit",
            body_bytes=(
                "Use this one-time verification code to finish signing in to Veridian Labs:\r\n\r\n"
                "    319044\r\n\r\n"
                "This code expires in 10 minutes.\r\n"
            ).encode("utf-8"),
        ),
    )

    # 4. Delivery update (multipart/alternative, designed HTML with remote images.example URL)
    t_deliv = now_ts - 2 * hour
    deliv_b = "b-aplos-delivery-774120"
    deliv_text = (
        "Northwind Freight Delivery Update\r\n\r\n"
        "Parcel NW-774120 is out for delivery today between 13:00 and 17:00.\r\n"
        "Signature required: No\r\n"
    ).encode("utf-8")
    deliv_html = _html_shell(
        brand="Northwind Freight",
        accent="#0f766e",
        preheader="Parcel NW-774120 is out for delivery today.",
        heading="Out for delivery: Parcel NW-774120",
        body_html=(
            '<p style="margin:0 0 14px 0;">Your shipment from <strong>Bramblewood Workshop</strong> left the local depot at 07:42 and is scheduled to arrive today.</p>'
            '<table role="presentation" width="100%" cellspacing="0" cellpadding="10" border="0" style="background:#f0fdfa;border:1px solid #99f6e4;border-radius:6px;margin:14px 0;">'
            '<tr><td style="font-size:13px;color:#115e59;"><strong>Estimated window:</strong> Today, 13:00 - 17:00<br><strong>Tracking ID:</strong> NW-774120</td></tr>'
            "</table>"
        ),
        footer_text="Northwind Freight Tracking · tracking@northwind-freight.example",
        banner_url="https://images.example/northwind/delivery-van.png",
    )
    add(
        "INBOX",
        t_deliv,
        0,
        build_raw_message(
            from_addr=fmt_addr("Northwind Freight", "tracking@northwind-freight.example"),
            to_addrs=[user_email],
            subject="Out for delivery: Parcel NW-774120 arrives today",
            ts=t_deliv,
            message_id="<hero-delivery-774120@northwind-freight.example>",
            content_type=f'multipart/alternative; boundary="{deliv_b}"',
            body_bytes=build_multipart(
                deliv_b,
                [
                    (['Content-Type: text/plain; charset="utf-8"', "Content-Transfer-Encoding: 7bit"], deliv_text),
                    (['Content-Type: text/html; charset="utf-8"', "Content-Transfer-Encoding: quoted-printable"], qp_encode(deliv_html)),
                ],
            ),
        ),
    )

    # 5. Receipt (designed HTML + plain text, multipart/alternative)
    t_rcpt = now_ts - 5 * hour
    rcpt_b = "b-aplos-receipt-90314"
    rcpt_html = _html_shell(
        brand="Lumenpress Books",
        accent="#9a3412",
        preheader="Thank you for order #LP-90314 ($48.50).",
        heading="Receipt for order #LP-90314",
        body_html=(
            '<p style="margin:0 0 14px 0;">Thank you for your purchase. Here is your itemized receipt.</p>'
            '<table role="presentation" width="100%" cellspacing="0" cellpadding="8" border="0" style="border-collapse:collapse;font-size:14px;">'
            '<tr style="border-bottom:1px solid #e2e8f0;"><td>Field Guide to Timber Joinery (Hardcover)</td><td align="right">$38.00</td></tr>'
            '<tr style="border-bottom:1px solid #e2e8f0;"><td>Standard Shipping</td><td align="right">$6.50</td></tr>'
            '<tr style="border-bottom:1px solid #e2e8f0;"><td>Tax</td><td align="right">$4.00</td></tr>'
            '<tr><td style="font-weight:700;">Total Paid (Card ending 4242)</td><td align="right" style="font-weight:700;">$48.50</td></tr>'
            "</table>"
        ),
        footer_text="Lumenpress Books · 18 Lantern Way · receipts@lumenpress.example",
        banner_url="https://images.example/lumenpress/logo-wide.png",
    )
    add(
        "INBOX",
        t_rcpt,
        FLAG_SEEN,
        build_raw_message(
            from_addr=fmt_addr("Lumenpress Books", "receipts@lumenpress.example"),
            to_addrs=[user_email],
            subject="Receipt for your order #LP-90314 ($48.50)",
            ts=t_rcpt,
            message_id="<hero-receipt-90314@lumenpress.example>",
            content_type=f'multipart/alternative; boundary="{rcpt_b}"',
            body_bytes=build_multipart(
                rcpt_b,
                [
                    (
                        ['Content-Type: text/plain; charset="utf-8"', "Content-Transfer-Encoding: 7bit"],
                        b"Lumenpress Books Receipt\r\nOrder #LP-90314\r\nTotal Paid: $48.50\r\n",
                    ),
                    (
                        ['Content-Type: text/html; charset="utf-8"', "Content-Transfer-Encoding: base64"],
                        b64_wrap(rcpt_html.encode("utf-8")),
                    ),
                ],
            ),
        ),
    )

    # 6. Calendar invite (text/calendar inside multipart/alternative)
    t_cal = now_ts - 3 * hour
    ev_start = datetime.fromtimestamp(now_ts + 2 * day, tz=timezone.utc).replace(hour=14, minute=0, second=0)
    ev_end = ev_start.replace(hour=15, minute=0)
    ics = (
        "BEGIN:VCALENDAR\r\n"
        "VERSION:2.0\r\n"
        "PRODID:-//Bramblewood Calendar//Aplos Test//EN\r\n"
        "METHOD:REQUEST\r\n"
        "BEGIN:VEVENT\r\n"
        "UID:cedar-design-review-2026@bramblewood.example\r\n"
        f"DTSTAMP:{datetime.fromtimestamp(t_cal, tz=timezone.utc).strftime('%Y%m%dT%H%M%SZ')}\r\n"
        f"DTSTART:{ev_start.strftime('%Y%m%dT%H%M%SZ')}\r\n"
        f"DTEND:{ev_end.strftime('%Y%m%dT%H%M%SZ')}\r\n"
        "SUMMARY:Design review: Cedar River mobile sync\r\n"
        "LOCATION:Timber Annex / Video Room 3\r\n"
        "ORGANIZER;CN=Tessa Vance:mailto:tessa@bramblewood.example\r\n"
        f"ATTENDEE;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{user_email}\r\n"
        "DESCRIPTION:Walk through offline sync checkpoints and message rendering.\r\n"
        "END:VEVENT\r\n"
        "END:VCALENDAR\r\n"
    ).encode("utf-8")
    cal_b = "b-aplos-calendar-invite"
    add(
        "INBOX",
        t_cal,
        0,
        build_raw_message(
            from_addr=fmt_addr("Tessa Vance", "tessa@bramblewood.example"),
            to_addrs=[user_email],
            subject="Invitation: Design review — Cedar River mobile sync",
            ts=t_cal,
            message_id="<hero-calendar-invite@bramblewood.example>",
            content_type=f'multipart/alternative; boundary="{cal_b}"',
            body_bytes=build_multipart(
                cal_b,
                [
                    (
                        ['Content-Type: text/plain; charset="utf-8"', "Content-Transfer-Encoding: 7bit"],
                        f"You have been invited to Design review: Cedar River mobile sync on {fmt_human_date(now_ts + 2 * day)} at 14:00 UTC.\r\n".encode("utf-8"),
                    ),
                    (
                        ['Content-Type: text/calendar; charset="utf-8"; method=REQUEST', "Content-Transfer-Encoding: 7bit"],
                        ics,
                    ),
                ],
            ),
        ),
    )

    # 7. Automated build failure
    t_ci = now_ts - 1 * hour - 15 * minute
    ci_b = "b-aplos-ci-fail-1482"
    ci_text = (
        "Build #1482 FAILED on branch main (commit 9f3c2a1)\r\n"
        "Pipeline: aplos-core / android-arm64\r\n"
        "Failed step: cargo test -p inbox-engine\r\n"
        "  test sync::checkpoint_recovery ... FAILED\r\n"
        "  assertion left == right failed: expected 42, got 41\r\n"
        "Logs: https://cinderbuild.example/runs/1482\r\n"
    ).encode("utf-8")
    ci_html = _html_shell(
        brand="CinderBuild CI",
        accent="#b91c1c",
        preheader="Build #1482 failed in sync::checkpoint_recovery.",
        heading="FAILED: aplos-core #1482 on main",
        body_html=(
            '<p style="margin:0 0 12px 0;">Commit <code style="background:#f1f5f9;padding:2px 5px;border-radius:4px;">9f3c2a1</code> failed 1 test in <strong>inbox-engine</strong>.</p>'
            '<pre style="background:#1e293b;color:#f8fafc;padding:14px;border-radius:6px;font-size:12px;line-height:18px;overflow:auto;">'
            "test sync::checkpoint_recovery ... FAILED\n"
            "assertion `left == right` failed\n"
            "  left: 41\n"
            " right: 42</pre>"
        ),
        footer_text="CinderBuild Automated Notifications · ci@cinderbuild.example",
    )
    add(
        "INBOX",
        t_ci,
        0,
        build_raw_message(
            from_addr=fmt_addr("CinderBuild CI", "ci@cinderbuild.example"),
            to_addrs=[user_email],
            subject="[cinderbuild] FAILED: aplos-core #1482 on main",
            ts=t_ci,
            message_id="<hero-ci-fail-1482@cinderbuild.example>",
            extra_headers=[
                ("Auto-Submitted", "auto-generated"),
                ("Precedence", "bulk"),
                ("X-Build-Status", "FAILED"),
            ],
            content_type=f'multipart/alternative; boundary="{ci_b}"',
            body_bytes=build_multipart(
                ci_b,
                [
                    (['Content-Type: text/plain; charset="utf-8"', "Content-Transfer-Encoding: 7bit"], ci_text),
                    (['Content-Type: text/html; charset="utf-8"', "Content-Transfer-Encoding: quoted-printable"], qp_encode(ci_html)),
                ],
            ),
        ),
    )

    # 8. Newsletters with List-Unsubscribe + List-Id (2 newsletters)
    for idx, (brand, sender, dom, list_id, subj, accent, pre, body_p) in enumerate(
        [
            (
                "The Weekly Kettle",
                "dispatch@kettle-notes.example",
                "kettle-notes.example",
                "weekly.kettle-notes.example",
                "Issue #114: Quiet tools, fast sync, and winter rain",
                "#334155",
                "Notes on calm software and measuring battery draw honestly.",
                "This week we look at why background sync intervals matter more than clever compression, and share three field essays from small hardware teams.",
            ),
            (
                "Fieldwork Digest",
                "editor@fieldwork.example",
                "fieldwork.example",
                "digest.fieldwork.example",
                "Fieldwork #48: Notes from the Cedar River bench",
                "#4d7c0f",
                "Three short essays on fabrication, sensors, and maintenance logs.",
                "Every winter we publish a roundup of lessons learned from instruments left outdoors for twelve months. Read the full notes below.",
            ),
        ]
    ):
        t_nl = now_ts - (6 + idx * 14) * hour
        nl_b = f"b-aplos-newsletter-{idx}"
        nl_html = _html_shell(
            brand=brand,
            accent=accent,
            preheader=pre,
            heading=subj,
            body_html=(
                f'<p style="margin:0 0 14px 0;">{body_p}</p>'
                '<p style="margin:0 0 14px 0;">We keep this letter free of tracking pixels. '
                f'<a href="https://{dom}/issues/latest" style="color:{accent};">Read online &rarr;</a></p>'
            ),
            footer_text=f'You received this newsletter at {user_email}. <a href="https://{dom}/unsubscribe" style="color:#5b6978;">Unsubscribe</a>',
            banner_url=f"https://images.example/{dom.split('.')[0]}/issue-cover.png",
        )
        add(
            "INBOX",
            t_nl,
            FLAG_SEEN if idx == 1 else 0,
            build_raw_message(
                from_addr=fmt_addr(brand, sender),
                to_addrs=[user_email],
                subject=subj,
                ts=t_nl,
                message_id=f"<hero-newsletter-{idx}@{dom}>",
                extra_headers=[
                    ("List-Id", f'"{brand}" <{list_id}>'),
                    ("List-Unsubscribe", f"<https://{dom}/unsubscribe?id=test>, <mailto:unsub@{dom}?subject=unsubscribe>"),
                    ("List-Unsubscribe-Post", "List-Unsubscribe=One-Click"),
                    ("Precedence", "list"),
                ],
                content_type=f'multipart/alternative; boundary="{nl_b}"',
                body_bytes=build_multipart(
                    nl_b,
                    [
                        (['Content-Type: text/plain; charset="utf-8"', "Content-Transfer-Encoding: quoted-printable"], qp_encode(f"{subj}\n\n{body_p}\n")),
                        (['Content-Type: text/html; charset="utf-8"', "Content-Transfer-Encoding: quoted-printable"], qp_encode(nl_html)),
                    ],
                ),
            ),
        )

    # 9. Promotion (HTML-only single-part designed mail with remote image)
    t_promo = now_ts - 9 * hour
    promo_html = _html_shell(
        brand="Solstice Gear Co-op",
        accent="#d97706",
        preheader="25% off weekend workshop kits through Sunday.",
        heading="Weekend workshop kits — 25% off through Sunday",
        body_html=(
            '<p style="margin:0 0 14px 0;">Stock up on canvas tool rolls, brass calipers, and weatherproof field notebooks before Sunday midnight.</p>'
            '<p style="margin:18px 0;"><a href="https://solstice-coop.example/sale" '
            'style="display:inline-block;padding:11px 20px;background:#d97706;color:#ffffff;text-decoration:none;border-radius:6px;font-weight:600;">Browse Member Sale</a></p>'
        ),
        footer_text='Solstice Gear Co-op · offers@solstice-coop.example · <a href="https://solstice-coop.example/unsub" style="color:#5b6978;">Unsubscribe</a>',
        banner_url="https://images.example/solstice/winter-bench.jpg",
    )
    add(
        "INBOX",
        t_promo,
        0,
        build_raw_message(
            from_addr=fmt_addr("Solstice Gear Co-op", "offers@solstice-coop.example"),
            to_addrs=[user_email],
            subject="Weekend workshop pass — 25% off through Sunday",
            ts=t_promo,
            message_id="<hero-promo-htmlonly@solstice-coop.example>",
            extra_headers=[
                ("List-Unsubscribe", "<https://solstice-coop.example/unsub>"),
                ("List-Id", "<offers.solstice-coop.example>"),
            ],
            content_type='text/html; charset="utf-8"',
            transfer_encoding="quoted-printable",
            body_bytes=qp_encode(promo_html),
        ),
    )

    # 10. Inline image by cid (multipart/related inside multipart/alternative)
    t_cid = now_ts - 4 * hour
    cid_rel_b = "b-aplos-cid-related"
    cid_alt_b = "b-aplos-cid-alt"
    cid_id = "diagram-01@oakridge-studio.example"
    cid_html = _html_shell(
        brand="Oakridge Studio",
        accent="#2563eb",
        preheader="Updated wiring diagram embedded inline.",
        heading="Updated enclosure diagram (inline preview)",
        body_html=(
            '<p style="margin:0 0 14px 0;">Here is the revised thermal layout for the Rev C board. '
            "The gradient marks the airflow channel across the regulator.</p>"
            f'<p style="margin:14px 0;"><img src="cid:{cid_id}" alt="Enclosure thermal diagram" width="120" height="80" '
            'style="display:block;border:1px solid #cbd5e1;border-radius:4px;"></p>'
            '<p style="margin:0;">Let me know if you want the CAD export before Monday.</p>'
        ),
        footer_text="Oakridge Studio · priya@oakridge-studio.example",
    )
    cid_rel = build_multipart(
        cid_rel_b,
        [
            (['Content-Type: text/html; charset="utf-8"', "Content-Transfer-Encoding: quoted-printable"], qp_encode(cid_html)),
            (
                [
                    'Content-Type: image/png; name="diagram.png"',
                    "Content-Transfer-Encoding: base64",
                    f"Content-ID: <{cid_id}>",
                    'Content-Disposition: inline; filename="diagram.png"',
                ],
                b64_wrap(_CACHED_INLINE_PNG),
            ),
        ],
    )
    cid_alt = build_multipart(
        cid_alt_b,
        [
            (
                ['Content-Type: text/plain; charset="utf-8"', "Content-Transfer-Encoding: 7bit"],
                b"Here is the revised thermal layout for the Rev C board. See the inline diagram in HTML view.\r\n",
            ),
            ([f'Content-Type: multipart/related; boundary="{cid_rel_b}"'], cid_rel),
        ],
    )
    add(
        "INBOX",
        t_cid,
        0,
        build_raw_message(
            from_addr=fmt_addr("Priya Sundaram", "priya@oakridge-studio.example"),
            to_addrs=[user_email],
            subject="Updated enclosure diagram (inline cid preview)",
            ts=t_cid,
            message_id="<hero-inline-cid@oakridge-studio.example>",
            content_type=f'multipart/alternative; boundary="{cid_alt_b}"',
            body_bytes=cid_alt,
        ),
    )

    # 11. Short 3-message thread (INBOX + Sent reply + INBOX follow-up)
    t_th_base = now_ts - 2 * day
    th_m1 = "<hero-thread-a-1@oakridge-studio.example>"
    th_m2 = "<hero-thread-a-2@mail.test>"
    th_m3 = "<hero-thread-a-3@oakridge-studio.example>"
    add(
        "INBOX",
        t_th_base,
        FLAG_SEEN | FLAG_ANSWERED,
        build_raw_message(
            from_addr=fmt_addr("Devon Okafor", "devon@oakridge-studio.example"),
            to_addrs=[user_email],
            cc_addrs=[fmt_addr("Priya Sundaram", "priya@oakridge-studio.example")],
            subject="Battery drain test plan for standalone client",
            ts=t_th_base,
            message_id=th_m1,
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="7bit",
            body_bytes=(
                "Hey,\r\n\r\n"
                "Should we measure IDLE wakeups over a 4-hour window or run synthetic deliveries\r\n"
                "every 5 minutes against the local server?\r\n\r\n"
                "Devon\r\n"
            ).encode("utf-8"),
        ),
    )
    add(
        "Sent",
        t_th_base + 3 * hour,
        FLAG_SEEN,
        build_raw_message(
            from_addr=user_email,
            to_addrs=[fmt_addr("Devon Okafor", "devon@oakridge-studio.example")],
            cc_addrs=[fmt_addr("Priya Sundaram", "priya@oakridge-studio.example")],
            subject="Re: Battery drain test plan for standalone client",
            ts=t_th_base + 3 * hour,
            message_id=th_m2,
            in_reply_to=th_m1,
            references=[th_m1],
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="7bit",
            body_bytes=(
                "Let's do both: a quiet 1-hour IDLE baseline and a burst delivery run,\r\n"
                "reading /stats before and after.\r\n"
            ).encode("utf-8"),
        ),
    )
    add(
        "INBOX",
        t_th_base + 5 * hour,
        0,
        build_raw_message(
            from_addr=fmt_addr("Priya Sundaram", "priya@oakridge-studio.example"),
            to_addrs=[user_email],
            cc_addrs=[fmt_addr("Devon Okafor", "devon@oakridge-studio.example")],
            subject="Re: Battery drain test plan for standalone client",
            ts=t_th_base + 5 * hour,
            message_id=th_m3,
            in_reply_to=th_m2,
            references=[th_m1, th_m2],
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="7bit",
            body_bytes=(
                "Sounds great — I'll capture the /stats command counters and byte totals\r\n"
                "for both runs and post them in the morning.\r\n\r\n"
                "Priya\r\n"
            ).encode("utf-8"),
        ),
    )

    # 12. Long thread of 12 messages (correct Message-ID, In-Reply-To, References)
    long_participants = [
        ("Soren Halvorsen", "soren@oakridge-studio.example"),
        ("Nadia Benali", "nadia@bramblewood.example"),
        ("Kenji Watanabe", "kenji@kestrel-ops.example"),
        (None, user_email),
    ]
    long_lines = [
        "Starting the checklist for the Cedar River field release. First question: do we freeze the schema on Wednesday?",
        "Yes, freezing Wednesday gives us two full days to test migration rollback on cold profiles.",
        "Agreed. I also added a 20,000-message stress fixture so we can verify envelope paging latency.",
        "Good call — let's make sure the search index stays under 40 MB with 20k headers loaded.",
        "I ran an initial pass on the emulator. First-sync of 200 envelopes finished in under 60 ms server-side.",
        "Nice! What about IDLE reconnection when the network toggles between Wi-Fi and cellular?",
        "We tested dropping the socket mid-IDLE via /fault drop_after_bytes; the client recovered cleanly.",
        "One small thing: please check how non-Latin subjects render in the compact thread list.",
        "Verified Japanese, French, Greek, and emoji subjects — all decode via RFC 2047 cleanly.",
        "Attachment streaming for the 3 MB telemetry file also passed without exceeding memory caps.",
        "Can we add one last check for SMTP submission over both implicit TLS and STARTTLS?",
        "Both TLS modes passed end to end and landed in the recipient INBOX with immediate IDLE push.",
    ]
    long_refs: list[str] = []
    t_long_start = now_ts - 5 * day
    for i in range(12):
        p_name, p_addr = long_participants[i % len(long_participants)]
        mid = f"<hero-long12-{i + 1:02d}@oakridge-studio.example>"
        subj = "Cedar River field test checklist" if i == 0 else "Re: Cedar River field test checklist"
        ts_i = t_long_start + int(i * (4.9 * day / 11))
        is_user = p_addr == user_email
        folder_i = "INBOX"
        flags_i = FLAG_SEEN if i < 10 else 0
        if is_user:
            # Also keep in INBOX so all 12 messages appear together in the thread in INBOX!
            flags_i = FLAG_SEEN
        add(
            folder_i,
            ts_i,
            flags_i,
            build_raw_message(
                from_addr=fmt_addr(p_name, p_addr),
                to_addrs=[user_email] if not is_user else [fmt_addr("Soren Halvorsen", "soren@oakridge-studio.example")],
                subject=subj,
                ts=ts_i,
                message_id=mid,
                in_reply_to=long_refs[-1] if long_refs else None,
                references=list(long_refs) if long_refs else None,
                content_type='text/plain; charset="utf-8"',
                transfer_encoding="quoted-printable" if i % 2 == 1 else "7bit",
                body_bytes=(
                    qp_encode(f"Message {i + 1} of 12:\n\n{long_lines[i]}\n")
                    if i % 2 == 1
                    else f"Message {i + 1} of 12:\r\n\r\n{long_lines[i]}\r\n".encode("utf-8")
                ),
            ),
        )
        long_refs.append(mid)

    # 13. Very long subject (~230 chars)
    t_longsubj = now_ts - 11 * hour
    add(
        "INBOX",
        t_longsubj,
        FLAG_SEEN,
        build_raw_message(
            from_addr=fmt_addr("Callum Reid", "callum@veridian-labs.example"),
            to_addrs=[user_email],
            subject=(
                "Quarterly architecture review follow-up regarding offline queue compaction, "
                "partial body hydration timeouts, attachment streaming budgets, and multi-folder "
                "synchronization checkpoints for the Cedar River milestone release candidate"
            ),
            ts=t_longsubj,
            message_id="<hero-very-long-subject@veridian-labs.example>",
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="7bit",
            body_bytes=b"Short body beneath a deliberately very long subject line for layout truncation tests.\r\n",
        ),
    )

    # 14. Empty subject
    t_emptysubj = now_ts - 13 * hour
    add(
        "INBOX",
        t_emptysubj,
        0,
        build_raw_message(
            from_addr=fmt_addr("Hana Lind", "hana@bramblewood.example"),
            to_addrs=[user_email],
            subject="",
            ts=t_emptysubj,
            message_id="<hero-empty-subject@bramblewood.example>",
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="7bit",
            body_bytes=b"Quick ping without a subject line -- did the parcels arrive at the studio?\r\n",
        ),
    )

    # 15. Non-Latin subjects and names (RFC 2047): Japanese, French, Greek
    t_jp = now_ts - 7 * hour
    add(
        "INBOX",
        t_jp,
        0,
        build_raw_message(
            from_addr=fmt_addr("高橋 蓮", "ren.takahashi@kestrel-ops.example"),
            to_addrs=[user_email],
            subject="東京オフィス打ち合わせの日程確認（来週火曜）",
            ts=t_jp,
            message_id="<hero-nonlatin-jp@kestrel-ops.example>",
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="base64",
            body_bytes=b64_wrap(
                "お世話になっております。\r\n来週火曜日の14時から東京オフィスで設計レビューを予定しています。\r\nご都合いかがでしょうか。\r\n\r\n高橋 蓮\r\n".encode("utf-8")
            ),
        ),
    )
    t_fr = now_ts - 16 * hour
    add(
        "INBOX",
        t_fr,
        FLAG_SEEN,
        build_raw_message(
            from_addr=fmt_addr("Élodie Mercier", "elodie@lumenpress.example"),
            to_addrs=[user_email],
            subject="Résumé éditorial : épreuves corrigées d'hiver",
            ts=t_fr,
            message_id="<hero-nonlatin-fr@lumenpress.example>",
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="quoted-printable",
            body_bytes=qp_encode(
                "Bonjour,\n\nLes épreuves corrigées sont prêtes — merci de vérifier la préface avant jeudi.\n\nBien cordialement,\nÉlodie\n"
            ),
        ),
    )
    t_gr = now_ts - 22 * hour
    add(
        "INBOX",
        t_gr,
        FLAG_SEEN,
        build_raw_message(
            from_addr=fmt_addr("Νίκος Παπαδόπουλος", "nikos@veridian-labs.example"),
            to_addrs=[user_email],
            subject="Ενημέρωση σχεδίου: δοκιμές αισθητήρων",
            ts=t_gr,
            message_id="<hero-nonlatin-gr@veridian-labs.example>",
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="base64",
            body_bytes=b64_wrap("Γεια σου,\r\nΟι δοκιμές ολοκληρώθηκαν χωρίς σφάλματα.\r\nΝίκος\r\n".encode("utf-8")),
        ),
    )

    # 16. Emoji in subject and body (QP + UTF-8)
    t_emoji = now_ts - 10 * hour
    add(
        "INBOX",
        t_emoji,
        FLAG_FLAGGED,
        build_raw_message(
            from_addr=fmt_addr("Nadia Benali", "nadia@bramblewood.example"),
            to_addrs=[user_email],
            subject="🚢 Cedar River milestone shipped! 🎉 Ready for coffee? ☕",
            ts=t_emoji,
            message_id="<hero-emoji@bramblewood.example>",
            content_type='text/plain; charset="utf-8"',
            transfer_encoding="quoted-printable",
            body_bytes=qp_encode(
                "We wrapped the final build! 🚀\n\n"
                "Checklist status:\n"
                "✅ IMAP sync verified\n"
                "✅ SMTP submission verified\n"
                "☕ Coffee at 10:30 by the harbor?\n"
            ),
        ),
    )

    # 17. ~3 MB message with attachment (lazy so it uses almost 0 RAM until fetched)
    t_large = now_ts - 18 * hour
    add("INBOX", t_large, FLAG_SEEN, LazyLargeMessage(t_large, user_email))

    # 18. A few more realistic INBOX messages so INBOX has ~42 hero messages in small mode
    extra_inbox = [
        ("Tomasz Kowalski", "tomasz@kestrel-ops.example", "Quick question on DNS TTL before cutover", "Should we drop the MX TTL to 300s tonight or wait until Monday morning?", 1, 0),
        ("Amara Osei", "amara@oakridge-studio.example", "Prototype enclosure photos", "Uploaded the anodized aluminum samples to the shared drive. Matte slate looks best.", 2, FLAG_SEEN),
        ("Kestrel Cloud Status", "status@kestrel-ops.example", "Resolved: Brief API latency in eu-west", "Latency returned to baseline after 4 minutes. No messages were delayed.", 3, FLAG_SEEN),
        ("Clara Lindqvist", "clara@bramblewood.example", "Re: Workshop lunch headcount", "We have 11 confirmed, 2 vegetarian, 1 gluten-free. Does that match your list?", 3, 0),
        ("HarborPay Billing", "billing@harborpay.example", "Autopay confirmation: Studio utilities ($214.00)", "Your scheduled payment of $214.00 cleared on time.", 4, FLAG_SEEN),
        ("Omar Farooq", "omar@veridian-labs.example", "Can we push Thursday's pairing session by 30 minutes?", "Running slightly behind from an earlier site visit — 15:30 UTC would work great.", 4, 0),
        ("Mei-Ling Zhou", "meiling@lumenpress.example", "Print run proof approved", "The press proof came back crisp. Expecting delivery of 500 copies next week.", 6, FLAG_SEEN),
        ("CinderBuild CI", "ci@cinderbuild.example", "[cinderbuild] PASSED: aplos-core #1483 on main", "All 412 tests passed in 1m 48s.", 6, FLAG_SEEN),
        ("Northwind Freight", "tracking@northwind-freight.example", "Delivered: Parcel NW-769011", "Left safely by the studio side entrance.", 8, FLAG_SEEN),
        ("Rohan Kulkarni", "rohan@oakridge-studio.example", "Benchmark numbers for 20k mailbox", "Fetching 200 envelopes averaged 3.2 ms locally and RSS stayed under 40 MB.", 9, FLAG_SEEN | FLAG_FLAGGED),
    ]
    for idx, (name, addr, subj, body, days_ago, flg) in enumerate(extra_inbox):
        t_x = now_ts - days_ago * day - (idx + 1) * hour
        add(
            "INBOX",
            t_x,
            flg,
            build_raw_message(
                from_addr=fmt_addr(name, addr),
                to_addrs=[user_email],
                subject=subj,
                ts=t_x,
                message_id=f"<hero-inbox-extra-{idx}@{addr.split('@')[1]}>",
                content_type='text/plain; charset="utf-8"',
                transfer_encoding="7bit",
                body_bytes=(body + "\r\n").encode("utf-8"),
            ),
        )

    # 19. Archive (~8 messages)
    archive_specs = [
        ("HarborPay Billing", "billing@harborpay.example", "Invoice #HP-4510 Paid ($890.00)", "Thank you — Invoice #HP-4510 has been paid in full.", 14),
        ("Lumenpress Books", "receipts@lumenpress.example", "Receipt for order #LP-88102 ($32.00)", "Thank you for your order of Field Notes Vol. 3.", 21),
        ("The Weekly Kettle", "dispatch@kettle-notes.example", "Issue #112: Designing calm notifications", "Archive copy of Issue #112.", 28),
        ("Maren Lindholm", "maren@bramblewood.example", "Autumn workshop wrap-up", "Thanks everyone for a productive two days. Notes are archived.", 35),
        ("Northwind Freight", "tracking@northwind-freight.example", "Delivered: Parcel NW-740219", "Delivered to front desk.", 42),
        ("Tessa Vance", "tessa@bramblewood.example", "Q4 roadmap sign-off", "All items signed off and archived.", 55),
        ("CinderBuild CI", "ci@cinderbuild.example", "[cinderbuild] Release v0.9.4 tagged", "Release artifacts built and checksummed.", 68),
        ("Veridian Account", "security@veridian-labs.example", "New SSH key added to your profile", "A hardware-backed key was registered on your Veridian account.", 90),
    ]
    for idx, (name, addr, subj, body, days_ago) in enumerate(archive_specs):
        t_a = now_ts - days_ago * day
        add(
            "Archive",
            t_a,
            FLAG_SEEN,
            build_raw_message(
                from_addr=fmt_addr(name, addr),
                to_addrs=[user_email],
                subject=subj,
                ts=t_a,
                message_id=f"<hero-archive-{idx}@{addr.split('@')[1]}>",
                content_type='text/plain; charset="utf-8"',
                transfer_encoding="7bit",
                body_bytes=(body + "\r\n").encode("utf-8"),
            ),
        )

    # 20. Sent (~4 more messages, total 5 with thread reply above)
    sent_specs = [
        ("Maren Lindholm", "maren@bramblewood.example", "Re: Q1 workshop dates", "Tuesday morning works best on my calendar.", 2),
        ("Soren Halvorsen", "soren@oakridge-studio.example", "Sensor calibration notes", "Attached my measurements from the test bench.", 5),
        ("Élodie Mercier", "elodie@lumenpress.example", "Re: Préface d'hiver", "Merci Élodie, je relis tout cela demain matin.", 7),
        ("HarborPay Billing", "billing@harborpay.example", "Updated billing contact", "Please keep invoices routed to this address.", 12),
    ]
    for idx, (name, addr, subj, body, days_ago) in enumerate(sent_specs):
        t_s = now_ts - days_ago * day - 2 * hour
        add(
            "Sent",
            t_s,
            FLAG_SEEN,
            build_raw_message(
                from_addr=user_email,
                to_addrs=[fmt_addr(name, addr)],
                subject=subj,
                ts=t_s,
                message_id=f"<hero-sent-{idx}@mail.test>",
                content_type='text/plain; charset="utf-8"',
                transfer_encoding="quoted-printable",
                body_bytes=qp_encode(body + "\n"),
            ),
        )

    # 21. Drafts (2 messages with \Draft \Seen)
    draft_specs = [
        ("tessa@bramblewood.example", "Draft: Agenda for Thursday design review", "1. Sync throughput\n2. Offline queue\n3. Open questions\n", 1),
        ("callum@veridian-labs.example", "Draft: Notes on attachment streaming", "Still collecting measurements from the 3 MB bundle test.\n", 3),
    ]
    for idx, (to_a, subj, body, days_ago) in enumerate(draft_specs):
        t_d = now_ts - days_ago * day
        add(
            "Drafts",
            t_d,
            FLAG_SEEN | FLAG_DRAFT,
            build_raw_message(
                from_addr=user_email,
                to_addrs=[to_a],
                subject=subj,
                ts=t_d,
                message_id=f"<hero-draft-{idx}@mail.test>",
                content_type='text/plain; charset="utf-8"',
                transfer_encoding="7bit",
                body_bytes=body.replace("\n", "\r\n").encode("utf-8"),
            ),
        )

    # 22. Junk (2 messages)
    junk_specs = [
        ("Prize Desk", "winner@lucky-clover-promo.example", "Unclaimed prize voucher awaiting confirmation", "Click here to claim your fictional sample prize voucher.", 2),
        ("Bulk Leads", "growth@hyper-funnel-ads.example", "10x your fictional widgets overnight", "Unsubscribe link omitted on purpose for spam folder testing.", 5),
    ]
    for idx, (name, addr, subj, body, days_ago) in enumerate(junk_specs):
        t_j = now_ts - days_ago * day
        add(
            "Junk",
            t_j,
            0,
            build_raw_message(
                from_addr=fmt_addr(name, addr),
                to_addrs=[user_email],
                subject=subj,
                ts=t_j,
                message_id=f"<hero-junk-{idx}@{addr.split('@')[1]}>",
                content_type='text/plain; charset="utf-8"',
                transfer_encoding="7bit",
                body_bytes=(body + "\r\n").encode("utf-8"),
            ),
        )

    # 23. Trash (2 messages)
    trash_specs = [
        ("Solstice Gear Co-op", "offers@solstice-coop.example", "Expired flash sale notice", "This fictional sale has already ended.", 9),
        ("CinderBuild CI", "ci@cinderbuild.example", "[cinderbuild] Canceled: draft-pr #1401", "Run canceled because a newer commit was pushed.", 15),
    ]
    for idx, (name, addr, subj, body, days_ago) in enumerate(trash_specs):
        t_tr = now_ts - days_ago * day
        add(
            "Trash",
            t_tr,
            FLAG_SEEN,
            build_raw_message(
                from_addr=fmt_addr(name, addr),
                to_addrs=[user_email],
                subject=subj,
                ts=t_tr,
                message_id=f"<hero-trash-{idx}@{addr.split('@')[1]}>",
                content_type='text/plain; charset="utf-8"',
                transfer_encoding="7bit",
                body_bytes=(body + "\r\n").encode("utf-8"),
            ),
        )

    return items


# ---------------------------------------------------------------------------
# Ultra-compact deterministic bulk message generator (for --mail 20000)
# ---------------------------------------------------------------------------

_BULK_SENDERS: tuple[tuple[str, str, str], ...] = (
    ("Maren Lindholm", "maren", "bramblewood.example"),
    ("Soren Halvorsen", "soren", "oakridge-studio.example"),
    ("Priya Sundaram", "priya", "oakridge-studio.example"),
    ("Devon Okafor", "devon", "oakridge-studio.example"),
    ("Tessa Vance", "tessa", "bramblewood.example"),
    ("Nadia Benali", "nadia", "bramblewood.example"),
    ("Kenji Watanabe", "kenji", "kestrel-ops.example"),
    ("Tomasz Kowalski", "tomasz", "kestrel-ops.example"),
    ("Callum Reid", "callum", "veridian-labs.example"),
    ("Omar Farooq", "omar", "veridian-labs.example"),
    ("Amara Osei", "amara", "oakridge-studio.example"),
    ("Clara Lindqvist", "clara", "bramblewood.example"),
    ("Rohan Kulkarni", "rohan", "oakridge-studio.example"),
    ("Mei-Ling Zhou", "meiling", "lumenpress.example"),
    ("Hana Lind", "hana", "bramblewood.example"),
    ("HarborPay Billing", "billing", "harborpay.example"),
    ("Northwind Freight", "tracking", "northwind-freight.example"),
    ("Lumenpress Books", "receipts", "lumenpress.example"),
    ("CinderBuild CI", "ci", "cinderbuild.example"),
    ("The Weekly Kettle", "dispatch", "kettle-notes.example"),
    ("Fieldwork Digest", "editor", "fieldwork.example"),
    ("Solstice Gear Co-op", "offers", "solstice-coop.example"),
    ("Veridian Account", "security", "veridian-labs.example"),
    ("Tamarind Cloud", "alerts", "tamarind-cloud.example"),
)

_BULK_SUBJECTS: tuple[str, ...] = (
    "Weekly sync notes for Cedar River",
    "Updated timeline for field bench testing",
    "Invoice statement for studio supplies",
    "Delivery confirmation for workshop parcel",
    "Order receipt from Lumenpress Books",
    "Build summary for aplos-core nightly",
    "Question about calibration readings",
    "Digest: Engineering notes and essays",
    "Follow-up on hardware enclosure tolerances",
    "Quarterly maintenance schedule review",
    "Draft agenda for Tuesday standup",
    "Release checklist status update",
    "New comment on pull request review",
    "Backup verification report",
    "Shipping notice for replacement cables",
    "Meeting notes: Mobile sync architecture",
)

_BULK_BODIES: tuple[bytes, ...] = (
    b"Hi,\r\n\r\nSharing a quick update from today's run on the Cedar River test bench. Everything stayed within expected margins.\r\n\r\nBest regards,\r\nTeam\r\n",
    b"Hello,\r\n\r\nCould you review the attached summary before tomorrow afternoon? Let me know if anything needs adjustment.\r\n\r\nThanks!\r\n",
    b"Automated notice:\r\n\r\nThe scheduled job completed with zero warnings. Summary metrics are archived for your review.\r\n",
    b"Receipt confirmation:\r\n\r\nYour studio supply order has been processed and logged under the standard project code.\r\n",
    b"Hi there,\r\n\r\nFollowing up on our earlier conversation regarding sync checkpoints and idle keepalive intervals.\r\n\r\nCheers,\r\n",
    b"Fieldwork update:\r\n\r\nSensor node 7 reported clean readings across all 24 hours. Battery voltage remained steady at 3.84V.\r\n",
    b"Weekly digest:\r\n\r\nThree short articles on durable hardware, calm interfaces, and deterministic testing.\r\n",
    b"Reminder:\r\n\r\nPlease confirm your attendance for the upcoming workshop review session by end of day.\r\n",
)

_BULK_HTML_PREFIX = (
    b'<!DOCTYPE html><html><body style="margin:0;padding:16px;background:#f3f5f8;font-family:sans-serif;color:#1b2430;">'
    b'<table width="600" style="background:#ffffff;border:1px solid #dfe5ec;border-radius:6px;padding:20px;"><tr><td>'
)
_BULK_HTML_SUFFIX = b"</td></tr></table></body></html>\r\n"


def bulk_meta(gen_id: int, ts: int, user_email: str) -> dict[str, Any]:
    """Fast metadata lookup for a deterministic bulk message (no full body alloc)."""
    is_sent = (gen_id & 7) == 5
    s_name, s_local, s_dom = _BULK_SENDERS[gen_id % len(_BULK_SENDERS)]
    subj_base = _BULK_SUBJECTS[(gen_id * 7 + 3) % len(_BULK_SUBJECTS)]
    subject = f"{subj_base} #{gen_id + 1}"
    if is_sent:
        u_local, _, u_dom = user_email.partition("@")
        from_tuple = (None, u_local, u_dom or "mail.test")
        to_tuple = (s_name, s_local, s_dom)
        from_hdr = user_email
        to_hdr = f"{s_name} <{s_local}@{s_dom}>"
        msg_id = f"<bulk-{gen_id}@mail.test>"
    else:
        u_local, _, u_dom = user_email.partition("@")
        from_tuple = (s_name, s_local, s_dom)
        to_tuple = (None, u_local, u_dom or "mail.test")
        from_hdr = f"{s_name} <{s_local}@{s_dom}>"
        to_hdr = user_email
        msg_id = f"<bulk-{gen_id}@{s_dom}>"

    date_str = fmt_rfc5322_date(ts)
    is_multipart = (gen_id % 3) == 0
    plain = _BULK_BODIES[(gen_id * 5 + 1) % len(_BULK_BODIES)]
    return {
        "from_tuple": from_tuple,
        "to_tuple": to_tuple,
        "from_hdr": from_hdr,
        "to_hdr": to_hdr,
        "subject": subject,
        "date_str": date_str,
        "message_id": msg_id,
        "is_multipart": is_multipart,
        "plain": plain,
        "boundary": f"b-aplos-bulk-{gen_id}" if is_multipart else None,
    }


def build_bulk_parts(gen_id: int, ts: int, user_email: str) -> tuple[bytes, bytes, bytes | None, bytes | None, str | None]:
    """Return (header_bytes, text_body_bytes, part1_bytes, part2_html_bytes, boundary) for a bulk msg.

    Guarantees header_bytes + text_body_bytes == full raw RFC 5322 message.
    """
    m = bulk_meta(gen_id, ts, user_email)
    plain: bytes = m["plain"]
    if not m["is_multipart"]:
        hdr = (
            f"From: {m['from_hdr']}\r\n"
            f"To: {m['to_hdr']}\r\n"
            f"Subject: {m['subject']}\r\n"
            f"Date: {m['date_str']}\r\n"
            f"Message-ID: {m['message_id']}\r\n"
            "MIME-Version: 1.0\r\n"
            'Content-Type: text/plain; charset="utf-8"\r\n'
            "Content-Transfer-Encoding: 7bit\r\n\r\n"
        ).encode("utf-8")
        return hdr, plain, plain, None, None

    boundary: str = m["boundary"]
    b_bytes = boundary.encode("ascii")
    html_body = (
        _BULK_HTML_PREFIX
        + f"<h3 style=\"margin:0 0 10px 0;\">{m['subject']}</h3><p>".encode("utf-8")
        + plain.replace(b"\r\n\r\n", b"</p><p>").replace(b"\r\n", b" ")
        + b"</p>"
        + _BULK_HTML_SUFFIX
    )
    p1_mime = b'Content-Type: text/plain; charset="utf-8"\r\nContent-Transfer-Encoding: 7bit\r\n\r\n'
    p2_mime = b'Content-Type: text/html; charset="utf-8"\r\nContent-Transfer-Encoding: 7bit\r\n\r\n'
    body = (
        b"--" + b_bytes + b"\r\n"
        + p1_mime + plain
        + b"--" + b_bytes + b"\r\n"
        + p2_mime + html_body
        + b"--" + b_bytes + b"--\r\n"
    )
    hdr = (
        f"From: {m['from_hdr']}\r\n"
        f"To: {m['to_hdr']}\r\n"
        f"Subject: {m['subject']}\r\n"
        f"Date: {m['date_str']}\r\n"
        f"Message-ID: {m['message_id']}\r\n"
        "MIME-Version: 1.0\r\n"
        f'Content-Type: multipart/alternative; boundary="{boundary}"\r\n\r\n'
    ).encode("utf-8")
    return hdr, body, plain, html_body, boundary


def bulk_rfc822_size(gen_id: int, ts: int, user_email: str) -> int:
    """Exact RFC822.SIZE of bulk message without building the multipart body."""
    m = bulk_meta(gen_id, ts, user_email)
    plain_len = len(m["plain"])
    # Fixed header parts length
    common_hdr_len = (
        6 + len(m["from_hdr"]) + 2
        + 4 + len(m["to_hdr"]) + 2
        + 9 + len(m["subject"]) + 2
        + 6 + len(m["date_str"]) + 2
        + 12 + len(m["message_id"]) + 2
        + 19  # MIME-Version: 1.0\r\n
    )
    if not m["is_multipart"]:
        # Content-Type: text/plain; charset="utf-8"\r\nContent-Transfer-Encoding: 7bit\r\n\r\n
        return common_hdr_len + 43 + 35 + plain_len
    # Exact match with build_bulk_parts
    hdr, body, _, _, _ = build_bulk_parts(gen_id, ts, user_email)
    return len(hdr) + len(body)


def generate_seed_items(
    mode: str | int = "small",
    *,
    user_email: str = "alex@mail.test",
    now_ts: int | None = None,
    seed: int = DEFAULT_SEED,
) -> list[SeededItem]:
    """Generate deterministic seeded items for a user mailbox.

    ``mode`` may be ``"small"`` (~61 messages), ``"20000"`` (20,000 messages over
    3 years), or any positive integer string/int.
    """
    if now_ts is None:
        now_ts = int(time.time())
    hero = _build_hero_items(now_ts, user_email)

    if isinstance(mode, str):
        if mode.lower() == "small":
            target_count = len(hero)
        else:
            target_count = int(mode)
    else:
        target_count = int(mode)

    if target_count <= len(hero):
        return hero[:target_count]

    bulk_needed = target_count - len(hero)
    rng = random.Random(seed)
    three_years = 3 * 365 * 86400
    # Spread bulk messages smoothly from 3 years ago up to ~1 day ago
    start_ts = now_ts - three_years
    span = three_years - 86400

    bulk_items: list[SeededItem] = []
    # Folder distribution for bulk messages:
    # ~18% INBOX, ~62% Archive, ~12.5% Sent, ~3.5% Junk, ~3.5% Trash, ~0.5% Drafts
    for i in range(bulk_needed):
        # Monotonic ascending base timestamp + slight deterministic jitter so UIDs correlate naturally with age
        base_ts = start_ts + int((i / max(bulk_needed, 1)) * span)
        ts = base_ts + rng.randint(-1800, 1800)
        if ts >= now_ts - 3600:
            ts = now_ts - 3600 - rng.randint(1, 3600)

        is_sent = (i & 7) == 5
        if is_sent:
            folder = "Sent"
            flags = FLAG_SEEN
        else:
            r = rng.randrange(1000)
            if r < 200:
                folder = "INBOX"
                # Older inbox mail is mostly read; recent few percent unread/flagged
                age_frac = (now_ts - ts) / three_years
                if age_frac < 0.05 and rng.randrange(10) < 3:
                    flags = 0
                else:
                    flags = FLAG_SEEN
                if rng.randrange(40) == 0:
                    flags |= FLAG_FLAGGED
            elif r < 915:
                folder = "Archive"
                flags = FLAG_SEEN | (FLAG_FLAGGED if rng.randrange(80) == 0 else 0)
            elif r < 955:
                folder = "Junk"
                flags = 0 if rng.randrange(3) == 0 else FLAG_SEEN
            elif r < 995:
                folder = "Trash"
                flags = FLAG_SEEN
            else:
                folder = "Drafts"
                flags = FLAG_SEEN | FLAG_DRAFT

        bulk_items.append(SeededItem(folder=folder, ts=ts, flags=flags, raw=i))

    # Return bulk (older) first, then hero (newest), so higher UIDs are newer!
    # Sort hero chronologically ascending so newest hero message has the highest UID.
    hero.sort(key=lambda item: item.ts)
    return bulk_items + hero
