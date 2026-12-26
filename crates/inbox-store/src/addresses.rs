//! The other addresses of an IMAP account: aliases, and addresses on the person's own domains that
//! arrive in the same mailbox (iCloud, Fastmail, a host's catch-all). No mail server says which
//! those are, so they are the person's word alone: one they confirmed, or one they typed. Gmail's
//! list comes from Google and is kept in `send_as` (google.rs).
use super::*;
pub use inbox_api::mail::SuggestedAddress;
use std::collections::{BTreeMap, BTreeSet};


/// At most this many addresses beside its first one an account can have.
pub const MOST: usize = 100;
/// How many messages of the account's newest conversations are read for suggestions, and how many are made.
const READ: i64 = 20_000;
const SUGGESTED: usize = 8;
/// An address that only ever received mail is suggested once this many different senders' domains
/// wrote to it alone: one shop's private relay address, or a friend copied in, never gets there.
const SENDERS: usize = 3;

impl Store {
    pub(crate) fn init_addresses(&self) -> Result<()> {
        // `confirmed` 0: said not to be theirs, or taken off again. Never suggested, never sent from.
        self.db.execute_batch("CREATE TABLE IF NOT EXISTS account_address(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,address TEXT NOT NULL COLLATE NOCASE,name TEXT NOT NULL,confirmed INTEGER NOT NULL,at_ms INTEGER NOT NULL,PRIMARY KEY(a,address))")?;
        Ok(())
    }
    fn has_addresses(&self) -> Result<bool> {
        // A profile from before, opened to read.
        Ok(self.db.table_exists(Some(c"main"), c"account_address")?)
    }
    /// The addresses confirmed for an IMAP account beside its first one, oldest first: (address, name).
    pub(crate) fn confirmed_addresses(&self, a: &str) -> Result<Vec<(String, String)>> {
        if !self.has_addresses()? {
            return Ok(vec![]);
        }
        Ok(self
            .db
            .prepare_cached("SELECT address,name FROM account_address WHERE a=?1 AND confirmed ORDER BY at_ms,address")?
            .query_map([a], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }
    /// Whether the account's sending server puts the sign-in address in place of a From it doesn't
    /// know, without a word (Gmail with an app password). No other address can go out from there.
    pub fn rewrites_from(&self, a: &str) -> Result<bool> {
        let smtp = if self.db.table_exists(Some(c"main"), c"smtp_settings")? { self.smtp(a)? } else { None };
        if let Some(cfg) = smtp {
            return Ok(inbox_api::rewrites_from(&cfg.host));
        }
        let imap: Option<(String, String)> = self.db.query_row("SELECT host,server_caps FROM imap_accounts WHERE a=?1", [a], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        Ok(imap.is_some_and(|(host, caps)| inbox_api::rewrites_from(&host) || caps.split_whitespace().any(|c| c.eq_ignore_ascii_case("X-GM-EXT-1"))))
    }
    /// The person says which addresses are theirs on this IMAP account and which aren't, or no longer
    /// (those are out of From, and never suggested again): all, or none. Answers those that changed
    /// their meaning; the conversations with them are filed again by `resort_about`.
    pub fn change_addresses(&mut self, a: &str, confirm: &[(String, String)], drop: &[String], now: i64) -> Result<Vec<String>> {
        if self.imap_host(a)?.is_none() {
            return Err(Error::Invalid("not an IMAP account"));
        }
        if !confirm.is_empty() && self.rewrites_from(a)? {
            return Err(Error::Invalid("from rewritten"));
        }
        let first = self.own_address(a)?.unwrap_or_default();
        if drop.iter().any(|v| v.eq_ignore_ascii_case(&first)) {
            return Err(Error::Invalid("the account's own address"));
        }
        // An address that is an account of its own here is that account's: its mail, its server.
        let others: BTreeSet<String> = self
            .db
            .prepare("SELECT lower(endpoint) FROM accounts WHERE id!=?1 AND endpoint IS NOT NULL UNION SELECT lower(username) FROM imap_accounts WHERE a!=?1 AND instr(username,'@')>0")?
            .query_map([a], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if confirm.iter().any(|(v, _)| others.contains(&v.to_lowercase())) {
            return Err(Error::Invalid("address elsewhere"));
        }
        let before: BTreeSet<String> = self.confirmed_addresses(a)?.into_iter().map(|(v, _)| v.to_lowercase()).collect();
        let tx = self.db.transaction()?;
        for v in drop {
            tx.execute("INSERT INTO account_address VALUES(?1,?2,'',0,?3) ON CONFLICT(a,address) DO UPDATE SET confirmed=0,at_ms=excluded.at_ms", params![a, v, now])?;
            tx.execute("DELETE FROM default_from WHERE a=?1 AND address=?2", params![a, v])?;
        }
        for (v, name) in confirm.iter().filter(|(v, _)| !v.eq_ignore_ascii_case(&first)) {
            tx.execute(
                "INSERT INTO account_address VALUES(?1,?2,?3,1,?4) ON CONFLICT(a,address) DO UPDATE SET address=excluded.address,name=excluded.name,at_ms=CASE WHEN confirmed THEN at_ms ELSE excluded.at_ms END,confirmed=1",
                params![a, v, name, now],
            )?;
            // Said again to be theirs: what the server did to its mail until now counts no more.
            tx.execute("UPDATE identity_check SET at_ms=?3,passed=1,why=NULL WHERE a=?1 AND address=?2", params![a, v, now])?;
        }
        let after: BTreeSet<String> = tx.prepare("SELECT lower(address) FROM account_address WHERE a=?1 AND confirmed")?.query_map([a], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        if after.len() > MOST {
            return Err(Error::Invalid("too many addresses"));
        }
        Self::publish(&tx, true)?;
        tx.commit()?;
        Ok(before.symmetric_difference(&after).cloned().collect())
    }
    /// Files again the conversations with one of these addresses in them, for who wrote and who was
    /// written to has changed its meaning: `n` of the account's conversations looked at, the newest
    /// first, from `after` on. Only the inbox's own month is sorted by who somebody is (filing.rs);
    /// everything else asks as it reads. Answers the conversations, with whether one of the addresses
    /// has the last word there, and where to go on (None: done). They are shown as they are filed now by the
    /// `put_thread_triages` that follows, which publishes the whole portion once.
    #[allow(clippy::type_complexity)]
    pub fn resort_about(&mut self, a: &str, addresses: &[String], after: Option<(i64, String)>, n: usize, now_ms: i64) -> Result<(Vec<(String, bool)>, Option<(i64, String)>)> {
        let list = serde_json::to_string(addresses).map_err(|_| Error::Invalid("addresses"))?;
        let (ms, id) = after.unwrap_or((i64::MAX, String::new()));
        let looked: Vec<(String, i64, bool, bool)> = self
            .db
            .prepare_cached(
                "SELECT c.id,c.last_ms,
                   EXISTS(SELECT 1 FROM entries e WHERE e.a=c.a AND e.conversation=c.id AND (lower(e.endpoint) IN (SELECT value FROM json_each(?6))
                     OR EXISTS(SELECT 1 FROM recipients r WHERE (r.a,r.entry)=(e.a,e.id) AND lower(r.endpoint) IN (SELECT value FROM json_each(?6))))),
                   coalesce(lower((SELECT e.endpoint FROM entries e WHERE e.a=c.a AND e.conversation=c.id ORDER BY e.date_ms DESC,e.id DESC LIMIT 1)) IN (SELECT value FROM json_each(?6)),0)
                 FROM conversations c INDEXED BY by_date
                 WHERE c.a=?1 AND c.last_ms>=?2 AND c.last_ms<=?3 AND (c.last_ms<?3 OR c.id>?4) ORDER BY c.last_ms DESC,c.a,c.id LIMIT ?5",
            )?
            .query_map(params![a, crate::projection::inbox_cutoff(now_ms), ms, id, n as i64, list], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let next = if looked.len() < n { None } else { looked.last().map(|(id, ms, ..)| (*ms, id.clone())) };
        let about: Vec<(String, bool)> = looked.into_iter().filter(|(_, _, about, _)| *about).map(|(id, _, _, last)| (id, last)).collect();
        if !about.is_empty() {
            let tx = self.db.transaction()?;
            if tx.table_exists(Some(c"main"), c"projection_dirty")? {
                let mut mark = tx.prepare("INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)")?;
                for (c, _) in &about {
                    mark.execute([a, c])?;
                }
                drop(mark);
                crate::filing::file_dirty(&tx)?;
            }
            tx.commit()?;
        }
        Ok((about, next))
    }
    /// An account by its key, or by the name it goes by when no other has it. (The demo's own, which
    /// nobody sees any more beside a real account, are none of them.)
    pub fn find_account(&self, name: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .prepare_cached("WITH here AS (SELECT id,name FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
                SELECT id FROM here WHERE id=?1 OR (name=?1 AND (SELECT count(*) FROM here WHERE name=?1)=1) ORDER BY id=?1 DESC LIMIT 1")?
            .query_row([name], |r| r.get(0))
            .optional()?)
    }
    /// Addresses that look like the person's on this IMAP account, by its own mail: what was sent
    /// from them, and what was written to them alone. The likeliest first.
    pub fn suggested_addresses(&self, a: &str) -> Result<Vec<SuggestedAddress>> {
        if self.imap_host(a)?.is_none() || !self.has_addresses()? || self.rewrites_from(a)? {
            return Ok(vec![]);
        }
        let mut seen = self.tally(a)?;
        // Lists, spam and drafts say nothing of whose an address is.
        let mut st = self.db.prepare_cached(
            "WITH newest AS MATERIALIZED (SELECT e.id,e.author,e.endpoint,e.date_ms FROM conversations c INDEXED BY by_date CROSS JOIN entries e ON (e.a,e.conversation)=(c.a,c.id) WHERE c.a=?1 ORDER BY c.last_ms DESC LIMIT ?2)
             SELECT n.author,lower(trim(coalesce(n.endpoint,''))),
               EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(?1,n.id) AND b.role='sent'),
               coalesce((SELECT s.bits FROM mail_signals s WHERE (s.a,s.entry)=(?1,n.id)),0),
               (SELECT json_group_array(DISTINCT lower(trim(r.endpoint))) FROM recipients r WHERE (r.a,r.entry)=(?1,n.id) AND r.endpoint IS NOT NULL),
               (SELECT h.delivered_to FROM compose_headers h WHERE (h.a,h.entry)=(?1,n.id))
             FROM newest n
             WHERE NOT EXISTS(SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) WHERE (m.a,m.entry)=(?1,n.id) AND b.role IN ('junk','trash','drafts'))
             ORDER BY n.date_ms DESC",
        )?;
        let mut rows = st.query(params![a, READ])?;
        while let Some(r) = rows.next()? {
            let (author, from, sent, bits): (String, String, bool, i64) = (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
            let list = |v: Option<String>| -> Vec<String> { v.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default() };
            let head = s::AddressHead {
                sent,
                name: if author.trim().eq_ignore_ascii_case(&from) { String::new() } else { author.trim().to_owned() },
                from,
                to: list(r.get(4)?),
                delivered_to: list(r.get(5)?).into_iter().map(|v| v.trim().to_lowercase()).collect(),
                list: s::Signals::from_bits(bits).list,
            };
            seen.see(&head);
        }
        drop(rows);
        self.likeliest(a, seen)
    }
    /// The same from the address lines the server gave of its newest mail, before that mail is here.
    pub fn suggested_from(&self, a: &str, heads: &[s::AddressHead]) -> Result<Vec<SuggestedAddress>> {
        if self.imap_host(a)?.is_none() || !self.has_addresses()? || self.rewrites_from(a)? {
            return Ok(vec![]);
        }
        let mut seen = self.tally(a)?;
        heads.iter().for_each(|h| seen.see(h));
        self.likeliest(a, seen)
    }
    fn tally(&self, a: &str) -> Result<Tally> {
        let mut known: BTreeSet<String> = self.every_own_address()?;
        for v in self.db.prepare_cached("SELECT lower(address) FROM account_address WHERE a=?1")?.query_map([a], |r| r.get::<_, String>(0))? {
            known.insert(v?);
        }
        Ok(Tally { known, ..Tally::default() })
    }
    fn likeliest(&self, a: &str, t: Tally) -> Result<Vec<SuggestedAddress>> {
        let mut out: Vec<SuggestedAddress> = vec![];
        for (address, s) in t.seen {
            // Someone the person writes to is someone else, unless they send from it too.
            let other = s.sent == 0
                && (t.written_to.contains(&address)
                    || self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM correspondent WHERE a=?1 AND address=?2 AND written)")?.query_row([a, &address], |r| r.get::<_, bool>(0))?);
            if s.sent > 0 || (s.from.len() >= SENDERS && !other) {
                out.push(SuggestedAddress { address, name: s.name, sent: s.sent, received: s.received });
            }
        }
        out.sort_by(|x, y| (y.sent, y.received, &x.address).cmp(&(x.sent, x.received, &y.address)));
        out.truncate(SUGGESTED);
        Ok(out)
    }
}
/// What an account's mail says of each address that isn't known to be the person's.
#[derive(Default)]
struct Tally {
    known: BTreeSet<String>,
    seen: BTreeMap<String, Seen>,
    written_to: BTreeSet<String>,
}
#[derive(Default)]
struct Seen {
    name: String,
    sent: usize,
    received: usize,
    from: BTreeSet<String>,
}
impl Tally {
    fn see(&mut self, h: &s::AddressHead) {
        if h.sent {
            self.written_to.extend(h.to.iter().cloned());
            if inbox_mail::plain_address(&h.from) && !self.known.contains(&h.from) {
                let s = self.seen.entry(h.from.clone()).or_default();
                s.sent += 1;
                if s.name.is_empty() {
                    s.name = s::tidy_name(&h.name);
                }
            }
            return;
        }
        // Their own mail, kept in the archive with what it answers: whom they write to, too.
        if self.known.contains(&h.from) {
            self.written_to.extend(h.to.iter().cloned());
            return;
        }
        if h.list {
            return;
        }
        // Written to one address and it isn't a known one of theirs, yet it is in their mailbox;
        // or the server says itself which of the addresses it delivered to.
        let only = match h.to.as_slice() {
            [one] => Some(one),
            _ => h.to.iter().find(|v| h.delivered_to.contains(v)),
        };
        if let Some(to) = only.filter(|v| inbox_mail::plain_address(v) && !self.known.contains(*v) && **v != h.from) {
            let s = self.seen.entry(to.clone()).or_default();
            s.received += 1;
            if let Some((_, domain)) = h.from.rsplit_once('@') {
                s.from.insert(domain.to_owned());
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    struct Profile(std::path::PathBuf);
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }
    const ME: &str = "jordan@icloud.example";

    fn setup(name: &str) -> (Profile, Store) {
        let dir = Profile(std::env::temp_dir().join(format!("inbox-addresses-{name}-{}", std::process::id())));
        let _left = std::fs::remove_dir_all(&dir.0);
        let mut st = Store::create(&dir.0, None, true).expect("create");
        st.init_credentials().expect("credentials");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");
        let folder = |key: &str, role| s::Collection { key: key.into(), name: key.into(), role };
        let found = s::Discovery {
            account: "a".into(),
            name: "iCloud".into(),
            source_kind: "imap".into(),
            identity: s::Actor { name: "Jordan Reed".into(), endpoint: Some(ME.into()) },
            mark_hue: 0.5,
            filing: s::Filing::Folders,
            capabilities: vec![],
            stream: "main".into(),
            collections: vec![folder("inbox", s::Role::Inbox), folder("sent", s::Role::Sent), folder("junk", s::Role::Junk)],
            label_colors: vec![],
        };
        let server = ImapAccount {
            name: "a".into(), display: "iCloud".into(), host: "imap.icloud.example".into(), port: 993, tls: "implicit".into(), user: ME.into(), ca: None,
            credential: "none".into(), file: true, caps: String::new(), oauth: None, writes: false, imap_public: false, smtp_public: false,
        };
        st.reserve_credential(&server).expect("handle");
        st.add_imap(&server, &found).expect("account");
        (dir, st)
    }
    /// The copy of a mailbox that a linked computer sends is found by the mailbox, not by its name,
    /// until it has a sign-in here.
    #[test]
    fn a_copied_mailbox_is_known_by_the_mailbox() {
        let (_dir, st) = setup("copied");
        assert_eq!(st.copied_mailbox("imap.icloud.example", 993, ME).expect("asked"), None);
        st.init_mesh_store().expect("mesh");
        st.db.execute_batch(crate::repl::IMPORT_SCHEMA).expect("imports");
        // As it comes from the computer that fetches it: the account without its sign-in.
        let crate::repl::Item::Catalog(sent) = crate::repl::catalog(&st.db, "a").expect("catalog") else { panic!("a catalog") };
        st.db.execute("INSERT INTO peer_catalog VALUES('a',?1)", [serde_json::to_string(&sent).expect("json")]).expect("kept");
        assert_eq!(st.copied_mailbox("imap.icloud.example", 993, ME).expect("asked"), None, "it's signed in to here");
        st.db.execute("DELETE FROM imap_accounts", []).expect("signed out");
        let found = Some(("a".to_owned(), "iCloud".to_owned(), ME.to_owned()));
        assert_eq!(st.copied_mailbox("IMAP.icloud.example.", 993, ME).expect("asked"), found);
        assert_eq!(st.copied_mailbox("imap.icloud.example", 993, "Jordan@iCloud.example").expect("asked"), found);
        assert_eq!(st.copied_mailbox("imap.icloud.example", 993, "someone@icloud.example").expect("asked"), None);
        assert_eq!(st.copied_mailbox("imap.other.example", 993, ME).expect("asked"), None);
        // By another way in, or in capitals: its address is known all the same.
        assert!(st.copied_address("Jordan@iCloud.example").expect("asked") && !st.copied_address("someone@icloud.example").expect("asked"));
    }
    /// The demo's accounts stay in a mailbox that began as one, unseen: a name they have is still free.
    #[test]
    fn an_account_nobody_sees_takes_no_name() {
        let (_dir, st) = setup("unseen");
        st.db.execute_batch("INSERT INTO accounts VALUES('work','Work','synthetic','Work','demo@example.com',220,'labels',0),('b','Work','synthetic','Work','demo@example.org',220,'labels',0); UPDATE accounts SET name='Work' WHERE id='a'").expect("the demo's");
        assert_eq!(st.find_account("Work").expect("asked").as_deref(), Some("a"));
        st.db.execute("UPDATE accounts SET name='work' WHERE id='a'", []).expect("renamed");
        assert_eq!(st.find_account("work").expect("asked").as_deref(), Some("a"));
        st.db.execute_batch("PRAGMA foreign_keys=OFF; DELETE FROM accounts WHERE id='a'").expect("gone");
        assert_eq!(st.find_account("work").expect("asked").as_deref(), Some("work"), "alone they are what there is");
    }
    fn mail(st: &mut Store, id: &str, folder: &str, from: (&str, &str), to: &[&str], list: bool) {
        let who = |v: &str| s::Actor { name: v.into(), endpoint: Some(v.into()) };
        let changes = vec![
            s::Change::Conversation(s::Conversation { key: format!("c-{id}"), title: "Hello".into(), last_ms: 1_000, category: "People".into(), team: false }),
            s::Change::Entry(s::Entry {
                size_estimate: None, key: id.into(), conversation: format!("c-{id}"),
                author: s::Actor { name: from.0.into(), endpoint: Some(from.1.into()) },
                to: to.iter().map(|v| who(v)).collect(), cc: vec![], date_ms: 1_000, preview: "Hello".into(), unread: false, starred: false,
                collections: vec![folder.into()], parts: vec![], quoted: None, invite: None,
            }),
        ];
        st.ingest("a", "main", s::ChangePage { changes, end: s::PageEnd::Complete(id.into()) }).expect("ingest");
        if list {
            let bits = s::Signals { known: true, list: true, ..Default::default() }.bits();
            st.db.execute("INSERT INTO mail_signals VALUES('a',?1,?2)", params![id, bits]).expect("signals");
        }
    }
    fn addresses(v: &[SuggestedAddress]) -> Vec<&str> {
        v.iter().map(|x| x.address.as_str()).collect()
    }

    #[test]
    fn their_own_mail_says_which_addresses_may_be_theirs() {
        let (_dir, mut st) = setup("suggest");
        mail(&mut st, "s1", "sent", ("Jordan at Fieldnote", "Jordan@Fieldnote.example"), &["ana@work.example"], false);
        for n in 0..4 {
            mail(&mut st, &format!("p{n}"), "inbox", ("Someone", &format!("x@shop{n}.example")), &["jordan@postbox.example"], false);
            // A list many write to, spam, and a private address one shop alone knows.
            mail(&mut st, &format!("l{n}"), "inbox", ("Someone", &format!("x@member{n}.example")), &["talk@list.example"], true);
            mail(&mut st, &format!("j{n}"), "junk", ("Someone", &format!("x@spam{n}.example")), &["guess@postbox.example"], false);
            mail(&mut st, &format!("h{n}"), "inbox", ("Shop", "news@shop.example"), &["k3xq@relay.example"], false);
            // A friend they write to, whom others write to in mail they are copied in on.
            mail(&mut st, &format!("f{n}"), "inbox", ("Someone", &format!("x@friend{n}.example")), &["ana@work.example"], false);
        }
        let v = st.suggested_addresses("a").expect("suggested");
        assert_eq!(addresses(&v), ["jordan@fieldnote.example", "jordan@postbox.example"]);
        assert_eq!((v[0].name.as_str(), v[0].sent, v[1].received), ("Jordan at Fieldnote", 1, 4));
        // Suggested is not confirmed: neither theirs nor one to send from.
        assert_eq!(st.every_own_address().expect("own").into_iter().collect::<Vec<_>>(), [ME]);
        assert!(st.select_from("a", Some("jordan@fieldnote.example"), &[]).is_err());
    }

    #[test]
    fn a_confirmed_address_is_theirs_everywhere_and_a_dropped_one_nowhere() {
        let (_dir, mut st) = setup("confirm");
        mail(&mut st, "m1", "inbox", ("Ana", "ana@work.example"), &["jordan@fieldnote.example"], false);
        assert_eq!(st.arrived_at("a", "m1").expect("read"), None);
        st.change_addresses("a", &[("jordan@fieldnote.example".into(), "".into())], &[], 5).expect("confirm");
        st.change_addresses("a", &[("hello@fieldnote.example".into(), "Fieldnote".into())], &[], 6).expect("confirm");
        let ids = st.identities("a").expect("identities");
        assert_eq!(ids.iter().map(|i| (i.address.as_str(), i.name.as_str(), i.default)).collect::<Vec<_>>(), [(ME, "Jordan Reed", true), ("jordan@fieldnote.example", "Jordan Reed", false), ("hello@fieldnote.example", "Fieldnote", false)]);
        assert_eq!(st.arrived_at("a", "m1").expect("read").as_deref(), Some("jordan@fieldnote.example"));
        // Answered from where it came; new mail from the one chosen for it.
        assert_eq!(st.select_from("a", None, &["Jordan <jordan@fieldnote.example>".into()]).expect("from").address, "jordan@fieldnote.example");
        st.set_default_from("a", Some("hello@fieldnote.example")).expect("default");
        assert_eq!(st.select_from("a", None, &[]).expect("from").address, "hello@fieldnote.example");
        assert!(st.every_own_address().expect("own").contains("hello@fieldnote.example"));

        st.change_addresses("a", &[], &["HELLO@fieldnote.example".into()], 7).expect("drop");
        assert_eq!(st.select_from("a", None, &[]).expect("from").address, ME, "the first address again");
        assert!(st.select_from("a", Some("hello@fieldnote.example"), &[]).is_err());
        assert!(!st.every_own_address().expect("own").contains("hello@fieldnote.example"));
        // Said once: never suggested again, though it may be typed.
        mail(&mut st, "s1", "sent", ("Fieldnote", "hello@fieldnote.example"), &["ana@work.example"], false);
        assert!(st.suggested_addresses("a").expect("suggested").is_empty());
        st.change_addresses("a", &[("hello@fieldnote.example".into(), "".into())], &[], 8).expect("typed");
        assert_eq!(st.identities("a").expect("identities").len(), 3);
        assert!(st.change_addresses("a", &[], &[ME.into()], 9).is_err(), "the account's own stays");
    }

    #[test]
    fn a_profile_from_before_opens_and_takes_one() {
        let (dir, mut st) = setup("before");
        st.db.execute_batch("DROP TABLE account_address").expect("as schema 29 left it");
        assert_eq!(st.confirmed_addresses("a").expect("read"), []);
        drop(st);
        st = Store::open(&dir.0, true).expect("open");
        st.change_addresses("a", &[("jordan@fieldnote.example".into(), "".into())], &[], 5).expect("confirm");
        assert_eq!(st.identities("a").expect("identities").len(), 2);
    }

    /// A second IMAP account beside the first.
    fn another(st: &mut Store, name: &str, address: &str) {
        let found = s::Discovery {
            account: name.into(), name: name.into(), source_kind: "imap".into(), identity: s::Actor { name: "Jordan Reed".into(), endpoint: Some(address.into()) },
            mark_hue: 0.5, filing: s::Filing::Folders, capabilities: vec![], stream: "main".into(), collections: vec![], label_colors: vec![],
        };
        let server = ImapAccount {
            name: name.into(), display: name.into(), host: "imap.work.example".into(), port: 993, tls: "implicit".into(), user: address.into(), ca: None,
            credential: format!("none-{name}"), file: true, caps: String::new(), oauth: None, writes: false, imap_public: false, smtp_public: false,
        };
        st.add_imap(&server, &found).expect("account");
    }
    fn say(st: &mut Store, address: &str) -> Result<Vec<String>> {
        st.change_addresses("a", &[(address.into(), String::new())], &[], 5)
    }

    #[test]
    fn an_address_that_is_an_account_of_its_own_is_not_taken() {
        let (_dir, mut st) = setup("elsewhere");
        another(&mut st, "b", "jordan@work.example");
        assert!(matches!(say(&mut st, "Jordan@Work.example"), Err(Error::Invalid("address elsewhere"))));
        // All or none: the one beside it isn't taken either.
        assert!(st.change_addresses("a", &[("hello@fieldnote.example".into(), String::new()), ("jordan@work.example".into(), String::new())], &[], 5).is_err());
        assert_eq!(st.confirmed_addresses("a").expect("read"), []);
        assert_eq!(say(&mut st, "hello@fieldnote.example").expect("taken"), ["hello@fieldnote.example"]);
        assert!(say(&mut st, "hello@fieldnote.example").expect("again").is_empty(), "nothing changed its meaning");
    }

    /// Gmail takes a From it doesn't know and sends from the sign-in address: the app would say one
    /// address and the mail another.
    #[test]
    fn nothing_is_taken_where_the_server_puts_its_own_address() {
        let (_dir, mut st) = setup("gmail");
        mail(&mut st, "s1", "sent", ("Jordan", "jordan@fieldnote.example"), &["ana@work.example"], false);
        assert_eq!(st.suggested_addresses("a").expect("suggested").len(), 1);
        say(&mut st, "hello@fieldnote.example").expect("taken by a server that refuses");
        st.db.execute("INSERT INTO smtp_settings(a,host,port,starttls,username,credential,sent,append_copy) VALUES('a','smtp.gmail.com',465,0,?1,NULL,'sent',0)", [ME]).expect("another server");
        assert!(st.suggested_addresses("a").expect("suggested").is_empty());
        assert!(matches!(say(&mut st, "jordan@fieldnote.example"), Err(Error::Invalid("from rewritten"))));
        // One confirmed before is still theirs, and nothing goes from it; it can be taken off.
        assert!(st.own_addresses("a").expect("own").contains(&"hello@fieldnote.example".to_owned()));
        assert!(st.select_from("a", Some("hello@fieldnote.example"), &[]).is_err());
        assert_eq!(st.select_from("a", None, &["hello@fieldnote.example".into()]).expect("from").address, ME);
        st.change_addresses("a", &[], &["hello@fieldnote.example".into()], 6).expect("taken off");
        // Without a sending server yet, by what the mail server says of itself.
        st.db.execute_batch("DELETE FROM smtp_settings; UPDATE imap_accounts SET server_caps='IMAP4rev1 X-GM-EXT-1'").expect("Gmail");
        assert!(st.rewrites_from("a").expect("read"));
    }

    #[test]
    fn mail_to_a_tagged_address_is_answered_from_its_own() {
        let (_dir, mut st) = setup("tag");
        say(&mut st, "hello@fieldnote.example").expect("confirm");
        st.set_default_from("a", Some("hello@fieldnote.example")).expect("default");
        assert_eq!(st.select_from("a", None, &["jordan+shop@icloud.example".into()]).expect("from").address, ME);
        assert_eq!(st.select_from("a", None, &["ana@work.example".into()]).expect("from").address, "hello@fieldnote.example");
    }

    /// Anybody can write Delivered-To into a mail: enough of them get an address asked about, and no more.
    #[test]
    fn a_forged_delivery_is_asked_about_and_nothing_else() {
        let (_dir, mut st) = setup("forged");
        for n in 0..5 {
            mail(&mut st, &format!("x{n}"), "inbox", ("Crook", &format!("x@crook{n}.example")), &["ceo@victim.example", ME], false);
            st.db.execute("INSERT OR REPLACE INTO compose_headers(a,entry,mid,refs,reply_to,subject,delivery_addresses,delivered_to) VALUES('a',?1,?1,'[]','[]','',?2,?2)", params![format!("x{n}"), "[\"ceo@victim.example\"]"]).expect("headers");
        }
        let v = st.suggested_addresses("a").expect("suggested");
        assert_eq!((v[0].address.as_str(), v[0].sent), ("ceo@victim.example", 0), "never one they sent from, so never ticked");
        assert!(!st.every_own_address().expect("own").contains("ceo@victim.example"));
        assert!(st.select_from("a", Some("ceo@victim.example"), &[]).is_err());
        assert_eq!(st.select_from("a", None, &["ceo@victim.example".into()]).expect("from").address, ME);
    }

    /// A profile of schema 29 knows new mail by a trigger that doesn't ask about these addresses.
    #[test]
    fn the_arrival_trigger_is_made_again_once_and_knows_them() {
        let (dir, mut st) = setup("trigger");
        let sql = |st: &Store| st.db.query_row("SELECT sql FROM sqlite_master WHERE name='watcher_incoming'", [], |r| r.get::<_, String>(0)).expect("the trigger");
        let now = sql(&st);
        let line = now.lines().find(|l| l.contains("account_address")).expect("asks").to_owned();
        st.db.execute_batch(&format!("DROP TRIGGER watcher_incoming; {}", now.replace(&line, ""))).expect("as 29 made it");
        drop(st);
        st = Store::open(&dir.0, true).expect("open");
        st.init_credentials().expect("credentials");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");
        assert_eq!(sql(&st), now);
        say(&mut st, "jordan@fieldnote.example").expect("confirm");
        st.arrivals_from("a", 1_000).expect("caught up");
        mail(&mut st, "own", "inbox", ("Jordan", "jordan@fieldnote.example"), &[ME], false);
        mail(&mut st, "other", "inbox", ("Ana", "ana@work.example"), &[ME], false);
        let told: Vec<String> = st.db.prepare("SELECT entry FROM watcher_event WHERE kind='message.new'").expect("read").query_map([], |r| r.get(0)).expect("read").collect::<rusqlite::Result<_>>().expect("read");
        assert_eq!(told, ["other"], "their own mail is no news");
    }

    /// A computer linked before the table was there has the other marks already.
    #[test]
    fn a_computer_linked_before_hears_of_a_change() {
        let (_dir, mut st) = setup("linked");
        st.repl_enable().expect("linked");
        for t in ["account_address", "default_from"] {
            for e in ["INSERT", "UPDATE", "DELETE"] {
                st.db.execute_batch(&format!("DROP TRIGGER mesh_{t}_{e}")).expect("as it was linked");
            }
        }
        st.repl_enable().expect("started again, upgraded");
        let mut head = st.repl_enable().expect("head");
        let mut heard = |st: &mut Store, what: &str| {
            let at: u64 = st.db.query_row("SELECT max(seq) FROM repl_mark WHERE a='a' AND kind='k'", [], |r| r.get(0)).expect("mark");
            assert!(at > head, "{what} isn't told");
            head = at;
        };
        say(&mut st, "jordan@fieldnote.example").expect("confirm");
        heard(&mut st, "a confirmed address");
        st.set_default_from("a", Some("jordan@fieldnote.example")).expect("default");
        heard(&mut st, "the default");
        st.change_addresses("a", &[], &["jordan@fieldnote.example".into()], 6).expect("drop");
        heard(&mut st, "one taken off");
    }

    /// On a computer that only follows, the list is the fetching one's, and the default the one
    /// chosen here when there is one.
    #[test]
    fn a_follower_has_the_addresses_and_its_own_default() {
        let (_dir, mut st) = setup("lead");
        say(&mut st, "jordan@fieldnote.example").expect("confirm");
        st.set_default_from("a", Some("jordan@fieldnote.example")).expect("default");
        let catalog = st.catalog_json("a").expect("catalog");
        let (_dir2, st) = setup("follower");
        st.db.execute("INSERT INTO accounts(id,kind,name,identity_name,endpoint,hue,filing,archivable) VALUES('f','imap','F','Jordan Reed',?1,0,'folders',0)", [ME]).expect("account");
        st.db.execute_batch("CREATE TABLE IF NOT EXISTS repl_import(a TEXT PRIMARY KEY,seed TEXT)").expect("follows");
        st.db.execute("INSERT INTO peer_catalog VALUES('f',?1)", [catalog]).expect("catalog");
        let listed = |st: &Store| st.identities("f").expect("identities").into_iter().map(|i| (i.address, i.default)).collect::<Vec<_>>();
        assert_eq!(listed(&st), [("jordan@fieldnote.example".to_owned(), true), (ME.to_owned(), false)]);
        st.set_default_from("f", Some(ME)).expect("its own default");
        assert_eq!(listed(&st), [(ME.to_owned(), true), ("jordan@fieldnote.example".to_owned(), false)]);
    }

    /// The write itself changes no conversation; the portions after it do, the newest first, each once.
    #[test]
    fn what_changed_its_meaning_is_sorted_again_in_portions() {
        let (_dir, mut st) = setup("portions");
        let now = 1_000 + 86_400_000;
        for n in 0..7 {
            let (from, to) = if n % 2 == 0 { ("jordan@fieldnote.example", "ana@work.example") } else { ("ana@work.example", "eli@work.example") };
            mail(&mut st, &format!("m{n}"), "inbox", ("X", from), &[to], false);
        }
        let v = say(&mut st, "jordan@fieldnote.example").expect("confirm");
        let (mut got, mut after, mut rounds) = (vec![], None, 0);
        loop {
            let (some, next) = st.resort_about("a", &v, after, 3, now).expect("portion");
            got.extend(some);
            rounds += 1;
            after = next;
            if after.is_none() {
                break;
            }
        }
        assert_eq!((got, rounds), (["c-m0", "c-m2", "c-m4", "c-m6"].map(|c| (c.to_owned(), true)).to_vec(), 3));
        // Older than the inbox's month: left as it is.
        assert!(st.resort_about("a", &v, None, 3, now + 31 * 86_400_000).expect("portion").0.is_empty());
    }

    /// Only what can be added is asked about: an odd one refuses the whole answer it is in.
    #[test]
    fn an_address_that_could_not_be_added_is_not_suggested() {
        let (_dir, mut st) = setup("odd");
        for (n, odd) in ["jordan@fieldnote.example.", "jordan@.example", "jordan;x@fieldnote.example", "\"jordan\"@fieldnote.example", "jordan@fieldnote.example"].iter().enumerate() {
            mail(&mut st, &format!("s{n}"), "sent", ("Jordan", odd), &["ana@work.example"], false);
        }
        let v = st.suggested_addresses("a").expect("suggested");
        assert_eq!(addresses(&v), ["jordan@fieldnote.example"]);
    }

    /// What the server did to the last message counts, by when it was sent, not by when its copy was read.
    #[test]
    fn a_later_right_copy_takes_the_warning_back_and_an_old_one_read_again_does_not_bring_it() {
        let (_dir, mut st) = setup("lastcopy");
        const ALIAS: &str = "jordan@fieldnote.example";
        say(&mut st, ALIAS).expect("confirm");
        let copy = |st: &mut Store, id: &str, from: &str, due: i64| {
            st.db.execute("INSERT INTO submission(a,state,due,mid,draft,raw,envelope,sender,name,reply) VALUES('a','accepted',?2,?1,'{}',x'','[]',?3,'Jordan',0)", params![id, due, ALIAS]).expect("sent");
            mail(st, id, "sent", ("Jordan", from), &["ana@work.example"], false);
        };
        let read = |st: &mut Store, id: &str| {
            let tx = st.db.transaction().expect("write");
            crate::submission::reconcile_copy(&tx, "a", id, id).expect("read");
            tx.commit().expect("write");
        };
        let fact = |st: &Store| st.identity_facts("a").expect("facts").into_iter().find(|f| f.address == ALIAS).map(|f| (f.checked_ms, f.passed, f.why)).expect("the address");
        let (bad, good) = (Some("rewritten".to_owned()), None);
        copy(&mut st, "one", ME, 1_000);
        read(&mut st, "one");
        assert_eq!(fact(&st), (Some(1_000), Some(false), bad.clone()));
        // Read again: the same message, so the same time, and nothing new to tell.
        read(&mut st, "one");
        assert_eq!(fact(&st).0, Some(1_000));
        copy(&mut st, "two", "Jordan@Fieldnote.example", 2_000);
        read(&mut st, "two");
        assert_eq!(fact(&st), (Some(2_000), Some(true), good.clone()));
        read(&mut st, "one");
        assert_eq!(fact(&st), (Some(2_000), Some(true), good));
        copy(&mut st, "three", ME, 3_000);
        read(&mut st, "three");
        assert_eq!(fact(&st), (Some(3_000), Some(false), bad));
        // Said to be theirs once more: nothing sent until then counts.
        st.change_addresses("a", &[(ALIAS.into(), String::new())], &[], 4_000).expect("again");
        read(&mut st, "three");
        assert_eq!(fact(&st).1, Some(true));
    }

    /// `cargo test -p inbox-store --lib -- --ignored --nocapture upgrade_takes`. With INBOX_TIME_PROFILE,
    /// the mailbox is made there and left, for inbox-engine's own_addresses_time.rs.
    #[test]
    #[ignore = "a measurement"]
    fn how_long_the_upgrade_takes_with_a_hundred_thousand_messages() {
        let (dir, mut st) = setup("upgrade-time");
        let now = 86_400_000 * (inbox_api::LocalClock::now().now_ms / 86_400_000);
        mail(&mut st, "first", "inbox", ("Ana", "ana@work.example"), &[ME], false);
        // Eight years of it, a fifth sent; half of all is from or to one other address of theirs.
        st.db.execute_batch(&format!("BEGIN;
          CREATE TEMP TABLE n AS WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<100000) SELECT i,{now}-i*2500000 at,
            CASE WHEN i%2=0 THEN 'jordan@fieldnote.example' WHEN i%7=0 THEN 'alias'||(i%5)||'@fieldnote.example' ELSE '{ME}' END own,'x'||(i%3000)||'@d'||(i%900)||'.example' other,iif(i%5=4,'sent','inbox')||':1:'||i id FROM n;
          INSERT INTO conversations SELECT 'a','c'||i,'Mail '||i,at,'People',0 FROM n;
          INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) SELECT 'a',id,'c'||i,'X',iif(i%5=4,own,other),at,'Hello',0,0 FROM n;
          INSERT INTO recipients SELECT 'a',id,'to',0,'',iif(i%5=4,other,own) FROM n;
          INSERT INTO memberships SELECT 'a',id,iif(i%5=4,'sent','inbox') FROM n; COMMIT;")).expect("mail");
        let mut time = |what: &str| {
            let at = std::time::Instant::now();
            drop(Store::open(&dir.0, true).expect("open"));
            eprintln!("{what}: {} ms", at.elapsed().as_millis());
        };
        st.db.execute_batch("DROP TRIGGER watcher_incoming; DROP TABLE account_address; PRAGMA user_version=29").expect("as 29 left it");
        drop(st);
        time("the upgrade");
        time("the next start");
        time("and the next");
        if let Some(to) = std::env::var_os("INBOX_TIME_PROFILE") {
            let mut st = Store::open(&dir.0, true).expect("open");
            let open = |id: &str| inbox_source::WritableFolder { id: id.into(), read: true, star: true };
            st.db.execute_batch("INSERT INTO collections VALUES('a','archive','Archive','archive'); UPDATE imap_accounts SET server_caps='IMAP4rev1 MOVE UIDPLUS'").expect("archive");
            st.set_write_folders("a", Some("archive"), None, &[open("inbox"), open("archive")]).expect("changes allowed");
            st.enable_projection(0).expect("projection");
            st.checkpoint().expect("whole");
            drop(st);
            std::fs::rename(&dir.0, to).expect("left there (the temporary folder on the same drive)");
        }
    }
}
