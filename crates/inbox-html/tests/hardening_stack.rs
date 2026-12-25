//! Stack-overflow probes kept in a separate test binary so a process abort on unmodified code
//! does not hide results from the other probe suites.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use inbox_html::{HtmlEngine, PrepareOptions, export_sanitized_html};

mod hardening {
    use super::*;

#[test]
fn css_deeply_nested_media_does_not_stack_overflow() {
    let html = format!(
        "<style>{}p{{color:red}}{}</style><p>hi</p>",
        "@media{".repeat(5_000),
        "}".repeat(5_000)
    );
    let out = export_sanitized_html(html.as_bytes(), &[]);
    assert!(out.contains("hi"));
    let engine = HtmlEngine::new();
    let doc = engine
        .prepare(html.as_bytes(), &[], &PrepareOptions::default())
        .expect("nested @media prepare");
    assert!(doc.height_pt().is_finite());
}

#[test]
fn deeply_nested_divs_and_tables_10000_do_not_stack_overflow() {
    let engine = HtmlEngine::new();
    let deep_div = format!("{}deep{}", "<div>".repeat(10_000), "</div>".repeat(10_000));
    let _ = export_sanitized_html(deep_div.as_bytes(), &[]);
    let doc = engine
        .prepare(deep_div.as_bytes(), &[], &PrepareOptions::default())
        .expect("10k divs");
    assert!(doc.height_pt().is_finite());

    let deep_tbl = format!(
        "{}deep{}",
        "<table><tr><td>".repeat(10_000),
        "</td></tr></table>".repeat(10_000)
    );
    let _ = export_sanitized_html(deep_tbl.as_bytes(), &[]);
    let doc = engine
        .prepare(deep_tbl.as_bytes(), &[], &PrepareOptions::default())
        .expect("10k tables");
    assert!(doc.height_pt().is_finite());
}
}
