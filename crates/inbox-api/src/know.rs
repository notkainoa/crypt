//! Knowing your mail: a question asked of it from the command menu, and (later in this file) a
//! conversation's gist, the morning brief and who's waiting on whom. Local reads (the engine's
//! read pool) come first; a model only where the person connected OpenCode (Settings › OpenCode),
//! and only for what they asked. Nothing here changes mail.
use crate::*;
use serde::{Deserialize, Serialize};
/// The text rules every side reads mail by (inbox-core's), for the store and the engine.
pub use inbox_core::know_text as text;
/// What the person promises in what they write, and the calendar it names days in.
pub use inbox_core::{promise, tender, time::days_from_civil};

/// A request of this kind (`Command::Know`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Know {
    /// A question about the person's mail, answered from the mail alone (the read pool): the
    /// passages found and what Aplos has recognised in them. Answers `KnowAnswer::Asked`.
    Ask { question: String },
    /// That answer written by the model of the OpenCode server this one is connected to, from its
    /// question and passages alone (nothing else is read): answers it back with `answer`,
    /// `cites` and `written` set, or as it came without a connection or a good reply.
    Write { asked: Asked },
    /// The morning brief: what came in from people since `since_ms` and is still unread, what's
    /// on today (invitations, reminders coming back) and who's waiting on the person. Answers
    /// `KnowAnswer::Morning`.
    Morning { since_ms: i64 },
    /// Words typed in search that found nothing and that the app's own rules couldn't read:
    /// rewritten as search's operators by the model of the OpenCode server this one is connected
    /// to, and checked here (only known operators, and only words that were typed). Answers
    /// `KnowAnswer::Interpreted`, with nothing when there's no connection or no good reading.
    Interpret { text: String },
    /// What the person promised in mail they sent and hasn't seen to ("I'll send it on Friday"),
    /// by the app's own rules. Answers `KnowAnswer::Promises`.
    Promises,
    /// The person says a promise is done, or isn't one (`done`), or takes that back. Answers
    /// `KnowAnswer::Promises`, as they stand now.
    PromiseDone { key: Key, quote: String, done: bool },
    /// What heads someone's page, by their address: what the person wrote to them that they'd do,
    /// and how many files they've sent. Answers `KnowAnswer::Between`.
    Between { address: String },
    /// Which of these conversations are about something hard (a death, an illness, a dispute), so that
    /// nothing of them is said unasked. One whose newest text isn't here yet counts as one: nobody
    /// knows. Answers `KnowAnswer::Tender`.
    Tender { keys: Vec<Key> },
}
impl Know {
    /// Only reads what is here (the read pool answers it): everything but a written answer.
    pub fn is_read(&self) -> bool {
        match self {
            Know::Ask { .. } => true,
            Know::Write { .. } => false,
            Know::Morning { .. } => true,
            Know::Interpret { .. } => false,
            Know::Promises => true,
            Know::PromiseDone { .. } => false,
            Know::Between { .. } | Know::Tender { .. } => true,
        }
    }
}

/// What a `Know` request answers (`Answer::Know`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum KnowAnswer {
    Asked(Asked),
    Morning(Morning),
    /// Words typed in search, and the search's own words for them when the model gave good ones.
    /// `read`: a model was asked (OpenCode is connected here).
    Interpreted { text: String, query: Option<String>, read: bool },
    /// Those with a day first, soonest first, then the rest, newest first.
    Promises(Vec<Promise>),
    Between(Between),
    Tender(Vec<Key>),
}

/// What heads someone's page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Between {
    pub address: String,
    /// Their name as their mail has it (a clean name, or the address).
    pub name: String,
    /// What the person wrote to them that they'd do, newest first. Notes of what was written: some
    /// will have been done since, where the mail doesn't say so.
    pub wrote: Vec<Promise>,
    /// Files they've sent, and whether there are more than that.
    pub files: usize,
    pub files_capped: bool,
}

/// Something the person said they would do, in mail they sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Promise {
    /// The conversation it was made in, and the message.
    pub key: Key,
    pub message: String,
    /// Whom it was made to (a clean name), and their address.
    pub who: String,
    pub address: Option<String>,
    pub subject: String,
    /// Their own words: the sentence it was made in.
    pub quote: String,
    pub sent_ms: i64,
    /// The day it names, as days since 1970-01-01 (a calendar's day, whatever zone it's shown
    /// in); None where it names none.
    pub due_day: Option<i64>,
    /// Its conversation is about something hard (a death, an illness, a dispute): shown to someone
    /// who asks for it, never brought up unasked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tender: bool,
}

/// A question's answer, with the mail it comes from.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Asked {
    /// The question as asked.
    pub question: String,
    /// The conversations the answer is drawn from, best first (at most four), each with the
    /// passage of its message that was read.
    pub sources: Vec<Source>,
    /// What answers it: the model's sentences (`written`), or what Aplos has recognised in the mail
    /// (`known`), one line for each email it's from. None when there's neither: then the sources may
    /// have it, newest first.
    pub answer: Option<String>,
    /// The sources the answer draws on, as indexes into `sources`, in the order it names them.
    pub cites: Vec<usize>,
    /// Written by the model.
    pub written: bool,
    /// Said by Aplos as a fact, in its own words. (Neither: an older service's, a sentence of the mail.)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub known: bool,
    /// With no answer: why no AI read the sources, to say under them. None where one could be asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_ai: Option<String>,
    /// A model could write it (OpenCode is connected here): ask again with `write`.
    pub can_write: bool,
}

/// One conversation an answer is drawn from.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Source {
    /// The conversation as rows show it.
    pub row: Summary,
    /// The message the passage is from.
    pub message: String,
    /// Who wrote that message (a name, clean).
    pub from: String,
    pub date_ms: i64,
    /// What was read of it: one to three sentences, at most about 600 characters.
    pub passage: String,
}

/// The morning brief, as the mail here has it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Morning {
    /// Conversations from people since last night, still unread, newest first (at most fifty:
    /// the app names three, one person once), and how many there are in all.
    pub overnight: Vec<Named>,
    pub overnight_total: usize,
    /// Invitations that start today, soonest first (at most two): `who` is the event's title.
    pub today: Vec<Named>,
    /// Reminders that come back today, soonest first (at most two).
    pub back: Vec<Named>,
    /// Conversations someone's still waiting on the person to answer from before last night, newest
    /// first (at most fifty), and how many in all.
    pub waiting: Vec<Named>,
    pub waiting_total: usize,
}

/// One conversation the brief names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Named {
    pub key: Key,
    /// Who (a clean name; the person's first name is the app's to take), or an event's title.
    pub who: String,
    pub subject: String,
    /// When it came, starts or comes back (UTC ms).
    pub at_ms: i64,
}
