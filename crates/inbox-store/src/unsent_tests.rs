//! Whatever asks whether a message was sent and is still there, asks `projection::unsent` and
//! `projection::put_away`: also in a folder the person chose as Trash, and in what is made again.
use crate::{Result, Store};
use rusqlite::params;

const ME: &str = "me@work.example";
const DRAFT: i64 = 1 | inbox_source::Signals::DRAFT;

struct Mailbox {
    st: Store,
    dir: std::path::PathBuf,
    now: i64,
}
impl Drop for Mailbox {
    fn drop(&mut self) {
        let _gone = std::fs::remove_dir_all(&self.dir);
    }
}
impl Mailbox {
    /// No folder is known as Sent or Trash: the person chose "Papierkorb" as Trash themselves.
    fn new(name: &str) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("inbox-unsent-tests-{name}-{}", std::process::id()));
        let _gone = std::fs::remove_dir_all(&dir);
        let st = Store::create(&dir, None, true)?;
        (st.init_credentials()?, st.init_google()?, st.init_outbox()?, st.init_submissions()?, st.init_search()?);
        st.db.execute("INSERT INTO accounts VALUES('a','Work','imap','Jordan',?1,0,'folders',0)", [ME])?;
        for (id, role) in [("inbox", "inbox"), ("drafts", "drafts"), ("filed", "custom"), ("Entwurf", "custom"), ("Papierkorb", "custom")] {
            st.db.execute("INSERT INTO collections VALUES('a',?1,?1,?2)", [id, role])?;
        }
        st.db.execute("INSERT INTO write_policy VALUES('a',NULL,'Papierkorb')", [])?;
        Ok(Self { st, dir, now: inbox_api::LocalClock::now().now_ms - 3_600_000 })
    }
    /// A message in conversation `c`, one minute after the one before it, that has just arrived.
    fn mail(&mut self, c: &str, id: &str, from: &str, to: &str, folder: &str, bits: i64, text: &str) -> Result<()> {
        self.now += 60_000;
        let db = &self.st.db;
        db.execute("INSERT INTO conversations VALUES('a',?1,'Boat trip',?2,'People',0) ON CONFLICT DO UPDATE SET last_ms=?2", params![c, self.now])?;
        db.execute("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES('a',?1,?2,?3,?3,?4,?5,0,0)", params![id, c, from, self.now, text])?;
        db.execute("INSERT INTO recipients VALUES('a',?1,'to',0,'',?2)", [id, to])?;
        db.execute("INSERT INTO memberships VALUES('a',?1,?2)", [id, folder])?;
        db.execute("INSERT INTO mail_signals VALUES('a',?1,?2)", params![id, bits])?;
        db.execute("INSERT INTO parts VALUES('a',?1,'p1','text/plain',NULL,?2,1,?3,?4)", params![id, text.len() as i64, text.as_bytes(), text])?;
        db.execute("INSERT INTO arrival(a,entry,conversation,at_ms) VALUES('a',?1,?2,?3)", params![id, c, self.now])?;
        Ok(())
    }
}

const WENT: &str = "Thanks Ana, the harbour at nine works well for me and I will bring the lunch along.";
const NOT_SENT: &str = "I would rather not come along at all, but I don't know how to say it to you yet.";

#[test]
fn a_draft_in_a_chosen_trash_is_no_example_of_how_somebody_writes() -> Result<()> {
    let mut m = Mailbox::new("examples")?;
    m.mail("went", "went-1", ME, "ana@friends.example", "filed", 1, WENT)?;
    m.mail("gone", "gone-1", ME, "ana@friends.example", "Papierkorb", 1, NOT_SENT)?;
    m.mail("begun", "begun-1", ME, "ana@friends.example", "Entwurf", DRAFT, NOT_SENT)?;
    let to = ["ana@friends.example".to_owned()];
    let found = m.st.style_examples("a", &to, "harbour lunch", None, 5)?;
    let texts = format!("{found:?}");
    assert!(found.len() == 1 && texts.contains("harbour at nine") && !texts.contains("rather not"), "{texts}");
    // Nothing is offered as an answer to what lies there.
    let asks = "Hi Jordan, will you come along on Friday?";
    m.mail("asked", "asked-1", "ana@friends.example", ME, "inbox", 1, asks)?;
    m.mail("asked-gone", "asked-gone-1", "ana@friends.example", ME, "Papierkorb", 1, asks)?;
    assert_eq!((m.st.invites_reply("a", "asked")?.as_deref(), m.st.invites_reply("a", "asked-gone")?), (Some("asked-1"), None));
    Ok(())
}

#[test]
fn what_opencode_reads_goes_by_the_same_rule() -> Result<()> {
    let mut m = Mailbox::new("verdict")?;
    let theirs = "Hi Jordan, the boat leaves at nine.";
    m.mail("plain", "plain-1", "ana@friends.example", ME, "inbox", 1, theirs)?;
    // An answer only begun answers nothing.
    m.mail("begun", "begun-1", "bob@friends.example", ME, "inbox", 1, theirs)?;
    m.mail("begun", "begun-2", ME, "bob@friends.example", "drafts", 1, NOT_SENT)?;
    m.mail("marked", "marked-1", "kim@friends.example", ME, "inbox", 1, theirs)?;
    m.mail("marked", "marked-2", ME, "kim@friends.example", "Entwurf", DRAFT, NOT_SENT)?;
    m.mail("answered", "answered-1", "tim@friends.example", ME, "inbox", 1, theirs)?;
    m.mail("answered", "answered-2", ME, "tim@friends.example", "filed", 1, WENT)?;
    // A draft in the inbox, from nobody yet; and received mail that only carries the mark.
    m.mail("nobody", "nobody-1", "", "zoe@friends.example", "inbox", DRAFT, NOT_SENT)?;
    m.mail("moved", "moved-1", "zoe@friends.example", ME, "inbox", DRAFT, theirs)?;
    let mut read: Vec<String> = m.st.to_verdict(0, 50)?.into_iter().map(|l| l.entry).collect();
    read.sort();
    assert_eq!(read, ["begun-1", "marked-1", "moved-1", "plain-1"]);
    Ok(())
}

/// After a repair the people are made again from the mail: by the rule new mail goes by.
#[test]
fn people_made_again_count_no_draft_as_written_to() -> Result<()> {
    let mut m = Mailbox::new("people")?;
    for (who, folder, bits) in [("went", "filed", 1), ("begun", "drafts", 1), ("marked", "Entwurf", DRAFT), ("gone", "Papierkorb", 1)] {
        m.mail(who, &format!("{who}-1"), ME, &format!("{who}@friends.example"), folder, bits, WENT)?;
    }
    m.st.db.execute("DELETE FROM people_version", [])?;
    m.st.init_people()?;
    for (who, written) in [("went", true), ("begun", false), ("marked", false), ("gone", false)] {
        assert_eq!(m.st.has_written_to("a", &format!("{who}@friends.example"))?, written, "{who}");
    }
    Ok(())
}

/// A reply begun in another program with a subject of its own, then thrown away: the conversation keeps
/// the subject of the mail in it. One that has the draft's already isn't sent under it either.
#[test]
fn a_draft_thrown_away_names_no_conversation() -> Result<()> {
    use inbox_source as s;
    let mut m = Mailbox::new("subject")?;
    m.st.enable_projection(0)?;
    let mut n = 0;
    let mut came = |m: &mut Mailbox, c: &str, from: &str, folder: &str, marked: bool, subject: &str| -> Result<()> {
        n += 1;
        let (entry, date_ms) = (format!("{c}-{n}"), m.now + n * 60_000);
        let changes = vec![
            s::Change::Conversation(s::Conversation { key: c.into(), title: subject.into(), last_ms: date_ms, category: "People".into(), team: false }),
            s::Change::Entry(s::Entry {
                size_estimate: None,
                key: entry.clone(),
                conversation: c.into(),
                author: s::Actor { name: String::new(), endpoint: Some(from.into()) },
                to: vec![],
                cc: vec![],
                date_ms,
                preview: "Hello".into(),
                unread: false,
                starred: false,
                collections: vec![folder.into()],
                parts: vec![],
                quoted: None,
                invite: None,
            }),
            s::Change::MailHeaders {
                entry,
                headers: s::MailHeaders {
                    unsubscribe: None,
                    unsubscribe_post: false,
                    bcc: vec![],
                    delivery_addresses: Default::default(),
                    mid: format!("{c}-{n}@x.example"),
                    refs: vec![],
                    reply_to: vec![],
                    subject: subject.into(),
                    signals: s::Signals { known: true, draft: marked, ..Default::default() },
                    authenticated: None,
                },
            },
        ];
        m.st.ingest("a", "main", s::ChangePage { changes, end: s::PageEnd::Complete(n.to_string()) }).map(|_| ())
    };
    let title = |m: &Mailbox, c: &str| -> Result<String> { Ok(m.st.db.query_row("SELECT title FROM conversations WHERE a='a' AND id=?1", [c], |r| r.get(0))?) };
    const ANA: &str = "ana@friends.example";
    const SCAM: &str = "I think this is a scam";
    for (c, folder, marked) in [("chosen-trash", "Papierkorb", false), ("marked", "Entwurf", true), ("both", "Papierkorb", true)] {
        came(&mut m, c, ANA, "inbox", false, "Boat trip")?;
        came(&mut m, c, ME, folder, marked, SCAM)?;
        assert_eq!((title(&m, c)?.as_str(), m.st.mail_page_tail("a", c, 8)?.0.as_str()), ("Boat trip", "Boat trip"), "{c}");
        // It was named by the draft before this.
        m.st.db.execute("UPDATE conversations SET title=?2 WHERE id=?1", [c, SCAM])?;
        assert_eq!(m.st.mail_page_tail("a", c, 8)?.0, "Boat trip", "{c}");
        // Also once the draft is gone for good.
        m.st.db.execute("DELETE FROM entries WHERE conversation=?1 AND endpoint=?2", [c, ME])?;
        assert_eq!(m.st.mail_page_tail("a", c, 8)?.0, "Boat trip", "{c}, deleted");
        // The next mail puts it right for the list too.
        came(&mut m, c, ANA, "inbox", false, "Re: Boat trip")?;
        assert_eq!(title(&m, c)?, "Re: Boat trip", "{c}");
    }
    // Nothing but a draft, wherever it is: it is called nothing where an AI is asked to write or answer.
    for (c, folder, marked) in [("begun-only", "drafts", false), ("gone-only", "Papierkorb", false), ("marked-only", "Entwurf", true)] {
        came(&mut m, c, ME, folder, marked, SCAM)?;
        assert_eq!((title(&m, c)?.as_str(), m.st.mail_page_tail("a", c, 8)?.0.as_str()), (SCAM, ""), "{c}");
        assert_eq!(m.st.writing_context("a", Some(c), None)?.subject, "", "{c}");
    }
    // Received mail with the mark is mail, and what is in Trash alone is called what it is.
    came(&mut m, "moved", ANA, "inbox", false, "Boat trip")?;
    came(&mut m, "moved", ANA, "inbox", true, "Boat trip at nine")?;
    came(&mut m, "gone", ANA, "Papierkorb", false, "Old")?;
    came(&mut m, "gone", ANA, "Papierkorb", false, "Older")?;
    assert_eq!((title(&m, "moved")?.as_str(), title(&m, "gone")?.as_str()), ("Boat trip at nine", "Older"));
    Ok(())
}

/// What a build before this one answered may quote a draft: it stays here when the chat goes on.
#[test]
fn an_answer_from_before_does_not_go_again() -> Result<()> {
    use inbox_api::{AiChatMessage, AiChatMessageStatus, AiChatRole, AiChatScope};
    let mut m = Mailbox::new("answers")?;
    m.st.create_chat_session("s", "Boat", &AiChatScope::AllMail, 1)?;
    m.st.create_chat_session("deleted", "Train", &AiChatScope::AllMail, 1)?;
    let mut now = 1_000;
    let mut say_in = |m: &mut Mailbox, chat: &str, id: &str, role| {
        now += 1;
        m.st.put_chat_message(&AiChatMessage { id: id.into(), session_id: chat.into(), role, text: id.into(), status: AiChatMessageStatus::Done, created_ms: now, ..Default::default() })
    };
    say_in(&mut m, "s", "asked-before", AiChatRole::User)?;
    say_in(&mut m, "s", "answered-before", AiChatRole::Assistant)?;
    for n in 0..4 {
        say_in(&mut m, "deleted", &format!("deleted-{n}"), AiChatRole::Assistant)?;
    }
    // The first start of this build.
    assert_eq!(m.st.db.execute("DELETE FROM draft_migration WHERE name LIKE ?1||'%'", [crate::triage::OLD_ANSWERS])?, 1);
    m.st.init_triage()?;
    // The rows of a deleted chat are given out again: what is answered now isn't old for that.
    m.st.delete_chat_session("deleted")?;
    say_in(&mut m, "s", "asked", AiChatRole::User)?;
    say_in(&mut m, "s", "answered", AiChatRole::Assistant)?;
    // And every start after it.
    m.st.init_triage()?;
    let words = |v: Vec<AiChatMessage>| v.into_iter().map(|m| (m.text, m.stays_here)).collect::<Vec<_>>();
    let as_said = |old: &str| [("asked-before", false), (old, true), ("asked", false), ("answered", false)].map(|(t, s)| (t.to_owned(), s));
    // Its turn stays, so no question follows another.
    assert_eq!(words(m.st.chat_messages_to_send("s")?), as_said("(Earlier answer left out.)"));
    assert_eq!(words(m.st.chat_messages("s")?), as_said("answered-before"), "the person still sees them all");
    Ok(())
}
