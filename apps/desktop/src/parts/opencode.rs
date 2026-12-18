//! Settings › AI › OpenCode: the OpenCode server option (embedded inside `Section::Ai` when
//! `AiProviderId::OpenCode` is chosen), in the Accounts pattern (a name, one action), with the
//! sentence that says what goes to it and, connected, the model new mail is sorted with as one
//! menu. Off until Connect; another server's address and password are typed here when this Mac's
//! OpenCode isn't running.

use rune::{Anim, El, Tx, col, el, icon, row, text};
use rune_kit::Kit;

use super::settings::setting;
use crate::host::Host;
use crate::icons;
use crate::mail::{Event, Mail};
use crate::theme::Craft as _;
use crate::theme::{self, ty};
use crate::words as w;

/// A quiet text button (strong fills it), as the sheet's own.
fn button<S: Host>(
    k: &Kit,
    key: &str,
    label: &str,
    strong: bool,
    enabled: bool,
    event: Event,
) -> El {
    let i = theme::ink(k.dark);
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
        .hover_motion(Anim::INSTANT, Anim::INSTANT)
        .cursor(rune::Cursor::Pointer)
        .child(
            text(label.to_owned())
                .font(if strong || !enabled {
                    ty::UI_MEDIUM
                } else {
                    ty::UI
                })
                .color(i.text)
                .a11y_hidden(),
        );
    if strong {
        b = b.craft_key(k.dark);
    }
    if !enabled {
        return b.disabled(true).layer_opacity(0.5);
    }
    k.interactive(b)
        .on_press_tx(move |s: &mut S, tx: &mut Tx| s.send(event.clone(), tx))
}

/// The model new mail is sorted with, on a menu of the ones the server offers (named, the one in
/// use checked); its name alone where there's no other to choose.
fn models<S: Host>(k: &Kit, status: &inbox_api::OpenCode, model: &str) -> El {
    let i = theme::ink(k.dark);
    if status.models.len() < 2 {
        return text(model.to_owned()).key("opencode-model").font(ty::UI).color(i.text).truncate();
    }
    let current = status.model.as_ref().map(|m| (m.provider.clone(), m.id.clone()));
    let items: Vec<(String, String, String, bool)> = status.models.iter().map(|m| (m.provider.clone(), m.id.clone(), m.name.clone(), current.as_ref() == Some(&(m.provider.clone(), m.id.clone())))).collect();
    let b = row()
        .key("opencode-model")
        .role("button")
        .label(w::opencode_sorting(model))
        .w(220.0)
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
        .child(text(model.to_owned()).font(ty::CONTROL).color(i.text).truncate().shrink().min_w(0.0).a11y_hidden())
        .child(rune::icon(&crate::icons::CHEVRON_DOWN, 12.0).color(i.muted).a11y_hidden())
        .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
            use rune::{PopupItem, PopupMenu};
            let mut menu = PopupMenu::new();
            for (n, (_, _, name, on)) in items.iter().enumerate() {
                menu = menu.item(PopupItem::new(n.to_string(), name.as_str()).checked(*on));
            }
            let items = items.clone();
            tx.popup_menu(menu, "opencode-model", move |s: &mut S, picked, tx| {
                if let Some((provider, id, _, _)) = picked.and_then(|p| p.parse::<usize>().ok()).and_then(|n| items.get(n)) {
                    s.send(Event::OpenCodeModel { provider: provider.clone(), id: id.clone() }, tx);
                }
            });
        });
    k.interactive(b)
}

/// A field in the box Settings' own fields have (a signature's, the add account form's), so it
/// reads as something to type in even when it is empty.
fn boxed(k: &Kit, input: El) -> El {
    let i = theme::ink(k.dark);
    col()
        .grow(1.0)
        .min_w(140.0)
        .h(32.0)
        .px(10.0)
        .justify_center()
        .radius(8.0)
        .border(1.0, i.edge)
        .fill(i.page)
        .child(input)
}

/// One quiet line under the row: what is sent, or how it stands; a problem in the danger red.
fn note(k: &Kit, key: &str, words: String, problem: bool) -> El {
    let i = theme::ink(k.dark);
    let mut line = text(words)
        .font(ty::META)
        .color(if problem { k.c.danger.fg } else { i.muted })
        .wrap()
        .shrink();
    if problem {
        // Read as it appears: what to fix, not a passing status.
        line = line.role("alert");
    }
    row()
        .key(key.to_owned())
        .w_full()
        .min_h(22.0)
        .px(20.0)
        .pb(6.0)
        .child(line)
}

/// Three compact visual tiles summarizing what OpenCode powers without a wall of text.
fn capabilities(k: &Kit, connected: bool) -> El {
    let i = theme::ink(k.dark);
    let icon_color = if connected { i.accent } else { i.muted };
    let items: [(&rune::Icon, &str, &str); 3] = [
        (&icons::TRAY, "Smart sorting", "Important vs Other"),
        (&icons::COMPOSE, "Draft replies", "Write in composer"),
        (&icons::SLIDERS, "Natural rules", "Plain-English filters"),
    ];
    let mut strip = row()
        .key("opencode-capabilities")
        .w_full()
        .px(20.0)
        .pt(2.0)
        .pb(10.0)
        .gap(8.0)
        .flex_wrap();
    for (glyph, title, detail) in items {
        let tile = col()
            .grow(1.0)
            .shrink()
            .min_w(140.0)
            .px(12.0)
            .py(10.0)
            .gap(4.0)
            .radius(10.0)
            .fill(i.page)
            .border(1.0, i.rule)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(icon(glyph, 13.5).color(icon_color).a11y_hidden())
                    .child(text(title).font(ty::UI_MEDIUM).color(i.text).truncate().shrink().min_w(0.0)),
            )
            .child(text(detail).font(ty::META).color(i.muted).truncate().w_full());
        strip = strip.child(tile);
    }
    strip
}

pub fn section<S: Host>(k: &Kit, mail: &Mail) -> El {
    let i = theme::ink(k.dark);
    let state = mail.opencode();
    let status = state.status.clone().unwrap_or(inbox_api::OpenCode {
        on: false,
        model: None,
        models: Vec::new(),
        address: None,
        absent: false,
        problem: None,
        resumes_at_ms: None,
    });
    let model = status
        .model
        .as_ref()
        .map_or_else(String::new, |m| m.name.clone());
    let action = if status.on {
        Some(button::<S>(
            k,
            "opencode-disconnect",
            "Disconnect",
            false,
            !state.busy,
            Event::OpenCodeDisconnect,
        ))
    } else if state.remote {
        // The form below has the only one: Connect, to that server.
        None
    } else {
        Some(button::<S>(
            k,
            "opencode-connect",
            "Connect",
            true,
            !state.busy,
            Event::OpenCodeConnect,
        ))
    };
    // Header: OpenCode mark, status, and Connect/Disconnect action.
    let status_dot = el()
        .size(6.0, 6.0)
        .radius(3.0)
        .fill(if status.on { i.accent } else { i.faint })
        .a11y_hidden();
    let status_line = match (status.on, status.address.as_deref()) {
        (true, Some(a)) => w::fill("Connected to {server}", &[("server", a)]),
        (true, None) => "Optional AI engine · Connected".to_owned(),
        (false, _) => "Optional AI engine · Not connected".to_owned(),
    };
    let mut c = col().key("opencode-section").w_full().gap(2.0).child(
        row()
            .key("opencode-row")
            .w_full()
            .min_h(56.0)
            .px(20.0)
            .py(10.0)
            .gap(12.0)
            .center_y()
            .justify_between()
            .child(super::mark::agent_mark(k, crate::agents::OPENCODE_ID, w::OPENCODE, 30.0).a11y_hidden())
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        row()
                            .gap(7.0)
                            .center_y()
                            .child(text(w::OPENCODE).font(ty::CONTROL).color(i.text))
                            .child(status_dot),
                    )
                    .child(
                        text(status_line)
                            .key("opencode-state-line")
                            .font(ty::META)
                            .color(i.muted)
                            .truncate(),
                    ),
            )
            .children(action),
    );
    // Compact visual overview of what OpenCode enables.
    c = c.child(capabilities(k, status.on));
    // What leaves this Mac while it's connected, in one sentence, on or off.
    c = c.child(note(k, "opencode-sends", w::OPENCODE_GOES.to_owned(), false));
    if status.on {
        // The free tier's end, while it waits for it.
        let now = mail.clock().now_ms;
        if let Some(until) = status.resumes_at_ms.filter(|t| *t > now) {
            c = c.child(note(k, "opencode-state", w::opencode_limit(&mail.clock().time(until)), false));
        }
        // Its registration or its answers are gone: said while it is on too, since nothing is
        // being sorted then.
        if status.absent {
            c = c.child(note(k, "opencode-absent", w::OPENCODE_NOT_RUNNING.to_owned(), false));
        }
        // The model new mail is sorted with, as one menu of the server's models.
        if !model.is_empty() {
            c = c.child(setting(k, "opencode-model-row", w::OPENCODE_SORTS_WITH, models::<S>(k, &status, &model)));
        }
        return c;
    }
    // Off: why this Mac's own server isn't the way, or what it said when it was asked.
    if status.absent {
        c = c.child(note(
            k,
            "opencode-absent",
            w::OPENCODE_NOT_RUNNING.to_owned(),
            false,
        ));
    }
    if let Some(problem) = status.problem {
        c = c.child(note(
            k,
            "opencode-problem",
            w::opencode_problem(problem).to_owned(),
            true,
        ));
    }
    if !state.remote {
        return c.child(
            row().key("opencode-other").w_full().px(20.0).pb(8.0).child(
                button::<S>(
                    k,
                    "opencode-other-button",
                    w::OPENCODE_OTHER,
                    false,
                    !state.busy,
                    Event::OpenCodeRemote,
                )
                // Its words line up with the sentence above it, not its button's box.
                .ml(-12.0),
            ),
        );
    }
    // Another server: its address and password, then Connect.
    let address = rune::text_input(&state.address, ty::ROW)
        .key("opencode-address")
        .single_line()
        .w_full()
        .color(i.text)
        .caret(i.text, k.selection())
        .label("Address")
        .on_edit(|s: &mut S| &mut s.opencode_edit().address);
    let password = rune::text_input(&state.password, ty::ROW)
        .key("opencode-password")
        .single_line()
        .secure()
        .w_full()
        .color(i.text)
        .caret(i.text, k.selection())
        .label("Password")
        .on_edit(|s: &mut S| &mut s.opencode_edit().password);
    c.child(setting(
        k,
        "opencode-address-row",
        "Address",
        boxed(k, address),
    ))
    .child(setting(
        k,
        "opencode-password-row",
        "Password",
        boxed(k, password),
    ))
    .child(setting(
        k,
        "opencode-connect-row",
        "",
        button::<S>(
            k,
            "opencode-connect-to",
            "Connect",
            true,
            !state.busy,
            Event::OpenCodeConnect,
        ),
    ))
}
