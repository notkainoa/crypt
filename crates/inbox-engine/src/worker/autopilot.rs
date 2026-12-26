//! Rule definitions are kept per server today; the feed's Value items aren't applied yet.
//! Their stored rows are Value-shaped so the definitions can follow between servers later.
use super::*;
use inbox_api::rules::{
    self, Action, Autopilot, Condition, MailKind, Reading, Rule, RuleMatches, RuleRun,
};
use inbox_store::autopilot::{NewRun, RuleMail, RunOp, RunRow};
use inbox_store::projection::{Catalog, INBOXES};
use serde_json::{Value, json};

pub(super) const LABEL_FOR_RULE: u64 = (1 << 62) + 12;
const ARRIVAL_BATCH: usize = 200;

fn undoable(run: &RunRow, now: i64) -> bool {
    !run.undone && now.saturating_sub(run.at_ms) < 86_400_000
}

impl Worker {
    pub(super) fn autopilot_command(&mut self, id: u64, c: Command) -> Result<()> {
        let answer = match c {
            Command::Rules => Answer::Autopilot(self.autopilot()?),
            Command::PutRule(mut rule) => {
                if rule.on
                    && (rules::problem(&rule, |w| LocalClock::now().parse_when(w).is_some())
                        .is_some()
                        || !rules::read(&rule.said).unread.is_empty())
                {
                    return Err(Fault::Invalid);
                }
                if let Some(a) = &mut rule.account
                    && !self.store.synthetic_key(a)?
                {
                    *a = self.account_id(a)?;
                }
                // What arrived before this change meets the rules as they were.
                self.autopilot_turn();
                if self
                    .store
                    .put_rule(&rule, &self.mesh.me, submission::now())?
                    && rule.on
                {
                    self.make_rule_labels(&rule)?;
                }
                Answer::Autopilot(self.autopilot()?)
            }
            Command::DeleteRule(id) => {
                self.store.delete_rule(&id, submission::now())?;
                Answer::Autopilot(self.autopilot()?)
            }
            Command::DryRunRule(rule) => {
                let (mails, scanned) = self.rule_matches(&rule)?;
                let total = mails.len();
                let keys = mails
                    .into_iter()
                    .take(rules::MATCHES_SHOWN)
                    .map(|m| Key::new(m.account, m.conversation))
                    .collect();
                Answer::RuleMatches(RuleMatches {
                    keys,
                    total,
                    scanned,
                })
            }
            Command::RunRule(id) => {
                let rule = self
                    .store
                    .rules()?
                    .into_iter()
                    .find(|r| r.id == id)
                    .ok_or(Fault::Invalid)?;
                let (mails, _) = self.rule_matches(&rule)?;
                let catalog = self.store.catalog()?;
                let mut firing = 0;
                for mail in mails {
                    if self.fetches(&mail.account) {
                        let ids = self.store.scoped_targets(
                            INBOXES,
                            &mail.account,
                            &mail.conversation,
                        )?;
                        self.act_rule(&rule, &mail, &ids, &catalog, "now", &mut firing)?;
                    }
                }
                Answer::Autopilot(self.autopilot()?)
            }
            Command::UndoRuleRun(seq) => {
                let now = submission::now();
                let clock = LocalClock::now().now_ms;
                // A row can be undone while it is not undone and less than a day old; the run is
                // undone row by row, so a row made inside the day is not lost to an older one.
                let rows = self
                    .store
                    .rule_firing(seq)?
                    .into_iter()
                    .filter(|r| undoable(r, clock))
                    .collect::<Vec<_>>();
                if rows.is_empty() {
                    return Err(Fault::Stale);
                }
                let mut first = None;
                for row in rows {
                    let mut failed = None;
                    for op in row.ops.iter().rev() {
                        if let Err(f) = self.undo_rule_op(op, &row.key, now) {
                            failed = Some(f);
                            break;
                        }
                    }
                    if let Some(f) = failed {
                        if first.is_none() {
                            first = Some(f);
                        }
                    } else {
                        self.store.rule_row_undone(row.seq)?;
                    }
                }
                if let Some(f) = first {
                    return Err(f);
                }
                Answer::Autopilot(self.autopilot()?)
            }
            Command::ReadRule(sentence) => {
                self.read_rule(id, &sentence);
                return Ok(());
            }
            _ => return Err(Fault::Invalid),
        };
        self.reply(id, Ok(answer));
        Ok(())
    }

    fn autopilot(&self) -> Result<Autopilot> {
        let now = LocalClock::now().now_ms;
        let runs = self
            .store
            .rule_runs()?
            .into_iter()
            .filter_map(|g| {
                // Its newest row places it and says what it did; it is undoable while any of its
                // rows is, and done once they all are.
                let row = g.rows.first()?;
                let conversations = g.rows.iter().map(|r| &r.key).collect::<BTreeSet<_>>().len();
                Some(RuleRun {
                    undoable: g.rows.iter().any(|r| undoable(r, now)),
                    seq: g.seq,
                    rule: row.rule.clone(),
                    key: row.key.clone(),
                    subject: row.subject.clone(),
                    from: row.from.clone(),
                    at_ms: row.at_ms,
                    did: row.did.clone(),
                    undone: g.rows.iter().all(|r| r.undone),
                    conversations,
                })
            })
            .collect();
        Ok(Autopilot {
            rules: self.store.rules()?,
            runs,
        })
    }

    fn make_rule_labels(&mut self, rule: &Rule) -> Result<()> {
        let names: BTreeSet<_> = rule
            .then
            .iter()
            .filter_map(|a| match a {
                Action::Label(name) => Some(name),
                _ => None,
            })
            .collect();
        if names.is_empty() {
            return Ok(());
        }
        let boxes = self.store.catalog()?.boxes;
        for a in self.store.google_accounts()? {
            if rule.account.as_ref().is_some_and(|id| *id != a.id) {
                continue;
            }
            for &name in &names {
                if !boxes.iter().any(|b| b.account == a.id && b.name == *name) {
                    crate::log::ok_or_note(
                        "rule label not requested",
                        self.label_command(
                            LABEL_FOR_RULE,
                            a.id.clone(),
                            labels::LabelJob::Create { name: name.clone() },
                        ),
                    );
                }
            }
        }
        Ok(())
    }

    fn rule_matches(&self, rule: &Rule) -> Result<(Vec<RuleMail>, usize)> {
        let text = rule.when.iter().any(|c| matches!(c, Condition::Words(_) | Condition::Outreach));
        let mut mails =
            self.store
                .rule_candidates(rule.account.as_deref(), rules::DRY_RUN_SCAN, text)?;
        let scanned = mails.len();
        mails.retain(|m| rules::matches(&rule.when, &m.facts));
        Ok((mails, scanned))
    }

    pub(super) fn autopilot_turn(&mut self) {
        crate::log::ok_or_note("rule arrivals not read", self.run_arrivals());
    }

    fn run_arrivals(&mut self) -> Result<()> {
        let mut rules = self.store.rules()?;
        rules.retain(|r| r.on);
        if rules.is_empty() {
            let (_, last) = self.store.rule_arrivals(1)?;
            self.store.rules_seen(last)?;
            return Ok(());
        }
        // This pass is one run a rule, however many of its batches act.
        let mut firings: BTreeMap<String, i64> = BTreeMap::new();
        loop {
            let (mails, last) = self.store.rule_arrivals(ARRIVAL_BATCH)?;
            let Some(newest) = mails.last() else {
                self.store.rules_seen(last)?;
                return Ok(());
            };
            let catalog = self.store.catalog()?;
            for mail in &mails {
                if !self.fetches(&mail.account) {
                    continue;
                }
                // One look before any rule acts: a rule later in this pass still acts on a
                // message an earlier one archived.
                let ids = self
                    .store
                    .scoped_targets(INBOXES, &mail.account, &mail.conversation)?;
                for rule in &rules {
                    if rule.account.as_ref().is_none_or(|a| *a == mail.account)
                        && rules::matches(&rule.when, &mail.facts)
                        && !self
                            .store
                            .rule_ran_on(&rule.id, &mail.account, &mail.entry)?
                    {
                        let mut firing = firings.get(&rule.id).copied().unwrap_or(0);
                        let acted = crate::log::ok_or_note(
                            "rule did not finish",
                            self.act_rule(rule, mail, &ids, &catalog, "arrival", &mut firing),
                        );
                        if acted.is_some() && firing != 0 {
                            firings.insert(rule.id.clone(), firing);
                        }
                    }
                }
            }
            self.store.rules_seen(newest.seq)?;
            if mails.len() < ARRIVAL_BATCH {
                return Ok(());
            }
        }
    }

    fn act_rule(
        &mut self,
        rule: &Rule,
        mail: &RuleMail,
        ids: &[String],
        catalog: &Catalog,
        source: &'static str,
        firing: &mut i64,
    ) -> Result<()> {
        let a = &mail.account;
        let provider = self.accounts.contains_key(a);
        if provider && let Err(f) = self.require_mail_writes(a) {
            crate::log::note("rule can't change mail", f);
            return Ok(());
        }
        if ids.is_empty() {
            return Ok(());
        }
        let key = Key::new(a, &mail.conversation);
        let mut run = NewRun {
            rule: rule.id.clone(),
            key: key.clone(),
            entry: mail.entry.clone(),
            subject: mail.facts.subject.clone(),
            from: if mail.facts.from_name.is_empty() {
                &mail.facts.from_address
            } else {
                &mail.facts.from_name
            }
            .clone(),
            // The app's clock (a fixture's INBOX_NOW), as the times it shows are.
            at_ms: LocalClock::now().now_ms,
            did: vec![],
            ops: vec![],
            firing: *firing,
        };
        let folders = if provider
            && !catalog
                .accounts
                .iter()
                .any(|c| c.id == *a && c.kind == "google")
        {
            Some(self.store.write_rights(a)?)
        } else {
            None
        };
        let local = if provider {
            vec![]
        } else {
            ids.iter().map(|id| (a.clone(), id.clone())).collect()
        };
        let mut moved = false;
        for action in &rule.then {
            let result = if matches!(action, Action::Quiet) {
                self.store
                    .set_filing_override(&run.key.account, &run.key.id, Some("Promotions"), submission::now())
                    .map(|prev| Some(RunOp::Filing { prev }))
                    .map_err(Fault::from)
            } else if provider {
                if moved && matches!(action, Action::Done) {
                    continue;
                }
                self.rule_mail_action(action, &run, ids, catalog, folders.as_ref())
            } else {
                let edit = match action {
                    Action::Done => Edit::Archive,
                    Action::Star => Edit::Star(true),
                    Action::Read => Edit::Read(true),
                    Action::Label(_) | Action::Remind(_) | Action::Quiet => continue,
                };
                self.store
                    .local_edit(&local, INBOXES, edit)
                    .map(|op| op.map(RunOp::Local))
                    .map_err(Fault::from)
            };
            match result {
                Ok(Some(op)) => {
                    moved |=
                        folders.is_some() && matches!(action, Action::Label(_) | Action::Remind(_));
                    run.did.push(action.clone());
                    run.ops.push(op);
                }
                Ok(None) => {}
                Err(f) => crate::log::note("rule action skipped", format!("{source}: {f}")),
            }
        }
        if !run.did.is_empty() {
            let seq = self.store.note_rule_run(&run)?;
            if *firing == 0 {
                *firing = seq;
            }
            if provider {
                self.schedule_mail(a)?;
            }
            self.changed(vec![a.clone()], vec![key], true, true, true, false)?;
        }
        Ok(())
    }

    fn rule_mail_action(
        &mut self,
        action: &Action,
        run: &NewRun,
        ids: &[String],
        catalog: &Catalog,
        folders: Option<&WriteRights>,
    ) -> Result<Option<RunOp>> {
        let key = &run.key;
        let boxes = || catalog.boxes.iter().filter(|b| b.account == key.account);
        let safe = |b: &BoxInfo| {
            !matches!(b.role.as_str(), "trash" | "junk" | "spam")
                && !folders.is_some_and(|r| {
                    r.trash.as_ref() == Some(&b.id)
                        || matches!(inbox_store::roles::suggest(&b.name), Some("trash" | "junk"))
                })
        };
        let mut until = None;
        let change = match action {
            Action::Done => {
                if let Some(rights) = folders
                    && !boxes().any(|b| Some(&b.id) == rights.archive.as_ref() && safe(b))
                {
                    crate::log::note("rule action skipped", "no archive folder");
                    return Ok(None);
                }
                MailAction::Archive
            }
            Action::Read => MailAction::Read(true),
            Action::Star => MailAction::Star(true),
            Action::Label(name) => {
                let dest = boxes()
                    .find(|b| b.name == *name)
                    .or_else(|| boxes().find(|b| b.leaf == *name));
                let Some(b) = dest.filter(|b| safe(b)) else {
                    crate::log::note("rule action skipped", "label or folder unavailable");
                    return Ok(None);
                };
                if folders.is_some() {
                    MailAction::Move {
                        collection: b.id.clone(),
                    }
                } else {
                    MailAction::Label {
                        collection: b.id.clone(),
                        apply: true,
                    }
                }
            }
            Action::Quiet => return Ok(None),
            Action::Remind(words) => {
                // An earlier rule in this pass may have taken it out of the inbox already: a
                // reminder would bring it back when undone, so it is not set.
                if self
                    .store
                    .scoped_targets(INBOXES, &key.account, &key.id)?
                    .is_empty()
                {
                    crate::log::note("rule action skipped", "already out of the inbox");
                    return Ok(None);
                }
                let Some(when) = LocalClock::now().parse_when(words) else {
                    return Ok(None);
                };
                let Some(b) = boxes().find(|b| b.name == SNOOZE_LABEL && safe(b)) else {
                    return Ok(None);
                };
                until = Some((when, &b.id));
                MailAction::Move {
                    collection: b.id.clone(),
                }
            }
        };
        let op = self
            .store
            .queue_mail(&key.account, &key.id, ids, &change, submission::now())?;
        if let Some((when, label)) = until {
            // The writes of snooze_now; all actions share the inbox targets, one schedule and one notice.
            if let Err(e) = self
                .store
                .snooze_add(&key.account, &key.id, when, label, submission::now())
            {
                if let Some(op) = op {
                    self.store.cancel_queued_group(op)?;
                }
                return Err(e.into());
            }
            return Ok(Some(RunOp::Snooze));
        }
        Ok(op.map(RunOp::Mail))
    }

    fn undo_rule_op(&mut self, op: &RunOp, key: &Key, now: i64) -> Result<()> {
        match op {
            RunOp::Mail(op) => {
                self.require_mail_writes(&key.account)?;
                let inv = self.store.undo_mail(*op, now)?;
                self.changed(
                    vec![key.account.clone()],
                    vec![key.clone()],
                    true,
                    true,
                    true,
                    false,
                )?;
                if inv.is_some() {
                    self.schedule_mail(&key.account)?;
                }
            }
            RunOp::Local(op) => {
                let keys = self
                    .store
                    .local_undo(*op)?
                    .into_iter()
                    .map(|(a, c)| Key::new(a, c))
                    .collect();
                self.changed(vec![key.account.clone()], keys, true, true, true, false)?;
            }
            RunOp::Snooze => match self.unsnooze(key) {
                Ok(_) | Err(Fault::Stale) => {}
                Err(f) => return Err(f),
            },
            RunOp::Filing { prev } => {
                self.store
                    .set_filing_override(&key.account, &key.id, prev.as_deref(), now)?;
                self.changed(
                    vec![key.account.clone()],
                    vec![key.clone()],
                    true,
                    true,
                    true,
                    false,
                )?;
            }
        }
        Ok(())
    }
}

impl Worker {
    fn rule_connection(&mut self) -> Option<(opencode::Client, OpenCodeModel)> {
        // The app asks as the sentence is typed: never before the person let words go by themselves.
        if !self.open_by_itself()
            || self
                .open
                .link
                .until_ms
                .is_some_and(|t| t > submission::now())
            || Instant::now() < self.open.retry_at
        {
            return None;
        }
        let model = self.open.model()?;
        if !self.ensure_client() {
            return None;
        }
        Some((self.open.client.clone()?, model))
    }

    fn read_rule(&mut self, id: u64, sentence: &str) {
        let local = rules::read(sentence);
        if !local.unread.is_empty()
            && let Some((client, model)) = self.rule_connection()
        {
            // Only the sentence goes: the choices are its own words,
            // never the person's label names.
            let ask = rule_request(sentence, &model, std::iter::empty());
            let generation = self.open.generation.load(std::sync::atomic::Ordering::SeqCst);
            self.jobs.spawn(async move {
                let merged = caught_or("rule", async { opencode::decision_rows(&client, &ask).await.and_then(|rows| merge_rule(&local, &ask, &rows)) }, || None).await;
                Done::RuleRead {
                    id,
                    generation,
                    local,
                    merged,
                }
            });
        } else {
            self.reply(id, Ok(Answer::RuleReading(local)));
        }
    }

    pub(super) fn finish_rule_read(
        &self,
        id: u64,
        generation: u64,
        local: Reading,
        merged: Option<Reading>,
    ) {
        let reading = if generation == self.open.generation.load(std::sync::atomic::Ordering::SeqCst) {
            merged.unwrap_or(local)
        } else {
            local
        };
        self.reply(id, Ok(Answer::RuleReading(reading)));
    }
}

fn add_candidate<'a>(list: &mut Vec<&'a str>, value: &'a str, limit: usize) {
    if list.len() < limit && !value.is_empty() && value != "none" && !list.contains(&value) {
        list.push(value);
    }
}

fn rule_request<'a>(
    sentence: &'a str,
    model: &OpenCodeModel,
    catalog: impl Iterator<Item = &'a str>,
) -> Value {
    let mut senders = Vec::new();
    let mut labels = Vec::new();
    // Quoted label names, including names with spaces. Apostrophes inside words aren't quotes.
    let mut quote = None;
    for (i, c) in sentence.char_indices() {
        if let Some((end, start)) = quote {
            if c == end
                && !(matches!(c, '\'' | '’')
                    && sentence[i + c.len_utf8()..].starts_with(char::is_alphanumeric))
            {
                add_candidate(&mut labels, sentence[start..i].trim(), 30);
                quote = None;
            }
        } else if !sentence[..i].ends_with(char::is_alphanumeric) {
            let end = match c {
                '\'' | '"' => c,
                '“' => '”',
                '‘' => '’',
                _ => continue,
            };
            quote = Some((end, i + c.len_utf8()));
        }
    }
    let words = sentence
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '@'))
        .filter(|w| !w.is_empty());
    for (i, word) in words.enumerate() {
        let capital = i != 0 && word.starts_with(char::is_uppercase);
        if word.contains(['@', '.']) || capital {
            add_candidate(&mut senders, word, 8);
        }
        if capital {
            add_candidate(&mut labels, word, 30);
        }
    }
    for name in catalog {
        if labels.len() == 30 {
            break;
        }
        // A catalog label can itself be an address. Only the person's typed addresses may go.
        if !name.contains('@') || sentence.contains(name) {
            add_candidate(&mut labels, name, 30);
        }
    }
    let choices = |values: Vec<&str>| {
        std::iter::once(json!({"value":"none","description":"None specified."}))
            .chain(
                values
                    .into_iter()
                    .map(|v| json!({"value":v,"description":v})),
            )
            .collect::<Vec<_>>()
    };
    let kinds: Vec<_> = std::iter::once(json!({"value":"any","description":"Any kind of email."}))
        .chain(
            MailKind::ALL
                .into_iter()
                .map(|k| json!({"value":k,"description":k.name()})),
        )
        .collect();
    json!({
        "model": {"id":model.id,"providerID":model.provider},
        "input": [{"type":"text","text":format!("Rule: {sentence}")}],
        "questions": [
            {"type":"choice","name":"kind","instructions":"Which kind of email the rule is for; any when it names no kind.","choices":kinds},
            {"type":"choice","name":"sender","instructions":"Who the email the rule is for comes from; none when it doesn't say.","choices":choices(senders)},
            {"type":"choice","name":"label","instructions":"The label the rule puts on the email; none when it puts none.","choices":choices(labels)},
            {"type":"predicate","name":"done","instructions":"The rule takes the email out of the inbox (archive it, mark it done)."},
            {"type":"predicate","name":"star","instructions":"The rule stars or flags the email."},
            {"type":"predicate","name":"read","instructions":"The rule marks the email as read."}
        ]
    })
}

/// The questions give both the row order and the only values the model was offered.
fn merge_rule(local: &Reading, ask: &Value, rows: &[Value]) -> Option<Reading> {
    let [kind, sender, label, done, star, read] = rows else {
        return None;
    };
    let meets = |row: &Value, field: &str, min: f64| {
        ["probability", "confidence"].iter().all(|key| {
            row.get(*key)
                .is_none_or(|v| v.as_f64().is_some_and(|n| (0.0..=1.0).contains(&n)))
        }) && row[field].as_f64().is_some_and(|n| n >= min)
    };
    let choice = |row: &Value, index: usize| -> Option<String> {
        let value = row["choice"].as_str()?;
        (row["type"] == "choice"
            && !matches!(value, "none" | "any")
            && meets(row, "confidence", 0.6)
            && ask["questions"][index]["choices"]
                .as_array()?
                .iter()
                .any(|c| c["value"] == value))
        .then(|| value.to_owned())
    };
    let mut reading = local.clone();
    if !local.when.iter().any(|c| matches!(c, Condition::Kind(_)))
        && let Some(k) = choice(kind, 0)
    {
        reading.when.push(Condition::Kind(
            serde_json::from_value(Value::String(k)).ok()?,
        ));
    }
    if !local.when.iter().any(|c| matches!(c, Condition::From(_)))
        && let Some(from) = choice(sender, 1)
    {
        reading.when.push(Condition::From(from));
    }
    if !local.then.iter().any(|a| matches!(a, Action::Label(_)))
        && let Some(name) = choice(label, 2)
    {
        reading.then.push(Action::Label(name));
    }
    for (row, action) in [
        (done, Action::Done),
        (star, Action::Star),
        (read, Action::Read),
    ] {
        if row["type"] == "predicate"
            && meets(row, "probability", 0.7)
            && !local.then.contains(&action)
        {
            reading.then.push(action);
        }
    }
    if reading.when.len() == local.when.len() && reading.then.len() == local.then.len() {
        return None;
    }
    Some(reading)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> OpenCodeModel {
        OpenCodeModel {
            provider: "test".into(),
            id: "test".into(),
            name: "Test".into(),
        }
    }

    #[test]
    fn choices_stay_within_the_sentence_and_own_labels() {
        let ask = rule_request(
            "When (a@b.io), Stripe or Stripe says “Office expenses” use it",
            &model(),
            ["Office expenses", "Already here", "hidden@example.org"].into_iter(),
        );
        let values = |i: usize| {
            ask["questions"][i]["choices"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| &c["value"])
                .collect::<Vec<_>>()
        };
        assert_eq!(values(1), ["none", "a@b.io", "Stripe", "Office"]);
        assert_eq!(
            values(2),
            [
                "none",
                "Office expenses",
                "Stripe",
                "Office",
                "Already here"
            ]
        );
        let words = (0..40)
            .map(|i| format!("Place{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let ask = rule_request(&words, &model(), std::iter::empty());
        assert_eq!(
            ask["questions"][1]["choices"].as_array().map(Vec::len),
            Some(9)
        );
        assert_eq!(
            ask["questions"][2]["choices"].as_array().map(Vec::len),
            Some(31)
        );
    }

    #[test]
    fn merge_preserves_local_and_requires_offered_confident_answers() {
        let ask = rule_request(
            "when Stripe asks about Finance",
            &model(),
            std::iter::empty(),
        );
        let local = Reading {
            when: vec![Condition::From("already read".into())],
            then: vec![Action::Read],
            unread: vec!["unclear".into()],
        };
        let mut rows = [
            json!({"type":"choice","choice":"receipt","confidence":0.6}),
            json!({"type":"choice","choice":"Stripe","confidence":0.91}),
            json!({"type":"choice","choice":"Invented","confidence":0.99}),
            json!({"type":"predicate","probability":0.7}),
            json!({"type":"predicate","probability":1.1}),
            json!({"type":"choice","probability":1}),
        ];
        assert_eq!(
            merge_rule(&local, &ask, &rows),
            Some(Reading {
                when: vec![
                    Condition::From("already read".into()),
                    Condition::Kind(MailKind::Receipt)
                ],
                then: vec![Action::Read, Action::Done],
                unread: vec!["unclear".into()],
            })
        );
        rows[0]["confidence"] = json!(0.59);
        rows[3]["probability"] = json!(0.69);
        assert_eq!(merge_rule(&local, &ask, &rows), None);
    }

    #[test]
    fn a_run_from_an_older_server_reads_with_no_count() -> serde_json::Result<()> {
        let answer = r#"{"rules":[],"runs":[{"seq":1,"rule":"r","key":{"account":"a","id":"c"},"subject":"s","from":"f","at_ms":0,"did":[],"undone":false,"undoable":true}]}"#;
        let answer: Autopilot = serde_json::from_str(answer)?;
        assert_eq!(answer.runs.len(), 1);
        assert_eq!(answer.runs[0].conversations, 0);
        Ok(())
    }
}
