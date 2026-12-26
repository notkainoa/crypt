use inbox_core::KeymapPreset;

use super::play::Move;
use super::*;

const FRAME: f64 = 1.0 / 60.0;

fn letter(n: usize, place: SidebarBucket) -> Letter {
    Letter { key: Key::new("a", format!("t{n}")), who: format!("Sender {n}"), subject: "Hello".to_owned(), place }
}

/// A stage with `n` conversations read, a quarter in each place.
fn stage(n: usize) -> Setup {
    let mut x = Setup::new(0.0);
    for (p, place) in SidebarBucket::ALL.into_iter().enumerate() {
        x.take(p, 100 * (p + 1), (0..n).filter(|i| i % 4 == p).map(|i| letter(i, place)));
    }
    x
}

fn run(x: &mut Setup, secs: f64) {
    let until = x.now + secs;
    while x.now < until {
        x.step(x.now + FRAME);
        x.game.tick(x.now);
    }
}

#[test]
fn the_deck_is_never_deeper_than_it_shows_and_mail_keeps_coming() {
    let mut x = stage(12);
    let mut tops = HashSet::new();
    for _ in 0..20 {
        run(&mut x, 1.0);
        let deck: Vec<&Card> = x.cards.iter().filter(|c| c.phase == Phase::Pile).collect();
        assert!(deck.len() <= DECK);
        tops.extend(deck.last().map(|c| c.letter.key.clone()));
        // What's not on the deck waits for its turn again: no conversation is lost or doubled.
        let under = x.cards.iter().filter(|c| matches!(c.phase, Phase::Under(_))).count();
        assert_eq!(x.cards.len() - under + x.waiting.len(), 12);
    }
    assert_eq!(tops.len(), 12, "each comes to the top in turn");
}

#[test]
fn a_conversation_read_twice_is_one_card() {
    let mut x = stage(8);
    x.take(0, 100, [letter(0, SidebarBucket::Newsletters)].into_iter());
    assert_eq!(x.waiting.len(), 8);
    // What was learned of it since is what's shown.
    assert_eq!(x.waiting.iter().find(|l| l.key.id == "t0").map(|l| l.place), Some(SidebarBucket::Newsletters));
}

#[test]
fn a_thrown_card_flies_and_comes_back() {
    let mut x = stage(1);
    run(&mut x, 2.0);
    let home = x.cards[0].body.now;
    assert!(home.far(COMING) < 1.0);
    assert!(x.grab([home.x, home.y]));
    for n in 1..=12 {
        x.pointer = Some([home.x + n as f32 * 14.0, home.y - n as f32 * 9.0]);
        x.step(x.now + FRAME);
    }
    x.let_go();
    let thrown = x.cards[0].body;
    assert!(thrown.speed.x > 100.0 && thrown.speed.y < -50.0, "{:?}", thrown.speed);
    run(&mut x, 0.05);
    assert!(x.cards[0].body.now.x > thrown.now.x, "it goes on the way it was thrown");
    x.pointer = None;
    run(&mut x, 4.0);
    assert!(x.cards[0].body.now.far(home) < 3.0);
}

#[test]
fn nothing_is_sorted_until_something_is_chosen_to_sort_it() {
    let mut x = stage(40);
    run(&mut x, 1.0);
    x.enter(Act::Sort, x.now);
    run(&mut x, 5.0);
    assert_eq!(x.sorted, 0);
    assert_eq!((0..4).map(|n| x.count(n)).sum::<usize>(), 0);
}

#[test]
fn every_card_lands_in_its_place_and_the_counts_end_on_the_engines() {
    // Fewer than the stage shows, and more.
    for many in [16, 60] {
        let mut x = stage(many);
        run(&mut x, 1.0);
        x.enter(Act::Sort, x.now);
        x.brain = Brain::On(None, x.now);
        run(&mut x, 45.0);
        assert_eq!(x.sorted, many.min(SHOWN));
        assert!(x.shown_all() && x.cards.is_empty());
        assert_eq!(x.places.iter().map(|p| p.landed).sum::<usize>(), many.min(SHOWN));
        for n in 0..4 {
            assert_eq!(x.count(n), 100 * (n + 1));
        }
        // Then the AI stands where the mail was read, out of nothing's way.
        assert!(x.plug.now.far(GATE) < 1.0);
    }
}

#[test]
fn one_message_is_read_at_a_time() {
    let mut x = stage(40);
    x.enter(Act::Sort, 0.0);
    x.brain = Brain::On(None, 0.0);
    for _ in 0..600 {
        run(&mut x, FRAME);
        assert!(x.cards.iter().filter(|c| matches!(c.phase, Phase::Gate(_))).count() <= 1);
        assert!(x.cards.len() <= DECK + 2);
    }
}

#[test]
fn mail_on_the_deck_comes_back_after_a_page_without_it() {
    let mut x = stage(10);
    run(&mut x, 3.0);
    x.enter(Act::Sort, x.now);
    run(&mut x, 1.0);
    assert!(x.cards.is_empty(), "an AI is being picked: nothing else is on the page");
    assert_eq!(x.waiting.len(), 10);
}

#[test]
fn practice_mail_ends_at_zero_and_a_star_keeps_the_message() {
    use super::play::DECK;
    let mut x = Setup::new(0.0);
    x.enter(Act::Play, 0.0);
    run(&mut x, 1.0);
    x.game.play(Move::Star, x.now);
    assert_eq!(x.game.left(), DECK.len());
    assert_eq!(x.game.hint(), Some(DECK[0].hint));
    for (n, m) in [Move::Done, Move::Later, Move::Delete].into_iter().cycle().take(DECK.len()).enumerate() {
        assert_eq!(x.game.left(), DECK.len() - n);
        x.game.play(m, x.now);
        run(&mut x, 0.4);
    }
    assert!(x.game.over());
    let secs = x.game.secs();
    // A key after the end changes nothing.
    x.game.play(Move::Done, x.now);
    assert_eq!((x.game.left(), x.game.secs()), (0, secs));
    run(&mut x, 2.0);
    assert!(x.game.leaving.is_empty());
}

#[test]
fn reduce_motion_lands_everything_at_once() {
    let mut x = stage(30);
    x.still = true;
    run(&mut x, 2.0);
    assert!(x.cards.iter().all(|c| c.body.now == c.body.home));
    x.enter(Act::Play, x.now);
    x.game.play(Move::Delete, x.now);
    run(&mut x, 0.1);
    assert!(x.game.leaving.is_empty());
    assert!(x.game.bodies[1..].iter().all(|b| b.now == b.home));
}

#[test]
fn the_practice_keys_are_the_apps_own_in_every_preset() {
    let commands = inbox_core::keybindings::KeybindingsConfig::default();
    for preset in KeymapPreset::ALL {
        let config = inbox_core::keybindings::KeybindingsConfig { preset, ..commands.clone() };
        let first: Vec<_> = Move::ALL.iter().map(|m| config.keys_for(m.command()).first().cloned()).collect();
        for (n, key) in first.iter().enumerate() {
            assert!(key.is_some(), "{preset:?} has no key for {}", Move::ALL[n].name());
            assert!(!first[..n].contains(key), "{preset:?} has one key for two of them");
        }
    }
}

#[test]
fn everything_stands_on_the_stage() {
    for n in 0..4 {
        let t = tray(n);
        assert!(t.x + TRAY.0 / 2.0 <= STAGE.0 && t.x - TRAY.0 / 2.0 > GATE.x + CARD.0 / 2.0);
    }
    let (first, last) = (view::tile(0, 6), view::tile(5, 6));
    assert!(first.x > 90.0 && last.x < STAGE.0 - 90.0);
    assert!(first.y > SOCKET.y + 46.0 + 27.0, "the tiles are under the socket");
}
