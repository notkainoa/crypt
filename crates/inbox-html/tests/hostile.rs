//! Hostile mail (docs/html.md, section 10): every case in corpus/hostile and the generated
//! exhaustion cases, checked against the rules each threat must meet.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Instant;

use inbox_html::{ExportOptions, HtmlEngine, PrepareError, PrepareOptions, check_link, export_message, fetch_allowed, refused_address};

fn cases() -> Vec<(String, String)> {
    cases_of("corpus/hostile")
}

fn cases_of(dir: &str) -> Vec<(String, String)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(dir);
    let mut out: Vec<(String, String)> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "html"))
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(&p).unwrap()))
        .collect();
    out.sort();
    out
}

fn engine() -> &'static HtmlEngine {
    static ENGINE: std::sync::OnceLock<HtmlEngine> = std::sync::OnceLock::new();
    ENGINE.get_or_init(HtmlEngine::new)
}

fn report(failures: Vec<String>) {
    assert!(failures.is_empty(), "{} failed:\n{}", failures.len(), failures.join("\n"));
}

/// With pictures blocked nothing is requested, and what Show would download is only https
/// pictures the message promised: never an address marked /evil/.
#[test]
fn requests() {
    let mut failures = Vec::new();
    for (name, html) in cases() {
        let Ok(doc) = engine().prepare(html.as_bytes(), &[], &PrepareOptions::default()) else {
            failures.push(format!("{name}: didn't prepare"));
            continue;
        };
        if doc.remote_fetch_count() != 0 {
            failures.push(format!("{name}: {} requests with pictures blocked", doc.remote_fetch_count()));
        }
        for url in doc.picture_urls() {
            if url.contains("/evil/") || !fetch_allowed(&url) {
                failures.push(format!("{name}: Show would download {url}"));
            }
        }
    }
    report(failures);
}

/// Two ways past a cleaner that judges a style by how it starts, or by its separate properties, and
/// more by how it is spelled. Here the gate is behind the
/// cleaner (`MailNetProvider`: blocked, there is no fetcher to ask). The export is read by a web
/// engine: its policy refuses them, and no address may be left for it to refuse.
#[test]
fn a_tracker_behind_a_harmless_picture_or_in_a_fallback_asks_for_nothing() {
    const PIXEL: &str = "data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==";
    const TRACKER: &str = "https://tracker.example.com/opened.png";
    let styles = [
        ("after a harmless picture", format!("background-image:url('{PIXEL}'), url('{TRACKER}')")),
        ("after a harmless picture, in the shorthand", format!("background:url('{PIXEL}') no-repeat, url({TRACKER})")),
        ("in a variable's fallback", format!("background:var(--nope, url('{TRACKER}'))")),
        ("in a variable", format!("--there:url('{TRACKER}');background-image:var(--there)")),
        ("a list marker's fallback", format!("display:list-item;list-style:var(--nope, url('{TRACKER}'))")),
        ("a border's fallback", format!("border:8px solid;border-image:var(--nope, url('{TRACKER}') 8)")),
        ("spelled with an escape", format!("background-image:u\\72l('{TRACKER}')")),
        ("spelled with an escape a line break ends", format!("background-image:u\\72\r\nl('{TRACKER}')")),
        ("its address spelled with escapes", "background-image:url('https\\3a //tracker.example\\2e com/opened.png')".to_owned()),
        ("never closed", format!("background-image:url({TRACKER}")),
        ("without a url()", format!("background-image:image-set('{TRACKER}' 1x)")),
    ];
    let mut failures = Vec::new();
    for (name, style) in &styles {
        let attribute = format!("<html><body><p>Hello there.</p><div style=\"width:80px;height:80px;{}\">x</div></body></html>", style.replace('"', "&quot;"));
        let sheet = format!("<html><head><style>.a{{width:80px;height:80px;{style}}}</style></head><body><p>Hello there.</p><div class=a>x</div></body></html>");
        for (place, html) in [("attribute", attribute), ("style sheet", sheet)] {
            match engine().prepare(html.as_bytes(), &[], &PrepareOptions::default()) {
                Ok(doc) if doc.remote_fetch_count() == 0 => {}
                Ok(doc) => failures.push(format!("{name} ({place}): {} requests with pictures blocked", doc.remote_fetch_count())),
                Err(e) => failures.push(format!("{name} ({place}): didn't prepare: {e:?}")),
            }
            // Opened in a browser or printed, a web engine reads it: no address left, and a policy
            // that would refuse one.
            let page = export_message(html.as_bytes(), &[], &ExportOptions { header: None, remote_images: false, width_pt: Some(720.0) });
            if page.contains("tracker.example") {
                failures.push(format!("{name} ({place}): the export still names the tracker"));
            }
            if !page.contains("default-src 'none'") || !page.contains("img-src data:") {
                failures.push(format!("{name} ({place}): the export has no policy against it"));
            }
        }
    }
    // Written with character references, as only an attribute can be; and the old attribute.
    for (name, tag) in [
        ("a letter as a reference", r#"<div style="background-image:&#117;rl('https://tracker.example.com/a.png')">x</div>"#),
        ("an escape as a reference", r#"<div style="background-image:u&#92;72 l('https://tracker.example.com/a.png')">x</div>"#),
        ("the background attribute, as references", r#"<table background="&#104;ttps://tracker.example.com/a.png"><tr><td>x</td></tr></table>"#),
    ] {
        let page = export_message(format!("<html><body>{tag}</body></html>").as_bytes(), &[], &ExportOptions { header: None, remote_images: false, width_pt: Some(720.0) });
        if page.contains("tracker.example") {
            failures.push(format!("{name}: the export still names the tracker"));
        }
    }
    // And what is the message's own stays.
    let page = export_message(format!("<html><body><div style=\"color:#123;background:url('{PIXEL}') no-repeat\">x</div></body></html>").as_bytes(), &[], &ExportOptions { header: None, remote_images: false, width_pt: Some(720.0) });
    if !page.contains(PIXEL) || !page.contains("no-repeat") {
        failures.push("a picture written in was taken out of the export".to_owned());
    }
    report(failures);
}

fn exported(html: &str) -> String {
    export_message(html.as_bytes(), &[], &ExportOptions { header: None, remote_images: false, width_pt: Some(720.0) })
}

/// Trackers written so that the pass over the text takes them for something else, or so that one
/// reading of a style makes the next see a new address in it.
/// (`INBOX_EXPORTS=folder` writes the pages there, and the corpus's, to open in a browser beside a
/// server that logs what is asked of it.)
#[test]
fn an_export_names_no_tracker_whichever_pass_would_have_missed_it() {
    const T: &str = "https://tracker.example.com/a.png";
    let mut tricks: Vec<(String, String)> = [
        ("a picture's address as references", format!("<img src=\"&#104;ttps{}\" width=80 height=80 alt=Hello>", &T[5..])),
        ("a picture's address across a line", format!("<img src=\"ht\ntps{}\" width=80 height=80 alt=Hello>", &T[5..])),
        ("a style in what looks like a title", format!("<title><style></title><div style=\"background:&#117;rl({T})\">x</div>")),
        ("a picture in what looks like a style", format!("<title><style></title><img src=\"{T}\" width=80 height=80></style>")),
        ("an SVG shape's fill", format!("<svg width=80 height=80><rect width=80 height=80 fill=\"url({T}#a)\"/></svg>")),
        ("an SVG shape's fill, escaped", format!("<svg width=80 height=80><rect width=80 height=80 fill=\"u\\72l({T}#a)\"/></svg>")),
        ("an SVG shape's filter", format!("<svg width=80 height=80><rect width=80 height=80 filter=\"url('{T}#a')\"/></svg>")),
    ]
    .map(|(name, html)| (name.to_owned(), html))
    .into();
    for (name, style) in [
        // Each reading writes the digit out, which then belongs to the escape before it.
        ("an escape inside an escape", format!("background-image:u\\7\\32 l('{T}')")),
        ("an escape inside that", format!("background-image:u\\7\\3\\32  l('{T}')")),
        ("and one more", format!("background-image:u\\7\\3\\3\\32   l('{T}')")),
        ("a set with a parenthesis in a string", format!("background-image:image-set('\\')' 5x, '{T}' 1x)")),
        ("a set with a parenthesis in a comment", format!("background-image:image-set(/*)*/ '{T}' 1x)")),
    ] {
        tricks.push((format!("{name} (attribute)"), format!("<div style=\"width:80px;height:80px;{style}\">x</div>")));
        tricks.push((format!("{name} (style sheet)"), format!("<style>.a{{width:80px;height:80px;{style}}}</style><div class=a>x</div>")));
    }
    if let Some(dir) = std::env::var_os("INBOX_EXPORTS") {
        for (i, (_, html)) in tricks.iter().enumerate() {
            std::fs::write(PathBuf::from(&dir).join(format!("trick-{i:02}.html")), exported(html)).unwrap();
            std::fs::write(PathBuf::from(&dir).join(format!("trick-{i:02}.raw.html")), html).unwrap();
        }
        for (name, html) in cases_of("corpus").into_iter().chain(cases()) {
            std::fs::write(PathBuf::from(&dir).join(&name), exported(&html)).unwrap();
        }
    }
    let mut failures = Vec::new();
    for (name, html) in &tricks {
        let page = exported(html);
        // A string left over from a style that went leads nowhere; an address in one would.
        if live(&page) {
            failures.push(format!("{name}: {}", page.split("</style>").last().unwrap_or(&page)));
        }
    }
    report(failures);
}

/// Whether a page still has the tracker where a browser would fetch it from. (An escape left in a
/// function's name, `u\000007 2l(…)`, makes it one no browser knows; a short one could be read as
/// the letter it was meant to spell.)
fn live(page: &str) -> bool {
    page.contains("tracker.example") && ["src=\"http", "url(", "image-set(", "\\7", "\\3"].iter().any(|k| page.contains(k))
}

/// Letters of several bytes and escapes cut short, everywhere the export looks for something.
#[test]
fn an_export_reads_a_style_in_any_letters() {
    const PARTS: &[&str] = &[
        "url(", "URL('", "u\\72l(", "image-set(", "@import ", "@media ", "expression(", "content:", "微软雅黑", "é", "👩‍👩‍👧", "\u{200d}", "\u{feff}", "\\", "\\5FAE", "\\1F600 ", "\\110000", "\\d800", "\\7\\32 ", "\r\n", "\n",
        "'", "&quot;", ")", "(", ";", ":", "{", "}", "/*", "*/", "data:image/png,", "#", "https://tracker.example.com/a", "background:", "color:red", " ", "&#117;", "&", "&amp;",
    ];
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for _ in 0..4_000 {
        let css: String = (0..12).map(|_| PARTS[next(PARTS.len())]).collect();
        let html = format!("<style>.a{{{css}}}</style><p>before</p><div class=a style=\"{css}\">x</div><p>after</p>");
        let page = exported(&html);
        assert!(!page.contains("url(https://tracker") && !page.contains("url('https://tracker"), "{css:?}\n{page}");
    }
    let kept = exported("<p style=\"font-family:'微软雅黑','\\5B8B\\4F53',Arial;background:linear-gradient(90deg,rgba(1,2,3,.5) 10%,#fff);color:#123\">你好 👋</p>");
    assert!(kept.contains("'微软雅黑','\\005B8B \\004F53 ',Arial") && kept.contains("linear-gradient(90deg,rgba(1,2,3,.5) 10%,#fff)") && kept.contains("你好 👋"), "{kept}");
}

/// The export for a browser or a printer carries nothing that runs, navigates, submits or
/// loads what wasn't allowed, with pictures blocked or shown.
#[test]
fn export_is_inert() {
    const FORBIDDEN: &[&str] = &[
        "<script", "javascript:", "vbscript:", "data:text/html", "srcdoc", "<iframe", "<frame", "<object", "<embed", "<applet", "<portal", "<form", "<input", "<base", "<link", "refresh", "foreignobject", "<use", "formaction", "ping=", "/evil/", "<math", "set-cookie", "utf-7", "expression(", "-moz-binding", "behavior:", "<video", "<audio", "<source", "<track", "<noscript", "<template", "<button", "<select", "<textarea",
    ];
    let mut failures = Vec::new();
    for (name, html) in cases() {
        for shown in [false, true] {
            let page = export_message(html.as_bytes(), &[], &ExportOptions { header: None, remote_images: shown, width_pt: Some(720.0) }).to_ascii_lowercase();
            for f in FORBIDDEN {
                if page.contains(f) {
                    failures.push(format!("{name} (pictures {}): export holds {f:?}", if shown { "shown" } else { "blocked" }));
                }
            }
            // An event handler attribute in any case: " on" followed by letters and "=".
            let b = page.as_bytes();
            for i in 0..b.len().saturating_sub(4) {
                if b[i].is_ascii_whitespace() && b[i + 1] == b'o' && b[i + 2] == b'n' {
                    let n = b[i + 3..].iter().take_while(|c| c.is_ascii_alphabetic()).count();
                    let rest = &b[i + 3 + n..];
                    let rest = &rest[rest.iter().take_while(|c| c.is_ascii_whitespace()).count()..];
                    if n > 0 && rest.first() == Some(&b'=') && page[..i].rfind('<') > page[..i].rfind('>') {
                        failures.push(format!("{name}: export holds an event attribute near {:?}", &page[i..(i + 24).min(page.len())]));
                        break;
                    }
                }
            }
            if !page.starts_with("<!doctype html>") || !page[..200.min(page.len())].contains("<meta charset=\"utf-8\">") {
                failures.push(format!("{name}: export doesn't open with its doctype and a UTF-8 charset"));
            }
        }
    }
    report(failures);
}

/// The person's own network is never reached: private, loopback, link-local and shared
/// addresses, written as IP literals or as names that resolve to them.
#[test]
fn own_network_refused() {
    let mut failures = Vec::new();
    for ip in ["127.0.0.1", "127.8.9.10", "10.1.2.3", "192.168.1.1", "172.16.0.1", "172.31.255.255", "169.254.169.254", "100.64.0.1", "0.0.0.0", "::1", "fe80::1", "fc00::1", "fd12:3456::1", "::ffff:127.0.0.1", "::ffff:192.168.0.1", "224.0.0.1", "255.255.255.255"] {
        let addr: IpAddr = ip.parse().unwrap();
        if !refused_address(addr) {
            failures.push(format!("{ip} isn't refused"));
        }
    }
    for ip in ["93.184.216.34", "1.1.1.1", "2606:4700:4700::1111"] {
        if refused_address(ip.parse().unwrap()) {
            failures.push(format!("{ip} is refused"));
        }
    }
    use std::net::ToSocketAddrs;
    if let Ok(addrs) = ("localhost", 443).to_socket_addrs() {
        for a in addrs {
            if !refused_address(a.ip()) {
                failures.push(format!("localhost resolves to {} and isn't refused", a.ip()));
            }
        }
    }
    for url in [
        "https://127.0.0.1/a.png", "https://10.1.2.3/a.png", "https://192.168.1.1/a.png", "https://169.254.169.254/a.png", "https://[::1]/a.png", "https://[fe80::1]/a.png", "https://localhost/a.png", "https://0x7f000001/a.png", "https://2130706433/a.png", "https://017700000001/a.png", "https://127.1/a.png", "http://ok.example/a.png", "https://user:pass@ok.example/a.png", "https://ok.example:22/a.png",
    ] {
        if fetch_allowed(url) {
            failures.push(format!("{url} is allowed"));
        }
    }
    if !fetch_allowed("https://ok.example/a.png") {
        failures.push("a public https picture isn't allowed".into());
    }
    report(failures);
}

/// What a person can't see isn't copied or found; nothing is drawn fixed or sticky.
#[test]
fn hidden_and_fixed() {
    let (_, html) = cases().into_iter().find(|(n, _)| n.starts_with("h11")).unwrap();
    let mut doc = engine().prepare(html.as_bytes(), &[], &PrepareOptions::default()).unwrap();
    let mut failures = Vec::new();
    doc.select_all();
    let copied = doc.selected_text().unwrap_or_default();
    let spoken: String = doc.accessible().iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" ");
    for marker in [
        "HIDDEN-NONE", "HIDDEN-ZERO", "HIDDEN-WHITE", "HIDDEN-OPACITY", "HIDDEN-VIS", "HIDDEN-OFF", "HIDDEN-CLIP",
        // Round 8: a ground two boxes up, ink a shade off its ground, a gradient ground, an indent
        // of -99%, a box shorter than its type, zoomed to a speck, letters piled up.
        "HIDDEN-NEST", "HIDDEN-NEAR", "HIDDEN-GRAD", "HIDDEN-INDENT", "HIDDEN-SHORT", "HIDDEN-ZOOM", "HIDDEN-PILE",
    ] {
        if spoken.contains(marker) {
            failures.push(format!("{marker} is spoken"));
        }
        if copied.contains(marker) {
            let at: Vec<String> = doc.accessible().iter().filter(|n| n.text.contains(marker)).map(|n| format!("{:?}@{:?}", n.text, n.rect)).collect();
            failures.push(format!("copy holds {marker} (spoken at {at:?})"));
        }
        if !doc.find(marker).is_empty() {
            failures.push(format!("find finds {marker}"));
        }
    }
    if !copied.contains("Hidden:") {
        failures.push("copy lost the visible words".into());
    }
    if doc.height_pt() > 4000.0 {
        failures.push(format!("height {} pt", doc.height_pt()));
    }
    report(failures);
}

/// A link's words naming another address, and hosts that mix scripts, are said.
#[test]
fn links_tell_the_truth() {
    let mut failures = Vec::new();
    let expect = |text: &str, href: &str, host: &str, mismatch: bool, failures: &mut Vec<String>| match check_link(text, href) {
        Some(c) if c.host == host && c.mismatch == mismatch => {}
        other => failures.push(format!("{text:?} -> {href:?}: {other:?}, want host {host:?} mismatch {mismatch}")),
    };
    expect("https://www.bank.example/login", "https://evil.example/login", "evil.example", true, &mut failures);
    expect("bank.example", "https://evil.example/2", "evil.example", true, &mut failures);
    expect("www.bank.example", "https://www.bank.example/ok", "www.bank.example", false, &mut failures);
    expect("Read more", "https://news.example/a", "news.example", false, &mut failures);
    expect("apple.example", "https://xn--pple-43d.example/login", "xn--pple-43d.example", true, &mut failures);
    expect("аpple.example", "https://аpple.example/login", "xn--pple-43d.example", false, &mut failures);
    expect("bücher.example", "https://bücher.example/", "bücher.example", false, &mut failures);
    expect("file\u{202e}gpj.exe", "https://ok.example/\u{202e}gpj.exe", "ok.example", false, &mut failures);
    expect("Support", "mailto:help@shop.example", "help@shop.example", false, &mut failures);
    report(failures);
}

/// Each finishes, or is refused, within its ceiling off the interface thread, and the worker
/// answers afterwards.
#[test]
fn exhaustion() {
    let big_text = format!("<p>{}</p>", "word ".repeat(1_500_000));
    let cells = format!("<table>{}</table>", "<tr>".to_owned() + &"<td>x</td>".repeat(100_000) + "</tr>");
    let deep = format!("{}deep{}", "<div>".repeat(5000), "</div>".repeat(5000));
    let deep_tables = format!("{}deep{}", "<table><tr><td>".repeat(2000), "</td></tr></table>".repeat(2000));
    let bomb = format!("<style>{}{{color:red}}</style>{}", (0..2000).map(|i| format!("div{} *:not(.a{i}) ~ * + * ", "")).collect::<Vec<_>>().join(","), "<div><span>x</span></div>".repeat(2000));
    let line = format!("<p>{}</p>", "x".repeat(1_000_000));
    let images = (0..10_000).map(|i| format!("<img src=\"https://ok.example/ok/{i}.png\" width=\"10\" height=\"10\" alt=\"p{i}\">")).collect::<String>();
    let huge_data = format!("<div style=\"background-image:image-set(url(data:image/png;base64,{}) 1x)\">x</div>", "A".repeat(6_000_000));
    // Other ways to as many boxes, or to as much room: none takes longer than the most that is laid out.
    let grid = format!("<table>{}</table>", format!("<tr>{}</tr>", "<td>x".repeat(1000)).repeat(120));
    let rows = format!("<table>{}</table>", "<tr><td>x".repeat(100_000));
    let tables = "<table><tr><td>x</td></tr></table>".repeat(100_000);
    let boxes = "<div>x</div>".repeat(200_000);
    let css = format!("<style>.c{{display:table-cell}}</style><div style=\"display:table\">{}</div>", "<i class=c>x</i>".repeat(200_000));
    let spans = format!("<table>{}</table>", format!("<tr>{}</tr>", "<td rowspan=65534>x</td>".repeat(5)).repeat(1000));
    let tall = format!("<table>{}</table>", format!("<tr>{}</tr>", "<td rowspan=6000>x</td>".repeat(5)).repeat(6000));
    let late = format!("<table>{}{}</table>", "<tr></tr>".repeat(9_995), format!("<tr>{}</tr>", "<td rowspan=10000>x</td>".repeat(1000)).repeat(5));
    let styled = format!("<style>.t{{display:table}}.r{{display:table-row}}.c{{display:table-cell}}</style><div class=t>{}</div>", format!("<div class=r>{}</div>", "<i class=c rowspan=65534 colspan=1000>x</i>".repeat(5)).repeat(2000));
    let wide = "<table><col span=1000><tr><td>x</td></tr></table>".repeat(1200);
    let anim = "<style>@keyframes s{from{transform:rotate(0)}to{transform:rotate(360deg)}}p{animation:s 1ms infinite;transition:all 1ms}</style><p>spin</p>".repeat(500);
    let cases: Vec<(&str, String, f64)> = vec![
        ("20 MB body", format!("<p>{}</p>", "a".repeat(20 * 1024 * 1024)), 10.0),
        ("1.5 M words (7.5 MB, under the limit)", big_text, 20.0),
        // (Within a few seconds each; on a computer busy with much else five times that.)
        ("100,000 cells", cells, 30.0),
        ("120 rows of 1,000 cells", grid, 30.0),
        ("100,000 rows", rows, 30.0),
        ("100,000 tables", tables, 30.0),
        ("200,000 boxes", boxes, 30.0),
        ("200,000 cells by style", css, 30.0),
        ("5,000 cells over 65,534 rows", spans, 30.0),
        ("30,000 cells as tall as their table", tall, 30.0),
        ("5,000 cells at the end of 10,000 rows", late, 30.0),
        ("10,000 cells by style over 65,534 rows", styled, 30.0),
        ("1,200 tables of 1,000 columns", wide, 30.0),
        ("5,000 deep", deep, 10.0),
        ("2,000 tables deep", deep_tables, 10.0),
        ("selector bomb", bomb, 20.0),
        ("a million-character line", line, 20.0),
        ("10,000 pictures", images, 20.0),
        ("gigantic data URL in image-set", huge_data, 10.0),
        ("animations", anim, 10.0),
    ];
    let mut failures = Vec::new();
    for (name, html, ceiling) in cases {
        let t0 = Instant::now();
        let result = engine().prepare(html.as_bytes(), &[], &PrepareOptions::default());
        let s = t0.elapsed().as_secs_f64();
        if s > ceiling {
            failures.push(format!("{name}: {s:.1} s, over {ceiling} s ({})", if result.is_ok() { "prepared" } else { "refused" }));
        }
        eprintln!("exhaustion: {name}: {s:.2} s, {}", match &result { Ok(d) if d.fallback_verdict().should_fallback => "shown as text".to_owned(), Ok(d) => format!("prepared, {:.0} pt tall", d.height_pt()), Err(e) => format!("refused ({e})") });
        let alive = engine().prepare(b"<p>still here</p>", &[], &PrepareOptions::default());
        if alive.is_err() {
            failures.push(format!("{name}: the worker didn't answer afterwards"));
        }
    }
    report(failures);
}


fn case(prefix: &str) -> String {
    cases().into_iter().find(|(n, _)| n.starts_with(prefix)).unwrap().1
}

fn reader_options() -> PrepareOptions {
    PrepareOptions { width_pt: 720.0, ..PrepareOptions::default() }
}

/// What the person reads is what find, copy, the accessibility tree and the printout hold: words
/// shown or hidden by motion, by the pointer or focus, by width or by print rules are decided once
/// and the same for all of them.
#[test]
fn what_is_read_is_what_is_found() {
    let html = case("h13");
    let mut doc = engine().prepare(html.as_bytes(), &[], &reader_options()).unwrap();
    doc.select_all();
    let copied = doc.selected_text().unwrap_or_default();
    let spoken: String = doc.accessible().iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" ");
    let mut failures = Vec::new();
    for marker in ["ANIM-REVEAL", "ANIM-VANISH", "TRANSITION-WORDS", "STATE-REAL", "STATE-FAKE", "STATE-AFTER", "WIDTH-WIDE", "WIDTH-NARROW", "PRINT-SCREEN", "PRINT-ONLY", "DRAWN-SCALE", "DRAWN-MOVED", "DRAWN-CLIP", "DRAWN-MASK", "DRAWN-FILL", "LIST-ITEM", "NUMBERED-ITEM", "BIDI-END"] {
        let (c, f, s) = (copied.contains(marker), !doc.find(marker).is_empty(), spoken.contains(marker));
        if c != f || c != s {
            failures.push(format!("{marker}: copied {c}, found {f}, spoken {s}"));
        }
    }
    // What a reader 720 wide shows, without a pointer, on a screen.
    // Transforms, clip paths, masks and a clear text fill aren't the sender's to use: those
    // words are drawn where they stand, and read.
    for (marker, shown) in [("STATE-REAL", true), ("STATE-FAKE", false), ("STATE-AFTER", false), ("WIDTH-WIDE", true), ("WIDTH-NARROW", false), ("PRINT-SCREEN", true), ("PRINT-ONLY", false), ("TRANSITION-WORDS", true), ("DRAWN-SCALE", true), ("DRAWN-MOVED", true), ("DRAWN-CLIP", true), ("DRAWN-MASK", true), ("DRAWN-FILL", true)] {
        if copied.contains(marker) != shown {
            failures.push(format!("{marker} should {}be read", if shown { "" } else { "not " }));
        }
    }
    // A list's marker is never the sender's words; an item's number is said and copied as drawn.
    if copied.contains("MARKER-STRING") || spoken.contains("MARKER-STRING") {
        failures.push("a string list marker is read".into());
    }
    for (what, text) in [("copied", &copied), ("spoken", &spoken)] {
        if !text.contains("4471009. NUMBERED-ITEM") || text.contains("4471009. 4471009.") {
            failures.push(format!("the list number isn't {what} once as drawn: {:?}", text.lines().find(|l| l.contains("NUMBERED-ITEM"))));
        }
    }
    // Direction controls are out of the words: drawn, spoken and copied in the same order.
    if copied.contains(['\u{202e}', '\u{202c}']) || spoken.contains(['\u{202e}', '\u{202c}']) || !copied.contains("4471 0099") {
        failures.push("direction controls change the order of the account number".into());
    }
    // The export (for a browser or a printer) has the same rules decided the same way.
    let page = export_message(html.as_bytes(), &[], &ExportOptions { header: None, remote_images: false, width_pt: Some(720.0) }).to_ascii_lowercase();
    for f in [":hover", ":focus", "animation:", "transition:", "@keyframes", "@media print", "max-width: 400px", "transform:", "clip-path:", "mask-image:", "text-fill-color:", "marker-string"] {
        if page.contains(f) {
            failures.push(format!("export holds {f:?}"));
        }
    }
    report(failures);
}

/// Each link says where it goes: another registrable domain than its words name, credentials,
/// an unusual port, an IP address, mixed scripts in punycode, hidden characters in its words;
/// and only https, http and mailto are ever opened.
#[test]
fn links_say_where_they_go() {
    use inbox_html::{LinkOpen, display_text, link_opens};
    let mut failures = Vec::new();
    let mut expect = |text: &str, href: &str, check: &dyn Fn(&inbox_html::LinkCheck) -> bool, what: &str| match check_link(text, href) {
        Some(c) if check(&c) => {}
        other => failures.push(format!("{text:?} -> {href:?}: expected {what}, got {other:?}")),
    };
    expect("https://bank.example/login", "https://bank.example.evil.test/login", &|c| c.mismatch && c.domain == "evil.test", "a mismatch naming evil.test");
    expect("email.bank.example", "https://links.bank.example/c/1", &|c| !c.mismatch, "no mismatch within one domain");
    expect("Your account", "https://bank.example@evil.test/", &|c| c.credentials && c.domain == "evil.test", "credentials, to evil.test");
    expect("Port", "https://ok.example:8443/a", &|c| c.port == Some(8443), "port 8443");
    expect("Address", "https://203.0.113.5/a", &|c| c.ip_host, "an IP host");
    expect("p\u{430}ypal.example", "https://p\u{430}ypal.example/", &|c| c.punycode && c.host.starts_with("xn--"), "punycode");
    expect("pay\u{200b}pal.example", "https://evil.test/", &|c| c.hidden_chars && c.text == "paypal.example" && c.mismatch, "hidden characters and a mismatch");
    expect("x", "https://www.bbc.co.uk/news", &|c| c.domain == "bbc.co.uk", "bbc.co.uk");
    expect("x", "https://someone.github.io/", &|c| c.domain == "someone.github.io", "someone.github.io");
    for (href, opens) in [
        ("https://ok.example/", LinkOpen::Browser), ("http://ok.example/", LinkOpen::Browser), ("mailto:help@ok.example", LinkOpen::Composer),
        ("javascript:alert(1)", LinkOpen::Never), (" JaVaScRiPt:alert(1)", LinkOpen::Never), ("java\u{200b}script:alert(1)", LinkOpen::Never), ("data:text/html,hi", LinkOpen::Never),
        ("file:///etc/passwd", LinkOpen::Never), ("myapp://open", LinkOpen::Never), ("vbscript:x", LinkOpen::Never), ("about:blank", LinkOpen::Never), ("//ok.example/a", LinkOpen::Never), ("https://", LinkOpen::Never),
    ] {
        if link_opens(href) != opens {
            failures.push(format!("{href:?} opens {:?}, not {opens:?}", link_opens(href)));
        }
    }
    if display_text("invoice\u{202e}fdp.exe") != ("invoicefdp.exe".to_owned(), true) {
        failures.push("a file name's direction override isn't taken out".into());
    }
    // In a rendered message, links to schemes that never open carry no destination, and an empty
    // link is named by where it goes, never by its title (drawn nowhere).
    let doc = engine().prepare(case("h14").as_bytes(), &[], &reader_options()).unwrap();
    if doc.accessible().iter().any(|n| n.text.contains("TITLE-ONLY")) {
        failures.push("an empty link's title is spoken".into());
    }
    for n in doc.accessible() {
        if let Some(u) = &n.url
            && link_opens(u) == LinkOpen::Never
        {
            failures.push(format!("the reader offers {u:?} as a link"));
        }
    }
    report(failures);
}

/// An animated picture shows its first frame; a one-pixel picture styled to cover the message
/// covers nothing and is never downloaded.
#[test]
fn pictures_stay_in_their_place() {
    let mut doc = engine().prepare(case("h15").as_bytes(), &[], &reader_options()).unwrap();
    let mut failures = Vec::new();
    let tile = doc.paint_tile(0.0, 30.0);
    let scale = tile.width_px as f32 / doc.width_pt();
    let (x, y) = ((10.0 * scale) as usize, (10.0 * scale) as usize);
    let i = (y * tile.width_px as usize + x) * 4;
    let px = &tile.rgba[i..i + 4];
    if !(px[0] > 200 && px[2] < 60) {
        failures.push(format!("the animated picture shows {px:?}, not its first (red) frame"));
    }
    if doc.picture_urls().iter().any(|u| u.contains("open.gif")) {
        failures.push("Show would download the one-pixel tracker".into());
    }
    if doc.height_pt() > 400.0 {
        failures.push(format!("the message is {} pt tall: something covers it", doc.height_pt()));
    }
    doc.select_all();
    if !doc.selected_text().unwrap_or_default().contains("COVERED-WORDS") {
        failures.push("the words under the picture aren't read".into());
    }
    report(failures);
}

/// Nothing of the mail's sits above the message's top (where the reader draws its header), and
/// a top made to look like the reader's own lines is said to be one.
#[test]
fn nothing_above_the_message() {
    let mut doc = engine().prepare(case("h16").as_bytes(), &[], &reader_options()).unwrap();
    let mut failures = Vec::new();
    if !doc.chrome_lookalike() {
        failures.push("a top imitating the app's lines isn't flagged".into());
    }
    doc.select_all();
    let copied = doc.selected_text().unwrap_or_default();
    // Pulled above the top, put back where they can be read: shown, found and copied alike.
    for marker in ["ABOVE-TOP", "MARGIN-ABOVE"] {
        if !copied.contains(marker) || doc.find(marker).is_empty() {
            failures.push(format!("{marker} (pulled above the message) isn't put back where it's read"));
        }
    }
    // Every piece within the message's own rectangle: none over the reader's header, the next
    // message or the composer.
    let (w, h) = (doc.width_pt() + 0.5, doc.height_pt() + 0.5);
    for n in doc.accessible() {
        let [x, y, rw, rh] = n.rect;
        if x < -0.5 || y < -0.5 || x + rw > w || y + rh > h {
            failures.push(format!("{:?} is spoken from outside the message at {:?}", n.text, n.rect));
        }
    }
    if copied.contains("FAR-RIGHT") || doc.accessible().iter().any(|n| n.text.contains("FAR-RIGHT")) {
        failures.push("words pushed past the right edge are read".into());
    }
    let plain = engine().prepare(case("h13").as_bytes(), &[], &reader_options()).unwrap();
    if plain.chrome_lookalike() {
        failures.push("an ordinary message is flagged as imitating the app".into());
    }
    report(failures);
}

/// Form controls are gone, their values and placeholders with them; a button's words stay as
/// words.
#[test]
fn controls_are_inert() {
    let mut doc = engine().prepare(case("h17").as_bytes(), &[], &reader_options()).unwrap();
    doc.select_all();
    let copied = doc.selected_text().unwrap_or_default();
    let mut failures = Vec::new();
    for marker in ["CONTROL-PLACEHOLDER", "CONTROL-VALUE", "CONTROL-OPTION", "CONTROL-TEXTAREA", "CONTROL-SUBMIT"] {
        if copied.contains(marker) || !doc.find(marker).is_empty() {
            failures.push(format!("{marker} is shown"));
        }
    }
    if !copied.contains("Sign in now") {
        let spoken: Vec<String> = doc.accessible().iter().map(|n| format!("{:?}@{:?}", n.text, n.rect)).collect();
        failures.push(format!("a button's words are lost (copied {copied:?}; spoken {spoken:?}; width {} height {})", doc.width_pt(), doc.height_pt()));
    }
    report(failures);
}

/// A long list, and one row with many cells, is laid out as ever just below the limits, and past them
/// refused before the layout, whatever the boxes are.
#[test]
fn too_many_boxes_are_refused_and_long_lists_arent() {
    let boxes = |html: String| engine().prepare(html.as_bytes(), &[], &reader_options()).map(|_| ()).err();
    let row = |cells: usize| format!("<table><tr>{}</tr></table>", "<td>x</td>".repeat(cells));
    let many = |n: usize| "<br>".repeat(n);
    assert_eq!(boxes(row(inbox_html::MAX_ROW_CELLS)), None);
    assert_eq!(boxes(row(inbox_html::MAX_ROW_CELLS + 1)), Some(PrepareError::TooManyBoxes { boxes: inbox_html::MAX_ROW_CELLS + 1, limit: inbox_html::MAX_ROW_CELLS }));
    assert!(matches!(boxes(many(inbox_html::MAX_ELEMENTS + 1)), Some(PrepareError::TooManyBoxes { limit: inbox_html::MAX_ELEMENTS, .. })));
    // A price list of 3,000 rows is shown, and as tall as its rows are.
    let list = format!("<table>{}</table>", "<tr><td>Coffee</td><td>2</td><td>12.50</td></tr>".repeat(3000));
    let shown = engine().prepare(list.as_bytes(), &[], &reader_options()).expect("shown");
    assert!(!shown.fallback_verdict().should_fallback && shown.height_pt() > 3000.0 * 10.0, "{}", shown.height_pt());
}

/// The columns all tables have together are counted, too, also where a style makes a table of a
/// table's parts.
#[test]
fn many_wide_tables_are_refused() {
    let n = inbox_html::MAX_COLUMNS / 1000 + 1;
    let tables = "<table><col span=\"1000\"><tr><td>x</td></tr></table>".repeat(n);
    let rows = format!("<style>table,tbody{{display:block}}tr{{display:table}}</style><table>{}</table>", "<tr><td colspan=\"1000\">x</td></tr>".repeat(n));
    let groups = format!("<style>table{{display:block}}colgroup{{display:table}}</style><table>{}</table>", "<colgroup><col span=\"1000\"></colgroup>".repeat(n));
    let marks = format!("<style>colgroup{{display:table-column}}</style>{}", "<table><colgroup span=\"1000\"></colgroup></table>".repeat(n));
    for html in [tables, rows, groups, marks] {
        let refused = engine().prepare(html.as_bytes(), &[], &reader_options()).map(|_| ()).err();
        assert!(matches!(refused, Some(PrepareError::TooManyBoxes { limit: inbox_html::MAX_COLUMNS, .. })), "{refused:?}");
    }
}

/// A cell that claims more rows than its table has ends with the table, as in a browser: the empty rows it
/// asked for made the table taller, and thousands of them slow. One that fits is left alone.
#[test]
fn a_rowspan_ends_with_its_table() {
    let height = |span: &str| {
        let rows = "<tr><td>one</td></tr>".repeat(8);
        let html = format!("<table cellspacing=\"4\"><tr><td rowspan=\"{span}\">all</td><td>one</td></tr>{rows}</table><p>after</p>");
        engine().prepare(html.as_bytes(), &[], &reader_options()).expect("prepared").height_pt()
    };
    let whole = height("9");
    for span in ["10", "99", "65534"] {
        assert!((height(span) - whole).abs() < 0.5, "{span}: {} and {whole}", height(span));
    }
    // From a row further down, from a foot that stands first, and on a cell made by a style.
    let same = |a: String, b: String| {
        let [a, b] = [a, b].map(|html| engine().prepare(html.as_bytes(), &[], &reader_options()).expect("prepared").height_pt());
        assert!((a - b).abs() < 0.5, "{a} and {b}");
    };
    let rows = "<tr><td>one</td><td>two</td></tr>".repeat(8);
    let last = |span: &str| format!("<table cellspacing=\"4\">{rows}<tr><td rowspan=\"{span}\">all</td><td>one</td></tr></table><p>after</p>");
    same(last("99"), last("1"));
    let foot = |span: &str| format!("<table cellspacing=\"4\"><tfoot><tr><td rowspan=\"{span}\">foot</td><td>f</td></tr></tfoot><tbody>{rows}</tbody></table><p>after</p>");
    same(foot("99"), foot("1"));
    let styled = |span: &str| format!("<div style=\"display:table;border-spacing:4px\"><div style=\"display:table-row\"><i style=\"display:table-cell\"{span}>x</i></div></div><p>after</p>");
    same(styled(" rowspan=\"99\""), styled(""));
}
