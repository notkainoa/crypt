//! The promise rules against 240 made-up sent messages, labelled by someone who hadn't seen the
//! rules (tests/data/promises.jsonl). Odd ids are for working on the rules: their mistakes are
//! printed. Even ids are held out: only their score is, so the rules can't be fitted to them.
//!
//! `cargo test -p inbox-core --test promise_corpus -- --nocapture` prints both.

use inbox_core::promise::promises;
use inbox_core::time::days_from_civil;
use serde::Deserialize;

#[derive(Deserialize)]
struct Item {
    id: String,
    body: String,
    sent: String,
    promises: Vec<Labelled>,
}
#[derive(Deserialize)]
struct Labelled {
    quote: String,
    due: Option<String>,
}

#[derive(Default)]
struct Score {
    found: usize,
    missed: usize,
    wrong: usize,
    days_right: usize,
}
impl Score {
    fn precision(&self) -> f64 {
        self.found as f64 / (self.found + self.wrong).max(1) as f64
    }
    fn recall(&self) -> f64 {
        self.found as f64 / (self.found + self.missed).max(1) as f64
    }
    fn days(&self) -> f64 {
        self.days_right as f64 / self.found.max(1) as f64
    }
}

fn day(s: &str) -> i64 {
    let n: Vec<i64> = s[..10].split('-').map(|p| p.parse().expect("a date")).collect();
    days_from_civil(n[0], n[1] as u32, n[2] as u32)
}
fn letters(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}
/// Whether two quotes are of one promise: one holds the other's words, or enough of them.
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (letters(a.trim_end_matches('…')), letters(b));
    a.contains(&b) || b.contains(&a)
}

#[test]
fn the_rules_hold_on_mail_they_were_not_written_for() {
    let items: Vec<Item> = include_str!("data/promises.jsonl").lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).expect("a line")).collect();
    assert_eq!(items.len(), 240);
    let (mut open, mut held) = (Score::default(), Score::default());
    for it in &items {
        let odd = it.id[1..].parse::<u32>().expect("an id") % 2 == 1;
        let s = if odd { &mut open } else { &mut held };
        let mut got = promises(&it.body, day(&it.sent));
        for want in &it.promises {
            match got.iter().position(|g| same(&g.quote, &want.quote)) {
                Some(i) => {
                    let g = got.remove(i);
                    s.found += 1;
                    if g.due == want.due.as_deref().map(day) {
                        s.days_right += 1;
                    } else if odd {
                        println!("{} day: {:?} for {:?} ({:?}), sent {}", it.id, g.due.map(|d| d - day(&it.sent)), want.due, g.quote, it.sent);
                    }
                }
                None => {
                    s.missed += 1;
                    if odd {
                        println!("{} missed: {:?}", it.id, want.quote);
                    }
                }
            }
        }
        s.wrong += got.len();
        if odd {
            for g in got {
                println!("{} wrong: {:?}", it.id, g.quote);
            }
        }
    }
    for (name, s) in [("open", &open), ("held out", &held)] {
        println!("{name}: precision {:.3}, recall {:.3}, right day {:.3} ({} found, {} missed, {} wrong)", s.precision(), s.recall(), s.days(), s.found, s.missed, s.wrong);
    }
    assert!(held.precision() >= 0.9, "being told you owe something you don't is the worse mistake");
    assert!(held.recall() >= 0.7);
    assert!(held.days() >= 0.9);
}
