//! The background service, asked through its registration file as a local client. The password is
//! printed only when asked for by name (--show).
use inbox_server::local::{CallError, call};
use inbox_server::registration;
use serde_json::{Value, json};
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub fn handles(c: &[&str]) -> bool {
    matches!(c, ["service", "status" | "stop"] | ["service", "hosts"] | ["service", "hosts", "add" | "remove", _] | ["service", "push-key"] | ["service", "push-key", "remove"] | ["service", "push-key", "add", _, _] | ["pair"] | ["pair", "--setup"] | ["remote"] | ["remote", "on" | "off"] | ["password", ..])
}

/// The process of the service that has the profile open, when one answers.
pub fn owner(profile: &Path) -> Option<u32> {
    let r = registration::read(profile)?;
    call(profile, "GET", "/api/info", None).ok().map(|_| r.pid)
}

fn word<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("none")
}

pub fn run(profile: &Path, c: &[&str]) -> Result<()> {
    match c {
        ["service", "status"] => match call(profile, "GET", "/api/info", None) {
            Ok(info) => {
                let r = registration::read(profile).ok_or(CallError::NotRunning)?;
                println!("running pid={} url={} version={:?} protocol={}", r.pid, r.url, word(&info, "version"), info.get("protocol").and_then(Value::as_u64).unwrap_or(0));
                print_remote(&call(profile, "GET", "/api/remote", None)?);
            }
            Err(CallError::NotRunning) => match registration::unanswered(profile) {
                registration::Unanswered::NotAnswering(pid) => println!("not answering pid={}", pid),
                registration::Unanswered::Unknown(pid) => println!("unknown pid={}", pid),
                registration::Unanswered::None => println!("not running"),
            },
            Err(e) => return Err(e.into()),
        },
        ["service", "stop"] => match registration::read(profile) {
            Some(r) => {
                // Not the program the service runs: one that is hung is the app's to end.
                registration::stop(profile, &r, None)?;
                println!("stopped pid={}", r.pid);
            }
            None => match registration::unanswered(profile) {
                // A port the lock doesn't vouch for is not asked anything.
                registration::Unanswered::Unknown(_) => return Err("the service's lock can't be read".into()),
                registration::Unanswered::NotAnswering(_) | registration::Unanswered::None if inbox_server::keeper::is_there(profile) => {
                    inbox_server::keeper::let_go(profile, None);
                    println!("not running, and not started again");
                }
                registration::Unanswered::NotAnswering(_) | registration::Unanswered::None => println!("not running"),
            },
        },
        ["service", "hosts", change @ ..] => {
            let hosts = |v: &Value| -> Vec<String> { v.get("hosts").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect() };
            let mut now = hosts(&call(profile, "GET", "/api/hosts", None)?);
            if let [verb, name] = change {
                let name = name.trim().to_ascii_lowercase();
                if *verb == "add" && now.contains(&name) {
                    for host in &now { println!("{host}"); }
                    return Ok(());
                }
                now.retain(|host| *host != name);
                if *verb == "add" {
                    now.push(name);
                }
                now = hosts(&call(profile, "PUT", "/api/hosts", Some(&json!({ "hosts": now })))?);
            }
            for host in &now {
                println!("{host}");
            }
            if now.is_empty() {
                println!("none");
            }
        }
        ["service", "push-key", change @ ..] => {
            match change {
                ["add", file, team] => {
                    let key = push_key_id(file).ok_or("the file must have the name Apple gave it: AuthKey_ and ten letters or digits, .p8")?;
                    // Read here and handed over once: it is in no argument, no message and no log.
                    let p8 = zeroize::Zeroizing::new(std::fs::read_to_string(file)?);
                    drop(call(profile, "PUT", "/api/push/key", Some(&json!({ "p8": &**p8, "key_id": key, "team_id": team })))?);
                }
                ["remove"] => drop(call(profile, "DELETE", "/api/push/key", None)?),
                _ => {}
            }
            let named = call(profile, "GET", "/api/push/key", None)?;
            println!("push-key={} team={}", word(&named, "key_id"), word(&named, "team_id"));
        }
        ["pair", "--setup"] => {
            let devices = call(profile, "GET", "/api/devices", None)?;
            if !devices.as_array().ok_or(CallError::Malformed)?.is_empty() { return Ok(()); }
            let p = call(profile, "POST", "/api/pair?setup=1", Some(&json!({})))?;
            println!("{}", p["path"].as_str().ok_or(CallError::Malformed)?);
        }
        ["pair"] => {
            let p = call(profile, "POST", "/api/pair", Some(&json!({})))?;
            let path = word(&p, "path");
            for u in p.get("urls").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                println!("{}", if u.contains(path) { u.to_owned() } else { format!("{}{path}", u.trim_end_matches('/')) });
            }
            println!("works once, for {} s", p.get("expires_in").and_then(Value::as_u64).unwrap_or(0));
        }
        ["remote"] => print_remote(&call(profile, "GET", "/api/remote", None)?),
        ["remote", v] => print_remote(&call(profile, "PUT", "/api/remote", Some(&json!({ "enabled": *v == "on" })))?),
        ["password", flags @ ..] => {
            if flags.is_empty() || flags.iter().any(|f| !matches!(*f, "--show" | "--new")) {
                return Err("password --show prints it; password --new makes a new one and signs every device out (with --show, prints that)".into());
            }
            let show = flags.contains(&"--show");
            let p = if flags.contains(&"--new") { call(profile, "POST", "/api/password", Some(&json!({})))? } else { call(profile, "GET", "/api/password", None)? };
            if show {
                println!("username=inbox password={}", word(&p, "password"));
            } else {
                println!("new password made; every device is signed out");
            }
        }
        _ => return Err("unknown service command".into()),
    }
    Ok(())
}

/// The key ID in the name of the file Apple gives out ("AuthKey_ABC123DEFG.p8").
fn push_key_id(file: &str) -> Option<String> {
    let id = Path::new(file).file_name()?.to_str()?.strip_prefix("AuthKey_")?.strip_suffix(".p8")?;
    (id.len() == 10 && id.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())).then(|| id.to_owned())
}

fn print_remote(r: &Value) {
    let on = r.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    println!("remote={} state={} url={}{}", if on { "on" } else { "off" }, word(r, "state"), word(r, "url"), r.get("reason").and_then(Value::as_str).map_or_else(String::new, |why| format!(" reason={why:?}")));
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_push_keys_id_comes_from_its_files_name() {
        assert_eq!(super::push_key_id("/tmp/AuthKey_ABC123DEFG.p8").as_deref(), Some("ABC123DEFG"));
        for bad in ["AuthKey_ABC123DEFG (1).p8", "ABC123DEFG.p8", "AuthKey_abc123defg.p8", "AuthKey_.p8", ""] {
            assert_eq!(super::push_key_id(bad), None, "{bad}");
        }
    }
}
