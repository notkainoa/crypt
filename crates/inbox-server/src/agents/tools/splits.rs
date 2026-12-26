//! Adapt the engine's split reads to MCP. Classification, freshness, overlap, paging
//! and the inbox window all belong to the engine.
use super::*;
use inbox_api::{SplitMember, SplitRead};

async fn inspect(
    served: &Served,
    agents: &Agents,
    mailbox: &str,
    read: SplitRead,
) -> Result<Answer, Value> {
    let saved = agents.preferences.splits().await.map_err(refusal)?;
    ask(
        served,
        Command::InboxSplits {
            mailbox: mailbox.into(),
            saved,
            read,
        },
    )
    .await
    .map_err(|f| match f {
        Fault::Invalid => refusal("Use an inbox mailbox and a split id from split_counts."),
        _ => refusal(fault_words(&f)),
    })
}

pub(super) async fn counts(
    served: &Served,
    agents: &Agents,
    args: &Value,
) -> Result<Value, CallError> {
    let mailbox = text(args, "mailbox")?.unwrap_or_else(|| "@inboxes".into());
    Ok(
        match inspect(served, agents, &mailbox, SplitRead::Counts).await {
            Ok(Answer::SplitCounts(counts)) => ok(json!({"mailbox":mailbox, "splits":counts})),
            Ok(_) => refusal("Aplos Mail couldn't count the inbox splits."),
            Err(answer) => answer,
        },
    )
}

fn annotate(rows: &mut [Value], keys: &[Key], members: &[SplitMember]) {
    for (row, key) in rows.iter_mut().zip(keys) {
        let member = members.iter().find(|m| &m.key == key);
        row["split"] = json!(member.map(|m| &m.split));
        row["custom_splits"] = member.map_or_else(|| json!([]), |m| json!(m.saved));
    }
}

async fn triage(served: &Served, rows: &mut [Value], keys: &[Key]) -> Result<(), Value> {
    if keys.is_empty() { return Ok(()); }
    let facts = match ask(served, Command::ConversationTriage { keys: keys.to_vec() }).await {
        Ok(Answer::ConversationTriage(facts)) => facts,
        Ok(_) => return Err(refusal("Aplos Mail couldn't read conversation triage.")),
        Err(fault) => return Err(refusal(fault_words(&fault))),
    };
    for (row, facts) in rows.iter_mut().zip(facts) {
        row["last_sender_is_me"] = json!(facts.last_sender_is_me);
        row["awaiting_my_reply"] = json!(facts.awaiting_my_reply);
        row["is_automated"] = json!(facts.is_automated);
        row["has_unsubscribe"] = json!(facts.has_unsubscribe);
    }
    Ok(())
}

pub(super) async fn label(
    served: &Served,
    agents: &Agents,
    rows: &mut [Value],
    keys: Vec<Key>,
) -> Result<(), Value> {
    if rows.is_empty() {
        return Ok(());
    }
    if rows[0].get("message_count").is_some() { triage(served, rows, &keys).await?; }
    match inspect(served, agents, "@inboxes", SplitRead::Members(keys.clone())).await? {
        Answer::SplitMembers(members) => {
            annotate(rows, &keys, &members);
            Ok(())
        }
        _ => Err(refusal("Aplos Mail couldn't read split membership.")),
    }
}

/// Read only unquoted operator tokens; a phrase containing "split:feed" is still text.
pub(super) fn extract(query: &str) -> Result<Option<(String, String)>, CallError> {
    let mut split = None;
    let mut terms = Vec::new();
    for token in inbox_core::search_text::tokens(query) {
        if token.op.as_deref() == Some("split")
            || token.op.as_deref() == Some("in") && matches!(token.value.as_str(), "important" | "feed" | "other")
        {
            if token.value.is_empty() || split.replace(token.value).is_some() {
                return Err(CallError::Invalid(
                    "Specify one split id from split_counts.".into(),
                ));
            }
        } else {
            terms.push(&query[token.range]);
        }
    }
    Ok(split.map(|id| (id, terms.join(" "))))
}

pub(super) async fn page(
    served: &Served,
    agents: &Agents,
    args: &Value,
    mailbox: &str,
    split: String,
    text_query: String,
    seen_stays: Option<bool>,
) -> Result<(Value, Vec<inbox_api::Shown>), CallError> {
    let read = SplitRead::Page {
        split,
        text: text_query,
        unread_only: flag(args, "unread_only")?,
        limit: number(args, "limit", 1, 200, 30)?,
        after: text(args, "cursor")?,
    };
    Ok(match inspect(served, agents, mailbox, read).await {
        Ok(Answer::SplitPage {
            rows,
            members,
            total,
            more,
            next,
        }) => {
            let keys = rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
            let seen = seen_stays.map(|stays| rows.iter().map(|r| shown(r, stays)).collect()).unwrap_or_default();
            let mut conversations = rows.iter().map(row).collect::<Vec<_>>();
            if let Err(failure) = triage(served, &mut conversations, &keys).await { return Ok((failure, Vec::new())); }
            annotate(&mut conversations, &keys, &members);
            let mut out = json!({"conversations":conversations,"total":total});
            if args.get("query").is_some() { out["remote"] = super::watchers::local(); }
            when(&mut out, "more", more, json!(true));
            when(&mut out, "next", next.is_some(), json!(next));
            (ok(out), seen)
        }
        Ok(_) => (refusal("Aplos Mail couldn't list this split."), Vec::new()),
        Err(answer) => (answer, Vec::new()),
    })
}
