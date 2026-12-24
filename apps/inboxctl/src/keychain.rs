//! inboxctl keychain-orphans [--remove [ACCOUNT ...]] (round 11, round 12): the keychain items of
//! this app's service (me.kainoa.aplos.imap) and what each is for this profile: attributes only
//! (account, created, the profile it names), never a secret.
//! - in-use: a table of this profile names it;
//! - orphan: it names this profile and nothing here uses it: --remove deletes these;
//! - another-profile: it names another profile: never removed from here;
//! - unknown: it names no profile (written before round 12): removed only when its account is
//!   given after --remove, one by one (the Mac agent found a second real profile's live items
//!   removed as orphans: the keychain service is shared by every profile on the Mac).
//! Deletes with prompts off; one that would prompt is left and said. Only the released, signed
//! helper runs it, only on the real profile (the folder the released app opens), never on a test
//! profile or a copy; --remove only while nothing else has the profile.
use std::path::Path;

pub fn orphans(path: &Path, args: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    let remove = args.first() == Some(&"--remove");
    let named_here: Vec<&str> = if remove { args[1..].to_vec() } else { vec![] };
    if !remove && !args.is_empty() || named_here.iter().any(|a| a.starts_with("--")) {
        return Err("keychain-orphans [--remove [ACCOUNT ...]]".into());
    }
    if !inbox_engine::signed_release_helper() {
        return Err("keychain-orphans: only the released, signed inboxctl (Aplos Mail.app/Contents/Helpers/inboxctl) runs this".into());
    }
    if inbox_store::plan::is_test_profile(path)? {
        return Err("keychain-orphans: a test profile has no keychain items".into());
    }
    let real = std::env::var_os("HOME").map(|h| Path::new(&h).join("Library/Application Support/me.kainoa.aplos/profile"));
    let same = |a: &Path, b: &Path| std::fs::canonicalize(a).ok().is_some_and(|x| std::fs::canonicalize(b).ok() == Some(x));
    if !real.as_deref().is_some_and(|r| same(path, r)) {
        return Err("keychain-orphans: only on the real profile (~/Library/Application Support/me.kainoa.aplos/profile): another profile's items would look like orphans from here".into());
    }
    if !crate::engine::THIS_IS_THE_PROFILE.load(std::sync::atomic::Ordering::Relaxed)
        && let Some(was) = inbox_store::plan::copy_of(path)
    {
        return Err(format!("keychain-orphans: this is a copy of a profile last started from {}", was.display()).into());
    }
    // --remove: nothing else may have the profile (the app could be writing an item it names).
    let _held = if remove { Some(inbox_store::hold_owner(path).map_err(|_| "keychain-orphans --remove: quit Aplos Mail (and any inboxctl) first")?) } else { None };
    let (named, unfinished) = inbox_store::plan::credential_handles(path)?;
    let me = inbox_store::plan::profile_id(path)?;
    let items = inbox_engine::keychain_items()?;
    let (mut in_use, mut orphans, mut others, mut unknown, mut gone, mut left) = (0, 0, 0, 0, 0, 0);
    for (account, created, comment) in &items {
        let created = created.as_deref().unwrap_or("-");
        let names = comment.as_deref().and_then(|c| c.strip_prefix(inbox_engine::KEYCHAIN_TAG_PREFIX));
        let state = if named.iter().any(|n| n == account) {
            in_use += 1;
            "in-use"
        } else {
            match names {
                Some(id) if me.as_deref() == Some(id) => {
                    orphans += 1;
                    if unfinished.iter().any(|u| u == account) { "orphan-unfinished-sign-in" } else { "orphan" }
                }
                Some(_) => {
                    others += 1;
                    "another-profile"
                }
                None => {
                    unknown += 1;
                    "unknown"
                }
            }
        };
        let profile = match names {
            Some(id) if me.as_deref() == Some(id) => "this".to_owned(),
            Some(id) => id.to_owned(),
            None => "-".to_owned(),
        };
        // What --remove takes: this profile's orphans, and unknown items named one by one.
        let take = remove && (state.starts_with("orphan") || (state == "unknown" && named_here.contains(&account.as_str())));
        if !take {
            println!("item account={account} created={created} profile={profile} state={state}");
            continue;
        }
        match inbox_engine::remove_keychain_item(account) {
            Ok(()) => {
                gone += 1;
                println!("item account={account} created={created} profile={profile} state={state} removed=true");
            }
            Err(why) => {
                left += 1;
                println!("item account={account} created={created} profile={profile} state={state} removed=false reason={why}");
            }
        }
    }
    for a in named_here.iter().filter(|a| !items.iter().any(|i| i.0 == **a)) {
        println!("not-found account={a}");
    }
    println!("keychain-orphans items={} in_use={in_use} orphans={orphans} another_profile={others} unknown={unknown} removed={gone} left={left}", items.len());
    Ok(())
}

/// Ask macOS to remember the new helper's signed identity for the profile's existing
/// mail credentials. Only the status of each read leaves the credential broker.
#[cfg(all(target_os = "macos", not(debug_assertions), not(feature = "lab")))]
pub fn transition(path: &Path, allow: bool) -> crate::Result<()> {
    use inbox_engine::MailItemAccess;
    use std::io::IsTerminal as _;
    if !inbox_engine::signed_transition_helper() {
        return Err("Run the Anomaly-signed Crypt.app's bundled inboxctl.".into());
    }
    let home = std::env::home_dir().ok_or("No home directory.")?;
    let real = home.join("Library/Application Support/me.kainoa.aplos/profile").canonicalize()?;
    if real != path.canonicalize()?
        || inbox_store::plan::is_test_profile(&real)?
        || inbox_store::plan::copy_of(&real).is_some()
    {
        return Err("The signing-team transition is only for the installed app's original profile.".into());
    }
    if allow && !std::io::stdin().is_terminal() {
        return Err("Approve keychain access in person from Terminal on this Mac.".into());
    }
    let _owner = inbox_store::hold_owner(&real)
        .map_err(|_| "Quit Aplos Mail and stop its background service before checking mail access.")?;
    // Only this database's live mail handles, not every Inbox item on the machine. No
    // keychain enumeration, pending sign-ins, other profiles, device keys or network calls.
    let (mut handles, _) = inbox_store::plan::credential_handles(&real)?;
    handles.sort();
    handles.dedup();
    if handles.is_empty() {
        println!("No mail credentials are referenced by this profile.");
        return Ok(());
    }
    let mut pending = 0;
    let mut missing = 0;
    for handle in &handles {
        match inbox_engine::transition_mail_item(&real, handle, allow)? {
            MailItemAccess::Accessible => {}
            MailItemAccess::NeedsApproval => pending += 1,
            MailItemAccess::Missing => missing += 1,
        }
    }
    println!("Mail items checked: {}. Still need approval: {pending}. Missing: {missing}.", handles.len());
    if missing != 0 {
        return Err("The keychain is missing referenced mail items. No credentials were replaced.".into());
    }
    if pending != 0 {
        return Err("Unlock the login keychain, then use --allow to approve the remaining items.".into());
    }
    Ok(())
}
