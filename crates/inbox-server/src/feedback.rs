//! Crash-only facts gathered from this computer for public GitHub issues (`inbox_api::feedback`
//! formats the URL and body): operating system, processor, and sanitized crash places from recent
//! crash reports. Never reads `service.log` or engine mail logs into public issue URLs so email
//! addresses, subjects, names, folders, or server names cannot leak.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use inbox_api::feedback::{self, Facts, Prefill};
use inbox_core::settings::Theme;

/// Crash reports this recent are read, the newest few.
const CRASH_AGE: Duration = Duration::from_secs(14 * 24 * 3600);
const CRASH_FILES: usize = 5;

/// Public-safe facts for GitHub Issues: version, OS/chip, and sanitized recent crash places only.
/// Profile logs (`service.log`, engine logs) and account lists are deliberately excluded.
pub fn facts(_profile: &Path, version: String, _theme: String, _accounts: Vec<(String, String)>, crashes: Option<PathBuf>) -> Facts {
    let crashes = crashes.or_else(crash_folder);
    Facts { version, system: system(), chip: chip(), log: crashes.as_deref().map(crash_lines).unwrap_or_default(), ..Facts::default() }
}

/// Public feedback text (`facts`, worded by `feedback::prefill`; no email recipient).
pub fn prefill(profile: &Path, version: String, theme: String, accounts: Vec<(String, String)>, crashes: Option<PathBuf>) -> Prefill {
    feedback::prefill(&facts(profile, version, theme, accounts, crashes))
}

/// What a crash's issue carries as the app closes: version, system, chip, and sanitized crash
/// places (the one just written among them).
pub fn crash_facts(version: String, crashes: Option<&Path>) -> Facts {
    let log = crashes.map(crash_lines).unwrap_or_default();
    Facts { version, system: system(), chip: chip(), log, ..Facts::default() }
}

/// "Slate, dark" from a theme's id and the appearance chosen ("system", "light", "dark").
pub fn theme_words(id: &str, appearance: &str) -> String {
    let name = Theme::from_id(id).map_or("Own theme", Theme::name);
    let mode = match appearance {
        "light" => "light",
        "dark" => "dark",
        _ => "follows the system",
    };
    format!("{name}, {mode}")
}

/// "macOS 26.1", "Windows 11 Pro 10.0.26100", "Ubuntu 24.04": asked once a run (a process on a
/// Mac), so opening the issue again waits for nothing.
pub fn system() -> String {
    static SYSTEM: OnceLock<String> = OnceLock::new();
    SYSTEM
        .get_or_init(|| {
            #[cfg(target_os = "macos")]
            {
                let v = std::process::Command::new("/usr/bin/sw_vers").arg("-productVersion").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).filter(|v| !v.is_empty());
                v.map_or_else(|| "macOS".to_owned(), |v| format!("macOS {v}"))
            }
            #[cfg(not(target_os = "macos"))]
            {
                let v = inbox_platform::os_version();
                if !v.trim().is_empty() {
                    v
                } else if cfg!(target_os = "windows") {
                    "Windows".to_owned()
                } else {
                    "Linux".to_owned()
                }
            }
        })
        .clone()
}

/// The processor by its name where the system says it, and its architecture: "Apple M2 Max
/// (aarch64)".
pub fn chip() -> String {
    static CHIP: OnceLock<String> = OnceLock::new();
    CHIP.get_or_init(|| {
        let arch = std::env::consts::ARCH;
        #[cfg(target_os = "macos")]
        let name = std::process::Command::new("/usr/sbin/sysctl").args(["-n", "machdep.cpu.brand_string"]).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned());
        #[cfg(target_os = "windows")]
        let name = std::env::var("PROCESSOR_IDENTIFIER").ok();
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let name = std::fs::read_to_string("/proc/cpuinfo").ok().and_then(|t| t.lines().find(|l| l.starts_with("model name")).and_then(|l| l.split_once(':')).map(|(_, v)| v.trim().to_owned()));
        match name.filter(|n| !n.is_empty()) {
            Some(n) => format!("{n} ({arch})"),
            None => arch.to_owned(),
        }
    })
    .clone()
}

/// Where a Mac's crash reports are (the app's crash.rs writes them there); elsewhere the app
/// says (its folder comes from Rune).
pub fn crash_folder() -> Option<PathBuf> {
    if cfg!(target_os = "macos") { std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Logs/Inbox")) } else { None }
}

/// Sanitized crash-location lines only (never `service.log` or engine logs).
pub fn log_lines(_profile: &Path, crashes: Option<&Path>) -> Vec<String> {
    crashes.map(crash_lines).unwrap_or_default()
}

/// "crash report 2026-11-30 10:10: panicked on thread main at apps/desktop/src/app.rs:12" for each
/// failure in the newest reports of the last two weeks, oldest first. The panic's own message,
/// usernames in paths, addresses, and non-crash lines are stripped out.
fn crash_lines(folder: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let now = SystemTime::now();
    let mut reports: Vec<(SystemTime, PathBuf, String)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let modified = e.metadata().ok()?.modified().ok()?;
            (name.starts_with("inbox-") && name.ends_with(".log") && now.duration_since(modified).is_ok_and(|age| age <= CRASH_AGE)).then(|| (modified, e.path(), name))
        })
        .collect();
    reports.sort();
    let skip = reports.len().saturating_sub(CRASH_FILES);
    let mut out = Vec::new();
    for (_, path, name) in reports.into_iter().skip(skip) {
        // inbox-2026-11-30-101010-1234.log: its date and minute (ASCII digits/dashes only so
        // non-ASCII filenames never panic on byte slices and custom names never leak).
        let stamp = name
            .get(6..23)
            .filter(|s| {
                let b = s.as_bytes();
                b.len() == 17
                    && s.is_ascii()
                    && b[4] == b'-'
                    && b[7] == b'-'
                    && b[10] == b'-'
                    && [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 13, 14, 15, 16]
                        .into_iter()
                        .all(|i| b[i].is_ascii_digit())
            })
            .map(|s| format!("{} {}:{}", &s[..10], &s[11..13], &s[13..15]))
            .unwrap_or_default();
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for line in text.lines() {
            // Only parse crash.rs's own header lines — never arbitrary panic payload lines, which
            // may quote mail text containing words like "on thread ... at ...".
            let is_crash_header = line.starts_with("Panicked on thread ")
                || line.starts_with("Then, on thread ")
                || line.starts_with("Again: caught on thread ")
                || (line.starts_with("Aplos Mail ") && line.contains(": caught on thread "));
            if !is_crash_header {
                continue;
            }
            let Some(on) = line.find("on thread ") else { continue };
            let lead = if line[..on].contains("caught") { "caught a panic" } else { "panicked" };
            let candidate = if stamp.is_empty() {
                format!("{lead} {}", &line[on..])
            } else {
                format!("crash report {stamp}: {lead} {}", &line[on..])
            };
            if let Some(clean) = feedback::sanitize_crash_line(&candidate) {
                out.push(clean);
            }
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn facts_reads_only_sanitized_crash_places_and_ignores_service_log() {
        let root = std::env::temp_dir().join(format!("aplos-feedback-srv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let profile = root.join("profile");
        let crashes = root.join("crashes");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::create_dir_all(&crashes).unwrap();

        // Write a sensitive service.log that must NEVER be read into public GitHub facts.
        std::fs::write(
            profile.join("service.log"),
            "inbox: error IMAP folder='Board Minutes' server=imap.northwind.example from=claire@northwind.example subject=\"Acquisition\"\n",
        )
        .unwrap();

        // Write a crash report containing a home path with spaces/username and a panic payload
        // quoting mail that even mimics "on thread ... at ...".
        std::fs::write(
            crashes.join("inbox-2026-12-25-143000-42.log"),
            "Aplos Mail 0.1.0, macOS 26.1\n\n\
             Panicked on thread main at /Users/jordan.ellis/code/aplos/apps/desktop/src/app.rs:77:\n\
             could not decode message from Mira Sato <mira@northwind.example> subject=\"Secret Offer\"\n\
             on thread ProjectApollo at acme.corp\n",
        )
        .unwrap();

        // Non-ASCII filename whose byte range 6..23 lands on valid UTF-8 boundaries (17 bytes)
        // while indices 10..15 fall inside multi-byte characters: must never panic or leak.
        std::fs::write(
            crashes.join("inbox-éééééééé1.log"),
            "Aplos Mail 0.1.0, macOS 26.1\n\n\
             Panicked on thread main at /Users/jordan.ellis/apps/secret-corp/aplos/crates/inbox-store/src/lib.rs:17:\n",
        )
        .unwrap();

        let f = facts(&profile, "0.1.0 (343) · eb9ef36".into(), "Slate, dark".into(), vec![("Gmail".into(), "up to date".into())], Some(crashes.clone()));
        let url = feedback::issue_url(&f);
        assert!(url.starts_with("https://github.com/notkainoa/crypt/issues/new?"));
        assert!(f.log.contains(&"crash report 2026-12-25 14:30: panicked on thread main at apps/desktop/src/app.rs:77".to_owned()), "{:?}", f.log);
        assert!(f.log.contains(&"panicked on thread main at crates/inbox-store/src/lib.rs:17".to_owned()), "{:?}", f.log);

        let joined = format!("{url} {}", f.log.join(" "));
        for forbidden in ["Board Minutes", "imap.northwind.example", "claire@northwind.example", "Acquisition", "jordan.ellis", "secret-corp", "é", "Mira", "mira@northwind.example", "Secret Offer", "ProjectApollo", "acme.corp"] {
            assert!(!joined.contains(forbidden), "leaked {forbidden:?} in {joined}");
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
