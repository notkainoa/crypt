//! The window: the frame (zen), with the overlays (switcher, command menu, settings) and the
//! notice over it.

pub mod dock;
pub mod places;
pub mod split;
pub mod splits;
pub mod turn;
pub mod zen;

use rune::{Cx, El, Tx, col};

use crate::app::App;
#[cfg_attr(not(test), allow(unused_imports))]
pub use crate::mail::{BOTH_SIDEBARS_MIN_W, LEFT_SIDEBAR_MIN_W};
use crate::parts::{commands, notice, settings};
use crate::theme;

/// The root's key.
const ROOT: &str = "window";

/// Width limits for the always-docked trailing `unified-ai-sidebar` (`parts::unified_sidebar::view`).
#[cfg_attr(not(test), allow(dead_code))]
pub const UNIFIED_DEFAULT_W: f32 = 380.0;
pub const UNIFIED_MIN_W: f32 = 320.0;
pub const UNIFIED_MAX_W: f32 = 520.0;
/// Preferred minimum width kept for the mail tray on wide windows before narrowing Ask.
const MIN_MAIL_TRAY: f32 = 560.0;
/// Maximum share of `avail_w` the docked Ask sidebar may take on narrow windows, keeping the mail
/// pane at >= 55% of `avail_w` and smoothly continuous with `avail_w - MIN_MAIL_TRAY` at ~1018pt.
const UNIFIED_MAX_SHARE: f32 = 0.45;

/// Resolved geometry for the trailing `unified-ai-sidebar` in a remaining width of `avail_w`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrailingSidebarLayout {
    /// True whenever the trailing Ask sidebar is open/visible (always docked beside the mail
    /// tray, or in its place where there isn't room for both); false only when closed.
    pub docked: bool,
    /// No room for both: Ask has the whole width, and the mail keeps its own under it.
    pub covers: bool,
    /// Width reserved for the docked trailing sidebar panel itself (0 when closed).
    pub sidebar_w: f32,
    /// Remaining width available to the mail tray (Split view auto-folds to Zen when `< SPLIT_FROM`).
    pub mail_w: f32,
}

/// Computes always-docked side-by-side geometry for the trailing `unified-ai-sidebar`.
///
/// Wide windows preserve at least `MIN_MAIL_TRAY` (560pt) for the mail pane while clamping Ask in
/// `UNIFIED_MIN_W..=UNIFIED_MAX_W` (`320..=520pt`). Narrower windows (`< ~1018pt` available width)
/// clamp Ask to at most `floor(avail_w * 0.45)`, so the mail keeps 55%. Where that is less than
/// `UNIFIED_MIN_W` (under 712pt), Ask covers the mail instead.
pub fn trailing_sidebar_layout(avail_w: f32, open: bool, requested_w: f32) -> TrailingSidebarLayout {
    let avail = avail_w.max(0.0);
    if !open || avail <= 0.0 {
        return TrailingSidebarLayout { docked: false, covers: false, sidebar_w: 0.0, mail_w: avail };
    }
    let max_w = (avail - MIN_MAIL_TRAY)
        .max((avail * UNIFIED_MAX_SHARE).floor())
        .min(UNIFIED_MAX_W)
        .max(0.0);
    // Side by side in less than this, a line of Ask held three words and the mail's rows lost their
    // subjects: Ask takes the place of the mail until it closes.
    if max_w < UNIFIED_MIN_W {
        return TrailingSidebarLayout { docked: true, covers: true, sidebar_w: avail, mail_w: avail };
    }
    let sidebar_w = requested_w.clamp(UNIFIED_MIN_W, max_w).round().min(avail);
    let mail_w = (avail - sidebar_w).max(0.0);
    TrailingSidebarLayout { docked: true, covers: false, sidebar_w, mail_w }
}

/// Mounts the trailing `unified-ai-sidebar` flush to the top of the window as a docked sibling
/// beside `body` (zero dead top space, smooth slide-over via `slide_t`; never a floating
/// drawer/overlay).
///
/// Always keeps the `with-unified-sidebar` -> `beside-unified` + `unified-ai-slot` wrapper mounted
/// around `body` (even when closed with a 0 pt slot) so opening/closing Ask never reparents
/// `body` or remounts the top-bar tab strip (`band_strip`), sidebar, or list.
pub fn mount_trailing_sidebar(
    body: El,
    trailing: Option<El>,
    layout: TrailingSidebarLayout,
    slide_t: f32,
) -> El {
    let t = slide_t.clamp(0.0, 1.0);
    let (docked_w, docked_panel) = match trailing {
        Some(panel) if layout.docked => ((layout.sidebar_w * t).round(), Some(panel)),
        _ => (0.0, None),
    };
    // Flush to window top/right/bottom (`pt(0)` = zero dead top gap above Ask sidebar).
    // Clips to `docked_w` while holding the full-width `panel` so text never squishes during
    // the slide-over open/close glide.
    let covers = layout.covers && docked_panel.is_some();
    let mut slot = col()
        .key("unified-ai-slot")
        .w(docked_w)
        .h_full()
        .min_w(0.0)
        .transition(rune::Transition::none())
        .instant_changes();
    if docked_panel.is_some() && t < 1.0 {
        slot = slot.clip_rounded(0.0);
    }
    let mut slot = slot.children(docked_panel);
    let mut beside = col().key("beside-unified").grow(1.0).min_w(0.0).h_full().transition(rune::Transition::none()).child(body);
    if covers {
        slot = slot.pin(None, Some(0.0), Some(0.0), Some(0.0)).paint_order(4);
        // Out of sight, so out of the keys' and a screen reader's reach too.
        if t >= 1.0 {
            beside = beside.inert().a11y_hidden();
        }
    }
    rune::row()
        .key("with-unified-sidebar")
        .w_full()
        .h_full()
        .min_w(0.0)
        .transition(rune::Transition::none())
        .child(beside)
        .child(slot)
}

/// What the window's chrome takes: the traffic lights' room at the band's start (macOS), the
/// caption buttons' at its end (Windows), the window's size as last laid out, and the docked left
/// sidebar's live animated width (`0.0..=sidebar::PINNED`).
#[derive(Clone, Copy, Debug)]
pub struct Chrome {
    pub lights: f32,
    pub trailing: f32,
    pub width: f32,
    pub height: f32,
    pub side: f32,
}

/// Where the notice centres, as (left edge, width): the list, or what took its place.
pub fn notice_region(s: &App, width: f32) -> (f32, f32) {
    // Always the whole tray, Split view's too: a notice centres on the window, where the search
    // bar used to float at its foot.
    (crate::parts::sidebar::shown_width(&s.mail).round() + theme::depth::outer_gutter(), zen::arrange(s, width).main)
}

/// The reader is drawn this frame: in the list's place (Zen), or beside it (Split view).
pub fn reader_drawn(s: &App) -> bool {
    if split::active(s) { s.mail.composing_new() || s.mail.split_key().is_some() } else { zen::reader_visible(s) }
}

/// The reader covers the list: Zen's open conversation, never Split view's.
pub fn list_covered(s: &App) -> bool {
    !split::active(s) && zen::reader_visible(s)
}

/// Whether the single continuous window-level `[◧]` sidebar toggle should be rendered.
/// In docked mode (`sidebar::docked(mail)`), one stable window-level `"open-folders"` button
/// stays mounted across the entire `0 <-> 260` slide, planted beside macOS traffic lights when
/// narrow and riding 1:1 with the sidebar's right edge out to its right-aligned header position.
/// In drawer mode (`!docked`), `zen::lead_button` renders the inline drawer button inside the
/// top bar instead (unless the band is hidden under `NO_BAND`).
fn window_toggle_shown(mail: &crate::mail::Mail, fault_blocking: bool) -> bool {
    let docked = crate::parts::sidebar::docked(mail);
    let drawer_no_band = !docked && zen::NO_BAND && zen::band_shown() == 0.0;
    (docked || drawer_no_band) && !mail.directory().none() && !fault_blocking
}

/// The screen's pixels to a point of this frame, which photos are kept for. The text size is in it
/// already: Rune measures again with it.
pub(crate) fn photo_scale<S>(cx: &Cx<S>) -> f32 {
    cx.env().scale
}

fn on_phone_page(s: &App) -> bool {
    *s.mail.overlay() == crate::mail::Overlay::Settings && s.settings_section == settings::Section::Phone
}

/// Whether what's in the window keeps a sign-in code out of sight: the first run, which has it to itself, Your
/// iPhone, and the question of a phone over the mail. The code waits until that is over.
pub(crate) fn hides_codes(s: &App) -> bool {
    s.onboard.shown || on_phone_page(s) || s.phone.over_mail()
}

pub fn view(s: &App, cx: &mut Cx<App>) -> El {
    let drawn = drawn(s, cx);
    crate::parts::peace::end();
    drawn
}

fn drawn(s: &App, cx: &mut Cx<App>) -> El {
    let mail = &s.mail;
    // Drops land on the drawer only where this frame's layout shows it.
    crate::parts::sidebar::begin_frame();
    if s.take_font_warming() {
        crate::app::warm_fallback_fonts();
    }
    let settings = mail.settings();
    // Here, not in a poll: a sheet opened by a key is drawn in its own frame, and nothing may poll
    // again for half a minute.
    crate::themes::watch(crate::themes::in_sight(mail));
    let dark = settings.appearance.dark(cx.system_dark());
    let look = theme::begin(cx, dark, &settings.theme, settings.accent, mail.clock());
    theme::apply_reduce_motion(cx, settings.reduce_motion);
    let k = theme::kit(look);
    // Our own tooltips, drawn by Rune in place of the system's (parts/tooltip.rs).
    cx.help_look(crate::parts::tooltip::look(look.dark, look.contrast));
    cx.caption_color(k.c.text_base);
    // Text size scales the whole view, type and rows and controls together, as a browser's
    // page zoom does; the band (and the traffic lights in its middle) scale with it.
    let zoom = settings.text_size.scale();
    cx.zoom(zoom);
    inbox_html_rune::set_touch(cx.touch_controls());
    // Sender HTML is painted at the pixels the frame will show it at.
    s.html.set_scale(cx.env().scale * zoom);
    theme::frame::set_pixel_scale(cx.env().scale * zoom);
    crate::parts::rows::set_list_dividers(mail.settings().list_dividers);
    mail.files().set_scale(photo_scale(cx));
    crate::parts::peace::begin(cx.env().scale * zoom, inbox_core::LocalClock::now().today(), || crate::native::in_front(s));
    let (width, height) = cx.layout_with(ROOT, |r| (r[2].round(), r[3].round())).unwrap_or((1280.0, 820.0));
    let safe = cx.safe_area().map(|n| n / zoom);
    // With the keyboard up there's no home indicator under the page.
    #[cfg(target_arch = "wasm32")]
    let safe = if crate::web::keyboard_up() { [safe[0], safe[1], 0.0, safe[3]] } else { safe };
    theme::frame::set_safe(safe);
    #[cfg(target_arch = "wasm32")]
    theme::frame::set_caret(if cx.touch_controls() { cx.caret(crate::parts::compose::AREA_KEY).map(|r| r.map(|n| n / zoom)) } else { None });
    // Record the full window viewport width before subtracting docked sidebars so narrowing the
    // mail pane beside docked left/right sidebars on desktop (`>= MIN_SIZE`) never flips into
    // phone/touch layout mid-slide.
    let viewport_width = (width - safe[1] - safe[3]).max(0.0);
    theme::frame::set_window_width(viewport_width);
    // The docked sidebar's room comes off the window's (sidebar::docked): what's beside it is
    // laid out as a window that much narrower.
    // The first run has the window to itself: no sidebar and no Ask beside it, whatever they were
    // left at (both come back as they were with the inbox).
    let alone = s.onboard.shown;
    let docked = crate::parts::sidebar::docked(mail) && !alone;
    let side = if alone { 0.0 } else { crate::parts::sidebar::shown_width(mail).round() };
    let avail_width = (viewport_width - side).max(0.0);
    // Trailing unified-ai-sidebar plumbing (`s.mail.unified_chat.open` & smooth slide-over glide).
    let unified_slide_t = crate::parts::unified_sidebar::slide_progress(s.mail.unified_chat.open);
    let unified_visible = !alone && (s.mail.unified_chat.open || unified_slide_t > 0.001);
    let trailing_layout = trailing_sidebar_layout(avail_width, unified_visible, s.mail.unified_chat.width_pt);
    let unified_shown_w = if trailing_layout.docked && !trailing_layout.covers { (trailing_layout.sidebar_w * unified_slide_t).round() } else { 0.0 };
    let covered = trailing_layout.covers && unified_visible;
    let width = if trailing_layout.docked { (avail_width - unified_shown_w).max(0.0) } else { avail_width };
    theme::frame::set_touch(cx.hover_none());
    // Split view where it's chosen and the mail area has its room (auto-folds Split → Zen when
    // the docked right sidebar narrows the mail area below `SPLIT_FROM`).
    mail.set_split_wide(split::fits(width) && !cx.hover_none());
    let split_active = split::active(s);
    theme::frame::set_split(split_active);
    let tray_w = zen::arrange(s, width).main;
    theme::frame::set_width(tray_w);
    let list_pane_w = if split_active { split::list_width(s, width) } else { tray_w };
    mail.set_list_pane_width(list_pane_w);
    // Full screen leaves no traffic lights over the content (Rune's inset is 0 then); a debug
    // build can draw it headless (INBOX_TEST_FULL_SCREEN).
    theme::frame::set_lights(!cfg!(target_os = "macos") || (cx.titlebar_inset() > 0.0 && !test_full_screen()));
    // The traffic lights have a strip of their own over the band's row of controls; a short
    // window's band is one row with them in its middle.
    let (head, top) = zen::head(height);
    // Keep the top band (and its 4 horizontal Home tabs) visible even when the left sidebar is
    // docked (`sidebar_docked == true` must NOT hide `list_band`).
    let band_goes = zen::NO_BAND && mail.finder().is_none() && mail.browse_place().is_none();
    zen::set_band(if !band_goes { 1.0 } else { 0.0 });
    // The tray's height: under the band, over the canvas's gutter at the foot.
    theme::frame::set_body(height - zen::tray_top(height) - theme::depth::outer_gutter());
    // Where a first click into the window, which only brings it forward, may still drag it.
    inbox_mac::set_first_click_strip(head * zoom);
    // Windows caption buttons keep their 46 × 32 window points, independent of text zoom.
    if !cfg!(windows) {
        let strip = if top < 20.0 { head } else { theme::LIGHTS } * zoom;
        cx.set_titlebar(rune::Titlebar::new(strip).traffic_lights(18.0, ((strip - 14.0) / 2.0).round()));
    }
    let lights = if test_full_screen() { 0.0 } else { cx.titlebar_inset() };
    // Pass real window `lights` and live animated `side` into `Chrome` so top-bar leading inset
    // tracks `side` continuously across `0 <-> 260` with zero discrete frame-1 or final-frame jump.
    // Windows' caption buttons stand over Ask while it's open: the mail's band gets that room back
    // as Ask slides in, and Ask starts below them (`caption_h`).
    let caption = cx.chrome_insets();
    let caption_h = if caption.trailing > 0.0 { caption.height } else { 0.0 };
    let chrome = Chrome { lights, trailing: (caption.trailing - unified_shown_w).max(0.0), width, height, side };
    dock::set_caption(chrome.trailing, zen::lights_lead(chrome));
    s.window_width.set(width);
    // The reader's height, for the opened message's first tiles (App::sync_html).
    s.window_height.set((height - head - theme::depth::outer_gutter()).max(1.0));
    // App-wide Reduce Motion (user setting OR OS accessibility preference) + conversation open mode.
    turn::begin(cx, settings.open_motion, settings.reduce_motion);
    let body = zen::view(s, &k, chrome);
    // The pinned sidebar beside it, in a slot that opens and shuts smoothly on `sidebar::step`,
    // the tray moving over with it (`sidebar::docked`). Keep `lead` invariant when docked so
    // narrowing the mail tray (e.g. opening Ask) never shifts the sidebar header or toggle button.
    let lead = if crate::parts::sidebar::docked(mail) {
        zen::docked_toggle_lead(chrome)
    } else {
        (theme::depth::outer_gutter() + (theme::frame::dot_x() - theme::frame::target() / 2.0))
            .max(if top < 20.0 { zen::window_lights_x(lights) } else { 0.0 })
    };
    let body = if docked {
        // What the band said of the mail, in the sidebar while the band is gone.
        let extras: Vec<El> = if zen::band_shown() < 1.0 { crate::parts::clean::new_senders(s, &k, || crate::parts::sidebar::PINNED - 40.0).map(|(el, _)| el).into_iter().chain(zen::away(s, &k)).chain(crate::onboard::backfill(s).map(|b| crate::onboard::kit::backfill(&k, b, crate::parts::sidebar::PINNED - 40.0).0)).collect() } else { Vec::new() };
        // The sidebar rides the slot's end, so it comes in from the window's edge as the slot opens.
        let slot = col().key("sidebar-slot").w(side).h_full().min_w(0.0).clip_rounded(0.0).transition(rune::Transition::none()).instant_changes().children((side > 0.0).then(|| crate::parts::sidebar::pinned::<App>(&k, mail, &s.accounts, crate::native::update_state(s) == crate::native::Update::Ready, head, lead, extras).ml(side - crate::parts::sidebar::PINNED)));
        rune::row()
            .key("with-sidebar")
            .w_full()
            .h_full()
            .transition(rune::Transition::none())
            .instant_changes()
            .child(slot)
            .child(col().key("beside-sidebar").grow(1.0).min_w(0.0).h_full().transition(rune::Transition::none()).instant_changes().child(body))
    } else {
        body
    };
    // Single continuous window-level `[◧]` sidebar toggle (`"open-folders"`): stays mounted across
    // the entire `0 <-> 260` slide in docked mode, planted beside macOS traffic lights (`lead`)
    // when narrow and riding 1:1 with the sidebar's right edge out to its right-aligned header
    // resting position (`PINNED - pinned_toggle_inset() - target`).
    let blocking_screen = s.fault.filter(|_| !mail.ready()).is_some()
        || crate::native::checking(s)
        || !matches!(s.native.mail_upgrade, crate::native::MailUpgrade::None)
        || s.onboard.shown;
    let button_shown = window_toggle_shown(mail, blocking_screen);
    // It stands over the tray only where the band has gone; with the band it's in the band.
    zen::set_top_row(zen::top_row_h(height), if button_shown && side == 0.0 && zen::band_shown() == 0.0 { lead - theme::depth::outer_gutter() + theme::frame::target() } else { 0.0 });
    let toggle_x = if crate::parts::sidebar::docked(mail) { zen::docked_toggle_x(side, lead) } else { lead };
    // (Not over Ask, where Ask covers the mail.)
    let toggle = (button_shown && !covered).then(|| {
        zen::sidebar_button(&k, mail)
            .transition(rune::Transition::none())
            .instant_changes()
            .absolute(toggle_x, top + (head - top - theme::frame::target()) / 2.0)
            .paint_order(3)
    });
    let mut layer = Vec::new();
    // Trailing unified-ai-sidebar mount point (`parts::unified_sidebar::view`), always docked
    // flush with the top toolbar chrome (`head`) and gliding smoothly on open/close.
    let trailing_panel: Option<El> = unified_visible.then(|| {
        crate::parts::unified_sidebar::view::<App>(
            &k,
            mail,
            &mail.unified_chat,
            &s.unified_search,
            &s.unified_chat,
            trailing_layout.sidebar_w,
            head,
            caption_h,
        )
    });
    let body = mount_trailing_sidebar(body, trailing_panel, trailing_layout, unified_slide_t);
    if unified_visible {
        layer.extend(crate::parts::unified_sidebar::history_popover::<App>(
            &k,
            mail,
            &mail.unified_chat,
            trailing_layout.sidebar_w,
        ));
    }
    let update = crate::native::update_state(s) == crate::native::Update::Ready;
    if !alone {
        crate::parts::sidebar::mount::<App>(&k, mail, &s.accounts, zen::drawer_top(chrome), update, &mut layer);
        let sidebar_visible = crate::parts::sidebar::shown_width(mail) > 0.0
            || matches!(mail.overlay(), crate::mail::Overlay::Switcher { .. });
        let other_overlay = !matches!(mail.overlay(), crate::mail::Overlay::None | crate::mail::Overlay::Switcher { .. });
        if other_overlay {
            crate::parts::sidebar::set_account_menu_open(false);
        } else if sidebar_visible {
            layer.extend(crate::parts::sidebar::account_menu_popover::<App>(&k, mail, &s.accounts, chrome.height));
        }
    }
    // With no account the add steps are the first run's page itself (onboard/), not a sheet over it;
    // so is the last of them, once the account is here.
    if !(matches!(mail.overlay(), crate::mail::Overlay::AddAccount { .. }) && (mail.directory().none() || s.onboard.on_its_pages())) {
        settings::settings_dialog::<App>(&k, mail, &s.accounts, &crate::host::Host::mac(s), &s.composer, &s.remote, &s.phone, &s.servers, s.settings_section, &s.settings_search, chrome.width, chrome.height, &mut layer, &s.agents);
    }
    settings::delete_dialog::<App>(&k, mail, chrome.height, &mut layer);
    // Quick Look where the system has no panel (preview.rs).
    layer.extend(crate::parts::preview::layer(s, &k));
    crate::parts::shortcuts::sheet::<App>(&k, mail, chrome.height, &mut layer);
    crate::mail::receipts_view::export_dialog(s, &k, chrome.height, &mut layer);
    // A notice centres in the pane it's about, not across the rule between them (appearance
    // 62): a draft's or a sent message's over the conversation, the rest over the list.
    // The floating bar at the list's foot (⌘K rises out of it), under the notice.
    let region = notice_region(s, chrome.width);
    layer.extend(dock::layer(s, region).filter(|_| !covered));
    // Rows being dragged: their badge follows the pointer, over everything.
    layer.extend(crate::parts::list::drag_badge(&k, mail));
    layer.extend(notice::notice::<App>(&k, mail, s.notice_timer.as_ref().map(|(_, t)| t), region, s.notice_entering()));
    // The first minutes' coach and the floating sign-in toast stack cleanly over any notice and
    // over the floating bar, so the foot is one calm stack and nothing overlaps.
    let notice_room = if matches!(mail.notice(), crate::mail::Notice::Shown { .. }) && !mail.notice_covered() && !s.notice_entering() { notice::height_for(mail, region) + 8.0 } else { 0.0 };
    let lift = notice_room + dock::reach(mail);
    // (`hides_codes` says the same of both to the login code card, whose time stands still meanwhile.)
    let signin_room = if alone { 0.0 } else { crate::parts::signin::toast_room(mail, lift) };
    // Nor over Your iPhone: its sheet reaches down to where this floats, and its buttons are there.
    // The code waits until the page closes.
    let phone_page = on_phone_page(s);
    layer.extend(crate::parts::signin::toast(s, &k, region, lift).filter(|_| !hides_codes(s)));
    let coach = s.coach.as_ref().filter(|c| *mail.overlay() == crate::mail::Overlay::None && c.shows_at(s.coach_place()));
    layer.extend(crate::parts::coach::bar(&k, coach, region, lift + signin_room));
    // The standing note about an account's other addresses: over the list alone (Split view's list
    // keeps its place beside a mail), and over a notice, which comes and goes under it.
    let over_list = if split::active(s) && reader_drawn(s) { (region.0, split::list_width(s, chrome.width)) } else { region };
    let fits = !covered && !blocking_screen && s.addresses_note_fits();
    layer.push(crate::parts::own_addresses::note::<App>(&k, &s.accounts, mail.directory(), fits, over_list, lift));
    // The command menu over the notice: one up as it opens goes under it, not across its rows.
    commands::command_menu::<App>(&k, mail, &s.query, &mut layer);
    // The mail couldn't be opened at all: say why where the list would be.
    let body = match s.fault.filter(|_| !mail.ready()) {
        Some(f) => fault_view(dark, f, s.profile_path(), s.profile_is_test()),
        // The store is being checked at launch (native/launch.rs): not an empty app meanwhile.
        None if crate::native::checking(s) => checking_view(dark),
        None if !matches!(s.native.mail_upgrade, crate::native::MailUpgrade::None) => {
            layer.clear();
            let mut page = col().w_full().h_full().center();
            if matches!(s.native.mail_upgrade, crate::native::MailUpgrade::Showing) {
                let words = crate::words::UPDATING_MAIL;
                page = page.child(rune::text(words).key("mail-upgrade").role("status").label(words).font(theme::ty::UI).color(theme::ink(dark).muted));
            }
            page
        }
        None => body,
    };
    // A phone that asks to be let in, over all of it; on its own page the page asks.
    if !phone_page {
        crate::parts::phone::question::<App>(&k, &s.phone, &mut layer);
    }
    // The window coming forward asks every account for new mail (at most every 30 s; 2W7).
    let root = col()
        .key(ROOT)
        .w_full()
        .h_full()
        // Tier 0: the canvas. The tray, the band's controls and every sheet stand on it.
        .fill(theme::ink(dark).canvas)
        .pl(safe[3])
        .pr(safe[1])
        .on_window_focus(|s: &mut App, focused: bool, _: &mut Tx| {
            // In front: the engine has a quick look for new mail at once (unless it looked in the
            // last 15 s) and polls more often while it stays there; gone to the back, what's
            // written is kept now (native/).
            crate::native::window_focus(s, focused);
        })
        // The window crossing progressive narrow-window sidebar thresholds (`LEFT_SIDEBAR_MIN_W`,
        // `BOTH_SIDEBARS_MIN_W`) or Split view's width reconciles docked sidebars and lands
        // Split/Zen cleanly.
        .on_layout_tx(|s: &mut App, r: [f32; 4], tx: &mut Tx| {
            let safe = theme::frame::safe();
            let viewport_w = (r[2] - safe[1] - safe[3]).max(0.0);
            let prev_viewport_w = s.mail.viewport_width();
            let slide_now = (prev_viewport_w > 0.0).then(|| tx.clock());
            let narrow_changed = s.mail.reconcile_narrow_sidebars(viewport_w, slide_now);
            if narrow_changed {
                if slide_now.is_some() {
                    tx.wake_at(tx.clock());
                } else {
                    tx.instant();
                }
            }
            let side = crate::parts::sidebar::shown_width(&s.mail).round();
            let avail_w = (viewport_w - side).max(0.0);
            let slide_t = crate::parts::unified_sidebar::slide_progress(s.mail.unified_chat.open);
            let visible = s.mail.unified_chat.open || slide_t > 0.001;
            let layout = trailing_sidebar_layout(avail_w, visible, s.mail.unified_chat.width_pt);
            let ask_w = if layout.docked && !layout.covers { (layout.sidebar_w * slide_t).round() } else { 0.0 };
            let split_changed = split::resized(s, (avail_w - ask_w).max(0.0), tx);
            if !narrow_changed && !split_changed {
                tx.live_only();
            }
        })
        .on_drop_files(crate::app::dropped_files)
        .on_key_up(crate::app::on_key_up)
        .children(s.warming_gpu().then(|| {
            rune::el()
                .key("gpu-layer-warm")
                .absolute(0.0, 0.0)
                .w(2.0)
                .h(2.0)
                .layer_opacity(0.01)
                .child(rune::el().absolute(0.0, 0.0).w(2.0).h(2.0).fill(rune::Color::BLACK.alpha(0.01)))
                .child(rune::el().absolute(0.0, 0.0).w(1.0).h(1.0).fill(rune::Color::WHITE.alpha(0.01)))
                .child(rune::text("\u{034F}\u{2500}\u{2728}\u{1F384}\u{FE0F}🎉∑中あ한Аب").font(crate::parts::rows::column::ROW_TEXT).color(rune::Color::TRANSPARENT))
                .a11y_hidden()
        }))
        .child(body)
        .children(toggle);
    rune_kit::root(root, layer)
}

/// The launch holds here while the engine checks a store it couldn't read (native/launch.rs).
fn checking_view(dark: bool) -> El {
    let i = theme::ink(dark);
    col().key("checking").w_full().h_full().center().child(
        col()
            .w_full()
            .max_w(460.0)
            .px(24.0)
            .gap(10.0)
            .child(rune::text(crate::words::CHECKING_MAIL).font(theme::ty::CONTROL).color(i.text).wrap().w_full())
            .child(rune::text(crate::words::CHECKING_MAIL_DETAIL).font(theme::ty::UI).color(i.muted).wrap().w_full()),
    )
}

/// The mail couldn't be opened at all (the engine refused the profile): what's wrong and what
/// to do, in plain words, with where the mail is kept. The faults that reach here: `Busy` (another
/// copy holds the profile), `Invalid` (a profile from a newer version, or one this run can't
/// use), `Storage` (SQLite can't open or update it), `Credentials` (the password store refused
/// a cleanup) and `Closed` (the engine couldn't start).
fn fault_view(dark: bool, f: inbox_api::Fault, path: &std::path::Path, test_run: bool) -> El {
    use crate::native::Cannot;
    use crate::words as w;
    use inbox_api::Fault;
    let i = theme::ink(dark);
    // The engine can say which kind of folder it is (3N4): say that one, not both.
    let check = crate::mailer::check_profile(path);
    // First what the Mac's launch window decides by what is true (native/launch.rs `cannot`),
    // in its words, so the window and this view never disagree; then what only this view says.
    let (what, todo): (String, String) = match crate::native::cannot(path) {
        // The engine's word since its round 8 (start_failure), as the Mac's window has it.
        Some(Cannot::NewerVersion { .. }) => (w::NEWER_VERSION.into(), w::NEWER_VERSION_DETAIL.into()),
        Some(Cannot::DiskFull) => (w::DISK_FULL_TITLE.into(), w::disk_full_detail(crate::native::free_text(path).as_deref())),
        Some(Cannot::NotWritable(at)) => (w::NOT_WRITABLE_TITLE.into(), w::not_writable_detail(&at.display().to_string())),
        Some(Cannot::Damaged) => (w::CANNOT_OPEN.into(), w::damaged_detail(&path.join("inbox.sqlite").display().to_string())),
        None => {
            let (what, todo) = match f {
                // What's wrong with the folder is for the Mac it's on to say.
                Fault::Invalid if cfg!(target_arch = "wasm32") => (concat!("The mail on ", mac!(), " couldn't be opened."), "Open Aplos Mail there to see why."),
                Fault::Busy => ("This mail is open in another copy of Aplos Mail.", "Quit the other copy, then open this one again."),
                // The Mac shows this in its own window at launch and ends there (native/mod.rs);
                // this line is for where that window isn't shown first. One wording for both.
                Fault::Invalid if matches!(check, inbox_api::ProfileCheck::NewerVersion { .. }) => (w::NEWER_VERSION, w::NEWER_VERSION_DETAIL),
                // Mail this build reads, not damaged or newer (`cannot` ruled those out), refused
                // on a test run: the engine opens only mail marked as a test profile there
                // (worker.rs, the profile's fixture mark), so this is mail from a real Inbox.
                Fault::Invalid if test_run && matches!(check, inbox_api::ProfileCheck::Ready { .. }) => (w::REAL_AS_TEST, w::REAL_AS_TEST_DETAIL),
                Fault::Invalid if check == inbox_api::ProfileCheck::Unreadable => ("The folder below isn't mail Aplos Mail made, so it wasn't opened or changed.", "Move it somewhere else, then open Aplos Mail again to start fresh."),
                Fault::Invalid => ("The folder below isn't mail Aplos Mail made, so it can't be opened.", "Move it somewhere else, then open Aplos Mail again to start fresh."),
                // Damage seen on the way in: the engine marked the store to be checked (its
                // check-on-open marker), and the next open repairs it.
                Fault::Storage if path.join("check-on-open").exists() => (concat!("Aplos Mail found a problem with the mail on ", mac!(), "."), concat!("Quit and reopen Aplos Mail", mac!(there), " to repair it.")),
                // Not the disk, the folder or the file (`cannot` ruled those out).
                Fault::Storage => (concat!("The mail on ", mac!(), " couldn't be opened."), concat!("Quit Aplos Mail", mac!(on), " and open it again.")),
                Fault::Credentials => (w::CREDENTIALS_UNAVAILABLE_TITLE, w::CREDENTIALS_UNAVAILABLE_DETAIL),
                _ => ("Aplos Mail couldn't start.", concat!("Quit Aplos Mail", mac!(on), " and open it again.")),
            };
            (what.into(), todo.into())
        }
    };
    col()
        .key("fault")
        .w_full()
        .h_full()
        .center()
        .child(
            col()
                .role("alert")
                .w_full()
                .max_w(460.0)
                .px(24.0)
                .gap(10.0)
                .child(rune::text(what).font(theme::ty::CONTROL).color(i.text).wrap().w_full())
                .child(rune::text(todo).font(theme::ty::UI).color(i.muted).wrap().w_full())
                .children((!cfg!(target_arch = "wasm32")).then(|| rune::text(path.display().to_string()).font(theme::ty::META).color(i.faint).wrap().selectable(true).w_full())),
        )
}

/// A debug build's full-screen frame, headless (INBOX_TEST_FULL_SCREEN=1): no traffic lights over
/// the content.
fn test_full_screen() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| cfg!(debug_assertions) && inbox_api::lab_var_os!("INBOX_TEST_FULL_SCREEN").is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_docks_beside_the_mail_or_covers_it_and_folds_split() {
        // Closed: zero width reserved, full mail width kept.
        let closed = trailing_sidebar_layout(1280.0, false, UNIFIED_DEFAULT_W);
        assert!(!closed.docked);
        assert_eq!(closed.sidebar_w, 0.0);
        assert_eq!(closed.mail_w, 1280.0);

        // Ultra-wide (1440pt): docked 380pt, mail area stays >= 960pt (3-pane Split fits).
        let wide = trailing_sidebar_layout(1440.0, true, UNIFIED_DEFAULT_W);
        assert!(wide.docked);
        assert_eq!(wide.sidebar_w, 380.0);
        assert_eq!(wide.mail_w, 1060.0);
        assert!(split::fits(wide.mail_w));

        // Standard desktop (1200pt): docked 380pt, mail area < 960pt (auto-folds Split -> Zen).
        let mid = trailing_sidebar_layout(1200.0, true, UNIFIED_DEFAULT_W);
        assert!(mid.docked);
        assert_eq!(mid.sidebar_w, 380.0);
        assert_eq!(mid.mail_w, 820.0);
        assert!(!split::fits(mid.mail_w));
        assert!(mid.mail_w >= MIN_MAIL_TRAY);

        // Medium (960pt): still docked (never drawer/overlay), auto-folds Split -> Zen.
        let med = trailing_sidebar_layout(960.0, true, UNIFIED_DEFAULT_W);
        assert!(med.docked);
        assert_eq!(med.sidebar_w, 380.0);
        assert_eq!(med.mail_w, 580.0);
        assert!(!split::fits(med.mail_w));

        // Narrow (760pt) and wider widths (980pt, 1020pt, 1440pt): docked side-by-side, strictly positive non-overlapping widths, mail >= 55% of avail.
        // Below BOTH_SIDEBARS_MIN_W (980pt), narrow-window auto-tuck hides the docked left sidebar
        // so Ask gets the full viewport width; at >= 980pt both may be open together.
        for win_w in [1440.0_f32, 1020.0, BOTH_SIDEBARS_MIN_W, 960.0, 760.0] {
            let side_widths: &[f32] = if win_w >= BOTH_SIDEBARS_MIN_W {
                &[0.0, crate::parts::sidebar::PINNED]
            } else {
                &[0.0]
            };
            for &side_w in side_widths {
                let avail_w = win_w - side_w;
                for req_w in [UNIFIED_MIN_W, UNIFIED_DEFAULT_W, UNIFIED_MAX_W] {
                    let l = trailing_sidebar_layout(avail_w, true, req_w);
                    assert!(l.docked, "Ask must stay docked at win_w={win_w}, side_w={side_w}");
                    assert!(l.sidebar_w > 0.0, "Ask width must stay positive at avail_w={avail_w}");
                    assert!(l.mail_w > 0.0, "Mail width must stay positive at avail_w={avail_w}");
                    assert!(
                        (l.sidebar_w + l.mail_w - avail_w).abs() < 0.01,
                        "Ask ({}) + Mail ({}) must partition avail_w ({avail_w}) with zero overlap",
                        l.sidebar_w,
                        l.mail_w
                    );
                    assert!(
                        l.sidebar_w <= UNIFIED_MAX_W,
                        "Ask width ({}) must never exceed UNIFIED_MAX_W ({UNIFIED_MAX_W})",
                        l.sidebar_w
                    );
                    let min_expected_mail = MIN_MAIL_TRAY.min((avail_w * (1.0 - UNIFIED_MAX_SHARE)).floor());
                    assert!(
                        l.mail_w >= min_expected_mail,
                        "Mail width ({}) must keep >= {min_expected_mail}pt at avail_w={avail_w}",
                        l.mail_w
                    );
                    if win_w <= 1020.0 {
                        assert!(!split::fits(l.mail_w), "Split view must auto-fold to Zen at win_w={win_w}");
                    }
                }
            }
        }

        // Exact narrow clamping checkpoints at default requested width (380pt):
        let n760 = trailing_sidebar_layout(760.0, true, UNIFIED_DEFAULT_W);
        assert_eq!((n760.sidebar_w, n760.mail_w), (342.0, 418.0));
        let n720 = trailing_sidebar_layout(720.0, true, UNIFIED_DEFAULT_W);
        assert_eq!((n720.sidebar_w, n720.mail_w), (324.0, 396.0));
        // Narrower, there's no room for two: Ask covers the mail, which keeps its width under it.
        for w in [LEFT_SIDEBAR_MIN_W, 620.0, crate::native::MIN_SIZE.0] {
            let l = trailing_sidebar_layout(w, true, UNIFIED_DEFAULT_W);
            assert!(l.covers && l.docked);
            assert_eq!((l.sidebar_w, l.mail_w), (w, w));
        }
        // At 980pt with docked left sidebar (260pt), remaining 720pt cleanly splits 396pt Mail + 324pt Ask.
        let both_980 = trailing_sidebar_layout(BOTH_SIDEBARS_MIN_W - crate::parts::sidebar::PINNED, true, UNIFIED_DEFAULT_W);
        assert_eq!((both_980.sidebar_w, both_980.mail_w), (324.0, 396.0));
        // At 1020pt with docked left sidebar (260pt), remaining 760pt cleanly splits 418pt Mail + 342pt Ask.
        let both_1020 = trailing_sidebar_layout(1020.0 - crate::parts::sidebar::PINNED, true, UNIFIED_DEFAULT_W);
        assert_eq!((both_1020.sidebar_w, both_1020.mail_w), (342.0, 418.0));

        // Monotonic scaling across every width with room for both.
        let mut prev_sidebar = 0.0_f32;
        let mut prev_mail = 0.0_f32;
        for w in (720..=1920).step_by(20) {
            let l = trailing_sidebar_layout(w as f32, true, UNIFIED_DEFAULT_W);
            assert!(l.docked);
            assert!(l.sidebar_w >= prev_sidebar, "sidebar_w regressed at w={w}: {} < {prev_sidebar}", l.sidebar_w);
            assert!(l.mail_w >= prev_mail, "mail_w regressed at w={w}: {} < {prev_mail}", l.mail_w);
            prev_sidebar = l.sidebar_w;
            prev_mail = l.mail_w;
        }
    }

    #[test]
    fn ask_sidebar_always_mounts_docked_never_overlay_across_desktop_widths() {
        use rune::{Color, Env, Runtime, el, row};

        struct MountState {
            win_w: f32,
            side_w: f32,
        }

        fn mount_view(s: &MountState, _cx: &mut Cx<MountState>) -> El {
            let avail_w = s.win_w - s.side_w;
            let layout = trailing_sidebar_layout(avail_w, true, UNIFIED_DEFAULT_W);
            let body = row()
                .key("with-sidebar")
                .w_full()
                .h_full()
                .child(col().key("sidebar-slot").w(s.side_w).h_full())
                .child(col().key("beside-sidebar").grow(1.0).min_w(0.0).h_full().child(el().key("mail-pane").w_full().h_full().fill(Color::WHITE)));
            let panel = Some(col().key("unified-ai-sidebar").w(layout.sidebar_w).h_full().fill(Color::BLACK));
            let root = mount_trailing_sidebar(body, panel, layout, 1.0);
            rune_kit::root(col().key("window").w(s.win_w).h(760.0).child(root), Vec::new())
        }

        for win_w in [1440.0_f32, 1020.0, BOTH_SIDEBARS_MIN_W, 960.0, 760.0] {
            let side_widths: &[f32] = if win_w >= BOTH_SIDEBARS_MIN_W {
                &[0.0, crate::parts::sidebar::PINNED]
            } else {
                &[0.0]
            };
            for &side_w in side_widths {
                let mut rt = Runtime::new(
                    MountState { win_w, side_w },
                    mount_view,
                    (win_w, 760.0),
                    Env { scale: 1.0, system_dark: true },
                );
                rt.frame(0.0);
                let elems = rt.elements();
                let find = |k: &str| elems.iter().find(|e| e.key.as_deref() == Some(k));

                // Never mounts overlay scrim or floating drawer elements at any width.
                assert!(find("unified-ai-scrim").is_none(), "must never mount overlay scrim at win_w={win_w}");
                assert!(find("unified-ai-overlay-layer").is_none(), "must never mount overlay layer at win_w={win_w}");
                assert!(find("unified-ai-overlay-clip").is_none(), "must never mount overlay clip at win_w={win_w}");

                let mail = find("mail-pane").expect("mail-pane must mount");
                let slot = find("unified-ai-slot").expect("unified-ai-slot must mount");
                let ask = find("unified-ai-sidebar").expect("unified-ai-sidebar must mount");
                let expected = trailing_sidebar_layout(win_w - side_w, true, UNIFIED_DEFAULT_W);

                assert!(mail.rect[2] > 0.0, "mail pane must have positive width at win_w={win_w}, side_w={side_w}");
                assert!(ask.rect[2] > 0.0, "Ask pane must have positive width at win_w={win_w}, side_w={side_w}");
                assert!((mail.rect[2] - expected.mail_w).abs() < 0.5, "mail width mismatch at win_w={win_w}, side_w={side_w}: got {} expected {}", mail.rect[2], expected.mail_w);
                assert!((slot.rect[2] - expected.sidebar_w).abs() < 0.5, "slot width mismatch at win_w={win_w}, side_w={side_w}");
                assert!((ask.rect[2] - expected.sidebar_w).abs() < 0.5, "Ask width mismatch at win_w={win_w}, side_w={side_w}");
                // Side-by-side, zero overlap: mail right edge meets Ask left edge cleanly.
                let mail_right = mail.rect[0] + mail.rect[2];
                assert!(
                    (mail_right - slot.rect[0]).abs() < 0.5,
                    "mail right ({mail_right}) must meet docked Ask left ({}) cleanly at win_w={win_w}, side_w={side_w}",
                    slot.rect[0]
                );
                assert!(
                    (slot.rect[0] + slot.rect[2] - win_w).abs() < 0.5,
                    "docked Ask must flush-align to right window edge at win_w={win_w}"
                );
            }
        }
    }

    #[test]
    fn toggling_ask_sidebar_never_remounts_or_reanimates_top_bar_tabs() {
        use rune::{Color, Env, Runtime, el, row};

        struct AskToggleState {
            win_w: f32,
            open: bool,
            slide_t: f32,
        }

        fn test_view(s: &AskToggleState, cx: &mut Cx<AskToggleState>) -> El {
            let _ = cx;
            theme::frame::set_window_width(s.win_w);
            theme::frame::set_touch(false);
            let visible = s.open || s.slide_t > 0.001;
            let avail_w = (s.win_w - crate::parts::sidebar::PINNED).max(0.0);
            let layout = trailing_sidebar_layout(avail_w, visible, UNIFIED_DEFAULT_W);
            let shown_ask = if layout.docked { (layout.sidebar_w * s.slide_t).round() } else { 0.0 };
            let mail_w = (avail_w - shown_ask).max(0.0);
            theme::frame::set_width((mail_w - 2.0 * theme::depth::outer_gutter()).max(0.0));
            assert!(!theme::frame::phone(), "desktop window {}pt must never flip into phone mode when Ask docks", s.win_w);
            assert!(!theme::frame::touch(), "desktop window {}pt must never flip into touch mode when Ask docks", s.win_w);

            let tabs = row()
                .key("list-tabs")
                .h(32.0)
                .gap(8.0)
                .child(el().key("tab-needs-you").w(96.0).h(32.0).fill(Color::WHITE))
                .child(el().key("tab-updates").w(82.0).h(32.0).fill(Color::WHITE));
            let band = row()
                .key("list-bar")
                .w_full()
                .h(48.0)
                .center_y()
                .transition(rune::Transition::none())
                .child(turn::band_strip(tabs, "band-strip-home"));
            let body = row()
                .key("with-sidebar")
                .w_full()
                .h_full()
                .transition(rune::Transition::none())
                .child(col().key("sidebar-slot").w(crate::parts::sidebar::PINNED).h_full().transition(rune::Transition::none()))
                .child(
                    col()
                        .key("beside-sidebar")
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .transition(rune::Transition::none())
                        .child(band),
                );
            let panel = visible.then(|| col().key("unified-ai-sidebar").w(layout.sidebar_w).h_full().fill(Color::BLACK));
            let root = mount_trailing_sidebar(body, panel, layout, s.slide_t);
            rune_kit::root(col().key("window").w(s.win_w).h(760.0).child(root), Vec::new())
        }

        for win_w in [1440.0_f32, 1224.0, 1020.0, BOTH_SIDEBARS_MIN_W] {
            let mut rt = Runtime::new(
                AskToggleState { win_w, open: false, slide_t: 0.0 },
                test_view,
                (win_w, 760.0),
                Env { scale: 1.0, system_dark: true },
            );
            rt.frame(0.0);
            rt.frame(0.5);

            let find = |rt: &Runtime<AskToggleState>, key: &str| {
                rt.elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("missing element {key:?}"))
            };

            let rest_strip = find(&rt, "band-strip-home");
            let rest_sidebar = find(&rt, "sidebar-slot");
            assert!((rest_strip.opacity - 1.0).abs() < 1e-3, "settled strip should be opaque");
            assert!((rest_sidebar.rect[0] - 0.0).abs() < 0.01);
            assert!((rest_sidebar.rect[2] - crate::parts::sidebar::PINNED).abs() < 0.01);

            // Step through Ask open (frame 0 -> 1.0) and close (0.65 -> 0.0 -> closed).
            let steps = [
                (true, 0.0),
                (true, 0.15),
                (true, 0.5),
                (true, 1.0),
                (false, 0.65),
                (false, 0.25),
                (false, 0.0),
            ];
            for (open, slide_t) in steps {
                rt.state.open = open;
                rt.state.slide_t = slide_t;
                rt.invalidate();
                rt.frame(1.0 / 60.0);

                let strip = find(&rt, "band-strip-home");
                assert!(
                    strip.opacity >= 0.999,
                    "toggling Ask (win_w={win_w}, open={open}, slide_t={slide_t}) must never fade/re-animate top-bar tabs (opacity={})",
                    strip.opacity
                );
                assert!(
                    (strip.rect[0] - rest_strip.rect[0]).abs() < 0.01 && (strip.rect[1] - rest_strip.rect[1]).abs() < 0.01,
                    "toggling Ask (win_w={win_w}, open={open}, slide_t={slide_t}) shifted top-bar tabs from {:?} to {:?}",
                    rest_strip.rect,
                    strip.rect
                );

                let sidebar = find(&rt, "sidebar-slot");
                assert!(
                    (sidebar.rect[0] - rest_sidebar.rect[0]).abs() < 0.01 && (sidebar.rect[2] - crate::parts::sidebar::PINNED).abs() < 0.01,
                    "left sidebar shifted during Ask toggle (win_w={win_w}, open={open}, slide_t={slide_t}): {:?}",
                    sidebar.rect
                );
            }
        }
    }

    #[test]
    fn ask_search_slot_glides_compose_monotonically_without_duplicate_ask_bars() {
        let win_w = 964.0_f32;
        let sidebar_w = UNIFIED_DEFAULT_W;
        let samples = [0.0_f32, 0.15, 0.35, 0.55, 0.75, 1.0];
        let mut prev_compose_right = f32::INFINITY;
        for &t in &samples {
            let (slot_w, opacity) = split::ask_search_slot_metrics(t, true);
            let bar_right = win_w - (sidebar_w * t).round();
            let compose_right = bar_right - slot_w;
            assert!(
                compose_right <= prev_compose_right + 1.0,
                "Compose button jumped rightward at t={t}: {compose_right} > {prev_compose_right}"
            );
            prev_compose_right = compose_right;
            if t >= 0.70 {
                assert_eq!(opacity, 0.0, "top-bar Ask pill must be invisible while Ask sidebar is >=70% open (t={t})");
            }
        }
        assert_eq!(split::ask_search_slot_metrics(0.0, true), (226.0, 1.0));
        assert_eq!(split::ask_search_slot_metrics(1.0, true), (0.0, 0.0));
    }

    #[test]
    fn window_toggle_shown_continuously_when_docked_and_never_duplicates_drawer_button() {
        let mut mail = crate::parts::sidebar::tests::mail_with_full_sidebar();

        // 1. Docked mode: ONE continuous window-level toggle stays mounted across all `side` values
        //    (unless a blocking fault/onboarding screen is up).
        mail.set_sidebar_docked(true);
        assert!(window_toggle_shown(&mail, false));
        assert!(!window_toggle_shown(&mail, true));

        // 2. Drawer mode (`!docked`): `zen::lead_button` renders the drawer button in the top bar
        //    after macOS traffic lights, so no duplicate floating window toggle is needed when the
        //    band is shown.
        mail.set_sidebar_docked(false);
        zen::set_band(1.0);
        assert!(!window_toggle_shown(&mail, false));
    }

    #[test]
    fn compact_min_window_size_and_thresholds() {
        assert_eq!(crate::native::MIN_SIZE, (520.0, 520.0));
        assert_eq!(LEFT_SIDEBAR_MIN_W, 700.0);
        assert_eq!(BOTH_SIDEBARS_MIN_W, 980.0);
        // Compact floor stays at/above `theme::frame::PHONE` so desktop never misfires phone mode.
        assert!(crate::native::MIN_SIZE.0 >= theme::frame::PHONE);
    }

    #[test]
    fn resizing_across_700pt_auto_tucks_and_restores_docked_left_sidebar() {
        let mut mail = crate::parts::sidebar::tests::mail_with_full_sidebar();
        mail.set_sidebar_docked(true);
        mail.set_sidebar_pinned(true);

        // Start at 900pt: docked left sidebar is open.
        assert!(!mail.reconcile_narrow_sidebars(900.0, None));
        assert!(!mail.left_hidden_by_width());
        assert!(!mail.left_hidden_by_ask());
        assert!(mail.sidebar_pinned());
        assert!(mail.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), crate::parts::sidebar::PINNED);

        // Shrink 900pt -> 620pt: auto-tucks docked left sidebar without mutating persisted pref.
        assert!(mail.reconcile_narrow_sidebars(620.0, None));
        assert!(mail.left_hidden_by_width());
        assert!(!mail.left_hidden_by_ask());
        assert!(mail.sidebar_pinned(), "persisted sidebar_pinned must NOT be mutated");
        assert!(!mail.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), 0.0);
        assert!(window_toggle_shown(&mail, false));

        // Staying narrow (620pt -> 520pt): idempotent.
        assert!(!mail.reconcile_narrow_sidebars(520.0, None));
        assert!(mail.left_hidden_by_width());

        // Widen back 520pt -> 720pt: restores docked left sidebar cleanly.
        assert!(mail.reconcile_narrow_sidebars(720.0, None));
        assert!(!mail.left_hidden_by_width());
        assert!(!mail.left_hidden_by_ask());
        assert!(mail.sidebar_pinned());
        assert!(mail.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), crate::parts::sidebar::PINNED);

        // Exact threshold boundary: 699pt tucks, 700pt restores.
        assert!(mail.reconcile_narrow_sidebars(LEFT_SIDEBAR_MIN_W - 1.0, None));
        assert!(mail.left_hidden_by_width());
        assert!(mail.reconcile_narrow_sidebars(LEFT_SIDEBAR_MIN_W, None));
        assert!(!mail.left_hidden_by_width());

        // Frame-1 guard: before first layout (`viewport_width == 0`), narrow window width hides
        // docked sidebar immediately on Frame 1 without flashing cramped chrome.
        let mut frame1 = crate::parts::sidebar::tests::mail_with_full_sidebar();
        frame1.set_sidebar_docked(true);
        frame1.set_sidebar_pinned(true);
        theme::frame::set_window_width(520.0);
        assert!(!frame1.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&frame1), 0.0);
        theme::frame::set_window_width(1000.0);
        assert!(frame1.sidebar_effectively_pinned());
    }

    #[test]
    fn manual_collapse_stays_collapsed_when_widening_across_700pt() {
        let mut mail = crate::parts::sidebar::tests::mail_with_full_sidebar();
        mail.set_sidebar_docked(true);
        mail.set_sidebar_pinned(false);

        assert!(!mail.reconcile_narrow_sidebars(620.0, None));
        assert!(!mail.left_hidden_by_width());
        assert!(!mail.sidebar_pinned());
        assert!(!mail.sidebar_effectively_pinned());

        // Widening 620pt -> 720pt -> 1200pt must never force a manually collapsed sidebar open.
        assert!(!mail.reconcile_narrow_sidebars(720.0, None));
        assert!(!mail.sidebar_pinned());
        assert!(!mail.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), 0.0);
        assert!(!mail.reconcile_narrow_sidebars(1200.0, None));
        assert!(!mail.sidebar_pinned());
        assert!(!mail.sidebar_effectively_pinned());
    }

    #[test]
    fn handoff_across_700pt_and_980pt_while_ask_is_open() {
        use crate::mail::Event;

        // Path A: 620pt (Ask open) -> 760pt (hands off to left_hidden_by_ask) -> 1020pt (restores).
        let mut mail = crate::parts::sidebar::tests::mail_with_full_sidebar();
        mail.set_sidebar_docked(true);
        mail.set_sidebar_pinned(true);
        assert!(mail.reconcile_narrow_sidebars(620.0, None));
        assert!(mail.left_hidden_by_width());
        assert!(!mail.left_hidden_by_ask());

        let _ = mail.step(Event::OpenUnifiedSearch, 1.0);
        assert!(mail.unified_chat.open);
        assert!(mail.left_hidden_by_width());
        assert!(!mail.left_hidden_by_ask());
        assert!(mail.sidebar_pinned());

        // Widen 620pt -> 760pt while Ask stays open: seamless hand-off to `left_hidden_by_ask`.
        assert!(mail.reconcile_narrow_sidebars(760.0, None));
        assert!(!mail.left_hidden_by_width());
        assert!(mail.left_hidden_by_ask());
        assert!(!mail.sidebar_effectively_pinned());
        assert!(mail.sidebar_pinned());

        // Widen 760pt -> 1020pt while Ask stays open: docked left sidebar restores beside Ask.
        assert!(mail.reconcile_narrow_sidebars(1020.0, None));
        assert!(!mail.left_hidden_by_width());
        assert!(!mail.left_hidden_by_ask());
        assert!(mail.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), crate::parts::sidebar::PINNED);

        // Path B: 620pt (Ask open) -> 760pt (hand-off) -> close Ask at 760pt (restores left!).
        let mut mail_b = crate::parts::sidebar::tests::mail_with_full_sidebar();
        mail_b.set_sidebar_docked(true);
        mail_b.set_sidebar_pinned(true);
        assert!(mail_b.reconcile_narrow_sidebars(620.0, None));
        let _ = mail_b.step(Event::OpenUnifiedSearch, 1.0);
        assert!(mail_b.reconcile_narrow_sidebars(760.0, None));
        assert!(!mail_b.left_hidden_by_width());
        assert!(mail_b.left_hidden_by_ask());

        mail_b.unified_chat.open = false;
        assert!(mail_b.on_ask_closed(None));
        assert!(!mail_b.left_hidden_by_width());
        assert!(!mail_b.left_hidden_by_ask());
        assert!(mail_b.sidebar_pinned());
        assert!(mail_b.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail_b), crate::parts::sidebar::PINNED);

        // Path C: closing Ask while still < 700pt (520pt) keeps left tucked until widened >= 700pt.
        let mut mail_c = crate::parts::sidebar::tests::mail_with_full_sidebar();
        mail_c.set_sidebar_docked(true);
        mail_c.set_sidebar_pinned(true);
        assert!(mail_c.reconcile_narrow_sidebars(520.0, None));
        let _ = mail_c.step(Event::OpenUnifiedSearch, 1.0);
        mail_c.unified_chat.open = false;
        assert!(!mail_c.on_ask_closed(None));
        assert!(mail_c.left_hidden_by_width());
        assert!(!mail_c.sidebar_effectively_pinned());
        assert!(mail_c.reconcile_narrow_sidebars(700.0, None));
        assert!(mail_c.sidebar_effectively_pinned());
    }

    #[test]
    fn toggle_sidebar_below_700pt_opens_transient_drawer_without_mutating_prefs() {
        use crate::mail::{Event, Overlay};

        let mut mail = crate::parts::sidebar::tests::mail_with_full_sidebar();
        mail.set_sidebar_docked(true);
        mail.set_sidebar_pinned(true);
        assert!(mail.reconcile_narrow_sidebars(560.0, None));
        assert!(mail.left_hidden_by_width());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), 0.0);

        // Clicking [◧] / ToggleSidebar at 560pt opens transient slide-over drawer instead of
        // forcing a 260pt docked column, without clobbering `sidebar_docked` or `sidebar_pinned`.
        let fx = mail.step(Event::ToggleSidebar, 1.0);
        assert!(matches!(mail.overlay(), Overlay::Switcher { .. }), "ToggleSidebar < 700pt must open transient drawer");
        assert!(mail.sidebar_docked(), "persisted sidebar_docked must stay true");
        assert!(mail.sidebar_pinned(), "persisted sidebar_pinned must stay true");
        assert!(mail.left_hidden_by_width());
        assert!(!mail.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), 0.0);
        assert!(!fx.iter().any(|e| matches!(e, crate::mail::Effect::SavePanes)), "compact drawer toggle must not persist pref changes");

        // Pressing Esc / CloseOverlay dismisses the transient drawer cleanly.
        let _ = mail.step(Event::CloseOverlay, 2.0);
        assert_eq!(*mail.overlay(), Overlay::None);
        assert!(mail.sidebar_docked());
        assert!(mail.sidebar_pinned());

        // Re-opening transient drawer and then opening Ask dismisses the drawer.
        let _ = mail.step(Event::ToggleSidebar, 3.0);
        assert!(matches!(mail.overlay(), Overlay::Switcher { .. }));
        let _ = mail.step(Event::OpenUnifiedSearch, 4.0);
        assert_eq!(*mail.overlay(), Overlay::None, "opening Ask must dismiss any open compact left drawer");
        assert!(mail.unified_chat.open);
        let ask_520 = trailing_sidebar_layout(520.0, true, UNIFIED_DEFAULT_W);
        assert!(ask_520.docked);
        assert!(ask_520.covers, "no room for both at 520: Ask covers the mail");

        // Closing Ask, reopening compact drawer, and widening >= 700pt restores docked left and dismisses drawer.
        mail.unified_chat.open = false;
        let _ = mail.step(Event::ToggleSidebar, 5.0);
        assert!(matches!(mail.overlay(), Overlay::Switcher { .. }));
        assert!(mail.reconcile_narrow_sidebars(720.0, None));
        assert_eq!(*mail.overlay(), Overlay::None, "widening >= 700pt must dismiss transient drawer when docked left restores");
        assert!(mail.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), crate::parts::sidebar::PINNED);

        // Explicit Drawer preference (`sidebar_docked == false`) remains completely untouched at all widths.
        let mut drawer_pref = crate::parts::sidebar::tests::mail_with_full_sidebar();
        drawer_pref.set_sidebar_docked(false);
        assert!(!drawer_pref.reconcile_narrow_sidebars(560.0, None));
        assert!(!drawer_pref.left_hidden_by_width());
        assert!(!drawer_pref.left_hidden_by_ask());
        assert!(!drawer_pref.reconcile_narrow_sidebars(900.0, None));
        assert!(!drawer_pref.sidebar_docked());
    }

    #[test]
    fn opening_ask_narrow_auto_tucks_docked_left_and_closing_restores_without_mutating_pref() {
        use crate::mail::Event;

        for narrow_w in [720.0_f32, 760.0, 979.0] {
            let mut mail = crate::parts::sidebar::tests::mail_with_full_sidebar();
            mail.set_sidebar_docked(true);
            mail.set_sidebar_pinned(true);
            mail.set_viewport_width(narrow_w);

            assert!(mail.sidebar_pinned());
            assert!(mail.sidebar_effectively_pinned());
            assert!(!mail.left_hidden_by_ask());
            assert_eq!(crate::parts::sidebar::pinned_width(&mail), crate::parts::sidebar::PINNED);

            // Opening Ask (SearchAndCommands) at < 980pt transiently tucks the docked left sidebar.
            let _ = mail.step(Event::OpenUnifiedSearch, 1.0);
            assert!(mail.unified_chat.open);
            assert!(mail.left_hidden_by_ask(), "left sidebar must auto-tuck at {narrow_w}pt");
            assert!(mail.sidebar_pinned(), "persisted sidebar_pinned preference must NOT be clobbered");
            assert!(!mail.sidebar_effectively_pinned());
            assert_eq!(crate::parts::sidebar::pinned_width(&mail), 0.0);
            assert!(window_toggle_shown(&mail, false));

            // Closing Ask (simulating × / Esc) automatically restores the docked left sidebar.
            mail.unified_chat.open = false;
            assert!(mail.on_ask_closed(None));
            assert!(!mail.left_hidden_by_ask());
            assert!(mail.sidebar_pinned());
            assert!(mail.sidebar_effectively_pinned());
            assert_eq!(crate::parts::sidebar::pinned_width(&mail), crate::parts::sidebar::PINNED);

            // Opening and toggling closed via ToggleAiChat also tucks and restores cleanly.
            let _ = mail.step(Event::ToggleAiChat, 2.0);
            assert!(mail.unified_chat.open);
            assert!(mail.left_hidden_by_ask());
            assert!(mail.sidebar_pinned());
            let _ = mail.step(Event::ToggleAiChat, 3.0);
            assert!(!mail.unified_chat.open);
            assert!(!mail.left_hidden_by_ask());
            assert!(mail.sidebar_effectively_pinned());
        }

        // If the user already collapsed the left sidebar manually (`sidebar_pinned == false`),
        // opening & closing Ask at < 980pt must leave it collapsed.
        let mut collapsed = crate::parts::sidebar::tests::mail_with_full_sidebar();
        collapsed.set_sidebar_docked(true);
        collapsed.set_sidebar_pinned(false);
        collapsed.set_viewport_width(760.0);
        let _ = collapsed.step(Event::OpenUnifiedSearch, 1.0);
        assert!(collapsed.unified_chat.open);
        assert!(!collapsed.left_hidden_by_ask());
        assert!(!collapsed.sidebar_pinned());
        collapsed.unified_chat.open = false;
        assert!(!collapsed.on_ask_closed(None));
        assert!(!collapsed.sidebar_pinned());
        assert!(!collapsed.sidebar_effectively_pinned());

        // Drawer mode (`sidebar_docked == false`) is completely unaffected by narrow mutual exclusion.
        let mut drawer = crate::parts::sidebar::tests::mail_with_full_sidebar();
        drawer.set_sidebar_docked(false);
        drawer.set_sidebar_pinned(true);
        drawer.set_viewport_width(720.0);
        let _ = drawer.step(Event::OpenUnifiedSearch, 1.0);
        assert!(drawer.unified_chat.open);
        assert!(!drawer.left_hidden_by_ask(), "Drawer mode must not set left_hidden_by_ask");
        assert!(!drawer.reconcile_narrow_sidebars(720.0, None));
        assert!(!drawer.left_hidden_by_ask());
    }

    #[test]
    fn resizing_across_980pt_tucks_and_restores_docked_left_sidebar() {
        use crate::mail::Event;

        let mut mail = crate::parts::sidebar::tests::mail_with_full_sidebar();
        mail.set_sidebar_docked(true);
        mail.set_sidebar_pinned(true);

        // Start wide (1200pt) with both docked left sidebar & Ask open.
        assert!(!mail.reconcile_narrow_sidebars(1200.0, None));
        let _ = mail.step(Event::OpenUnifiedSearch, 1.0);
        assert!(mail.unified_chat.open);
        assert!(!mail.left_hidden_by_ask());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), crate::parts::sidebar::PINNED);

        // Narrow 1200pt -> 760pt: auto-tucks left sidebar without mutating persisted preference.
        assert!(mail.reconcile_narrow_sidebars(760.0, None));
        assert!(mail.left_hidden_by_ask());
        assert!(mail.sidebar_pinned());
        assert!(!mail.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), 0.0);
        let narrow_layout = trailing_sidebar_layout(760.0, true, UNIFIED_DEFAULT_W);
        assert_eq!((narrow_layout.mail_w, narrow_layout.sidebar_w), (418.0, 342.0));
        assert!(!split::fits(narrow_layout.mail_w));

        // Staying narrow (760pt -> 720pt): idempotent, no redundant state flip.
        assert!(!mail.reconcile_narrow_sidebars(720.0, None));
        assert!(mail.left_hidden_by_ask());

        // Widen back 720pt -> 1020pt while Ask is still open: auto-restores docked left sidebar.
        assert!(mail.reconcile_narrow_sidebars(1020.0, None));
        assert!(!mail.left_hidden_by_ask());
        assert!(mail.sidebar_pinned());
        assert!(mail.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), crate::parts::sidebar::PINNED);
        let wide_layout = trailing_sidebar_layout(1020.0 - crate::parts::sidebar::PINNED, true, UNIFIED_DEFAULT_W);
        assert_eq!((wide_layout.mail_w, wide_layout.sidebar_w), (418.0, 342.0));

        // Exact threshold check: 979pt tucks, 980pt restores.
        assert!(mail.reconcile_narrow_sidebars(BOTH_SIDEBARS_MIN_W - 1.0, None));
        assert!(mail.left_hidden_by_ask());
        assert!(mail.reconcile_narrow_sidebars(BOTH_SIDEBARS_MIN_W, None));
        assert!(!mail.left_hidden_by_ask());
    }

    #[test]
    fn explicitly_opening_left_sidebar_while_ask_open_narrow_closes_ask() {
        use crate::mail::Event;

        // Case A: left sidebar was auto-tucked by Ask at 760pt (`sidebar_pinned == true`, `left_hidden_by_ask == true`).
        let mut mail = crate::parts::sidebar::tests::mail_with_full_sidebar();
        mail.set_sidebar_docked(true);
        mail.set_sidebar_pinned(true);
        mail.set_viewport_width(760.0);
        let _ = mail.step(Event::OpenUnifiedSearch, 1.0);
        assert!(mail.unified_chat.open);
        assert!(mail.left_hidden_by_ask());
        assert!(!mail.sidebar_effectively_pinned());

        // User explicitly clicks Show Sidebar (`ToggleSidebar`): closes Ask and shows left sidebar immediately.
        let _ = mail.step(Event::ToggleSidebar, 2.0);
        assert!(!mail.unified_chat.open, "Ask must close when explicitly opening left sidebar at < 980pt");
        assert!(!mail.left_hidden_by_ask());
        assert!(mail.sidebar_pinned());
        assert!(mail.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&mail), crate::parts::sidebar::PINNED);

        // Case B: left sidebar was manually collapsed (`sidebar_pinned == false`), then Ask opened at 720pt.
        let mut manual = crate::parts::sidebar::tests::mail_with_full_sidebar();
        manual.set_sidebar_docked(true);
        manual.set_sidebar_pinned(false);
        manual.set_viewport_width(720.0);
        let _ = manual.step(Event::OpenUnifiedSearch, 1.0);
        assert!(manual.unified_chat.open);
        assert!(!manual.left_hidden_by_ask());

        // User explicitly opens left sidebar: closes Ask and pins left sidebar open.
        let _ = manual.step(Event::ToggleSidebar, 2.0);
        assert!(!manual.unified_chat.open);
        assert!(!manual.left_hidden_by_ask());
        assert!(manual.sidebar_pinned());
        assert!(manual.sidebar_effectively_pinned());
        assert_eq!(crate::parts::sidebar::pinned_width(&manual), crate::parts::sidebar::PINNED);
    }

    #[test]
    fn at_or_above_980pt_both_sidebars_operate_independently() {
        use crate::mail::Event;

        for wide_w in [BOTH_SIDEBARS_MIN_W, 1020.0_f32, 1440.0, 1600.0] {
            let mut mail = crate::parts::sidebar::tests::mail_with_full_sidebar();
            mail.set_sidebar_docked(true);
            mail.set_sidebar_pinned(true);
            assert!(!mail.reconcile_narrow_sidebars(wide_w, None));

            // Opening Ask at >= 980pt leaves the docked left sidebar open.
            let _ = mail.step(Event::OpenUnifiedSearch, 1.0);
            assert!(mail.unified_chat.open);
            assert!(!mail.left_hidden_by_ask(), "left sidebar must stay open at {wide_w}pt");
            assert!(mail.sidebar_effectively_pinned());
            assert_eq!(crate::parts::sidebar::pinned_width(&mail), crate::parts::sidebar::PINNED);

            // Closing & reopening the left sidebar via ToggleSidebar leaves Ask open.
            let _ = mail.step(Event::ToggleSidebar, 2.0);
            assert!(!mail.sidebar_pinned());
            assert!(mail.unified_chat.open, "toggling left sidebar off at {wide_w}pt must leave Ask open");
            let _ = mail.step(Event::ToggleSidebar, 3.0);
            assert!(mail.sidebar_pinned());
            assert!(mail.unified_chat.open, "toggling left sidebar on at {wide_w}pt must leave Ask open");
            assert!(!mail.left_hidden_by_ask());

            // Split View auto-fallback check with both sidebars open.
            let layout = trailing_sidebar_layout(wide_w - crate::parts::sidebar::PINNED, true, UNIFIED_DEFAULT_W);
            assert!(layout.docked);
            if wide_w >= 1600.0 {
                assert!(split::fits(layout.mail_w), "Split view fits at {wide_w}pt with both sidebars");
            } else {
                assert!(!split::fits(layout.mail_w), "Split view auto-folds to Zen at {wide_w}pt with both sidebars");
            }
        }
    }

    #[test]
    fn sidebar_slide_keeps_single_toggle_and_monotonic_tabs_without_overlap_or_remount() {
        use inbox_core::Theme;
        use rune::{Color, Env, Runtime, el, row};

        struct SlideState {
            base: Theme,
            win_w: f32,
            lights: f32,
            side: f32,
            docked: bool,
        }

        fn slide_view(s: &SlideState, cx: &mut Cx<SlideState>) -> El {
            let _ = cx;
            theme::set(theme::Look {
                dark: true,
                theme: theme::ThemeRef::built_in(s.base),
                accent: s.base.accent(),
                contrast: false,
                dates: (0, 0),
            });
            theme::frame::set_safe([0.0; 4]);
            theme::frame::set_touch(false);
            theme::frame::set_window_width(s.win_w);
            let avail_w = (s.win_w - s.side).max(0.0);
            let gutter = theme::depth::outer_gutter();
            let tray_w = (avail_w - 2.0 * gutter).max(0.0);
            theme::frame::set_width(tray_w);

            let (head, top) = zen::head(820.0);
            let chrome = Chrome {
                lights: s.lights,
                trailing: 0.0,
                width: avail_w,
                height: 820.0,
                side: s.side,
            };
            let lead = if s.docked {
                zen::docked_toggle_lead(chrome)
            } else {
                (gutter + (theme::frame::dot_x() - theme::frame::target() / 2.0))
                    .max(if top < 20.0 { zen::window_lights_x(s.lights) } else { 0.0 })
            };

            let tabs_list = row()
                .key("list-tabs")
                .h(theme::frame::target())
                .gap(6.0)
                .center_y()
                .transition(rune::Transition::none())
                .instant_changes()
                .child(el().key("list-split-needs_you").w(96.0).h(theme::frame::target()).fill(Color::WHITE))
                .child(el().key("list-split-updates").w(76.0).h(theme::frame::target()).fill(Color::WHITE))
                .child(el().key("list-split-new_people").w(94.0).h(theme::frame::target()).fill(Color::WHITE))
                .child(el().key("list-split-waiting_on").w(86.0).h(theme::frame::target()).fill(Color::WHITE))
                .child(el().key("list-split-signins").w(72.0).h(theme::frame::target()).fill(Color::WHITE));
            let tabs_scroll = row()
                .key("tabs")
                .min_w(0.0)
                .shrink()
                .scroll_x()
                .scroll_edge_fade(16.0)
                .transition(rune::Transition::none())
                .instant_changes()
                .child(tabs_list);
            let strip = turn::band_strip(tabs_scroll, "band-strip-home");
            let strip = if !s.docked { strip.ml(zen::TOGGLE_TAB_GAP) } else { strip };
            let drawer_btn = (!s.docked).then(|| {
                el().key(zen::FOLDERS_KEY)
                    .size(theme::frame::target(), theme::frame::target())
                    .fill(Color::WHITE)
            });
            let band_start = row()
                .key("band-start")
                .grow(1.0)
                .h_full()
                .min_w(0.0)
                .mr(12.0)
                .shrink()
                .center_y()
                .clip_rounded(0.0)
                .transition(rune::Transition::none())
                .instant_changes()
                .children(drawer_btn)
                .child(strip);
            let search_w = dock::band_search_wide(avail_w);
            let band_end = row()
                .key("band-end")
                .h(theme::frame::target())
                .center_y()
                .justify_end()
                .transition(rune::Transition::none())
                .instant_changes()
                .child(el().key("band-compose").size(theme::frame::target(), theme::frame::target()).fill(Color::WHITE))
                .child(
                    row()
                        .key("band-search-slot")
                        .w(search_w + 6.0)
                        .h(theme::frame::target())
                        .center_y()
                        .transition(rune::Transition::none())
                        .instant_changes()
                        .child(el().key("band-search").w(search_w).h(theme::frame::target()).ml(6.0).fill(Color::WHITE)),
                );
            let list_bar = row()
                .key("list-bar")
                .transition(rune::Transition::none())
                .instant_changes()
                .w_full()
                .h(head)
                .pt(top)
                .pl(zen::tabs_band_pl(chrome, s.docked))
                .pr(if theme::depth::flush_canvas() { theme::depth::TRAY } else { 0.0 })
                .center_y()
                .child(band_start)
                .child(band_end);
            let mail_pane = row()
                .key("split")
                .w_full()
                .h_full()
                .px(gutter)
                .transition(rune::Transition::none())
                .instant_changes()
                .child(
                    el().key("main")
                        .w(tray_w)
                        .h_full()
                        .min_w(0.0)
                        .transition(rune::Transition::none())
                        .instant_changes()
                        .child(list_bar.absolute(0.0, 0.0)),
                );
            let body = if s.docked {
                let nav_head = row()
                    .key("nav-pinned-head")
                    .w_full()
                    .h(head)
                    .pl(lead)
                    .pr(crate::parts::sidebar::pinned_toggle_inset())
                    .center_y()
                    .child(el().key("nav-pinned-head-spacer").grow(1.0).min_w(0.0));
                let pinned_el = col()
                    .key("nav-pinned")
                    .transition(rune::Transition::none())
                    .instant_changes()
                    .w(crate::parts::sidebar::PINNED)
                    .h_full()
                    .child(nav_head)
                    .ml(s.side - crate::parts::sidebar::PINNED);
                let slot = col()
                    .key("sidebar-slot")
                    .w(s.side)
                    .h_full()
                    .min_w(0.0)
                    .clip_rounded(0.0)
                    .transition(rune::Transition::none())
                    .instant_changes()
                    .children((s.side > 0.0).then_some(pinned_el));
                row()
                    .key("with-sidebar")
                    .w_full()
                    .h_full()
                    .transition(rune::Transition::none())
                    .instant_changes()
                    .child(slot)
                    .child(
                        col()
                            .key("beside-sidebar")
                            .grow(1.0)
                            .min_w(0.0)
                            .h_full()
                            .transition(rune::Transition::none())
                            .instant_changes()
                            .child(mail_pane),
                    )
            } else {
                mail_pane
            };
            let toggle = s.docked.then(|| {
                let toggle_x = zen::docked_toggle_x(s.side, lead);
                el().key(zen::FOLDERS_KEY)
                    .size(theme::frame::target(), theme::frame::target())
                    .fill(Color::WHITE)
                    .transition(rune::Transition::none())
                    .instant_changes()
                    .absolute(toggle_x, top + (head - top - theme::frame::target()) / 2.0)
                    .paint_order(3)
            });
            rune_kit::root(
                col()
                    .key("window")
                    .w(s.win_w)
                    .h(820.0)
                    .child(body)
                    .children(toggle),
                Vec::new(),
            )
        }

        let samples: [f32; 8] = [0.0, 40.0, 80.0, 120.0, 160.0, 200.0, 240.0, crate::parts::sidebar::PINNED];

        for base in [Theme::T3Code, Theme::OpenCode] {
            for lights in [78.0_f32, 0.0] {
                for win_w in [1280.0_f32, 700.0] {
                    let mut rt = Runtime::new(
                        SlideState { base, win_w, lights, side: 0.0, docked: true },
                        slide_view,
                        (win_w, 820.0),
                        Env { scale: 1.0, system_dark: true },
                    );
                    rt.frame(0.0);
                    rt.frame(0.5);

                    let expected_inset = if base == Theme::T3Code { 14.0 } else { 6.0 };
                    let expected_open_pl = if base == Theme::T3Code { theme::depth::TRAY } else { 0.0 };
                    let expected_gutter = if base == Theme::T3Code { 0.0 } else { theme::depth::GUTTER };
                    let min_toggle_x = if lights > 0.0 {
                        lights + 10.0
                    } else {
                        expected_gutter + crate::parts::sidebar::TOGGLE_LEAD
                    };

                    // Sweep 1: Opening 0 -> 260
                    let mut prev_toggle_x = f32::NEG_INFINITY;
                    let mut prev_tabs_x = f32::NEG_INFINITY;
                    let mut open_coords = Vec::new();
                    for &side in &samples {
                        rt.state.side = side;
                        rt.invalidate();
                        rt.frame(1.0 / 60.0);

                        let elems = rt.elements();
                        let toggles: Vec<_> = elems.iter().filter(|e| e.key.as_deref() == Some(zen::FOLDERS_KEY)).collect();
                        assert_eq!(
                            toggles.len(),
                            1,
                            "must have exactly ONE open-folders toggle at side={side} ({:?}, lights={lights}, win_w={win_w})",
                            base
                        );
                        let toggle = toggles[0];
                        let toggle_x = toggle.rect[0];
                        let toggle_right = toggle.rect[0] + toggle.rect[2];

                        // Toggle never overlaps macOS traffic lights and is monotonically non-decreasing.
                        assert!(
                            toggle_x >= min_toggle_x - 0.01,
                            "toggle overlapped traffic lights at side={side}: x={toggle_x} < {min_toggle_x} ({:?})",
                            base
                        );
                        assert!(
                            toggle_x >= prev_toggle_x - 0.01,
                            "toggle jumped backwards while opening at side={side}: {toggle_x} < {prev_toggle_x} ({:?})",
                            base
                        );
                        assert!(
                            toggle.opacity >= 0.999,
                            "toggle must stay opaque without remount fade at side={side} (opacity={})",
                            toggle.opacity
                        );

                        // Every Home tab stays mounted and opaque (zero unmount/remount across slide).
                        let strip = elems.iter().find(|e| e.key.as_deref() == Some("band-strip-home")).expect("band-strip-home must stay mounted");
                        assert!(strip.opacity >= 0.999, "band-strip-home faded/remounted at side={side} (opacity={})", strip.opacity);
                        for tab_key in ["list-split-needs_you", "list-split-updates", "list-split-new_people", "list-split-waiting_on", "list-split-signins"] {
                            let tab = elems.iter().find(|e| e.key.as_deref() == Some(tab_key))
                                .unwrap_or_else(|| panic!("tab {tab_key} unmounted at side={side} ({:?})", base));
                            assert!(tab.opacity >= 0.999, "tab {tab_key} faded at side={side} (opacity={})", tab.opacity);
                        }

                        let needs_you = elems.iter().find(|e| e.key.as_deref() == Some("list-split-needs_you")).unwrap();
                        let tabs_x = needs_you.rect[0];

                        // Needs you tab is strictly non-decreasing, never overlaps toggle, never dips under traffic lights.
                        assert!(
                            tabs_x >= prev_tabs_x - 0.01,
                            "Needs you tab jumped backwards while opening at side={side}: {tabs_x} < {prev_tabs_x} ({:?}, lights={lights})",
                            base
                        );
                        assert!(
                            tabs_x >= toggle_right + zen::TOGGLE_TAB_GAP - 0.01,
                            "Needs you tab ({tabs_x}) overlapped or crowded toggle right ({toggle_right}) at side={side} ({:?}, lights={lights})",
                            base
                        );
                        assert!(
                            tabs_x >= side + expected_gutter + expected_open_pl - 0.01,
                            "Needs you tab ({tabs_x}) clipped left of mail pane inset ({}) at side={side} ({:?})",
                            side + expected_gutter + expected_open_pl,
                            base
                        );

                        prev_toggle_x = toggle_x;
                        prev_tabs_x = tabs_x;
                        open_coords.push((side, toggle_x, tabs_x));
                    }

                    // Resting endpoints at side=0 and side=260.
                    let (_, t0, x0) = open_coords[0];
                    let (_, t260, x260) = *open_coords.last().unwrap();
                    assert!((t0 - min_toggle_x).abs() < 0.01, "closed toggle x mismatch ({:?}): {t0} vs {min_toggle_x}", base);
                    assert!(
                        (x0 - (min_toggle_x + 32.0 + zen::TOGGLE_TAB_GAP)).abs() < 0.01,
                        "closed Needs you x mismatch ({:?}): {x0} vs {}",
                        base,
                        min_toggle_x + 32.0 + zen::TOGGLE_TAB_GAP
                    );
                    assert!(
                        ((t260 + 32.0) - (crate::parts::sidebar::PINNED - expected_inset)).abs() < 0.01,
                        "open toggle right edge mismatch ({:?}): {} vs {}",
                        base,
                        t260 + 32.0,
                        crate::parts::sidebar::PINNED - expected_inset
                    );
                    assert!(
                        (x260 - (crate::parts::sidebar::PINNED + expected_gutter + expected_open_pl)).abs() < 0.01,
                        "open Needs you x mismatch ({:?}): {x260} vs {}",
                        base,
                        crate::parts::sidebar::PINNED + expected_gutter + expected_open_pl
                    );

                    // Sweep 2: Closing 260 -> 0 (exact reverse trajectory, zero rightward kick!)
                    let mut prev_close_toggle = f32::INFINITY;
                    let mut prev_close_tabs = f32::INFINITY;
                    for &(side, expected_t, expected_x) in open_coords.iter().rev() {
                        rt.state.side = side;
                        rt.invalidate();
                        rt.frame(1.0 / 60.0);

                        let elems = rt.elements();
                        let toggles: Vec<_> = elems.iter().filter(|e| e.key.as_deref() == Some(zen::FOLDERS_KEY)).collect();
                        assert_eq!(toggles.len(), 1, "must keep exactly ONE toggle while closing at side={side}");
                        let toggle_x = toggles[0].rect[0];
                        let needs_you = elems.iter().find(|e| e.key.as_deref() == Some("list-split-needs_you")).unwrap();
                        let tabs_x = needs_you.rect[0];

                        assert!(
                            toggle_x <= prev_close_toggle + 0.01,
                            "toggle kicked rightward while closing at side={side}: {toggle_x} > {prev_close_toggle}"
                        );
                        assert!(
                            tabs_x <= prev_close_tabs + 0.01,
                            "Needs you tab kicked rightward while closing at side={side}: {tabs_x} > {prev_close_tabs}"
                        );
                        assert!(
                            (toggle_x - expected_t).abs() < 0.01 && (tabs_x - expected_x).abs() < 0.01,
                            "closing path diverged from opening path at side={side} ({:?}): got ({toggle_x}, {tabs_x}), expected ({expected_t}, {expected_x})",
                            base
                        );
                        prev_close_toggle = toggle_x;
                        prev_close_tabs = tabs_x;
                    }
                }
            }

            // Drawer mode (`docked == false`) + compact 520pt window check:
            // exactly one toggle beside traffic lights, Needs you cleanly spaced right beside it.
            for (docked, win_w) in [(false, 1280.0_f32), (true, 520.0_f32)] {
                let mut rt = Runtime::new(
                    SlideState { base, win_w, lights: 78.0, side: 0.0, docked },
                    slide_view,
                    (win_w, 820.0),
                    Env { scale: 1.0, system_dark: true },
                );
                rt.frame(0.0);
                rt.frame(0.5);
                let elems = rt.elements();
                let toggles: Vec<_> = elems.iter().filter(|e| e.key.as_deref() == Some(zen::FOLDERS_KEY)).collect();
                assert_eq!(toggles.len(), 1, "expected 1 toggle for docked={docked}, win_w={win_w}, base={:?}", base);
                let toggle = toggles[0];
                let needs_you = elems.iter().find(|e| e.key.as_deref() == Some("list-split-needs_you")).unwrap();
                assert!((toggle.rect[0] - 88.0).abs() < 0.5, "toggle x should sit beside traffic lights at 88pt, got {}", toggle.rect[0]);
                assert!(
                    (needs_you.rect[0] - (toggle.rect[0] + toggle.rect[2] + zen::TOGGLE_TAB_GAP)).abs() < 0.5,
                    "Needs you should sit 6pt past toggle (got {} vs {})",
                    needs_you.rect[0],
                    toggle.rect[0] + toggle.rect[2] + zen::TOGGLE_TAB_GAP
                );
            }
        }

        theme::set(theme::Look::default());
    }
}
