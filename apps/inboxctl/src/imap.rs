//! Local account listings and no-echo IMAP password input. Network operations go through the engine.
use super::{Result, print_row};
use inbox_store::{ImapAccount, Store};
use std::{
    io::{self, IsTerminal, Read},
    path::Path,
};
use zeroize::Zeroizing;

pub(super) fn password() -> Result<Zeroizing<String>> {
    password_prompt("IMAP password: ")
}

pub(super) fn password_prompt(prompt: &str) -> Result<Zeroizing<String>> {
    let pw = if io::stdin().is_terminal() {
        Zeroizing::new(rpassword::prompt_password(prompt)?)
    } else {
        let mut buf = Zeroizing::new(String::new());
        io::stdin().take(4098).read_to_string(&mut buf)?;
        if buf.ends_with('\n') {
            buf.pop();
            if buf.ends_with('\r') {
                buf.pop();
            }
        }
        buf
    };
    if pw.is_empty() || pw.len() > 4096 || pw.contains(['\r', '\n']) {
        return Err("invalid password length or input".into());
    }
    Ok(pw)
}
fn find(st: &Store, name: &str) -> Result<ImapAccount> {
    st.imap_accounts()?
        .into_iter()
        .find(|c| c.name == name || c.display == name)
        .ok_or_else(|| "unknown IMAP account".into())
}
pub fn run(dir: &Path, args: &[&str]) -> Result<()> {
    match args {
        ["account", "list"] => {
            let store = Store::open(dir, false)?;
            for g in store.google_accounts()? {
                println!(
                    "{} google read_only={} sign_in_needed={}",
                    g.name.escape_debug(),
                    !g.writes_enabled,
                    g.needs_auth
                );
            }
            for c in store.imap_accounts()? {
                println!(
                    "{} imap {}:{} {} read_only={} sign_in_needed={}",
                    c.display,
                    c.host,
                    c.port,
                    c.tls,
                    {
                        let r = store.write_rights(&c.name)?;
                        !(r.read || r.star || !r.folders.is_empty())
                    },
                    store.imap_signin_needed(&c.name)?
                );
            }
        }

        ["list", name, "--scope", scope, opts @ ..] => {
            let st = Store::open(dir, false)?;
            let a = st
                .google_accounts()?
                .into_iter()
                .find(|a| a.name == *name || a.id == *name)
                .map(|a| a.id)
                .or_else(|| find(&st, name).ok().map(|a| a.name))
                .ok_or("unknown account")?;
            let sc = st.folder(&a, scope)?;
            let mut ids = false;
            let mut counts = false;
            let mut limit = usize::MAX;
            let mut it = opts.iter();
            while let Some(k) = it.next() {
                match *k {
                    "--offline" => (),
                    "--counts-only" => counts = true,
                    "--ids-only" => ids = true,
                    "--limit" => limit = it.next().ok_or("missing limit")?.parse()?,
                    _ => return Err("unknown list option".into()),
                }
            }
            if counts {
                println!("conversations={}", st.scope_count(&sc)?);
            } else {
                let mut after = None;
                while limit > 0 {
                    let rows = st.list(&sc, after.as_ref(), 100.min(limit))?;
                    if rows.is_empty() {
                        break;
                    }
                    for row in &rows {
                        if ids {
                            println!("{}", row.id);
                        } else {
                            print_row(row)?;
                        }
                    }
                    limit -= rows.len();
                    after = rows.into_iter().last();
                }
            }
        }

        ["capabilities", name] | ["capabilities", name, "--expect", _] => {
            let st = Store::open(dir, false)?;
            let c = st
                .imap_accounts()?
                .into_iter()
                .find(|c| c.name == *name || c.display == *name);
            let (id, details) = if let Some(c) = &c {
                (c.name.clone(), "")
            } else if let Some(g) = st
                .google_accounts()?
                .into_iter()
                .find(|g| g.name == *name || g.id == *name)
            {
                (g.id, " native_threads=true labels=true history=true")
            } else {
                return Err("unknown account".into());
            };
            let rights = st.write_rights(&id)?;
            let mut out = format!(
                "remote_writes={}{} read={} unread={} star={} unstar={} archive={} trash={} label-add={} label-remove={} move={}",
                rights.read || rights.star || !rights.folders.is_empty(),
                details,
                rights.read,
                rights.read,
                rights.star,
                rights.star,
                rights.archive.is_some(),
                rights.trash.is_some(),
                !rights.labels.is_empty(),
                !rights.labels.is_empty(),
                !rights.folders.is_empty()
            );
            for ext in ["IDLE", "CONDSTORE", "QRESYNC"] {
                out.push_str(&format!(
                    " {}={}",
                    ext.to_ascii_lowercase(),
                    c.as_ref()
                        .is_some_and(|c| c.caps.split_whitespace().any(|s| s == ext))
                ));
            }
            out.push_str(&format!(" send={}", st.transport_ready(&id)?));
            println!("{out}");
            if args
                .get(3)
                .is_some_and(|s| !out.split_whitespace().any(|v| v == *s))
            {
                return Err("capability expectation failed".into());
            }
        }
        _ => return Err("invalid read-only IMAP command; see docs/inboxctl.md".into()),
    }
    Ok(())
}
