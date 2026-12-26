//! OS Keychain and environment variable resolution for AI provider API keys.
//!
//! Keys are stored under the dedicated service `AI_SERVICE` (`"me.kainoa.aplos.ai"`) so they
//! never collide with mail account credentials or `inboxctl keychain-orphans`. Every handle is a
//! strict 36-character lowercase UUIDv4 as required by `source_imap::secrets`.
//!
//! Secret material is always held in `zeroize::Zeroizing<String>`, redacted in `Debug`, and
//! never returned over IPC.

use inbox_api::{AiProviderId, Fault, KeySource};
use inbox_store::triage::StoredAiConfig;
use std::fmt;
use std::path::Path;
use zeroize::Zeroizing;

/// Dedicated OS keychain service for Aplos AI provider keys (separate from mail credentials).
pub const AI_SERVICE: &str = "me.kainoa.aplos.ai";

/// Maximum accepted API key length (matches `source_imap::secrets` fixture limit).
pub const MAX_KEY_BYTES: usize = 4096;

/// Resolved API key with its origin; redacted in `Debug` and zeroized on drop.
#[derive(Clone)]
pub struct ResolvedKey {
    pub secret: Zeroizing<String>,
    pub source: KeySource,
}

impl ResolvedKey {
    pub fn as_str(&self) -> &str {
        self.secret.as_str()
    }
}

impl fmt::Debug for ResolvedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedKey")
            .field("source", &self.source)
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

/// Deterministic 36-character lowercase UUIDv4 keychain handle for each `AiProviderId`.
pub fn provider_handle(provider: AiProviderId) -> &'static str {
    match provider {
        AiProviderId::Gemini => "a10e0001-4a70-4c6f-9301-67656d696e69",
        AiProviderId::Anthropic => "a10e0002-4a70-4c6f-9302-616e7468726f",
        AiProviderId::OpenAi => "a10e0003-4a70-4c6f-9303-6f70656e6169",
        AiProviderId::OpenRouter => "a10e0004-4a70-4c6f-9304-6f70656e7274",
        AiProviderId::Ollama => "a10e0005-4a70-4c6f-9305-6f6c6c616d61",
        AiProviderId::OpenCode => "a10e0006-4a70-4c6f-9306-6f70656e6364",
        AiProviderId::AppleIntelligence => "a10e0007-4a70-4c6f-9307-6170706c6561",
    }
}

/// Strict validation matching `source_imap::secrets`: 36-character lowercase UUIDv4.
pub fn is_valid_uuidv4_handle(handle: &str) -> bool {
    if handle.len() != 36 {
        return false;
    }
    if !handle
        .bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
    {
        return false;
    }
    let Ok(parsed) = uuid::Uuid::parse_str(handle) else {
        return false;
    };
    parsed.get_version() == Some(uuid::Version::Random)
}

/// Validate and normalize a user-supplied API key before writing it to the credential store.
pub fn sanitize_key(raw: &Zeroizing<String>) -> Result<Zeroizing<String>, Fault> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_KEY_BYTES
        || !trimmed.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(Fault::Invalid);
    }
    Ok(Zeroizing::new(trimmed.to_owned()))
}

/// Host argument passed to `source_imap::secrets::open_in`: fixture profiles require a loopback
/// host guard; real profiles ignore it and use the OS keychain.
fn keychain_host(fixture: bool) -> &'static str {
    if fixture { "127.0.0.1" } else { "" }
}

/// Store (or replace) a provider's API key in the OS keychain (or fixture private file).
/// Returns the 36-character lowercase UUIDv4 handle stored.
pub fn store_key(
    dir: &Path,
    fixture: bool,
    provider: AiProviderId,
    existing_handle: Option<&str>,
    key: &Zeroizing<String>,
) -> Result<String, Fault> {
    let cleaned = sanitize_key(key)?;
    let handle = existing_handle
        .filter(|h| is_valid_uuidv4_handle(h))
        .unwrap_or_else(|| provider_handle(provider));
    let store = source_imap::secrets::open_in(
        dir,
        AI_SERVICE,
        handle,
        keychain_host(fixture),
        fixture,
        false,
    )
    .map_err(|e| {
        crate::log::note("AI keychain open failed", source_imap::secrets::reason(&*e));
        Fault::Credentials
    })?;
    store.replace(cleaned.as_str()).map_err(|e| {
        crate::log::note("AI keychain write failed", source_imap::secrets::reason(&*e));
        Fault::Credentials
    })?;
    Ok(handle.to_owned())
}

/// Remove a provider's API key from the OS keychain (idempotent if already absent).
pub fn clear_key(
    dir: &Path,
    fixture: bool,
    provider: AiProviderId,
    existing_handle: Option<&str>,
) -> Result<(), Fault> {
    let handle = existing_handle
        .filter(|h| is_valid_uuidv4_handle(h))
        .unwrap_or_else(|| provider_handle(provider));
    match source_imap::secrets::open_in(
        dir,
        AI_SERVICE,
        handle,
        keychain_host(fixture),
        fixture,
        false,
    ) {
        Ok(store) => {
            if let Err(e) = store.remove() {
                let why = source_imap::secrets::reason(&*e);
                if why != "keychainMissing" {
                    crate::log::note("AI keychain remove failed", why);
                    return Err(Fault::Credentials);
                }
            }
            Ok(())
        }
        Err(e) => {
            let why = source_imap::secrets::reason(&*e);
            if why == "keychainMissing" {
                Ok(())
            } else {
                crate::log::note("AI keychain open for clear failed", why);
                Err(Fault::Credentials)
            }
        }
    }
}

/// Read an API key directly from the provider's environment variable, if set and non-empty.
pub fn env_key(provider: AiProviderId) -> Option<Zeroizing<String>> {
    let var = provider.env_var()?;
    let val = std::env::var(var).ok()?;
    let trimmed = val.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_KEY_BYTES
        || !trimmed.bytes().all(|b| b.is_ascii_graphic())
    {
        return None;
    }
    Some(Zeroizing::new(trimmed.to_owned()))
}

/// Read a stored keychain key for `provider`, if one exists.
/// When `allow_prompts` is `false`, macOS keychain prompts are suppressed so background triage
/// never triggers unexpected consent dialogs.
pub fn keychain_key(
    dir: &Path,
    fixture: bool,
    config: &StoredAiConfig,
    provider: AiProviderId,
    allow_prompts: bool,
) -> Option<Zeroizing<String>> {
    let stored = config.keys.get(provider.slug());
    let should_try = stored.is_some_and(|k| k.source == KeySource::Keychain);
    if !should_try {
        return None;
    }
    let handle = stored
        .and_then(|k| k.handle.as_deref())
        .filter(|h| is_valid_uuidv4_handle(h))
        .unwrap_or_else(|| provider_handle(provider));
    let read = || {
        source_imap::secrets::open_in(
            dir,
            AI_SERVICE,
            handle,
            keychain_host(fixture),
            fixture,
            false,
        )
        .and_then(|s| s.get())
    };
    let result = if allow_prompts {
        read()
    } else {
        source_imap::secrets::without_prompts(read)
    };
    match result {
        Ok(secret) => {
            let trimmed = secret.trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.len() == secret.len() {
                Some(secret)
            } else {
                Some(Zeroizing::new(trimmed.to_owned()))
            }
        }
        Err(e) => {
            let why = source_imap::secrets::reason(&*e);
            if why != "keychainMissing" {
                crate::log::note("AI keychain read failed", why);
            }
            None
        }
    }
}

/// Resolve an API key in priority order: OS Keychain -> Environment Variable -> None.
pub fn resolve_key(
    dir: &Path,
    fixture: bool,
    config: &StoredAiConfig,
    provider: AiProviderId,
    allow_prompts: bool,
) -> Option<ResolvedKey> {
    if let Some(secret) = keychain_key(dir, fixture, config, provider, allow_prompts) {
        return Some(ResolvedKey {
            secret,
            source: KeySource::Keychain,
        });
    }
    if let Some(secret) = env_key(provider) {
        return Some(ResolvedKey {
            secret,
            source: KeySource::Env,
        });
    }
    None
}

/// Report the effective key source for `provider` without exposing any secret bytes.
pub fn effective_key_source(config: &StoredAiConfig, provider: AiProviderId) -> KeySource {
    if config
        .keys
        .get(provider.slug())
        .is_some_and(|k| k.source == KeySource::Keychain)
    {
        return KeySource::Keychain;
    }
    if env_key(provider).is_some() {
        return KeySource::Env;
    }
    KeySource::None
}

/// Whether the process is running in isolated demo mode (`INBOX_DEMO=1`).
pub fn is_demo_env() -> bool {
    std::env::var_os("INBOX_DEMO").is_some_and(|v| v == "1")
}

/// Whether the demo's mail is sorted on this device, as a real mailbox's is with AI off, instead of
/// coming with written summaries. Only in a development build, with `INBOX_DEMO_UNSORTED=1`: what
/// the app looks like before any AI has run.
pub fn demo_unsorted() -> bool {
    cfg!(debug_assertions) && std::env::var_os("INBOX_DEMO_UNSORTED").is_some_and(|v| v == "1")
}

/// Whether live external LLM calls are allowed while in demo mode (`INBOX_DEMO_LIVE_AI=1`).
pub fn demo_live_ai_allowed() -> bool {
    std::env::var_os("INBOX_DEMO_LIVE_AI").is_some_and(|v| v == "1")
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            // Counted: a Mac's clock can give two threads the same number.
            static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir().join(format!(
                "inbox-ai-secrets-{name}-{}-{stamp}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("mkdir");
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn provider_handles_are_distinct_valid_lowercase_uuidv4() {
        let mut seen = BTreeSet::new();
        for p in AiProviderId::ALL {
            let h = provider_handle(p);
            assert_eq!(h.len(), 36, "handle for {p:?} must be 36 chars");
            assert!(is_valid_uuidv4_handle(h), "handle for {p:?} must be valid UUIDv4: {h}");
            assert!(seen.insert(h), "duplicate handle {h}");
        }
        assert!(!is_valid_uuidv4_handle("anthropic-key"));
        assert!(!is_valid_uuidv4_handle("A10E0001-4A70-4C6F-9301-67656D696E69"));
        assert!(!is_valid_uuidv4_handle("a10e0001-4a70-1c6f-9301-67656d696e69")); // v1, not v4
    }

    #[test]
    fn sanitize_key_rejects_empty_newlines_and_oversized() {
        assert!(sanitize_key(&Zeroizing::new("   ".into())).is_err());
        assert!(sanitize_key(&Zeroizing::new("sk-abc\ndef".into())).is_err());
        assert!(sanitize_key(&Zeroizing::new("sk-abc def".into())).is_err());
        assert!(sanitize_key(&Zeroizing::new("sk-abc\tdef".into())).is_err());
        assert!(sanitize_key(&Zeroizing::new("sk-abc\u{200b}def".into())).is_err());
        assert!(sanitize_key(&Zeroizing::new("sk-émoji".into())).is_err());
        assert!(sanitize_key(&Zeroizing::new("sk-abc\x07def".into())).is_err());
        assert!(sanitize_key(&Zeroizing::new("a".repeat(MAX_KEY_BYTES + 1))).is_err());
        let ok = sanitize_key(&Zeroizing::new("  sk-test-123  ".into())).expect("valid");
        assert_eq!(ok.as_str(), "sk-test-123");
    }

    #[test]
    fn fixture_store_resolve_and_clear_round_trip() {
        let tmp = TempDir::new("roundtrip");
        let secret = Zeroizing::new("sk-fixture-secret-key-999".into());
        let handle = store_key(&tmp.0, true, AiProviderId::Gemini, None, &secret).expect("store");
        assert_eq!(handle, provider_handle(AiProviderId::Gemini));

        let mut cfg = StoredAiConfig::default();
        cfg.keys.insert(
            AiProviderId::Gemini.slug().to_owned(),
            inbox_store::triage::StoredKey {
                handle: Some(handle.clone()),
                source: KeySource::Keychain,
            },
        );
        let resolved =
            resolve_key(&tmp.0, true, &cfg, AiProviderId::Gemini, false).expect("resolved");
        assert_eq!(resolved.source, KeySource::Keychain);
        assert_eq!(resolved.as_str(), "sk-fixture-secret-key-999");
        let dbg = format!("{resolved:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("sk-fixture-secret-key-999"));

        clear_key(&tmp.0, true, AiProviderId::Gemini, Some(&handle)).expect("clear");
        assert!(keychain_key(&tmp.0, true, &cfg, AiProviderId::Gemini, false).is_none());
    }
}
