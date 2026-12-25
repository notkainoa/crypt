//! Readable plain text from sender HTML: what the reader shows until HTML rendering lands.
//! Blocks become lines, paragraphs and headings get a blank line after them, list items a
//! bullet, table cells a space; styles, scripts and images drop out and entities decode.

/// Elements whose whole content is dropped.
const SKIPPED: [&str; 4] = ["style", "script", "head", "title"];

pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    let mut skipping: Option<String> = None;
    while let Some(lt) = rest.find('<') {
        if skipping.is_none() {
            push_text(&mut out, &rest[..lt]);
        }
        rest = &rest[lt + 1..];
        let Some(gt) = rest.find('>') else {
            rest = "";
            break;
        };
        let tag = &rest[..gt];
        rest = &rest[gt + 1..];
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if let Some(skip) = &skipping {
            if closing && *skip == name {
                skipping = None;
            }
            continue;
        }
        if !closing && SKIPPED.contains(&name.as_str()) && !tag.ends_with('/') {
            skipping = Some(name);
            continue;
        }
        match (name.as_str(), closing) {
            ("br", _) => out.push('\n'),
            ("li", false) => {
                end_lines(&mut out, 1);
                out.push_str("• ");
            }
            ("p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "table" | "ul" | "ol", true) => end_lines(&mut out, 2),
            ("div" | "tr" | "li" | "blockquote", true) => end_lines(&mut out, 1),
            ("td" | "th", true) => out.push(' '),
            _ => {}
        }
    }
    if skipping.is_none() {
        push_text(&mut out, rest);
    }
    tidy(&out)
}

/// Ends the current line so that `n` line breaks follow the text so far. Empty blocks (a
/// spacer div, a cell holding only an image) add nothing, so they never open blank lines.
fn end_lines(out: &mut String, n: usize) {
    let trimmed = out.trim_end_matches([' ', '\t']).len();
    out.truncate(trimmed);
    if out.is_empty() {
        return;
    }
    let have = out.len() - out.trim_end_matches('\n').len();
    for _ in have..n {
        out.push('\n');
    }
}

fn push_text(out: &mut String, raw: &str) {
    // Line breaks in HTML source are only whitespace; tags make the lines.
    let raw = raw.replace(['\n', '\r', '\t'], " ");
    let mut rest = raw.as_str();
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let end = rest[..rest.floor_char_boundary(11)].find(';');
        let decoded = end.and_then(|e| entity(&rest[1..e]));
        match (end, decoded) {
            (Some(e), Some(c)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
}

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "nbsp" => ' ',
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "middot" => '·',
        "times" => '×',
        "pound" => '£',
        "mdash" => '—',
        "ndash" => '–',
        "hellip" => '…',
        "rsquo" => '’',
        "lsquo" => '‘',
        "rdquo" => '”',
        "ldquo" => '“',
        _ => {
            let n = name.strip_prefix('#')?;
            let code = match n.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => n.parse().ok()?,
            };
            char::from_u32(code)?
        }
    })
}

/// Collapses runs of spaces, trims each line and keeps at most one blank line between blocks.
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0;
    for line in text.split('\n') {
        let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            blank_run += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if blank_run > 0 { "\n\n" } else { "\n" });
        }
        blank_run = 0;
        out.push_str(&collapsed);
    }
    out
}

#[cfg(test)]
mod hardening_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn run_within<F>(name: &str, limit: Duration, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let t0 = Instant::now();
            f();
            let _ = tx.send(t0.elapsed());
        });
        match rx.recv_timeout(limit) {
            Ok(elapsed) => eprintln!("html_text probe {name}: {:.3}s", elapsed.as_secs_f64()),
            Err(_) => panic!("html_text probe {name} hung past {:.1}s", limit.as_secs_f64()),
        }
    }

    #[test]
    fn many_unclosed_ampersands_does_not_hang() {
        run_within("800k unclosed ampersands", Duration::from_secs(4), || {
            let input = "&".repeat(800_000);
            let out = html_to_text(&input);
            assert_eq!(out.len(), 800_000);
        });
    }

    #[test]
    fn seeded_mutation_fuzz() {
        let seeds: &[&str] = &[
            "<p>Hello &amp; welcome</p><div><br><li>item</li></div>",
            "<style>.a{color:red}</style><script>x</script><p>body &#x2019; &#128512;</p>",
            "<table><tr><td>\u{0130}stanbul</td><td>\u{212a}elvin</td></tr></table>",
            "<!-- comment --><p>&nbsp;&lt;&gt;&quot;&apos;</p>",
        ];
        let mut state: u64 = 0x51a7_9c3d_e8f0_1234;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let tokens = ["<", ">", "</style>", "<script>", "&", ";", "&#xD800;", "\0", "\u{0130}", "\u{212a}", "\u{202e}", "\u{0301}", "\r\n", "/"];
        let t0 = Instant::now();
        for i in 0..1000 {
            let mut s = seeds[i % seeds.len()].to_owned();
            for _ in 0..(next() % 8 + 1) {
                let tok = tokens[(next() as usize) % tokens.len()];
                let pos = s.floor_char_boundary((next() as usize) % (s.len() + 1));
                s.insert_str(pos, tok);
            }
            let _ = html_to_text(&s);
        }
        eprintln!("html_text 1000 seeded mutations: {:.3}s", t0.elapsed().as_secs_f64());
    }
}
