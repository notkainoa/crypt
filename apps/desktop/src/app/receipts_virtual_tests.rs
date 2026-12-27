//! Full-window behavioral tests for virtualized Receipts & Records (`virtual_rows` + sticky
//! calendar-month overlays): windowing, J/K beyond visible rows, Shift+picks, folding at rest and
//! while scrolled deep inside a month, Export from sticky overlay, jumping to unbuilt rows
//! (`Reveal`), restoring scroll position, and screen-reader `setSize` / `positionInSet` / no
//! duplicate month headings.

use super::*;
use inbox_api::{Card, Key, Participant, Summary};
use inbox_core::time::{DAY_MS, days_from_civil};
use rune::{Env, Key as K, KeyEvent, Mods, Runtime};
use serde_json::Value;

fn synthetic_receipts(count: usize) -> (Vec<Summary>, LocalClock) {
    synthetic_receipts_in_months(count, 12)
}

fn synthetic_receipts_in_months(count: usize, months: usize) -> (Vec<Summary>, LocalClock) {
    let merchants = [
        ("Cloudhost", "billing@cloudhost.example", "Invoice #INV-{i}", "Amount due: ${amt}.00"),
        ("Northshop", "orders@northshop.example", "Order #112-{i}", "Order total: ${amt}.45"),
        ("Harbor Air", "receipts@harborair.example", "Flight confirmation XK{i}", "Total paid: ${amt}.80"),
        ("Signform", "docs@signform.example", "Signed NDA agreement #{i}", "Executed contract"),
    ];
    let now_ms = days_from_civil(2026, 12, 20) * DAY_MS + 12 * 3_600_000;
    let clock = LocalClock::new(now_ms, 0);
    let span = months.clamp(1, 12);
    let mut rows = Vec::with_capacity(count);
    for i in 0..count {
        let (sender, addr, subj_t, prev_t) = merchants[i % merchants.len()];
        let amt = 15 + (i * 13) % 300;
        let month = 12 - (i * span / count.max(1)) as u32;
        let day = 1 + (i % 27) as u32;
        let date_ms = days_from_civil(2026, month.clamp(1, 12), day) * DAY_MS + ((i % 20) as i64) * 3_600_000;
        let id = format!("vrec-{i:04}");
        rows.push(Summary {
            key: Key::new("acct-1", &id),
            facts: Card {
                account: "acct-1".to_owned(),
                id,
                subject: subj_t.replace("{i}", &format!("{i:04}")),
                date: date_ms,
                category: "Receipts".to_owned(),
                sender: sender.to_owned(),
                sender_address: Some(addr.to_owned()),
                preview: prev_t.replace("{amt}", &amt.to_string()),
                unread: i % 4 == 0,
                unread_count: usize::from(i % 4 == 0),
                messages: 1,
                starred: false,
                attachment: i % 5 == 0,
                draft: false,
                invite: false,
                team: false,
                basis: String::new(),
                arrived_at: None,
            },
            participants: sender.to_owned(),
            people: vec![Participant {
                name: sender.to_owned(),
                address: Some(addr.to_owned()),
                sender: true,
                me: false,
            }],
            lead: sender.to_owned(),
            mailboxes: vec![inbox_core::views::BUCKET_RECORDS.to_owned()],
            fresh: false,
            impostor: None,
            warning: None,
            signin: None,
            pinned: false,
            watched: false,
            reply_all: false,
            triage: None,
        });
    }
    (rows, clock)
}

fn open_virtual_receipts(name: &str, count: usize) -> Runtime<App> {
    open_virtual_receipts_in_months(name, count, 12)
}

fn open_virtual_receipts_in_months(name: &str, count: usize, months: usize) -> Runtime<App> {
    let path = std::env::temp_dir().join(format!("inbox-vrec-{}-{name}", std::process::id()));
    let mut app = App::new(
        Saved::default(),
        Store::memory(),
        Profile { path, fixture: true, disposable: true },
        true,
        Instant::now(),
    );
    app.step(Event::SetPreset(inbox_core::PresetId::Column));
    app.step(Event::DismissNotice);
    // Stop the demo background engine from clobbering the seeded synthetic receipts during `poll()`.
    app.engine = None;
    let (rows, clock) = synthetic_receipts_in_months(count, months);
    app.mail.seed_records_for_test(rows, clock);
    let mut rt = Runtime::new(app, crate::shell::view, (1180.0, 760.0), Env::new(true, 1.0));
    rt.on_key = Some(on_key);
    rt.update(|s, tx| crate::shell::turn::tend(&s.mail, tx));
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    rt
}

/// Settles scroll springs using coarse 160ms frames (~0.96s in 6 frames instead of 60).
fn settle_scroll(rt: &mut Runtime<App>) {
    for _ in 0..6 {
        rt.frame(0.16);
    }
}

fn press_key(rt: &mut Runtime<App>, key: K, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
}

fn click_at(rt: &mut Runtime<App>, x: f32, y: f32) {
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
}

fn find_a11y_node<'a>(v: &'a Value, pred: &impl Fn(&Value) -> bool) -> Option<&'a Value> {
    if pred(v) {
        return Some(v);
    }
    for c in v["children"].as_array().into_iter().flatten() {
        if let Some(found) = find_a11y_node(c, pred) {
            return Some(found);
        }
    }
    None
}

fn collect_a11y_nodes<'a>(v: &'a Value, pred: &impl Fn(&Value) -> bool, out: &mut Vec<&'a Value>) {
    if pred(v) {
        out.push(v);
    }
    for c in v["children"].as_array().into_iter().flatten() {
        collect_a11y_nodes(c, pred, out);
    }
}

#[test]
fn receipts_virtual_rows_mounts_only_window_and_navigates_beyond_viewport() {
    let mut rt = open_virtual_receipts("window-jk", 60);

    // 1. Only a bounded window around the viewport is built, never all 60 rows.
    let mounted_recs: usize = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("rec-")))
        .count();
    assert!(mounted_recs > 8 && mounted_recs < 60, "expected virtualized window, got {mounted_recs} mounted receipt rows");

    let drawn = rt.state.mail.receipts_drawn().expect("Receipts on screen");
    assert_eq!(drawn.keys.len(), 60);

    // 2. First J places the cursor on row 0; 14 more J steps cross the first viewport and
    //    into month 3 (well past the initial viewport height).
    press_key(&mut rt, K::Text("j".into()), Mods::default());
    assert_eq!(rt.state.mail.cursor(), Some(crate::mail::Item::Thread(drawn.keys[0].clone())));
    for step in 1..=14 {
        rt.key(KeyEvent { key: K::Text("j".into()), mods: Mods::default() });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.mail.cursor(),
            Some(crate::mail::Item::Thread(drawn.keys[step].clone())),
            "J step {step} failed to advance cursor"
        );
    }
    settle_scroll(&mut rt);
    let vp = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::parts::list::KEY))
        .expect("message-list viewport");
    let vp_top = vp.rect[1];
    let vp_bot = vp.rect[1] + vp.rect[3];
    let expected = drawn.keys[14].clone();
    let row_key = crate::mail::receipts_view::receipt_row_key(&expected);
    let el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(row_key.as_str()))
        .expect("15th receipt must be mounted after J steps");
    assert!(el.rect[1] >= vp_top + 33.5 && el.rect[1] + el.rect[3] <= vp_bot + 1.0, "target row must land cleanly inside viewport below sticky month band: {:?}", el.rect);

    // 3. Step K back up 3 rows.
    for _ in 0..3 {
        rt.key(KeyEvent { key: K::Text("k".into()), mods: Mods::default() });
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.mail.cursor(), Some(crate::mail::Item::Thread(drawn.keys[11].clone())));

    // 4. Jump straight to the very last (unbuilt) receipt and back to the first via real Effect::Reveal.
    let last_key = drawn.keys[59].clone();
    let last_row = crate::mail::receipts_view::receipt_row_key(&last_key);
    rt.update(|s, tx| s.send(Event::Move(i32::MAX), tx));
    settle_scroll(&mut rt);
    assert_eq!(rt.state.mail.cursor(), Some(crate::mail::Item::Thread(last_key.clone())));
    let last_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(last_row.as_str()))
        .expect("60th unbuilt receipt must mount via Effect::Reveal");
    assert!(last_el.rect[1] + last_el.rect[3] <= vp_bot + 1.0 && last_el.rect[1] >= vp_top + 33.5, "last receipt visible: {:?}", last_el.rect);

    let first_key = drawn.keys[0].clone();
    let first_row = crate::mail::receipts_view::receipt_row_key(&first_key);
    rt.update(|s, tx| s.send(Event::Move(i32::MIN), tx));
    settle_scroll(&mut rt);
    assert_eq!(rt.state.mail.cursor(), Some(crate::mail::Item::Thread(first_key.clone())));
    let first_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(first_row.as_str()))
        .expect("1st receipt must mount again via Effect::Reveal");
    assert!(first_el.rect[1] + first_el.rect[3] <= vp_bot + 1.0 && first_el.rect[1] >= vp_top + 33.5, "first receipt visible: {:?}", first_el.rect);
}

#[test]
fn receipts_virtual_rows_sticky_overlay_fold_export_and_shift_picks() {
    let mut rt = open_virtual_receipts("sticky-fold-pick", 300);
    let snap = rt.state.mail.receipts_snapshot();
    let first_month = snap.view.months[0].month;
    let first_month_count = snap.view.months[0].record_count;
    assert!(first_month_count >= 20);

    // 1. Shift-pick a range spanning across the first month boundary (including unbuilt rows).
    let k0 = snap.drawn.keys[0].clone();
    let k_across = snap.drawn.keys[first_month_count + 3].clone();
    rt.update(|s, tx| {
        s.send(Event::Point(crate::mail::Item::Thread(k0.clone())), tx);
        s.send(Event::TogglePick, tx);
        s.send(Event::PickTo(k_across.clone()), tx);
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.mail.picked().len(), first_month_count + 4, "Shift-pick range must include every receipt across months");

    // 2. Scroll squarely inside month 0 so its sticky overlay pins at y = 0, then click Export on the sticky overlay.
    rt.update(|_, tx| tx.scroll_to_instant(crate::parts::list::KEY, 0.0, 420.0));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    let export_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("held-rec-export-btn"))
        .expect("sticky overlay Export button must be mounted while scrolled inside month 0");
    let cx = export_el.rect[0] + export_el.rect[2] * 0.5;
    let cy = export_el.rect[1] + export_el.rect[3] * 0.5;
    click_at(&mut rt, cx, cy);
    assert_eq!(*rt.state.mail.overlay(), Overlay::ReceiptsExport, "clicking pinned Export must open modal (rect={:?})", export_el.rect);
    rt.update(|s, tx| s.send(Event::CloseOverlay, tx));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }

    // 3. Click the pinned month-0 sticky header to fold month 0; picks hidden by the fold must drop.
    let head_key = format!("held-rec-head-{}", first_month.iso());
    let head_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(head_key.as_str()))
        .expect("pinned month-0 sticky header must exist");
    click_at(&mut rt, head_el.rect[0] + 40.0, head_el.rect[1] + head_el.rect[3] * 0.5);
    assert!(rt.state.mail.receipts.is_month_collapsed(first_month), "clicking pinned month band must fold month");
    assert_eq!(rt.state.mail.picked().len(), 4, "folding month 0 must drop its hidden picks while keeping month 1 picks");
}

#[test]
fn receipts_virtual_rows_a11y_reports_exact_receipt_count_positions_and_no_duplicate_headers() {
    let mut rt = open_virtual_receipts("a11y", 300);
    press_key(&mut rt, K::Text("j".into()), Mods::default());

    let tree = rt.accessibility_json();
    let listbox = find_a11y_node(&tree, &|n| n["key"] == crate::parts::list::KEY && n["role"] == "list-box")
        .expect("Receipts listbox must exist in a11y tree");

    // 1. Virtual rows container setSize equals exact visible receipt count (300), NOT 300 + 12 month headers!
    let rows_key = crate::parts::list::receipts_rows_key(&rt.state.mail);
    let rows_node = find_a11y_node(listbox, &|n| n["key"] == rows_key.as_str())
        .expect("Receipts virtual rows node must exist in a11y tree");
    assert_eq!(rows_node["setSize"].as_u64(), Some(300), "setSize must count visible receipts only: {rows_node}");

    // 2. activeDescendant points to the focused receipt row's `rec-*` key.
    let first_key = rt.state.mail.receipts_drawn().unwrap().keys[0].clone();
    let first_row = crate::mail::receipts_view::receipt_row_key(&first_key);
    assert_eq!(listbox["activeDescendant"].as_str(), Some(first_row.as_str()));

    // 3. Mounted receipt options have exact 1-based position (skipping month headings).
    let mut options = Vec::new();
    collect_a11y_nodes(listbox, &|n| n["role"] == "list-box-option", &mut options);
    assert!(!options.is_empty());
    assert_eq!(options[0]["key"].as_str(), Some(first_row.as_str()));
    assert_eq!(options[0]["position"].as_u64(), Some(1));
    for (idx, opt) in options.iter().enumerate() {
        assert_eq!(opt["position"].as_u64(), Some((idx + 1) as u64), "option {idx} position drifted");
    }

    // 4. Sticky overlay owns month header buttons & Export with zero duplicates from in-flow rows.
    let mut month_buttons = Vec::new();
    collect_a11y_nodes(
        listbox,
        &|n| n["role"] == "button" && n["key"].as_str().is_some_and(|k| k.contains("month-head") || k.contains("held-rec-head")),
        &mut month_buttons,
    );
    assert!(!month_buttons.is_empty());
    assert!(
        month_buttons.iter().all(|b| b["key"].as_str().is_some_and(|k| k.starts_with("held-rec-head-"))),
        "only sticky overlay month buttons should appear in a11y tree (no in-flow duplicates): {month_buttons:?}"
    );
    let mut export_buttons = Vec::new();
    collect_a11y_nodes(
        listbox,
        &|n| n["key"].as_str().is_some_and(|k| k == "receipts-inline-export-btn" || k == "held-rec-export-btn"),
        &mut export_buttons,
    );
    assert_eq!(export_buttons.len(), 1, "Export button must appear exactly once in a11y tree");
    assert_eq!(export_buttons[0]["key"].as_str(), Some("held-rec-export-btn"));

    // 5. Fold month 0: setSize shrinks by month 0's count and month 1's first receipt becomes #1.
    let snap = rt.state.mail.receipts_snapshot();
    let m0 = snap.view.months[0].month;
    let m0_count = snap.view.months[0].record_count;
    rt.update(|s, tx| s.send(Event::ReceiptsToggleMonth(m0), tx));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    let tree2 = rt.accessibility_json();
    let listbox2 = find_a11y_node(&tree2, &|n| n["key"] == crate::parts::list::KEY && n["role"] == "list-box").unwrap();
    let rows_node2 = find_a11y_node(listbox2, &|n| n["key"] == rows_key.as_str()).unwrap();
    assert_eq!(rows_node2["setSize"].as_u64(), Some((300 - m0_count) as u64));
    let mut options2 = Vec::new();
    collect_a11y_nodes(listbox2, &|n| n["role"] == "list-box-option", &mut options2);
    assert_eq!(options2[0]["position"].as_u64(), Some(1));

    // 6. Fold EVERY remaining month: virtual rows container hides from AccessKit so it never
    //    reports `setSize = month_count` (12), while all 12 collapsed month buttons remain live.
    let rest_months: Vec<_> = snap.view.months[1..].iter().map(|m| m.month).collect();
    rt.update(|s, tx| {
        for ym in rest_months {
            s.send(Event::ReceiptsToggleMonth(ym), tx);
        }
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    let tree3 = rt.accessibility_json();
    let listbox3 = find_a11y_node(&tree3, &|n| n["key"] == crate::parts::list::KEY && n["role"] == "list-box").unwrap();
    assert!(
        find_a11y_node(listbox3, &|n| n["key"] == rows_key.as_str()).is_none(),
        "when all months are folded, rows container must not report setSize = month_count"
    );
    let mut options3 = Vec::new();
    collect_a11y_nodes(listbox3, &|n| n["role"] == "list-box-option", &mut options3);
    assert!(options3.is_empty(), "all months folded must expose 0 receipt options");
    let mut collapsed_btns = Vec::new();
    collect_a11y_nodes(
        listbox3,
        &|n| n["role"] == "button" && n["key"].as_str().is_some_and(|k| k.starts_with("held-rec-head-")),
        &mut collapsed_btns,
    );
    assert_eq!(collapsed_btns.len(), 12, "all 12 collapsed month buttons must stay accessible");
}

#[test]
fn receipts_virtual_rows_far_jumps_reopen_month_and_narrow_search_land_on_row() {
    let mut rt = open_virtual_receipts("far-jumps-reopen-search", 300);
    let snap = rt.state.mail.receipts_snapshot();
    assert_eq!(snap.drawn.keys.len(), 300);
    assert_eq!(snap.view.months.len(), 12);

    let vp = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::parts::list::KEY))
        .expect("message-list viewport");
    let vp_top = vp.rect[1];
    let vp_bot = vp.rect[1] + vp.rect[3];

    let assert_row_in_view = |rt: &Runtime<App>, key: &Key, ctx: &str| {
        let rkey = crate::mail::receipts_view::receipt_row_key(key);
        let elems = rt.elements();
        let el = elems
            .iter()
            .find(|e| e.key.as_deref() == Some(rkey.as_str()))
            .unwrap_or_else(|| {
                let recs: Vec<_> = elems
                    .iter()
                    .filter_map(|e| e.key.as_deref().filter(|k| k.starts_with("rec-")))
                    .collect();
                panic!(
                    "{ctx}: target row {rkey} was not mounted (scrolled={:.1}, visible={:?}, mounted={} first={:?} last={:?})",
                    crate::parts::list::scrolled(),
                    rt.state.mail.receipts_visible(),
                    recs.len(),
                    recs.first(),
                    recs.last(),
                )
            });
        assert!(
            el.rect[1] >= vp_top + 33.5 && el.rect[1] + el.rect[3] <= vp_bot + 1.0,
            "{ctx}: target row {rkey} landed outside viewport [{}, {}]: {:?}",
            vp_top + 34.0,
            vp_bot,
            el.rect
        );
    };

    // Helper: jump to `target` via real `Event::Move` -> `Effect::Reveal` -> `reveal_list_row`.
    let reveal_by_move = |rt: &mut Runtime<App>, target: &Key, instant: bool| {
        let drawn = rt.state.mail.receipts_drawn().unwrap();
        let target_pos = drawn.keys.iter().position(|k| k == target).expect("target in drawn");
        let cur_pos = rt
            .state
            .mail
            .cursor()
            .and_then(|c| match c {
                crate::mail::Item::Thread(k) => drawn.keys.iter().position(|x| x == &k),
                _ => None,
            })
            .unwrap_or(0);
        let delta = target_pos as i32 - cur_pos as i32;
        rt.update(|s, tx| {
            if instant {
                tx.instant();
            }
            if delta == 0 {
                s.send(Event::Move(0), tx);
            } else {
                s.send(Event::Move(delta), tx);
            }
        });
    };

    // 1. Far jump straight to the last receipt (End) across 11 unvisited calendar months via Effect::Reveal.
    //    Place the cursor on row 0 first (with no cursor, positive Move lands on row 0).
    let end_key = snap.drawn.keys[299].clone();
    press_key(&mut rt, K::Text("j".into()), Mods::default());
    rt.update(|s, tx| s.send(Event::Move(i32::MAX), tx));
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    assert_row_in_view(&rt, &end_key, "End jump across unvisited months");

    // 2. Fold months 0..6, jump to month 9 via Effect::Reveal, then reopen collapsed month 2 and reveal a row inside it.
    let months_to_fold: Vec<_> = snap.view.months[..6].iter().map(|m| m.month).collect();
    let reopen_month = snap.view.months[2].month;
    let m2_first_rec_idx = snap.view.months[2].record_indices[0];
    let m2_first_key = snap.view.records[m2_first_rec_idx].key.clone();
    let m9_first_rec_idx = snap.view.months[9].record_indices[0];
    let m9_first_key = snap.view.records[m9_first_rec_idx].key.clone();
    rt.update(|s, tx| {
        for ym in &months_to_fold {
            s.send(Event::ReceiptsToggleMonth(*ym), tx);
        }
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    reveal_by_move(&mut rt, &m9_first_key, false);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    assert_row_in_view(&rt, &m9_first_key, "jump to month 9 with 6 months folded above");

    // Reopen month 2 and reveal its first receipt via Effect::Reveal (instant jump lands in 1 frame).
    rt.update(|s, tx| s.send(Event::ReceiptsToggleMonth(reopen_month), tx));
    reveal_by_move(&mut rt, &m2_first_key, true);
    rt.frame(1.0 / 60.0);
    assert_row_in_view(&rt, &m2_first_key, "reopened month 2 row after instant jump");

    // 3. Apply a search query that narrows 300 receipts down to just a few records, while scrolled deep.
    // Every 4th merchant template is `Invoice #INV-{i}`; searching "INV-029" matches only 2-3 records.
    rt.update(|s, tx| {
        for ym in &months_to_fold {
            if s.mail.receipts.is_month_collapsed(*ym) {
                s.send(Event::ReceiptsToggleMonth(*ym), tx);
            }
        }
        s.mail.receipts_show(|r| r.set_search_query("INV-029"));
    });
    // `receipts_visible` must clamp immediately (no stale deep indices before the next frame).
    let narrowed_now = rt.state.mail.receipts_snapshot();
    assert!(
        rt.state.mail.receipts_visible().end <= narrowed_now.rows.len(),
        "narrow search must clamp receipts_visible immediately: {:?} vs len {}",
        rt.state.mail.receipts_visible(),
        narrowed_now.rows.len()
    );
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    let narrowed = rt.state.mail.receipts_snapshot();
    assert!(!narrowed.drawn.keys.is_empty() && narrowed.drawn.keys.len() <= 5, "expected narrow search hit set, got {}", narrowed.drawn.keys.len());
    let first_hit = narrowed.drawn.keys[0].clone();
    let last_hit = narrowed.drawn.keys.last().unwrap().clone();
    reveal_by_move(&mut rt, &last_hit, false);
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    assert_row_in_view(&rt, &first_hit, "narrowed search first hit");
    assert_row_in_view(&rt, &last_hit, "narrowed search last hit");
}

#[test]
fn receipts_virtual_rows_scrollbar_drag_never_flickers() {
    let mut rt = open_virtual_receipts("scrollbar-drag", 60);
    let vp = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::parts::list::KEY))
        .expect("message-list viewport");
    let vp_top = vp.rect[1];
    let vp_bot = vp.rect[1] + vp.rect[3];
    // Right-edge scrollbar strip inside `message-list`.
    let bar_x = vp.rect[0] + vp.rect[2] - 6.0;
    let start_y = vp_top + 14.0;
    let end_y = vp_bot - 14.0;

    // Hover onto the thumb at the top of the track, press down, and drag smoothly to the end.
    rt.pointer_move(bar_x, start_y);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(bar_x, start_y);
    rt.frame(1.0 / 60.0);

    let mut prev_scroll = crate::parts::list::scrolled();
    let mut max_scroll = prev_scroll;
    for step in 1..=6 {
        let y = start_y + (end_y - start_y) * (step as f32 / 6.0);
        rt.pointer_move(bar_x, y);
        rt.frame(1.0 / 60.0);
        let cur_scroll = crate::parts::list::scrolled();
        // Allow tiny float epsilon while asserting no erratic backward jump/oscillation.
        assert!(
            cur_scroll + 1.0 >= prev_scroll,
            "scrollbar drag step {step}: scroll jumped backwards ({prev_scroll} -> {cur_scroll})"
        );
        prev_scroll = cur_scroll;
        max_scroll = max_scroll.max(cur_scroll);

        // Every frame during the drag must paint visible receipt rows (no blank frames) and keep
        // a month band pinned at the viewport top (no missing sticky header flicker).
        let elems = rt.elements();
        let visible_recs = elems
            .iter()
            .filter(|e| {
                e.key.as_deref().is_some_and(|k| k.starts_with("rec-"))
                    && e.rect[1] + e.rect[3] > vp_top
                    && e.rect[1] < vp_bot
            })
            .count();
        assert!(
            visible_recs >= 8,
            "scrollbar drag step {step} (scroll={cur_scroll:.1}): only {visible_recs} visible receipt rows (flicker/blank)"
        );
        // Either a single sticky band rests at [vp_top, vp_top + 34], or two adjacent month bands
        // are in a seamless 1:1 push-off handoff covering [vp_top, vp_top + 34] with zero gap.
        let mut bands: Vec<[f32; 4]> = elems
            .iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("held-rec-band-") || k.starts_with("receipts-month-band-"))
                    && e.rect[1] + e.rect[3] > vp_top - 0.5
                    && e.rect[1] < vp_top + 34.5
            })
            .map(|e| e.rect)
            .collect();
        bands.sort_by(|a, b| a[1].total_cmp(&b[1]));
        let mut covered = vp_top;
        for r in &bands {
            if r[1] <= covered + 1.5 {
                covered = covered.max(r[1] + r[3]);
            }
        }
        assert!(
            covered >= vp_top + 32.5,
            "scrollbar drag step {step} (scroll={cur_scroll:.1}): sticky month band gap at top of viewport (covered={:.1}, bands={bands:?})",
            covered - vp_top
        );
    }
    rt.pointer_up(bar_x, end_y);
    rt.frame(1.0 / 60.0);
    assert!(
        max_scroll > 1500.0,
        "scrollbar drag should traverse most of the 60-receipt list (max_scroll={max_scroll:.1})"
    );
}

fn pick_checks(rt: &Runtime<App>) -> usize {
    rt.elements().into_iter().filter(|e| e.key.as_deref() == Some("pick-check")).count()
}

fn step_frames(rt: &mut Runtime<App>, n: usize) {
    for _ in 0..n {
        rt.frame(1.0 / 60.0);
    }
}

/// A second receipt picked with the cursor on it gets its check, and loses it again.
#[test]
fn virtual_receipts_second_pick_under_cursor_shows_check() {
    let mut rt = open_virtual_receipts("vrec-check", 40);
    press_key(&mut rt, K::Text("j".into()), Mods::default());
    rt.update(|s, tx| s.send(Event::TogglePick, tx));
    step_frames(&mut rt, 3);
    assert_eq!((rt.state.mail.picked().len(), pick_checks(&rt)), (1, 1), "the first pick");
    press_key(&mut rt, K::Text("j".into()), Mods::default());
    rt.update(|s, tx| s.send(Event::TogglePick, tx));
    step_frames(&mut rt, 3);
    assert_eq!((rt.state.mail.picked().len(), pick_checks(&rt)), (2, 2), "the second pick");
    // The cursor goes off it and back (that draws it right), then X lets it go.
    press_key(&mut rt, K::Text("j".into()), Mods::default());
    press_key(&mut rt, K::Text("k".into()), Mods::default());
    rt.update(|s, tx| s.send(Event::TogglePick, tx));
    step_frames(&mut rt, 3);
    assert_eq!((rt.state.mail.picked().len(), pick_checks(&rt)), (1, 1), "let go again");
}

/// Folding the month the cursor is in, far down, leaves the list where it is.
#[test]
fn virtual_receipts_folding_cursors_month_keeps_scroll() {
    let mut rt = open_virtual_receipts("vrec-jump", 300);
    rt.update(|_, tx| tx.scroll_to_instant(crate::parts::list::KEY, 0.0, 4000.0));
    step_frames(&mut rt, 6);
    let snap = rt.state.mail.receipts_snapshot();
    let start = rt.state.mail.receipts_visible().start;
    let at = snap.month_rows.iter().rposition(|&r| r <= start).expect("a month");
    let month = snap.view.months[at].month;
    let row = (start + 1..start + 6)
        .find_map(|i| match snap.rows.get(i) {
            Some(crate::mail::receipts_view::VirtualReceiptRow::Record { month_index, summary_index, .. }) if *month_index == at => Some(snap.summaries[*summary_index].key.clone()),
            _ => None,
        })
        .expect("a receipt of that month in sight");
    // The pointer crosses that row on its way to the pinned heading.
    rt.update(|s, tx| {
        s.send(Event::Hover(crate::mail::Item::Thread(row.clone()), [590.0, 300.0]), tx);
        s.send(Event::Unhover, tx);
    });
    step_frames(&mut rt, 3);
    let before = crate::parts::list::scrolled();
    assert!(before > 2000.0, "far down: {before}");
    rt.update(|s, tx| s.send(Event::ReceiptsToggleMonth(month), tx));
    step_frames(&mut rt, 90);
    let after = crate::parts::list::scrolled();
    assert!(after > 1000.0, "folding {month:?} went from {before} to {after}");
}

/// The heading pinned at the top is the month of the rows under it, also right after a month is folded or
/// opened. (`frames` 1: the very next frame. 6: whether it puts itself right.)
#[test]
fn virtual_receipts_pinned_month_matches_after_opening_last() {
    for frames in [6, 1] {
        let mut rt = open_virtual_receipts(&format!("vrec-pinned-{frames}"), 300);
        let snap = rt.state.mail.receipts_snapshot();
        let (last, first) = (snap.view.months[11].month, snap.view.months[0].month);
        rt.update(|s, tx| s.send(Event::ReceiptsToggleMonth(last), tx));
        step_frames(&mut rt, 4);
        rt.update(|_, tx| tx.scroll_to_instant(crate::parts::list::KEY, 0.0, 1.0e6));
        step_frames(&mut rt, 10);
        let heads = |rt: &Runtime<App>| rt.elements().into_iter().filter_map(|e| e.key.filter(|k| k.starts_with("held-rec-head-"))).collect::<Vec<_>>();
        let december = format!("held-rec-head-{}", first.iso());
        assert!(!heads(&rt).contains(&december), "at rest at the end: {:?}", heads(&rt));
        rt.update(|s, tx| s.send(Event::ReceiptsToggleMonth(last), tx));
        step_frames(&mut rt, frames);
        assert!(!heads(&rt).contains(&december), "{frames} frames after opening the last month: {:?}, rows {:?}", heads(&rt), rt.state.mail.receipts_visible());
    }
}

/// Findings 4 & 5: keyboard focus lands directly on the top-painted sticky overlay month headings
/// and Export (so their focus rings are never covered), the pinned month remains reachable by
/// keyboard and screen reader even when scrolled >2 viewports past its unmounted in-flow row,
/// and Export stays reachable far down via the command menu (`OpenReceiptsExport`).
#[test]
fn receipts_virtual_rows_keyboard_focus_rings_and_far_down_reachability() {
    let mut rt = open_virtual_receipts("focus-far-down", 300);
    let snap = rt.state.mail.receipts_snapshot();
    let first_month = snap.view.months[0].month;
    let first_head = format!("held-rec-head-{}", first_month.iso());

    // 1. Focus the top sticky month header and Export via keyboard: both live on the top-painted
    //    overlay (`held-rec-*`) so their focus rings are visible (never obscured by an opaque copy).
    rt.update(|_, tx| tx.focus(first_head.clone(), true));
    step_frames(&mut rt, 2);
    let head_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(first_head.as_str()))
        .expect("sticky month-0 header must exist");
    assert!(head_el.focused && head_el.focus_visible, "month-0 sticky header must show keyboard focus ring");
    // Space toggles the focused month header.
    press_key(&mut rt, K::Text(" ".into()), Mods::default());
    assert!(rt.state.mail.receipts.is_month_collapsed(first_month), "Space on focused sticky month header folds month");
    press_key(&mut rt, K::Text(" ".into()), Mods::default());
    assert!(!rt.state.mail.receipts.is_month_collapsed(first_month), "Space again unfolds month");

    // Tab advances straight onto the sticky Export button with its visible focus ring.
    press_key(&mut rt, K::Tab, Mods::default());
    let export_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("held-rec-export-btn"))
        .expect("sticky Export button must exist");
    assert!(export_el.focused && export_el.focus_visible, "Export button must show keyboard focus ring");
    press_key(&mut rt, K::Text(" ".into()), Mods::default());
    assert_eq!(*rt.state.mail.overlay(), Overlay::ReceiptsExport, "Space on focused Export opens modal");
    rt.update(|s, tx| s.send(Event::CloseOverlay, tx));
    step_frames(&mut rt, 3);

    // 2. Scroll far down into a deep month (>2 viewports past its in-flow header row): build a
    //    tall 1,000-receipt list (~83 receipts/month) and scroll ~2,500pt past a month's start
    //    so its in-flow header row is unmounted while its sticky overlay stays pinned at y = 0.
    let mut deep = open_virtual_receipts("focus-deep-month", 1000);
    let dsnap = deep.state.mail.receipts_snapshot();
    deep.update(|_, tx| tx.scroll_to_instant(crate::parts::list::KEY, 0.0, 18_100.0));
    step_frames(&mut deep, 6);
    let vis_start = deep.state.mail.receipts_visible().start;
    let pinned_idx = dsnap
        .month_rows
        .partition_point(|&r| r <= vis_start)
        .checked_sub(1)
        .expect("a pinned month covering vis_start");
    let pinned_m = dsnap.view.months[pinned_idx].month;
    let pinned_in_flow = format!("receipts-month-row-{}", pinned_m.iso());
    let pinned_head = format!("held-rec-head-{}", pinned_m.iso());
    assert!(
        !deep.elements().iter().any(|e| e.key.as_deref() == Some(pinned_in_flow.as_str())),
        "pinned month {pinned_m:?} in-flow row should be unmounted >2 viewports above (vis_start={vis_start}, month_row={})",
        dsnap.month_rows[pinned_idx]
    );
    let pinned_el = deep
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(pinned_head.as_str()))
        .expect("pinned month sticky header must stay mounted far down");
    assert!(pinned_el.focusable, "far-down pinned month header must stay focusable");

    // Screen reader still sees the pinned month button far down.
    let tree = deep.accessibility_json();
    assert!(
        find_a11y_node(&tree, &|n| n["role"] == "button" && n["key"] == pinned_head.as_str()).is_some(),
        "pinned month button must stay in a11y tree far down"
    );

    // Reach the pinned month header via real Key::Tab / Shift+Tab (exercising Rune's
    // `ScrollReveal::into_view` focus path, not `Tx::focus`), confirm its focus ring is visible,
    // verify the viewport stays in place, and verify Space folds that deep pinned month.
    let before_scroll = crate::parts::list::scrolled();
    let next_m = dsnap.view.months[pinned_idx + 1].month;
    let next_head = format!("held-rec-head-{}", next_m.iso());
    deep.update(|_, tx| tx.focus(pinned_head.clone(), true));
    step_frames(&mut deep, 2);
    // Tab to the next month heading (if mounted below) or straight out, then Shift+Tab back onto
    // `pinned_head` so Rune runs its real keyboard Tab navigation + focus-reveal path.
    press_key(&mut deep, K::Tab, Mods::default());
    let after_tab_focus = deep.elements().into_iter().find(|e| e.focused).and_then(|e| e.key);
    assert!(
        after_tab_focus.as_deref() != Some(pinned_head.as_str()),
        "Tab must advance off {pinned_head} (next_head={next_head})"
    );
    press_key(&mut deep, K::Tab, Mods { shift: true, ..Mods::default() });
    step_frames(&mut deep, 10);
    let pinned_focused = deep
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(pinned_head.as_str()))
        .expect("pinned month header still mounted after Shift+Tab");
    assert!(
        pinned_focused.focused && pinned_focused.focus_visible,
        "Shift+Tab back to far-down pinned month must show keyboard focus ring"
    );
    assert!(
        (crate::parts::list::scrolled() - before_scroll).abs() < 1.0,
        "Tabbing onto far-down pinned month {pinned_m:?} must not jump viewport (before={before_scroll}, after={})",
        crate::parts::list::scrolled()
    );
    press_key(&mut deep, K::Text(" ".into()), Mods::default());
    assert!(
        deep.state.mail.receipts.is_month_collapsed(pinned_m),
        "Space on keyboard-focused far-down pinned month must fold it"
    );

    // Export remains reachable from far down via the command menu (`OpenReceiptsExport`).
    assert!(
        crate::mail::commands::build_for(&deep.state.mail, crate::mail::commands::Typed::InMenu)
            .iter()
            .any(|c| c.event == Event::OpenReceiptsExport),
        "command menu must offer Export receipts from any scroll depth"
    );
}

/// `restore_scroll` in `poll` is not overruled by
/// `rest_cursor -> reveal_list_row` even as `poll` keeps running every frame, and the first `J`
/// afterwards brings the unshown cursor into view.
#[test]
fn receipts_virtual_rows_restore_scroll_in_poll_does_not_jump_to_top() {
    let mut rt = open_virtual_receipts("restore-scroll-poll", 60);
    rt.state.restore_scroll = Some(1800.0);
    for _ in 0..10 {
        rt.update(|s, tx| {
            let now = tx.clock();
            poll(s, now, tx);
        });
        rt.frame(1.0 / 60.0);
    }
    let after = crate::parts::list::scrolled();
    assert!(after > 1200.0, "restore_scroll must not be overruled by rest_cursor: scrolled={after}");
    assert!(rt.state.mail.cursor().is_some(), "unshown cursor must be placed on restore");
    assert!(!rt.state.mail.cursor_shown(), "cursor remains unshown until a key moves it");

    // First `J` activates the unshown cursor AND reveals it into view.
    press_key(&mut rt, K::Text("j".into()), Mods::default());
    settle_scroll(&mut rt);
    assert!(rt.state.mail.cursor_shown(), "first J after restore_scroll must show cursor");
    let Some(crate::mail::Item::Thread(cur_key)) = rt.state.mail.cursor() else {
        panic!("expected receipt cursor after first J");
    };
    let row_key = crate::mail::receipts_view::receipt_row_key(&cur_key);
    let vp = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(crate::parts::list::KEY)).expect("viewport");
    let row_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(row_key.as_str()))
        .expect("cursor row must be mounted after first J reveal");
    assert!(
        row_el.rect[1] >= vp.rect[1] + 33.5 && row_el.rect[1] + row_el.rect[3] <= vp.rect[1] + vp.rect[3] + 1.0,
        "first J after restore_scroll must bring cursor into view: row={:?} vp={:?}",
        row_el.rect,
        vp.rect
    );
}


/// The receipt drawn in the middle of the list, by its place among the virtual rows, and the month it is in.
fn middle_receipt_row(rt: &Runtime<App>) -> (usize, usize) {
    let snap = rt.state.mail.receipts_snapshot();
    let elems = rt.elements();
    let vp = elems.iter().find(|e| e.key.as_deref() == Some(crate::parts::list::KEY)).expect("the list").rect;
    let mid = vp[1] + vp[3] * 0.5;
    let key = elems
        .iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k.starts_with("rec-")) && e.rect[1] <= mid && e.rect[1] + e.rect[3] > mid)
        .and_then(|e| e.key.clone())
        .expect("a receipt in the middle");
    let row = snap.row_keys.iter().position(|k| *k == key).expect("its row");
    (row, snap.month_rows.iter().rposition(|&r| r <= row).expect("its month"))
}

/// The list jumps, and before the frame that hears of it the receipts' stamp moves on with the same rows
/// (here a mail sent with a file; as well a star or a read from another device, or a sorting result). The range in
/// sight has to be the new one all the same, and the pinned month the one of the rows under it.
#[test]
fn virtual_receipts_visible_range_updates_when_stamp_moves() {
    let mut rt = open_virtual_receipts("vrec-range", 300);
    let snap = rt.state.mail.receipts_snapshot();
    let first = format!("held-rec-head-{}", snap.view.months[0].month.iso());
    let sent = snap.drawn.keys[2].clone();
    let before = rt.state.mail.receipts_visible();
    rt.update(|_, tx| tx.scroll_to_instant(crate::parts::list::KEY, 0.0, 6000.0));
    rt.frame(1.0 / 60.0);
    // Still the old one here, or this test tries nothing.
    assert_eq!(rt.state.mail.receipts_visible(), before, "the test's own premise: not heard of yet");
    rt.update(|s, _| s.mail.set_sent_files(vec![sent.clone()]));
    step_frames(&mut rt, 20);
    let (row, month) = middle_receipt_row(&rt);
    let seen = rt.state.mail.receipts_visible();
    assert!(seen.contains(&row), "20 frames later the app takes {seen:?} for in sight, and row {row} is drawn in the middle");
    assert!(month > 1, "far enough down: {month}");
    assert!(!rt.elements().iter().any(|e| e.key.as_deref() == Some(first.as_str())), "the first month is pinned over month {month}");
}

/// A month folded with the mouse, then Tab: moves to the next category.
#[test]
fn virtual_receipts_tab_after_month_click_steps_category() {
    let mut rt = open_virtual_receipts("vrec-tab", 300);
    assert!(rt.state.mail.has_tabs());
    let head = format!("held-rec-head-{}", rt.state.mail.receipts_snapshot().view.months[0].month.iso());
    let at = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(head.as_str())).expect("the heading").rect;
    click_at(&mut rt, at[0] + 40.0, at[1] + at[3] * 0.5);
    let was = rt.state.mail.effective_receipts_filter();
    press_key(&mut rt, K::Tab, Mods::default());
    let on = rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key);
    assert_ne!(rt.state.mail.effective_receipts_filter(), was, "still the same category, the keys on {on:?}");
}

/// Folding a tall month while scrolled deep leaves scroll unchanged at the fold, and
/// the first `J` brings the newly-shown cursor into sight rather than activating it off-screen.
#[test]
fn virtual_receipts_tall_month_fold_and_first_j_reveals_cursor() {
    // 60 receipts across 3 months = 20 rows (~1,274pt > 1.8x viewport) per month.
    let mut rt = open_virtual_receipts_in_months("vrec-tall-fold", 60, 3);
    let snap = rt.state.mail.receipts_snapshot();
    // Scroll into the middle of Month 1 so Month 0 sits off-screen above and Month 2 sits below.
    rt.update(|_, tx| tx.scroll_to_instant(crate::parts::list::KEY, 0.0, 1500.0));
    step_frames(&mut rt, 4);
    let vis_start = rt.state.mail.receipts_visible().start;
    let pinned_idx = snap.month_rows.partition_point(|&r| r <= vis_start).checked_sub(1).expect("pinned month");
    let pinned_m = snap.view.months[pinned_idx].month;
    let in_month_key = (vis_start..vis_start + 6)
        .find_map(|i| match snap.rows.get(i) {
            Some(crate::mail::receipts_view::VirtualReceiptRow::Record { month_index, summary_index, .. })
                if *month_index == pinned_idx =>
            {
                Some(snap.summaries[*summary_index].key.clone())
            }
            _ => None,
        })
        .expect("visible receipt in tall month");
    rt.update(|s, tx| {
        s.send(Event::Hover(crate::mail::Item::Thread(in_month_key.clone()), [590.0, 300.0]), tx);
        s.send(Event::Unhover, tx);
    });
    step_frames(&mut rt, 2);
    let before = crate::parts::list::scrolled();
    rt.update(|s, tx| s.send(Event::ReceiptsToggleMonth(pinned_m), tx));
    step_frames(&mut rt, 4);
    assert!(
        crate::parts::list::scrolled() > 800.0,
        "folding tall month must not jump to top (before={before}, after={})",
        crate::parts::list::scrolled()
    );
    assert!(!rt.state.mail.cursor_shown(), "cursor stays unshown after fold");

    // First `J` activates the cursor AND reveals it into the viewport if it was off-screen.
    press_key(&mut rt, K::Text("j".into()), Mods::default());
    settle_scroll(&mut rt);
    assert!(rt.state.mail.cursor_shown(), "first J must show cursor");
    let Some(crate::mail::Item::Thread(cur_key)) = rt.state.mail.cursor() else {
        panic!("expected surviving receipt cursor after first J");
    };
    let row_key = crate::mail::receipts_view::receipt_row_key(&cur_key);
    let vp = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(crate::parts::list::KEY)).expect("viewport");
    let row_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(row_key.as_str()))
        .expect("cursor row must be mounted after first J reveal");
    assert!(
        row_el.rect[1] >= vp.rect[1] + 33.5 && row_el.rect[1] + row_el.rect[3] <= vp.rect[1] + vp.rect[3] + 1.0,
        "first J must bring off-screen unshown cursor into view: row={:?} vp={:?}",
        row_el.rect,
        vp.rect
    );
}

/// When `self.selection` holds a receipt hidden by switching category
/// filter (leaving `cursor() == None` while `selection` is still `Selection::Cursor(hidden_key)`
/// and `keys_driving == false`), the very first `J` must NOT be swallowed — it must move onto a
/// drawn receipt and show the cursor.
#[test]
fn virtual_receipts_hidden_selection_does_not_swallow_first_j() {
    let mut rt = open_virtual_receipts("vrec-hidden-j", 120);
    let snap = rt.state.mail.receipts_snapshot();
    // Pick an Orders receipt (`Northshop` / `Order #112-...`) that is hidden when switching All -> Invoices.
    let order_key = snap
        .view
        .records
        .iter()
        .find(|r| r.category == crate::mail::receipts_view::ReceiptCategory::Orders)
        .expect("synthetic receipts include Orders")
        .key
        .clone();
    // Put an unshown cursor (`Event::Point`, `keys_driving == false`) on that Orders receipt.
    rt.update(|s, tx| s.send(Event::Point(crate::mail::Item::Thread(order_key.clone())), tx));
    step_frames(&mut rt, 2);
    assert_eq!(rt.state.mail.cursor(), Some(crate::mail::Item::Thread(order_key)));
    assert!(!rt.state.mail.cursor_shown(), "pointed cursor starts unshown (keys_driving == false)");

    // Switch All -> Invoices directly on `Mail` (so `App::send`'s `rest_cursor()` doesn't run yet):
    // hides the Orders receipt (`cursor() == None`) while `self.selection` still holds the hidden
    // key and `keys_driving` stays false.
    let _ = rt.state.mail.step(Event::StepTab(1), 0.0);
    step_frames(&mut rt, 3);
    assert_eq!(
        rt.state.mail.effective_receipts_filter(),
        crate::mail::receipts_view::ReceiptFilter::Invoices
    );
    assert_eq!(rt.state.mail.cursor(), None, "Orders receipt must be hidden under Invoices");
    assert!(!rt.state.mail.cursor_shown(), "cursor must still be unshown before first J");

    // Very first `J` must NOT be swallowed by the early return in `Event::Move`.
    press_key(&mut rt, K::Text("j".into()), Mods::default());
    assert!(rt.state.mail.cursor().is_some(), "first J after filter hides selection must land on a drawn receipt");
    assert!(rt.state.mail.cursor_shown(), "first J must show cursor, not be swallowed");

    // Also verify through `App::send(Event::StepTab(1), tx)` on a fresh runtime where
    // `keys_driving == false`: switching All -> Invoices hides the Orders receipt, `rest_cursor`
    // moves onto an Invoice (not swallowed), and the first `J` shows it.
    let mut rt2 = open_virtual_receipts("e24-hidden-j-send", 120);
    let snap2 = rt2.state.mail.receipts_snapshot();
    let order_key2 = snap2
        .view
        .records
        .iter()
        .find(|r| r.category == crate::mail::receipts_view::ReceiptCategory::Orders)
        .expect("synthetic receipts include Orders")
        .key
        .clone();
    rt2.update(|s, tx| s.send(Event::Point(crate::mail::Item::Thread(order_key2)), tx));
    step_frames(&mut rt2, 2);
    assert!(!rt2.state.mail.cursor_shown());
    rt2.update(|s, tx| s.send(Event::StepTab(1), tx));
    step_frames(&mut rt2, 3);
    assert_eq!(
        rt2.state.mail.effective_receipts_filter(),
        crate::mail::receipts_view::ReceiptFilter::Invoices
    );
    press_key(&mut rt2, K::Text("j".into()), Mods::default());
    assert!(rt2.state.mail.cursor().is_some(), "first J after App::send StepTab must land on a drawn receipt");
    assert!(rt2.state.mail.cursor_shown(), "first J after App::send StepTab must show cursor");
}

/// E24 Cures 2, 3 & 4 in the Inbox (`Ran::many`): lines `mail/mod.rs:11432` and `parts/list.rs:958`
/// serve every list, so verify off-screen unshown cursor reveal on first `J`, clean `J` from empty
/// selection, and `Tab` stepping Inbox split tabs after a pointer click on an inner sender button.
#[test]
fn e24_inbox_first_j_reveals_offscreen_cursor_and_click_sender_btn_tab_steps_splits() {
    use super::questions::Ran;

    let mut ran = Ran::many("e24-inbox");
    ran.rt.on_key = Some(on_key);
    assert!(ran.rt.state.mail.has_tabs(), "demo inbox must have split tabs");

    // 1. Inbox Cure 2 & 3: with an unshown cursor at row 0 and the viewport scrolled far down
    //    (as after `restore_scroll`), the first `J` must light the cursor AND reveal row 0 into view.
    let first = ran.rt.state.mail.list().items().into_iter().next().expect("inbox has rows");
    let first_key = crate::mail::item_key(&first);
    ran.rt.update(|_, tx| tx.scroll_to_instant(crate::parts::list::KEY, 0.0, 2000.0));
    ran.frames();
    assert!(crate::parts::list::scrolled() > 100.0, "demo inbox must scroll down");
    assert_eq!(ran.rt.state.mail.cursor(), Some(first.clone()));
    assert!(!ran.rt.state.mail.cursor_shown());
    assert_eq!(ran.rt.state.mail.out_of_sight(&Event::Archive, 1.0e9), Some(first_key.clone()));
    press_key(&mut ran.rt, K::Text("j".into()), Mods::default());
    ran.wait(1.0);
    assert!(ran.rt.state.mail.cursor_shown(), "first J in inbox must show cursor");
    let vp = ran.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(crate::parts::list::KEY)).expect("inbox viewport");
    let row_el = ran
        .rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(first_key.as_str()))
        .expect("row 0 must be mounted after first J reveal in inbox");
    assert!(
        row_el.rect[1] + row_el.rect[3] > vp.rect[1] && row_el.rect[1] < vp.rect[1] + vp.rect[3],
        "first J in inbox must bring off-screen unshown cursor into view: row={:?} vp={:?}",
        row_el.rect,
        vp.rect
    );

    // 2. Inbox Cure 4: open a folded sender in Updates, click an inner `fold-act-*` button
    //    (preferring "Mark all read"), then press Tab: Tab must still step to the next split tab.
    ran.rt.state.step(Event::SetTab(inbox_core::views::HOME_UPDATES));
    ran.frames();
    let sender_id = ran
        .rt
        .state
        .mail
        .list()
        .held()
        .iter()
        .find_map(|r| match r {
            inbox_api::Row::Sender(s) => Some(s.id.clone()),
            _ => None,
        })
        .expect("demo inbox Updates has a folded sender");
    ran.rt.update(|s, tx| s.send(Event::Sender(sender_id.clone(), crate::mail::fold::Act::Toggle), tx));
    ran.frames();
    let btn = ran
        .rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("fold-act-Mark all read"))
        .or_else(|| ran.rt.elements().into_iter().find(|e| e.key.as_deref().is_some_and(|k| k.starts_with("fold-act-"))))
        .expect("open folded sender must expose a fold-act-* button");
    click_at(&mut ran.rt, btn.rect[0] + btn.rect[2] * 0.5, btn.rect[1] + btn.rect[3] * 0.5);
    ran.frames();
    let tab_before = ran.rt.state.mail.list().active_tab;
    press_key(&mut ran.rt, K::Tab, Mods::default());
    ran.frames();
    assert_ne!(
        ran.rt.state.mail.list().active_tab,
        tab_before,
        "Tab after clicking {:?} in Inbox must still step to the next split tab",
        btn.key
    );
}

/// A restored scroll position stands while `poll` keeps running ahead of queued `VisibleRows`.
#[test]
fn virtual_receipts_restored_scroll_stands_during_poll() {
    let mut rt = open_virtual_receipts("vrec-restore", 60);
    assert_eq!(rt.state.mail.cursor(), None, "the test's own premise: no cursor yet");
    rt.state.restore_scroll = Some(1800.0);
    for _ in 0..10 {
        rt.update(|s, tx| {
            let now = tx.clock();
            poll(s, now, tx);
        });
        rt.frame(1.0 / 60.0);
    }
    let after = crate::parts::list::scrolled();
    assert!(after > 1200.0, "restored to 1800, and 10 frames later at {after}, the cursor on {:?}", rt.state.mail.cursor());
}

/// Clicking Export (`held-rec-export-btn`) with the mouse, closing the modal with
/// Escape, and pressing Tab twice must step category tabs on BOTH Tab presses (never leaving focus
/// stuck on `held-rec-export-btn` with a spurious focus ring on the 2nd Tab).
#[test]
fn virtual_receipts_export_click_close_then_tab_twice_steps_categories() {
    let mut rt = open_virtual_receipts("vrec-export-tab2", 120);
    let export_btn = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("held-rec-export-btn"))
        .expect("Export button on sticky month 0");
    click_at(
        &mut rt,
        export_btn.rect[0] + export_btn.rect[2] * 0.5,
        export_btn.rect[1] + export_btn.rect[3] * 0.5,
    );
    step_frames(&mut rt, 3);
    assert_eq!(
        *rt.state.mail.overlay(),
        crate::mail::Overlay::ReceiptsExport,
        "clicking Export must open the export modal"
    );
    press_key(&mut rt, K::Escape, Mods::default());
    step_frames(&mut rt, 3);
    assert_eq!(
        *rt.state.mail.overlay(),
        crate::mail::Overlay::None,
        "Escape must close the export modal"
    );
    let focused_after_close = rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key);
    assert_ne!(
        focused_after_close.as_deref(),
        Some("held-rec-export-btn"),
        "pointer-click Export + Escape must return focus to the list, not leave it on Export"
    );

    let tab0 = rt.state.mail.effective_receipts_filter();
    press_key(&mut rt, K::Tab, Mods::default());
    step_frames(&mut rt, 2);
    let tab1 = rt.state.mail.effective_receipts_filter();
    assert_ne!(tab1, tab0, "1st Tab after Export click + Escape must step category tab");
    let focused_after_tab1 = rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key);
    assert_ne!(
        focused_after_tab1.as_deref(),
        Some("held-rec-export-btn"),
        "1st Tab must not leave focus ring on Export"
    );

    press_key(&mut rt, K::Tab, Mods::default());
    step_frames(&mut rt, 2);
    let tab2 = rt.state.mail.effective_receipts_filter();
    assert_ne!(tab2, tab1, "2nd Tab after Export click + Escape must also step category tab (not get caught on Export)");
    assert_ne!(tab2, tab0, "two Tabs must reach a third category tab");
}

/// Helper: serves one `Req::View` page from a full synthetic slice using the exact `offset:`
/// cursor contract the engine uses, optionally capped at `cap` rows per page so multi-page tests
/// can exercise page-2+ failure/backoff/bounded-builds even after `@bucket:records` raised its
/// single-read limit to 2,000.
fn serve_receipts_page_capped(
    all: &[Summary],
    clock: LocalClock,
    revision: u64,
    epoch: u64,
    query: &inbox_api::ViewQuery,
    cap: usize,
) -> inbox_api::ListPage {
    let start = query
        .after
        .as_deref()
        .and_then(|a| {
            a.strip_prefix("offset:")
                .or_else(|| a.strip_prefix("page:").and_then(|rest| rest.rsplit(':').next()))
        })
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(0)
        .min(all.len());
    let end = (start + query.limit.min(cap)).min(all.len());
    let rows = all[start..end].iter().cloned().map(inbox_api::Row::Thread).collect();
    let next = (end < all.len()).then(|| format!("offset:{end}"));
    let unread = all.iter().filter(|s| s.facts.unread).count();
    inbox_api::ListPage {
        revision,
        epoch,
        title: "Receipts & Records".to_owned(),
        rows_total: all.len(),
        first_ordinal: start,
        first_conversation: start,
        rows,
        next,
        count: inbox_api::Count { total: all.len(), unread },
        tabs: Vec::new(),
        sections: Vec::new(),
        active_tab: None,
        clock,
    }
}

fn serve_receipts_page(
    all: &[Summary],
    clock: LocalClock,
    revision: u64,
    epoch: u64,
    query: &inbox_api::ViewQuery,
) -> inbox_api::ListPage {
    serve_receipts_page_capped(all, clock, revision, epoch, query, usize::MAX)
}

/// Receipts last-3 Finding 1: multi-page Receipts & Records (>164 rows) must load every page
/// through the real `Req::View` -> `answer` path, retry a failed page, gate CSV export while
/// pages are still missing, compute complete totals & CSV once all pages arrive, keep rows whole
/// on refresh, let go when leaving Receipts, and rebuild the view at most once per landing page
/// while mounting only the virtualized window at 1,000 rows.
#[test]
fn r3_multipage_receipts_loads_all_pages_retries_failure_gates_export_and_bounds_rebuilds() {
    use inbox_api::{Answer, Fault};
    use crate::mail::Req;

    let path = std::env::temp_dir().join(format!("inbox-vrec-{}-r3-multipage", std::process::id()));
    let mut app = App::new(
        Saved::default(),
        Store::memory(),
        Profile { path, fixture: true, disposable: true },
        true,
        Instant::now(),
    );
    app.step(Event::SetPreset(inbox_core::PresetId::Column));
    app.step(Event::DismissNotice);
    app.engine = None;

    let (all_550, clock) = synthetic_receipts(550);
    let _ = app.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        0.0,
    );
    let mut rt = Runtime::new(app, crate::shell::view, (1180.0, 760.0), Env::new(true, 1.0));
    rt.on_key = Some(on_key);
    rt.update(|s, tx| crate::shell::turn::tend(&s.mail, tx));

    // Deliver Page 1 (64 of 550 rows).
    let reqs = rt.state.mail.pump();
    let first_view = reqs
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("initial Req::View for Receipts");
    let Req::View { ref query, .. } = first_view else { unreachable!() };
    let page1 = serve_receipts_page_capped(&all_550, clock, 1, rt.state.mail.epoch(), query, 64);
    assert_eq!(page1.rows.len(), 64);
    let _ = rt.state.mail.answer(first_view, Ok(Answer::View(page1)), 0.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.mail.list().held().len(), 64);
    assert!(rt.state.mail.receipts_loading(), "partial Receipts list must report receipts_loading()");

    // While pages 2..4 are still missing, Export modal must disable Export and refuse partial CSV.
    rt.update(|s, tx| s.send(Event::OpenReceiptsExport, tx));
    rt.frame(1.0 / 60.0);
    assert_eq!(*rt.state.mail.overlay(), crate::mail::Overlay::ReceiptsExport);
    let export_confirm = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("receipts-export-confirm"))
        .expect("Export confirm button in modal");
    click_at(
        &mut rt,
        export_confirm.rect[0] + export_confirm.rect[2] * 0.5,
        export_confirm.rect[1] + export_confirm.rect[3] * 0.5,
    );
    assert_eq!(
        *rt.state.mail.overlay(),
        crate::mail::Overlay::ReceiptsExport,
        "partial Receipts list must NOT allow Export confirm to fire or close modal"
    );
    press_key(&mut rt, K::Escape, Mods::default());

    // Pump remaining pages, injecting one failed page (`Err(Fault::Full)`) on the 3rd request.
    let mut pages_served = 1usize;
    let mut injected_failure = false;
    for _ in 0..20 {
        let reqs = rt.state.mail.pump();
        let views: Vec<Req> = reqs.into_iter().filter(|r| matches!(r, Req::View { .. })).collect();
        if views.is_empty() {
            break;
        }
        for req in views {
            if pages_served == 2 && !injected_failure {
                injected_failure = true;
                let _ = rt.state.mail.answer(req, Err(Fault::Full), 0.0);
                continue;
            }
            let Req::View { ref query, .. } = req else { unreachable!() };
            let page = serve_receipts_page_capped(&all_550, clock, 1, rt.state.mail.epoch(), query, 160);
            let _ = rt.state.mail.answer(req, Ok(Answer::View(page)), 0.0);
            pages_served += 1;
        }
    }
    assert!(injected_failure, "must have reached at least page 3 to inject failure");
    assert_eq!(
        rt.state.mail.list().held().len(),
        550,
        "all 550 rows across 4+ pages must load (not stall at 164)"
    );
    assert!(!rt.state.mail.receipts_loading(), "complete Receipts list must clear receipts_loading()");
    assert!(pages_served >= 4, "must span at least 4 pages, got {pages_served}");

    // Complete totals and CSV match a ground-truth build over all 550 summaries.
    let snap = rt.state.mail.receipts_snapshot();
    let expected_view = crate::mail::receipts_view::ReceiptsView::build(&all_550, &rt.state.mail.receipts, &clock);
    assert_eq!(snap.view.records.len(), 550);
    assert_eq!(snap.view.totals_display(), expected_view.totals_display());
    let csv = snap.view.export_csv(&rt.state.mail.receipts);
    assert_eq!(csv.row_count, 550);

    // Once all pages are loaded, Export confirm button works again.
    rt.update(|s, tx| s.send(Event::OpenReceiptsExport, tx));
    rt.frame(1.0 / 60.0);
    let export_confirm = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("receipts-export-confirm"))
        .expect("Export confirm button enabled when complete");
    click_at(
        &mut rt,
        export_confirm.rect[0] + export_confirm.rect[2] * 0.5,
        export_confirm.rect[1] + export_confirm.rect[3] * 0.5,
    );
    assert_eq!(
        *rt.state.mail.overlay(),
        crate::mail::Overlay::None,
        "Export confirm must come on by itself once all pages are loaded"
    );

    // Refresh / new mail arrival keeps every row whole (551 rows buffered across all pages).
    let (all_551, clock551) = synthetic_receipts(551);
    rt.state.mail.refresh_all();
    for _ in 0..20 {
        let reqs = rt.state.mail.pump();
        let views: Vec<Req> = reqs.into_iter().filter(|r| matches!(r, Req::View { .. })).collect();
        if views.is_empty() {
            break;
        }
        for req in views {
            let Req::View { ref query, .. } = req else { unreachable!() };
            let page = serve_receipts_page(&all_551, clock551, 2, rt.state.mail.epoch(), query);
            let _ = rt.state.mail.answer(req, Ok(Answer::View(page)), 0.0);
        }
    }
    assert_eq!(
        rt.state.mail.list().held().len(),
        551,
        "refresh / new mail in Receipts must keep all 551 rows whole"
    );
    assert!(!rt.state.mail.receipts_loading());

    // Leaving Receipts to Inbox drops hold-all behavior (`receipts_loading == false` and normal
    // windowing resumes when Inbox loads a multi-page list).
    let _ = rt.state.mail.step(
        Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@live".to_owned()))),
        0.0,
    );
    let mut inbox_views = 0usize;
    for _ in 0..10 {
        let reqs = rt.state.mail.pump();
        let views: Vec<Req> = reqs.into_iter().filter(|r| matches!(r, Req::View { .. })).collect();
        if views.is_empty() {
            break;
        }
        for req in views {
            let Req::View { ref query, .. } = req else { unreachable!() };
            let page = serve_receipts_page(&all_551, clock551, 3, rt.state.mail.epoch(), query);
            let _ = rt.state.mail.answer(req, Ok(Answer::View(page)), 0.0);
            inbox_views += 1;
        }
    }
    assert!(
        rt.state.mail.list().held().len() < 551 && inbox_views <= 2,
        "leaving Receipts must stop holding every page (held={}, views={inbox_views})",
        rt.state.mail.list().held().len()
    );
    assert!(!rt.state.mail.receipts_loading());

    // 1,000 receipts across pages: at most 1 view build per landed page and virtualized DOM window.
    let (all_1000, clock1k) = synthetic_receipts(1000);
    let _ = rt.state.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        0.0,
    );
    let mut pages_1k = 0usize;
    let mut builds_1k = 0usize;
    let mut last_snap_ptr: Option<*const crate::mail::receipts_view::ReceiptsSnapshot> = None;
    for _ in 0..30 {
        let reqs = rt.state.mail.pump();
        let views: Vec<Req> = reqs.into_iter().filter(|r| matches!(r, Req::View { .. })).collect();
        if views.is_empty() {
            break;
        }
        for req in views {
            let Req::View { ref query, .. } = req else { unreachable!() };
            let page = serve_receipts_page_capped(&all_1000, clock1k, 2, rt.state.mail.epoch(), query, 200);
            let _ = rt.state.mail.answer(req, Ok(Answer::View(page)), 0.0);
            pages_1k += 1;
            let s1 = rt.state.mail.receipts_snapshot();
            let s2 = rt.state.mail.receipts_snapshot();
            assert!(std::rc::Rc::ptr_eq(&s1, &s2), "second call without change must hit cache");
            let p = std::rc::Rc::as_ptr(&s1);
            if last_snap_ptr != Some(p) {
                builds_1k += 1;
                last_snap_ptr = Some(p);
            }
        }
    }
    assert_eq!(rt.state.mail.list().held().len(), 1000, "all 1,000 receipts must load");
    assert!(
        builds_1k <= pages_1k,
        "view must rebuild at most once per page (builds={builds_1k}, pages={pages_1k})"
    );
    rt.frame(1.0 / 60.0);
    let mounted_recs = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("rec-")))
        .count();
    assert!(
        mounted_recs > 8 && mounted_recs < 120,
        "1,000 receipts must still draw only the virtualized window (got {mounted_recs})"
    );
}

/// Receipts last-3 Finding 2: returning scrolled down (`restore_scroll`) and running several
/// frames of `poll` must land the unshown cursor in sight so the first `J` keeps scroll within a
/// screen of where the person returned — in BOTH Receipts and the Inbox — and `middle_in_sight()`
/// must read `receipts_visible` in Receipts.
#[test]
fn r3_restore_scroll_first_j_stays_in_sight_receipts_and_inbox() {
    // 1. Receipts & Records
    let mut rt = open_virtual_receipts("r3-restore-rec", 120);
    rt.state.restore_scroll = Some(3200.0);
    for _ in 0..10 {
        rt.update(|s, tx| {
            let now = tx.clock();
            poll(s, now, tx);
        });
        rt.frame(1.0 / 60.0);
    }
    let before = crate::parts::list::scrolled();
    assert!(before > 2500.0, "Receipts restore_scroll must settle down the list: {before}");

    // `middle_in_sight()` must pick a receipt inside `receipts_visible`, not stale `visible = 0..20`.
    let mid = rt.state.mail.middle_in_sight().expect("Receipts middle_in_sight must find a visible receipt");
    let snap = rt.state.mail.receipts_snapshot();
    let vis = rt.state.mail.receipts_visible();
    let crate::mail::Item::Thread(mid_key) = mid else {
        panic!("expected Thread item from Receipts middle_in_sight");
    };
    let mid_row = snap.row_index_of(&mid_key).expect("middle_in_sight key in Receipts snapshot");
    assert!(
        vis.contains(&mid_row),
        "middle_in_sight row {mid_row} must be inside receipts_visible {vis:?}"
    );

    // First `J` must stay near the restored scroll offset (within one viewport), not jump to row 0.
    press_key(&mut rt, K::Text("j".into()), Mods::default());
    for _ in 0..10 {
        rt.frame(0.1);
    }
    let after = crate::parts::list::scrolled();
    assert!(
        (after - before).abs() < 760.0,
        "first J after Receipts restore_scroll must stay within a screen (before={before}, after={after})"
    );

    // 2. Inbox (`Ran::many`)
    use super::questions::Ran;
    let mut ran = Ran::many("r3-restore-inbox");
    ran.rt.on_key = Some(on_key);
    // Clear cursor to mimic returning scrolled down before a cursor is placed.
    ran.rt.state.mail.clear_cursor_for_test();
    ran.rt.state.restore_scroll = Some(1200.0);
    for _ in 0..10 {
        ran.rt.update(|s, tx| {
            let now = tx.clock();
            poll(s, now, tx);
        });
        ran.rt.frame(1.0 / 60.0);
    }
    let inbox_before = crate::parts::list::scrolled();
    assert!(inbox_before > 300.0, "Inbox restore_scroll must scroll down: {inbox_before}");
    press_key(&mut ran.rt, K::Text("j".into()), Mods::default());
    for _ in 0..10 {
        ran.rt.frame(0.1);
    }
    let inbox_after = crate::parts::list::scrolled();
    assert!(
        (inbox_after - inbox_before).abs() < 760.0,
        "first J after Inbox restore_scroll must stay within a screen (before={inbox_before}, after={inbox_after})"
    );
}

/// Receipts last-3 Finding 3: changing Period inside the Export modal must route through
/// `receipts_show` so picked receipts from older months that are now hidden are pruned from
/// `picked()` and untouched by subsequent bulk actions.
#[test]
fn r3_export_dialog_period_change_prunes_hidden_picks() {
    let mut rt = open_virtual_receipts("r3-export-period", 60);
    let snap = rt.state.mail.receipts_snapshot();
    assert!(snap.view.months.len() >= 3, "need multiple months");
    let dec_key = snap.view.records[snap.view.months[0].record_indices[0]].key.clone();
    let old_key = snap.view.records[snap.view.months[2].record_indices[0]].key.clone();

    // Pick one current-month receipt (Dec 2026) and one older-month receipt (Oct 2026).
    rt.update(|s, tx| {
        s.send(Event::Point(crate::mail::Item::Thread(dec_key.clone())), tx);
        s.send(Event::TogglePick, tx);
        s.send(Event::Point(crate::mail::Item::Thread(old_key.clone())), tx);
        s.send(Event::TogglePick, tx);
    });
    step_frames(&mut rt, 2);
    assert_eq!(rt.state.mail.picked().len(), 2, "both receipts picked");

    // Open Export modal and switch Period to ThisMonth (Dec 2026), hiding `old_key`.
    rt.update(|s, tx| s.send(Event::OpenReceiptsExport, tx));
    step_frames(&mut rt, 2);
    let dec_period = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("receipts-period-2026-12"))
        .expect("ThisMonth period radio button in Export modal");
    click_at(
        &mut rt,
        dec_period.rect[0] + dec_period.rect[2] * 0.5,
        dec_period.rect[1] + dec_period.rect[3] * 0.5,
    );
    press_key(&mut rt, K::Escape, Mods::default());

    assert_eq!(
        rt.state.mail.picked().len(),
        1,
        "hidden older receipt must be pruned from picked() after Period change in Export dialog"
    );
    assert!(rt.state.mail.picked().contains(&dec_key));
    assert!(!rt.state.mail.picked().contains(&old_key));

    // A bulk action now reaches only the visible picked receipt (`dec_key`), never `old_key`.
    let old_starred_before = rt.state.mail.summary(&old_key).expect("old summary").facts.starred;
    rt.update(|s, tx| s.send(Event::ToggleStar, tx));
    step_frames(&mut rt, 2);
    assert_eq!(
        rt.state.mail.summary(&old_key).expect("old summary").facts.starred,
        old_starred_before,
        "bulk action must NOT touch hidden older receipt"
    );
}

/// Receipts-2 Rest 1: a page failing with a non-Stale/Full fault retries after 1, 2, 4, 8 s;
/// after the fifth failure (or at once for a fault waiting can't cure) "Loading…" ends and both
/// the page and the Export dialog show "Some receipts couldn't be loaded." with "Try again"
/// while Export stays disabled; pressing Try again brings the rest; a page that fails twice
/// recovers by itself; a network coming back online and leaving the page reset the failure state.
#[test]
fn r4_failed_page_retries_with_backoff_ends_loading_and_try_again_recovers() {
    use inbox_api::{Answer, DirectoryPage, Fault, NetworkPath};
    use crate::mail::Req;

    let open_records_app = |tag: &str, total: usize| {
        let path = std::env::temp_dir().join(format!("inbox-vrec-{}-{tag}", std::process::id()));
        let mut app = App::new(
            Saved::default(),
            Store::memory(),
            Profile { path, fixture: true, disposable: true },
            true,
            Instant::now(),
        );
        app.step(Event::SetPreset(inbox_core::PresetId::Column));
        app.step(Event::DismissNotice);
        app.engine = None;
        let (rows, clock) = synthetic_receipts(total);
        let _ = app.mail.step(
            Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
            0.0,
        );
        let mut rt = Runtime::new(app, crate::shell::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.on_key = Some(on_key);
        rt.update(|s, tx| crate::shell::turn::tend(&s.mail, tx));
        // Deliver Page 1 (64 of `total`).
        let first = rt
            .state
            .mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, Req::View { .. }))
            .expect("initial Req::View");
        let Req::View { ref query, .. } = first else { unreachable!() };
        let page1 = serve_receipts_page_capped(&rows, clock, 100, rt.state.mail.epoch(), query, 64);
        let _ = rt.state.mail.answer(first, Ok(Answer::View(page1)), 0.0);
        (rt, rows, clock)
    };

    // 1. Five failures (1, 2, 4, 8 s backoff) -> "Loading…" ends -> "Some receipts couldn't be
    //    loaded." + "Try again" on both page & Export dialog (Export stays off) -> Try again loads all.
    let (mut rt, all_300, clock) = open_records_app("r4-fail-five", 300);
    assert!(rt.state.mail.receipts_loading());
    let mut now = 0.0_f64;
    let expected_delays = [1.0_f64, 2.0, 4.0, 8.0];
    for (attempt, delay) in expected_delays.iter().enumerate() {
        let req = rt
            .state
            .mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, Req::View { .. }))
            .unwrap_or_else(|| panic!("expected Req::View retry attempt {attempt} at t={now}"));
        let _ = rt.state.mail.answer(req, Err(Fault::Offline), now);
        assert!(
            rt.state.mail.receipts_loading(),
            "while retrying (failure #{}) receipts_loading() stays true",
            attempt + 1
        );
        let wake = rt
            .state
            .mail
            .reload_wake()
            .unwrap_or_else(|| panic!("expected reload_wake after failure #{}", attempt + 1));
        assert!(
            (wake - (now + delay)).abs() < 1e-6,
            "failure #{} expected backoff +{delay}s (wake={wake}, now={now})",
            attempt + 1
        );
        // Before backoff elapses, pump must not re-request.
        let _ = rt.state.mail.step(Event::Tick, now + delay * 0.5);
        assert!(
            !rt.state.mail.pump().iter().any(|r| matches!(r, Req::View { .. })),
            "must wait for backoff before retry #{}",
            attempt + 1
        );
        now += delay;
        let _ = rt.state.mail.step(Event::Tick, now);
    }
    // Fifth failure: retries exhausted -> "Loading…" ends and failed state is shown.
    let fifth = rt
        .state
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("5th Req::View after 8s backoff");
    let _ = rt.state.mail.answer(fifth, Err(Fault::Offline), now);
    assert!(
        !rt.state.mail.receipts_loading(),
        "Loading… must end after the fifth failure"
    );
    assert!(
        rt.state.mail.reload_wake().is_none(),
        "no further automatic retry scheduled after exhaustion"
    );

    // Page shows "Some receipts couldn't be loaded." and "Try again".
    rt.frame(1.0 / 60.0);
    let page_els = rt.elements();
    assert!(
        page_els
            .iter()
            .any(|e| e.label.as_deref().is_some_and(|l| l.contains("Some receipts couldn't be loaded."))),
        "Receipts page must show 'Some receipts couldn't be loaded.'"
    );
    assert!(
        page_els.iter().any(|e| e.key.as_deref() == Some("receipts-load-retry")),
        "Receipts page must show a 'Try again' button"
    );

    // Export modal also shows "Some receipts couldn't be loaded." + "Try again", and Export stays off.
    rt.update(|s, tx| s.send(Event::OpenReceiptsExport, tx));
    rt.frame(1.0 / 60.0);
    let modal_els = rt.elements();
    assert!(
        modal_els
            .iter()
            .any(|e| e.key.as_deref() == Some("receipts-export-retry")),
        "Export modal must show a 'Try again' button when loading failed"
    );
    let export_confirm = modal_els
        .iter()
        .find(|e| e.key.as_deref() == Some("receipts-export-confirm"))
        .expect("Export confirm button");
    click_at(
        &mut rt,
        export_confirm.rect[0] + export_confirm.rect[2] * 0.5,
        export_confirm.rect[1] + export_confirm.rect[3] * 0.5,
    );
    assert_eq!(
        *rt.state.mail.overlay(),
        crate::mail::Overlay::ReceiptsExport,
        "Export must stay off when loading failed (no partial CSV)"
    );

    // Click Try again in Export modal -> requests remaining pages and completes all 300.
    let retry_btn = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("receipts-export-retry"))
        .expect("Try again button in modal");
    click_at(
        &mut rt,
        retry_btn.rect[0] + retry_btn.rect[2] * 0.5,
        retry_btn.rect[1] + retry_btn.rect[3] * 0.5,
    );
    assert!(rt.state.mail.receipts_loading(), "Try again resumes loading");
    for _ in 0..10 {
        let views: Vec<Req> = rt
            .state
            .mail
            .pump()
            .into_iter()
            .filter(|r| matches!(r, Req::View { .. }))
            .collect();
        if views.is_empty() {
            break;
        }
        for req in views {
            let Req::View { ref query, .. } = req else { unreachable!() };
            let page = serve_receipts_page(&all_300, clock, 100, rt.state.mail.epoch(), query);
            let _ = rt.state.mail.answer(req, Ok(Answer::View(page)), now);
        }
    }
    assert_eq!(rt.state.mail.list().held().len(), 300, "Try again must load all 300 rows");
    assert!(!rt.state.mail.receipts_loading());

    // 2. A page that fails twice recovers by itself after 1s + 2s backoff.
    let (mut rt2, all_300_b, clock_b) = open_records_app("r4-fail-twice", 300);
    let mut t2 = 0.0_f64;
    for delay in [1.0_f64, 2.0] {
        let req = rt2
            .state
            .mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, Req::View { .. }))
            .expect("Req::View before transient failure");
        let _ = rt2.state.mail.answer(req, Err(Fault::Offline), t2);
        t2 += delay;
        let _ = rt2.state.mail.step(Event::Tick, t2);
    }
    for _ in 0..10 {
        let views: Vec<Req> = rt2
            .state
            .mail
            .pump()
            .into_iter()
            .filter(|r| matches!(r, Req::View { .. }))
            .collect();
        if views.is_empty() {
            break;
        }
        for req in views {
            let Req::View { ref query, .. } = req else { unreachable!() };
            let page = serve_receipts_page(&all_300_b, clock_b, 100, rt2.state.mail.epoch(), query);
            let _ = rt2.state.mail.answer(req, Ok(Answer::View(page)), t2);
        }
    }
    assert_eq!(rt2.state.mail.list().held().len(), 300, "2 transient failures must recover by themselves");
    assert!(!rt2.state.mail.receipts_loading());

    // 3. A fault waiting can't cure (`Fault::Storage`) ends "Loading…" at once; network coming
    //    back resets it and resumes loading; leaving the page also resets it.
    let (mut rt3, _all_300_c, _clock_c) = open_records_app("r4-permanent", 300);
    // Mark offline first via Directory (with the unified `@bucket:records` entry that the real
    // engine includes) so we can verify coming back online resets failure.
    let records_box = inbox_api::BoxInfo {
        account: String::new(),
        id: inbox_api::BUCKET_RECORDS.to_owned(),
        name: "Receipts & Records".to_owned(),
        role: "bucket".to_owned(),
        count: inbox_api::Count { total: 300, unread: 0 },
        parent: None,
        leaf: "Receipts & Records".to_owned(),
        depth: 0,
        hidden: false,
        refused: false,
        assigned: false,
        suggested_role: None,
        color: None,
        backfill: inbox_api::BoxBackfill::Complete,
        provider: None,
        provider_unit: None,
    };
    let offline_dir = DirectoryPage {
        repairing: false,
        network: NetworkPath::Offline,
        download_anyway: false,
        leaves_replies: false,
        disk_full: false,
        damaged: false,
        repaired: None,
        failed_sign_in: None,
        revision: 1,
        accounts: Vec::new(),
        boxes: Vec::new(),
        unified: vec![records_box],
        inbox: inbox_api::Count::default(),
        provider_inbox: None,
        needs_you: Vec::new(),
        provider_starred: None,
        starred: inbox_api::Count::default(),
    };
    let _ = rt3.state.mail.answer(Req::Directory, Ok(Answer::Directory(offline_dir.clone())), 0.0);
    let req = rt3
        .state
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("page 2 request");
    let _ = rt3.state.mail.answer(req, Err(Fault::Storage), 0.0);
    assert!(
        !rt3.state.mail.receipts_loading() && rt3.state.mail.receipts_load_failed(),
        "permanent Fault::Storage must end Loading… immediately without backoff"
    );
    assert!(rt3.state.mail.reload_wake().is_none());
    // Network comes back -> resets failed state and asks again.
    let mut online_dir = offline_dir;
    online_dir.network = NetworkPath::Unmetered;
    online_dir.revision = 2;
    let _ = rt3.state.mail.answer(Req::Directory, Ok(Answer::Directory(online_dir)), 1.0);
    assert!(
        rt3.state.mail.receipts_loading() && !rt3.state.mail.receipts_load_failed(),
        "network returning must reset failed state and resume loading"
    );
    let req_after_online = rt3
        .state
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("network returning must re-request the missing page");
    // Fail again permanently, then leave Receipts -> failed state resets cleanly.
    let _ = rt3.state.mail.answer(req_after_online, Err(Fault::Storage), 1.0);
    assert!(rt3.state.mail.receipts_load_failed());
    let _ = rt3.state.mail.step(Event::SetScope(inbox_core::MailScope::Inboxes), 2.0);
    assert!(!rt3.state.mail.receipts_load_failed(), "leaving Receipts must reset failed state");
}

/// Receipts-2 Rest 2: J and K without a chosen row in the first 0.25s AND at an unloaded scroll
/// position past row 64 must never jump to row 0 or the end — in both Inbox and Receipts.
#[test]
fn r4_jk_without_cursor_and_unloaded_scroll_never_jumps_inbox_and_receipts() {
    use inbox_api::Answer;
    use crate::mail::Req;
    use super::questions::Ran;

    // 1. Inbox: J and K during the first 0.25s `restore_scroll_wait` AND immediately after
    //    `visible_rows` (while cursor is still None) must stay in sight, never row 0 or end.
    let mut ran = Ran::many("r4-inbox-jk");
    ran.rt.on_key = Some(on_key);
    ran.rt.state.mail.clear_cursor_for_test();
    ran.rt.state.restore_scroll = Some(1200.0);
    // Frame 1: `poll` applies `restore_scroll` and enters `restore_scroll_wait` (first 0.25s).
    ran.rt.update(|s, tx| {
        let now = tx.clock();
        poll(s, now, tx);
    });
    assert!(ran.rt.state.restore_scroll_wait.is_some());
    // Press J and K directly during `restore_scroll_wait` before `visible_rows` lands (without
    // stepping frames in between, which would deliver `visible_rows`): must NOT pick row 0 or last.
    ran.rt.key(KeyEvent { key: K::Text("j".into()), mods: Mods::default() });
    assert!(
        ran.rt.state.mail.cursor().is_none(),
        "J during restore_scroll_wait before visible range arrives must not jump to row 0"
    );
    ran.rt.key(KeyEvent { key: K::Text("k".into()), mods: Mods::default() });
    assert!(
        ran.rt.state.mail.cursor().is_none(),
        "K during restore_scroll_wait before visible range arrives must not jump to end"
    );
    // Let Rune render so `visible_rows` reports the restored range (still within 0.25s).
    for _ in 0..3 {
        ran.rt.frame(1.0 / 60.0);
    }
    let inbox_vis = ran.rt.state.mail.visible();
    assert!(inbox_vis.start > 0, "Inbox must be scrolled down: {inbox_vis:?}");
    // Simulate J with `cursor() == None` right after `visible_rows` (before `poll` runs `rest_cursor`).
    ran.rt.state.mail.clear_cursor_for_test();
    press_key(&mut ran.rt, K::Text("j".into()), Mods::default());
    let j_pos = ran
        .rt
        .state
        .mail
        .cursor()
        .and_then(|c| ran.rt.state.mail.list().position(&c))
        .expect("J must pick a visible row");
    assert!(
        inbox_vis.contains(&j_pos),
        "J without cursor in scrolled Inbox must start at first row in sight {inbox_vis:?}, got {j_pos}"
    );
    // Simulate K with `cursor() == None`: must pick last row in sight, NOT end of list.
    ran.rt.state.mail.clear_cursor_for_test();
    press_key(&mut ran.rt, K::Text("k".into()), Mods::default());
    let k_pos = ran
        .rt
        .state
        .mail
        .cursor()
        .and_then(|c| ran.rt.state.mail.list().position(&c))
        .expect("K must pick a visible row");
    assert!(
        inbox_vis.contains(&k_pos) && k_pos >= j_pos,
        "K without cursor in scrolled Inbox must start at last row in sight {inbox_vis:?}, got {k_pos}"
    );

    // 2. Receipts: J and K during first 0.25s AND right after `receipts_visible_rows` (cursor None).
    let mut rt = open_virtual_receipts("r4-rec-jk", 120);
    rt.state.restore_scroll = Some(2800.0);
    rt.update(|s, tx| {
        let now = tx.clock();
        poll(s, now, tx);
    });
    assert!(rt.state.restore_scroll_wait.is_some());
    rt.key(KeyEvent { key: K::Text("j".into()), mods: Mods::default() });
    assert!(
        rt.state.mail.cursor().is_none(),
        "Receipts J during restore_scroll_wait must not jump to row 0"
    );
    rt.key(KeyEvent { key: K::Text("k".into()), mods: Mods::default() });
    assert!(
        rt.state.mail.cursor().is_none(),
        "Receipts K during restore_scroll_wait must not jump to last row"
    );
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    let rec_vis = rt.state.mail.receipts_visible();
    assert!(rec_vis.start > 0, "Receipts must be scrolled down: {rec_vis:?}");
    let snap = rt.state.mail.receipts_snapshot();
    rt.state.mail.clear_cursor_for_test();
    press_key(&mut rt, K::Text("j".into()), Mods::default());
    let crate::mail::Item::Thread(jk) = rt.state.mail.cursor().expect("Receipts J picks visible row") else {
        panic!("expected thread cursor");
    };
    let j_row = snap.row_index_of(&jk).expect("J row index");
    assert!(
        rec_vis.contains(&j_row),
        "Receipts J without cursor must land in {rec_vis:?}, got {j_row}"
    );
    rt.state.mail.clear_cursor_for_test();
    press_key(&mut rt, K::Text("k".into()), Mods::default());
    let crate::mail::Item::Thread(kk) = rt.state.mail.cursor().expect("Receipts K picks visible row") else {
        panic!("expected thread cursor");
    };
    let k_row = snap.row_index_of(&kk).expect("K row index");
    assert!(
        rec_vis.contains(&k_row) && k_row >= j_row,
        "Receipts K without cursor must land at last in sight {rec_vis:?}, got {k_row}"
    );

    // 3. Unloaded scroll position past row 64 in BOTH Inbox and Receipts: neither `rest_cursor`
    //    nor `J`/`K` may choose row 0 or jump while what's in sight isn't loaded yet.
    let (all_200, clock) = synthetic_receipts(200);
    // 3a. Inbox with only page 1 (64 of 200) loaded, scrolled to 120..140.
    let path = std::env::temp_dir().join(format!("inbox-vrec-{}-r4-unloaded", std::process::id()));
    let mut app = App::new(
        Saved::default(),
        Store::memory(),
        Profile { path, fixture: true, disposable: true },
        true,
        Instant::now(),
    );
    app.engine = None;
    let _ = app.mail.step(
        Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@live".to_owned()))),
        0.0,
    );
    let first = app
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("Inbox page 1 Req::View");
    let Req::View { ref query, .. } = first else { unreachable!() };
    let page1 = serve_receipts_page(&all_200, clock, 1, app.mail.epoch(), query);
    let _ = app.mail.answer(first, Ok(Answer::View(page1)), 0.0);
    assert_eq!(app.mail.list().end(), 64);
    assert_eq!(app.mail.list().total(), 200);
    app.mail.clear_cursor_for_test();
    app.mail.set_visible(120..140);
    let fx_rest = app.mail.rest_cursor();
    assert!(
        app.mail.cursor().is_none() && fx_rest.is_empty(),
        "Inbox rest_cursor at unloaded 120..140 must wait, not fall back to row 0"
    );
    let fx_j = app.mail.step(Event::Move(1), 0.1);
    assert!(
        app.mail.cursor().is_none() && !fx_j.iter().any(|e| matches!(e, crate::mail::Effect::Reveal(_))),
        "Inbox J at unloaded 120..140 must not jump to row 0"
    );
    let fx_k = app.mail.step(Event::Move(-1), 0.2);
    assert!(
        app.mail.cursor().is_none() && !fx_k.iter().any(|e| matches!(e, crate::mail::Effect::Reveal(_))),
        "Inbox K at unloaded 120..140 must not jump to row 63 or end"
    );
    // Once the page covering 120..140 lands, J picks row 120 and K picks row 139.
    for _ in 0..5 {
        let views: Vec<Req> = app.mail.pump().into_iter().filter(|r| matches!(r, Req::View { .. })).collect();
        if views.is_empty() {
            break;
        }
        for req in views {
            let Req::View { ref query, .. } = req else { unreachable!() };
            let page = serve_receipts_page(&all_200, clock, 1, app.mail.epoch(), query);
            let _ = app.mail.answer(req, Ok(Answer::View(page)), 0.3);
        }
    }
    let _ = app.mail.step(Event::Move(1), 0.4);
    let pos_j = app.mail.cursor().and_then(|c| app.mail.list().position(&c)).expect("J after load");
    assert_eq!(pos_j, 120, "Inbox J after unloaded page lands must pick row 120");
    app.mail.clear_cursor_for_test();
    let _ = app.mail.step(Event::Move(-1), 0.5);
    let pos_k = app.mail.cursor().and_then(|c| app.mail.list().position(&c)).expect("K after load");
    assert_eq!(pos_k, 139, "Inbox K after unloaded page lands must pick row 139");

    // 3b. Receipts with only page 1 (64 of 200) loaded, scrolled past row 64 (120..140).
    let _ = app.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        1.0,
    );
    let rec_first = app
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("Receipts page 1");
    let Req::View { ref query, .. } = rec_first else { unreachable!() };
    let rec_page1 = serve_receipts_page_capped(&all_200, clock, 1, app.mail.epoch(), query, 64);
    let _ = app.mail.answer(rec_first, Ok(Answer::View(rec_page1)), 1.0);
    app.mail.clear_cursor_for_test();
    app.mail.set_receipts_visible(120..140);
    let fx_rec_rest = app.mail.rest_cursor();
    assert!(
        app.mail.cursor().is_none() && fx_rec_rest.is_empty(),
        "Receipts rest_cursor at unloaded 120..140 must wait, not fall back to row 0"
    );
    let fx_rec_j = app.mail.step(Event::Move(1), 1.1);
    assert!(
        app.mail.cursor().is_none() && !fx_rec_j.iter().any(|e| matches!(e, crate::mail::Effect::Reveal(_))),
        "Receipts J at unloaded 120..140 must not jump to row 0"
    );
    let fx_rec_k = app.mail.step(Event::Move(-1), 1.2);
    assert!(
        app.mail.cursor().is_none() && !fx_rec_k.iter().any(|e| matches!(e, crate::mail::Effect::Reveal(_))),
        "Receipts K at unloaded 120..140 must not jump to row 63"
    );
}

/// Receipts-2 Rest 3: loading 5,000 receipts builds the Receipts view fewer than 10 times;
/// a new mail while Receipts is open uses `Req::Changes` without reloading all 5,000 rows;
/// leaving Receipts drops `receipts_seen`.
#[test]
fn r4_five_thousand_receipts_bounded_builds_cache_drop_and_incremental_new_mail() {
    use inbox_api::{Answer, ChangeFeed, RowChange, RowChangeKind};
    use crate::mail::{Changed, Req};

    let path = std::env::temp_dir().join(format!("inbox-vrec-{}-r4-5000", std::process::id()));
    let mut app = App::new(
        Saved::default(),
        Store::memory(),
        Profile { path, fixture: true, disposable: true },
        true,
        Instant::now(),
    );
    app.engine = None;

    let (all_5000, clock) = synthetic_receipts(5000);
    let _ = app.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        0.0,
    );

    let mut pages = 0usize;
    let mut builds = 0usize;
    let mut last_ptr: Option<*const crate::mail::receipts_view::ReceiptsSnapshot> = None;
    for _ in 0..40 {
        let views: Vec<Req> = app
            .mail
            .pump()
            .into_iter()
            .filter(|r| matches!(r, Req::View { .. }))
            .collect();
        if views.is_empty() {
            break;
        }
        for req in views {
            let Req::View { ref query, .. } = req else { unreachable!() };
            let page = serve_receipts_page_capped(&all_5000, clock, 1, app.mail.epoch(), query, 200);
            let _ = app.mail.answer(req, Ok(Answer::View(page)), 0.0);
            pages += 1;
            let snap = app.mail.receipts_snapshot();
            let ptr = std::rc::Rc::as_ptr(&snap);
            if last_ptr != Some(ptr) {
                builds += 1;
                last_ptr = Some(ptr);
            }
        }
    }
    assert!(pages >= 20, "5,000 receipts must arrive across many pages (got {pages})");
    assert_eq!(app.mail.list().held().len(), 5000, "all 5,000 receipts loaded");
    assert_eq!(app.mail.receipts_snapshot().view.records.len(), 5000);
    assert!(!app.mail.receipts_loading());
    assert!(
        builds < 10,
        "5,000 receipts across {pages} pages must rebuild ReceiptsView fewer than 10 times (got {builds})"
    );
    assert!(app.mail.receipts_cache_populated());

    // One new non-receipt mail arrives while 5,000 receipts are open -> asks `Req::Changes`, NOT `Req::View`.
    let _ = app.mail.step(Event::Tick, 2.0);
    app.mail.changed(Changed {
        revision: 2,
        accounts: vec!["a".into()],
        threads: vec![inbox_api::Key::new("a", "other-inbox-mail")],
        directory: false,
        list: true,
        reader: false,
        whole_account: false,
    });
    let reqs = app.mail.pump();
    let changes_req = reqs
        .iter()
        .find(|r| matches!(r, Req::Changes { scope, since, .. } if scope == "@bucket:records" && *since == 1))
        .cloned()
        .unwrap_or_else(|| panic!("expected Req::Changes for @bucket:records on new mail, got {reqs:?}"));
    assert!(
        !reqs.iter().any(|r| matches!(r, Req::View { .. })),
        "must NOT start a 5,000-row Req::View reload on new mail"
    );
    let _ = app.mail.answer(
        changes_req,
        Ok(Answer::Changes(Some(ChangeFeed {
            revision: 2,
            changes: Vec::new(),
            rows: Vec::new(),
        }))),
        2.0,
    );
    assert!(
        !app.mail.pump().iter().any(|r| matches!(r, Req::View { .. })),
        "empty @bucket:records change feed must trigger zero Req::View reloads"
    );

    // One brand-new receipt arrives -> `Req::Changes` patches it in without reloading 5,000 rows.
    let mut new_receipt = all_5000[0].clone();
    new_receipt.key = inbox_api::Key::new("a", "rec-new-5001");
    new_receipt.facts.date += 60_000;
    let _ = app.mail.step(Event::Tick, 4.0);
    app.mail.changed(Changed {
        revision: 3,
        accounts: vec!["a".into()],
        threads: vec![new_receipt.key.clone()],
        directory: false,
        list: true,
        reader: false,
        whole_account: false,
    });
    let reqs2 = app.mail.pump();
    let changes_req2 = reqs2
        .iter()
        .find(|r| matches!(r, Req::Changes { scope, since, .. } if scope == "@bucket:records" && *since == 2))
        .cloned()
        .unwrap_or_else(|| panic!("expected Req::Changes for new receipt, got {reqs2:?}"));
    let _ = app.mail.answer(
        changes_req2,
        Ok(Answer::Changes(Some(ChangeFeed {
            revision: 3,
            changes: vec![RowChange {
                key: new_receipt.key.clone(),
                kind: RowChangeKind::Appeared,
                date_ms: Some(new_receipt.facts.date),
                old_date_ms: None,
            }],
            rows: vec![new_receipt.clone()],
        }))),
        4.0,
    );
    assert!(
        !app.mail.pump().iter().any(|r| matches!(r, Req::View { .. })),
        "single new receipt in Req::Changes must NOT reload all 5,000 rows"
    );
    let snap_after = app.mail.receipts_snapshot();
    assert_eq!(snap_after.view.records.len(), 5001, "new receipt must appear in Receipts snapshot");
    assert!(snap_after.drawn.has(&new_receipt.key));

    // Leaving Receipts drops `receipts_seen` so 5,000 summaries are released.
    let _ = app.mail.step(Event::SetScope(inbox_core::MailScope::Inboxes), 5.0);
    let inbox_req = app
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("Inbox Req::View after leaving Receipts");
    let Req::View { ref query, .. } = inbox_req else { unreachable!() };
    let inbox_page = serve_receipts_page(&all_5000[..10], clock, 3, app.mail.epoch(), query);
    let _ = app.mail.answer(inbox_req, Ok(Answer::View(inbox_page)), 5.0);
    assert!(
        !app.mail.receipts_cache_populated(),
        "leaving Receipts must drop receipts_seen cache"
    );
}

/// Receipts-3 Point 1: `Req::Changes` in Receipts patches only the plainest case (all rows held
/// and published, no local edits/removals/put_back/actions/undos, no changed row picked/open/under
/// cursor), handles older-than-list arrivals and unread changes cleanly without hitting
/// `beyond_held`/`patchable`, and falls back to a full reload in every other case.
#[test]
fn r5_receipts_changes_only_patches_plain_case_and_reloads_otherwise() {
    use inbox_api::{Answer, ChangeFeed, RowChange, RowChangeKind};
    use crate::mail::{Changed, Req};

    let path = std::env::temp_dir().join(format!("inbox-vrec-{}-r5-changes", std::process::id()));
    let mut app = App::new(
        Saved::default(),
        Store::memory(),
        Profile { path, fixture: true, disposable: true },
        true,
        Instant::now(),
    );
    app.engine = None;

    let (all_10, clock) = synthetic_receipts(10);
    let _ = app.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        0.0,
    );
    let first = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("initial view");
    let Req::View { ref query, .. } = first else { unreachable!() };
    let page1 = serve_receipts_page(&all_10, clock, 10, app.mail.epoch(), query);
    let _ = app.mail.answer(first, Ok(Answer::View(page1)), 0.0);
    assert_eq!(app.mail.list().held().len(), 10);

    // 1. Plain case: an OLDER-than-list receipt arrives (`date < oldest held`). Must be patched
    //    directly by `patch_records_rows` (NOT `beyond_held`, so no `Req::View` and `!receipts_loading`).
    let mut older = all_10[9].clone();
    older.key = inbox_api::Key::new("a", "rec-older-backfill");
    older.facts.date = all_10[9].facts.date - 86_400_000;
    let _ = app.mail.step(Event::Tick, 1.0);
    app.mail.changed(Changed {
        revision: 11,
        accounts: vec!["a".into()],
        threads: vec![older.key.clone()],
        directory: false,
        list: true,
        reader: false,
        whole_account: false,
    });
    let ch1 = app.mail.pump().into_iter().find(|r| matches!(r, Req::Changes { .. })).expect("Req::Changes");
    let _ = app.mail.answer(
        ch1,
        Ok(Answer::Changes(Some(ChangeFeed {
            revision: 11,
            changes: vec![RowChange {
                key: older.key.clone(),
                kind: RowChangeKind::Appeared,
                date_ms: Some(older.facts.date),
                old_date_ms: None,
            }],
            rows: vec![older.clone()],
        }))),
        1.0,
    );
    assert!(!app.mail.pump().iter().any(|r| matches!(r, Req::View { .. })), "plain older arrival must not reload");
    assert!(!app.mail.receipts_loading(), "plain older arrival must not turn Loading… back on");
    assert_eq!(app.mail.receipts_snapshot().view.records.len(), 11);
    assert!(app.mail.receipts_snapshot().drawn.has(&older.key));

    // 2. Plain case: in-place `Changed` updates `list.count.unread` directly without reload.
    let mut changed_row = all_10[5].clone();
    let unread_before = app.mail.list().count.unread;
    changed_row.facts.unread = !changed_row.facts.unread;
    let expected_unread = if changed_row.facts.unread { unread_before + 1 } else { unread_before - 1 };
    let _ = app.mail.step(Event::Tick, 2.0);
    app.mail.changed(Changed {
        revision: 12,
        accounts: vec!["a".into()],
        threads: vec![changed_row.key.clone()],
        directory: false,
        list: true,
        reader: false,
        whole_account: false,
    });
    let ch2 = app.mail.pump().into_iter().find(|r| matches!(r, Req::Changes { .. })).expect("Req::Changes");
    let _ = app.mail.answer(
        ch2,
        Ok(Answer::Changes(Some(ChangeFeed {
            revision: 12,
            changes: vec![RowChange {
                key: changed_row.key.clone(),
                kind: RowChangeKind::Changed,
                date_ms: Some(changed_row.facts.date),
                old_date_ms: Some(changed_row.facts.date),
            }],
            rows: vec![changed_row.clone()],
        }))),
        2.0,
    );
    assert!(!app.mail.pump().iter().any(|r| matches!(r, Req::View { .. })), "plain in-place change must not reload");
    assert_eq!(app.mail.list().count.unread, expected_unread, "unread count must update on in-place change");

    // 3. Non-plain case: `Left` on a picked receipt MUST fall back to a full reload (`Req::View`),
    //    never leaving a deleted row in `picked()`.
    let picked_key = all_10[2].key.clone();
    let _ = app.mail.step(Event::Point(crate::mail::Item::Thread(picked_key.clone())), 3.0);
    let _ = app.mail.step(Event::TogglePick, 3.0);
    assert!(app.mail.is_picked(&picked_key));
    let _ = app.mail.step(Event::Tick, 4.0);
    app.mail.changed(Changed {
        revision: 13,
        accounts: vec!["a".into()],
        threads: vec![picked_key.clone()],
        directory: false,
        list: true,
        reader: false,
        whole_account: false,
    });
    let ch3 = app.mail.pump().into_iter().find(|r| matches!(r, Req::Changes { .. })).expect("Req::Changes");
    let _ = app.mail.answer(
        ch3,
        Ok(Answer::Changes(Some(ChangeFeed {
            revision: 13,
            changes: vec![RowChange {
                key: picked_key.clone(),
                kind: RowChangeKind::Left,
                date_ms: None,
                old_date_ms: Some(all_10[2].facts.date),
            }],
            rows: Vec::new(),
        }))),
        4.0,
    );
    let rv = app
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("Left on a picked receipt must fall back to Req::View reload");
    // Land the reload cleanly, then test unanswered local edit -> must also fall back to reload.
    let _ = app.mail.step(Event::ClearPicks, 4.5);
    let Req::View { ref query, .. } = rv else { unreachable!() };
    let page_r = serve_receipts_page(&all_10, clock, 14, app.mail.epoch(), query);
    let _ = app.mail.answer(rv, Ok(Answer::View(page_r)), 4.6);

    // 4. Non-plain case: unanswered local edit (`ToggleStar`) -> `Changes` must fall back to `Req::View`.
    let _ = app.mail.step(Event::Point(crate::mail::Item::Thread(all_10[0].key.clone())), 5.0);
    let _ = app.mail.step(Event::ToggleStar, 5.0);
    let _ = app.mail.step(Event::Tick, 6.0);
    app.mail.changed(Changed {
        revision: 15,
        accounts: vec!["a".into()],
        threads: vec![inbox_api::Key::new("a", "other-inbox")],
        directory: false,
        list: true,
        reader: false,
        whole_account: false,
    });
    let ch4 = app.mail.pump().into_iter().find(|r| matches!(r, Req::Changes { .. })).expect("Req::Changes");
    let _ = app.mail.answer(
        ch4,
        Ok(Answer::Changes(Some(ChangeFeed {
            revision: 15,
            changes: Vec::new(),
            rows: Vec::new(),
        }))),
        6.0,
    );
    assert!(
        app.mail.pump().iter().any(|r| matches!(r, Req::View { .. })),
        "unanswered local edit / in-flight action must fall back to Req::View reload in Receipts"
    );
}

/// Receipts-3 Point 2: switching from Inbox to Receipts or another place (`@sent`) when the first
/// page fails must NEVER show, count, or export Inbox's rows under the new name; it retries at
/// 1, 2, 4, 8 s and then shows a retryable failure state with Try again.
#[test]
fn r5_first_page_failure_never_shows_foreign_rows_in_receipts_or_other_places() {
    use inbox_api::{Answer, Fault};
    use crate::mail::Req;

    let setup_inbox = |tag: &str| {
        let path = std::env::temp_dir().join(format!("inbox-vrec-{}-{tag}", std::process::id()));
        let mut app = App::new(
            Saved::default(),
            Store::memory(),
            Profile { path, fixture: true, disposable: true },
            true,
            Instant::now(),
        );
        app.step(Event::SetPreset(inbox_core::PresetId::Column));
        app.step(Event::DismissNotice);
        app.engine = None;
        let (inbox_rows, clock) = synthetic_receipts(25);
        let _ = app.mail.step(Event::SetScope(inbox_core::MailScope::Inboxes), 0.0);
        let req = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("Inbox view");
        let Req::View { ref query, .. } = req else { unreachable!() };
        let page = serve_receipts_page(&inbox_rows, clock, 100, app.mail.epoch(), query);
        let _ = app.mail.answer(req, Ok(Answer::View(page)), 0.0);
        assert_eq!(app.mail.list().held().len(), 25, "Inbox seeded with 25 rows");
        let mut rt = Runtime::new(app, crate::shell::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.on_key = Some(on_key);
        rt.update(|s, tx| crate::shell::turn::tend(&s.mail, tx));
        (rt, inbox_rows, clock)
    };

    // 1. Inbox -> Receipts: first page fails 5 times (1, 2, 4, 8 s backoff).
    let (mut rt, rec_rows, clock) = setup_inbox("r5-inbox-to-receipts");
    let _ = rt.state.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        0.0,
    );
    let mut now = 0.0_f64;
    for (i, delay) in [1.0_f64, 2.0, 4.0, 8.0].iter().enumerate() {
        let req = rt
            .state
            .mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, Req::View { .. }))
            .unwrap_or_else(|| panic!("expected Receipts first-page Req::View attempt {i}"));
        let _ = rt.state.mail.answer(req, Err(Fault::Offline), now);
        assert!(
            rt.state.mail.list().held().is_empty(),
            "foreign Inbox rows must NEVER appear under Receipts after failed first page (attempt {i})"
        );
        assert!(rt.state.mail.receipts_snapshot().view.records.is_empty());
        assert!(rt.state.mail.receipts_loading());
        let wake = rt.state.mail.reload_wake().expect("backoff wake");
        assert!((wake - (now + delay)).abs() < 1e-6, "attempt {i}: expected +{delay}s, got {}", wake - now);
        now += delay;
        let _ = rt.state.mail.step(Event::Tick, now);
    }
    let fifth = rt.state.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("5th attempt");
    let _ = rt.state.mail.answer(fifth, Err(Fault::Offline), now);
    assert!(rt.state.mail.list().held().is_empty());
    assert!(!rt.state.mail.receipts_loading());
    assert!(rt.state.mail.receipts_load_failed());
    rt.frame(1.0 / 60.0);
    let els = rt.elements();
    assert!(els.iter().any(|e| e.key.as_deref() == Some("receipts-load-retry")));
    // Export modal also shows 0 rows, failed banner, and disabled Export.
    rt.update(|s, tx| s.send(Event::OpenReceiptsExport, tx));
    rt.frame(1.0 / 60.0);
    let modal_els = rt.elements();
    assert!(modal_els.iter().any(|e| e.key.as_deref() == Some("receipts-export-retry")));
    let confirm = modal_els.iter().find(|e| e.key.as_deref() == Some("receipts-export-confirm")).expect("confirm");
    click_at(&mut rt, confirm.rect[0] + confirm.rect[2] * 0.5, confirm.rect[1] + confirm.rect[3] * 0.5);
    assert_eq!(*rt.state.mail.overlay(), crate::mail::Overlay::ReceiptsExport);
    // Try again brings Receipts' own rows.
    let retry = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("receipts-export-retry")).expect("retry");
    click_at(&mut rt, retry.rect[0] + retry.rect[2] * 0.5, retry.rect[1] + retry.rect[3] * 0.5);
    let req = rt.state.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("retry Req::View");
    let Req::View { ref query, .. } = req else { unreachable!() };
    let page = serve_receipts_page(&rec_rows[..10], clock, 101, rt.state.mail.epoch(), query);
    let _ = rt.state.mail.answer(req, Ok(Answer::View(page)), now + 1.0);
    assert_eq!(rt.state.mail.list().held().len(), 10);
    assert!(!rt.state.mail.receipts_load_failed());

    // 2. Inbox -> Sent (`@sent`): first page fails 5 times -> ZERO Inbox rows shown under Sent,
    //    retries at 1, 2, 4, 8 s, then shows Try again which loads Sent.
    let (mut rt2, sent_rows, clock2) = setup_inbox("r5-inbox-to-sent");
    let _ = rt2.state.mail.step(
        Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@sent".to_owned()))),
        0.0,
    );
    let mut t2 = 0.0_f64;
    for (i, delay) in [1.0_f64, 2.0, 4.0, 8.0].iter().enumerate() {
        let req = rt2
            .state
            .mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, Req::View { .. }))
            .unwrap_or_else(|| panic!("expected Sent first-page Req::View attempt {i}"));
        let _ = rt2.state.mail.answer(req, Err(Fault::Offline), t2);
        assert!(
            rt2.state.mail.list().held().is_empty(),
            "foreign Inbox rows must NEVER appear under Sent after failed first page (attempt {i})"
        );
        assert!(rt2.state.mail.list_retrying());
        let wake = rt2.state.mail.reload_wake().expect("Sent backoff wake");
        assert!((wake - (t2 + delay)).abs() < 1e-6);
        t2 += delay;
        let _ = rt2.state.mail.step(Event::Tick, t2);
    }
    let fifth2 = rt2.state.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("5th Sent attempt");
    let _ = rt2.state.mail.answer(fifth2, Err(Fault::Offline), t2);
    assert!(rt2.state.mail.list().held().is_empty());
    assert!(rt2.state.mail.list_load_failed());
    rt2.frame(1.0 / 60.0);
    let retry2 = rt2
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("list-load-retry"))
        .expect("Sent page must show Try again button after failure");
    click_at(&mut rt2, retry2.rect[0] + retry2.rect[2] * 0.5, retry2.rect[1] + retry2.rect[3] * 0.5);
    let req2 = rt2.state.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("Sent retry Req::View");
    let Req::View { ref query, .. } = req2 else { unreachable!() };
    let sent_page = serve_receipts_page(&sent_rows[..5], clock2, 102, rt2.state.mail.epoch(), query);
    let _ = rt2.state.mail.answer(req2, Ok(Answer::View(sent_page)), t2 + 1.0);
    assert_eq!(rt2.state.mail.list().held().len(), 5);
    assert!(!rt2.state.mail.list_load_failed());

    // 3. A first page taking 20 s is NEVER timed out, keeps the previous place's band until it
    //    lands (never showing foreign rows under the new name), and lands cleanly at 20 s.
    let (mut rt3, rec_rows3, clock3) = setup_inbox("r5-slow-first-page");
    let _ = rt3.state.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        0.0,
    );
    let slow_req = rt3.state.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("slow first Req::View");
    let _ = rt3.state.mail.step(Event::Tick, 20.0);
    assert!(
        !rt3.state.mail.pump().iter().any(|r| matches!(r, Req::View { .. })),
        "slow first page at 20 s must NOT time out or restart"
    );
    assert!(rt3.state.mail.arriving(), "slow first page must stay arriving");
    assert!(
        !crate::mail::receipts_view::is_records_scope(rt3.state.mail.band_scope()),
        "while slow first page is arriving, band_scope must not claim Inbox rows as Receipts"
    );
    let Req::View { ref query, .. } = slow_req else { unreachable!() };
    let slow_page = serve_receipts_page(&rec_rows3[..7], clock3, 103, rt3.state.mail.epoch(), query);
    let _ = rt3.state.mail.answer(slow_req, Ok(Answer::View(slow_page)), 20.0);
    assert!(crate::mail::receipts_view::is_records_scope(rt3.state.mail.band_scope()));
    assert_eq!(rt3.state.mail.list().held().len(), 7);

    // 4. An email being read (`Selection::Reading`) stays open when the list behind it fails.
    let (mut rt4, inbox_rows4, _clock4) = setup_inbox("r5-open-email-stays");
    let _ = rt4.state.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        0.0,
    );
    let fail_req = rt4.state.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("Receipts first Req::View");
    // Open an email while the new place's first page is arriving (so `place_arrived` keeps it open).
    let open_key = inbox_rows4[0].key.clone();
    let _ = rt4.state.mail.step(Event::Activate(crate::mail::Item::Thread(open_key.clone())), 0.1);
    assert_eq!(rt4.state.mail.open_key(), Some(&open_key));
    let _ = rt4.state.mail.answer(fail_req, Err(Fault::Offline), 0.2);
    assert!(rt4.state.mail.list().held().is_empty(), "foreign rows cleared on failure");
    assert_eq!(
        rt4.state.mail.open_key(),
        Some(&open_key),
        "an email being read must stay open when the list behind it fails to load"
    );
}

/// Receipts-3 Point 3: a demo action waits for a `Req::View` page (so it isn't sent stale) and
/// does NOT wait for `Req::Changes`; an unanswered `Req::Changes` times out after 15 s into a
/// `LoadKind::Buffer` reload whose late answer is ignored.
#[test]
fn r5_actions_never_wait_for_unanswered_or_failed_changes_and_page_recovers() {
    use inbox_api::{Answer, ChangeFeed, Fault};
    use crate::mail::{Changed, Req};

    let path = std::env::temp_dir().join(format!("inbox-vrec-{}-r5-actions", std::process::id()));
    let mut app = App::new(
        Saved::default(),
        Store::memory(),
        Profile { path, fixture: true, disposable: true },
        true,
        Instant::now(),
    );
    app.engine = None;

    let (all_10, clock) = synthetic_receipts(10);
    let _ = app.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        0.0,
    );
    let first = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("initial view");
    let Req::View { ref query, .. } = first else { unreachable!() };
    let page1 = serve_receipts_page(&all_10, clock, 10, app.mail.epoch(), query);
    let _ = app.mail.answer(first, Ok(Answer::View(page1)), 0.0);

    // 1. Trigger `Req::Changes` and NEVER answer it!
    let _ = app.mail.step(Event::Tick, 1.0);
    app.mail.changed(Changed {
        revision: 11,
        accounts: vec!["a".into()],
        threads: vec![inbox_api::Key::new("a", "other")],
        directory: false,
        list: true,
        reader: false,
        whole_account: false,
    });
    let reqs = app.mail.pump();
    let hung_changes = reqs
        .iter()
        .find(|r| matches!(r, Req::Changes { .. }))
        .cloned()
        .expect("Req::Changes sent and left unanswered");

    // Done, Star, Delete, and Undo MUST all go out immediately without waiting for `Req::Changes`.
    let _ = app.mail.step(Event::Point(crate::mail::Item::Thread(all_10[0].key.clone())), 1.1);
    let _ = app.mail.step(Event::Archive, 1.2);
    let act1 = app.mail.pump().into_iter().find(|r| matches!(r, Req::Act { .. })).expect("Done must go out while Req::Changes is unanswered");
    let _ = app.mail.answer(act1, Ok(Answer::Action(51)), 1.3);

    let _ = app.mail.step(Event::ToggleStar, 1.4);
    let act2 = app.mail.pump().into_iter().find(|r| matches!(r, Req::Act { .. })).expect("Star must go out while Req::Changes is unanswered");
    let _ = app.mail.answer(act2, Ok(Answer::Action(52)), 1.5);

    let _ = app.mail.step(Event::Delete, 1.6);
    let act3 = app.mail.pump().into_iter().find(|r| matches!(r, Req::Act { .. })).expect("Delete must go out while Req::Changes is unanswered");
    let _ = app.mail.answer(act3, Ok(Answer::Action(53)), 1.7);

    let _ = app.mail.step(Event::Undo, 1.8);
    let undo = app.mail.pump().into_iter().find(|r| matches!(r, Req::Undo { .. })).expect("Undo must go out while Req::Changes is unanswered");
    let _ = app.mail.answer(undo, Ok(Answer::Action(54)), 1.9);

    // 2. After 15 s, the unanswered `Req::Changes` times out into a `LoadKind::Buffer` `Req::View`
    //    reload, and a late answer to the timed-out `Req::Changes` counts for nothing.
    let _ = app.mail.step(Event::Tick, 17.0);
    let after_timeout = app.mail.pump();
    let reload_view = after_timeout
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("unanswered Req::Changes must time out into LoadKind::Buffer Req::View");
    // Late answer for the old `Req::Changes` round must be ignored (does not bump revision).
    let rev_before_late = app.mail.list().revision;
    let _ = app.mail.answer(
        hung_changes,
        Ok(Answer::Changes(Some(ChangeFeed {
            revision: 999,
            changes: Vec::new(),
            rows: Vec::new(),
        }))),
        17.1,
    );
    assert_eq!(app.mail.list().revision, rev_before_late, "late Req::Changes answer must count for nothing");

    // 3. While that `Req::View` page IS in flight, a demo action (`a.mail == None`) waits for the
    //    page, then goes out immediately once the page lands.
    let _ = app.mail.step(Event::Point(crate::mail::Item::Thread(all_10[1].key.clone())), 17.2);
    let _ = app.mail.step(Event::ToggleStar, 17.3);
    assert!(
        !app.mail.pump().iter().any(|r| matches!(r, Req::Act { .. })),
        "demo action must still wait while a Req::View page is in flight"
    );
    let Req::View { ref query, .. } = reload_view else { unreachable!() };
    let page2 = serve_receipts_page(&all_10, clock, 12, app.mail.epoch(), query);
    let _ = app.mail.answer(reload_view, Ok(Answer::View(page2)), 17.4);
    let after_page = app.mail.pump();
    assert!(
        after_page.iter().any(|r| matches!(r, Req::Act { .. })),
        "demo action must go out as soon as the Req::View page lands"
    );
    // 4. Also when `Req::Changes` fails, it clears `changes_busy` and falls back to `Req::View`.
    let fail_ch = match after_page.into_iter().find(|r| matches!(r, Req::Changes { .. })) {
        Some(ch) => ch,
        None => {
            let _ = app.mail.step(Event::Tick, 20.0);
            app.mail.changed(Changed {
                revision: 13,
                accounts: vec!["a".into()],
                threads: vec![inbox_api::Key::new("a", "other2")],
                directory: false,
                list: true,
                reader: false,
                whole_account: false,
            });
            app.mail.pump().into_iter().find(|r| matches!(r, Req::Changes { .. })).expect("Req::Changes")
        }
    };
    let _ = app.mail.answer(fail_ch, Err(Fault::Offline), 20.1);
    assert!(
        app.mail.pump().iter().any(|r| matches!(r, Req::View { .. })),
        "failed Req::Changes must fall back to Req::View"
    );
}

/// A kept Home tab (`split_cache`) whose background refresh fails keeps its
/// rows on screen, updates `list.epoch = self.epoch`, retries with backoff, and Needs you never
/// shows "Inbox zero". A same-place `Replace` whose kept page is already on screen (`Req::Pin`)
/// also keeps its rows on screen when it fails.
#[test]
fn r6_kept_home_tab_and_same_place_replace_keep_rows_on_failed_refresh() {
    use inbox_api::{Answer, Fault};
    use crate::mail::{Changed, Req};

    let path = std::env::temp_dir().join(format!("inbox-vrec-{}-r6-kept-tab", std::process::id()));
    let mut app = App::new(
        Saved::default(),
        Store::memory(),
        Profile { path, fixture: true, disposable: true },
        true,
        Instant::now(),
    );
    app.step(Event::SetPreset(inbox_core::PresetId::Column));
    app.step(Event::DismissNotice);
    app.engine = None;

    let (rows_all, clock) = synthetic_receipts(8);
    let make_tab_page = |rows: &[Summary], rev: u64, epoch: u64, tab: &'static str, title: &str| {
        inbox_api::ListPage {
            revision: rev,
            epoch,
            title: title.to_owned(),
            rows_total: rows.len(),
            first_ordinal: 0,
            first_conversation: 0,
            rows: rows.iter().cloned().map(inbox_api::Row::Thread).collect(),
            next: None,
            count: inbox_api::Count { total: rows.len(), unread: rows.len() },
            tabs: Vec::new(),
            sections: Vec::new(),
            active_tab: Some(tab),
            clock,
        }
    };

    // 1. Load Needs you (4 rows) so it is cached in `split_cache`.
    let _ = app.mail.step(Event::SetScope(inbox_core::MailScope::Inboxes), 0.0);
    let _ = app.mail.step(Event::SetTab(inbox_core::views::HOME_NEEDS_YOU), 0.0);
    assert!(app.mail.splits_here(), "PresetId::Column on Inboxes must have splits_here()");
    let mut rt = Runtime::new(app, crate::shell::view, (1180.0, 760.0), Env::new(true, 1.0));
    rt.on_key = Some(on_key);
    rt.update(|s, tx| crate::shell::turn::tend(&s.mail, tx));

    let req1 = rt
        .state
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("Needs you initial Req::View");
    let page1 = make_tab_page(&rows_all[..4], 1, rt.state.mail.epoch(), inbox_core::views::HOME_NEEDS_YOU, "Needs you");
    let _ = rt.state.mail.answer(req1, Ok(Answer::View(page1)), 0.0);
    assert_eq!(rt.state.mail.list().held().len(), 4);

    // 2. Switch to Updates, then let something change (`latest = 2`), then switch back to Needs you.
    let _ = rt.state.mail.step(Event::SetTab(inbox_core::views::HOME_UPDATES), 1.0);
    let req2 = rt
        .state
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("Updates Req::View");
    let page2 = make_tab_page(&rows_all[4..8], 1, rt.state.mail.epoch(), inbox_core::views::HOME_UPDATES, "Updates");
    let _ = rt.state.mail.answer(req2, Ok(Answer::View(page2)), 1.0);

    rt.state.mail.changed(Changed {
        revision: 2,
        accounts: vec!["a".into()],
        threads: vec![rows_all[0].key.clone()],
        directory: false,
        list: true,
        reader: false,
        whole_account: false,
    });

    // Switch back to Needs you: warm `split_cache` lands immediately with `list.epoch == self.epoch`,
    // and starts a silent `LoadKind::Buffer` refresh because `cached.revision < latest`.
    let _ = rt.state.mail.step(Event::SetTab(inbox_core::views::HOME_NEEDS_YOU), 2.0);
    assert_eq!(rt.state.mail.list().held().len(), 4, "warm Needs you tab must show cached rows at once");
    assert_eq!(
        rt.state.mail.list().epoch,
        rt.state.mail.epoch(),
        "warm cached page must adopt the new epoch"
    );
    let refresh_req = rt
        .state
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("stale warm tab must issue background refresh Req::View");

    // 3. That background refresh fails -> rows must STAY, Needs you must NOT say "Inbox zero",
    //    and a retry must be scheduled!
    let _ = rt.state.mail.answer(refresh_req, Err(Fault::Offline), 2.0);
    assert_eq!(
        rt.state.mail.list().held().len(),
        4,
        "kept Home tab whose refresh fails must keep its rows on screen"
    );
    assert!(
        !rt.state.mail.list_load_failed(),
        "kept Home tab with rows on screen must not flip into an empty error page"
    );
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.elements().iter().any(|e| {
            e.label.as_deref().is_some_and(|l| l.contains("Inbox zero"))
                || e.key.as_deref() == Some("inbox-zero")
        }),
        "Needs you must NOT say Inbox zero when its background refresh fails"
    );
    let wake = rt
        .state
        .mail
        .reload_wake()
        .expect("failed kept-tab refresh must schedule a retry");
    assert!(
        (wake - 3.0).abs() < 1e-6,
        "first kept-tab retry must be scheduled at t+1.0s (got {wake})"
    );
    assert!(
        !rt.state.mail.pump().iter().any(|r| matches!(r, Req::View { .. })),
        "must not retry before backoff elapses"
    );
    let _ = rt.state.mail.step(Event::Tick, 3.0);
    let retry_req = rt
        .state
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("kept-tab refresh must be asked again once retry delay elapses");
    assert_eq!(
        rt.state.mail.list().held().len(),
        4,
        "rows must remain visible while retry is in flight"
    );
    let fresh_page = make_tab_page(&rows_all[..4], 2, rt.state.mail.epoch(), inbox_core::views::HOME_NEEDS_YOU, "Needs you");
    let _ = rt.state.mail.answer(retry_req, Ok(Answer::View(fresh_page)), 3.0);
    assert_eq!(rt.state.mail.list().revision, 2);

    // 4. Same-place `LoadKind::Replace` (triggered by `Req::Pin` answer on the current place)
    //    when its kept page is already on screen: failing must ALSO keep its rows and retry!
    let _ = rt.state.mail.step(Event::Tick, 4.0);
    let _ = rt.state.mail.answer(
        Req::Pin { act: 1, keys: vec![rows_all[0].key.clone()], on: true },
        Ok(Answer::Action(1)),
        4.0,
    );
    let pin_replace = rt
        .state
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("Req::Pin answer triggers same-place Replace Req::View");
    let _ = rt.state.mail.answer(pin_replace, Err(Fault::Offline), 4.0);
    assert_eq!(
        rt.state.mail.list().held().len(),
        4,
        "same-place Replace whose kept page is already on screen must keep its rows on failure"
    );
    let pin_wake = rt
        .state
        .mail
        .reload_wake()
        .expect("failed same-place Replace must schedule a retry");
    assert!((pin_wake - 5.0).abs() < 1e-6, "retry scheduled at t+1.0s (got {pin_wake})");
    let _ = rt.state.mail.step(Event::Tick, 5.0);
    assert!(
        rt.state.mail.pump().iter().any(|r| matches!(r, Req::View { .. })),
        "same-place Replace must retry cleanly after backoff"
    );
}

/// Entering `@bucket:records` asks for `FIRST_PAGE` (64) first so rows show at once, then asks
/// for all remaining rows up to 2,000 in one read at the first page's revision; a refresh
/// (`Buffer`) asks for up to 2,000 in one piece. When a page is answered `Fault::Stale`
/// repeatedly (even while new mail arrives), the 1st Stale retries immediately and Stale #2+
/// backs off `0.5, 1, 2, 4, 8 s` (capped at 8 s), keeping existing rows on screen and resetting
/// backoff once a full reading succeeds.
#[test]
fn r6_records_asks_2000_in_one_read_and_stale_backs_off_exponentially() {
    use inbox_api::{Answer, Fault};
    use crate::mail::{Changed, Req};

    let path = std::env::temp_dir().join(format!("inbox-vrec-{}-r6-stale", std::process::id()));
    let mut app = App::new(
        Saved::default(),
        Store::memory(),
        Profile { path, fixture: true, disposable: true },
        true,
        Instant::now(),
    );
    app.engine = None;

    // 1. Entering Receipts with 1,500 receipts: first read asks `FIRST_PAGE` (64) so rows appear
    //    at once, then the second read goes out immediately for all remaining 1,436 rows in one
    //    piece at revision 1; a refresh (`Buffer`) asks for 2,000 in one piece.
    let (all_1500, clock) = synthetic_receipts(1500);
    let _ = app.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        0.0,
    );
    let first = app
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("initial Receipts Req::View");
    let Req::View { ref query, .. } = first else { unreachable!() };
    assert_eq!(query.limit, 64, "initial Receipts Replace must ask for FIRST_PAGE (64)");
    let page1 = serve_receipts_page(&all_1500, clock, 1, app.mail.epoch(), query);
    assert_eq!(page1.rows.len(), 64);
    assert!(page1.next.is_some());
    let _ = app.mail.answer(first, Ok(Answer::View(page1)), 0.0);
    assert_eq!(app.mail.list().held().len(), 64, "first 64 rows must stand on screen at once");
    assert!(app.mail.receipts_loading(), "receipts_loading() must hold while the rest is on its way");

    let second = app
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("second Receipts Req::View for remaining rows");
    let Req::View { query: ref q_rest, .. } = second else { unreachable!() };
    assert_eq!(q_rest.limit, 1500 - 64, "second read must ask for all remaining rows in one piece");
    assert_eq!(q_rest.at_revision, Some(1), "second read must pin the first page's revision");
    let page_rest = serve_receipts_page(&all_1500, clock, 1, app.mail.epoch(), q_rest);
    assert_eq!(page_rest.rows.len(), 1500 - 64);
    assert!(page_rest.next.is_none());
    let _ = app.mail.answer(second, Ok(Answer::View(page_rest)), 0.0);
    assert_eq!(app.mail.list().held().len(), 1500);
    assert!(!app.mail.receipts_loading());
    assert!(!app.mail.pump().iter().any(|r| matches!(r, Req::View { .. })));

    // Refresh (`LoadKind::Buffer`) asks for up to 2,000 rows in ONE piece.
    app.mail.refresh_all();
    let refresh_req = app
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("refresh Req::View");
    let Req::View { query: ref q_refresh, .. } = refresh_req else { unreachable!() };
    assert_eq!(q_refresh.limit, 2000, "Receipts refresh (Buffer) must ask for up to 2,000 in one piece");
    let refresh_page = serve_receipts_page(&all_1500, clock, 2, app.mail.epoch(), q_refresh);
    assert_eq!(refresh_page.rows.len(), 1500);
    assert!(refresh_page.next.is_none());
    let _ = app.mail.answer(refresh_req, Ok(Answer::View(refresh_page)), 1.0);
    assert_eq!(app.mail.list().held().len(), 1500);
    assert!(!app.mail.receipts_loading());

    // 2. Beyond 2,000 rows (2,500 receipts = 2 pages): page 1 lands (2,000 rows), then page 2 is
    //    answered `Fault::Stale` repeatedly (with continuous `changed()` notices).
    //    The 1st Stale asks again at once (0 s pause, same `pump()`); from the 2nd on, backoff
    //    pauses 0.5, 1.0, 2.0, 4.0, 8.0 s (and stays capped at 8.0 s), never wiping the 1,500 rows
    //    already on screen.
    let (all_2500, clock2) = synthetic_receipts(2500);
    app.mail.refresh_all();
    let mut now = 10.0_f64;
    let _ = app.mail.step(Event::Tick, now);

    let expected_delays: [Option<f64>; 7] = [None, Some(0.5), Some(1.0), Some(2.0), Some(4.0), Some(8.0), Some(8.0)];
    for (idx, maybe_delay) in expected_delays.iter().enumerate() {
        // Page 1 of the buffered reload succeeds (2,000 of 2,500).
        let req_p1 = app
            .mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, Req::View { .. }))
            .unwrap_or_else(|| panic!("expected page 1 Req::View on stale iteration {idx} at t={now}"));
        let Req::View { ref query, .. } = req_p1 else { unreachable!() };
        assert_eq!(query.limit, 2000);
        let p1 = serve_receipts_page(&all_2500, clock2, 10 + idx as u64, app.mail.epoch(), query);
        assert_eq!(p1.rows.len(), 2000);
        let _ = app.mail.answer(req_p1, Ok(Answer::View(p1)), now);

        // Page 2 (remaining 500 rows) is answered `Fault::Stale`.
        let req_p2 = app
            .mail
            .pump()
            .into_iter()
            .find(|r| matches!(r, Req::View { .. }))
            .unwrap_or_else(|| panic!("expected page 2 Req::View on stale iteration {idx}"));
        let Req::View { query: ref q2, .. } = req_p2 else { unreachable!() };
        assert_eq!(q2.limit, 500, "page 2 should ask for the remaining 500 rows");
        let _ = app.mail.answer(req_p2, Err(Fault::Stale), now);

        // Rows already on screen must stay intact.
        assert_eq!(app.mail.list().held().len(), 1500, "Stale must keep existing rows on screen");

        if let Some(delay) = *maybe_delay {
            // Incoming mail notifications during backoff must NOT short-circuit the doubled pause.
            app.mail.changed(Changed {
                revision: 11 + idx as u64,
                accounts: vec!["a".into()],
                threads: vec![inbox_api::Key::new("a", "incoming-burst")],
                directory: false,
                list: true,
                reader: false,
                whole_account: false,
            });

            let wake = app
                .mail
                .reload_wake()
                .unwrap_or_else(|| panic!("expected stale reload_wake on iteration {idx}"));
            assert!(
                (wake - (now + delay)).abs() < 1e-6,
                "stale iteration {idx}: expected backoff {delay}s (wake={}), got {wake}",
                now + delay
            );

            // Before the backoff elapses, pump must emit zero Req::View / Req::Changes.
            let _ = app.mail.step(Event::Tick, now + delay - 0.05);
            let early = app.mail.pump();
            assert!(
                !early.iter().any(|r| matches!(r, Req::View { .. } | Req::Changes { .. })),
                "stale iteration {idx}: must stay quiet before backoff {delay}s elapses (got {early:?})"
            );

            now += delay;
            let _ = app.mail.step(Event::Tick, now);
        } else {
            // 1st Stale: no pause — next iteration's `pump()` at the exact same `now` must emit immediately.
            assert!(
                app.mail.list().held().len() == 1500,
                "1st Stale must keep existing rows on screen"
            );
        }
    }

    // 3. Now let both pages of the 2,500-row reading land cleanly -> backoff resets so the next
    //    Stale is immediate again (0 s), and the 2nd Stale after that pauses 0.5 s!
    for _ in 0..4 {
        let views: Vec<Req> = app.mail.pump().into_iter().filter(|r| matches!(r, Req::View { .. })).collect();
        if views.is_empty() {
            break;
        }
        for req in views {
            let Req::View { ref query, .. } = req else { unreachable!() };
            let page = serve_receipts_page(&all_2500, clock2, 30, app.mail.epoch(), query);
            let _ = app.mail.answer(req, Ok(Answer::View(page)), now);
        }
    }
    assert_eq!(app.mail.list().held().len(), 2500, "full 2,500-receipt reload must land cleanly");

    // Trigger Stale #1 (immediate) and Stale #2 (0.5 s) after the complete reading to confirm reset.
    now += 2.0;
    let _ = app.mail.step(Event::Tick, now);
    app.mail.refresh_all();
    let req_again = app
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("reload after complete reading");
    let _ = app.mail.answer(req_again, Err(Fault::Stale), now);
    let immediate_retry = app
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("1st Stale after full reading must retry immediately in same pump()");
    let _ = app.mail.answer(immediate_retry, Err(Fault::Stale), now);
    let reset_wake = app.mail.reload_wake().expect("2nd Stale after reset must pause 0.5s");
    assert!(
        (reset_wake - (now + 0.5)).abs() < 1e-6,
        "2nd Stale after reset must pause 0.5s (got {})",
        reset_wake - now
    );
}

/// Three small fixes for list refresh and keyboard navigation:
/// (a) `unsent(Req::Changes)` clears `changes_busy` (not `list_busy`) so the list doesn't stall 15s;
/// (b) `rest_cursor()` does not set `want_more` while a retry is due or given up;
/// (c) `App::send` does not hold back `Event::Move(_)` (J/K) in Scheduled or local-only Drafts.
#[test]
fn r6_unsent_changes_rest_cursor_retry_guard_and_scheduled_drafts_jk() {
    use inbox_api::{Answer, Fault};
    use crate::mail::{Changed, Req};

    // (a) `unsent(Req::Changes)` clears `changes_busy` instead of `list_busy`.
    let path = std::env::temp_dir().join(format!("inbox-vrec-{}-r6-small", std::process::id()));
    let mut app = App::new(
        Saved::default(),
        Store::memory(),
        Profile { path: path.clone(), fixture: true, disposable: true },
        true,
        Instant::now(),
    );
    app.engine = None;
    let (all_10, clock) = synthetic_receipts(10);
    let _ = app.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        0.0,
    );
    let first = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("Req::View");
    let Req::View { ref query, .. } = first else { unreachable!() };
    let first_page = serve_receipts_page(&all_10, clock, 1, app.mail.epoch(), query);
    let _ = app.mail.answer(first, Ok(Answer::View(first_page)), 0.0);

    let _ = app.mail.step(Event::Tick, 1.0);
    app.mail.changed(Changed {
        revision: 2,
        accounts: vec!["a".into()],
        threads: vec![inbox_api::Key::new("a", "other")],
        directory: false,
        list: true,
        reader: false,
        whole_account: false,
    });
    let ch_req = app.mail.pump().into_iter().find(|r| matches!(r, Req::Changes { .. })).expect("Req::Changes");
    // Engine couldn't take it: `unsent` must clear `changes_busy` and re-schedule immediately after RELOAD_GAP (0.5 s), NOT 15 s!
    app.mail.unsent(ch_req);
    let _ = app.mail.step(Event::Tick, 1.6);
    assert!(
        app.mail.pump().iter().any(|r| matches!(r, Req::Changes { .. })),
        "unsent(Req::Changes) must clear changes_busy so the list retries after RELOAD_GAP, not 15s"
    );

    // (b) `rest_cursor` must not set `want_more` while a retry is due or given up.
    let (all_200, clock200) = synthetic_receipts(200);
    let _ = app.mail.step(Event::SetScope(inbox_core::MailScope::Inboxes), 2.0);
    let _ = app.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        2.0,
    );
    let p1_req = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("page 1");
    let Req::View { ref query, .. } = p1_req else { unreachable!() };
    let p1 = serve_receipts_page_capped(&all_200, clock200, 3, app.mail.epoch(), query, 64);
    let _ = app.mail.answer(p1_req, Ok(Answer::View(p1)), 2.0);
    let p2_req = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("page 2");
    // Fail page 2 with Offline -> retry due at t = 3.0s.
    let _ = app.mail.answer(p2_req, Err(Fault::Offline), 2.0);
    app.mail.clear_cursor_for_test();
    app.mail.set_receipts_visible(120..140);
    let _ = app.mail.rest_cursor();
    assert!(
        !app.mail.pump().iter().any(|r| matches!(r, Req::View { .. })),
        "rest_cursor must NOT request page 2 early while a retry is due"
    );
    // Advance to retry due, fail permanently with Storage -> given up (`receipts_load_failed`).
    let _ = app.mail.step(Event::Tick, 3.0);
    let p2_retry = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("page 2 retry");
    let _ = app.mail.answer(p2_retry, Err(Fault::Storage), 3.0);
    assert!(app.mail.receipts_load_failed());
    let _ = app.mail.rest_cursor();
    assert!(
        !app.mail.pump().iter().any(|r| matches!(r, Req::View { .. })),
        "rest_cursor must NOT request page 2 after retries are given up"
    );

    // (c) `App::send` must NOT hold back `Event::Move(_)` in Scheduled or local-only Drafts
    //     even when `restore_scroll` / `restore_scroll_wait` is set.
    let mut rt = Runtime::new(app, crate::shell::view, (1180.0, 760.0), Env::new(true, 1.0));
    rt.on_key = Some(on_key);
    let sched_scope = inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new(
        crate::mail::SCHEDULED_PLACE.to_owned(),
    ));
    rt.update(|s, tx| {
        s.mail.set_sending(vec![
            crate::mail::Sending {
                id: 1,
                thread: None,
                to: "alice@example.com".into(),
                subject: "First scheduled".into(),
                state: crate::mail::SendingState::Scheduled,
                waiting: None,
                sign_in: None,
                at_ms: Some(clock200.now_ms + 3_600_000),
            },
            crate::mail::Sending {
                id: 2,
                thread: None,
                to: "bob@example.com".into(),
                subject: "Second scheduled".into(),
                state: crate::mail::SendingState::Scheduled,
                waiting: None,
                sign_in: None,
                at_ms: Some(clock200.now_ms + 7_200_000),
            },
        ]);
        let _ = s.mail.step(Event::SetScope(sched_scope.clone()), 4.0);
        s.mail.clear_cursor_for_test();
        s.restore_scroll = Some(300.0);
        s.restore_scroll_wait = Some(tx.clock() + 10.0);
        s.send(Event::Move(1), tx);
    });
    assert_eq!(
        rt.state.mail.sched_at(),
        1,
        "J must still move in Scheduled while restore_scroll is pending"
    );

    // Seed Drafts mailbox in directory + 2 local-only DraftRows (empty engine list) and navigate to Drafts.
    let drafts_box = inbox_api::BoxInfo {
        account: String::new(),
        id: "@drafts".to_owned(),
        name: "Drafts".to_owned(),
        role: "drafts".to_owned(),
        count: inbox_api::Count { total: 2, unread: 0 },
        parent: None,
        leaf: "Drafts".to_owned(),
        depth: 0,
        hidden: false,
        refused: false,
        assigned: false,
        suggested_role: None,
        color: None,
        backfill: inbox_api::BoxBackfill::Complete,
        provider: None,
        provider_unit: None,
    };
    let drafts_dir = inbox_api::DirectoryPage {
        repairing: false,
        network: inbox_api::NetworkPath::Unmetered,
        download_anyway: false,
        leaves_replies: false,
        disk_full: false,
        damaged: false,
        repaired: None,
        failed_sign_in: None,
        revision: 1,
        accounts: Vec::new(),
        boxes: Vec::new(),
        unified: vec![drafts_box],
        inbox: inbox_api::Count::default(),
        provider_inbox: None,
        needs_you: Vec::new(),
        provider_starred: None,
        starred: inbox_api::Count::default(),
    };
    rt.update(|s, tx| {
        let _ = s.mail.answer(Req::Directory, Ok(Answer::Directory(drafts_dir.clone())), 5.0);
        let _ = s.mail.step(
            Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new(
                "@drafts".to_owned(),
            ))),
            5.0,
        );
        let _ = s.mail.answer(
            Req::DraftRows { account: None },
            Ok(Answer::DraftRows(vec![
                inbox_api::DraftRow {
                    on_server: false,
                    account: "a".into(),
                    id: "draft-1".into(),
                    local: true,
                    revision: 1,
                    conversation: None,
                    to: vec!["alice@example.com".into()],
                    subject: "Draft one".into(),
                    preview: "Body one".into(),
                    date: clock200.now_ms - 1_000,
                    went: false,
                },
                inbox_api::DraftRow {
                    on_server: false,
                    account: "a".into(),
                    id: "draft-2".into(),
                    local: true,
                    revision: 1,
                    conversation: None,
                    to: vec!["bob@example.com".into()],
                    subject: "Draft two".into(),
                    preview: "Body two".into(),
                    date: clock200.now_ms - 2_000,
                    went: false,
                },
            ])),
            5.0,
        );
        assert!(s.mail.in_drafts(), "must be in Drafts");
        s.mail.clear_cursor_for_test();
        s.restore_scroll = Some(300.0);
        s.restore_scroll_wait = Some(tx.clock() + 10.0);
        s.send(Event::Move(1), tx);
    });
    assert_eq!(
        rt.state.mail.draft_at(),
        1,
        "J must still move in local-only Drafts while restore_scroll is pending"
    );
}

/// First-page `Fault::Stale` on a new place (Inbox -> Receipts, and Inbox -> Sent), answered Stale
/// once and five times in a row: at no moment may the old place's rows stand under the new place's
/// name (`band_scope()` + `list().held()` checked at every step); `receipts_loading()` holds and
/// Export stays shut until Receipts lands whole.
#[test]
fn r6_first_page_stale_never_shows_foreign_rows_in_receipts_or_other_places() {
    use inbox_api::{Answer, Fault};
    use crate::mail::Req;

    let make_inbox_app = |tag: &str| {
        let path = std::env::temp_dir().join(format!("inbox-vrec-{}-{tag}", std::process::id()));
        let mut app = App::new(
            Saved::default(),
            Store::memory(),
            Profile { path, fixture: true, disposable: true },
            true,
            Instant::now(),
        );
        app.step(Event::SetPreset(inbox_core::PresetId::Column));
        app.step(Event::DismissNotice);
        app.engine = None;

        let (mut inbox_rows, clock) = synthetic_receipts(4);
        for (i, s) in inbox_rows.iter_mut().enumerate() {
            s.key = inbox_api::Key::new("a", format!("inbox-msg-{i}"));
        }
        let _ = app.mail.step(Event::SetScope(inbox_core::MailScope::Inboxes), 0.0);
        let req = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("Inbox Req::View");
        let Req::View { ref query, .. } = req else { unreachable!() };
        let page = serve_receipts_page(&inbox_rows, clock, 1, app.mail.epoch(), query);
        let _ = app.mail.answer(req, Ok(Answer::View(page)), 0.0);
        assert_eq!(app.mail.list().held().len(), 4);
        (app, clock)
    };

    let has_inbox_rows = |mail: &crate::mail::Mail| {
        mail.list().held().iter().any(|r| {
            matches!(r, inbox_api::Row::Thread(s) if s.key.id.starts_with("inbox-msg-"))
        })
    };

    let records_scope = crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords);
    let sent_scope = inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@sent".to_owned()));

    // 1. Inbox -> Receipts: Stale once, then OK.
    {
        let (app, clock) = make_inbox_app("r6-rec-stale-once");
        let mut rt = Runtime::new(app, crate::shell::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.on_key = Some(on_key);
        let (rec_rows, _) = synthetic_receipts(6);

        let _ = rt.state.mail.step(Event::SetScope(records_scope.clone()), 1.0);
        let req1 = rt.state.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("Receipts req 1");
        let _ = rt.state.mail.answer(req1, Err(Fault::Stale), 1.0);

        // Stale #1: `arriving()` stays true -> `band_scope()` is STILL Inboxes (old rows under old name!),
        // `receipts_loading()` holds, Export is shut, and next `pump()` retries immediately with no pause.
        assert_eq!(rt.state.mail.band_scope(), &inbox_core::MailScope::Inboxes, "Stale #1 must keep old name over old rows");
        assert!(has_inbox_rows(&rt.state.mail));
        assert!(rt.state.mail.receipts_loading(), "receipts_loading() must hold while list.epoch != self.epoch");
        rt.update(|s, tx| s.send(Event::OpenReceiptsExport, tx));
        rt.frame(1.0 / 60.0);
        let export_btn = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("receipts-export-confirm")).expect("Export confirm");
        click_at(&mut rt, export_btn.rect[0] + export_btn.rect[2] * 0.5, export_btn.rect[1] + export_btn.rect[3] * 0.5);
        assert_eq!(*rt.state.mail.overlay(), crate::mail::Overlay::ReceiptsExport, "Export must stay shut on Stale #1");
        press_key(&mut rt, K::Escape, Mods::default());

        let req2 = rt.state.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("Stale #1 must re-ask Replace immediately");
        let Req::View { ref query, .. } = req2 else { unreachable!() };
        let rec_page = serve_receipts_page(&rec_rows, clock, 2, rt.state.mail.epoch(), query);
        let _ = rt.state.mail.answer(req2, Ok(Answer::View(rec_page)), 1.0);
        assert_eq!(rt.state.mail.band_scope(), &records_scope);
        assert_eq!(rt.state.mail.list().held().len(), 6);
        assert!(!has_inbox_rows(&rt.state.mail));
        assert!(!rt.state.mail.receipts_loading());
    }

    // 2. Inbox -> Receipts: Stale five times in a row, then OK.
    {
        let (app, clock) = make_inbox_app("r6-rec-stale-five");
        let mut rt = Runtime::new(app, crate::shell::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.on_key = Some(on_key);
        let (rec_rows, _) = synthetic_receipts(6);

        let mut now = 1.0_f64;
        let _ = rt.state.mail.step(Event::SetScope(records_scope.clone()), now);
        // Stales 1 & 2: immediate Replace, old rows stay under Inbox's name.
        // Stales 3, 4, 5: treated as failed first page -> foreign rows wiped, empty Receipts says loading, pauses 1, 2, 4 s.
        let expected_pauses: [Option<f64>; 5] = [None, None, Some(1.0), Some(2.0), Some(4.0)];
        for (i, pause) in expected_pauses.iter().enumerate() {
            let req = rt.state.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. }))
                .unwrap_or_else(|| panic!("expected Receipts Req::View on stale #{i}"));
            let _ = rt.state.mail.answer(req, Err(Fault::Stale), now);

            // Invariant at EVERY step: Inbox rows NEVER stand under Receipts's name, `receipts_loading()` holds, Export is shut.
            if rt.state.mail.band_scope() == &records_scope {
                assert!(rt.state.mail.list().held().is_empty(), "stale #{i}: Inbox rows must never stand under Receipts name");
            } else {
                assert_eq!(rt.state.mail.band_scope(), &inbox_core::MailScope::Inboxes, "stale #{i}: old rows must keep Inbox name");
            }
            assert!(rt.state.mail.receipts_loading(), "stale #{i}: receipts_loading() must hold");

            if let Some(delay) = *pause {
                assert_eq!(rt.state.mail.band_scope(), &records_scope, "stale #{i}: after 3rd stale, empty Receipts takes over");
                assert!(rt.state.mail.list().held().is_empty(), "stale #{i}: foreign rows must be cleared");
                let wake = rt.state.mail.reload_wake().expect("retry wake after 3rd+ stale");
                assert!((wake - (now + delay)).abs() < 1e-6, "stale #{i}: expected pause {delay}s, got {}", wake - now);
                if i == 4 {
                    // Check Export is shut during the retry pause (before `now` reaches `wake` so `rt.frame()` doesn't consume the recovery Req::View).
                    rt.update(|s, tx| s.send(Event::OpenReceiptsExport, tx));
                    rt.frame(1.0 / 60.0);
                    let export_btn = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("receipts-export-confirm")).expect("Export confirm");
                    click_at(&mut rt, export_btn.rect[0] + export_btn.rect[2] * 0.5, export_btn.rect[1] + export_btn.rect[3] * 0.5);
                    assert_eq!(*rt.state.mail.overlay(), crate::mail::Overlay::ReceiptsExport, "Export must remain shut while empty Receipts retries");
                    press_key(&mut rt, K::Escape, Mods::default());
                }
                now += delay;
                let _ = rt.state.mail.step(Event::Tick, now);
            }
        }

        let recover = rt.state.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("recovery Req::View");
        let Req::View { ref query, .. } = recover else { unreachable!() };
        let rec_page = serve_receipts_page(&rec_rows, clock, 3, rt.state.mail.epoch(), query);
        let _ = rt.state.mail.answer(recover, Ok(Answer::View(rec_page)), now);
        assert_eq!(rt.state.mail.band_scope(), &records_scope);
        assert_eq!(rt.state.mail.list().held().len(), 6);
        assert!(!rt.state.mail.receipts_loading());
    }

    // 3. Inbox -> Sent (another place): Stale once, and five times in a row, then OK.
    for count in [1usize, 5] {
        let (mut app, clock) = make_inbox_app(&format!("r6-sent-stale-{count}"));
        let (mut sent_rows, _) = synthetic_receipts(3);
        for (i, s) in sent_rows.iter_mut().enumerate() {
            s.key = inbox_api::Key::new("a", format!("sent-msg-{i}"));
        }
        let mut now = 1.0_f64;
        let _ = app.mail.step(Event::SetScope(sent_scope.clone()), now);
        let pauses: [Option<f64>; 5] = [None, None, Some(1.0), Some(2.0), Some(4.0)];
        for (i, pause) in pauses.iter().take(count).enumerate() {
            let req = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. }))
                .unwrap_or_else(|| panic!("Sent stale #{i} (count={count})"));
            let _ = app.mail.answer(req, Err(Fault::Stale), now);
            if app.mail.band_scope() == &sent_scope {
                assert!(app.mail.list().held().is_empty(), "Sent stale #{i}: Inbox rows must never stand under Sent name");
            } else {
                assert_eq!(app.mail.band_scope(), &inbox_core::MailScope::Inboxes);
            }
            if let Some(delay) = *pause {
                assert_eq!(app.mail.band_scope(), &sent_scope);
                assert!(app.mail.list().held().is_empty());
                let wake = app.mail.reload_wake().expect("Sent retry wake");
                assert!((wake - (now + delay)).abs() < 1e-6);
                now += delay;
                let _ = app.mail.step(Event::Tick, now);
            }
        }
        let recover = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("Sent recovery Req::View");
        let Req::View { ref query, .. } = recover else { unreachable!() };
        let sent_page = serve_receipts_page(&sent_rows, clock, 4, app.mail.epoch(), query);
        let _ = app.mail.answer(recover, Ok(Answer::View(sent_page)), now);
        assert_eq!(app.mail.band_scope(), &sent_scope);
        assert_eq!(app.mail.list().held().len(), 3);
        assert!(!has_inbox_rows(&app.mail));
    }
}

/// Scrolling on in the inbox: a next page answered `Fault::Stale` once must be asked again in the
/// very same `pump()` without any pause, keeping rows on screen.
#[test]
fn r6_inbox_scrolled_next_page_stale_once_retries_immediately_without_pause() {
    use inbox_api::{Answer, Fault};
    use crate::mail::Req;

    let path = std::env::temp_dir().join(format!("inbox-vrec-{}-r6-inbox-scroll-stale", std::process::id()));
    let mut app = App::new(
        Saved::default(),
        Store::memory(),
        Profile { path, fixture: true, disposable: true },
        true,
        Instant::now(),
    );
    app.engine = None;

    let (all_200, clock) = synthetic_receipts(200);
    let _ = app.mail.step(
        Event::SetScope(inbox_core::MailScope::Mailbox(inbox_core::model::MailboxId::new("@live".to_owned()))),
        0.0,
    );
    let first = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("page 1");
    let Req::View { ref query, .. } = first else { unreachable!() };
    let p1 = serve_receipts_page(&all_200, clock, 1, app.mail.epoch(), query);
    assert_eq!(p1.rows.len(), 64);
    let _ = app.mail.answer(first, Ok(Answer::View(p1)), 0.0);

    // Scroll down in the inbox to ask for the next page, then answer `Fault::Stale` once.
    app.mail.set_visible(120..140);
    let next_req = app.mail.pump().into_iter().find(|r| matches!(r, Req::View { .. })).expect("next page Req::View");
    let _ = app.mail.answer(next_req, Err(Fault::Stale), 1.0);

    // Must retry in the VERY SAME `pump()` with zero pause (without advancing clock) and keep existing rows on screen.
    let immediate = app
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("1st Stale on scrolled inbox page must re-ask in the same pump()");
    assert_eq!(app.mail.list().held().len(), 64, "existing rows stay on screen during immediate retry");

    // Answering the immediate refresh succeeds cleanly.
    let Req::View { ref query, .. } = immediate else { unreachable!() };
    let p_refresh = serve_receipts_page(&all_200, clock, 2, app.mail.epoch(), query);
    let _ = app.mail.answer(immediate, Ok(Answer::View(p_refresh)), 1.0);
    assert_eq!(app.mail.list().revision, 2);
}

/// First 64 receipts stand on screen while the rest is on its way (with `receipts_loading()` true
/// and Export shut); when new mail overtakes that second read (`Fault::Stale` once), the 64 stay
/// on screen while a single `Buffer` reload reads everything in one piece at once and lands whole.
#[test]
fn r6_receipts_first_64_stand_while_rest_stales_once_then_lands_whole() {
    use inbox_api::{Answer, Fault};
    use crate::mail::Req;

    let path = std::env::temp_dir().join(format!("inbox-vrec-{}-r6-first64-stale", std::process::id()));
    let mut app = App::new(
        Saved::default(),
        Store::memory(),
        Profile { path, fixture: true, disposable: true },
        true,
        Instant::now(),
    );
    app.step(Event::SetPreset(inbox_core::PresetId::Column));
    app.step(Event::DismissNotice);
    app.engine = None;

    let (all_300, clock) = synthetic_receipts(300);
    let _ = app.mail.step(
        Event::SetScope(crate::mail::dir::bucket_scope(inbox_api::SidebarBucket::ReceiptsRecords)),
        0.0,
    );
    let mut rt = Runtime::new(app, crate::shell::view, (1180.0, 760.0), Env::new(true, 1.0));
    rt.on_key = Some(on_key);
    rt.update(|s, tx| crate::shell::turn::tend(&s.mail, tx));

    // 1. First read asks for FIRST_PAGE (64) and shows those 64 rows at once.
    let first = rt
        .state
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("initial Receipts Req::View");
    let Req::View { ref query, .. } = first else { unreachable!() };
    assert_eq!(query.limit, 64, "initial Replace must ask for FIRST_PAGE (64)");
    let p1 = serve_receipts_page(&all_300, clock, 1, rt.state.mail.epoch(), query);
    assert_eq!(p1.rows.len(), 64);
    let _ = rt.state.mail.answer(first, Ok(Answer::View(p1)), 0.0);

    // 2. While the rest is on its way: the 64 stand on screen, `receipts_loading()` is true,
    //    and Export is shut.
    assert_eq!(rt.state.mail.list().held().len(), 64, "first 64 must stand on screen");
    assert!(rt.state.mail.receipts_loading(), "receipts_loading() must be true between 64 and rest");
    let second = rt
        .state
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("second Req::View for remaining 236 rows");
    let Req::View { query: ref q2, .. } = second else { unreachable!() };
    assert_eq!(q2.limit, 300 - 64);
    assert_eq!(q2.at_revision, Some(1));

    rt.update(|s, tx| s.send(Event::OpenReceiptsExport, tx));
    rt.frame(1.0 / 60.0);
    assert_eq!(*rt.state.mail.overlay(), crate::mail::Overlay::ReceiptsExport);
    let export_btn = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("receipts-export-confirm"))
        .expect("Export confirm button");
    click_at(
        &mut rt,
        export_btn.rect[0] + export_btn.rect[2] * 0.5,
        export_btn.rect[1] + export_btn.rect[3] * 0.5,
    );
    assert_eq!(
        *rt.state.mail.overlay(),
        crate::mail::Overlay::ReceiptsExport,
        "Export must stay shut while only the first 64 have landed"
    );
    press_key(&mut rt, K::Escape, Mods::default());

    // 3. New mail overtakes the second read (`Fault::Stale` once): the 64 stay on screen,
    //    `receipts_loading()` stays true, and `schedule_stale_reload` immediately asks for a
    //    single 2,000-row `Buffer` reload (after: None) in the very same `pump()`.
    let _ = rt.state.mail.answer(second, Err(Fault::Stale), 0.1);
    assert_eq!(rt.state.mail.list().held().len(), 64, "the 64 must stay on screen during stale reload");
    assert!(rt.state.mail.receipts_loading(), "receipts_loading() must stay true during stale reload");

    let whole_req = rt
        .state
        .mail
        .pump()
        .into_iter()
        .find(|r| matches!(r, Req::View { .. }))
        .expect("stale second read must immediately issue one-piece Buffer reload");
    let Req::View { query: ref q_whole, .. } = whole_req else { unreachable!() };
    assert!(q_whole.after.is_none(), "stale Buffer reload must start from the top");
    assert_eq!(q_whole.limit, 2000, "stale Buffer reload must ask for up to 2,000 in one piece");

    let (all_301, clock2) = synthetic_receipts(301);
    let whole_page = serve_receipts_page(&all_301, clock2, 2, rt.state.mail.epoch(), q_whole);
    assert_eq!(whole_page.rows.len(), 301);
    assert!(whole_page.next.is_none());
    let _ = rt.state.mail.answer(whole_req, Ok(Answer::View(whole_page)), 0.2);

    // 4. All 301 rows land whole, `receipts_loading()` clears, and Export comes on by itself.
    assert_eq!(rt.state.mail.list().held().len(), 301);
    assert!(!rt.state.mail.receipts_loading());
    assert!(!rt.state.mail.pump().iter().any(|r| matches!(r, Req::View { .. })));

    rt.update(|s, tx| s.send(Event::OpenReceiptsExport, tx));
    rt.frame(1.0 / 60.0);
    let export_btn2 = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("receipts-export-confirm"))
        .expect("Export confirm button when whole");
    click_at(
        &mut rt,
        export_btn2.rect[0] + export_btn2.rect[2] * 0.5,
        export_btn2.rect[1] + export_btn2.rect[3] * 0.5,
    );
    assert_eq!(
        *rt.state.mail.overlay(),
        crate::mail::Overlay::None,
        "Export must come on by itself once all 301 receipts land"
    );
}


