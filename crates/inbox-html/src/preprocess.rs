//! HTML email normalization, sanitization, blocked-image alt chips, dark-mode classification,
//! and standalone sanitized HTML export.

use crate::net::{InlinePart, normalize_cid};
use std::collections::HashMap;

/// Structural appearance classification of an HTML email used by DarkModePolicy::Auto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmailAppearance {
    /// No explicit author background or dark-text color overrides; adapts cleanly to light or dark.
    Unstyled,
    /// Declares prefers-color-scheme: dark or color-scheme: ... dark.
    DarkAware,
    /// Explicitly styled with a dark outer background (e.g., dark notification card or dark hero).
    DarkDesigned,
    /// Styled for light backgrounds or sets hardcoded dark text without dark-mode rules.
    LightDesigned,
}

pub(crate) struct PreprocessedHtml {
    pub html: String,
    pub blocked_img_urls: Vec<String>,
    /// The blocked pictures the app's verdict named trackers, by their address's key
    /// (`inbox_domain::url_key`): never handed to the downloader, images shown or not.
    pub tracker_urls: Vec<String>,
    pub expects_text_or_alts: bool,
    pub missing_picture_only: bool,
    /// The services that serve them (the registrable domains of their hosts), each once.
    pub tracker_services: Vec<String>,
    /// The addresses the message's `<a>` tags name, entities decoded once: what the byline counts
    /// a redirector's service from.
    pub link_hrefs: Vec<String>,
}

/// The `>` that ends the tag starting at `start`, as the HTML tokenizer finds it: a quote opens a
/// quoted value only right after `=` (white space allowed between); anywhere else (`</a b=x'>`,
/// `<i c=y'>`) it's part of an unquoted value or a name, and `>` still ends the tag. Reading
/// every quote as a value's start had the string pass skip past tags html5ever builds (round 8's
/// attacker hid tracking pixels that way).
fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    let mut quote: Option<u8> = None;
    let mut after_eq = false;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if (b == b'"' || b == b'\'') && after_eq {
            quote = Some(b);
            after_eq = false;
        } else if b == b'>' {
            return Some(i);
        } else if b == b'=' {
            after_eq = true;
        } else if !b.is_ascii_whitespace() {
            after_eq = false;
        }
        i += 1;
    }
    None
}

/// Where the comment starting at `i` (`<!--`) ends, past its `-->`, as HTML5 reads it: `<!-->` and
/// `<!--->` are whole (empty) comments, and `--!>` also ends one. None when it never ends. It goes no
/// further than that end: a mail of a hundred thousand comments was searched to its own end for each.
pub(crate) fn comment_end(b: &[u8], i: usize) -> Option<usize> {
    let from = i + 4;
    let body = b.get(from..)?;
    if body.starts_with(b">") {
        return Some(from + 1);
    }
    if body.starts_with(b"->") {
        return Some(from + 2);
    }
    (0..body.len()).filter(|&k| body[k] == b'-').find_map(|k| {
        let rest = &body[k..];
        let ends = if rest.starts_with(b"-->") { 3 } else if rest.starts_with(b"--!>") { 4 } else { return None };
        Some(from + k + ends)
    })
}

fn find_closing_tag(s: &str, start: usize, tag: &str) -> Option<(usize, usize)> {
    let pat = format!("</{tag}");
    let rest = &s[start..];
    let mut pos = 0;
    while let Some(rel) = rest[pos..].find('<') {
        let idx = pos + rel;
        if rest.len() >= idx + pat.len()
            // Bytes, not a str slice: idx + pat.len() can fall inside a character ("</ו", a
            // sender's U+FFFD), which panicked (the reader's fuzz, round 16: 72 of 5,000).
            && rest.as_bytes()[idx..idx + pat.len()].eq_ignore_ascii_case(pat.as_bytes())
            && let Some(gt) = rest[idx..].find('>')
        {
            return Some((start + idx, start + idx + gt + 1));
        }
        pos = idx + 1;
    }
    None
}

fn parse_attrs(attr_str: &str) -> Vec<(String, String)> {
    let bytes = attr_str.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let name = attr_str[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let vstart = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let v = attr_str[vstart..i].to_string();
                if i < bytes.len() {
                    i += 1;
                }
                v
            } else {
                let vstart = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                attr_str[vstart..i].to_string()
            }
        } else {
            String::new()
        };
        out.push((name, val));
    }
    out
}

fn attr_val<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// Whether `s` begins with `prefix`, ignoring ASCII case (never slicing inside a character).
fn starts_ci(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix))
}

pub(crate) fn is_remote_url(url: &str) -> bool {
    let t = url.trim();
    starts_ci(t, "http://")
        || starts_ci(t, "https://")
        || t.starts_with("//")
}

pub(crate) fn is_safe_link_url(url: &str) -> bool {
    let t = url.trim();
    starts_ci(t, "https://")
        || starts_ci(t, "http://")
        || starts_ci(t, "mailto:")
        || starts_ci(t, "tel:")
        || crate::guard::reader_link(t)
}

/// A value as a browser reads it in an attribute: its character references decoded once, with
/// HTML's rule for a name written without its semicolon (`&amp;` and `&amp` are `&`, `&ampy` and
/// `&copy=1` are as written), so `&amp;amp;` is `&amp;`.
fn decode_attribute(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while let Some(rest) = value.get(i..) {
        let Some(at) = rest.find('&') else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..at]);
        i += at;
        match character_reference(&value[i..]) {
            Some((text, len)) => {
                out.push_str(&text);
                i += len;
            }
            None => {
                out.push('&');
                i += 1;
            }
        }
    }
    out
}

/// What the character reference at the start of `rest` (an `&`) stands for, and how many bytes it
/// takes; None when it stands for nothing or an attribute leaves it as written.
fn character_reference(rest: &str) -> Option<(String, usize)> {
    let body = rest.strip_prefix('&')?;
    if let Some(number) = body.strip_prefix('#') {
        let (radix, digits) = match number.strip_prefix(['x', 'X']) {
            Some(hex) => (16, hex),
            None => (10, number),
        };
        let end = digits.find(|c: char| c.to_digit(radix).is_none()).unwrap_or(digits.len());
        if end == 0 {
            return None;
        }
        let n = u32::from_str_radix(&digits[..end], radix).unwrap_or(0x11_0000);
        let c = match n {
            0 | 0xD800..=0xDFFF | 0x11_0000.. => '\u{FFFD}',
            0x80..=0x9F => markup5ever::data::C1_REPLACEMENTS[(n - 0x80) as usize].unwrap_or(char::from_u32(n).unwrap_or('\u{FFFD}')),
            _ => char::from_u32(n).unwrap_or('\u{FFFD}'),
        };
        let prefix = body.len() - digits.len();
        let semicolon = usize::from(digits[end..].starts_with(';'));
        return Some((c.to_string(), 1 + prefix + end + semicolon));
    }
    // The longest name html5ever's table knows: the scan stops at the first character that cannot
    // extend one (`&notit;` matches `&not`, then `i` stops it).
    let mut matched: Option<((u32, u32), usize)> = None;
    let mut at = 0;
    while at < body.len() {
        let c = body[at..].chars().next()?;
        at += c.len_utf8();
        match markup5ever::data::NAMED_ENTITIES.get(&body[..at]) {
            Some(&(0, 0)) => {}
            Some(&found) => matched = Some((found, at)),
            None => break,
        }
    }
    let ((first, second), end) = matched?;
    // `&copy=1` and `&ampy` are as written: a name without its semicolon is text again when an
    // attribute goes on with `=` or a letter or digit.
    if !body[..end].ends_with(';') && body[end..].starts_with(|c: char| c == '=' || c.is_ascii_alphanumeric()) {
        return None;
    }
    let mut text = String::with_capacity(8);
    text.push(char::from_u32(first)?);
    if second != 0 {
        text.push(char::from_u32(second)?);
    }
    Some((text, 1 + end))
}

fn decode_basic_entities(s: &str) -> String {
    // Numeric references first (`&#44;`, `&#x2019;`): a picture's description often has them.
    // A description escaped twice (`&amp;#x27;`) reads as its sender meant.
    let once = s.replace("&amp;#", "&#");
    let mut out = String::with_capacity(s.len());
    let mut rest = once.as_str();
    while let Some(at) = rest.find("&#") {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 2..];
        let end = tail[..tail.floor_char_boundary(9)].find(';');
        let ch = end.and_then(|e| {
            let n = &tail[..e];
            let v = match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => n.parse().ok(),
            };
            v.and_then(char::from_u32)
        });
        match (end, ch) {
            (Some(e), Some(c)) => {
                out.push(c);
                rest = &tail[e + 1..];
            }
            _ => {
                out.push_str("&#");
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    // The named references descriptions use most.
    const NAMED: [(&str, &str); 16] = [
        ("&rarr;", "→"), ("&larr;", "←"), ("&mdash;", "—"), ("&ndash;", "–"),
        ("&hellip;", "…"), ("&rsquo;", "’"), ("&lsquo;", "‘"), ("&ldquo;", "“"),
        ("&rdquo;", "”"), ("&copy;", "©"), ("&reg;", "®"), ("&trade;", "™"),
        ("&bull;", "•"), ("&middot;", "·"), ("&times;", "×"), ("&eacute;", "é"),
    ];
    for (k, v) in NAMED {
        if out.contains(k) {
            out = out.replace(k, v);
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

fn escape_html_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Parse a single CSS pixel length declaration from an inline `style` attribute.
fn parse_css_px_decl(style_lower: &str, name: &str) -> Option<u32> {
    let val = style_lower
        .split(';')
        .filter_map(|d| d.split_once(':'))
        .rfind(|(k, _)| k.trim() == name)
        .map(|(_, v)| v.trim().trim_end_matches("!important").trim())?;
    if val.ends_with('%') || val == "auto" || val == "inherit" || val == "initial" {
        return None;
    }
    let raw = val.strip_suffix("px").unwrap_or(val).trim();
    raw.parse::<f32>().ok().filter(|v| *v > 0.0 && v.is_finite()).map(|v| v.round() as u32)
}

/// A blocked picture's place, reserving its exact size and aspect ratio from HTML attributes and
/// CSS so loading images never jumps the layout. Styled quietly in the email's own background
/// (never an opaque white bar), with subtle alt text when room allows.
fn reserved_box(attrs: &[(String, String)], w: u32, h: u32, fixed_css_h: Option<u32>, alt: &str) -> String {
    let style = attr_val(attrs, "style").unwrap_or("").to_ascii_lowercase();
    let decl = |name: &str| {
        style.split(';').filter_map(|d| d.split_once(':')).rfind(|(k, _)| k.trim() == name).map(|(_, v)| v.trim().trim_end_matches("!important").trim().to_owned())
    };
    let align_center = attr_val(attrs, "align").is_some_and(|a| a.trim().eq_ignore_ascii_case("center"));
    // Match the real <img>'s formatting context: only block-level when CSS sets `display: block`.
    // Turning an inline `<img align="center">` into block-level breaks `<img><br>text` inline
    // runs and adds an extra blank line that shifts layout when the real inline <img> loads.
    let block = decl("display").is_some_and(|d| d == "block");
    let css_width = decl("width").filter(|v| !v.is_empty() && v != "auto");
    let is_pct_width = css_width.as_deref().is_some_and(|v| v.ends_with('%'));
    let width = css_width.unwrap_or_else(|| format!("{w}px"));
    let max_width = decl("max-width").filter(|v| !v.is_empty() && v != "none").unwrap_or_else(|| "100%".to_owned());
    let radius = decl("border-radius").unwrap_or_else(|| "3px".to_owned());
    let margin = decl("margin")
        .or_else(|| align_center.then(|| "0 auto".to_owned()))
        .unwrap_or_default();
    let margin_sides: Vec<(&str, String)> = ["margin-top", "margin-right", "margin-bottom", "margin-left"]
        .into_iter()
        .filter_map(|prop| decl(prop).map(|v| (prop, v)))
        .collect();
    let quiet = w >= 32 && h >= 24;
    let line = !alt.is_empty() && h >= 16 && w >= 40;
    let compact = line && !(quiet && h >= 44 && w >= 120);
    // Reserve the exact declared box: if CSS set an explicit pixel height alongside a percentage
    // width (e.g. `width: 100%; height: 180px`), keep that height; otherwise use `aspect-ratio`
    // so fluid narrowing scales height proportionally with zero layout jump.
    let shape = if let Some(fh) = fixed_css_h.filter(|_| is_pct_width) {
        format!("height:{fh}px")
    } else {
        format!("aspect-ratio:{w} / {h}")
    };
    let valign = decl("vertical-align").unwrap_or_else(|| "baseline".to_owned());
    let mut s = format!(
        "<span data-inbox-blocked-img=\"1\" style=\"display:{};box-sizing:border-box !important;width:{width} !important;max-width:{max_width} !important;{shape} !important;vertical-align:{valign};overflow:hidden;border-radius:{radius};",
        if block { "flex" } else { "inline-flex" }
    );
    if !margin.is_empty() {
        s.push_str(&format!("margin:{margin};"));
    }
    for (prop, val) in margin_sides {
        s.push_str(&format!("{prop}:{val};"));
    }
    if quiet {
        // Quiet translucent wash over the email's own background: blends into both dark and light
        // emails and never draws an opaque white bar.
        s.push_str("align-items:center;justify-content:center;padding:6px 10px;background:rgba(127,127,127,0.06);border:1px solid rgba(127,127,127,0.18);color:inherit;font-size:12px;line-height:16px;text-align:center;");
    } else if compact {
        s.push_str("align-items:center;justify-content:center;padding:0 4px;background:rgba(127,127,127,0.05);border:1px solid rgba(127,127,127,0.16);color:inherit;");
    } else {
        s.push_str("background:rgba(127,127,127,0.05);border:1px solid rgba(127,127,127,0.14);");
    }
    if compact {
        // `width:0;min-width:100%` prevents long alt text from stretching a table cell wider than
        // the image's own width.
        s.push_str("\"><span style=\"display:block;width:0;min-width:100%;font-size:11px;line-height:14px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;opacity:0.65;text-align:center;\">");
        s.push_str(&escape_html_text(alt));
        s.push_str("</span></span>");
        return s;
    }
    s.push_str("\">");
    if line {
        s.push_str("<span style=\"opacity:0.65;overflow:hidden;max-height:100%;\">");
        s.push_str(&escape_html_text(alt));
        s.push_str("</span>");
    }
    s.push_str("</span>");
    s
}

/// Keep a still-loading remote `<img>` as an actual `<img>` element backed by a tiny local SVG
/// placeholder with intrinsic dimensions `(pw, ph)`.
///
/// Keeping the element as an `<img>` preserves every author CSS rule selecting `img`, exact
/// inline baseline alignment, margins/padding/borders, `width`/`height` presentational hints,
/// media queries, and `fit_width` zoom scaling so layout does not shift when the real image
/// bytes arrive.
fn pending_img_tag(attrs: &[(String, String)], pw: u32, ph: u32, no_size: bool) -> String {
    let pw = pw.max(1);
    let ph = ph.max(1);
    let mut out = String::from("<img data-inbox-pending-img=\"1\"");
    if no_size {
        out.push_str(" data-inbox-pending-unsized=\"1\"");
    }
    out.push_str(&format!(
        " src=\"data:image/svg+xml;charset=utf-8,%3Csvg%20xmlns%3D%27http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%27%20width%3D%27{pw}%27%20height%3D%27{ph}%27%20viewBox%3D%270%200%20{pw}%20{ph}%27%20preserveAspectRatio%3D%27none%27%3E%3Crect%20width%3D%27{pw}%27%20height%3D%27{ph}%27%20fill%3D%27%23808080%27%20fill-opacity%3D%270.07%27%2F%3E%3C%2Fsvg%3E\""
    ));
    for (k, v) in attrs {
        let lower = k.to_ascii_lowercase();
        if lower.starts_with("on")
            || matches!(lower.as_str(), "src" | "srcset" | "lowsrc" | "dynsrc" | "data-inbox-pending-img" | "data-inbox-pending-unsized")
        {
            continue;
        }
        out.push(' ');
        out.push_str(&lower);
        out.push_str("=\"");
        out.push_str(&escape_html_text(&decode_attribute(v)));
        out.push('"');
    }
    out.push('>');
    out
}

/// Normalize a protocol-relative URL (`//host/path`) to `https://host/path`.
pub(crate) fn normalize_remote_url(raw: &str) -> String {
    let t = raw.trim();
    if t.starts_with("//") {
        format!("https:{t}")
    } else {
        t.to_owned()
    }
}

/// Whether an `<img>` tag's attributes/styles describe a circular avatar (e.g. helpdesk ticket
/// reply avatars with `border-radius: 50%` or `class="...avatar..."`).
pub(crate) fn is_round_avatar_attrs(attrs: &[(String, String)], w: Option<u32>, h: Option<u32>) -> bool {
    let style = attr_val(attrs, "style").unwrap_or("").to_ascii_lowercase();
    let class = attr_val(attrs, "class").unwrap_or("").to_ascii_lowercase();
    let has_avatar_class = class
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .any(|tok| tok == "avatar" || tok.ends_with("-avatar") || tok.ends_with("_avatar") || tok.starts_with("avatar-"));
    let radius = style
        .split(';')
        .filter_map(|d| d.split_once(':'))
        .rfind(|(k, _)| k.trim() == "border-radius")
        .map(|(_, v)| v.trim().trim_end_matches("!important").trim().to_owned());
    let round_radius = radius.as_deref().is_some_and(|r| {
        if let Some(pct) = r.strip_suffix('%').and_then(|n| n.trim().parse::<f32>().ok()) {
            pct >= 45.0
        } else if let Some(px) = r.strip_suffix("px").and_then(|n| n.trim().parse::<f32>().ok()) {
            let side = w.or(h).unwrap_or(40) as f32;
            px >= (side * 0.45).max(12.0)
        } else {
            false
        }
    });
    let small_square = match (w, h) {
        (Some(a), Some(b)) => (20..=96).contains(&a) && (20..=96).contains(&b) && a.max(b) <= a.min(b) * 2,
        (Some(a), None) | (None, Some(a)) => (20..=96).contains(&a),
        (None, None) => has_avatar_class,
    };
    small_square && (round_radius || has_avatar_class)
}

/// Extract 1-2 uppercase initials from a person's name (e.g. `"Aster Hollow"` -> `"AH"`),
/// ignoring generic labels like `"avatar"`, `"user"`, `"profile"`, or image filenames.
pub(crate) fn initials_from_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 80 {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "avatar" | "user" | "profile" | "photo" | "picture" | "image" | "icon" | "logo" | "default" | "thumbnail" | "unknown" | "none" | "staff" | "admin" | "support" | "user avatar" | "profile picture" | "profile photo"
    ) || [".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".ico"].iter().any(|ext| lower.ends_with(ext))
    {
        return None;
    }
    let words: Vec<&str> = trimmed
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphabetic()))
        .filter(|w| !w.is_empty() && !w.contains('@') && !w.contains("://") && !w.chars().any(|c| c.is_ascii_digit()))
        .collect();
    if words.is_empty() || words.len() > 5 {
        return None;
    }
    let first = words.first()?.chars().next()?.to_uppercase().next()?;
    if words.len() >= 2 {
        let last = words.last()?.chars().next()?.to_uppercase().next()?;
        Some(format!("{first}{last}"))
    } else {
        Some(first.to_string())
    }
}

/// Render a clean, centered circular initials badge when a helpdesk/profile avatar image fails
/// to load, replacing an empty grey disc with readable initials.
pub(crate) fn avatar_initials_style(w: u32, h: u32, block: bool, extra_margins: &str) -> String {
    let side = w.max(h).clamp(24, 80);
    let font_px = ((side as f32) * 0.40).round().clamp(11.0, 26.0) as u32;
    let disp = if block { "flex" } else { "inline-flex" };
    format!(
        "display:{disp};align-items:center;justify-content:center;box-sizing:border-box;width:{side}px;height:{side}px;border-radius:50%;background:rgba(127,127,127,0.18);border:1px solid rgba(127,127,127,0.28);color:inherit;font-family:-apple-system,BlinkMacSystemFont,sans-serif;font-size:{font_px}px;font-weight:600;line-height:1;letter-spacing:0.02em;vertical-align:middle;overflow:hidden;user-select:none;{extra_margins}"
    )
}

fn broken_avatar_marker_tag(attrs: &[(String, String)], w: Option<u32>, h: Option<u32>) -> String {
    let mut out = String::from("<img data-inbox-broken-avatar=\"1\"");
    if let Some(w) = w {
        out.push_str(&format!(" data-inbox-avatar-w=\"{w}\""));
    }
    if let Some(h) = h {
        out.push_str(&format!(" data-inbox-avatar-h=\"{h}\""));
    }
    for (k, v) in attrs {
        let lower = k.to_ascii_lowercase();
        if lower.starts_with("on")
            || matches!(lower.as_str(), "src" | "srcset" | "data-src" | "lowsrc" | "dynsrc" | "data-inbox-broken-avatar")
        {
            continue;
        }
        out.push(' ');
        out.push_str(&lower);
        out.push_str("=\"");
        out.push_str(&escape_html_text(&decode_attribute(v)));
        out.push('"');
    }
    out.push('>');
    out
}

/// Degrade a broken/unavailable image (when images are shown, or a broken inline part) to its
/// styled alt text, or nothing when it carries no alt text. One large enough to be content (`w`,
/// `h`, as declared) keeps the thin outline a blocked picture's words have, so they don't read as
/// a line of the letter; a logo's or a button's words stay plain.
fn broken_alt_box(attrs: &[(String, String)], w: Option<u32>, h: Option<u32>, alt: &str) -> String {
    if alt.is_empty() {
        return HIDDEN_PICTURE.to_owned();
    }
    let style = attr_val(attrs, "style").unwrap_or("").to_ascii_lowercase();
    let block = style.contains("display:block") || style.contains("display: block");
    let disp = if block { "block" } else { "inline-block" };
    let content = w.is_some_and(|w| w >= WIDE_PICTURE) && h.is_none_or(|h| h >= 90) || w.is_some_and(|w| w >= 120) && h.is_some_and(|h| h >= 90);
    let outline = if content { "box-sizing:border-box;padding:4px 8px;border:1px solid rgba(127,127,127,0.30);border-radius:4px;" } else { "" };
    format!(
        "<span data-inbox-broken-img=\"1\" style=\"display:{disp};{outline}max-width:100%;color:inherit;font-size:13px;line-height:1.4;opacity:0.8;overflow-wrap:anywhere;\">{}</span>",
        escape_html_text(alt)
    )
}

/// What stands in for a picture (`inner`, a span) with the picture's class and id, and the
/// sender's own `display:none` last in its style: their rules that show and hide pictures (a
/// logo's light and dark twins swapped under `prefers-color-scheme: dark`) reach it, or both
/// twins showed. The stand-in's size is `!important` in its own style, so a rule sizing the
/// picture by its class (`width:auto`) doesn't reshape it. (A wrapper span carrying the class
/// instead, `display:contents` or inline, made Blitz keep stale layout parents when a media
/// query flipped its display between widths: its debug assertion in `resolve.rs`.)
fn with_sender_hooks(attrs: &[(String, String)], inner: String) -> String {
    let mut hooks = String::new();
    for name in ["class", "id"] {
        if let Some(v) = attr_val(attrs, name).map(str::trim).filter(|v| !v.is_empty()) {
            hooks.push_str(&format!(" {name}=\"{}\"", escape_html_text(v)));
        }
    }
    let hidden = hidden_by_sender(attrs);
    let Some(rest) = inner.strip_prefix("<span") else { return inner };
    let mut out = format!("<span{hooks}{rest}");
    if hidden && let Some(at) = out.find("style=\"") {
        let start = at + 7;
        if let Some(end) = out[start..].find('"') {
            out.insert_str(start + end, "display:none;");
        }
    }
    out
}

/// The sender hides the picture in its own style (`display:none`).
fn hidden_by_sender(attrs: &[(String, String)]) -> bool {
    attr_val(attrs, "style").is_some_and(|s| s.to_ascii_lowercase().replace(' ', "").contains("display:none"))
}

/// Fallback placeholder height (CSS px) for a wide blocked image whose height is undeclared.
const UNSPEC_HEIGHT: u32 = 64;

/// What a blocked picture that shows nothing becomes.
const HIDDEN_PICTURE: &str = "<span data-inbox-blocked-img=\"1\" style=\"display:none;\"></span>";

/// Pictures at least this wide (CSS pixels) are content, not decoration.
const WIDE_PICTURE: u32 = 300;

fn parse_px_dim(s: Option<&str>) -> Option<u32> {
    let raw = s?.trim().trim_end_matches("px").trim();
    raw.parse::<f32>().ok().map(|v| v.max(0.0).round() as u32)
}

fn font_size_to_css(sz: &str) -> Option<&'static str> {
    match sz.trim() {
        "1" => Some("10px"),
        "2" => Some("13px"),
        "3" => Some("16px"),
        "4" => Some("18px"),
        "5" => Some("24px"),
        "6" => Some("32px"),
        "7" => Some("48px"),
        _ => None,
    }
}

fn parse_hex_luminance(raw: &str) -> Option<f32> {
    // ASCII only: a fixed-width slice of "#aéaaa" (6 bytes) cut its "é".
    let hex = raw.trim().strip_prefix('#').filter(|h| h.is_ascii())?;
    let (r, g, b) = if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        (r, g, b)
    } else if hex.len() == 3 {
        let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
        let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
        let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
        (r, g, b)
    } else {
        return None;
    };
    Some((0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0)
}

fn parse_css_color_luminance(val: &str) -> Option<f32> {
    let v = val
        .trim()
        .trim_end_matches("!important")
        .trim()
        .to_ascii_lowercase();
    if let Some(lum) = parse_hex_luminance(&v) {
        return Some(lum);
    }
    if v == "white" {
        return Some(1.0);
    }
    if v == "black" {
        return Some(0.0);
    }
    if let Some(inner) = v.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')) {
        let parts: Vec<f32> = inner
            .split(',')
            .filter_map(|p| p.trim().parse::<f32>().ok())
            .collect();
        if parts.len() == 3 {
            return Some((0.2126 * parts[0] + 0.7152 * parts[1] + 0.0722 * parts[2]) / 255.0);
        }
    }
    None
}

fn extract_style_prop<'a>(style: &'a str, prop: &str) -> Option<&'a str> {
    for decl in style.split(';') {
        if let Some((k, v)) = decl.split_once(':')
            && k.trim().eq_ignore_ascii_case(prop)
        {
            return Some(v.trim());
        }
    }
    None
}

/// Whether the mail ships its own dark design: a `prefers-color-scheme: dark` block, or rules on
/// Outlook.com's dark-mode attributes (`[data-ogsb]`, `[data-ogsc]`), that set backgrounds.
/// Returns (has such a design, uses Outlook's attributes).
pub(crate) fn sender_dark(html: &str) -> (bool, bool) {
    let lower = html.to_ascii_lowercase();
    let block = |from: usize| -> (&str, usize, bool) {
        let Some(open) = lower[from..].find('{') else { return ("", lower.len(), false) };
        let start = from + open + 1;
        let mut depth = 1;
        for (k, c) in lower[start..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return (&lower[start..start + k], start + k + 1, true);
                    }
                }
                _ => {}
            }
        }
        (&lower[start..], lower.len(), false)
    };
    let mut media = false;
    let mut i = 0;
    while let Some(at) = lower[i..].find("@media") {
        let from = i + at;
        let prelude_end = lower[from..].find('{').map_or(lower.len(), |e| from + e);
        let prelude = lower[from..prelude_end].replace(' ', "");
        if prelude.contains("prefers-color-scheme:dark") {
            let (body, end, closed) = block(from);
            if body.contains("background") {
                media = true;
                break;
            }
            if !closed {
                break;
            }
            i = end.max(from + 6);
        } else {
            i = prelude_end.max(from + 6);
        }
    }
    let ogs = lower.contains("[data-ogsb]") || lower.contains("[data-ogsc]");
    let mut ogs_bg = false;
    if ogs {
        let mut j = 0;
        while let Some(at) = lower[j..].find("[data-ogsb]") {
            let from = j + at + "[data-ogsb]".len();
            let (body, end, closed) = block(from);
            if body.contains("background") {
                ogs_bg = true;
                break;
            }
            if !closed {
                break;
            }
            j = end.max(from);
        }
    }
    (media || ogs_bg, ogs)
}

/// Classify an email's color behavior so dark mode renders dark-aware, dark-designed, and
/// unstyled mail directly on the app's dark surface, while placing light-designed or
/// dark-mode-hostile mail on a legible light-paper card.
pub(crate) fn classify_appearance(html: &str) -> EmailAppearance {
    let lower = html.to_ascii_lowercase();
    if lower.contains("prefers-color-scheme: dark")
        || lower.contains("prefers-color-scheme:dark")
        || (lower.contains("color-scheme") && lower.contains("dark"))
    {
        return EmailAppearance::DarkAware;
    }

    if let Some(body_pos) = lower.find("<body")
        && let Some(end) = find_tag_end(html.as_bytes(), body_pos + 5)
    {
        let attrs = parse_attrs(&html[body_pos + 5..end]);
        let style = attr_val(&attrs, "style").unwrap_or("");
        let bg = attr_val(&attrs, "bgcolor")
            .or_else(|| extract_style_prop(style, "background-color"))
            .or_else(|| extract_style_prop(style, "background"));
        if let Some(bg_val) = bg {
            let token = bg_val.split_whitespace().next().unwrap_or(bg_val);
            if let Some(lum) = parse_css_color_luminance(token) {
                return if lum < 0.25 {
                    EmailAppearance::DarkDesigned
                } else {
                    EmailAppearance::LightDesigned
                };
            }
        }
        if let Some(fg) = attr_val(&attrs, "text").or_else(|| extract_style_prop(style, "color"))
            && let Some(lum) = parse_css_color_luminance(fg)
        {
            return if lum > 0.65 {
                EmailAppearance::DarkDesigned
            } else {
                EmailAppearance::LightDesigned
            };
        }
    }

    if lower.contains("background-color:")
        || lower.contains("background:")
        || lower.contains("bgcolor=")
        || lower.contains("<table")
    {
        if lower.contains("background:#0")
            || lower.contains("background: #0")
            || lower.contains("background:#1")
            || lower.contains("background: #1")
            || lower.contains("background-color:#0")
            || lower.contains("background-color: #0")
            || lower.contains("background-color:#1")
            || lower.contains("background-color: #1")
        {
            return EmailAppearance::DarkDesigned;
        }
        if lower.contains("background") || lower.contains("bgcolor=") {
            return EmailAppearance::LightDesigned;
        }
    }

    EmailAppearance::Unstyled
}

/// Every background the mail paints is white, or within a hair of it (a light page tone: each
/// channel 236 or more, the three within 14 of each other): it has no background of its own
/// worth keeping, and sits on the host's page instead. A background image, a colour, or a value
/// that can't be read keeps the mail's own.
pub(crate) fn white_only(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let lb = lower.as_bytes();
    let mut found = false;
    let mut i = 0;
    while i < lb.len() {
        let rest = &lb[i..];
        let Some(name) = ["background-color", "background", "bgcolor"].into_iter().find(|n| rest.starts_with(n.as_bytes())) else {
            i += 1;
            continue;
        };
        let joined = i > 0 && (lb[i - 1].is_ascii_alphanumeric() || lb[i - 1] == b'-' || lb[i - 1] == b'_');
        let mut j = i + name.len();
        i = j;
        while j < lb.len() && lb[j].is_ascii_whitespace() {
            j += 1;
        }
        let sep = if name == "bgcolor" { b'=' } else { b':' };
        if joined || lb.get(j) != Some(&sep) {
            continue;
        }
        let start = j + 1;
        let mut end = start;
        while end < lb.len() && !matches!(lb[end], b';' | b'}' | b'>' | b'<') && !(name == "bgcolor" && lb[end].is_ascii_whitespace() && end > start + 1) {
            end += 1;
        }
        let value = lower[start..end].trim().trim_matches(['"', '\'']).trim().trim_end_matches("!important").trim();
        if value.contains("url(") || value.contains("gradient(") {
            return false;
        }
        if value.is_empty() || matches!(value, "none" | "transparent" | "inherit" | "initial" | "unset") {
            continue;
        }
        let colour = if value.contains('(') { value.split_inclusive(')').next().unwrap_or(value) } else { value.split_whitespace().next().unwrap_or(value) };
        match rgb_of(colour) {
            Some([r, g, b]) if r.min(g).min(b) >= 236 && r.max(g).max(b) - r.min(g).min(b) <= 14 => found = true,
            _ => return false,
        }
    }
    found
}

/// A CSS colour's channels: `white`, `#rgb`, `#rrggbb`, `rgb()`, `rgba()` with full alpha, and
/// `hsl()` / `hsla()` with full alpha, in comma or space syntax (percent channels too). Anything
/// translucent or unreadable is None.
fn rgb_of(colour: &str) -> Option<[u8; 3]> {
    let c = colour.trim();
    if c == "white" {
        return Some([255; 3]);
    }
    if let Some(hex) = c.strip_prefix('#') {
        if !hex.is_ascii() {
            return None;
        }
        let hex: Vec<u8> = match hex.len() {
            3 => hex.bytes().flat_map(|b| [b, b]).collect(),
            6 => hex.bytes().collect(),
            8 if hex.ends_with("ff") => hex.bytes().take(6).collect(),
            _ => return None,
        };
        let hex = std::str::from_utf8(&hex).ok()?;
        let v = |k: usize| u8::from_str_radix(&hex[k..k + 2], 16).ok();
        return Some([v(0)?, v(2)?, v(4)?]);
    }
    let (name, inner) = c.split_once('(')?;
    let inner = inner.strip_suffix(')')?;
    // "r, g, b, a", "r g b / a" or "r g b".
    let (body, alpha) = match inner.split_once('/') {
        Some((b, a)) => (b, Some(a.trim())),
        None => (inner, None),
    };
    let mut parts: Vec<&str> = body.split([',', ' ']).map(str::trim).filter(|s| !s.is_empty()).collect();
    let alpha = alpha.or_else(|| (parts.len() == 4).then(|| parts.pop()).flatten());
    if let Some(a) = alpha {
        let full = match a.strip_suffix('%') {
            Some(p) => p.parse::<f32>().ok()? >= 100.0,
            None => a.parse::<f32>().ok()? >= 1.0,
        };
        if !full {
            return None;
        }
    }
    if parts.len() != 3 {
        return None;
    }
    let num = |s: &str, max: f32| -> Option<f32> {
        match s.strip_suffix('%') {
            Some(p) => Some(p.parse::<f32>().ok()? / 100.0 * max),
            None => s.trim_end_matches("deg").parse::<f32>().ok(),
        }
    };
    match name.trim() {
        "rgb" | "rgba" => {
            let v: Vec<u8> = parts.iter().filter_map(|p| num(p, 255.0)).map(|x| x.round().clamp(0.0, 255.0) as u8).collect();
            (v.len() == 3).then(|| [v[0], v[1], v[2]])
        }
        "hsl" | "hsla" => {
            let h = num(parts[0], 360.0)?.rem_euclid(360.0) / 360.0;
            let s = parts[1].strip_suffix('%').and_then(|x| x.parse::<f32>().ok())? / 100.0;
            let l = parts[2].strip_suffix('%').and_then(|x| x.parse::<f32>().ok())? / 100.0;
            let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
            let p = 2.0 * l - q;
            let ch = |t: f32| {
                let t = t.rem_euclid(1.0);
                let v = if t < 1.0 / 6.0 { p + (q - p) * 6.0 * t } else if t < 0.5 { q } else if t < 2.0 / 3.0 { p + (q - p) * (2.0 / 3.0 - t) * 6.0 } else { p };
                (v * 255.0).round().clamp(0.0, 255.0) as u8
            };
            Some([ch(h + 1.0 / 3.0), ch(h), ch(h - 1.0 / 3.0)])
        }
        _ => None,
    }
}

/// `html` without its background colours (`white_only` mail): `background-color` and
/// `background` declarations and `bgcolor` attributes.
pub(crate) fn without_backgrounds(html: &str) -> String {
    strip_props(html, &["background-color", "background"], &["bgcolor"])
}

/// Mail that colours or sets fonts on its text but paints no backgrounds (a reply that names its
/// own grey, a notification in a brand blue): the only colours it brings are ink.
pub(crate) fn ink_only(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    !(lower.contains("background") || lower.contains("bgcolor"))
        && (lower.contains("color") || lower.contains("<font"))
}

/// Whether the mail's ink hides some of its words: a text colour within a hair of white or with no
/// colour at all, or type of a point or two (`color` and `font-size` declarations, `color`
/// attributes). Read loosely: what's asked next (`sanitize::unseen_and_fixed`) judges the words.
pub(crate) fn ink_hides(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let lb = lower.as_bytes();
    lower.match_indices("color").map(|(i, n)| (i, n, false)).chain(lower.match_indices("font-size").map(|(i, n)| (i, n, true))).any(|(i, name, size)| {
        if i > 0 && (lb[i - 1].is_ascii_alphanumeric() || matches!(lb[i - 1], b'-' | b'_')) {
            return false;
        }
        let rest = lower[i + name.len()..].trim_start();
        let Some(value) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('=').filter(|_| !size)) else { return false };
        let value = value.trim_start().trim_start_matches(['"', '\'']);
        // (A colour or a size is short. Read on to the end of the mail for each, 50,000 of them took
        // minutes.)
        let value = value.char_indices().nth(80).map_or(value, |(end, _)| &value[..end]);
        let value = value.split([';', '}', '"', '\'', '<', '>']).next().unwrap_or("").trim_end_matches("!important").trim();
        // Written as a code (`&#x23;fff`, `\\23 fff`): what it says isn't known here.
        if value.contains(['&', '\\']) {
            return true;
        }
        if size {
            return value.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%').parse::<f32>().is_ok_and(|v| if value.ends_with("em") { v < 0.15 } else if value.ends_with('%') { v < 15.0 } else { v <= 2.0 });
        }
        pale(value)
    })
}

/// Whether a CSS colour is within a hair of white, or has next to no colour at all, however it's
/// written. One a browser may know and this doesn't (`oklch()`, `var()`) counts as if it were.
fn pale(value: &str) -> bool {
    if value == "transparent" {
        return true;
    }
    let near_white = |c: [u8; 3]| c.iter().all(|v| *v >= 236);
    if let Some((name, inner)) = value.split_once('(') {
        let inner = inner.split(')').next().unwrap_or("");
        if !matches!(name.trim(), "rgb" | "rgba" | "hsl" | "hsla") {
            return true;
        }
        let parts: Vec<&str> = inner.split([',', '/', ' ']).map(str::trim).filter(|p| !p.is_empty()).collect();
        let alpha = parts.get(3).map(|a| match a.strip_suffix('%') {
            Some(p) => p.parse::<f32>().map(|v| v / 100.0),
            None => a.parse::<f32>(),
        });
        return match alpha {
            Some(Err(_)) => true,
            Some(Ok(a)) if a < 0.05 => true,
            _ => parts.get(..3).and_then(|p| rgb_of(&format!("{}({})", name.trim(), p.join(",")))).is_none_or(near_white),
        };
    }
    let word = value.split_whitespace().next().unwrap_or("");
    if let Some(hex) = word.strip_prefix('#').filter(|h| h.is_ascii()) {
        // The last of four or eight digits say how much of the colour there is.
        let (colour, clear) = match hex.len() {
            4 => (&hex[..3], hex.ends_with('0')),
            8 => (&hex[..6], u8::from_str_radix(&hex[6..], 16).is_ok_and(|a| a < 13)),
            _ => (hex, false),
        };
        return clear || rgb_of(&format!("#{colour}")).is_some_and(near_white);
    }
    matches!(word, "white" | "snow" | "ivory" | "ghostwhite" | "whitesmoke" | "floralwhite" | "azure" | "mintcream" | "seashell" | "honeydew" | "aliceblue")
}

/// `html` (preprocessed, starting with its DOCTYPE line) as unstyled mail: every author text
/// colour, font family and size removed (`color`, `font-family`, `font-size` declarations inline
/// and in style blocks; `color`, `text`, `link`, `face`, `size` attributes), so the base style
/// applies, with `ink` and `link` set by a sheet.
pub(crate) fn with_theme_ink(html: &str, ink: [u8; 4], link: [u8; 4]) -> String {
    let hex = |c: [u8; 4]| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
    let sheet = format!("<style>html{{color:{}}}a{{color:{}}}</style>\n", hex(ink), hex(link));
    let stripped = strip_ink(html);
    let split = stripped.find('\n').map_or(0, |n| n + 1);
    let mut out = String::with_capacity(stripped.len() + sheet.len());
    out.push_str(&stripped[..split]);
    out.push_str(&sheet);
    out.push_str(&stripped[split..]);
    out
}

/// Removes `color`, `font-family` and `font-size` declarations and `color`, `text`, `link`,
/// `vlink`, `alink`, `face`, `size` attributes.
/// A declaration counts only where CSS puts one (after `{`, `;` or an attribute's opening
/// quote), so prose that says "colour:" stays.
fn strip_ink(html: &str) -> String {
    strip_props(html, &["font-family", "font-size", "color"], &["color", "vlink", "alink", "link", "text", "face", "size"])
}

/// Removes the CSS declarations named in `props` and the HTML attributes named in `attrs`.
fn strip_props(html: &str, props: &[&str], attrs: &[&str]) -> String {
    let b = html.as_bytes();
    let lower = html.to_ascii_lowercase();
    let lb = lower.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0;
    let mut copied = 0;
    let mut scanned = 0usize;
    let mut in_tag = false;
    while i < b.len() {
        let rest = &lb[i..];
        let name = props.iter().chain(attrs).copied().find(|n| rest.starts_with(n.as_bytes()));
        let Some(name) = name else {
            i += 1;
            continue;
        };
        let before = lb[..i].iter().rev().find(|c| !c.is_ascii_whitespace()).copied();
        let joined = i > 0 && (lb[i - 1].is_ascii_alphanumeric() || lb[i - 1] == b'-' || lb[i - 1] == b'_');
        let mut j = i + name.len();
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        let next = b.get(j).copied();
        // A CSS declaration: the property alone, after `{`, `;` or a quote, followed by `:`.
        if props.contains(&name) && !joined && matches!(before, Some(b'{' | b';' | b'"' | b'\'')) && next == Some(b':') {
            let mut end = j + 1;
            while end < b.len() && !matches!(b[end], b';' | b'}' | b'"' | b'\'' | b'<') {
                end += 1;
            }
            if end < b.len() && b[end] == b';' {
                end += 1;
            }
            out.push_str(&html[copied..i]);
            copied = end;
            i = end;
            continue;
        }
        // An HTML attribute: whitespace before, `=` after, inside a tag.
        if attrs.contains(&name)
            && !joined
            && i > 0
            && lb[i - 1].is_ascii_whitespace()
            && next == Some(b'=')
        {
            while scanned < i {
                match lb[scanned] {
                    b'<' => in_tag = true,
                    b'>' => in_tag = false,
                    _ => {}
                }
                scanned += 1;
            }
            if in_tag {
                let mut end = j + 1;
                while end < b.len() && b[end].is_ascii_whitespace() {
                    end += 1;
                }
                match b.get(end) {
                    Some(&q @ (b'"' | b'\'')) => {
                        end += 1;
                        while end < b.len() && b[end] != q {
                            end += 1;
                        }
                        end = (end + 1).min(b.len());
                    }
                    _ => {
                        while end < b.len() && !b[end].is_ascii_whitespace() && b[end] != b'>' {
                            end += 1;
                        }
                    }
                }
                out.push_str(&html[copied..i]);
                copied = end;
                i = end;
                continue;
            }
        }
        i += name.len();
    }
    out.push_str(&html[copied..]);
    out
}

/// Simple mail's blank lines as the reader's paragraph gap: each run of empty blocks (`<div><br>
/// </div>`, `<p>&nbsp;</p>`, Outlook's `<p><o:p>&nbsp;</o:p></p>`) or of two or more line breaks
/// becomes one block `gap_em` high, so a reply's paragraphs sit as far apart as the app's own
/// text instead of a full empty line (or several) apart.
pub(crate) fn collapse_gaps(html: &str, gap_em: f32) -> String {
    let gap = format!("<div data-inbox-gap=\"1\" style=\"height:{gap_em:.2}em\"></div>");
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let (mut i, mut copied) = (0, 0);
    while let Some(rel) = lower[i..].find('<') {
        let at = i + rel;
        if let Some(end) = empty_run(&lower, at) {
            out.push_str(&html[copied..at]);
            out.push_str(&gap);
            copied = end;
            i = end;
            continue;
        }
        i = at + 1;
    }
    out.push_str(&html[copied..]);
    out
}

/// Where a run of empty blocks or of two or more breaks starting at `at` ends.
fn empty_run(lower: &str, at: usize) -> Option<usize> {
    let skip = |mut k: usize| {
        while lower[k..].starts_with(|c: char| c.is_ascii_whitespace()) {
            k += 1;
        }
        k
    };
    if let Some(mut end) = empty_block(lower, at) {
        while let Some(next) = empty_block(lower, skip(end)) {
            end = next;
        }
        return Some(end);
    }
    let mut end = br(lower, at)?;
    let mut count = 1;
    while let Some(next) = br(lower, skip(end)) {
        end = next;
        count += 1;
    }
    (count >= 2).then_some(end)
}

fn tag_close(rest: &str) -> Option<usize> {
    let pos = rest.get(1..)?.find(['>', '<'])? + 1;
    (rest.as_bytes()[pos] == b'>').then_some(pos)
}

fn br(lower: &str, at: usize) -> Option<usize> {
    let rest = lower.get(at..)?;
    if !rest.starts_with("<br") || !rest[3..].starts_with(|c: char| c == '>' || c == '/' || c.is_ascii_whitespace()) {
        return None;
    }
    Some(at + tag_close(rest)? + 1)
}

/// A `div` or `p` holding nothing but breaks, spaces and inline wrappers; where it ends.
fn empty_block(lower: &str, at: usize) -> Option<usize> {
    let rest = lower.get(at..)?;
    let tag = ["div", "p"].into_iter().find(|t| rest.starts_with(&format!("<{t}")) && rest[t.len() + 1..].starts_with(|c: char| c == '>' || c.is_ascii_whitespace()))?;
    let open_end = at + tag_close(rest)? + 1;
    // Scan linearly until the matching closing tag, bailing out immediately on any non-inline
    // child tag or visible text so unclosed or nested blocks never scan quadratically.
    let mut k = open_end;
    let bytes = lower.as_bytes();
    while k < bytes.len() {
        if bytes[k] == b'<' {
            let t = &lower[k + 1..];
            let closing = t.starts_with('/');
            let name_src = if closing { &t[1..] } else { t };
            let name_len = name_src.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b':').count();
            let name = &name_src[..name_len];
            let gt = tag_close(&lower[k..])?;
            if closing && name == tag {
                return Some(k + gt + 1);
            }
            if !matches!(name, "br" | "span" | "font" | "o:p" | "b" | "i" | "u") {
                return None;
            }
            k += gt + 1;
            continue;
        }
        if lower[k..].starts_with("&nbsp;") {
            k += 6;
            continue;
        }
        let ch = lower[k..].chars().next()?;
        if ch.is_whitespace() || matches!(ch, '\u{a0}' | '\u{200b}' | '\u{200c}') {
            k += ch.len_utf8();
            continue;
        }
        return None;
    }
    None
}

fn strip_leading_xml_and_doctype(raw: &str) -> &str {
    let mut s = raw.trim_start_matches('\u{feff}').trim_start();
    loop {
        let trimmed = s.trim_start();
        if starts_ci(trimmed, "<?xml")
            && let Some(end) = trimmed.find("?>")
        {
            s = &trimmed[end + 2..];
            continue;
        }
        if starts_ci(trimmed, "<!doctype")
            && let Some(end) = trimmed.find('>')
        {
            s = &trimmed[end + 1..];
            continue;
        }
        return trimmed;
    }
}

/// CSS text with nothing left in it that a browser would fetch (the export for a browser or a
/// printer, with pictures blocked). It is read as a browser reads it, escapes undone, and only a
/// picture that is written in or is the message's own part stays: any other address goes, however
/// it is spelled. `@import` goes too.
pub(crate) fn strip_remote_css_urls(css: &str) -> String {
    let decoded = crate::sanitize::unescape_css_names(css);
    let css = decoded.as_str();
    let mut out = String::with_capacity(css.len());
    let mut i = 0;
    let lower = css.to_ascii_lowercase();
    let mut close = css.find(')');
    while i < css.len() {
        let rest = &lower[i..];
        if rest.starts_with("@import") {
            if let Some(semi) = css[i..].find(';') {
                i += semi + 1;
                continue;
            }
            break;
        }
        if rest.starts_with("url(") {
            let open = i + "url(".len();
            // (Looked for once, not again from each of many: a sheet of them read in one pass.)
            if close.is_some_and(|c| c < open) {
                close = css[open..].find(')').map(|n| open + n);
            }
            // One that is never closed is closed by the end of the text, as a browser does it.
            let Some(end) = close else {
                out.push_str("none");
                break;
            };
            // How the address starts is what says where it leads.
            let start = css_text(&css[open..css.floor_char_boundary(end.min(open + 64))]);
            let address = start.trim_matches(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\''));
            if !(starts_ci(address, "data:") || starts_ci(address, "cid:") || address.starts_with('#')) {
                out.push_str("none");
                i = end + 1;
                continue;
            }
        }
        // These take an address as a bare string, and mail has no use for them: they go whole.
        // (The function's own name, not the end of a longer one, `-my-image(`.)
        if !out.ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            && let Some(name) = ["image-set(", "-webkit-image-set(", "image(", "src("].into_iter().find(|name| rest.starts_with(name))
        {
            out.push_str("none");
            let open = i + name.len();
            i = closing_paren(css, open).map_or(css.len(), |close| close + 1);
            continue;
        }
        if let Some(ch) = css[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Where the parenthesis opened just before `from` is closed; None when it never is.
fn closing_paren(css: &str, from: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut quote: Option<char> = None;
    let mut chars = css[from..].char_indices();
    while let Some((at, c)) = chars.next() {
        match (quote, c) {
            (_, '\\') => {
                let _escaped = chars.next();
            }
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(from + at);
                }
            }
            _ => {}
        }
    }
    None
}

/// CSS text with every escape undone, and without the tabs and line breaks a browser takes out of
/// an address: what an address in it really says.
fn css_text(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut chars = css.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 6 && let Some(d) = chars.next_if(char::is_ascii_hexdigit) {
            hex.push(d);
        }
        if hex.is_empty() {
            out.extend(chars.next());
            continue;
        }
        if chars.next_if_eq(&'\r').is_some() {
            let _feed = chars.next_if_eq(&'\n');
        } else {
            let _space = chars.next_if(|c| c.is_ascii_whitespace());
        }
        out.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{FFFD}'));
    }
    out.retain(|c| !matches!(c, '\t' | '\n' | '\r'));
    out
}

fn rebuild_safe_tag(
    tag_name: &str,
    attrs: &[(String, String)],
    self_closing: bool,
    strip_remote_styles: bool,
) -> String {
    let mut out = String::with_capacity(tag_name.len() + 32);
    out.push('<');
    out.push_str(tag_name);
    for (k, v) in attrs {
        if k.starts_with("on")
            || k == "formaction"
            || (tag_name == "form" && (k == "action" || k == "method"))
        {
            continue;
        }
        if k == "href" {
            let trimmed = v.trim();
            if starts_ci(trimmed, "javascript:")
                || starts_ci(trimmed, "vbscript:")
            {
                continue;
            }
        }
        if strip_remote_styles && k == "background" {
            let address = css_text(&decode_attribute(v));
            let address = address.trim_matches(|c: char| c.is_whitespace() || c.is_control());
            if !(starts_ci(address, "data:") || starts_ci(address, "cid:")) {
                continue;
            }
        }
        let val = if strip_remote_styles && k == "style" {
            // Read as the browser will, its character references decoded; written as it was when
            // there is nothing in it to take out.
            let read = decode_attribute(v);
            let safe = strip_remote_css_urls(&read);
            if safe == read { v.clone() } else { safe.replace('&', "&amp;") }
        } else {
            v.clone()
        };
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        // The value is as written (references still encoded): escaping its `&` again turned
        // `?a=1&amp;b=2` into `?a=1&amp;amp;b=2`. Only a quote could end the attribute early.
        out.push_str(&val.replace('"', "&quot;"));
        out.push('"');
    }
    if self_closing {
        out.push_str(" />");
    } else {
        out.push('>');
    }
    out
}

/// A table set to `width: 0` is as wide as its content needs (CSS 2.1 §17.5.2: an automatic
/// table's width is the larger of its specified width and its minimum content width; builders
/// use it to shrink a table around a picture). Blitz takes the zero as the table's width (its
/// grid container's size, blitz-dom `layout/table.rs`, `build_table_context`) and the content
/// spills out, so it becomes `min-content`, which is the same width.
fn zero_width_table(style: &str) -> String {
    if !style.to_ascii_lowercase().contains("width") {
        return style.to_owned();
    }
    style
        .split(';')
        .map(|decl| {
            let Some((prop, value)) = decl.split_once(':') else { return decl.to_owned() };
            let value_l = value.trim().to_ascii_lowercase();
            let (bare, important) = match value_l.strip_suffix("!important") {
                Some(b) => (b.trim().to_owned(), " !important"),
                None => (value_l.clone(), ""),
            };
            if prop.trim().eq_ignore_ascii_case("width") && matches!(bare.as_str(), "0" | "0px" | "0pt" | "0%") {
                format!("{}:min-content{important}", prop)
            } else {
                decl.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// A link or span with a fill and padding is a sender's button ("Track parcel" on the courier's
/// colour). Blitz lays out an inline box's padding as nothing and paints its fill hugging the
/// words, so it reads as a highlighted word; as an inline block it gets the padding around the
/// label, as a browser paints it. Left alone when the sender set a display of their own.
fn padded_button(style: &str) -> String {
    let decls: Vec<(String, String)> = style
        .split(';')
        .filter_map(|d| d.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase().replace("!important", "").trim().to_owned()))
        .collect();
    if decls.iter().any(|(k, _)| k == "display") {
        return style.to_owned();
    }
    let clear = |v: &str| v.is_empty() || v.starts_with("transparent") || v.starts_with("none") || v.starts_with("inherit") || v.starts_with("initial") || v.ends_with(",0)") || v.ends_with(", 0)");
    let filled = decls.iter().any(|(k, v)| (k == "background" || k == "background-color") && !clear(v));
    let padding = decls.iter().any(|(k, v)| k.starts_with("padding") && v.split_whitespace().any(|n| n.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%').parse::<f32>().is_ok_and(|n| n > 0.0)));
    if !(filled && padding) {
        return style.to_owned();
    }
    let sep = if style.trim_end().ends_with(';') || style.trim().is_empty() { "" } else { ";" };
    format!("{style}{sep}display:inline-block")
}

/// `tag` (a whole start tag as written) with its double-quoted `style` attribute's value passed
/// through `change`, the rest of the tag untouched; None when it has no such attribute or
/// nothing changed. A quote written as a reference (`&quot;`, `&#x27;`, …) reads as `'` (CSS takes
/// either kind), so the value's own `;` aren't mistaken for the ends of declarations.
fn with_style(tag: &str, change: impl Fn(&str) -> String) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(found) = lower[from..].find("style") {
        let at = from + found;
        from = at + 5;
        // An attribute name on its own: after whitespace, followed by `=`.
        if !lower[..at].ends_with(|c: char| c.is_ascii_whitespace()) {
            continue;
        }
        let rest = lower[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else { continue };
        let rest_t = rest.trim_start();
        if !rest_t.starts_with('"') {
            return None;
        }
        let start = tag.len() - rest_t.len() + 1;
        let end = start + tag[start..].find('"')?;
        let mut value = tag[start..end].to_owned();
        for quote in ["&quot;", "&#34;", "&#x22;", "&#X22;", "&apos;", "&#39;", "&#x27;", "&#X27;"] {
            value = value.replace(quote, "'");
        }
        let changed = change(&value);
        if changed == value {
            return None;
        }
        return Some(format!("{}{}{}", &tag[..start], changed.replace('"', "&quot;"), &tag[end..]));
    }
    None
}

/// Every `font-family` list in `css` (a stylesheet or a style attribute) that names no generic
/// family ends with `sans-serif`. Blitz ends such a list with `serif`, a browser's initial
/// family (blitz-dom `stylo_to_parley.rs`, `fallback_font_family`), so a sans design whose
/// webfont is blocked, or that names fonts by their PostScript names (`HelveticaNeue-Medium`,
/// which WebKit finds and Blitz doesn't), was set in Times. Mail apps fall back to sans.
pub(crate) fn sans_fallback(css: &str) -> String {
    let lower = css.to_ascii_lowercase();
    if !lower.contains("font-family") {
        return css.to_owned();
    }
    let mut out = String::with_capacity(css.len() + 64);
    let mut at = 0;
    let mut brace_pos = 0;
    let mut in_font_face = false;
    let lower_bytes = lower.as_bytes();
    while let Some(found) = lower[at..].find("font-family") {
        let name_end = at + found + "font-family".len();
        let after = lower[name_end..].trim_start();
        // An @font-face rule's family is the name it defines, not a list.
        let here = at + found;
        while brace_pos < here {
            match lower_bytes[brace_pos] {
                b'{' => {
                    in_font_face = lower[..brace_pos].trim_end().ends_with("@font-face");
                }
                b'}' => {
                    in_font_face = false;
                }
                _ => {}
            }
            brace_pos += 1;
        }
        if !after.starts_with(':') || in_font_face {
            out.push_str(&css[at..name_end]);
            at = name_end;
            continue;
        }
        let value_start = name_end + (lower[name_end..].len() - after.len()) + 1;
        // The value runs to the first `;`, `}` or `<` outside quotes.
        let mut quote: Option<char> = None;
        let mut value_end = css.len();
        for (k, ch) in css[value_start..].char_indices() {
            match (quote, ch) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(ch),
                (None, ';' | '}' | '<') => {
                    value_end = value_start + k;
                    break;
                }
                _ => {}
            }
        }
        let value = &css[value_start..value_end];
        let (list, important) = match value.to_ascii_lowercase().rfind("!important") {
            Some(i) => (&value[..i], &value[i..]),
            None => (value, ""),
        };
        out.push_str(&css[at..value_start]);
        let mapped = map_postscript_fonts(list);
        if names_generic(&mapped) {
            out.push_str(&mapped);
            out.push_str(important);
        } else {
            let trimmed = mapped.trim_end();
            out.push_str(trimmed);
            out.push_str(fallback_for_font_list(trimmed));
            out.push_str(&mapped[trimmed.len()..]);
            if !important.is_empty() && mapped[trimmed.len()..].is_empty() {
                out.push(' ');
            }
            out.push_str(important);
        }
        at = value_end;
    }
    out.push_str(&css[at..]);
    out
}

/// Insert standard web-safe family names after PostScript font names that Blitz/Fontique does not
/// resolve directly (e.g. `HelveticaNeue-Medium` -> `HelveticaNeue-Medium, 'Helvetica Neue'`).
fn map_postscript_fonts(list: &str) -> String {
    const MAP: &[(&str, &str)] = &[
        ("helveticaneue", "'Helvetica Neue', Helvetica, Arial"),
        ("arialmt", "Arial"),
        ("timesnewromanps", "'Times New Roman', Times"),
        ("couriernewps", "'Courier New', Courier"),
        ("georgia-", "Georgia"),
    ];
    let lower = list.to_ascii_lowercase();
    if !MAP.iter().any(|(k, _)| lower.contains(k)) {
        return list.to_owned();
    }
    let parts: Vec<String> = list
        .split(',')
        .map(|part| {
            let clean = part.trim().trim_matches(['\'', '"']).trim().to_ascii_lowercase();
            for &(needle, replacement) in MAP {
                if clean.starts_with(needle) {
                    return format!("{part}, {replacement}");
                }
            }
            part.to_owned()
        })
        .collect();
    parts.join(",")
}

/// Pick a web-safe + generic fallback stack matching the typographic intent of `list` (serif,
/// monospace, or sans-serif) when the sender omitted a generic family.
fn fallback_for_font_list(list: &str) -> &'static str {
    let lower = list.to_ascii_lowercase();
    const MONO: &[&str] = &[
        "mono", "courier", "consolas", "menlo", "monaco", "fira code", "source code",
        "inconsolata", "jetbrains", "lucida console", "andale",
    ];
    if MONO.iter().any(|k| lower.contains(k)) {
        return ", ui-monospace, SFMono-Regular, Menlo, Consolas, 'Courier New', monospace";
    }
    const SERIF: &[&str] = &[
        "merriweather", "playfair", "lora", "pt serif", "source serif", "libre baskerville",
        "eb garamond", "crimson", "georgia", "times", "garamond", "palatino", "cambria",
        "baskerville", "charter", "bookman", "didot", "bodoni", "slab", "bitter", "arvo",
        "noticia", "rokkitt", "volkhov", "domine", "spectral", "newsreader", "fraunces",
    ];
    if SERIF.iter().any(|k| lower.contains(k)) {
        return ", Georgia, 'Times New Roman', serif";
    }
    ", -apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif"
}

/// Whether a `font-family` value names a generic family (or isn't a list: a keyword, a
/// variable, nothing).
fn names_generic(list: &str) -> bool {
    let l = list.trim().to_ascii_lowercase();
    if l.is_empty() || l.contains("var(") || matches!(l.as_str(), "inherit" | "initial" | "unset" | "revert" | "revert-layer") {
        return true;
    }
    l.split(',').map(|f| f.trim().trim_matches(['\'', '"']).trim()).any(|f| {
        matches!(
            f,
            "serif" | "sans-serif" | "monospace" | "cursive" | "fantasy" | "system-ui" | "ui-serif" | "ui-sans-serif" | "ui-monospace" | "ui-rounded" | "emoji" | "math" | "fangsong" | "-apple-system" | "blinkmacsystemfont"
        )
    })
}

/// Preprocess MIME text/html mail before handing to Blitz.
/// `raw` with every `data-inbox-` (any case) written as `data-sender-`.
fn own_markers_renamed(raw: &str) -> std::borrow::Cow<'_, str> {
    let lower = raw.to_ascii_lowercase();
    if !lower.contains("data-inbox-") {
        return std::borrow::Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while let Some(at) = lower[i..].find("data-inbox-") {
        out.push_str(&raw[i..i + at]);
        out.push_str("data-sender-");
        i += at + "data-inbox-".len();
    }
    out.push_str(&raw[i..]);
    std::borrow::Cow::Owned(out)
}

pub(crate) fn preprocess_for_blitz(
    raw: &str,
    block_remote: &dyn Fn(&str) -> bool,
    images_allowed: bool,
    images_pending: bool,
    known_dims: Option<&std::collections::HashMap<String, (u32, u32)>>,
    verdict: Option<&crate::PictureVerdict>,
    dark_chip: bool,
) -> PreprocessedHtml {
    // The reader's own markers (`data-inbox-…`: a blocked picture's stand-in, a rule) are only
    // ever the reader's: a sender's are renamed before any are added, so none can pass for one
    // (round 8: a forged stand-in kept hidden words read).
    let renamed = own_markers_renamed(raw);
    let s = strip_leading_xml_and_doctype(&renamed);
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + 64);
    // Line 1 is strictly DOCTYPE html so blitz-html always routes to html5ever, never xml5ever.
    out.push_str("<!DOCTYPE html>\n");

    let mut blocked_img_urls = Vec::new();
    let mut tracker_urls: Vec<String> = Vec::new();
    let mut tracker_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut tracker_services: Vec<String> = Vec::new();
    let mut service_set: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut link_hrefs: Vec<String> = Vec::new();
    let mut expected_text_chars = 0usize;
    let mut expected_alt_count = 0usize;
    let mut missing_visible_picture = false;

    let chip_style = if dark_chip {
        "display:inline-block;box-sizing:border-box;max-width:100%;padding:4px 8px;margin:2px 0;border:1px solid rgba(127,127,127,0.30);border-radius:4px;background:none;font-family:-apple-system,BlinkMacSystemFont,sans-serif;font-size:12px;line-height:1.4;text-align:left;vertical-align:middle;overflow-wrap:anywhere;color:#94a3b8;"
    } else {
        "display:inline-block;box-sizing:border-box;max-width:100%;padding:4px 8px;margin:2px 0;border:1px solid rgba(127,127,127,0.30);border-radius:4px;background:none;font-family:-apple-system,BlinkMacSystemFont,sans-serif;font-size:12px;line-height:1.4;text-align:left;vertical-align:middle;overflow-wrap:anywhere;color:#64748b;"
    };

    let mut link_title: Option<String> = None;
    let mut i = 0;
    // Inside an `<svg>`: html5ever keeps an `<image>` there as SVG's own (dropped later), and an
    // `img` written in its place would end the SVG early.
    let mut svg_depth = 0usize;
    // Track inline-hidden preheader blocks (`display:none` / `visibility:hidden`) so invisible
    // preview filler does not trigger false BlankRender fallbacks on intentionally minimal mail.
    let mut hidden_stack: Vec<String> = Vec::new();
    let count_visible = |chunk: &str| {
        chunk
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '\u{a0}' | '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}' | '\u{34f}' | '\u{ad}'))
            .count()
    };
    while i < bytes.len() {
        let Some(rel_lt) = s[i..].find('<') else {
            let chunk = &s[i..];
            if hidden_stack.is_empty() {
                expected_text_chars += count_visible(chunk);
            }
            out.push_str(chunk);
            break;
        };
        if rel_lt > 0 {
            let chunk = &s[i..i + rel_lt];
            if hidden_stack.is_empty() {
                expected_text_chars += count_visible(chunk);
            }
            out.push_str(chunk);
            i += rel_lt;
        }

        if s[i..].starts_with("<!--") {
            if let Some(stop) = comment_end(bytes, i) {
                out.push_str(&s[i..stop]);
                i = stop;
            } else {
                out.push_str(&s[i..]);
                break;
            }
            continue;
        }

        let Some(tag_end) = find_tag_end(bytes, i + 1) else {
            out.push_str(&s[i..]);
            break;
        };
        let tag_inner = &s[i + 1..tag_end];
        let trimmed_inner = tag_inner.trim_start();
        let is_close = trimmed_inner.starts_with('/');
        let self_closing = !is_close && tag_inner.trim_end().ends_with('/');
        let name_slice = if is_close {
            &trimmed_inner[1..]
        } else {
            trimmed_inner
        };
        let name_len = name_slice
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b':' || *b == b'-' || *b == b'_')
            .count();
        let tag_name = name_slice[..name_len].to_ascii_lowercase();
        if tag_name == "svg" && !self_closing {
            svg_depth = if is_close { svg_depth.saturating_sub(1) } else { svg_depth + 1 };
        }
        // html5ever builds `<image>` as an `img` outside SVG: so does this pass.
        let tag_name = if tag_name == "image" && svg_depth == 0 { "img".to_owned() } else { tag_name };
        let attr_str = &name_slice[name_len..];
        if !self_closing && !matches!(tag_name.as_str(), "br" | "hr" | "img" | "meta" | "link" | "input" | "area" | "col" | "wbr") {
            if is_close {
                if hidden_stack.last().is_some_and(|t| t == &tag_name) {
                    hidden_stack.pop();
                }
            } else if !hidden_stack.is_empty() {
                hidden_stack.push(tag_name.clone());
            } else if attr_str.to_ascii_lowercase().contains("style") {
                let st = attr_str.to_ascii_lowercase().replace(' ', "");
                if st.contains("display:none") || st.contains("visibility:hidden") {
                    hidden_stack.push(tag_name.clone());
                }
            }
        }

        // Drop hostile active/embedded tags completely, and what's never shown with them
        // (a noscript's or template's pictures, an SVG's embedded page), so their pictures are
        // never promised (`sanitize` cleans the parsed tree after).
        if !is_close && matches!(tag_name.as_str(), "script" | "iframe" | "object" | "noscript" | "template" | "foreignobject" | "video" | "audio") {
            if self_closing {
                i = tag_end + 1;
            } else if let Some((_, close_end)) = find_closing_tag(s, tag_end + 1, &tag_name) {
                i = close_end;
            } else {
                break;
            }
            continue;
        }
        if is_close && matches!(tag_name.as_str(), "script" | "iframe" | "object" | "noscript" | "template" | "foreignobject" | "video" | "audio") {
            i = tag_end + 1;
            continue;
        }
        if matches!(tag_name.as_str(), "embed" | "base") {
            i = tag_end + 1;
            continue;
        }
        if !is_close && tag_name == "meta" {
            let attrs = parse_attrs(attr_str);
            if attr_val(&attrs, "http-equiv")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("refresh"))
            {
                i = tag_end + 1;
                continue;
            }
        }
        if !is_close && matches!(tag_name.as_str(), "style" | "title") {
            out.push_str(&s[i..=tag_end]);
            i = tag_end + 1;
            if !self_closing {
                if let Some((close_start, close_end)) = find_closing_tag(s, i, &tag_name) {
                    if tag_name == "style" {
                        out.push_str(&sans_fallback(&s[i..close_start]));
                        out.push_str(&s[close_start..close_end]);
                    } else {
                        out.push_str(&s[i..close_end]);
                    }
                    i = close_end;
                } else {
                    out.push_str(&s[i..]);
                    break;
                }
            }
            continue;
        }
        if tag_name == "form" {
            if is_close {
                out.push_str("</div>");
            } else {
                let attrs = parse_attrs(attr_str);
                out.push_str(&rebuild_safe_tag("div", &attrs, false, false));
            }
            i = tag_end + 1;
            continue;
        }
        // The title of the link a picture is in: a picture with no description of its own is
        // described by it (`<a title="Open the order"><img></a>` was hidden as a logo while
        // blocked, and so missing for sight and VoiceOver alike).
        if tag_name == "a" {
            if is_close {
                link_title = None;
            } else {
                let attrs = parse_attrs(attr_str);
                link_title = attr_val(&attrs, "title").map(|t| decode_basic_entities(t).trim().to_string()).filter(|t| !t.is_empty());
                // The links the byline counts services for, read as a browser reads the href.
                if let Some(href) = attr_val(&attrs, "href") {
                    link_hrefs.push(decode_attribute(href));
                }
            }
        }
        if !is_close && tag_name == "img" {
            let attrs = parse_attrs(attr_str);
            // The address as a browser reads it and as the list would request it: its entities
            // decoded once, trimmed once. Also fall back to `data-src` when `src` is empty or a
            // 1x1 blank GIF spacer, and normalize protocol-relative `//host/path` to `https://`.
            let raw_src = decode_attribute(attr_val(&attrs, "src").unwrap_or("")).trim().to_string();
            let data_src = attr_val(&attrs, "data-src")
                .map(|v| decode_attribute(v).trim().to_string())
                .filter(|v| !v.is_empty());
            let (chosen_src, src_rewritten) = if (raw_src.is_empty()
                || raw_src.starts_with("data:image/gif;base64,R0lGODlhAQAB"))
                && let Some(ds) = data_src
            {
                (normalize_remote_url(&ds), true)
            } else if raw_src.starts_with("//") {
                (normalize_remote_url(&raw_src), true)
            } else {
                (raw_src, false)
            };
            let src = chosen_src.as_str();
            let alt_raw = attr_val(&attrs, "alt").unwrap_or("");
            let mut alt_clean = decode_basic_entities(alt_raw).trim().to_string();
            // A template's unfilled description says nothing.
            if matches!(alt_clean.as_str(), "undefined" | "null" | "None" | "[object Object]") {
                alt_clean.clear();
            }
            if alt_clean.is_empty() && let Some(t) = &link_title {
                alt_clean = t.clone();
            }
            if !alt_clean.is_empty() {
                expected_alt_count += 1;
            }
            if is_remote_url(src) && block_remote(src) {
                let style_lower = attr_val(&attrs, "style").unwrap_or("").to_ascii_lowercase();
                let attr_w = parse_px_dim(attr_val(&attrs, "width"));
                let attr_h = parse_px_dim(attr_val(&attrs, "height"));
                let css_w = parse_css_px_decl(&style_lower, "width");
                let css_h = parse_css_px_decl(&style_lower, "height");
                let css_max_w = parse_css_px_decl(&style_lower, "max-width");
                let cached_dims = known_dims.and_then(|m| m.get(&crate::parsed(src)).copied());
                let w = css_w.or(attr_w).or(css_max_w);
                let h = css_h.or(attr_h);
                // A picture 100 px or more long and at most 2 thin is a rule (a divider's line), not
                // a pixel: it holds its place and Show brings it.
                let attr_tracker = attr_w.is_some_and(|v| v <= 2) && attr_h.is_some_and(|v| v <= 2);
                let attr_rule = matches!((attr_w, attr_h), (Some(a), Some(b)) if a.max(b) >= 100 && a.min(b) <= 2);
                let css_rule = matches!((css_w, css_h), (Some(a), Some(b)) if a.max(b) >= 100 && a.min(b) <= 2);
                let rule = !attr_tracker && (attr_rule || css_rule);
                // A tracking pixel declared 2 px or less in HTML attributes OR CSS stays a tracker
                // even if styled to stretch over the message (hostile h15-pictures.html).
                let style_compact = style_lower.replace(' ', "");
                let css_px = |name: &str| style_compact.split(';').find_map(|d| d.strip_prefix(name)).and_then(|v| v.trim_end_matches("!important").trim_end_matches("px").parse::<f32>().ok());
                let is_tiny_tracker = !rule
                    && (attr_w.is_some_and(|v| v <= 2)
                        || attr_h.is_some_and(|v| v <= 2)
                        || css_px("width:").is_some_and(|v| v <= 2.0)
                        || css_px("height:").is_some_and(|v| v <= 2.0));
                // The mark is the pass's own rule as it always was, or the app's verdict. A
                // marked picture is not put in the list at all, whatever key its address makes;
                // one with no key is still marked, just not counted (it has no service).
                let width = decode_attribute(attr_val(&attrs, "width").unwrap_or(""));
                let height = decode_attribute(attr_val(&attrs, "height").unwrap_or(""));
                let style_attr = decode_attribute(attr_val(&attrs, "style").unwrap_or(""));
                let app = verdict.map(|verdict| verdict(src, &width, &height, &style_attr));
                let marked = is_tiny_tracker || style_compact.contains("display:none") || app.as_ref().is_some_and(|v| v.tracker);
                if marked {
                    if let Some(key) = inbox_domain::url_key(src)
                        && tracker_keys.insert(key.clone())
                    {
                        tracker_urls.push(key);
                    }
                    if let Some(service) = app.and_then(|v| v.service)
                        && service_set.insert(service.clone())
                    {
                        tracker_services.push(service);
                    }
                } else {
                    blocked_img_urls.push(src.to_owned());
                    if hidden_stack.is_empty() && !rule && !style_compact.contains("visibility:hidden") {
                        missing_visible_picture = true;
                    }
                }
                // When images are allowed (Show was pressed) and this image still could not be
                // fetched (404, broken URL, offline, refused), degrade cleanly: circular avatars
                // get centered initials (from alt/title or adjacent sender name in the DOM), other
                // images fall back to their alt text.
                if images_allowed {
                    if marked || rule {
                        out.push_str(HIDDEN_PICTURE);
                    } else if is_round_avatar_attrs(&attrs, w, h) {
                        let title_clean = attr_val(&attrs, "title")
                            .map(|t| decode_basic_entities(t).trim().to_string())
                            .unwrap_or_default();
                        if let Some(initials) = initials_from_name(&alt_clean).or_else(|| initials_from_name(&title_clean)) {
                            let block = style_compact.contains("display:block");
                            let style_out = avatar_initials_style(w.unwrap_or(40), h.unwrap_or(40), block, "");
                            out.push_str(&with_sender_hooks(
                                &attrs,
                                format!("<span data-inbox-broken-img=\"1\" style=\"{style_out}\">{}</span>", escape_html_text(&initials)),
                            ));
                        } else {
                            // Leave a marked broken-avatar <img> so `degrade_broken_images` can
                            // inspect the adjacent name cell/container in the parsed DOM.
                            out.push_str(&broken_avatar_marker_tag(&attrs, w, h));
                        }
                    } else {
                        out.push_str(&with_sender_hooks(&attrs, broken_alt_box(&attrs, w, h, &alt_clean)));
                    }
                    i = tag_end + 1;
                    continue;
                }
                // While remote images are actively loading, keep non-tracker `<img>` elements as
                // real `<img>` tags with a local SVG placeholder carrying their cached intrinsic
                // or declared dimensions so author CSS, fit-to-column scaling, and baselines match
                // the loaded image with zero layout shift.
                if images_pending {
                    if marked {
                        out.push_str(HIDDEN_PICTURE);
                    } else {
                        let (pw, ph, no_size) = match (cached_dims, w, h) {
                            (Some((cw, ch)), _, _) => (cw, ch, false),
                            (None, Some(dw), Some(dh)) => (dw, dh, false),
                            (None, Some(dw), None) => (dw, (dw / 2).clamp(64, 300), false),
                            (None, None, Some(dh)) => (dh, dh, false),
                            (None, None, None) => (1, 1, true),
                        };
                        out.push_str(&pending_img_tag(&attrs, pw, ph, no_size));
                    }
                    i = tag_end + 1;
                    continue;
                }
                let w = w.or(cached_dims.map(|(cw, _)| cw));
                let h = h.or(cached_dims.map(|(_, ch)| ch));
                let is_small_icon = w.is_some_and(|v| v <= 36) || h.is_some_and(|v| v <= 36);
                // A rule holds its line's height, as wide as it may be up to its own width, and
                // paints nothing: as a sized box it imposed its width (Gmail's 600 x 1 "fix"
                // picture held a phone layout at 600 and it was zoomed out).
                if rule && let (Some(w), Some(h)) = (w, h) {
                    let (bw, bh) = if w >= h { (format!("width:100%;max-width:{w}px"), format!("height:{h}px")) } else { ("width:auto".to_owned(), format!("height:{h}px;max-height:100%")) };
                    out.push_str(&with_sender_hooks(&attrs, format!("<span data-inbox-blocked-img=\"1\" data-inbox-rule=\"1\" style=\"display:block;{bw};{bh};overflow:hidden\"></span>")));
                    i = tag_end + 1;
                    continue;
                }
                if marked {
                    out.push_str(HIDDEN_PICTURE);
                    i = tag_end + 1;
                    continue;
                }
                // The sender gave the picture's size (via HTML attributes or CSS): hold that exact
                // space so showing the images later moves nothing.
                if let (Some(w), Some(h), false) = (w, h, is_tiny_tracker) {
                    out.push_str(&with_sender_hooks(&attrs, reserved_box(&attrs, w, h, css_h, &alt_clean)));
                    i = tag_end + 1;
                    continue;
                }
                // A wide picture with only its width declared: reserve a quiet placeholder matching
                // its width and the email's background.
                if let (Some(w), None, false) = (w, h, is_tiny_tracker)
                    && w >= WIDE_PICTURE
                {
                    out.push_str(&with_sender_hooks(&attrs, reserved_box(&attrs, w, UNSPEC_HEIGHT, None, &alt_clean)));
                    i = tag_end + 1;
                    continue;
                }
                if is_tiny_tracker || alt_clean.is_empty() || is_small_icon {
                    out.push_str(HIDDEN_PICTURE);
                } else {
                    let chip = format!("<span data-inbox-blocked-img=\"1\" style=\"{chip_style}\">{}</span>", escape_html_text(&alt_clean));
                    out.push_str(&with_sender_hooks(&attrs, chip));
                }
                i = tag_end + 1;
                continue;
            }
            if src_rewritten && !src.is_empty() {
                // Emit normalized https:// src (from //host or data-src) so Blitz loads it.
                out.push_str("<img src=\"");
                out.push_str(&escape_html_text(src));
                out.push('"');
                for (k, v) in &attrs {
                    let lower = k.to_ascii_lowercase();
                    if lower == "src" || lower.starts_with("on") {
                        continue;
                    }
                    out.push(' ');
                    out.push_str(&lower);
                    out.push_str("=\"");
                    out.push_str(&escape_html_text(&decode_attribute(v)));
                    out.push('"');
                }
                out.push('>');
                i = tag_end + 1;
                continue;
            }
        }
        if tag_name == "font" {
            if is_close {
                out.push_str("</span>");
            } else {
                let attrs = parse_attrs(attr_str);
                let mut css = String::new();
                if let Some(c) = attr_val(&attrs, "color").map(str::trim).filter(|c| !c.is_empty()) {
                    css.push_str(&format!("color:{c};"));
                }
                if let Some(f) = attr_val(&attrs, "face").map(str::trim).filter(|f| !f.is_empty()) {
                    css.push_str(&format!("font-family:{f};"));
                }
                if let Some(sz) = attr_val(&attrs, "size").and_then(font_size_to_css) {
                    css.push_str(&format!("font-size:{sz};"));
                }
                if let Some(existing) = attr_val(&attrs, "style") {
                    css.push_str(existing);
                }
                for quote in ["&quot;", "&#34;", "&#x22;", "&#X22;", "&apos;", "&#39;", "&#x27;", "&#X27;"] {
                    css = css.replace(quote, "'");
                }
                let css = sans_fallback(&css);
                out.push_str("<span");
                if !css.is_empty() {
                    out.push_str(" style=\"");
                    out.push_str(&escape_html_text(&css));
                    out.push('"');
                }
                out.push('>');
            }
            i = tag_end + 1;
            continue;
        }

        let padded = matches!(tag_name.as_str(), "a" | "span") && attr_str.to_ascii_lowercase().contains("padding");
        if !is_close
            && (tag_name == "table" || padded || attr_str.to_ascii_lowercase().contains("font-family"))
            && let Some(tag) = with_style(&s[i..=tag_end], |style| {
                let fixed = sans_fallback(style);
                if tag_name == "table" {
                    zero_width_table(&fixed)
                } else if padded {
                    padded_button(&fixed)
                } else {
                    fixed
                }
            })
        {
            out.push_str(&tag);
            i = tag_end + 1;
            continue;
        }

        out.push_str(&s[i..=tag_end]);
        i = tag_end + 1;
    }

    PreprocessedHtml {
        html: out,
        blocked_img_urls,
        tracker_urls,
        expects_text_or_alts: expected_text_chars >= 40 || expected_alt_count >= 3,
        missing_picture_only: missing_visible_picture && expected_text_chars == 0 && expected_alt_count == 0,
        tracker_services,
        link_hrefs,
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Produce a self-contained, sanitized HTML document safe to write to a temp file and open in an
/// external browser ("Open in browser" escape hatch).
///
/// - Strips script, iframe, object, embed, base, meta refresh, external stylesheet links, form
///   actions, inline event handlers, and javascript: URLs.
/// - Blocks all remote content (replaces remote img tags with alt chips, strips remote CSS url()
///   and @import, and injects a strict Content-Security-Policy meta header).
/// - Embeds matching inline_parts (cid:) as data: URIs so inline attachments still display.
pub fn export_sanitized_html(raw_html: &[u8], inline_parts: &[InlinePart]) -> String {
    export_message(raw_html, inline_parts, &ExportOptions::default())
}

/// The message's own header, printed above its body in an export, so a printout says what it is.
#[derive(Clone, Debug, Default)]
pub struct ExportHeader {
    pub subject: String,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub date: String,
}

/// How `export_message` makes its page.
#[derive(Clone, Debug, Default)]
pub struct ExportOptions {
    /// Printed above the body; nothing when None.
    pub header: Option<ExportHeader>,
    /// The person showed this message's remote pictures (Show, or a sender they trust): the page
    /// loads them too. Otherwise they stay blocked, as in the app, and the header says so.
    pub remote_images: bool,
    /// The width (points) the reader laid the message out at: the sender's width rules are
    /// decided for it, so the page and its printout show what the person read. None leaves them
    /// to the browser.
    pub width_pt: Option<f32>,
}

/// `export_sanitized_html` with the message's header at the top and the person's choice about
/// remote pictures.
pub fn export_message(raw_html: &[u8], inline_parts: &[InlinePart], options: &ExportOptions) -> String {
    const MAX_EXPORT_DATA_URI_BYTES: usize = 48 * 1024 * 1024;
    export_message_with_limit(raw_html, inline_parts, options, MAX_EXPORT_DATA_URI_BYTES)
}

fn export_message_with_limit(raw_html: &[u8], inline_parts: &[InlinePart], options: &ExportOptions, max_data_uri_bytes: usize) -> String {
    let remote = options.remote_images;
    let text = String::from_utf8_lossy(raw_html);
    let s = strip_leading_xml_and_doctype(&text);
    let bytes = s.as_bytes();

    let mut cids: HashMap<String, (&str, &[u8])> = HashMap::with_capacity(inline_parts.len());
    for part in inline_parts {
        let key = normalize_cid(&part.content_id);
        if !key.is_empty() {
            let mime = if part.mime.trim().is_empty() {
                "application/octet-stream"
            } else {
                part.mime.trim()
            };
            cids.insert(key, (mime, part.bytes.as_slice()));
        }
    }

    let csp_meta = if remote {
        "<meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data: https:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'\">\n"
    } else {
        "<meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'\">\n"
    };
    let header = options.header.as_ref().map(|h| export_header(h, !remote && has_remote_pictures(s))).unwrap_or_default();
    // The reader's own type where the mail sets none (a browser's default is Times); the mail's
    // own styles come after and win.
    let csp_meta = format!("{csp_meta}<style>html{{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Helvetica,Arial,sans-serif;line-height:1.45}}</style>\n");
    let csp_meta = csp_meta.as_str();
    // With a header, the page's own head comes after it and the policy is put first instead.
    let header_inserted = header.is_empty();
    let mut out = String::with_capacity(s.len() + csp_meta.len() + header.len() + 128);
    out.push_str("<!DOCTYPE html>\n");
    let mut csp_inserted = false;
    let mut encoded_cids: HashMap<String, String> = HashMap::new();
    let mut inline_data_bytes = 0usize;
    let mut omitted_cids = false;

    let mut i = 0;
    // Inside an `<svg>`: html5ever keeps an `<image>` there as SVG's own (dropped later), and an
    // `img` written in its place would end the SVG early.
    let mut svg_depth = 0usize;
    while i < bytes.len() {
        let Some(rel_lt) = s[i..].find('<') else {
            out.push_str(&s[i..]);
            break;
        };
        if rel_lt > 0 {
            out.push_str(&s[i..i + rel_lt]);
            i += rel_lt;
        }
        if s[i..].starts_with("<!--") {
            if let Some(stop) = comment_end(bytes, i) {
                i = stop;
            } else {
                break;
            }
            continue;
        }
        let Some(tag_end) = find_tag_end(bytes, i + 1) else {
            out.push_str(&s[i..]);
            break;
        };
        let tag_inner = &s[i + 1..tag_end];
        let trimmed_inner = tag_inner.trim_start();
        let is_close = trimmed_inner.starts_with('/');
        let self_closing = !is_close && tag_inner.trim_end().ends_with('/');
        let name_slice = if is_close {
            &trimmed_inner[1..]
        } else {
            trimmed_inner
        };
        let name_len = name_slice
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b':' || *b == b'-' || *b == b'_')
            .count();
        let tag_name = name_slice[..name_len].to_ascii_lowercase();
        if tag_name == "svg" && !self_closing {
            svg_depth = if is_close { svg_depth.saturating_sub(1) } else { svg_depth + 1 };
        }
        // html5ever builds `<image>` as an `img` outside SVG: so does this pass.
        let tag_name = if tag_name == "image" && svg_depth == 0 { "img".to_owned() } else { tag_name };
        let attr_str = &name_slice[name_len..];

        if !is_close && matches!(tag_name.as_str(), "script" | "iframe" | "object") {
            if self_closing {
                i = tag_end + 1;
            } else if let Some((_, close_end)) = find_closing_tag(s, tag_end + 1, &tag_name) {
                i = close_end;
            } else {
                break;
            }
            continue;
        }
        if is_close && matches!(tag_name.as_str(), "script" | "iframe" | "object") {
            i = tag_end + 1;
            continue;
        }
        if matches!(tag_name.as_str(), "embed" | "base" | "link") {
            i = tag_end + 1;
            continue;
        }
        if !is_close && tag_name == "meta" {
            let attrs = parse_attrs(attr_str);
            if attr_val(&attrs, "http-equiv").is_some_and(|v| {
                v.trim().eq_ignore_ascii_case("refresh")
                    || v.trim().eq_ignore_ascii_case("content-security-policy")
            }) {
                i = tag_end + 1;
                continue;
            }
        }
        if !is_close && tag_name == "head" && !header_inserted {
            out.push_str("<head>\n");
            if !csp_inserted {
                out.push_str(csp_meta);
                csp_inserted = true;
            }
            i = tag_end + 1;
            continue;
        }
        if !is_close && tag_name == "body" {
            let attrs = parse_attrs(attr_str);
            out.push_str(&rebuild_safe_tag("body", &attrs, false, !remote));
            i = tag_end + 1;
            continue;
        }
        if !is_close && tag_name == "style" {
            out.push_str("<style>");
            i = tag_end + 1;
            if !self_closing {
                if let Some((close_start, close_end)) = find_closing_tag(s, i, "style") {
                    out.push_str(&if remote { s[i..close_start].to_owned() } else { strip_remote_css_urls(&s[i..close_start]) });
                    out.push_str("</style>");
                    i = close_end;
                } else {
                    out.push_str(&strip_remote_css_urls(&s[i..]));
                    out.push_str("</style>");
                    break;
                }
            }
            continue;
        }
        if tag_name == "form" {
            if is_close {
                out.push_str("</div>");
            } else {
                let attrs = parse_attrs(attr_str);
                out.push_str(&rebuild_safe_tag("div", &attrs, false, true));
            }
            i = tag_end + 1;
            continue;
        }
        if !is_close && tag_name == "img" {
            let mut attrs = parse_attrs(attr_str);
            let src = attr_val(&attrs, "src").unwrap_or("").trim().to_string();
            if starts_ci(&src, "cid:") {
                let key = normalize_cid(&src);
                if let Some((mime, data)) = cids.get(&key) {
                    let est = data.len().div_ceil(3).saturating_mul(4).saturating_add(mime.len() + 13);
                    if inline_data_bytes.saturating_add(est) <= max_data_uri_bytes {
                        let data_uri = encoded_cids
                            .entry(key)
                            .or_insert_with(|| format!("data:{mime};base64,{}", base64_encode(data)));
                        inline_data_bytes = inline_data_bytes.saturating_add(data_uri.len());
                        if let Some((_, v)) = attrs.iter_mut().find(|(k, _)| k == "src") {
                            *v = data_uri.clone();
                        }
                    } else {
                        omitted_cids = true;
                        if let Some((_, v)) = attrs.iter_mut().find(|(k, _)| k == "src") {
                            v.clear();
                        }
                    }
                    out.push_str(&rebuild_safe_tag("img", &attrs, true, true));
                    i = tag_end + 1;
                    continue;
                }
            }
            // A tracking pixel (declared 2 px or less) never loads, even with pictures shown.
            let tiny = parse_px_dim(attr_val(&attrs, "width")).is_some_and(|v| v <= 2) || parse_px_dim(attr_val(&attrs, "height")).is_some_and(|v| v <= 2);
            if is_remote_url(&src) && (!remote || tiny || !crate::guard::fetch_allowed(&src)) {
                let alt_clean = decode_basic_entities(attr_val(&attrs, "alt").unwrap_or(""))
                    .trim()
                    .to_string();
                let w = parse_px_dim(attr_val(&attrs, "width"));
                let h = parse_px_dim(attr_val(&attrs, "height"));
                if alt_clean.is_empty()
                    || w.is_some_and(|v| v <= 36)
                    || h.is_some_and(|v| v <= 36)
                {
                    out.push_str("<span style=\"display:none;\"></span>");
                } else {
                    out.push_str("<span style=\"display:inline-block;padding:5px 9px;border:1px dashed #cbd5e1;border-radius:4px;background:#f8fafc;color:#334155;font-size:13px;\">");
                    out.push_str(&escape_html_text(&alt_clean));
                    out.push_str("</span>");
                }
                i = tag_end + 1;
                continue;
            }
            out.push_str(&rebuild_safe_tag("img", &attrs, true, true));
            i = tag_end + 1;
            continue;
        }

        if is_close {
            out.push_str(&s[i..=tag_end]);
        } else if !tag_name.is_empty() {
            let attrs = parse_attrs(attr_str);
            out.push_str(&rebuild_safe_tag(&tag_name, &attrs, self_closing, !remote));
        } else {
            out.push_str(&s[i..=tag_end]);
        }
        i = tag_end + 1;
    }

    let mut rest = out.strip_prefix("<!DOCTYPE html>\n").unwrap_or(&out).to_owned();
    if omitted_cids {
        let note = "<p data-inbox-export-note=\"1\" style=\"color:#6e6e73;font:13px/1.45 -apple-system,BlinkMacSystemFont,'Segoe UI',Helvetica,Arial,sans-serif;margin:12px 0\">Some pictures were left out because this email is too large to export whole.</p>\n";
        if let Some(pos) = rest.to_ascii_lowercase().rfind("</body>") {
            rest.insert_str(pos, note);
        } else {
            rest.push_str(note);
        }
    }
    // The header goes first, before anything the mail wrote: some mail has its reply's text
    // before its own <body> (a quoted message's page pasted below it), and a header after
    // that tag sat in the middle of the page. The policy goes in the first head either way.
    let page = if header_inserted && csp_inserted {
        format!("<!DOCTYPE html>\n{rest}")
    } else {
        format!("<!DOCTYPE html>\n<head>\n{csp_meta}</head>\n{header}{rest}")
    };
    // Parsed, cleaned and written out again from the tree, as the app cleans what it shows: the
    // policy and the charset go first in its head (the mail's own meta tags are gone, a UTF-7
    // charset with them).
    let policy = csp_meta.split("<style>").next().unwrap_or(csp_meta);
    crate::sanitize::harden(&page, policy, options.width_pt, remote)
}

/// Whether the mail loads any picture from the network.
fn has_remote_pictures(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    lower.contains("src=\"http") || lower.contains("src='http") || lower.contains("src=http") || lower.contains("url(http") || lower.contains("url('http") || lower.contains("url(\"http")
}

/// The printed header: subject, then From, To, Cc and Date in a quiet table, set apart from
/// the mail by a rule; a line when remote pictures are blocked.
fn export_header(h: &ExportHeader, blocked: bool) -> String {
    let row = |name: &str, value: &str| {
        if value.trim().is_empty() {
            String::new()
        } else {
            format!("<tr><td style=\"color:#6e6e73;padding:1px 14px 1px 0;vertical-align:top;white-space:nowrap\">{name}</td><td style=\"padding:1px 0\">{}</td></tr>", escape_html_text(value))
        }
    };
    let mut s = String::from("<div data-inbox-export-header=\"1\" style=\"all:initial;display:block;box-sizing:border-box;font:13px/1.45 -apple-system,BlinkMacSystemFont,'Segoe UI',Helvetica,Arial,sans-serif;color:#1d1d1f;background:#ffffff;padding:18px 24px 14px;margin:0 0 18px;border-bottom:1px solid #d2d2d7\">");
    if !h.subject.trim().is_empty() {
        s.push_str(&format!("<div style=\"font-size:19px;line-height:1.3;font-weight:600;margin:0 0 10px\">{}</div>", escape_html_text(&h.subject)));
    }
    s.push_str("<table style=\"border-collapse:collapse;font:inherit;color:inherit\">");
    for (name, value) in [("From", &h.from), ("To", &h.to), ("Cc", &h.cc), ("Date", &h.date)] {
        s.push_str(&row(name, value));
    }
    s.push_str("</table>");
    if blocked {
        s.push_str("<div style=\"color:#6e6e73;margin-top:10px\">Remote pictures are blocked, as they were in Aplos Mail. Choose Show there to see them here.</div>");
    }
    s.push_str("</div>\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unfinished_character_codes_are_read_once() {
        assert_eq!(decode_basic_entities("&#72;&#x69; &#; &#1234567890; &#72"), decode_basic_entities("Hi &#; &#1234567890; &#72"));
        let t = std::time::Instant::now();
        assert_eq!(decode_basic_entities(&"&#".repeat(2_000)).len(), 4_000);
        assert!(t.elapsed() < std::time::Duration::from_secs(5), "took {:?}", t.elapsed());
    }

    #[test]
    fn export_message_embeds_inline_images_and_notes_when_limit_omits_extras() {
        let html = b"<html><body><img src=\"cid:a\"><img src=\"cid:a\"><img src=\"cid:a\"></body></html>";
        let inline = vec![InlinePart {
            content_id: "a".into(),
            mime: "image/png".into(),
            bytes: vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4, 5, 6, 7, 8],
        }];
        let full = export_message(html, &inline, &ExportOptions::default());
        assert_eq!(full.matches("data:image/png;base64,").count(), 3);
        assert!(!full.contains("Some pictures were left out"));

        // With a tight cap that fits only one copy, the extra copies are omitted with a notice.
        let capped = export_message_with_limit(html, &inline, &ExportOptions::default(), 64);
        assert_eq!(capped.matches("data:image/png;base64,").count(), 1);
        assert!(capped.contains("Some pictures were left out"));
    }

    #[test]
    fn exported_policy_names_no_fonts() {
        for remote_images in [false, true] {
            let page = export_message(b"<p>Hello</p>", &[], &ExportOptions { remote_images, ..ExportOptions::default() });
            assert!(page.contains("Content-Security-Policy"), "{page}");
            assert!(!page.contains("font-src"), "{page}");
        }
    }
}
