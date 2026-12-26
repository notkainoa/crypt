//! Settings › Rules and the rule sheet, drawn. The section is the OpenCode pattern (a name row
//! with one action, a note line), then a row a rule with its switch and Edit, then what rules
//! did lately with Undo. The sheet takes the Settings sheet's place (`settings::settings_dialog`):
//! the sentence, the When and Then rows it reads as, what it matches in the inbox now, and the
//! foot's Cancel and Turn on (Save), with Delete rule growing into its confirm in place.

use inbox_api::rules::{self as r, MailKind};
use rune::{El, Tx, col, el, icon, row, text};
use rune_kit::{Checkbox, Kit};

use super::settings::heading;
use crate::host::Host;
use crate::mail::rules::{self as m, Act, Field, Then, When};
use crate::mail::{Event, Mail};
use crate::theme::{self, ty, weight};
use crate::theme::Craft as _;
use crate::words as w;

/// The kind choices' width, so the fields beside them start on one edge.
const CHOICE_W: f32 = 150.0;
/// A rule's On | Off choice in Settings.
const ON_OFF_W: f32 = 120.0;
/// A matched conversation's sender column.
const SENDER_W: f32 = 150.0;

fn send<S: Host>(act: Act) -> impl Fn(&mut S, &mut Tx) + 'static {
    move |s: &mut S, tx: &mut Tx| s.send(Event::Rule(act.clone()), tx)
}

/// ⌘↩ in one of the sheet's fields presses its primary button (the field would take it); a
/// held one presses once.
fn keys<S: Host>(s: &mut S, k: &rune::KeyEvent, tx: &mut Tx) -> bool {
    if k.key == rune::Key::Enter && k.mods.cmd {
        if !tx.key_repeat() {
            s.send(Event::Rule(Act::Primary), tx);
        }
        return true;
    }
    false
}

/// A quiet text button: muted words, or (`strong`) the chip's fill with full ink.
fn button<S: Host>(k: &Kit, key: &str, label: &str, strong: bool, enabled: bool, act: Act) -> El {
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
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(
            text(label.to_owned())
                .font(if strong { ty::UI_MEDIUM } else { ty::UI })
                .color(if strong { i.text } else { i.muted })
                .a11y_hidden(),
        );
    if strong {
        b = b.craft_key(k.dark);
    }
    if !enabled {
        return b.disabled(true).layer_opacity(0.5);
    }
    k.interactive(b).on_press_tx(send::<S>(act))
}

/// The surface's one solid action (Turn on, Save): ink in light, raised with an edge in dark.
fn primary<S: Host>(k: &Kit, label: &str, enabled: bool) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key("rule-primary")
        .role("button")
        .label(label.to_owned())
        .shortcut_hint(crate::words::send_key_hint())
        .h(30.0)
        .px(14.0)
        .center()
        .radius(8.0)
        .craft_primary(k.dark)
        .focusable(enabled)
        .focus_ring(2.0, 2.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(
            text(label.to_owned())
                .font(ty::UI_MEDIUM)
                .color(i.on_primary)
                .a11y_hidden(),
        );
    if !enabled {
        return b.disabled(true).layer_opacity(0.5);
    }
    k.interactive(b).on_press_tx(send::<S>(Act::Primary))
}

/// A field in the box Settings' fields have.
fn boxed(k: &Kit, input: El) -> El {
    let i = theme::ink(k.dark);
    col()
        .grow(1.0)
        .min_w(0.0)
        .h(32.0)
        .px(10.0)
        .justify_center()
        .radius(8.0)
        .border(1.0, i.edge)
        .fill(i.page)
        .child(input)
}

/// One line of words for a row: its own field, placeholder faint.
fn words_field<S: Host>(
    k: &Kit,
    mail: &Mail,
    key: String,
    edit: &rune::TextEdit,
    placeholder: &str,
    label: String,
    field: Field,
) -> El {
    let i = theme::ink(k.dark);
    let input = rune::text_input(edit, ty::UI)
        .key(key)
        .single_line()
        .w_full()
        .color(i.text)
        .placeholder(placeholder.to_owned(), i.faint)
        .caret(i.text, k.selection())
        .label(label)
        .spellcheck(mail.settings().spellcheck)
        .on_edit(move |s: &mut S| s.rule_edit(field))
        .on_input_change(send::<S>(Act::Edited(field)))
        .on_input_key(keys::<S>);
    boxed(k, input)
}

/// A choice that opens its menu at once: its current name and a chevron, as Settings' folder
/// choices are.
fn choice<S: Host>(
    k: &Kit,
    key: String,
    label: String,
    shown: String,
    items: Vec<(String, String, bool)>,
    pick: impl Fn(&str) -> Option<Act> + 'static,
) -> El {
    let i = theme::ink(k.dark);
    let anchor = key.clone();
    let pick = std::rc::Rc::new(pick);
    let b = row()
        .key(key)
        .role("button")
        .label(format!("{label}: {shown}"))
        .w(CHOICE_W)
        .min_w(CHOICE_W)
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
        .child(
            text(shown)
                .font(ty::UI)
                .color(i.text)
                .truncate()
                .shrink()
                .min_w(0.0)
                .a11y_hidden(),
        )
        .child(
            icon(&crate::icons::CHEVRON_DOWN, 12.0)
                .color(i.muted)
                .a11y_hidden(),
        )
        .on_press_tx(move |_s: &mut S, tx: &mut Tx| {
            use rune::{PopupItem, PopupMenu};
            let mut menu = PopupMenu::new();
            for (id, name, on) in &items {
                menu = menu.item(PopupItem::new(id.as_str(), name.as_str()).checked(*on));
            }
            let pick = pick.clone();
            tx.popup_menu(menu, anchor.as_str(), move |s: &mut S, picked, tx| {
                if let Some(act) = picked.and_then(|p| pick(p)) {
                    s.send(Event::Rule(act), tx);
                }
            });
        });
    k.interactive(b)
}

/// A row's small × in a 44 point target.
fn remove<S: Host>(k: &Kit, key: String, label: &str, act: Act) -> El {
    let i = theme::ink(k.dark);
    let b = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .size(44.0, 44.0)
        .mr(-12.0)
        .center()
        .radius(8.0)
        .focusable(true)
        .focus_ring(2.0, -6.0, i.accent)
        .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
        .cursor(rune::Cursor::Pointer)
        .child(
            icon(&crate::icons::CLOSE, 12.0)
                .color(i.muted)
                .a11y_hidden(),
        )
        .on_press_tx(send::<S>(act));
    k.interactive(b)
}

/// A label over a group of rows ("When", "Then"), in Settings' heading type.
fn label(k: &Kit, key: &str, words: &str) -> El {
    // On the fields' and the rows' own edge here.
    heading(k, key, words).px(24.0)
}

/// A quiet line under the rows: "Add condition", "Add action", its words where the fields' are.
fn add<S: Host>(k: &Kit, key: &str, words: &str, act: Act) -> El {
    row()
        .w_full()
        .px(24.0)
        .pt(2.0)
        .child(button::<S>(k, key, words, false, true, act).ml(-12.0))
}

fn when_row<S: Host>(k: &Kit, mail: &Mail, at: usize, w: &m::WhenRow) -> El {
    let items = When::ALL
        .iter()
        .map(|x| (x.id().to_owned(), x.name().to_owned(), *x == w.kind))
        .collect();
    let kind = choice::<S>(
        k,
        format!("rule-when-{at}-kind"),
        "When".to_owned(),
        w.kind.name().to_owned(),
        items,
        move |id| When::from_id(id).map(|x| Act::SetWhen(at, x)),
    );
    let rest = match w.kind.placeholder() {
        Some(p) => words_field::<S>(
            k,
            mail,
            format!("rule-when-{at}-words"),
            &w.words,
            p,
            w.kind.name().to_owned(),
            Field::When(at),
        ),
        None if w.kind == When::Is => {
            let items = MailKind::ALL
                .iter()
                .map(|x| (x.bundle().to_owned(), m::kind_name(*x), *x == w.is))
                .collect();
            choice::<S>(
                k,
                format!("rule-when-{at}-is"),
                "Is".to_owned(),
                m::kind_name(w.is),
                items,
                move |id| Some(Act::SetIs(at, MailKind::from_bundle(id))),
            )
            .w(0.0)
            .min_w(0.0)
            .grow(1.0)
        }
        None => el().grow(1.0),
    };
    row()
        .key(format!("rule-when-{at}"))
        .w_full()
        .h(44.0)
        .px(24.0)
        .gap(8.0)
        .center_y()
        .child(kind)
        .child(rest)
        .child(remove::<S>(
            k,
            format!("rule-when-{at}-remove"),
            &format!("Remove condition {}", at + 1),
            Act::RemoveWhen(at),
        ))
}

fn then_row<S: Host>(k: &Kit, mail: &Mail, at: usize, t: &m::ThenRow) -> El {
    let items = Then::ALL
        .iter()
        .map(|x| (x.id().to_owned(), x.name().to_owned(), *x == t.kind))
        .collect();
    let kind = choice::<S>(
        k,
        format!("rule-then-{at}-kind"),
        "Then".to_owned(),
        t.kind.name().to_owned(),
        items,
        move |id| Then::from_id(id).map(|x| Act::SetThen(at, x)),
    );
    let rest = match t.kind.placeholder() {
        Some(p) => words_field::<S>(
            k,
            mail,
            format!("rule-then-{at}-words"),
            &t.words,
            p,
            t.kind.name().to_owned(),
            Field::Then(at),
        ),
        None => el().grow(1.0),
    };
    row()
        .key(format!("rule-then-{at}"))
        .w_full()
        .h(44.0)
        .px(24.0)
        .gap(8.0)
        .center_y()
        .child(kind)
        .child(rest)
        .child(remove::<S>(
            k,
            format!("rule-then-{at}-remove"),
            &format!("Remove action {}", at + 1),
            Act::RemoveThen(at),
        ))
}

/// A matched conversation, as the list has it in one line: who, the subject a tone back, the
/// date at the right in tabular figures.
fn match_row(k: &Kit, mail: &Mail, s: &inbox_api::Summary) -> El {
    let i = theme::ink(k.dark);
    let who = if s.lead.is_empty() {
        s.facts.sender.clone()
    } else {
        s.lead.clone()
    };
    let subject = if s.facts.subject.trim().is_empty() {
        "(No subject)".to_owned()
    } else {
        s.facts.subject.clone()
    };
    let date = mail.clock().list_date(s.facts.date);
    let unread = s.facts.unread;
    row()
        .key(format!("rule-match-{}:{}", s.key.account, s.key.id))
        .role("listitem")
        .label(format!("{who}, {subject}, {date}"))
        .w_full()
        .h(32.0)
        .px(24.0)
        .gap(12.0)
        .center_y()
        .child(
            text(who)
                .font(if unread {
                    weight(ty::ROW, 510.0)
                } else {
                    ty::ROW
                })
                .color(i.text)
                .w(SENDER_W)
                .min_w(SENDER_W)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            text(subject)
                .font(ty::ROW)
                .color(i.muted)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(text(date).font(ty::META).color(i.muted).a11y_hidden())
}

/// The sheet's title.
pub fn title(mail: &Mail) -> String {
    if mail.rules().sheet.as_ref().is_some_and(m::Sheet::editing) {
        "Edit rule".to_owned()
    } else {
        "New rule".to_owned()
    }
}

/// The rule sheet's body and foot, in the Settings sheet's place. `height`: the window's.
pub fn sheet<S: Host>(k: &Kit, mail: &Mail, height: f32) -> El {
    let i = theme::ink(k.dark);
    let Some(s) = mail.rules().sheet.as_ref() else {
        return col();
    };
    let mut body = col().key("rule-body").w_full().pt(16.0).pb(12.0);
    // The sentence: every change reads it again, and the rows below are its reading.
    let sentence = rune::text_input(&s.sentence, ty::CONTROL)
        .key(m::SENTENCE)
        .w_full()
        .color(i.text)
        .placeholder(
            "When a receipt arrives, label it Receipts and mark it done",
            i.faint,
        )
        .caret(i.text, k.selection())
        .label("Rule")
        .spellcheck(mail.settings().spellcheck)
        .autofocus()
        .on_edit(|s: &mut S| s.rule_edit(Field::Sentence))
        .on_input_change(send::<S>(Act::Edited(Field::Sentence)))
        // Return is no line break here; ⌘↩ presses Turn on.
        .on_submit(|_s: &mut S, _tx: &mut Tx| {})
        .on_input_key(keys::<S>);
    body = body.child(
        row().w_full().px(24.0).child(
            col()
                .w_full()
                .min_h(44.0)
                .px(12.0)
                .py(12.0)
                .radius(8.0)
                .border(1.0, i.edge)
                .fill(i.page)
                .child(sentence),
        ),
    );
    if !s.unread.is_empty() {
        let quoted: Vec<String> = s.unread.iter().map(|u| format!("“{u}”")).collect();
        body = body.child(
            row().key("rule-unread").role("status").w_full().px(24.0).pt(6.0).child(
                text(format!(
                    "Not understood: {}. Take it out of the sentence to turn this on.",
                    quoted.join(", ")
                ))
                .font(ty::META)
                .color(i.muted)
                .wrap()
                .w_full(),
            ),
        );
    }
    body = body.child(label(k, "rule-when-label", "When"));
    for (at, w) in s.when.iter().enumerate() {
        body = body.child(when_row::<S>(k, mail, at, w));
    }
    body = body.child(add::<S>(k, "rule-add-when", "Add condition", Act::AddWhen));
    body = body.child(label(k, "rule-then-label", "Then"));
    for (at, t) in s.then.iter().enumerate() {
        body = body.child(then_row::<S>(k, mail, at, t));
    }
    body = body.child(add::<S>(k, "rule-add-then", "Add action", Act::AddThen));
    // What it matches now: nothing until the first answer, then the last one until the next.
    if let Some(found) = &s.matches {
        body = body.child(
            row()
                .key("rule-matches")
                .w_full()
                .px(24.0)
                .pt(16.0)
                .pb(4.0)
                .role("status")
                .child(
                    text(m::matches_line(found))
                        .font(ty::UI)
                        .color(i.muted)
                        .wrap()
                        .w_full(),
                ),
        );
        let mut rows = col().key("rule-match-rows").w_full().role("list");
        for summary in &s.rows {
            rows = rows.child(match_row(k, mail, summary));
        }
        body = body.child(rows);
        if !s.editing() && found.total > 0 {
            let words = m::also_line(found.total);
            let also = s.also;
            // The kit's box, its words in Settings' own type beside it; the whole line presses it.
            let b = Checkbox::new(also)
                .on_toggle_tx(move |s: &mut S, tx: &mut Tx| {
                    s.send(Event::Rule(Act::Also(!also)), tx)
                })
                .build(&theme::box_kit(k))
                .key("rule-also")
                .label(words.clone())
                .cursor(rune::Cursor::Pointer)
                .child(text(words).font(ty::UI).color(i.text).a11y_hidden());
            body = body.child(row().w_full().px(24.0).pt(10.0).child(b));
        }
    }
    let top = if height < 760.0 { 24.0 } else { 64.0 };
    let room = (height - top - 24.0 - 57.0 - 66.0).max(120.0);
    col()
        .key("rule-pinned")
        .w_full()
        .child(
            col()
                .key("rule-scroll")
                .label(title(mail))
                .w_full()
                .max_h(room)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(16.0)
                .child(body),
        )
        .child(el().h(1.0).w_full().fill(i.rule).a11y_hidden())
        .child(foot::<S>(k, mail, s))
}

fn foot<S: Host>(k: &Kit, mail: &Mail, s: &m::Sheet) -> El {
    let i = theme::ink(k.dark);
    let foot = row()
        .key("rule-foot")
        .w_full()
        .px(24.0)
        .pt(10.0)
        .pb(16.0)
        .gap(8.0)
        .center_y()
        .motion(theme::motion::STANDARD);
    // Delete rule grown into its confirm: the foot's surface a dim red, one line, Cancel and a
    // red Delete.
    if s.confirm {
        let delete = row()
            .key("rule-delete-confirm")
            .role("button")
            .label("Delete")
            .h(30.0)
            .px(12.0)
            .center()
            .radius(8.0)
            .fill(k.c.danger.icon)
            .focusable(!s.busy)
            .focus_ring(2.0, 1.0, i.accent)
            .cursor(rune::Cursor::Pointer)
            .child(
                text("Delete")
                    .font(ty::UI_MEDIUM)
                    .color(rune::Color::WHITE)
                    .a11y_hidden(),
            );
        let delete = k.interactive(delete).on_press_tx(send::<S>(Act::Delete));
        return foot
            .fill(k.alpha(k.c.danger.icon, if k.dark { 0.14 } else { 0.08 }))
            .child(
                text("Delete this rule?")
                    .key("rule-delete-question")
                    .font(ty::UI)
                    .color(i.text)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .role("status"),
            )
            .child(button::<S>(
                k,
                "rule-delete-cancel",
                "Cancel",
                true,
                true,
                Act::AskDelete(false),
            ))
            .child(delete);
    }
    let left = s.editing().then(|| {
        button::<S>(
            k,
            "rule-delete",
            "Delete rule",
            false,
            !s.busy,
            Act::AskDelete(true),
        )
        .ml(-12.0)
    });
    let clock = *mail.clock();
    let rule = s.rule();
    let problem = s
        .problem
        .map(|p| m::problem_words(p, &rule, |w| clock.parse_when(w).is_some()))
        .or_else(|| s.refused.then(|| m::REFUSED.to_owned()));
    let words = text(problem.unwrap_or_default())
        .key("rule-problem")
        .font(ty::UI)
        .color(k.c.danger.fg)
        .wrap()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .role("alert");
    let cancel = {
        let b = row()
            .key("rule-cancel")
            .role("button")
            .label("Cancel")
            .h(30.0)
            .px(12.0)
            .center()
            .radius(8.0)
            .craft_key(k.dark)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(
                text("Cancel")
                    .font(ty::UI_MEDIUM)
                    .color(i.text)
                    .a11y_hidden(),
            );
        k.interactive(b)
            .on_press_tx(|s: &mut S, tx: &mut Tx| s.send(Event::CloseOverlay, tx))
    };
    foot.children(left)
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .min_h(30.0)
                .center_y()
                .child(words),
        )
        .child(cancel)
        .child(primary::<S>(
            k,
            if s.editing() { "Save" } else { "Turn on" },
            !s.busy && s.unread.is_empty(),
        ))
}

const RULES_DO: &str = "Rules act on new mail as it arrives. Anything a rule does can be undone here.";
const NO_RULES: &str = "None of your own yet. Make one here, or move a mail and press “Always put …’s mail in …”.";

/// Settings › Your own rules: the ones written, and with them `learned`, where a sender's mail always
/// goes. They are kept in two places; to the person they are one list.
pub fn section<S: Host>(k: &Kit, mail: &Mail, learned: Vec<El>) -> El {
    let i = theme::ink(k.dark);
    let rules = mail.rules();
    let mut c = col().key("rules-section").w_full().gap(2.0).child(
        row()
            .key(m::SECTION)
            .w_full()
            .min_h(56.0)
            .px(24.0)
            .py(10.0)
            .gap(16.0)
            .center_y()
            .justify_between()
            // What rules do, where a second "Rules" stood under the section's own title.
            .child(text(RULES_DO).font(ty::META).color(i.muted).wrap().grow(1.0).shrink().min_w(0.0))
            .child(button::<S>(
                k,
                "rule-new",
                "New rule",
                true,
                true,
                Act::New(String::new()),
            )),
    );
    // Nothing until the engine has said, so "no rules" never shows over rules kept.
    let Some(kept) = rules.kept.as_ref() else {
        return c;
    };
    let cold_on = kept
        .rules
        .iter()
        .find(|r| r.id == r::COLD_SALES_TEMPLATE_ID)
        .is_some_and(|r| r.on);
    let cold_row = row()
        .key("rule-template-cold-sales")
        .role("listitem")
        .label("Quiet cold sales outreach")
        .w_full()
        .min_h(52.0)
        .px(24.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text("Quiet cold sales outreach").font(ty::CONTROL).color(i.text).a11y_hidden())
                .child(text("Moves cold sales emails to Other, never to Spam or Trash.").font(ty::META).color(i.muted).wrap().a11y_hidden()),
        )
        .child(
            button::<S>(
                k,
                "rule-template-cold-sales-toggle",
                if cold_on { "On · Turn off" } else { "Turn on" },
                cold_on,
                true,
                Act::ToggleColdSales,
            )
            .label("Quiet cold sales outreach")
            .checked(cold_on),
        );
    c = c.child(cold_row);
    let mut list = col().key("rule-list").w_full().px(12.0).role("list");
    for rule in kept.rules.iter().filter(|r| r.id != r::COLD_SALES_TEMPLATE_ID) {
        let summary = r::summary(&rule.when, &rule.then);
        let id = rule.id.clone();
        let words = row()
            .key(format!("rule-{}-summary", rule.id))
            .role("button")
            .label(format!("Edit rule: {summary}"))
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .h(36.0)
            .px(12.0)
            .center_y()
            .radius(8.0)
            .focusable(true)
            .focus_ring(2.0, 1.0, i.accent)
            .hover_motion(theme::motion::HOVER_IN, theme::motion::HOVER_OUT)
            .cursor(rune::Cursor::Pointer)
            .child(
                text(summary.clone())
                    .font(ty::UI)
                    .color(if rule.on { i.text } else { i.muted })
                    .truncate()
                    .w_full()
                    .a11y_hidden(),
            )
            .on_press_tx(send::<S>(Act::Edit(id.clone())));
        // On or off, as Settings' other two-way choices are (Bundles, Remote access).
        let on = rule.on;
        let flip = id.clone();
        let toggle = theme::Segmented::new(&["On", "Off"], Some(usize::from(!on)))
            .label(summary.clone())
            .width(Some(ON_OFF_W))
            .on_pick(move |s: &mut S, n: usize, tx: &mut Tx| {
                if (n == 0) != on {
                    s.send(Event::Rule(Act::Toggle(flip.clone())), tx);
                }
            })
            .build(k)
            .key(format!("rule-{}-on", rule.id));
        list = list.child(
            row()
                .key(format!("rule-{}", rule.id))
                .role("listitem")
                .label(summary)
                .w_full()
                .min_h(44.0)
                .gap(8.0)
                .center_y()
                .child(k.interactive(words))
                .child(toggle)
                .child(button::<S>(
                    k,
                    &format!("rule-{}-edit", rule.id),
                    "Edit",
                    false,
                    true,
                    Act::Edit(id),
                )),
        );
    }
    if learned.is_empty() && kept.rules.iter().all(|r| r.id == r::COLD_SALES_TEMPLATE_ID) {
        list = list.child(text(NO_RULES).key("rules-none").font(ty::META).color(i.muted).wrap().w_full().px(12.0).py(8.0));
    }
    c = c.child(list.children(learned));
    if kept.runs.is_empty() {
        return c;
    }
    c = c.child(label(k, "rules-recently", "Recently"));
    let mut runs = col().key("rule-runs").w_full().pb(8.0).role("list");
    // Every run that can still be undone, and the newest five that can't.
    let mut older = 0;
    for run in &kept.runs {
        if !run.undoable {
            older += 1;
            if older > m::SHOWN {
                continue;
            }
        }
        let subject = if run.conversations > 1 {
            w::plural_grouped(
                run.conversations,
                "{n} conversation",
                "{n} conversations",
            )
        } else if run.subject.trim().is_empty() {
            "(No subject)".to_owned()
        } else {
            run.subject.clone()
        };
        // Not one of the rules above, but the switch for expired codes and links (Settings, Inbox): it stood
        // here as if a rule had done it, also where there was none.
        let expired = if run.rule.starts_with("builtin:") { " once it expired" } else { "" };
        // When, apart from the rest: a long subject gives way, the time doesn't.
        let what = format!("{}{expired} · {subject}", m::did_line(&run.did));
        let when = format!(" · {}", mail.clock().list_date(run.at_ms));
        let line = format!("{what}{when}");
        let end = if run.undoable {
            Some(
                button::<S>(
                    k,
                    &format!("rule-run-{}-undo", run.seq),
                    "Undo",
                    false,
                    true,
                    Act::Undo(run.seq),
                )
                .mr(-12.0),
            )
        } else if run.undone {
            Some(text("Undone").font(ty::UI).color(i.faint))
        } else {
            None
        };
        runs = runs.child(
            row()
                .key(format!("rule-run-{}", run.seq))
                .role("listitem")
                .label(line.clone())
                .w_full()
                .h(36.0)
                .px(24.0)
                .gap(12.0)
                .center_y()
                .child(
                    row()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .a11y_hidden()
                        .child(text(what).font(ty::UI).color(i.text).truncate().shrink().min_w(0.0))
                        .child(text(when).font(ty::UI).color(i.text).max_lines(1)),
                )
                .children(end),
        );
    }
    c.child(runs)
}
