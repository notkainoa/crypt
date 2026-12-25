//! New mail in a conversation that a search found. The results hold still while mail changes (Refresh
//! brings them up to date), but a row shows its own conversation as it is now: Done on a row that still
//! showed the old mail put the new one away with it, unseen.

use super::*;

/// Rows read in one go: what the engine gives at once (`SubmitMailBatch`'s preview).
const AT_ONCE: usize = 10;
/// Rows read again for a change that doesn't name its conversations, the ones on screen first.
const MOST: usize = 60;

/// How long the word of a result's change is taken for the person's own, made here just before.
const OWN: f64 = 2.0;

/// What search's rows have to catch up with.
#[derive(Clone, Debug, Default)]
pub(super) struct News {
    /// Changed, and not read again yet.
    due: Vec<Key>,
    /// Changed from here (starred, read as it was opened), and when.
    own: HashMap<Key, f64>,
    /// Those whose new mail came on their row a moment ago, and for how long it has been in sight
    /// since (`Mail::looked`).
    pub(super) came: HashMap<Key, f64>,
}

/// Whether `is`, the row read later, has mail that `was` doesn't show.
fn more(was: &Summary, is: &Summary) -> bool {
    is.facts.messages > was.facts.messages && is.facts.date >= was.facts.date
}

/// The row of a result as it is now. What was marked in the old mail's words isn't marked in the new.
fn renewed(hit: &mut inbox_api::SearchHit, row: Summary) {
    let m = std::mem::take(&mut hit.matches);
    let same = |a: &str, b: &str, ranges| if a == b { ranges } else { Vec::new() };
    hit.matches = inbox_api::Matches {
        subject: same(&hit.row.facts.subject, &row.facts.subject, m.subject),
        sender: same(&hit.row.facts.sender, &row.facts.sender, m.sender),
        participants: same(&hit.row.participants, &row.participants, m.participants),
        ..Default::default()
    };
    hit.row = row;
}

impl Mail {
    /// The engine said what changed: the results it may be about are read again.
    pub(super) fn found_changed(&mut self, c: &Changed) {
        let Some(f) = self.finder.as_mut().filter(|f| c.list && !f.hits.is_empty()) else { return };
        let seen = f.seen.clone();
        let near = |i: usize| if seen.contains(&i) { 0 } else { i.abs_diff(seen.start) + 1 };
        let named = !c.whole_account && !c.threads.is_empty();
        let mut hits: Vec<(usize, &Key)> = f.hits.iter().enumerate().map(|(i, h)| (near(i), &h.row.key)).filter(|(_, k)| if named { c.threads.contains(k) } else { c.accounts.is_empty() || c.accounts.contains(&k.account) }).collect();
        hits.sort_by_key(|(far, _)| *far);
        for (_, k) in hits.into_iter().take(MOST) {
            if !f.news.due.contains(k) {
                f.news.due.push(k.clone());
            }
        }
    }

    /// The next rows to read again.
    pub(super) fn found_news_request(&mut self) -> Option<Req> {
        if self.found_news_busy {
            return None;
        }
        let due = &self.finder.as_ref()?.news.due;
        if due.is_empty() {
            return None;
        }
        self.found_news_busy = true;
        Some(Req::FoundRows { keys: due.iter().take(AT_ONCE).cloned().collect() })
    }

    /// They came (`None`: they couldn't be read, and stay as they are).
    pub(super) fn found_news(&mut self, keys: &[Key], rows: Option<Vec<Summary>>) {
        self.found_news_busy = false;
        let Some(f) = &mut self.finder else { return };
        f.news.due.retain(|k| !keys.contains(k));
        for row in rows.unwrap_or_default() {
            let Some(hit) = f.hits.iter_mut().find(|h| h.row.key == row.key).filter(|h| more(&h.row, &row)) else { continue };
            if row.facts.unread {
                f.news.came.insert(row.key.clone(), 0.0);
            }
            renewed(hit, row);
            self.revs.list += 1;
        }
    }

    /// Whether a result has new mail the person can't have seen on its row: it isn't there yet, or came
    /// a moment ago. `None`: no result of a search on screen.
    pub(super) fn found_unseen(&self, key: &Key) -> Option<bool> {
        let f = self.finder.as_ref().filter(|f| !f.query.trim().is_empty() && f.hits.iter().any(|h| h.row.key == *key))?;
        let just = f.news.came.contains_key(key);
        let own = f.news.own.get(key).is_some_and(|at| self.last_now - at < OWN);
        Some(just || (!own && f.news.due.contains(key)))
    }
}

impl News {
    pub(super) fn made_here(&mut self, key: &Key, now: f64) {
        self.own.insert(key.clone(), now);
    }
    /// The same words were searched again: `is` takes the place of `was`.
    pub(super) fn searched_again(&mut self, was: &[inbox_api::SearchHit], is: &[inbox_api::SearchHit]) {
        self.due.clear();
        self.came.extend(is.iter().filter(|h| h.row.facts.unread && was.iter().any(|w| w.row.key == h.row.key && more(&w.row, &h.row))).map(|h| (h.row.key.clone(), 0.0)));
    }
}
