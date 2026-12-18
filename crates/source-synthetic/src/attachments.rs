//! Real downloadable bytes for synthetic attachments: embedded JPEGs plus deterministic
//! in-memory PDF 1.4, CSV, and RFC 5545 ICS files.
use inbox_core::model as m;

/// The demo's embedded photos: filename, MIME type, and JPEG bytes.
const PHOTOS: [(&str, &str, &[u8]); 4] = [
    ("IMG_2041.jpeg", "image/jpeg", include_bytes!("../photos/shopfront.jpg")),
    ("IMG_2042.jpeg", "image/jpeg", include_bytes!("../photos/bracket.jpg")),
    ("IMG_2043.jpeg", "image/jpeg", include_bytes!("../photos/oldsign.jpg")),
    ("IMG_2047.jpeg", "image/jpeg", include_bytes!("../photos/dusk.jpg")),
];

pub(crate) fn photo(name: &str) -> Option<(&'static str, &'static [u8])> {
    PHOTOS.iter().find(|(n, ..)| *n == name).map(|(_, mime, bytes)| (*mime, *bytes))
}

/// Returns `(mime, bytes)` when this attachment has real downloadable bytes.
pub(crate) fn materialize(name: &str, thread: &m::Thread, msg: &m::Message) -> Option<(&'static str, Vec<u8>)> {
    if let Some((mime, bytes)) = photo(name) {
        return Some((mime, bytes.to_vec()));
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".pdf") {
        return Some(("application/pdf", build_pdf(name, thread, msg)));
    }
    if lower.ends_with(".csv") {
        return Some(("text/csv", build_csv(name)));
    }
    if lower.ends_with(".ics") {
        return Some(("text/calendar", build_ics(thread, msg)));
    }
    None
}

/// Escapes a string for a PDF literal string `(...)`.
fn pdf_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            '€' => out.push_str("EUR "),
            '£' => out.push_str("GBP "),
            '¥' => out.push_str("JPY "),
            '—' | '–' => out.push('-'),
            '’' | '‘' => out.push('\''),
            '“' | '”' => out.push('"'),
            '·' | '•' => out.push('*'),
            _ => out.push(' '),
        }
    }
    out
}

/// Builds a standards-compliant minimal single-page PDF 1.4 document with valid xref offsets.
fn build_pdf(name: &str, thread: &m::Thread, msg: &m::Message) -> Vec<u8> {
    let (title, lines): (&str, Vec<String>) = match name {
        "INV-2026-0941.pdf" => (
            "Stratus Cloud - Invoice #INV-2026-0941",
            vec![
                "Bill To: Fieldnote Inc. (jordan@fieldnote.example)".into(),
                "Invoice Number: INV-2026-0941".into(),
                "Status: UNPAID - Due in 3 days".into(),
                "--------------------------------------------------".into(),
                "Production Kubernetes Nodes (us-west, eu-west)   $2,480.00".into(),
                "S3 Replica & Snapshot Storage (4.8 TB)             $940.00".into(),
                "--------------------------------------------------".into(),
                "Total Amount Due:                                $3,420.00".into(),
                "Pay online: https://pay.stratuscloud.example/inv/2026-0941".into(),
            ],
        ),
        "Receipt-2941-8803.pdf" => (
            "Groq Cloud - Paid Receipt #2941-8803",
            vec![
                "Customer: Fieldnote Inc. (jordan@fieldnote.example)".into(),
                "Receipt Number: #2941-8803".into(),
                "Status: PAID (Visa ending 4821)".into(),
                "--------------------------------------------------".into(),
                "Inference API Tokens (185M triage tokens)          $412.50".into(),
                "--------------------------------------------------".into(),
                "Total Paid:                                        $412.50".into(),
                "Balance Due:                                         $0.00".into(),
            ],
        ),
        "Brandt-Cycles-SOW.pdf" => (
            "Ellis Studio - Statement of Work (Brandt Cycles)",
            vec![
                "Client: Theo Brandt (theo@brandtcycles.example)".into(),
                "Project: Website Redesign & Repair-Booking Flow".into(),
                "Scope: Opening hours, service price table, booking calendar".into(),
                "--------------------------------------------------".into(),
                "Design & Static Build                             GBP 1,900".into(),
                "Repair Booking Integration                          GBP 900".into(),
                "--------------------------------------------------".into(),
                "Total Fee: GBP 2,800 (GBP 1,400 deposit upon signature)".into(),
                "Target Launch: February 10".into(),
            ],
        ),
        _ => {
            let mut body_lines: Vec<String> = msg
                .text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(10)
                .map(|l| l.chars().take(78).collect())
                .collect();
            if body_lines.is_empty() {
                body_lines.push(format!("Attachment: {name}"));
            }
            (thread.subject.as_str(), body_lines)
        }
    };

    let mut stream = String::new();
    stream.push_str("BT\n/F1 14 Tf\n54 740 Td\n");
    stream.push_str(&format!("({}) Tj\n", pdf_escape(title)));
    stream.push_str("/F1 10 Tf\n0 -24 Td\n");
    for line in &lines {
        stream.push_str(&format!("({}) Tj\n0 -16 Td\n", pdf_escape(line)));
    }
    stream.push_str("ET\n");

    let mut pdf = Vec::with_capacity(1024);
    pdf.extend_from_slice(b"%PDF-1.4\n");

    let mut offsets: Vec<usize> = Vec::with_capacity(5);
    let objects: [String; 5] = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".into(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".into(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>\nendobj\n".into(),
        "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".into(),
        format!(
            "5 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n",
            stream.len(),
            stream
        ),
    ];

    for obj in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(obj.as_bytes());
    }

    let xref_pos = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

fn build_csv(name: &str) -> Vec<u8> {
    let text = match name {
        "Q3-Cloud-Budget-v3.csv" => "\
Vendor,Category,Dec_Actual_USD,Option_B_Cap_USD,Notes\n\
Stratus Cloud,Compute & Storage,3420.00,2820.00,After $600 committed-use credit\n\
Groq Cloud,AI Triage Inference,412.50,850.00,185M tokens (<$1.35/user/mo)\n\
Databench Telemetry,Observability,640.00,750.00,Visa 4821 billing update\n\
Linear Plus,Engineering Tools,192.00,380.00,16 seats x $12/mo\n\
TOTAL,All Cloud & AI,4664.50,4800.00,Option B approved cap\n",
        "sync-latency-october.csv" => "\
Week,P50_ms,P95_ms,Offline_Replays,Notes\n\
2026-W40,2100,9200,142,Before upload batching\n\
2026-W41,1850,9100,158,Partial rollout\n\
2026-W42,1450,8950,164,Batching enabled at 50\n\
2026-W43,1400,8900,171,Long-offline tail remains\n",
        _ => "Item,Value,Notes\nSample,100,Synthetic demo table\n",
    };
    text.as_bytes().to_vec()
}

/// Formats UTC epoch milliseconds as an RFC 5545 basic UTC timestamp (`YYYYMMDDTHHMMSSZ`).
fn ics_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3600;
    let minute = (sod % 3600) / 60;
    let second = sod % 60;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}T{hour:02}{minute:02}{second:02}Z")
}

fn build_ics(thread: &m::Thread, msg: &m::Message) -> Vec<u8> {
    let (title, start_ms, end_ms, location) = match &msg.invite {
        Some(inv) => (inv.title.as_str(), inv.start_ms, inv.end_ms, inv.location.as_str()),
        None => (thread.subject.as_str(), msg.date_ms + 86_400_000, msg.date_ms + 90_000_000, "Video call"),
    };
    let attendee = msg
        .to
        .first()
        .map_or("jordan@fieldnote.example", |a| a.email.as_str());
    let text = format!(
        "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
PRODID:-//Aplos Mail//Synthetic Demo//EN\r\n\
METHOD:REQUEST\r\n\
BEGIN:VEVENT\r\n\
UID:{}@fieldnote.example\r\n\
DTSTAMP:{}\r\n\
DTSTART:{}\r\n\
DTEND:{}\r\n\
SUMMARY:{}\r\n\
LOCATION:{}\r\n\
ORGANIZER;CN={}:mailto:{}\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{}\r\n\
STATUS:CONFIRMED\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n",
        msg.id,
        ics_utc(msg.date_ms),
        ics_utc(start_ms),
        ics_utc(end_ms),
        title,
        location,
        msg.from.name,
        msg.from.email,
        attendee,
    );
    text.into_bytes()
}
