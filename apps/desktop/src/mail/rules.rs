//! Autopilot rules: Settings › Rules (the rules kept, a switch each, what they did lately with
//! Undo) and the rule sheet (a sentence read as it's typed into When and Then rows, what it
//! matches in the inbox now, Turn on). The sheet takes the Settings sheet's place when Settings
//! opened it, as Add account does, and opens alone from ⌘K.
//!
//! The state is here and plain: events change it and queue the engine's commands
//! (`Rules::take_asks`), which the app sends with `Pending::Rule` and hands back to
//! `Mail::rule_answer`. The sentence is read here (`rules::read`) on every change, with no
//! round trip.

use inbox_api::rules::{
    self as r, Action, Autopilot, Condition, MailKind, Reading, Rule, RuleMatches, RuleProblem,
};
use inbox_api::{Answer, Command, Fault, Key, Summary};
use rune::TextEdit;

use super::commands::Command as Row;
use super::{Effect, Effects, Event, Mail, NOTICE_SECS, NoticeKind, Overlay, UndoRef};
use crate::words as w;

/// The Settings section's first row: where "Settings: Rules" opens it.
pub const SECTION: &str = "rules";
/// The sentence field's key: it takes the keys as the sheet opens.
pub const SENTENCE: &str = "rule-sentence";
/// How many matched conversations the sheet shows, and how many runs that can't be undone
/// Settings does.
pub const SHOWN: usize = 5;
/// While Settings is open, the engine's news asks for the rules again at most this often (ms).
const AGAIN_MS: i64 = 1000;
/// The scope a dry run's rows are read in: every inbox.
const INBOXES: &str = "@inboxes";
/// A sentence with words left over rests this long before OpenCode's model reads it (ms).
const MODEL_REST_MS: i64 = 600;

/// One kind of condition, as the sheet's choice names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    From,
    To,
    Subject,
    Mentions,
    Is,
    List,
    File,
    Outreach,
}
impl When {
    pub const ALL: [When; 8] = [
        When::From,
        When::To,
        When::Subject,
        When::Mentions,
        When::Is,
        When::List,
        When::File,
        When::Outreach,
    ];
    pub fn name(self) -> &'static str {
        match self {
            When::From => "From",
            When::To => "To",
            When::Subject => "Subject has",
            When::Mentions => "Mentions",
            When::Is => "Is",
            When::List => "Mailing list",
            When::File => "Has a file",
            When::Outreach => "Cold sales outreach",
        }
    }
    /// The field beside it, when it takes words.
    pub fn placeholder(self) -> Option<&'static str> {
        match self {
            When::From => Some("Name, address or domain"),
            When::To => Some("Address"),
            When::Subject | When::Mentions => Some("Words"),
            When::Is | When::List | When::File | When::Outreach => None,
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            When::From => "from",
            When::To => "to",
            When::Subject => "subject",
            When::Mentions => "mentions",
            When::Is => "is",
            When::List => "list",
            When::File => "file",
            When::Outreach => "outreach",
        }
    }
    pub fn from_id(id: &str) -> Option<When> {
        When::ALL.into_iter().find(|w| w.id() == id)
    }
}

/// One kind of action, as the sheet's choice names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    Label,
    Done,
    Star,
    Read,
    Remind,
    Quiet,
}
impl Then {
    pub const ALL: [Then; 6] = [
        Then::Label,
        Then::Done,
        Then::Star,
        Then::Read,
        Then::Remind,
        Then::Quiet,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Then::Label => "Label",
            Then::Done => "Mark done",
            Then::Star => "Star",
            Then::Read => "Mark as read",
            Then::Remind => "Remind me",
            Then::Quiet => "Move to Other",
        }
    }
    pub fn placeholder(self) -> Option<&'static str> {
        match self {
            Then::Label => Some("Label"),
            Then::Remind => Some("tomorrow 9, in 3 days, monday"),
            Then::Done | Then::Star | Then::Read | Then::Quiet => None,
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Then::Label => "label",
            Then::Done => "done",
            Then::Star => "star",
            Then::Read => "read",
            Then::Remind => "remind",
            Then::Quiet => "quiet",
        }
    }
    pub fn from_id(id: &str) -> Option<Then> {
        Then::ALL.into_iter().find(|t| t.id() == id)
    }
}

/// A kind of mail as "Is" offers it: its name after "When", lowercased ("a receipt").
pub fn kind_name(k: MailKind) -> String {
    k.name().to_lowercase()
}

/// A condition row: its kind, its words (From, To, Subject has, Mentions) and its kind of mail
/// (Is). Changing the kind keeps the words, so From → To keeps an address typed.
#[derive(Clone, Debug)]
pub struct WhenRow {
    pub kind: When,
    pub words: TextEdit,
    pub is: MailKind,
}
impl WhenRow {
    fn of(c: &Condition) -> WhenRow {
        let (kind, words, is) = match c {
            Condition::From(x) => (When::From, x.as_str(), MailKind::default()),
            Condition::To(x) => (When::To, x.as_str(), MailKind::default()),
            Condition::Subject(x) => (When::Subject, x.as_str(), MailKind::default()),
            Condition::Words(x) => (When::Mentions, x.as_str(), MailKind::default()),
            Condition::Kind(k) => (When::Is, "", *k),
            Condition::List => (When::List, "", MailKind::default()),
            Condition::Attachment => (When::File, "", MailKind::default()),
            Condition::Outreach => (When::Outreach, "", MailKind::default()),
        };
        WhenRow {
            kind,
            words: TextEdit::new(words),
            is,
        }
    }
    fn condition(&self) -> Condition {
        let words = self.words.text.trim().to_owned();
        match self.kind {
            When::From => Condition::From(words),
            When::To => Condition::To(words),
            When::Subject => Condition::Subject(words),
            When::Mentions => Condition::Words(words),
            When::Is => Condition::Kind(self.is),
            When::List => Condition::List,
            When::File => Condition::Attachment,
            When::Outreach => Condition::Outreach,
        }
    }
}

/// An action row: its kind and its words (Label, Remind me).
#[derive(Clone, Debug)]
pub struct ThenRow {
    pub kind: Then,
    pub words: TextEdit,
}
impl ThenRow {
    fn of(a: &Action) -> ThenRow {
        let (kind, words) = match a {
            Action::Label(x) => (Then::Label, x.as_str()),
            Action::Done => (Then::Done, ""),
            Action::Star => (Then::Star, ""),
            Action::Read => (Then::Read, ""),
            Action::Remind(x) => (Then::Remind, x.as_str()),
            Action::Quiet => (Then::Quiet, ""),
        };
        ThenRow {
            kind,
            words: TextEdit::new(words),
        }
    }
    fn action(&self) -> Action {
        let words = self.words.text.trim().to_owned();
        match self.kind {
            Then::Label => Action::Label(words),
            Then::Done => Action::Done,
            Then::Star => Action::Star,
            Then::Read => Action::Read,
            Then::Remind => Action::Remind(words),
            Then::Quiet => Action::Quiet,
        }
    }
}

/// A field of the sheet, for its text and for what follows an edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Sentence,
    When(usize),
    Then(usize),
}

/// What the person did with rules.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// The sheet for a new rule, with this sentence typed (⌘K's own words, or none).
    New(String),
    /// The sheet for a kept rule, by its id.
    Edit(String),
    /// A field was typed in.
    Edited(Field),
    SetWhen(usize, When),
    SetIs(usize, MailKind),
    RemoveWhen(usize),
    AddWhen,
    SetThen(usize, Then),
    RemoveThen(usize),
    AddThen,
    /// "Also do this to these 14 now".
    Also(bool),
    /// Turn on, or Save.
    Primary,
    /// Delete rule grown into its confirm (true), or back (false).
    AskDelete(bool),
    Delete,
    /// Settings' switch: a kept rule on or off.
    Toggle(String),
    /// Toggle the built-in "Quiet cold sales outreach" Autopilot rule template.
    ToggleColdSales,
    /// Undo one time a rule acted.
    Undo(i64),
}

/// What an engine command was for, so its answer lands in the right place.
#[derive(Clone, Debug)]
pub enum Ask {
    /// Settings' list, or a refresh of it.
    List,
    /// The sheet's Turn on or Save; `run`: RunRule after it (the box ticked).
    Put {
        id: String,
        new: bool,
        run: bool,
    },
    /// Settings' switch.
    Toggle,
    Delete,
    /// The box's RunRule, after its PutRule.
    Run {
        new: bool,
    },
    Undo,
    /// A dry run for these conditions.
    DryRun(Vec<Condition>),
    /// The rows of a dry run's first matches, then shown with it.
    Rows(RuleMatches),
    /// The model's reading of this sentence (ReadRule).
    Read(String),
}
impl Ask {
    /// Answered from the mail on this Mac; a model's reading goes over the network.
    pub fn local(&self) -> bool {
        !matches!(self, Ask::Read(_))
    }
}

/// OpenCode's model reading the sentence: asked once a sentence with words left over has
/// rested, one at a time, each sentence once.
#[derive(Clone, Debug, Default)]
struct Model {
    /// When the sentence wants the model's reading (UTC ms), if it does.
    due: Option<i64>,
    /// The sentence whose reading is on its way.
    flying: Option<String>,
    /// Sentences asked, with the reading once it came (none when it couldn't be had).
    asked: Vec<(String, Option<Reading>)>,
}

/// The rule sheet's own state.
#[derive(Clone, Debug, Default)]
pub struct Sheet {
    /// The rule as kept, when editing one.
    pub kept: Option<Rule>,
    pub id: String,
    pub sentence: TextEdit,
    pub when: Vec<WhenRow>,
    pub then: Vec<ThenRow>,
    /// Phrases of the sentence that weren't understood.
    pub unread: Vec<String>,
    /// The latest dry run's answer, shown with its rows; None before the first.
    pub matches: Option<RuleMatches>,
    pub rows: Vec<Summary>,
    /// A dry run (or its rows) is on its way; `stale`: the conditions changed since it was asked.
    flying: bool,
    stale: bool,
    /// The conditions the shown answer (or the one on its way) is for.
    asked_for: Option<Vec<Condition>>,
    /// "Also do this to these … now".
    pub also: bool,
    /// What stops it, said once the primary button was pressed.
    pub problem: Option<RuleProblem>,
    /// The engine refused the last Turn on or Save for a reason the sheet can't name.
    pub refused: bool,
    /// Delete rule grown into its confirm.
    pub confirm: bool,
    /// Turn on, Save or Delete is on its way.
    pub busy: bool,
    /// A When or Then row was changed by hand since the sentence last changed: the model's
    /// reading no longer replaces them.
    hand: bool,
    model: Model,
}

impl Sheet {
    fn new(said: &str) -> Sheet {
        let mut s = Sheet {
            id: new_id(),
            sentence: TextEdit::new(said),
            ..Sheet::default()
        };
        s.sentence.focused = true;
        s.read();
        s
    }

    fn of(rule: &Rule) -> Sheet {
        let mut s = Sheet {
            kept: Some(rule.clone()),
            id: rule.id.clone(),
            sentence: TextEdit::new(rule.said.clone()),
            when: rule.when.iter().map(WhenRow::of).collect(),
            then: rule.then.iter().map(ThenRow::of).collect(),
            // The words its sentence leaves over: its rows stay as kept.
            unread: r::read(&rule.said).unread,
            ..Sheet::default()
        };
        s.sentence.focused = true;
        s
    }

    /// The sentence read again: the rows become its reading.
    fn read(&mut self) {
        let reading = r::read(&self.sentence.text);
        self.when = reading.when.iter().map(WhenRow::of).collect();
        self.then = reading.then.iter().map(ThenRow::of).collect();
        self.unread = reading.unread;
        self.hand = false;
        self.model.due =
            (!self.unread.is_empty()).then(|| inbox_core::time::now_ms() + MODEL_REST_MS);
    }

    /// The rows and the words left over as `reading` has them; whether anything changed.
    fn take_reading(&mut self, reading: &Reading) -> bool {
        let rule = self.rule();
        if rule.when == reading.when && rule.then == reading.then && self.unread == reading.unread {
            return false;
        }
        self.when = reading.when.iter().map(WhenRow::of).collect();
        self.then = reading.then.iter().map(ThenRow::of).collect();
        self.unread = reading.unread.clone();
        true
    }

    pub fn editing(&self) -> bool {
        self.kept.is_some()
    }

    /// The rule as the rows have it now.
    pub fn rule(&self) -> Rule {
        let kept = self.kept.as_ref();
        Rule {
            id: self.id.clone(),
            said: self.sentence.text.trim().to_owned(),
            when: self.when.iter().map(WhenRow::condition).collect(),
            then: self.then.iter().map(ThenRow::action).collect(),
            account: kept.and_then(|k| k.account.clone()),
            on: true,
            revision: kept.map_or(0, |k| k.revision) + 1,
            changed_ms: 0,
        }
    }

    fn edit(&mut self, f: Field) -> Option<&mut TextEdit> {
        match f {
            Field::Sentence => Some(&mut self.sentence),
            Field::When(i) => self.when.get_mut(i).map(|w| &mut w.words),
            Field::Then(i) => self.then.get_mut(i).map(|t| &mut t.words),
        }
    }

    /// How many conversations the box would act on now.
    pub fn matched(&self) -> usize {
        self.matches.as_ref().map_or(0, |m| m.total)
    }
}

/// Settings › Rules and the rule sheet.
#[derive(Default)]
pub struct Rules {
    /// The engine's last answer.
    pub kept: Option<Autopilot>,
    pub sheet: Option<Sheet>,
    asks: Vec<(Command, Ask)>,
    /// When the list was last asked for (UTC ms), and whether news came since.
    asked_at: Option<i64>,
    again: bool,
    /// What a field reads whose row went this frame (it is still drawn once).
    spare: TextEdit,
}

impl Rules {
    /// The commands to send, each with what it's for.
    pub fn take_asks(&mut self) -> Vec<(Command, Ask)> {
        std::mem::take(&mut self.asks)
    }

    /// Settings opened: the list.
    pub fn want_list(&mut self, now: i64) {
        self.asked_at = Some(now);
        self.again = false;
        self.asks.push((Command::Rules, Ask::List));
    }

    /// The engine said mail changed (a rule may have acted): while Settings is open, the list
    /// again, at most once a second; a later step asks for what that held back.
    pub fn news(&mut self, settings: bool, now: i64) {
        if settings {
            self.again = true;
            self.catch_up(settings, now);
        }
    }

    /// News held back for its second: asked for now if the second is up.
    pub fn catch_up(&mut self, settings: bool, now: i64) {
        if settings && self.again && self.asked_at.is_none_or(|t| now - t >= AGAIN_MS || now < t) {
            self.want_list(now);
        }
    }

    pub fn edit(&mut self, f: Field) -> &mut TextEdit {
        match self.sheet.as_mut().and_then(|s| s.edit(f)) {
            Some(e) => e,
            None => &mut self.spare,
        }
    }

    pub fn rule(&self, id: &str) -> Option<&Rule> {
        self.kept.as_ref()?.rules.iter().find(|r| r.id == id)
    }

    /// The sheet's conditions changed: a dry run for them, one at a time, the newest winning.
    fn dry_run(&mut self) {
        let Some(s) = self.sheet.as_mut() else { return };
        let when: Vec<Condition> = s.when.iter().map(WhenRow::condition).collect();
        if when.is_empty() {
            // No condition matches nothing: nothing to say.
            s.matches = None;
            s.rows.clear();
            s.asked_for = None;
            s.stale = s.flying;
            return;
        }
        // A condition still without its words isn't asked about; the last answer stays.
        let blank = when.iter().any(|c| matches!(c, Condition::From(x) | Condition::To(x) | Condition::Subject(x) | Condition::Words(x) if x.is_empty()));
        if blank || (s.asked_for.as_ref() == Some(&when) && !s.stale) {
            return;
        }
        if s.flying {
            s.stale = true;
            return;
        }
        s.flying = true;
        s.stale = false;
        s.asked_for = Some(when.clone());
        let rule = Rule {
            when: when.clone(),
            then: Vec::new(),
            on: false,
            ..s.rule()
        };
        self.asks
            .push((Command::DryRunRule(rule), Ask::DryRun(when)));
    }

    /// The dry run on its way is done: the next one, if the conditions moved meanwhile.
    fn landed(&mut self) {
        let Some(s) = self.sheet.as_mut() else { return };
        s.flying = false;
        if s.stale {
            s.stale = false;
            s.asked_for = None;
            self.dry_run();
        }
    }
}

/// The command menu's words read as a rule: "New rule: A receipt → Label Receipts, mark done"
/// when they have a condition and an action, "New rule: “when a receipt…”" while they start as
/// a rule does and have no action yet; Return opens the sheet with them.
pub(super) fn typed(query: &str) -> Vec<Row> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let reading = r::read(q);
    let label = if !reading.when.is_empty() && !reading.then.is_empty() {
        format!("New rule: {}", r::summary(&reading.when, &reading.then))
    } else if ["when ", "whenever ", "if "]
        .iter()
        .any(|p| q.to_lowercase().starts_with(p))
    {
        format!("New rule: “{q}”")
    } else {
        return Vec::new();
    };
    vec![Row {
        group: inbox_core::Group::Settings,
        label,
        event: Event::Rule(Act::New(q.to_owned())),
        keys: Vec::new(),
        chord: None,
        checked: None,
    }]
}

/// The rule that mutes one sender's mail in one account (mail/reading.rs).
fn mute_id(account: &str, sender: &str) -> String {
    format!("mute:{account}:{sender}")
}

impl super::Mail {
    /// The rules, where none have been read yet: whether a sender is muted is one of them.
    pub(super) fn want_rules(&mut self) {
        if self.rules.kept.is_none() {
            self.rules.want_list(inbox_core::time::now_ms());
        }
    }
    /// New mail from this sender is marked read and done as it arrives, by a rule of the person's.
    pub fn sender_muted(&self, account: &str, sender: &str) -> bool {
        self.rules.rule(&mute_id(account, sender)).is_some_and(|r| r.on)
    }
    /// Mutes a sender, or lets their mail in again. It's a rule like any other: Settings › Rules
    /// lists it, says what it did and takes it back.
    ///
    /// `lists`: its newsletters say they are from a list, so only such mail is taken: a receipt or
    /// a warning from the same address still comes through.
    pub(super) fn mute_sender(&mut self, account: &str, sender: &str, lists: bool, on: bool) {
        let id = mute_id(account, sender);
        let mut rule = self.rules.rule(&id).cloned().unwrap_or_else(|| r::Rule {
            id: id.clone(),
            said: format!("When mail {}from {sender} arrives, mark it read and done", if lists { "sent to a list " } else { "" }),
            when: std::iter::once(Condition::From(sender.to_owned())).chain(lists.then_some(Condition::List)).collect(),
            then: vec![r::Action::Read, r::Action::Done],
            account: Some(account.to_owned()),
            ..r::Rule::default()
        });
        rule.on = on;
        rule.revision += 1;
        if let Some(kept) = self.rules.kept.as_mut() {
            match kept.rules.iter_mut().find(|x| x.id == id) {
                Some(slot) => *slot = rule.clone(),
                None => kept.rules.push(rule.clone()),
            }
        }
        self.rules.asks.push((Command::PutRule(rule), Ask::Toggle));
    }
}

/// A fresh id for a new rule: a random (version 4) uuid.
fn new_id() -> String {
    let (a, b) = (random(), random());
    // Version 4, variant 1, as a UUID is.
    let a = (a & !0xF000) | 0x4000;
    let b = (b & !(0xC << 60)) | (0x8 << 60);
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        a >> 32,
        (a >> 16) & 0xFFFF,
        a & 0xFFFF,
        b >> 48,
        b & 0xFFFF_FFFF_FFFF
    )
}

/// A random number no other rule's id was made with, on this Mac and in a browser.
fn random() -> u64 {
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(inbox_core::time::since_epoch().as_nanos());
    // A browser's hash keys are the same on every page: the number is the page's own random.
    #[cfg(target_arch = "wasm32")]
    h.write_u64(crate::web::random());
    h.finish()
}

/// Beside the buttons when the engine refused a rule the sheet finds nothing wrong with.
pub const REFUSED: &str = "This rule couldn't be kept. Try again.";

/// A problem as the sentence beside the buttons says it.
pub fn problem_words(p: RuleProblem, rule: &Rule, ok: impl Fn(&str) -> bool) -> String {
    match p {
        RuleProblem::NoCondition => "Say which mail it's for.".to_owned(),
        RuleProblem::NoAction => "Say what it should do.".to_owned(),
        RuleProblem::Empty => "Fill in the empty line.".to_owned(),
        RuleProblem::NotATime => {
            let words = rule.then.iter().find_map(|a| match a {
                Action::Remind(x) if !ok(x) => Some(x.clone()),
                _ => None,
            });
            format!("“{}” isn't a time ahead.", words.unwrap_or_default())
        }
    }
}

/// "Matches 14 conversations in your inbox", and its other forms.
pub fn matches_line(m: &RuleMatches) -> String {
    let n = crate::mail::dir::grouped(m.total);
    match m.total {
        0 => "Matches nothing in your inbox now".to_owned(),
        _ if m.scanned >= r::DRY_RUN_SCAN => format!(
            "Matches {n} of the newest {} conversations in your inbox",
            crate::mail::dir::grouped(r::DRY_RUN_SCAN)
        ),
        _ => w::plural_grouped(
            m.total,
            "Matches {n} conversation in your inbox",
            "Matches {n} conversations in your inbox",
        ),
    }
}

/// "Also do this to these 14 now", "Also do this to this one now".
pub fn also_line(n: usize) -> String {
    w::plural_grouped(
        n,
        "Also do this to this one now",
        "Also do this to these {n} now",
    )
}

/// What a run did, for Settings' Recently: "Labeled Receipts, marked done".
pub fn did_line(did: &[Action]) -> String {
    did.iter()
        .enumerate()
        .map(|(i, a)| {
            let s = r::describe_did(a);
            let mut c = s.chars();
            match c.next() {
                Some(f) if i > 0 => f.to_lowercase().chain(c).collect(),
                _ => s,
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl Mail {
    pub fn rules(&self) -> &Rules {
        &self.rules
    }
    pub fn rules_mut(&mut self) -> &mut Rules {
        &mut self.rules
    }

    /// What the person did, from `Event::Rule`.
    pub(super) fn rule_act(&mut self, act: Act, fx: &mut Effects) {
        let from_settings = matches!(
            self.overlay,
            Overlay::Settings
                | Overlay::Rule {
                    from_settings: true
                }
        );
        match act {
            Act::New(said) => {
                self.rules.sheet = Some(Sheet::new(&said));
                self.set_overlay(Overlay::Rule { from_settings });
                self.rules.dry_run();
                fx.push(Effect::FocusKey(SENTENCE.to_owned()));
                self.rule_model_wake(fx);
            }
            Act::Edit(id) => {
                let Some(rule) = self.rules.rule(&id).cloned() else {
                    return;
                };
                self.rules.sheet = Some(Sheet::of(&rule));
                self.set_overlay(Overlay::Rule { from_settings });
                self.rules.dry_run();
                fx.push(Effect::FocusKey(SENTENCE.to_owned()));
            }
            Act::ToggleColdSales => {
                let mut rule = self
                    .rules
                    .rule(r::COLD_SALES_TEMPLATE_ID)
                    .cloned()
                    .map(|mut existing| {
                        existing.on = !existing.on;
                        existing.revision += 1;
                        existing
                    })
                    .unwrap_or_else(|| r::cold_sales_template(true));
                if rule.revision == 0 {
                    rule.revision = 1;
                }
                if let Some(kept) = self.rules.kept.as_mut() {
                    if let Some(slot) = kept.rules.iter_mut().find(|x| x.id == rule.id) {
                        *slot = rule.clone();
                    } else {
                        kept.rules.push(rule.clone());
                    }
                }
                self.rules.asks.push((Command::PutRule(rule), Ask::Toggle));
                return;
            }
            Act::Toggle(id) => {
                let Some(mut rule) = self.rules.rule(&id).cloned() else {
                    return;
                };
                rule.on = !rule.on;
                rule.revision += 1;
                // Shown at once; the engine's answer has it as kept.
                if let Some(k) = self
                    .rules
                    .kept
                    .as_mut()
                    .and_then(|a| a.rules.iter_mut().find(|r| r.id == id))
                {
                    *k = rule.clone();
                }
                self.rules.asks.push((Command::PutRule(rule), Ask::Toggle));
            }
            Act::Undo(seq) => self.rules.asks.push((Command::UndoRuleRun(seq), Ask::Undo)),
            act => self.sheet_act(act, fx),
        }
    }

    fn sheet_act(&mut self, act: Act, fx: &mut Effects) {
        let clock = *self.clock();
        let Some(s) = self.rules.sheet.as_mut() else {
            return;
        };
        // A change to the rule puts a problem said away until the next press.
        if !matches!(act, Act::Also(_) | Act::AskDelete(_)) {
            s.refused = false;
        }
        let mut conditions = false;
        // The rows changed by hand: the model's reading, when it comes, leaves them be.
        if matches!(
            act,
            Act::SetWhen(..)
                | Act::SetIs(..)
                | Act::RemoveWhen(_)
                | Act::AddWhen
                | Act::SetThen(..)
                | Act::RemoveThen(_)
                | Act::AddThen
        ) {
            s.hand = true;
        }
        match act {
            Act::Edited(Field::Sentence) => {
                s.read();
                s.problem = None;
                conditions = true;
                if s.model.due.is_some() {
                    fx.push(Effect::WakeAt(
                        self.last_now + MODEL_REST_MS as f64 / 1000.0,
                    ));
                }
            }
            Act::Edited(Field::When(_)) => {
                s.problem = None;
                s.hand = true;
                conditions = true;
            }
            Act::Edited(Field::Then(_)) => {
                s.problem = None;
                s.hand = true;
            }
            Act::SetWhen(i, kind) => {
                if let Some(row) = s.when.get_mut(i) {
                    row.kind = kind;
                }
                s.problem = None;
                conditions = true;
                if kind.placeholder().is_some() {
                    fx.push(Effect::FocusKey(format!("rule-when-{i}-words")));
                }
            }
            Act::SetIs(i, kind) => {
                if let Some(row) = s.when.get_mut(i) {
                    row.is = kind;
                }
                conditions = true;
            }
            Act::RemoveWhen(i) => {
                if i < s.when.len() {
                    s.when.remove(i);
                }
                s.problem = None;
                conditions = true;
            }
            Act::AddWhen => {
                s.when.push(WhenRow {
                    kind: When::From,
                    words: TextEdit::new(""),
                    is: MailKind::default(),
                });
                fx.push(Effect::FocusKey(format!(
                    "rule-when-{}-words",
                    s.when.len() - 1
                )));
                s.problem = None;
            }
            Act::SetThen(i, kind) => {
                if let Some(row) = s.then.get_mut(i) {
                    row.kind = kind;
                }
                s.problem = None;
                if kind.placeholder().is_some() {
                    fx.push(Effect::FocusKey(format!("rule-then-{i}-words")));
                }
            }
            Act::RemoveThen(i) => {
                if i < s.then.len() {
                    s.then.remove(i);
                }
                s.problem = None;
            }
            Act::AddThen => {
                s.then.push(ThenRow {
                    kind: Then::Label,
                    words: TextEdit::new(""),
                });
                fx.push(Effect::FocusKey(format!(
                    "rule-then-{}-words",
                    s.then.len() - 1
                )));
                s.problem = None;
            }
            Act::Also(on) => s.also = on,
            Act::AskDelete(on) => {
                s.confirm = on;
                fx.push(Effect::FocusKey(
                    if on {
                        "rule-delete-cancel"
                    } else {
                        "rule-delete"
                    }
                    .to_owned(),
                ));
            }
            Act::Delete => {
                if !s.busy && s.editing() {
                    s.busy = true;
                    self.rules
                        .asks
                        .push((Command::DeleteRule(s.id.clone()), Ask::Delete));
                }
            }
            Act::Primary => {
                if s.busy || !s.unread.is_empty() {
                    return;
                }
                let rule = s.rule();
                s.problem = r::problem(&rule, |words| clock.parse_when(words).is_some());
                if s.problem.is_none() {
                    s.busy = true;
                    let run = s.also && !s.editing() && s.matched() > 0;
                    let ask = Ask::Put {
                        id: rule.id.clone(),
                        new: !s.editing(),
                        run,
                    };
                    self.rules.asks.push((Command::PutRule(rule), ask));
                }
            }
            Act::New(_) | Act::Edit(_) | Act::Toggle(_) | Act::ToggleColdSales | Act::Undo(_) => {}
        }
        if conditions {
            self.rules.dry_run();
        }
    }

    /// A frame when the sentence's rest is up, so the model's reading is asked for then.
    fn rule_model_wake(&self, fx: &mut Effects) {
        if self
            .rules
            .sheet
            .as_ref()
            .is_some_and(|s| s.model.due.is_some())
        {
            fx.push(Effect::WakeAt(
                self.last_now + MODEL_REST_MS as f64 / 1000.0,
            ));
        }
    }

    /// OpenCode is connected here and sorting new mail with a model: a sentence is read by it as it
    /// is typed only once the person let mail go to it by itself.
    fn model_on(&self, now: i64) -> bool {
        self.ai.config.as_ref().is_some_and(|c| c.provider == inbox_api::AiProviderId::OpenCode && c.auto_triage) && self.opencode.status.as_ref().is_some_and(|o| {
            o.on && !o.absent && o.model.is_some() && o.resumes_at_ms.is_none_or(|t| t <= now)
        })
    }

    /// The sentence has rested with words left over: its reading as OpenCode's model has it
    /// (asked once per sentence, one at a time), or the one it gave before. Called as the app
    /// sends what's queued.
    pub fn rule_model_tick(&mut self, now: i64) {
        let open = matches!(self.overlay, Overlay::Rule { .. });
        let on = self.model_on(now);
        let Some(s) = self.rules.sheet.as_mut().filter(|_| open) else {
            return;
        };
        if !on || s.model.due.is_none_or(|t| now < t) || s.model.flying.is_some() {
            return;
        }
        s.model.due = None;
        let sentence = s.sentence.text.trim().to_owned();
        match s.model.asked.iter().find(|(x, _)| *x == sentence) {
            Some((_, Some(reading))) => {
                let reading = reading.clone();
                if !s.hand && s.take_reading(&reading) {
                    self.rules.dry_run();
                }
            }
            Some((_, None)) => {}
            None => {
                s.model.flying = Some(sentence.clone());
                s.model.asked.push((sentence.clone(), None));
                self.rules
                    .asks
                    .push((Command::ReadRule(sentence.clone()), Ask::Read(sentence)));
            }
        }
    }

    /// The sheet is done: back to Settings at its Rules section when Settings opened it, else
    /// closed.
    pub(super) fn rule_sheet_closes(&mut self, fx: &mut Effects) {
        if let Overlay::Rule { from_settings } = self.overlay {
            if from_settings {
                self.set_overlay(Overlay::Settings);
                fx.push(Effect::RevealKey(SECTION.to_owned(), 0.0));
            } else {
                self.set_overlay(Overlay::None);
            }
        }
        self.rules.sheet = None;
    }

    /// The engine's answer to a rule command.
    pub fn rule_answer(&mut self, ask: Ask, result: Result<Answer, Fault>, now: f64) -> Effects {
        let mut fx = Effects::new();
        let open = matches!(self.overlay, Overlay::Rule { .. });
        match (ask, result) {
            (Ask::DryRun(when), Ok(Answer::RuleMatches(m))) => {
                let current = self
                    .rules
                    .sheet
                    .as_ref()
                    .is_some_and(|s| s.asked_for.as_ref() == Some(&when) && !s.stale);
                if !open || !current {
                    self.rules.landed();
                } else if m.keys.is_empty() {
                    if let Some(s) = self.rules.sheet.as_mut() {
                        s.matches = Some(m);
                        s.rows.clear();
                    }
                    self.rules.landed();
                } else {
                    // Its rows first, then both at once, so a count never stands over another
                    // answer's rows.
                    let keys: Vec<Key> = m.keys.iter().take(SHOWN).cloned().collect();
                    self.rules.asks.push((
                        Command::Summaries {
                            scope: INBOXES.to_owned(),
                            keys,
                        },
                        Ask::Rows(m),
                    ));
                }
            }
            (Ask::Rows(m), result) => {
                let mut rows = match result {
                    Ok(Answer::Summaries(rows)) => rows,
                    _ => Vec::new(),
                };
                if open && let Some(s) = self.rules.sheet.as_mut() {
                    rows.sort_by_key(|row| {
                        m.keys
                            .iter()
                            .position(|k| *k == row.key)
                            .unwrap_or(usize::MAX)
                    });
                    rows.truncate(SHOWN);
                    s.rows = rows;
                    s.matches = Some(m);
                }
                self.rules.landed();
            }
            (Ask::DryRun(_), _) => self.rules.landed(),
            (Ask::Read(sentence), result) => {
                let reading = match result {
                    Ok(Answer::RuleReading(reading)) => Some(reading),
                    _ => None,
                };
                if let Some(s) = self.rules.sheet.as_mut() {
                    s.model.flying = None;
                    if let Some(kept) = s.model.asked.iter_mut().find(|(x, _)| *x == sentence) {
                        kept.1 = reading.clone();
                    }
                    // Still that sentence, its rows as the sentence left them: the reading
                    // takes their place (nothing moves when it reads the same).
                    let same = s.sentence.text.trim() == sentence;
                    if open
                        && same
                        && !s.hand
                        && let Some(reading) = reading
                        && s.take_reading(&reading)
                    {
                        self.rules.dry_run();
                    }
                }
            }
            (Ask::Put { id, new, run }, Ok(Answer::Autopilot(a))) => {
                self.rules.kept = Some(a);
                if run {
                    self.rules
                        .asks
                        .push((Command::RunRule(id), Ask::Run { new }));
                    return fx;
                }
                self.rule_sheet_closes(&mut fx);
                let words = if new { "Rule on" } else { "Rule saved" };
                fx.extend(self.compose_own_notice(
                    NoticeKind::Info,
                    words.to_owned(),
                    None,
                    UndoRef::None,
                    NOTICE_SECS,
                    now,
                ));
            }
            (Ask::Run { new }, result) => {
                let lead = if new { "Rule on" } else { "Rule saved" };
                let words = match result {
                    Ok(Answer::Autopilot(a)) => {
                        // Runs come newest first: what it added is what wasn't there. An older
                        // server's run has no count: it is one conversation.
                        let seen: Vec<i64> = self
                            .rules
                            .kept
                            .as_ref()
                            .map(|k| k.runs.iter().map(|x| x.seq).collect())
                            .unwrap_or_default();
                        let n: usize = a
                            .runs
                            .iter()
                            .filter(|x| !seen.contains(&x.seq))
                            .map(|x| x.conversations.max(1))
                            .sum();
                        self.rules.kept = Some(a);
                        format!(
                            "{lead} · done to {}",
                            w::plural_grouped(n, "{n} conversation", "{n} conversations")
                        )
                    }
                    _ => lead.to_owned(),
                };
                self.rule_sheet_closes(&mut fx);
                fx.extend(self.compose_own_notice(
                    NoticeKind::Info,
                    words,
                    None,
                    UndoRef::None,
                    NOTICE_SECS,
                    now,
                ));
            }
            (Ask::Put { .. }, Err(fault)) => {
                let clock = *self.clock();
                if let Some(s) = self.rules.sheet.as_mut() {
                    s.busy = false;
                    // The engine refused it: what's missing when the sheet can tell, else that
                    // it wasn't kept.
                    let rule = s.rule();
                    s.problem = r::problem(&rule, |words| clock.parse_when(words).is_some());
                    s.refused = s.problem.is_none();
                }
                if !matches!(fault, Fault::Invalid) {
                    fx.extend(self.compose_own_notice(
                        NoticeKind::Failed,
                        crate::mail::dir::sentence(fault).to_owned(),
                        None,
                        UndoRef::None,
                        NOTICE_SECS * 2.0,
                        now,
                    ));
                }
            }
            (Ask::Delete, Ok(Answer::Autopilot(a))) => {
                self.rules.kept = Some(a);
                self.rule_sheet_closes(&mut fx);
            }
            (Ask::Delete, Err(fault)) => {
                if let Some(s) = self.rules.sheet.as_mut() {
                    s.busy = false;
                    s.confirm = false;
                }
                fx.extend(self.compose_own_notice(
                    NoticeKind::Failed,
                    crate::mail::dir::sentence(fault).to_owned(),
                    None,
                    UndoRef::None,
                    NOTICE_SECS * 2.0,
                    now,
                ));
            }
            (Ask::List | Ask::Toggle | Ask::Undo, Ok(Answer::Autopilot(a))) => {
                self.rules.kept = Some(a)
            }
            // A switch the engine didn't take, or an undo too late: the list as it is.
            (Ask::Toggle | Ask::Undo, Err(_)) => self.rules.want_list(inbox_core::time::now_ms()),
            _ => {}
        }
        fx
    }
}
