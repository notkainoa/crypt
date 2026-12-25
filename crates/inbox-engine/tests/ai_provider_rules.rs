//! The requests Aplos sends, against made-up servers that refuse what each company's public pages
//! say the real one refuses (read on Dec 24, 2026). No network, no key, no mail.
//!
//! The servers also let a model think before it answers. Thinking counts toward the answer's
//! limit, so a request without room for it gets an empty answer, as it does for real. How many
//! tokens each level uses here is made up.
//!
//! To read every request: `cargo test -p inbox-engine --test ai_provider_rules -- --nocapture`.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::print_stdout)]

use inbox_api::{AiProviderId, EffectiveReasoning};
use inbox_engine::ai::provider::{
    CancelToken, ChatRole, ChatTurn, CompletionRequest, ProviderTarget, complete, stream_complete, test_provider,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

const WAIT: Duration = Duration::from_secs(10);
const LEVELS: [EffectiveReasoning; 4] =
    [EffectiveReasoning::Off, EffectiveReasoning::Low, EffectiveReasoning::Medium, EffectiveReasoning::High];

/// What a server makes of a request: the effort the model thinks at, or its refusal.
type Verdict = Result<&'static str, (u16, String)>;

fn refuse(status: u16, message: impl Into<String>) -> Verdict {
    Err((status, message.into()))
}

fn level(name: &str) -> &'static str {
    ["none", "minimal", "low", "medium", "high"].into_iter().find(|l| *l == name).unwrap_or("high")
}

/// platform.claude.com: model deprecations, "Turn off thinking", the Sonnet 5.6 migration guide.
fn anthropic(body: &Value) -> Verdict {
    let model = body["model"].as_str().unwrap_or_default();
    let always_thinks = match model {
        "claude-haiku-5-5" => false,
        "claude-sonnet-5-6" | "claude-opus-5-6" => true,
        _ => return refuse(404, format!("model: {model}")),
    };
    for sampling in ["temperature", "top_p", "top_k"] {
        if body.get(sampling).is_some() {
            return refuse(400, format!("`{sampling}` is not supported for this model."));
        }
    }
    if body["messages"].as_array().and_then(|m| m.last()).is_none_or(|m| m["role"] != "user") {
        return refuse(400, "This model does not support assistant message prefill. The conversation must end with a user message.");
    }
    let effort = body.pointer("/output_config/effort").and_then(Value::as_str).unwrap_or("medium");
    match body.pointer("/thinking/type").and_then(Value::as_str) {
        Some("disabled") if !always_thinks => Ok("none"),
        // Left out, both think.
        None | Some("adaptive") => Ok(level(effort)),
        Some(kind) => refuse(400, format!("\"thinking.type.{kind}\" is not supported for this model. Use \"thinking.type.adaptive\" and to minimize thinking, set \"output_config.effort\" to \"low\".")),
    }
}

/// aistudio.google.com: deprecations, thinking levels. That 3.5 Flash-Lite refuses a budget of zero
/// is from people who tried it; Google's pages only say to replace budgets with levels.
fn google(model: &str, body: &Value) -> Verdict {
    // Since Dec 1, 2026 these names are passed on.
    let model = match model {
        "gemini-2.5-flash" => "gemini-3.5-flash-lite",
        "gemini-2.5-pro" | "gemini-flash-latest" => "gemini-3.8-flash",
        model => model,
    };
    match body.pointer("/generationConfig/thinkingConfig/thinkingBudget").and_then(Value::as_u64) {
        Some(0) if model == "gemini-3.5-flash-lite" => return refuse(400, "Request contains an invalid argument."),
        Some(0..=1_024) => return Ok("low"),
        Some(1_025..=4_096) => return Ok("medium"),
        Some(_) => return Ok("high"),
        None => {}
    }
    let (default, minimal) = match model {
        "gemini-3.5-flash-lite" => ("minimal", true),
        "gemini-3.8-flash" => ("medium", false),
        "gemini-4-hydrogen" | "gemini-4-neon" => ("high", false),
        _ => return refuse(404, format!("models/{model} is not found for API version v1beta, or is not supported for generateContent.")),
    };
    let level = level(body.pointer("/generationConfig/thinkingConfig/thinkingLevel").and_then(Value::as_str).unwrap_or(default));
    if level == "minimal" && !minimal {
        return refuse(400, "Thinking level MINIMAL is not supported for this model.");
    }
    Ok(level)
}

/// developers.openai.com: deprecations, the three model pages, the Chat Completions reference.
fn openai(body: &Value) -> Verdict {
    let model = body["model"].as_str().unwrap_or_default();
    let can_stop = match model {
        "gpt-6-luna" | "gpt-6.1-terra" => true,
        "gpt-6.2-sol" => false,
        _ => return refuse(404, format!("The model `{model}` does not exist or you do not have access to it.")),
    };
    if body.get("max_tokens").is_some() {
        return refuse(400, "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.");
    }
    let effort = body["reasoning_effort"].as_str().unwrap_or("medium");
    if effort == "minimal" || (effort == "none" && !can_stop) {
        return refuse(400, format!("Unsupported value: 'reasoning_effort' does not support '{effort}' with this model."));
    }
    if effort != "none" && body.get("temperature").is_some() {
        return refuse(400, "Unsupported parameter: 'temperature' is not supported with this model.");
    }
    Ok(level(effort))
}

/// openrouter.ai: the public model list (`mandatory`, `supported_efforts`), reasoning tokens.
fn openrouter(body: &Value) -> Verdict {
    let model = body["model"].as_str().unwrap_or_default();
    // Never think. Without a host that answers at the length asked for, there is none (provider selection).
    let longest = match model {
        "cohere/command-r-08-2024" => Some(4_000),
        "amazon/nova-lite-v1" => Some(5_120),
        "google/gemma-2-27b-it" => Some(2_048),
        "perplexity/sonar-pro" => Some(8_000),
        _ => None,
    };
    if let Some(longest) = longest {
        return if body["max_tokens"].as_u64() > Some(longest) { refuse(404, "No endpoints found that can handle the requested parameters.") } else { Ok("none") };
    }
    // The makers refuse a temperature. OpenRouter may drop it on the way; this server doesn't.
    let maker_refuses = ["anthropic/claude-", "openai/gpt-5", "openai/gpt-6", "openai/gpt-sol-"];
    if body.get("temperature").is_some() && maker_refuses.iter().any(|start| model.trim_start_matches('~').starts_with(start)) {
        return refuse(400, "`temperature` is not supported for this model.");
    }
    let (lowest, default) = match model.split(':').next().unwrap_or_default() {
        "openai/gpt-5" => ("minimal", "medium"),
        "anthropic/claude-haiku-5.5" | "openai/gpt-6-luna" => ("none", "medium"),
        "anthropic/claude-sonnet-5.6" | "openai/gpt-6.2-sol" => ("low", "medium"),
        "openai/gpt-6.1-terra-pro" | "openai/gpt-oss-120b" | "openai/gpt-5.1-codex-mini" | "deepseek/deepseek-r1" => ("low", "medium"),
        "~anthropic/claude-sonnet-latest" | "~openai/gpt-sol-latest" | "~google/gemini-pro-latest" => ("low", "medium"),
        "google/gemini-3.5-flash-lite" => ("minimal", "minimal"),
        _ => return refuse(400, format!("{model} is not a valid model ID")),
    };
    let effort = level(body.pointer("/reasoning/effort").and_then(Value::as_str).unwrap_or(default));
    if matches!(effort, "none" | "minimal") && effort != lowest {
        return refuse(400, format!("Reasoning is mandatory for this endpoint and cannot be set to {effort}."));
    }
    Ok(effort)
}

/// The answer to one request, as (status, content type, body).
fn answer(provider: AiProviderId, path: &str, body: &Value) -> (u16, &'static str, String) {
    let stream = body["stream"] == true || path.contains("streamGenerateContent");
    let verdict = match provider {
        AiProviderId::Anthropic => anthropic(body),
        AiProviderId::Gemini => {
            let model = path.split("/models/").nth(1).and_then(|m| m.split(':').next()).unwrap_or_default();
            google(model, body)
        }
        AiProviderId::OpenAi => openai(body),
        _ => openrouter(body),
    };
    let effort = match verdict {
        Ok(effort) => effort,
        Err((status, message)) => return (status, "application/json", json!({ "error": { "message": message } }).to_string()),
    };
    let thinking = match effort {
        "none" => 0,
        "minimal" => 200,
        "low" => 700,
        "medium" => 3_000,
        _ => 9_000,
    };
    let ping = body.to_string().contains("single word OK");
    let limit = [&body["max_tokens"], &body["max_completion_tokens"], &body["generationConfig"]["maxOutputTokens"]]
        .into_iter()
        .find_map(Value::as_u64)
        .unwrap_or(0);
    // OpenRouter's reasoning page: "high" takes about 80% of the limit.
    let thinking = if provider == AiProviderId::OpenRouter { thinking.min(limit * 4 / 5) } else { thinking };
    let needed = thinking + if ping { 5 } else { 250 };
    let text = if limit >= needed { "The answer." } else { "" };
    let body = match (provider, stream) {
        (AiProviderId::Anthropic, false) => json!({ "content": [{ "type": "thinking", "thinking": "" }, { "type": "text", "text": text }] }),
        (AiProviderId::Anthropic, true) => json!({ "type": "content_block_delta", "delta": { "type": "text_delta", "text": text } }),
        (AiProviderId::Gemini, _) => json!({ "candidates": [{ "content": { "parts": [{ "text": text }] } }] }),
        (_, false) => json!({ "choices": [{ "message": { "content": text } }] }),
        (_, true) => json!({ "choices": [{ "delta": { "content": text } }] }),
    };
    if stream { (200, "text/event-stream", format!("data: {body}\n\n")) } else { (200, "application/json", body.to_string()) }
}

/// The settings in a request, without its messages.
fn settings(body: &Value) -> String {
    let mut kept = body.clone();
    if let Some(map) = kept.as_object_mut() {
        for words in ["messages", "contents", "system", "systemInstruction", "system_instruction"] {
            map.remove(words);
        }
    }
    kept.to_string()
}

type Log = Arc<Mutex<Vec<(u16, String)>>>;

/// A company's server on this computer. Answers its address and the requests it has had.
async fn serve(provider: AiProviderId) -> (String, Log) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let log = Log::default();
    let seen = log.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut raw = Vec::new();
            let mut chunk = vec![0u8; 16_384];
            let (path, body) = loop {
                let n = socket.read(&mut chunk).await.unwrap_or(0);
                raw.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&raw);
                if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                    let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()));
                    if rest.len() >= length.unwrap_or(0) {
                        let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                        break (path, serde_json::from_str::<Value>(rest).unwrap_or_default());
                    }
                }
                if n == 0 {
                    break Default::default();
                }
            };
            let (status, kind, out) = answer(provider, &path, &body);
            seen.lock().unwrap().push((status, settings(&body)));
            let head = format!("HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", out.len());
            let _sent = socket.write_all(format!("{head}{out}").as_bytes()).await;
        }
    });
    (base, log)
}

fn target(provider: AiProviderId, model: &str, base_url: &str, reasoning: EffectiveReasoning) -> ProviderTarget {
    ProviderTarget {
        own_process: None,
        provider,
        model: model.into(),
        base_url: base_url.into(),
        api_key: Some(Zeroizing::new("not-a-real-key".into())),
        reasoning,
    }
}

/// A request shaped like sorting one mail, or like a question in Ask.
fn request(model: &str, reasoning: EffectiveReasoning, sorting: bool) -> CompletionRequest {
    CompletionRequest {
        system: "Answer in JSON.".into(),
        messages: vec![ChatTurn { role: ChatRole::User, content: "Hello".into() }],
        model: model.into(),
        temperature: Some(if sorting { 0.1 } else { 0.3 }),
        max_tokens: if sorting { 448 } else { 1_024 },
        json_mode: sorting,
        reasoning: Some(reasoning),
    }
}

/// Sorts, asks and tests the connection with each model at each thinking level: every request must
/// be taken at the first try, and leave room for an answer.
async fn all_requests_are_taken(provider: AiProviderId, models: &[&str]) {
    let (base, log) = serve(provider).await;
    let mut faults = Vec::new();
    for model in models {
        for reasoning in LEVELS {
            let target = target(provider, model, &base, reasoning);
            for sorting in [true, false] {
                let req = request(model, reasoning, sorting);
                let got = if sorting {
                    complete(&target, &req, WAIT).await
                } else {
                    stream_complete(&target, &req, WAIT, &mut CancelToken::new(), |_| {}).await
                };
                let what = format!("{model}, {}, thinking {}", if sorting { "sorting" } else { "Ask" }, reasoning.slug());
                let tries: Vec<(u16, String)> = log.lock().unwrap().drain(..).collect();
                for (status, sent) in &tries {
                    println!("{what}\n    {status} {sent}");
                }
                match got {
                    Err(e) => faults.push(format!("{what}: {e}")),
                    Ok(r) if r.text.is_empty() => faults.push(format!("{what}: no room left for the answer")),
                    Ok(_) if tries.len() > 1 => faults.push(format!("{what}: {} tries", tries.len())),
                    Ok(_) => {}
                }
            }
        }
        let tested = test_provider(provider, Some(&target(provider, model, &base, EffectiveReasoning::Medium))).await;
        for (status, sent) in log.lock().unwrap().drain(..) {
            println!("{model}, Test connection\n    {status} {sent}");
        }
        if !tested.ok {
            faults.push(format!("{model}, Test connection: {}", tested.message));
        }
    }
    assert!(faults.is_empty(), "\n{}", faults.join("\n"));
}

#[tokio::test]
async fn anthropic_takes_every_request() {
    all_requests_are_taken(AiProviderId::Anthropic, &["claude-haiku-5-5", "claude-sonnet-5-6", "claude-opus-5-6"]).await;
}

#[tokio::test]
async fn google_takes_every_request() {
    all_requests_are_taken(AiProviderId::Gemini, &["gemini-3.5-flash-lite", "gemini-4-hydrogen", "gemini-3.8-flash", "gemini-4-neon"]).await;
    // Names somebody may still have picked by hand.
    all_requests_are_taken(AiProviderId::Gemini, &["gemini-2.5-flash", "gemini-2.5-pro", "gemini-flash-latest"]).await;
}

#[tokio::test]
async fn openai_takes_every_request() {
    all_requests_are_taken(AiProviderId::OpenAi, &["gpt-6-luna", "gpt-6.2-sol", "gpt-6.1-terra"]).await;
}

#[tokio::test]
async fn openrouter_takes_every_request() {
    all_requests_are_taken(
        AiProviderId::OpenRouter,
        &["anthropic/claude-haiku-5.5", "anthropic/claude-sonnet-5.6", "google/gemini-3.5-flash-lite", "openai/gpt-6-luna", "openai/gpt-6.2-sol"],
    )
    .await;
    // Tags belong to the name.
    all_requests_are_taken(AiProviderId::OpenRouter, &["openai/gpt-5:free", "openai/gpt-6-luna:nitro"]).await;
    // These can't answer at length.
    all_requests_are_taken(AiProviderId::OpenRouter, &["cohere/command-r-08-2024", "amazon/nova-lite-v1", "google/gemma-2-27b-it", "perplexity/sonar-pro"]).await;
    // These always think.
    all_requests_are_taken(
        AiProviderId::OpenRouter,
        &["openai/gpt-6.1-terra-pro", "openai/gpt-oss-120b", "openai/gpt-5.1-codex-mini", "deepseek/deepseek-r1", "~anthropic/claude-sonnet-latest", "~openai/gpt-sol-latest", "~google/gemini-pro-latest"],
    )
    .await;
}

/// What a new person gets, and every model offered before the live list is loaded.
#[tokio::test]
async fn no_model_aplos_offers_is_gone() {
    let mut gone = Vec::new();
    for provider in [AiProviderId::Anthropic, AiProviderId::Gemini, AiProviderId::OpenAi, AiProviderId::OpenRouter] {
        let (base, _log) = serve(provider).await;
        for model in provider.default_models() {
            if model.id == "openrouter/auto" {
                continue;
            }
            let off = EffectiveReasoning::Off;
            if let Err(e) = complete(&target(provider, &model.id, &base, off), &request(&model.id, off, false), WAIT).await {
                gone.push(format!("{}: {e}", model.id));
            }
        }
    }
    assert!(gone.is_empty(), "\n{}", gone.join("\n"));
}

/// Somebody who saved a key and never picked a model, with the settings the app kept before.
#[tokio::test]
async fn an_old_profile_asks_models_that_exist() {
    let dir = std::env::temp_dir().join(format!("aplos-old-ai-settings-{}", std::process::id()));
    let mut store = inbox_store::Store::create(&dir, None, true).expect("store");
    store.enable_projection(0).expect("tables");
    for (provider, sorting, chat) in [
        (AiProviderId::Gemini, "gemini-2.5-flash", "gemini-2.5-pro"),
        (AiProviderId::Anthropic, "claude-haiku-5-5", "claude-sonnet-4-5"),
        (AiProviderId::OpenAi, "gpt-5-mini", "gpt-5"),
        (AiProviderId::OpenRouter, "google/gemini-2.5-flash", "anthropic/claude-sonnet-5.6"),
    ] {
        let old = inbox_store::triage::StoredAiConfig { provider, triage_model: sorting.into(), chat_model: chat.into(), ..Default::default() };
        store.put_ai_config(&old, 0).expect("keep");
        let read = store.ai_config().expect("read");
        let (base, log) = serve(provider).await;
        for (model, reasoning, sorting) in [(&read.triage_model, EffectiveReasoning::Off, true), (&read.chat_model, EffectiveReasoning::Medium, false)] {
            let answer = complete(&target(provider, model, &base, reasoning), &request(model, reasoning, sorting), WAIT).await;
            assert_eq!(answer.expect("taken").text, "The answer.", "{model}");
        }
        assert!(log.lock().unwrap().iter().all(|(status, sent)| *status == 200 && !sent.contains("gpt-5")));
    }
    drop(store);
    let _removed = std::fs::remove_dir_all(&dir);
}
