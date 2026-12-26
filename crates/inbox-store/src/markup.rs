//! schema.org facts per message (round 7): a small table filled when a message's HTML arrives,
//! and by a background pass over HTML already here. Inert data: the types kept, a name, the
//! target (https only, by the link rules of docs/html.md section 10) and its registrable
//! domain. Nothing here builds, follows or offers an action.
use super::*;
use inbox_mail::markup::{self, MicroValue};
use serde_json::{Map, Value};

/// The schema.org types kept; everything else is ignored.
pub const KEPT: &[&str] = &["ViewAction", "TrackAction", "ConfirmAction", "SaveAction", "Order", "ParcelDelivery", "FlightReservation", "EventReservation", "Invoice"];
/// At most this many facts a message.
const MAX_FACTS: usize = 32;
/// JSON in a message nested deeper than this isn't read. Facts are looked for twelve levels deep at most.
const MAX_JSON_DEPTH: usize = 64;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarkupFact {
    /// One of KEPT.
    pub kind: String,
    /// Always None since round 9: the sender's own words are never shown (the app words an
    /// action by its kind and target).
    pub name: Option<String>,
    /// The action's target (or the item's url): https, port 443, a public host name; else None.
    pub target: Option<String>,
    /// The target's registrable domain.
    pub domain: Option<String>,
}

fn kind(t: &str) -> Option<&'static str> {
    let t = t.trim();
    let bare = ["https://schema.org/", "http://schema.org/", "https://www.schema.org/", "http://www.schema.org/", "schema:"].iter().find_map(|p| t.strip_prefix(p)).unwrap_or(t);
    KEPT.iter().copied().find(|k| *k == bare)
}
/// An https address that may be shown, with its registrable domain: inbox_domain::web_target.
pub fn safe_target(u: &str) -> Option<(String, String)> {
    // One rule with the reader's guard (round 9): parsed as a browser parses it.
    inbox_domain::web_target(u).map(|w| (w.url, w.registrable))
}
fn text(v: &Value) -> Option<&str> {
    match v {
        Value::String(s) => Some(s),
        Value::Array(a) => a.iter().find_map(text),
        _ => None,
    }
}
/// A target: a string, an EntryPoint's urlTemplate or url, the first of a list.
fn target(v: &Value) -> Option<&str> {
    match v {
        Value::String(s) => Some(s),
        Value::Object(o) => o.get("urlTemplate").and_then(text).or_else(|| o.get("url").and_then(text)),
        Value::Array(a) => a.iter().find_map(target),
        _ => None,
    }
}
/// Round 9 (the HTML review): a target only for what may be offered, ViewAction and
/// TrackAction (a GET that changes nothing); never for ConfirmAction or SaveAction, which change
/// state on a server, nor for an Order's or a reservation's url. The sender's own name for the
/// action isn't kept: the app words it by kind and target.
fn offerable(kind: &str) -> bool {
    matches!(kind, "ViewAction" | "TrackAction")
}
fn fact(kind: &str, o: &Map<String, Value>) -> MarkupFact {
    let to = if offerable(kind) { o.get("target").and_then(target).or_else(|| o.get("url").and_then(text)) } else { None };
    let (target, domain) = to.and_then(safe_target).map_or((None, None), |(t, d)| (Some(t), Some(d)));
    MarkupFact { kind: kind.into(), name: None, target, domain }
}
fn walk(v: &Value, depth: usize, out: &mut Vec<MarkupFact>) {
    if depth > 12 || out.len() >= MAX_FACTS {
        return;
    }
    match v {
        Value::Array(a) => a.iter().take(64).for_each(|x| walk(x, depth + 1, out)),
        Value::Object(o) => {
            let types: Vec<&str> = match o.get("@type") {
                Some(Value::String(s)) => vec![s.as_str()],
                Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).take(4).collect(),
                _ => vec![],
            };
            for t in types {
                if let Some(k) = kind(t)
                    && out.len() < MAX_FACTS
                {
                    let f = fact(k, o);
                    if !out.contains(&f) {
                        out.push(f);
                    }
                }
            }
            for (k, x) in o.iter().take(64) {
                if k != "@type" && k != "@context" {
                    walk(x, depth + 1, out);
                }
            }
        }
        _ => {}
    }
}
/// A microdata item as the JSON-LD shape (@type and properties), its children inline.
fn item_json(m: &markup::Markup, i: usize, depth: usize) -> Value {
    let mut o = Map::new();
    let Some(item) = m.items.get(i) else { return Value::Null };
    o.insert("@type".into(), Value::Array(item.types.iter().cloned().map(Value::String).collect()));
    for (k, v) in &item.props {
        let v = match v {
            MicroValue::Text(t) => Value::String(t.clone()),
            MicroValue::Item(c) if depth < 8 && *c > i => item_json(m, *c, depth + 1),
            MicroValue::Item(_) => continue,
        };
        match o.get_mut(k) {
            Some(Value::Array(a)) => a.push(v),
            Some(old) => *old = Value::Array(vec![old.take(), v]),
            None => {
                o.insert(k.clone(), v);
            }
        }
    }
    Value::Object(o)
}
/// JSON that a message carries, as data; None when it isn't any, or is nested too deep. So the stack doesn't
/// rest on the parser alone.
pub fn json(text: &str) -> Option<Value> {
    let bytes = text.as_bytes();
    let (mut depth, mut at) = (0usize, 0);
    while let Some(b) = bytes.get(at) {
        match b {
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            b'"' => {
                let start = at;
                at += 1;
                while bytes.get(at).is_some_and(|b| *b != b'"') {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                // (Names that the parser keeps for itself aren't a sender's to use.)
                let own = |s: String| s.starts_with("$serde_json::private::");
                if matches!(bytes.get(start + 1), Some(b'$' | b'\\')) && text.get(start..=at).is_some_and(|s| serde_json::from_str(s).is_ok_and(own)) {
                    return None;
                }
            }
            _ => {}
        }
        if depth > MAX_JSON_DEPTH {
            return None;
        }
        at += 1;
    }
    serde_json::from_str(text).ok()
}
/// The facts in a message's HTML: JSON-LD parsed as data (`json`; entity-escaped blocks decoded
/// once and tried again), then microdata.
pub fn facts(html: &str) -> Vec<MarkupFact> {
    let m = markup::extract(html);
    let mut out = vec![];
    for b in &m.json_ld {
        let b = b.trim().trim_start_matches("<!--").trim_end_matches("-->").trim();
        let v = json(b).or_else(|| b.contains('&').then(|| json(&markup::unescape(b))).flatten());
        if let Some(v) = v {
            walk(&v, 0, &mut out);
        }
    }
    for (i, item) in m.items.iter().enumerate() {
        if item.top {
            walk(&item_json(&m, i, 0), 0, &mut out);
        }
    }
    out.truncate(MAX_FACTS);
    out
}
/// Read a message's HTML (its first text/html part that isn't a file) for facts and keep them;
/// the message is marked read either way, also when it can't be read: it is stored without facts, and isn't
/// tried again each time it is fetched. Returns how many it carries.
pub(crate) fn scan(db: &rusqlite::Connection, a: &str, m: &str) -> Result<usize> {
    if db.prepare_cached("SELECT EXISTS(SELECT 1 FROM markup_scan WHERE a=?1 AND entry=?2)")?.query_row(params![a, m], |r| r.get::<_, bool>(0))? {
        return Ok(0);
    }
    // The message's own body only: never a part inside an attached or forwarded message (its
    // key is under a message/rfc822 part's: Gmail's gpart:2 then gpart:2.1; IMAP's sections).
    let row: Option<(Vec<u8>, String, Option<String>)> = db.query_row("SELECT p.original,p.id,d.charset FROM parts p LEFT JOIN mime_descriptor d ON(d.a,d.entry,d.part)=(p.a,p.entry,p.id) WHERE p.a=?1 AND p.entry=?2 AND p.filename IS NULL AND p.mime='text/html' AND p.original IS NOT NULL AND NOT EXISTS(SELECT 1 FROM parts m WHERE (m.a,m.entry)=(p.a,p.entry) AND m.mime='message/rfc822' AND (p.id LIKE m.id||'.%' OR p.id LIKE m.id||':%' OR p.id=m.id)) ORDER BY p.id LIMIT 1", params![a, m], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let Some((raw, key, charset)) = row else { return Ok(0) };
    let read = || {
        if raw.len() > markup::MAX_HTML {
            return vec![];
        }
        let label = charset.as_deref().or_else(|| key.split(':').nth(3));
        let html = if key.starts_with("gpart:") { inbox_mail::html_body::gmail_decode(&raw, label) } else { inbox_mail::html_body::decode(&raw, label) };
        crate::break_on_purpose("stored", &html);
        facts(&html)
    };
    // What storing it leaves behind is one transaction, so a fault here may cost its facts and nothing more.
    let found = inbox_domain::caught::once(|| ("stored", a, m, raw.len()), read).unwrap_or_default();
    db.execute("DELETE FROM mail_markup WHERE a=?1 AND entry=?2", params![a, m])?;
    for (i, f) in found.iter().enumerate() {
        db.execute("INSERT INTO mail_markup VALUES(?1,?2,?3,?4,?5,?6,?7)", params![a, m, i as i64, f.kind, f.name, f.target, f.domain])?;
    }
    db.execute("INSERT OR IGNORE INTO markup_scan VALUES(?1,?2)", params![a, m])?;
    Ok(found.len())
}
impl Store {
    pub(crate) fn init_markup(&self) -> Result<()> {
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS mail_markup(a TEXT,entry TEXT,ord INTEGER,kind TEXT NOT NULL,name TEXT,target TEXT,domain TEXT,PRIMARY KEY(a,entry,ord),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE ON UPDATE CASCADE) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS markup_scan(a TEXT,entry TEXT,PRIMARY KEY(a,entry),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE ON UPDATE CASCADE) WITHOUT ROWID;
            CREATE TABLE IF NOT EXISTS mail_auth(a TEXT,entry TEXT,domain TEXT NOT NULL,PRIMARY KEY(a,entry),FOREIGN KEY(a,entry) REFERENCES entries(a,id) ON DELETE CASCADE ON UPDATE CASCADE) WITHOUT ROWID;")?;
        // Facts kept under the round-7 rules (a sender's name, a target on an action that changes
        // state, a hand-split link check) are read again under round 9's: derived, so dropped
        // and rescanned by the idle pass.
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM mail_markup WHERE name IS NOT NULL OR (target IS NOT NULL AND kind NOT IN ('ViewAction','TrackAction')))", [], |r| r.get::<_, bool>(0))? {
            self.db.execute_batch("DELETE FROM mail_markup; DELETE FROM markup_scan;")?;
        }
        Ok(())
    }
    /// A message's facts, in the order found.
    pub fn markup(&self, a: &str, m: &str) -> Result<Vec<MarkupFact>> {
        Ok(self.db.prepare_cached("SELECT kind,name,target,domain FROM mail_markup WHERE a=?1 AND entry=?2 ORDER BY ord")?.query_map(params![a, m], |r| Ok(MarkupFact { kind: r.get(0)?, name: r.get(1)?, target: r.get(2)?, domain: r.get(3)? }))?.collect::<rusqlite::Result<_>>()?)
    }
    /// The registrable domain that authenticated the message, when its headers said (a row
    /// with an empty domain: read, and nothing authenticated it).
    pub fn authenticated_domain(&self, a: &str, m: &str) -> Result<Option<String>> {
        Ok(self.db.prepare_cached("SELECT domain FROM mail_auth WHERE a=?1 AND entry=?2 AND domain!=''")?.query_row(params![a, m], |r| r.get(0)).optional()?)
    }
    /// Messages of an account that carry schema.org facts but whose Authentication-Results
    /// were never read (mail synced before round 7): the lazy fill reads their headers again.
    pub fn markup_without_auth(&self, a: &str, limit: usize) -> Result<Vec<String>> {
        Ok(self.db.prepare("SELECT DISTINCT k.entry FROM mail_markup k WHERE k.a=?1 AND NOT EXISTS(SELECT 1 FROM mail_auth au WHERE (au.a,au.entry)=(k.a,k.entry)) LIMIT ?2")?.query_map(params![a, limit as i64], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// A message's headers read again: kept as at sync (signals, the authenticated domain),
    /// and the message marked read for authentication even when nothing authenticated it.
    pub fn refresh_headers(&mut self, a: &str, m: &str, h: &inbox_source::MailHeaders) -> Result<()> {
        let tx = self.db.transaction()?;
        crate::submission::headers(&tx, a, m, h)?;
        tx.execute("INSERT OR IGNORE INTO mail_auth VALUES(?1,?2,'')", params![a, m])?;
        tx.commit()?;
        Ok(())
    }
    /// The background pass: up to `limit` messages whose HTML is here and hasn't been read for
    /// facts. Returns (messages read, facts found); (0, 0) when none is left.
    pub fn markup_pass(&mut self, limit: usize) -> Result<(usize, usize)> {
        let todo: Vec<(String, String)> = self.db.prepare("SELECT DISTINCT p.a,p.entry FROM parts p WHERE p.mime='text/html' AND p.filename IS NULL AND p.original IS NOT NULL AND NOT EXISTS(SELECT 1 FROM markup_scan s WHERE (s.a,s.entry)=(p.a,p.entry)) LIMIT ?1")?.query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        let tx = self.db.transaction()?;
        let mut found = 0;
        for (a, m) in &todo {
            found += scan(&tx, a, m)?;
        }
        tx.commit()?;
        Ok((todo.len(), found))
    }
    /// Counts for the notes (structure only): facts by type, and by kind of sender (from its
    /// header signals) and whether the target's domain is the sender's authenticated domain
    /// ("yes", "no", "unknown": not authenticated or not known), plus messages read and with any.
    #[allow(clippy::type_complexity, reason = "counts as SQLite returns them, for one report")]
    pub fn markup_counts(&self) -> Result<(usize, usize, Vec<(String, String, String, usize)>)> {
        let read: usize = self.db.query_row("SELECT count(*) FROM markup_scan", [], |r| r.get(0))?;
        let with: usize = self.db.query_row("SELECT count(DISTINCT a||char(31)||entry) FROM mail_markup", [], |r| r.get(0))?;
        let rows = self.db.prepare("SELECT k.kind, CASE WHEN s.bits IS NULL OR NOT s.bits&1 THEN 'unknown' WHEN s.bits&2 THEN 'list' WHEN s.bits&(4|8|32) THEN 'bulk' WHEN s.bits&(16|64) THEN 'program' ELSE 'person' END, CASE WHEN k.domain IS NULL THEN 'no target' WHEN au.domain IS NULL OR au.domain='' THEN 'unknown' WHEN au.domain=k.domain THEN 'yes' ELSE 'no' END, count(*) FROM mail_markup k LEFT JOIN mail_signals s ON (s.a,s.entry)=(k.a,k.entry) LEFT JOIN mail_auth au ON (au.a,au.entry)=(k.a,k.entry) GROUP BY 1,2,3 ORDER BY 4 DESC")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok((read, with, rows))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A message's facts are read through the limit, also from a block whose quotes are written as entities.
    #[test]
    fn facts_come_from_json_within_the_depth_alone() {
        let html = |deep: usize| format!(r#"<p>schema.org</p><script type="application/ld+json">{{"@type":"ViewAction","target":"https://shop.example.com/a","more":{}{}}}</script>"#, "[".repeat(deep), "]".repeat(deep));
        for deep in [MAX_JSON_DEPTH - 1, MAX_JSON_DEPTH] {
            let (plain, found) = (html(deep), usize::from(deep < MAX_JSON_DEPTH));
            let (head, block) = plain.split_once("json\">").expect("a block");
            let entities = format!("{head}json\">{}", block.replace('"', "&quot;"));
            assert_eq!((facts(&plain).len(), facts(&entities).len()), (found, found), "{deep}");
        }
    }

    /// Rejects structured data nested past `MAX_JSON_DEPTH`.
    #[test]
    fn json_nested_too_deep_never_reaches_the_parser() {
        let nested = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        assert!(json(&nested(MAX_JSON_DEPTH)).is_some());
        assert!(json(&nested(MAX_JSON_DEPTH + 1)).is_none());
        assert_eq!(json(r#"{"name":"Seat \"4]\" [aisle"}"#), Some(serde_json::json!({ "name": "Seat \"4]\" [aisle" })));
        assert!(json(r#"{"price":"$42.18","\u00e9":"$s","cut":"\\"}"#).is_some());
        for cut in [r#"{"a":"b"#, r#"{"a":"\"#, r#"""#, r#"["é"#] {
            assert!(json(cut).is_none());
        }
        assert!(json("not JSON").is_none());
    }
}
