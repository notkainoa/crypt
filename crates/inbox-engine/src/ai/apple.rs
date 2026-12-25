//! Apple Intelligence: Apple's own model on this Mac, asked through `inbox-apple-ai`
//! (platform/apple-ai.swift), a program of its own beside the app's.
//!
//! - One run answers one request, and ends when this drops it: that is how an answer is stopped.
//! - Nothing leaves the Mac, and nothing here ever turns to another provider. Whatever goes wrong is
//!   an error that says what (`ProviderError::NotReady`, `TooMuch`, `Refused`, `RateLimited`).
//! - The model reads little at once (`SystemLanguageModel.contextSize`: 4,096 tokens, instructions
//!   and answer included). The helper counts first; what doesn't fit is `TooMuch`, never cut.

use super::provider::{CancelToken, ChatRole, CompletionRequest, CompletionResponse, ProviderError, TokenUsage};
use inbox_api::{APPLE_MODEL, AppleAiState};
use std::time::Duration;

/// Asking for the state loads no model.
const STATE_TIMEOUT: Duration = Duration::from_secs(10);
/// Tries again after macOS held a request back. Apple gives no number for how long it does.
const BUSY_MS: i64 = 60_000;

/// Whether it can be asked right now.
pub async fn state() -> AppleAiState {
    let mut state = AppleAiState::NotReady;
    let question = serde_json::json!({ "op": "state" });
    let asked = ask(&question, STATE_TIMEOUT, None, |line| {
        if let Some(word) = line["state"].as_str() {
            state = state_of(word).unwrap_or(AppleAiState::NotReady);
        }
        Ok(())
    });
    match asked.await {
        Err(ProviderError::NotReady(why)) => why,
        _ => state,
    }
}

/// Whether `req` and its answer fit in what the model reads at once. Where macOS can't count
/// (before 26.4) it says yes, and the answer itself may still be `TooMuch`.
pub async fn fits(req: &CompletionRequest) -> Result<bool, ProviderError> {
    match ask(&request("fits", req), STATE_TIMEOUT, None, |_| Ok(())).await {
        Ok(()) => Ok(true),
        Err(ProviderError::TooMuch) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Answer `req`, telling `on_token` each new piece.
pub async fn stream(
    req: &CompletionRequest,
    timeout: Duration,
    cancel: Option<&mut CancelToken>,
    mut on_token: impl FnMut(&str),
) -> Result<CompletionResponse, ProviderError> {
    let mut text = String::new();
    let mut usage = TokenUsage::default();
    let mut done = false;
    ask(&request("answer", req), timeout, cancel, |line| {
        if let Some(more) = line["text"].as_str() {
            text.push_str(more);
            on_token(more);
        }
        if line["done"].as_bool() == Some(true) {
            done = true;
            usage.tokens_in = line["tokens_in"].as_u64().unwrap_or(0);
            usage.tokens_out = line["tokens_out"].as_u64().unwrap_or(0);
        }
        Ok(())
    })
    .await?;
    if !done {
        return Err(ProviderError::Malformed("Apple Intelligence stopped before its answer was finished".into()));
    }
    Ok(CompletionResponse { text, model: APPLE_MODEL.into(), usage })
}

/// As `stream`, all at once. Its refusal in words is an error here: it would be sent as the draft.
pub async fn complete(req: &CompletionRequest, timeout: Duration) -> Result<CompletionResponse, ProviderError> {
    let said = stream(req, timeout, None, |_| {}).await?;
    if is_refusal(&said.text) { Err(error_of("refused", "")) } else { Ok(said) }
}

/// Apple's way to say no when it is asked for plain text ("Sorry, but I can't assist with that."),
/// which nothing but the words tells from an answer. A person's own "Sorry, I can't make Friday" isn't.
fn is_refusal(text: &str) -> bool {
    let text = text.trim().replace('\u{2019}', "'").to_lowercase();
    text.len() < 200
        && ["can't", "cannot", "can not", "unable to"].iter().any(|no| {
            ["assist with that", "help with that", "assist with this request", "help with this request", "fulfill that request", "fulfill this request", "assist you with that", "help you with that"]
                .iter()
                .any(|what| text.contains(&format!("{no} {what}")))
        })
}

fn request(op: &str, req: &CompletionRequest) -> serde_json::Value {
    let turns: Vec<_> = req
        .messages
        .iter()
        .map(|m| serde_json::json!({ "own": m.role == ChatRole::Assistant, "text": m.content }))
        .collect();
    serde_json::json!({ "op": op, "system": req.system, "turns": turns, "temperature": req.temperature, "max_tokens": req.max_tokens })
}

fn state_of(word: &str) -> Option<AppleAiState> {
    Some(match word {
        "ready" => AppleAiState::Ready,
        "downloading" => AppleAiState::Downloading,
        "off" => AppleAiState::SwitchedOff,
        "needs_newer_macos" => AppleAiState::NeedsNewerMacos,
        "not_this_mac" => AppleAiState::NotThisMac,
        "not_ready" => AppleAiState::NotReady,
        _ => return None,
    })
}

/// The helper's `error` word as this engine's error.
fn error_of(word: &str, detail: &str) -> ProviderError {
    if let Some(state) = state_of(word) {
        return ProviderError::NotReady(state);
    }
    match word {
        "too_long" => ProviderError::TooMuch,
        "busy" => ProviderError::RateLimited {
            retry_after_ms: Some(BUSY_MS),
            message: "macOS is holding Apple Intelligence back for the moment. Try again in a minute.".into(),
        },
        "refused" => ProviderError::Refused("Apple Intelligence wouldn't answer this one."),
        "language" => ProviderError::Refused("Apple Intelligence doesn't know this language yet."),
        _ => {
            crate::log::note("Apple Intelligence failed", detail);
            ProviderError::Malformed("Apple Intelligence couldn't finish its answer. Try again.".into())
        }
    }
}

#[cfg(not(target_os = "macos"))]
async fn ask(
    _request: &serde_json::Value,
    _timeout: Duration,
    _cancel: Option<&mut CancelToken>,
    _on_line: impl FnMut(&serde_json::Value) -> Result<(), ProviderError>,
) -> Result<(), ProviderError> {
    Err(ProviderError::NotReady(AppleAiState::NotThisMac))
}

/// Run the helper with one request, and hand over each line it says until it ends.
#[cfg(target_os = "macos")]
async fn ask(
    request: &serde_json::Value,
    timeout: Duration,
    cancel: Option<&mut CancelToken>,
    mut on_line: impl FnMut(&serde_json::Value) -> Result<(), ProviderError>,
) -> Result<(), ProviderError> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let missing = || ProviderError::NotReady(AppleAiState::NotInThisBuild);
    let mut child = tokio::process::Command::new(helper().ok_or_else(missing)?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| missing())?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(missing());
    };
    let mut line = request.to_string();
    line.push('\n');
    // Kept open until the end: the helper ends itself when it closes.
    if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
        return Err(ProviderError::Malformed("Apple Intelligence didn't take the question".into()));
    }
    let mut lines = BufReader::new(stdout).lines();
    let read = async {
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(said) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
            if let Some(word) = said["error"].as_str() {
                return Err(error_of(word, said["detail"].as_str().unwrap_or_default()));
            }
            on_line(&said)?;
        }
        Ok(())
    };
    let cancelled = async {
        match cancel {
            Some(c) => c.cancelled().await,
            None => std::future::pending().await,
        }
    };
    let ended = tokio::select! {
        r = read => r,
        () = cancelled => Err(ProviderError::Cancelled),
        () = tokio::time::sleep(timeout) => Err(ProviderError::Network("Apple Intelligence took too long to answer. Try again.".into())),
    };
    // An answer that isn't wanted any more doesn't keep the Mac busy.
    let _ended = child.kill().await;
    drop(stdin);
    ended
}

/// The helper beside this program; in a development build also where Cargo left it (tests run
/// from another folder).
#[cfg(target_os = "macos")]
fn helper() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    return Some(stand_in());
    #[allow(unreachable_code, reason = "tests never ask the real one")]
    if let Some(stand_in) = inbox_source::lab_var_os!("INBOX_APPLE_AI") {
        return Some(stand_in.into());
    }
    let beside = std::env::current_exe().ok()?.parent()?.join("inbox-apple-ai");
    if beside.is_file() {
        return Some(beside);
    }
    #[cfg(debug_assertions)]
    if let Some(built) = option_env!("INBOX_DEV_APPLE_AI") {
        return Some(built.into());
    }
    None
}

/// What tests ask instead: a script that answers by the words it finds in the question.
#[cfg(all(test, target_os = "macos"))]
fn stand_in() -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    static AT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    AT.get_or_init(|| {
        let at = std::env::temp_dir().join(format!("aplos-apple-stand-in-{}", std::process::id()));
        std::fs::write(
            &at,
            r#"#!/bin/sh
IFS= read -r q
case "$q" in
*'"op":"state"'*) echo '{"state":"downloading"}' ;;
*SAY-OFF*) echo '{"error":"off","detail":""}' ;;
*SAY-LONG*) echo '{"error":"too_long","detail":"9000 + 320 of 4096"}' ;;
*SAY-NO*) echo '{"error":"refused","detail":""}' ;;
*SAY-BUSY*) echo '{"error":"busy","detail":""}' ;;
*SAY-HALF*) echo '{"text":"Half an ans"}' ;;
*SAY-SLOW*) echo '{"text":"One"}'; exec sleep 30 ;;
*'"op":"fits"'*'[2] From:'* | *'"op":"fits"'*'said earlier'*) echo '{"error":"too_long","detail":""}' ;;
*'"op":"fits"'*) echo '{"fits":true}' ;;
*MAIL_SOURCES*) echo '{"text":"It is due "}'; echo '{"text":"Dec 22 [1]."}'; echo '{"done":true,"tokens_in":900,"tokens_out":9}' ;;
*) printf '%s\n' '{"text":"```json\n{\"job\": \"ask\", \"sure\": true, \"waiting\": false, \"injection\": false, \"short\": \"$84.00 due Dec 22\", \"why\": \"Invoice #4821 for $84.00 is due Dec 22\"}\n```"}'
   echo '{"done":true,"tokens_in":700,"tokens_out":60}' ;;
esac
"#,
        )
        .expect("write the stand-in");
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).expect("make it a program");
        at
    })
    .clone()
}

#[cfg(all(test, target_os = "macos"))]
mod asked {
    use super::super::provider::ChatTurn;
    use super::*;

    fn saying(text: &str) -> CompletionRequest {
        CompletionRequest {
            system: "Rules".into(),
            messages: vec![ChatTurn { role: ChatRole::User, content: text.into() }],
            model: APPLE_MODEL.into(),
            temperature: None,
            max_tokens: 64,
            json_mode: false,
            reasoning: None,
        }
    }

    #[tokio::test]
    async fn whatever_goes_wrong_is_said_as_what_it_is() {
        assert_eq!(state().await, AppleAiState::Downloading);
        for (text, code) in [("SAY-OFF", "notReady"), ("SAY-LONG", "tooLong"), ("SAY-NO", "refused"), ("SAY-BUSY", "rateLimited"), ("SAY-HALF", "provider")] {
            assert_eq!(complete(&saying(text), STATE_TIMEOUT).await.expect_err(text).code(), code, "{text}");
        }
    }

    #[tokio::test]
    async fn a_stopped_answer_ends_at_once() {
        let mut cancel = CancelToken::new();
        let stop = cancel.clone();
        let started = std::time::Instant::now();
        let mut said = String::new();
        let ended = stream(&saying("SAY-SLOW"), Duration::from_secs(20), Some(&mut cancel), |t| {
            said.push_str(t);
            stop.cancel();
        })
        .await;
        assert!(matches!(ended, Err(ProviderError::Cancelled)), "{ended:?}");
        assert_eq!(said, "One");
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_of_the_helper_is_known() {
        let helper = include_str!("../../platform/apple-ai.swift");
        for word in ["ready", "downloading", "off", "needs_newer_macos", "not_this_mac", "not_ready"] {
            assert!(helper.contains(&format!("\"{word}\"")), "{word}");
            assert!(state_of(word).is_some(), "{word}");
        }
        for (word, code) in [("too_long", "tooLong"), ("busy", "rateLimited"), ("refused", "refused"), ("language", "refused"), ("failed", "provider")] {
            assert!(helper.contains(&format!("\"{word}\"")), "{word}");
            assert_eq!(error_of(word, "").code(), code, "{word}");
        }
        assert_eq!(error_of("off", "").code(), "notReady");
    }

    #[test]
    fn a_refusal_is_no_draft_and_a_draft_no_refusal() {
        for no in ["I'm sorry, but I can't assist with that request.", "Sorry, but I can\u{2019}t help with that.", "I apologize, but I cannot fulfill this request."] {
            assert!(is_refusal(no), "{no}");
        }
        for draft in ["Sorry, I can't make Friday. Does Monday work?", "Thanks, I can help with that on Tuesday.", "Unfortunately I cannot come.", ""] {
            assert!(!is_refusal(draft), "{draft}");
        }
    }
}
