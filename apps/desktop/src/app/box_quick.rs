//! Keys that come before the window has drawn what the last one did, as a quick hand or a busy
//! computer sends them: they're for what was just opened or typed, never for the mail behind it.

use super::questions::Ran;
use super::*;
use rune::Key as K;

/// A key with no frame after it.
fn quick(ran: &mut Ran, key: K) {
    let cmd = matches!(key, K::Command(_));
    ran.rt.key(KeyEvent { key, mods: rune::Mods { cmd, ..rune::Mods::default() } });
}

fn press(ran: &mut Ran, key: K) {
    quick(ran, key);
    ran.frames();
}

fn letters(ran: &mut Ran, words: &str, each: fn(&mut Ran, K)) {
    for c in words.chars() {
        each(ran, K::Text(c.to_string()));
    }
}

/// The first mail highlighted.
fn begin(name: &str) -> Ran {
    let mut ran = Ran::new(name);
    ran.rt.on_key = Some(on_key);
    press(&mut ran, K::Text("j".into()));
    ran
}

/// What a key of the box's must leave as it is: how much mail there is, what's open and what's picked.
fn behind(ran: &Ran) -> (usize, Option<Key>, bool) {
    let m = &ran.rt.state.mail;
    (m.list().total(), m.open_key().cloned(), m.picking())
}

fn in_box(ran: &mut Ran, words: &str) {
    press(ran, K::Command('k'));
    letters(ran, words, quick);
    ran.frames();
}

/// The first command the box has for its words.
fn first(ran: &Ran) -> Event {
    let m = &ran.rt.state.mail;
    crate::parts::commands::match_commands(m, &ran.rt.state.unified_search.text, 5).into_iter().next().expect("a command").command.event
}

fn rows(ran: &Ran) -> Vec<Key> {
    ran.rt.state.mail.list().items().into_iter().filter_map(|i| if let crate::mail::Item::Thread(k) = i { Some(k) } else { None }).collect()
}

fn gone_is_said(ran: &Ran) -> bool {
    matches!(ran.rt.state.mail.notice(), crate::mail::Notice::Shown { text, .. } if text == crate::words::TARGET_GONE)
}

/// Rune draws what a key did before it gives the next one out, and the box is there at its full size
/// from its first frame (only clipped as it slides in), so it has the keys by then: over the list, over
/// an open mail, in a window it fills, and caught as it closes.
#[test]
fn a_key_right_after_the_box_opens_is_the_boxs() {
    let mut wrong = Vec::new();
    for place in ["list", "mail", "narrow", "closing"] {
        let mut ran = begin(&format!("quick-{place}"));
        match place {
            "mail" => press(&mut ran, K::Enter),
            "narrow" => {
                ran.rt.set_viewport((620.0, 900.0), 1.0);
                ran.frames();
            }
            _ => {}
        }
        for opener in ['k', 'l'] {
            for key in [K::Backspace, K::Delete, K::Enter] {
                if place == "closing" {
                    press(&mut ran, K::Command(opener));
                    quick(&mut ran, K::Escape);
                }
                let was = behind(&ran);
                quick(&mut ran, K::Command(opener));
                quick(&mut ran, key.clone());
                ran.frames();
                if !ran.rt.state.mail.unified_chat.open || behind(&ran) != was {
                    wrong.push(format!("{place}, {opener}, {key:?}: {was:?}, then {:?}, {:?}", behind(&ran), ran.rt.state.mail.notice()));
                }
                press(&mut ran, K::Escape);
                press(&mut ran, K::Escape);
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_word_typed_and_mended_before_the_box_is_drawn_stays_in_it() {
    let mut ran = begin("quick-mend");
    let was = behind(&ran);
    quick(&mut ran, K::Command('k'));
    letters(&mut ran, "invx", quick);
    quick(&mut ran, K::Backspace);
    ran.frames();
    assert_eq!((behind(&ran), ran.rt.state.unified_search.text.as_str()), (was, "inv"));
}

/// "delete" typed, thought better of, "settings" over it and Return at once.
#[test]
fn return_never_runs_what_the_words_before_found() {
    let mut ran = begin("quick-other");
    let was = behind(&ran);
    in_box(&mut ran, "delete");
    quick(&mut ran, K::Command('a'));
    letters(&mut ran, "settings", quick);
    quick(&mut ran, K::Enter);
    ran.frames();
    assert_eq!((behind(&ran), ran.rt.state.mail.overlay()), (was, &Overlay::Settings));
}

/// After ">" there are commands alone: with none found, nothing is highlighted and Return runs nothing.
#[test]
fn return_does_nothing_where_nothing_is_highlighted() {
    let mut ran = begin("box-none");
    in_box(&mut ran, ">zzzz");
    press(&mut ran, K::Enter);
    assert!(ran.rt.state.mail.finder().is_none(), "looked for {:?}", ran.rt.state.find.text);
    assert_eq!(ran.rt.state.unified_search.text, ">zzzz");
}

/// Accept tells whoever invited: from the box it's asked about first, as from the command menu.
#[test]
fn an_invitations_answer_is_asked_about_from_the_box_too() {
    let mut ran = begin("box-accept");
    let is_accept = |m: &Mail| crate::parts::commands::match_commands(m, "accept", 5).first().is_some_and(|c| matches!(&c.command.event, Event::RunRowAction { action, .. } if action.kind.answered().is_some()));
    let found = rows(&ran).into_iter().any(|key| {
        ran.rt.state.step(Event::Point(crate::mail::Item::Thread(key)));
        ran.frames();
        is_accept(&ran.rt.state.mail)
    });
    assert!(found, "no invitation in the list");
    in_box(&mut ran, "accept");
    press(&mut ran, K::Enter);
    let menu = ran.rt.popup_menu().expect("a question first");
    assert!(menu.find("ask").is_some() && menu.find("yes").is_some());
}

/// A move from the box is for what's picked, not for the mail the keys went on to.
#[test]
fn a_move_from_the_box_takes_the_picked_mail() {
    let mut ran = begin("box-picks");
    press(&mut ran, K::Text("x".into()));
    let picked = ran.rt.state.mail.picked().to_vec();
    let on = loop {
        press(&mut ran, K::Text("j".into()));
        match ran.rt.state.mail.cursor() {
            Some(crate::mail::Item::Thread(k)) if !picked.contains(&k) => break k,
            _ => {}
        }
    };
    in_box(&mut ran, "move to receipts");
    assert!(matches!(first(&ran), Event::MoveTriage { .. }), "{:?}", first(&ran));
    press(&mut ran, K::Enter);
    let left = rows(&ran);
    assert!(picked.len() == 1 && !left.contains(&picked[0]) && left.contains(&on), "picked {picked:?}, on {on:?}, left {left:?}");
}

/// The mail the box was opened over left meanwhile, on the phone say: its neighbour isn't deleted for it.
#[test]
fn a_command_from_the_box_never_takes_the_neighbour() {
    let mut ran = begin("box-neighbour");
    let n = rows(&ran).len();
    let Some(crate::mail::Item::Thread(key)) = ran.rt.state.mail.cursor() else { panic!("no mail highlighted") };
    in_box(&mut ran, "delete");
    assert!(matches!(first(&ran), Event::Delete), "{:?}", first(&ran));
    ran.rt.state.step(Event::ArchiveItem(crate::mail::Item::Thread(key.clone())));
    ran.frames();
    // (Marked done here, it takes the keys to the list, which mail leaving by itself doesn't.)
    ran.rt.state.unified_search.focused = true;
    ran.rt.update(|_, tx| tx.focus(crate::parts::unified_sidebar::SEARCH_INPUT_KEY, false));
    ran.frames();
    let mut on = None;
    ran.rt.update(|_, tx| on = tx.focused().map(str::to_owned));
    assert!(on.as_deref().is_some_and(|k| k.ends_with(crate::parts::unified_sidebar::SEARCH_INPUT_KEY)), "{on:?}");
    assert!(!rows(&ran).contains(&key) && matches!(first(&ran), Event::Delete), "{:?}", first(&ran));
    press(&mut ran, K::Enter);
    let left = rows(&ran);
    assert!(!left.contains(&key) && left.len() == n - 1 && gone_is_said(&ran), "{} of {n} left, {:?}", left.len(), ran.rt.state.mail.notice());
    // Meant all the same: the next press is for the one highlighted now.
    press(&mut ran, K::Enter);
    assert_eq!(rows(&ran).len(), n - 2);
}

/// The box finds what the search place finds, and counts what it shows: who a mail is with, and what only
/// its summary says. Signs alone are no words.
#[test]
fn the_box_finds_and_counts_as_search_does() {
    let mut ran = begin("box-finds");
    for (words, some) in [("with:stratus", true), ("Haneda K9M4TX", true), ("$", false), ("\"is: urgent\"", false)] {
        in_box(&mut ran, words);
        ran.frames();
        let (asked, page) = ran.rt.state.mail.ai.search.as_ref().expect("an answer");
        assert_eq!(asked, words);
        assert_eq!((page.hits.is_empty(), page.total), (!some, page.hits.len()), "{words}");
        press(&mut ran, K::Escape);
        press(&mut ran, K::Escape);
    }
}
