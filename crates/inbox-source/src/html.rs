//! Plain-text conversion and decode safety net for incoming mail bodies.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Shown in place of a message's text when decoding it fails.
pub const UNREADABLE_TEXT: &str = "This email's text couldn't be read.";

/// Maximum estimated rows-times-columns work for a single HTML table (and total across a message)
/// before falling back. Ordinary newsletters stay orders of magnitude below this.
const MAX_TABLE_WORK: u64 = 200_000;
const MAX_TOTAL_TABLE_WORK: u64 = 1_000_000;

thread_local! {
    static CATCHING: Cell<u32> = const { Cell::new(0) };
    static UNWINDING: Cell<bool> = const { Cell::new(false) };
}

/// Whether a panic on this thread is caught by `decode_guarded` (read by the crash hook so a
/// caught decode failure never shows a close alert or writes email text to a crash report).
pub fn catching() -> bool {
    if CATCHING.get() == 0 || UNWINDING.get() {
        return false;
    }
    UNWINDING.set(true);
    true
}

/// Runs a single-message decode step behind a panic net so one unreadable email never stops the
/// rest.
pub fn decode_guarded<T>(f: impl FnOnce() -> T, fallback: impl FnOnce() -> T) -> T {
    CATCHING.set(CATCHING.get() + 1);
    UNWINDING.set(false);
    let out = catch_unwind(AssertUnwindSafe(f));
    UNWINDING.set(false);
    CATCHING.set(CATCHING.get().saturating_sub(1));
    match out {
        Ok(v) => v,
        Err(_) => fallback(),
    }
}

/// Estimates worst-case cell-grid work for a single `<table>` element (ignoring nested tables,
/// which are checked on their own).
fn table_work(table: &html2text::Handle, strip_spans: bool) -> u64 {
    let mut rows: u64 = 0;
    let mut max_row_cols: u64 = 0;
    let mut cur_row_cols: u64 = 0;
    let mut max_rowspan: u64 = 1;
    let mut total_cells: u64 = 0;
    let mut sum_rowspan: u64 = 0;

    // DFS in document order so each `<tr>` groups its own cells accurately.
    let mut stack: Vec<html2text::Handle> = table.children.borrow().iter().rev().cloned().collect();
    while let Some(node) = stack.pop() {
        if let html2text::Element { ref name, ref attrs, .. } = node.data {
            let tag = &name.local;
            if tag == "table" {
                continue;
            }
            if tag == "tr" {
                max_row_cols = max_row_cols.max(cur_row_cols);
                cur_row_cols = 0;
                rows += 1;
            } else if tag == "td" || tag == "th" {
                total_cells += 1;
                let (mut cs, mut rs): (u64, u64) = (1, 1);
                if !strip_spans {
                    for attr in attrs.borrow().iter() {
                        if &attr.name.local == "colspan" {
                            if let Ok(n) = attr.value.trim().parse::<u64>() {
                                cs = n.clamp(1, 1000);
                            }
                        } else if &attr.name.local == "rowspan"
                            && let Ok(n) = attr.value.trim().parse::<u64>()
                        {
                            rs = n.clamp(1, 65_534);
                        }
                    }
                }
                cur_row_cols = cur_row_cols.saturating_add(cs);
                max_rowspan = max_rowspan.max(rs);
                sum_rowspan = sum_rowspan.saturating_add(rs);
            }
        }
        let children = node.children.borrow();
        for child in children.iter().rev() {
            stack.push(child.clone());
        }
    }
    max_row_cols = max_row_cols.max(cur_row_cols);
    if total_cells == 0 {
        return 0;
    }
    let effective_rows = rows.max(1).saturating_add(max_rowspan.saturating_sub(1));
    let grid = effective_rows.saturating_mul(max_row_cols.max(1));
    grid.max(sum_rowspan).max(total_cells)
}

/// One pass of HTML-to-plain-text conversion: either keeping clamped spans (matching ordinary
/// newsletter rendering) or stripping `colspan`/`rowspan` as a fallback. Returns `Ok(None)` if any
/// table exceeds `MAX_TABLE_WORK`.
fn html_to_text_pass(html: &str, strip_spans: bool) -> Result<Option<String>, html2text::Error> {
    let cfg = html2text::config::plain();
    let dom = cfg.parse_html(html.as_bytes())?;
    let mut stack = vec![dom.document.clone()];
    let mut total_work: u64 = 0;
    while let Some(node) = stack.pop() {
        if let html2text::Element { ref name, ref attrs, .. } = node.data {
            if strip_spans {
                attrs
                    .borrow_mut()
                    .retain(|attr| &attr.name.local != "colspan" && &attr.name.local != "rowspan");
            } else {
                for attr in attrs.borrow_mut().iter_mut() {
                    if &attr.name.local == "colspan" {
                        if let Ok(n) = attr.value.parse::<usize>()
                            && n > 1000
                        {
                            attr.value = "1000".into();
                        }
                    } else if &attr.name.local == "rowspan"
                        && let Ok(n) = attr.value.parse::<usize>()
                        && n > 65_534
                    {
                        attr.value = "65534".into();
                    }
                }
            }
            if &name.local == "table" {
                let work = table_work(&node, strip_spans);
                total_work = total_work.saturating_add(work);
                if work > MAX_TABLE_WORK || total_work > MAX_TOTAL_TABLE_WORK {
                    return Ok(None);
                }
            }
        }
        stack.extend(node.children.borrow().iter().cloned());
    }
    let tree = cfg.dom_to_render_tree(&dom)?;
    cfg.render_to_string(tree, 100).map(Some)
}

/// Converts HTML to plain text: first keeping table spans as before (so ordinary mail reads
/// unchanged), falling back to a span-free pass if the first exceeds limits or fails, and finally
/// to `UNREADABLE_TEXT`.
pub fn html_to_text_or_fallback(html: &str) -> String {
    if let Some(text) = decode_guarded(|| html_to_text_pass(html, false).ok().flatten(), || None) {
        return text;
    }
    if let Some(text) = decode_guarded(|| html_to_text_pass(html, true).ok().flatten(), || None) {
        return text;
    }
    UNREADABLE_TEXT.to_owned()
}

/// Converts HTML to plain text, keeping table spans when within limits and falling back to a
/// span-free pass before returning an error.
pub fn html_to_text(html: &str) -> Result<String, html2text::Error> {
    if let Some(text) = decode_guarded(|| html_to_text_pass(html, false).ok().flatten(), || None) {
        return Ok(text);
    }
    match decode_guarded(|| html_to_text_pass(html, true), || Ok(None)) {
        Ok(Some(text)) => Ok(text),
        Ok(None) => Ok(UNREADABLE_TEXT.to_owned()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exact baseline conversion (clamped spans, width 100) for verifying ordinary newsletters
    /// stay word-for-word identical.
    fn baseline(html: &str) -> String {
        let cfg = html2text::config::plain();
        let dom = cfg.parse_html(html.as_bytes()).expect("parse");
        let tree = cfg.dom_to_render_tree(&dom).expect("tree");
        cfg.render_to_string(tree, 100).expect("render")
    }

    #[test]
    fn narrow_side_columns_and_merged_heading_match_baseline_word_for_word() {
        let newsletter = r#"
            <table>
                <tr><td colspan="3"><h1>Weekly Harbor Dispatch — Code 482913 — Total $129.50</h1></td></tr>
                <tr>
                    <td></td>
                    <td><p>Welcome back to the weekly harbor dispatch. Ferry schedules shift to winter hours on Monday morning, and pier repairs finish by Friday afternoon.</p></td>
                    <td></td>
                </tr>
                <tr><td colspan="3"><p>Manage your subscription preferences online.</p></td></tr>
            </table>
        "#;
        let expected = baseline(newsletter);
        let actual = html_to_text_or_fallback(newsletter);
        assert_eq!(actual, expected);
        assert!(actual.contains("Weekly Harbor Dispatch"));
        assert!(actual.contains("482913"));
        assert!(actual.contains("$129.50"));
    }

    #[test]
    fn tall_sidebar_cell_matches_baseline_word_for_word() {
        let magazine = r#"
            <table>
                <tr>
                    <td rowspan="3"><p>Featured Essay: Coastal Architecture</p></td>
                    <td><p>Part 1: Timber and Salt Air</p></td>
                </tr>
                <tr>
                    <td><p>Part 2: Designing for Winter Storms</p></td>
                </tr>
                <tr>
                    <td><p>Part 3: Restoring the Old Boathouse</p></td>
                </tr>
                <tr><td colspan="2"><p>Read the full issue online.</p></td></tr>
            </table>
        "#;
        let expected = baseline(magazine);
        let actual = html_to_text_or_fallback(magazine);
        assert_eq!(actual, expected);
    }

    #[test]
    fn order_receipt_with_merged_cells_matches_baseline_word_for_word() {
        let receipt = r#"
            <table>
                <tr><th colspan="3">Order #4821 Confirmed</th></tr>
                <tr>
                    <td rowspan="2">Coffee Beans</td>
                    <td>2 x 250g</td>
                    <td>$28.00</td>
                </tr>
                <tr>
                    <td>Shipping</td>
                    <td>$5.00</td>
                </tr>
                <tr><td colspan="2">Total</td><td>$33.00</td></tr>
            </table>
        "#;
        let expected = baseline(receipt);
        let actual = html_to_text_or_fallback(receipt);
        assert_eq!(actual, expected);
    }

    #[test]
    fn decode_guarded_returns_fallback_after_panic() {
        let out = decode_guarded(
            || -> String {
                let empty: &[u8] = &[];
                format!("{}", empty[0])
            },
            || UNREADABLE_TEXT.to_owned(),
        );
        assert_eq!(out, UNREADABLE_TEXT);
    }
}
