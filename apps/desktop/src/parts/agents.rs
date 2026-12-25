//! Settings › Advanced › Agents: the person's own agents on this Mac. The setups Crypt has
//! (OpenCode, Claude Code) are copied from one row; each agent that has connected is one row, when
//! it was last used and what it may do (`crate::agents` makes the calls).

use rune::{Anim, Color, El, Tx, col, el, row, text};
use rune_kit::{Checkbox, Kit};

use super::settings::{heading, setting};
use crate::agents::{Act, Agents, CLAUDE_CODE_ID, Client, Hook, May, OPENCODE_ID, RunState, Tool};
use crate::host::Host;
use crate::mail::{Event, Mail};
use crate::parts::rows::RowState;
use crate::theme::{self, ty};
use crate::words as w;

/// A quiet text button, as the sheet's own.
/// `lead`: the agent's logo, before its name.
fn button<S: Host>(k: &Kit, key: &str, label: &str, lead: Option<El>, act: Act) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .fill(i.chip)
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(30.0)
        .px(12.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(Anim::INSTANT, Anim::INSTANT)
        .cursor(rune::Cursor::Pointer)
        .gap(8.0)
        .children(lead)
        .child(text(label.to_owned()).font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.agents_act(act.clone(), tx));
    k.interactive(b)
}

/// Where an agent's own lines start: under its name, past its logo.
const INSET: f32 = 24.0 + 28.0 + 12.0;

/// One agent that has connected: its name and when it was last used, then what it may do, both
/// boxes on one line under the name ("Can send mail", "Can change setup": what the choice allows, said whole).
fn agent<S: Host>(k: &Kit, mail: &Mail, agents: &Agents, client: &Client) -> El {
    let i = theme::ink(k.dark);
    let key = format!("agent-{}", client.id);
    let name = client.name.clone();
    let used = client.seen_ms.map(|ms| w::last_used(&mail.clock().list_date(ms)));
    let words = col().grow(1.0).min_w(0.0).gap(1.0).child(text(name.clone()).font(ty::CONTROL).color(i.text).truncate()).children(used.map(|u| text(u).font(ty::META).color(i.muted).truncate()));
    // Its logo, on the first line as an account's is.
    let mark = super::mark::on_first_line(super::mark::agent_mark(k, &client.id, &name, 28.0), 28.0, ty::CONTROL.line_height).a11y_hidden();
    let who = row().grow(1.0).min_w(160.0).gap(12.0).center_y().child(mark).child(words);
    let mut may_do = row().w_full().min_h(32.0).pl(INSET).pr(24.0).gap(20.0).center_y().flex_wrap();
    for (may, label, part) in [(May::Send, w::CAN_SEND, "send"), (May::Manage, w::CAN_MANAGE, "manage")] {
        let (id, on) = (client.id.clone(), agents.may(client, may));
        let b = Checkbox::new(on)
            .on_toggle_tx(move |s: &mut S, tx: &mut Tx| s.agents_act(Act::Set(id.clone(), may, !on), tx))
            .build(&theme::box_kit(k))
            .key(format!("{key}-{part}"))
            .label(format!("{label}, {name}"))
            .cursor(rune::Cursor::Pointer)
            .child(text(label).font(ty::UI).color(i.text).a11y_hidden());
        may_do = may_do.child(b);
    }
    col().key(key).role("group").label(name).w_full().pt(6.0).child(row().w_full().min_h(44.0).px(24.0).center_y().child(who)).child(may_do)
}

/// One checkbox of an agent's mail access.
fn check<S: Host>(k: &Kit, key: String, label: &str, said: String, on: bool, act: Option<Act>) -> El {
    let i = theme::ink(k.dark);
    Checkbox::new(on)
        .on_toggle_tx(move |s: &mut S, tx: &mut Tx| {
            // The last one checked stays: there is nothing to press it into.
            if let Some(act) = act.clone() {
                s.agents_act(act, tx);
            }
        })
        .build(&theme::box_kit(k))
        .key(key)
        .label(said)
        .cursor(rune::Cursor::Pointer)
        .child(text(label.to_owned()).font(ty::UI).color(i.text).a11y_hidden())
}

/// Which mail one agent may see and change, under its row: a line saying it (a button that opens
/// it), then, open, the accounts and the inbox splits as boxes. All are checked while nothing is
/// kept from it; unchecking one keeps that account's or split's mail from the agent at once.
fn access<S: Host>(k: &Kit, mail: &Mail, agents: &Agents, client: &Client) -> El {
    use inbox_core::scope::Scope;
    let i = theme::ink(k.dark);
    let key = format!("agent-{}-access", client.id);
    let scope = agents.scope(client);
    let open = agents.access.as_deref() == Some(client.id.as_str());
    let summary = if scope.is_open() { w::ALL_MAIL.to_owned() } else { scope.summary() };
    // What's chosen keeps to its own column beside its name, on as many lines as it takes.
    let line = |key: String, label: &str, control: El| {
        let name = row().w(INSET + 96.0).min_h(28.0).pl(INSET).center_y().child(text(label.to_owned()).font(ty::UI).color(i.muted).a11y_hidden());
        row().key(key).w_full().min_h(36.0).py(4.0).pr(24.0).gap(8.0).items_start().child(name).child(row().grow(1.0).shrink().min_w(0.0).min_h(28.0).center_y().child(control))
    };
    let toggle = button::<S>(k, &format!("{key}-toggle"), &summary, None, Act::Access(client.id.clone())).label(format!("{}, {}, {summary}", w::MAIL_ACCESS, client.name));
    let mut c = col().key(key.clone()).w_full().child(line(format!("{key}-line"), w::MAIL_ACCESS, toggle));
    if !open {
        return c;
    }
    let set = |scope: Scope| Act::Scope(client.id.clone(), scope);
    // The accounts there are, each by its name (its address when two share one).
    let accounts = &mail.directory().accounts;
    let all: Vec<String> = accounts.iter().map(|a| a.info.id.clone()).collect();
    let mut boxes = row().w_full().gap(16.0).center_y().flex_wrap().role("group").label(w::ACCESS_ACCOUNTS);
    for a in accounts {
        let shared = accounts.iter().filter(|x| x.info.name.trim().eq_ignore_ascii_case(a.info.name.trim())).count() > 1;
        let name = if shared { a.info.address.clone().unwrap_or_else(|| a.info.name.clone()) } else { a.info.name.clone() };
        let on = scope.allows_account(&a.info.id);
        let act = Scope::toggled(scope.allowed_accounts.as_ref(), &all, &a.info.id).map(|allowed| set(Scope { allowed_accounts: allowed, ..scope.clone() }));
        boxes = boxes.child(check::<S>(k, format!("{key}-account-{}", a.info.id), &name, format!("{name}, {}", client.name), on, act));
    }
    // Nothing to choose between while no account is here.
    if !accounts.is_empty() {
        c = c.child(line(format!("{key}-accounts"), w::ACCESS_ACCOUNTS, boxes));
    }
    let splits: Vec<String> = inbox_core::hooks::SPLITS.iter().map(|s| (*s).to_owned()).collect();
    let mut boxes = row().w_full().gap(16.0).center_y().flex_wrap().role("group").label(w::ACCESS_SPLITS);
    for (id, name) in [("important", w::SPLIT_IMPORTANT), ("feed", w::SPLIT_FEED), ("other", w::SPLIT_OTHER)] {
        let on = scope.allowed_splits.as_ref().is_none_or(|allowed| allowed.iter().any(|s| s == id));
        let act = Scope::toggled(scope.allowed_splits.as_ref(), &splits, id).map(|allowed| set(Scope { allowed_splits: allowed, ..scope.clone() }));
        boxes = boxes.child(check::<S>(k, format!("{key}-split-{id}"), name, format!("{name}, {}", client.name), on, act));
    }
    c = c.child(line(format!("{key}-splits"), w::ACCESS_SPLITS, boxes));
    let note = |key: String, words: &str| row().key(key).w_full().pr(24.0).pb(4.0).child(text(words.to_owned()).font(ty::META).color(i.muted).pl(INSET).wrap().shrink());
    if scope.allowed_splits.is_some() {
        c = c.child(note(format!("{key}-splits-note"), w::ACCESS_SPLITS_NOTE));
    }
    if !scope.blocked_senders.is_empty() || !scope.exclude_queries.is_empty() {
        c = c.child(note(format!("{key}-hidden-note"), w::ACCESS_HIDDEN_NOTE));
    }
    if !scope.is_open() {
        c = c.child(row().key(format!("{key}-reset-line")).w_full().min_h(36.0).pr(24.0).center_y().child(el().w(INSET)).child(button::<S>(k, &format!("{key}-reset"), w::ACCESS_RESET, None, set(Scope::default())).label(format!("{}, {}", w::ACCESS_RESET, client.name))));
    }
    c
}

/// "Copy a prompt for your agent": what to paste into OpenCode, Claude Code or Codex so it sets
/// Crypt up itself (`inbox_core::agent_prompts`). Each row copies one; nothing here runs anything.
fn prompts<S: Host>(k: &Kit, agents: &Agents) -> El {
    let i = theme::ink(k.dark);
    let mut c = col().key("agents-prompts").w_full();
    c = c.child(row().key("agents-prompts-heading").w_full().px(24.0).pt(12.0).pb(2.0).child(text(w::PROMPTS_HEADING).font(ty::META).color(i.muted).role("heading")));
    c = c.child(row().key("agents-prompts-note").w_full().px(24.0).pb(4.0).child(text(w::PROMPTS_NOTE).font(ty::UI).color(i.muted).wrap().shrink()));
    for prompt in inbox_core::agent_prompts::PROMPTS {
        let copied = agents.copied_prompt(prompt.id);
        let words = col().grow(1.0).min_w(0.0).gap(1.0).child(text(prompt.title).font(ty::CONTROL).color(i.text).wrap().a11y_hidden()).child(text(prompt.about).font(ty::META).color(i.muted).wrap().a11y_hidden());
        let copy = button::<S>(k, &format!("agents-prompt-{}-copy", prompt.id), if copied { w::COPIED } else { w::COPY_PROMPT }, None, Act::CopyPrompt(prompt.id)).label(format!("{}, {}", if copied { w::COPIED } else { w::COPY_PROMPT }, prompt.title)).help(prompt.about);
        c = c.child(row().key(format!("agents-prompt-{}", prompt.id)).w_full().min_h(52.0).px(24.0).py(4.0).gap(16.0).center_y().child(words).child(copy));
    }
    c
}

/// Settings › Advanced › Agents: what agents on this Mac may do, the two setups Crypt has on one
/// row, then each agent that has connected with its two choices and its mail access, the prompts
/// to copy for an agent, and the hooks.
pub fn section<S: Host>(k: &Kit, mail: &Mail, agents: &Agents) -> El {
    let i = theme::ink(k.dark);
    let mut c = col().key("agents-section").w_full();
    c = c.child(heading(k, "agents-heading", w::AGENTS));
    c = c.child(row().key("agents-note").w_full().min_h(22.0).px(24.0).pb(4.0).child(text(w::AGENTS_NOTE).font(ty::UI).color(i.muted).wrap().shrink()));
    // The two with a setup, side by side: the command each needs, copied.
    let mut setups = row().key("agents-setups").gap(4.0).center_y();
    for (id, name, tool) in [(OPENCODE_ID, w::OPENCODE, Tool::OpenCode), (CLAUDE_CODE_ID, w::CLAUDE_CODE, Tool::ClaudeCode)] {
        let copied = agents.copied(tool);
        setups = setups.child(button::<S>(k, &format!("agent-{id}-copy"), if copied { w::COPIED } else { name }, Some(super::mark::agent_logo(k, id, 16.0)), Act::Copy(tool)).label(format!("{}, {name}", if copied { w::COPIED } else { w::COPY_SETUP })));
    }
    c = c.child(setting(k, "agents-setup", w::COPY_SETUP, setups));
    let clients = agents.clients.as_deref().unwrap_or_default();
    // OpenCode and Claude Code first, then any other, as they connected.
    let order = |c: &&Client| match c.id.as_str() {
        OPENCODE_ID => 0,
        CLAUDE_CODE_ID => 1,
        _ => 2,
    };
    let mut sorted: Vec<&Client> = clients.iter().collect();
    sorted.sort_by_key(order);
    for client in sorted {
        c = c.child(agent::<S>(k, mail, agents, client));
        c = c.child(access::<S>(k, mail, agents, client));
    }
    c = c.child(prompts::<S>(k, agents));
    c = c.children(hooks(k, mail, agents));
    if let Some(p) = &agents.problem {
        c = c.child(row().key("agents-problem").w_full().min_h(30.0).px(24.0).pb(6.0).center_y().child(text(p.clone()).font(ty::UI).color(k.c.danger.fg).role("alert").wrap().shrink()));
    }
    c
}

/// How a hook's last run went, in one line, and whether it's a problem.
fn last_run(mail: &Mail, hook: &Hook) -> (String, bool) {
    if hook.off {
        return (w::HOOK_OFF.to_owned(), false);
    }
    let Some(run) = &hook.last else { return (w::HOOK_NOT_RUN.to_owned(), false) };
    let time = run.at_ms().map(|ms| mail.clock().list_date(ms)).unwrap_or_default();
    let result = run.result.as_deref().unwrap_or_default();
    let line = match run.state {
        RunState::Done => w::hook_ran(&time),
        RunState::Running => w::HOOK_RUNNING.to_owned(),
        RunState::Retrying => w::hook_retrying(result),
        RunState::Waiting | RunState::Other => result.to_owned(),
        RunState::Unsure => w::hook_unsure(&time),
        RunState::Failed => w::hook_failed(&time, result),
    };
    // A part that wasn't given leaves no stray separator behind.
    (line.trim_end_matches(" · ").trim_end().to_owned(), run.state == RunState::Failed)
}

/// "Hooks": each hook with how its last run went, or why hooks.json can't be used.
/// Nothing at all while there are neither. Agents and the file change them; nothing here does.
fn hooks(k: &Kit, mail: &Mail, agents: &Agents) -> Option<El> {
    if agents.hooks.is_empty() && agents.hooks_problem.is_none() {
        return None;
    }
    let i = theme::ink(k.dark);
    let mut c = col().key("agents-hooks").w_full();
    c = c.child(row().key("agents-hooks-heading").w_full().px(24.0).pt(12.0).pb(2.0).child(text(w::HOOKS_HEADING).font(ty::META).color(i.muted).role("heading")));
    if let Some(p) = &agents.hooks_problem {
        return Some(c.child(row().key("agents-hooks-problem").w_full().min_h(30.0).px(24.0).pb(6.0).center_y().child(text(p.clone()).font(ty::UI).color(k.c.danger.fg).wrap().shrink())));
    }
    let mut list = col().key("agents-hook-list").w_full().role("list");
    for (n, hook) in agents.hooks.iter().enumerate() {
        let (line, problem) = last_run(mail, hook);
        let who = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(1.0)
            .child(text(hook.name.clone()).font(ty::CONTROL).color(i.text).truncate().a11y_hidden())
            .children((!line.is_empty()).then(|| text(line.clone()).font(ty::META).color(if problem { k.c.danger.fg } else { i.muted }).truncate().a11y_hidden()));
        let label = if line.is_empty() { hook.name.clone() } else { format!("{}, {line}", hook.name) };
        list = list.child(row().key(format!("agents-hook-{n}")).role("listitem").label(label).w_full().min_h(48.0).px(24.0).center_y().child(who));
    }
    Some(c.child(list))
}

/// Contributed commands shown under the pointer on a row (contributed.rs), the first two: their
/// short words in Done and Remind me's size, radius, hover fill, tooltip and key hint. Each acts
/// on its row (alone, while others are picked), as Done does. None where there are none.
pub fn hover_buttons<S: Host>(k: &Kit, mail: &Mail, key: &inbox_api::Key) -> Option<El> {
    let entries = crate::contributed::hovering(mail);
    if entries.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let mut r = row().key("quick-more").center_y();
    for e in entries {
        let words = e.hover.clone().unwrap_or_default().into_owned();
        let name = e.name.clone().into_owned();
        let (target, id) = (key.clone(), e.id.clone().into_owned());
        let mut b = row()
            .key(format!("quick-{id}"))
            .role("button")
            // Its words show; the tooltip adds its name where that differs, and its keys.
            .label(name.clone())
            .help(crate::parts::tooltip::unless_touch(crate::parts::tooltip::with_keys(if name == words { "" } else { &name }, e.key.as_ref().map(crate::keys::keycaps).unwrap_or_default())))
            .h(28.0)
            .px(8.0)
            .center()
            .radius(7.0)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(words).font(ty::META).color(i.muted).a11y_hidden());
        if let Some(hotkey) = e.key {
            b = b.shortcut_hint(crate::keys::label(&hotkey));
        }
        let b = b.on_press_tx(move |s: &mut S, tx: &mut Tx| {
            let inner = Box::new(Event::Contributed(id.clone()));
            let event = if s.mail().picking() { Event::Alone(target.clone(), inner) } else { Event::Bound(target.clone(), inner) };
            s.send(event, tx);
        });
        r = r.child(k.interactive(b));
    }
    Some(r)
}

/// `more` before Done and Remind me (`quick`), on the row's own colour, so the words under them
/// don't show through; a short fade at its start, as the preview's own end fades. It sits over
/// the row's end as Done and Remind me do: nothing on the row moves.
pub fn beside(k: &Kit, more: Option<El>, quick: El, state: RowState) -> El {
    let Some(more) = more else { return quick };
    let i = theme::ink(k.dark);
    let fill = match state {
        RowState::Rest => Color::TRANSPARENT,
        RowState::Selected => i.hover,
        RowState::Focused => i.selected,
    };
    let right = std::f32::consts::FRAC_PI_2;
    let fade = el().w(24.0).h_full().linear_gradient(right, [(0.0, i.page.alpha(0.0)), (1.0, i.page)]).child(el().w_full().h_full().linear_gradient(right, [(0.0, fill.alpha(0.0)), (1.0, fill)]));
    let buttons = row().h_full().center_y().fill(fill).child(more).child(quick);
    row().key("quick-all").h_full().center_y().child(fade).child(row().h_full().fill(i.page).child(buttons))
}
