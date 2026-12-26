use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use std::hash::{DefaultHasher, Hash, Hasher};

pub(super) fn local() -> Value {
    json!({"ran":false,"searched":[],"skipped":[],"partial":[]})
}

pub(super) async fn events(served: &Served, args: &Value) -> Result<Value, CallError> {
    let types: Vec<String> = match args.get("types") {
        None => vec![],
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|_| CallError::Invalid("types must be an array of event names.".into()))?,
    };
    if types.iter().any(|kind| {
        !matches!(
            kind.as_str(),
            "message.new" | "message.sent" | "send.failed" | "account.trouble"
        )
    }) {
        return Err(CallError::Invalid("Unknown event type.".into()));
    }
    let command = Command::WatchEvents {
        after: seq(args, "after")?.unwrap_or(0),
        limit: number(args, "limit", 1, 100, 20)?,
        account: text(args, "account")?,
        types,
    };
    Ok(match ask(served, command).await {
        Ok(Answer::WatchEvents {
            events,
            cursor,
            has_more,
        }) => ok(json!({ "cursor":cursor,"events":events,"has_more":has_more })),
        Ok(_) => refusal("Aplos Mail couldn't read the event feed."),
        Err(f) => refusal(fault_words(&f)),
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn search(
    served: &Served,
    agents: &Agents,
    args: &Value,
    scope: String,
    words: String,
    split: Option<String>,
    messages: bool,
    remote: bool,
    seen_stays: Option<bool>,
) -> Result<(Value, Vec<inbox_api::Shown>), CallError> {
    let limit = if messages { number(args, "limit", 1, 50, 20)? } else { number(args, "limit", 1, 200, 30)? };
    let mut hash = DefaultHasher::new();
    (&scope, &words, &split, messages, remote).hash(&mut hash);
    let identity = hash.finish();
    let after = if let Some(cursor) = text(args, "cursor")? {
        let bad = || CallError::Invalid("Use next from the same search.".into());
        let payload = if remote {
            cursor.strip_prefix("remote:").ok_or_else(bad)?
        } else {
            &cursor
        };
        let bytes = URL_SAFE_NO_PAD.decode(payload).map_err(|_| bad())?;
        let (tag, position): (u64, (i64, String, String)) =
            serde_json::from_slice(&bytes).map_err(|_| bad())?;
        if identity != tag {
            return Err(bad());
        }
        Some(position)
    } else {
        None
    };
    let mut report = local();
    let mut remote_hits = Vec::new();
    if remote {
        match ask(
            served,
            Command::SearchServer {
                text: words.clone(),
                scope: scope.clone(),
                limit: 200,
            },
        )
        .await
        {
            Ok(Answer::ServerSearch(found)) => {
                report = json!({"ran":found.ran || !found.searched.is_empty(),"searched":found.searched,"partial":found.partial,
                    "skipped":found.not_searched.into_iter().map(|(account,reason)| json!({ "account":account,"reason":reason })).collect::<Vec<_>>()});
                remote_hits = found.messages;
            }
            Err(f) => report["error"] = json!(fault_words(&f)),
            Ok(_) => report["error"] = json!("No provider search response."),
        }
    }
    let saved = if split.is_some() {
        match agents.preferences.splits().await {
            Ok(v) => v,
            Err(e) => return Ok((refusal(e), Vec::new())),
        }
    } else {
        vec![]
    };
    let cmd = Command::SearchMessages {
        text: words,
        scope,
        remote_hits,
        after,
        limit: limit + 1,
        conversations: !messages,
        split,
        saved,
    };
    let (mut hits, indexing, total, rows) = match ask(served, cmd).await {
        Ok(Answer::MessageHits {
            messages,
            indexing,
            total,
            rows,
        }) => (messages, indexing, total, rows),
        Ok(_) => return Ok((refusal("Aplos Mail couldn't read the matching messages."), Vec::new())),
        Err(f) => return Ok((refusal(fault_words(&f)), Vec::new())),
    };
    let has_more = hits.len() > limit;
    hits.truncate(limit);
    let next = hits.last().filter(|_| has_more).map(|m| {
        let payload = URL_SAFE_NO_PAD
            .encode(json!([identity, [m.date_ms, m.account, m.message_id]]).to_string());
        if remote {
            format!("remote:{payload}")
        } else {
            payload
        }
    });
    let mut keys = Vec::new();
    let mut values = Vec::new();
    let mut seen = Vec::new();
    for hit in hits {
        let key = Key::new(&hit.account, &hit.conversation_id);
        let value = if messages {
            let mut value = json!(hit);
            value.as_object_mut().unwrap().remove("date_ms");
            value.as_object_mut().unwrap().remove("unsent");
            say_unsent(&mut value, hit.headers.unsent);
            value["date"] = json!(iso(hit.date_ms));
            value
        } else if let Some(summary) = rows.iter().find(|s| s.key == key) {
            if let Some(stays) = seen_stays {
                seen.push(shown(summary, stays));
            }
            row(summary)
        } else {
            continue;
        };
        keys.push(key);
        values.push(value);
    }
    if let Err(failure) = splits::label(served, agents, &mut values, keys).await {
        return Ok((failure, Vec::new()));
    }
    let mut out = json!({"total":total,"remote":report});
    out[if messages {
        "messages"
    } else {
        "conversations"
    }] = json!(values);
    when(&mut out, "next", has_more, json!(next));
    when(&mut out, "indexing", indexing > 0, json!(indexing));
    Ok((ok(out), seen))
}
