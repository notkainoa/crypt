//! The list as a screen reader has it, in the whole window on the demo's mail: whatever can be
//! pressed says what it is, every kind of row is one of the list's own, and the cursor's row says
//! it is the one chosen.

use super::questions::Ran;
use super::*;
use crate::mail::{Item, fold, row_item};
use inbox_api::Row;
use serde_json::Value;

/// The list's part of the accessibility tree: each node, flat.
fn heard(ran: &Ran) -> Vec<Value> {
    fn find<'a>(v: &'a Value, out: &mut Vec<&'a Value>) {
        if v["key"].as_str().is_some_and(|k| k.starts_with("message-rows")) {
            out.push(v);
            return;
        }
        for c in v["children"].as_array().into_iter().flatten() {
            find(c, out);
        }
    }
    fn flat(v: &Value, out: &mut Vec<Value>) {
        for c in v["children"].as_array().into_iter().flatten() {
            out.push(c.clone());
            flat(c, out);
        }
    }
    let tree = ran.rt.accessibility_json();
    let mut lists = vec![];
    find(&tree, &mut lists);
    assert_eq!(lists.len(), 1, "one list on screen");
    let mut out = vec![];
    flat(lists[0], &mut out);
    out
}
fn has(v: &Value, what: &str, is: &str) -> bool {
    v[what].as_array().is_some_and(|a| a.iter().any(|x| x == is))
}
fn named(v: &Value) -> bool {
    v["name"].as_str().is_some_and(|n| !n.trim().is_empty())
}
fn kind(r: &Row) -> &'static str {
    match r {
        Row::Heading { .. } => "heading",
        Row::Thread(_) => "ordinary",
        Row::Stack(_) => "bundle",
        Row::Sender(_) => "sender",
        Row::More { .. } => "more",
        Row::Member { stack, .. } if *stack == inbox_api::FOLD_STACK => "under a sender",
        Row::Member { .. } => "under a bundle",
    }
}

/// Every row on screen is heard once, as a row that can be pressed and says what it is; nothing
/// that can be pressed is nameless. Says which kinds of row it met.
fn check(ran: &Ran) -> std::collections::BTreeSet<&'static str> {
    let nodes = heard(ran);
    for n in &nodes {
        assert!(!has(n, "actions", "click") || named(n), "something can be pressed and has no name: {}", serde_json::json!({ "role": n["role"], "key": n["key"], "bounds": n["bounds"] }));
    }
    let mut met = std::collections::BTreeSet::new();
    let list = ran.rt.state.mail.list();
    for r in list.held() {
        let Some(item) = row_item(r) else { continue };
        let key = crate::mail::row_key(r);
        let options: Vec<&Value> = nodes.iter().filter(|n| n["role"] == "list-box-option" && n["key"] == key.as_str()).collect();
        // (Rows past the window's end aren't drawn; the newsletters' bundle row never is.)
        if options.is_empty() && !nodes.iter().any(|n| n["key"] == key.as_str()) {
            continue;
        }
        assert_eq!(options.len(), 1, "{} {item:?} is heard as one row", kind(r));
        assert!(named(options[0]) && has(options[0], "actions", "click"), "{} {item:?} can be pressed and says what it is: {}", kind(r), options[0]);
        met.insert(kind(r));
    }
    met
}

/// The row the keys are on is the one that says it is chosen, and no other does.
fn chosen(ran: &Ran) -> Vec<String> {
    heard(ran).iter().filter(|n| n["role"] == "list-box-option" && has(n, "states", "selected")).filter_map(|n| n["key"].as_str().map(str::to_owned)).collect()
}

#[test]
fn every_kind_of_row_says_what_it_is() {
    let mut ran = Ran::new("rows-spoken");
    let mut met = check(&ran);

    // Updates, by sender; then one of them open.
    ran.rt.state.step(Event::SetTab(inbox_core::views::HOME_UPDATES));
    ran.frames();
    met.extend(check(&ran));
    let sender = ran.rt.state.mail.list().held().iter().find_map(|r| if let Row::Sender(s) = r { Some(s.id.clone()) } else { None }).expect("a folded sender");
    ran.rt.state.step(Event::Point(Item::Sender(sender.clone())));
    ran.rt.state.step(Event::Sender(sender, fold::Act::Toggle));
    ran.frames();
    met.extend(check(&ran));
    // Down through the first of theirs: each step, one row is chosen, the one the keys are on.
    for _ in 0..3 {
        ran.rt.state.step(Event::Move(1));
        ran.frames();
        let on = ran.rt.state.mail.cursor().expect("a cursor");
        let row = ran.rt.state.mail.list().held().iter().find(|r| row_item(r).as_ref() == Some(&on)).map(crate::mail::row_key).expect("its row");
        assert_eq!(chosen(&ran), [row], "the keys are on {on:?}");
    }

    // The inbox in bundles, and one of those open.
    ran.rt.state.step(Event::SetTab(inbox_core::views::HOME_NEEDS_YOU));
    ran.rt.state.step(Event::SetBundles(true));
    ran.frames();
    met.extend(check(&ran));
    let bundle = ran.rt.state.mail.list().held().iter().find_map(|r| if let Row::Stack(s) = r { (s.id != "newsletters").then_some(s.id) } else { None }).expect("a bundle");
    ran.rt.state.step(Event::Activate(Item::Stack(bundle)));
    ran.frames();
    met.extend(check(&ran));

    for kind in ["ordinary", "sender", "under a sender", "bundle", "under a bundle"] {
        assert!(met.contains(kind), "no {kind} row was on screen to check: {met:?}");
    }
}

/// Behind a screen that takes the list's place, the list is out of reach: a screen reader hears
/// that screen alone, and the pointer moves nothing under it.
#[test]
fn the_list_behind_another_screen_is_not_heard() {
    let mut ran = Ran::new("behind");
    for open in [Event::Reading(crate::mail::reading::Act::Open), Event::Clean(crate::mail::clean::Act::Open)] {
        ran.rt.state.step(open.clone());
        ran.frames();
        assert!(ran.rt.state.mail.sender_overlay(), "{open:?} is on screen");
        let tree = ran.rt.accessibility_json().to_string();
        assert!(!tree.contains("\"message-rows"), "{open:?}: the list is heard behind it");
        let was = ran.rt.state.mail.cursor();
        for y in [200.0, 300.0, 400.0] {
            ran.rt.pointer_move(700.0, y);
            ran.frames();
        }
        assert_eq!(ran.rt.state.mail.cursor(), was, "{open:?}: the pointer moved the list's cursor behind it");
    }
}
