//! Settings › Accounts and the add account form. Each account on one row: its provider's mark,
//! its address and one line of how it stands (or what's wrong, in red, with the one action that
//! fixes it); the row opens the account's own page, with its name, what it signs in with, its
//! folders, the addresses it sends from, Check for new mail and Remove (which grows into its
//! confirm in place). With only the demo mail there's one line and Add account. The form takes the address, then the
//! easiest way that works for it: the provider's sign-in in the browser, or a password, tested as
//! the account is added; any other way is a link under the one button, and a way that fails lists
//! the rest. Each step has one sentence at most, and what went wrong is one sentence.

use inbox_api::{Account, BackfillState, FailureKind, Fault, SyncState};
use rune::{Color, El, TextEdit, Tx, col, el, row, text};
use rune_kit::{Kit, TextInput};

use crate::accounts::{Accounts, Action, Field, Form, Kind, NO_GOOGLE, Security, Status};
use crate::host::Host;
use crate::mail::dir::{Rights, sentence, sync_sentence};
use crate::mail::Mail;
use crate::parts::mark::{Provider, on_first_line, provider_mark};
use crate::theme::{self, ty, weight};
use crate::theme::Craft as _;

/// Every form control is this wide, as Settings' are.
/// The form's labels: the longest of them ("Email address") and a little.
const LABEL_W: f32 = 100.0;

/// A quiet text button; `strong` fills it, `danger` makes it the one red thing.
fn button<S: Host>(k: &Kit, key: &str, label: &str, strong: bool, danger: bool, enabled: bool, action: Action) -> El {
    let i = theme::ink(k.dark);
    let (fill, ink) = match (strong, danger) {
        (_, true) => (Some(k.c.danger.icon), Color::WHITE),
        (true, false) => (Some(i.chip), i.text),
        (false, false) => (None, i.muted),
    };
    let mut b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(30.0)
        .px(12.0)
        .center()
        .radius(8.0)
        .focusable(enabled)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
        .child(text(label.to_owned()).font(if strong || danger { ty::UI_MEDIUM } else { ty::UI }).color(ink).a11y_hidden());
    if let Some(f) = fill {
        b = if strong && !danger { b.craft_key(k.dark) } else { b.fill(f).press_scale(theme::craft::TRAVEL) };
    }
    if !enabled {
        return b.disabled(true).layer_opacity(0.5);
    }
    // Remove grows into Cancel and Remove in place: the keys go with it to Cancel, so a Return
    // already on its way cancels rather than deletes.
    let focus = matches!(&action, Action::AskRemove(_)).then_some("cancel-remove");
    // Return presses it as Space does (round 18: the read-only step's "Not now" ignored Return).
    let on_return = action.clone();
    k.interactive(b)
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            let plain = !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift);
            if plain && ev.key == rune::Key::Enter && !tx.key_repeat() {
                // Letters just typed on this control: this Return ends the word, as the first
                // Space does; the next one presses (style.md "Keys not acted on" 8).
                if burst::<S>(false)(s, ev, tx) {
                    return true;
                }
                s.account(on_return.clone(), tx);
                if let Some(key) = focus {
                    tx.focus_when_shown(key, true);
                }
                return true;
            }
            false
        })
        .on_press_tx(move |s: &mut S, tx: &mut Tx| {
            s.account(action.clone(), tx);
            if let Some(key) = focus {
                tx.focus_when_shown(key, true);
            }
        })
}

/// A quiet text button that isn't one of the form's actions.
pub fn quiet<S: Host>(k: &Kit, key: &str, label: &str, press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(30.0)
        .px(12.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(label.to_owned()).font(ty::UI).color(i.muted).a11y_hidden());
    k.interactive(b).on_press_tx(move |s: &mut S, tx: &mut Tx| press(s, tx))
}

/// As [`quiet`], for what a page is asking for.
pub fn strong<S: Host>(k: &Kit, key: &str, label: &str, press: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(30.0)
        .px(12.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(label.to_owned()).font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
        .craft_key(k.dark);
    k.interactive(b).on_press_tx(move |s: &mut S, tx: &mut Tx| press(s, tx))
}

/// The one button beside what is wrong with an account, where that is said outside Settings.
pub fn put_right<S: Host>(k: &Kit, act: crate::mail::UndoRef) -> Option<El> {
    let (label, action) = match act {
        crate::mail::UndoRef::Retry(id) => ("Try again", Action::Sync(id)),
        crate::mail::UndoRef::SignIn(id) => ("Sign in again", Action::SignInAgain(id)),
        _ => return None,
    };
    Some(quiet::<S>(k, "put-right", label, move |s, tx| s.account(action.clone(), tx)))
}

/// Where an account's mail stands, in a few words, and whether that's a problem: with the Mac it
/// comes through, where that isn't this one.
pub fn state_words(mail: &Mail, a: &Account, accounts: &Accounts) -> (String, bool) {
    use crate::servers::Through;
    let (words, problem) = state_here(mail, a, accounts);
    match accounts.through.get(&a.info.id) {
        _ if problem => (words, problem),
        Some(Through::AsOf(ms, mac)) => (crate::words::as_of(&mail.clock().list_date(*ms), mac), false),
        // In step, the Mac says more than the time.
        Some(Through::Mac(mac)) => (crate::words::through(if words.starts_with("Up to date at") { "Up to date" } else { &words }, mac), false),
        None => (words, false),
    }
}

fn sync_trouble(mail: &Mail, a: &Account, t: &inbox_api::Trouble) -> String {
    let timing = crate::words::trouble(t, mail.clock(), crate::words::server_of(a));
    if t.kind == inbox_api::TroubleKind::Other && let SyncState::Retry { cause, .. } = a.sync {
        return format!("{} {timing}", sync_sentence(cause));
    }
    timing
}

fn failed_sync(f: Fault) -> String {
    if f == Fault::Invalid {
        "Couldn't sync this account.".to_owned()
    } else {
        format!("Couldn't sync. {}", sync_sentence(f))
    }
}

fn state_here(mail: &Mail, a: &Account, accounts: &Accounts) -> (String, bool) {
    // Google refused the account's client (the engine names why): that, not only "sign in".
    if let Some(t) = &a.trouble
        && let Some(reason) = t.reason
        && let Some((words, _)) = crate::words::client_problem(reason)
    {
        return (words.to_owned(), true);
    }
    let id = &a.info.id;
    // A full disk stops every account's sync and changes (engine: DirectoryPage.disk_full);
    // that's the one thing to say, not "Syncing" or "Couldn't sync" (3W5).
    if mail.directory().disk_full && a.sync != SyncState::Removed {
        return ("Paused: the disk is full".to_owned(), true);
    }
    // The engine's word on a failing sync (Account.trouble), in the shared words
    // (`words::trouble`): before a failed Sync now's fault, which says less.
    if let Some(t) = &a.trouble {
        return (sync_trouble(mail, a, t), crate::words::trouble_acts(t));
    }
    if let Some((_, f)) = accounts.failed.iter().find(|(x, _)| x == id) {
        // Red only for what the person must act on; a failed Sync now that can simply be tried
        // again is a state, in the quiet tone.
        let act = matches!(f, Fault::AuthRequired | Fault::Credentials | Fault::Certificate);
        return (failed_sync(*f), act);
    }
    let progress = mail.directory().progress(id);
    // Changes still reaching the server, in the engine's own count (Account.pending_changes,
    // round 6; batched to Gmail now), gone when done (5W7). Not while offline: that line says it.
    let offline = a.prefetch.path == inbox_api::NetworkPath::Offline;
    if a.trouble.is_none() && !offline && matches!(a.sync, SyncState::Idle | SyncState::Syncing { .. }) && a.pending_changes > 1 {
        let to = if a.info.kind == "google" { "Gmail" } else { "the server" };
        return (crate::words::fill(&crate::words::plural_grouped(a.pending_changes, "Sending {n} change to {to}", "Sending {n} changes to {to}"), &[("to", to)]), false);
    }
    // Older mail waits for a better network (metered, Low Data Mode); new mail still comes.
    if let Some(reason) = a.inventory.paused
        && a.backfill != BackfillState::Complete
        && matches!(a.sync, SyncState::Idle | SyncState::Syncing { .. })
    {
        return (crate::words::backfill_paused(reason).to_owned(), false);
    }
    let refused = mail.directory().stopped_folders(id);
    if a.sync == SyncState::Idle && !offline && !refused.is_empty() {
        return (crate::words::folders_refused(&refused), false);
    }
    match &a.sync {
        // The newest mail is in; the rest of the mailbox is still on its way.
        // A check this run, or (from launch) a check since older mail started downloading.
        // How much is here, in the engine's numbers, while the rest downloads.
        SyncState::Syncing { .. } if progress.checked_ms.is_some() || (a.backfill == BackfillState::Partial && a.last_checked_ms.is_some()) => (crate::words::older_mail(a, crate::mail::dir::eta_secs(a, &progress, now_ms()), crate::mail::dir::downloaded(a).as_deref()), false),
        SyncState::Syncing { .. } if crate::mail::dir::downloaded(a).is_some() => (format!("Syncing · {}", crate::mail::dir::downloaded(a).unwrap_or_default()), false),
        SyncState::Syncing { .. } if progress.added == 1 => ("Syncing, 1 message so far".to_owned(), false),
        SyncState::Syncing { .. } if progress.added > 0 => (format!("Syncing, {} messages so far", progress.added), false),
        SyncState::Syncing { .. } => ("Syncing".to_owned(), false),
        SyncState::Retry { cause: Fault::RateLimited(_), .. } => ("The server asked Aplos Mail to slow down".to_owned(), false),
        // The system says there's no network: offline, without waiting for a sync to fail.
        SyncState::Idle | SyncState::Retry { cause: Fault::Offline, .. } if a.prefetch.path == inbox_api::NetworkPath::Offline || matches!(a.sync, SyncState::Retry { .. }) => match a.pending_changes {
            0 => ("Offline".to_owned(), false),
            n => (crate::words::plural_grouped(n, "Offline · {n} change waiting", "Offline · {n} changes waiting"), false),
        },
        SyncState::Retry { cause: Fault::AuthRequired | Fault::Credentials, .. } => ("Needs to be signed in again".to_owned(), true),
        SyncState::Retry { cause: Fault::Certificate, .. } => ("The server's certificate isn't trusted".to_owned(), true),
        // The sidebar's word, the same here (111); the time comes with the engine's trouble.
        SyncState::Retry { cause, .. } => (sync_sentence(*cause).to_owned(), false),
        SyncState::Removed => ("Removing".to_owned(), false),
        SyncState::SignInNeeded => ("Needs to be signed in again".to_owned(), true),
        SyncState::Idle if crate::mail::dir::downloaded(a).is_some() => (crate::words::older_mail(a, crate::mail::dir::eta_secs(a, &progress, now_ms()), crate::mail::dir::downloaded(a).as_deref()), false),
        SyncState::Idle => match a.last_synced_ms.or(progress.synced_ms) {
            // A sync kept from an earlier day says which day.
            Some(ms) if mail.clock().start_of_day(ms) == mail.clock().start_of_day(now_ms()) => (format!("Up to date at {}", mail.clock().time(ms)), false),
            Some(ms) => (format!("Last synced {}", mail.clock().full_date(ms)), false),
            None => ("Up to date".to_owned(), false),
        },
    }
}

/// A client Google stopped accepting, and another to choose.
fn choose_client(a: &Account, accounts: &Accounts) -> bool {
    a.sync == SyncState::SignInNeeded && a.info.kind == "google" && accounts.clients.list.len() > 1
}

/// An account this app added through Microsoft's sign-in (the engine may call it IMAP).
fn is_microsoft(a: &Account, accounts: &Accounts) -> bool {
    a.info.kind == "microsoft" || accounts.ms_accounts.iter().any(|(x, _)| *x == a.info.id)
}

/// The address an account is shown by: its address, else its name.
fn shown_as(a: &Account) -> String {
    a.info.address.clone().filter(|x| !x.trim().is_empty()).unwrap_or_else(|| a.info.name.clone())
}

/// The list takes the first issue; the account page shows them all in the same order.
enum AccountIssue {
    SignIn(String),
    /// What stops its mail, and whether only the person can put it right.
    Sync(String, bool),
    ReadOnly,
}

impl AccountIssue {
    fn words(&self) -> String {
        match self {
            Self::SignIn(words) | Self::Sync(words, _) => words.clone(),
            Self::ReadOnly => crate::words::READ_ONLY.to_owned(),
        }
    }

    fn button<S: Host>(&self, k: &Kit, key: &str, a: &Account, accounts: &Accounts) -> El {
        let id = &a.info.id;
        match self {
            Self::SignIn(_) if !crate::words::password_is_fine(a.trouble.as_ref()) => button::<S>(k, key, "Sign in again", true, false, !accounts.form.busy(), Action::SignInAgain(a.info.id.clone())),
            Self::SignIn(_) | Self::Sync(..) => {
                let busy = accounts.busy.contains(id);
                button::<S>(k, key, if busy { "Trying…" } else { "Try again" }, false, false, !busy, Action::Sync(id.clone()))
            }
            Self::ReadOnly => button::<S>(k, key, crate::words::ALLOW_CHANGES, false, false, !accounts.form.busy(), Action::AllowNow(id.clone())),
        }
    }
}

fn account_issues(mail: &Mail, a: &Account, accounts: &Accounts) -> Vec<AccountIssue> {
    let mut issues = Vec::new();
    let failed = accounts.failed.iter().find(|(id, _)| id == &a.info.id).map(|(_, f)| *f);
    let auth_fault = |f| matches!(f, Fault::AuthRequired | Fault::Credentials);
    let sign_in = a.trouble.filter(|t| t.kind == inbox_api::TroubleKind::SignIn);
    if sign_in_refused(a) || sign_in.is_some() || failed.is_some_and(auth_fault) {
        let words = match sign_in {
            Some(t) => match t.reason.and_then(crate::words::client_problem) {
                Some((words, _)) => words.to_owned(),
                None => sync_trouble(mail, a, &t),
            },
            None => "Needs to be signed in again".to_owned(),
        };
        issues.push(AccountIssue::SignIn(words));
    }
    if let Some(t) = a.trouble.filter(|t| t.kind != inbox_api::TroubleKind::SignIn) {
        issues.push(AccountIssue::Sync(sync_trouble(mail, a, &t), crate::words::trouble_acts(&t)));
    } else if let SyncState::Retry { cause, .. } = a.sync && !auth_fault(cause) {
        let words = match cause {
            Fault::Certificate => "The server's certificate isn't trusted",
            Fault::Offline => "Offline",
            Fault::RateLimited(_) => "The server asked Aplos Mail to slow down",
            other => sync_sentence(other),
        };
        issues.push(AccountIssue::Sync(words.to_owned(), cause == Fault::Certificate));
    } else if let Some(f) = failed.filter(|f| !auth_fault(*f)) {
        issues.push(AccountIssue::Sync(failed_sync(f), f == Fault::Certificate));
    }
    // Before what the account may do: its mail doesn't all come in.
    let refused = mail.directory().refused(&a.info.id);
    if issues.is_empty() && !refused.is_empty() {
        issues.push(AccountIssue::Sync(crate::words::folders_refused(&refused), false));
    }
    let rights = Rights::of(a);
    if rights.upgrade || (rights.read_only() && a.info.kind != "google" && a.info.kind != "synthetic") {
        issues.push(AccountIssue::ReadOnly);
    }
    issues
}

/// One account in Settings' list: its provider's mark, its address and one line of how it stands,
/// with the one action a problem needs. The row opens the account's own page (everything else that
/// is the account's: its name, folders, addresses, Check for new mail and Remove).
fn account_row<S: Host>(k: &Kit, mail: &Mail, a: &Account, accounts: &Accounts) -> El {
    let i = theme::ink(k.dark);
    let id = a.info.id.clone();
    let title = shown_as(a);
    let key = format!("account-fix-{id}");
    let (line, problem, action) = if accounts.held_remove.as_ref().is_some_and(|(x, _)| *x == id) {
        ("Removing in a moment".to_owned(), false, Some(button::<S>(k, &key, "Undo", true, false, true, Action::UndoRemove)))
    } else if let Some(issue) = account_issues(mail, a, accounts).first() {
        let action = Some(issue.button::<S>(k, &key, a, accounts));
        (issue.words(), matches!(issue, AccountIssue::SignIn(_) | AccountIssue::Sync(_, true)), action)
    } else {
        let (words, problem) = state_words(mail, a, accounts);
        (words, problem, None)
    };
    let provider = Provider::of(a, is_microsoft(a, accounts));
    let words = col()
        .key("words")
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(title.clone()).key("address").font(weight(ty::CONTROL, 520.0)).color(i.text).truncate().a11y_hidden())
        .child(text(line.clone()).key("state").font(ty::META).color(if problem { k.c.danger.fg } else { i.muted }).wrap().a11y_hidden());
    let (open_a, open_b) = (id.clone(), id.clone());
    let open = row()
        .key(format!("account-row-{id}"))
        .role("button")
        .label(format!("{title}, {}, {line}", provider.name()))
        .grow(1.0)
        .min_w(0.0)
        .min_h(52.0)
        .px(12.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .radius(10.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child({
            let m = on_first_line(provider_mark(k, provider, 28.0), 28.0, ty::CONTROL.line_height).a11y_hidden();
            // Just added from the add sheet over Settings: its logo lands here (reveal.rs).
            match accounts.arrived.as_ref().filter(|x| x.account == a.info.id) {
                Some(x) => m.matched(crate::parts::mark::look_flight(x.look.as_ref())).motion(crate::parts::reveal::FLIGHT),
                None => m,
            }
        })
        .child(words)
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            let go = ev.key == rune::Key::Enter && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.shift && !tx.key_repeat();
            if go && !burst::<S>(false)(s, ev, tx) {
                s.account(Action::OpenDetail(open_a.clone()), tx);
            }
            go
        })
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.account(Action::OpenDetail(open_b.clone()), tx));
    let more = id.clone();
    let chevron = row()
        .w(24.0)
        .h(32.0)
        .center()
        .cursor(rune::Cursor::Pointer)
        .a11y_hidden()
        .child(rune::icon(&crate::icons::CHEVRON_RIGHT, 12.0).color(i.faint))
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.account(Action::OpenDetail(more.clone()), tx));
    row()
        .key(format!("account-{id}"))
        .role("group")
        .label(title)
        .w_full()
        .gap(4.0)
        .center_y()
        .child(k.interactive(open))
        .children(action)
        .child(chevron)
}

/// Settings' Accounts part: the accounts, each opening its own page, then Add account.
pub fn section<S: Host>(k: &Kit, mail: &Mail, accounts: &Accounts) -> El {
    let i = theme::ink(k.dark);
    let dir = mail.directory();
    let add = button::<S>(k, "add-account", "Add account", true, false, true, Action::Open);
    let mut body = col().key("accounts-section").w_full().on_key(burst::<S>(false));
    if dir.demo() {
        body = body.child(
            row()
                .key("demo-line")
                .w_full()
                .h(48.0)
                .px(24.0)
                .gap(16.0)
                .center_y()
                .justify_between()
                .child(text("The mail here is a demo.").font(ty::CONTROL).color(i.muted).truncate().shrink())
                .child(add),
        );
        return body;
    }
    // The disk is full: one quiet line over the accounts, nothing modal.
    if dir.disk_full {
        body = body.child(row().key("disk-full").w_full().px(24.0).pt(10.0).pb(4.0).child(text(crate::parts::sidebar::DISK_FULL).font(ty::UI).color(i.muted).wrap().w_full()).role("status"));
    }
    if let Some((_, line)) = &accounts.not_done {
        body = body.child(row().key("not-done").w_full().px(24.0).pt(10.0).pb(4.0).child(text(line.clone()).font(ty::UI).color(k.c.danger.fg).wrap().w_full()).role("status"));
    }
    if let Some(line) = &accounts.removed_note {
        body = body.child(row().key("removed-note").w_full().px(24.0).pt(10.0).pb(4.0).child(text(line.clone()).font(ty::UI).color(i.text).wrap().w_full()).role("status"));
    }
    let mut list = col().key("account-list").w_full().px(12.0).pr(8.0).gap(2.0);
    for a in &dir.accounts {
        list = list.child(account_row::<S>(k, mail, a, accounts));
    }
    body.child(list).child(row().key("accounts-foot").w_full().h(48.0).px(24.0).center_y().justify_end().child(add))
}

/// An account's own page in Settings: its mark, name (pressed, renamed in place) and address, how
/// it stands, what it signs in with, the addresses it sends from, its folders, then Check for new
/// mail and Remove (which grows into its confirm in place). None once the account has gone.
pub fn detail<S: Host>(k: &Kit, mail: &Mail, accounts: &Accounts, composer: &crate::compose::Composer, id: &str) -> Option<El> {
    let i = theme::ink(k.dark);
    let a = mail.directory().account(id)?;
    let id = a.info.id.clone();
    let confirming = accounts.confirm.as_deref() == Some(id.as_str());
    let held = accounts.held_remove.as_ref().is_some_and(|(x, _)| *x == id);
    let removing = accounts.removing.contains(&id);
    let microsoft = is_microsoft(a, accounts);
    let provider = Provider::of(a, microsoft);
    let name_font = ty::UI;
    let name_w = rune::text::measure(&a.info.name, &[], name_font, None).0;
    // Its name, pressed to rename it in place: Enter keeps the new name, Escape the old one.
    let name: El = match &accounts.renaming {
        Some((who, edit)) if *who == id => rune::text_input(edit, name_font)
            .key("rename-field")
            .single_line()
            .py(((28.0 - name_font.line_height) / 2.0).max(0.0).floor())
            .w(name_w.clamp(200.0, 320.0))
            .color(i.text)
            .caret(i.text, k.selection())
            .label(format!("Name for {}", a.info.name))
            .on_edit(|s: &mut S| s.rename_edit())
            .on_input_key(|s: &mut S, key: &rune::KeyEvent, tx: &mut Tx| match key.key {
                rune::Key::Enter => {
                    s.account(Action::Rename, tx);
                    true
                }
                rune::Key::Escape => {
                    s.account(Action::CancelRename, tx);
                    true
                }
                _ => false,
            }),
        _ => {
            let (a1, a2) = (id.clone(), id.clone());
            k.interactive(
                row()
                    .key("account-name")
                    .role("button")
                    // Its name as its label and "Rename" as its help (the tooltip), which assistive
                    // technology reads after it: "Work, button, Rename", the verb said once.
                    .label(a.info.name.clone())
                    .help("Rename".to_owned())
                    .radius(6.0)
                    .h(28.0)
                    .px(6.0)
                    .mr(-6.0)
                    .center_y()
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .cursor(rune::Cursor::Pointer)
                    .focusable(true)
                    .focus_ring(2.0, 1.0, i.accent)
                    .shrink()
                    .min_w(0.0)
                    .child(text(a.info.name.clone()).font(name_font).color(i.muted).truncate().shrink().a11y_hidden())
                    .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                        let go = ev.key == rune::Key::Enter && !ev.mods.cmd && !tx.key_repeat();
                        if go && !burst::<S>(false)(s, ev, tx) {
                            s.account(Action::StartRename(a1.clone()), tx);
                        }
                        go
                    })
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| s.account(Action::StartRename(a2.clone()), tx)),
            )
        }
    };
    let issues = account_issues(mail, a, accounts);
    let mut status = col().key("account-status").grow(1.0).min_w(0.0).gap(4.0);
    if held {
        status = status.child(row().gap(8.0).center_y()
            .child(text("Removing in a moment").font(ty::UI).color(i.muted))
            .child(button::<S>(k, "account-fix", "Undo", true, false, true, Action::UndoRemove)));
    } else if issues.is_empty() {
        let (words, problem) = state_words(mail, a, accounts);
        status = status.child(text(words).key("state").role("status").font(ty::UI).color(if problem { k.c.danger.fg } else { i.muted }).wrap());
    }
    for issue in &issues {
        let (key, ink) = match issue {
            AccountIssue::SignIn(_) => ("sign-in-again", k.c.danger.fg),
            AccountIssue::Sync(_, acts) => ("retry-sync", if *acts { k.c.danger.fg } else { i.muted }),
            AccountIssue::ReadOnly => ("allow-changes", i.muted),
        };
        status = status.child(row().key(format!("{key}-line")).w_full().gap(8.0).center_y().flex_wrap()
            .child(text(issue.words()).role("status").font(ty::UI).color(ink).wrap().shrink())
            .child(issue.button::<S>(k, key, a, accounts)));
    }
    let head = row().key("account-head").w_full().px(24.0).pt(14.0).pb(8.0).gap(12.0).center_y()
        .child(provider_mark(k, provider, 28.0)).child(status);
    let mut body = col().key("account-page").w_full().pb(8.0).on_key(burst::<S>(false)).child(head);
    body = body.child(super::settings::setting(k, "account-name-row", "Name", name));
    let mut notes = col().key("account-notes").w_full().px(24.0).gap(4.0);
    let mut any = false;
    if let Some((_, line)) = accounts.not_done.as_ref().filter(|(x, _)| *x == id) {
        any = true;
        notes = notes.child(text(line.clone()).key("not-done").role("status").font(ty::UI).color(k.c.danger.fg).wrap().w_full());
    }
    if let Some(mac) = accounts.sign_in_too.get(&id) {
        any = true;
        let (x, y) = (id.clone(), id.clone());
        notes = notes.child(row().key("sign-in-too").w_full().gap(2.0).center_y().flex_wrap().child(text(crate::words::fill(crate::words::SIGN_IN_TOO, &[("mac", mac)])).font(ty::UI).color(i.muted).wrap().w_full()).child(quiet::<S>(k, "sign-in-here", crate::words::SIGN_IN, move |s, tx| s.servers_act(crate::servers::Act::SignIn(x.clone()), tx)).ml(-12.0)).child(quiet::<S>(k, "sign-in-not-now", crate::words::NOT_NOW, move |s, tx| s.servers_act(crate::servers::Act::NotNow(y.clone()), tx))));
    }
    // Its configuration-file client couldn't be taken over without macOS asking: Try again asks.
    if a.client_adoption.as_ref().is_some_and(|c| !c.trying && c.reason.as_deref() == Some("keychainWouldAsk")) {
        any = true;
        let waiting = accounts.adopting.contains(&id);
        let words = if accounts.adopt_failed.as_deref() == Some(id.as_str()) { crate::words::ADOPT_STILL } else { crate::words::ADOPT_WOULD_ASK };
        notes = notes.child(row().key("adopt-line").w_full().gap(8.0).center_y().flex_wrap().child(text(words).font(ty::UI).color(i.muted).wrap().shrink().role("status")).child(button::<S>(k, "adopt-now", if waiting { "Trying…" } else { "Try again" }, false, false, !waiting, Action::AdoptNow(id.clone())).ml(-12.0)));
    }
    if any {
        body = body.child(notes.pb(6.0));
    }
    // What it signs in with: Google's client, Microsoft's registration.
    let with = if a.info.kind == "google" { accounts.clients.client_of(a).map(|c| c.name.clone()).or_else(|| a.google_client.clone()).or_else(|| a.google_built_in.then(|| "Aplos Mail".to_owned())) } else { a.microsoft_registration.clone().map(|r| if r == "Crypt" { "Aplos Mail".to_owned() } else { r }) };
    if let Some(with) = with {
        body = body.child(super::settings::setting(k, "signs-in-with", "Signs in with", text(with).font(ty::UI).color(i.muted).truncate()));
    }
    if choose_client(a, accounts) {
        body = body.child(button::<S>(k, "choose-client", "Choose another client", false, false, !accounts.form.busy(), Action::ChooseClientFor(a.info.id.clone())));
    }
    body = body.children(super::settings::signatures::<S>(k, mail, composer, Some(&id)));
    body = body.children(super::own_addresses::more::<S>(k, accounts, a));
    // Its folders, where the server leaves them to be named.
    if let Some(rows) = folder_rows::<S>(k, mail, &id) {
        body = body.child(super::settings::heading(k, "folders-heading", "Folders")).child(rows);
    }
    // Check for new mail and Remove; Remove grows into what it removes, Cancel and Remove.
    let actions = if held {
        None
    } else if confirming {
        Some(
            col()
                .key("confirm")
                .w_full()
                .px(12.0)
                .child(
                    col()
                        .w_full()
                        .px(12.0)
                        .py(10.0)
                        .gap(8.0)
                        .radius(10.0)
                        .fill(k.alpha(k.c.danger.icon, if k.dark { 0.14 } else { 0.08 }))
                        .child({
                            let unsure: Vec<&str> = accounts.confirm_unsure.iter().map(String::as_str).collect();
                            text(crate::words::removes(accounts.confirm_writing, accounts.confirm_unsent, &unsure)).font(ty::UI).color(i.text).wrap().w_full()
                        })
                        .child(row().gap(6.0).center_y().justify_end().w_full().child(button::<S>(k, "cancel-remove", "Cancel", false, false, true, Action::CancelRemove)).child(button::<S>(k, "confirm-remove", "Remove", false, true, true, Action::Remove(id.clone())).label(format!("Remove {}", a.info.name)))),
                ),
        )
    } else {
        let checking = accounts.busy.contains(&id);
        let syncing = checking || removing || (matches!(a.sync, SyncState::Syncing { .. }) && a.info.kind != "google");
        Some(
            row()
                .key("account-actions")
                .w_full()
                .px(24.0)
                .gap(8.0)
                .center_y()
                .child(button::<S>(k, "sync-now", if checking { "Checking…" } else { "Check for new mail" }, true, false, !syncing && a.info.kind != "synthetic", Action::Sync(id.clone())).ml(-12.0))
                .child(button::<S>(k, "remove", "Remove", false, false, !removing, Action::AskRemove(id.clone())).label(format!("Remove {}", a.info.name))),
        )
    };
    Some(body.child(el().h(12.0).a11y_hidden()).children(actions))
}

/// The Google clients (Settings › Advanced): each by name, its ID's start and the accounts that
/// sign in with it; Rename, and Remove (refused while an account uses it, saying which).
pub fn clients_block<S: Host>(k: &Kit, mail: &Mail, accounts: &Accounts, words_w: f32) -> Option<El> {
    let i = theme::ink(k.dark);
    let c = &accounts.clients;
    // Microsoft accounts still here, by their registration (one row per registration).
    let mut ms: Vec<(String, Vec<String>)> = Vec::new();
    for (id, app) in &accounts.ms_accounts {
        let Some(a) = mail.directory().account(id) else { continue };
        let name = a.info.name.clone();
        match ms.iter_mut().find(|(x, _)| x == app) {
            Some((_, users)) => users.push(name),
            None => ms.push((app.clone(), vec![name])),
        }
    }
    // The client this build carries, only once an account signs in with it.
    let google: Vec<&crate::clients::GoogleClient> = c.list.iter().filter(|x| !x.built_in || !x.accounts.is_empty()).collect();
    if google.is_empty() && ms.is_empty() {
        return None;
    }
    // Accounts by name (as the engine lists them), shown by address.
    let label_of = |name: &str| mail.directory().accounts.iter().find(|a| a.info.name == name).and_then(|a| a.info.address.clone()).unwrap_or_else(|| name.to_owned());
    // One list of the ways the person's accounts sign in: Google clients and Microsoft app
    // registrations alike (round 17).
    let mut block = col().key("client-rows").w_full().px(12.0).pt(8.0).gap(2.0).child(row().key("clients-head").w_full().px(12.0).pb(2.0).child(text(match (google.is_empty(), ms.is_empty()) { (false, true) => "Google clients", (true, false) => "Microsoft app registrations", _ => "Google clients and Microsoft app registrations" }).font(weight(ty::META, 560.0)).color(i.muted).role("heading")));
    for (app, users) in &ms {
        let using: Vec<String> = users.iter().map(|a| label_of(a)).collect();
        let used = crate::words::fill("Used by {accounts}", &[("accounts", &using.join(", "))]);
        let short = format!("{}…", app.chars().take(8).collect::<String>());
        // Inbox's own registration (personal accounts) has no ID of the person's to show.
        let title = if app.is_empty() { "Aplos Mail's Microsoft app registration".to_owned() } else { crate::words::fill("Microsoft app registration {id}", &[("id", &short)]) };
        let words = col().key("client-words").grow(1.0).min_w(0.0).gap(2.0).child(text(title).key("client-name").font(weight(ty::CONTROL, 520.0)).color(i.text).truncate()).child(text(used).key("client-facts").font(ty::META).color(i.muted).wrap().w_full());
        let copied = accounts.copied.as_deref() == Some(app.as_str());
        block = block.child(
            row()
                .key(format!("ms-client-{app}"))
                .w_full()
                .min_h(52.0)
                .px(12.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .child(words)
                .children((!app.is_empty()).then(|| button::<S>(k, &format!("copy-ms-{app}"), if copied { "Copied" } else { "Copy ID" }, false, false, true, Action::CopyLink(app.clone())))),
        );
    }
    for x in google {
        let using: Vec<String> = x.accounts.iter().map(|a| label_of(a)).collect();
        let used = if using.is_empty() { "Not used".to_owned() } else { crate::words::fill("Used by {accounts}", &[("accounts", &using.join(", "))]) };
        let name_font = weight(ty::CONTROL, 520.0);
        let name: El = match &accounts.client_renaming {
            Some((who, edit)) if *who == x.id => rune::text_input(edit, name_font)
                .key("client-rename-field")
                .single_line()
                .w(240.0f32.min(words_w))
                .color(i.text)
                .caret(i.text, k.selection())
                .label(crate::words::fill("Name for {name}", &[("name", &x.name)]))
                .on_edit(|s: &mut S| s.client_rename_edit())
                .on_input_key(|s: &mut S, key: &rune::KeyEvent, tx: &mut Tx| match key.key {
                    rune::Key::Enter => {
                        s.account(Action::ClientRename, tx);
                        true
                    }
                    rune::Key::Escape => {
                        s.account(Action::CancelClientRename, tx);
                        true
                    }
                    _ => false,
                }),
            _ => text(x.name.clone()).key("client-name").font(name_font).color(i.text).truncate(),
        };
        // Its name and who uses it, whole (114: not an ID fragment cut mid-word).
        let words = col().key("client-words").grow(1.0).min_w(0.0).gap(2.0).child(name).child(text(used).key("client-facts").font(ty::META).color(i.muted).wrap().w_full());
        let mut r = row().key(format!("client-{}", x.id)).w_full().min_h(52.0).px(12.0).py(6.0).gap(8.0).center_y().child(words);
        // Copy ID, Rename and Remove behind one More (six buttons in a block for two clients).
        let open = !c.elsewhere && accounts.client_more.as_deref() == Some(x.id.as_str());
        if open {
            let mut acts = row().key("client-actions").gap(2.0).center_y();
            if c.whole_id(&x.id).is_some() {
                let copied = accounts.copied.as_deref() == Some(x.id.as_str());
                acts = acts.child(button::<S>(k, &format!("copy-client-{}", x.id), if copied { "Copied" } else { "Copy ID" }, false, false, true, Action::CopyClientId(x.id.clone())));
            }
            if !x.legacy && !x.built_in {
                acts = acts.child(button::<S>(k, &format!("rename-client-{}", x.id), "Rename", false, false, true, Action::StartClientRename(x.id.clone()))).child(button::<S>(k, &format!("remove-client-{}", x.id), "Remove", false, false, true, Action::RemoveClient(x.id.clone())));
            }
            r = r.child(acts);
        } else if !c.elsewhere && (c.whole_id(&x.id).is_some() || !(x.legacy || x.built_in)) {
            r = r.child(button::<S>(k, &format!("more-client-{}", x.id), "More", false, false, true, Action::ClientMore(x.id.clone())).label(crate::words::fill("More for {name}", &[("name", &x.name)])));
        }
        block = block.child(r);
        if let (Some((who, _)), Some(why)) = (&accounts.client_renaming, accounts.client_rename_problem)
            && *who == x.id
        {
            block = block.child(row().key("client-rename-problem").w_full().px(12.0).pb(6.0).child(text(why).font(ty::UI).color(k.c.danger.fg).wrap().w_full().role("status")));
        }
        if let Some((who, names)) = &accounts.client_refused
            && *who == x.id
        {
            let words = if names.len() == 1 {
                crate::words::fill("{account} signs in with “{name}”. Remove that account first.", &[("account", &names[0]), ("name", &x.name)])
            } else {
                crate::words::fill("{accounts} sign in with “{name}”. Remove those accounts first.", &[("accounts", &names.join(", ")), ("name", &x.name)])
            };
            block = block.child(row().key("client-refused").w_full().px(24.0).pb(6.0).child(text(words).font(ty::UI).color(k.c.danger.fg).wrap().w_full().role("status")));
        }
    }
    if c.elsewhere && c.list.iter().any(|x| !x.built_in) {
        block = block.child(row().key("clients-there").w_full().px(12.0).pb(6.0).child(text(crate::words::CLIENTS_THERE).font(ty::META).color(i.muted).wrap().w_full()));
    }
    Some(block)
}

fn label_row(k: &Kit, key: &str, label: &str, control: El) -> El {
    let i = theme::ink(k.dark);
    row()
        .key(key.to_owned())
        .w_full()
        .h(44.0)
        .px(24.0)
        .gap(16.0)
        .center_y()
        // The control carries the name (said once: "Email address, text field"; appearance 77).
        // One width for the labels, so the fields line up.
        .child(text(label.to_owned()).font(ty::CONTROL).color(i.text).w(LABEL_W).min_w(LABEL_W).a11y_hidden())
        .child(row().grow(1.0).min_w(0.0).child(control.grow(1.0)))
}

/// The field a form problem names, so it's the one marked.
fn names(status: Status) -> Option<Field> {
    match status {
        Status::Incomplete(field, _) => Some(field),
        Status::Failed(f) if crate::accounts::password_refused(f) => Some(Field::Password),
        Status::Failed(f) if crate::accounts::outgoing(f).is_some() => Some(Field::OutServer),
        _ => None,
    }
}

/// A field the sheet's whole width, its name as its placeholder, and what's wrong with it under
/// it: the form's own word, or (`typed`) what it is as typed.
#[allow(clippy::too_many_arguments)]
fn field<S: Host>(k: &Kit, form: &Form, key: &str, label: &str, edit: &TextEdit, which: Field, secure: bool, submit: Action, typed: Option<&'static str>) -> El {
    let problem = match form.status {
        Status::Incomplete(f, why) if f == which => Some(why),
        // Where an app password is the only kind it takes, the usual one is the likely mistake.
        Status::Failed(Fault::AuthRequired) if which == Field::Password && (form.app_password().is_some() && !form.two_step() || form.reauth.is_some() && app_password_of(form).is_some()) => Some(crate::words::PASSWORD_REFUSED_APP),
        Status::Failed(Fault::AuthRequired) if which == Field::Password => Some(crate::words::PASSWORD_REFUSED),
        // The server said what is wrong.
        Status::Failed(Fault::Provider(p)) if which == Field::Password && p.needs_person() => crate::words::sign_in_problem(p.reason),
        _ => typed.filter(|_| !edit.text.trim().is_empty()),
    };
    let mut input = TextInput::new(edit)
        .placeholder(label)
        .label(label)
        .width(None)
        .height(36.0)
        .text_style(ty::CONTROL)
        .invalid(names(form.status) == Some(which))
        .disabled(form.busy())
        .on_edit(move |s: &mut S| s.form_edit(which))
        .on_change(move |s: &mut S, tx: &mut Tx| s.account(Action::Edited(which), tx))
        .on_submit(move |s: &mut S, tx: &mut Tx| s.account(submit.clone(), tx));
    if secure {
        input = input.secure();
    }
    // The keys start here (a paste lands at once); without an app password yet, VoiceOver says
    // where the link to make one is.
    if which == Field::Password && form.step == crate::accounts::Step::Password && form.app_password().is_some_and(|p| !p.url.is_empty()) {
        input = input.description(crate::words::APP_PASSWORD_WHERE);
    }
    col()
        .key(format!("{key}-stack"))
        .w_full()
        .px(24.0)
        .pb(10.0)
        .gap(5.0)
        .child(input.build(k).key(format!("account-field-{key}")).w_full())
        .children(problem.map(|why| text(why).key(format!("{key}-problem")).font(ty::UI).color(k.c.danger.fg).wrap().w_full().role("status")))
}

/// The address, with `slot` at the field's end (the provider's logo).
fn address_field<S: Host>(k: &Kit, form: &Form, slot: El) -> El {
    let which = Field::Address;
    let problem = match form.status {
        Status::Incomplete(f, why) if f == which => Some(why),
        _ => None,
    };
    let input = TextInput::new(&form.address)
        .placeholder("Email address")
        .label("Email address")
        .width(None)
        .height(36.0)
        .text_style(ty::CONTROL)
        .invalid(names(form.status) == Some(which))
        .disabled(form.busy())
        .trailing(slot)
        .on_edit(move |s: &mut S| s.form_edit(which))
        .on_change(move |s: &mut S, tx: &mut Tx| s.account(Action::Edited(which), tx))
        // (Return takes what the button says.)
        .on_submit({
            let typo = form.typo;
            move |s: &mut S, tx: &mut Tx| s.account(typo.map_or(Action::Continue, |d| Action::FixDomain(d.to_owned())), tx)
        });
    col()
        .key("address-stack")
        .w_full()
        .px(24.0)
        .pb(10.0)
        .gap(5.0)
        .child(input.build(k).key("account-field-address").w_full())
        .children(problem.map(|why| text(why).key("address-problem").font(ty::UI).color(k.c.danger.fg).wrap().w_full().role("status")))
}

/// One of the server settings: its name beside it, as Settings' are, and said in full (`said`:
/// "SMTP port") where the name alone is another field's too.
#[allow(clippy::too_many_arguments)]
fn server_field<S: Host>(k: &Kit, form: &Form, key: &str, label: &str, said: &str, edit: &TextEdit, which: Field) -> El {
    let input = TextInput::new(edit)
        .label(said)
        .placeholder(if which == Field::OutServer { crate::words::OPTIONAL } else { "" })
        .width(None)
        .invalid(names(form.status) == Some(which))
        .disabled(form.busy())
        .on_edit(move |s: &mut S| s.form_edit(which))
        .on_change(move |s: &mut S, tx: &mut Tx| s.account(Action::Edited(which), tx))
        .on_submit(move |s: &mut S, tx: &mut Tx| s.account(Action::Add, tx));
    // The field gives way on a narrow sheet rather than running past its edge.
    let row_ = label_row(k, key, label, input.build(k).key(format!("account-field-{key}")).shrink().min_w(140.0));
    let why = match form.status {
        Status::Incomplete(f, why) if f == which => Some(why.to_owned()),
        // What the outgoing server did with the account's sign-in.
        Status::Failed(f) if which == Field::OutServer => crate::accounts::outgoing(f).map(|f| match f {
            Fault::AuthRequired => crate::words::fill(crate::words::OUTGOING_REFUSED, &[("server", form.out_server.text.trim())]),
            f => form_sentence(f, form.out_server.text.trim(), form.look.as_ref().map(|l| l.id.as_str())),
        }),
        _ => None,
    };
    match why {
        Some(why) => col().w_full().child(row_).child(row().key(format!("{key}-problem")).w_full().px(24.0).pb(6.0).child(text(why).font(ty::UI).color(k.c.danger.fg).pl(LABEL_W + 16.0).wrap().w_full().role("status"))),
        None => row_,
    }
}

/// How a server's connection is secured, beside its name.
fn security_row<S: Host>(k: &Kit, key: &str, said: &str, current: Security, pick: fn(Security) -> Action) -> El {
    let labels: Vec<&str> = Security::ALL.iter().map(|s| s.name()).collect();
    let control = crate::theme::Segmented::new(&labels, Security::ALL.iter().position(|s| *s == current))
        .label(said)
        .width(None)
        .on_pick(move |s: &mut S, n: usize, tx: &mut Tx| {
            if let Some(sec) = Security::ALL.get(n) {
                s.account(pick(*sec), tx);
            }
        })
        .build(k);
    label_row(k, key, "Security", control)
}

/// The step's one button, the sheet's whole width: Return in a field presses it too.
fn primary<S: Host>(k: &Kit, key: &str, label: &str, enabled: bool, action: Action) -> El {
    row().w_full().px(24.0).pb(6.0).child(primary_button::<S>(k, key, label, None, enabled, action))
}

fn primary_button<S: Host>(k: &Kit, key: &str, label: &str, lead: Option<El>, enabled: bool, action: Action) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .w_full()
        .h(36.0)
        .px(12.0)
        .center()
        .radius(theme::craft::KEY)
        .craft_primary(k.dark)
        .focusable(enabled)
        .focus_ring(2.0, 2.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .gap(10.0)
        .children(lead)
        .child(if key == "continue" {
            // The address step's button: its words swap as the provider changes, with no wait
            // (a replaced word is gone in that frame, so a wait would leave a gap).
            crate::parts::reveal::words("continue-words", label, weight(ty::CONTROL, 600.0), i.on_primary, 0.0)
        } else {
            text(label.to_owned()).font(weight(ty::CONTROL, 600.0)).color(i.on_primary).truncate().a11y_hidden()
        });
    if !enabled {
        return b.disabled(true).layer_opacity(0.5);
    }
    let on_return = action.clone();
    k.interactive(b.cursor(rune::Cursor::Pointer))
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            let plain = !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift);
            if plain && ev.key == rune::Key::Enter && !tx.key_repeat() {
                // Letters just typed on it: this Return ends the word; the next presses.
                if !burst::<S>(false)(s, ev, tx) {
                    s.account(on_return.clone(), tx);
                }
                return true;
            }
            false
        })
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.account(action.clone(), tx))
}

/// A step's sentence.
fn sentence_row(k: &Kit, key: &str, words: impl Into<String>, problem: bool) -> El {
    let i = theme::ink(k.dark);
    row().key(key.to_owned()).w_full().px(24.0).pb(10.0).child(text(words.into()).font(ty::UI).color(if problem { k.c.danger.fg } else { i.muted }).wrap().w_full().role("status"))
}

/// Links on the sentences' edge (their own 12 pt inset taken back).
fn links(key: &str, list: Vec<El>) -> Option<El> {
    (!list.is_empty()).then(|| row().key(key.to_owned()).w_full().px(12.0).gap(2.0).flex_wrap().children(list))
}

/// What's wrong, in one sentence, where it isn't a field's (said under that).
pub(crate) fn problem(form: &Form, ready: bool) -> Option<String> {
    use crate::accounts::Step;
    let f = match form.status {
        Status::Failed(f) => f,
        // Nothing on this step to mark.
        Status::Incomplete(Field::Name, why) if form.step == Step::Google => return Some(why.to_owned()),
        _ => return (form.step == Step::Google && !ready && !form.busy()).then(|| NO_GOOGLE.to_owned()),
    };
    let own = form.client.as_deref() != Some(crate::clients::BUILT_IN);
    match (form.step, f) {
        (Step::Address, Fault::Offline) => Some(crate::words::YOURE_OFFLINE.to_owned()),
        // Said under the field it names.
        (Step::Password, f) if crate::accounts::password_refused(f) || crate::accounts::outgoing(f).is_some() => None,
        // (The engine told a server that can't be reached apart from having no network.)
        (Step::Password, Fault::Offline) => Some(crate::words::YOURE_OFFLINE.to_owned()),
        (Step::Password, f) => Some(form_sentence(f, &form.host(), form.look.as_ref().map(|l| l.id.as_str()))),
        (Step::Google | Step::Client, f) if form.kind == Kind::Microsoft => Some(match f {
            Fault::Provider(p) if let Some((words, _)) = crate::words::ms_problem(p.reason) => words.to_owned(),
            f => google_sentence(f, false, true).replace("Google", "Microsoft"),
        }),
        // Signing an account in again and Google answered for another account, or not at all: the
        // account it must be, by its address (7R5).
        (Step::Google, Fault::AuthRequired) if form.reauth.is_some() && let Some(address) = form.reauth_address.as_deref() => Some(crate::words::fill("Signing in didn't finish: choose {address} on Google's page.", &[("address", address)])),
        (Step::Google | Step::Client, f) => Some(google_sentence(f, form.reauth.is_some(), own).to_owned()),
        (Step::Address, f) => Some(sentence(f).to_owned()),
    }
}

/// A sign-in fault as the form says it. `own`: with a client of the person's own, whose setup
/// problems are theirs to fix; the one this build carries has none they can.
fn google_sentence(f: Fault, again: bool, own: bool) -> &'static str {
    match f {
        // Refused in the browser, or the wait ran out (the page closed, or Google stopped it).
        Fault::AuthRequired => crate::words::SIGN_IN_UNFINISHED,
        Fault::Offline => "Couldn't reach Google.",
        Fault::Full => "Another sign-in is still waiting.",
        Fault::Invalid if again => "That Google account isn't this one.",
        // With the app's Google settings present (the form checks them first), the engine
        // refusing an add means Google signed in as an account that's already here (5W3).
        Fault::Invalid => "That Google account is already in Aplos Mail.",
        Fault::RateLimited(_) => "Google asked to wait a moment.",
        // An organisation's block (the engine's adminPolicy, round 7): theirs, not the
        // person's refusal (6R2).
        Fault::Provider(p) if !own && p.reason == "adminPolicy" => "Your organization doesn't allow Aplos Mail.",
        Fault::Provider(p) if !own && crate::words::client_problem(p.reason).is_some() => crate::words::GOOGLE_REFUSED,
        Fault::Provider(p) if let Some((words, _)) = crate::words::client_problem(p.reason) => words,
        // Nothing ticked in Google's page: nothing can be read (the engine's readDenied).
        Fault::Provider(p) if p.reason == "readDenied" => "Nothing was allowed on Google's page.",
        Fault::Provider(p) if p.reason.contains("denied") || p.reason.contains("Denied") => "Aplos Mail wasn't allowed on Google's page.",
        Fault::Provider(p) if p.reason.contains("policy") || p.reason.contains("Policy") || p.reason.contains("org") => "Your organization doesn't allow Aplos Mail.",
        other => sentence(other),
    }
}

/// A connection fault as the form says it, naming the server.
pub(crate) fn form_sentence(f: Fault, host: &str, known: Option<&str>) -> String {
    match f {
        Fault::Offline => format!("Couldn't reach {host}."),
        Fault::Certificate => format!("{host}'s certificate isn't trusted, so nothing was sent to it."),
        // Why, where the engine worked it out ("noAnswer": it took the connection and then said
        // nothing, 2R3).
        Fault::Provider(p) if let Some(words) = crate::words::server_problem(p.reason, host, known) => words,
        Fault::Provider(p) if p.reason == "smtpOnlyOnTheMac" => crate::words::OUTGOING_ONLY_THERE.to_owned(),
        Fault::Provider(p) if p.reason == "accountAlreadyHere" => crate::words::ALREADY_HERE.to_owned(),
        Fault::Provider(p) if p.reason == "sendingStillRefused" => crate::words::SENDING_STILL_REFUSED.to_owned(),
        Fault::Provider(p) if let Some(words) = crate::words::sign_in_problem(p.reason) => words.to_owned(),
        // Nothing tries again by itself while someone is adding an account.
        Fault::RateLimited(_) => format!("{host} asked to wait a little. Try again in a few minutes."),
        Fault::Provider(p) if p.kind == FailureKind::RateLimited => format!("{host} asked to wait a little. Try again in a few minutes."),
        Fault::Provider(p) if p.kind == FailureKind::Unavailable => format!("{host} is unavailable for now. Try again in a few minutes."),
        Fault::ServerRefused => format!("{host} refused the connection."),
        Fault::Invalid => "One of these settings isn't valid.".to_owned(),
        other => sentence(other).to_owned(),
    }
}

/// The form's title: what it's adding, or which account it's signing in again.
pub fn form_title(accounts: &Accounts) -> String {
    if accounts.allowing.is_some() && accounts.writes.as_ref().is_some_and(|w| w.need.is_some()) {
        return "Choose a folder".to_owned();
    }
    if accounts.allowing.is_some() || accounts.form.modify.is_some() {
        return "Allow changes".to_owned();
    }
    if accounts.asking.as_ref().is_some_and(|a| a.shown) {
        return crate::words::OWN_ADDRESSES_ASK.to_owned();
    }
    match &accounts.form.reauth {
        Some(name) if accounts.form.outgoing => format!("Password for sending from {name}"),
        Some(name) => format!("Sign in to {name} again"),
        None if accounts.first => "Add your mail".to_owned(),
        None => "Add an account".to_owned(),
    }
}

/// The server turned the sign-in down, whether it's waiting for a new one or trying again.
pub fn sign_in_refused(a: &inbox_api::Account) -> bool {
    matches!(a.sync, SyncState::SignInNeeded | SyncState::Retry { cause: Fault::AuthRequired | Fault::Credentials, .. })
}

/// An account's trouble in one sentence, from the engine's Account.trouble: what's wrong, since
/// when, and when it tries again by itself (None: nothing wrong). The bool: only the person can
/// fix it (signing in again, a certificate).
pub fn trouble_words(mail: &Mail, a: &inbox_api::Account) -> Option<(String, bool)> {
    // Google stopped accepting the account's client (the engine names it): said, with what to do.
    if let Some(t) = &a.trouble
        && let Some(reason) = t.reason
        && let Some((words, _)) = crate::words::client_problem(reason).or_else(|| crate::words::ms_problem(reason).map(|(w, _)| (w, &[][..])))
    {
        return Some((words.to_owned(), true));
    }
    // The mail server said what is wrong with the sign-in.
    if let Some(words) = a.trouble.and_then(|t| t.reason).and_then(crate::words::sign_in_problem) {
        return Some((words.to_owned(), true));
    }
    // Google ended the account's access (the engine's grantEnded): said, with Sign in again.
    if a.trouble.is_some_and(|t| t.reason == Some("grantEnded")) {
        return Some((crate::words::GRANT_ENDED.to_owned(), true));
    }
    // The words are the composing agent's one set (words::trouble), not a second wording.
    match a.trouble {
        Some(t) => Some((format!("{}.", sync_trouble(mail, a, &t)), crate::words::trouble_acts(&t))),
        None if sign_in_refused(a) => Some(("Needs to be signed in again.".to_owned(), true)),
        None if let SyncState::Retry { cause, .. } = a.sync => Some((sync_sentence(cause).to_owned(), cause == Fault::Certificate)),
        None => None,
    }
}

/// An IMAP or Microsoft account, from Settings: letting Inbox change its mail on the server: what
/// will change, then Allow changes; where the server names no Archive or Trash folder, which of
/// its folders it is (the engine refuses rather than guess).
fn writes_step<S: Host>(k: &Kit, accounts: &Accounts, account: &str) -> El {
    let i = theme::ink(k.dark);
    let w = accounts.writes.as_ref().filter(|w| w.account == account);
    let busy = w.is_some_and(|w| w.request.is_some() || w.settling > 0);
    let need = w.and_then(|w| w.need);
    let body = col().key("writes-step").w_full().pt(10.0);
    // Allowed: one line and Done.
    if w.is_some_and(|w| w.done) {
        let words = if w.is_some_and(|w| w.no_move) { crate::words::WRITES_NO_MOVE } else { crate::words::WRITES_ON };
        return step(accounts, body.child(sentence_row(k, "writes-words", words, false)), vec![primary::<S>(k, "writes-done", "Done", true, Action::NotNow)]);
    }
    let mut body = body.child(sentence_row(k, "writes-words", need.map_or(crate::words::WRITES_WHAT, crate::words::writes_which), false));
    if let Some(need) = need {
        let mut list = col().key("writes-folders").w_full().px(12.0).pb(10.0).gap(2.0).items_start();
        for (owner, id, name) in &accounts.folders_of {
            if owner != account {
                continue;
            }
            list = list.child(button::<S>(k, &format!("writes-folder-{id}"), name, false, false, !busy, Action::WritesFolder(need, id.clone())));
        }
        if accounts.folders_of.iter().any(|(o, _, _)| o == account) {
            body = body.child(list);
        } else {
            body = body.child(row().w_full().px(24.0).pb(10.0).child(text(crate::words::NO_FOLDER_TO_CHOOSE).font(ty::UI).color(i.muted).wrap().w_full()));
        }
    }
    let mut foot = Vec::new();
    if let Some(why) = w.and_then(|w| w.failed.as_deref()) {
        foot.push(sentence_row(k, "writes-problem", why, true));
    }
    if need.is_none() {
        foot.push(primary::<S>(k, "allow-writes", if busy { "Allowing…" } else { "Allow changes" }, !busy, Action::AllowWrites(account.to_owned())));
    }
    step(accounts, body, foot)
}

/// An account just added, and its server says its mail is from or to other addresses too: whether
/// they're the person's, or Skip. (The sheet's title asks; the first run's page has none.)
fn own_step<S: Host>(k: &Kit, accounts: &Accounts) -> El {
    let i = theme::ink(k.dark);
    let on_page = PAGE_ROOM.get().is_some();
    let title = on_page.then(|| row().w_full().px(24.0).pb(8.0).child(text(crate::words::OWN_ADDRESSES_ASK).key("own-addresses-ask").role("heading").font(ty::TITLE).color(i.text).wrap().w_full()));
    let body = col()
        .key("own-step")
        .w_full()
        .pt(step_top(true))
        .children(title)
        .child(sentence_row(k, "own-addresses-why", crate::words::OWN_ADDRESSES_WHY, false))
        .child(col().w_full().px(24.0).pb(4.0).gap(4.0).children(super::own_addresses::rows::<S>(k, &accounts.own)))
        .child(col().w_full().pb(10.0).child(super::own_addresses::typed::<S>(k, accounts, &accounts.own.account)));
    let mut foot = vec![];
    // (While one is typed, the field has the button that adds.)
    if let Some(why) = &accounts.own.failed {
        foot.push(sentence_row(k, "own-addresses-failed", why.clone(), true));
    }
    if let Some((label, act)) = super::own_addresses::answer(&accounts.own).filter(|_| !accounts.own.typing) {
        let saving = accounts.own.saving.is_some();
        foot.push(primary::<S>(k, "own-addresses-add", if saving { "Adding…" } else { &label }, !saving, act));
    }
    let icloud = accounts.asking.as_ref().is_some_and(|a| a.icloud).then(|| super::own_addresses::icloud::<S>(k));
    let skip = button::<S>(k, "own-addresses-skip", crate::words::OWN_ADDRESSES_SKIP, false, false, true, Action::SkipAddresses);
    foot.extend(links("own-addresses-links", std::iter::once(skip).chain(icloud).collect()));
    step(accounts, body, foot)
}

/// Google signed in as another account than the address typed (6W5): sign in again as the one
/// typed, or keep this one.
fn other_step<S: Host>(k: &Kit, accounts: &Accounts, signed: &str, typed: &str) -> El {
    // Already here: nothing to keep (7R4).
    let words = if accounts.other_here { "You signed in as {signed}, which is already in Aplos Mail." } else { "You signed in as {signed}, not {typed}." };
    let body = col().key("other-account").w_full().pt(step_top(true)).child(sentence_row(k, "other-words", crate::words::fill(words, &[("signed", signed), ("typed", typed)]), false));
    let mut foot = vec![primary::<S>(k, "sign-in-again", &crate::words::fill("Sign in as {typed}", &[("typed", typed)]), true, Action::SignInAgainForTyped)];
    if !accounts.other_here && !accounts.other_reauth {
        foot.extend(links("other-links", vec![button::<S>(k, "keep-other", &crate::words::fill("Keep {signed}", &[("signed", signed)]), false, false, true, Action::KeepOther)]));
    }
    step(accounts, body, foot)
}

/// A role's name in the step and in Settings.
fn role_label(role: &str) -> &'static str {
    match role {
        "sent" => "Sent",
        "drafts" => "Drafts",
        "archive" => "Archive",
        "trash" => "Trash",
        _ => "Spam",
    }
}

/// One role's row: its name, then the folder as a menu of the account's folders and "None".
/// `pick` makes the action for a choice.
fn role_row<S: Host>(k: &Kit, key: String, role: &'static str, folders: &[(String, String)], current: Option<&str>, pick: impl Fn(Option<String>) -> Action + 'static) -> El {
    let i = theme::ink(k.dark);
    let shown = current.and_then(|c| folders.iter().find(|(id, _)| id == c)).map_or("None", |(_, n)| n.as_str()).to_owned();
    let items: Vec<(String, String)> = folders.to_vec();
    let anchor = key.clone();
    let pick = std::rc::Rc::new(pick);
    let b = row()
        .key(key.clone())
        .role("button")
        .label(format!("{}: {shown}", role_label(role)))
        .w_full()
        .min_w(120.0)
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .radius(8.0)
        .border(1.0, i.rule)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(shown).font(ty::CONTROL).color(if current.is_some() { i.text } else { i.muted }).truncate().shrink().min_w(0.0).a11y_hidden())
        .child(rune::icon(&crate::icons::CHEVRON_DOWN, 12.0).color(i.muted).a11y_hidden())
        .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
            use rune::{PopupItem, PopupMenu};
            let mut menu = PopupMenu::new();
            for (id, name) in &items {
                menu = menu.item(PopupItem::new(id.as_str(), name.as_str()));
            }
            menu = menu.separator().item(PopupItem::new("-", "None"));
            let pick = pick.clone();
            tx.popup_menu(menu, anchor.as_str(), move |s: &mut S, picked, tx| {
                if let Some(p) = picked {
                    let mailbox = (p != "-").then(|| p.to_string());
                    s.account((pick)(mailbox), tx);
                }
            });
        });
    label_row(k, &format!("role-{role}"), role_label(role), k.interactive(b))
}

/// Settings › Accounts, for the composing agent to place under an IMAP account: which of its
/// folders is Sent, Drafts, Archive, Trash and Junk, each a menu that names it at once
/// (SetMailboxRole). None for an account that isn't IMAP or has no folders yet.
pub fn folder_rows<S: Host>(k: &Kit, mail: &Mail, account: &str) -> Option<El> {
    use crate::mail::dir::{Role, role_name};
    let dir = mail.directory();
    let a = dir.account(account).filter(|a| a.info.kind != "google" && a.info.kind != "synthetic")?;
    let boxes: Vec<&inbox_api::BoxInfo> = dir.boxes.iter().filter(|b| b.account == a.info.id && Role::of(&b.role) != Role::Inbox).collect();
    if boxes.is_empty() {
        return None;
    }
    let folders: Vec<(String, String)> = boxes.iter().map(|b| (b.id.clone(), b.name.clone())).collect();
    let mut rows = col().key(format!("folders-{account}")).w_full();
    for role in crate::accounts::ROLES {
        let named = boxes.iter().find(|b| role_name(Role::of(&b.role)) == Some(role));
        let current = named.map(|b| b.id.as_str());
        let id = account.to_owned();
        rows = rows.child(role_row::<S>(k, format!("folder-{account}-{role}"), role, &folders, current, move |m| Action::SetRole { account: id.clone(), role, mailbox: m }));
    }
    Some(rows)
}

thread_local! {
    /// The room the first run's page gives the form (None: it's in a sheet).
    static PAGE_ROOM: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}

/// The form on the first run's page, in `room` points of height (its foot included).
pub fn form_on_page<S: Host>(k: &Kit, accounts: &Accounts, room: f32) -> El {
    PAGE_ROOM.set(Some(room));
    let e = form::<S>(k, accounts);
    PAGE_ROOM.set(None);
    e
}

/// A step's gap over its first line: more under a sheet's title where that's a field or a sentence.
fn step_top(bare: bool) -> f32 {
    if bare && PAGE_ROOM.get().is_none() { 14.0 } else { 4.0 }
}

/// Which page of the form shows: a step, and for a browser's sign-in where it stands (waiting on
/// the browser, finishing, a pasted address). A new one takes the last one's place whole.
fn page_key(accounts: &Accounts) -> String {
    let f = &accounts.form;
    if accounts.other.is_some() {
        return "other".to_owned();
    }
    if accounts.allowing.is_some() {
        return "writes".to_owned();
    }
    if accounts.asking.as_ref().is_some_and(|a| a.shown) {
        return "own-addresses".to_owned();
    }
    let step = if f.reauth.is_some() && f.kind == Kind::Imap {
        "again"
    } else if f.modify.is_some() || (f.reauth.is_some() && f.step != crate::accounts::Step::Client) {
        "google"
    } else {
        match f.step {
            crate::accounts::Step::Address => "address",
            crate::accounts::Step::Client => "client",
            crate::accounts::Step::Google => "google",
            crate::accounts::Step::Password => "password",
        }
    };
    let stands = match f.status {
        _ if step != "google" => "",
        Status::Opening | Status::Browser => "-browser",
        Status::Finishing | Status::Adding => "-finishing",
        Status::Paste => "-paste",
        _ => "",
    };
    format!("form-{step}{stands}")
}

/// A step: its fields, which scroll in the room the window leaves, then its button and links at
/// its foot, in sight (a sheet at 640x440). Keyed by its page, which comes whole in the frame the
/// last one goes (N7: the two pages' words crossfaded over each other for ~100 ms); what's new
/// fades in on its own, and a change inside one page moves as before.
fn step(accounts: &Accounts, content: El, foot: Vec<El>) -> El {
    let window = rune::memo::layout_size("window").map_or(900.0, |[_, h]| h);
    // The sheet's top gap, its own foot gap, its title (shell's sheet()) and this foot; on the
    // first run's page, what the page gives less this foot.
    let top = if window < 760.0 { 24.0 } else { 64.0 };
    let foot_h = 18.0 + 42.0 * foot.len() as f32;
    let room = match PAGE_ROOM.get() {
        Some(page) => (page - foot_h).max(72.0),
        None => (window - top - 24.0 - 57.0 - foot_h).max(72.0),
    };
    let page = col()
        .key(page_key(accounts))
        .w_full()
        .transition(rune::Transition::none())
        // Named for the step it holds, not a bare "scroll area" (68, 101).
        .child(col().key("form-scroll").label(form_title(accounts)).w_full().max_h(room).scroll(rune::ScrollSpec { stick_bottom: false }).scroll_edge_fade(16.0).child(content))
        .child(col().key("form-foot").w_full().pt(2.0).pb(14.0).children(foot));
    col().key("form-pinned").w_full().child(page)
}

/// Typing on one of this surface's controls, not a field (the composer's rule): a letter goes to
/// the form's first field (`form`) or nowhere, and a Space or Return while those letters are on
/// their way (`Accounts::typing`, a state, no clock) is part of the typing, never a press of the
/// focused button. Any other key ends it.
fn burst<S: Host>(form: bool) -> impl Fn(&mut S, &rune::KeyEvent, &mut Tx) -> bool + 'static {
    move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || tx.focused().is_some_and(|f| f.contains("account-field") || f == "rename-field") {
            return false;
        }
        let space = matches!(&ev.key, rune::Key::Text(t) if t == " ");
        let recent = match &s.accounts().typing {
            Some(crate::accounts::Typing::Field(..)) => true,
            Some(crate::accounts::Typing::On(k)) => tx.focused() == Some(k.as_str()),
            None => false,
        };
        if (space || ev.key == rune::Key::Enter) && recent {
            let text = space.then(|| " ".to_owned());
            s.account(Action::Typed { text, form }, tx);
            return true;
        }
        match &ev.key {
            rune::Key::Text(t) if !t.is_empty() && !space => {
                s.account(Action::Typed { text: Some(t.clone()), form }, tx);
                true
            }
            _ => {
                if s.accounts().typing.is_some() {
                    s.account(Action::TypingEnd, tx);
                }
                false
            }
        }
    }
}

/// The add account form's body: the step it's on.
pub fn form<S: Host>(k: &Kit, accounts: &Accounts) -> El {
    if let Some((_, signed, typed)) = &accounts.other {
        return other_step::<S>(k, accounts, signed, typed);
    }
    if let Some(account) = &accounts.allowing {
        return writes_step::<S>(k, accounts, account);
    }
    if accounts.asking.as_ref().is_some_and(|a| a.shown) {
        return own_step::<S>(k, accounts);
    }
    let f = &accounts.form;
    let body = col().key("account-form").w_full().pt(step_top(f.step == crate::accounts::Step::Address || (f.reauth.is_some() && f.kind == Kind::Imap)));
    // Round the whole step, its buttons too (they sit in the pinned foot, outside the fields'
    // column): letters typed on Continue go to the field, not into nothing.
    let step = if f.reauth.is_some() && f.kind == Kind::Imap {
        password_form::<S>(k, accounts, body)
    } else if f.modify.is_some() || (f.reauth.is_some() && f.step != crate::accounts::Step::Client) {
        google_form::<S>(k, accounts, body)
    } else {
        match f.step {
            crate::accounts::Step::Address => address_step::<S>(k, accounts, body),
            crate::accounts::Step::Client => client_step::<S>(k, accounts, body),
            crate::accounts::Step::Google => google_form::<S>(k, accounts, body),
            crate::accounts::Step::Password => imap_form::<S>(k, accounts, body),
        }
    };
    step.on_key(burst::<S>(true))
}

/// The first step: the address alone, and Continue. What it is decides the rest.
fn address_step<S: Host>(k: &Kit, accounts: &Accounts, body: El) -> El {
    use crate::parts::{mark, reveal};
    let i = theme::ink(k.dark);
    let f = &accounts.form;
    let look = f.look.as_ref();
    let provider = look.and_then(|l| inbox_api::providers::by_id(&l.id));
    // The first-run page's line: for someone with no account of their own.
    let first = PAGE_ROOM.get().is_some() && accounts.first && f.reauth.is_none();
    // Its room kept at the field's end: the provider's logo grows in there once Crypt knows whose
    // mail the address is (nothing moves for it). It doesn't fly to the next step's address line:
    // from the field's end to the line's start it crossed the address itself.
    let slot = row()
        .key("brand-slot")
        .size(26.0, 26.0)
        .center()
        .animated_changes()
        .transition(rune::Transition::none())
        .children(look.map(|l| reveal::logo_in(mark::look_mark(k, Some(l), 22.0).key(format!("brand-{}", l.id)).motion(reveal::STEP))));
    let body = body.children(first.then(|| sentence_row(k, "first-words", crate::words::FIRST_WORDS, false))).child(address_field::<S>(k, f, slot));
    // Google's own sign-in only where it's switched on for new accounts (else a Gmail or Workspace
    // address goes on to its app password, as any provider's that takes one).
    let google_sign_in = provider.is_some_and(|p| p.kind == inbox_api::providers::Kind::Google) && inbox_api::google_sign_in_offered();
    // Google's own page warns about Crypt's client first: the line says what to choose.
    let warns = google_sign_in && accounts.clients.by_id(crate::clients::BUILT_IN).is_some();
    // A domain one letter from a provider's own is a typo, almost always: its own domain, offered.
    // Once the typing has paused (the address's lookup has gone out, or come back), never mid-word:
    // "gmail.co" on the way to "gmail.com" is one letter from it too.
    let typed = f.address.text.trim();
    let key = typed.to_ascii_lowercase();
    let paused = f.peeked.as_ref().is_some_and(|p| p.address == key) || f.lookup.as_ref().is_some_and(|l| l.address == key && (l.held || l.request.is_some()));
    let suggest = f.typo.or_else(|| (f.look.is_none() && !f.busy() && paused && f.meant.as_deref() != Some(key.as_str())).then(|| crate::accounts::near_miss(typed)).flatten());
    // One line in the provider's own words (its room kept), or that a lookup is running.
    let help = match (provider, look) {
        (Some(_), Some(_)) if warns => Some(crate::words::GOOGLE_WARNS.to_owned()),
        // Microsoft's sign-in that this build can't do for the address: said now, not a step later.
        (Some(p), Some(_)) if p.kind == inbox_api::providers::Kind::Microsoft && crate::microsoft::built_in_for(f.address.text.trim()).is_none() => {
            Some(if crate::microsoft::personal(f.address.text.trim()) { crate::words::MS_NOT_READY_SHORT } else { crate::words::MS_WORK_SHORT }.to_owned())
        }
        (Some(p), Some(l)) => Some(crate::words::provider_help(p, &l.name)),
        _ if f.lookup.as_ref().is_some_and(|l| l.said && l.request.is_some()) => f.address.text.trim().rsplit_once('@').map(|(_, d)| crate::words::fill(crate::words::LOOKING_UP, &[("domain", d)])),
        _ => None,
    };
    // The typo's sentence goes in the line where nothing else is said, with the one link it needs.
    // (Once Continue has asked, it is the question, whatever else was being said.)
    let (help, fix) = match (help.filter(|_| f.typo.is_none()), suggest) {
        (Some(words), _) => (Some(words), None),
        (None, Some(d)) => (Some(crate::words::did_you_mean(d)), Some(d)),
        (None, None) => (None, None),
    };
    let body = body.child(reveal::line("address-help", help.clone(), ty::UI, i.muted, 19.0, 24.0).mt(-2.0).mb(6.0));
    let mut foot = Vec::new();
    let offline = f.status == Status::Failed(Fault::Offline);
    // Continue found a provider with no IMAP: its own words on what it offers instead.
    let no_imap = f.discovery.as_ref().filter(|d| d.no_imap && d.id.is_some() && d.id.as_deref() == look.map(|l| l.id.as_str())).and_then(|d| d.note.clone());
    if let Some(words) = problem(f, true) {
        foot.push(sentence_row(k, "form-status", words, true));
    } else if let Some(words) = f.unfinished.clone().filter(|_| f.status == Status::Editing) {
        foot.push(sentence_row(k, "form-status", words, false));
    } else if let Some(words) = no_imap.clone() {
        foot.push(sentence_row(k, "form-note", words, false));
    } else if let Some(words) = provider.filter(|p| p.kind == inbox_api::providers::Kind::Unsupported).and_then(|p| p.note) {
        // No IMAP by its record: its own words now, as Continue would have said them (its button
        // is the way back, so there is no Continue to say them after).
        foot.push(sentence_row(k, "form-note", words.to_owned(), false));
    }
    // "Continue with Google": Google's (or Microsoft's) sign-in opens from here, with its logo.
    // Microsoft's sign-in only where this build carries a registration for the address: the button
    // doesn't promise what the next step can't do.
    let sign_in = provider
        .map(|p| p.kind)
        .filter(|k| (matches!(k, inbox_api::providers::Kind::Google) && google_sign_in) || (*k == inbox_api::providers::Kind::Microsoft && crate::microsoft::built_in_for(f.address.text.trim()).is_some()));
    let label = match sign_in {
        Some(inbox_api::providers::Kind::Google) => crate::words::continue_with("Google"),
        Some(_) => crate::words::continue_with("Microsoft"),
        None => crate::words::CONTINUE.to_owned(),
    };
    let lead = sign_in.map(|kind| reveal::lead_in(mark::sign_in_mark(kind == inbox_api::providers::Kind::Microsoft, 20.0).key(format!("lead-{kind:?}"))));
    // An address no step after this one can add (a provider with no IMAP, a personal Microsoft
    // address this build can't sign in): the button is the way back (another address); for
    // Microsoft, the developer's own registration is a quiet link after it.
    let ms_blocked = crate::accounts::ms_blocked(f);
    let mut go = if let Some(d) = f.typo {
        // Continue was pressed on what looks like a slip: that first.
        primary_button::<S>(k, "fix-domain-first", &crate::words::use_domain(d), None, true, Action::FixDomain(d.to_owned()))
    } else if crate::accounts::no_way_in(f) {
        primary_button::<S>(k, "other-address", crate::words::USE_ANOTHER_ADDRESS, None, !f.busy(), Action::OtherAddress)
    } else {
        primary_button::<S>(k, "continue", &label, lead, !f.busy(), Action::Continue)
    };
    // The line isn't focusable: the button says it too, so a screen reader hears it here.
    if let Some(words) = &help {
        go = go.description(words.clone());
    }
    foot.push(row().w_full().px(24.0).pb(6.0).child(go));
    // Other ways in without the browser, its servers filled in by hand where they couldn't be
    // looked up (or it has no IMAP), and what Crypt keeps on the page a new person starts from.
    let mut list = Vec::new();
    // A typo's one action, before the other ways in: the provider's own domain, in place of the
    // one typed.
    if f.typo.is_some() {
        list.push(link::<S>(k, "address-is-right", crate::words::ADDRESS_IS_RIGHT, Action::AddressIsRight));
    } else if let Some(d) = fix {
        list.push(link::<S>(k, "fix-domain", &crate::words::use_domain(d), Action::FixDomain(d.to_owned())));
    }
    if google_sign_in && !f.busy() {
        list.push(button::<S>(k, "ways", crate::words::OTHER_WAYS, false, false, true, Action::WaysFirst));
    }
    if ms_blocked {
        list.push(button::<S>(k, "own-microsoft", crate::words::USE_OWN_APP, false, false, true, Action::OwnFromAddress));
    }
    // Its servers couldn't be looked up, or it has no IMAP: they can still be filled in by hand.
    if offline || no_imap.is_some() {
        list.push(button::<S>(k, "server-settings", crate::words::SERVER_SETTINGS, false, false, true, Action::UsePassword));
    }
    // Keyed by how many there are, and gone in the frame it's replaced: a link that comes (Other
    // ways to connect, once the address is Google's) brings the row in whole rather than sliding
    // what's there across the new words.
    let links_key = format!("address-links-{}", list.len());
    foot.extend(links(&links_key, list).map(|r| r.transition(rune::Transition::none())));
    step(accounts, body, foot)
}

/// A client of the person's own: Google's ID and secret (the file Google offers fills both,
/// chosen or dropped on the window), or Microsoft's registration ID alone (no secret).
fn client_step<S: Host>(k: &Kit, accounts: &Accounts, body: El) -> El {
    let f = &accounts.form;
    let microsoft = f.kind == Kind::Microsoft;
    // A Microsoft address this build has no registration for: the person's own, asked for first.
    let needs_own = microsoft && !f.ms_own && f.reauth.is_none() && crate::microsoft::built_in_for(f.address.text.trim()).is_none();
    let mut body = body.children((f.reauth.is_none()).then(|| address_line::<S>(k, f)));
    let ready = if microsoft {
        let id = crate::microsoft::check_app_id(&f.client_id.text);
        if needs_own {
            // One sentence: a personal address can't sign in yet, a work one needs its
            // organization's registration.
            body = body.child(sentence_row(k, "client-line", if crate::microsoft::personal(f.address.text.trim()) { crate::words::MS_NOT_READY } else { crate::words::MS_WORK }, false));
        } else {
            body = body
                .child(sentence_row(k, "client-line", crate::words::MS_APP_NEEDED, false))
                .children(links("client-links", vec![link::<S>(k, "open-console", "Open Microsoft Entra", Action::OpenConsole(crate::microsoft::PORTAL.to_owned()))]))
                .child(el().h(6.0).a11y_hidden())
                .child(field::<S>(k, f, "client-id", "Application (client) ID", &f.client_id, Field::ClientId, false, Action::SaveClient, id.as_ref().err().copied()));
        }
        id.is_ok()
    } else {
        let id = crate::clients::check_id(&f.client_id.text);
        let secret = crate::clients::check_secret(&f.client_secret.text);
        body = body
            .child(sentence_row(k, "client-line", crate::words::CLIENT_NEEDED, false))
            .children(links(
                "client-links",
                vec![
                    link::<S>(k, "open-console", "Open Google Cloud", Action::OpenConsole(crate::clients::CONSOLE.to_owned())),
                    button::<S>(k, "choose-client-file", crate::words::CLIENT_FILE, false, false, !f.busy(), Action::ChooseClientFile),
                ],
            ))
            .child(el().h(6.0).a11y_hidden())
            .child(field::<S>(k, f, "client-id", "Client ID", &f.client_id, Field::ClientId, false, Action::SaveClient, id.as_ref().err().copied()))
            .child(field::<S>(k, f, "client-secret", "Client secret", &f.client_secret, Field::ClientSecret, true, Action::SaveClient, secret.as_ref().err().copied()));
        id.is_ok() && secret.is_ok()
    };
    let mut foot = Vec::new();
    if let Some(words) = problem(f, true) {
        foot.push(sentence_row(k, "form-status", words, true));
    }
    if needs_own {
        // Its form, and the ways to connect, where this build can't sign the address in itself.
        foot.extend(links("client-links", vec![button::<S>(k, "own-microsoft", crate::words::USE_OWN_APP, false, false, true, Action::OwnMicrosoft)]));
    } else {
        foot.push(primary::<S>(k, "save-client", if f.busy() { crate::words::CHECKING } else { crate::words::CONTINUE }, ready && !f.busy(), Action::SaveClient));
    }
    foot.extend(ways::<S>(k, accounts, Vec::new()));
    step(accounts, body, foot)
}

/// A client's ID, its start shown and the whole of it copied: an administrator trusts a client
/// by its ID in the organisation's Google Admin.
fn copy_id<S: Host>(k: &Kit, accounts: &Accounts, id: &str) -> El {
    let done = accounts.copied.as_deref() == Some(id);
    let words = if done { "Copied".to_owned() } else { "Copy client ID".to_owned() };
    button::<S>(k, "copy-client-id", &words, false, false, true, Action::CopyClientId(id.to_owned()))
}

/// A link to a page in the browser: a quiet button in the accent's colour.
pub fn link<S: Host>(k: &Kit, key: &str, label: &str, action: Action) -> El {
    let i = theme::ink(k.dark);
    k.interactive(
        row()
            .key(key.to_owned())
            .role("link")
            .label(label.to_owned())
            .h(30.0)
            .px(12.0)
            .center()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(label.to_owned()).font(ty::UI_MEDIUM).color(i.accent).a11y_hidden()),
    )
    .on_press_tx(move |s: &mut S, tx: &mut Tx| s.account(action.clone(), tx))
}

/// The other ways to connect this address, easiest first: one by its name, more behind "Other ways
/// to connect", and all of them once a way has failed or been backed out of. `first`: the step's
/// own links, before them.
fn ways<S: Host>(k: &Kit, accounts: &Accounts, first: Vec<El>) -> Option<El> {
    use crate::accounts::{Provider, Step};
    let f = &accounts.form;
    if f.busy() || f.modify.is_some() {
        return links("ways", first);
    }
    let way = |key: &str, label: &str, action: Action| button::<S>(k, key, label, false, false, true, action);
    let mut list = Vec::new();
    // Google's sign-in ways for a new address only where they're switched on; an account already
    // signed in with Google keeps them for signing in again.
    let google = (inbox_api::google_sign_in_offered() && matches!(f.discovery.as_ref().map(|d| &d.provider), Some(Provider::Google))) || (f.reauth.is_some() && f.kind == Kind::Google);
    if google {
        // Another Mac's account signs in again with its own client: only that Mac moves it to another.
        let elsewhere = accounts.clients.elsewhere;
        for x in accounts.clients.list.iter().filter(|_| !elsewhere || f.reauth.is_none()) {
            if f.step == Step::Google && f.client.as_deref() == Some(x.id.as_str()) {
                continue;
            }
            let label = if x.built_in { crate::words::sign_in_with("Google") } else { crate::words::fill("Use “{name}”", &[("name", &x.name)]) };
            list.push(way(&format!("use-client-{}", x.id), &label, Action::PickClient(x.id.clone())));
        }
        if f.step != Step::Password && f.reauth.is_none() && f.by_password().is_some() {
            list.push(way("way-app-password", crate::words::USE_APP_PASSWORD, Action::UsePassword));
        }
        if f.step != Step::Client && !elsewhere {
            // On one of their own already: another.
            let own = f.step == Step::Google && f.client.as_deref().is_some_and(|c| c != crate::clients::BUILT_IN);
            list.push(way("way-client", if own { crate::words::USE_ANOTHER_CLIENT } else { crate::words::USE_OWN_CLIENT }, Action::NewClient));
        }
    } else if f.kind == Kind::Microsoft {
        match f.step {
            Step::Client if crate::microsoft::built_in_for(f.address.text.trim()).is_some() => list.push(way("way-microsoft", &crate::words::sign_in_with("Microsoft"), Action::UseMicrosoft)),
            Step::Google => {
                let own = accounts.ms_app.as_ref().is_some_and(|a| !a.client_id.is_empty());
                list.push(way("way-client", if own { crate::words::USE_ANOTHER_APP } else { crate::words::USE_OWN_APP }, Action::NewClient));
            }
            _ => {}
        }
    }
    let failed = matches!(f.status, Status::Failed(_)) || (f.step == Step::Google && f.kind == Kind::Google && !accounts.google_ready);
    if list.len() > 1 && !f.ways_open && !failed {
        list = vec![button::<S>(k, "ways", crate::words::OTHER_WAYS, false, false, true, Action::Ways)];
    }
    links("way-links", first.into_iter().chain(list).collect())
}

/// A setup problem's one action besides trying again: Google's or Microsoft's page for it, or what
/// to send an administrator.
fn fixes<S: Host>(k: &Kit, accounts: &Accounts) -> Vec<El> {
    let f = &accounts.form;
    let Status::Failed(Fault::Provider(p)) = &f.status else { return Vec::new() };
    if f.kind == Kind::Microsoft {
        let app = accounts.ms_app.as_ref().map(|a| a.client_id.clone()).unwrap_or_default();
        let Some((_, next)) = crate::words::ms_problem(p.reason) else { return Vec::new() };
        return next
            .iter()
            .map(|n| match n {
                crate::words::MsNext::Entra => link::<S>(k, "fix-entra", "Open Microsoft Entra", Action::OpenConsole(crate::microsoft::authentication_page(&app))),
                crate::words::MsNext::CopyConsent => {
                    let url = crate::microsoft::admin_consent(&app);
                    let done = accounts.copied.as_deref() == Some(url.as_str());
                    button::<S>(k, "fix-consent", if done { "Copied" } else { "Copy consent link" }, false, false, true, Action::CopyLink(url))
                }
            })
            .collect();
    }
    // The client this build carries isn't the person's to set up.
    let Some(chosen) = f.client.as_deref().filter(|c| *c != crate::clients::BUILT_IN) else { return Vec::new() };
    let Some((_, next)) = crate::words::client_problem(p.reason) else { return Vec::new() };
    next.iter()
        .filter_map(|n| match n {
            crate::words::ClientNext::Google(url) => Some(link::<S>(k, "fix-google", "Open Google Cloud", Action::OpenConsole((*url).to_owned()))),
            crate::words::ClientNext::Api => {
                let project = accounts.clients.by_id(chosen).map(|c| c.project.clone()).filter(|p| !p.is_empty());
                let url = match &project {
                    Some(p) => format!("https://console.cloud.google.com/apis/library/gmail.googleapis.com?project={p}"),
                    None => "https://console.cloud.google.com/apis/library/gmail.googleapis.com".to_owned(),
                };
                Some(link::<S>(k, "fix-google", "Open Google Cloud", Action::OpenConsole(url)))
            }
            crate::words::ClientNext::CopyId => accounts.clients.whole_id(chosen).map(|_| copy_id::<S>(k, accounts, chosen)),
        })
        .collect()
}

/// The address being added, quietly, with Change (back to the address).
fn address_line<S: Host>(k: &Kit, f: &Form) -> El {
    let i = theme::ink(k.dark);
    row()
        .key("address-line")
        .w_full()
        .h(40.0)
        .pl(24.0)
        .pr(12.0)
        .mb(4.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .child(
            row()
                .gap(10.0)
                .center_y()
                .shrink()
                .min_w(0.0)
                // Whose mail it is (the generic mark, in a new account's colour, for any other
                // server). Added from Settings, it flies on to the account's row there; the first
                // account's lands with its mail, not across the empty window before it.
                .child({
                    let m = crate::parts::mark::look_mark(k, f.look.as_ref(), 24.0).key("adding-logo");
                    let m = if PAGE_ROOM.get().is_some() { m } else { m.matched(crate::parts::mark::look_flight(f.look.as_ref())) };
                    m.motion(crate::parts::reveal::STEP).animated_changes()
                })
                .child(text(f.address.text.trim().to_owned()).key("adding-address").font(weight(ty::CONTROL, 560.0)).color(i.text).truncate().shrink().min_w(0.0)),
        )
        .children((!f.busy()).then(|| button::<S>(k, "change-address", "Change", false, false, true, Action::Back)))
}

/// The provider that takes only an app password, for an account being signed in again: known by
/// its address or, on a domain of one's own, by its server. Its name, and where one is made.
fn app_password_of(form: &Form) -> Option<(&'static str, Option<&'static str>)> {
    use inbox_api::providers::{Host as At, Kind as Is, PROVIDERS, Password, of_address};
    let server = form.server.text.trim();
    let by_server = || PROVIDERS.iter().find(|p| p.imap.is_some_and(|s| matches!(s.host, At::Fixed(h) if h.eq_ignore_ascii_case(server))));
    let p = form.reauth_address.as_deref().and_then(of_address).or_else(by_server)?;
    if p.kind == Is::Google {
        return Some(("Google", Some(inbox_api::GOOGLE_APP_PASSWORDS)));
    }
    (p.password == Password::AppPassword).then_some((p.name, p.app_password_url))
}

/// An IMAP account's server turned its password down: the new one, and nothing else.
fn password_form<S: Host>(k: &Kit, accounts: &Accounts, body: El) -> El {
    let i = theme::ink(k.dark);
    let f = &accounts.form;
    let mut body = body;
    if let Some(address) = f.reauth_address.as_ref().filter(|a| f.reauth.as_ref() != Some(*a)) {
        body = body.child(row().key("password-address").w_full().px(24.0).pt(8.0).pb(8.0).child(text(address.clone()).font(ty::CONTROL).color(i.muted).truncate()));
    }
    // The provider takes an app password: said, with its page, as when the account was added.
    let app = app_password_of(f);
    if let Some((name, page)) = app {
        body = body.child(sentence_row(k, "app-password", crate::words::app_password_from(name, false), false));
        if let Some(url) = page {
            body = body.children(links("app-links", vec![link::<S>(k, "app-password-page", crate::words::MAKE_APP_PASSWORD, Action::OpenConsole(url.to_owned()))])).child(el().h(6.0).a11y_hidden());
        }
    }
    let label = if app.is_some() { "App password" } else { "Password" };
    let body = body.child(field::<S>(k, f, "password", label, &f.password, Field::Password, true, Action::SetPassword, None));
    let mut foot = Vec::new();
    if let Some(words) = problem(f, true) {
        foot.push(sentence_row(k, "form-status", words, true));
    }
    foot.push(primary::<S>(k, "set-password", if f.busy() { crate::words::CHECKING } else { "Sign in" }, !f.busy(), Action::SetPassword));
    step(accounts, body, foot)
}

/// The password, and Continue, which connects with it and adds the account. The server settings
/// follow from the address and stay folded; they open when they couldn't be found, when asked, or
/// when a problem names one of them.
fn imap_form<S: Host>(k: &Kit, accounts: &Accounts, body: El) -> El {
    let f = &accounts.form;
    let known = f.known();
    let server_problem = matches!(f.status, Status::Incomplete(Field::Server | Field::Port | Field::Username | Field::OutServer | Field::OutPort | Field::Name, _))
        || names(f.status) == Some(Field::OutServer)
        || (!known && matches!(f.status, Status::Failed(Fault::ServerRefused | Fault::Certificate)));
    let silent = !known && matches!(f.status, Status::Failed(Fault::Provider(ref p)) if crate::words::server_problem(p.reason, "", None).is_some());
    let open = f.show_server || server_problem || silent;
    let mut body = body.child(address_line::<S>(k, f));
    // IMAP turned on first where the provider keeps it off: the one thing to do before the password.
    let record = f.look.as_ref().and_then(|l| inbox_api::providers::by_id(&l.id).map(|p| (l, p)));
    if let Some((l, page)) = record.and_then(|(l, p)| p.enable_imap.map(|page| (l, page))) {
        body = body.child(sentence_row(k, "enable-imap", crate::words::fill(crate::words::ENABLE_IMAP_FIRST, &[("name", &l.name)]), false));
        if let Some(url) = page {
            body = body.children(links("enable-imap-links", vec![link::<S>(k, "enable-imap-page", crate::words::TURN_ON_IMAP, Action::OpenConsole(url.to_owned()))])).child(el().h(6.0).a11y_hidden());
        }
    }
    // Proton's Bridge (the engine may name it by id where the look doesn't know it yet).
    let bridge = record.map(|(_, p)| p).or_else(|| f.discovery.as_ref().and_then(|d| d.id.as_deref()).and_then(inbox_api::providers::by_id)).is_some_and(|p| p.kind == inbox_api::providers::Kind::Bridge);
    // One sentence: which password it takes, or what wasn't found.
    let app = f.app_password();
    if let Some(p) = &app {
        // Gmail or Google Workspace by an app password: why, then what making one needs.
        let google = matches!(f.discovery.as_ref().map(|d| &d.provider), Some(crate::accounts::Provider::Google));
        // Named for its provider where Crypt knows it (Google's own words name Google already).
        let named = f.look.as_ref().filter(|l| inbox_api::providers::by_id(&l.id).is_none_or(|p| p.kind != inbox_api::providers::Kind::Google));
        // Its page was opened from here: it says so, and the field beside it takes the password.
        let words = if f.app_page_opened {
            // Google's: it doesn't say the page is open (it may have been closed since).
            if google { crate::words::GOOGLE_OPENED.to_owned() } else { crate::words::app_password_opened(named.map(|l| l.name.as_str())) }
        } else {
            match named {
                Some(l) => crate::words::app_password_from(&l.name, f.two_step()),
                None => p.words.to_owned(),
            }
        };
        // Its page, where the provider publishes one.
        let page = (!p.url.is_empty()).then(|| link::<S>(k, "app-password-page", crate::words::MAKE_APP_PASSWORD, Action::AppPasswordPage));
        body = body.child(sentence_row(k, "app-password", words, false)).children(links("app-links", page.into_iter().collect()));
        // Under Google's link: what to call it there, and what comes back.
        body = body.children(google.then(|| sentence_row(k, "app-password-name", crate::words::GOOGLE_NAME_IT, false))).child(el().h(6.0).a11y_hidden());
        if google {
            // Google offers one only with 2-Step Verification on; at work or school, only where the
            // admin allows it.
            let workspace = f.discovery.as_ref().and_then(|d| d.id.as_deref()).or(f.look.as_ref().map(|l| l.id.as_str())) == Some("google-workspace");
            body = body.child(sentence_row(k, "app-password-two-step", crate::words::GOOGLE_TWO_STEP, false)).children(workspace.then(|| sentence_row(k, "app-password-admin", crate::words::WORKSPACE_ADMIN, false)));
        }
    }
    // What wasn't found, or the provider's note on the fields it leaves to the person.
    if let Some(note) = f.by_password().and_then(|d| d.note.clone()) {
        // Discovery gave up after about two seconds, not found nothing: a slow network, so it
        // can be looked up again.
        let timed_out = note.ends_with("fill in its server below.");
        body = body.child(sentence_row(k, "form-note", note, false));
        if timed_out && !f.busy() {
            body = body.children(links("look-again-links", vec![button::<S>(k, "look-again", crate::words::LOOK_AGAIN, false, false, true, Action::LookAgain)]));
        }
        // Proton Mail comes only through its Bridge, part of its paid plans.
        if bridge {
            body = body.children(links("bridge-links", vec![link::<S>(k, "get-bridge", crate::words::GET_BRIDGE, Action::OpenConsole(crate::words::BRIDGE_URL.to_owned()))]));
        }
    }
    let pw_label = if bridge {
        "Bridge password"
    } else if app.is_some() && !f.two_step() {
        "App password"
    } else {
        "Password"
    };
    body = body.child(field::<S>(k, f, "password", pw_label, &f.password, Field::Password, true, Action::Add, None));
    if open {
        body = body
            .child(server_field::<S>(k, f, "server", "IMAP server", "IMAP server", &f.server, Field::Server))
            .child(security_row::<S>(k, "security", "Security", f.security, Action::SetSecurity))
            .child(server_field::<S>(k, f, "port", "Port", "Port", &f.port, Field::Port))
            .child(server_field::<S>(k, f, "username", "Username", "Username", &f.username, Field::Username))
            .child(server_field::<S>(k, f, "out-server", "SMTP server", "SMTP server", &f.out_server, Field::OutServer))
            .child(security_row::<S>(k, "out-security", "SMTP security", f.out_security, Action::SetOutSecurity))
            .child(server_field::<S>(k, f, "out-port", "Port", "SMTP port", &f.out_port, Field::OutPort))
            .child(el().h(8.0).a11y_hidden());
    }
    let mut foot = Vec::new();
    if let Some(words) = problem(f, true) {
        foot.push(sentence_row(k, "form-status", words, true));
    }
    foot.push(primary::<S>(k, "add", if f.busy() { crate::words::CHECKING } else { crate::words::CONNECT }, !f.busy(), Action::Add));
    // While it checks with the server, Cancel (2R3); else the server settings, where they were
    // worked out rather than known, and the other ways to connect.
    if f.status == Status::Testing {
        foot.extend(links("ways", vec![button::<S>(k, "cancel-check-connection", "Cancel", false, false, true, Action::CancelTest)]));
    } else {
        let server = (!open && !known && !f.busy()).then(|| button::<S>(k, "server-settings", crate::words::SERVER_SETTINGS, false, false, true, Action::ToggleServer));
        foot.extend(ways::<S>(k, accounts, server.into_iter().collect()));
    }
    step(accounts, body, foot)
}

/// Google's and Microsoft's sign-in: one button that opens the browser, then a quiet wait; where
/// the browser can't hand the sign-in back, a field takes the address it ended up on.
fn google_form<S: Host>(k: &Kit, accounts: &Accounts, body: El) -> El {
    let i = theme::ink(k.dark);
    let f = &accounts.form;
    let microsoft = f.kind == Kind::Microsoft;
    let ready = accounts.google_ready || microsoft;
    let provider = if microsoft { "Microsoft" } else { "Google" };
    let adding = f.reauth.is_none() && f.modify.is_none();
    let mut body = if adding { body.child(address_line::<S>(k, f)) } else { body.child(el().h(8.0).a11y_hidden()) };
    let waiting = |words: &str| {
        // It has the keys while it waits (the button that had them is gone): a second Return does
        // no harm.
        row().key("sign-in-waiting").w_full().px(24.0).pb(4.0).focusable(true).tab_index(-1).no_focus_ring().child(text(words.to_owned()).font(ty::UI).color(i.muted).wrap().w_full()).role("status").label(words.to_owned())
    };
    let cancel = || button::<S>(k, "cancel-sign-in", "Cancel", false, false, true, Action::CancelSignIn);
    match f.status {
        Status::Opening | Status::Browser => {
            // Google warns about Crypt's own client first: the sentence says what to choose.
            let warns = !microsoft && f.client.as_deref() == Some(crate::clients::BUILT_IN);
            let mut list = Vec::new();
            // Offline, the browser's page can't load: the step says so, and the app password
            // (the next way in) comes first.
            let offline = accounts.offline && f.status == Status::Browser;
            let app_password = (!microsoft && f.by_password().is_some() && f.reauth.is_none()).then(|| button::<S>(k, "way-app-password", crate::words::USE_APP_PASSWORD, false, false, true, Action::UsePassword));
            if offline {
                list.extend(app_password.clone());
            }
            if f.status == Status::Browser {
                list.push(button::<S>(k, "open-again", crate::words::OPEN_AGAIN, false, false, true, Action::OpenAgain));
            }
            // While it waits, an app password is the other way in.
            if !offline {
                list.extend(app_password);
            }
            // Half a minute and nothing back: the browser may be on another computer.
            if accounts.browser_late && f.status == Status::Browser && f.request.is_some() {
                list.push(button::<S>(k, "paste-instead", crate::words::PASTE_INSTEAD, false, false, true, Action::PasteInstead));
            }
            list.push(cancel());
            // Late with nothing back: the browser's page may not have loaded.
            let words = if offline {
                crate::words::YOURE_OFFLINE.to_owned()
            } else if accounts.browser_late && f.status == Status::Browser {
                crate::words::BROWSER_LATE.to_owned()
            } else {
                crate::words::waiting_for(provider, warns)
            };
            step(accounts, body.child(waiting(&words)), links("sign-in-links", list).into_iter().collect())
        }
        Status::Finishing | Status::Adding => step(accounts, body.child(waiting(crate::words::SIGNING_IN)), links("sign-in-links", (f.status == Status::Finishing).then(cancel).into_iter().collect()).into_iter().collect()),
        Status::Paste => {
            let input = TextInput::new(&f.redirect)
                .placeholder(crate::onboard::words::PASTE_FIELD)
                .label("Address from your browser")
                .width(None)
                .height(36.0)
                .text_style(ty::CONTROL)
                .on_edit(|s: &mut S| s.form_edit(Field::Redirect))
                .on_change(|s: &mut S, tx: &mut Tx| s.account(Action::Edited(Field::Redirect), tx))
                .on_submit(|s: &mut S, tx: &mut Tx| s.account(Action::SubmitRedirect, tx))
                .build(k)
                .key("account-field-redirect");
            body = body.child(sentence_row(k, "paste", crate::words::PASTE_LINE, false)).child(col().w_full().px(24.0).pb(10.0).child(input.w_full()));
            let mut foot = vec![primary::<S>(k, "continue", crate::words::CONTINUE, !f.redirect.text.trim().is_empty(), Action::SubmitRedirect)];
            foot.extend(links("sign-in-links", vec![cancel()]));
            step(accounts, body, foot)
        }
        _ => {
            // What the page will ask for, or what went wrong.
            let mut foot = Vec::new();
            match problem(f, ready) {
                Some(words) => foot.push(sentence_row(k, "form-status", words, true)),
                None if f.modify.is_some() => foot.push(sentence_row(k, "modify-line", crate::words::MODIFY_ASKS, false)),
                None if adding => foot.push(sentence_row(k, "google-line", crate::words::provider_asks(provider), false)),
                None => {}
            }
            foot.push(row().w_full().px(24.0).pb(6.0).child({
                let b = primary_button::<S>(k, "sign-in", &crate::words::continue_with(provider), Some(crate::parts::mark::sign_in_mark(microsoft, 20.0)), ready, Action::SignIn);
                // The step's one thing to do has the keys when it appears, and Return presses it:
                // the address, Return, Return is the way through (6R1).
                if ready { b.autofocus() } else { b }
            }));
            foot.extend(ways::<S>(k, accounts, fixes::<S>(k, accounts)));
            step(accounts, body, foot)
        }
    }
}

fn now_ms() -> i64 {
    inbox_core::time::since_epoch().as_millis() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parts::sidebar::tests::{full_directory, mail_with};

    /// An account that may only be read, with a folder its server won't open: its line in Settings
    /// says the folder's trouble first, and offers to try again.
    /// An outgoing server that only the Mac may name is said to be the matter, under its own field.
    #[test]
    fn an_outgoing_server_for_the_mac_alone_is_named() {
        let f = Fault::Provider(inbox_api::ProviderFailure::local(FailureKind::Permission, "smtpOnlyOnTheMac"));
        assert_eq!(names(Status::Failed(f)), Some(Field::OutServer));
        let said = crate::accounts::outgoing(f).map(|f| form_sentence(f, "smtp.example.com", None));
        assert_eq!(said.as_deref(), Some(crate::words::OUTGOING_ONLY_THERE));
    }

    #[test]
    fn a_folder_that_isnt_updating_comes_before_what_the_account_may_do() {
        let mut page = full_directory();
        // (It has no write rights as it is.)
        page.accounts[0].info.kind = "imap".into();
        page.boxes[3].refused = true;
        let mail = mail_with(page);
        let issues = account_issues(&mail, &mail.directory().accounts[0], &Accounts::default());
        let said: Vec<String> = issues.iter().map(AccountIssue::words).collect();
        assert_eq!(said, ["“Archive” isn't updating", crate::words::READ_ONLY]);
        assert!(matches!(issues[0], AccountIssue::Sync(_, false)), "it can be tried again");
    }
}
