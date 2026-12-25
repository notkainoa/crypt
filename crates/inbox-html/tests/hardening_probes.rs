//! Mail that once hung the reader or asked for more memory than there is, each case at a size the
//! code before its fix could not finish in the time given (docs/html.md, section 10).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use inbox_html::{BaseStyle, DarkModePolicy, HtmlEngine, InlinePart, PrepareOptions, RemoteContentPolicy, export_sanitized_html, image_size, image_too_large};

fn engine() -> &'static HtmlEngine {
    static ENGINE: std::sync::OnceLock<HtmlEngine> = std::sync::OnceLock::new();
    ENGINE.get_or_init(HtmlEngine::new)
}

/// One at a time: they share the engine's one thread, and the program's work is what is timed.
fn gate() -> std::sync::MutexGuard<'static, ()> {
    static GATE: Mutex<()> = Mutex::new(());
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long this program has worked so far: processor time, of all its threads. From the system's own
/// list of programs, which tells it in whole seconds on Windows (asking for it directly takes unsafe
/// code). None where there is no such list.
fn worked() -> Option<Duration> {
    let me = std::process::id();
    let said = if cfg!(windows) {
        let list = std::process::Command::new("tasklist").args(["/v", "/fo", "csv", "/nh", "/fi", &format!("PID eq {me}")]).output().ok()?;
        // "name","pid","session","number","memory","state","user","h:mm:ss","title"
        String::from_utf8_lossy(&list.stdout).split("\",\"").nth(7)?.to_owned()
    } else {
        let list = std::process::Command::new("ps").args(["-o", "time=", "-p", &me.to_string()]).output().ok()?;
        String::from_utf8_lossy(&list.stdout).trim().to_owned()
    };
    said.split(':').try_fold(0.0, |all, part| part.parse::<f64>().ok().map(|n| all * 60.0 + n)).map(Duration::from_secs_f64)
}

/// Runs `f`, which may work for `limit`: processor time, since on a computer short of memory any of
/// these can wait for many times what it works. The clock only ends one that is stuck.
fn time_worked<F>(limit: Duration, f: F) -> Result<Duration, String>
where
    F: FnOnce() + Send + 'static,
{
    const STUCK: Duration = Duration::from_secs(120);
    // The list's seconds are whole ones.
    let limit = limit + Duration::from_secs(1);
    let (tx, rx) = mpsc::channel();
    let (before, began) = (worked(), Instant::now());
    std::thread::spawn(move || {
        f();
        let _ = tx.send(());
    });
    loop {
        let done = rx.recv_timeout(Duration::from_secs(2));
        // (By the clock where the system doesn't say.)
        let spent = before.zip(worked()).map_or(began.elapsed(), |(before, now)| now.saturating_sub(before));
        match done {
            _ if spent > limit => return Err(format!("worked for {:.0}s, past its {:.0}s", spent.as_secs_f64(), limit.as_secs_f64())),
            Ok(()) => return Ok(spent),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err("panicked".to_owned()),
            Err(mpsc::RecvTimeoutError::Timeout) if began.elapsed() > STUCK => return Err(format!("is stuck: {:.0}s by the clock", STUCK.as_secs_f64())),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn run_within<F>(name: &str, limit: Duration, f: F)
where
    F: FnOnce() + Send + 'static,
{
    let _one = gate();
    // The engine takes a page apart after the test that made it has let go of it: this one's turn on
    // the same thread comes when that is done, and isn't counted with what follows.
    let _ = engine().prepare(b"<p>x</p>", &[], &PrepareOptions::default());
    let began = Instant::now();
    match time_worked(limit, f) {
        Ok(spent) => eprintln!("probe {name}: worked {:.0}s, {:.1}s by the clock", spent.as_secs_f64(), began.elapsed().as_secs_f64()),
        Err(why) => panic!("probe {name} {why}"),
    }
}

/// What the limits are for: one that works too long is caught, and one that only waits isn't.
#[test]
fn a_slow_one_is_caught_and_a_waiting_one_is_not() {
    let _one = gate();
    // Looking back through all that came before from each of many, as the slow ones did.
    static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let slow = time_worked(Duration::from_secs(3), || {
        let text = "url(x) ".repeat(400_000);
        let found = text.match_indices("url(").take_while(|_| !STOP.load(std::sync::atomic::Ordering::Relaxed)).filter(|(i, _)| text.as_bytes()[..*i].iter().rev().any(|b| *b == b';')).count();
        assert_eq!(found, 0);
    });
    STOP.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(slow.as_ref().is_err_and(|why| why.starts_with("worked for")), "{slow:?}");
    let waiting = time_worked(Duration::from_secs(3), || std::thread::sleep(Duration::from_secs(9)));
    assert!(waiting.is_ok(), "{waiting:?}");
}

mod hardening {
    use super::*;

#[test]
fn ol_many_list_items_does_not_hang() {
    run_within("ol 20k li", Duration::from_secs(12), || {
        let html = format!("<ol>{}</ol>", "<li>x</li>".repeat(20_000));
        let mut doc = engine()
            .prepare(html.as_bytes(), &[], &PrepareOptions::default())
            .expect("prepare");
        let _ = doc.accessible();
        doc.select_all();
        let _ = doc.selected_text();
    });
}

#[test]
fn table_many_rows_does_not_hang() {
    // About 6 s of work in a development build, and it grows evenly with the rows.
    run_within("table 30k rows", Duration::from_secs(12), || {
        let html = format!("<table>{}</table>", "<tr><td>x</td></tr>".repeat(30_000));
        let _ = engine().prepare(html.as_bytes(), &[], &PrepareOptions::default());
    });
}

#[test]
fn an_exports_styles_are_read_in_one_pass() {
    for part in ["url(data:", "url(#", "image-set(", "image-set('", "src(data:", "\\", "\\7\\32 ", "@import ", "url(data:,)"] {
        run_within(part, Duration::from_secs(8), move || {
            let css = part.repeat(200_000 / part.len());
            let html = format!("<style>.a{{background:{css}</style><p style=\"background:{css}\">hi</p>");
            let _ = export_sanitized_html(html.as_bytes(), &[]);
            let _ = export_sanitized_html(html.replace("</style>", ")</style>").as_bytes(), &[]);
        });
    }
}

#[test]
fn css_many_unclosed_urls_does_not_hang() {
    run_within("css 200k unclosed url(", Duration::from_secs(5), || {
        let html = format!("<style>{}</style><p>hi</p>", "url(".repeat(200_000));
        let _ = engine().prepare(html.as_bytes(), &[], &PrepareOptions::default());
        let _ = export_sanitized_html(html.as_bytes(), &[]);
    });
}

/// Boxes that are never closed, dressed so the guard against deep nesting (`cap_deep_nesting`) didn't
/// count them: the parser looks through every open one for each new one.
fn deep(name: &'static str, html: String) {
    run_within(name, Duration::from_secs(8), move || {
        let _ = engine().prepare(html.as_bytes(), &[], &PrepareOptions::default());
        let _ = export_sanitized_html(html.as_bytes(), &[]);
    });
}

/// Each was looked through to the mail's end for the other way to end a comment.
#[test]
fn a_mail_of_small_comments_does_not_hang() {
    run_within("small comments", Duration::from_secs(8), || {
        for part in ["<!---->", "<!-- a -->", "<!--a--!>", "<!--[if mso]>x<![endif]-->"] {
            let html = format!("<p>Hello</p>{}", part.repeat((1 << 20) / part.len()));
            engine().prepare(html.as_bytes(), &[], &PrepareOptions::default()).expect("prepared");
            assert!(export_sanitized_html(html.as_bytes(), &[]).contains("Hello"));
        }
    });
}

/// All its lines were walked for each line break in it, and for each word with a style.
#[test]
fn a_paragraph_of_thousands_of_lines_does_not_hang() {
    run_within("many lines", Duration::from_secs(12), || {
        for part in ["a line<br>", "<br>", "x <span>y</span>"] {
            for dark in [false, true] {
                let html = part.repeat(65_536 / part.len());
                let base_style = if dark { BaseStyle::dark() } else { BaseStyle::light() };
                let opts = PrepareOptions { dark, dark_mode: DarkModePolicy::AdaptOrLight, light_style: Some(BaseStyle::light()), base_style, ..PrepareOptions::default() };
                engine().prepare(html.as_bytes(), &[], &opts).expect("prepared");
            }
        }
    });
}

#[test]
fn unclosed_boxes_with_a_slash_do_not_hang() {
    deep("50k <div/>", format!("{}hi", "<div/>".repeat(50_000)));
}

#[test]
fn unclosed_boxes_of_a_made_up_name_do_not_hang() {
    deep("50k <x>", format!("{}hi", "<x>".repeat(50_000)));
}

#[test]
fn unclosed_boxes_of_a_long_or_dashed_name_do_not_hang() {
    deep("50k <mail-wrapper-block>", format!("{}hi", "<mail-wrapper-block>".repeat(50_000)));
}

#[test]
fn unclosed_tables_in_tables_do_not_hang() {
    deep("20k <table><tr><td>", format!("{}hi", "<table><tr><td>".repeat(20_000)));
}

#[test]
fn unclosed_boxes_after_a_stray_quote_do_not_hang() {
    deep("a stray quote, 50k <div>", format!("<i c=y'>{}hi", "<div>".repeat(50_000)));
}

#[test]
fn unclosed_boxes_after_an_empty_comment_do_not_hang() {
    deep("an empty comment, 50k <div>", format!("<!-->{}hi<!--->{0}", "<div>".repeat(25_000)));
}

#[test]
fn many_unclosed_divs_align_simple_does_not_hang() {
    run_within("50k unclosed <div> align_simple", Duration::from_secs(5), || {
        let html = format!("{}hi", "<div>".repeat(50_000));
        let opts = PrepareOptions {
            align_simple: true,
            ..PrepareOptions::default()
        };
        let _ = engine().prepare(html.as_bytes(), &[], &opts);
    });
}

#[test]
fn many_color_attrs_follow_theme_ink_does_not_hang() {
    run_within("50k color= follow_theme_ink", Duration::from_secs(10), || {
        let html = format!("<p>{}</p>", "color=red ".repeat(50_000));
        let opts = PrepareOptions {
            follow_theme_ink: true,
            ..PrepareOptions::default()
        };
        let _ = engine().prepare(html.as_bytes(), &[], &opts);
    });
}

#[test]
fn table_colspan_rowspan_extremes() {
    let many = format!("<table><tr>{}</tr></table>", "<td colspan=\"1000\" rowspan=\"3\">a</td>".repeat(80));
    let row = format!("<table><tr>{}</tr><tr><td>a</td></tr></table>", "<td>a</td>".repeat(1_200));
    let cases = [
        ("colspan=0 rowspan=0", "<table><tr><td colspan=\"0\" rowspan=\"0\">a</td><td>b</td></tr></table>"),
        ("colspan=-5 rowspan=-5", "<table><tr><td colspan=\"-5\" rowspan=\"-5\">a</td><td>b</td></tr></table>"),
        ("colspan=2000000000", "<table><tr><td colspan=\"2000000000\">a</td></tr></table>"),
        ("rowspan=2000000000", "<table><tr><td rowspan=\"2000000000\">a</td></tr><tr><td>b</td></tr></table>"),
        ("colspan=100000 rowspan=100000", "<table><tr><td colspan=\"100000\" rowspan=\"100000\">a</td></tr></table>"),
        ("colspan=65535", "<table><tr><td>a</td><td colspan=\"65535\">b</td><td>c</td></tr><tr><td>d</td></tr></table>"),
        ("many wide cells", many.as_str()),
        ("1,200 cells in a row", row.as_str()),
    ];
    for (name, html) in cases {
        let html_owned = html.to_owned();
        run_within(name, Duration::from_secs(5), move || {
            let res = engine().prepare(html_owned.as_bytes(), &[], &PrepareOptions::default());
            eprintln!("  {name} -> {:?}", res.as_ref().map(|d| (d.width_pt(), d.height_pt())));
            let doc = res.expect("colspan/rowspan must not panic engine");
            assert!(doc.height_pt().is_finite() && doc.height_pt() < 100_000.0);
        });
    }
}

#[test]
fn extreme_css_dimensions() {
    run_within("extreme CSS dimensions", Duration::from_secs(5), || {
        let html = r#"
            <div style="width:999999999px;height:999999999px;font-size:999999px;margin:999999999px;line-height:999999">huge</div>
            <div style="width:-999999px;height:-999999px;font-size:-50px;margin:-999999999px;line-height:-10">neg</div>
            <div style="width:calc(1 / 0 * 1px);height:calc(infinity * 1px);font-size:calc(nan * 1px);line-height:calc(1 / 0)">nan-inf</div>
            <div style="height:1e38px;width:1e38px">e38</div>
        "#;
        let opts = PrepareOptions {
            dark: true,
            dark_mode: DarkModePolicy::AdaptOrLight,
            light_style: Some(BaseStyle::light()),
            ..PrepareOptions::default()
        };
        let doc = engine().prepare(html.as_bytes(), &[], &opts).expect("extreme css dims");
        eprintln!("  extreme CSS dims -> height_pt={}, width_pt={}", doc.height_pt(), doc.width_pt());
        assert!(doc.height_pt().is_finite(), "height_pt must be finite, got {}", doc.height_pt());
        assert!(doc.height_pt() <= inbox_html::MAX_DOC_HEIGHT_PT, "height_pt blew up to {}", doc.height_pt());
    });
}

/// The limit on height is for heights nobody wrote words to fill: a very long message shows whole.
#[test]
fn a_very_long_message_is_not_cut_short() {
    let _one = gate();
    let html = "<p>One more line of a very long digest.</p>".repeat(9_000);
    let doc = engine().prepare(html.as_bytes(), &[], &PrepareOptions::default()).expect("a long message");
    assert!(doc.height_pt() > 200_000.0, "{}", doc.height_pt());
    assert!(doc.height_pt() < inbox_html::MAX_DOC_HEIGHT_PT);
}

#[test]
fn image_bmp_bomb_rejected() {
    let _one = gate();
    let mut bmp = vec![0u8; 54];
    bmp[0] = b'B';
    bmp[1] = b'M';
    bmp[2..6].copy_from_slice(&(54u32).to_le_bytes());
    bmp[10..14].copy_from_slice(&(54u32).to_le_bytes());
    bmp[14..18].copy_from_slice(&(40u32).to_le_bytes());
    bmp[18..22].copy_from_slice(&(10_000i32).to_le_bytes());
    bmp[22..26].copy_from_slice(&(10_000i32).to_le_bytes());
    bmp[26..28].copy_from_slice(&(1u16).to_le_bytes());
    bmp[28..30].copy_from_slice(&(24u16).to_le_bytes());
    assert!(
        image_too_large(&bmp),
        "10,000x10,000 BMP bypassed image_too_large! image_size={:?}",
        image_size(&bmp)
    );
    let mut bmp5k = bmp.clone();
    bmp5k[18..22].copy_from_slice(&(5_000i32).to_le_bytes());
    bmp5k[22..26].copy_from_slice(&(5_000i32).to_le_bytes());
    let part = InlinePart {
        content_id: "bomb@test".into(),
        mime: "image/bmp".into(),
        bytes: bmp5k,
    };
    let _ = engine().prepare(b"<img src=\"cid:bomb@test\"><p>ok</p>", &[part], &PrepareOptions::default());
}

#[test]
fn images_extreme_declared_and_malformed_data() {
    run_within("declared 100000x100000 + malformed data + SVG", Duration::from_secs(5), || {
        let html = r#"
            <img src="https://ok.example/huge.png" width="100000" height="100000" alt="huge">
            <img src="https://ok.example/zero.png" width="0" height="0" alt="zero">
            <img src="https://ok.example/one.png" width="1" height="1" alt="one">
            <img src="data:,">
            <img src="data:image/png;base64,!!!not-base64!!!">
            <img src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAA">
            <img src="data:image/gif;base64,R0lGODlhAAAAAA==">
            <img src="data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='100000' height='100000'><rect width='100000' height='100000'/></svg>">
            <svg width="100000" height="100000"><rect width="100000" height="100000" fill="red"/></svg>
            <p>After images</p>
        "#;
        let doc = engine().prepare(html.as_bytes(), &[], &PrepareOptions::default()).expect("images");
        eprintln!("  100000x100000 images -> height_pt={}", doc.height_pt());
        assert!(doc.height_pt().is_finite() && doc.height_pt() <= inbox_html::MAX_DOC_HEIGHT_PT, "huge image blew up height to {}", doc.height_pt());
    });
}

#[test]
fn svg_data_uri_billion_laughs() {
    run_within("SVG data: URI billion laughs", Duration::from_secs(5), || {
        let mut svg = String::from("<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100'><defs><g id='a'><rect width='1' height='1'/></g>");
        for i in 1..=18 {
            let prev = (b'a' + (i - 1) as u8) as char;
            let cur = (b'a' + i as u8) as char;
            svg.push_str(&format!("<g id='{cur}'><use href='#{prev}'/><use href='#{prev}'/></g>"));
        }
        svg.push_str("</defs><use href='#s'/></svg>");
        let html = format!("<img src=\"data:image/svg+xml,{svg}\"><p>hi</p>");
        let _ = engine().prepare(html.as_bytes(), &[], &PrepareOptions::default());
    });
}

#[test]
fn seeded_mutation_fuzz_over_corpus() {
    let _one = gate();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("corpus");
    let mut seeds: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap().flatten() {
        let p = entry.path();
        if p.extension().is_some_and(|e| e == "html") {
            if let Ok(s) = std::fs::read_to_string(&p) {
                seeds.push(s);
            }
        }
    }
    seeds.sort();
    assert!(!seeds.is_empty());

    let mut state: u64 = 0xdead_beef_cafe_babe;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let muts = [
        "\u{0130}", "\u{212a}", "\u{202e}", "\u{0301}", "\0", "<!--", "<style>", "</style>",
        "url(", "@media{", "colspan=\"999999\"", "width=\"100000\"", "height:999999px;",
        "&#xD800;", "<svg>", "<table><tr><td>", "</div>", "font-family:", "data-inbox-blocked-img=\"1\"",
    ];
    let t0 = Instant::now();
    for i in 0..40 {
        let mut s = seeds[i % seeds.len()].clone();
        if s.len() > 20_000 {
            s.truncate(s.floor_char_boundary(20_000));
        }
        for _ in 0..(next() % 10 + 1) {
            let tok = muts[(next() as usize) % muts.len()];
            let pos = s.floor_char_boundary((next() as usize) % (s.len() + 1));
            s.insert_str(pos, tok);
        }
        let opts = PrepareOptions {
            dark: i % 2 == 1,
            dark_mode: if i % 3 == 0 { DarkModePolicy::AdaptOrLight } else { DarkModePolicy::Adapt },
            light_style: Some(BaseStyle::light()),
            white_as_page: i % 2 == 0,
            align_simple: i % 4 == 0,
            follow_theme_ink: i % 5 == 0,
            remote_content: RemoteContentPolicy::Blocked,
            ..PrepareOptions::default()
        };
        if let Ok(mut doc) = engine().prepare(s.as_bytes(), &[], &opts) {
            let _ = doc.find("a");
            let _ = doc.find("\u{0130}");
            doc.select_all();
            let _ = doc.selected_text();
            let _ = doc.accessible();
            let _ = doc.paint_tile(0.0, 256.0);
        }
        let _ = export_sanitized_html(s.as_bytes(), &[]);
    }
    eprintln!("inbox-html 40 seeded corpus mutations: {:.3}s", t0.elapsed().as_secs_f64());
}
}
