//! One settings sheet, with live effect. Accounts: the mail accounts (each opening its own page:
//! its folders, the addresses it sends from and their signatures) and adding one. Snippets, then
//! General (this Mac's notifications, badge, login and email links). Appearance: a small preview,
//! then mode, theme, accent, density and text size, and a way back to how they come. Inbox, Rules and the
//! senders whose images always show; then Advanced, closed until asked for (OpenCode, agents,
//! servers, Google clients). A raised sheet like the command
//! menu, each setting a quiet row, every control the same width so they line up; it scrolls
//! when the window is short. The add account form takes the same sheet's place, so the sheet's
//! height springs between the two.
//!
//! Keys: the sheet opens with focus on its body (arrows and Page Down scroll it), so nothing is
//! armed; Tab then walks the controls in the sheet's order, each with its ring. Every choice is
//! one Tab stop, the swatches included, moved through with the arrow keys, which pick as they
//! go; Escape closes.

use inbox_core::{Accent, Appearance, PresetId, TextSize, Theme, ThemeId};
use rune::{El, Span, Tx, col, el, icon, row, text};
use rune_kit::{Kit, glyphs};

use crate::accounts::Accounts;
use crate::host::Host;
use crate::mail::{Event, Mail, Overlay};
use crate::native::{MacChange, MacState, Notify};
use crate::parts::accounts;
use crate::parts::keycap;
use crate::theme::{self, chosen_style, ty, weight};
use crate::theme::Craft as _;

/// Every setting's control is this wide, so they form one column: nine accents at a full
/// target each and the current one's name.
const CONTROL_W: f32 = 360.0;
/// [`CONTROL_W`], or on a phone the sheet's width.
fn control_w() -> f32 {
    if theme::frame::phone() { CONTROL_W.min(theme::frame::width() - 32.0 - 48.0 - 2.0) } else { CONTROL_W }
}
const ROW_H: f32 = 48.0;
/// The sheet is this wide where the window has room, and the window less its margins where not.
const SHEET_W: f32 = 560.0;
/// A swatch's press target: 28 points even at the smallest text size (90%).
const TARGET: f32 = 32.0;

/// A setting's row: its name for the eye, and the control, which carries the same name for a
/// screen reader (said once, not twice).
pub(super) fn setting(k: &Kit, key: &str, label: &str, control: El) -> El {
    let i = theme::ink(k.dark);
    // A phone's sheet hasn't the width for a label and a wide control side by side.
    if theme::frame::phone() && matches!(key, "mode" | "theme" | "accent" | "density" | "text-size" | "conversations" | "bundles" | "codes-done" | "auto-archive-signin" | "morning-brief" | "keymap-preset" | "auto-images" | "contact-pictures" | "gravatar") {
        return col()
            .key(key.to_owned())
            .role("presentation")
            .w_full()
            .px(24.0)
            .py(8.0)
            .gap(8.0)
            .child(text(label.to_owned()).font(ty::CONTROL).color(i.text).a11y_hidden())
            .child(control);
    }
    row()
        .key(key.to_owned())
        .role("presentation")
        .w_full()
        .h(ROW_H)
        .px(24.0)
        .gap(16.0)
        .center_y()
        .justify_between()
        .child(text(label.to_owned()).font(ty::CONTROL).color(i.text).a11y_hidden())
        .child(control)
}

pub(super) fn heading(k: &Kit, key: &str, label: &str) -> El {
    let i = theme::ink(k.dark);
    // The section ⌘K's "Settings: …" opened Settings at: its heading in the accent, so it's found
    // wherever the scroll could bring it.
    let marked = MARKED.with(|m| m.borrow().as_deref() == Some(key));
    row().key(key.to_owned()).w_full().px(24.0).pt(14.0).pb(4.0).child(text(label.to_owned()).font(if marked { weight(ty::HEADING, 640.0) } else { ty::HEADING }).color(if marked { i.accent } else { i.muted }).role("heading"))
}

thread_local! {
    /// The section Settings was opened at (`mark_section`), while it stays open.
    static MARKED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Settings opened at a section (⌘K's "Settings: Inbox"): its heading is marked until it closes.
pub fn mark_section(key: Option<String>) {
    MARKED.with(|m| *m.borrow_mut() = key);
}

fn segments<S: Host, T: Copy + PartialEq + 'static>(k: &Kit, label: &str, options: &[T], current: T, name: fn(T) -> &'static str, event: fn(T) -> Event) -> El {
    let labels: Vec<&str> = options.iter().map(|o| name(*o)).collect();
    let selected = options.iter().position(|o| *o == current);
    let options = options.to_vec();
    theme::Segmented::new(&labels, selected)
        .label(label.to_owned())
        .width(Some(control_w()))
        .on_pick(move |s: &mut S, i: usize, tx: &mut Tx| {
            if let Some(o) = options.get(i) {
                s.send(event(*o), tx);
            }
        })
        .build(k)
}

/// Text size's choices. Picking one scales the whole window, sheet included, and the sheet's
/// viewport with it: the row is brought into view in the new size, so the control just used is
/// still there to use again (it could otherwise fall below the sheet's edge, and the next click
/// land outside the sheet and close it).
fn text_sizes<S: Host>(k: &Kit, current: TextSize) -> El {
    let labels: Vec<&str> = TextSize::ALL.iter().map(|o| o.name()).collect();
    let selected = TextSize::ALL.iter().position(|o| *o == current);
    theme::Segmented::new(&labels, selected)
        .label("Text size".to_owned())
        .width(Some(control_w()))
        .on_pick(move |s: &mut S, i: usize, tx: &mut Tx| {
            if let Some(o) = TextSize::ALL.get(i) {
                s.send(Event::SetTextSize(*o), tx);
                tx.scroll_into_view("text-size");
            }
        })
        .build(k)
}

fn mac_segments<S: Host, T: Copy + PartialEq + 'static>(k: &Kit, label: &str, options: &[T], current: T, name: fn(T) -> &'static str, change: fn(T) -> MacChange) -> El {
    let labels: Vec<&str> = options.iter().map(|o| name(*o)).collect();
    let selected = options.iter().position(|o| *o == current);
    let options = options.to_vec();
    theme::Segmented::new(&labels, selected)
        .label(label.to_owned())
        .width(Some(control_w()))
        .on_pick(move |s: &mut S, i: usize, tx: &mut Tx| {
            if let Some(o) = options.get(i) {
                s.set_mac(change(*o), tx);
            }
        })
        .build(k)
}

/// One quiet line under a Mac setting (why it isn't on yet), with the way to fix it.
fn mac_note<S: Host>(k: &Kit, key: &str, line: &str, action: Option<(&str, MacChange)>) -> El {
    let i = theme::ink(k.dark);
    let mut r = row().key(key.to_owned()).w_full().px(24.0).pb(6.0).gap(12.0).center_y().child(text(line.to_owned()).font(ty::UI).color(i.muted).shrink());
    if let Some((label, change)) = action {
        let b = row()
            .key(format!("{key}-open"))
            .role("button")
            .label(label.to_owned())
            .h(30.0)
            .px(10.0)
            .center_y()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(label.to_owned()).font(ty::UI).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.set_mac(change.clone(), tx));
        r = r.child(k.interactive(b));
    }
    r
}

/// General: which new mail notifies, the Dock badge, opening at login, which app opens email links
/// (this Mac's own). Each says plainly when the system is what keeps it off.
fn this_mac<S: Host>(k: &Kit, mac: &MacState) -> El {
    use inbox_mac::{LoginItem, Permission};
    let mut c = col().key("mac-settings").w_full();
    c = c.child(heading(k, "mac-heading", crate::words::GENERAL));
    c = c.child(setting(k, "notify", "Notifications", mac_segments::<S, Notify>(k, "Notifications", &Notify::ALL, mac.prefs.notify, Notify::name, MacChange::Notify)));
    #[cfg(target_os = "macos")]
    if mac.permission == Permission::Refused && mac.prefs.notify != Notify::Off {
        c = c.child(mac_note::<S>(k, "notify-off", "Notifications for Crypt are off in System Settings.", Some(("Open System Settings", MacChange::OpenNotificationSettings))));
    }
    #[cfg(target_os = "windows")]
    if mac.permission == Permission::Refused && mac.prefs.notify != Notify::Off {
        c = c.child(mac_note::<S>(k, "notify-off", "Notifications for Crypt are off in Windows Settings.", Some(("Open Settings", MacChange::OpenNotificationSettings))));
    }
    #[cfg(target_os = "linux")]
    if matches!(mac.permission, Permission::Refused | Permission::Unavailable) && mac.prefs.notify != Notify::Off {
        c = c.child(mac_note::<S>(k, "notify-off", "No desktop notification service is running.", None));
    }
    #[cfg(not(target_os = "linux"))]
    {
        c = c.child(setting(k, "badge", crate::words::BADGE_LABEL, mac_segments::<S, crate::native::Badge>(k, crate::words::BADGE_LABEL, &crate::native::Badge::ALL, mac.prefs.badge_choice(), crate::native::Badge::name, MacChange::Badge)));
    }
    if mac.login != LoginItem::Unavailable {
        let on = matches!(mac.login, LoginItem::On | LoginItem::NeedsApproval);
        c = c.child(setting(k, "login", "Open at login", mac_segments::<S, bool>(k, "Open at login", &[true, false], on, |on| if on { "On" } else { "Off" }, MacChange::Login)));
        #[cfg(target_os = "macos")]
        if mac.login == LoginItem::NeedsApproval {
            c = c.child(mac_note::<S>(k, "login-approve", "To open at login, allow Crypt in System Settings › Login Items.", Some(("Open Login Items", MacChange::OpenLoginItems))));
        } else if mac.login_error.is_some() {
            // The system's own reason (logged by native/) reads as code; what to do is the same.
            c = c.child(mac_note::<S>(k, "login-error", "Crypt couldn't be set to open at login. Allow it in System Settings › Login Items.", Some(("Open Login Items", MacChange::OpenLoginItems))));
        }
        #[cfg(target_os = "windows")]
        if mac.login_error.is_some() {
            c = c.child(mac_note::<S>(k, "login-error", "Crypt couldn't be set to open at login.", Some(("Open Startup Apps", MacChange::OpenLoginItems))));
        }
        #[cfg(target_os = "linux")]
        if mac.login_error.is_some() {
            c = c.child(mac_note::<S>(k, "login-error", "Crypt couldn't update its autostart entry.", None));
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(control) = mail_links::<S>(k, &mac.mail_links) {
        c = c.child(setting(k, "mail-links", "Email links", control));
    }
    c
}

/// A quiet text button that puts a part of the settings back.
fn reset<S: Host>(k: &Kit, key: &str, label: String, event: Event) -> El {
    row().w_full().px(24.0).pt(2.0).child(quiet::<S>(k, key, label, event))
}

/// A quiet text button (Reset appearance, Open themes folder).
fn quiet<S: Host>(k: &Kit, key: &str, label: String, event: Event) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key.to_owned())
        .role("button")
        .label(label.clone())
        .h(30.0)
        .px(10.0)
        .ml(-10.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
        .child(text(label).font(ty::UI).color(i.muted).a11y_hidden())
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx));
    k.interactive(b)
}

/// A group of choices that is one Tab stop: the arrow keys move through it and pick as they go
/// (radios), Home and End reach its ends, and the chosen one is the stop Tab lands on. Settings
/// // OpenCode's models are one too.
pub(super) fn choices(key: &str, label: &str, items: impl Iterator<Item = El>) -> El {
    row().key(key.to_owned()).w(control_w()).min_w(control_w()).gap(0.0).center_y().role("radiogroup").label(label.to_owned()).focus_group().children(items)
}

/// One choice in a group: a radio with a full target, pressed or reached by the arrows.
pub(super) fn choice<S: Host>(k: &Kit, key: String, label: String, on: bool, at: (usize, usize), event: Event) -> El {
    let i = theme::ink(k.dark);
    row()
        .key(key)
        .role("radio")
        .label(label)
        .checked(on)
        .position_in_set(at.0 + 1, at.1)
        .h(TARGET)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_selected(on)
        .focus_ring(2.0, 0.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT).cursor(rune::Cursor::Pointer)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx))
}

/// The accents: nine colours, each in a 32 point target, the current one ringed with a check,
/// and its name after them.
fn accents<S: Host>(k: &Kit, current: Accent) -> El {
    let i = theme::ink(k.dark);
    let n = Accent::ALL.len();
    let items = Accent::ALL.iter().enumerate().map(|(at, &a)| {
        let on = current == a;
        let mut dot = row().size(22.0, 22.0).center().radius(11.0).fill(theme::accent(a, k.dark)).a11y_hidden();
        if on {
            dot = dot.outline(2.0, 2.0, i.text).child(icon(&glyphs::CHECK_SMALL, 12.0).color(i.page));
        }
        // Round, so its focus ring is round around the round colour.
        choice::<S>(k, format!("accent-{}", a.name().to_lowercase()), a.name().to_owned(), on, (at, n), Event::SetAccent(a)).w(TARGET).radius(TARGET / 2.0).help(a.name().to_owned()).child(dot)
    });
    choices("accent-choices", "Accent", items).child(el().grow(1.0).a11y_hidden()).children((!theme::frame::phone()).then(|| text(current.name().to_owned()).font(ty::UI).color(i.muted).a11y_hidden()))
}

/// The themes: the built-ins, then the person's theme files, three to a line, each with a swatch of
/// its page and accent in light (left) and dark (right); the current one raised like a segmented
/// control's chosen segment, its name at 600. One Tab stop; the arrows move and pick.
fn themes<S: Host>(k: &Kit, current: &ThemeId) -> El {
    let i = theme::ink(k.dark);
    let loaded = crate::themes::loaded();
    let mut all: Vec<(ThemeId, String, theme::ThemeRef, Accent)> = Theme::ALL.iter().map(|&t| (ThemeId::of(t), t.name().to_owned(), theme::ThemeRef::built_in(t), t.accent())).collect();
    for (at, t) in loaded.themes.iter().enumerate() {
        all.push((ThemeId(t.id.clone()), t.name.clone(), theme::ThemeRef { base: t.extends, user: Some((at as u32, loaded.generation)) }, t.accent));
    }
    let n = all.len();
    let gap = 6.0;
    let w = ((control_w() - 2.0 * gap) / 3.0).floor();
    let half = |r: theme::ThemeRef, accent: Accent, dark: bool, corners: [f32; 4]| {
        let ti = theme::palette(theme::Look { theme: r, accent, dark, ..theme::look() });
        row().w(11.0).h_full().center().corners(corners).fill(ti.page).child(el().size(5.0, 5.0).radius(2.5).fill(ti.accent))
    };
    let chips: Vec<El> = all
        .into_iter()
        .enumerate()
        .map(|(at, (id, name, r, accent))| {
            let on = *current == id;
            let swatch = row().size(24.0, 18.0).radius(5.0).border(1.0, i.edge).a11y_hidden().child(half(r, accent, false, [4.0, 0.0, 0.0, 4.0])).child(half(r, accent, true, [0.0, 4.0, 4.0, 0.0]));
            let (font, color) = chosen_style(on);
            let mut c = choice::<S>(k, format!("theme-{}", id.as_str()), name.clone(), on, (at, n), Event::SetTheme(id))
                .w(w)
                .h(34.0)
                .px(8.0)
                .gap(7.0)
                .justify_start()
                .help(name.clone())
                .child(swatch)
                .child(text(name).font(font).color(color).truncate().shrink().min_w(0.0).a11y_hidden());
            if on {
                c = c.fill(i.chosen).border(1.0, i.chosen_edge);
            }
            c
        })
        .collect();
    let mut lines = col().key("theme-choices").w(control_w()).min_w(control_w()).gap(gap).role("radiogroup").label("Theme").focus_group();
    let mut chips = chips.into_iter().peekable();
    while chips.peek().is_some() {
        lines = lines.child(row().gap(gap).children(chips.by_ref().take(3)));
    }
    lines
}

/// Under the themes: a line for each theme file left out (which, and why) and each that loaded
/// with colours under WCAG AA (which pairs), then the folder and a new theme to start from.
fn theme_notes<S: Host>(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let loaded = crate::themes::loaded();
    let line = |key: String, file: &str, words: String| {
        row()
            .key(key)
            .w_full()
            .px(24.0)
            .pt(2.0)
            .pb(4.0)
            .role("status")
            .child(text(format!("{file} {words}")).font(ty::UI).color(i.muted).wrap().grow(1.0).shrink().min_w(0.0))
    };
    let mut out = col().key("theme-notes").w_full();
    for (file, why) in &loaded.problems {
        out = out.child(line(format!("theme-problem-{file}"), file, format!("isn't loaded: {why}")));
    }
    for t in &loaded.themes {
        if let Some(w) = &t.warning {
            out = out.child(line(format!("theme-warning-{}", t.id), &t.file, format!("loaded, but {w}.")));
        }
    }
    let folder = loaded.folder.is_some();
    out.children(folder.then(|| {
        row()
            .key("theme-actions")
            .w_full()
            .px(24.0)
            .pt(2.0)
            .gap(20.0)
            .child(quiet::<S>(k, "themes-folder", crate::words::THEMES_FOLDER.to_owned(), Event::ThemesFolder))
            .child(quiet::<S>(k, "new-theme", crate::words::NEW_THEME.to_owned(), Event::NewTheme))
    }))
}

/// The theme's row: as [`setting`]'s, as tall as its lines of choices, the name beside the first.
fn theme_setting(k: &Kit, control: El) -> El {
    if theme::frame::phone() {
        return setting(k, "theme", "Theme", control);
    }
    let i = theme::ink(k.dark);
    row()
        .key("theme")
        .role("presentation")
        .w_full()
        .px(24.0)
        .py(7.0)
        .gap(16.0)
        .items_start()
        .justify_between()
        .child(row().h(34.0).center_y().child(text("Theme").font(ty::CONTROL).color(i.text).a11y_hidden()))
        .child(control)
}

/// The look in miniature: an unread row under the cursor, a read row, a focused button and a
/// word of selected text, on the page tone.
fn preview(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let line = |dot: bool, who: &str, w: f32, subject: &str, snippet: &str, fill: Option<rune::Color>| {
        let mut r = row()
            .w_full()
            .h(34.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .child(row().w(6.0).h(16.0).center().children(dot.then(|| el().size(6.0, 6.0).radius(3.0).fill(i.accent))))
            .child(text(who.to_owned()).font(weight(ty::UI, w)).color(i.text).w(96.0).truncate())
            .child(text(subject.to_owned()).font(ty::UI).color(i.text))
            .child(text(snippet.to_owned()).font(ty::UI).color(i.muted).truncate_fade().grow(1.0).shrink());
        if let Some(f) = fill {
            r = r.fill(f);
        }
        r
    };
    let words = "Can we move it to Friday?";
    let picked = text(words.to_owned()).font(ty::UI).color(i.text).spans(vec![Span::new(15, 24).bg(k.selection(), 1.0)]);
    let button = row()
        .h(26.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(7.0)
        .craft_key(k.dark)
        .outline(2.0, 2.0, i.accent)
        .child(text("Reply").font(weight(ty::UI, 520.0)).color(i.text));
    col()
        .key("preview")
        .w_full()
        .padding(8.0)
        .gap(2.0)
        .radius(12.0)
        .fill(i.page)
        .border(1.0, i.edge)
        .a11y_hidden()
        .child(line(true, "Sasha Ellis", 600.0, "Sunday afternoon", "Mum says she can take Pip", Some(i.cursor)))
        .child(line(false, "Marcus Bell", 460.0, "Lunch?", "Thai place or the ramen counter", None))
        .child(row().w_full().h(40.0).px(10.0).gap(14.0).center_y().child(el().w(6.0)).child(button).child(picked))
}

/// Mounts the settings sheet (or the add account form in its place) in `layer` while it's
/// open; `width` and `height` are the window's.
pub fn settings_dialog<S: Host>(k: &Kit, mail: &Mail, accounts: &Accounts, mac: &MacState, composer: &crate::compose::Composer, remote: &crate::remote::Remote, servers: &crate::servers::Servers, width: f32, height: f32, layer: &mut Vec<El>, agents: &crate::agents::Agents) {
    // A section's mark lasts while Settings stays open.
    if *mail.overlay() != Overlay::Settings {
        mark_section(None);
    }
    let sheet_w = (width - 32.0).min(SHEET_W);
    let (title, body, settings) = match mail.overlay() {
        Overlay::Settings if remote.page && let Some(j) = &servers.joining => (crate::parts::servers::joining_title(j), crate::parts::servers::joining::<S>(k, mail, servers, j), j.preview.is_some()),
        Overlay::Settings if remote.page => (crate::parts::remote::page_name().to_owned(), crate::parts::remote::page::<S>(k, mail, remote, servers, mac), true),
        // An account's own page, while the account is here.
        Overlay::Settings if let Some(id) = &accounts.detail && let Some(body) = accounts::detail::<S>(k, mail, accounts, composer, id) => {
            let a = mail.directory().account(id);
            (a.and_then(|a| a.info.address.clone()).or_else(|| a.map(|a| a.info.name.clone())).unwrap_or_default(), body, true)
        }
        Overlay::Settings => ("Settings".to_owned(), settings_body::<S>(k, mail, accounts, composer, mac, remote, sheet_w, agents), true),
        Overlay::AddAccount { .. } => (accounts::form_title(accounts), accounts::form::<S>(k, accounts), false),
        Overlay::Rule { .. } => (crate::parts::rules::title(mail), crate::parts::rules::sheet::<S>(k, mail, height), false),
        _ => return,
    };
    let page = remote.page || accounts.detail.as_ref().is_some_and(|id| mail.directory().account(id).is_some());
    // Adding an account, once Crypt knows whose mail the address is: the sheet takes that
    // provider's colour (and keeps it through its steps, a failure included).
    let tint = matches!(mail.overlay(), Overlay::AddAccount { .. }).then(|| accounts.form.look.as_ref().and_then(|l| crate::parts::mark::brand_color(&l.id))).flatten();
    sheet::<S>(k, &title, body, settings, *mail.overlay() == Overlay::Settings && page, height, tint, layer);
}

/// "Delete “Receipts”?": what it does to the label's conversations (none are deleted), with
/// Cancel and Delete label. Return deletes, Escape or a click outside keeps it.
pub fn delete_label_dialog<S: Host>(k: &Kit, mail: &Mail, height: f32, layer: &mut Vec<El>) {
    let Overlay::DeleteLabel { name, label, impact, stale, .. } = mail.overlay() else { return };
    let i = theme::ink(k.dark);
    // No number the app knows to be stale: while changes to the label are on their way the
    // engine's count leaves them out.
    let impact = impact.filter(|_| !*stale && !mail.label_settling(label));
    let (title, body) = crate::words::delete_label_question(name, impact);
    let action = |key: &str, label: &str, danger: bool, event: Event| {
        let mut b = row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .h(30.0)
            .px(12.0)
            .center()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .child(text(label.to_owned()).font(if danger { ty::UI_MEDIUM } else { ty::UI }).color(if danger { rune::Color::WHITE } else { i.text }).a11y_hidden());
        b = if danger { b.fill(k.c.danger.icon).press_scale(theme::craft::TRAVEL) } else { b.craft_key(k.dark) };
        k.interactive(b).on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx))
    };
    let top = if height < 760.0 { 24.0 } else { 120.0 };
    let panel = col()
        .key("delete-label")
        .role("alertdialog")
        .label(title.clone())
        .w_full()
        .max_w(400.0)
        .min_w(0.0)
        .padding(20.0)
        .gap(8.0)
        .radius(theme::depth::SHEET)
        .fill(i.raised)
        .border(1.0, i.edge)
        .clip_rounded(theme::depth::SHEET)
        .transition(rune::Transition::none())
        .instant_changes()
        .modal(true, |s: &mut S| s.send_quiet(Event::CloseOverlay))
        .modal_click_outside(true)
        .child(text(title).key("delete-label-title").font(weight(ty::ROW, 620.0).lh(22.0)).color(i.text).wrap().max_lines(3).w_full().min_w(0.0))
        .child(text(body).key("delete-label-body").font(ty::UI).color(i.muted).wrap().w_full().min_w(0.0))
        .child(row().pt(12.0).gap(8.0).w_full().justify_end().child(action("delete-label-cancel", "Cancel", false, Event::CloseOverlay)).child(action("delete-label-confirm", "Delete label", true, Event::LabelDeleteConfirm).autofocus()));
    let panel = k.elevate(panel, &k.elevation.overlay);
    layer.push(el().key("delete-label-scrim").absolute(0.0, 0.0).w_full().h_full().fill(k.c.scrim).token_motion(k.motion.overlay).a11y_hidden());
    layer.push(col().key("delete-label-layer").absolute(0.0, 0.0).w_full().h_full().px(16.0).pt(top).items_center().transition(rune::Transition::none()).child(panel));
}

/// In the order a person comes for things: their accounts (each opening its own page: folders,
/// addresses, signatures), snippets, this Mac's general choices, then how it looks, the inbox,
/// rules and the senders whose images show; then, closed until asked for, Advanced (OpenCode,
/// agents, servers, Google clients).
#[allow(clippy::too_many_arguments)]
fn settings_body<S: Host>(k: &Kit, mail: &Mail, accounts: &Accounts, composer: &crate::compose::Composer, mac: &MacState, remote: &crate::remote::Remote, sheet_w: f32, agents: &crate::agents::Agents) -> El {
    let i = theme::ink(k.dark);
    let view = mail.view();
    let spec = view.spec;
    let settings = mail.settings();

    let mut body = col().key("settings-body").w_full().pt(8.0).pb(16.0);
    body = body.child(heading(k, "accounts-heading", "Accounts")).child(accounts::section::<S>(k, mail, accounts));
    body = body.child(crate::parts::snippets::section::<S>(k, mail, composer));
    body = body.child(row().key("accounts-rule").w_full().px(24.0).pt(10.0).pb(6.0).child(el().w_full().h(1.0).fill(i.rule)).a11y_hidden());
    if !cfg!(target_arch = "wasm32") {
        body = body.child(this_mac::<S>(k, mac));
    }
    // A build that updates itself: where that stands, and its one action.
    let update = match mac.update {
        crate::native::Update::Off => None,
        crate::native::Update::Idle => Some((crate::native::name_and_version(), Some(crate::words::CHECK_FOR_UPDATES))),
        crate::native::Update::Checking => Some((crate::words::CHECKING_FOR_UPDATES.to_owned(), None)),
        crate::native::Update::Current => Some((crate::words::UP_TO_DATE.to_owned(), Some(crate::words::CHECK_FOR_UPDATES))),
        crate::native::Update::Ready => Some((crate::words::UPDATE_READY.to_owned(), Some(crate::words::RESTART_TO_UPDATE))),
    };
    if let Some((line, action)) = update {
        body = body.child(mac_note::<S>(k, "updates", &line, action.map(|a| (a, MacChange::Update))));
    }
    body = body.child(heading(k, "appearance-heading", "Appearance")).child(row().w_full().px(24.0).pt(6.0).pb(6.0).child(preview(k)));
    body = body.child(setting(k, "mode", "Mode", segments::<S, Appearance>(k, "Mode", &Appearance::ALL, settings.appearance, Appearance::name, Event::SetAppearance)));
    body = body.child(theme_setting(k, themes::<S>(k, &settings.theme))).child(theme_notes::<S>(k));
    body = body.child(setting(k, "accent", "Accent", accents::<S>(k, settings.accent)));
    // Density: always Roomy, no longer a setting.
    body = body.child(setting(k, "text-size", "Text size", text_sizes::<S>(k, settings.text_size)));
    // Conversations read as Cards (parts/thread.rs), no longer a choice: Turns' code is kept
    // (mail::CARDS_ONLY).
    // The sidebar: a drawer over the list, or docked in the window with a toggle (parts/
    // sidebar.rs), each drawn as it looks. (Zen or Split is no longer a choice: a conversation
    // opens beside the list wherever the window has room.)
    body = body.child(sidebar_setting::<S>(k, mail.sidebar_docked()));
    // How a conversation opens and closes (shell/turn.rs): a cut, or a cross-fade.
    use inbox_core::settings::OpenMotion;
    let opening = segments::<S, OpenMotion>(k, crate::words::OPENING, &OpenMotion::ALL, settings.open_motion, OpenMotion::name, Event::SetOpenMotion);
    body = body.child(setting(k, "opening", crate::words::OPENING, opening));
    if !settings.is_appearance_default() {
        body = body.child(reset::<S>(k, "reset-appearance", "Reset appearance".to_owned(), Event::ResetAppearance));
    }
    // How the inbox is laid out: Bundles, in the default layout (every saved layout opens in it).
    // Reading pane, Sidebar and Reset <layout> were for Runway, Editorial and Shelf, no longer
    // offered: gone (round 7).
    if spec.id == PresetId::Column {
        let on = mail.bundles();
        let choice = segments::<S, bool>(k, "Bundles", &[false, true], on, |b| if b { "On" } else { "Off" }, Event::SetBundles);
        body = body.child(heading(k, "inbox-heading", "Inbox")).child(setting(k, "bundles", "Bundles", choice));
        let label = crate::parts::glance::DONE_AFTER_COPY;
        let codes = segments::<S, bool>(k, label, &[false, true], crate::mail::smart::done_after_copy(), crate::parts::glance::done_after_copy_word, |b| Event::Glance(crate::mail::smart::Act::DoneAfterCopy(b)));
        body = body.child(setting(k, "codes-done", label, codes));
        let auto_signin = segments::<S, bool>(
            k,
            "Auto-archive sign-in codes",
            &[false, true],
            settings.auto_archive_signin_codes,
            |b| if b { "After 15 min" } else { "Off" },
            Event::SetAutoArchiveSignin,
        );
        body = body.child(setting(k, "auto-archive-signin", "Auto-archive sign-in codes", auto_signin));
        let brief = segments::<S, bool>(k, crate::words::MORNING_BRIEF, &[false, true], settings.morning_brief, |b| if b { "On" } else { "Off" }, Event::SetMorningBrief);
        body = body.child(setting(k, "morning-brief", crate::words::MORNING_BRIEF, brief));
    }
    body = body.child(keyboard::<S>(k, mail));
    body = body.child(crate::parts::rules::section::<S>(k, mail));

    body = body.child(images::<S>(k, mail, composer));
    body = body.child(pictures::<S>(k, mail));
    body = body.children(crate::parts::quiet::blocked::<S>(k, mail));
    body = body.children(providers(k, mail));
    body = body.children(advanced::<S>(k, mail, accounts, remote, agents, sheet_w));
    body = body.child(mac_note::<S>(k, "report-issue", "Help", Some((crate::words::REPORT_ISSUE, MacChange::ReportIssue))));
    if cfg!(target_arch = "wasm32") {
        body = body.child(crate::parts::remote::sign_out::<S>(k, remote));
    }
    body
}


/// Keyboard shortcuts: built-in presets (Crypt, Gmail, Superhuman) and quick per-command overrides,
/// saved in `<profile>/keys.json`.
fn keyboard<S: Host>(k: &Kit, _mail: &Mail) -> El {
    let i = theme::ink(k.dark);
    let cfg = crate::keybindings::current();
    let preset = segments::<S, inbox_core::KeymapPreset>(
        k,
        "Shortcut preset",
        &inbox_core::KeymapPreset::ALL,
        cfg.preset,
        inbox_core::KeymapPreset::name,
        Event::SetKeymapPreset,
    );
    let mut section = col()
        .key("keyboard")
        .w_full()
        .pb(8.0)
        .child(heading(k, "keyboard-heading", "Keyboard"))
        .child(setting(k, "keymap-preset", "Shortcut preset", preset));
    let editable: &[(&str, &str)] = &[
        ("pin", "Pin / Unpin"),
        ("watch", "Watch thread"),
        ("archive", "Archive / Done"),
        ("remind", "Remind me"),
        ("read", "Mark read / unread"),
        ("mute", "Mute"),
        ("star", "Star / Unstar"),
        ("delete", "Delete"),
    ];
    let mut list = col().key("keymap-overrides").w_full().role("list");
    for &(id, label) in editable {
        let shown = crate::keybindings::display_primary(id);
        let cmd_id = id.to_owned();
        let pill = row()
            .key(format!("keybind-{id}"))
            .role("button")
            .label(format!("Change {label} shortcut, currently {shown}"))
            .h(28.0)
            .px(10.0)
            .center()
            .radius(theme::craft::KEY)
            .craft_key(k.dark)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(shown).font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::CycleKeyOverride(cmd_id.clone()), tx));
        list = list.child(
            row()
                .key(format!("keybind-row-{id}"))
                .role("listitem")
                .label(label.to_owned())
                .w_full()
                .h(34.0)
                .px(24.0)
                .gap(12.0)
                .center_y()
                .justify_between()
                .child(text(label.to_owned()).font(ty::UI).color(i.muted).a11y_hidden())
                .child(k.interactive(pill)),
        );
    }
    section = section.child(list);
    if !cfg.overrides.is_empty() {
        section = section.child(reset::<S>(k, "reset-keybindings", "Reset shortcuts".to_owned(), Event::ResetKeybindings));
    }
    section
}

/// Pictures beside people's names in a conversation's turns (mail/faces.rs): from Contacts
/// (macOS asks once, when it's turned on here, never before) and from Gravatar, both off by
/// default; a brand's own logo, BIMI and initials need no choice.
fn pictures<S: Host>(k: &Kit, mail: &Mail) -> El {
    let i = theme::ink(k.dark);
    let s = mail.settings();
    let note = |key: &str, words: &str| row().key(key.to_owned()).w_full().px(24.0).pb(10.0).child(text(words.to_owned()).font(ty::META).color(i.muted).wrap().w_full());
    let contacts = segments::<S, bool>(k, "From Contacts", &[false, true], s.contact_pictures, |b| if b { "On" } else { "Off" }, Event::SetContactPictures);
    let gravatar = segments::<S, bool>(k, "From Gravatar", &[false, true], s.gravatar, |b| if b { "On" } else { "Off" }, Event::SetGravatar);
    use crate::mail::faces::ContactsAccess as A;
    let access = match crate::mail::faces::contacts_access() {
        A::Denied | A::Restricted if s.contact_pictures => "macOS doesn't let Crypt read Contacts. Allow it in System Settings › Privacy & Security › Contacts.",
        A::NotAsked if s.contact_pictures => "macOS asks you once.",
        _ => "The pictures you've set for people in Contacts, read on this Mac.",
    };
    col()
        .key("pictures")
        .w_full()
        .pb(8.0)
        .child(heading(k, "pictures-heading", "Pictures"))
        .child(setting(k, "contact-pictures", "From Contacts", contacts))
        .child(note("contact-pictures-note", access))
        .child(setting(k, "gravatar", "From Gravatar", gravatar))
        .child(note("gravatar-note", "Asks Gravatar for each sender's picture, which tells Gravatar whose mail you read. Companies' own logos (BIMI) and initials need nothing."))
}

/// Images: automatic remote image loading (on by default; trackers, Spam and suspicious mail
/// stay blocked), with the "Always show images from" exception list shown when automatic loading
/// is off or senders are already saved.
fn images<S: Host>(k: &Kit, mail: &Mail, composer: &crate::compose::Composer) -> El {
    let i = theme::ink(k.dark);
    let auto = mail.auto_images();
    let toggle = segments::<S, bool>(k, "Load images", &[false, true], auto, |b| if b { "On" } else { "Off" }, Event::SetAutoImages);
    let mut section = col()
        .key("images")
        .w_full()
        .pb(8.0)
        .child(heading(k, "images-heading", "Images"))
        // Its words are the control's name (it read "Load images" under "Load images
        // automatically"), and short enough to leave the control inside the sheet.
        .child(setting(k, "auto-images", "Load images", toggle));
    if let Some(list) = composer.outbox.image_senders.as_ref()
        && (!auto || !list.is_empty())
    {
        if list.is_empty() {
            section = section.child(
                row()
                    .key("images-exceptions")
                    .w_full()
                    .min_h(44.0)
                    .px(24.0)
                    .gap(16.0)
                    .center_y()
                    .justify_between()
                    .child(text("Always show images from").font(ty::CONTROL).color(i.text))
                    .child(text("No one yet").font(ty::UI).color(i.muted)),
            );
        } else {
            let mut out = col().key("images-list").w_full().role("list");
            for entry in list {
                let sender = entry.sender.clone();
                // A whole domain is "@x.com" in the engine; said as people read it.
                let shown = match sender.strip_prefix('@') {
                    Some(domain) => format!("Anyone at {domain}"),
                    None => sender.clone(),
                };
                let a = sender.clone();
                let remove = row()
                    .key(format!("trusted-{sender}-remove"))
                    .role("button")
                    .label(format!("Stop always showing images from {shown}"))
                    .h(28.0)
                    .px(10.0)
                    .center()
                    .radius(7.0)
                    .focusable(true)
                    .focus_ring(2.0, 1.0, i.accent)
                    .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                    .cursor(rune::Cursor::Pointer)
                    .child(text("Remove").font(ty::UI).color(i.muted).a11y_hidden())
                    .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::TrustSender(a.clone(), false), tx));
                out = out.child(
                    row()
                        .key(format!("trusted-{sender}"))
                        .role("listitem")
                        .label(shown.clone())
                        .w_full()
                        .h(36.0)
                        .px(24.0)
                        .gap(12.0)
                        .center_y()
                        .justify_between()
                        .child(text(shown).font(ty::CONTROL).color(i.text).truncate().shrink().a11y_hidden())
                        .child(k.interactive(remove)),
                );
            }
            section = section.child(
                col()
                    .key("images-exceptions")
                    .w_full()
                    .child(row().w_full().px(24.0).pt(8.0).pb(2.0).child(text("Always show images from").font(ty::UI).color(i.muted)))
                    .child(out),
            );
        }
    }
    section
}


/// Optional providers (the providers lane adds them): a group of its own above Advanced, shown only
/// while there is something in it. Nothing yet.
fn providers(_k: &Kit, _mail: &Mail) -> Option<El> {
    None
}

/// What lives in Settings' Advanced part, by key: asked to show one, Settings opens it first.
pub fn in_advanced(key: &str) -> bool {
    key == "advanced" || ["opencode", "agent", "remote-open", "client-", "clients-", "ms-client"].iter().any(|p| key.starts_with(p))
}

/// Advanced, closed until asked for: the OpenCode connection, the agents on this Mac, the person's
/// servers and the Google clients accounts sign in with. Nothing at all when none of them is here.
fn advanced<S: Host>(k: &Kit, mail: &Mail, accounts: &Accounts, remote: &crate::remote::Remote, agents: &crate::agents::Agents, sheet_w: f32) -> Option<El> {
    let i = theme::ink(k.dark);
    let native = !cfg!(target_arch = "wasm32");
    let clients = accounts::clients_block::<S>(k, mail, accounts, sheet_w - 160.0);
    let servers = crate::parts::remote::row_in_settings::<S>(k, remote);
    if !native && clients.is_none() && servers.is_none() {
        return None;
    }
    let open = accounts.advanced;
    let toggle = row()
        .key("advanced")
        .role("button")
        .label(crate::words::ADVANCED)
        .expanded(open)
        .w_full()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(text(crate::words::ADVANCED).font(ty::HEADING).color(i.muted).a11y_hidden())
        .child(el().grow(1.0).a11y_hidden())
        .child(icon(if open { &crate::icons::CHEVRON_DOWN } else { &crate::icons::CHEVRON_RIGHT }, 12.0).color(i.faint).a11y_hidden())
        .on_key(|s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
            let go = ev.key == rune::Key::Enter && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.shift && !tx.key_repeat();
            if go {
                s.account(crate::accounts::Action::ToggleAdvanced, tx);
            }
            go
        })
        .on_press_tx(|s: &mut S, tx: &mut Tx| s.account(crate::accounts::Action::ToggleAdvanced, tx));
    let mut c = col()
        .key("advanced-section")
        .w_full()
        .child(row().w_full().px(24.0).pt(10.0).pb(6.0).child(el().w_full().h(1.0).fill(i.rule)).a11y_hidden())
        .child(row().w_full().px(12.0).child(k.interactive(toggle)));
    if !open {
        return Some(c);
    }
    if native {
        c = c.child(crate::parts::opencode::section::<S>(k, mail));
    }
    if native && remote.available {
        c = c.child(crate::parts::agents::section::<S>(k, mail, agents));
    }
    c = c.children(servers);
    Some(c.children(clients))
}

/// A signature per address the person writes from (on an account's page, that account's): one row
/// each, its first line or "None", in
/// order of use (the most sent from first; the address new mail goes from first on a tie, then
/// those with a signature; 97, round 12). A press opens that one's
/// editor in place (one at a time): a plain field (Return breaks the line), saved as it's typed;
/// the conventional "-- " line always goes above it. New messages get it under their text,
/// replies and forwards above the quote; it follows From while untouched.
pub(super) fn signatures<S: Host>(k: &Kit, mail: &Mail, composer: &crate::compose::Composer, only: Option<&str>) -> Option<El> {
    let i = theme::ink(k.dark);
    let mut ids = crate::compose::identities(mail.directory());
    // On an account's own page, its own addresses.
    if let Some(a) = only {
        ids.retain(|(account, _, _)| account == a);
    }
    if ids.is_empty() {
        return None;
    }
    let settings = mail.settings();
    let defaults: Vec<String> = mail.directory().accounts.iter().flat_map(|a| a.identities.iter().filter(|x| x.default).map(|x| x.address.to_lowercase())).collect();
    let has_text = |addr: &str| settings.signatures.get(&addr.to_lowercase()).is_some_and(|s| !s.text.trim().is_empty());
    // By use: the address with the most in Sent first (the engine's SentCounts, asked as Settings
    // opens); on a tie the default address, then those with a signature, then account order.
    let used = |addr: &str| composer.outbox.sent_counts.get(&addr.to_lowercase()).copied().unwrap_or(0);
    ids.sort_by_key(|(_, addr, _)| (std::cmp::Reverse(used(addr)), !defaults.contains(&addr.to_lowercase()), !has_text(addr)));
    // Every address the person can send from, each with its signature: the address first (six
    // send-as addresses often share one name), the default marked; one Gmail hasn't verified is
    // listed as one that can't be used, and why (round 15, item 3). The default is Gmail's to
    // change (the engine has no command for it).
    let mut out = col().key("signatures").w_full().gap(2.0).child(heading(k, "signatures-heading", "Addresses you send from"));
    let listed: Vec<String> = ids.iter().map(|(_, a, _)| a.to_lowercase()).collect();
    let all_named_alike = {
        let mut n: Vec<String> = mail.directory().accounts.iter().flat_map(|a| a.identities.iter().map(|x| x.name.trim().to_lowercase())).filter(|n| !n.is_empty()).collect();
        n.sort();
        n.dedup();
        n.len() <= 1
    };
    for (account, address, _) in ids {
        let key = address.to_lowercase();
        let Some(edit) = composer.signatures.get(&key) else { continue };
        let open = composer.signature_open.as_deref() == Some(key.as_str());
        let first = edit.text.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_owned);
        let identity = mail.directory().account(&account).and_then(|a| a.identities.iter().find(|x| x.address.eq_ignore_ascii_case(&address)));
        // "Default" only where the account has more than one address to choose from.
        let several = mail.directory().account(&account).is_some_and(|a| a.identities.len() > 1);
        let default = several && defaults.contains(&key);
        // Its name only where names differ (a person with six addresses all named alike reads
        // the addresses).
        let name = identity.map(|x| x.name.trim().to_owned()).filter(|n| !n.is_empty() && !all_named_alike);
        let mut facts: Vec<String> = Vec::new();
        if default {
            facts.push("Default".to_owned());
        }
        if let Some(n) = name {
            facts.push(n);
        }
        let label = address.clone();
        // The engine's last identities check of it failed: said in its place, in red.
        let failed = mail.directory().account(&account).and_then(|a| a.identity_facts.iter().find(|f| f.address.eq_ignore_ascii_case(&address))).filter(|f| f.passed == Some(false)).map(|f| crate::words::identity_check_failed(f.why.as_deref()));
        let k0 = key.clone();
        let line = row()
            .key(format!("signature-row-{key}"))
            .role("button")
            .label(format!("Signature for {address}"))
            .description({
                let mut d = facts.clone();
                d.push(failed.map_or_else(|| first.clone().unwrap_or_else(|| "No signature".to_owned()), str::to_owned));
                d.join(", ")
            })
            .expanded(open)
            .w_full()
            .min_h(48.0)
            .px(12.0)
            .py(6.0)
            .gap(12.0)
            .center_y()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(
                col().grow(1.0).min_w(0.0).gap(1.0)
                    .child(text(label).font(ty::UI).color(i.text).truncate().a11y_hidden())
                    .child({
                        let lead = if facts.is_empty() { String::new() } else { format!("{}  ·  ", facts.join("  ·  ")) };
                        match &first {
                            _ if let Some(why) = failed => text(format!("{lead}{why}")).font(ty::META).color(k.c.danger.fg).wrap().a11y_hidden(),
                            Some(l) => text(format!("{lead}{l}")).font(ty::META).color(i.muted).truncate().a11y_hidden(),
                            None => text(format!("{lead}No signature")).font(ty::META).color(i.faint).a11y_hidden(),
                        }
                    }),
            )
            .child(icon(if open { &crate::icons::CHEVRON_DOWN } else { &crate::icons::CHEVRON_RIGHT }, 12.0).color(i.faint).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.signature_open((!open).then(|| k0.clone()), tx))
            // Return opens it too, as Space does (a disclosure, not a default button).
            .on_key({
                let k3 = key.clone();
                move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                    if ev.key == rune::Key::Enter && !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.shift {
                        s.signature_open((!open).then(|| k3.clone()), tx);
                        return true;
                    }
                    false
                }
            });
        let mut item = col().key(format!("signature-item-{key}")).w_full().px(12.0).child(k.interactive(line));
        if open {
            let (k1, k2, k4, k5) = (key.clone(), key.clone(), key.clone(), key.clone());
            let field = rune::text_input(edit, ty::ROW)
                .key(format!("signature-{key}"))
                .w_full()
                .min_h(2.0 * ty::ROW.line_px())
                .color(i.text)
                .placeholder("No signature", i.faint)
                .caret(i.text, k.selection())
                .label(format!("Signature for {address}"))
                .spellcheck(settings.spellcheck)
                .on_edit(move |s: &mut S| s.signature_edit(&k1))
                .on_input_change(move |s: &mut S, tx: &mut Tx| s.signature_changed(&k2, tx))
                .on_submit(move |s: &mut S, tx: &mut Tx| {
                    s.signature_edit(&k4).insert("\n");
                    s.signature_changed(&k4, tx);
                })
                // A signature in Arabic or Hebrew lines up on the right, paragraph by paragraph.
                .dir_by_paragraph();
            // A well: where the signature is typed (theme::craft).
            let boxed = col().w_full().px(12.0).py(12.0).radius(theme::craft::KEY).craft_well(k.dark).child(field);
            let done = row()
                .key(format!("signature-done-{key}"))
                .role("button")
                .label("Done")
                .h(30.0)
                .px(12.0)
                .center()
                .radius(8.0)
                .craft_key(k.dark)
                .focusable(true)
                .focus_ring(2.0, 1.0, i.accent)
                .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                .cursor(rune::Cursor::Pointer)
                .child(text("Done").font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
                .on_press_tx(move |s: &mut S, tx: &mut Tx| {
                    s.signature_open(None, tx);
                    tx.focus(format!("signature-row-{k5}"), true);
                });
            // Another of the account's addresses: it can be the one new mail starts from.
            let make = (several && !default).then(|| {
                let (acc, addr) = (account.clone(), address.clone());
                k.interactive(
                    row()
                        .key(format!("signature-default-{key}"))
                        .role("button")
                        .label(crate::words::MAKE_DEFAULT)
                        .h(30.0)
                        .px(12.0)
                        .center()
                        .radius(8.0)
                        .focusable(true)
                        .focus_ring(2.0, 1.0, i.accent)
                        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                        .cursor(rune::Cursor::Pointer)
                        .child(text(crate::words::MAKE_DEFAULT).font(ty::UI_MEDIUM).color(i.text).a11y_hidden())
                        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.set_default_from(&acc, &addr, tx)),
                )
            });
            item = item.child(col().w_full().px(12.0).pt(4.0).pb(10.0).gap(8.0).child(boxed).child(row().w_full().gap(6.0).children(make).child(el().grow(1.0)).child(k.interactive(done))));
        }
        out = out.child(item);
    }
    // Addresses Gmail lists for a sending account but that can't be used in From yet: listed,
    // with why, and nothing to press.
    for a in mail.directory().accounts.iter().filter(|a| crate::compose::can_account(a) == crate::compose::Can::Yes && only.is_none_or(|x| x == a.info.id)) {
        // Not one already listed as usable (the same address verified on another account).
        // And those the engine says it once had and Gmail no longer lists (identity_facts).
        let gone: Vec<(String, crate::words::IdentityWhy)> = a.identity_facts.iter().filter(|f| f.unusable == Some("goneFromAccount")).map(|f| (f.address.clone(), crate::words::IdentityWhy::Gone)).collect();
        let unverified: Vec<(String, crate::words::IdentityWhy)> = a.identities.iter().filter(|x| !x.verified).map(|x| (x.address.clone(), crate::words::IdentityWhy::NotVerified)).collect();
        for (address, reason) in unverified.into_iter().chain(gone).filter(|(x, _)| !listed.contains(&x.to_lowercase())) {
            let why = crate::words::identity_unusable(reason);
            out = out.child(
                col().key(format!("identity-unusable-{}", address.to_lowercase())).w_full().px(12.0).child(
                    col()
                        .w_full()
                        .min_h(48.0)
                        .px(12.0)
                        .py(6.0)
                        .gap(1.0)
                        .role("group")
                        .label(format!("{address}: {why}"))
                        .child(text(address.clone()).font(ty::UI).color(i.muted).truncate().a11y_hidden())
                        .child(text(why).font(ty::META).color(i.faint).wrap().w_full().a11y_hidden()),
                ),
            );
        }
    }
    Some(out)
}


/// Escape, for a finger.
fn close_button<S: Host>(k: &Kit) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key("sheet-close")
        .role("button")
        .label("Close")
        .size(theme::frame::target(), theme::frame::target())
        .mr(-12.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, 1.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(icon(&crate::icons::CLOSE, 16.0).color(i.muted).a11y_hidden())
        .on_press(|s: &mut S| close_sheet(s));
    k.interactive(b)
}

/// Escape, a click outside or Close: answers an open "Remove account?" or a rule's Delete
/// confirm first, then closes (4N3).
fn close_sheet<S: Host>(s: &mut S) {
    // The sheet's modal takes Escape before the app's keys do, so the rule sheet's own Escape
    // (`Overlay::Rule` in commands.rs) never runs: its Delete confirm shrinks back here.
    if matches!(s.mail().overlay(), Overlay::Rule { .. }) && s.mail().rules().sheet.as_ref().is_some_and(|x| x.confirm) {
        s.send_quiet(Event::Rule(crate::mail::rules::Act::AskDelete(false)));
        return;
    }
    if !s.cancel_remove() && !s.remote_back() {
        s.send_quiet(Event::CloseOverlay);
    }
}

#[allow(clippy::too_many_arguments)]
fn sheet<S: Host>(k: &Kit, title: &str, body: El, settings: bool, page: bool, height: f32, tint: Option<rune::Color>, layer: &mut Vec<El>) {
    let i = theme::ink(k.dark);
    let (fill, edge) = tint.map_or((i.raised, i.edge), |c| crate::parts::mark::tinted(i.raised, i.edge, c));
    let head = row()
        .key("header")
        .w_full()
        .h(56.0)
        .px(24.0)
        .center_y()
        .justify_between()
        // The dialog carries the name; the title isn't said a second time.
        .child(
            row()
                .gap(6.0)
                .center_y()
                .children(page.then(|| {
                    // A finger's target on a phone's width, grown around the glyph: it and the
                    // title stay where they are.
                    let grow = if theme::frame::touch() { theme::frame::target() - 30.0 } else { 0.0 };
                    let back = row()
                        .key("settings-back")
                        .role("button")
                        .label("Back")
                        .size(30.0 + grow, 30.0 + grow)
                        .ml(-10.0 - grow / 2.0)
                        .mr(-grow / 2.0)
                        .center()
                        .radius(8.0)
                        .focusable(true)
                        .focus_ring(2.0, 1.0, i.accent)
                        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
                        .cursor(rune::Cursor::Pointer)
                        .child(icon(&crate::icons::BACK, 16.0).color(i.muted).a11y_hidden())
                        .on_press(|s: &mut S| {
                            s.remote_back();
                        });
                    k.interactive(back)
                }))
                .child(text(title.to_owned()).key("title").font(weight(ty::ROW, 620.0).lh(22.0)).color(i.text).a11y_hidden()),
        )
        .child(if theme::frame::touch() { close_button::<S>(k) } else { keycap::chip(k, "Esc") });
    let safe = theme::frame::safe();
    let top = safe[0] + if height < 760.0 { 24.0 } else { 64.0 };
    // The body scrolls when the window is shorter than the sheet.
    // A deeper fade at its foot and a scroll bar: a sheet taller than the window reads as going
    // on, not as a row cut off. A control Tab reaches stops clear of the fade, not under it.
    let mut scroll = col().key("settings-scroll").w_full().max_h((height - top - safe[2] - 24.0 - 57.0).max(200.0)).scroll(rune::ScrollSpec { stick_bottom: false }).scroll_edge_fade(36.0).scroll_margin(44.0).child(body.transition(rune::Transition::none()));
    // Settings opens on its body, not a button: the arrows scroll it, Tab reaches the first
    // control with its ring, and Return arms nothing. The add account form opens on its field.
    if settings {
        scroll = scroll.focusable(true).tab_index(-1).autofocus().no_focus_ring();
    }
    let panel = col()
        .key("settings-dialog")
        .role("dialog")
        .label(title.to_owned())
        .w_full()
        .max_w(SHEET_W)
        .radius(theme::depth::SHEET)
        .fill(fill)
        .border(1.0, edge)
        .clip_rounded(theme::depth::SHEET)
        // The sheet shows whole in one frame and goes in one; only the scrim under it fades,
        // so its text is never drawn through the page's (appearance 14).
        .transition(rune::Transition::none())
        // Its height springs when Settings and Add account take each other's place; what it
        // holds lands at once (rows, the two pages), so no text fades through text.
        .token_motion(k.motion.disclosure)
        .modal(true, close_sheet::<S>)
        .modal_click_outside(true)
        .child(head.transition(rune::Transition::none()).instant_changes())
        .child(el().h(1.0).w_full().fill(i.rule).a11y_hidden().transition(rune::Transition::none()))
        .child(k.scroll_bar(scroll.transition(rune::Transition::none()).instant_changes()));
    let panel = k.elevate(panel, &k.elevation.overlay);
    layer.push(el().key("settings-scrim").absolute(0.0, 0.0).w_full().h_full().fill(k.c.scrim).token_motion(k.motion.overlay).a11y_hidden());
    layer.push(col().key("settings-layer").absolute(0.0, 0.0).w_full().h_full().px(16.0).pt(top).items_center().transition(rune::Transition::none()).child(panel));
}

/// Email links: which app opens them, and the way to make it Inbox (the system asks the person
/// to confirm). Nothing until the system says.
#[cfg(target_os = "macos")]
fn mail_links<S: Host>(k: &Kit, links: &inbox_mac::MailLinks) -> Option<El> {
    use inbox_mac::MailLinks;
    let i = theme::ink(k.dark);
    let (line, other) = match links {
        MailLinks::Unknown => return None,
        MailLinks::Inbox => ("Open in Crypt".to_owned(), false),
        MailLinks::Other(app) => (format!("Open in {app}"), true),
    };
    // Named as its setting, as the segmented controls are: `setting` keeps its label from VoiceOver.
    let mut r = row().role("group").label("Email links".to_owned()).gap(12.0).center_y().child(text(line).font(ty::UI).color(i.muted));
    if other {
        let label = "Use Crypt";
        let b = row()
            .key("mail-links-use")
            .role("button")
            .label(label.to_owned())
            .h(30.0)
            .px(10.0)
            .center_y()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(text(label.to_owned()).font(ty::UI).color(i.text).a11y_hidden())
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.set_mac(MacChange::UseForMailLinks, tx));
        r = r.child(k.interactive(b));
    }
    Some(r)
}

/// Settings › Appearance › Sidebar: two cards, each a small drawing of the window as it looks
/// that way, the chosen one ringed. Drawer: the band over the list, the folders sliding over it
/// from the three lines. Docked: the sidebar beside the list with search and the inbox's tabs in
/// it, the list up to the window's top.
fn sidebar_setting<S: Host>(k: &Kit, docked: bool) -> El {
    let i = theme::ink(k.dark);
    let gap = 10.0;
    let w = if theme::frame::phone() { control_w() } else { ((SHEET_W - 48.0 - gap) / 2.0).floor() };
    let options = [(false, "Drawer", "Slides over your mail from ☰"), (true, "Docked", "Beside your mail, with search and tabs")];
    let mut cards = row().key("sidebar-choices").w_full().gap(gap).role("radiogroup").label("Sidebar").focus_group();
    for (at, (value, name, about)) in options.into_iter().enumerate() {
        let on = docked == value;
        let (font, color) = chosen_style(on);
        let picture = if value { docked_picture(k, w - 16.0) } else { drawer_picture(k, w - 16.0) };
        let mut c = col()
            .key(format!("sidebar-{name}"))
            .role("radio")
            .label(format!("{name}: {about}"))
            .checked(on)
            .position_in_set(at + 1, 2)
            .w(w)
            .padding(8.0)
            .gap(8.0)
            .radius(12.0)
            .border(1.0, i.edge)
            .focusable(true)
            .focus_selected(on)
            .focus_ring(2.0, 0.0, i.accent)
            .hover(i.hover)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(picture)
            .child(col().px(2.0).gap(2.0).child(text(name).font(font).color(color).a11y_hidden()).child(text(about).font(ty::META).color(i.muted).wrap().w_full().a11y_hidden()))
            .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(Event::SetSidebarDocked(value), tx));
        if on {
            c = c.fill(i.chosen).border(1.5, i.accent);
        }
        cards = cards.child(k.interactive(c));
    }
    let i2 = theme::ink(k.dark);
    col()
        .key("sidebar-setting")
        .w_full()
        .px(24.0)
        .py(8.0)
        .gap(10.0)
        .child(text("Sidebar").font(ty::CONTROL).color(i2.text).a11y_hidden())
        .child(cards)
}

/// The tiny window both pictures share: the canvas, with what's on it.
fn mini_window(k: &Kit, w: f32) -> El {
    let i = theme::ink(k.dark);
    el().w(w).h((w * 0.6).round()).radius(7.0).fill(i.canvas).border(1.0, i.edge).clip_rounded(7.0).a11y_hidden()
}

/// A line of a row in the pictures.
fn mini_line(k: &Kit, x: f32, y: f32, w: f32, strong: bool) -> El {
    let i = theme::ink(k.dark);
    el().absolute(x, y).w(w).h(3.0).radius(1.5).fill(if strong { i.muted } else { i.rule })
}

fn mini_lights(k: &Kit) -> Vec<El> {
    let _ = k;
    ["#FF5F57", "#FEBC2E", "#28C840"].into_iter().filter_map(rune::color::hex).enumerate().map(|(n, c)| el().absolute(6.0 + n as f32 * 6.0, 6.0).size(4.0, 4.0).radius(2.0).fill(c)).collect()
}

/// Drawer: the band (☰, the tabs, search) over the list, and the folders' sheet over it.
fn drawer_picture(k: &Kit, w: f32) -> El {
    let i = theme::ink(k.dark);
    let h = (w * 0.6).round();
    let tray = el().absolute(5.0, 17.0).w(w - 10.0).h(h - 22.0).radius(5.0).fill(i.page).border(1.0, i.tray_edge);
    let mut rows = Vec::new();
    for n in 0..5 {
        let y = 26.0 + n as f32 * 11.0;
        rows.push(mini_line(k, w * 0.36, y, w * 0.22, true));
        rows.push(mini_line(k, w * 0.36, y + 4.5, w * 0.48, false));
    }
    let band = vec![
        // ☰
        el().absolute(26.0, 6.0).w(7.0).h(1.5).fill(i.muted),
        el().absolute(26.0, 9.0).w(7.0).h(1.5).fill(i.muted),
        el().absolute(26.0, 12.0).w(7.0).h(1.5).fill(i.muted),
        // The tabs, centred, and search at the end.
        el().absolute(w / 2.0 - 18.0, 5.0).w(36.0).h(8.0).radius(4.0).fill(i.well),
        el().absolute(w / 2.0 - 17.0, 6.0).w(12.0).h(6.0).radius(3.0).fill(i.raised),
        el().absolute(w - 34.0, 5.0).w(28.0).h(8.0).radius(4.0).fill(i.well),
    ];
    let sheet = el().absolute(7.0, 19.0).w(w * 0.3).h(h - 26.0).radius(5.0).fill(i.raised).border(1.0, i.edge).shadow(2.0, 8.0, rune::Color::BLACK.alpha(0.18));
    let sheet_rows: Vec<El> = (0..5).map(|n| mini_line(k, 13.0, 27.0 + n as f32 * 8.0, w * 0.16 - if n % 2 == 1 { 6.0 } else { 0.0 }, n == 0)).collect();
    mini_window(k, w).children(mini_lights(k)).children(band).child(tray).children(rows).child(sheet).children(sheet_rows)
}

/// Docked: the sidebar beside the list, search at its top and the tabs under Inbox; the list up
/// to the window's top.
fn docked_picture(k: &Kit, w: f32) -> El {
    let i = theme::ink(k.dark);
    let h = (w * 0.6).round();
    let side = (w * 0.3).round();
    let tray = el().absolute(side, 5.0).w(w - side - 5.0).h(h - 10.0).radius(5.0).fill(i.page).border(1.0, i.tray_edge);
    let mut rows = Vec::new();
    for n in 0..6 {
        let y = 12.0 + n as f32 * 11.0;
        rows.push(mini_line(k, side + 8.0, y, w * 0.2, true));
        rows.push(mini_line(k, side + 8.0, y + 4.5, w * 0.42, false));
    }
    let mut nav = vec![
        // Search, then Inbox with its tabs along a hairline, then the rest.
        el().absolute(6.0, 16.0).w(side - 12.0).h(8.0).radius(4.0).fill(i.well),
        mini_line(k, 8.0, 30.0, side * 0.42, true),
        el().absolute(9.5, 35.0).w(1.0).h(17.0).fill(i.rule),
        el().absolute(12.0, 35.0).w(side - 18.0).h(6.0).radius(3.0).fill(i.hover),
    ];
    for (n, wd) in [0.34, 0.24, 0.28].iter().enumerate() {
        nav.push(mini_line(k, 15.0, 36.5 + n as f32 * 6.0, side * wd, n == 0));
    }
    for n in 0..3 {
        nav.push(mini_line(k, 8.0, 58.0 + n as f32 * 8.0, side * (0.4 - n as f32 * 0.05), false));
    }
    mini_window(k, w).children(mini_lights(k)).children(nav).child(tray).children(rows)
}
