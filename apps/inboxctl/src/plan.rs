//! inboxctl first-launch-plan (round 10): what the next start of this build does to a profile,
//! printed without writing anything to it and without touching the keychain. The only file
//! read besides the database is each Google account's configuration file (its client ID line;
//! the secret is never printed). Safe on the real profile while the app is closed or open.
use inbox_store::plan::{Plan, PlanGoogle};
use std::path::Path;

const SERVICE: &str = "me.kainoa.aplos.imap";

/// GOOGLE_CLIENT_ID's value, read from the file (None: unreadable or no such line).
fn file_client_id(path: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().filter_map(|l| l.trim().strip_prefix("GOOGLE_CLIENT_ID=")).map(|v| v.trim().trim_matches('"').to_owned()).next()
}
fn project(id: &str) -> Option<&str> {
    let (p, rest) = id.split_once('-')?;
    (p.len() >= 6 && p.bytes().all(|b| b.is_ascii_digit()) && rest.ends_with(".apps.googleusercontent.com")).then_some(p)
}
fn hint(id: &str) -> String {
    let p = project(id).unwrap_or("?");
    let key = id.trim_end_matches(".apps.googleusercontent.com").split_once('-').map(|(_, k)| k).unwrap_or("");
    format!("{p}-{}…{}", &key[..4.min(key.len())], &key[key.len().saturating_sub(4)..])
}
fn google(p: &Plan, g: &PlanGoogle) {
    println!("google account={} id={}", g.name, g.id);
    println!("  sign-in: keychain service={SERVICE} account={} (its refresh token)", g.credential);
    if let Some(id) = g.config.strip_prefix("client:") {
        let name = p.clients.iter().find(|c| c.id == id).map_or("?", |c| c.name.as_str());
        println!("  client: named \"{name}\": nothing to adopt");
        if let Some(c) = p.clients.iter().find(|c| c.id == id) {
            println!("  reads keychain service={SERVICE} account={} (the client) at its first refresh", c.credential);
        }
        return;
    }
    if g.config == inbox_engine::GOOGLE_BUILT_IN {
        println!("  client: the one Crypt carries: nothing to adopt");
        return;
    }
    println!("  client: configuration file {}", g.config);
    if g.needs_auth {
        println!("  adoption: none until the account signs in again (it needs to)");
        return;
    }
    if let Some((state, reason, tries)) = &g.adoption {
        println!("  adoption so far: state={state} reason={} tries={tries}", reason.as_deref().unwrap_or("-"));
    }
    let Some(id) = file_client_id(&g.config) else {
        println!("  adoption: held (configUnreadable or configNotClient): the account goes on with the file as it is");
        return;
    };
    let Some(pr) = project(&id) else {
        println!("  adoption: held (configNotClient): GOOGLE_CLIENT_ID isn't a Google client ID");
        return;
    };
    if p.fixture != g.base.is_some() {
        println!("  adoption: held (noCredentialHost): a test copy of a real profile; nothing is written");
        return;
    }
    let store = if p.fixture { "a private file in the profile (test profile)".to_owned() } else { format!("keychain service={SERVICE}") };
    println!("  adoption, with the app's start (automatic sync on), keychain prompts off throughout:");
    println!("    1. reads {store} account={} (its sign-in); if macOS would ask: held keychainWouldAsk, nothing written", g.credential);
    match p.clients.iter().find(|c| c.project == pr && c.client_id.as_deref().is_none_or(|v| v == id)) {
        Some(c) => println!("    2. joins the named client \"{}\" already here (its item account={}); nothing written", c.name, c.credential),
        None => println!("    2. writes {store} account=<new random UUID> with the file's text (client {}), reads it back, names it \"Google project {pr}\"", hint(&id)),
    }
    println!("    3. one token refresh with it at {}; the account keeps {} until that works", if p.fixture { "the look-alike" } else { "https://oauth2.googleapis.com/token" }, g.config);
    println!("    4. on success the account names the client; on failure the client and its item are removed again, held with the reason, tried at the next start");
    println!("  never changed or removed: the file, and the sign-in item account={}", g.credential);
}
pub fn print(dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let p = inbox_store::plan::plan(dir)?;
    println!("first-launch-plan profile={}", dir.display());
    let Some((v, min)) = p.schema else {
        println!("no profile here: the next start makes a new one (schema {})", inbox_store::SCHEMA);
        return Ok(());
    };
    println!("schema from={v} to={} oldest_reader_before={} oldest_reader_after={}", inbox_store::SCHEMA.max(v), min.map_or("-".to_owned(), |m| m.to_string()), inbox_store::MIN_READER);
    if v > inbox_store::SCHEMA {
        println!("this build is older than the profile (schema {v}): it refuses to open it; nothing happens");
        return Ok(());
    }
    if v < inbox_store::SCHEMA {
        println!("after it, builds older than schema {} refuse this profile: keep the install's backup to go back", inbox_store::MIN_READER);
    }
    println!("last_opened_by={}", p.last_opened.as_deref().unwrap_or("not recorded (builds before engine round 10 don't say)"));
    if v < inbox_store::SCHEMA && v >= 3 {
        println!("schema {v} was written by an engine round-{v} era build (development builds included): its migrations to {} run first", inbox_store::SCHEMA);
    }
    println!("test_profile={} (true: secrets in private files, never the keychain)", p.fixture);
    println!("tables_added={} {}", p.tables_added.len(), p.tables_added.join(","));
    println!("columns_added={} {}", p.columns_added.len(), p.columns_added.iter().map(|(t, c)| format!("{t}.{c}")).collect::<Vec<_>>().join(","));
    println!("tables_dropped={} {}", p.tables_dropped.len(), p.tables_dropped.join(","));
    for g in &p.google {
        google(&p, g);
    }
    for (name, cred) in &p.imap {
        println!("imap account={name}: reads keychain service={SERVICE} account={cred} (its password) when it syncs; nothing written");
    }
    if p.pending.is_empty() {
        println!("unfinished sign-ins: none");
    } else {
        println!("unfinished sign-ins: removes keychain service={SERVICE} accounts={} (prompts off; one that won't go is kept)", p.pending.join(","));
    }
    println!("sync, as before: each account's sign-in item is read at its first refresh with prompts allowed; an item an older build or inboxctl made may ask once (Always Allow)");
    Ok(())
}
