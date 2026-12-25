//! What the box at the top finds by its words, typed there with the keys as a person does (Ctrl K,
//! or \u{2318}K): the only place most people look for a command.

use super::questions::Ran;
use super::*;
use crate::mail::commands::{Command, Typed, build_for};
use crate::parts::commands::match_commands;
use rune::Key as K;

fn press(ran: &mut Ran, key: K) {
    let cmd = matches!(key, K::Command(_));
    ran.rt.key(KeyEvent { key, mods: rune::Mods { cmd, ..rune::Mods::default() } });
    ran.frames();
}

/// The box opened by its key, and `words` typed in it.
fn typed(words: &str) -> Ran {
    let mut ran = Ran::new(&format!("box-{}", words.replace(' ', "-")));
    // The window's own keys, as main gives them to it.
    ran.rt.on_key = Some(on_key);
    press(&mut ran, K::Command('k'));
    for c in words.chars() {
        press(&mut ran, K::Text(c.to_string()));
    }
    assert_eq!(ran.rt.state.unified_search.text, words, "typed in the box");
    ran
}

/// The commands it shows for them, top first.
fn offered(ran: &Ran) -> Vec<String> {
    ran.rt.elements().into_iter().filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("unified-cmd-"))).filter_map(|e| e.label).collect()
}

#[test]
fn cleanup_opens_from_the_box() {
    let mut ran = typed("clean up");
    assert_eq!(offered(&ran).first().map(String::as_str), Some("Clean up inbox"), "{:?}", offered(&ran));
    press(&mut ran, K::Enter);
    assert!(ran.rt.state.mail.cleaning(), "Return opens it");
    // The keys are Cleanup's now: E marks the first sender's mail done, and is no letter typed.
    let senders = |ran: &Ran| ran.rt.state.mail.clean_groups().map_or(0, |g| g.len());
    let was = senders(&ran);
    assert!(was > 1, "{was}");
    press(&mut ran, K::Text("e".into()));
    assert_eq!((senders(&ran), ran.rt.state.unified_search.text.as_str()), (was - 1, ""));
}

#[test]
fn a_mailbox_opens_from_the_box_by_its_name() {
    // (The demo has a Trash, and no Drafts.)
    let mut ran = typed("go to trash");
    assert_eq!(offered(&ran).first().map(String::as_str), Some("Trash"), "{:?}", offered(&ran));
    press(&mut ran, K::Enter);
    let there = format!("{:?}", ran.rt.state.mail.route().scope).to_lowercase();
    assert!(there.contains("trash"), "Return goes there: {there}");
    assert_eq!(ran.rt.state.unified_search.text, "", "and the keys with it");
}

/// Whatever the command menu finds once words are typed, the box finds by the same words.
#[test]
fn nothing_the_menu_finds_is_missing_from_the_box() {
    let ran = Ran::new("box-all");
    let mail = &ran.rt.state.mail;
    let all: Vec<Command> = build_for(mail, Typed::InMenu);
    assert!(all.len() > mail.commands().len(), "some wait for words");
    let missing: Vec<&str> = all.iter().filter(|c| !match_commands(mail, &format!(">{}", c.label), 12).iter().any(|m| m.command.event == c.event || m.command.label == c.label)).map(|c| c.label.as_str()).collect();
    assert!(missing.is_empty(), "{missing:?}");
}

/// A label's name is what a person searches for, too: Return searches, and labels nothing.
#[test]
fn a_labels_name_alone_changes_no_mail() {
    let ran = Ran::new("box-names");
    let mail = &ran.rt.state.mail;
    let files = |c: &Command| matches!(c.event, Event::Label { .. } | Event::MoveTo(_) | Event::MoveTriage { .. });
    let mut seen = 0;
    for c in build_for(mail, Typed::InBox).iter().filter(|c| files(c)) {
        let Some(name) = c.label.strip_prefix("Label as ").or_else(|| c.label.strip_prefix("Move to ")) else { continue };
        for m in match_commands(mail, name, 12).iter().filter(|m| files(&m.command)) {
            assert!(!m.is_strong(), "{name:?} and Return would do {:?}", m.command.label);
            seen += 1;
        }
        assert!(match_commands(mail, &c.label, 12).iter().any(|m| m.command.event == c.event && m.is_strong()), "asked for in full, it is: {:?}", c.label);
    }
    assert!(seen > 3, "{seen}");
}

/// The words other mail apps and most people use for a command find it, and first of all where nobody
/// would search their mail for them.
#[test]
fn a_command_is_found_by_the_words_people_use() {
    let ran = Ran::new("box-people");
    let mail = &ran.rt.state.mail;
    let found = |words: &str| match_commands(mail, words, 5).into_iter().map(|m| (m.command.label.clone(), m.is_strong())).collect::<Vec<_>>();
    for (words, label) in [("compose", "New message"), ("new email", "New message"), ("flag", "Unstar"), ("bin", "Delete"), ("junk", "Mark as spam"), ("dark mode", "Dark"), ("settings", "Open settings"), ("newsletters", "Newsletters"), ("receipts", "Receipts & Records"), ("reply all", "Reply all")] {
        let list = found(words);
        assert!(list.first().is_some_and(|(l, strong)| l.trim_end_matches('\u{2026}') == label && *strong), "{words:?}: {list:?}");
    }
    // Listed, and Return still searches the mail for them.
    for (words, label) in [("font size", "Text size"), ("signature", "Settings: ")] {
        let list = found(words);
        assert!(list.iter().any(|(l, _)| l.starts_with(label)), "{words:?}: {list:?}");
    }
    for words in ["google", "calendar", "team", "invoice"] {
        assert!(found(words).iter().all(|(_, strong)| !strong), "{words:?}: {:?}", found(words));
    }
}

/// V's list has places to move to and nothing else, not the one the mail is in; and a place picked for
/// several takes them all, under one Undo.
#[test]
fn several_picked_move_to_the_place_chosen() {
    let mut ran = Ran::new("box-move");
    ran.rt.on_key = Some(on_key);
    press(&mut ran, K::Text("v".into()));
    let labels: Vec<String> = ran.rt.state.mail.filtered_commands().into_iter().map(|c| c.label).collect();
    assert!(labels.iter().all(|l| l.starts_with("Move to ")) && !labels.iter().any(|l| l == "Move to Needs you"), "{labels:?}");
    press(&mut ran, K::Escape);
    let before: Vec<Key> = ran.rt.state.mail.list().held().iter().filter_map(|r| if let inbox_api::Row::Thread(t) = r { Some(t.key.clone()) } else { None }).collect();
    for key in ["x", "j", "x", "v"] {
        press(&mut ran, K::Text(key.into()));
    }
    let picked = ran.rt.state.mail.picked().to_vec();
    assert_eq!(picked.len(), 2);
    for c in "upd".chars() {
        press(&mut ran, K::Text(c.to_string()));
    }
    press(&mut ran, K::Enter);
    let here = |ran: &Ran| ran.rt.state.mail.list().held().iter().filter_map(|r| if let inbox_api::Row::Thread(t) = r { Some(t.key.clone()) } else { None }).collect::<Vec<_>>();
    assert!(!ran.rt.state.mail.picking() && picked.iter().all(|k| !here(&ran).contains(k)), "{:?}", ran.rt.state.mail.notice());
    press(&mut ran, K::Text("z".into()));
    // (The engine puts them back, in its own time.)
    ran.wait(1.0);
    assert_eq!(here(&ran), before, "one Undo for both");
    assert!(matches!(ran.rt.state.mail.notice(), crate::mail::Notice::Shown { text, subject: None, .. } if text == "Back in Needs you: 2"), "{:?}", ran.rt.state.mail.notice());
}

/// One that's picked and moved isn't picked any more: the next key is for the row that's highlighted,
/// never for the one that left. V is there for mail of every account, and one letter short of a name
/// is that name.
#[test]
fn one_picked_and_moved_is_let_go() {
    let mut ran = Ran::new("box-move-one");
    ran.rt.on_key = Some(on_key);
    for key in ["j", "j", "x", "v"] {
        press(&mut ran, K::Text(key.into()));
    }
    let moved = ran.rt.state.mail.picked().first().cloned().expect("one picked");
    for c in "upd".chars() {
        press(&mut ran, K::Text(c.to_string()));
    }
    press(&mut ran, K::Enter);
    let m = &ran.rt.state.mail;
    assert!(!m.picking() && m.list().summary(&moved).is_none(), "{:?}", m.notice());
    let Some(crate::mail::Item::Thread(on)) = m.cursor() else { panic!("a row highlighted") };
    press(&mut ran, K::Text("#".into()));
    let m = &ran.rt.state.mail;
    assert!(on != moved && m.list().summary(&on).is_none(), "the highlighted one is deleted: {:?}", m.notice());

    let mut ran = Ran::new("box-move-any");
    ran.rt.on_key = Some(on_key);
    let n = ran.rt.state.mail.list().held().iter().filter(|r| matches!(r, inbox_api::Row::Thread(_))).count().min(8);
    for _ in 0..n {
        press(&mut ran, K::Text("j".into()));
        press(&mut ran, K::Text("v".into()));
        assert!(matches!(ran.rt.state.mail.overlay(), Overlay::Commands { .. }), "{:?}: {:?}", ran.rt.state.mail.cursor(), ran.rt.state.mail.notice());
        press(&mut ran, K::Escape);
    }
    assert_eq!(match_commands(&ran.rt.state.mail, "setting", 5).first().map(|m| m.command.label.as_str()), Some("Open settings"));
}
