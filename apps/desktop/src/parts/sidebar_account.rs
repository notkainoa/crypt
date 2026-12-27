//! Left sidebar account header, floating account menu popover, full-width hairline group
//! dividers, and calm unboxed utility footer.

use std::cell::Cell;

use inbox_api::{Account, SyncState};
use inbox_core::{Hotkey, Key, MailScope};
use rune::{Color, Cursor, El, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::host::Host;
use crate::mail::dir::{self, Reach};
use crate::mail::{Event, Mail};
use crate::parts::mark::{self, Provider};
use crate::parts::{accounts as acct_ui, tooltip};
use crate::theme::{self, ty, weight};
use crate::{icons, keys};

/// Key of the sidebar top account switcher button.
pub const ACCOUNT_PICKER_KEY: &str = "nav-account-picker";
/// Key of the floating account menu popover.
pub const ACCOUNT_MENU_KEY: &str = "nav-account-menu";

thread_local! {
    static ACCOUNT_MENU_OPEN: Cell<bool> = const { Cell::new(false) };
    /// Last laid-out screen rect `[x, y, w, h]` of the sidebar account trigger, used to anchor
    /// the floating account menu popover cleanly beneath it.
    static PICKER_RECT: Cell<Option<[f32; 4]>> = const { Cell::new(None) };
}

pub fn account_menu_open() -> bool {
    ACCOUNT_MENU_OPEN.with(Cell::get)
}

pub fn set_account_menu_open(open: bool) {
    ACCOUNT_MENU_OPEN.with(|c| c.set(open));
}

pub fn toggle_account_menu() {
    ACCOUNT_MENU_OPEN.with(|c| c.set(!c.get()));
}

pub fn record_picker_rect(rect: [f32; 4]) {
    PICKER_RECT.with(|c| c.set(Some(rect)));
}

pub fn picker_rect() -> Option<[f32; 4]> {
    PICKER_RECT.with(Cell::get)
}

/// Fine full-width hairline divider between logical sidebar groups (no section headings).
/// Aligned flush with the sidebar row icons' leading edge (`15 pt`) and trailing edge (`14 pt`).
pub fn group_divider(k: &Kit, key: &str) -> El {
    let i = theme::ink(k.dark);
    row()
        .key(key.to_owned())
        .w_full()
        .pl(15.0)
        .pr(14.0)
        .py(8.0)
        .a11y_hidden()
        .child(el().w_full().h(1.0).fill(i.rule))
}

/// Whether signing in again will actually help this account (expired token or refused password).
/// Excludes changed/untrusted certificates (typing a password does not fix a certificate),
/// provider-side blocks (`password_is_fine`), sending-only refusals (`only_sending`), refused
/// OAuth clients, and transient `signInUnsure` retries.
pub fn account_needs_signin(mail: &Mail, a: &Account) -> bool {
    if matches!(a.sync, SyncState::Retry { cause: inbox_api::Fault::Certificate, .. }) {
        return false;
    }
    if let Some(t) = a.trouble.as_ref() {
        if t.kind == inbox_api::TroubleKind::Certificate
            || crate::words::password_is_fine(Some(t))
            || crate::words::only_sending(Some(t))
            || t.reason == Some("signInUnsure")
            || t.reason.and_then(crate::words::client_problem).is_some()
        {
            return false;
        }
    }
    matches!(mail.directory().reach(&a.info.id), Reach::SignIn)
        || matches!(
            a.sync,
            SyncState::SignInNeeded
                | SyncState::Retry {
                    cause: inbox_api::Fault::AuthRequired | inbox_api::Fault::Credentials,
                    ..
                }
        )
}

/// Whether an account demands user action (sign-in needed, untrusted certificate, sending refused,
/// locked account, full disk, etc.), even when typing a password is not the remedy.
pub fn account_needs_attention(mail: &Mail, a: &Account) -> bool {
    account_needs_signin(mail, a)
        || matches!(a.sync, SyncState::Retry { cause: inbox_api::Fault::Certificate, .. })
        || a.trouble.as_ref().is_some_and(crate::words::trouble_acts)
}

/// Whether an account has any sync/offline/sign-in/attention problem worth noting.
pub fn account_has_trouble(mail: &Mail, a: &Account) -> bool {
    account_needs_attention(mail, a) || !matches!(mail.directory().reach(&a.info.id), Reach::Ok)
}

/// Concise status string ("Up to date", "Syncing…", "Offline", "Needs sign-in", "Needs attention",
/// or sending-refused words) and whether it demands user action (`true` = danger red).
pub fn account_standing(mail: &Mail, a: &Account, accounts: &crate::accounts::Accounts) -> (String, bool) {
    if mail.directory().demo() {
        return ("Demo mail".to_owned(), false);
    }
    if account_needs_signin(mail, a) {
        return ("Needs sign-in".to_owned(), true);
    }
    if let Some(t) = a.trouble.as_ref()
        && crate::words::only_sending(Some(t))
        && let Some(words) = t.reason.and_then(crate::words::sign_in_state)
    {
        return (words.to_owned(), true);
    }
    if mail.directory().offline() || a.prefetch.path == inbox_api::NetworkPath::Offline {
        return ("Offline".to_owned(), false);
    }
    let (words, problem) = acct_ui::state_words(mail, a, accounts);
    if problem || matches!(a.sync, SyncState::Retry { cause: inbox_api::Fault::Certificate, .. }) {
        return ("Needs attention".to_owned(), true);
    }
    if words.starts_with("Syncing") || words.contains("downloading") || words.contains("Older mail") {
        return ("Syncing…".to_owned(), false);
    }
    if words.starts_with("Couldn't sync") || words.starts_with("Offline") {
        return ("Not updating".to_owned(), false);
    }
    if words.starts_with("Paused") {
        return ("Paused".to_owned(), false);
    }
    if words.starts_with("Up to date") || words.is_empty() {
        return ("Up to date".to_owned(), false);
    }
    (words, false)
}

fn account_hue(a: &Account) -> f32 {
    if a.info.hue.is_finite() && a.info.hue > 0.5 {
        a.info.hue.rem_euclid(360.0)
    } else {
        let seed = a.info.address.as_deref().unwrap_or(&a.info.name);
        let h = seed
            .bytes()
            .fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
        (h % 360) as f32
    }
}

/// Draws a single circular account face or provider logo at `size` pt.
/// Order: Contacts/demo picture -> known provider brand mark -> tinted initials circle.
pub fn account_face_circle(k: &Kit, mail: &Mail, a: &Account, size: f32, ring_bg: Option<Color>) -> El {
    use crate::mail::faces::Face;
    let i = theme::ink(k.dark);
    let r = size / 2.0;
    let addr = a.info.address.as_deref().unwrap_or_default();

    let inner = match crate::mail::faces::face(mail, &a.info.id, addr) {
        Face::Picture(px, [w, h]) if w > 0.0 && h > 0.0 => {
            let scale = (size / w).max(size / h);
            el().size(size, size)
                .radius(r)
                .clip_rounded(r)
                .center()
                .child(el().size((w * scale).round(), (h * scale).round()).pixels(&px))
        }
        _ => {
            let provider = Provider::of(a, false);
            match provider {
                Provider::Other { .. } => {
                    let (bg, fg) = theme::face(k.dark, account_hue(a));
                    let mark = mark::mark_of(a);
                    let font_sz = if mark.chars().count() > 1 {
                        (size * 0.42).round().max(8.0)
                    } else {
                        (size * 0.50).round().max(9.0)
                    };
                    row()
                        .size(size, size)
                        .radius(r)
                        .center()
                        .fill(bg)
                        .child(text(mark).font(rune::TextStyle::new(font_sz, 640.0).lh(size)).color(fg).a11y_hidden())
                }
                Provider::Google if !cfg!(target_arch = "wasm32") => row()
                    .size(size, size)
                    .radius(r)
                    .clip_rounded(r)
                    .center()
                    .fill(Color::WHITE)
                    .border(1.0, i.rule)
                    .child(icon(&crate::logos::GOOGLE, (size * 0.58).round()).color(Color::BLACK).a11y_hidden()),
                known => el()
                    .size(size, size)
                    .radius(r)
                    .clip_rounded(r)
                    .center()
                    .child(mark::provider_mark(k, known, size)),
            }
        }
    };

    let mut badge = el()
        .size(size, size)
        .min_w(size)
        .min_h(size)
        .radius(r)
        .center()
        .a11y_hidden()
        .child(inner);
    if let Some(bg) = ring_bg {
        badge = badge.border(1.5, bg);
    }
    badge
}

/// Compact cluster of overlapping circular account faces (up to 3) for `"All accounts"`.
pub fn stacked_account_faces(k: &Kit, mail: &Mail, accounts: &[Account], circle_size: f32, ring_bg: Color) -> El {
    let shown = accounts.len().min(3);
    let overlap = (circle_size * 0.22).round();
    let mut r = row().key("account-faces-stack").center_y().a11y_hidden();
    for (idx, a) in accounts.iter().take(shown).enumerate() {
        let face = account_face_circle(k, mail, a, circle_size, Some(ring_bg));
        r = r.child(if idx > 0 { face.ml(-overlap) } else { face });
    }
    r
}

fn status_dot(k: &Kit, danger: bool, accent: bool, size: f32) -> El {
    let i = theme::ink(k.dark);
    let fill = if danger {
        k.c.danger.fg
    } else if accent {
        i.accent
    } else {
        k.c.warning.fg
    };
    el().size(size, size).radius(size / 2.0).fill(fill).a11y_hidden()
}

fn any_account_trouble(mail: &Mail) -> (bool, bool, bool) {
    let dir = mail.directory();
    if dir.demo() {
        return (false, false, false);
    }
    let any_signin = dir.accounts.iter().any(|a| account_needs_signin(mail, a));
    let any_attention = any_signin || dir.accounts.iter().any(|a| account_needs_attention(mail, a));
    let any_sync = dir.accounts.iter().any(|a| account_has_trouble(mail, a));
    (any_signin, any_attention, any_sync)
}

/// Borderless inline account header: stacked faces/logo + active account name + always-visible
/// chevron arrow (legible `i.muted`, brightening to `i.text` on hover/focus) with a calm rounded
/// field appearing on hover, press, focus, or while the account menu is open.
pub fn account_header<S: Host>(k: &Kit, mail: &Mail, in_sheet: bool) -> Option<El> {
    let dir = mail.directory();
    if dir.accounts.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let many = dir.accounts.len() > 1;
    let current = if many {
        mail.sidebar_account().map(str::to_owned)
    } else {
        Some(dir.accounts[0].info.id.clone())
    };
    let active_acct = current.as_deref().and_then(|id| dir.account(id));
    let name = active_acct.map_or_else(|| "All accounts".to_owned(), |a| a.info.name.clone());
    let (_, any_attention, any_sync) = any_account_trouble(mail);
    let menu_open = account_menu_open();
    let ring_bg = if in_sheet { i.raised } else { i.canvas };

    let lead = match active_acct {
        Some(a) => account_face_circle(k, mail, a, 18.0, None),
        None => stacked_account_faces(k, mail, &dir.accounts, 16.0, ring_bg),
    };
    let trouble = (any_attention || any_sync).then(|| status_dot(k, any_attention, false, 5.5));
    let mut btn = row()
        .key(ACCOUNT_PICKER_KEY)
        .role("button")
        .label(format!("Account: {name}"))
        .help(tooltip::unless_touch("Switch account".to_owned()))
        .expanded(menu_open)
        .focusable(true)
        .focus_ring(2.0, -2.0, i.accent)
        .w_full()
        .h(36.0)
        .pl(12.0)
        .pr(10.0)
        .gap(9.0)
        .center_y()
        .radius(8.0)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(Cursor::Pointer)
        .child(lead)
        .child(
            row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(5.0)
                .center_y()
                .child(
                    text(name)
                        .font(weight(ty::CONTROL, 560.0))
                        .color(i.text)
                        .truncate()
                        .shrink()
                        .min_w(0.0)
                        .a11y_hidden(),
                )
                .child(
                    icon(&icons::CHEVRON_DOWN, 12.0)
                        .color(if menu_open { i.text } else { i.muted })
                        .group_color(i.text)
                        .a11y_hidden(),
                ),
        )
        .children(trouble)
        .on_layout_tx(|_s: &mut S, rect, tx: &mut Tx| {
            record_picker_rect(rect);
            tx.live_only();
        })
        .on_press_tx(|_s: &mut S, _tx: &mut Tx| {
            toggle_account_menu();
        });
    if menu_open {
        btn = btn.fill(i.hover);
    }
    Some(row().w_full().px(6.0).pb(8.0).child(k.interactive(btn)))
}

/// Floating Tier-3 account menu popover anchored directly beneath the sidebar account header.
/// Shows:
/// - "All accounts" (stacked faces, total count, checkmark if selected)
/// - Scrollable list of each account (provider logo/face, name, full email address, live standing,
///   unread count, checkmark on chosen one, danger sign + inline "Sign in" action if auth needed)
/// - "Add account" strictly as the last line.
pub fn account_menu_popover<S: Host>(
    k: &Kit,
    mail: &Mail,
    accounts: &crate::accounts::Accounts,
    window_h: f32,
) -> Option<El> {
    if !account_menu_open() {
        return None;
    }
    let dir = mail.directory();
    if dir.accounts.is_empty() {
        return None;
    }
    let i = theme::ink(k.dark);
    let many = dir.accounts.len() > 1;
    let selected = if many {
        mail.sidebar_account().map(str::to_owned).unwrap_or_else(|| "@all".to_owned())
    } else {
        dir.accounts[0].info.id.clone()
    };
    let scopes = crate::mail::commands::account_choices(mail);

    let menu_radius = 12.0;
    let item_radius = 8.0;
    let menu_w = 288.0;

    let mut content = col().key("nav-account-menu-body").w_full().padding(6.0).gap(2.0);

    if many {
        let is_all = selected == "@all";
        let total_unread = mail.inbox_number(&MailScope::Inboxes).0;
        let all_label = if total_unread > 0 {
            format!("All accounts, {} accounts, {total_unread} unread", dir.accounts.len())
        } else {
            format!("All accounts, {} accounts", dir.accounts.len())
        };
        let all_row = row()
            .key("nav-menu-all")
            .role("menuitemradio")
            .label(all_label)
            .checked(is_all)
            .focusable(true)
            .focus_ring(2.0, -2.0, i.accent)
            .w_full()
            .min_h(40.0)
            .px(10.0)
            .py(6.0)
            .gap(10.0)
            .center_y()
            .radius(item_radius)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(stacked_account_faces(k, mail, &dir.accounts, 18.0, i.raised))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(text("All accounts").font(weight(ty::NAV, if is_all { 580.0 } else { 480.0 })).color(i.text).truncate().a11y_hidden())
                    .child(text(format!("{} accounts", dir.accounts.len())).font(ty::META).color(i.faint).truncate().a11y_hidden()),
            )
            .children((total_unread > 0).then(|| text(dir::grouped(total_unread)).font(ty::META).color(if is_all { i.text } else { i.faint }).a11y_hidden()))
            .child(
                row()
                    .size(16.0, 16.0)
                    .center()
                    .a11y_hidden()
                    .children(is_all.then(|| icon(&glyphs::CHECK_SMALL, 14.0).color(i.text))),
            )
            .on_press_tx(|s: &mut S, tx: &mut Tx| {
                set_account_menu_open(false);
                s.send(Event::SetScope(MailScope::Inboxes), tx);
            });
        let styled_all = if is_all {
            k.interactive_with(all_row.fill(i.selected), Color::TRANSPARENT, i.pressed)
        } else {
            k.interactive(all_row.hover(i.hover).press(i.pressed))
        };
        content = content
            .child(styled_all)
            .child(row().w_full().px(8.0).py(4.0).a11y_hidden().child(el().w_full().h(1.0).fill(i.rule)));
    }

    let mut acct_list = col().key("nav-account-menu-list").w_full().gap(2.0);
    for (idx, a) in dir.accounts.iter().enumerate() {
        let is_sel = selected == a.info.id;
        let needs = account_needs_signin(mail, a);
        let (standing, problem) = account_standing(mail, a, accounts);
        let target_scope = scopes
            .iter()
            .find_map(|(n, sc, _, _)| (*n == idx + 1).then(|| sc.clone()))
            .or_else(|| {
                dir.inbox_of(&a.info.id)
                    .map(|b| MailScope::Mailbox(inbox_core::model::MailboxId::new(b.id.clone())))
            })
            .unwrap_or(MailScope::Inboxes);
        let unread = mail.inbox_number(&target_scope).0;
        let address = a.info.address.clone().unwrap_or_default();

        let avatar_dot = problem.then(|| {
            el()
                .pin(None, Some(-1.0), Some(-1.0), None)
                .size(8.0, 8.0)
                .radius(4.0)
                .fill(k.c.danger.fg)
                .border(1.5, i.raised)
                .a11y_hidden()
        });
        let avatar = el()
            .size(26.0, 26.0)
            .min_w(26.0)
            .min_h(26.0)
            .center()
            .a11y_hidden()
            .child(account_face_circle(k, mail, a, 26.0, None))
            .children(avatar_dot);

        let show_addr = !address.is_empty() && !address.eq_ignore_ascii_case(&a.info.name);
        let status_color = if problem { k.c.danger.fg } else { i.faint };
        let standing_style = rune::TextStyle::new(11.5, if problem { 560.0 } else { 440.0 }).lh(15.0);
        let addr_line = show_addr.then(|| {
            text(address.clone())
                .font(ty::META)
                .color(i.muted)
                .truncate()
                .w_full()
                .min_w(0.0)
                .a11y_hidden()
        });
        let status_line = text(standing.clone())
            .font(standing_style)
            .color(status_color)
            .truncate()
            .w_full()
            .min_w(0.0)
            .a11y_hidden();

        let spoken = {
            let mut parts = vec![a.info.name.clone()];
            if show_addr {
                parts.push(address);
            }
            parts.push(standing);
            if unread > 0 {
                parts.push(format!("{unread} unread"));
            }
            parts.join(", ")
        };

        let id_for_reauth = a.info.id.clone();
        let trailing = if needs {
            let reauth_btn = row()
                .key(format!("nav-menu-signin-{idx}"))
                .role("button")
                .label(format!("Sign in to {} again", a.info.name))
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .h(24.0)
                .px(8.0)
                .center()
                .radius(6.0)
                .fill(k.c.danger.fg.alpha(if k.dark { 0.16 } else { 0.10 }))
                .border(1.0, k.c.danger.fg.alpha(0.35))
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(Cursor::Pointer)
                .child(text("Sign in").font(weight(ty::KEY, 600.0)).color(k.c.danger.fg).a11y_hidden())
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    set_account_menu_open(false);
                    s.account(crate::accounts::Action::SignInAgain(id_for_reauth.clone()), tx);
                });
            row()
                .gap(6.0)
                .center_y()
                .child(k.interactive(reauth_btn))
                .children(is_sel.then(|| icon(&glyphs::CHECK_SMALL, 14.0).color(i.text).a11y_hidden()))
        } else {
            row()
                .gap(6.0)
                .center_y()
                .a11y_hidden()
                .children((unread > 0).then(|| text(dir::grouped(unread)).font(ty::META).color(if is_sel { i.text } else { i.faint })))
                .child(
                    row()
                        .size(16.0, 16.0)
                        .center()
                        .children(is_sel.then(|| icon(&glyphs::CHECK_SMALL, 14.0).color(i.text))),
                )
        };

        let row_el = row()
            .key(format!("nav-menu-acct-{idx}"))
            .role("menuitemradio")
            .label(spoken)
            .checked(is_sel)
            .focusable(true)
            .focus_ring(2.0, -2.0, i.accent)
            .w_full()
            .min_h(52.0)
            .px(10.0)
            .py(7.0)
            .gap(10.0)
            .center_y()
            .radius(item_radius)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(Cursor::Pointer)
            .child(avatar)
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        row()
                            .w_full()
                            .min_w(0.0)
                            .gap(8.0)
                            .center_y()
                            .child(
                                text(a.info.name.clone())
                                    .font(weight(ty::NAV, if is_sel { 580.0 } else { 480.0 }))
                                    .color(i.text)
                                    .truncate()
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0)
                                    .a11y_hidden(),
                            )
                            .child(trailing),
                    )
                    .children(addr_line)
                    .child(status_line),
            )
            .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                set_account_menu_open(false);
                s.send(Event::SetScope(target_scope.clone()), tx);
            });
        let styled_row = if is_sel {
            k.interactive_with(row_el.fill(i.selected), Color::TRANSPARENT, i.pressed)
        } else {
            k.interactive(row_el.hover(i.hover).press(i.pressed))
        };
        acct_list = acct_list.child(styled_row);
    }

    let anchor = picker_rect().unwrap_or([14.0, 48.0, 232.0, 36.0]);
    let pop_x = anchor[0].max(8.0);
    let pop_y = anchor[1] + anchor[3] + 6.0;
    let avail_h = (window_h - pop_y - 14.0).max(180.0);
    let list_max_h = (avail_h - if many { 118.0 } else { 66.0 }).clamp(110.0, 340.0);

    let scroll = col()
        .key("nav-account-menu-scroll")
        .w_full()
        .max_h(list_max_h)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(acct_list);

    let add_row = row()
        .key("nav-menu-add-account")
        .role("menuitem")
        .label("Add account")
        .focusable(true)
        .focus_ring(2.0, -2.0, i.accent)
        .w_full()
        .h(36.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(item_radius)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(Cursor::Pointer)
        .child(
            row()
                .size(26.0, 26.0)
                .radius(13.0)
                .center()
                .fill(i.chip)
                .a11y_hidden()
                .child(icon(&icons::PLUS, 14.0).color(i.muted).group_color(i.text)),
        )
        .child(text("Add account").font(weight(ty::NAV, 500.0)).color(i.muted).group_color(i.text).a11y_hidden())
        .on_press_tx(|s: &mut S, tx: &mut Tx| {
            set_account_menu_open(false);
            s.send(Event::AddAccount, tx);
        });

    content = content
        .child(k.scroll_bar(scroll))
        .child(row().w_full().px(8.0).py(4.0).a11y_hidden().child(el().w_full().h(1.0).fill(i.rule)))
        .child(k.interactive(add_row));

    let held = col()
        .key("nav-account-menu-held")
        .w_full()
        .shrink()
        .min_h(0.0)
        .radius(menu_radius)
        .fill(i.raised)
        .clip_rounded(menu_radius)
        .child(content);

    let popover = col()
        .key(ACCOUNT_MENU_KEY)
        .role("dialog")
        .label("Accounts")
        .w(menu_w)
        .max_h(avail_h)
        .min_h(0.0)
        .radius(menu_radius)
        .fill(i.raised)
        .border(1.0, i.edge)
        .modal(true, |_: &mut S| set_account_menu_open(false))
        .modal_click_outside(true)
        .child(held);

    Some(
        k.elevate(popover, &k.elevation.overlay)
            .absolute(pop_x, pop_y)
            .paint_order(5)
            .transition(rune::Transition::none()),
    )
}

fn plain_footer_row<S: Host>(
    k: &Kit,
    key: &str,
    label: &str,
    a11y: String,
    tip: String,
    trailing: Option<El>,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let r = row()
        .key(key.to_owned())
        .role("button")
        .label(a11y)
        .help(tooltip::unless_touch(tip))
        .help_above()
        .focusable(true)
        .focus_ring(2.0, -2.0, i.accent)
        .w_full()
        .h(30.0)
        .pl(15.0)
        .pr(14.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover(i.hover)
        .press(i.pressed)
        .hover_group()
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(Cursor::Pointer)
        .child(
            text(label.to_owned())
                .font(weight(ty::NAV, 430.0))
                .color(i.muted)
                .group_color(i.text)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        )
        .children(trailing)
        .on_press_tx(on_press);
    k.interactive(r)
}

/// Calm unboxed sidebar footer:
/// - Offline / sync / sign-in status strip right above the links when real accounts need care.
/// - Soft borderless "Add account" row on Demo mail or with 0 accounts so it is found at once.
/// - Plain unboxed Settings (with status/update dot when applicable) and Shortcuts with plain `?`.
pub fn footer<S: Host>(
    k: &Kit,
    mail: &Mail,
    accounts: &crate::accounts::Accounts,
    update: bool,
) -> El {
    let i = theme::ink(k.dark);
    let dir = mail.directory();
    let (any_signin, any_attention, any_sync) = any_account_trouble(mail);
    let settings_dot = if any_attention {
        Some(status_dot(k, true, false, 6.0))
    } else if update {
        Some(status_dot(k, false, true, 6.0))
    } else if any_sync {
        Some(status_dot(k, false, false, 6.0))
    } else {
        None
    };

    let settings_tip = tooltip::with_keys("Settings", &keys::primary(','));
    let settings_a11y = if any_signin {
        "Settings, an account needs sign-in".to_owned()
    } else if any_attention {
        "Settings, an account needs attention".to_owned()
    } else if update {
        "Settings, update ready".to_owned()
    } else {
        "Settings".to_owned()
    };

    let mut trouble_lines = col().key("nav-foot-accounts").w_full().px(10.0).gap(2.0);
    let mut any_trouble_row = false;
    let away = mail.away_words().filter(|_| !dir.demo());
    if let Some(words) = &away {
        any_trouble_row = true;
        trouble_lines = trouble_lines.child(
            row()
                .key("nav-state-offline")
                .w_full()
                .min_h(26.0)
                .px(8.0)
                .center_y()
                .role("status")
                .label(words.clone())
                .child(text(words.clone()).font(ty::META).color(i.muted).truncate().shrink().min_w(0.0).a11y_hidden()),
        );
    } else if !dir.demo() {
        for a in &dir.accounts {
            let reach = dir.reach(&a.info.id);
            let needs_action = account_needs_attention(mail, a);
            if !needs_action && matches!(reach, Reach::Ok) && dir.stopped_folders(&a.info.id).is_empty() {
                continue;
            }
            let (standing, problem) = account_standing(mail, a, accounts);
            any_trouble_row = true;
            let id = a.info.id.clone();
            let name = a.info.name.clone();
            let act = if account_needs_signin(mail, a) {
                Some(k.interactive(
                    row()
                        .key(format!("nav-sign-in-{id}"))
                        .role("button")
                        .label(format!("Sign in to {name} again"))
                        .focusable(true)
                        .focus_ring(2.0, 1.0, i.accent)
                        .h(24.0)
                        .px(8.0)
                        .center_y()
                        .radius(6.0)
                        .fill(k.c.danger.fg.alpha(if k.dark { 0.16 } else { 0.10 }))
                        .border(1.0, k.c.danger.fg.alpha(0.35))
                        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                        .cursor(Cursor::Pointer)
                        .child(text("Sign in").font(weight(ty::KEY, 600.0)).color(k.c.danger.fg).a11y_hidden())
                        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.account(crate::accounts::Action::SignInAgain(id.clone()), tx)),
                ))
            } else {
                None
            };
            trouble_lines = trouble_lines.child(
                row()
                    .key(format!("nav-state-{}", a.info.id))
                    .w_full()
                    .min_h(28.0)
                    .px(8.0)
                    .gap(6.0)
                    .center_y()
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .shrink()
                            .center_y()
                            .child(text(a.info.name.clone()).font(ty::META).color(if problem { k.c.danger.fg } else { i.muted }).truncate().shrink().min_w(0.0))
                            .child(text(format!(" · {standing}")).font(ty::META).color(if problem { k.c.danger.fg } else { i.faint })),
                    )
                    .children(act),
            );
        }
    }

    let needs_add_prompt = (dir.ready && dir.demo()) || dir.none();
    let demo_block = needs_add_prompt.then(|| {
        let add_whisper = k.interactive(
            row()
                .key("nav-add-account")
                .role("button")
                .label("Add account")
                .focusable(true)
                .focus_ring(2.0, -2.0, i.accent)
                .w_full()
                .h(32.0)
                .px(12.0)
                .gap(8.0)
                .center_y()
                .radius(8.0)
                .fill(i.hover)
                .hover(i.selected)
                .press(i.pressed)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(Cursor::Pointer)
                .child(icon(&icons::PLUS, 13.5).color(i.muted).a11y_hidden())
                .child(text("Add account").font(weight(ty::NAV, 500.0)).color(i.text).grow(1.0).a11y_hidden())
                .child(icon(&icons::CHEVRON_RIGHT, 10.0).color(i.faint).a11y_hidden())
                .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::AddAccount, tx)),
        );
        col()
            .key("nav-demo")
            .w_full()
            .px(8.0)
            .pt(4.0)
            .pb(6.0)
            .gap(4.0)
            .children((!dir.none()).then(|| text("Demo mail").font(ty::META).color(i.faint).pl(12.0)))
            .child(add_whisper)
    });

    let settings_row = plain_footer_row::<S>(
        k,
        "nav-settings",
        "Settings",
        settings_a11y,
        settings_tip,
        settings_dot,
        |s, tx| s.send(Event::OpenSettings, tx),
    )
    .shortcut_hint(keys::label(&Hotkey::primary(Key::Char(','))));
    let shortcuts_row = plain_footer_row::<S>(
        k,
        "nav-shortcuts",
        "Shortcuts",
        "Keyboard shortcuts".to_owned(),
        "Keyboard shortcuts".to_owned(),
        Some(text("?").key("shortcuts-cap").font(ty::META).color(i.faint).a11y_hidden()),
        |s, tx| s.send(Event::ToggleShortcuts, tx),
    )
    .shortcut_hint("?");

    let links = col()
        .key("nav-foot")
        .w_full()
        .px(6.0)
        .pt(8.0)
        .pb(12.0)
        .gap(2.0)
        .child(settings_row)
        .child(shortcuts_row);

    let mut out = col().key("nav-foot-all").w_full();
    if any_trouble_row {
        out = out.child(trouble_lines);
    }
    out = out.children(demo_block).child(links);
    out
}
