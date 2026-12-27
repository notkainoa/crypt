//! Settings itself: one short list, each line saying how things are now, and behind each line one
//! calm page. What few people need is under More. The search on the first page answers with the
//! setting itself (`finder.rs`, `words.rs`).
//!
//! Every setting is drawn in one place, [`item`], by its id: a page lists ids, and a search
//! result is the same row with where it lives under its name.

use std::cell::RefCell;

use super::words::SETTINGS;
use super::*;
use crate::accounts::Action;
use inbox_mac::{LoginItem, Permission};

/// A page of Settings. An account's own page and Your other devices lie over these
/// (`Accounts::detail`, `Remote::page`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Front,
    Accounts,
    Notifications,
    /// Who sorts the mail, the AI that helps, and the person's rules.
    Sorting,
    ChooseAi,
    OtherAi,
    AiAccounts,
    AboutYou,
    AiMore,
    Rules,
    Inbox,
    Writing,
    Signatures,
    Snippets,
    Look,
    Colors,
    /// The person's phones (`parts::phone`).
    Phone,
    More,
    Keys,
    Pictures,
    Blocked,
    Opening,
    Agents,
    Clients,
    About,
}

impl Section {
    pub fn title(self) -> &'static str {
        match self {
            Section::Front => "Settings",
            Section::Accounts => "Accounts",
            Section::Notifications => "Notifications",
            Section::Sorting => "Sorting and AI",
            Section::ChooseAi => "Choose an AI",
            Section::OtherAi => "Another AI",
            Section::AiAccounts => "Accounts the AI may read",
            Section::AboutYou => "What the AI knows about you",
            Section::AiMore => "More about AI",
            Section::Rules => "Your own rules",
            Section::Inbox => "Inbox",
            Section::Writing => "Writing",
            Section::Signatures => "Signatures",
            Section::Snippets => crate::words::SNIPPETS,
            Section::Look => "Look",
            Section::Colors => "Colors",
            Section::Phone => "Your iPhone",
            Section::More => "More",
            Section::Keys => "Keyboard shortcuts",
            Section::Pictures => "Pictures and privacy",
            Section::Blocked => "Blocked senders",
            Section::Opening => "Opening Aplos",
            Section::Agents => "AI tools that use your mail",
            Section::Clients => "Your own Google or Microsoft app",
            Section::About => "About and help",
        }
    }

    /// The page Back goes to; none on the first.
    pub fn parent(self) -> Option<Section> {
        match self {
            Section::Front => None,
            Section::ChooseAi | Section::AiAccounts | Section::AboutYou | Section::AiMore | Section::Rules => Some(Section::Sorting),
            Section::OtherAi => Some(Section::ChooseAi),
            Section::Signatures | Section::Snippets => Some(Section::Writing),
            Section::Colors => Some(Section::Look),
            Section::Keys | Section::Pictures | Section::Blocked | Section::Opening | Section::Agents | Section::Clients | Section::About => Some(Section::More),
            _ => Some(Section::Front),
        }
    }

    /// Pages that show what the engine says of the AI, asked for as they open.
    pub fn is_ai(self) -> bool {
        self == Section::Sorting || self.parent() == Some(Section::Sorting) || self == Section::OtherAi
    }

    /// The line that opens it, for the keyboard to come back to.
    pub fn line_key(self) -> String {
        match self {
            Section::ChooseAi => "ai-provider".to_owned(),
            Section::OtherAi => "ai-pick-other".to_owned(),
            Section::AiAccounts => "ai-accounts".to_owned(),
            Section::AboutYou => "ai-personal-context-row".to_owned(),
            Section::Rules => crate::mail::rules::SECTION.to_owned(),
            Section::Signatures => "signatures-page".to_owned(),
            Section::Snippets => "snippets-heading".to_owned(),
            Section::Colors => "theme".to_owned(),
            Section::Keys => "keymap-preset".to_owned(),
            Section::Blocked => "blocked-heading".to_owned(),
            Section::Agents => "agents-heading".to_owned(),
            Section::Clients => "clients-heading".to_owned(),
            _ => format!("settings-line-{self:?}").to_lowercase(),
        }
    }
}

/// Where a setting lives, and its row's key there. Keys are what the rest of the app opens
/// Settings at (`Event::OpenSettingsAt`).
fn place(id: &str) -> (Section, &'static str) {
    use Section as S;
    match id {
        "accounts" => (S::Accounts, "accounts-section"),
        "add-account" => (S::Accounts, "add-account"),
        "account-name" | "check-mail" | "folders" | "remove-account" => (S::Accounts, "account-list"),
        "addresses" => (S::Accounts, "signatures"),
        "signatures" => (S::Signatures, "signatures-page"),
        "snippets" => (S::Snippets, "snippets-heading"),
        "notify" => (S::Notifications, "notify"),
        "code-card" => (S::Notifications, "code-card"),
        "quiet-hours" => (S::Notifications, "quiet-hours"),
        "badge" => (S::Notifications, "badge"),
        "ai" => (S::ChooseAi, "ai-provider"),
        "ai-sort" => (S::Sorting, "ai-auto-triage"),
        "ai-accounts" => (S::AiAccounts, "ai-accounts"),
        "about-you" => (S::AboutYou, "ai-personal-context-row"),
        "ai-limit" => (S::AiMore, "ai-usage-meter"),
        "ai-models" => (S::AiMore, "ai-models"),
        "ai-thinking" => (S::AiMore, "ai-triage-reasoning"),
        "sort-again" => (S::AiMore, "ai-catchup"),
        "how-far" => (S::AiMore, "ai-catchup-scope"),
        "rules" => (S::Rules, crate::mail::rules::SECTION),
        "cold-sales" => (S::Rules, "rule-template-cold-sales"),
        "inbox-layout" => (S::Inbox, "bundles"),
        "expired-codes" => (S::Inbox, "auto-archive-signin"),
        "codes-done" => (S::Inbox, "codes-done"),
        "morning-brief" => (S::Inbox, "morning-brief"),
        "fold-senders" => (S::Inbox, "fold-senders"),
        "row-summaries" => (S::Inbox, "ai-row-summaries"),
        "row-buttons" => (S::Inbox, "ai-row-actions"),
        "long-emails" => (S::Inbox, "ai-read-mode"),
        "mode" => (S::Look, "mode"),
        "colors" => (S::Colors, "theme"),
        "text-size" => (S::Look, "text-size"),
        "mail-opens" => (S::Look, "view-layout-setting"),
        "folder-list" => (S::Look, "sidebar-setting"),
        "row-lines" => (S::Look, "row-lines"),
        "list-dividers" => (S::Look, "list-dividers"),
        "less-motion" => (S::Look, "reduce-motion"),
        "reset-look" => (S::Look, "reset-appearance"),
        "shortcuts" => (S::Keys, "keymap-preset"),
        "load-pictures" => (S::Pictures, "auto-images"),
        "picture-senders" => (S::Pictures, "images-exceptions"),
        "contact-photos" => (S::Pictures, "contact-pictures"),
        "online-photos" => (S::Pictures, "gravatar"),
        "blocked" => (S::Blocked, "blocked-heading"),
        "open-at-login" => (S::Opening, "login"),
        "keep-running" => (S::Opening, "keep-running"),
        "email-links" => (S::Opening, "mail-links"),
        "phone" => (S::Phone, "settings-phone"),
        "devices" => (S::More, "remote-open"),
        "agents" => (S::Agents, "agents-heading"),
        "sign-in-app" => (S::Clients, "clients-heading"),
        "updates" => (S::About, "updates"),
        "report" => (S::About, "report-issue"),
        _ => (S::Front, ""),
    }
}

/// The page that has what `Event::OpenSettingsAt(key)` names: a setting's row, or one of the names
/// the app has for a part of Settings.
pub fn section_for_key(key: &str) -> Section {
    use Section as S;
    if let Some((section, _)) = SETTINGS.iter().map(|s| place(s.0)).find(|p| p.1 == key) {
        return section;
    }
    let starts = |all: &[&str]| all.iter().any(|p| key.starts_with(p));
    match key {
        "mac-heading" => S::Notifications,
        "appearance-heading" | "look" => S::Look,
        "accent" => S::Colors,
        "inbox-heading" => S::Inbox,
        "images" | "images-heading" | "pictures" | "pictures-heading" => S::Pictures,
        "keyboard" | "keyboard-heading" | "reset-keybindings" => S::Keys,
        "advanced" => S::More,
        "ai" | "ai-heading" => S::Sorting,
        "ai-pick-other" => S::OtherAi,
        "settings-writing" => S::Writing,
        "ai-learned-rules" => S::Rules,
        "snippets" => S::Snippets,
        "blocked" => S::Blocked,
        _ if starts(&["opencode", "ai-key", "ai-provider", "ai-base-url", "ai-ollama"]) => S::ChooseAi,
        _ if starts(&["ai-personal"]) => S::AboutYou,
        _ if starts(&["ai-account"]) => S::AiAccounts,
        _ if starts(&["ai-models", "ai-triage", "ai-chat", "ai-custom", "ai-usage", "ai-token", "ai-catchup", "ai-retriage"]) => S::AiMore,
        _ if starts(&["ai-"]) => S::Sorting,
        _ if starts(&["agent"]) => S::Agents,
        _ if starts(&["client", "ms-client"]) => S::Clients,
        _ if starts(&["account"]) => S::Accounts,
        _ if starts(&["rule"]) => S::Rules,
        _ if starts(&["snippet-"]) => S::Snippets,
        _ if starts(&["theme"]) => S::Colors,
        _ if starts(&["quiet-hours"]) => S::Notifications,
        _ if starts(&["unfolded-"]) => S::Inbox,
        _ if starts(&["trusted-"]) => S::Pictures,
        _ if starts(&["blocked-"]) => S::Blocked,
        _ if starts(&["keybind", "keymap"]) => S::Keys,
        _ => S::Front,
    }
}

/// Every setting: its id, its name, its page and its row there.
#[cfg(test)]
pub fn places() -> impl Iterator<Item = (&'static str, &'static str, Section, &'static str)> {
    SETTINGS.iter().map(|s| (s.0, s.1, place(s.0).0, place(s.0).1))
}

/// Settings that depend on the computer, or on having an account of one's own.
#[cfg(test)]
pub fn not_everywhere(id: &str) -> bool {
    ["badge", "notify", "code-card", "quiet-hours", "keep-running", "contact-photos", "open-at-login", "email-links", "phone", "devices", "agents", "account-name", "check-mail", "folders", "remove-account", "addresses", "signatures", "ai-limit", "ai-models", "ai-thinking", "ai-accounts", "about-you", "ai-sort", "reset-look", "cold-sales", "updates"].contains(&id)
}

fn title(id: &str) -> &'static str {
    SETTINGS.iter().find(|s| s.0 == id).map_or("", |s| s.1)
}

fn path(section: Section) -> String {
    match section.parent() {
        None | Some(Section::Front) => section.title().to_owned(),
        Some(up) => format!("{} › {}", up.title(), section.title()),
    }
}

// ---------------------------------------------------------------------------------------------
// Going places

#[derive(Clone)]
enum Go {
    To(Section),
    /// An account's own page.
    Account(String),
    /// The addresses it sends from, on the page of the account most is sent from.
    Addresses,
    Devices,
}

fn go<S: AiSettingsHost>(s: &mut S, to: &Go, tx: &mut Tx) {
    mark_section(None);
    match to {
        Go::To(section) => s.set_settings_section(*section),
        Go::Account(id) => {
            s.set_settings_section(Section::Accounts);
            s.account(Action::OpenDetail(id.clone()), tx);
        }
        Go::Addresses => s.send(Event::OpenSettingsAt("signatures"), tx),
        Go::Devices => {
            s.set_settings_section(Section::More);
            s.remote_act(crate::remote::Act::Open, tx);
        }
    }
    tx.focus_when_shown("settings-back", false);
}

// ---------------------------------------------------------------------------------------------
// What the pages are drawn from

struct Ctx<'a> {
    k: &'a Kit,
    mail: &'a Mail,
    accounts: &'a Accounts,
    mac: &'a MacState,
    composer: &'a crate::compose::Composer,
    remote: &'a crate::remote::Remote,
    phone: &'a crate::phone::Phone,
    servers: &'a crate::servers::Servers,
    agents: &'a crate::agents::Agents,
    /// The width of a card.
    w: f32,
    /// Drawn where something needs them (`ai_parts` reads a lot).
    ai: RefCell<Option<AiParts>>,
}

impl Ctx<'_> {
    fn ai<S: AiSettingsHost, T>(&self, take: impl FnOnce(&mut AiParts) -> T) -> T {
        let mut ai = self.ai.borrow_mut();
        take(ai.get_or_insert_with(|| ai_parts::<S>(self.k, self.mail, self.w)))
    }
}

/// The AI that can be asked now; none while it is off, has no key, or isn't connected.
pub(crate) fn ai_in_use(mail: &Mail) -> Option<AiProviderId> {
    mail.ai_in_use()
}

/// The settings are another Mac's, whose mail is in this window (or, in a browser, the Mac's it is a page
/// of). That Mac says itself who gets the mail, and what of it; only sorting and its accounts change from here.
fn another_macs(mail: &Mail) -> Option<&inbox_api::AiConfigView> {
    mail.ai.config.as_ref().filter(|c| c.phone_may_change)
}
/// Where the mail is sorted.
const THERE: &str = that_mac!();
fn sorted_on(mail: &Mail) -> &'static str {
    if another_macs(mail).is_some() { THERE } else { mac!() }
}
/// Whether sorting can be turned on from here: another Mac takes that only while its AI can sort.
pub(super) fn may_turn_on(mail: &Mail) -> bool {
    another_macs(mail).is_none_or(|c| c.ready == Some(true))
}
/// Whether an account can be let in from here: another Mac takes that for what its AI does, and one that
/// may not sort still writes.
pub(super) fn may_turn_on_account(mail: &Mail) -> bool {
    may_turn_on(mail) || another_macs(mail).is_some_and(|c| !c.provider.sorts_mail() && c.writes == Some(true))
}
/// A change to sorting as whoever keeps the settings takes it: another Mac's with who gets the mail, as it
/// is said here, and what is new it knows itself.
pub(super) fn for_whom(mail: &Mail, patch: AiConfigPatch) -> AiConfigPatch {
    match another_macs(mail) {
        Some(c) => AiConfigPatch { from_now: false, shown_company: patch.turns_on().then(|| c.reads().shown().to_owned()), ..patch },
        None => patch,
    }
}

/// OpenCode is connected and isn't the chosen AI: it writes when asked. The engine sorts with the chosen
/// one alone, so nothing here may say that OpenCode does, nor offer a switch that waits for the other.
fn drafts_only(mail: &Mail) -> bool {
    ai_in_use(mail) == Some(AiProviderId::OpenCode) && mail.ai.config.as_ref().is_some_and(|c| c.provider != AiProviderId::OpenCode)
}

/// The chosen AI may not sort mail (Apple Intelligence, for now), whether or not it can be asked at the
/// moment: nothing here offers that it does.
fn sorts_never(mail: &Mail) -> bool {
    mail.ai.config.as_ref().is_some_and(|c| !c.off && !c.provider.sorts_mail())
}

/// How many accounts the AI may not read, of how many there are.
fn left_out(mail: &Mail) -> (usize, usize) {
    let all = &mail.directory().accounts;
    (mail.ai.config.as_ref().map_or(0, |c| all.iter().filter(|a| c.disabled_accounts.contains(&a.info.id)).count()), all.len())
}

fn all_left_out(mail: &Mail) -> bool {
    let (out, all) = left_out(mail);
    all > 0 && out == all
}

fn sorts_by_itself(mail: &Mail) -> bool {
    ai_in_use(mail).is_some() && may_turn_on(mail) && mail.ai.sorts_new_mail() && !drafts_only(mail) && !sorts_never(mail) && !all_left_out(mail)
}

/// How people know it.
fn ai_name(p: AiProviderId) -> &'static str {
    match p {
        AiProviderId::Anthropic => "Claude",
        AiProviderId::OpenAi => "ChatGPT",
        AiProviderId::Ollama => "Ollama",
        AiProviderId::AppleIntelligence => "Apple Intelligence",
        p => p.label(),
    }
}

/// Who gets what `p` reads; none for one that runs here.
fn sent_to(mail: &Mail, p: AiProviderId) -> Option<String> {
    match &mail.ai.config {
        Some(c) if c.provider == p => c.sent_to(),
        _ => Some(p.label().to_owned()),
    }
}

/// All that goes to the chosen AI while it sorts by itself (`AiConfigView::sorting_sends`).
pub(crate) fn sorting_sends(mail: &Mail) -> String {
    let Some(cfg) = &mail.ai.config else { return String::new() };
    if let Some(told) = &cfg.what_is_sent {
        return told.clone();
    }
    // One of OpenCode's that only answer set questions, as is the one it begins with before the list of
    // them has come.
    let decides = |m: &inbox_api::OpenCodeModel| cfg.triage_model.split_once('/') == Some((m.provider.as_str(), m.id.as_str()));
    let arrivals_only = cfg.provider == AiProviderId::OpenCode && (cfg.triage_model.is_empty() || mail.opencode().status.as_ref().is_some_and(|s| s.models.iter().any(decides)));
    cfg.sorting_sends(arrivals_only, mac!())
}

/// Who sorts the mail now, and what an AI gets to read: said the same everywhere.
fn who_sorts(c: &Ctx) -> (String, String) {
    let on = sorted_on(c.mail);
    let here = format!("Aplos sorts your mail on {on}.");
    let Some(p) = ai_in_use(c.mail) else {
        if let Some(cfg) = another_macs(c.mail) {
            return (here, if cfg.off { "No AI is chosen there." } else { "No AI is ready there." }.to_owned());
        }
        let tools = c.agents.clients.as_deref().is_some_and(|x| !x.is_empty());
        let none = match (&c.mail.ai.config, tools) {
            (None, _) => "",
            (_, true) => "No AI is on here. The AI tools you connected can still read your mail.",
            (_, false) => "No AI is on, so none reads your mail.",
        };
        return (here, none.to_owned());
    };
    let name = ai_name(p);
    if all_left_out(c.mail) {
        return (here, format!("{name} may not read {}.", if left_out(c.mail).1 == 1 { "your account" } else { "any of your accounts" }));
    }
    match (sorts_by_itself(c.mail), sent_to(c.mail, p)) {
        (true, _) => (format!("{name} sorts your mail."), format!("{} What you move yourself stays where you put it.", sorting_sends(c.mail))),
        _ if !p.answers_questions() => (here, format!("{name} only writes drafts when you ask for one, on {on} alone. It can't answer questions about your mail yet.")),
        (false, None) => (here, format!("{name} only helps when you ask, on {on} alone.")),
        // (More of them than the one that has the answer: which one that is, only the AI can tell.)
        (false, Some(who)) => (here, format!("{name} only helps when you ask. Then your question goes to {who}, with several emails that may answer it.")),
    }
}

fn statement(c: &Ctx) -> El {
    let i = theme::ink(c.k.dark);
    let (big, small) = who_sorts(c);
    let glyph = if sorts_by_itself(c.mail) { &icons::SPARKLE } else { &icons::TRAY };
    row()
        .key("who-sorts")
        .role("status")
        .w_full()
        .px(4.0)
        .pb(4.0)
        .gap(14.0)
        .child(row().size(40.0, 40.0).min_w(40.0).center().radius(12.0).fill(i.chip).child(icon(glyph, 19.0).color(i.text).a11y_hidden()))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text(big).font(TextStyle::new(17.0, 600.0).lh(24.0).tracking(-0.2)).color(i.text).wrap().w_full())
                .children((!small.is_empty()).then(|| text(small).font(ty::CONTROL).color(i.muted).wrap().w_full()))
                .children(paused(c.mail).map(|p| text(p).key("ai-paused").role("alert").font(ty::CONTROL).color(c.k.c.danger.fg).wrap().w_full())),
        )
}

/// Why the AI that should be sorting isn't.
fn paused(mail: &Mail) -> Option<&'static str> {
    if !sorts_by_itself(mail) {
        return None;
    }
    let progress = mail.ai.progress.as_ref().filter(|p| p.paused).and_then(|p| p.reason.as_deref());
    let reason = progress.or_else(|| mail.ai.status.as_ref().filter(|s| s.paused).and_then(|s| s.reason.as_deref()))?;
    Some(match reason {
        "budget" => "It stopped for today: it did as much as it may in a day.",
        "auth" => "It stopped: its key isn't accepted. Check the key.",
        "timeout" => "It stopped for now: it took too long to answer.",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// Rows

/// What Return and Space do on `e` too.
fn press<S: AiSettingsHost>(k: &Kit, e: El, label: &str, on: impl Fn(&mut S, &mut Tx) + Clone + 'static) -> El {
    let i = theme::ink(k.dark);
    let enter = on.clone();
    k.interactive(
        e.role("button")
            .label(label.to_owned())
            .focusable(true)
            .focus_ring(2.0, 0.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .on_press_tx(on)
            .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                let plain = !(ev.mods.cmd || ev.mods.alt || ev.mods.ctrl || ev.mods.shift);
                let go = plain && ev.key == rune::Key::Enter && !tx.key_repeat();
                if go {
                    enter(s, tx);
                }
                go
            }),
    )
}

/// `heard`: read as they are. Where a control stands beside them it says them instead.
fn words(k: &Kit, name: &str, under: Option<&str>, marked: bool, heard: bool) -> El {
    let i = theme::ink(k.dark);
    let said = |e: El| if heard { e } else { e.a11y_hidden() };
    col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(1.0)
        .child(said(text(name.to_owned()).font(if marked { weight(ty::CONTROL, 600.0) } else { ty::CONTROL }).color(if marked { i.accent } else { i.text }).wrap()))
        .children(under.map(|n| said(text(n.to_owned()).font(ty::META).color(i.muted).wrap().w_full())))
}

fn base(key: &str, tall: bool) -> El {
    row().key(key.to_owned()).w_full().min_h(if tall { 58.0 } else { 50.0 }).px(18.0).py(8.0).gap(16.0).center_y().justify_between()
}

/// A setting's row: its name, a word under it where one is needed, and its control, which is spoken
/// with both (its label names the setting).
fn line(k: &Kit, key: &str, name: &str, under: Option<&str>, control: El) -> El {
    let (words, narrow) = (words(k, name, under, is_marked(key), false), theme::frame::phone());
    let control = match under {
        Some(u) => control.description(u.to_owned()),
        None => control,
    };
    let r = base(key, under.is_some()).role("presentation").child(words).child(control);
    if narrow { r.flex_wrap() } else { r }
}

/// A row with nothing to press: how something is.
fn state_line(k: &Kit, key: &str, name: &str, under: Option<&str>, state: &str) -> El {
    base(key, under.is_some()).role("group").child(words(k, name, under, is_marked(key), true)).children((!state.is_empty()).then(|| text(state.to_owned()).font(ty::CONTROL).color(theme::ink(k.dark).muted)))
}

/// A button in the row of what it does something to: spoken with that, for "Reset" says too little.
fn act<S: AiSettingsHost>(k: &Kit, key: &str, name: &str, label: &str, on: Pick<S>) -> El {
    button::<S>(k, key, label, on).label(format!("{name}: {label}"))
}

/// A row that opens a page, with how things are there.
fn open_line<S: AiSettingsHost>(k: &Kit, key: &str, name: &str, under: Option<&str>, state: String, to: Go) -> El {
    let i = theme::ink(k.dark);
    let e = base(key, under.is_some())
        .hover(i.hover)
        .child(words(k, name, under, is_marked(key), false))
        .child(
            row()
                .gap(8.0)
                .center_y()
                .shrink()
                .min_w(0.0)
                .max_w(280.0)
                .child(text(state.clone()).font(ty::CONTROL).color(i.muted).truncate().shrink().min_w(0.0).a11y_hidden())
                .child(icon(&icons::CHEVRON_RIGHT, 12.0).color(i.faint).a11y_hidden()),
        );
    let label = if state.is_empty() { name.to_owned() } else { format!("{name}, {state}") };
    let e = press::<S>(k, e, &label, move |s, tx| go(s, &to, tx));
    match under {
        Some(u) => e.description(u.to_owned()),
        None => e,
    }
}

type Pick<S> = std::rc::Rc<dyn Fn(&mut S, &mut Tx)>;

fn pick<S: AiSettingsHost>(f: impl Fn(&mut S, &mut Tx) + 'static) -> Pick<S> {
    std::rc::Rc::new(f)
}

fn event<S: AiSettingsHost>(e: Event) -> Pick<S> {
    pick(move |s: &mut S, tx| s.send(e.clone(), tx))
}

/// A choice's options: each one's words, whether it is the one now, and what choosing it does.
type Options<S> = Vec<(String, bool, Pick<S>)>;

/// The value, with a menu of the others.
fn menu<S: AiSettingsHost>(k: &Kit, key: &str, label: &str, options: Options<S>) -> El {
    let i = theme::ink(k.dark);
    let shown = options.iter().find(|o| o.1).map(|o| o.0.clone()).unwrap_or_default();
    let anchor = format!("{key}-menu");
    let e = row()
        .key(anchor.clone())
        .h(32.0)
        .px(10.0)
        .mr(-10.0)
        .gap(6.0)
        .center_y()
        .radius(8.0)
        .max_w(300.0)
        .shrink()
        .hover(i.hover)
        .child(text(shown.clone()).font(ty::CONTROL).color(i.muted).group_color(i.text).truncate().shrink().min_w(0.0).a11y_hidden())
        .child(icon(&icons::SELECTOR, 11.0).color(i.faint).a11y_hidden());
    press::<S>(k, e, &format!("{label}: {shown}"), popup(options, anchor))
}

fn popup<S: AiSettingsHost>(options: Options<S>, anchor: String) -> impl Fn(&mut S, &mut Tx) + Clone + 'static {
    let options = std::rc::Rc::new(options);
    move |_s: &mut S, tx: &mut Tx| {
        let mut menu = PopupMenu::new();
        for (n, (label, on, _)) in options.iter().enumerate() {
            menu = menu.item(PopupItem::new(n.to_string(), label.clone()).checked(*on));
        }
        let options = options.clone();
        tx.popup_menu(menu, &anchor, move |s: &mut S, picked, tx| {
            if let Some((_, _, act)) = picked.and_then(|p| p.parse::<usize>().ok()).and_then(|n| options.get(n)) {
                act(s, tx);
            }
        });
    }
}

/// Few and short: side by side, one press.
fn side_by_side<S: AiSettingsHost>(k: &Kit, label: &str, options: Options<S>, w: f32) -> El {
    let labels: Vec<&str> = options.iter().map(|o| o.0.as_str()).collect();
    let at = options.iter().position(|o| o.1);
    // As wide as its words: one long one ("Like this computer") doesn't stretch the others.
    let width = (labels.iter().map(|l| (seg_widest(&[l]) + 26.0).max(48.0)).sum::<f32>() + 8.0).min(w - 36.0);
    let acts: Vec<Pick<S>> = options.iter().map(|o| o.2.clone()).collect();
    theme::Segmented::new(&labels, at)
        .label(label.to_owned())
        .width(Some(width))
        .on_pick(move |s: &mut S, n: usize, tx: &mut Tx| {
            if let Some(act) = acts.get(n) {
                act(s, tx);
            }
        })
        .build(k)
}

fn button<S: AiSettingsHost>(k: &Kit, key: &str, label: &str, act: Pick<S>) -> El {
    ai_button::<S>(k, key, label, false, false, false, move |s, tx| act(s, tx))
}

// ---------------------------------------------------------------------------------------------
// Every setting

fn notify_words(n: Notify) -> &'static str {
    match n {
        Notify::All => "All but newsletters and offers",
        Notify::People => "Mail from people",
        Notify::Watched => "Only what you watch",
        Notify::Off => "Nothing",
    }
}

fn hour12(mail: &Mail) -> bool {
    let clock = mail.clock();
    if clock.zone == inbox_core::time::Zone::System { inbox_core::time::hour12() } else { clock.hour12 }
}

fn quiet_words(mail: &Mail) -> String {
    let (q, h) = (mail.settings().quiet_hours, hour12(mail));
    format!("{} to {}", QuietHours::format_time(q.start_min, h), QuietHours::format_time(q.end_min, h))
}

/// How the inbox is laid out. Two switches keep it, from when they were two: bundles hide the tabs,
/// so with both on it is bundles, which is what is on screen then.
fn layout(mail: &Mail) -> usize {
    if mail.bundles() { 1 } else if mail.settings().ai_home_sorting { 0 } else { 2 }
}

const LAYOUTS: [&str; 3] = ["In tabs", "In bundles", "As one list"];

/// The person's own accounts (the demo's are nobody's).
fn own_accounts(mail: &Mail) -> impl Iterator<Item = &inbox_api::Account> {
    mail.directory().accounts.iter().filter(|a| a.info.kind != "synthetic")
}

/// The one account's page, or the list to choose from.
fn an_account(mail: &Mail) -> Go {
    let mut own = own_accounts(mail);
    match (own.next(), own.next()) {
        (Some(a), None) => Go::Account(a.info.id.clone()),
        _ => Go::To(Section::Accounts),
    }
}

fn accounts_state(c: &Ctx) -> (String, bool) {
    let dir = c.mail.directory();
    if dir.demo() {
        return ("The mail here is a demo".to_owned(), false);
    }
    // One that needs something comes before how many there are.
    let trouble = dir.accounts.iter().find_map(|a| {
        let (words, problem) = accounts::state_words(c.mail, a, c.accounts);
        let whose = a.info.address.clone().unwrap_or_else(|| a.info.name.clone());
        problem.then(|| format!("{whose}: {}", lower(&words)))
    });
    match (trouble, dir.accounts.len()) {
        (Some(t), _) => (t, true),
        (None, 0) => ("None yet".to_owned(), false),
        (None, 1) => (dir.accounts[0].info.address.clone().unwrap_or_else(|| dir.accounts[0].info.name.clone()), false),
        (None, n) => (format!("{n} accounts"), false),
    }
}

fn lower(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_lowercase().chain(c).collect())
}

fn count(n: usize, one: &str, more: &str) -> String {
    match n {
        0 => "None yet".to_owned(),
        n => crate::words::plural(n, one, more),
    }
}

fn rules_state(mail: &Mail) -> String {
    let own = mail.rules().kept.as_ref().map_or(0, |k| k.rules.iter().filter(|r| r.on).count());
    count(own + mail.ai.rules.len(), "{n} rule", "{n} rules")
}

fn signed(mail: &Mail) -> usize {
    mail.settings().signatures.values().filter(|s| !s.text.trim().is_empty()).count()
}

/// Whether this computer has the setting at all.
fn is_here(c: &Ctx, id: &str) -> bool {
    let native = !cfg!(target_arch = "wasm32");
    match id {
        // Apple Intelligence has one model and no limit, and while it may not sort, nothing to sort again.
        "ai-limit" | "ai-models" | "ai-thinking" if ai_in_use(c.mail) == Some(AiProviderId::AppleIntelligence) => false,
        "sort-again" | "how-far" if sorts_never(c.mail) => false,
        "badge" => native && !cfg!(target_os = "linux"),
        "notify" | "code-card" | "quiet-hours" | "keep-running" => native,
        "contact-photos" => HAS_CONTACTS,
        "open-at-login" => native && c.mac.login != LoginItem::Unavailable,
        "email-links" => cfg!(target_os = "macos") && c.mac.mail_links != inbox_mac::MailLinks::Unknown,
        "phone" => native && c.phone.available,
        "devices" => c.remote.available,
        "agents" => native && c.remote.available,
        "account-name" | "check-mail" | "folders" | "remove-account" | "addresses" | "signatures" => own_accounts(c.mail).next().is_some(),
        // With another Mac's mail in the window: that Mac keeps these to itself, and none is shown as empty.
        // (Left on there, it can always be turned off.)
        "ai-sort" => may_turn_on(c.mail) || c.mail.ai.sorts_new_mail(),
        // (That one is what its service does with the mail.)
        "expired-codes" => another_macs(c.mail).is_none(),
        "ai" | "about-you" | "ai-limit" | "ai-models" | "ai-thinking" | "how-far" => another_macs(c.mail).is_none(),
        _ => true,
    }
}

/// A setting's row, on its page or among the search's results (`found`: with where it lives
/// under its name).
fn item<S: AiSettingsHost>(c: &Ctx, id: &str, found: bool) -> Option<El> {
    if !is_here(c, id) {
        return None;
    }
    let (k, mail, mac, s) = (c.k, c.mail, c.mac, c.mail.settings());
    let (section, key) = place(id);
    let name = title(id);
    let at = found.then(|| path(section)).filter(|p| p != name);
    // Among results: where it lives, and what it does, which is often what was asked.
    let under = |note: Option<&'static str>| -> Option<String> {
        match (&at, note) {
            (Some(at), Some(note)) => Some(format!("{at} · {note}")),
            (at, note) => at.clone().or_else(|| note.map(str::to_owned)),
        }
    };
    let row = |note: Option<&'static str>, control: El| Some(line(k, key, name, under(note).as_deref(), control));
    let open = |note: Option<&'static str>, state: String, to: Go| Some(open_line::<S>(k, key, name, under(note).as_deref(), state, to));
    let page = |note: Option<&'static str>, state: String| open(note, state, Go::To(section));
    let switch = |note: Option<&'static str>, on: bool, to: fn(bool) -> Event| row(note, toggle_switch::<S>(k, key, name, on, move |s, v, tx| s.send(to(v), tx)));
    // What only an AI has isn't there without one (`sheet` leads a search to choosing one).
    let no_ai = || (ai_in_use(mail).is_none() && another_macs(mail).is_none()).then(|| open(None, "No AI is on".to_owned(), Go::To(Section::Sorting)));
    match id {
        "accounts" => page(None, accounts_state(c).0),
        "add-account" => row(None, act::<S>(k, "settings-add-account", name, "Add", pick(|s: &mut S, tx| s.account(Action::Open, tx)))),
        "account-name" | "check-mail" | "folders" | "remove-account" => open(None, String::new(), an_account(mail)),
        "addresses" => open(None, String::new(), Go::Addresses),
        "signatures" => page(None, count(signed(mail), "{n} address has one", "{n} addresses have one")),
        "snippets" => page(Some("Type ; and a name while you write."), count(s.snippets.len(), "{n} snippet", "{n} snippets")),
        "notify" => row(Some("Conversations you watch count too."), menu::<S>(k, key, name, Notify::ALL.iter().map(|&n| (notify_words(n).to_owned(), n == mac.prefs.notify, pick(move |s: &mut S, tx| s.set_mac(MacChange::Notify(n), tx)))).collect())),
        "code-card" => {
            use crate::native::CodeCard as C;
            row(Some("Others see it when you share your screen. Do Not Disturb doesn't hold it back."), menu::<S>(k, key, name, C::ALL.iter().map(|&c| (c.name().to_owned(), c == mac.prefs.code_card, pick(move |s: &mut S, tx| s.set_mac(MacChange::CodeCard(c), tx)))).collect()))
        }
        "quiet-hours" => {
            let q = s.quiet_hours;
            row(Some("No alerts then, except sign-in codes. One at the end says what came in."), toggle_switch::<S>(k, key, name, q.enabled, move |s, enabled, tx| s.send(Event::SetQuietHours(QuietHours { enabled, ..q }), tx)))
        }
        "badge" => {
            use crate::native::Badge as B;
            let words = |b: B| if b == B::Off { "Nothing" } else if b == B::All { "All unread mail" } else { "What needs you" };
            row(None, menu::<S>(k, key, name, B::ALL.iter().map(|&b| (words(b).to_owned(), b == mac.prefs.badge_choice(), pick(move |s: &mut S, tx| s.set_mac(MacChange::Badge(b), tx)))).collect()))
        }
        "ai" => page(found.then_some("Claude, ChatGPT, Gemini, OpenCode and others, or none."), if drafts_only(mail) { "OpenCode, for drafts only" } else { ai_in_use(mail).map_or("No AI", ai_name) }.to_owned()),
        "ai-sort" if drafts_only(mail) => row(Some("OpenCode can, once it is your AI."), act::<S>(k, "ai-use-opencode", name, "Choose OpenCode", pick(|s: &mut S, tx| choose_ai(s, AiProviderId::OpenCode, tx)))),
        "ai-sort" if sorts_never(mail) => row(Some(crate::words::APPLE_SORTS_NOT), el()),
        "ai-sort" => no_ai().unwrap_or_else(|| {
            let on = mail.ai.sorts_new_mail();
            // All that it sends is read before it is turned on; once it is, the page says it at the top.
            let note = if on { "Off, it only helps when you ask.".to_owned() } else { format!("On: {}", lower(&sorting_sends(mail))) };
            let note = at.as_ref().map_or_else(|| note.clone(), |at| format!("{at} · {note}"));
            Some(line(k, key, name, Some(&note), toggle_switch::<S>(k, key, name, on, |s, v, tx| {
                // (What an OpenCode model that only sorts gets is new from now, as the line says, not since
                // it was connected.)
                let from_now = v && s.mail().ai.config.as_ref().is_some_and(|c| c.provider == AiProviderId::OpenCode);
                let patch = for_whom(s.mail(), AiConfigPatch { auto_triage: Some(v), from_now, ..AiConfigPatch::default() });
                s.ai_ask(AiReq::ConfigSet(patch), tx);
            })))
        }),
        "ai-accounts" => no_ai().unwrap_or_else(|| {
            page(None, match left_out(mail) {
                (0, _) => "All".to_owned(),
                (off, all) if off == all => "None".to_owned(),
                (off, all) => format!("{} of {all}", all - off),
            })
        }),
        "about-you" => no_ai().unwrap_or_else(|| page(None, if mail.ai.config.as_ref().is_none_or(|c| c.personal_context.trim().is_empty()) { "Nothing yet" } else { "What you wrote" }.to_owned())),
        "ai-limit" => no_ai().unwrap_or_else(|| c.ai::<S, _>(|a| a.limit.take())),
        "ai-models" | "ai-thinking" => no_ai().unwrap_or_else(|| {
            let own = mail.ai.config.as_ref().is_some_and(|c| c.triage_model != c.provider.default_triage_model() || c.chat_model != c.provider.default_chat_model());
            page(None, if own { "Chosen by you" } else { "Chosen for you" }.to_owned())
        }),
        "sort-again" => c.ai::<S, _>(|a| a.again.take()),
        "how-far" => {
            let now = mail.ai.config.as_ref()?.catchup_scope;
            let words = |far: TriageCatchupScope| match far {
                TriageCatchupScope::ActiveAnd14Days => "The last 14 days, 30 in the inbox",
                TriageCatchupScope::Last30Days => "The last 30 days",
                TriageCatchupScope::Last90Days => "The last 90 days",
                TriageCatchupScope::Everything => "All your mail",
            };
            // It only keeps the choice: how far back an AI catches up, and what Sort… above it covers.
            let keep = |far: TriageCatchupScope| pick(move |s: &mut S, tx| s.ai_ask(AiReq::ConfigSet(AiConfigPatch { catchup_scope: Some(far), ..AiConfigPatch::default() }), tx));
            row(Some("For sorting again, and for an AI that sorts by itself."), menu::<S>(k, key, name, TriageCatchupScope::ALL.into_iter().map(|far| (words(far).to_owned(), far == now, keep(far))).collect()))
        }
        "rules" => page(None, rules_state(mail)),
        "cold-sales" => {
            let on = mail.rules().kept.as_ref()?.rules.iter().any(|r| r.id == inbox_api::rules::COLD_SALES_TEMPLATE_ID && r.on);
            row(Some("Moves cold sales mail to Other, never to Spam or Trash."), toggle_switch::<S>(k, key, name, on, |s, _, tx| s.send(Event::Rule(crate::mail::rules::Act::ToggleColdSales), tx)))
        }
        "inbox-layout" => {
            let now = layout(mail);
            let choose = |n: usize| {
                pick(move |s: &mut S, tx| {
                    s.send(Event::SetBundles(n == 1), tx);
                    if n != 1 {
                        s.send(Event::SetAiHomeSorting(n == 0), tx);
                    }
                })
            };
            row(Some("Tabs are Needs you, Updates, New people, Waiting on and Sign-ins."), menu::<S>(k, key, name, LAYOUTS.iter().enumerate().map(|(n, w)| ((*w).to_owned(), n == now, choose(n))).collect()))
        }
        "expired-codes" => switch(Some("Marks them done once they no longer work."), s.auto_archive_signin_codes, Event::SetAutoArchiveSignin),
        "codes-done" => switch(None, crate::mail::smart::done_after_copy(), |v| Event::Glance(crate::mail::smart::Act::DoneAfterCopy(v))),
        "morning-brief" => switch(Some("Until noon, a short summary of unread mail on top of the inbox."), s.morning_brief, Event::SetMorningBrief),
        "fold-senders" => switch(Some("In Updates, Newsletters and Other."), s.fold_senders, Event::FoldSenders),
        "row-summaries" => switch(Some("In place of its subject."), s.ai_row_summaries, Event::SetAiRowSummaries),
        "row-buttons" => switch(Some("What a mail asks for, such as Reply or Pay."), s.ai_row_actions, Event::SetAiRowActions),
        "long-emails" => {
            let words = |m: ThreadReadMode| match m {
                ThreadReadMode::Smart => "The way that fits",
                ThreadReadMode::Summary => "As a summary",
                ThreadReadMode::Full => "In full",
            };
            row(None, menu::<S>(k, key, name, ThreadReadMode::ALL.iter().map(|&m| (words(m).to_owned(), m == s.thread_read_mode, event(Event::SetThreadReadMode(m)))).collect()))
        }
        "mode" => {
            let words = |a: Appearance| if a == Appearance::System { concat!("Like ", mac!()) } else { a.name() };
            row(None, side_by_side::<S>(k, name, Appearance::ALL.iter().map(|&a| (words(a).to_owned(), a == s.appearance, event(Event::SetAppearance(a)))).collect(), c.w))
        }
        "colors" => page(None, format!("{}, {}", crate::themes::name_of(&s.theme), lower(s.accent.name()))),
        "text-size" => row(
            None,
            side_by_side::<S>(
                k,
                name,
                TextSize::ALL
                    .iter()
                    .map(|&t| {
                        let act = pick(move |s: &mut S, tx| {
                            s.send(Event::SetTextSize(t), tx);
                            tx.scroll_into_view("text-size");
                        });
                        (t.name().to_owned(), t == s.text_size, act)
                    })
                    .collect(),
                c.w,
            ),
        ),
        "mail-opens" => {
            let words = |v: ViewLayout| if v == ViewLayout::Split { "Beside the list" } else { "Over the list" };
            row(Some("A narrow window always opens it over the list."), menu::<S>(k, key, name, ViewLayout::ALL.iter().map(|&v| (words(v).to_owned(), v == s.view_layout, event(Event::SetViewLayout(v)))).collect()))
        }
        "folder-list" => row(None, menu::<S>(k, key, name, [(true, "Always there"), (false, "Behind the ☰ button")].into_iter().map(|(d, w)| (w.to_owned(), d == mail.sidebar_docked(), event(Event::SetSidebarDocked(d)))).collect())),
        "row-lines" => {
            let words = |r: RowLines| if r == RowLines::Auto { "What fits" } else { r.name() };
            row(None, menu::<S>(k, key, name, RowLines::ALL.iter().map(|&r| (words(r).to_owned(), r == s.row_lines, event(Event::SetRowLines(r)))).collect()))
        }
        "list-dividers" => switch(None, s.list_dividers, Event::SetListDividers),
        "less-motion" => switch(None, s.reduce_motion, Event::SetReduceMotion),
        "reset-look" => match s.is_appearance_default() {
            // Nothing to put back: only said where it was looked for.
            true => found.then(|| state_line(k, key, name, Some("It is as it came."), "")),
            false => row(None, act::<S>(k, "settings-reset-look", name, "Reset", event(Event::ResetAppearance))),
        },
        "shortcuts" => page(None, format!("Like {}", crate::keybindings::current().preset.name())),
        "load-pictures" => switch(Some("Trackers, spam and suspicious mail stay blocked."), mail.auto_images(), Event::SetAutoImages),
        "picture-senders" => page(None, count(c.composer.outbox.image_senders.as_ref().map_or(0, |l| l.len()), "{n} sender", "{n} senders")),
        "contact-photos" => {
            use crate::mail::faces::ContactsAccess as A;
            let note = match crate::mail::faces::contacts_access() {
                A::Denied | A::Restricted if s.contact_pictures => "macOS doesn't allow it. Turn it on in System Settings › Privacy & Security › Contacts.",
                A::NotAsked if s.contact_pictures => "macOS will ask once whether it may.",
                _ => concat!("Read only on ", mac!(), "."),
            };
            switch(Some(note), s.contact_pictures, Event::SetContactPictures)
        }
        "online-photos" => switch(Some("Asks Gravatar, which then learns whose mail you read."), s.gravatar, Event::SetGravatar),
        "blocked" => page(None, match mail.quiet().blocked.len() { 0 => "No one".to_owned(), n => n.to_string() }),
        "open-at-login" => {
            let on = matches!(mac.login, LoginItem::On | LoginItem::NeedsApproval);
            row(None, toggle_switch::<S>(k, key, name, on, |s, v, tx| s.set_mac(MacChange::Login(v), tx)))
        }
        "keep-running" => row(None, toggle_switch::<S>(k, key, name, mac.prefs.keep_running, |s, v, tx| s.set_mac(MacChange::KeepRunning(v), tx))),
        #[cfg(target_os = "macos")]
        "email-links" => row(None, mail_links::<S>(k, &mac.mail_links)?),
        "phone" => page(found.then_some("Read your mail there too."), crate::parts::phone::standing(mail, c.phone).0),
        "devices" => open(None, String::new(), Go::Devices),
        "agents" => page(None, match c.agents.clients.as_ref().map_or(0, Vec::len) { 0 => "None".to_owned(), n => n.to_string() }),
        "sign-in-app" => page(Some("If you or your company made one for signing in."), match c.accounts.clients.list.len() { 0 => "None".to_owned(), n => n.to_string() }),
        "updates" => {
            use crate::native::Update as U;
            let (state, next) = match mac.update {
                U::Off => (crate::native::name_and_version(), None),
                U::Idle => (crate::native::name_and_version(), Some("Check")),
                U::Checking => (crate::words::CHECKING_FOR_UPDATES.to_owned(), None),
                U::Current => (crate::words::UP_TO_DATE.to_owned(), Some("Check")),
                U::Ready => (crate::words::UPDATE_READY.to_owned(), Some("Restart")),
            };
            Some(match next {
                Some(a) => line(k, key, name, Some(&state), act::<S>(k, "updates-open", name, a, pick(|s: &mut S, tx| s.set_mac(MacChange::Update, tx)))),
                None => state_line(k, key, "This version", Some(&state), ""),
            })
        }
        "report" => row(
            Some("Opens a prefilled public GitHub issue in your browser. Nothing is sent until you submit."),
            act::<S>(k, "report-issue-open", name, "Open GitHub", pick(|s: &mut S, tx| s.set_mac(MacChange::ReportIssue, tx))),
        ),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Pages

fn card<S: AiSettingsHost>(c: &Ctx, key: &str, ids: &[&str]) -> Option<El> {
    let rows: Vec<El> = ids.iter().filter_map(|id| item::<S>(c, id, false)).collect();
    (!rows.is_empty()).then(|| group_card(c.k, key, None, None, rows))
}

fn small_head(k: &Kit, words: &str) -> El {
    text(words.to_owned()).font(ty::HEADING).color(theme::ink(k.dark).muted).role("heading").px(4.0)
}

fn front_line<S: AiSettingsHost>(k: &Kit, glyph: &'static Icon, section: Section, state: String, problem: bool) -> El {
    let i = theme::ink(k.dark);
    let e = row()
        .key(section.line_key())
        .w_full()
        .min_h(60.0)
        .px(18.0)
        .py(8.0)
        .gap(16.0)
        .center_y()
        .hover(i.hover)
        .child(icon(glyph, 18.0).color(i.muted).a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .child(text(section.title()).font(weight(ty::CONTROL, 560.0)).color(i.text).a11y_hidden())
                .child(text(state.clone()).font(ty::META).color(if problem { k.c.danger.fg } else { i.muted }).truncate().a11y_hidden()),
        )
        .child(icon(&icons::CHEVRON_RIGHT, 12.0).color(i.faint).a11y_hidden());
    press::<S>(k, e, &format!("{}, {state}", section.title()), move |s, tx| go(s, &Go::To(section), tx))
}

fn front<S: AiSettingsHost>(c: &Ctx) -> El {
    let (k, mail, s) = (c.k, c.mail, c.mail.settings());
    let (accounts, trouble) = accounts_state(c);
    let sorting = match (ai_in_use(mail), sorts_by_itself(mail)) {
        _ if let Some(why) = paused(mail) => (why.to_owned(), true),
        (Some(p), true) => (format!("{} sorts new mail", ai_name(p)), false),
        (Some(p), _) if all_left_out(mail) => (format!("Aplos sorts. {} may not read your mail.", ai_name(p)), false),
        (Some(p), false) if !p.answers_questions() => (format!("Aplos sorts. {} writes drafts.", ai_name(p)), false),
        (Some(p), false) => (format!("Aplos sorts. {} helps when you ask.", ai_name(p)), false),
        (None, _) if mail.ai.config.is_none() => (concat!("Aplos sorts on ", mac!()).to_owned(), false),
        (None, _) if another_macs(mail).is_some_and(|c| !c.off) => (format!("Aplos sorts on {THERE}. No AI is ready there."), false),
        (None, _) => (format!("Aplos sorts on {}. No AI is on.", sorted_on(mail)), false),
    };
    let native = !cfg!(target_arch = "wasm32");
    let hours = if s.quiet_hours.enabled { format!(", quiet {}", quiet_words(mail)) } else { String::new() };
    let mut rows = vec![front_line::<S>(k, &icons::ACCOUNT, Section::Accounts, accounts, trouble)];
    if native {
        rows.push(front_line::<S>(k, &icons::BELL, Section::Notifications, format!("{}{hours}", notify_words(c.mac.prefs.notify)), false));
    }
    rows.push(front_line::<S>(k, &icons::SPARKLE, Section::Sorting, sorting.0, sorting.1));
    rows.push(front_line::<S>(k, &icons::TRAY, Section::Inbox, match (another_macs(mail), s.auto_archive_signin_codes) {
        (Some(_), _) => LAYOUTS[layout(mail)].to_owned(),
        (None, done) => format!("{}, expired codes {}", LAYOUTS[layout(mail)], if done { "marked done" } else { "kept" }),
    }, false));
    rows.push(front_line::<S>(k, &icons::COMPOSE, Section::Writing, "Signatures, snippets, addresses".to_owned(), false));
    rows.push(front_line::<S>(k, &icons::APPEARANCE, Section::Look, "Light or dark, colors, text size, layout".to_owned(), false));
    if native && c.phone.available {
        let (state, problem) = crate::parts::phone::standing(mail, c.phone);
        rows.push(front_line::<S>(k, &icons::IPHONE, Section::Phone, state, problem));
    }
    let more = front_line::<S>(k, &icons::MORE, Section::More, "Shortcuts, pictures, blocked senders, version".to_owned(), false);
    let ready = (c.mac.update == crate::native::Update::Ready).then(|| {
        group_card(k, "settings-update", None, None, vec![line(k, "settings-update-line", crate::words::UPDATE_READY, None, button::<S>(k, "settings-sidebar-update", crate::words::RESTART_TO_UPDATE, pick(|s: &mut S, tx| s.set_mac(MacChange::Update, tx))))])
    });
    let session = cfg!(target_arch = "wasm32").then(|| card_box(k, "general-session", None, crate::parts::remote::sign_out::<S>(k, c.remote)));
    col()
        .key("settings-front")
        .w_full()
        .gap(16.0)
        .children(ready)
        .child(group_card(k, "settings-front-lines", None, None, rows))
        .child(group_card(k, "settings-front-more", None, None, vec![more]))
        .children(session)
}

/// What the system says about notifications, under what they are.
fn system_note<S: AiSettingsHost>(c: &Ctx) -> Option<El> {
    if c.mac.prefs.notify == Notify::Off || !matches!(c.mac.permission, Permission::Refused | Permission::Unavailable) {
        return None;
    }
    if cfg!(target_os = "linux") {
        return Some(card_note::<S>(c.k, "notify-off", "No desktop notification service is running.", None));
    }
    let (words, open) = if cfg!(target_os = "macos") { ("Notifications are turned off in System Settings.", "Open System Settings") } else { ("Notifications are turned off in Windows Settings.", "Open Settings") };
    (c.mac.permission == Permission::Refused).then(|| card_note::<S>(c.k, "notify-off", words, Some((open, MacChange::OpenNotificationSettings))))
}

fn notifications<S: AiSettingsHost>(c: &Ctx) -> El {
    let (k, q) = (c.k, c.mail.settings().quiet_hours);
    let mut rows: Vec<El> = item::<S>(c, "notify", false).into_iter().chain(system_note::<S>(c)).chain(item::<S>(c, "code-card", false)).chain(item::<S>(c, "quiet-hours", false)).collect();
    if q.enabled {
        let i = theme::ink(k.dark);
        let h = hour12(c.mail);
        let times = row()
            .key("quiet-hours-range")
            .role("group")
            .label("Quiet from")
            .gap(8.0)
            .center_y()
            .child(quiet_time_button::<S>(k, "quiet-hours-start", "Quiet hours start", q.start_min, h, move |s, start_min, tx| s.send(Event::SetQuietHours(QuietHours { start_min, ..q }), tx)))
            .child(text("to").font(ty::META).color(i.muted).a11y_hidden())
            .child(quiet_time_button::<S>(k, "quiet-hours-end", "Quiet hours end", q.end_min, h, move |s, end_min, tx| s.send(Event::SetQuietHours(QuietHours { end_min, ..q }), tx)));
        rows.push(line(k, "quiet-hours-time", "Quiet from", q.is_empty_window().then_some(crate::words::QUIET_HOURS_SAME_TIME), times));
        let days = QuietDays::ALL.iter().map(|&days| (days.name().to_owned(), days == q.days, event(Event::SetQuietHours(QuietHours { days, ..q })))).collect();
        rows.push(line(k, "quiet-hours-days", crate::words::QUIET_HOURS_DAYS, None, menu::<S>(k, "quiet-hours-days", "Quiet hours days", days)));
    }
    rows.extend(item::<S>(c, "badge", false));
    group_card(k, "mac-notifications", None, None, rows)
}

/// Those that ask nothing more of most people; the rest are behind Another AI.
fn at_hand(p: AiProviderId) -> bool {
    p == AiProviderId::OpenCode
}

fn about_ai(p: AiProviderId) -> &'static str {
    match p {
        AiProviderId::Gemini => "From Google. Has a free key.",
        AiProviderId::Anthropic => "From Anthropic. Needs a key.",
        AiProviderId::OpenAi => "From OpenAI. Needs a key.",
        AiProviderId::OpenRouter => "One key for the models of many companies.",
        AiProviderId::Ollama => concat!("Runs on ", mac!(), ". Free, and your mail stays here."),
        AiProviderId::OpenCode => "Uses the OpenCode you already have, and its models.",
        AiProviderId::AppleIntelligence if p.sorts_mail() => "Apple's own, on this Mac. Free, with no key, and your mail stays here.",
        AiProviderId::AppleIntelligence if p.answers_questions() => "Apple's own, on this Mac. Free, with no key. For questions and drafts: it doesn't sort mail yet.",
        AiProviderId::AppleIntelligence => "On this Mac, free, with no key. It only writes drafts. Good for short replies. Read them before you send.",
    }
}

/// The AI being set up, or in use: what the list marks. OpenCode only where it is the chosen one.
fn marked_ai(mail: &Mail) -> Option<AiProviderId> {
    let key = is_marked("ai-key").then(|| mail.ai.config.as_ref().map(|c| c.provider)).flatten();
    setting_up().or(key).or_else(|| ai_in_use(mail).filter(|_| !drafts_only(mail)))
}

/// Said before another is chosen, for it can't be seen from there: the one that sorts now stops.
fn choosing_stops(c: &Ctx) -> Option<El> {
    let now = ai_in_use(c.mail).filter(|_| sorts_by_itself(c.mail))?;
    let words = format!("Choose another and {} stops sorting. The new one sorts once you turn that on.", ai_name(now));
    Some(text(words).key("ai-choosing-stops").font(ty::META).color(theme::ink(c.k.dark).muted).wrap().w_full().px(4.0))
}

fn ai_choice<S: AiSettingsHost>(k: &Kit, key: &str, name: &str, about: &str, on: bool, more: bool, at: (usize, usize), act: Pick<S>) -> El {
    let i = theme::ink(k.dark);
    let dot = row().size(18.0, 18.0).min_w(18.0).center().radius(9.0).border(1.5, if on { i.text } else { i.muted }).children(on.then(|| el().size(9.0, 9.0).radius(4.5).fill(i.text))).a11y_hidden();
    let e = base(&format!("ai-pick-{key}"), true)
        .gap(14.0)
        .hover(i.hover)
        .child(dot)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .child(text(name.to_owned()).font(if on { ty::NAV_CURRENT } else { ty::CONTROL }).color(i.text).a11y_hidden())
                .child(text(about.to_owned()).font(ty::META).color(i.muted).wrap().w_full().a11y_hidden()),
        )
        .children(more.then(|| icon(&icons::CHEVRON_RIGHT, 12.0).color(i.faint).a11y_hidden()));
    let e = press::<S>(k, e, &format!("{name}. {about}"), move |s, tx| act(s, tx));
    if more { e } else { e.role("radio").checked(on).position_in_set(at.0 + 1, at.1) }
}

/// No AI, those at hand, and the way to the others; or the others. Then what the chosen one needs.
fn ai_choices<S: AiSettingsHost>(c: &Ctx, others: bool) -> Vec<El> {
    let (k, mail) = (c.k, c.mail);
    let now = marked_ai(mail);
    let listed: Vec<AiProviderId> = AiProviderId::offered().filter(|&p| at_hand(p) != others && !(cfg!(target_arch = "wasm32") && p == AiProviderId::OpenCode)).collect();
    let n = listed.len() + usize::from(!others);
    let mut rows = Vec::new();
    if !others {
        rows.push(ai_choice::<S>(k, "none", "No AI", "Aplos sorts by itself.", now.is_none() && !drafts_only(mail), false, (0, n), pick(choose_no_ai)));
    }
    for (at, &p) in listed.iter().enumerate() {
        let about = if p == AiProviderId::OpenCode && drafts_only(mail) { "Connected, for drafts only. Choose it and it can sort too." } else { about_ai(p) };
        rows.push(ai_choice::<S>(k, p.slug(), ai_name(p), about, now == Some(p), false, (at + usize::from(!others), n), pick(move |s: &mut S, tx| choose_ai(s, p, tx))));
    }
    if !others {
        let other = now.filter(|&p| !at_hand(p));
        let about = if AiProviderId::offered().any(|p| p == AiProviderId::AppleIntelligence) { "Gemini, Claude, ChatGPT, OpenRouter, Ollama or Apple Intelligence. Most need a key." } else { "Gemini, Claude, ChatGPT, OpenRouter or Ollama. Most need a key." };
        rows.push(ai_choice::<S>(k, "other", other.map_or("Another AI", ai_name), if other.is_some() { "Its key, and others to choose from." } else { about }, other.is_some(), true, (0, 1), pick(|s: &mut S, tx| go(s, &Go::To(Section::OtherAi), tx))));
    }
    let mut out = vec![group_card(k, if others { "ai-choices" } else { "ai-provider" }, None, None, rows).role("radiogroup").label("AI")];
    // Its key, address or connection, once the engine has it as the chosen one.
    // OpenCode's also where a draft that needs it led here, and while it is connected beside another.
    let led_here = (is_marked("opencode-row") && setting_up().is_none()) || (drafts_only(mail) && now.is_none());
    if led_here && !others && mail.ai.config.as_ref().is_some_and(|c| c.off) {
        let choose = act::<S>(k, "ai-use-opencode", ai_name(AiProviderId::OpenCode), "Choose OpenCode", pick(|s: &mut S, tx| choose_ai(s, AiProviderId::OpenCode, tx)));
        out.push(group_card(k, "ai-connection", None, None, vec![line(k, "opencode-row", ai_name(AiProviderId::OpenCode), Some("No AI is chosen, so nothing connects to it."), choose)]));
        return out;
    }
    let set_up = led_here.then_some(AiProviderId::OpenCode).or(now).filter(|&p| at_hand(p) != others).filter(|&p| p == AiProviderId::OpenCode || mail.ai.config.as_ref().is_some_and(|c| c.provider == p));
    if let Some(p) = set_up {
        // (Led here for OpenCode, another one's empty key field has no place under it.)
        let rows: Vec<El> = c.ai::<S, _>(|a| {
            let own = if p == AiProviderId::OpenCode { Vec::new() } else { std::mem::take(&mut a.connection) };
            own.into_iter().chain(a.opencode.take()).collect()
        });
        if !rows.is_empty() {
            out.push(group_card(k, "ai-connection", None, None, rows));
        }
    }
    out
}

/// All else about another Mac's AI.
fn change_there(k: &Kit) -> El {
    line(k, "ai-there", "Which AI, its key, models and limits", Some(&format!("Change this on {THERE}.")), el())
}

fn sorting<S: AiSettingsHost>(c: &Ctx) -> El {
    let (k, mail) = (c.k, c.mail);
    let mut out = col().key("settings-sorting").w_full().gap(16.0).child(statement(c));
    if another_macs(mail).is_some() {
        let some = ai_in_use(mail).is_some();
        let mut rows: Vec<El> = item::<S>(c, "ai-sort", false).into_iter().collect();
        rows.extend((some && (left_out(mail).0 > 0 || left_out(mail).1 > 1)).then(|| item::<S>(c, "ai-accounts", false)).flatten());
        rows.push(change_there(k));
        return out.child(group_card(k, "sorting-ai", None, None, rows)).children(card::<S>(c, "sorting-rules", &["rules"])).children(card::<S>(c, "ai-again-grp", &["sort-again"]));
    }
    if ai_in_use(mail).is_none() {
        out = out.child(small_head(k, "Let an AI help")).children(ai_choices::<S>(c, false));
    } else {
        let mut rows: Vec<El> = ["ai", "ai-sort"].iter().filter_map(|id| item::<S>(c, id, false)).collect();
        if mail.ai.sorting_went_off && !sorts_never(mail) {
            let i = theme::ink(k.dark);
            rows.push(row().key("ai-sorting-off").w_full().px(18.0).py(12.0).child(text(crate::words::SORTING_WENT_OFF).role("status").font(ty::META).color(i.text).wrap().w_full()));
        }
        // (With one account too where it is left out: this is the way to bring it back.)
        rows.extend((left_out(mail).0 > 0 || left_out(mail).1 > 1).then(|| item::<S>(c, "ai-accounts", false)).flatten());
        rows.extend(item::<S>(c, "about-you", false));
        out = out.child(group_card(k, "sorting-ai", None, None, rows));
    }
    out = out.children(card::<S>(c, "sorting-rules", &["rules"]));
    if ai_in_use(mail).is_some() && !sorts_never(mail) {
        out = out.child(group_card(k, "sorting-more", None, None, vec![open_line::<S>(k, &Section::AiMore.line_key(), "More", None, "Models, daily limit, sort again".to_owned(), Go::To(Section::AiMore))]));
    }
    out
}

fn ai_more<S: AiSettingsHost>(c: &Ctx) -> El {
    let k = c.k;
    let mut out = col().key("settings-ai-more").w_full().gap(16.0);
    if ai_in_use(c.mail).is_some() {
        let (models, status) = c.ai::<S, _>(|a| (std::mem::take(&mut a.models), a.status.take()));
        out = out.children(card::<S>(c, "ai-usage-grp", &["ai-limit"]));
        if !models.is_empty() {
            out = out.child(group_card(k, "ai-models-grp", Some("ai-models"), Some("Models"), models.into_iter().chain(status).collect()));
        }
    }
    out.children(card::<S>(c, "ai-again-grp", &["sort-again", "how-far"]))
}

fn inbox<S: AiSettingsHost>(c: &Ctx) -> El {
    let s = c.mail.settings();
    let mut rows: Vec<El> = item::<S>(c, "fold-senders", false).into_iter().collect();
    if s.fold_senders {
        rows.extend(s.never_fold.iter().map(|(id, who)| unfolded_row::<S>(c.k, id, &who.name)));
    }
    rows.extend(["row-summaries", "row-buttons", "long-emails"].iter().filter_map(|id| item::<S>(c, id, false)));
    col().key("settings-inbox").w_full().gap(16.0).children(card::<S>(c, "inbox-org", &["inbox-layout", "expired-codes", "codes-done", "morning-brief"])).child(group_card(c.k, "inbox-rows", None, None, rows))
}

fn colors<S: AiSettingsHost>(c: &Ctx) -> El {
    let (k, s) = (c.k, c.mail.settings());
    let mut rows = vec![col().key("theme").w_full().px(18.0).py(14.0).child(themes::<S>(k, &s.theme, c.w - 36.0))];
    rows.push(row().key("accent").role("presentation").w_full().px(14.0).py(12.0).child(accents::<S>(k, s.accent)));
    rows.extend(theme_notes::<S>(k));
    group_card(k, "appearance-theme", None, None, rows)
}

fn pictures<S: AiSettingsHost>(c: &Ctx) -> El {
    let k = c.k;
    let mut rows: Vec<El> = item::<S>(c, "load-pictures", false).into_iter().collect();
    let senders = c.composer.outbox.image_senders.as_ref();
    let nobody = senders.is_none_or(|l| l.is_empty());
    rows.push(state_line(k, "images-exceptions", title("picture-senders"), nobody.then_some("You choose them in a mail whose pictures wait."), if nobody { "No one yet" } else { "" }));
    for entry in senders.into_iter().flatten() {
        let sender = entry.sender.clone();
        let shown = sender.strip_prefix('@').map_or_else(|| sender.clone(), |domain| format!("Anyone at {domain}"));
        let label = format!("Stop always showing images from {shown}");
        let remove = accounts::quiet::<S>(k, &format!("trusted-{sender}-remove"), "Remove", { let a = sender.clone(); move |s, tx| s.send(Event::TrustSender(a.clone(), false), tx) }).label(label);
        rows.push(line(k, &format!("trusted-{sender}"), &shown, None, remove));
    }
    rows.extend(["contact-photos", "online-photos"].iter().filter_map(|id| item::<S>(c, id, false)));
    group_card(k, "privacy-images", None, None, rows)
}

/// What the system says about opening at login, under its switch.
fn login_note<S: AiSettingsHost>(c: &Ctx) -> Option<El> {
    if c.mac.login == LoginItem::NeedsApproval {
        return Some(card_note::<S>(c.k, "login-approve", "Allow login access in System Settings › Login Items.", Some(("Open Login Items", MacChange::OpenLoginItems))));
    }
    c.mac.login_error.as_ref()?;
    Some(if cfg!(target_os = "macos") {
        card_note::<S>(c.k, "login-error", "Couldn't change it. Allow it in System Settings › Login Items.", Some(("Open Login Items", MacChange::OpenLoginItems)))
    } else if cfg!(target_os = "windows") {
        card_note::<S>(c.k, "login-error", "Couldn't set to open at login.", Some(("Open Startup Apps", MacChange::OpenLoginItems)))
    } else {
        card_note::<S>(c.k, "login-error", "Couldn't update autostart entry.", None)
    })
}

fn more<S: AiSettingsHost>(c: &Ctx) -> El {
    let (k, mail) = (c.k, c.mail);
    let line = |section: Section, state: String| open_line::<S>(k, &section.line_key(), section.title(), None, state, Go::To(section));
    let mut rows: Vec<El> = item::<S>(c, "shortcuts", false).into_iter().collect();
    rows.push(line(Section::Pictures, if mail.auto_images() { "Shown, trackers never" } else { "Wait until you ask" }.to_owned()));
    rows.extend(item::<S>(c, "blocked", false));
    if ["open-at-login", "keep-running", "email-links"].iter().any(|id| is_here(c, id)) {
        let on = matches!(c.mac.login, LoginItem::On | LoginItem::NeedsApproval);
        rows.push(line(Section::Opening, if on { "When you log in" } else { "Not when you log in" }.to_owned()));
    }
    rows.push(line(Section::About, crate::native::name_and_version()));
    col()
        .key("settings-more")
        .w_full()
        .gap(16.0)
        .child(group_card(k, "more-often", None, None, rows))
        .child(small_head(k, "Rarely needed"))
        .children(card::<S>(c, "more-rarely", &["devices", "agents", "sign-in-app"]))
}

fn note(k: &Kit, words: &str) -> El {
    text(words.to_owned()).font(ty::CONTROL).color(theme::ink(k.dark).muted).wrap().w_full().px(18.0).py(10.0)
}

fn page<S: AiSettingsHost>(c: &Ctx, section: Section) -> El {
    let (k, mail) = (c.k, c.mail);
    let one = |key: &str, ids: &[&str]| col().w_full().children(card::<S>(c, key, ids));
    match section {
        Section::Front => front::<S>(c),
        Section::Accounts => card_box(k, "accounts-group", None, accounts::section::<S>(k, mail, c.accounts)),
        Section::Notifications => notifications::<S>(c),
        Section::Sorting => sorting::<S>(c),
        Section::ChooseAi | Section::OtherAi | Section::AboutYou | Section::AiMore if another_macs(c.mail).is_some() => {
            col().key("settings-ai-there").w_full().gap(16.0).child(statement(c)).child(group_card(c.k, "ai-there-grp", None, None, vec![change_there(c.k)]))
        }
        Section::ChooseAi | Section::OtherAi => col().key("settings-choose-ai").w_full().gap(16.0).child(statement(c)).children(choosing_stops(c)).children(ai_choices::<S>(c, section == Section::OtherAi)),
        Section::AiAccounts => group_card(k, "ai-accounts-grp", None, None, c.ai::<S, _>(|a| std::mem::take(&mut a.accounts))),
        Section::AboutYou => group_card(k, "ai-context-grp", None, None, c.ai::<S, _>(|a| a.context.take()).into_iter().collect()),
        Section::AiMore => ai_more::<S>(c),
        Section::Rules => card_box(k, "rules-group", None, crate::parts::rules::section::<S>(k, mail, c.ai::<S, _>(|a| std::mem::take(&mut a.learned)))),
        Section::Inbox => inbox::<S>(c),
        Section::Writing => one("settings-writing", &["signatures", "addresses", "snippets"]),
        Section::Signatures => card_box(k, "signatures-page", None, signatures::<S>(k, mail, c.composer, None).unwrap_or_else(|| note(k, "None of your accounts here can send mail yet."))),
        Section::Snippets => col()
            .key("settings-snippets")
            .w_full()
            .gap(12.0)
            .child(note(k, "Type ; and a snippet's name while you write to put it in.").px(4.0).py(0.0))
            .child(card_box(k, "snippets-group", None, crate::parts::snippets::section::<S>(k, mail, c.composer))),
        Section::Look => col().key("settings-look").w_full().gap(16.0).children(card::<S>(c, "look-often", &["mode", "colors", "text-size"])).children(card::<S>(c, "look-layout", &["mail-opens", "folder-list", "row-lines", "list-dividers", "less-motion"])).children(card::<S>(c, "look-reset", &["reset-look"])),
        Section::Colors => colors::<S>(c),
        // A sheet of its own (`sheet`).
        Section::Phone => col(),
        Section::More => more::<S>(c),
        Section::Keys => keyboard_section::<S>(k, c.w),
        Section::Pictures => pictures::<S>(c),
        Section::Blocked => card_box(k, "privacy-blocked", None, crate::parts::quiet::blocked::<S>(k, mail).unwrap_or_else(|| note(k, "No one is blocked. You block someone from a mail of theirs.").key("blocked-heading"))),
        Section::Opening => {
            let rows = item::<S>(c, "open-at-login", false).into_iter().chain(login_note::<S>(c)).chain(["keep-running", "email-links"].iter().filter_map(|id| item::<S>(c, id, false))).collect();
            group_card(k, "mac-system", None, None, rows)
        }
        Section::Agents => card_box(k, "advanced-agents", None, crate::parts::agents::section::<S>(k, mail, c.agents)),
        Section::Clients => card_box(k, "clients-heading", None, accounts::clients_block::<S>(k, mail, c.accounts, (c.w - 140.0).max(200.0)).unwrap_or_else(|| note(k, "None. Aplos asks for one when an account needs it to sign in."))),
        Section::About => one("general-app", &["updates", "report"]),
    }
}

// ---------------------------------------------------------------------------------------------
// The search

/// Goes to where a setting lives, its name marked there.
fn jump<S: AiSettingsHost>(s: &mut S, id: &'static str, tx: &mut Tx) {
    let (section, key) = place(id);
    match id {
        "addresses" => go(s, &Go::Addresses, tx),
        "devices" => go(s, &Go::Devices, tx),
        _ => {
            go(s, &Go::To(section), tx);
            mark_section(Some(key.to_owned()));
            tx.scroll_into_view(key);
        }
    }
}

fn search_field<S: AiSettingsHost>(k: &Kit, search: &TextEdit, first: Option<&'static str>) -> El {
    let i = theme::ink(k.dark);
    let input = rune::text_input(search, ty::CONTROL)
        .key(SEARCH_KEY)
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .color(i.text)
        .placeholder("Search, in your own words", i.faint)
        .caret(i.text, k.selection())
        .label("Search settings")
        .on_edit(|s: &mut S| s.settings_search_edit())
        .on_input_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| match ev.key {
            rune::Key::Escape if !s.settings_search().text.is_empty() => {
                *s.settings_search_edit() = TextEdit::new("");
                s.settings_search_edit().focused = true;
                true
            }
            rune::Key::Enter => first.is_some_and(|id| {
                jump(s, id, tx);
                true
            }),
            _ => false,
        });
    let end = if search.text.is_empty() {
        (!theme::frame::touch()).then(|| keycap::chip(k, "/"))
    } else {
        let clear = row().key("settings-search-clear").size(22.0, 22.0).center().radius(6.0).hover(i.hover).child(icon(&icons::CLOSE, 11.0).color(i.muted).a11y_hidden());
        Some(press::<S>(k, clear, "Clear search", |s, tx| {
            *s.settings_search_edit() = TextEdit::new("");
            tx.focus(SEARCH_KEY, true);
        }))
    };
    let well = row()
        .key("settings-search-well")
        .w_full()
        .h(38.0)
        .pl(12.0)
        .pr(8.0)
        .gap(9.0)
        .center_y()
        .radius(theme::craft::WELL)
        .child(icon(&glyphs::SEARCH, 15.0).color(i.muted).a11y_hidden())
        .child(input)
        .children(end);
    theme::craft::well(well, k.dark)
}

fn results<S: AiSettingsHost>(c: &Ctx, found: &finder::Found) -> El {
    let i = theme::ink(c.k.dark);
    let rows: Vec<El> = found.ids.iter().filter_map(|id| item::<S>(c, id, true)).collect();
    let say = |big: String, small: &str| {
        col()
            .key("settings-search-said")
            .role("status")
            .w_full()
            .px(4.0)
            .pt(if rows.is_empty() { 40.0 } else { 6.0 })
            .gap(3.0)
            .child(text(big).font(weight(ty::CONTROL, 560.0)).color(i.text).wrap().w_full())
            .child(text(small.to_owned()).font(ty::META).color(i.muted).wrap().w_full())
    };
    let said = match (found.missing, rows.is_empty()) {
        (Some(what), true) => Some(say(format!("Aplos has no setting for {what}."), "")),
        (Some(what), false) => Some(say(format!("Aplos has no setting for {what}."), "These come closest:")),
        (None, true) => Some(say("Nothing in Settings for that.".to_owned(), "Say it another way, such as “text too small” or “stop buzzing at night”.")),
        (None, false) => None,
    };
    let n = rows.len();
    col()
        .key("settings-search-results")
        .w_full()
        .gap(14.0)
        .children(said)
        .children((n > 0).then(|| group_card(c.k, "settings-found", None, None, rows).role("group").label(crate::words::plural(n, "{n} result", "{n} results"))))
}

// ---------------------------------------------------------------------------------------------
// The sheet

const SHEET: (f32, f32) = (580.0, 640.0);

/// × and a press outside: all of Settings goes, however deep one is in it.
pub(super) fn close<S: Host>(s: &mut S) {
    if !s.cancel_remove() {
        s.send_quiet(Event::CloseOverlay);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn sheet<S: AiSettingsHost>(
    k: &Kit,
    mail: &Mail,
    accounts: &Accounts,
    mac: &MacState,
    composer: &crate::compose::Composer,
    remote: &crate::remote::Remote,
    phone: &crate::phone::Phone,
    servers: &crate::servers::Servers,
    section: Section,
    search: &TextEdit,
    width: f32,
    height: f32,
    layer: &mut Vec<El>,
    agents: &crate::agents::Agents,
) {
    let i = theme::ink(k.dark);
    let safe = theme::frame::safe();
    let narrow = width < 520.0;
    let (edge, pad) = if narrow { (8.0, 14.0) } else { (24.0, 24.0) };
    let w = SHEET.0.min(width - edge * 2.0).max(260.0);
    let h = SHEET.1.min(height - safe[0] - safe[2] - edge.min(20.0) * 2.0).max(200.0);
    let c = Ctx { k, mail, accounts, mac, composer, remote, phone, servers, agents, w: w - pad * 2.0 - 2.0, ai: RefCell::new(None) };

    // Your iPhone has a sheet of its own.
    if section == Section::Phone {
        return crate::parts::phone::sheet::<S>(k, mail, phone, width, height, layer);
    }
    // What lies over the pages: another device's, an account's own.
    let over: Option<(String, El)> = if remote.page {
        Some(match &servers.joining {
            Some(j) => (crate::parts::servers::joining_title(j), card_box(k, "subpage-joining", None, crate::parts::servers::joining::<S>(k, mail, c.servers, j))),
            None => ("Your other devices".to_owned(), card_box(k, "subpage-remote", None, crate::parts::remote::page::<S>(k, mail, remote, c.servers))),
        })
    } else {
        accounts.detail.as_ref().and_then(|id| {
            let a = mail.directory().account(id)?;
            let name = a.info.address.clone().unwrap_or_else(|| a.info.name.clone());
            Some((name, card_box(k, "subpage-account", None, accounts::detail::<S>(k, mail, accounts, composer, id)?)))
        })
    };

    let first_page = over.is_none() && section == Section::Front;
    let query = search.text.trim();
    let found = (first_page && !query.is_empty()).then(|| {
        let mut f = finder::find(&search.text);
        f.ids.retain(|id| is_here(&c, id));
        // With no AI on, all that is an AI's comes down to choosing one. (Another Mac's is chosen there.)
        if ai_in_use(mail).is_none() && another_macs(mail).is_none() {
            for id in &mut f.ids {
                if ["ai-sort", "ai-accounts", "about-you", "ai-limit", "ai-models", "ai-thinking"].contains(id) {
                    *id = "ai";
                }
            }
            let mut seen = Vec::new();
            f.ids.retain(|id| !seen.contains(id) && { seen.push(*id); true });
        }
        f
    });
    let title = over.as_ref().map_or_else(|| section.title().to_owned(), |o| o.0.clone());
    let body = match (over, &found) {
        (Some((_, body)), _) => body,
        (None, Some(found)) => results::<S>(&c, found),
        (None, None) => page::<S>(&c, section),
    };
    let field = first_page.then(|| search_field::<S>(k, search, found.as_ref().and_then(|f| f.ids.first().copied())));

    let back = (!first_page).then(|| {
        let b = row().key("settings-back").size(30.0, 30.0).ml(-8.0).center().radius(8.0).hover(i.hover).child(icon(&icons::BACK, 15.0).color(i.muted).a11y_hidden());
        press::<S>(k, b, "Back", |s, _tx| {
            let _went = s.cancel_remove() || s.remote_back();
        })
    });
    let head = row()
        .key("header")
        .w_full()
        .h(62.0)
        .pl(pad)
        .pr(16.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .child(row().gap(6.0).center_y().min_w(0.0).shrink().children(back).child(text(title).key("title").font(TextStyle::new(20.0, 620.0).lh(26.0).tracking(-0.3)).color(i.text).truncate().shrink().min_w(0.0).role("heading")))
        .child(modal_close_button::<S>(k));
    // The field stays while its results scroll.
    let field = field.map(|f| row().key("settings-search-row").w_full().px(pad).pb(14.0).child(f));
    let scroll = col()
        .key("settings-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(20.0)
        .scroll_margin(36.0)
        .focusable(true)
        .tab_index(-1)
        .autofocus()
        .no_focus_ring()
        .child(col().key("settings-body").w_full().px(pad).pt(2.0).pb(26.0).child(body).transition(rune::Transition::none()));
    let inner = col()
        .w_full()
        .h_full()
        .radius(theme::depth::SHEET - 1.0)
        .clip_rounded(theme::depth::SHEET - 1.0)
        .fill(i.page)
        .child(head.transition(rune::Transition::none()).instant_changes())
        .children(field)
        .child(k.scroll_bar(scroll.transition(rune::Transition::none()).instant_changes()));
    let panel = col()
        .key("settings-dialog")
        .role("dialog")
        .label("Settings")
        .w(w)
        .h(h)
        .padding(1.0)
        .radius(theme::depth::SHEET)
        .fill(i.page)
        .border(1.0, i.edge)
        .transition(rune::Transition::none())
        .modal(true, close::<S>)
        .modal_click_outside(true)
        .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            let plain = !(ev.mods.cmd || ev.mods.alt || ev.mods.ctrl);
            // Escape goes one page back, and closes from the first.
            if plain && ev.key == rune::Key::Escape {
                return s.cancel_remove() || s.remote_back();
            }
            let typing = tx.focused().is_some_and(|f| f.ends_with(SEARCH_KEY) || ["ai-", "snippet-", "signature-", "opencode-", "own-address"].iter().any(|p| f.starts_with(p)) || f == "rename-field");
            if plain && !typing && matches!(&ev.key, rune::Key::Text(t) if t == "/") {
                if !first_page {
                    go(s, &Go::To(Section::Front), tx);
                }
                tx.focus_when_shown(SEARCH_KEY, true);
                return true;
            }
            false
        })
        .child(inner);
    let scrim = if k.dark { rune::oklcha(0.0, 0.0, 0.0, 0.50) } else { rune::oklcha(0.18, 0.01, 265.0, 0.20) };
    layer.push(el().key("settings-scrim").absolute(0.0, 0.0).w_full().h_full().fill(scrim).backdrop_blur(3.0).token_motion(k.motion.overlay).a11y_hidden());
    layer.push(col().key("settings-layer").absolute(0.0, 0.0).w_full().h_full().pt(safe[0]).pb(safe[2]).center().transition(rune::Transition::none()).child(k.elevate(panel, &k.elevation.overlay)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The search knows each setting by the id the pages draw it by, and none is without a place.
    #[test]
    fn every_setting_has_a_page() {
        for s in SETTINGS {
            let (section, key) = place(s.0);
            assert!(section != Section::Front && !key.is_empty(), "{} has no page", s.0);
            assert_eq!(section_for_key(key), section, "{key} opens another page than {}'s", s.0);
        }
    }

    /// What the rest of the app opens Settings at: ⌘K, notices, the composer, the sidebar.
    #[test]
    fn every_way_in_lands_where_it_did() {
        use Section as S;
        for (key, section) in [
            ("accounts-heading", S::Accounts),
            ("signatures", S::Accounts),
            ("account-row-work", S::Accounts),
            ("snippets-heading", S::Snippets),
            ("mac-heading", S::Notifications),
            ("quiet-hours", S::Notifications),
            ("appearance-heading", S::Look),
            ("ai-heading", S::Sorting),
            ("ai-learned-rules", S::Rules),
            ("opencode-row", S::ChooseAi),
            ("inbox-heading", S::Inbox),
            ("codes-done", S::Inbox),
            ("auto-archive-signin", S::Inbox),
            ("fold-senders", S::Inbox),
            ("images", S::Pictures),
            ("rules", S::Rules),
            ("keyboard-heading", S::Keys),
            ("theme", S::Colors),
            ("agents-heading", S::Agents),
            ("agents-hooks-heading", S::Agents),
            ("clients-heading", S::Clients),
            ("remote-open", S::More),
            ("advanced", S::More),
        ] {
            assert_eq!(section_for_key(key), section, "{key}");
        }
    }

    /// Back always ends on the first page.
    #[test]
    fn back_leads_out() {
        for s in SETTINGS {
            let (mut at, mut steps) = (place(s.0).0, 0);
            while let Some(up) = at.parent() {
                (at, steps) = (up, steps + 1);
                assert!(steps < 4, "{}", s.0);
            }
        }
    }
}
