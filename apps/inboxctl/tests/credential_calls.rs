//! Round 11 (asked by the lead): read-only commands make no credential-store call at all on a
//! non-test profile, counted through the store's own interface with a counting stand-in in the
//! keychain's place (INBOX_TEST_CREDENTIAL_LOG, debug builds only); a command allowed to write
//! does make calls (the stand-in counts); and a copy of a profile refuses what would use its
//! credentials or a server, while its read-only commands still work.
use std::path::{Path, PathBuf};
use std::process::Command;

fn scratch(tag: &str) -> PathBuf {
    // Counted: a Mac's clock can give two threads the same number.
    static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let d = std::env::temp_dir().join(format!("inboxctl-cred-{tag}-{}-{stamp}-{n}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}
/// inboxctl on a profile, the stand-in in the keychain's place: (success, output, calls logged).
fn run(profile: &Path, log: &Path, args: &[&str]) -> (bool, String, Vec<String>) {
    let before = std::fs::read_to_string(log).unwrap_or_default().lines().count();
    let out = Command::new(env!("CARGO_BIN_EXE_inboxctl")).arg("--profile").arg(profile).args(args).env("INBOX_TEST_CREDENTIAL_LOG", log).output().unwrap();
    let calls: Vec<String> = std::fs::read_to_string(log).unwrap_or_default().lines().skip(before).map(str::to_owned).collect();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)), calls)
}
/// A non-test profile made by inboxctl itself, with a Google account on a configuration file,
/// an IMAP-free schema and an unfinished sign-in: every kind of handle a start could reach for.
fn profile(root: &Path, log: &Path) -> PathBuf {
    let p = root.join("profile");
    std::fs::create_dir_all(&p).unwrap();
    let (ok, out, calls) = run(&p, log, &["directory"]);
    assert!(ok, "directory on a new profile: {out}");
    assert!(calls.is_empty(), "making a profile called the credential store: {calls:?}");
    let cfg = root.join("client.env");
    std::fs::write(&cfg, "GOOGLE_CLIENT_ID=123456789012-credentialcallstestcredentialcall.apps.googleusercontent.com\nGOOGLE_CLIENT_SECRET=GOCSPX-test\nGOOGLE_REDIRECT_URI=http://127.0.0.1:38921/v1/oauth/google/callback\n").unwrap();
    let db = rusqlite::Connection::open(p.join("inbox.sqlite")).unwrap();
    assert_eq!(db.query_row("SELECT fixture FROM profile", [], |r| r.get::<_, i64>(0)).unwrap(), 0, "the profile must not be a test profile");
    db.execute("INSERT INTO accounts VALUES('google:cred-test','workspace','google','workspace','someone@example.com',220,'labels',0)", []).unwrap();
    db.execute("INSERT INTO google_accounts VALUES('google:cred-test',?1,NULL,'11111111-2222-3333-4444-555555555555',0)", [cfg.to_string_lossy()]).unwrap();
    db.execute("INSERT INTO pending_credential VALUES('66666666-7777-8888-9999-000000000000','oauth2.googleapis.com',0)", []).unwrap();
    p
}

#[test]
fn read_only_commands_make_no_credential_store_call() {
    let root = scratch("ro");
    let log = root.join("calls.log");
    let p = profile(&root, &log);
    // check-migration's commands (directory, schema), and every command declared read-only that
    // runs on a profile without other arguments than an account.
    let commands: &[&[&str]] = &[
        &["directory"],
        &["schema"],
        &["schema", "--derived"],
        &["first-launch-plan"],
        &["profile-facts"],
        &["start-failure"],
        &["account", "list"],
        &["mail", "draft-list", "workspace"],
        &["mail", "draft-rows", "workspace"],
        &["mail", "outgoing-list", "workspace"],
        &["mail", "rights", "workspace"],
        &["mail", "sent-counts", "workspace"],
        &["months"],
        &["summaries"],
        &["stats"],
        &["images", "list"],
    ];
    let mut ran = 0;
    for c in commands {
        let (_ok, out, calls) = run(&p, &log, c);
        assert!(calls.is_empty(), "{c:?} called the credential store: {calls:?}\n{out}");
        ran += 1;
    }
    assert_eq!(ran, commands.len());
    // The positive control: a command allowed to write does reach the store (the stand-in counts).
    let (_ok, out, calls) = run(&p, &log, &["account", "adopt"]);
    assert!(!calls.is_empty(), "account adopt made no credential-store call: the stand-in isn't counting\n{out}");
    let _gone = std::fs::remove_dir_all(&root);
}

#[test]
fn a_copy_of_a_profile_refuses_credentials_and_servers() {
    let root = scratch("copy");
    let log = root.join("calls.log");
    let p = profile(&root, &log);
    let copy = root.join("copy");
    std::fs::create_dir_all(&copy).unwrap();
    for f in std::fs::read_dir(&p).unwrap() {
        let f = f.unwrap();
        if f.file_type().unwrap().is_file() && f.file_name() != "owner.lock" {
            std::fs::copy(f.path(), copy.join(f.file_name())).unwrap();
        }
    }
    let (ok, out, calls) = run(&copy, &log, &["directory"]);
    assert!(ok && calls.is_empty(), "directory on a copy: {out} {calls:?}");
    let (ok, out, calls) = run(&copy, &log, &["sync", "workspace"]);
    assert!(!ok && out.contains("copy of a profile") && calls.is_empty(), "sync on a copy wasn't refused: {out} {calls:?}");
    let (ok, out, calls) = run(&copy, &log, &["account", "adopt"]);
    assert!(!ok && out.contains("copy of a profile") && calls.is_empty(), "adopt on a copy wasn't refused: {out} {calls:?}");
    // Claimed as the profile, it may.
    let (_ok, out, calls) = run(&copy, &log, &["--this-is-the-profile", "account", "adopt"]);
    assert!(!calls.is_empty(), "--this-is-the-profile didn't lift the refusal: {out}");
    let _gone = std::fs::remove_dir_all(&root);
}
