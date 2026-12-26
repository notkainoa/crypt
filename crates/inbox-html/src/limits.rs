//! How much a message may ask to be laid out. Every box costs the layout about 0.05 to 0.1 ms, whatever
//! it is, and the messages opened after it wait: past these limits a message is shown as its text. The
//! numbers a table's parts carry count with what they ask for.

use blitz_dom::{BaseDocument, NodeId};
use blitz_html::HtmlDocument;
use markup5ever::{LocalName, QualName, local_name, ns};

/// The most elements: a page of divs that large takes about 6 s. (A sheet pasted from Excel by way of
/// Outlook has five or six for each cell.)
pub const MAX_ELEMENTS: usize = 150_000;
/// The most table cells: a list of 13,000 rows with six columns stays below. 90,000 take 4 to 10 s.
pub const MAX_CELLS: usize = 80_000;
/// The most cells in one row. Past a thousand columns they all lie in the last one.
pub const MAX_ROW_CELLS: usize = 5_000;
/// The most rows all cells together may reach over. A list of 3,000 rows with a few cells as tall as the
/// list comes to some thousands.
pub const MAX_ROWS_SPANNED: usize = 10_000_000;
/// The most columns the cells and the column marks of all tables claim together.
pub const MAX_COLUMNS: usize = 1_000_000;
/// As many as one table has (`MAX_COLUMNS` in Blitz's table.rs).
const TABLE_COLUMNS: usize = 1_000;

/// What there is too much of: how much, and the limit it passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TooMany {
    pub boxes: usize,
    pub limit: usize,
}

fn held(boxes: usize, limit: usize) -> Result<(), TooMany> {
    if boxes > limit { Err(TooMany { boxes, limit }) } else { Ok(()) }
}

fn named<'a>(doc: &'a BaseDocument, id: NodeId) -> &'a str {
    doc.get_node(id).and_then(|n| n.element_data()).map_or("", |e| e.name.local.as_ref())
}

fn children(doc: &BaseDocument, id: NodeId) -> &[NodeId] {
    doc.get_node(id).map_or(&[], |n| &n.children)
}

/// The number in an attribute, one if there's none.
fn number(doc: &BaseDocument, id: NodeId, name: LocalName) -> usize {
    doc.get_node(id).and_then(|n| n.element_data()).and_then(|e| e.attr(name)).and_then(|v| v.trim().parse().ok()).unwrap_or(1).max(1)
}

/// Counts what is in the page. A cell's `rowspan` ends with the rows there are below it, as in browsers. On
/// anything but a cell or a column these numbers mean nothing, and there they go. Answers how many columns
/// its tables claim together, which is at least what they keep.
pub(crate) fn hold(doc: &mut HtmlDocument) -> Result<usize, TooMany> {
    let mut columns = 0;
    let mut shorter: Vec<(NodeId, usize)> = Vec::new();
    let mut stray: Vec<(NodeId, LocalName)> = Vec::new();
    {
        let base: &BaseDocument = doc;
        let (mut elements, mut cells, mut spanned) = (0, 0, 0);
        let mut open: Vec<NodeId> = base.try_root_element().map(|r| r.id).into_iter().collect();
        while let Some(id) = open.pop() {
            let Some(node) = base.get_node(id) else { continue };
            let Some(el) = node.element_data() else { continue };
            elements += 1;
            held(elements, MAX_ELEMENTS)?;
            let name = el.name.local.as_ref();
            let cell = matches!(name, "td" | "th");
            for (attr, its_own) in [(local_name!("rowspan"), cell), (local_name!("colspan"), cell), (local_name!("span"), matches!(name, "col" | "colgroup"))] {
                if !its_own && el.attr(attr.clone()).is_some() {
                    stray.push((id, attr));
                }
            }
            match name {
                "td" | "th" => {
                    cells += 1;
                    held(cells, MAX_CELLS)?;
                    columns += number(base, id, local_name!("colspan")).min(TABLE_COLUMNS);
                    held(columns, MAX_COLUMNS)?;
                }
                "tr" => held(node.children.iter().filter(|c| matches!(named(base, **c), "td" | "th")).count(), MAX_ROW_CELLS)?,
                "col" | "colgroup" => {
                    columns += number(base, id, local_name!("span")).min(TABLE_COLUMNS);
                    held(columns, MAX_COLUMNS)?;
                }
                "table" => {
                    // Its rows in the order they're laid out in (the head first, the foot last, wherever they
                    // stand).
                    let (mut head, mut rows, mut foot): (Vec<NodeId>, Vec<NodeId>, Vec<NodeId>) = Default::default();
                    for &c in &node.children {
                        match named(base, c) {
                            "tr" => rows.push(c),
                            part @ ("tbody" | "thead" | "tfoot") => {
                                let rows = match part { "thead" => &mut head, "tfoot" => &mut foot, _ => &mut rows };
                                rows.extend(children(base, c).iter().filter(|r| named(base, **r) == "tr"));
                            }
                            _ => {}
                        }
                    }
                    let rows = [head, rows, foot].concat();
                    for (at, row) in rows.iter().enumerate() {
                        for &cell in children(base, *row).iter().filter(|c| matches!(named(base, **c), "td" | "th")) {
                            let span = number(base, cell, local_name!("rowspan"));
                            if span == 1 {
                                continue;
                            }
                            // (Only one that claims more rows than the whole table has: a slip by a row or two is
                            // laid out as it always was, and counts with all it claims.)
                            spanned += if span > rows.len() {
                                shorter.push((cell, rows.len() - at));
                                rows.len() - at
                            } else {
                                span
                            };
                            held(spanned, MAX_ROWS_SPANNED)?;
                        }
                    }
                }
                _ => {}
            }
            open.extend(node.children.iter().copied());
        }
    }
    if !shorter.is_empty() || !stray.is_empty() {
        let mut page = doc.mutate();
        for (cell, rows) in shorter {
            page.set_attribute(cell, QualName::new(None, ns!(), local_name!("rowspan")), &rows.to_string());
        }
        for (id, attr) in stray {
            page.clear_attribute(id, QualName::new(None, ns!(), attr));
        }
    }
    Ok(columns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_dom::DocumentConfig;
    use blitz_dom::node::SpecialElementData;
    use blitz_traits::shell::{ColorScheme, Viewport};

    /// A table keeps no more than a thousand columns, whatever its parts claim. (With a width: the last
    /// ones without are left out again. Small numbers: a test that fails must not take the computer's memory.)
    #[test]
    fn a_table_keeps_a_thousand_columns() {
        for (parts, kept) in [("<col style=width:2px span=10>", 10), ("<col style=width:2px span=1000>", 1000), ("<col style=width:2px span=4000>", 1000), ("<col style=width:2px span=900><col style=width:2px span=900>", 1000), ("<colgroup><col style=width:2px span=700><col style=width:2px span=2><col style=width:2px span=700></colgroup>", 1000)] {
            let html = format!("<table>{parts}<tr><td>one</td></tr></table>");
            let mut doc = HtmlDocument::from_html(&html, DocumentConfig { viewport: Some(Viewport::new(600, 400, 1.0, ColorScheme::Light)), ..Default::default() });
            assert!(hold(&mut doc).is_ok());
            doc.resolve(0.0);
            let columns: Vec<usize> = doc.tree().iter().filter_map(|(_, n)| match &n.element_data()?.special_data {
                SpecialElementData::TableRoot(table) => Some(table.columns.len()),
                _ => None,
            }).collect();
            assert_eq!(columns, [kept], "{parts}");
        }
    }
}
