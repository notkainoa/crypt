//! Printing a conversation: one page style and one header for every message, whichever path
//! prints it (the Mac's print panel, `native::print`, or the browser here, where there's no
//! panel: headless runs and other systems). The subject once at the top; then each message with
//! From, To, Cc and Date (the clock's `print_date`) over its body: formatted mail through
//! the HTML renderer's safe export without its own header, plain text as written, and a line of
//! its files' names and sizes. As on screen: a folded message prints as one line (sender, date,
//! its start) unless the person chose "Print all messages". A header is kept with the lines
//! after it, and pages have margins of their own. Pictures the person showed print from the
//! copies already downloaded, set into the page (http: ones too); nothing is loaded to print.
//! The browser page runs no script but its print call (a nonce in its content policy) and is
//! deleted when the app quits.

use crate::html::Html;
use crate::mail::Mail;
use inbox_api::{ReaderMessage, TextState};

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The printout's style, for both paths.
pub const STYLE: &str = "@page{margin:18mm 16mm}\
:root{color-scheme:light}\
body{margin:0;background:#fff;color:#1d1d1f;font:13px/1.45 -apple-system,BlinkMacSystemFont,'Segoe UI',Helvetica,Arial,sans-serif}\
h1.subject{font-size:19px;line-height:1.3;font-weight:600;margin:0 0 14px}\
section.msg{margin:0 0 20px}\
body>section.msg:last-child,body>section.msg:last-child>table.head:last-child,body>section.msg:last-child>div.text:last-child,body>section.msg:last-child>p.files,body>section.msg:last-child>p.note:last-child{margin-bottom:0}\
table.head{border-collapse:collapse;font:inherit;color:inherit;margin:0 0 12px;break-inside:avoid;break-after:avoid;page-break-after:avoid}\
table.head td{padding:1px 0;vertical-align:top}\
table.head td.k{color:#6e6e73;padding:1px 14px 1px 0;white-space:nowrap}\
table.head + *{break-before:avoid}\
div.text{white-space:pre-wrap;overflow-wrap:anywhere}\
p.note{color:#6e6e73;margin:8px 0 0}\
p.files{color:#424245;margin:10px 0 0;font-size:12px}\
div.folded{padding:6px 0;color:#424245;border-top:1px solid #e5e5ea;break-inside:avoid;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}\
section.msg + section.msg{border-top:1px solid #d2d2d7;padding-top:14px}\
@media print{a[data-p]::after{content:\" (\" attr(data-p) \")\";color:#6e6e73;font-size:11px;overflow-wrap:anywhere}}";

fn person(name: &str, address: Option<&str>) -> String {
    match (name.trim(), address) {
        ("", Some(a)) => a.to_owned(),
        (n, Some(a)) if !n.eq_ignore_ascii_case(a) => format!("{n} <{a}>"),
        (_, Some(a)) => a.to_owned(),
        (n, None) => n.to_owned(),
    }
}

/// The date every printed header says: the clock's `print_date` ("Wednesday 25 November 2026 at
/// 9:24 PM", in the region's order and on the person's clock).
pub fn date(mail: &Mail, t: i64) -> String {
    mail.clock().print_date(t)
}

/// One message's header: From, To, Cc and Date.
pub fn head(mail: &Mail, m: &ReaderMessage) -> String {
    let h = &m.header;
    let to = h.to.iter().map(|p| person(&p.name, p.address.as_deref())).collect::<Vec<_>>().join(", ");
    let cc = h.cc.iter().map(|p| person(&p.name, p.address.as_deref())).collect::<Vec<_>>().join(", ");
    let mut out = String::from("<table class=\"head\">");
    for (k, v) in [("From", person(&h.from.name, h.from.address.as_deref())), ("To", to), ("Cc", cc), ("Date", date(mail, h.date))] {
        if !v.trim().is_empty() {
            out.push_str(&format!("<tr><td class=\"k\">{k}</td><td>{}</td></tr>", esc(&v)));
        }
    }
    out.push_str("</table>");
    out
}

/// A plain message's text as written (its start, and why, when it isn't downloaded).
pub fn plain_body(m: &ReaderMessage) -> String {
    let h = &m.header;
    match (&m.text, &h.text) {
        // A long one's start is all the reader holds: the page says where it stopped.
        (_, Some(t)) if crate::compose::cut_here(m) => format!("<div class=\"text\">{}</div><p class=\"note\">The rest of this message is too long to print here.</p>", esc(t.trim_end())),
        (_, Some(t)) => format!("<div class=\"text\">{}</div>", esc(t.trim_end())),
        (TextState::NoText, None) if h.preview.trim().is_empty() => "<p class=\"note\">This message has no text.</p>".to_owned(),
        _ => format!("<div class=\"text\">{}</div><p class=\"note\">Only the start of this message could be downloaded.</p>", esc(h.preview.trim_end())),
    }
}

/// A folded message, as the reader shows it: one line, its sender, date and beginning.
pub fn folded(mail: &Mail, m: &ReaderMessage) -> String {
    let h = &m.header;
    let who = if h.from.name.trim().is_empty() { h.from.address.clone().unwrap_or_default() } else { h.from.name.clone() };
    format!("<div class=\"folded\"><b>{}</b> · {} · {}</div>", esc(&who), esc(&date(mail, h.date)), esc(h.preview.trim()))
}

/// A message's files under its text: their names as the sender wrote them and sizes.
pub fn files(m: &ReaderMessage) -> String {
    let names: Vec<String> = m.header.attachments.iter().filter(|a| !a.inline).map(|a| format!("{} ({})", crate::parts::thread::file_name(&a.name, a.original_name.as_deref()), crate::parts::thread::file_size(a.size))).collect();
    match names.len() {
        0 => String::new(),
        1 => format!("<p class=\"files\">File: {}</p>", esc(&names[0])),
        _ => format!("<p class=\"files\">Files: {}</p>", esc(&names.join(", "))),
    }
}

/// The CSP every printout has: nothing loads (pictures are set into the page).
pub const CSP_BASE: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'";

/// Where a link goes, short enough to print after it: its host and the start of its path, the
/// query dropped ("links.printify.com/u/click…"), so a tracking address doesn't fill a page.
fn short_address(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let (place, cut) = match rest.find(['?', '#']) {
        Some(i) => (&rest[..i], true),
        None => (rest, false),
    };
    let place = place.trim_end_matches('/');
    if place.chars().count() > 34 {
        let end = place.char_indices().nth(34).map_or(place.len(), |(i, _)| i);
        format!("{}…", &place[..end])
    } else if cut {
        format!("{place}…")
    } else {
        place.to_owned()
    }
}

/// Each http(s) link of a printed body gets its short address (`data-p`, printed after it), unless
/// its words already name where it goes. Tags are read with their quotes (a `>` inside a title
/// doesn't end one), `<a` before any space, its `href` as its own attribute, entities decoded.
fn print_links(body: &str) -> String {
    let lower = body.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut out = String::with_capacity(body.len() + 256);
    let mut at = 0;
    let mut from = 0;
    while let Some(rel) = lower[from..].find("<a") {
        let start = from + rel;
        from = start + 2;
        if !bytes.get(start + 2).is_some_and(|b| b.is_ascii_whitespace()) {
            continue;
        }
        // The tag's end: the first '>' outside a quoted value (a quote opens one only after '=').
        let mut quote = 0u8;
        let mut after_eq = false;
        let mut end = None;
        for (k, &b) in bytes.iter().enumerate().skip(start + 2) {
            match (quote, b) {
                (0, b'"' | b'\'') if after_eq => quote = b,
                (q, b) if q != 0 && b == q => quote = 0,
                (0, b'>') => {
                    end = Some(k);
                    break;
                }
                _ => {}
            }
            if quote == 0 {
                if b == b'=' {
                    after_eq = true;
                } else if !b.is_ascii_whitespace() {
                    after_eq = false;
                }
            } else {
                after_eq = false;
            }
        }
        // No end: not a tag after all (text, a comment); the scan goes on past it.
        let Some(end) = end else { continue };
        let href = attribute(&body[start + 2..end], "href").map(|h| decode(&h));
        out.push_str(&body[at..end]);
        at = end;
        from = end;
        let Some(href) = href.filter(|h| { let l = h.trim_start().to_ascii_lowercase(); l.starts_with("http://") || l.starts_with("https://") }) else { continue };
        let close = lower[end..].find("</a>").map_or(lower.len(), |c| end + c);
        let words = &lower[end + 1..close.max(end + 1)];
        let host = href.trim().split_once("://").map_or("", |(_, r)| r).split(['/', '?', '#']).next().unwrap_or("").trim_start_matches("www.").to_ascii_lowercase();
        if host.is_empty() || !words.contains(&host) {
            out.push_str(&format!(" data-p=\"{}\"", esc(&short_address(href.trim()))));
        }
    }
    out.push_str(&body[at..]);
    out
}

/// An attribute's value in a tag's inside (quoted, single-quoted or bare), its name matched whole.
fn attribute(inside: &str, name: &str) -> Option<String> {
    let b = inside.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        let n0 = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'=' && b[i] != b'>' {
            i += 1;
        }
        let attr = &inside[n0..i];
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = None;
        if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                let v0 = i + 1;
                i = v0;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                value = Some(inside[v0..i].to_owned());
                i += 1;
            } else {
                let v0 = i;
                while i < b.len() && !b[i].is_ascii_whitespace() {
                    i += 1;
                }
                value = Some(inside[v0..i].to_owned());
            }
        }
        if attr.eq_ignore_ascii_case(name) {
            return value;
        }
        if attr.is_empty() && value.is_none() {
            i += 1;
        }
    }
    None
}

/// The few entities an address carries in HTML.
fn decode(s: &str) -> String {
    s.replace("&amp;", "&").replace("&#x2F;", "/").replace("&#x2f;", "/").replace("&#47;", "/").replace("&quot;", "\"").replace("&#38;", "&").replace("&#x26;", "&")
}

/// "22 pictures weren't shown in Inbox, so they aren't printed.": under a formatted message whose
/// pictures the person never showed (none load to print).
pub fn pictures_note(html: &Html, mail: &Mail, id: &str) -> String {
    match html.pictures_left_out(mail, id) {
        0 => String::new(),
        1 => "<p class=\"note\">1 picture wasn't shown in Aplos Mail, so it isn't printed.</p>".to_owned(),
        n => format!("<p class=\"note\">{n} pictures weren't shown in Aplos Mail, so they aren't printed.</p>"),
    }
}

/// A formatted export's body and its styles (from its head), for setting under a header.
pub fn split_doc(doc: &str) -> (String, String) {
    let lower = doc.to_ascii_lowercase();
    let start = lower.find("<body").and_then(|b| lower[b..].find('>').map(|e| b + e + 1)).unwrap_or(0);
    let end = lower.rfind("</body>").unwrap_or(doc.len());
    let mut styles = String::new();
    let mut at = 0;
    while let Some(s) = lower[at..start.max(at)].find("<style") {
        let s = at + s;
        let Some(e) = lower[s..].find("</style>") else { break };
        styles.push_str(&doc[s..s + e + 8]);
        at = s + e + 8;
    }
    (print_links(&doc[start..end.max(start)]), styles)
}

/// A whole printable document around `body` (sections), with the print style and `styles`
/// from formatted exports, and `script` (the browser's print call, on load) in its head, so the
/// body ends with the last message.
pub fn document(title: &str, body: &str, styles: &str, csp: &str, script: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\n<title>{}</title>\n<style>{STYLE}</style>\n{styles}{script}</head><body>{body}</body></html>",
        esc(title)
    )
}

/// The open conversation as a printable page for the browser, or None when there's none.
pub fn page(mail: &Mail, html: &Html, nonce: &str) -> Option<String> {
    let page = mail.reader().page.as_ref()?;
    let title = crate::words::subject(&page.title);
    let mut styles = String::new();
    let mut body = format!("<h1 class=\"subject\">{}</h1>{}", esc(&title), scope(page, mail.printing_all()));
    for (i, m) in page.messages.iter().enumerate() {
        // One message at a time: one that can't be printed says so, and the rest print (shield).
        let id = &m.header.id;
        let made = crate::mail::shield::failed(id).is_none().then(|| crate::mail::shield::run(id, "print", || {
            crate::mail::shield::inject("print", &m.header.preview);
            if !mail.prints_in_full(page, i) {
                return (folded(mail, m), String::new());
            }
            let mut part = String::from("<section class=\"msg\">");
            let mut style = String::new();
            part.push_str(&head(mail, m));
            let formatted = mail.html_body(id).is_some() && !mail.is_plain(id);
            match formatted.then(|| html.export_printable(mail, id)).flatten() {
                Some(doc) => {
                    let (b, s) = split_doc(&doc);
                    style = s;
                    part.push_str(&b);
                    part.push_str(&pictures_note(html, mail, id));
                }
                None => part.push_str(&plain_body(m)),
            }
            part.push_str(&files(m));
            part.push_str("</section>");
            (part, style)
        })).flatten();
        match made {
            Some((part, style)) => {
                body.push_str(&part);
                styles.push_str(&style);
            }
            None => body.push_str("<section class=\"msg\"><p class=\"body\">This message couldn't be shown.</p></section>"),
        }
    }
    // In the browser the page that made this one prints it (web::print).
    if cfg!(target_arch = "wasm32") {
        return Some(document(&title, &body, &styles, CSP_BASE, ""));
    }
    let csp = format!("{CSP_BASE}; script-src 'nonce-{nonce}'");
    let script = format!("<script nonce=\"{nonce}\">window.addEventListener('load',function(){{window.print()}})</script>");
    Some(document(&title, &body, &styles, &csp, &script))
}

/// What a printout of part of a conversation holds, under its subject (6N2): "The newest 50 of
/// 259 messages." Nothing when it holds them all.
/// Print All that couldn't bring every one in says so instead.
pub fn scope(page: &inbox_api::ReaderPage, all: bool) -> String {
    use crate::parts::thread::thousands;
    let (n, total) = (page.messages.len(), page.total);
    if total <= n {
        return String::new();
    }
    if all {
        return format!("<p class=\"note\">{} of {} messages: the others couldn't be brought in.</p>", thousands(n), thousands(total));
    }
    format!("<p class=\"note\">The newest {} of {} messages. Print All Messages… prints every one.</p>", thousands(n), thousands(total))
}

/// Bytes as base64, for pictures set into a printout.
pub fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { A[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { A[n as usize & 63] as char } else { '=' });
    }
    out
}

/// A picture's type from its first bytes, for its data: address.
pub fn picture_type(b: &[u8]) -> &'static str {
    if b.starts_with(b"\x89PNG") {
        "image/png"
    } else if b.starts_with(&[0xff, 0xd8]) {
        "image/jpeg"
    } else if b.starts_with(b"GIF8") {
        "image/gif"
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printed_policy_names_no_fonts() {
        let page = document("Hello", "<p>Body</p>", "", CSP_BASE, "");
        assert!(page.contains("Content-Security-Policy"));
        assert!(!page.contains("font-src"));
    }
}
