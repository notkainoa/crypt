//! Local autocomplete. Index distinct correspondents, not message bodies or FTS documents.
use crate::{Error, Result, Store, search};
use inbox_source as s;
use rusqlite::{OptionalExtension, Transaction, params, types::ValueRef};
use std::collections::{BTreeMap, BTreeSet};
pub use inbox_api::mail::PersonHit;
/// Lowercase with accents taken off: "Zoë Ünal" and "zoe unal", "Weber" and "wéb", a
/// decomposed "u" + U+0308 and a composed "ü" all fold alike (Latin letters; others stay).
pub fn fold(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars().flat_map(char::to_lowercase) {
        if ('\u{0300}'..='\u{036f}').contains(&c) {
            continue;
        }
        let base = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
            'æ' => "ae",
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
            'ď' | 'đ' | 'ð' => "d",
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
            'ĥ' | 'ħ' => "h",
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
            'ĵ' => "j",
            'ķ' => "k",
            'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
            'ñ' | 'ń' | 'ņ' | 'ň' => "n",
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
            'œ' => "oe",
            'ŕ' | 'ŗ' | 'ř' => "r",
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
            'ß' => "ss",
            'ţ' | 'ť' | 'ŧ' | 'ț' => "t",
            'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
            'ŵ' => "w",
            'ý' | 'ÿ' | 'ŷ' => "y",
            'ź' | 'ż' | 'ž' => "z",
            'þ' => "th",
            _ => {
                out.push(c);
                continue;
            }
        };
        out.push_str(base);
    }
    out
}
fn terms(name: &str, addr: &str) -> BTreeSet<String> {
    let n = name.to_lowercase();
    let a = addr.to_lowercase();
    let (fn_, fa) = (fold(name), fold(addr));
    n.split(|c: char| !c.is_alphanumeric())
        .chain(a.split(|c: char| !c.is_alphanumeric()))
        .chain(fn_.split(|c: char| !c.is_alphanumeric()))
        .chain(fa.split(|c: char| !c.is_alphanumeric()))
        .chain([n.as_str(), a.as_str(), fn_.as_str(), fa.as_str()])
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
/// Local parts of shared or role mailboxes: kept only once the person has written to them.
fn role_box(addr: &str) -> bool {
    let local = addr.split('@').next().unwrap_or("").split('+').next().unwrap_or("").to_ascii_lowercase();
    matches!(local.as_str(), "support" | "info" | "team" | "hello" | "help" | "contact" | "sales" | "billing" | "admin" | "office" | "news" | "updates" | "marketing" | "service" | "feedback" | "careers" | "jobs" | "press" | "hi" | "mail" | "accounts" | "receipts" | "orders" | "store" | "shop")
}
/// Whether the message `e` of account ?1 was sent in bulk.
/// Evidence: List-Id, List-Unsubscribe, Precedence or Feedback-ID on it, or Gmail filing it under
/// Promotions. (Updates, Social and Forums hold people's own mail too: round 6 offers those who
/// wrote in, below the people written to.)
const BULK: &str = "(EXISTS(SELECT 1 FROM mail_signals s WHERE (s.a,s.entry)=(e.a,e.id) AND s.bits&46) OR EXISTS(SELECT 1 FROM memberships m WHERE (m.a,m.entry,m.box)=(e.a,e.id,?1||':g:l:CATEGORY_PROMOTIONS')))";
/// Whether ?2 sent bulk mail, reading every message of the account: `entries` has no index on
/// the sender. Only for what the search index can't answer.
const BULK_BY_READING: &str = "SELECT EXISTS(SELECT 1 FROM entries e JOIN mail_signals s ON (s.a,s.entry)=(e.a,e.id) WHERE e.a=?1 AND e.endpoint=?2 COLLATE NOCASE AND s.bits&46) OR EXISTS(SELECT 1 FROM entries e JOIN memberships m ON (m.a,m.entry)=(e.a,e.id) WHERE e.a=?1 AND e.endpoint=?2 COLLATE NOCASE AND m.box=?1||':g:l:CATEGORY_PROMOTIONS')";
/// The same for the messages the search index holds: ?3 (`sender_phrase`) finds them, and the
/// address itself decides.
fn bulk_by_index() -> String {
    format!("SELECT EXISTS(SELECT 1 FROM mail_fts f CROSS JOIN entries e ON e.row_id=f.rowid WHERE f.mail_fts MATCH ?3 AND e.a=?1 AND e.endpoint=?2 COLLATE NOCASE AND {BULK})")
}
/// The search that finds every message from an address, and perhaps some others. The domain's
/// last label is left out: "com" is in nearly every message, and slow to read. None when no
/// word is sure to be left to search for.
fn sender_phrase(address: &str) -> Option<String> {
    let v = match address.rsplit_once('.') {
        Some((head, _)) if head.contains('@') => head,
        _ => address,
    };
    v.bytes().any(|b| b.is_ascii_alphanumeric()).then(|| format!("sender : \"{}\"", search::index_text(v).replace('"', "\"\"")))
}
fn human(addr: &str) -> bool {
    let Some((local, domain)) = addr.split_once('@') else {
        return false;
    };
    if local.is_empty()
        || domain.is_empty()
        || addr.len() > 254
        || addr.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let base = local
        .split('+')
        .next()
        .unwrap_or(local)
        .replace(['-', '_', '.'], "");
    !(base.starts_with("noreply")
        || base.starts_with("donotreply")
        || base.starts_with("bounces")
        || base.ends_with("listowner")
        || matches!(
            base.as_str(),
            "mailerdaemon"
                | "newsletter"
                | "newsletters"
                | "list"
                | "lists"
                | "notifications"
                | "announcements"
        )
        || domain.starts_with("lists."))
}
fn index(
    tx: &Transaction,
    a: &str,
    name: &str,
    addr: &str,
    date: i64,
    written: bool,
) -> Result<()> {
    let addr = addr.trim().to_lowercase();
    if !human(&addr) || own(tx, a, &addr)? {
        return Ok(());
    }
    // How often the person writes to them, by day, for "frequent in the last 90 days" (after
    // the correspondent row exists).
    let count = |tx: &Transaction| -> Result<()> {
        if written {
            tx.prepare("INSERT INTO correspondent_sent VALUES(?1,?2,?3,1) ON CONFLICT DO UPDATE SET n=n+1")?.execute(params![a, addr, date.div_euclid(86_400_000)])?;
        }
        Ok(())
    };
    let old = tx
        .prepare("SELECT name,last_ms,written FROM correspondent WHERE a=? AND address=?")?
        .query_row(params![a, addr], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })
        .optional()?;
    let meaningful = !name.is_empty()
        && !name.eq_ignore_ascii_case(&addr)
        && name.len() <= 512
        && !name.chars().any(char::is_control);
    let n = match &old {
        Some((old_name, t, _)) if !meaningful || (*t > date && old_name != &addr) => {
            old_name.as_str()
        }
        _ if meaningful => name,
        _ => &addr,
    };
    if old
        .as_ref()
        .is_some_and(|(v, t, w)| v == n && *t >= date && (*w || !written))
    {
        return count(tx);
    }
    tx.prepare("INSERT INTO correspondent VALUES(?1,?2,?3,?4,?5) ON CONFLICT(a,address) DO UPDATE SET name=excluded.name,last_ms=max(last_ms,excluded.last_ms),written=max(written,excluded.written)")?.execute(params![a,addr,n,date,written])?;
    count(tx)?;
    if old.as_ref().is_none_or(|(v, _, _)| v != n) {
        tx.prepare("DELETE FROM correspondent_term WHERE a=? AND address=?")?
            .execute(params![a, addr])?;
        let mut ins = tx.prepare("INSERT INTO correspondent_term VALUES(?1,?2,?3)")?;
        for term in terms(n, &addr) {
            ins.execute(params![a, addr, term])?;
        }
    }
    Ok(())
}
/// The person's own address on this account (its address, sign-in, a send-as identity or one they
/// confirmed).
pub(super) fn own(tx: &Transaction, a: &str, addr: &str) -> Result<bool> {
    if confirmed(tx, a, addr)? {
        return Ok(true);
    }
    if tx.query_row("SELECT EXISTS(SELECT 1 FROM accounts WHERE id=?1 AND endpoint=?2 COLLATE NOCASE)", params![a, addr], |r| r.get::<_, bool>(0))? {
        return Ok(true);
    }
    let imap: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='imap_accounts')", [], |r| r.get(0))?;
    if imap && tx.query_row("SELECT EXISTS(SELECT 1 FROM imap_accounts WHERE a=?1 AND username=?2 COLLATE NOCASE)", params![a, addr], |r| r.get::<_, bool>(0))? {
        return Ok(true);
    }
    let aliases: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='send_as')", [], |r| r.get(0))?;
    Ok(aliases && tx.query_row("SELECT EXISTS(SELECT 1 FROM send_as WHERE a=?1 AND address=?2 COLLATE NOCASE)", params![a, addr], |r| r.get(0))?)
}
/// An address the person confirmed for an IMAP account (addresses.rs).
fn confirmed(tx: &Transaction, a: &str, addr: &str) -> Result<bool> {
    Ok(tx.prepare_cached("SELECT 1 FROM account_address WHERE a=?1 AND address=?2 AND confirmed")?.exists(params![a, addr])?)
}
fn hit(r: &rusqlite::Row) -> rusqlite::Result<PersonHit> {
    Ok(PersonHit {
        name: r.get(0)?,
        address: r.get(1)?,
        written_to: r.get(2)?,
        last_seen_ms: r.get(3)?,
        written_recently: r.get::<_, Option<i64>>(4).ok().flatten().unwrap_or(0) as u32,
    })
}
impl Store {
    pub(crate) fn init_people(&self) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS correspondent_sent(a TEXT,address TEXT,day INTEGER,n INTEGER NOT NULL,PRIMARY KEY(a,address,day),FOREIGN KEY(a,address) REFERENCES correspondent ON DELETE CASCADE) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS people_version(v INTEGER NOT NULL);")?;
        let aliases = if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='send_as')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            " OR EXISTS(SELECT 1 FROM send_as s WHERE s.a=e.a AND s.address=e.endpoint COLLATE NOCASE)"
        } else {
            ""
        };
        // A message that went, as `observe` tells it: the person's own address in From, an alias, or
        // placed in Sent; not a draft, which wins over Sent, nor put away anywhere but in Sent.
        let sent = "EXISTS(SELECT 1 FROM memberships m JOIN collections c ON(c.a,c.id)=(m.a,m.box) WHERE(m.a,m.entry)=(e.a,e.id) AND c.role='sent')";
        let wrote = format!("((coalesce(ac.endpoint=e.endpoint COLLATE NOCASE,0){aliases} OR EXISTS(SELECT 1 FROM account_address d WHERE d.a=e.a AND d.address=e.endpoint AND d.confirmed)) OR {sent}) AND NOT {} AND ({sent} OR NOT {})", crate::projection::unsent(&tx, "e")?, crate::projection::put_away(&tx, "e")?);
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='correspondent')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            let version = tx.query_row("SELECT coalesce((SELECT max(v) FROM people_version),0)", [], |r| r.get::<_, i64>(0))?;
            // Round 4: folded terms, written-to counts, the person's own addresses out. Rebuilt
            // once from the mail here (correspondents only; seconds at 100,000 messages).
            if version < 2 {
                tx.execute_batch("DELETE FROM correspondent_term; DELETE FROM correspondent_sent; DELETE FROM correspondent; DROP INDEX IF EXISTS correspondent_rank; DROP INDEX IF EXISTS correspondent_match; DROP TABLE correspondent_term; DROP TABLE correspondent_sent; DROP TABLE correspondent;")?;
                tx.commit()?;
                return self.init_people();
            }
            // A draft is never a message that went. Clear a row a draft alone marked written, and
            // only when every writing it remembers is one of those drafts' days: a real send whose
            // message is gone on another day, or a Bcc'd one (kept with the message), keeps it. A
            // real send on a draft's own day whose message is gone cannot be told from the draft,
            // so it is cleared. Candidates are only the draft recipients.
            if version < 3 {
                let drafts = "SELECT DISTINCT e.a,lower(r.endpoint) FROM entries e JOIN recipients r ON (r.a,r.entry)=(e.a,e.id) JOIN memberships m ON (m.a,m.entry)=(e.a,e.id) JOIN collections c ON (c.a,c.id)=(m.a,m.box) WHERE r.endpoint IS NOT NULL AND c.role='drafts'";
                let days = "SELECT DISTINCT e.a,lower(r.endpoint),e.date_ms/86400000 - (e.date_ms % 86400000 < 0) FROM entries e JOIN recipients r ON (r.a,r.entry)=(e.a,e.id) JOIN memberships m ON (m.a,m.entry)=(e.a,e.id) JOIN collections c ON (c.a,c.id)=(m.a,m.box) WHERE r.endpoint IS NOT NULL AND c.role='drafts'";
                let went = format!("SELECT DISTINCT e.a,lower(r.endpoint) FROM entries e JOIN recipients r ON (r.a,r.entry)=(e.a,e.id) JOIN accounts ac ON ac.id=e.a WHERE r.endpoint IS NOT NULL AND {wrote}");
                tx.execute_batch("DROP TABLE IF EXISTS draft_recipient; DROP TABLE IF EXISTS draft_day; DROP TABLE IF EXISTS went_recipient;
    CREATE TEMP TABLE draft_recipient(a TEXT,address TEXT,PRIMARY KEY(a,address)) WITHOUT ROWID;
    CREATE TEMP TABLE draft_day(a TEXT,address TEXT,day INTEGER,PRIMARY KEY(a,address,day)) WITHOUT ROWID;
    CREATE TEMP TABLE went_recipient(a TEXT,address TEXT,PRIMARY KEY(a,address)) WITHOUT ROWID;")?;
                tx.execute(&format!("INSERT INTO draft_recipient {drafts}"), [])?;
                tx.execute(&format!("INSERT INTO draft_day {days}"), [])?;
                tx.execute(&format!("INSERT INTO went_recipient {went} AND (e.a,lower(r.endpoint)) IN (SELECT a,address FROM draft_recipient)"), [])?;
                // A Bcc is not in recipients: the message's kept Bcc and the accepted submission
                // say who it reached.
                if tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('compose_headers') WHERE name='bcc')", [], |r| r.get::<_, bool>(0))? {
                    let mut bcc = tx.prepare("SELECT h.a,h.bcc FROM compose_headers h WHERE h.bcc IS NOT NULL AND EXISTS(SELECT 1 FROM memberships m JOIN collections c ON (c.a,c.id)=(m.a,m.box) WHERE (m.a,m.entry)=(h.a,h.entry) AND c.role='sent') AND NOT EXISTS(SELECT 1 FROM memberships m JOIN collections c ON (c.a,c.id)=(m.a,m.box) WHERE (m.a,m.entry)=(h.a,h.entry) AND c.role='drafts')")?;
                    let mut rows = bcc.query([])?;
                    while let Some(r) = rows.next()? {
                        let (Some(a), Some(raw)) = (text(r.get_ref(0)?), text(r.get_ref(1)?)) else { continue };
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                            for value in json_strings(&v) {
                                mark_went(&tx, &a, &value)?;
                            }
                        }
                    }
                }
                if tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='submission')", [], |r| r.get::<_, bool>(0))? {
                    let mut bcc = tx.prepare("SELECT s.a,s.draft FROM submission s WHERE s.state='accepted'")?;
                    let mut rows = bcc.query([])?;
                    while let Some(r) = rows.next()? {
                        let (Some(a), Some(raw)) = (text(r.get_ref(0)?), text(r.get_ref(1)?)) else { continue };
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw)
                            && let Some(bcc) = v.pointer("/fields/bcc")
                        {
                            for value in json_strings(bcc) {
                                mark_went(&tx, &a, &value)?;
                            }
                        }
                    }
                }
                tx.execute("DELETE FROM draft_recipient WHERE (a,address) IN (SELECT a,address FROM went_recipient)", [])?;
                tx.execute("DELETE FROM draft_recipient WHERE (a,address) NOT IN (SELECT a,address FROM correspondent_sent)", [])?;
                tx.execute("DELETE FROM draft_recipient WHERE EXISTS (SELECT 1 FROM correspondent_sent s WHERE s.a=draft_recipient.a AND s.address=draft_recipient.address AND NOT EXISTS (SELECT 1 FROM draft_day d WHERE d.a=s.a AND d.address=s.address AND d.day=s.day))", [])?;
                tx.execute("UPDATE correspondent SET written=0 WHERE (a,address) IN (SELECT a,address FROM draft_recipient)", [])?;
                tx.execute("DELETE FROM correspondent_sent WHERE (a,address) IN (SELECT a,address FROM draft_recipient)", [])?;
                tx.execute_batch("DROP TABLE draft_recipient; DROP TABLE draft_day; DROP TABLE went_recipient; DELETE FROM people_version; INSERT INTO people_version VALUES(3);")?;
            }
            tx.commit()?;
            return Ok(());
        }
        tx.execute_batch("CREATE TABLE correspondent(a TEXT REFERENCES accounts(id) ON DELETE CASCADE,address TEXT,name TEXT NOT NULL,last_ms INTEGER NOT NULL,written INTEGER NOT NULL,PRIMARY KEY(a,address)) WITHOUT ROWID;
    CREATE INDEX correspondent_rank ON correspondent(a,written DESC,last_ms DESC,address);
    CREATE TABLE correspondent_term(a TEXT,address TEXT,term TEXT,PRIMARY KEY(a,address,term),FOREIGN KEY(a,address) REFERENCES correspondent ON DELETE CASCADE) WITHOUT ROWID;
    CREATE INDEX correspondent_match ON correspondent_term(a,term,address);
    CREATE TABLE IF NOT EXISTS correspondent_sent(a TEXT,address TEXT,day INTEGER,n INTEGER NOT NULL,PRIMARY KEY(a,address,day),FOREIGN KEY(a,address) REFERENCES correspondent ON DELETE CASCADE) WITHOUT ROWID;
    DELETE FROM people_version; INSERT INTO people_version VALUES(3);")?;
        // Messages the person wrote, one count per recipient per day.
        let sent_sql=format!("SELECT e.a,lower(r.endpoint),r.name,e.date_ms FROM recipients r JOIN entries e ON(e.a,e.id)=(r.a,r.entry) JOIN accounts ac ON ac.id=e.a WHERE r.endpoint IS NOT NULL AND {wrote}");
        let sql=format!("WITH facts(a,addr,name,t,w) AS (SELECT a,endpoint,author,date_ms,0 FROM entries WHERE endpoint IS NOT NULL UNION ALL SELECT e.a,r.endpoint,r.name,e.date_ms,{wrote} FROM recipients r JOIN entries e ON(e.a,e.id)=(r.a,r.entry) JOIN accounts ac ON ac.id=e.a WHERE r.endpoint IS NOT NULL)
    SELECT a,lower(addr),coalesce(substr(max(CASE WHEN lower(name)!=lower(addr) THEN printf('%020d',t)||name END),21),addr),max(t),max(w) FROM facts GROUP BY a,lower(addr)");
        {
            let mut stmt = tx.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                index(
                    &tx,
                    &r.get::<_, String>(0)?,
                    &r.get::<_, String>(2)?,
                    &r.get::<_, String>(1)?,
                    r.get(3)?,
                    r.get(4)?,
                )?;
            }
        }
        // index() counted one per correspondent above; replace with one per message written.
        tx.execute("DELETE FROM correspondent_sent", [])?;
        {
            let mut stmt = tx.prepare(&sent_sql)?;
            let mut rows = stmt.query([])?;
            let mut add = tx.prepare("INSERT INTO correspondent_sent SELECT ?1,?2,?3,1 WHERE EXISTS(SELECT 1 FROM correspondent WHERE a=?1 AND address=?2) ON CONFLICT DO UPDATE SET n=n+1")?;
            while let Some(r) = rows.next()? {
                let t: i64 = r.get(3)?;
                add.execute(params![r.get::<_, String>(0)?, r.get::<_, String>(1)?, t.div_euclid(86_400_000)])?;
            }
        }
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='submission')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            let mut stmt=tx.prepare("SELECT a,due,v.value FROM submission,json_each(draft,'$.fields.bcc') v WHERE state='accepted'")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let recipient: String = r.get(2)?;
                if let Some((name, addr)) = inbox_mail::actor(&recipient) {
                    index(&tx, &r.get::<_, String>(0)?, &name, &addr, r.get(1)?, true)?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
    /// The addresses this account writes to most, most first.
    pub fn most_written(&self, a: &str, n: usize) -> Result<Vec<String>> {
        Ok(self.db.prepare("SELECT lower(address) FROM correspondent WHERE a=?1 AND written>0 ORDER BY written DESC,last_ms DESC LIMIT ?2")?.query_map(params![a, n as i64], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
    /// The bulk senders among `who`, as far as the messages still waiting for the search index
    /// tell. None when there is no index that holds all the others.
    fn bulk_waiting(&self, a: &str, who: &[&str]) -> Option<Vec<String>> {
        let current: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM search_index WHERE v=?1)", [search::SEARCH_INDEX], |r| r.get(0)).ok()?;
        if !current {
            return None;
        }
        let who = serde_json::to_string(who).ok()?;
        let mut stmt = self.db.prepare(&format!("SELECT DISTINCT e.endpoint FROM search_dirty d CROSS JOIN entries e ON e.row_id=d.row WHERE e.a=?1 AND e.endpoint COLLATE NOCASE IN (SELECT value FROM json_each(?2)) AND {BULK}")).ok()?;
        let found = stmt.query_map(params![a, who], |r| r.get(0)).ok()?.collect::<rusqlite::Result<Vec<String>>>();
        found.ok()
    }
    /// Whether this address ever sent bulk mail. `waiting` is `bulk_waiting`'s answer.
    fn sends_bulk(&self, a: &str, address: &str, waiting: Option<&[String]>) -> bool {
        if let (Some(waiting), Some(phrase)) = (waiting, sender_phrase(address)) {
            if waiting.iter().any(|w| w.eq_ignore_ascii_case(address)) {
                return true;
            }
            let found = self.db.prepare_cached(&bulk_by_index()).and_then(|mut q| q.query_row(params![a, address, phrase], |r| r.get::<_, bool>(0)));
            if let Ok(found) = found {
                return found;
            }
        }
        self.db.prepare_cached(BULK_BY_READING).and_then(|mut q| q.query_row(params![a, address], |r| r.get::<_, bool>(0))).unwrap_or(false)
    }
    pub fn people(
        &self,
        account: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<PersonHit>> {
        if query.len() > 512 {
            return Err(Error::Invalid("recipient query too long"));
        }
        let q = query.trim().to_lowercase();
        let limit = limit.clamp(1, 32);
        let accounts = if let Some(a) = account {
            vec![a.to_owned()]
        } else {
            self.db.prepare("SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')")?.query_map([],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        let fq = fold(&q);
        let today = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64).div_euclid(86_400_000);
        let mut all = BTreeMap::new();
        for a in accounts {
            let freq = "(SELECT coalesce(sum(n),0) FROM correspondent_sent s WHERE (s.a,s.address)=(p.a,p.address) AND s.day>=?9)";
            let mut v=self.db.prepare(&format!("SELECT p.name,p.address,p.written,p.last_ms,{freq} FROM correspondent p WHERE p.a=?1 ORDER BY p.written DESC,p.last_ms DESC,p.address LIMIT ?2"))?.query_map(params![a,if q.is_empty(){limit*4}else{64},0,0,0,0,0,0,today-90],hit)?.collect::<rusqlite::Result<Vec<_>>>()?;
            if !q.is_empty() {
                let more = v.len() == 64;
                v.retain(|p| terms(&p.name, &p.address).iter().any(|t| t.starts_with(&q) || t.starts_with(&fq)));
                if more && v.len() < limit * 2 {
                    v=self.db.prepare(&format!("SELECT DISTINCT p.name,p.address,p.written,p.last_ms,{freq} FROM correspondent_term t INDEXED BY correspondent_match CROSS JOIN correspondent p ON (p.a,p.address)=(t.a,t.address) WHERE t.a=?1 AND (t.term>=?2 AND t.term<?3 OR t.term>=?4 AND t.term<?5) ORDER BY p.written DESC,p.last_ms DESC,p.address LIMIT ?6"))?.query_map(params![a,q,format!("{q}\u{10ffff}"),fq,format!("{fq}\u{10ffff}"),limit*4,0,0,today-90],hit)?.collect::<rusqlite::Result<_>>()?;
                }
            }
            // Someone only ever heard from, through a list or a bulk sender or a role mailbox:
            // left out until the person writes to them.
            // They are asked about in order, and only until enough are kept.
            let unwritten: Vec<&str> = v.iter().filter(|p| !p.written_to && !role_box(&p.address)).map(|p| p.address.as_str()).collect();
            let waiting = if unwritten.is_empty() { None } else { self.bulk_waiting(&a, &unwritten) };
            let kept = v.into_iter().filter(|p| p.written_to || !(role_box(&p.address) || self.sends_bulk(&a, &p.address, waiting.as_deref())));
            for p in kept.take(limit) {
                let best = all.entry(p.address.clone()).or_insert_with(|| p.clone());
                if (p.written_to, p.written_recently, p.last_seen_ms) > (best.written_to, best.written_recently, best.last_seen_ms) {
                    *best = p
                }
            }
        }
        let mut hits = all.into_values().collect::<Vec<_>>();
        hits.sort_by(|a, b| {
            b.written_to
                .cmp(&a.written_to)
                .then(b.written_recently.cmp(&a.written_recently))
                .then(b.last_seen_ms.cmp(&a.last_seen_ms))
                .then(a.address.cmp(&b.address))
        });
        hits.truncate(limit);
        Ok(hits)
    }
}
/// `draft`: the server marks it as one, whatever folder it is in.
pub(super) fn observe(tx: &Transaction, a: &str, m: &s::Entry, draft: bool) -> Result<()> {
    let sender = m.author.endpoint.as_deref().unwrap_or("");
    index(tx, a, &m.author.name, sender, m.date_ms, false)?;
    // Sent placement also recognizes mail sent under an alias before identity discovery.
    let (own, google): (Option<String>, bool) = tx.query_row(
        "SELECT endpoint,kind='google' FROM accounts WHERE id=?",
        [a],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut written = own
        .as_deref()
        .is_some_and(|v| v.eq_ignore_ascii_case(sender));
    if !google && !written {
        written = confirmed(tx, a, sender)?;
    }
    if google && !written {
        written = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM send_as WHERE a=? AND address=? COLLATE NOCASE)",
            params![a, sender],
            |r| r.get(0),
        )?;
    }
    if !written {
        written=tx.prepare("SELECT EXISTS(SELECT 1 FROM memberships m JOIN collections c ON(c.a,c.id)=(m.a,m.box) WHERE m.a=? AND m.entry=? AND c.role='sent')")?.query_row(params![a,m.key],|r|r.get(0))?;
    }
    // A draft is never a message that went, even if it also carries Sent: drafts win. Nor is one the server
    // marks so elsewhere, or one of the person's own first met in Trash or Spam, which may have been a
    // draft: those only where they carry Sent.
    if written {
        // (The mark itself comes with the headers, after the message: `draft`.)
        let sql = format!(
            "SELECT {},EXISTS(SELECT 1 FROM memberships m JOIN collections c ON(c.a,c.id)=(m.a,m.box) WHERE (m.a,m.entry)=(e.a,e.id) AND c.role='sent'),{} FROM entries e WHERE e.a=? AND e.id=?",
            crate::projection::draft("e"),
            crate::projection::put_away(tx, "e")?
        );
        let (drafts, sent, away): (bool, bool, bool) = tx.prepare_cached(&sql)?.query_row(params![a, m.key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        written = !drafts && (sent || !draft && !away);
    }
    for p in m.to.iter().chain(&m.cc) {
        if let Some(addr) = &p.endpoint {
            index(tx, a, &p.name, addr, m.date_ms, written)?
        }
    }
    Ok(())
}
/// The recipients of a message that just became one the person sent (a draft sent elsewhere, its
/// labels changed): marked written to, as observe would have.
pub(super) fn sent(tx: &Transaction, a: &str, m: &str, at: i64) -> Result<()> {
    let mut rows = tx.prepare("SELECT name,endpoint FROM recipients WHERE a=?1 AND entry=?2 AND endpoint IS NOT NULL")?;
    for r in rows.query_map(params![a, m], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (name, addr) = r?;
        index(tx, a, &name, &addr, at, true)?;
    }
    Ok(())
}
/// The text of a SQLite value, when it is text: free data may be a blob or a number.
fn text(v: ValueRef<'_>) -> Option<String> {
    match v {
        ValueRef::Text(b) => std::str::from_utf8(b).ok().map(str::to_owned),
        _ => None,
    }
}
/// The strings of a JSON value that is an array; any element that isn't a string is skipped.
fn json_strings(v: &serde_json::Value) -> Vec<String> {
    v.as_array().map(|xs| xs.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}
/// A Bcc kept with a message that went: if the address is a draft candidate, it did not only
/// come from a draft, so keep its row.
fn mark_went(tx: &Transaction, a: &str, value: &str) -> Result<()> {
    let Some((_, addr)) = inbox_mail::actor(value) else { return Ok(()) };
    let addr = addr.trim().to_lowercase();
    if !addr.is_empty() && tx.prepare("SELECT 1 FROM draft_recipient WHERE a=?1 AND address=?2")?.exists(params![a, addr])? {
        tx.execute("INSERT OR IGNORE INTO went_recipient VALUES(?1,?2)", params![a, addr])?;
    }
    Ok(())
}
pub(super) fn blind(tx: &Transaction, a: &str, recipients: &[String], at: i64) -> Result<()> {
    for r in recipients {
        if let Some((n, addr)) = inbox_mail::actor(r) {
            index(tx, a, &n, &addr, at, true)?
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::StatementStatus;

    static PROFILES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    struct Folder(std::path::PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }
    /// The store closes before its folder goes: fields are dropped in this order.
    struct Profile {
        store: Store,
        _folder: Folder,
    }
    /// A message from `from` in account `a`: its signal bits, and whether Gmail calls it a promotion.
    struct Mail<'a> {
        a: &'a str,
        id: &'a str,
        name: &'a str,
        from: Option<&'a str>,
        bits: i64,
        promotion: bool,
    }
    impl Profile {
        fn new(accounts: &[&str]) -> Result<Self> {
            let n = PROFILES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("inbox-people-{}-{n}", std::process::id()));
            // A test that died left its folder behind: this run's is the same name.
            let _gone = std::fs::remove_dir_all(&dir);
            let store = Store::create(&dir, None, true)?;
            store.init_credentials()?;
            store.init_google()?;
            store.init_outbox()?;
            store.init_submissions()?;
            store.init_search()?;
            for a in accounts {
                store.db.execute("INSERT INTO accounts VALUES(?1,?1,'imap',?1,?1||'@me.test',0,'labels',0)", [a])?;
                store.db.execute("INSERT INTO collections VALUES(?1,?1||':g:l:CATEGORY_PROMOTIONS','Promotions','label')", [a])?;
                store.db.execute("INSERT INTO conversations VALUES(?1,'c','Hello',1,'People',0)", [a])?;
            }
            Ok(Self { store, _folder: Folder(dir) })
        }
        fn mail(&self, m: &Mail<'_>) -> Result<()> {
            let db = &self.store.db;
            db.execute("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES(?1,?2,'c',?3,?4,1,'',0,0)", params![m.a, m.id, m.name, m.from])?;
            db.execute("INSERT INTO mail_signals VALUES(?1,?2,?3)", params![m.a, m.id, m.bits])?;
            if m.promotion {
                db.execute("INSERT INTO memberships VALUES(?1,?2,?1||':g:l:CATEGORY_PROMOTIONS')", params![m.a, m.id])?;
            }
            Ok(())
        }
        /// A correspondent, last seen at `at`.
        fn person(&self, a: &str, name: &str, address: &str, at: i64, written: bool) -> Result<()> {
            let tx = self.store.db.unchecked_transaction()?;
            index(&tx, a, name, address, at, written)?;
            tx.commit()?;
            Ok(())
        }
        fn index_all(&mut self) -> Result<()> {
            while self.store.index_some()? > 0 {}
            Ok(())
        }
        fn names(&self, account: Option<&str>, query: &str, limit: usize) -> Result<Vec<String>> {
            Ok(self.store.people(account, query, limit)?.into_iter().map(|p| p.address).collect())
        }
        /// The answer without the search index: every message read, as before there was a shortcut.
        fn names_by_reading(&self, account: Option<&str>, query: &str, limit: usize) -> Result<Vec<String>> {
            self.store.db.execute("UPDATE search_index SET v=-v", [])?;
            let names = self.names(account, query, limit);
            self.store.db.execute("UPDATE search_index SET v=-v", [])?;
            names
        }
        /// The steps SQLite has taken for the checks on people, by the index and by reading.
        fn steps(&self) -> Result<(i32, i32)> {
            let of = |sql: &str| -> Result<i32> { Ok(self.store.db.prepare_cached(sql)?.get_status(StatementStatus::VmStep)) };
            Ok((of(&bulk_by_index())?, of(BULK_BY_READING)?))
        }
    }

    /// Twenty matches, none written to, in a mailbox of `others` more messages: the steps taken by
    /// the index, by reading, and by the statement each match was asked with before.
    fn cost(others: usize) -> Result<(i32, i32, i32)> {
        let mut p = Profile::new(&["a"])?;
        let tx = p.store.db.unchecked_transaction()?;
        for i in 0..others {
            let (id, from) = (format!("o{i}"), format!("other{i}@else.test"));
            p.mail(&Mail { a: "a", id: &id, name: "Other", from: Some(&from), bits: 1, promotion: false })?;
        }
        tx.commit()?;
        for i in 0..20 {
            let (id, from) = (format!("m{i}"), format!("ann{i}@people.test"));
            p.mail(&Mail { a: "a", id: &id, name: "Ann", from: Some(&from), bits: 1, promotion: false })?;
            p.person("a", "Ann", &from, i, false)?;
        }
        p.index_all()?;
        assert_eq!(p.names(None, "ann", 6)?.len(), 6);
        let (index, reading) = p.steps()?;
        let mut old = p.store.db.prepare(BULK_BY_READING)?;
        for i in 0..20 {
            assert!(!old.query_row(params!["a", format!("ann{i}@people.test")], |r| r.get::<_, bool>(0))?);
        }
        let old = old.get_status(StatementStatus::VmStep);
        Ok((index, reading, old))
    }
    #[test]
    fn a_letter_typed_does_not_read_every_message() -> Result<()> {
        let (small, big) = (cost(200)?, cost(2000)?);
        // Before: every match read the whole mailbox, so ten times the mail was ten times the work.
        assert!(big.2 > 20 * 2000 && big.2 > 5 * small.2, "{small:?} {big:?}");
        // Now: the same few steps in either, and nothing read whole.
        assert!(big.0 > 0 && big.0 < 1000 && big.0 <= small.0 + 50, "{small:?} {big:?}");
        assert_eq!((small.1, big.1), (0, 0));
        Ok(())
    }
    #[test]
    fn only_as_many_people_are_asked_about_as_are_shown() -> Result<()> {
        let mut p = Profile::new(&["a"])?;
        for i in 0..20 {
            let (id, from) = (format!("m{i}"), format!("ann{i}@people.test"));
            p.mail(&Mail { a: "a", id: &id, name: "Ann", from: Some(&from), bits: 1, promotion: false })?;
            p.person("a", "Ann", &from, i, false)?;
        }
        p.index_all()?;
        assert_eq!(p.names(None, "ann", 1)?, ["ann19@people.test"]);
        let one = p.steps()?.0;
        assert_eq!(p.names(None, "ann", 6)?.len(), 6);
        let six = p.steps()?.0 - one;
        assert!(one > 0 && six <= 7 * one, "{one} {six}");
        Ok(())
    }
    #[test]
    fn the_same_people_as_by_reading_every_message() -> Result<()> {
        let mut p = Profile::new(&["a", "b", "c"])?;
        // (name, stored sender, signal bits, promotion, last seen, written to, account)
        let mail = [
            ("Ann Lee", "Ann.Lee@People.TEST", 1, false, 90, false, "a"),
            ("Ann Shop", "ann@shop.test", 1 | 2, false, 95, false, "a"),
            ("Ann Sale", "ann@sale.test", 1, true, 94, false, "a"),
            ("Ann Digest", "ann@digest.test", 1 | 4, false, 93, true, "a"),
            ("Ann Bulk", "ANN@BULK.test", 1 | 8, false, 92, false, "a"),
            ("Ann Campaign", "ann@campaign.test", 1 | 32, false, 91, false, "a"),
            // Automatic, a reply token, files: none of these is bulk.
            ("Ann Robot", "ann@robot.test", 1 | 16 | 64 | 128, false, 89, false, "a"),
            ("Ann Desk", "info@ann.test", 1, false, 88, false, "a"),
            ("Ann Help", "help+7@ann.test", 1, false, 87, true, "a"),
            ("Ann Quote", "\"ann\"@quote.test", 1 | 2, false, 86, false, "a"),
            ("Ann Marks", "_@-", 1 | 2, false, 85, false, "a"),
            ("Ann Local", "ann.b@localhost", 1 | 2, false, 84, false, "a"),
            ("Änn Ünal", "änn@ünal.test", 1 | 2, false, 83, false, "a"),
            ("Ann Почта", "анна@почта.рф", 1 | 2, false, 82, false, "a"),
            // The same last seen: by address.
            ("Ann Tie", "ann.z@tie.test", 1, false, 70, false, "a"),
            ("Ann Tie", "ann.y@tie.test", 1, false, 70, false, "a"),
            // The same ids and people in other accounts, bulk in one and not in the other.
            ("Ann Lee", "ann.lee@people.test", 1 | 2, false, 99, false, "b"),
            ("Ann Shop", "ann@shop.test", 1, false, 60, false, "b"),
            ("Ann Sale", "ann@sale.test", 1, false, 50, true, "c"),
        ];
        for (i, &(name, from, bits, promotion, at, written, a)) in mail.iter().enumerate() {
            let id = format!("m{}", i % 16);
            p.mail(&Mail { a, id: &id, name, from: Some(from), bits, promotion })?;
            p.person(a, name, from, at, written)?;
        }
        // Senders that only look like those above: a longer address, spaces around it, none at all.
        p.mail(&Mail { a: "a", id: "x1", name: "Ann", from: Some("ann.lee@people.test.shop.test"), bits: 1 | 2, promotion: false })?;
        p.mail(&Mail { a: "a", id: "x2", name: "Ann", from: Some(" ann.lee@people.test "), bits: 1 | 2, promotion: false })?;
        p.mail(&Mail { a: "a", id: "x3", name: "ann.lee@people.test", from: None, bits: 1 | 2, promotion: true })?;
        let long = "a".repeat(500);
        let queries = ["a", "ann", "ANN", " ann ", "änn", "ann lee", "shop", "ann@", "анна", "_", "\"ann", "zz", "", long.as_str()];
        let check = |p: &Profile, when: &str| -> Result<()> {
            for q in queries {
                for account in [None, Some("a"), Some("b"), Some("c"), Some("gone")] {
                    for limit in [1, 3, 6, 32] {
                        assert_eq!(p.names(account, q, limit)?, p.names_by_reading(account, q, limit)?, "{when}: {q:?} in {account:?}, {limit}");
                    }
                }
            }
            // As it has always been, written out.
            assert_eq!(p.names(Some("a"), "ann", 32)?, ["ann@digest.test", "help+7@ann.test", "ann.lee@people.test", "ann@robot.test", "ann.y@tie.test", "ann.z@tie.test"], "{when}");
            assert_eq!(p.names(None, "ann", 32)?, ["ann@digest.test", "help+7@ann.test", "ann@sale.test", "ann.lee@people.test", "ann@robot.test", "ann.y@tie.test", "ann.z@tie.test", "ann@shop.test"], "{when}");
            Ok(())
        };
        check(&p, "nothing indexed yet")?;
        p.index_all()?;
        check(&p, "all indexed")?;
        // Some waiting again, as after a change to them.
        p.store.db.execute("UPDATE entries SET preview='new' WHERE row_id%2", [])?;
        assert!(p.store.search_backlog()? > 0);
        check(&p, "half indexed")?;
        Ok(())
    }
    #[test]
    fn a_sender_is_bulk_as_soon_as_the_mail_is_stored() -> Result<()> {
        let mut p = Profile::new(&["a"])?;
        p.mail(&Mail { a: "a", id: "m1", name: "Ann", from: Some("ann@shop.test"), bits: 1, promotion: false })?;
        p.person("a", "Ann", "ann@shop.test", 1, false)?;
        p.index_all()?;
        assert_eq!(p.names(None, "ann", 6)?, ["ann@shop.test"]);
        p.mail(&Mail { a: "a", id: "m2", name: "Ann", from: Some("Ann@Shop.test"), bits: 1 | 4, promotion: false })?;
        assert!(p.names(None, "ann", 6)?.is_empty(), "waiting for the index");
        p.index_all()?;
        assert!(p.names(None, "ann", 6)?.is_empty(), "indexed");
        p.store.db.execute("DELETE FROM entries WHERE id='m2'", [])?;
        assert_eq!(p.names(None, "ann", 6)?, ["ann@shop.test"]);
        Ok(())
    }
}
