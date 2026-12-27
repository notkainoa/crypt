//! Named states for looking at the app without clicking through it: `inbox --snap out.png
//! --scene zen-thread --theme dark` (Rune's headless tooling) or `--list-scenes`. They run
//! on a throwaway profile of the demo mail, each step waiting for the engine's answer.

use inbox_core::model::MailboxId;
use inbox_core::{MailScope, PresetId};
use inbox_api::{Fault, Key, Row};
use rune::TextEdit;

use crate::accounts::{Field, Kind, Status, Step};
use crate::app::App;
use crate::mail::{Event, Item};

/// Settings with accounts of one's own, on the page that has `key`, or with `search` typed.
fn settings_page(s: &mut App, key: &'static str, search: &str) {
    preset(s, PresetId::Column);
    s.mail.show_own();
    s.remote.available = true;
    s.step(if key == "settings-front" { Event::OpenSettings } else { Event::OpenSettingsAt(key) });
    s.step(Event::DismissNotice);
    crate::parts::settings::mark_section(None);
    s.settings_search = TextEdit::new(search);
}

/// Settings › Your iPhone on made-up devices (`Phone::sample`).
fn phone(s: &mut App, state: &str) {
    settings_page(s, if state == "front" { "settings-front" } else { "settings-phone" }, "");
    s.phone = crate::phone::Phone::sample(if state == "front" || state == "phones-off" { "phones" } else { state });
    if state == "phones-off" {
        s.phone.now.tailscale = crate::phone::Tailscale::Off;
        s.phone.now.phones[0].connected = false;
    }
    s.accounts.revision += 1;
}

/// An iPhone connected the new way, and the connection from before with those still on it.
fn old_connection(s: &mut App, used: bool) {
    phone(s, "phones");
    let now = &mut s.phone.now;
    now.phones.truncate(1);
    if used {
        let one = |id: &str, name: &str, days: i64| crate::phone::Device { id: id.to_owned(), name: name.to_owned(), model: None, connected: false, seen_ms: inbox_core::time::now_ms() - days * 86_400_000, added_ms: inbox_core::time::now_ms() - 60 * 86_400_000, old_way: true, here: false };
        now.phones.extend([one("sample-4", "iPhone", 0), one("sample-5", "Safari on Mac", 12)]);
    }
    now.old_way = Some(crate::phone::OldWay { devices: now.phones.iter().filter(|d| d.old_way).map(|d| d.id.clone()).collect(), ready: true });
}

/// As it is once an AI is set up, sorting by itself or not. (The engine's answer is the demo's.)
fn settings_ai(s: &mut App, key: &'static str, by_itself: bool) {
    settings_page(s, key, "");
    s.mail.ai.config = Some(inbox_api::AiConfigView { key_source: inbox_api::KeySource::Keychain, auto_triage: by_itself, daily_tokens_used: 18_400, ..inbox_api::AiConfigView::default() });
}

fn preset(s: &mut App, id: PresetId) {
    s.step(Event::SetPreset(id));
}

/// The conversation in the list with the most messages (the first of those).
fn longest(s: &App) -> Option<Key> {
    let list = s.mail.list();
    let mut best: Option<(usize, &Key)> = None;
    for r in list.held() {
        if let Row::Thread(t) | Row::Member { row: t, .. } = r
            && t.facts.messages >= 2
            && best.is_none_or(|(n, _)| t.facts.messages > n)
        {
            best = Some((t.facts.messages, &t.key));
        }
    }
    best.map(|(_, k)| k.clone())
}

/// Opens the longest conversation with its first message unfolded too.
fn open_longest(s: &mut App) {
    if let Some(key) = longest(s) {
        s.step(Event::Activate(Item::Thread(key)));
        let first = s.mail.reader().page.as_ref().and_then(|p| p.messages.first()).map(|m| m.header.id.clone());
        if let Some(first) = first {
            s.step(Event::ToggleMessage(first));
        }
    }
}

/// The list's `n`th sender's row (from 0).
fn nth_sender(s: &App, n: usize) -> Option<String> {
    s.mail.list().held().iter().filter_map(|r| if let Row::Sender(f) = r { Some(f.id.clone()) } else { None }).nth(n)
}

/// Opens the list's `n`th sender's row, the cursor on it.
fn open_sender(s: &mut App, n: usize) {
    if let Some(id) = nth_sender(s, n) {
        s.step(Event::Sender(id, crate::mail::fold::Act::Toggle));
    }
}

/// Settings on the page of an iCloud account with other addresses: offered, or added.
fn own_addresses(s: &mut App, added: bool) {
    preset(s, PresetId::Column);
    s.step(Event::OpenSettings);
    let others = [("jordan@fieldnote.example", 212, 640), ("hello@fieldnote.example", 38, 171), ("jordan@postbox.example", 9, 94), ("orders@postbox.example", 0, 57)];
    s.mail.show_addresses(std::iter::once("jordan.reed@icloud.example").chain(others.iter().filter(|_| added).map(|o| o.0)).map(str::to_owned).collect(), added.then_some(others[2].0));
    let id = s.mail.directory().accounts.first().map(|a| a.info.id.clone()).unwrap_or_default();
    for (_, address, _) in crate::compose::identities(s.mail.directory(), None) {
        s.composer.signatures.insert(address.to_lowercase(), TextEdit::new(""));
    }
    s.accounts.detail = Some(id.clone());
    s.accounts.own = crate::accounts::OwnAddresses {
        account: id,
        suggested: others.iter().filter(|_| !added).map(|(address, sent, received)| inbox_api::mail::SuggestedAddress { address: (*address).into(), name: String::new(), sent: *sent, received: *received }).map(|s| crate::accounts::Offered::found(s, false)).collect(),
        ..Default::default()
    };
    s.settings_section = crate::parts::settings::Section::Accounts;
    s.accounts.revision += 1;
}

/// The add account form on Google, saying `status`.
fn google(s: &mut App, status: Status) {
    s.step(Event::OpenSettings);
    s.step(Event::AddAccount);
    let f = &mut s.accounts.form;
    f.kind = Kind::Google;
    f.step = Step::Google;
    f.address = TextEdit::new("jordan@example.com");
    f.status = status;
    // As on a computer with a sign-in configuration.
    s.accounts.google_ready = true;
}

/// The add account form, filled in, saying `status`.
fn form(s: &mut App, status: Status) {
    s.step(Event::OpenSettings);
    s.step(Event::AddAccount);
    let f = &mut s.accounts.form;
    f.kind = Kind::Imap;
    f.step = Step::Password;
    f.address = TextEdit::new("test@example.com");
    f.server = TextEdit::new("imap.example.com");
    f.username = TextEdit::new("test@example.com");
    f.password = TextEdit::new("not-a-password").secure();
    f.status = status;
}

fn menu_with(s: &mut App, query: &str) {
    s.step(Event::ToggleCommands);
    s.query = TextEdit::new(query);
    s.step(Event::CommandQuery(query.to_owned()));
}

/// The rule the rules scenes type.
const RULE: &str = "when a promotion arrives, mark it read and mark it done";

fn rule(s: &mut App, act: crate::mail::rules::Act) {
    s.step(Event::Rule(act));
}

fn moves(s: &mut App, n: usize) {
    for _ in 0..n {
        s.step(Event::Move(1));
    }
}

fn scope(s: &mut App, id: &str) {
    s.step(Event::SetScope(MailScope::Mailbox(MailboxId::new(id))));
}

/// Settings › AI's section in a state the engine might have answered: the sheet opened on
/// it, whatever it asked the engine for has landed, and this is what it says.
fn opencode(s: &mut App, status: inbox_api::OpenCode) {
    opencode_with(s, status, "anthropic/claude-sonnet-5-6");
}

/// `writes`: the model chosen for questions and drafts; "" as for a person who connected no
/// provider in OpenCode, and has its free models only.
fn opencode_with(s: &mut App, status: inbox_api::OpenCode, writes: &str) {
    let sorts = "opencode/jev-1.13-free";
    s.scene_choose_opencode(sorts, writes);
    s.step(Event::OpenSettingsAt("opencode-row"));
    s.step(Event::DismissNotice);
    // Chosen as the provider, with the models it would list: two that write (from a provider
    // connected in OpenCode) and those that only sort.
    let model = |id: &str, name: &str, sorts_only: bool| inbox_api::AiModelInfo { id: id.into(), display_name: Some(name.into()), sorts_only, ..Default::default() };
    let mut models = vec![model("anthropic/claude-haiku-5-5", "Claude Haiku 5.5", false), model("anthropic/claude-sonnet-5-6", "Claude Sonnet 5.6", false)];
    if writes.is_empty() {
        models.clear();
    }
    models.extend(status.models.iter().map(|m| model(&format!("{}/{}", m.provider, m.id), &m.name, true)));
    let mut config = s.mail.ai.config.clone().unwrap_or_default();
    config.provider = inbox_api::AiProviderId::OpenCode;
    config.triage_model = sorts.into();
    config.chat_model = writes.into();
    s.mail.ai.config = Some(config);
    s.mail.ai.models.insert(inbox_api::AiProviderId::OpenCode, inbox_api::AiModelsList { provider: inbox_api::AiProviderId::OpenCode, models, source: inbox_api::AiModelsSource::Live, fetched_ms: None, error: None });
    s.mail.set_opencode(status);
}

/// Settings › AI with Apple Intelligence chosen, on a Mac that says this of it.
fn apple(s: &mut App, page: &'static str, state: inbox_api::AppleAiState) {
    let provider = inbox_api::AiProviderId::AppleIntelligence;
    let ready = state == inbox_api::AppleAiState::Ready;
    preset(s, PresetId::Column);
    s.step(Event::OpenSettingsAt(page));
    s.step(Event::DismissNotice);
    s.mail.ai.config = Some(inbox_api::AiConfigView { provider, ..Default::default() });
    s.mail.ai.models_loading.clear();
    s.mail.ai.models.insert(
        provider,
        inbox_api::AiModelsList {
            provider,
            models: provider.default_models(),
            source: if ready { inbox_api::AiModelsSource::Live } else { inbox_api::AiModelsSource::Defaults },
            fetched_ms: None,
            error: (!ready).then(|| state.sentence().to_owned()),
        },
    );
}

/// The models a server offers for a decision, by name.
fn opencode_models() -> Vec<inbox_api::OpenCodeModel> {
    [("jev-1.13-free", "Jev 1.13 Free"), ("jev-1.14", "Jev 1.14"), ("jev-1.13", "Jev 1.13")]
        .into_iter()
        .map(|(id, name)| inbox_api::OpenCodeModel { provider: "opencode".into(), id: id.into(), name: name.into() })
        .collect()
}

fn opencode_status() -> inbox_api::OpenCode {
    inbox_api::OpenCode { on: false, model: None, models: Vec::new(), address: None, absent: false, here: inbox_api::OpenCodeHere::Running, problem: None, resumes_at_ms: None, sorting_off: false, writes: false }
}

/// Accounts whose mail comes through Mac Studio: the first one's here, the second as of when it
/// went, the third with the sign-in offered.
fn through(s: &mut App, keep: usize) {
    use crate::servers::Through;
    preset(s, PresetId::Column);
    s.step(Event::OpenSettings);
    s.mail.sample_own(keep);
    let ids: Vec<String> = s.mail.directory().accounts.iter().map(|a| a.info.id.clone()).collect();
    let mac = || "Mac Studio".to_owned();
    for (n, id) in ids.into_iter().enumerate() {
        let at = inbox_core::time::now_ms() - 26 * 60_000;
        s.accounts.through.insert(id.clone(), if n == 1 { Through::AsOf(at, mac()) } else { Through::Mac(mac()) });
        if n == 2 {
            s.accounts.sign_in_too.insert(id, mac());
        }
    }
}

/// Settings › Servers with a view of the Macs.
fn macs(s: &mut App, view: inbox_api::mesh::MeshView) {
    preset(s, PresetId::Column);
    s.step(Event::OpenSettings);
    s.remote = crate::remote::Remote::sample(false);
    s.servers = crate::servers::Servers::sample(view);
}

fn join(s: &mut App, preview: Option<inbox_api::mesh::JoinPreview>) {
    macs(s, samples::only());
    s.servers.field.focused = preview.is_none();
    let mut j = crate::servers::Joining::default();
    j.preview = preview;
    s.servers.joining = Some(j);
}

/// A message being written to `to`, new or a forward.
fn written_to(s: &mut App, mode: crate::compose::Mode, to: &str) {
    preset(s, PresetId::Column);
    if mode == crate::compose::Mode::Forward
        && let Some(id) = longest(s)
    {
        s.step(Event::Activate(Item::Thread(id)));
    }
    s.step(Event::Compose(mode));
    s.composer.paste_recipients(crate::compose::Field::To, to);
}

const ONE: &str = "Priya Shah <priya.shah@fieldnote.example>, ";
const FIVE: &str = "Priya Shah <priya.shah@fieldnote.example>, Aleksandra Wiśniewska-Kowalczyk <a.wk@fieldnote.example>, Jo <jo@fieldnote.example>, Tomás Ortega <tomas@fieldnote.example>, Hana Sato <hana@fieldnote.example>, ";
const LONG: &str = "the.whole.accounts.receivable.team.for.northern.europe@subsidiaries.fieldnote.example, ";

fn mid_reply(s: &mut App) {
    preset(s, PresetId::Column);
    moves(s, 3);
    if let Some(id) = longest(s) {
        s.step(Event::Activate(Item::Thread(id)));
        s.step(Event::OpenReply);
        s.composer.edit(crate::compose::Field::Body).insert("Half of a reply, with the caret here");
    }
}

/// Made-up Macs.
mod samples {
    use inbox_api::mesh::*;
    pub const STUDIO: &str = "s_b81c22d49e0f7751";
    const AIR: &str = "s_4f2a9c1e0b7d6a33";

    fn server(id: &str, name: &str, kind: ServerKind, state: ServerState) -> ServerView {
        let at = |via, url: &str, trust| Address { via, url: url.to_owned(), trust };
        ServerView { id: id.to_owned(), name: name.to_owned(), kind, key: String::new(), version: "0.2.0".to_owned(), protocol: inbox_api::wire::PROTOCOL, state, seen_ms: Some(inbox_core::time::now_ms() - 26 * 60_000), addresses: vec![at(Via::Tailnet, "wss://100.90.7.1:49741", Trust::Key)] }
    }
    fn standing(server: &str, role: Role, signed_in: bool) -> Standing {
        Standing { server: server.to_owned(), role, signed_in, seq: 88_213, behind_ms: 0, copying: None }
    }
    fn account(id: &str, lead: &str, servers: Vec<Standing>) -> AccountView {
        AccountView { id: id.to_owned(), kind: "google".to_owned(), address: "jordan@example.com".to_owned(), lead: Some(lead.to_owned()), term: 7, servers }
    }
    /// Work is Mac Studio's, Personal this Mac's.
    pub fn connected() -> MeshView {
        MeshView {
            mesh: "m_9f2c41d07a6b3e55".to_owned(),
            revision: 14,
            this: AIR.to_owned(),
            servers: vec![server(AIR, "MacBook Air", ServerKind::Portable, ServerState::Here), server(STUDIO, "Mac Studio", ServerKind::Desktop, ServerState::Connected)],
            accounts: vec![
                account("Work", STUDIO, vec![standing(STUDIO, Role::Lead, true), standing(AIR, Role::Follow, false)]),
                account("Personal", AIR, vec![standing(AIR, Role::Lead, true), standing(STUDIO, Role::Follow, false)]),
            ],
            removed_by: None,
            devices: vec![DeviceView { id: "026c10fd93a074cd".to_owned(), name: "iPad".to_owned(), key: String::new(), added_by: STUDIO.to_owned(), added_ms: 0, removed_ms: None }],
        }
    }
    pub fn only() -> MeshView {
        let mut v = connected();
        v.servers.truncate(1);
        v.accounts.clear();
        v.devices.clear();
        v
    }
    /// Mac Studio is away; `alone`: and it's the only one signed in to Work.
    pub fn unreachable(alone: bool) -> MeshView {
        let mut v = connected();
        v.servers[1].state = ServerState::Unreachable;
        if !alone {
            v.accounts.remove(0);
        }
        v
    }
    pub fn behind() -> MeshView {
        let mut v = unreachable(false);
        v.accounts[0].servers[1].behind_ms = 3 * 86_400_000 + 4_000;
        v
    }
    pub fn copying() -> MeshView {
        let mut v = connected();
        v.accounts[0].servers[1].copying = Some(Copying { done: 12_400, of: 51_000 });
        v
    }
    pub fn took_over() -> MeshView {
        let mut v = connected();
        v.servers[1].state = ServerState::Unreachable;
        v.accounts[0].lead = Some(AIR.to_owned());
        v.accounts[0].servers = vec![standing(AIR, Role::Lead, true), standing(STUDIO, Role::Follow, true)];
        v
    }
    pub fn newer() -> MeshView {
        let mut v = connected();
        v.servers[1].protocol += 1;
        v
    }
    pub fn removed() -> MeshView {
        let mut v = connected();
        v.servers[0].state = ServerState::Removed;
        v.removed_by = Some("Mac Studio".to_owned());
        v
    }
    /// Mac Studio added Old iMac, which added Mac mini: both go with it.
    pub fn invited() -> (MeshView, std::collections::BTreeMap<String, crate::servers::Leaving>) {
        const IMAC: &str = "s_6d0e3a9b41c7f285";
        const MINI: &str = "s_93c1f0e7a25b4d68";
        let mut v = connected();
        v.servers.push(server(IMAC, "Old iMac", ServerKind::Desktop, ServerState::Connected));
        v.servers.push(server(MINI, "Mac mini", ServerKind::Desktop, ServerState::Connected));
        let gone = |c: &[&str], w: &[&str]| crate::servers::Leaving { cascade: c.iter().map(|s| (*s).to_owned()).collect(), with: w.iter().map(|s| (*s).to_owned()).collect() };
        let leaving = [(STUDIO, gone(&[STUDIO, IMAC, MINI], &[IMAC, MINI]))].into_iter().map(|(a, l)| (a.to_owned(), l)).collect();
        (v, leaving)
    }
    pub fn pairing(incoming: bool) -> Pairing {
        Pairing { id: "p1".to_owned(), name: if incoming { "MacBook Air" } else { "Mac Studio" }.to_owned(), incoming, code: Some("482913".to_owned()), state: PairingState::Waiting, expires_in: 118, invite: None }
    }
    fn line(account: &str, action: PlanAction, problem: Option<PlanProblem>) -> PlanLine {
        // Called Workspace there where it's the same mailbox under another name.
        let there = match (action, problem) {
            (PlanAction::CopyThere, _) => None,
            (_, Some(PlanProblem::OtherName | PlanProblem::UnsentWork | PlanProblem::FilingSent)) => Some("Workspace".to_owned()),
            _ => Some(account.to_owned()),
        };
        PlanLine { account: account.to_owned(), address: "jordan@example.com".to_owned(), action, problem, there }
    }
    fn preview(plan: Vec<PlanLine>) -> JoinPreview {
        JoinPreview { server: server(STUDIO, "Mac Studio", ServerKind::Desktop, ServerState::Connected), plan }
    }
    pub fn plan() -> JoinPreview {
        preview(vec![line("Work", PlanAction::CopyHere, None), line("Personal", PlanAction::CopyThere, None), line("Club", PlanAction::Same, None)])
    }
    pub fn plan_problem(p: PlanProblem) -> JoinPreview {
        preview(vec![line("Work", PlanAction::Same, Some(p)), line("Personal", PlanAction::CopyThere, None)])
    }
    pub fn plan_demo() -> JoinPreview {
        preview(vec![line("Work", PlanAction::CopyHere, None)])
    }
}

/// The standing note about the first account's other addresses.
fn addresses_note(s: &mut App) {
    let id = s.mail.directory().accounts[0].info.id.clone();
    s.accounts.found.insert(id.clone(), 3);
    s.accounts.note = Some(id);
    s.accounts.revision += 1;
}

/// Split view chosen, and the keys moved `rows` conversations down the list (none: nothing chosen).
fn split_view(s: &mut App, rows: usize) {
    preset(s, PresetId::Column);
    // The first frame says whether the window has Split's room; the keys before it count as if
    // it had.
    s.mail.set_split_wide(true);
    s.step(Event::SetViewLayout(inbox_core::settings::ViewLayout::Split));
    if rows > 0 {
        // The first press shows the cursor where it rests.
        moves(s, rows + 1);
    }
}

/// A named change to the initial state.
type Scene = (&'static str, fn(&mut App));

/// Every scene: the app's, then the first run's pages (onboard::scenes).
pub fn all() -> &'static [Scene] {
    let mut list = SCENES.to_vec();
    list.extend_from_slice(crate::onboard::scenes::SCENES);
    list.extend_from_slice(crate::onboard::setup::scenes::SCENES);
    Box::leak(list.into_boxed_slice())
}

/// The newest fresh code of the demo mail on a card, then `presses` on it; `n` 2: another beside it.
fn login_card(s: &mut App, presses: &[crate::mail::login_card::Press], n: usize) {
    preset(s, PresetId::Column);
    let cards: Vec<_> = s.mail.signins().iter().filter_map(crate::mail::signin::Found::card).collect();
    let now = rune::time::Instant::now();
    s.mail.show_login_codes(|d| {
        for card in cards.into_iter().take(n).rev() {
            d.arrive(card, now);
        }
    });
    for p in presses {
        s.step(Event::Glance(crate::mail::smart::Act::Card(*p)));
    }
}

pub const SCENES: &[Scene] = &[
    // Column, as the app opens: the cursor on the first conversation.
    ("zen", |s| preset(s, PresetId::Column)),
    ("zen-search", |s| {
        preset(s, PresetId::Column);
        menu_with(s, "sasha");
    }),
    // Studio's Archive, the cursor on its six-message conversation (the polish gate's open-long:
    // a long conversation opens on its newest message).
    ("zen-long", |s| {
        preset(s, PresetId::Column);
        scope(s, "studio:archive");
        let key = s.mail.list().held().iter().find_map(|r| match r {
            Row::Thread(t) | Row::Member { row: t, .. } if t.facts.subject == "A hanging sign for Castell Bakehouse" => Some(t.key.clone()),
            _ => None,
        });
        if let Some(key) = key {
            s.step(Event::Point(Item::Thread(key)));
        }
    }),
    // Column with Settings › Appearance › Opening a conversation set to Crossfade (the polish
    // gate's open-thread-crossfade).
    ("zen-crossfade", |s| {
        preset(s, PresetId::Column);
        s.step(Event::SetOpenMotion(inbox_core::settings::OpenMotion::Crossfade));
    }),
    ("zen-thread", |s| {
        preset(s, PresetId::Column);
        open_longest(s);
    }),
    // Everything with someone (parts/between.rs): someone the person wrote they'd do something for,
    // someone they didn't, and someone there's no mail with.
    ("person", |s| with(s, "ines@fieldnote.example")),
    ("person-plain", |s| with(s, "lucy.brennan@postbox.example")),
    ("person-none", |s| with(s, "nobody.yet@postbox.example")),
    // Needs you as a usual day has it (nothing, one, three): made by marking the demo's others done.
    ("needs-0", |s| needs(s, &[])),
    ("needs-1", |s| needs(s, &["INV-2026-0941"])),
    // Nothing left, or one left, without the strip of sign-ins (parts/peace.rs; APLOS_PLACE names
    // the painted place).
    ("peace", |s| peace(s, &[])),
    ("peace-large", |s| {
        peace(s, &[]);
        s.step(Event::SetTextSize(inbox_core::settings::TextSize::Largest));
    }),
    ("peace-last", |s| peace(s, &["INV-2026-0941"])),
    // Nothing left, and at 3.4 s two emails arrive.
    ("peace-mail", |s| {
        peace(s, &["INV-2026-0941"]);
        let like = s.mail.list().held().iter().find_map(|r| if let Row::Thread(t) = r { Some(t.clone()) } else { None });
        peace(s, &[]);
        s.arrivals_demo = Some(crate::app::ArrivalsDemo { stage: 1, like });
    }),
    // Empty here, but no mail can come in: said, and never as peace.
    ("peace-unreachable", |s| {
        peace(s, &[]);
        trouble(s, inbox_api::TroubleKind::Unavailable, Some("serverUnreachable"));
    }),
    ("peace-offline", |s| {
        peace(s, &[]);
        let now = s.mail.clock().now_ms;
        s.mail.show_offline(now - 3 * 3_600_000);
    }),
    ("needs-3", |s| needs(s, USUAL)),
    ("needs-3-keys", |s| {
        needs(s, USUAL);
        moves(s, 1);
    }),
    // The first start after the sorting changed.
    ("needs-sorted-again", |s| {
        needs(s, USUAL);
        let at_ms = s.mail.clock().now_ms;
        let moved = inbox_api::SortedAgain { at_ms, came: 2, left: 18, came_keys: s.mail.list().held().iter().filter_map(|r| if let Row::Thread(t) = r { Some(t.key.clone()) } else { None }).skip(1).collect(), to_updates: 16, done: true };
        s.mail.ai.status = Some(inbox_api::TriageStatus { sorted_again: Some(moved), ..Default::default() });
    }),
    // The first inbox after "Not now" about AI: who sorted it, and the way to add one.
    ("needs-sorted-here", |s| {
        needs(s, USUAL);
        s.mail.ai.config = Some(inbox_api::AiConfigView::default());
        s.onboard.arrived_at = Some(0.0);
        s.onboard.dock_in = true;
    }),
    // Its worst case: names, summaries and reasons far too long, and one with none of them.
    ("needs-long", |s| {
        needs(s, USUAL);
        s.mail.sample_rows(|n, t| {
            let (name, summary) = match n {
                0 => ("Wolfeschlegelsteinhausenbergerdorff-Featherstonehaugh Partnership (Accounts Receivable, Northern Region)", Some("Unpaid ".to_owned() + &"consolidated intercompany reconciliation adjustment ".repeat(5))),
                1 => ("\u{4f50}\u{85e4}\u{3000}\u{5065}\u{592a}\u{90ce}", Some("\u{62ff}".repeat(80))),
                _ => ("averyveryverylongaddresswithnobreaksanywhereinit@subdomain.of.a.subdomain.example", None),
            };
            t.participants = name.to_owned();
            t.facts.sender = name.to_owned();
            t.lead = name.to_owned();
            for p in &mut t.people {
                p.name = name.to_owned();
            }
            if summary.is_none() {
                t.facts.subject = String::new();
            }
            if let Some(r) = &mut t.triage {
                r.short_summary = summary;
                r.triage_rev += 1000;
            }
        });
    }),
    // A likely scam on its row in Updates.
    ("needs-warning", |s| {
        tab_with(s, "Quick favour");
    }),
    // Split view (shell/split.rs), as Settings › Appearance › View chooses it: the keys on the
    // third conversation, which reads beside the list. A window narrower than Split's width
    // draws the same state as Zen (split-view-narrow is for capturing at such a size).
    ("split-view", |s| split_view(s, 2)),
    ("split-view-narrow", |s| split_view(s, 2)),
    // Nothing chosen yet: the reader's quiet line.
    ("split-view-empty", |s| split_view(s, 0)),
    // Its longest conversation read beside the list, the keys in it (Return's open).
    ("split-view-thread", |s| {
        split_view(s, 0);
        open_longest(s);
    }),
    ("zen-menu", |s| {
        preset(s, PresetId::Column);
        s.step(Event::ToggleCommands);
    }),
    ("zen-nav", |s| {
        preset(s, PresetId::Column);
        menu_with(s, "inbox");
    }),
    ("zen-drawer", |s| {
        preset(s, PresetId::Column);
        s.step(Event::ToggleSwitcher);
    }),
    ("zen-account", |s| {
        preset(s, PresetId::Column);
        scope(s, "work:inbox");
    }),
    ("zen-empty", |s| {
        preset(s, PresetId::Column);
        scope(s, "club:inbox");
        for _ in 0..40 {
            s.step(Event::Archive);
        }
        s.step(Event::DismissNotice);
    }),
    ("zen-starred", |s| {
        preset(s, PresetId::Column);
        s.step(Event::SetScope(MailScope::Starred));
    }),
    ("zen-stacks", |s| {
        preset(s, PresetId::Column);
        let stack = s.mail.list().items().iter().position(|e| matches!(e, Item::Stack(_)));
        if let Some(at) = stack {
            moves(s, at);
        }
    }),
    ("zen-reply", |s| {
        preset(s, PresetId::Column);
        if let Some(id) = longest(s) {
            s.step(Event::Activate(Item::Thread(id)));
            s.step(Event::OpenReply);
        }
    }),
    ("zen-compose", |s| {
        preset(s, PresetId::Column);
        s.step(Event::Compose(crate::compose::Mode::New));
    }),
    // Pre-send ask: a file spoken of and not there, and no subject, caught once on Send.
    ("zen-compose-ask", |s| {
        preset(s, PresetId::Column);
        s.step(Event::Compose(crate::compose::Mode::New));
        s.composer.pick(crate::compose::Field::To, "Priya Shah <priya.shah@gmail.com>".to_owned());
        s.composer.edit(crate::compose::Field::Body).replace_text("Hi Priya,\n\nThanks for sending over the draft. I've attached the new timeline and will share final numbers before Friday.\n\nBest,\nJordan".to_owned());
        s.composer.edited(crate::compose::Field::Body);
        s.step(Event::SendMessage);
    }),
    ("compose-one", |s| written_to(s, crate::compose::Mode::New, ONE)),
    ("compose-five", |s| written_to(s, crate::compose::Mode::New, FIVE)),
    ("compose-long", |s| written_to(s, crate::compose::Mode::New, LONG)),
    ("forward-one", |s| written_to(s, crate::compose::Mode::Forward, ONE)),
    ("zen-find", |s| {
        preset(s, PresetId::Column);
        s.step(Event::FindWith("planning".into()));
    }),
    ("zen-undo", |s| {
        preset(s, PresetId::Column);
        s.step(Event::Archive);
    }),
    ("zen-settings", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettings);
    }),
    // An iCloud account whose own mail names other addresses of the person's.
    ("settings-own-addresses", |s| own_addresses(s, false)),
    // The step after adding an account, on the sheet; and later, in a notice.
    ("add-own-addresses", |s| {
        s.step(Event::OpenSettings);
        s.step(Event::AddAccount);
        crate::onboard::scenes::asking(s);
    }),
    ("own-addresses-later", |s| {
        preset(s, PresetId::Column);
        addresses_note(s);
    }),
    ("own-addresses-later-split", |s| {
        split_view(s, 2);
        addresses_note(s);
    }),
    // From's list, with an address the server refused the last message from.
    ("compose-from-refused", |s| {
        written_to(s, crate::compose::Mode::New, ONE);
        s.mail.show_addresses(["jordan.reed@icloud.example", "jordan@fieldnote.example", "jordan@postbox.example"].map(str::to_owned).to_vec(), Some("jordan@postbox.example"));
        let account = s.mail.directory().accounts[0].info.id.clone();
        if let Some(d) = s.composer.draft.as_mut() {
            d.account = account;
            d.fields.from = "jordan@postbox.example".to_owned();
        }
        s.composer.from_open = true;
    }),
    ("settings-own-addresses-typed", |s| {
        own_addresses(s, true);
        s.accounts.own.typing = true;
        s.accounts.form.own_address = TextEdit::new("jordan");
        s.accounts.own.problem = Some(crate::words::OWN_ADDRESS_WHOLE);
    }),
    ("settings-own-addresses-added", |s| own_addresses(s, true)),
    // Settings › Remote access, on, and with a link to connect a device.
    ("settings-remote", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettings);
        s.remote = crate::remote::Remote::sample(false);
    }),
    ("settings-remote-link", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettings);
        s.remote = crate::remote::Remote::sample(true);
    }),
    ("settings-remote-password", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettings);
        s.remote = crate::remote::Remote::sample(false);
        s.remote.password = Some("sample-Xy7_fQ2mW9-kL4tR8vB1nZ6pC".to_owned());
        s.remote.shown = true;
        s.remote.confirming = true;
    }),
    ("settings-remote-failed", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettings);
        s.remote = crate::remote::Remote::sample(false);
        s.remote.failed(String::from("No space left on device (os error 28)"));
        s.remote.page = true;
    }),
    ("settings-remote-row", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettings);
        s.remote.available = true;
    }),
    // Settings › Servers: each line a Mac can have, and adding, connecting, joining and removing one.
    ("servers-connected", |s| macs(s, samples::connected())),
    ("servers-unreachable", |s| macs(s, samples::unreachable(false))),
    ("servers-alone", |s| macs(s, samples::unreachable(true))),
    ("servers-behind", |s| macs(s, samples::behind())),
    ("servers-copying", |s| macs(s, samples::copying())),
    ("servers-took-over", |s| macs(s, samples::took_over())),
    ("servers-newer", |s| macs(s, samples::newer())),
    ("servers-removed", |s| macs(s, samples::removed())),
    ("servers-only", |s| macs(s, samples::only())),
    ("servers-rename", |s| {
        macs(s, samples::connected());
        let mut edit = TextEdit::new("Ryan's MacBook Air");
        edit.focused = true;
        s.servers.renaming = Some(edit);
    }),
    ("servers-off", |s| {
        macs(s, samples::only());
        s.servers.off = Some("other_computer".to_owned());
    }),
    ("servers-refused", |s| {
        macs(s, samples::only());
        s.servers.problem = Some(crate::words::refused("in_another"));
    }),
    ("servers-reach", |s| {
        macs(s, samples::connected());
        s.servers.reach_open = true;
    }),
    ("servers-remove", |s| {
        macs(s, samples::connected());
        s.servers.confirm = Some(samples::STUDIO.to_owned());
    }),
    ("servers-remove-with", |s| {
        let (v, leaving) = samples::invited();
        macs(s, v);
        s.servers.leaving = leaving;
        s.servers.confirm = Some(samples::STUDIO.to_owned());
    }),
    ("servers-invitation", |s| {
        macs(s, samples::only());
        s.servers.sample_invitation("inbox://join/eyJtIjoibV85ZjJjNDFkMDdhNmIzZTU1IiwicyI6InNfYjgxYzIyZDQ5ZTBmNzc1MSIsImMiOiJzYW1wbGUtY29kZSJ9");
    }),
    ("servers-offer", |s| {
        macs(s, samples::only());
        s.servers.offers.offers.push(inbox_api::mesh::Offer { id: "o1".into(), name: "Mac Studio".into() });
    }),
    ("servers-asked", |s| {
        macs(s, samples::only());
        s.servers.asked = Some(samples::pairing(false));
    }),
    ("servers-asking", |s| {
        macs(s, samples::only());
        s.servers.offers.pairings.push(samples::pairing(true));
    }),
    ("servers-join", |s| join(s, None)),
    ("servers-join-wrong", |s| {
        join(s, None);
        s.servers.field = TextEdit::new("https://example.com");
        if let Some(j) = &mut s.servers.joining {
            j.problem = Some(crate::words::NOT_AN_INVITATION.to_owned());
        }
    }),
    ("servers-join-expired", |s| {
        join(s, None);
        s.servers.field = TextEdit::new("inbox://join/eyJtIjoibV85ZjJjNDFkMDdhNmIzZTU1In0");
        if let Some(j) = &mut s.servers.joining {
            j.problem = Some(crate::words::INVITATION_REFUSED.to_owned());
        }
    }),
    ("servers-join-plan", |s| join(s, Some(samples::plan()))),
    ("servers-join-other-name", |s| join(s, Some(samples::plan_problem(inbox_api::mesh::PlanProblem::OtherName)))),
    ("servers-join-theirs", |s| {
        join(s, Some(samples::plan_problem(inbox_api::mesh::PlanProblem::OtherName)));
        if let Some(j) = &mut s.servers.joining {
            j.theirs.insert("Work".to_owned());
        }
    }),
    ("servers-join-name-taken", |s| join(s, Some(samples::plan_problem(inbox_api::mesh::PlanProblem::NameTaken)))),
    ("servers-join-unsent", |s| join(s, Some(samples::plan_problem(inbox_api::mesh::PlanProblem::UnsentWork)))),
    ("servers-join-demo", |s| join(s, Some(samples::plan_demo()))),
    // The account rows and the drawer's foot: through another Mac, as of when it went, and the
    // sign-in offered once.
    ("servers-through", |s| through(s, 3)),
    ("servers-through-drawer", |s| {
        through(s, 1);
        s.step(Event::CloseOverlay);
        s.step(Event::ToggleSwitcher);
        s.mail.sample_own(1);
    }),
    // Moving to another Mac's server while a conversation is open, its reply half written.
    ("servers-move-before", mid_reply),
    ("servers-move-after", |s| {
        mid_reply(s);
        s.sample_move();
    }),
    ("servers-move-list-before", |s| {
        preset(s, PresetId::Column);
        moves(s, 7);
    }),
    ("servers-move-list-after", |s| {
        preset(s, PresetId::Column);
        moves(s, 7);
        s.sample_move();
    }),
    // Z after it: what was done through the other Mac stays to be undone there.
    ("servers-move-undo", |s| {
        preset(s, PresetId::Column);
        s.step(Event::Archive);
        s.sample_move();
        s.step(Event::Undo);
    }),
    // The keys' coach of the first minutes, on its first lesson, over the list and its floating
    // bar (a new account's own mail starts it; here the demo mail stands in).
    ("coach", |s| {
        preset(s, PresetId::Column);
        s.coach = Some(crate::coach::Coach::new());
    }),
    // One fresh sign-in, the one with a code: the others put away from the strip, as its close
    // does.
    ("signin-one", |s| {
        preset(s, PresetId::Column);
        let all = s.mail.signins();
        let keep = all.iter().find(|f| f.sign.code.is_some()).map(|f| f.key.clone());
        let away: Vec<Key> = all.iter().map(|f| f.key.clone()).filter(|k| Some(k) != keep.as_ref()).collect();
        s.step(Event::Glance(crate::mail::smart::Act::PutAway(away)));
    }),
    // The login code card in the app's window (parts/code_card.rs): as it comes, once its code is
    // copied, its menu, its warning, and two at once.
    ("login-card", |s| login_card(s, &[], 1)),
    ("login-card-copied", |s| login_card(s, &[crate::mail::login_card::Press::Copy(0)], 1)),
    ("login-card-menu", |s| login_card(s, &[crate::mail::login_card::Press::Menu], 1)),
    ("login-card-warning", |s| login_card(s, &[crate::mail::login_card::Press::DidntAsk], 1)),
    ("login-card-two", |s| login_card(s, &[], 2)),
    // The add account form, empty and with each thing it can say.
    ("add-account", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettings);
        s.step(Event::AddAccount);
    }),
    ("add-account-typo", |s| {
        s.step(Event::OpenSettings);
        s.step(Event::AddAccount);
        s.accounts.form.address = TextEdit::new("nora@gmial.com");
        s.accounts.form.typo = Some("gmail.com");
    }),
    ("add-account-testing", |s| form(s, Status::Testing)),
    ("add-account-missing", |s| {
        form(s, Status::Incomplete(Field::Server, "Fill in the server."));
        s.accounts.form.server = TextEdit::new("");
    }),
    ("add-account-port", |s| {
        form(s, Status::Incomplete(Field::Port, "The port is a number, like 993."));
        s.accounts.form.port = TextEdit::new("99x");
    }),
    ("add-account-offline", |s| form(s, Status::Failed(Fault::Offline))),
    ("add-account-password", |s| form(s, Status::Failed(Fault::AuthRequired))),
    ("add-account-certificate", |s| form(s, Status::Failed(Fault::Certificate))),
    ("add-account-taken", |s| form(s, Status::Failed(Fault::Provider(inbox_api::ProviderFailure::local(inbox_api::FailureKind::InvalidRequest, "accountAlreadyHere"))))),
    // Google: one button, the quiet wait, and the paste field only where the browser can't
    // hand the sign-in back.
    ("add-google", |s| google(s, Status::Editing)),
    ("add-google-not-set-up", |s| {
        google(s, Status::Editing);
        s.accounts.google_ready = false;
    }),
    ("add-google-waiting", |s| google(s, Status::Browser)),
    ("add-google-paste", |s| google(s, Status::Paste)),
    ("add-google-failed", |s| google(s, Status::Failed(Fault::AuthRequired))),
    // Settings › AI from its top: the provider, its key and the models.
    // Another Mac's mail in the window: its AI, as that Mac says it.
    ("settings-ai-there", |s| {
        settings_ai(s, "ai-heading", true);
        s.mail.ai.config = Some(inbox_api::AiConfigView {
            provider: inbox_api::AiProviderId::OpenCode,
            auto_triage: true,
            ready: Some(true),
            writes: Some(true),
            phone_may_change: true,
            reader: Some(inbox_api::triage::MailReader::Company("OpenCode".into())),
            what_is_sent: Some("New mail is sent to OpenCode for sorting. Opening a mail that asks you something sends it there too, to suggest replies.".into()),
            ..Default::default()
        });
    }),
    ("settings-ai", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettingsAt("ai-heading"));
        s.step(Event::DismissNotice);
    }),
    // Apple Intelligence chosen there, in the states a Mac can be in.
    ("settings-apple", |s| apple(s, "ai-pick-other", inbox_api::AppleAiState::Ready)),
    ("settings-apple-sorting", |s| apple(s, "ai-heading", inbox_api::AppleAiState::Ready)),
    ("settings-apple-off", |s| apple(s, "ai-pick-other", inbox_api::AppleAiState::SwitchedOff)),
    ("settings-apple-downloading", |s| apple(s, "ai-pick-other", inbox_api::AppleAiState::Downloading)),
    ("settings-apple-not-this-mac", |s| apple(s, "ai-pick-other", inbox_api::AppleAiState::NotThisMac)),
    // Settings › AI, in each state it can be in.
    ("settings-opencode", |s| {
        preset(s, PresetId::Column);
        opencode(s, opencode_status());
    }),
    ("settings-opencode-not-running", |s| {
        preset(s, PresetId::Column);
        opencode(s, inbox_api::OpenCode { absent: true, here: inbox_api::OpenCodeHere::Stopped, ..opencode_status() });
    }),
    ("settings-opencode-on", |s| {
        preset(s, PresetId::Column);
        let models = opencode_models();
        opencode(s, inbox_api::OpenCode { on: true, model: models.first().cloned(), models, ..opencode_status() });
    }),
    ("settings-opencode-free", |s| {
        preset(s, PresetId::Column);
        let models = opencode_models();
        opencode_with(s, inbox_api::OpenCode { on: true, model: models.first().cloned(), models, ..opencode_status() }, "");
    }),
    ("settings-opencode-missing", |s| {
        preset(s, PresetId::Column);
        opencode(s, inbox_api::OpenCode { absent: true, here: inbox_api::OpenCodeHere::Missing, ..opencode_status() });
    }),
    ("settings-opencode-starting", |s| {
        preset(s, PresetId::Column);
        opencode(s, inbox_api::OpenCode { absent: true, here: inbox_api::OpenCodeHere::Stopped, ..opencode_status() });
        let m = s.mail.opencode_mut();
        (m.busy, m.starting) = (true, true);
    }),
    ("settings-opencode-old-runs", |s| {
        preset(s, PresetId::Column);
        opencode(s, inbox_api::OpenCode { absent: true, here: inbox_api::OpenCodeHere::Old, ..opencode_status() });
    }),
    ("settings-opencode-old", |s| {
        preset(s, PresetId::Column);
        opencode(s, inbox_api::OpenCode { absent: true, here: inbox_api::OpenCodeHere::Stopped, problem: Some(inbox_api::OpenCodeProblem::Old), ..opencode_status() });
    }),
    ("settings-opencode-limit", |s| {
        preset(s, PresetId::Column);
        let models = opencode_models();
        let resumes_at_ms = s.mail.clock().now_ms + 3 * 60 * 60 * 1000;
        opencode(s, inbox_api::OpenCode { on: true, model: models.first().cloned(), models, resumes_at_ms: Some(resumes_at_ms), ..opencode_status() });
    }),
    ("settings-opencode-other", |s| {
        preset(s, PresetId::Column);
        opencode(s, opencode_status());
        let m = s.mail.opencode_mut();
        m.remote = true;
        m.address = TextEdit::new("http://100.101.4.2:4102");
        m.password = TextEdit::new("sample-8wQ3zR7vN2").secure();
    }),
    ("settings-opencode-refused", |s| {
        preset(s, PresetId::Column);
        opencode(s, inbox_api::OpenCode { address: Some("http://100.101.4.2:4102".into()), problem: Some(inbox_api::OpenCodeProblem::Password), ..opencode_status() });
    }),    // The attachment browser (mail/browse.rs): every file, one person's, one conversation's, a
    // search's, and the right column's line for a person's files.
    ("files-all", |s| {
        preset(s, PresetId::Column);
        s.step(Event::Files(crate::mail::browse::Act::All));
    }),
    ("files-person", |s| {
        preset(s, PresetId::Column);
        s.step(Event::Files(crate::mail::browse::Act::FromPerson { name: "Lumen Energy".into(), address: "statements@lumenenergy.example".into() }));
    }),
    ("files-conversation", |s| {
        preset(s, PresetId::Column);
        s.step(Event::FindWith("wedding ".into()));
        s.step(Event::OpenCursor);
        let key = s.mail.open_key().cloned();
        if let Some(key) = key {
            s.step(Event::Files(crate::mail::browse::Act::InConversation(key)));
        }
    }),
    ("files-search", |s| {
        preset(s, PresetId::Column);
        s.step(Event::FindWith("invoice ".into()));
        s.step(Event::Files(crate::mail::browse::Act::InSearch));
    }),
    ("files-moved", |s| {
        preset(s, PresetId::Column);
        s.step(Event::Files(crate::mail::browse::Act::All));
        s.step(Event::Files(crate::mail::browse::Act::Move(1)));
        s.step(Event::Files(crate::mail::browse::Act::Rows(1)));
    }),
    ("files-menu", |s| {
        preset(s, PresetId::Column);
        menu_with(s, "files");
    }),
    // Knowing the mail: Settings › AI open over the inbox, for a script to press Connect
    // (this Mac's OpenCode as XDG_STATE_HOME has it: a stand-in in tests) and then ask.
    ("know-opencode", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettingsAt("opencode-row"));
    }),
    // Draft with OpenCode (write.rs): this Mac's OpenCode connected (a stand-in in proofs, named
    // by XDG_STATE_HOME), Ana's "Saturday?" open; a script presses ⌘J.
    ("write-reply", |s| {
        preset(s, PresetId::Column);
        // (With a model picked for writing; connecting then turns sorting by itself off again.)
        s.scene_sort_with_opencode("standin/writes");
        s.write_scene("Saturday?", true);
    }),
    // The same before Settings › AI is connected: ⌘J says so, with Connect….
    ("write-reply-off", |s| {
        preset(s, PresetId::Column);
        s.write_scene("Saturday?", false);
    }),
    // Reply chips (mail/chips.rs): OpenCode connected as for write-reply, Marcus's "Lunch?" open;
    // its short replies come under the reply box once OpenCode answers.
    ("chips-reply", |s| {
        preset(s, PresetId::Column);
        // Connected first: connecting turns sorting by itself off, and these come only with it on.
        s.write_scene("Saturday?", true);
        s.scene_sort_with_opencode("standin/writes");
        s.write_scene("Lunch?", false);
    }),
    // Snippets (snippets.rs): three of them, Theo's message open (a script presses R, types ";de"
    // and Tab), or Settings › Snippets with one open.
    ("snippets-compose", |s| {
        preset(s, PresetId::Column);
        s.snippets_scene(true);
    }),
    ("snippets-settings", |s| {
        preset(s, PresetId::Column);
        s.snippets_scene(false);
    }),
    // Autopilot rules: the command menu reading a sentence as one, its sheet with what it
    // matches, Settings › Rules with a rule kept and what it did, and with none.
    ("rules-menu", |s| {
        preset(s, PresetId::Column);
        menu_with(s, RULE);
    }),
    ("rules-sheet", |s| {
        preset(s, PresetId::Column);
        rule(s, crate::mail::rules::Act::New(RULE.to_owned()));
    }),
    ("rules-edit", |s| {
        use crate::mail::rules::Act;
        preset(s, PresetId::Column);
        s.step(Event::OpenSettings);
        rule(s, Act::New(RULE.to_owned()));
        rule(s, Act::Also(true));
        rule(s, Act::Primary);
        s.step(Event::OpenSettingsAt(crate::mail::rules::SECTION));
    }),
    // The sentence read by OpenCode's model: connected to a typed server (a stand-in at
    // 127.0.0.1:4196 in proofs), the sheet open on words the plain reading leaves over.
    ("rules-model", |s| {
        preset(s, PresetId::Column);
        s.scene_connect_opencode("http://127.0.0.1:4196", "standin");
        s.scene_sort_with_opencode("standin/writes");
        rule(s, crate::mail::rules::Act::New("anything Stripe sends me about money should go under Finance and out of my inbox".to_owned()));
    }),
    ("rules-empty", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettingsAt(crate::mail::rules::SECTION));
    }),
    // The person's own splits (mail/splits.rs): ⌘K's New split row, one made and on screen, and
    // two counting beside Important.
    ("splits-menu", |s| {
        preset(s, PresetId::Column);
        menu_with(s, "from:forgeline.example");
    }),
    ("splits-tab", |s| {
        preset(s, PresetId::Column);
        s.step(Event::Split(crate::mail::splits::Act::New("from:forgeline.example".into())));
    }),
    ("splits-tabs", |s| {
        preset(s, PresetId::Column);
        s.step(Event::Split(crate::mail::splits::Act::New("from:forgeline.example".into())));
        s.step(Event::Split(crate::mail::splits::Act::New("subject:receipt".into())));
        s.step(Event::Back);
    }),
    // Smart cards, sign-in codes and the impostor guard (parts/glance.rs, parts/impostor.rs), on
    // the demo's own mail for them (inbox-core data/cards.rs).
    ("cards-list", |s| {
        tab_with(s, "Lumen sign-in");
    }),
    // A promotion whose HTML paints its own ground (#f4f4f2 round a 580 pt design): what the
    // reader does with a newsletter's colour beside the reading column.
    ("thread-promo", |s| {
        for words in ["Winter sale", "Everything for the garden", "Get your home ready", "New in: hand tools", "New this month on Sparrow", "Your year on Sparrow", "The winter blend", "Free mug"] {
            if let Some(key) = tab_with(s, words) {
                s.step(Event::Activate(Item::Thread(key)));
                return;
            }
        }
    }),
    ("cards-code", |s| open_subject(s, "Lumen sign-in")),
    ("cards-package", |s| open_subject(s, "Arriving today")),
    ("cards-receipt", |s| open_subject(s, "Your receipt from")),
    ("cards-flight", |s| open_subject(s, "Your trip to New York")),
    ("cards-booking", |s| open_subject(s, "Lantern Quartet")),
    ("cards-invoice", |s| open_subject(s, "Invoice INV-2041")),
    ("cards-impostor", |s| open_subject(s, "Quick favour")),
    ("cards-lookalike", |s| open_subject(s, "password expires today")),
    ("cards-tracker", |s| open_subject(s, "Fieldnotes Weekly")),
    ("cards-settings", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettingsAt("codes-done"));
        s.step(Event::DismissNotice);
    }),
    // The cursor on the sign-in code's row, Settings open at the choice to mark it done once copied.
    ("cards-done-after-copy", |s| {
        tab_with(s, "Lumen sign-in");
        s.step(Event::OpenSettingsAt("codes-done"));
        s.step(Event::DismissNotice);
    }),
    // Settings › Agents, before any agent has connected, and with two that have.
    ("settings-agents", |s| {
        preset(s, PresetId::Column);
        s.remote.available = true;
        s.agents = crate::agents::Agents::sample(Vec::new());
        s.step(Event::OpenSettingsAt("agents-heading"));
        s.step(Event::DismissNotice);
    }),
    ("settings-agents-clients", |s| {
        preset(s, PresetId::Column);
        s.remote.available = true;
        let (tonight, yesterday) = (s.mail.clock().at(0, 21, 41), s.mail.clock().at(-1, 10, 12));
        let client = |id: &str, name: &str, send: bool, manage: bool, seen: i64| crate::agents::Client { id: id.to_owned(), name: name.to_owned(), send, manage, first_ms: Some(seen - 86_400_000), seen_ms: Some(seen), scope: inbox_core::scope::Scope::default() };
        s.agents = crate::agents::Agents::sample(vec![client("opencode", "OpenCode", true, false, tonight), client("claude-code", "Claude Code", false, false, yesterday)]);
        s.step(Event::OpenSettingsAt("agents-heading"));
        s.step(Event::DismissNotice);
    }),
    ("settings-agents-other", |s| {
        preset(s, PresetId::Column);
        s.remote.available = true;
        let (tonight, earlier) = (s.mail.clock().at(0, 21, 41), s.mail.clock().at(0, 18, 5));
        let client = |id: &str, name: &str, send: bool, manage: bool, seen: i64| crate::agents::Client { id: id.to_owned(), name: name.to_owned(), send, manage, first_ms: Some(seen - 86_400_000), seen_ms: Some(seen), scope: inbox_core::scope::Scope::default() };
        s.agents = crate::agents::Agents::sample(vec![client("opencode", "OpenCode", true, false, tonight), client("codex", "Codex", false, false, earlier)]);
        s.step(Event::OpenSettingsAt("agents-heading"));
        s.step(Event::DismissNotice);
    }),
    // One agent limited to an account and the Feed, its mail access open.
    ("settings-agents-scope", |s| {
        preset(s, PresetId::Column);
        s.remote.available = true;
        let tonight = s.mail.clock().at(0, 21, 41);
        let first = s.mail.directory().accounts.first().map(|a| a.info.id.to_string());
        let scope = inbox_core::scope::Scope { allowed_accounts: first.map(|id| vec![id]), allowed_splits: Some(vec!["feed".to_owned()]), ..inbox_core::scope::Scope::default() };
        let opencode = crate::agents::Client { id: "opencode".to_owned(), name: "OpenCode".to_owned(), send: true, manage: false, first_ms: Some(tonight - 86_400_000), seen_ms: Some(tonight), scope };
        s.agents = crate::agents::Agents::sample(vec![opencode]);
        s.agents.access = Some("opencode".to_owned());
        s.step(Event::OpenSettingsAt("agents-heading"));
        s.step(Event::DismissNotice);
    }),
    ("settings-agents-hooks", |s| {
        preset(s, PresetId::Column);
        s.remote.available = true;
        let clock = s.mail.clock();
        let (tonight, failed) = (clock.at(0, 21, 41), clock.at(0, 21, 12));
        let opencode = crate::agents::Client { id: "opencode".to_owned(), name: "OpenCode".to_owned(), send: true, manage: false, first_ms: Some(tonight - 86_400_000), seen_ms: Some(tonight), scope: inbox_core::scope::Scope::default() };
        let rfc3339 = |ms: i64| jiff::Timestamp::from_millisecond(ms).map(|t| t.to_string()).ok();
        let run = |state, at: Option<String>, result: Option<&str>| Some(crate::agents::Run { state, at, result: result.map(str::to_owned) });
        let hook = |name: &str, last| crate::agents::Hook { name: name.to_owned(), off: false, last };
        use crate::agents::RunState;
        s.agents = crate::agents::Agents::sample(vec![opencode]);
        s.agents.hooks = vec![
            hook("Beta to my script", run(RunState::Done, rfc3339(tonight), None)),
            hook("Invoices to my session", run(RunState::Waiting, None, Some("Waits for Settings › Sorting and AI: Connect."))),
            hook("Everything to a command", run(RunState::Failed, rfc3339(failed), Some("It exited with 2."))),
        ];
        s.step(Event::OpenSettingsAt("agents-hooks-heading"));
        s.step(Event::DismissNotice);
    }),
    // Actions the service declares (Settings › Agents' worker reads them): in the command menu,
    // a row's right-click menu, and the notice an answer leaves.
    ("actions-menu", |s| {
        preset(s, PresetId::Column);
        s.remote.available = true;
        s.agents.set_actions(crate::agents::Agents::sample_actions(false));
        // "op" finds both in a short list: Send to OpenCode by its name, Copy as Markdown by "copy".
        menu_with(s, "op");
    }),
    ("actions-row-menu", |s| {
        preset(s, PresetId::Column);
        s.remote.available = true;
        s.agents.set_actions(crate::agents::Agents::sample_actions(true));
    }),
    ("actions-notice", |s| {
        preset(s, PresetId::Column);
        s.remote.available = true;
        s.agents.set_actions(crate::agents::Agents::sample_actions(false));
        s.agents_ran(crate::agents::Ran { ok: true, result: "Sent to the OpenCode session ses_x9.".to_owned(), copy: None }, None);
    }),
    // Under the pointer (a script moves it onto the second row): Send to OpenCode and an agent's
    // own action beside Done and Remind me.
    ("actions-hover", |s| {
        preset(s, PresetId::Column);
        s.remote.available = true;
        let tonight = s.mail.clock().at(0, 21, 41);
        let opencode = crate::agents::Client { id: "opencode".to_owned(), name: "OpenCode".to_owned(), send: true, manage: false, first_ms: Some(tonight - 86_400_000), seen_ms: Some(tonight), scope: inbox_core::scope::Scope::default() };
        s.agents = crate::agents::Agents::sample(vec![opencode]);
        s.agents.set_actions(crate::agents::Agents::sample_hover_actions());
    }),
    // The keys on the second row: its fill, and the agents' commands (OpenCode) in the floating
    // bar at the list's foot, where the rows used to lay them over their time.
    ("actions-dock", |s| {
        preset(s, PresetId::Column);
        s.remote.available = true;
        let tonight = s.mail.clock().at(0, 21, 41);
        let opencode = crate::agents::Client { id: "opencode".to_owned(), name: "OpenCode".to_owned(), send: true, manage: false, first_ms: Some(tonight - 86_400_000), seen_ms: Some(tonight), scope: inbox_core::scope::Scope::default() };
        s.agents = crate::agents::Agents::sample(vec![opencode]);
        s.agents.set_actions(crate::agents::Agents::sample_hover_actions());
        moves(s, 2);
    }),
    // Two conversations picked: the floating bar is the selection's actions.
    ("zen-picked", |s| {
        preset(s, PresetId::Column);
        moves(s, 1);
        s.step(Event::TogglePick);
        moves(s, 2);
        s.step(Event::TogglePick);
    }),
    // Settings › This Mac when another app opens email links, and once Inbox does.
    ("settings-mail-links", |s| {
        preset(s, PresetId::Column);
        crate::native::sample_mail_links(s, inbox_mac::MailLinks::Other("Mail".into()));
        s.step(Event::OpenSettings);
    }),
    ("settings-mail-links-inbox", |s| {
        preset(s, PresetId::Column);
        crate::native::sample_mail_links(s, inbox_mac::MailLinks::Inbox);
        s.step(Event::OpenSettings);
    }),
    // The keyboard shortcuts sheet (?) over the list, and scrolled to its end.
    ("zen-shortcuts", |s| {
        preset(s, PresetId::Column);
        s.step(Event::ToggleShortcuts);
    }),
    ("zen-shortcuts-scrolled", |s| {
        preset(s, PresetId::Column);
        s.step(Event::ToggleShortcuts);
        crate::parts::shortcuts::open_at_end();
    }),
    // Aplos Receipts & Records (top-bar category tabs + Export modal).
    ("records", |s| {
        preset(s, PresetId::Column);
        scope(s, inbox_core::views::BUCKET_RECORDS);
    }),
    ("records-export", |s| {
        preset(s, PresetId::Column);
        scope(s, inbox_core::views::BUCKET_RECORDS);
        s.step(Event::OpenReceiptsExport);
    }),
    // Aplos Newsletters (pure list + hover Unsubscribe + Clean up modal).
    ("newsletters", |s| {
        preset(s, PresetId::Column);
        scope(s, inbox_core::views::BUCKET_NEWSLETTERS);
    }),
    ("newsletters-reading", |s| {
        preset(s, PresetId::Column);
        scope(s, inbox_core::views::BUCKET_NEWSLETTERS);
        s.step(Event::Reading(crate::mail::reading::Act::Open));
    }),
    ("newsletters-issue", |s| {
        preset(s, PresetId::Column);
        scope(s, inbox_core::views::BUCKET_NEWSLETTERS);
        s.step(Event::Activate(match s.mail.list().items().into_iter().find(|i| matches!(i, Item::Thread(_))) {
            Some(i) => i,
            None => return,
        }));
    }),
    // The worst realistic mail (inbox-core data/worst.rs; run with INBOX_DEMO_WORST=1): the list
    // as it opens is `zen`; these open its hardest conversations.
    ("worst-long", |s| open_subject(s, "Benachrichtigungseinstellungen")),
    ("worst-crowd", |s| open_subject(s, "All hands: forty people")),
    ("worst-chain", |s| open_subject(s, "the thread that never ends")),
    ("worst-rtl", |s| open_subject(s, "موعد الاجتماع")),
    ("worst-nobody", |s| open_subject(s, "?")),
    ("worst-reply", |s| {
        open_subject(s, "All hands: forty people");
        s.step(Event::Compose(crate::compose::Mode::ReplyAll));
    }),
    // Low-priority mail by sender (INBOX_DEMO_LOUD=3000 for a mailbox's worth of it).
    ("updates", |s| {
        preset(s, PresetId::Column);
        s.step(Event::SetTab(inbox_core::views::HOME_UPDATES));
    }),
    // `#` on a sender with many: it asks first.
    ("updates-delete", |s| {
        preset(s, PresetId::Column);
        s.step(Event::SetTab(inbox_core::views::HOME_UPDATES));
        let most = s.mail.list().held().iter().filter_map(|r| if let Row::Sender(f) = r { Some((f.rest().len(), f.id.clone())) } else { None }).max();
        if let Some((_, id)) = most {
            s.step(Event::Point(crate::mail::Item::Sender(id.clone())));
            s.step(Event::Sender(id, crate::mail::fold::Act::Delete));
        }
    }),
    ("updates-open", |s| {
        preset(s, PresetId::Column);
        s.step(Event::SetTab(inbox_core::views::HOME_UPDATES));
        open_sender(s, 1);
    }),
    ("everything-else", |s| {
        preset(s, PresetId::Column);
        scope(s, inbox_core::views::BUCKET_EVERYTHING_ELSE);
    }),
    ("everything-else-done", |s| {
        preset(s, PresetId::Column);
        scope(s, inbox_core::views::BUCKET_EVERYTHING_ELSE);
        if let Some(id) = nth_sender(s, 0) {
            s.step(Event::Sender(id, crate::mail::fold::Act::Done));
        }
    }),
    // The same, taken back: every one of them is there again.
    ("everything-else-undone", |s| {
        preset(s, PresetId::Column);
        scope(s, inbox_core::views::BUCKET_EVERYTHING_ELSE);
        if let Some(id) = nth_sender(s, 0) {
            s.step(Event::Sender(id, crate::mail::fold::Act::Done));
            s.step(Event::Undo);
        }
    }),
    // Done in Receipts: the row stays, and the notice says so.
    ("records-done", |s| {
        preset(s, PresetId::Column);
        scope(s, inbox_core::views::BUCKET_RECORDS);
        moves(s, 1);
        s.step(Event::Archive);
    }),
    ("settings-inbox", |s| {
        preset(s, PresetId::Column);
        s.step(Event::OpenSettingsAt("fold-senders"));
    }),
    // T3 Code built-in theme (elevated sidebar + flush mail canvas with crisp square seam).
    ("t3code-inbox", |s| {
        preset(s, PresetId::Column);
        s.step(Event::SetTheme(inbox_core::ThemeId::of(inbox_core::Theme::T3Code)));
        moves(s, 3);
    }),
    ("t3code-split", |s| {
        split_view(s, 0);
        open_longest(s);
        s.step(Event::SetTheme(inbox_core::ThemeId::of(inbox_core::Theme::T3Code)));
    }),
    ("t3code-collapsed", |s| {
        preset(s, PresetId::Column);
        s.step(Event::SetTheme(inbox_core::ThemeId::of(inbox_core::Theme::T3Code)));
        s.step(Event::ToggleSidebar);
    }),
    // The sidebar hidden, and mail that has stopped: the folders' glyph says so.
    ("sidebar-hidden-sign-in", |s| {
        preset(s, PresetId::Column);
        trouble(s, inbox_api::TroubleKind::SignIn, None);
        s.step(Event::ToggleSidebar);
    }),
    ("sidebar-hidden-not-syncing", |s| {
        preset(s, PresetId::Column);
        trouble(s, inbox_api::TroubleKind::Unavailable, Some("serverUnreachable"));
        s.step(Event::ToggleSidebar);
    }),
    // The list has mail, and its account has stopped: the line above it (at 520 wide too).
    ("list-stopped", |s| {
        preset(s, PresetId::Column);
        trouble(s, inbox_api::TroubleKind::Unavailable, Some("serverUnreachable"));
    }),
    // (One account: its own line at the sidebar's foot.)
    ("list-stopped-one", |s| {
        preset(s, PresetId::Column);
        s.mail.show_one();
        trouble(s, inbox_api::TroubleKind::Unavailable, Some("serverUnreachable"));
    }),
    ("list-stopped-sign-in", |s| {
        preset(s, PresetId::Column);
        trouble(s, inbox_api::TroubleKind::SignIn, None);
        s.step(Event::DismissNotice);
    }),
    // An email that can't go before its account is signed in to again, and one that can't be opened.
    ("sent-waits-for-sign-in", |s| {
        preset(s, PresetId::Column);
        trouble(s, inbox_api::TroubleKind::SignIn, None);
        waits(s, "signIn");
        s.step(Event::DismissNotice);
    }),
    ("reader-not-here-imap-off", |s| {
        preset(s, PresetId::Column);
        trouble(s, inbox_api::TroubleKind::SignIn, Some("imapOff"));
        open_of_first(s);
        s.step(Event::DismissNotice);
        s.mail.show_not_here();
    }),
    ("list-stopped-locked", |s| {
        preset(s, PresetId::Column);
        trouble(s, inbox_api::TroubleKind::SignIn, Some("accountLocked"));
        s.step(Event::DismissNotice);
    }),
    ("list-stopped-offline", |s| {
        preset(s, PresetId::Column);
        let now = s.mail.clock().now_ms;
        s.mail.show_offline(now - 3 * 3_600_000);
    }),
    // (One account: its own line at the sidebar's foot.)
    ("list-stopped-offline-one", |s| {
        preset(s, PresetId::Column);
        s.mail.show_one();
        let now = s.mail.clock().now_ms;
        s.mail.show_offline(now - 3 * 3_600_000);
    }),
    ("list-stopped-split", |s| {
        split_view(s, 0);
        open_longest(s);
        trouble(s, inbox_api::TroubleKind::Unavailable, Some("serverUnreachable"));
    }),
    // A folder the server won't open: at its row, and in its account's line in Settings.
    ("folder-refused", |s| {
        preset(s, PresetId::Column);
        s.mail.show_refused();
        s.step(Event::ToggleLabelSection);
    }),
    // (In a narrow window, where the folders are in the drawer.)
    ("folder-refused-drawer", |s| {
        preset(s, PresetId::Column);
        s.mail.show_refused();
        s.step(Event::ToggleLabelSection);
        s.step(Event::ToggleSwitcher);
    }),
    ("folder-refused-settings", |s| {
        preset(s, PresetId::Column);
        s.mail.show_refused();
        s.step(Event::OpenSettingsAt("accounts-heading"));
    }),
    ("sidebar-locked", |s| {
        preset(s, PresetId::Column);
        trouble(s, inbox_api::TroubleKind::SignIn, Some("accountLocked"));
    }),
    ("t3code-thread", |s| {
        preset(s, PresetId::Column);
        s.step(Event::SetViewLayout(inbox_core::settings::ViewLayout::Zen));
        s.step(Event::SetTheme(inbox_core::ThemeId::of(inbox_core::Theme::T3Code)));
        open_longest(s);
    }),
    ("t3code-ask", |s| {
        preset(s, PresetId::Column);
        s.step(Event::SetTheme(inbox_core::ThemeId::of(inbox_core::Theme::T3Code)));
        s.step(Event::OpenUnifiedSearch);
    }),
    // An answer in Ask whose sources were too long to read whole.
    ("ask-read-in-part", ask_read_in_part),
    // Ask while it reads on in mail it was shown the start of.
    ("ask-reading-on", |s| {
        ask_read_in_part(s);
        let chat = &mut s.mail.unified_chat;
        chat.messages.truncate(1);
        chat.awaiting_run_start = true;
        chat.streaming_steps = vec!["Searching your mail".into(), "Reading 3 matching conversations".into(), "Reading the rest of 2 emails".into()];
        chat.streaming_step = chat.streaming_steps.last().cloned();
        chat.rev += 1;
    }),
    ("t3code-settings", |s| {
        preset(s, PresetId::Column);
        s.step(Event::SetTheme(inbox_core::ThemeId::of(inbox_core::Theme::T3Code)));
        s.step(Event::OpenSettingsAt("theme"));
    }),
    // Settings › General with Quiet hours enabled (10:00 PM – 7:00 AM, Every day).
    ("settings-quiet-hours", |s| {
        preset(s, PresetId::Column);
        let qh = inbox_core::QuietHours { enabled: true, ..inbox_core::QuietHours::default() };
        s.step(Event::SetQuietHours(qh));
        s.step(Event::OpenSettingsAt("quiet-hours"));
        s.step(Event::DismissNotice);
    }),
    // Settings, page by page (parts/settings/pages.rs), and what its search finds.
    ("settings-page-front", |s| settings_page(s, "settings-front", "")),
    ("settings-page-accounts", |s| settings_page(s, "accounts-heading", "")),
    ("settings-page-notifications", |s| settings_page(s, "mac-heading", "")),
    ("settings-page-sorting", |s| settings_page(s, "ai-heading", "")),
    ("settings-page-rules", |s| settings_page(s, "rules", "")),
    ("settings-page-inbox-page", |s| settings_page(s, "inbox-heading", "")),
    ("settings-page-writing", |s| settings_page(s, "settings-writing", "")),
    ("settings-page-signatures-page", |s| settings_page(s, "signatures-page", "")),
    ("settings-page-snippets", |s| settings_page(s, "snippets-heading", "")),
    ("settings-page-look", |s| settings_page(s, "appearance-heading", "")),
    ("settings-page-colors", |s| settings_page(s, "theme", "")),
    ("settings-page-more", |s| settings_page(s, "advanced", "")),
    ("settings-page-keys", |s| settings_page(s, "keyboard-heading", "")),
    ("settings-page-pictures", |s| settings_page(s, "images", "")),
    ("settings-page-blocked", |s| settings_page(s, "blocked-heading", "")),
    ("settings-page-opening", |s| settings_page(s, "keep-running", "")),
    ("settings-page-about", |s| settings_page(s, "updates", "")),
    ("settings-page-clients", |s| settings_page(s, "clients-heading", "")),
    ("settings-page-ai-sorts", |s| settings_ai(s, "ai-heading", true)),
    ("settings-page-ai-asked", |s| settings_ai(s, "ai-heading", false)),
    ("settings-page-ai-choose", |s| settings_ai(s, "ai-provider", false)),
    ("settings-page-ai-other", |s| settings_ai(s, "ai-pick-other", false)),
    ("settings-page-ai-more", |s| settings_ai(s, "ai-models", true)),
    ("settings-page-ai-about", |s| settings_ai(s, "ai-personal-context-row", true)),
    ("settings-page-ai-accounts", |s| settings_ai(s, "ai-accounts", true)),
    // Settings › Your iPhone: every state.
    ("phone-start", |s| phone(s, "start")),
    ("phone-missing", |s| phone(s, "missing")),
    ("phone-off", |s| phone(s, "off")),
    ("phone-signed-out", |s| phone(s, "signed-out")),
    ("phone-code", |s| phone(s, "code")),
    ("phone-quiet", |s| phone(s, "quiet")),
    ("phone-offline", |s| phone(s, "offline")),
    ("phone-asking", |s| phone(s, "asking")),
    ("phone-connected", |s| phone(s, "connected")),
    ("phone-sleep", |s| phone(s, "sleep")),
    ("phone-phones", |s| phone(s, "phones")),
    ("phone-phones-off", |s| phone(s, "phones-off")),
    ("phone-sure", |s| phone(s, "sure")),
    // The connection from before: offered, asked about, and with nobody left on it.
    ("phone-old-offer", |s| old_connection(s, true)),
    ("phone-old", |s| {
        old_connection(s, true);
        s.phone.act(crate::phone::Act::AskRemoveOld);
    }),
    ("phone-old-nobody", |s| {
        old_connection(s, false);
        s.phone.act(crate::phone::Act::AskRemoveOld);
    }),
    // Not only phones read the mail, and one that may come hasn't been here yet.
    ("phone-mixed", |s| {
        phone(s, "phones");
        let mut more = s.phone.now.phones.clone();
        (more[1].id, more[1].name, more[1].model, more[1].seen_ms) = ("sample-3".to_owned(), "Safari on iPhone".to_owned(), None, 0);
        s.phone.now.phones.truncate(1);
        s.phone.now.phones.push(more.remove(1));
    }),
    // Something on this Mac itself that reads the mail.
    ("phone-here", |s| {
        phone(s, "phones");
        let d = &mut s.phone.now.phones[1];
        (d.name, d.model, d.here, d.connected) = ("Aplos Mail".to_owned(), None, true, true);
    }),
    ("phone-browser", |s| {
        phone(s, "phones");
        let d = &mut s.phone.now.phones[0];
        (d.name, d.model) = ("Chrome on Windows".to_owned(), None);
        s.phone.now.phones.truncate(1);
    }),
    // Answered and not carried out yet; and a yes over the mail that came to nothing.
    ("phone-answered", |s| {
        phone(s, "asking");
        s.phone.act(crate::phone::Act::Answer(true));
    }),
    ("phone-unsaid", |s| {
        preset(s, PresetId::Column);
        s.phone = crate::phone::Phone::sample("start");
        s.phone.problem = Some(crate::phone::Problem::NotConnected);
    }),
    // The same, and why: on the page, where the next code is up already (or the list, where none helps),
    // and over the mail.
    ("phone-full", |s| {
        phone(s, "code");
        s.phone.problem = Some(crate::phone::Problem::Full);
    }),
    ("phone-full-here", |s| {
        phone(s, "code");
        s.phone.problem = Some(crate::phone::Problem::FullHere);
    }),
    ("phone-marks", |s| {
        phone(s, "phones");
        s.phone.problem = Some(crate::phone::Problem::Marks);
    }),
    ("phone-no-room", |s| {
        phone(s, "phones");
        s.phone.problem = Some(crate::phone::Problem::NoRoom);
    }),
    ("phone-full-mail", |s| {
        preset(s, PresetId::Column);
        s.phone = crate::phone::Phone::sample("start");
        s.phone.problem = Some(crate::phone::Problem::Full);
    }),
    ("phone-full-here-mail", |s| {
        preset(s, PresetId::Column);
        s.phone = crate::phone::Phone::sample("start");
        s.phone.problem = Some(crate::phone::Problem::FullHere);
    }),
    ("phone-marks-mail", |s| {
        preset(s, PresetId::Column);
        s.phone = crate::phone::Phone::sample("start");
        s.phone.problem = Some(crate::phone::Problem::Marks);
    }),
    ("phone-unsure", |s| phone(s, "unsure")),
    ("phone-unsure-mail", |s| {
        preset(s, PresetId::Column);
        s.phone = crate::phone::Phone::sample("unsure");
    }),
    ("phone-problem", |s| {
        phone(s, "sure");
        s.phone.problem = Some(crate::phone::Problem::NotDisconnected);
    }),
    ("phone-no-app", |s| {
        phone(s, "off");
        s.phone.tailscale_app = false;
    }),
    // The question with Settings closed, and of a device that shows no number.
    ("phone-question", |s| {
        preset(s, PresetId::Column);
        s.phone = crate::phone::Phone::sample("asking");
    }),
    ("phone-question-old", |s| {
        preset(s, PresetId::Column);
        s.phone = crate::phone::Phone::sample("asking-old");
    }),
    ("phone-offer", |s| {
        preset(s, PresetId::Column);
        s.coach = Some(crate::coach::Coach { lesson: crate::coach::LESSONS.len(), offering: Some(crate::coach::Offer::Phone), ..crate::coach::Coach::new() });
    }),
    ("phone-front", |s| phone(s, "front")),
    ("phone-find", |s| {
        phone(s, "front");
        s.settings_search = TextEdit::new("get mail on my phone");
    }),
    ("settings-find-night", |s| settings_page(s, "settings-front", "stop buzzing me at night")),
    ("settings-find-small", |s| settings_page(s, "settings-front", "text too small")),
    ("settings-find-gone", |s| settings_page(s, "settings-front", "why is my mail disappearing")),
    ("settings-find-claude", |s| settings_page(s, "settings-front", "use claude")),
    ("settings-find-wrong", |s| settings_page(s, "settings-front", "emails going out from wrong address")),
    ("settings-find-holiday", |s| settings_page(s, "settings-front", "vacation responder")),
    ("settings-find-nonsense", |s| settings_page(s, "settings-front", "banana bread recipe")),
    // Incoming mail arrival showcase: calm at rest, 1 email at 1.2 s, 3-email batch at 3.4 s.
    ("arrivals-demo", |s| {
        preset(s, PresetId::Column);
        s.step(Event::DismissNotice);
        s.arrivals_demo = Some(crate::app::ArrivalsDemo { stage: 0, like: None });
    }),
];

/// Ask with an answer from three conversations, two of them read only in part.
fn ask_read_in_part(s: &mut App) {
    preset(s, PresetId::Column);
    s.step(Event::ToggleAiChat);
    let citations: Vec<inbox_api::AiCitation> = s
        .mail
        .list()
        .held()
        .iter()
        .filter_map(|r| if let Row::Thread(t) = r { Some(t) } else { None })
        .take(3)
        .zip(1..)
        .map(|(t, index)| inbox_api::AiCitation {
            index,
            thread_key: t.key.clone(),
            message_id: None,
            sender: t.lead.clone(),
            subject: t.facts.subject.clone(),
            date_label: format!("Dec {}", 24 - index),
            quote: t.facts.subject.clone(),
            read_in_part: index != 2,
        })
        .collect();
    let turn = |id: &str, role, text: &str, citations| inbox_api::AiChatMessage {
        id: id.into(),
        role,
        text: text.into(),
        citations,
        ..inbox_api::AiChatMessage::default()
    };
    let chat = &mut s.mail.unified_chat;
    chat.messages = vec![
        turn("q", inbox_api::AiChatRole::User, "What's still open before Friday?", vec![]),
        turn("a", inbox_api::AiChatRole::Assistant, "Three things are still open:\n\n- The invoice needs your approval [1].\n- The review is waiting for a time from you [2].\n- The vendor asked who signs the new terms [3].", citations),
        turn("q2", inbox_api::AiChatRole::User, "Did anyone mention the parking permit?", vec![]),
        turn("a2", inbox_api::AiChatRole::Assistant, &format!("None of the emails I was shown mention it.\n\n{}", inbox_api::read_in_part_line(3, false)), vec![]),
    ];
    chat.rev += 1;
}

/// A usual day's three: a bill, an approval and an invitation.
const USUAL: &[&str] = &["INV-2026-0941", "Q3 ", "Conflict viewer design review"];

/// Needs you with only the conversations whose subject has one of `keep`.
fn needs(s: &mut App, keep: &[&str]) {
    preset(s, PresetId::Column);
    for _ in 0..80 {
        let next = s.mail.list().held().iter().find_map(|r| match r {
            Row::Thread(t) if !keep.iter().any(|w| t.facts.subject.contains(w)) => Some(t.key.clone()),
            _ => None,
        });
        let Some(key) = next else { break };
        s.step(Event::ArchiveItem(Item::Thread(key)));
        s.step(Event::DismissNotice);
    }
    s.step(Event::DismissNotice);
}

fn peace(s: &mut App, keep: &[&str]) {
    needs(s, keep);
    let away: Vec<Key> = s.mail.signins().iter().map(|f| f.key.clone()).collect();
    s.step(Event::Glance(crate::mail::smart::Act::PutAway(away)));
    // (Its tab goes with the sign-ins, and the next one would come up.)
    s.step(Event::SetTab(inbox_core::views::HOME_NEEDS_YOU));
}

/// Everything with an address.
fn with(s: &mut App, address: &str) {
    preset(s, PresetId::Column);
    s.step(Event::FindWith(format!("with:{address} ")));
}

/// The first account's mail stopped three hours ago.
fn trouble(s: &mut App, kind: inbox_api::TroubleKind, reason: Option<&'static str>) {
    let now = s.mail.clock().now_ms;
    s.mail.show_trouble(inbox_api::Trouble { kind, since_ms: now - 3 * 3_600_000, attempts: 9, next_attempt_ms: None, reason });
}

/// Opens the newest email of the first account's inbox, the one `trouble` is about.
pub(crate) fn open_of_first(s: &mut App) {
    let inbox = s.mail.directory().accounts.first().map(|a| a.info.id.clone()).and_then(|a| s.mail.directory().boxes.iter().find(|b| b.account == a && b.role == "inbox").map(|b| b.id.clone()));
    if let Some(inbox) = inbox {
        scope(s, &inbox);
        let first = s.mail.list().held().iter().find_map(|r| if let Row::Thread(t) | Row::Member { row: t, .. } = r { Some(t.key.clone()) } else { None });
        if let Some(key) = first {
            s.step(Event::Activate(Item::Thread(key)));
        }
    }
}

/// Sent, with an email of the first account's on top that waits for `reason`.
pub(crate) fn waits(s: &mut App, reason: &str) {
    let Some(account) = s.mail.directory().accounts.first().map(|a| a.info.id.clone()) else { return };
    let fields = crate::compose::Fields { to: vec!["ana@fieldnote.example".into()], subject: "The signed lease".into(), body: "Signed and attached.".into(), ..Default::default() };
    let outbox = &mut s.composer.outbox;
    let d = outbox.begin(&account, false, crate::compose::Mode::New, None, None, fields);
    let id = outbox.send(&d.id, crate::compose::now_ms());
    if let Some(o) = outbox.outgoing.iter_mut().find(|o| Some(o.id) == id) {
        o.draft.engine = true;
        o.state = crate::compose::SendState::Waiting;
        o.why = Some((reason.to_owned(), None));
    }
    s.sync_drafts();
    if let Some(sent) = s.mail.show_sent() {
        scope(s, &sent);
    }
}

/// The inbox's tab that lists a conversation whose subject has `words` (Important, then Other),
/// with the cursor on it.
fn tab_with(s: &mut App, words: &str) -> Option<Key> {
    preset(s, PresetId::Column);
    let tabs = s.mail.tabs().len().max(1);
    for n in 0..=tabs {
        // On none of the inbox's tabs: All mail has it, whatever it was filed as.
        if n == tabs {
            scope(s, "@live");
        }
        let found = s.mail.list().held().iter().position(|r| matches!(r, Row::Thread(t) | Row::Member { row: t, .. } if t.facts.subject.contains(words)));
        if let Some(at) = found {
            let key = match &s.mail.list().held()[at] {
                Row::Thread(t) | Row::Member { row: t, .. } => t.key.clone(),
                _ => return None,
            };
            let item = Item::Thread(key.clone());
            let index = s.mail.list().items().iter().position(|e| *e == item).unwrap_or(0);
            moves(s, index);
            return Some(key);
        }
        s.step(Event::StepTab(1));
    }
    None
}

/// Opens the first conversation whose subject has `words`.
fn open_subject(s: &mut App, words: &str) {
    if let Some(key) = tab_with(s, words) {
        s.step(Event::Activate(Item::Thread(key)));
    }
}
