//! Settings › AI › Provider, the row OpenCode adds to the card the other providers use: how this
//! Mac's OpenCode stands and the one next step (get it, start it, connect), in place of their API
//! key. Its models are picked where theirs are. Another server's address and password are typed
//! here when it isn't this Mac's.

use rune::{Anim, El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::host::Host;
use crate::mail::{Event, Mail, OpenCodeState};
use inbox_api::OpenCodeHere;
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

/// One line under the state: what is sent, or what to do; a problem in the danger red.
fn note(k: &Kit, key: &str, words: String, problem: bool) -> El {
    let i = theme::ink(k.dark);
    let mut line = text(words).key(key.to_owned()).font(ty::META).color(if problem { k.c.danger.fg } else { i.muted }).wrap().w_full();
    if problem {
        // Read as it appears: what to fix, not a passing status.
        line = line.role("alert");
    }
    line
}

/// How it stands, in a few words, and whether that is "ready to use".
fn standing(state: &OpenCodeState) -> (String, bool) {
    if state.busy {
        return (if state.starting { w::OPENCODE_STARTING } else { w::OPENCODE_CONNECTING }.to_owned(), false);
    }
    let Some(status) = &state.status else { return (w::OPENCODE_LOOKING.to_owned(), false) };
    let words = match (status.on, status.address.as_deref(), status.here) {
        (true, Some(a), _) => return (w::fill("Connected to {server}", &[("server", a)]), true),
        // Another server: how this computer's own stands says nothing about it.
        (false, Some(_), _) => "Not connected",
        _ if state.remote => "Not connected",
        (_, _, OpenCodeHere::Missing) => w::OPENCODE_MISSING,
        (_, _, OpenCodeHere::Old) => w::OPENCODE_OLD,
        (_, _, OpenCodeHere::Stopped) => w::OPENCODE_STOPPED,
        (true, None, _) => return ("Connected".to_owned(), true),
        (false, _, OpenCodeHere::Running) => "Running, not connected",
        (false, _, OpenCodeHere::Unknown) => "Not connected",
    };
    (words.to_owned(), false)
}

/// The row. `chosen`: OpenCode is the provider now (it also shows while it is connected beside
/// another one, and when a draft asked for it).
pub fn connection<S: Host>(k: &Kit, mail: &Mail, chosen: bool) -> El {
    let i = theme::ink(k.dark);
    let state = mail.opencode();
    let status = state.status.clone();
    let on = status.as_ref().is_some_and(|s| s.on);
    let here = status.as_ref().map_or(OpenCodeHere::Unknown, |s| s.here);
    let typed = state.remote || status.as_ref().is_some_and(|s| s.address.is_some());
    let (words, ready) = standing(state);

    // The one next step, and the way back out.
    let mut acts = row().gap(6.0).center_y().flex_wrap();
    if !typed && matches!(here, OpenCodeHere::Missing | OpenCodeHere::Old) {
        acts = acts
            .child(button::<S>(k, "opencode-look", w::OPENCODE_LOOK, false, !state.busy, Event::OpenCodeLook))
            .child(button::<S>(k, "opencode-get", w::OPENCODE_GET, true, true, Event::OpenCodeGet));
    } else if !typed && here == OpenCodeHere::Stopped {
        acts = acts.child(button::<S>(k, "opencode-start", w::OPENCODE_START, true, !state.busy, Event::OpenCodeStart));
    } else if !on && !state.remote {
        acts = acts.child(button::<S>(k, "opencode-connect", "Connect", true, !state.busy && status.is_some(), Event::OpenCodeConnect));
    }
    if on {
        acts = acts.child(button::<S>(k, "opencode-disconnect", "Disconnect", false, !state.busy, Event::OpenCodeDisconnect));
    }

    let marked = super::settings::is_marked("opencode-row");
    let mut c = col().key("opencode-row").w_full().px(16.0).py(12.0).gap(8.0).child(
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .justify_between()
            .flex_wrap()
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(140.0)
                    .gap(2.0)
                    .child(text(if chosen { "Connection" } else { w::OPENCODE }).font(ty::CONTROL).color(if marked { i.accent } else { i.text }))
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(el().size(6.0, 6.0).radius(3.0).fill(if ready { i.accent } else { i.faint }).a11y_hidden())
                            .child(text(words).key("opencode-state-line").role("status").font(ty::META).color(i.muted).truncate().shrink().min_w(0.0)),
                    ),
            )
            .child(acts),
    );

    if let Some(problem) = status.as_ref().and_then(|s| s.problem).filter(|_| !state.busy) {
        c = c.child(note(k, "opencode-problem", w::opencode_problem(problem, typed).to_owned(), true));
    }
    // The free sorting model's end, while it waits for it.
    let until = status.as_ref().and_then(|s| s.resumes_at_ms).filter(|t| on && *t > mail.clock().now_ms);
    if let Some(until) = until {
        c = c.child(note(k, "opencode-limit", w::opencode_limit(&mail.clock().time(until)), false));
    }
    // What is sent, and when: never by connecting alone.
    let by_itself = mail.ai.config.as_ref().is_some_and(|c| c.auto_triage);
    let all = super::settings::sorting_sends(mail);
    let sends = match (ready, chosen) {
        (true, true) if by_itself => all.as_str(),
        (true, true) => w::OPENCODE_SENDS_ASKED,
        (true, false) => w::OPENCODE_SENDS_BESIDE,
        (false, _) if !typed && here == OpenCodeHere::Missing => w::OPENCODE_INSTALL,
        (false, _) if !typed && here == OpenCodeHere::Old => w::OPENCODE_UPDATE,
        (false, _) => w::OPENCODE_SENDS_NOTHING,
    };
    c = c.child(note(k, "opencode-sends", sends.to_owned(), false));
    if on {
        return c;
    }
    if !state.remote {
        // Its words line up with the sentence above it, not its button's box.
        return c.child(row().w_full().child(button::<S>(k, "opencode-other-button", w::OPENCODE_OTHER, false, !state.busy, Event::OpenCodeRemote).ml(-12.0)));
    }
    // Another server: its address and password, then Connect.
    let kept = status.as_ref().and_then(|s| s.address.as_deref()).is_some_and(|a| a == state.address.text.trim().trim_end_matches('/'));
    let address = rune::text_input(&state.address, ty::UI)
        .key("opencode-address")
        .single_line()
        .w_full()
        .color(i.text)
        .placeholder("https://…", i.faint)
        .caret(i.text, k.selection())
        .label("Address")
        .on_input_key(super::settings::field_escape::<S>)
        .on_edit(|s: &mut S| &mut s.opencode_edit().address);
    let password = rune::text_input(&state.password, ty::UI)
        .key("opencode-password")
        .single_line()
        .secure()
        .w_full()
        .color(i.text)
        .placeholder(if kept { "Your saved password" } else { "Password" }, i.faint)
        .caret(i.text, k.selection())
        .label("Password")
        .on_input_key(super::settings::field_escape::<S>)
        .on_edit(|s: &mut S| &mut s.opencode_edit().password);
    c.child(
        row()
            .key("opencode-other")
            .w_full()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(boxed(k, address))
            .child(boxed(k, password))
            .child(button::<S>(k, "opencode-connect-to", "Connect", true, !state.busy, Event::OpenCodeConnect)),
    )
    // One it was connected to before: that it is kept, and the way to have it forgotten.
    .children(status.as_ref().is_some_and(|s| s.address.is_some()).then(|| {
        row()
            .key("opencode-kept")
            .w_full()
            .gap(8.0)
            .center_y()
            .justify_between()
            .child(note(k, "opencode-kept-words", w::OPENCODE_KEPT.to_owned(), false).shrink())
            .child(button::<S>(k, "opencode-forget", "Forget", false, !state.busy, Event::OpenCodeDisconnect))
    }))
}
