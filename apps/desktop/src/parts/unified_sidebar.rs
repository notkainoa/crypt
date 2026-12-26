//! Unified right-hand Search (`Cmd+F`), Command Palette (`Cmd+K`), and Multi-Turn Streaming AI
//! Chat Sidebar (`parts/unified_sidebar.rs`).
//!
//! Surface rules (AGENTS.md + Wave 4C P0 locks):
//! - Opaque Tier-1 sibling tray (`380pt`, resizable `320..=520pt`) with `.fill(i.sidebar)` inside
//!   the isolated `clip_rounded` layer — **ZERO `backdrop_blur`** so Rune's 4-blur cap and
//!   `scroll_edge_fade` stay bloom-free.
//! - Header & bottom chat composer sit as fixed siblings OUTSIDE the scroll container.
//! - Multi-turn assistant prose renders with **`rune::rich`** (bold, inline code, bullet lists,
//!   clickable inline `[n]` citations that open the cited thread beside the sidebar WITHOUT
//!   stealing focus).
//! - Deterministic `QueryIntent` highlight + stable `active_row_key` cursor + non-destructive
//!   `Esc` unwind ladder + explicit confirmation cards for tainted/mutating `AiProposedAction`s.

use std::ops::Range;

use inbox_api::{
    AiChatMessage, AiChatMessageStatus, AiChatRole, AiChatScope, AiCitation, AiProposedAction, ConfirmationPolicy, Key, RecentSearchItem,
    SearchHit,
};
use rune::{El, Key as RuneKey, Link, LinkPaint, ScrollSpec, Span, TextEdit, Tx, col, el, icon, rich, row, text};
use rune_kit::{Kit, glyphs};

use crate::host::Host;
use crate::icons;
use crate::mail::ai_state::AiReq;
use crate::mail::unified_chat::{
    DEFAULT_WIDTH_PT, EscOutcome, KEY_ASK_ROW, KEY_SEARCH_ROW, SidebarMode, SubmitMode, UnifiedSidebarState,
    classify_query, default_row_key, email_row_key, sanitize_streaming_text,
};
use crate::mail::{Event, Item, Mail};
use crate::parts::commands::{self, MatchedCommand};
use crate::parts::keycap;
use crate::theme::Craft as _;
use crate::theme::{self, depth, ty, weight};

/// Root element key for the unified right-hand sidebar (`Holder::Unified` matches `"unified-"`).
pub const SIDEBAR_KEY: &str = "unified-ai-sidebar";
/// Single-line Search & Commands input key (register in `app::typing` and `Wanted`).
pub const SEARCH_INPUT_KEY: &str = "unified-search-input";
/// Multi-line AI Chat composer input key (register in `app::typing` and `Wanted`).
pub const CHAT_INPUT_KEY: &str = "unified-chat-input";
/// Scroll container key for State 1/2 results.
pub const SEARCH_SCROLL_KEY: &str = "unified-search-scroll";
/// Scroll container key for State 3 chat transcript (`ScrollSpec { stick_bottom: true }`).
pub const CHAT_SCROLL_KEY: &str = "unified-chat-scroll";
/// Left-edge resize handle key.
pub const RESIZE_KEY: &str = "unified-resize";
/// Chat header History (`≡`) button key — anchor for the floating Chat History popover.
pub const HISTORY_BTN_KEY: &str = "unified-chat-recent";
/// Floating Chat History popover container key.
pub const HISTORY_POPOVER_KEY: &str = "unified-chat-history-popover";

const HYBRID_CMD_LIMIT: usize = 5;
const COMMANDS_ONLY_LIMIT: usize = 12;
/// Initial number of matching emails requested for live Ask sidebar typing results.
pub const UNIFIED_SEARCH_INITIAL_LIMIT: usize = 24;
const UNIFIED_SEARCH_STEP: usize = 24;
const UNIFIED_SEARCH_MAX_LIMIT: usize = 200;
const EMPTY_RECENT_CHATS_LIMIT: usize = 6;
const EMPTY_LAST_SEARCHED_LIMIT: usize = 6;
const LAST_SEARCHED_AVATAR_PT: f32 = 28.0;

/// Bulleted list icon (`≡`) for returning from active chat to Recent chats.
static RECENT_CHATS_ICON: rune::Icon = rune::Icon {
    name: "unified-recent-chats",
    view: 16.0,
    body: r#"<circle cx="3" cy="4.25" r="0.95" fill="currentColor"/><path d="M6 4.25H13.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><circle cx="3" cy="8" r="0.95" fill="currentColor"/><path d="M6 8H13.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/><circle cx="3" cy="11.75" r="0.95" fill="currentColor"/><path d="M6 11.75H13.5" stroke="currentColor" stroke-width="1.25" fill="none" stroke-linecap="round"/>"#,
};

// ---------------------------------------------------------------------------------------------
// Smooth slide-over open/close animation (mirrors `parts/sidebar.rs`, respects Reduce Motion)
// ---------------------------------------------------------------------------------------------

thread_local! {
    /// Active slide animation: `(target_open, from, start_secs, current_progress)`.
    static SLIDE: std::cell::Cell<Option<(bool, f32, f64, f32)>> = const { std::cell::Cell::new(None) };
    /// Last observed resting open state so `step()` catches open/close transitions automatically.
    static LAST_OPEN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Duration of the slide-over open/close glide (200 ms cubic ease-out, zero bounce).
const SLIDE_SECS: f64 = 0.20;

/// Begins a smooth slide-over glide toward `open` from the current visual progress.
pub fn begin_slide(open: bool, now: f64) {
    let from = slide_progress(LAST_OPEN.get().unwrap_or(!open));
    LAST_OPEN.set(Some(open));
    if crate::shell::turn::reduced() {
        SLIDE.set(None);
        return;
    }
    SLIDE.set(Some((open, from, now, from)));
}

/// Advances the Ask sidebar slide-over glide by one frame; returns `true` while animating.
pub fn step(open: bool, now: f64, tx: &mut Tx) -> bool {
    let prev = LAST_OPEN.get();
    if prev != Some(open) {
        let from = match prev {
            None => if open { 1.0 } else { 0.0 },
            Some(was) => slide_progress(was),
        };
        LAST_OPEN.set(Some(open));
        let to = if open { 1.0 } else { 0.0 };
        if prev.is_none() || crate::shell::turn::reduced() || (from - to).abs() < 0.001 {
            SLIDE.set(None);
            return prev.is_some();
        }
        SLIDE.set(Some((open, from, now, from)));
        tx.wake_after(std::time::Duration::ZERO);
        return true;
    }
    let Some((target_open, from, start, _)) = SLIDE.get() else {
        return false;
    };
    let to = if target_open { 1.0 } else { 0.0 };
    let t = if crate::shell::turn::reduced() {
        1.0
    } else {
        ((now - start) / SLIDE_SECS).clamp(0.0, 1.0) as f32
    };
    if t >= 1.0 {
        SLIDE.set(None);
        return true;
    }
    let eased = 1.0 - (1.0 - t).powi(3);
    SLIDE.set(Some((target_open, from, start, from + (to - from) * eased)));
    tx.wake_after(std::time::Duration::ZERO);
    true
}

/// Current slide-over openness in `0.0..=1.0`.
pub fn slide_progress(open: bool) -> f32 {
    if let Some((_, _, _, current)) = SLIDE.get() {
        return current.clamp(0.0, 1.0);
    }
    if open { 1.0 } else { 0.0 }
}

/// Host hooks required by the unified sidebar view (Wave C implements this on `App`).
pub trait UnifiedHost: Host {
    fn unified(&self) -> &UnifiedSidebarState;
    fn unified_mut(&mut self) -> &mut UnifiedSidebarState;
    fn unified_search_edit(&mut self) -> &mut TextEdit;
    fn unified_chat_edit(&mut self) -> &mut TextEdit;
    /// Enqueues an `AiReq` on `Mail::ai` and triggers `pump()`.
    fn unified_ask(&mut self, req: AiReq, tx: &mut Tx);
    /// Enqueues an `AiReq` from callbacks without a `Tx` (e.g. `on_visible_rows` pagination).
    fn unified_ask_quiet(&mut self, req: AiReq);
    /// Opens the in-card Search view pre-filled with `query`; when `focus_search == false`,
    /// keeps keyboard focus in the Ask sidebar chat input.
    fn unified_open_search(&mut self, query: String, focus_search: bool, tx: &mut Tx);
    /// Opens a cited conversation beside the sidebar WITHOUT stealing keyboard focus.
    fn unified_open_citation(&mut self, key: Key, message_id: Option<String>, tx: &mut Tx);
    /// Executes an explicitly confirmed AI proposed action (never auto-executed for tainted actions).
    fn unified_execute_proposal(&mut self, proposal: AiProposedAction, tx: &mut Tx);
    /// Called immediately after the unified Ask sidebar closes (`×`, `Esc`, etc.) so the host can
    /// restore a transiently tucked docked left sidebar on narrow windows.
    fn unified_closed(&mut self, _tx: &mut Tx) {}
    /// Whether a command found in the box is still for the mail it was found for. Said where it isn't.
    fn unified_meant(&mut self, _event: &Event, _tx: &mut Tx) -> bool {
        true
    }
    /// Runs a command found in the box, with what the command menu checks before it runs one.
    fn unified_run(&mut self, event: Event, tx: &mut Tx) {
        self.send(event, tx);
    }
    /// Gives the keys back to the mail: the open conversation, else the list.
    fn unified_focus_mail(&mut self, tx: &mut Tx) {
        tx.focus(crate::parts::list::KEY, false);
    }
}

// ---------------------------------------------------------------------------------------------
// Rich text (Markdown subset + inline `[n]` citation links) via `rune::rich`
// ---------------------------------------------------------------------------------------------

/// Parsed rich-text block ready for `rune::rich`: display string, styled spans, and clickable
/// citation links (`(byte_range, citation_index_1based)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedRichProse {
    pub text: String,
    pub bold: Vec<Range<usize>>,
    pub code: Vec<Range<usize>>,
    pub citations: Vec<(Range<usize>, u8)>,
}

/// Parses lightweight Markdown (`**bold**`, `` `code` ``, bullet `- `/`• ` normalization) and
/// inline `[n]` citation references into byte ranges suitable for `rune::rich`.
pub fn parse_rich_prose(raw: &str) -> ParsedRichProse {
    let mut out = String::with_capacity(raw.len());
    let mut bold = Vec::new();
    let mut code = Vec::new();
    let mut citations = Vec::new();

    for (line_idx, raw_line) in raw.lines().enumerate() {
        if line_idx > 0 {
            out.push('\n');
        }
        let line = if let Some(rest) = raw_line.strip_prefix("- ").or_else(|| raw_line.strip_prefix("* ")) {
            out.push_str("• ");
            rest
        } else if let Some(rest) = raw_line.strip_prefix("### ").or_else(|| raw_line.strip_prefix("## ")).or_else(|| raw_line.strip_prefix("# ")) {
            let start = out.len();
            parse_inline_segment(rest, &mut out, &mut bold, &mut code, &mut citations);
            if out.len() > start {
                bold.push(start..out.len());
            }
            continue;
        } else {
            raw_line
        };
        parse_inline_segment(line, &mut out, &mut bold, &mut code, &mut citations);
    }

    ParsedRichProse { text: out, bold, code, citations }
}

fn parse_inline_segment(
    src: &str,
    out: &mut String,
    bold: &mut Vec<Range<usize>>,
    code: &mut Vec<Range<usize>>,
    citations: &mut Vec<(Range<usize>, u8)>,
) {
    let bytes = src.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        // Inline `code`
        if bytes[pos] == b'`'
            && let Some(rel_end) = src[pos + 1..].find('`')
            && rel_end > 0
        {
            let inner = &src[pos + 1..pos + 1 + rel_end];
            let start = out.len();
            out.push_str(inner);
            code.push(start..out.len());
            pos += rel_end + 2;
            continue;
        }
        // **bold**
        if bytes[pos] == b'*'
            && pos + 1 < bytes.len()
            && bytes[pos + 1] == b'*'
            && let Some(rel_end) = src[pos + 2..].find("**")
            && rel_end > 0
        {
            let inner = &src[pos + 2..pos + 2 + rel_end];
            let start = out.len();
            parse_inline_segment(inner, out, bold, code, citations);
            if out.len() > start {
                bold.push(start..out.len());
            }
            pos += rel_end + 4;
            continue;
        }
        // Inline citation `[n]` (1..=99)
        if bytes[pos] == b'['
            && let Some(rel_end) = src[pos + 1..].find(']')
            && rel_end > 0
            && rel_end <= 2
            && src[pos + 1..pos + 1 + rel_end].bytes().all(|b| b.is_ascii_digit())
            && let Ok(num) = src[pos + 1..pos + 1 + rel_end].parse::<u8>()
            && num > 0
        {
            let start = out.len();
            out.push('[');
            out.push_str(&src[pos + 1..pos + 1 + rel_end]);
            out.push(']');
            citations.push((start..out.len(), num));
            pos += rel_end + 2;
            continue;
        }
        // Ordinary UTF-8 char
        if let Some(ch) = src[pos..].chars().next() {
            out.push(ch);
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
}

/// Renders assistant prose with `rune::rich` and clickable `[n]` citation links.
fn rich_prose<S: UnifiedHost>(k: &Kit, key: String, raw: &str, citations: &[AiCitation]) -> El {
    let i = theme::ink(k.dark);
    let parsed = parse_rich_prose(raw);
    let mut spans: Vec<Span> = Vec::new();
    for r in &parsed.bold {
        spans.push(Span::new(r.start, r.end).weight(620.0).color(i.text));
    }
    for r in &parsed.code {
        spans.push(Span::new(r.start, r.end).mono().color(i.text).bg(i.chip, 2.0));
    }
    let mut active_links: Vec<(Range<usize>, String, AiCitation)> = Vec::new();
    for (r, num) in &parsed.citations {
        if let Some(cite) = citations.iter().find(|c| c.index == *num) {
            spans.push(Span::new(r.start, r.end).mono().color(i.accent).bg(i.chip, 1.5));
            active_links.push((r.clone(), format!("cite-{num}"), cite.clone()));
        } else {
            spans.push(Span::new(r.start, r.end).mono().color(i.muted));
        }
    }
    let mut r_el = rich(parsed.text.clone(), spans)
        .key(key)
        .font(ty::UI)
        .color(i.body)
        .wrap()
        .w_full()
        .selectable(true);
    for (range, id, _) in &active_links {
        r_el = r_el.link(Link::new(range.clone(), id.clone()).hover(LinkPaint::new().underline(i.accent)));
    }
    if !active_links.is_empty() {
        let map: Vec<(String, Key, Option<String>)> = active_links
            .into_iter()
            .map(|(_, id, c)| (id, c.thread_key, c.message_id))
            .collect();
        r_el = r_el.on_link(move |s: &mut S, id: &str, tx: &mut Tx| {
            if let Some((_, thread_key, msg_id)) = map.iter().find(|(cid, _, _)| cid == id) {
                s.unified_open_citation(thread_key.clone(), msg_id.clone(), tx);
            }
        });
    }
    r_el
}

// ---------------------------------------------------------------------------------------------
// Submission helpers
// ---------------------------------------------------------------------------------------------

/// Returns `true` when submitting a chat prompt should also open/populate the left in-card Search
/// screen:
/// - Initial prompt submitted from the Ask search bar (`SidebarMode::SearchAndCommands`), OR
/// - First prompt of a brand-new empty chat (`messages.is_empty() && active_session_id.is_none()`).
///
/// Follow-up turns typed into `Ask a follow up` inside an already-active chat NEVER touch or
/// overwrite the left Search bar.
fn should_open_linked_search(state: &UnifiedSidebarState) -> bool {
    state.mode == SidebarMode::SearchAndCommands
        || (state.messages.is_empty() && state.active_session_id.is_none())
}

fn submit_chat_prompt<S: UnifiedHost>(s: &mut S, prompt: String, tx: &mut Tx) {
    let trimmed = prompt.trim().to_owned();
    if trimmed.is_empty() {
        return;
    }
    if s.unified().is_streaming() {
        let st = s.unified_mut();
        st.queued_followup = Some(trimmed);
        st.chat_draft.clear();
        st.rev += 1;
        *s.unified_chat_edit() = TextEdit::new("");
        return;
    }
    let open = s.mail().shown_key().cloned();
    // Beside an open conversation the question is about that one, and it alone is read, unless the
    // words ask for more mail (the engine's `only_conversation`); with none open, about all mail.
    let open_linked_search = should_open_linked_search(s.unified());
    {
        let st = s.unified_mut();
        st.scope = AiChatScope::FollowOpen(open);
        st.scope_suggestion = None;
    }
    let now_ms = s.mail().clock().now_ms;
    let req = s.unified_mut().begin_user_turn(trimmed.clone(), now_ms);
    s.unified_mut().chat_draft.clear();
    *s.unified_chat_edit() = TextEdit::new("");
    s.unified_chat_edit().focused = true;
    s.unified_ask(AiReq::ChatSend(req), tx);
    // Linked Ask -> In-Card Search: only auto-open/populate the center search screen on the
    // initial prompt when starting a new chat; follow-up turns leave the left search bar intact.
    if open_linked_search {
        s.unified_open_search(trimmed, false, tx);
    }
    tx.focus_when_shown(CHAT_INPUT_KEY, false);
}

fn recent_search_item_from_hit(hit: &SearchHit, now_ms: i64) -> RecentSearchItem {
    let sender_name = if !hit.row.lead.trim().is_empty() {
        hit.row.lead.trim().to_owned()
    } else {
        hit.row.facts.sender.trim().to_owned()
    };
    let sender_address = hit
        .row
        .people
        .iter()
        .find(|p| !p.me && p.address.is_some())
        .or_else(|| hit.row.people.iter().find(|p| p.address.is_some()))
        .and_then(|p| p.address.clone());
    RecentSearchItem {
        thread_key: hit.row.key.clone(),
        sender_name,
        sender_address,
        subject: hit.row.facts.subject.clone(),
        preview: hit.row.facts.preview.clone(),
        touched_ms: now_ms,
    }
}

/// Whether "Ask …" stands among the rows: not beside "Set up AI to draft replies", which leads to the
/// same place and says so.
fn asks_too(matched: &[MatchedCommand]) -> bool {
    !matched.iter().any(|m| m.command.label == crate::words::SET_UP_DRAFTS)
}

/// The rows the box has for its words, and the highlighted one. Drawn from it, and Return runs its
/// highlighted row: made again for the words as they are then, never the ones of the last frame.
struct Listed {
    commands: Vec<MatchedCommand>,
    hits: Vec<SearchHit>,
    total: usize,
    keys: Vec<String>,
    active: Option<String>,
}

fn listed(mail: &Mail, state: &UnifiedSidebarState) -> Listed {
    let q = state.query.trim();
    let mut out = Listed { commands: Vec::new(), hits: Vec::new(), total: 0, keys: Vec::new(), active: None };
    if q.is_empty() || state.mode != SidebarMode::SearchAndCommands {
        return out;
    }
    let commands_only = q.starts_with('>');
    out.commands = commands::match_commands(mail, q, if commands_only { COMMANDS_ONLY_LIMIT } else { HYBRID_CMD_LIMIT });
    let answered = mail.ai.search.as_ref().filter(|(sq, _)| sq == q);
    if !commands_only {
        if let Some((_, page)) = answered {
            (out.hits, out.total) = (page.hits.clone(), page.total);
        }
        out.keys.push(KEY_SEARCH_ROW.to_owned());
        if asks_too(&out.commands) {
            out.keys.push(KEY_ASK_ROW.to_owned());
        }
    }
    out.keys.extend(out.commands.iter().map(|m| m.row_key.clone()));
    out.keys.extend(out.hits.iter().map(|h| email_row_key(&h.row.key)));
    let strong = out.commands.first().is_some_and(MatchedCommand::is_strong);
    let top = out.commands.first().map(|m| m.row_key.clone());
    let shown = |k: &String| out.keys.contains(k);
    out.active = state
        .active_row_key
        .clone()
        .filter(shown)
        .or_else(|| default_row_key(classify_query(q, strong, out.hits.is_empty() && answered.is_some()), top.as_deref()).filter(shown))
        .or(top);
    out
}

/// Return in the box, or with its keys (`mode`): the highlighted row and nothing else. With none
/// highlighted it does nothing.
fn execute_search_submit<S: UnifiedHost>(s: &mut S, mode: SubmitMode, tx: &mut Tx) {
    let query = s.unified().query.trim().to_owned();
    if query.is_empty() {
        return;
    }
    match mode {
        SubmitMode::ForceAskAi => {
            let clean = query.trim_start_matches('>').trim().to_owned();
            if !clean.is_empty() {
                submit_chat_prompt(s, clean, tx);
            }
            return;
        }
        SubmitMode::ForceSearch => {
            let clean = query.trim_start_matches('>').trim().to_owned();
            if !clean.is_empty() {
                s.unified_mut().record_search(&clean);
                s.send(Event::FindWith(clean), tx);
            }
            return;
        }
        SubmitMode::Default => {}
    }
    let now = listed(s.mail(), s.unified());
    let Some(key) = now.active else { return };
    if key == KEY_ASK_ROW {
        submit_chat_prompt(s, query, tx);
    } else if key == KEY_SEARCH_ROW {
        s.unified_mut().record_search(&query);
        s.send(Event::FindWith(query), tx);
    } else if let Some(cmd) = now.commands.into_iter().find(|m| m.row_key == key) {
        run_command(s, cmd.command.event, tx);
    } else if let Some(hit) = now.hits.iter().find(|h| email_row_key(&h.row.key) == key) {
        let now_ms = s.mail().clock().now_ms;
        s.unified_mut().record_search(&query);
        s.unified_ask(AiReq::RecordRecentSearch(recent_search_item_from_hit(hit, now_ms)), tx);
        if s.mail().split_on() {
            s.send(Event::SplitShow(hit.row.key.clone()), tx);
        } else {
            s.send(Event::Activate(Item::Thread(hit.row.key.clone())), tx);
        }
    }
}

fn cancel_running_chat<S: UnifiedHost>(s: &mut S, tx: &mut Tx) {
    if let Some(run_id) = s.unified_mut().cancel_active_run() {
        s.unified_ask(AiReq::ChatCancel { run_id }, tx);
    }
}

fn open_recent_chat<S: UnifiedHost>(s: &mut S, session_id: String, tx: &mut Tx) {
    if let Some(run_id) = s.unified_mut().reopen_session(session_id.clone()) {
        s.unified_ask(AiReq::ChatCancel { run_id }, tx);
    }
    s.unified_ask(AiReq::ChatLoad { session_id }, tx);
    tx.focus_when_shown(CHAT_INPUT_KEY, false);
}

fn delete_recent_chat<S: UnifiedHost>(s: &mut S, session_id: String, tx: &mut Tx) {
    let deleting_active = s.unified().active_session_id.as_deref() == Some(session_id.as_str());
    let was_in_chat = s.unified().mode == SidebarMode::AiChat;
    if let Some(run_id) = s.unified_mut().delete_session(&session_id) {
        s.unified_ask(AiReq::ChatCancel { run_id }, tx);
    }
    if deleting_active {
        *s.unified_chat_edit() = TextEdit::new("");
        if was_in_chat {
            let open = s.mail().shown_key().cloned();
            s.unified_mut().new_chat(open);
        }
    }
    s.unified_ask(AiReq::ChatDelete { session_id }, tx);
}

fn dispatch_escape<S: UnifiedHost>(s: &mut S, tx: &mut Tx) {
    match s.unified_mut().handle_escape() {
        EscOutcome::DismissedPopover => {}
        EscOutcome::CancelStream { run_id } => {
            if !run_id.is_empty() {
                s.unified_ask(AiReq::ChatCancel { run_id }, tx);
            }
        }
        // Cleared, and still where the keys go: a new edit has no focus, and the next letters
        // would be the mailbox's commands.
        EscOutcome::ClearDraft => {
            *s.unified_chat_edit() = TextEdit::new("");
            s.unified_chat_edit().focused = true;
        }
        EscOutcome::ClearQuery => {
            *s.unified_search_edit() = TextEdit::new("");
            s.unified_search_edit().focused = true;
        }
        EscOutcome::ReturnFocusToMail => s.unified_focus_mail(tx),
        EscOutcome::CloseSidebar => {
            begin_slide(false, tx.clock());
            s.unified_closed(tx);
            s.unified_focus_mail(tx);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Small UI primitives
// ---------------------------------------------------------------------------------------------

fn start_new_ask<S: UnifiedHost>(s: &mut S, tx: &mut Tx) {
    let open = s.mail().shown_key().cloned();
    if let Some(run_id) = s.unified_mut().reset_to_ask(open) {
        s.unified_ask(AiReq::ChatCancel { run_id }, tx);
    }
    *s.unified_chat_edit() = TextEdit::new("");
    *s.unified_search_edit() = TextEdit::new("");
    s.unified_search_edit().focused = true;
    s.unified_ask(AiReq::ChatSessions, tx);
    tx.focus_when_shown(SEARCH_INPUT_KEY, false);
}

fn close_sidebar<S: UnifiedHost>(s: &mut S, tx: &mut Tx) {
    begin_slide(false, tx.clock());
    let st = s.unified_mut();
    st.open = false;
    st.history_open = false;
    st.rev += 1;
    s.unified_closed(tx);
    s.unified_focus_mail(tx);
}

/// Runs a command found here. One that goes somewhere takes the keys with it: they are that place's
/// from then on, and the words that found it have done their work. (Left here, E in Cleanup would
/// be a letter typed, and Return would run what is found now: "Close Cleanup".) One that writes closes
/// the box: the message needs the room, and what's typed next is the message's.
fn run_command<S: UnifiedHost>(s: &mut S, event: Event, tx: &mut Tx) {
    use crate::mail::{clean, reading, screen, suggest};
    if !s.unified_meant(&event, tx) {
        return;
    }
    let goes = matches!(
        event,
        Event::SetScope(_) | Event::SwitcherPick(_) | Event::SetTab(_) | Event::Clean(clean::Act::Open) | Event::Suggest(suggest::Act::Open) | Event::Screen(screen::Act::Open) | Event::Reading(reading::Act::Open)
    );
    let writes = matches!(event, Event::Compose(_) | Event::Write(_));
    if goes || writes {
        *s.unified_search_edit() = TextEdit::new("");
        s.unified_mut().set_query(String::new(), false, false, None);
    }
    if writes {
        close_sidebar(s, tx);
    }
    s.unified_run(event, tx);
    if goes {
        s.unified_focus_mail(tx);
    }
}

fn header_icon_btn<S: UnifiedHost>(
    k: &Kit,
    key: &str,
    glyph: &'static rune::Icon,
    label: &str,
    active: bool,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let side = theme::frame::target();
    let mut b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(crate::parts::tooltip::unless_touch(label.to_owned()))
        .size(side, side)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(
            icon(glyph, 16.0)
                .color(if active { i.text } else { i.muted })
                .group_color(i.text)
                .a11y_hidden(),
        )
        .on_press_tx(on_press);
    if active {
        b = b.fill(i.hover).expanded(true);
        k.interactive_with(theme::craft::press(b), rune::Color::TRANSPARENT, i.pressed)
    } else {
        b = b.hover(i.hover).press(i.pressed);
        k.interactive(theme::craft::press(b))
    }
}

fn icon_btn<S: UnifiedHost>(
    k: &Kit,
    key: &str,
    glyph: &'static rune::Icon,
    label: &str,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(crate::parts::tooltip::unless_touch(label.to_owned()))
        .size(28.0, 28.0)
        .center()
        .radius(7.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(glyph, 14.0).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press_tx(on_press);
    k.interactive(b)
}

fn section_heading(k: &Kit, key: &str, title: &str, trailing: Option<El>) -> El {
    let i = theme::ink(k.dark);
    row()
        .key(key.to_owned())
        .w_full()
        .pt(12.0)
        .pb(4.0)
        .px(10.0)
        .center_y()
        .justify_between()
        .child(text(title.to_owned()).font(ty::HEADING).color(i.faint))
        .children(trailing)
}

fn empty_section_heading(k: &Kit, key: &str, title: &str, top_pad: f32, trailing: Option<El>) -> El {
    let i = theme::ink(k.dark);
    row()
        .key(key.to_owned())
        .w_full()
        .pt(top_pad)
        .pb(6.0)
        .px(10.0)
        .center_y()
        .justify_between()
        .child(text(title.to_owned()).font(ty::META).color(i.faint))
        .children(trailing)
}

fn single_line_snippet(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn short_timestamp(mail: &Mail, ms: i64) -> String {
    if ms > 0 { mail.clock().list_date(ms) } else { String::new() }
}

fn sender_hue(seed: &str) -> f32 {
    let h = seed
        .bytes()
        .fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    (h % 360) as f32
}

fn sender_initials(name: &str, address: Option<&str>) -> String {
    let from_name = inbox_core::format::initials(name);
    if !from_name.is_empty() {
        return from_name;
    }
    if let Some(addr) = address {
        let from_addr = inbox_core::format::initials(addr);
        if !from_addr.is_empty() {
            return from_addr;
        }
    }
    "?".to_owned()
}

/// Circular 28pt sender avatar / brand logo shared by `Last searched` rows and `Sources N` cards:
/// uses Contacts/Gravatar pictures and brand logos (`crate::mail::faces`), falling back to a
/// crisp deterministic tinted initials circle (`theme::face`).
fn sender_avatar_for(k: &Kit, mail: &Mail, account: &str, sender_name: &str, sender_address: Option<&str>) -> El {
    use crate::mail::faces::Face;
    let i = theme::ink(k.dark);
    let addr = sender_address
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| if sender_name.contains('@') { sender_name.trim() } else { "" });
    let round = |e: El| {
        e.size(LAST_SEARCHED_AVATAR_PT, LAST_SEARCHED_AVATAR_PT)
            .min_w(LAST_SEARCHED_AVATAR_PT)
            .min_h(LAST_SEARCHED_AVATAR_PT)
            .radius(LAST_SEARCHED_AVATAR_PT / 2.0)
            .clip_rounded(LAST_SEARCHED_AVATAR_PT / 2.0)
            .center()
            .a11y_hidden()
    };

    match crate::mail::faces::face(mail, account, addr) {
        Face::Picture(px, [w, h]) if w > 0.0 && h > 0.0 => {
            let scale = (LAST_SEARCHED_AVATAR_PT / w).max(LAST_SEARCHED_AVATAR_PT / h);
            round(el()).child(el().size((w * scale).round(), (h * scale).round()).pixels(&px))
        }
        Face::Brand(provider) => {
            if provider == crate::parts::mark::Provider::Google && !cfg!(target_arch = "wasm32") {
                round(row())
                    .fill(rune::Color::WHITE)
                    .border(1.0, i.rule)
                    .child(icon(&crate::logos::GOOGLE, 17.0).color(rune::Color::BLACK).a11y_hidden())
            } else {
                round(el()).child(crate::parts::mark::provider_mark(k, provider, LAST_SEARCHED_AVATAR_PT))
            }
        }
        _ => {
            let seed = if !addr.is_empty() {
                addr.to_ascii_lowercase()
            } else {
                sender_name.trim().to_ascii_lowercase()
            };
            let (bg, fg) = theme::face(k.dark, sender_hue(&seed));
            let letters = sender_initials(sender_name, sender_address);
            let font_size = if letters.chars().count() > 1 { 11.0 } else { 12.5 };
            round(row())
                .fill(bg)
                .child(text(letters).font(rune::TextStyle::new(font_size, 620.0).lh(LAST_SEARCHED_AVATAR_PT)).color(fg))
        }
    }
}

fn sender_avatar(k: &Kit, mail: &Mail, item: &RecentSearchItem) -> El {
    sender_avatar_for(k, mail, &item.thread_key.account, &item.sender_name, item.sender_address.as_deref())
}

fn small_badge(k: &Kit, label: &str, accent: bool) -> El {
    let i = theme::ink(k.dark);
    row()
        .h(19.0)
        .px(6.0)
        .center()
        .min_w(0.0)
        .shrink()
        .max_w(112.0)
        .radius(5.0)
        .fill(i.chip)
        .border(1.0, if accent { i.accent.alpha(0.35) } else { i.rule })
        .child(
            text(label.to_owned())
                .font(ty::KEY)
                .color(if accent { i.accent } else { i.muted })
                .truncate()
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        )
}

// ---------------------------------------------------------------------------------------------
// State 1 & 2: Search & Commands header + body
// ---------------------------------------------------------------------------------------------

fn search_header<S: UnifiedHost>(
    k: &Kit,
    state: &UnifiedSidebarState,
    search_edit: &TextEdit,
    visible_keys: Vec<String>,
    active_key: Option<&str>,
    head_h: f32,
) -> El {
    let i = theme::ink(k.dark);
    let has_query = !state.query.is_empty();
    let keys_for_nav = visible_keys;

    let input = rune::text_input(search_edit, ty::CONTROL)
        .key(SEARCH_INPUT_KEY)
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .color(i.text)
        .placeholder("Ask", i.faint)
        .caret(i.text, k.selection())
        .label("Ask or search mail")
        .active_descendant(active_key.unwrap_or(""))
        .on_edit(|s: &mut S| s.unified_search_edit())
        .on_input_change(|s: &mut S, tx: &mut Tx| {
            let text = s.unified_search_edit().text.clone();
            let trimmed = text.trim().to_owned();
            let cmds = commands::match_commands(s.mail(), &trimmed, HYBRID_CMD_LIMIT);
            let has_strong = cmds.first().is_some_and(MatchedCommand::is_strong);
            let top_key = cmds.first().map(|m| m.row_key.clone());
            s.unified_mut().set_query(text, has_strong, false, top_key.as_deref());
            let at = s.mail().cursor_target();
            s.unified_mut().aim(at);
            if !trimmed.is_empty() && !trimmed.starts_with('>') {
                s.unified_ask(
                    AiReq::UnifiedSearch {
                        query: trimmed,
                        limit: UNIFIED_SEARCH_INITIAL_LIMIT,
                    },
                    tx,
                );
            }
        })
        .on_input_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            if s.unified_search_edit().is_composing() {
                return true;
            }
            if tx.key_repeat() && matches!(ev.key, RuneKey::Enter | RuneKey::Escape) {
                return true;
            }
            match ev.key {
                RuneKey::Escape => {
                    dispatch_escape(s, tx);
                    true
                }
                RuneKey::Enter => {
                    let submit_mode = if ev.mods.cmd {
                        SubmitMode::ForceAskAi
                    } else if ev.mods.shift {
                        SubmitMode::ForceSearch
                    } else {
                        SubmitMode::Default
                    };
                    execute_search_submit(s, submit_mode, tx);
                    true
                }
                RuneKey::Down => {
                    s.unified_mut().move_selection(&keys_for_nav, 1);
                    if let Some(k) = s.unified().active_row_key.clone() {
                        tx.scroll_into_view_in(SEARCH_SCROLL_KEY, k);
                    }
                    true
                }
                RuneKey::Up => {
                    s.unified_mut().move_selection(&keys_for_nav, -1);
                    if let Some(k) = s.unified().active_row_key.clone() {
                        tx.scroll_into_view_in(SEARCH_SCROLL_KEY, k);
                    }
                    true
                }
                RuneKey::Tab if !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl => {
                    let delta = if ev.mods.shift { -1 } else { 1 };
                    s.unified_mut().move_selection(&keys_for_nav, delta);
                    if let Some(k) = s.unified().active_row_key.clone() {
                        tx.scroll_into_view_in(SEARCH_SCROLL_KEY, k);
                    }
                    true
                }
                #[cfg(target_os = "macos")]
                RuneKey::Text(ref t) if ev.mods.ctrl && !ev.mods.cmd && (t == "n" || t == "p") => {
                    let delta = if t == "n" { 1 } else { -1 };
                    s.unified_mut().move_selection(&keys_for_nav, delta);
                    if let Some(k) = s.unified().active_row_key.clone() {
                        tx.scroll_into_view_in(SEARCH_SCROLL_KEY, k);
                    }
                    true
                }
                _ => false,
            }
        });

    let clear_action = has_query.then(|| {
        let btn = row()
            .key("unified-search-clear")
            .role("button")
            .label("Clear search")
            .help(crate::parts::tooltip::unless_touch("Clear search".to_owned()))
            .size(24.0, 24.0)
            .center()
            .radius(6.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover(i.hover)
            .press(i.pressed)
            .hover_group()
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(icon(&icons::CLOSE, 13.0).color(i.faint).group_color(i.text).a11y_hidden())
            .on_press_tx(|s: &mut S, tx: &mut Tx| {
                *s.unified_search_edit() = TextEdit::new("");
                s.unified_mut().set_query(String::new(), false, false, None);
                tx.focus(SEARCH_INPUT_KEY, true);
            });
        k.interactive(btn)
    });

    let close_btn = header_icon_btn::<S>(k, "unified-close", &icons::CLOSE, "Close", false, close_sidebar::<S>);

    let well = theme::craft::well(
        row()
            .key("unified-search-well")
            .grow(1.0)
            .min_w(0.0)
            .h(theme::frame::target())
            .pl(12.0)
            .pr(if has_query { 4.0 } else { 10.0 })
            .gap(6.0)
            .center_y()
            .radius(theme::craft::WELL)
            .child(input)
            .children(clear_action),
        k.dark,
    );

    row()
        .key("unified-header-search")
        .w_full()
        .h(head_h.max(46.0))
        .pl(12.0)
        .pr(10.0)
        .gap(6.0)
        .center_y()
        .child(well)
        .child(close_btn)
}

/// State 1: Clean two-section empty state (`Recent chats` + `Last searched`).
fn starter_body<S: UnifiedHost>(k: &Kit, mail: &Mail, state: &UnifiedSidebarState) -> El {
    let i = theme::ink(k.dark);
    let touch = theme::frame::touch();
    let mut out = col().key("unified-starter").w_full().px(12.0).pt(4.0).pb(20.0).gap(2.0);

    // 1. Recent chats
    let sessions = if !state.sessions.is_empty() {
        state.sessions.as_slice()
    } else {
        mail.ai.sessions.as_deref().unwrap_or(&[])
    };

    let resume_trailing = state.has_chat_history().then(|| {
        let resume = row()
            .key("unified-resume-chat")
            .role("button")
            .label("Resume current chat")
            .h(22.0)
            .px(6.0)
            .gap(3.0)
            .center_y()
            .radius(5.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover(i.hover)
            .press(i.pressed)
            .hover_group()
            .cursor(rune::Cursor::Pointer)
            .child(text("Resume").font(ty::META).color(i.muted).group_color(i.text).a11y_hidden())
            .child(icon(&icons::CHEVRON_RIGHT, 9.5).color(i.faint).group_color(i.text).a11y_hidden())
            .on_press_tx(|s: &mut S, tx: &mut Tx| {
                s.unified_mut().resume_chat();
                tx.focus_when_shown(CHAT_INPUT_KEY, false);
            });
        k.interactive(resume)
    });

    out = out.child(empty_section_heading(k, "unified-sec-sessions", "Recent chats", 6.0, resume_trailing));

    if !sessions.is_empty() {
        for sess in sessions.iter().take(EMPTY_RECENT_CHATS_LIMIT) {
            let sid = sess.id.clone();
            let safe_id = sid.replace('/', "_");
            let title = if sess.title.trim().is_empty() {
                "Untitled chat".to_owned()
            } else {
                single_line_snippet(&sess.title)
            };
            let preview = single_line_snippet(&sess.preview);
            let when = short_timestamp(mail, sess.updated_ms);
            let a11y_label = if when.is_empty() {
                title.clone()
            } else {
                format!("{title}, {when}")
            };

            let time_el = (!when.is_empty()).then(|| {
                let mut t = text(when).font(ty::META).color(i.faint).a11y_hidden();
                if !touch {
                    t = t.group_opacity(1.0, 0.0);
                }
                t
            });

            let delete_said = format!("Delete chat: {title}");
            let line1 = row()
                .w_full()
                .pr(if !touch && time_el.is_none() { 26.0 } else { 0.0 })
                .gap(10.0)
                .center_y()
                .child(
                    text(title)
                        .font(weight(ty::UI, 560.0))
                        .color(i.text)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .a11y_hidden(),
                )
                .children(time_el);

            let line2 = (!preview.is_empty()).then(|| {
                text(preview)
                    .font(ty::UI)
                    .color(i.muted)
                    .truncate()
                    .w_full()
                    .min_w(0.0)
                    .a11y_hidden()
            });

            let sid_open = sid.clone();
            let mut chat_row = col()
                .key(format!("unified-session-{safe_id}"))
                .role("button")
                .label(a11y_label)
                .hover_group()
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(2.0)
                .radius(8.0)
                .focusable(true)
                .focus_ring(2.0, 0.0, i.accent)
                .hover(i.hover)
                .press(i.pressed)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(line1)
                .children(line2)
                .on_press_tx(move |s: &mut S, tx: &mut Tx| open_recent_chat(s, sid_open.clone(), tx));

            if !touch {
                let sid_del = sid;
                let del_btn = k.interactive(
                    row()
                        .key(format!("unified-session-del-{safe_id}"))
                        .role("button")
                        .label(delete_said)
                        .help("Delete chat")
                        .size(22.0, 22.0)
                        .center()
                        .radius(5.0)
                        .focusable(true)
                        .focus_ring(2.0, 1.0, i.accent)
                        .hover(i.pressed)
                        .cursor(rune::Cursor::Pointer)
                        .child(icon(&icons::CLOSE, 11.0).color(i.faint).group_color(i.text).a11y_hidden())
                        .on_press_tx(move |s: &mut S, tx: &mut Tx| delete_recent_chat(s, sid_del.clone(), tx)),
                );
                chat_row = chat_row.child(del_btn.pin(None, Some(5.0), Some(6.0), None).group_opacity(0.0, 1.0));
            }

            out = out.child(k.interactive(chat_row));
        }
    } else {
        // Quiet minimal fallback when there are no saved chats yet
        out = out.child(
            text("Ask a question above to search or summarize your mail.")
                .key("unified-sessions-empty")
                .font(ty::META)
                .color(i.muted)
                .wrap()
                .w_full()
                .px(10.0)
                .pb(4.0),
        );
        let prompts: [&str; 3] = if mail.shown_key().is_some() {
            [
                "Summarize key decisions in this thread",
                "Draft a concise reply",
                "List open questions and deadlines",
            ]
        } else {
            [
                "What needs my reply today?",
                "Find receipts and invoices from this month",
                "Summarize my unread newsletters",
            ]
        };
        for (idx, prompt) in prompts.iter().enumerate() {
            let p = (*prompt).to_owned();
            let row_el = row()
                .key(format!("unified-starter-prompt-{idx}"))
                .role("button")
                .label(p.clone())
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .focusable(true)
                .focus_ring(2.0, 0.0, i.accent)
                .hover(i.hover)
                .press(i.pressed)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(text("→").font(ty::META).color(i.faint).a11y_hidden())
                .child(text(p.clone()).font(ty::UI).color(i.text).truncate().grow(1.0).shrink().min_w(0.0).a11y_hidden())
                .on_press_tx(move |s: &mut S, tx: &mut Tx| submit_chat_prompt(s, p.clone(), tx));
            out = out.child(k.interactive(row_el));
        }
    }

    // 2. Last searched (persisted & demo-seeded thread items with circular 28pt sender avatars)
    if !mail.ai.recent_searches.is_empty() {
        out = out.child(empty_section_heading(k, "unified-sec-last-searched", "Last searched", 18.0, None));
        for (idx, item) in mail.ai.recent_searches.iter().take(EMPTY_LAST_SEARCHED_LIMIT).enumerate() {
            let sender = {
                let s = item.sender_name.trim();
                if !s.is_empty() {
                    s.to_owned()
                } else {
                    item.sender_address
                        .as_deref()
                        .map(str::trim)
                        .filter(|a| !a.is_empty())
                        .unwrap_or("Unknown sender")
                        .to_owned()
                }
            };
            let subtitle = if !item.subject.trim().is_empty() {
                single_line_snippet(&crate::words::subject(&item.subject))
            } else {
                single_line_snippet(&item.preview)
            };
            let when = short_timestamp(mail, item.touched_ms);
            let warned = mail.summary(&item.thread_key).filter(|s| s.warning.is_some());
            let subtitle = warned.and_then(|s| s.warning.as_ref()).map_or(subtitle, |w| format!("Warning: {w}"));
            let a11y_label = match (subtitle.is_empty(), when.is_empty()) {
                (true, true) => sender.clone(),
                (false, true) => format!("{sender}, {subtitle}"),
                (true, false) => format!("{sender}, {when}"),
                (false, false) => format!("{sender}, {subtitle}, {when}"),
            };

            let key_for_open = item.thread_key.clone();
            let safe_key = item.thread_key.row_key().replace('/', "_");

            let line1 = row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    text(sender)
                        .font(weight(ty::UI, 560.0))
                        .color(i.text)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .a11y_hidden(),
                )
                .children((!when.is_empty()).then(|| text(when).font(ty::META).color(i.faint).a11y_hidden()));

            let line2 = warned.and_then(|s| crate::parts::impostor::on_row(k, s)).or_else(|| (!subtitle.is_empty()).then(|| {
                text(subtitle)
                    .font(ty::UI)
                    .color(i.muted)
                    .truncate()
                    .w_full()
                    .min_w(0.0)
                    .a11y_hidden()
            }));

            let item_row = row()
                .key(format!("unified-last-searched-{idx}-{safe_key}"))
                .role("button")
                .label(a11y_label)
                .w_full()
                .px(10.0)
                .py(7.0)
                .gap(10.0)
                .center_y()
                .radius(8.0)
                .focusable(true)
                .focus_ring(2.0, 0.0, i.accent)
                .hover(i.hover)
                .press(i.pressed)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(sender_avatar(k, mail, item))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(1.5)
                        .child(line1)
                        .children(line2),
                )
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    if s.mail().split_on() {
                        s.send(Event::SplitShow(key_for_open.clone()), tx);
                    } else {
                        s.send(Event::Activate(Item::Thread(key_for_open.clone())), tx);
                    }
                });

            out = out.child(k.interactive(item_row));
        }
    }

    out
}

/// State 2: Live hybrid typing view — simultaneous Ask AI, Search, Commands, and Live Matching Emails.
fn hybrid_body<S: UnifiedHost>(
    k: &Kit,
    mail: &Mail,
    state: &UnifiedSidebarState,
    matched_cmds: &[MatchedCommand],
    mail_hits: &[SearchHit],
    total_hits: usize,
    active_key: Option<&str>,
) -> El {
    let i = theme::ink(k.dark);
    let q = state.query.trim();
    let commands_only = q.starts_with('>');
    let mut out = col()
        .key("unified-hybrid")
        .role("listbox")
        .label("Search and command results")
        .w_full()
        .px(8.0)
        .pb(16.0)
        .gap(2.0)
        .motion(theme::motion::INSTANT);

    if !commands_only {
        // Search trigger row (always visible with ⇧↵ keycap)
        let search_active = active_key == Some(KEY_SEARCH_ROW);
        let q_for_search = q.to_owned();
        let count_hint = (total_hits > 0).then(|| {
            text(if total_hits == 1 { "1 result".to_owned() } else { format!("{total_hits} results") })
                .font(ty::META)
                .color(i.faint)
                .a11y_hidden()
        });
        let mut search_row = row()
            .key(KEY_SEARCH_ROW)
            .role("option")
            .label(format!("Search mail for {q}"))
            .w_full()
            .h(40.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(8.0)
            .hover(i.hover)
            .press(i.pressed)
            .cursor(rune::Cursor::Pointer)
            .child(icon(&glyphs::SEARCH, 14.0).color(if search_active { i.text } else { i.muted }).a11y_hidden())
            .child(
                text(format!("Search mail for “{q}”"))
                    .font(if search_active { ty::UI_MEDIUM } else { ty::UI })
                    .color(if search_active { i.text } else { i.muted })
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .a11y_hidden(),
            )
            .children(count_hint)
            .children((!theme::frame::touch()).then(|| keycap::chip(k, &crate::keys::here("⇧↵"))))
            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                s.unified_mut().record_search(&q_for_search);
                s.send(Event::FindWith(q_for_search.clone()), tx);
            });
        if search_active {
            search_row = theme::craft::lift(search_row, k.dark, i.cursor);
        }
        out = out.child(k.interactive(search_row));

        // Ask AI trigger row, with its ⌘↵ keycap.
        let ask_active = active_key == Some(KEY_ASK_ROW);
        let q_for_ask = q.to_owned();
        let mut ask_row = row()
            .key(KEY_ASK_ROW)
            .role("option")
            .label(format!("Ask AI {q}"))
            .w_full()
            .h(40.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(8.0)
            .hover(i.hover)
            .press(i.pressed)
            .cursor(rune::Cursor::Pointer)
            .child(
                text(if ask_active { "↵" } else { "→" })
                    .font(ty::UI_MEDIUM)
                    .color(if ask_active { i.accent } else { i.muted })
                    .a11y_hidden(),
            )
            .child(
                text(format!("Ask “{q}”"))
                    .font(if ask_active { ty::UI_MEDIUM } else { ty::UI })
                    .color(if ask_active { i.text } else { i.muted })
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .a11y_hidden(),
            )
            .children((!theme::frame::touch()).then(|| keycap::chip(k, &crate::keys::here("⌘↵"))))
            .on_press_tx(move |s: &mut S, tx: &mut Tx| submit_chat_prompt(s, q_for_ask.clone(), tx));
        if ask_active {
            ask_row = theme::craft::lift(ask_row, k.dark, i.cursor);
        }
        if asks_too(matched_cmds) {
            out = out.child(k.interactive(ask_row));
        }
    }

    // Matching Commands section
    if !matched_cmds.is_empty() {
        out = out.child(section_heading(
            k,
            "unified-sec-commands",
            if commands_only { "Commands" } else { "Commands" },
            None,
        ));
        for m in matched_cmds {
            let active = active_key == Some(m.row_key.as_str());
            let ev = m.command.event.clone();
            let mut caps_el: Option<El> = None;
            if !theme::frame::touch() {
                if let Some(chord) = m.command.chord {
                    let mut r = row().gap(3.0).center_y().a11y_hidden();
                    for part in crate::mail::commands::chord_caps(chord) {
                        r = r.child(keycap::chip(k, &part));
                    }
                    caps_el = Some(r);
                } else if let Some(hk) = m.command.keys.first() {
                    let mut r = row().gap(3.0).center_y().a11y_hidden();
                    for cap in crate::keys::keycaps(hk) {
                        r = r.child(keycap::chip(k, &cap));
                    }
                    caps_el = Some(r);
                }
            }
            let mut cmd_row = row()
                .key(m.row_key.clone())
                .role("option")
                .label(m.command.label.clone())
                .w_full()
                .h(38.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .hover(i.hover)
                .press(i.pressed)
                .cursor(rune::Cursor::Pointer)
                .child(
                    text(m.command.label.clone())
                        .font(if active { ty::UI_MEDIUM } else { ty::UI })
                        .color(if active { i.text } else { i.muted })
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .a11y_hidden(),
                )
                .children(caps_el)
                .on_press_tx(move |s: &mut S, tx: &mut Tx| run_command(s, ev.clone(), tx));
            if active {
                cmd_row = theme::craft::lift(cmd_row, k.dark, i.cursor);
            }
            out = out.child(k.interactive(cmd_row));
        }
    }

    // Live Matching Emails section (from `mail.ai.search`), scrolling continuously via virtual_rows.
    if !commands_only {
        if !mail_hits.is_empty() {
            out = out.child(section_heading(k, "unified-sec-mail", "Matching mail", None));

            let hits_rc = std::rc::Rc::new(mail_hits.to_vec());
            let hit_count = hits_rc.len();
            let hits_keys = hits_rc.clone();
            let hits_rows = hits_rc.clone();
            let kit = k.clone();
            let active_owned = active_key.map(str::to_owned);
            let q_owned = q.to_owned();
            let q_page = q.to_owned();

            let mail_list = col()
                .key(format!("unified-mail-hits-{q}"))
                .w_full()
                .gap(2.0)
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    hit_count,
                    70.0,
                    move |_s: &S, idx| {
                        std::borrow::Cow::Owned(
                            hits_keys
                                .get(idx)
                                .map_or_else(|| format!("unified-mail-gone-{idx}"), |h| email_row_key(&h.row.key)),
                        )
                    },
                    move |s: &S, idx| {
                        let Some(hit) = hits_rows.get(idx) else {
                            return el();
                        };
                        let ink = theme::ink(kit.dark);
                        let rk = email_row_key(&hit.row.key);
                        let active = active_owned.as_deref() == Some(rk.as_str());
                        let sender = if !hit.row.lead.is_empty() {
                            hit.row.lead.clone()
                        } else {
                            hit.row.facts.sender.clone()
                        };
                        let subject = crate::words::subject(&hit.row.facts.subject);
                        let date = s.mail().clock().list_date(hit.row.facts.date);
                        let snippet = hit
                            .row
                            .triage
                            .as_ref()
                            .and_then(|t| t.short_summary.clone())
                            .or_else(|| hit.matches.body.as_ref().map(|e| e.text.clone()))
                            .unwrap_or_else(|| hit.row.facts.preview.clone());
                        let bucket_label = hit.row.triage.as_ref().map(|t| match t.section {
                            Some(sec) => sec.label(),
                            None => t.bucket.label(),
                        });
                        let key_for_open = hit.row.key.clone();
                        let hit_for_recent = hit.clone();
                        let q_rec = q_owned.clone();

                        // The warning stands here as on the mail's row in any list, in place of its words.
                        let warning = crate::parts::impostor::on_row(&kit, &hit.row);
                        let spoken = hit.row.warning.as_ref().map(|w| format!("Warning: {w}, ")).unwrap_or_default();

                        let mut mail_row = col()
                            .key(rk)
                            .role("option")
                            .label(format!("{spoken}{sender}, {subject}, {date}"))
                            .w_full()
                            .px(10.0)
                            .py(8.0)
                            .gap(2.0)
                            .radius(8.0)
                            .hover(ink.hover)
                            .press(ink.pressed)
                            .cursor(rune::Cursor::Pointer)
                            .child(
                                row()
                                    .w_full()
                                    .gap(6.0)
                                    .center_y()
                                    .children(hit.row.facts.unread.then(|| el().size(6.0, 6.0).radius(3.0).fill(ink.accent).a11y_hidden()))
                                    .child(
                                        text(sender)
                                            .font(weight(ty::UI, if hit.row.facts.unread { 620.0 } else { 520.0 }))
                                            .color(ink.text)
                                            .truncate()
                                            .grow(1.0)
                                            .shrink()
                                            .min_w(0.0)
                                            .a11y_hidden(),
                                    )
                                    .children(bucket_label.map(|b| small_badge(&kit, b, false)))
                                    .child(text(date).font(ty::META).color(ink.faint).a11y_hidden()),
                            )
                            .child(
                                text(subject)
                                    .font(ty::UI)
                                    .color(if active { ink.text } else { ink.body })
                                    .truncate()
                                    .w_full()
                                    .a11y_hidden(),
                            )
                            .children((warning.is_none() && !snippet.trim().is_empty()).then(|| {
                                text(snippet)
                                    .font(ty::META)
                                    .color(ink.muted)
                                    .truncate()
                                    .w_full()
                                    .a11y_hidden()
                            }))
                            .children(warning)
                            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                                let now_ms = s.mail().clock().now_ms;
                                s.unified_mut().record_search(&q_rec);
                                s.unified_ask(
                                    AiReq::RecordRecentSearch(recent_search_item_from_hit(&hit_for_recent, now_ms)),
                                    tx,
                                );
                                if s.mail().split_on() {
                                    s.send(Event::SplitShow(key_for_open.clone()), tx);
                                } else {
                                    s.send(Event::Activate(Item::Thread(key_for_open.clone())), tx);
                                }
                            });
                        if active {
                            mail_row = theme::craft::lift(mail_row, kit.dark, ink.cursor);
                        }
                        kit.interactive(mail_row)
                    },
                )
                .virtual_rows_version((q.to_owned(), hit_count, active_key.map(str::to_owned), theme::look()))
                .on_visible_rows(move |s: &mut S, r: Range<usize>| {
                    let cur_limit = s.unified().search_limit;
                    if r.end + 8 >= hit_count && hit_count < total_hits && cur_limit < UNIFIED_SEARCH_MAX_LIMIT {
                        let next_limit = (cur_limit + UNIFIED_SEARCH_STEP).min(UNIFIED_SEARCH_MAX_LIMIT);
                        if next_limit > cur_limit {
                            s.unified_mut().search_limit = next_limit;
                            s.unified_ask_quiet(AiReq::UnifiedSearch {
                                query: q_page.clone(),
                                limit: next_limit,
                            });
                        }
                    }
                    false
                });
            out = out.child(mail_list);
        } else if mail.ai.search.as_ref().is_some_and(|(sq, _)| sq == q) {
            out = out.child(
                row()
                    .key("unified-no-hits")
                    .role("status")
                    .w_full()
                    .px(10.0)
                    .py(12.0)
                    .child(
                        text(if mail.writes_with_ai() { crate::keys::here(&format!("No mail matches “{q}”. Press ⌘↵ to ask AI instead.")) } else { format!("No mail matches “{q}”.") })
                            .font(ty::META)
                            .color(i.muted)
                            .wrap()
                            .w_full(),
                    ),
            );
        }
    }

    out
}

// ---------------------------------------------------------------------------------------------
// State 3: Sticky Borderless Header + Multi-Turn AI Chat
// ---------------------------------------------------------------------------------------------

fn chat_header<S: UnifiedHost>(k: &Kit, state: &UnifiedSidebarState, head_h: f32, bg: rune::Color) -> El {
    // Top-left: `≡` Chat history popover toggle + `+` New (returns to default Ask screen).
    // All three buttons match the top-bar Compose button size (`f::target()` × `f::target()`, 16pt icon).
    let history_btn = header_icon_btn::<S>(k, HISTORY_BTN_KEY, &RECENT_CHATS_ICON, "Chat history", state.history_open, |s, tx| {
        if s.unified_mut().toggle_history() {
            s.unified_ask(AiReq::ChatSessions, tx);
        }
    });

    let new_btn = header_icon_btn::<S>(k, "unified-chat-new", &icons::PLUS, "New chat", false, start_new_ask::<S>);

    // Top-right: `×` Close.
    let close_btn = header_icon_btn::<S>(k, "unified-close", &icons::CLOSE, "Close", false, close_sidebar::<S>);

    row()
        .key("unified-header-chat")
        .w_full()
        .h(head_h.max(46.0))
        .px(10.0)
        .gap(4.0)
        .center_y()
        .fill(bg)
        .child(history_btn)
        .child(new_btn)
        .child(el().key("unified-chat-drag").grow(1.0).h_full().window_drag().a11y_hidden())
        .child(close_btn)
}

/// Floating Chat History popover dropdown anchored directly beneath the top-left `≡` History
/// button in Chat view (`SidebarMode::AiChat`). Mounted in the window's top `layer` so it
/// escapes any sidebar clip and draws with crisp elevation, click-outside dismissal, and `Esc`
/// dismissal.
pub fn history_popover<S: UnifiedHost>(
    k: &Kit,
    mail: &Mail,
    state: &UnifiedSidebarState,
    sidebar_w: f32,
) -> Option<El> {
    if !state.open || state.mode != SidebarMode::AiChat || !state.history_open {
        return None;
    }
    let i = theme::ink(k.dark);
    let popover_w = (sidebar_w - 20.0).clamp(260.0, 304.0);
    let sessions = if !state.sessions.is_empty() {
        state.sessions.as_slice()
    } else {
        mail.ai.sessions.as_deref().unwrap_or(&[])
    };

    let mut list = col()
        .key("unified-history-list")
        .w_full()
        .padding(6.0)
        .gap(2.0)
        .transition(rune::Transition::none());
    if sessions.is_empty() {
        list = list.child(
            row()
                .key("unified-history-empty")
                .w_full()
                .px(10.0)
                .py(10.0)
                .child(text("No recent chats yet").font(ty::META).color(i.muted)),
        );
    } else {
        for sess in sessions {
            let sid = sess.id.clone();
            let safe_id = sid.replace('/', "_");
            let is_active = state.active_session_id.as_deref() == Some(sid.as_str());
            let title = if sess.title.trim().is_empty() {
                "Untitled chat".to_owned()
            } else {
                single_line_snippet(&sess.title)
            };
            let preview = single_line_snippet(&sess.preview);
            let when = short_timestamp(mail, sess.updated_ms);
            let a11y_label = if when.is_empty() {
                title.clone()
            } else {
                format!("{title}, {when}")
            };

            let line1 = row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    text(title)
                        .font(weight(ty::UI, 560.0))
                        .color(i.text)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .a11y_hidden(),
                )
                .children((!when.is_empty()).then(|| text(when).font(ty::META).color(i.faint).a11y_hidden()));

            let line2 = (!preview.is_empty()).then(|| {
                text(preview)
                    .font(ty::UI)
                    .color(i.muted)
                    .truncate()
                    .w_full()
                    .min_w(0.0)
                    .a11y_hidden()
            });

            let sid_open = sid;
            let row_el = col()
                .key(format!("unified-history-item-{safe_id}"))
                .role("button")
                .label(a11y_label)
                .checked(is_active)
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(2.0)
                .radius(8.0)
                .focusable(true)
                .focus_ring(2.0, 0.0, i.accent)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(line1)
                .children(line2)
                .on_press_tx(move |s: &mut S, tx: &mut Tx| open_recent_chat(s, sid_open.clone(), tx));

            let row_el = if is_active {
                k.interactive_with(row_el.fill(i.selected), rune::Color::TRANSPARENT, i.pressed)
            } else {
                k.interactive(row_el.hover(i.hover).press(i.pressed))
            };
            list = list.child(row_el);
        }
    }

    let scroll = col()
        .key("unified-history-scroll")
        .w_full()
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(list);

    let clipped = col()
        .key("unified-history-held")
        .w_full()
        .shrink()
        .min_h(0.0)
        .radius(12.0)
        .fill(i.raised)
        .clip_rounded(12.0)
        .transition(rune::Transition::none())
        .child(k.scroll_bar(scroll));

    let popover = col()
        .key(HISTORY_POPOVER_KEY)
        .role("dialog")
        .label("Chat history")
        .w(popover_w)
        .max_h(440.0)
        .min_h(0.0)
        .radius(12.0)
        .fill(i.raised)
        .border(1.0, i.edge)
        .transition(rune::Transition::none())
        .anchored_fit(HISTORY_BTN_KEY, rune::Side::Bottom, rune::Align::Start, 6.0)
        .anchored_round()
        .modal(true, |s: &mut S| s.unified_mut().close_history())
        .modal_click_outside(true)
        .child(clipped);

    Some(k.elevate(popover, &k.elevation.overlay))
}

fn citations_strip<S: UnifiedHost>(k: &Kit, mail: &Mail, key_prefix: &str, citations: &[AiCitation]) -> Option<El> {
    if citations.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let in_part = citations.iter().filter(|c| c.read_in_part).count();
    let mut strip = col()
        .key(format!("{key_prefix}-sources"))
        .w_full()
        .pt(8.0)
        .gap(6.0)
        .child(
            row()
                .w_full()
                .px(2.0)
                .justify_between()
                .child(text(format!("Sources  {}", citations.len())).font(ty::META).color(i.faint))
                .children((in_part > 0).then(|| text(format!("{in_part} read in part")).font(ty::META).color(i.faint))),
        );
    for cite in citations.iter().take(5) {
        let tk = cite.thread_key.clone();
        let mid = cite.message_id.clone();
        let summary_opt = mail.summary(&cite.thread_key);
        let sender_addr = summary_opt.and_then(|s| {
            s.people
                .iter()
                .find(|p| !p.me && p.address.is_some())
                .or_else(|| s.people.iter().find(|p| p.address.is_some()))
                .and_then(|p| p.address.as_deref())
        });
        let sender_display = {
            let s = cite.sender.trim();
            if !s.is_empty() { s } else { "Unknown sender" }
        };
        let subtitle = if !cite.subject.trim().is_empty() {
            single_line_snippet(&crate::words::subject(&cite.subject))
        } else {
            single_line_snippet(&cite.quote)
        };
        let help_text = if cite.quote.is_empty() {
            format!("{} · {}", sender_display, subtitle)
        } else {
            format!("{} · {}: “{}”", sender_display, cite.date_label, cite.quote)
        };
        let (help_text, part) = if cite.read_in_part { (format!("Read in part · {help_text}"), ", read in part") } else { (help_text, "") };
        let line1 = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                text(sender_display.to_owned())
                    .font(weight(ty::UI, 560.0))
                    .color(i.text)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .a11y_hidden(),
            )
            .children((!cite.date_label.is_empty()).then(|| {
                text(cite.date_label.clone())
                    .font(ty::META)
                    .color(i.faint)
                    .a11y_hidden()
            }));
        // One with a warning says it where its subject stood, as its row does.
        let subtitle = summary_opt.and_then(|s| s.warning.as_ref()).map_or(subtitle, |w| format!("Warning: {w}"));
        let line2 = summary_opt.and_then(|s| crate::parts::impostor::on_row(k, s)).or_else(|| (!subtitle.is_empty()).then(|| {
            text(subtitle.clone())
                .font(ty::META)
                .color(i.muted)
                .truncate()
                .w_full()
                .min_w(0.0)
                .a11y_hidden()
        }));
        let r = row()
            .key(format!("{key_prefix}-cite-{}", cite.index))
            .role("button")
            .label(format!("Source {}: {}, {}{part}", cite.index, sender_display, subtitle))
            .help(help_text)
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(10.0)
            .center_y()
            .radius(10.0)
            .fill(i.page)
            .border(1.0, i.rule)
            .focusable(true)
            .focus_ring(2.0, 0.0, i.accent)
            .hover(i.hover)
            .press(i.pressed)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(sender_avatar_for(k, mail, &cite.thread_key.account, sender_display, sender_addr))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(line1)
                    .children(line2),
            )
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.unified_open_citation(tk.clone(), mid.clone(), tx));
        strip = strip.child(k.interactive(r));
    }
    if citations.len() > 5 {
        strip = strip.child(
            text(format!("+{} more sources", citations.len() - 5))
                .font(ty::KEY)
                .color(i.faint)
                .px(4.0),
        );
    }
    Some(strip)
}

/// Renders an explicit confirmation card for an `AiProposedAction`.
///
/// Safety rule: Tainted proposals (`proposal.tainted == true`) or `ConfirmPopover` / mutating
/// proposals NEVER auto-execute — they require explicit user confirmation with a Cancel option.
fn proposal_card<S: UnifiedHost>(k: &Kit, state: &UnifiedSidebarState, proposal: &AiProposedAction) -> El {
    let i = theme::ink(k.dark);
    let pid = proposal.id.clone();
    let safe_id = pid.replace('/', "_");
    let blocked = proposal.action.confirm == ConfirmationPolicy::Blocked;
    let needs_confirm = proposal.tainted
        || proposal.action.confirm == ConfirmationPolicy::ConfirmPopover
        || proposal.affected_count > 1
        || proposal.action.kind.mutates();
    let confirming = state.confirming_proposal_id.as_deref() == Some(pid.as_str());

    let mut card = col()
        .key(format!("unified-prop-{safe_id}"))
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(10.0)
        .fill(i.page)
        .border(1.0, if proposal.tainted { k.c.danger.fg.alpha(0.45) } else { i.edge })
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .justify_between()
                .child(text(proposal.label.clone()).font(ty::UI_MEDIUM).color(i.text).wrap().grow(1.0).shrink().min_w(0.0))
                .children((proposal.affected_count > 1).then(|| small_badge(k, &format!("{} threads", proposal.affected_count), false))),
        )
        .children((!proposal.detail.is_empty()).then(|| {
            text(proposal.detail.clone()).font(ty::META).color(i.muted).wrap().w_full()
        }));

    if proposal.tainted && !proposal.executed {
        card = card.child(
            text("An email suggested this. Check it before you say yes.")
                .font(ty::KEY)
                .color(k.c.danger.fg)
                .wrap()
                .w_full(),
        );
    }

    if proposal.executed {
        card = card.child(row().gap(6.0).center_y().child(small_badge(k, "Done", true)));
    } else if blocked {
        card = card.child(text("Blocked for safety.").font(ty::META).color(k.c.danger.fg));
    } else if needs_confirm && !confirming {
        let pid_arm = pid.clone();
        let review_btn = row()
            .key(format!("unified-prop-review-{safe_id}"))
            .role("button")
            .label(format!("Review {}", proposal.label))
            .h(28.0)
            .px(10.0)
            .center()
            .radius(7.0)
            .craft_key(k.dark)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .child(text("Confirm action…").font(ty::META).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, _tx: &mut Tx| {
                s.unified_mut().confirming_proposal_id = Some(pid_arm.clone());
                s.unified_mut().rev += 1;
            });
        card = card.child(row().w_full().justify_end().child(k.interactive(review_btn)));
    } else {
        let prop_exec = proposal.clone();
        let cancel_btn = row()
            .key(format!("unified-prop-cancel-{safe_id}"))
            .role("button")
            .label("Cancel")
            .h(28.0)
            .px(10.0)
            .center()
            .radius(7.0)
            .craft_key(k.dark)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .child(text("Cancel").font(ty::META).color(i.text).a11y_hidden())
            .on_press_tx(|s: &mut S, _tx: &mut Tx| {
                s.unified_mut().confirming_proposal_id = None;
                s.unified_mut().rev += 1;
            });
        let run_btn = row()
            .key(format!("unified-prop-confirm-{safe_id}"))
            .role("button")
            .label(format!("Confirm {}", proposal.label))
            .h(28.0)
            .px(10.0)
            .center()
            .radius(7.0)
            .craft_primary(k.dark)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .child(text("Confirm").font(ty::META).color(i.on_primary).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                s.unified_execute_proposal(prop_exec.clone(), tx);
            });
        card = card.child(
            row()
                .w_full()
                .gap(6.0)
                .justify_end()
                .flex_wrap()
                .child(k.interactive(cancel_btn))
                .child(k.interactive(run_btn)),
        );
    }

    card
}

/// What the app says about an answer, under it and as quiet as its sources' heading.
fn quiet_line(k: &Kit, line: &str) -> El {
    text(line.to_owned()).font(ty::META).color(theme::ink(k.dark).faint).wrap().w_full().px(2.0)
}

fn chat_turn_view<S: UnifiedHost>(k: &Kit, mail: &Mail, state: &UnifiedSidebarState, idx: usize, msg: &AiChatMessage, width_pt: f32) -> El {
    let i = theme::ink(k.dark);
    let key_base = format!("unified-turn-{idx}-{}", msg.id.replace('/', "_"));
    match msg.role {
        AiChatRole::User => {
            let max_bubble_w = (width_pt - 52.0).max(160.0_f32.min((width_pt - 28.0).max(80.0)));
            let pill_bg = if k.dark { i.page } else { i.chip };
            row()
                .key(key_base)
                .w_full()
                .pt(if idx == 0 { 2.0 } else { 12.0 })
                .pb(6.0)
                .justify_end()
                .child(
                    col()
                        .max_w(max_bubble_w)
                        .px(13.0)
                        .py(8.0)
                        .radius(16.0)
                        .fill(pill_bg)
                        .child(text(msg.text.clone()).font(ty::UI).color(i.text).wrap().selectable(true)),
                )
        }
        AiChatRole::Assistant => {
            let mut turn = col()
                .key(key_base.clone())
                .w_full()
                .py(4.0)
                .px(2.0)
                .gap(6.0);
            let (prose, in_part) = inbox_api::split_read_in_part(&msg.text);
            if !prose.is_empty() {
                turn = turn.child(rich_prose::<S>(k, format!("{key_base}-prose"), prose, &msg.citations));
            }
            if let Some(sources) = citations_strip::<S>(k, mail, &key_base, &msg.citations) {
                turn = turn.child(sources);
            }
            turn = turn.children(in_part.map(|line| quiet_line(k, line)));
            // Said once, under the last of them.
            if msg.stays_here && !state.messages[idx + 1..].iter().any(|m| m.stays_here) {
                turn = turn.child(quiet_line(k, "If you go on, the answers up to here aren't sent along."));
            }
            for prop in &msg.proposals {
                turn = turn.child(proposal_card::<S>(k, state, prop));
            }
            match msg.status {
                AiChatMessageStatus::Cancelled => {
                    turn = turn.child(text("Stopped").role("status").font(ty::KEY).color(i.faint));
                }
                AiChatMessageStatus::Failed => {
                    turn = turn.child(text("Incomplete — provider error").role("alert").font(ty::KEY).color(k.c.danger.fg));
                }
                _ => {}
            }
            turn
        }
    }
}

fn streaming_turn_view<S: UnifiedHost>(k: &Kit, mail: &Mail, state: &UnifiedSidebarState) -> Option<El> {
    if !state.is_streaming() && state.streaming_error.is_none() {
        return None;
    }
    let i = theme::ink(k.dark);
    let mut turn = col().key("unified-streaming-turn").w_full().py(4.0).px(4.0).gap(6.0);

    // Collapsible step log / live step indicator
    if let Some(step) = state.streaming_step.as_deref() {
        let step_count = state.streaming_steps.len();
        let pill = row()
            .key("unified-stream-step")
            .role("button")
            .label(step.to_owned())
            .expanded(state.steps_expanded)
            .w_full()
            .min_w(0.0)
            .h(26.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(7.0)
            .fill(i.chip)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover(i.hover)
            .cursor(rune::Cursor::Pointer)
            .child(el().size(6.0, 6.0).radius(3.0).fill(i.accent).a11y_hidden())
            .child(text(step.to_owned()).font(ty::META).color(i.muted).truncate().grow(1.0).shrink().min_w(0.0).a11y_hidden())
            .children((step_count > 1).then(|| {
                text(format!("{step_count} steps")).font(ty::KEY).color(i.faint).a11y_hidden()
            }))
            .on_press_tx(|s: &mut S, _tx: &mut Tx| {
                s.unified_mut().steps_expanded = !s.unified().steps_expanded;
                s.unified_mut().rev += 1;
            });
        turn = turn.child(k.interactive(pill));
    } else if !state.streaming_steps.is_empty() {
        let label = format!(
            "{} {} {}",
            state.streaming_steps.len(),
            if state.streaming_steps.len() == 1 { "step" } else { "steps" },
            if state.steps_expanded { "▴" } else { "▾" }
        );
        let toggle = row()
            .key("unified-steps-summary")
            .role("button")
            .label(label.clone())
            .expanded(state.steps_expanded)
            .h(22.0)
            .px(6.0)
            .center_y()
            .radius(5.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover(i.hover)
            .cursor(rune::Cursor::Pointer)
            .child(text(label).font(ty::KEY).color(i.faint).a11y_hidden())
            .on_press_tx(|s: &mut S, _tx: &mut Tx| {
                s.unified_mut().steps_expanded = !s.unified().steps_expanded;
                s.unified_mut().rev += 1;
            });
        turn = turn.child(k.interactive(toggle));
    }

    if state.steps_expanded && !state.streaming_steps.is_empty() {
        let mut log = col().key("unified-steps-list").w_full().pl(10.0).gap(2.0);
        for (idx, step) in state.streaming_steps.iter().enumerate() {
            log = log.child(text(format!("· {step}")).key(format!("unified-step-{idx}")).font(ty::KEY).color(i.muted).wrap());
        }
        turn = turn.child(log);
    }

    // Streaming prose (holding back partial `[1` citation markers!)
    let (prose, in_part) = inbox_api::split_read_in_part(&state.streaming_text);
    let visible = sanitize_streaming_text(prose);
    if !visible.is_empty() {
        turn = turn.child(rich_prose::<S>(k, "unified-stream-prose".to_owned(), visible, &state.streaming_citations));
    }

    if let Some(sources) = citations_strip::<S>(k, mail, "unified-stream", &state.streaming_citations) {
        turn = turn.child(sources);
    }
    turn = turn.children(in_part.map(|line| quiet_line(k, line)));

    for prop in &state.streaming_proposals {
        turn = turn.child(proposal_card::<S>(k, state, prop));
    }

    // Calm inline error state (e.g. provider not configured)
    if let Some((code, message)) = &state.streaming_error {
        // Nothing went wrong: it is for Settings.
        let not_configured = matches!(code.as_str(), "notConfigured" | "appleDoesNotAnswer");
        let err_text = if code == "notConfigured" {
            "Connect an AI provider in Settings › Sorting and AI to ask about your mail.".to_owned()
        } else if message.is_empty() {
            "Couldn't complete the answer.".to_owned()
        } else {
            message.clone()
        };
        let mut card = col()
            .key("unified-stream-error")
            .w_full()
            .padding(10.0)
            .gap(8.0)
            .radius(9.0)
            .fill(i.page)
            .border(1.0, i.rule)
            .child(text(err_text).role(if not_configured { "status" } else { "alert" }).font(ty::META).color(if not_configured { i.muted } else { k.c.danger.fg }).wrap().w_full());
        if not_configured {
            let open_settings = row()
                .key("unified-open-ai-settings")
                .role("button")
                .label("Open AI Settings")
                .h(28.0)
                .px(10.0)
                .center()
                .radius(7.0)
                .craft_key(k.dark)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .cursor(rune::Cursor::Pointer)
                .child(text("Open AI Settings").font(ty::META).color(i.text).a11y_hidden())
                .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::OpenSettingsAt("ai-heading"), tx));
            card = card.child(row().child(k.interactive(open_settings)));
        }
        turn = turn.child(card);
    }

    Some(turn)
}

/// Docked bottom follow-up composer (sibling OUTSIDE `chat-scroll`, zero blur, zero scope
/// dropdown).
fn chat_composer_dock<S: UnifiedHost>(k: &Kit, state: &UnifiedSidebarState, chat_edit: &TextEdit, bg: rune::Color) -> El {
    let i = theme::ink(k.dark);
    let streaming = state.is_streaming();
    let has_text = !chat_edit.text.trim().is_empty();

    let mut dock = col()
        .key("unified-chat-dock")
        .w_full()
        .px(12.0)
        .pt(6.0)
        .pb(12.0)
        .gap(8.0)
        .fill(bg);

    // Queued follow-up pill (when user pressed Enter while streaming)
    if let Some(queued) = &state.queued_followup {
        let q_text = queued.clone();
        dock = dock.child(
            row()
                .key("unified-queued-followup")
                .w_full()
                .px(8.0)
                .py(5.0)
                .gap(6.0)
                .center_y()
                .radius(8.0)
                .fill(i.chip)
                .child(text("Queued:").font(ty::KEY).color(i.accent))
                .child(text(q_text).font(ty::META).color(i.text).truncate().grow(1.0).shrink().min_w(0.0))
                .child(icon_btn::<S>(k, "unified-queued-clear", &icons::CLOSE, "Cancel queued message", |s, _tx| {
                    s.unified_mut().queued_followup = None;
                    s.unified_mut().rev += 1;
                })),
        );
    }

    let placeholder = if streaming {
        "Queue a follow-up…"
    } else if state.messages.is_empty() {
        "Ask about your mail…"
    } else {
        "Ask a follow up"
    };

    // Multi-line composer (`Enter` sends, `Shift+Enter` newline, `Esc` unwind ladder)
    let input = rune::text_input(chat_edit, ty::CONTROL)
        .key(CHAT_INPUT_KEY)
        .w_full()
        .min_h(26.0)
        .max_h(120.0)
        .color(i.text)
        .placeholder(placeholder, i.faint)
        .caret(i.text, k.selection())
        .label(placeholder)
        .on_edit(|s: &mut S| s.unified_chat_edit())
        .on_input_change(|s: &mut S, _tx: &mut Tx| {
            let draft = s.unified_chat_edit().text.clone();
            s.unified_mut().chat_draft = draft;
        })
        .on_input_key(|s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            if s.unified_chat_edit().is_composing() {
                return true;
            }
            if tx.key_repeat() && matches!(ev.key, RuneKey::Enter | RuneKey::Escape) {
                return true;
            }
            match ev.key {
                RuneKey::Escape => {
                    dispatch_escape(s, tx);
                    true
                }
                RuneKey::Enter if ev.mods.shift || ev.mods.alt => {
                    s.unified_chat_edit().insert("\n");
                    let draft = s.unified_chat_edit().text.clone();
                    s.unified_mut().chat_draft = draft;
                    true
                }
                RuneKey::Enter => {
                    let prompt = s.unified_chat_edit().text.clone();
                    submit_chat_prompt(s, prompt, tx);
                    true
                }
                _ => false,
            }
        });

    let action_btn: Option<El> = if streaming {
        let stop = row()
            .key("unified-chat-stop")
            .role("button")
            .label("Stop generating")
            .h(26.0)
            .px(9.0)
            .center()
            .radius(7.0)
            .craft_key(k.dark)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .child(text("Stop").font(ty::META).color(i.text).a11y_hidden())
            .on_press_tx(|s: &mut S, tx: &mut Tx| {
                cancel_running_chat(s, tx);
            });
        Some(k.interactive(stop))
    } else if has_text {
        let send = row()
            .key("unified-chat-send")
            .role("button")
            .label("Send message")
            .h(26.0)
            .px(9.0)
            .center()
            .radius(7.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .child(text("Send").font(ty::META).color(i.on_primary).a11y_hidden());
        Some(
            k.interactive(send.craft_primary(k.dark))
                .on_press_tx(|s: &mut S, tx: &mut Tx| {
                    let prompt = s.unified_chat_edit().text.clone();
                    submit_chat_prompt(s, prompt, tx);
                }),
        )
    } else {
        None
    };

    let well = theme::craft::well(
        row()
            .key("unified-chat-well")
            .w_full()
            .pl(12.0)
            .pr(6.0)
            .py(6.0)
            .gap(6.0)
            .center_y()
            .radius(12.0)
            .child(col().grow(1.0).min_w(0.0).child(input))
            .children(action_btn),
        k.dark,
    );

    dock.child(well)
}

// ---------------------------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------------------------

/// Renders the complete Unified Right-Hand Ask Sidebar (Pre-Chat Empty / Hybrid Search & Commands,
/// Active Multi-Turn Streaming AI Chat) aligned flush with the top toolbar chrome (`head_h`),
/// always docked side-by-side beside the mail pane.
///
/// Zero `backdrop_blur` is used anywhere inside this surface.
#[allow(clippy::too_many_arguments)]
pub fn view<S: UnifiedHost>(
    k: &Kit,
    mail: &Mail,
    state: &UnifiedSidebarState,
    search_edit: &TextEdit,
    chat_edit: &TextEdit,
    width_pt: f32,
    head_h: f32,
    // What Windows' caption buttons take of the panel's top; nothing elsewhere.
    caption_h: f32,
) -> El {
    let i = theme::ink(k.dark);
    let tray_bg = i.canvas;
    let q = state.query.trim();
    let Listed { commands: matched_cmds, hits: mail_hits, total: total_hits, keys: visible_keys, active: active_key } = listed(mail, state);

    let inner = match state.mode {
        SidebarMode::SearchAndCommands => {
            let active_for_input = if q.is_empty() { None } else { active_key.as_deref() };
            let header = search_header::<S>(k, state, search_edit, visible_keys, active_for_input, head_h);
            let scroll_body = if q.is_empty() {
                starter_body::<S>(k, mail, state)
            } else {
                hybrid_body::<S>(k, mail, state, &matched_cmds, &mail_hits, total_hits, active_key.as_deref())
            };
            let scroll = col()
                .key(SEARCH_SCROLL_KEY)
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .scroll_edge_fade(14.0)
                .scroll_margin(12.0)
                .child(scroll_body);
            col()
                .key("unified-panel-search")
                .w_full()
                .h_full()
                .min_h(0.0)
                .child(header)
                .child(k.scroll_bar(scroll))
        }
        SidebarMode::AiChat => {
            let header = chat_header::<S>(k, state, head_h, tray_bg);
            let mut timeline = col().key("unified-chat-timeline").w_full().px(12.0).py(6.0).gap(6.0);
            if state.messages.is_empty() && !state.is_streaming() && state.streaming_error.is_none() {
                timeline = timeline.child(
                    col()
                        .w_full()
                        .py(28.0)
                        .px(4.0)
                        .gap(4.0)
                        .child(text("Ask anything about your mail").font(ty::UI_MEDIUM).color(i.text))
                        .child(
                            text("Answers cite specific emails you can click to read beside this pane.")
                                .font(ty::META)
                                .color(i.muted)
                                .wrap()
                                .w_full(),
                        ),
                );
            } else {
                for (idx, msg) in state.messages.iter().enumerate() {
                    timeline = timeline.child(chat_turn_view::<S>(k, mail, state, idx, msg, width_pt));
                }
                if let Some(live) = streaming_turn_view::<S>(k, mail, state) {
                    timeline = timeline.child(live);
                }
            }
            let scroll = col()
                .key(CHAT_SCROLL_KEY)
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: true })
                .scroll_edge_fade(14.0)
                .child(timeline);
            // Sticky borderless top header + scrollable transcript + borderless follow-up dock.
            col()
                .key("unified-panel-chat")
                .w_full()
                .h_full()
                .min_h(0.0)
                .child(header)
                .child(k.scroll_bar(scroll))
                .child(chat_composer_dock::<S>(k, state, chat_edit, tray_bg))
        }
    };

    // Opaque docked surface: flush against top/right/bottom window chrome (zero dead top space,
    // zero border seam on floating-tray themes; symmetric 1pt leading seam on flush-canvas light
    // or Increase Contrast mode matching `depth::flush_tray` on the left sidebar).
    let mut surface = col()
        .key(SIDEBAR_KEY)
        .role("complementary")
        .label("Ask, search, and commands")
        .w(width_pt)
        .h_full()
        .min_h(0.0)
        .fill(tray_bg)
        .transition(rune::Transition::none())
        .on_press(|_: &mut S| {});
    if depth::flush_canvas() && (!k.dark || theme::look().contrast) {
        surface = surface.border_sides([0.0, 0.0, 0.0, 1.0], i.tray_edge);
    }
    // Under Windows' caption buttons the panel starts below them, whole: beside them its field had
    // half its width, and its Close stood against the window's own.
    let strip = (caption_h > 0.0).then(|| el().key("unified-caption").w_full().h(caption_h).window_drag().a11y_hidden());
    let inner = if strip.is_some() { col().key("unified-below-caption").w_full().grow(1.0).min_h(0.0).child(inner) } else { inner };
    let surface = surface.child(col().w_full().h_full().min_h(0.0).fill(tray_bg).children(strip).child(inner));

    // Left-edge drag resize handle positioned cleanly over the seam (`-4..+4pt`) so the
    // sidebar fits its exact `width_pt` slot without clipping 8pt off the right edge.
    let handle = el()
        .key(RESIZE_KEY)
        .role("separator")
        .label("Resize AI sidebar")
        .absolute(-4.0, 0.0)
        .w(8.0)
        .h_full()
        .cursor(rune::Cursor::ResizeColumn)
        .on_drag(move |s: &mut S, d: &mut rune::Drag, tx: &mut Tx| match d.phase {
            rune::Phase::Down => d.data = width_pt,
            rune::Phase::Move => {
                // Dragging left widens the trailing right-hand sidebar.
                s.unified_mut().set_width(d.data - d.dx);
                tx.instant();
            }
            rune::Phase::Up => {
                if !d.cancelled() {
                    s.unified_mut().set_width(d.data - d.dx);
                }
                tx.instant();
            }
        })
        .on_double_press_tx(|s: &mut S, tx: &mut Tx| {
            s.unified_mut().set_width(DEFAULT_WIDTH_PT);
            tx.instant();
        });

    el()
        .key("unified-docked-wrap")
        .w(width_pt)
        .h_full()
        .min_h(0.0)
        .transition(rune::Transition::none())
        .child(surface)
        .child(handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rich_prose_parses_bold_code_bullets_and_citations() {
        let p = parse_rich_prose("- **Total:** `$42.00` [1]\nSee receipt [2]");
        assert_eq!(p.text, "• Total: $42.00 [1]\nSee receipt [2]");
        assert_eq!(p.bold.len(), 1);
        assert_eq!(&p.text[p.bold[0].clone()], "Total:");
        assert_eq!(p.code.len(), 1);
        assert_eq!(&p.text[p.code[0].clone()], "$42.00");
        assert_eq!(p.citations.len(), 2);
        assert_eq!(p.citations[0].1, 1);
        assert_eq!(&p.text[p.citations[0].0.clone()], "[1]");
        assert_eq!(p.citations[1].1, 2);
        assert_eq!(&p.text[p.citations[1].0.clone()], "[2]");
    }

    #[test]
    fn empty_state_helpers_normalize_snippets_initials_and_hues() {
        assert_eq!(single_line_snippet("Line 1\n  Line 2\t\tLine 3  "), "Line 1 Line 2 Line 3");
        assert_eq!(single_line_snippet("   \n  "), "");

        assert_eq!(sender_initials("Stratus Cloud Billing", Some("billing@stratus.example")), "SC");
        assert_eq!(sender_initials("student_accounts@pitzer.edu", None), "S");
        assert_eq!(sender_initials("", Some("hello@example.com")), "H");
        assert_eq!(sender_initials("---", None), "?");

        let h1 = sender_hue("billing@stratus.example");
        let h2 = sender_hue("billing@stratus.example");
        assert_eq!(h1, h2);
        assert!((0.0..360.0).contains(&h1));
    }

    /// Return runs the highlighted row, so that's always one of those drawn, whatever was highlighted for
    /// the words before: also Ask AI where it isn't offered, and none where there are none.
    #[test]
    fn what_is_highlighted_is_always_listed() {
        let mut host = TestUnifiedHost::new();
        for q in ["settings", "draft reply", ">settings", ">zzzz", "who wrote to me?", "zzzz"] {
            for was in [None, Some(KEY_ASK_ROW), Some(KEY_SEARCH_ROW), Some("cmd-gone")] {
                host.unified.query = q.to_owned();
                host.unified.active_row_key = was.map(str::to_owned);
                let now = listed(&host.mail, &host.unified);
                assert_eq!(now.active.is_none(), now.keys.is_empty(), "{q}, {was:?}");
                assert!(now.active.iter().all(|a| now.keys.contains(a)), "{q}, {was:?}: {:?}", now.active);
                if q == ">zzzz" {
                    assert_eq!(now.active, None);
                }
            }
        }
    }

    struct TestUnifiedHost {
        mail: Mail,
        accounts: crate::accounts::Accounts,
        unified: UnifiedSidebarState,
        search_edit: TextEdit,
        chat_edit: TextEdit,
        pending_prompt: String,
        chat_sends: Vec<(Option<String>, String)>,
        chat_cancels: Vec<String>,
        chat_loads: Vec<String>,
        opened_searches: Vec<(String, bool)>,
    }

    impl TestUnifiedHost {
        fn new() -> Self {
            let mail = Mail::new(
                inbox_core::Settings::default(),
                inbox_core::LocalClock::new(1_700_000_000_000, 0),
                &std::collections::HashMap::new(),
            );
            let mut unified = UnifiedSidebarState::default();
            unified.open = true;
            unified.mode = SidebarMode::SearchAndCommands;
            Self {
                mail,
                accounts: crate::accounts::Accounts::default(),
                unified,
                search_edit: TextEdit::new(""),
                chat_edit: TextEdit::new(""),
                pending_prompt: String::new(),
                chat_sends: Vec::new(),
                chat_cancels: Vec::new(),
                chat_loads: Vec::new(),
                opened_searches: Vec::new(),
            }
        }
    }

    impl Host for TestUnifiedHost {
        fn mail(&self) -> &Mail { &self.mail }
        fn send(&mut self, event: Event, _tx: &mut Tx) { let _ = self.mail.step(event, 0.0); }
        fn send_quiet(&mut self, event: Event) { let _ = self.mail.step(event, 0.0); }
        fn reply_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn thread_find(&self) -> &rune::TextEdit { unreachable!() }
        fn thread_find_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn query_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn visible_rows(&mut self, _: std::ops::Range<usize>) {}
        fn accounts(&self) -> &crate::accounts::Accounts { &self.accounts }
        fn mac(&self) -> crate::native::MacState { unreachable!() }
        fn send_when_read(&mut self, _: inbox_api::Key, _: Event, _: &mut Tx) {}
        fn set_mac(&mut self, _: crate::native::MacChange, _: &mut Tx) {}
        fn remote_act(&mut self, _: crate::remote::Act, _: &mut Tx) {}
        fn remote_back(&mut self) -> bool { false }
        fn servers_act(&mut self, _: crate::servers::Act, _: &mut Tx) {}
        fn invite_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn mac_name_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn form_edit(&mut self, _: crate::accounts::Field) -> &mut rune::TextEdit { unreachable!() }
        fn rename_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn client_rename_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn account(&mut self, _: crate::accounts::Action, _: &mut Tx) {}
        fn html(&self) -> &crate::html::Html { unreachable!() }
        fn html_mut(&mut self) -> &mut crate::html::Html { unreachable!() }
        fn html_event(&mut self, _: inbox_html_rune::HtmlViewEvent, _: &mut Tx) {}
        fn composer(&self) -> &crate::compose::Composer { unreachable!() }
        fn compose_mut(&mut self) -> &mut crate::compose::Composer { unreachable!() }
        fn compose_edit(&mut self, _: crate::compose::Field) -> &mut rune::TextEdit { unreachable!() }
        fn compose_edited(&mut self, _: crate::compose::Field, _: &mut Tx) {}
        fn compose_enter(&mut self, _: crate::compose::Field) {}
        fn compose_suggest(&mut self, _: crate::compose::Field, _: i32) -> bool { false }
        fn compose_accept(&mut self, _: crate::compose::Field) -> bool { false }
        fn compose_hide_people(&mut self) {}
        fn compose_pick(&mut self, _: crate::compose::Field, _: String) {}
        fn compose_remove(&mut self, _: crate::compose::Field, _: usize) {}
        fn compose_toggle(&mut self, _: bool) {}
        fn compose_show_bcc(&mut self) {}
        fn compose_keep_this(&mut self) {}
        fn compose_open_other(&mut self, _: &mut Tx) {}
        fn compose_paste(&mut self, _: crate::compose::Field, _: &str) {}
        fn compose_line(&mut self, _: &str) {}
        fn compose_attach(&mut self, _: &[std::path::PathBuf], _: &mut Tx) {}
        fn compose_attach_picture(&mut self, _: &[u8], _: &mut Tx) {}
        fn compose_unattach(&mut self, _: usize, _: &mut Tx) {}
        fn compose_all_files(&mut self) {}
        fn opener_blocks(&mut self, _: &rune::KeyEvent, _: &Tx) -> bool { false }
        fn cancel_remove(&mut self) -> bool { false }
        fn signature_edit(&mut self, _: &str) -> &mut rune::TextEdit { unreachable!() }
        fn signature_changed(&mut self, _: &str, _: &mut Tx) {}
        fn signature_open(&mut self, _: Option<String>, _: &mut Tx) {}
        fn set_default_from(&mut self, _: &str, _: &str, _: &mut Tx) {}
        fn opencode_edit(&mut self) -> &mut crate::mail::OpenCodeState { unreachable!() }
        fn compose_moving(&mut self, _: f64) {}
        fn compose_from_open(&mut self) {}
        fn compose_from_typed(&mut self, _: &str) -> String { String::new() }
        fn compose_later_open(&mut self, _: bool) {}
        fn compose_later(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn compose_later_unread(&mut self) {}
        fn compose_from(&mut self, _: String, _: String) {}
        fn writer_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
        fn snippet_edit(&mut self, _: bool) -> &mut rune::TextEdit { unreachable!() }
        fn rule_edit(&mut self, _: crate::mail::rules::Field) -> &mut rune::TextEdit { unreachable!() }
        fn agents_act(&mut self, _: crate::agents::Act, _: &mut Tx) {}
        fn settings_section(&self) -> crate::parts::settings::Section { unreachable!() }
        fn set_settings_section(&mut self, _: crate::parts::settings::Section) {}
        fn settings_search(&self) -> &rune::TextEdit { unreachable!() }
        fn settings_search_edit(&mut self) -> &mut rune::TextEdit { unreachable!() }
    }

    impl UnifiedHost for TestUnifiedHost {
        fn unified(&self) -> &UnifiedSidebarState { &self.unified }
        fn unified_mut(&mut self) -> &mut UnifiedSidebarState { &mut self.unified }
        fn unified_search_edit(&mut self) -> &mut TextEdit { &mut self.search_edit }
        fn unified_chat_edit(&mut self) -> &mut TextEdit { &mut self.chat_edit }
        fn unified_ask(&mut self, req: AiReq, _tx: &mut Tx) {
            self.unified_ask_quiet(req);
        }
        fn unified_ask_quiet(&mut self, req: AiReq) {
            match req {
                AiReq::ChatSend(chat_req) => self.chat_sends.push((chat_req.session_id, chat_req.text)),
                AiReq::ChatCancel { run_id } => self.chat_cancels.push(run_id),
                AiReq::ChatLoad { session_id } => self.chat_loads.push(session_id),
                _ => {}
            }
        }
        fn unified_open_search(&mut self, query: String, focus_search: bool, _tx: &mut Tx) {
            self.opened_searches.push((query, focus_search));
        }
        fn unified_open_citation(&mut self, _: Key, _: Option<String>, _: &mut Tx) {}
        fn unified_execute_proposal(&mut self, _: AiProposedAction, _: &mut Tx) {}
    }

    fn submit_trigger_view(_s: &TestUnifiedHost, _cx: &mut rune::Cx<TestUnifiedHost>) -> El {
        el()
            .key("submit-trigger")
            .size(100.0, 40.0)
            .on_press_tx(|s: &mut TestUnifiedHost, tx: &mut Tx| {
                let prompt = s.pending_prompt.clone();
                submit_chat_prompt(s, prompt, tx);
            })
    }

    fn trigger_submit(rt: &mut rune::Runtime<TestUnifiedHost>, prompt: &str) {
        rt.state.pending_prompt = prompt.to_owned();
        rt.frame(0.0);
        rt.pointer_down(20.0, 20.0);
        rt.pointer_up(20.0, 20.0);
        rt.frame(0.0);
    }

    fn escape_trigger_view(_s: &TestUnifiedHost, _cx: &mut rune::Cx<TestUnifiedHost>) -> El {
        el().key("escape-trigger").size(100.0, 40.0).on_press_tx(|s: &mut TestUnifiedHost, tx: &mut Tx| dispatch_escape(s, tx))
    }

    /// Without the focus, the next letters typed are the mailbox's commands: "elena" marked a
    /// conversation done.
    #[test]
    fn escape_that_clears_a_field_leaves_the_keys_in_it() {
        for mode in [SidebarMode::SearchAndCommands, SidebarMode::AiChat] {
            let mut host = TestUnifiedHost::new();
            host.unified.mode = mode;
            host.unified.query = "zz".to_owned();
            host.unified.chat_draft = "zz".to_owned();
            for edit in [&mut host.search_edit, &mut host.chat_edit] {
                *edit = TextEdit::new("zz");
                edit.focused = true;
            }
            let mut rt = rune::Runtime::new(host, escape_trigger_view, (200.0, 100.0), rune::Env::new(true, 1.0));
            rt.frame(0.0);
            rt.pointer_down(20.0, 20.0);
            rt.pointer_up(20.0, 20.0);
            rt.frame(0.0);
            let edit = if mode == SidebarMode::AiChat { &rt.state.chat_edit } else { &rt.state.search_edit };
            assert_eq!(edit.text, "", "{mode:?}");
            assert!(edit.focused, "{mode:?} lost the keys to the mailbox");
        }
    }

    #[test]
    fn initial_ask_populates_search_but_followup_turns_do_not_overwrite_search() {
        let mut rt = rune::Runtime::new(
            TestUnifiedHost::new(),
            submit_trigger_view,
            (200.0, 100.0),
            rune::Env::new(true, 1.0),
        );

        // 1. Initial Ask submitted from SearchAndCommands opens & populates the left Search bar.
        assert!(should_open_linked_search(&rt.state.unified));
        trigger_submit(&mut rt, "invoices from Acme");
        assert_eq!(rt.state.chat_sends, vec![(None, "invoices from Acme".to_owned())]);
        assert_eq!(rt.state.opened_searches, vec![("invoices from Acme".to_owned(), false)]);
        assert_eq!(rt.state.unified.mode, SidebarMode::AiChat);

        // Finish streaming run so the next turn submits immediately instead of queuing.
        let _ = rt.state.unified.cancel_active_run();

        // 2. Follow-up turn typed into `Ask a follow up` ONLY sends to AI chat and does NOT touch search.
        assert!(!should_open_linked_search(&rt.state.unified));
        trigger_submit(&mut rt, "which one is due first?");
        assert_eq!(
            rt.state.chat_sends,
            vec![
                (None, "invoices from Acme".to_owned()),
                (None, "which one is due first?".to_owned()),
            ]
        );
        assert_eq!(
            rt.state.opened_searches,
            vec![("invoices from Acme".to_owned(), false)],
            "follow-up turn must NOT overwrite the left Search bar"
        );

        // 3. Starting a fresh `+ New chat` and submitting its initial prompt DOES populate search.
        let _ = rt.state.unified.cancel_active_run();
        rt.state.unified.new_chat(None);
        assert!(should_open_linked_search(&rt.state.unified));
        trigger_submit(&mut rt, "flight confirmations");
        assert_eq!(
            rt.state.opened_searches,
            vec![
                ("invoices from Acme".to_owned(), false),
                ("flight confirmations".to_owned(), false),
            ]
        );

        // 4. Reopening a persisted session and sending a follow-up does NOT overwrite search.
        let _ = rt.state.unified.cancel_active_run();
        let _ = rt.state.unified.reopen_session("session-42".to_owned());
        assert!(!should_open_linked_search(&rt.state.unified));
        trigger_submit(&mut rt, "ok thanks");
        assert_eq!(
            rt.state.opened_searches,
            vec![
                ("invoices from Acme".to_owned(), false),
                ("flight confirmations".to_owned(), false),
            ]
        );
    }

    fn sidebar_with_popover_view(s: &TestUnifiedHost, cx: &mut rune::Cx<TestUnifiedHost>) -> El {
        let look = theme::begin(cx, true, &inbox_core::ThemeId::default(), inbox_core::Accent::Blue, s.mail.clock());
        let k = theme::kit(look);
        let sidebar = view::<TestUnifiedHost>(&k, &s.mail, &s.unified, &s.search_edit, &s.chat_edit, 380.0, 48.0, 0.0);
        let layer: Vec<El> = history_popover::<TestUnifiedHost>(&k, &s.mail, &s.unified, 380.0).into_iter().collect();
        rune_kit::root(
            row()
                .key("test-root")
                .w_full()
                .h_full()
                .child(el().key("test-left").grow(1.0).h_full())
                .child(sidebar),
            layer,
        )
    }

    fn click_key(rt: &mut rune::Runtime<TestUnifiedHost>, key_suffix: &str) -> [f32; 4] {
        rt.frame(0.1);
        let tree = rt.elements();
        let node = tree
            .iter()
            .find(|n| n.path.ends_with(key_suffix))
            .unwrap_or_else(|| panic!("expected element ending with `{key_suffix}`"));
        let r = node.rect;
        let cx = r[0] + r[2] * 0.5;
        let cy = r[1] + r[3] * 0.5;
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(0.1);
        r
    }

    #[test]
    fn plus_button_returns_to_default_ask_and_next_submit_starts_fresh_chat() {
        let mut host = TestUnifiedHost::new();
        host.unified.open_chat(None);
        let _ = host.unified.begin_user_turn("when is my flight?".into(), 1000);
        host.unified.mark_run_started("run-active".into(), "sess-old".into());
        host.chat_edit = TextEdit::new("unsent draft");

        let mut rt = rune::Runtime::new(host, sidebar_with_popover_view, (800.0, 600.0), rune::Env::new(true, 1.0));

        // Verify `+` button matches top-bar Compose target dimensions (32x32).
        let plus_rect = click_key(&mut rt, "unified-chat-new");
        assert!((plus_rect[2] - theme::frame::target()).abs() < 0.5);
        assert!((plus_rect[3] - theme::frame::target()).abs() < 0.5);

        // Clicking `+` cancels active stream, clears session, and routes to Mode A (default Ask).
        assert_eq!(rt.state.chat_cancels, vec!["run-active"]);
        assert_eq!(rt.state.unified.mode, SidebarMode::SearchAndCommands);
        assert!(rt.state.unified.active_session_id.is_none());
        assert!(rt.state.unified.messages.is_empty());
        assert!(rt.state.chat_edit.text.is_empty());
        assert!(rt.state.search_edit.text.is_empty());

        // Submitting a new query from Mode A creates a brand-new chat (`session_id: None`).
        let req = rt.state.unified.begin_user_turn("summarize receipts".into(), 2000);
        assert_eq!(req.session_id, None);
        assert_eq!(rt.state.unified.mode, SidebarMode::AiChat);
    }

    #[test]
    fn history_popover_toggles_selects_session_and_dismisses_on_esc_and_outside_click() {
        let mut host = TestUnifiedHost::new();
        host.unified.sessions = vec![
            inbox_api::AiChatSession {
                id: "sess-flight".into(),
                title: "when is my united flight".into(),
                preview: "Your next United flight I found is UA 5...".into(),
                created_ms: 1_700_000_000_000,
                updated_ms: 1_700_000_000_000,
                message_count: 2,
                scope: AiChatScope::AllMail,
            },
            inbox_api::AiChatSession {
                id: "sess-voice".into(),
                title: "Voice question".into(),
                preview: String::new(),
                created_ms: 1_699_000_000_000,
                updated_ms: 1_699_000_000_000,
                message_count: 1,
                scope: AiChatScope::AllMail,
            },
        ];
        host.unified.open_chat(None);
        host.unified.active_session_id = Some("sess-flight".into());

        let mut rt = rune::Runtime::new(host, sidebar_with_popover_view, (800.0, 600.0), rune::Env::new(true, 1.0));

        // 1. Clicking `≡` opens the floating history popover anchored below it.
        let btn_rect = click_key(&mut rt, HISTORY_BTN_KEY);
        assert!((btn_rect[2] - theme::frame::target()).abs() < 0.5);
        assert!((btn_rect[3] - theme::frame::target()).abs() < 0.5);
        assert!(rt.state.unified.history_open);
        assert!(rt.elements().iter().any(|n| n.path.ends_with(HISTORY_POPOVER_KEY)));

        // 2. Pressing `Esc` dismisses the popover cleanly while staying in Chat view.
        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() });
        rt.frame(0.0);
        assert!(!rt.state.unified.history_open);
        assert_eq!(rt.state.unified.mode, SidebarMode::AiChat);
        assert!(!rt.elements().iter().any(|n| n.path.ends_with(HISTORY_POPOVER_KEY)));

        // 3. Re-open and dismiss by clicking outside the popover.
        click_key(&mut rt, HISTORY_BTN_KEY);
        assert!(rt.state.unified.history_open);
        rt.pointer_down(100.0, 300.0);
        rt.pointer_up(100.0, 300.0);
        rt.frame(0.0);
        assert!(!rt.state.unified.history_open);

        // 4. Re-open and click a chat row -> selects that session and closes popover.
        click_key(&mut rt, HISTORY_BTN_KEY);
        assert!(rt.state.unified.history_open);
        click_key(&mut rt, "unified-history-item-sess-voice");
        assert!(!rt.state.unified.history_open);
        assert_eq!(rt.state.unified.active_session_id.as_deref(), Some("sess-voice"));
        assert_eq!(rt.state.chat_loads, vec!["sess-voice"]);
    }

    #[test]
    fn matching_mail_uses_plain_heading_without_show_all_and_scrolls_beyond_six_hits() {
        let mut host = TestUnifiedHost::new();
        host.unified.set_query("invoice".into(), false, false, None);
        let hits: Vec<SearchHit> = (0..12)
            .map(|idx| {
                let row = inbox_api::Summary {
                    key: Key::new("acct", format!("t-{idx}")),
                    facts: inbox_api::Card {
                        account: "acct".into(),
                        id: format!("t-{idx}"),
                        subject: format!("Invoice #{idx}"),
                        sender: format!("Sender {idx}"),
                        sender_address: Some(format!("sender{idx}@acme.example")),
                        preview: format!("Preview line {idx}"),
                        date: 1_700_000_000_000,
                        unread: false,
                        unread_count: 0,
                        messages: 1,
                        starred: false,
                        attachment: false,
                        draft: false,
                        invite: false,
                        team: false,
                        category: String::new(),
                        basis: String::new(),
                        arrived_at: None,
                    },
                    participants: format!("Sender {idx}"),
                    people: Vec::new(),
                    lead: format!("Sender {idx}"),
                    mailboxes: vec!["inbox".into()],
                    fresh: false,
                    impostor: None,
                    warning: None,
                    signin: None,
                    pinned: false,
                    watched: false,
                    reply_all: false,
                    triage: None,
                };
                SearchHit { row, matches: Default::default(), server: false }
            })
            .collect();
        host.mail.ai.search = Some((
            "invoice".into(),
            inbox_api::SearchPage {
                revision: 1,
                top: 0,
                hits,
                total: 40,
                more: false,
                next: None,
                indexing: 0,
                changed: false,
                rejected: Vec::new(),
                entities: Vec::new(),
                ranked: true,
            },
        ));

        let mut rt = rune::Runtime::new(host, sidebar_with_popover_view, (800.0, 900.0), rune::Env::new(true, 1.0));
        rt.frame(0.1);
        rt.frame(0.1);
        let tree = rt.elements();

        // Heading is plain "Matching mail" with no count suffix and no "Show all" button.
        assert!(!tree.iter().any(|n| n.path.ends_with("unified-mail-show-all-hdr")));
        let sec_texts: Vec<&str> = tree
            .iter()
            .filter(|n| n.path.contains("unified-sec-mail"))
            .filter_map(|n| n.text.as_deref())
            .collect();
        assert_eq!(sec_texts, vec!["Matching mail"]);

        // Virtualized list renders hits well past the old 6-row cap.
        let rendered_mail_rows = (0..12)
            .filter(|idx| {
                let expected = email_row_key(&Key::new("acct", format!("t-{idx}")));
                tree.iter().any(|n| n.path.ends_with(&expected))
            })
            .count();
        assert!(rendered_mail_rows > 6, "expected > 6 rendered rows, got {rendered_mail_rows}");
    }
}
