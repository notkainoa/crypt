//! What a reply is written from: a conversation's messages, and a few messages the person sent
//! as examples of how they write. Reads only; nothing here reaches the network.
use crate::{Error, Result, Store};
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeSet;

/// One message of a conversation as a draft is written from it.
#[derive(Clone, Debug, PartialEq)]
pub struct Said {
    pub from_name: String,
    pub from_address: String,
    /// Sent by the person (from one of the account's own addresses).
    pub own: bool,
    pub at_ms: i64,
    /// Its own words: quoted text and a signature cut (own_words), capped.
    pub text: String,
}
/// What a reply is written from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    /// The conversation's subject (empty without one).
    pub subject: String,
    /// The person: the name they send as, and the account's address.
    pub me_name: String,
    pub me_address: String,
    /// Oldest first, the message replied to last.
    pub messages: Vec<Said>,
    /// The other people on the message replied to (lowercased addresses): its From, then To,
    /// then Cc, never the person's own, each once.
    pub correspondents: Vec<String>,
}
/// A message the person sent, as an example of how they write.
#[derive(Clone, Debug, PartialEq)]
pub struct Example {
    pub to_name: String,
    pub to_address: String,
    pub subject: String,
    pub text: String,
}
/// A style example's row, before its text and first recipient are read.
struct Candidate {
    entry: String,
    subject: String,
    preview: String,
}
/// The bytes a message's own words keep, all a context's together, and one example's.
const SAID_BYTES: usize = 4_000;
const CONTEXT_BYTES: usize = 16_000;
const EXAMPLE_BYTES: usize = 1_500;
/// The messages a context keeps, and the rows one style_examples step reads.
const CONTEXT_MESSAGES: usize = 8;
const STEP_ROWS: usize = 400;
/// The words too common to say what a message is about.
const COMMON: [&str; 24] = [
    "that", "this", "with", "from", "have", "your", "about", "would", "there", "their", "what",
    "when", "will", "just", "they", "them", "were", "been", "into", "than", "then", "also",
    "here", "some",
];
/// SQL: a message's cached text: its first part that isn't a file, the plain one first.
const BODY: &str = "(SELECT p.readable FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NULL AND p.readable IS NOT NULL ORDER BY p.mime='text/plain' DESC,p.id LIMIT 1)";
impl Store {
    /// What a reply to the conversation's message is written from: its messages oldest first, the
    /// person it is from and the others on it. Without a conversation, the person alone.
    pub fn writing_context(
        &self,
        a: &str,
        conversation: Option<&str>,
        message: Option<&str>,
    ) -> Result<Context> {
        let own: Vec<String> = self.own_addresses(a)?
            .into_iter()
            .map(|v| v.trim().to_lowercase())
            .filter(|v| !v.is_empty())
            .collect();
        let me_address = self
            .db
            .prepare_cached("SELECT endpoint FROM accounts WHERE id=?1")?
            .query_row([a], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| own.first().cloned())
            .unwrap_or_default();
        let mine = json_list(&own)?;
        // Not from Spam or Trash: mail made to look sent from the person's own address names them
        // as whoever wrote it.
        let me_name = match self
            .db
            .prepare_cached(&format!("SELECT e.author FROM entries e WHERE e.a=?1 AND e.author<>'' AND e.endpoint IS NOT NULL AND lower(e.endpoint) IN (SELECT lower(value) FROM json_each(?2)) AND NOT {} ORDER BY e.date_ms DESC,e.id DESC LIMIT 1", crate::projection::put_away(&self.db, "e")?))?
            .query_row(params![a, mine], |r| r.get::<_, String>(0))
            .optional()?
        {
            Some(name) => name,
            None => self
                .identities(a)?
                .into_iter()
                .find(|i| i.address.eq_ignore_ascii_case(&me_address))
                .map(|i| i.name)
                .unwrap_or_default(),
        };
        let Some(c) = conversation else {
            return Ok(Context {
                me_name,
                me_address,
                ..Context::default()
            });
        };
        // The message replied to: everything up to it, as if there were no bound when it is gone.
        let anchor: Option<(i64, String)> = match message {
            Some(m) => self
                .db
                .prepare_cached("SELECT date_ms,id FROM entries WHERE a=?1 AND conversation=?2 AND id=?3")?
                .query_row(params![a, c, m], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?,
            None => None,
        };
        // Not from Trash or Spam either (`mail_page_tail` says why, and when what others wrote there is
        // read all the same): the message replied to is, wherever it is.
        let sql = format!(
            "SELECT e.id,coalesce(e.author,''),e.endpoint,e.date_ms,coalesce({BODY},e.preview)
     FROM entries e
     WHERE e.a=?1 AND e.conversation=?2 AND (?3 IS NULL OR (e.date_ms,e.id)<=(?3,?4)) AND NOT {unsent}
       AND (NOT {away} OR (lower(trim(coalesce(e.endpoint,''))) NOT IN (SELECT value FROM json_each(?5))
         AND (e.id IS ?4 OR NOT EXISTS(SELECT 1 FROM entries o WHERE o.a=e.a AND o.conversation=e.conversation AND NOT {other_unsent} AND NOT {other_away}))))
     ORDER BY e.date_ms DESC,e.id DESC LIMIT {CONTEXT_MESSAGES}",
            unsent = crate::projection::unsent(&self.db, "e")?,
            away = crate::projection::put_away(&self.db, "e")?,
            other_unsent = crate::projection::unsent(&self.db, "o")?,
            other_away = crate::projection::put_away(&self.db, "o")?,
        );
        let rows = self
            .db
            .prepare(&sql)?
            .query_map(
                params![
                    a,
                    c,
                    anchor.as_ref().map(|v| v.0),
                    anchor.as_ref().map(|v| v.1.as_str()),
                    mine
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let newest = rows.first().map(|r| r.0.clone());
        let mut messages: Vec<Said> = rows
            .into_iter()
            .rev()
            .map(|(_, from_name, from_address, at_ms, body)| {
                let from_address = from_address.unwrap_or_default();
                Said {
                    own: own.contains(&from_address.trim().to_lowercase()),
                    from_name,
                    from_address,
                    at_ms,
                    text: capped(&own_words(&body), SAID_BYTES),
                }
            })
            .collect();
        while messages.len() > 1
            && messages.iter().map(|m| m.text.len()).sum::<usize>() > CONTEXT_BYTES
        {
            messages.remove(0);
        }
        let subject = match &newest {
            Some(id) => self
                .db
                .prepare_cached("SELECT subject FROM compose_headers WHERE a=?1 AND entry=?2")?
                .query_row(params![a, id], |r| r.get::<_, String>(0))
                .optional()?,
            // Nothing but drafts: what the conversation is called may be one's subject.
            None => Some(String::new()),
        };
        let subject = match subject {
            Some(v) => v,
            None => self
                .db
                .prepare_cached("SELECT title FROM conversations WHERE a=?1 AND id=?2")?
                .query_row(params![a, c], |r| r.get::<_, String>(0))
                .optional()?
                .unwrap_or_default(),
        };
        let mut correspondents: Vec<String> = Vec::new();
        if let Some(last) = messages.last() {
            let mut add = |v: &str| {
                let v = v.trim().to_lowercase();
                if !v.is_empty() && !own.contains(&v) && !correspondents.contains(&v) {
                    correspondents.push(v);
                }
            };
            if !last.own {
                add(&last.from_address);
            }
            for role in ["to", "cc"] {
                let mut st = self.db.prepare_cached("SELECT endpoint FROM recipients WHERE a=?1 AND entry=?2 AND role=?3 AND endpoint IS NOT NULL ORDER BY ordinal")?;
                let rows = st.query_map(params![a, newest.as_deref(), role], |r| {
                    r.get::<_, String>(0)
                })?;
                for v in rows {
                    add(&v?);
                }
            }
        }
        Ok(Context {
            subject,
            me_name,
            me_address,
            messages,
            correspondents,
        })
    }
    /// The newest messages the person sent as examples of how they write: to these people first,
    /// then ones about the same words, then replies, then any other.
    pub fn style_examples(
        &self,
        a: &str,
        to: &[String],
        words: &str,
        except: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Example>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let own: Vec<String> = self.own_addresses(a)?
            .into_iter()
            .map(|v| v.trim().to_lowercase())
            .filter(|v| !v.is_empty())
            .collect();
        let mine = json_list(&own)?;
        let theirs = json_list(to)?;
        // A Sent collection's messages come from its index; without one the account's own
        // addresses on every message find them.
        let sent = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM collections WHERE a=?1 AND role='sent')",
            [a],
            |r| r.get::<_, bool>(0),
        )?;
        // The step's own parameter: ?3 with a Sent collection, else ?4 after its own addresses.
        let step = if sent { "?3" } else { "?4" };
        let mut seen = BTreeSet::new();
        let mut examples = Vec::new();
        // To someone being written to, newest first.
        if !to.is_empty() {
            let sql = candidates(
                &self.db,
                sent,
                false,
                &format!("AND EXISTS(SELECT 1 FROM recipients r WHERE (r.a,r.entry)=(e.a,e.id) AND r.endpoint IS NOT NULL AND lower(r.endpoint) IN (SELECT lower(value) FROM json_each({step})))"),
                "e.date_ms DESC,e.id DESC",
            )?;
            let rows = self.step_rows(&sql, sent, a, &mine, except, Some(theirs.as_str()))?;
            self.keep_examples(a, rows, limit, &mut seen, &mut examples)?;
        }
        // Like this one: its words, ranked (a nicety: never an error), when there's room left.
        if examples.len() < limit
            && let Some(expr) = search_expr(words)
            && self
                .db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='mail_fts')",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap_or(false)
        {
            let sql = format!(
                "WITH hit AS MATERIALIZED (SELECT rowid,bm25(mail_fts,40.0,8.0,30.0,1.0) r FROM mail_fts WHERE mail_fts MATCH {step} ORDER BY r LIMIT 200) {}",
                candidates(&self.db, sent, true, "", "hit.r")?
            );
            if let Ok(rows) = self.step_rows(&sql, sent, a, &mine, except, Some(expr.as_str())) {
                self.keep_examples(a, rows, limit, &mut seen, &mut examples)?;
            }
        }
        // Replies, then any: the newest of the rest.
        if examples.len() < limit {
            let sql = candidates(
                &self.db,
                sent,
                false,
                "",
                "(lower(coalesce(h.subject,c.title,'')) LIKE 're:%' OR EXISTS(SELECT 1 FROM entries o WHERE o.a=e.a AND o.conversation=e.conversation AND o.row_id<>e.row_id)) DESC,e.date_ms DESC,e.id DESC",
            )?;
            let rows = self.step_rows(&sql, sent, a, &mine, except, None)?;
            self.keep_examples(a, rows, limit, &mut seen, &mut examples)?;
        }
        Ok(examples)
    }
    /// The newest message of the conversation, when it asks the person something a few words could
    /// settle: someone else's, addressed To one of the account's own addresses, not from a program or
    /// a list, with a '?' in its own words and at most 1,500 characters of them. Its entry id.
    pub fn invites_reply(&self, a: &str, conversation: &str) -> Result<Option<String>> {
        let own: Vec<String> = self
            .own_addresses(a)?
            .into_iter()
            .map(|v| v.trim().to_lowercase())
            .filter(|v| !v.is_empty())
            .collect();
        let sql = format!(
            "SELECT e.id,e.endpoint,coalesce({BODY},e.preview)
     FROM entries e
     WHERE e.a=?1 AND e.conversation=?2 AND NOT {unsent}
       AND NOT ({away} AND lower(trim(coalesce(e.endpoint,''))) IN (SELECT value FROM json_each(?3)))
     ORDER BY e.date_ms DESC,e.id DESC LIMIT 1",
            unsent = crate::projection::unsent(&self.db, "e")?,
            away = crate::projection::put_away(&self.db, "e")?,
        );
        let mine = json_list(&own)?;
        let Some((entry, from, text)) = self
            .db
            .prepare(&sql)?
            .query_row(params![a, conversation, mine], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .optional()?
        else {
            return Ok(None);
        };
        if from
            .as_deref()
            .is_some_and(|v| own.contains(&v.trim().to_lowercase()))
        {
            return Ok(None);
        }
        // Nothing offered for mail in Spam or Trash: a reply there is one not to make.
        let put_away: bool = self
            .db
            .prepare_cached(&format!("SELECT {} FROM entries e WHERE e.a=?1 AND e.id=?2", crate::projection::put_away(&self.db, "e")?))?
            .query_row(params![a, &entry], |r| r.get(0))?;
        if put_away {
            return Ok(None);
        }
        let addressed: bool = self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM recipients WHERE a=?1 AND entry=?2 AND role='to' AND endpoint IS NOT NULL AND lower(endpoint) IN (SELECT lower(value) FROM json_each(?3)))")?
            .query_row(params![a, &entry, mine], |r| r.get(0))?;
        if !addressed {
            return Ok(None);
        }
        if crate::projection::automated(&self.db, a, &entry, &from)?.is_some() {
            return Ok(None);
        }
        let bits: Option<i64> = self
            .db
            .prepare_cached("SELECT bits FROM mail_signals WHERE a=?1 AND entry=?2")?
            .query_row(params![a, &entry], |r| r.get(0))
            .optional()?;
        if bits.is_some_and(|v| inbox_source::Signals::from_bits(v).unsubscribe) {
            return Ok(None);
        }
        let text = own_words(&text);
        let length = text.chars().count();
        if !(2..=1_500).contains(&length) || !text.contains('?') {
            return Ok(None);
        }
        Ok(Some(entry))
    }
    /// One style_examples step's rows: ?1 the account, ?2 the conversation left out, then its own
    /// addresses (only without a Sent collection) and the step's own.
    fn step_rows(
        &self,
        sql: &str,
        sent: bool,
        a: &str,
        mine: &str,
        except: Option<&str>,
        step: Option<&str>,
    ) -> Result<Vec<Candidate>> {
        use rusqlite::types::Value;
        let mut args = vec![
            Value::Text(a.to_string()),
            except.map_or(Value::Null, |v| Value::Text(v.to_string())),
        ];
        if !sent {
            args.push(Value::Text(mine.to_string()));
        }
        if let Some(step) = step {
            args.push(Value::Text(step.to_string()));
        }
        Ok(self
            .db
            .prepare(sql)?
            .query_map(rusqlite::params_from_iter(args.iter()), candidate)?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
    /// Keep what these rows give as examples: each entry once, its own words at least 20
    /// characters, at most `limit` in all.
    fn keep_examples(
        &self,
        a: &str,
        rows: Vec<Candidate>,
        limit: usize,
        seen: &mut BTreeSet<String>,
        examples: &mut Vec<Example>,
    ) -> Result<()> {
        for c in rows {
            if examples.len() >= limit {
                break;
            }
            if !seen.insert(c.entry.clone()) {
                continue;
            }
            // Its text, read for the rows looked at here alone: a step's query reads no bodies.
            let body: Option<String> = self
                .db
                .prepare_cached("SELECT substr(readable,1,20000) FROM parts WHERE a=?1 AND entry=?2 AND filename IS NULL AND readable IS NOT NULL ORDER BY mime='text/plain' DESC,id LIMIT 1")?
                .query_row(params![a, &c.entry], |r| r.get(0))
                .optional()?;
            // No body here yet (they are kept as messages are opened): the preview in its place,
            // cut where a quoted original starts in it.
            let text = match body.filter(|b| !b.trim().is_empty()) {
                Some(body) => own_words(&body),
                None => preview_words(&c.preview),
            };
            if text.chars().count() < 20 {
                continue;
            }
            let (to_name, to_address): (String, Option<String>) = self
                .db
                .prepare_cached("SELECT name,endpoint FROM recipients WHERE a=?1 AND entry=?2 AND role='to' ORDER BY ordinal LIMIT 1")?
                .query_row(params![a, &c.entry], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
                .unwrap_or_default();
            examples.push(Example {
                to_name,
                to_address: to_address.unwrap_or_default(),
                subject: c.subject,
                text: capped(&text, EXAMPLE_BYTES),
            });
        }
        Ok(())
    }
}
/// A message's own words: `text` without the quoted original under it and without its signature.
pub fn own_words(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    let mut end = lines.len();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        let attribution = (t.starts_with("On ") && t.ends_with("wrote:"))
            || (t.starts_with("On ")
                && lines
                    .get(i + 1)
                    .is_some_and(|l| l.trim().ends_with("wrote:")));
        let outlook = t.starts_with("From: ")
            && lines.iter().skip(i + 1).take(3).any(|l| {
                let l = l.trim();
                l.starts_with("Sent: ") || l.starts_with("Date: ")
            });
        if attribution
            || t.eq_ignore_ascii_case("-----Original Message-----")
            || (t.len() >= 10 && t.chars().all(|c| c == '_'))
            || outlook
        {
            end = i;
            break;
        }
    }
    let mut lines = &lines[..end];
    while let Some(last) = lines.last() {
        if last.starts_with('>') || last.trim().is_empty() {
            lines = &lines[..lines.len() - 1];
        } else {
            break;
        }
    }
    let lines = lines
        .iter()
        .rposition(|l| *l == "-- " || *l == "--")
        .map_or(lines, |i| &lines[..i]);
    lines.join("\n").trim().to_string()
}
/// A preview's own words: it is one line, so the quoted original after the reply ("… On Tue,
/// Ana <ana@…> wrote: > …", "-----Original Message-----", "From: … Sent: …") is cut where it
/// starts.
fn preview_words(preview: &str) -> String {
    let p = preview.trim();
    let cut = [
        p.find(" wrote:").and_then(|w| p[..w].rfind("On ")),
        p.find("-----Original Message-----"),
        p.find("From: ").filter(|&i| p[i..].contains(" Sent: ") || p[i..].contains(" Date: ")),
    ]
    .into_iter()
    .flatten()
    .min();
    own_words(cut.map_or(p, |i| &p[..i]))
}
/// `text` at most `cap` bytes: cut at the last whitespace that fits, then "…".
fn capped(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_string();
    }
    let mut end = cap;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    match text[..end].rfind(char::is_whitespace) {
        Some(i) => format!("{}…", text[..i].trim_end()),
        None => format!("{}…", &text[..end]),
    }
}
/// FTS5 MATCH text for the first 8 words of `text` that say what it is about, each quoted: None
/// when none are left.
fn search_expr(text: &str) -> Option<String> {
    let mut words: Vec<String> = Vec::new();
    for w in text.split(|c: char| !c.is_alphanumeric()) {
        let w = w.to_lowercase();
        if w.chars().count() >= 4 && !COMMON.contains(&w.as_str()) && !words.contains(&w) {
            words.push(w);
            if words.len() == 8 {
                break;
            }
        }
    }
    (!words.is_empty())
        .then(|| words.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>().join(" OR "))
}
/// SQL: the messages style_examples may pick from: what the person sent, with text here (its
/// body, else its preview), not a draft, not in Spam or Trash, not in the conversation left out.
/// The bodies themselves are read for the rows kept alone. With a Sent collection the query
/// starts from it (its
/// index finds its messages), else from every message of an own address. `hits` joins the rows to
/// a `hit` CTE of search matches. ?1: the account, ?2: the conversation left out. Without a Sent
/// collection ?3 is its own addresses (JSON) and ?4 the step's own; with one the step's own is ?3.
fn candidates(db: &rusqlite::Connection, sent: bool, hits: bool, extra: &str, order: &str) -> Result<String> {
    let from = match (sent, hits) {
        (true, false) => "collections b INDEXED BY by_role JOIN memberships m INDEXED BY in_scope ON (m.a,m.box)=(b.a,b.id) JOIN entries e ON (e.a,e.id)=(m.a,m.entry)",
        (true, true) => "hit CROSS JOIN entries e ON e.row_id=hit.rowid JOIN memberships m ON (m.a,m.entry)=(e.a,e.id) JOIN collections b ON (b.a,b.id)=(m.a,m.box)",
        (false, false) => "entries e",
        (false, true) => "hit CROSS JOIN entries e ON e.row_id=hit.rowid",
    };
    let within = if sent {
        "b.a=?1 AND b.role='sent'"
    } else {
        "e.a=?1 AND lower(coalesce(e.endpoint,'')) IN (SELECT lower(value) FROM json_each(?3))"
    };
    Ok(format!(
        "SELECT e.id,coalesce(h.subject,c.title,''),coalesce(e.preview,'')
     FROM {from}
     LEFT JOIN compose_headers h ON (h.a,h.entry)=(e.a,e.id) LEFT JOIN conversations c ON (c.a,c.id)=(e.a,e.conversation)
     WHERE {within} AND (?2 IS NULL OR e.conversation<>?2)
       AND NOT {}
       AND (trim(coalesce(e.preview,''))<>'' OR EXISTS(SELECT 1 FROM parts p WHERE (p.a,p.entry)=(e.a,e.id) AND p.filename IS NULL AND p.readable IS NOT NULL))
       AND NOT {}
       {extra}
     ORDER BY {order} LIMIT {STEP_ROWS}",
        crate::projection::unsent(db, "e")?,
        crate::projection::put_away(db, "e")?
    ))
}
/// A style example's row as read.
fn candidate(r: &rusqlite::Row<'_>) -> rusqlite::Result<Candidate> {
    Ok(Candidate {
        entry: r.get(0)?,
        subject: r.get(1)?,
        preview: r.get(2)?,
    })
}
/// The addresses as a JSON array, for the queries that look one up.
fn json_list(addresses: &[String]) -> Result<String> {
    serde_json::to_string(addresses).map_err(|_| Error::Invalid("invalid addresses"))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_a_gmail_attribution_and_the_quote_under_it() {
        assert_eq!(
            own_words("Sounds good.\n\nOn Tue, 25 Nov 2026 at 14:05, Ana <ana@example.com> wrote:\n> Lunch?"),
            "Sounds good."
        );
    }
    #[test]
    fn cuts_a_signature() {
        assert_eq!(own_words("Yes!\n-- \nSam"), "Yes!");
        assert_eq!(own_words("Yes!\n--\nSam"), "Yes!");
    }
    #[test]
    fn cuts_a_wrapped_attribution() {
        assert_eq!(
            own_words("Sure.\nOn Tue, 25 Nov 2026, Ana\n<ana@example.com> wrote:\n> Hi"),
            "Sure."
        );
    }
    #[test]
    fn cuts_an_outlook_header() {
        assert_eq!(
            own_words("Reply body.\n\nFrom: Ana\nSent: Tuesday\nTo: me\nSubject: Hi\n\nBody"),
            "Reply body."
        );
    }
    #[test]
    fn cuts_an_underscore_line_and_an_original_message_line() {
        assert_eq!(own_words("Thanks\n\n__________\nSam"), "Thanks");
        assert_eq!(
            own_words("Thanks\n-----Original Message-----\nSam"),
            "Thanks"
        );
    }
    #[test]
    fn drops_trailing_quotes_and_blank_lines_without_an_attribution() {
        assert_eq!(own_words("Fine.\n> old\n\n"), "Fine.");
    }
    #[test]
    fn keeps_a_lone_on_that_is_not_an_attribution() {
        assert_eq!(own_words("On the whole, yes."), "On the whole, yes.");
    }
    #[test]
    fn cuts_the_quote_out_of_a_preview() {
        assert_eq!(
            preview_words("Sounds good, see you then. On Tue, 25 Nov 2026 at 14:05, Ana <ana@example.com> wrote: > Lunch?"),
            "Sounds good, see you then."
        );
        assert_eq!(preview_words("Thanks! -----Original Message----- From: Ana"), "Thanks!");
        assert_eq!(preview_words("On it, will send Friday."), "On it, will send Friday.");
    }
    #[test]
    fn reads_crlf() {
        assert_eq!(
            own_words("A\r\nB\r\n\r\nOn Tue, 25 Nov 2026, Ana wrote:\r\n> Hi"),
            "A\nB"
        );
    }
}
