//! `inbox --html-batch DIR`: every message with sender HTML in the profile `INBOX_PROFILE` names,
//! prepared exactly as the reader prepares it (the same options, base style and remote images
//! blocked; nothing is fetched) at several reader widths in light and dark, written as one
//! contact sheet per message, with a line of facts per rendering in `metrics.jsonl`.
//!
//! The mail comes through the engine the way the reader gets it (directory, every mailbox's
//! list, each conversation's reader pages, `RichBody` for each message whose HTML is here),
//! with automatic sync off and the network marked offline. Nothing opens a window.
//!
//! Options: `--widths 480,720,1000`, `--themes light,dark`, `--only 3,17` (indexes),
//! `--scale 2` (the display's), `--sheet-scale 1` (the sheets' pixels per point), `--cap 1600`
//! (points of each rendering shown on the sheet), the reader's body type for each width,
//! `--full` (also each rendering whole, at full scale), `--images` (with `--files`: download each
//! message's pictures from a loopback server trusting `INBOX_FIXTURE_CA`, as Show does), `--dump-html` (the bodies as files),
//! `--a11y` (what a screen reader gets of each message, in `a11y/`), `--no-sheets` (facts only), `--files DIR` (every `.html` file in a folder instead of a profile, each with `NAME.hdr` as its header when there is one,
//! in name order: the synthetic corpus, or a reduction).
//!
//! On a sheet each row is a theme and each panel a width: the body on the reader's page with a
//! 20 point margin. A magenta line under a panel: the message runs on past the cap. An orange
//! line at its right: the content reaches past the width and is clipped. A magenta wash: the
//! reader shows the message's text instead (the renderer's verdict, or a failure).

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rune::time::Instant;

use inbox_core::model::MailboxId;
use inbox_engine::{Answer, Command, ContentState, Engine, Event, Key, MailScope, NetworkPath, Options, PresetId, Route, Row, ViewQuery};
use inbox_html::{HtmlEngine, SurfaceMode};

use super::{Look, options};
use crate::mail::{Body, has_html};

/// How much of the dark page shows through light paper in dark mode: none, as the reader shows a
/// message the dark-mode check sends to paper (Ryan, 2026-12-02: "just do it in light mode").
const BAND_DIM: f32 = 0.0;

/// Runs the batch when the arguments ask for it; returns the process's exit code.
pub fn batch() -> Option<i32> {
    let args: Vec<String> = std::env::args().collect();
    let at = args.iter().position(|a| a == "--html-batch")?;
    let Some(out) = args.get(at + 1).map(PathBuf::from) else {
        eprintln!("inbox: --html-batch needs a folder to write to");
        return Some(2);
    };
    Some(match run(&args, &out) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("inbox: html batch: {e}");
            1
        }
    })
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn list<T: std::str::FromStr>(args: &[String], name: &str, default: &str) -> Vec<T> {
    flag(args, name).unwrap_or(default).split(',').filter_map(|s| s.trim().parse().ok()).collect()
}

struct Item {
    key: Key,
    message: String,
    /// Its header as an export prints it (`--export`).
    header: Option<inbox_html::ExportHeader>,
    /// None: the message has no HTML here (the reader shows its text).
    body: Option<Arc<Body>>,
}

fn run(args: &[String], out: &Path) -> Result<(), String> {
    let widths: Vec<f32> = list(args, "--widths", "480,720,1000");
    let themes: Vec<String> = list(args, "--themes", "light,dark");
    let only: Vec<usize> = list(args, "--only", "");
    let scale: f32 = flag(args, "--scale").and_then(|s| s.parse().ok()).unwrap_or(2.0);
    let sheet_scale: f32 = flag(args, "--sheet-scale").and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let cap: f32 = flag(args, "--cap").and_then(|s| s.parse().ok()).unwrap_or(1600.0);
    // `--reading 15/24`: the reader's body type (size/line height, points) instead of the app's.
    let reading: Option<(f32, f32)> = flag(args, "--reading").and_then(|s| {
        let (a, b) = s.split_once('/')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    });
    let full = args.iter().any(|a| a == "--full");
    let images = args.iter().any(|a| a == "--images") && flag(args, "--files").is_some();
    let sheets = !args.iter().any(|a| a == "--no-sheets");
    let dump = args.iter().any(|a| a == "--dump-html");
    // What a screen reader gets of each message (light, the first width), one file each.
    let a11y = args.iter().any(|a| a == "--a11y");
    // Candidates for dark mode, against what the reader does (`checked`: adapted, light paper when
    // the dark-mode check fails it): `--dark-mode adapt|auto|checked` and the band's dim with
    // `--band-dim`.
    let dark_mode = flag(args, "--dark-mode").map(|m| match m {
        "adapt" => inbox_html::DarkModePolicy::Adapt,
        "checked" => inbox_html::DarkModePolicy::AdaptOrLight,
        _ => inbox_html::DarkModePolicy::Auto,
    });
    let band_dim: f32 = flag(args, "--band-dim").and_then(|s| s.parse().ok()).unwrap_or(BAND_DIM);

    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    private(out);
    let started = Instant::now();
    let items = match flag(args, "--files") {
        Some(dir) => files(Path::new(dir))?,
        None => collect(&std::env::var_os("INBOX_PROFILE").map(PathBuf::from).ok_or("set INBOX_PROFILE to the profile to read, or pass --files")?)?,
    };
    eprintln!("inbox: html batch: {} messages ({} with HTML) read in {:.1} s", items.len(), items.iter().filter(|i| i.body.is_some()).count(), started.elapsed().as_secs_f64());

    let mut index = std::fs::File::create(out.join("index.tsv")).map_err(|e| e.to_string())?;
    for (n, item) in items.iter().enumerate() {
        let kind = match &item.body {
            Some(b) => format!("html\t{}\t{}", b.html.len(), b.inline.len()),
            None => "text\t0\t0".to_owned(),
        };
        let _w = writeln!(index, "{n:04}\t{}\t{}\t{}\t{kind}", item.key.account, item.key.id, item.message);
    }
    // `--export`: each message as "Open in browser" writes it (its header on top, remote pictures
    // blocked), in export/.
    if args.iter().any(|a| a == "--export") {
        let dir = out.join("export");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        private(&dir);
        for (n, item) in items.iter().enumerate() {
            if let Some(b) = &item.body
                && (only.is_empty() || only.contains(&n))
            {
                let html = b.full.as_deref().unwrap_or(&b.html);
                // One message's panic is its own (printed by the hook): a fuzz run goes on to the rest.
                let options = inbox_html::ExportOptions { header: item.header.clone(), remote_images: false, width_pt: Some(720.0) };
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| inbox_html::export_message(html, &b.inline, &options))) {
                    Ok(page) => {
                        let _w = std::fs::write(dir.join(format!("{n:04}.html")), page);
                    }
                    Err(_) => eprintln!("inbox: html batch: export of {n:04} panicked"),
                }
            }
        }
    }
    if dump {
        let dir = out.join("html");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        for (n, item) in items.iter().enumerate() {
            if let Some(b) = &item.body {
                let _w = std::fs::write(dir.join(format!("{n:04}.html")), &b.html);
            }
        }
    }

    inbox_html::set_code_rule(crate::mail::machine::code_line);
    inbox_html::set_code_runs(crate::mail::machine::code_runs);
    inbox_html::set_reader_link_prefix(crate::mail::machine::reader_links());
    let engine = HtmlEngine::new();
    eprintln!("inbox: html batch: engine ready in {:.1} ms", engine.init_ms());
    // `--memory`: what each prepared document keeps with no tiles (light, the first width), from
    // the allocator's bytes in use before and after; `--hold SECONDS` keeps them all and waits, for
    // a heap tool to look at the process.
    if args.iter().any(|a| a == "--memory") {
        let look = Look { dark: false, width: widths[0], scale, style: super::base_style(crate::theme::Look::default(), crate::theme::reading::BODY), light: None, whole: false, fold: false };
        let hold: Option<u64> = flag(args, "--hold").and_then(|s| s.parse().ok());
        let settle = || std::thread::sleep(std::time::Duration::from_millis(20));
        let start = in_use();
        // One preparation first, for what the first one loads once (fonts, caches).
        if let Some(b) = items.iter().find_map(|i| i.body.as_ref()) {
            drop(engine.prepare(&b.html, &b.inline, &options(&look, None)));
            settle();
        }
        eprintln!("inbox: html batch: memory: {:.1} MiB in use before, {:.1} MiB after the engine and one preparation", start as f64 / 1048576.0, in_use() as f64 / 1048576.0);
        let mut mem = std::fs::File::create(out.join("memory.jsonl")).map_err(|e| e.to_string())?;
        // Every document is kept: each one's cost is what the bytes in use grew by with it.
        let mut kept = Vec::new();
        let mut m0 = in_use();
        for (n, item) in items.iter().enumerate() {
            let Some(body) = &item.body else { continue };
            if !only.is_empty() && !only.contains(&n) {
                continue;
            }
            let Ok(mut doc) = engine.prepare(&body.html, &body.inline, &options(&look, None)) else { continue };
            // No tiles: the first screen's, painted with the document, go as the reader's do.
            drop(doc.take_initial_tile());
            drop(doc.take_more_tiles());
            settle();
            let m1 = in_use();
            let (nodes, text, pictures) = doc.footprint();
            let _w = writeln!(mem, "{}", serde_json::json!({"i": n, "kept": m1 as i64 - m0 as i64, "html": body.html.len(), "height": doc.height_pt(), "fallback": doc.fallback_verdict().should_fallback, "nodes": nodes, "text": text, "pictures": pictures, "approx": doc.approx_bytes()}));
            kept.push(doc);
            m0 = m1;
        }
        eprintln!("inbox: html batch: memory: {} documents kept, {:.1} MiB in use", kept.len(), in_use() as f64 / 1048576.0);
        if let Some(secs) = hold {
            settle();
            eprintln!("inbox: html batch: memory: pid {}; waiting {secs} s", std::process::id());
            std::thread::sleep(std::time::Duration::from_secs(secs));
        }
        return Ok(());
    }
    let mut metrics = std::fs::File::create(out.join("metrics.jsonl")).map_err(|e| e.to_string())?;
    let mut prepare_ms: Vec<f64> = Vec::new();
    let mut first_ms: Vec<f64> = Vec::new();
    for (n, item) in items.iter().enumerate() {
        let Some(body) = &item.body else { continue };
        if !only.is_empty() && !only.contains(&n) {
            continue;
        }
        // `--images`: download what the message would block, as Show does, before rendering it.
        // Loopback only, trusting INBOX_FIXTURE_CA alone (the fixture rules in html.rs).
        let fetched = if images {
            let look = Look { dark: false, width: widths[0], scale, style: super::base_style(crate::theme::Look::default(), crate::theme::reading::BODY), light: None, whole: false, fold: false };
            let (blocked, refused) = engine.prepare(&body.html, &body.inline, &options(&look, None)).map(|d| (d.blocked_remote_urls().to_vec(), d.picture_trackers().to_vec())).unwrap_or_default();
            let refused: std::collections::HashSet<String> = refused.into_iter().collect();
            let ca = inbox_engine::lab_var_os!("INBOX_FIXTURE_CA").map(PathBuf::from);
            let t0 = Instant::now();
            let got = super::fetch(&blocked, &refused, true, ca.as_deref(), &|_| {});
            let bytes: usize = got.values().map(Vec::len).sum();
            eprintln!("inbox: html batch: {n:04} images: {} asked, {} fetched, {} bytes, {:.0} ms", blocked.len(), got.len(), bytes, t0.elapsed().as_secs_f64() * 1000.0);
            Some(Arc::new(got.into_iter().map(|(k, v)| (k, Arc::new(v))).collect()))
        } else {
            None
        };
        let mut rows: Vec<Vec<Panel>> = Vec::new();
        for theme in &themes {
            let dark = theme == "dark";
            let tlook = crate::theme::Look { dark, ..crate::theme::Look::default() };
            let mut row = Vec::new();
            for &width in &widths {
                // The type the reader sets text in at this width (a narrow pane's is smaller).
                let mut type_ = if width < crate::theme::reading::NARROW { crate::theme::reading::BODY_NARROW } else { crate::theme::reading::BODY };
                if let Some((size, line)) = reading {
                    type_.size = size;
                    type_ = type_.lh(line);
                }
                // In dark mode, light mode's style too, for what the dark-mode check sends to paper.
                let light = dark.then(|| super::base_style(crate::theme::Look { dark: false, ..tlook }, type_));
                let look = Look { dark, width, scale, style: super::base_style(tlook, type_), light, whole: false, fold: false };
                let panel = render(&engine, body, &look, if full { 8000.0 } else { cap }, dark_mode, band_dim, fetched.clone());
                if a11y && !dark && width == widths[0] {
                    let mut opts = options(&look, None);
                    opts.width_pt = width;
                    if let Ok(mut doc) = engine.prepare(&body.html, &body.inline, &opts) {
                        // Indented under the table, row or cell it's in.
                        let nodes = doc.accessible();
                        let depth = |mut p: Option<usize>| {
                            let mut d = 0;
                            while let Some(k) = p {
                                d += 1;
                                p = nodes.get(k).and_then(|x| x.parent);
                            }
                            d
                        };
                        let lines: Vec<String> = nodes.iter().map(|n| format!("{}{:?}\t{}\t{}", "  ".repeat(depth(n.parent)), n.role, n.text, n.url.as_deref().unwrap_or(""))).collect();
                        let dir = out.join("a11y");
                        let _made = std::fs::create_dir_all(&dir);
                        let _w = std::fs::write(dir.join(format!("{n:04}.txt")), lines.join("\n"));
                        // And what ⌘A, ⌘C copies.
                        if doc.select_all() {
                            let _w = std::fs::write(dir.join(format!("{n:04}.copy.txt")), doc.selected_text().unwrap_or_default());
                        }
                    }
                }
                if let Some((ms, first)) = panel.timing {
                    prepare_ms.push(ms);
                    first_ms.push(first);
                }
                let _w = writeln!(metrics, "{}", serde_json::json!({
                    "i": n, "theme": theme, "width": width, "bytes": body.html.len(), "inline": body.inline.len(),
                    "shown": panel.shown, "height": panel.height_pt, "overflow": panel.overflow_pt, "zoom": panel.zoom, "design": panel.design,
                    "appearance": panel.appearance, "surface": panel.surface, "themed_ink": panel.themed_ink,
                    "white_dropped": panel.white_dropped, "blocked": panel.blocked, "reasons": panel.reasons,
                    "laid_out": panel.laid_out, "page_grounds": panel.cleared.page_grounds, "white_boxes": panel.cleared.white_boxes,
                    "collapsed": panel.cleared.collapsed_boxes, "grounds_left": panel.cleared.grounds_left, "leading_blank": panel.leading_blank,
                    "lead_px": panel.lead_pt(scale), "white_share": panel.white_share(),
                    "pictures": panel.pictures, "on_page": panel.on_page, "found": panel.found, "copied": panel.copied, "spoken": panel.spoken, "find_ms": panel.find_ms, "overlaps": panel.overlaps, "placeholder_share": panel.placeholder_share,
                    "prepare_ms": panel.timing.map(|t| t.0), "first_tile_ms": panel.timing.map(|t| t.1),
                    "layout_ms": panel.layout_ms,
                    "ground": panel.ground.map(hex), "edge": panel.edge().map(|(c, _)| hex(c)), "edge_share": panel.edge().map(|(_, s)| s),
                    "dark": panel.dark.as_ref().map(dark_facts),
                }));
                if full && panel.px_w > 0 {
                    let p = out.join("full").join(format!("{n:04}-{theme}-{width}.png"));
                    let (w, h, rgba) = framed(&panel, scale, 1);
                    let _w = rune::render::write_png(&p, w, h, &rgba);
                }
                row.push(panel);
            }
            rows.push(row);
        }
        if sheets {
            let factor = (scale / sheet_scale).round().max(1.0) as u32;
            let (w, h, rgba) = sheet(&rows, scale, factor, cap);
            let _w = rune::render::write_png(&out.join("sheets").join(format!("{n:04}.png")), w, h, &rgba);
        }
    }
    private(&out.join("sheets"));
    private(&out.join("full"));
    let line = |name: &str, v: &mut Vec<f64>| {
        if v.is_empty() {
            return;
        }
        v.sort_by(f64::total_cmp);
        let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
        eprintln!("inbox: html batch: {name} median {:.2} ms, p95 {:.2} ms, worst {:.2} ms over {}", at(0.5), at(0.95), at(1.0), v.len());
    };
    line("prepare", &mut prepare_ms);
    line("first tile paint", &mut first_ms);
    eprintln!("inbox: html batch: done in {:.1} s, written to {}", started.elapsed().as_secs_f64(), out.display());
    Ok(())
}

/// Folders of real mail are the owner's alone.
fn private(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if dir.exists() {
            let _set = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
}

/// Every `.html` file in `dir`, in name order, each with the folder's `cid-logo.png` (the
/// synthetic corpus's inline picture) as `logo@example.test` when there is one.
fn files(dir: &Path) -> Result<Vec<Item>, String> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "html")).collect();
    paths.sort();
    let inline: Vec<inbox_html::InlinePart> = std::fs::read(dir.join("cid-logo.png")).map(|bytes| vec![inbox_html::InlinePart { content_id: "logo@example.test".into(), mime: "image/png".into(), bytes }]).unwrap_or_default();
    let inline = Arc::new(inline);
    Ok(paths
        .into_iter()
        .filter_map(|p| {
            let html = std::fs::read(&p).ok()?;
            let name = p.file_stem()?.to_string_lossy().into_owned();
            // A `NAME.hdr` beside it (subject, from, to, cc, date, a line each) is its header as
            // the sender wrote it, for a fuzz of sender-controlled fields through the export.
            let header = match std::fs::read(p.with_extension("hdr")) {
                Ok(raw) => {
                    let text = String::from_utf8_lossy(&raw).into_owned();
                    let mut l = text.split('\n').map(str::to_owned);
                    let mut next = || l.next().unwrap_or_default();
                    inbox_html::ExportHeader { subject: next(), from: next(), to: next(), cc: next(), date: next() }
                }
                Err(_) => inbox_html::ExportHeader { subject: name.clone(), from: "Sender <sender@example.test>".into(), to: "Reader <reader@example.test>".into(), cc: String::new(), date: "Wednesday 25 November 2026 at 9:41 AM".into() },
            };
            Some(Item { key: Key::new("files", name.clone()), message: name, header: Some(header), body: Some(Arc::new(Body::raw(html, inline.clone()))) })
        })
        .collect())
}

/// Every message in every mailbox, through the engine as the reader reads it.
fn collect(profile: &Path) -> Result<Vec<Item>, String> {
    let mut options = Options::new(profile);
    options.fixture = true;
    options.automatic_sync = false;
    options.network_path = NetworkPath::Offline;
    let mut engine = Engine::start(options, || {}).map_err(|f| f.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match engine.try_event() {
            Some(Event::Ready) => break,
            Some(Event::StartupFailed(f)) => return Err(f.to_string()),
            Some(_) => {}
            None if Instant::now() > deadline => return Err("the engine didn't start".into()),
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    let Answer::Directory(dir) = ask(&mut engine, Command::Directory)? else { return Err("no directory".into()) };
    let mut keys = BTreeSet::new();
    for b in &dir.boxes {
        let (mut after, mut revision) = (None, None);
        loop {
            let mut q = ViewQuery::new(PresetId::Runway);
            q.route = Route { scope: MailScope::Mailbox(MailboxId::new(b.id.clone())), all: true, ..Route::default() };
            q.after = after.clone();
            q.at_revision = revision;
            q.limit = 100;
            let Ok(Answer::View(page)) = ask(&mut engine, Command::View(q)) else { break };
            for r in &page.rows {
                if let Row::Thread(s) | Row::Member { row: s, .. } = r {
                    keys.insert(s.key.clone());
                }
            }
            match page.next {
                Some(n) => {
                    after = Some(n);
                    revision = Some(page.revision);
                }
                None => break,
            }
        }
    }
    let mut items = Vec::new();
    for key in keys {
        let mut after = None;
        loop {
            let Ok(Answer::Reader(page)) = ask(&mut engine, Command::Reader { key: key.clone(), after: after.clone() }) else { break };
            for m in &page.messages {
                if m.content != ContentState::Loaded {
                    continue;
                }
                let message = m.header.id.clone();
                if has_html(m) {
                    // As the reader reads it: the quoted history its text marks is cut off.
                    let text = m.header.text.as_deref();
                    let body = match ask(&mut engine, Command::RichBody { key: key.clone(), message: message.clone(), passive: false }) {
                        Ok(Answer::RichBody(Some(b))) => {
                            let inline = b.inline_images.into_iter().map(|i| inbox_html::InlinePart { content_id: i.content_id, mime: i.mime, bytes: i.bytes }).collect();
                            Some(Arc::new(Body::read(b.html.into_bytes(), Arc::new(inline), text)))
                        }
                        Ok(Answer::Body(Some(html))) => Some(Arc::new(Body::read(html, Arc::new(Vec::new()), text))),
                        _ => None,
                    };
                    let person = |name: &str, address: Option<&str>| match (name.trim(), address) {
                        ("", Some(a)) => a.to_owned(),
                        (n, Some(a)) => format!("{n} <{a}>"),
                        (n, None) => n.to_owned(),
                    };
                    let clock = inbox_core::LocalClock::now();
                    let header = Some(inbox_html::ExportHeader {
                        subject: page.title.clone(),
                        from: person(&m.header.from.name, m.header.from.address.as_deref()),
                        to: m.header.to.iter().map(|p| person(&p.name, p.address.as_deref())).collect::<Vec<_>>().join(", "),
                        cc: m.header.cc.iter().map(|p| person(&p.name, p.address.as_deref())).collect::<Vec<_>>().join(", "),
                        // As the app prints it (docs/style.md, `print_date`).
                        date: clock.print_date(m.header.date),
                    });
                    items.push(Item { key: key.clone(), message, header, body });
                } else if m.header.text.is_some() {
                    items.push(Item { key: key.clone(), message, header: None, body: None });
                }
            }
            match page.next {
                Some(n) if Some(&n) != after.as_ref() => after = Some(n),
                _ => break,
            }
        }
    }
    engine.shutdown();
    engine.join();
    Ok(items)
}

fn ask(engine: &mut Engine, c: Command) -> Result<Answer, String> {
    let id = engine.submit(c).map_err(|f| f.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match engine.try_event() {
            Some(Event::Reply { id: r, result }) if r == id => return result.map_err(|f| f.to_string()),
            Some(Event::Stopped) => return Err("the engine stopped".into()),
            Some(_) => {}
            None if Instant::now() > deadline => return Err("no answer".into()),
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
}

/// One rendering: the body's pixels (up to the cap) at full scale and what was decided.
struct Panel {
    shown: &'static str,
    width_pt: f32,
    height_pt: f32,
    overflow_pt: f32,
    zoom: f32,
    design: Option<f32>,
    appearance: String,
    surface: &'static str,
    themed_ink: bool,
    white_dropped: bool,
    /// The width it was laid out at: a fixed design's own (as the reader does), else the panel's.
    laid_out: f32,
    cleared: inbox_html::Cleared,
    leading_blank: f32,
    /// Blocked pictures someone would see (Show is offered only for those).
    pictures: usize,
    on_page: bool,
    /// Pieces laid over each other (`overlaps`): a layout Blitz builds wrong.
    overlaps: usize,
    /// How much of the first screen blocked pictures take (`placeholder_share`).
    placeholder_share: f32,
    /// `--find`'s matches, and how long finding them took.
    found: usize,
    /// `--copy`: characters Select All copies, and characters the accessibility pieces say.
    copied: usize,
    spoken: usize,
    find_ms: f64,
    blocked: usize,
    reasons: Vec<String>,
    timing: Option<(f64, f64)>,
    layout_ms: f64,
    /// `PreparedHtml::ground`: the colour the message paints to its edges, when not the page's.
    ground: Option<[u8; 3]>,
    /// The dark-mode check's verdict (`PreparedHtml::dark_verdict`).
    dark: Option<inbox_html::DarkVerdict>,
    page: [u8; 4],
    px_w: u32,
    px_h: u32,
    rgba: Vec<u8>,
}

fn render(engine: &HtmlEngine, body: &Body, look: &Look, cap: f32, dark_mode: Option<inbox_html::DarkModePolicy>, band_dim: f32, images: Option<Arc<std::collections::HashMap<String, Arc<Vec<u8>>>>>) -> Panel {
    let mut opts = options(look, images);
    // The sheets and `lead_pt` read the pixels against the page colour, so paint the page in
    // (the reader paints transparent tiles over its message cards instead).
    opts.transparent_page = false;
    // `--machine`: every message as machine mail (its code in the fixed-width face).
    if std::env::args().any(|a| a == "--machine") {
        opts.base_style.machine = true;
    }
    if let Some(m) = dark_mode {
        opts.dark_mode = m;
    }
    // `--narrow-floor 0.8`: what a narrow pane does with wide mail (scaled to no less, the rest
    // scrolled sideways), to compare with the default (fit, to no less than 0.6).
    opts.narrow_floor = std::env::args().skip_while(|a| a != "--narrow-floor").nth(1).and_then(|v| v.parse().ok());
    // As the reader does: a fixed design is laid out at its own width (up to the reader's cap
    // and the panel), centred on the column (`parts::thread::html_width`), in the same
    // preparation.
    if std::env::var_os("INBOX_BATCH_COLUMN").is_none() {
        let width_for = |d: Option<f32>| crate::parts::thread::html_width(look.width, look.width, d);
        opts.design_room = Some([width_for(Some(0.0)), width_for(Some(1.0e6))]);
        // `--screen PT`: the reader's height, as the app passes it (`Html::set_screen_height`).
        opts.first_screen_pt = std::env::args().skip_while(|a| a != "--screen").nth(1).and_then(|v| v.parse().ok());
    }
    let started = Instant::now();
    let result = engine.prepare(&body.html, &body.inline, &opts);
    let laid_out = result.as_ref().map_or(look.width, |d| d.width_pt());
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let page = look.style.page_bg;
    let mut panel = Panel {
        shown: "text",
        width_pt: look.width,
        height_pt: 0.0,
        overflow_pt: 0.0,
        zoom: 1.0,
        design: None,
        appearance: String::new(),
        surface: "page",
        themed_ink: false,
        white_dropped: false,
        laid_out: look.width,
        cleared: inbox_html::Cleared::default(),
        leading_blank: 0.0,
        pictures: 0,
        on_page: false,
        overlaps: 0,
        placeholder_share: 0.0,
        found: 0,
        copied: 0,
        spoken: 0,
        find_ms: 0.0,
        blocked: 0,
        reasons: Vec::new(),
        timing: None,
        layout_ms: 0.0,
        ground: None,
        dark: None,
        page,
        px_w: 0,
        px_h: 0,
        rgba: Vec::new(),
    };
    let mut doc = match result {
        Ok(doc) => doc,
        Err(e) => {
            panel.reasons.push(e.to_string());
            return panel;
        }
    };
    panel.height_pt = doc.height_pt();
    panel.overflow_pt = doc.overflow_pt();
    panel.zoom = doc.zoom();
    panel.design = doc.design_width_pt();
    panel.appearance = format!("{:?}", doc.appearance());
    panel.themed_ink = doc.themed_ink();
    panel.white_dropped = doc.white_dropped();
    panel.laid_out = laid_out;
    panel.cleared = doc.cleared();
    panel.leading_blank = doc.leading_blank_pt();
    let pieces = doc.accessible();
    panel.overlaps = overlaps(&pieces);
    panel.placeholder_share = placeholder_share(&doc.placeholder_rects(), doc.width_pt());
    panel.pictures = doc.blocked_pictures();
    panel.on_page = doc.design_on_page();
    panel.blocked = doc.blocked_remote_urls().len();
    panel.timing = Some((ms, doc.stats().first_tile_paint_ms));
    panel.layout_ms = doc.stats().layout_ms();
    panel.ground = doc.ground();
    panel.dark = doc.dark_verdict().cloned();
    let band = doc.surface_mode() == SurfaceMode::LightPaperCard;
    panel.surface = if band { "band" } else { "page" };
    let verdict = doc.fallback_verdict();
    panel.reasons = verdict.reasons.iter().map(|r| format!("{r:?}")).collect();
    if verdict.should_fallback && std::env::var_os("INBOX_HTML_NO_FALLBACK").is_none() {
        return panel;
    }
    panel.shown = "html";
    // The body as the reader stacks its tiles, down to the cap.
    let shown_h = doc.height_pt().min(cap);
    let mut rgba = Vec::new();
    let (mut w, mut h) = (0u32, 0u32);
    let mut y = 0.0f32;
    let mut first = doc.take_initial_tile();
    // `--copy`: what Select All copies and what a screen reader is given, in characters.
    if std::env::args().any(|a| a == "--copy") {
        doc.select_all();
        panel.copied = doc.selected_text().map_or(0, |t| t.chars().filter(|c| !c.is_whitespace()).count());
        doc.clear_selection();
        panel.spoken = doc.accessible().iter().map(|n| n.text.chars().filter(|c| !c.is_whitespace()).count()).sum();
    }
    // `--find WORD`: find's marks, the first match current (the matches go in the metrics).
    if let Some(q) = std::env::args().skip_while(|a| a != "--find").nth(1) {
        let t0 = Instant::now();
        let found = doc.find(&q);
        panel.find_ms = t0.elapsed().as_secs_f64() * 1000.0;
        panel.found = found.len();
        if !found.is_empty() {
            doc.set_current_match(Some(0));
        }
        first = None;
    }
    while y < shown_h {
        let th = (shown_h - y).min(inbox_html_rune::TILE_HEIGHT_PT);
        let tile = match first.take() {
            Some(t) if (t.height_pt - th).abs() < 0.5 => t,
            _ => doc.paint_tile(y, th),
        };
        w = tile.width_px;
        h += tile.height_px;
        rgba.extend_from_slice(&tile.rgba);
        y += inbox_html_rune::TILE_HEIGHT_PT;
    }
    // Dark mode's band: light paper with a touch of the dark page through it.
    if band && look.dark {
        let under = look.style.page_bg;
        for px in rgba.chunks_exact_mut(4) {
            for c in 0..3 {
                px[c] = (f32::from(px[c]) * (1.0 - band_dim) + f32::from(under[c]) * band_dim).round() as u8;
            }
        }
    }
    panel.px_w = w;
    panel.px_h = h;
    panel.rgba = rgba;
    panel
}

/// The dark-mode verdict, its reasons and what it measured, for `metrics.jsonl`.
fn dark_facts(v: &inbox_html::DarkVerdict) -> serde_json::Value {
    let m = &v.measures;
    let r2 = |x: f32| (x * 100.0).round() / 100.0;
    serde_json::json!({
        "light": v.light, "sender_dark": v.sender_dark, "why": v.to_string(), "ms": v.ms,
        "runs": m.runs, "chars": m.chars, "light_share": r2(m.light_share), "light_largest": m.light_largest.round(),
        "misses": m.misses.iter().map(|x| serde_json::json!([r2(x.ratio), r2(x.sent), x.chars, x.large, x.over_image])).collect::<Vec<_>>(),
        "inks": m.inks.iter().map(|x| serde_json::json!([x.rect[2].round(), x.rect[3].round(), x.plated, x.crowded])).collect::<Vec<_>>(),
    })
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

impl Panel {
    /// The commonest colour down the painted body's left and right edges, and its share of them
    /// (the pixels' own account of the message's ground, to check `ground` against).
    fn edge(&self) -> Option<([u8; 3], f32)> {
        let (w, h) = (self.px_w as usize, self.px_h as usize);
        if w == 0 || h == 0 || self.rgba.len() < w * h * 4 {
            return None;
        }
        let mut counts: std::collections::HashMap<[u8; 3], usize> = std::collections::HashMap::new();
        for y in 0..h {
            for x in [0, w - 1] {
                let p = (y * w + x) * 4;
                *counts.entry([self.rgba[p], self.rgba[p + 1], self.rgba[p + 2]]).or_default() += 1;
            }
        }
        let (&c, &n) = counts.iter().max_by_key(|(c, n)| (**n, **c))?;
        Some((c, n as f32 / (2 * h) as f32))
    }
}

const MARGIN: f32 = 20.0;
const GAP: f32 = 12.0;
const MAGENTA: [u8; 4] = [230, 0, 180, 255];
const ORANGE: [u8; 4] = [255, 140, 0, 255];

impl Panel {
    /// Points from the top of the rendering that are only the page colour (from its pixels).
    fn lead_pt(&self, scale: f32) -> f32 {
        let row = self.px_w as usize * 4;
        if row == 0 {
            return 0.0;
        }
        let blank = self.rgba.chunks_exact(row).take_while(|r| r.chunks_exact(4).all(|p| (0..3).all(|c| p[c].abs_diff(self.page[c]) <= 3))).count();
        blank as f32 / scale
    }

    /// The share of the rendering's pixels that are white (a white card on the page).
    fn white_share(&self) -> f32 {
        let n = self.rgba.len() / 4;
        if n == 0 || self.page[..3].iter().all(|&c| c >= 253) {
            return 0.0;
        }
        self.rgba.chunks_exact(4).filter(|p| p[0] >= 253 && p[1] >= 253 && p[2] >= 253).count() as f32 / n as f32
    }
}

/// A panel on its page with the margin, at `scale / factor` pixels per point.
fn framed(panel: &Panel, scale: f32, factor: u32) -> (u32, u32, Vec<u8>) {
    let ps = scale / factor as f32;
    let m = (MARGIN * ps).round() as u32;
    let bw = (panel.width_pt * ps).round() as u32;
    let (src_w, src_h) = (panel.px_w / factor, panel.px_h / factor);
    let bh = if panel.shown == "html" { src_h } else { (80.0 * ps) as u32 };
    let (w, h) = (bw + 2 * m, bh + 2 * m);
    let mut img = Canvas::new(w, h, panel.page);
    if panel.shown == "html" {
        let small = downsample(&panel.rgba, panel.px_w, panel.px_h, factor);
        // A design laid out narrower than the panel sits centred in it, as in the reader.
        let inset = bw.saturating_sub(src_w) / 2;
        img.blit(&small, src_w, src_h, m + inset, m);
        if panel.overflow_pt > 1.0 {
            img.rect(m + bw.saturating_sub(2), m, 3, bh, ORANGE);
        }
        if panel.height_pt > (panel.px_h as f32 / scale) + 1.0 {
            img.rect(m, m + bh, bw, 3, MAGENTA);
        }
    } else {
        img.wash(m, m, bw, bh, MAGENTA, 0.3);
    }
    (w, h, img.px)
}

fn sheet(rows: &[Vec<Panel>], scale: f32, factor: u32, _cap: f32) -> (u32, u32, Vec<u8>) {
    let ps = scale / factor as f32;
    let g = (GAP * ps).round() as u32;
    let framed: Vec<Vec<(u32, u32, Vec<u8>)>> = rows.iter().map(|r| r.iter().map(|p| framed(p, scale, factor)).collect()).collect();
    let w = framed.iter().map(|r| r.iter().map(|f| f.0 + g).sum::<u32>() + g).max().unwrap_or(1);
    let h = framed.iter().map(|r| r.iter().map(|f| f.1).max().unwrap_or(0) + g).sum::<u32>() + g;
    let mut img = Canvas::new(w, h, [128, 128, 128, 255]);
    let mut y = g;
    for r in &framed {
        let mut x = g;
        for (fw, fh, px) in r {
            img.blit(px, *fw, *fh, x, y);
            x += fw + g;
        }
        y += r.iter().map(|f| f.1).max().unwrap_or(0) + g;
    }
    (w, h, img.px)
}

struct Canvas {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32, fill: [u8; 4]) -> Canvas {
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..w * h {
            px.extend_from_slice(&fill);
        }
        Canvas { w, h, px }
    }
    fn blit(&mut self, src: &[u8], sw: u32, sh: u32, x: u32, y: u32) {
        for row in 0..sh.min(self.h.saturating_sub(y)) {
            let n = sw.min(self.w.saturating_sub(x)) as usize * 4;
            let s = (row * sw) as usize * 4;
            let d = ((y + row) * self.w + x) as usize * 4;
            if s + n <= src.len() && d + n <= self.px.len() {
                self.px[d..d + n].copy_from_slice(&src[s..s + n]);
            }
        }
    }
    fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, c: [u8; 4]) {
        self.wash(x, y, w, h, c, 1.0);
    }
    fn wash(&mut self, x: u32, y: u32, w: u32, h: u32, c: [u8; 4], a: f32) {
        for yy in y..(y + h).min(self.h) {
            for xx in x..(x + w).min(self.w) {
                let d = ((yy * self.w + xx) * 4) as usize;
                for k in 0..3 {
                    self.px[d + k] = (f32::from(self.px[d + k]) * (1.0 - a) + f32::from(c[k]) * a).round() as u8;
                }
            }
        }
    }
}

/// A box filter: `factor` by `factor` pixels to one.
fn downsample(src: &[u8], w: u32, h: u32, factor: u32) -> Vec<u8> {
    if factor <= 1 {
        return src.to_vec();
    }
    let (ow, oh) = (w / factor, h / factor);
    let mut out = Vec::with_capacity((ow * oh * 4) as usize);
    let n = factor * factor;
    for oy in 0..oh {
        for ox in 0..ow {
            let mut acc = [0u32; 4];
            for dy in 0..factor {
                for dx in 0..factor {
                    let i = (((oy * factor + dy) * w + ox * factor + dx) * 4) as usize;
                    for k in 0..4 {
                        acc[k] += u32::from(src[i + k]);
                    }
                }
            }
            for a in acc {
                out.push((a / n) as u8);
            }
        }
    }
    out
}

/// The malloc bytes in use across every zone, from macOS's heap tool run on this process (the
/// workspace has no unsafe code to ask the allocator directly), for `--memory`. About a second.
fn in_use() -> usize {
    let out = std::process::Command::new("/usr/bin/heap").arg("-q").arg(std::process::id().to_string()).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    // "All zones: 102458 nodes (130564000 bytes)"
    text.lines()
        .filter(|l| l.starts_with("All zones:") && l.ends_with("bytes)"))
        .find_map(|l| l.rsplit('(').next()?.split(' ').next()?.parse().ok())
        .unwrap_or(0)
}

/// How many pairs of the message's pieces (text, links, pictures) lie over each other by more
/// than a third of the smaller, where one is a picture or both are links: words or a button over
/// a picture, two buttons on each other, which a browser wouldn't draw. (A text piece spans its
/// whole paragraph, so text over its own links isn't counted.)
fn overlaps(nodes: &[inbox_html::A11yNode]) -> usize {
    use inbox_html::A11yRole;
    let mut rects: Vec<([f32; 4], &str, A11yRole)> = nodes.iter().filter(|n| n.rect[2] > 2.0 && n.rect[3] > 2.0 && !matches!(n.role, A11yRole::Table { .. } | A11yRole::Row | A11yRole::Cell { .. })).map(|n| (n.rect, n.text.as_str(), n.role)).collect();
    rects.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
    let mut count = 0;
    for (i, (a, ta, ra)) in rects.iter().enumerate() {
        for (b, tb, rb) in &rects[i + 1..] {
            if b[1] >= a[1] + a[3] {
                break;
            }
            let counted = matches!(ra, A11yRole::Image) || matches!(rb, A11yRole::Image) || (matches!(ra, A11yRole::Link) && matches!(rb, A11yRole::Link));
            if !counted {
                continue;
            }
            let w = (a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0]);
            let h = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
            if w <= 0.0 || h <= 0.0 || ta == tb {
                continue;
            }
            let small = (a[2] * a[3]).min(b[2] * b[3]);
            if w * h > small / 3.0 {
                count += 1;
            }
        }
    }
    count
}

/// The share of the first screen (the top 700 points, as wide as the message) that pictures take,
/// while pictures are blocked: how much of what a person first sees is grey placeholder.
fn placeholder_share(rects: &[[f32; 4]], width: f32) -> f32 {
    // The first screen: 700 pt, or `--screen`'s height.
    let screen: f32 = std::env::args().skip_while(|a| a != "--screen").nth(1).and_then(|v| v.parse().ok()).unwrap_or(700.0);
    let screen = screen.clamp(100.0, 4000.0);
    if width <= 0.0 {
        return 0.0;
    }
    // Rows of the screen, a point apart, each covered or not (boxes may overlap or nest).
    let mut covered = vec![0.0f32; screen as usize];
    for &[_, y, w, h] in rects {
        let (top, bottom) = (y.max(0.0) as usize, ((y + h).min(screen)).max(0.0) as usize);
        for row in covered.iter_mut().take(bottom).skip(top) {
            *row = (*row + w.min(width)).min(width);
        }
    }
    covered.iter().sum::<f32>() / (width * screen)
}
