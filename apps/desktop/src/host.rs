//! What a part needs from the state it lives in: the mail to read, a way to send it events,
//! the text the person is typing, and the accounts settings. The app implements it.

use std::ops::Range;

use inbox_html_rune::HtmlViewEvent;
use rune::{TextEdit, Tx};

use crate::accounts::{Accounts, Action, Field};
use crate::compose::{Composer, Field as ComposeField};
use crate::html::Html;
use crate::mail::{Event, Mail};

pub trait Host: 'static {
    fn mail(&self) -> &Mail;
    /// Steps the mail and runs the effects it returns.
    fn send(&mut self, event: Event, tx: &mut Tx);
    /// The same, from a handler that has no `Tx` (a dialog's close); effects that need one wait.
    fn send_quiet(&mut self, event: Event);
    fn reply_edit(&mut self) -> &mut TextEdit;
    /// The open conversation's find field.
    fn thread_find(&self) -> &TextEdit;
    fn thread_find_edit(&mut self) -> &mut TextEdit;
    fn query_edit(&mut self) -> &mut TextEdit;
    /// The list's rows on screen, so the next page loads before they're reached.
    fn visible_rows(&mut self, range: Range<usize>);
    /// The beginning of a mail that just came into the open conversation came into sight, or left it.
    fn mail_in_sight(&mut self, _id: &str, _on: bool, _now: f64) {}
    /// The virtualized Receipts & Records row indices currently in sight.
    fn receipts_visible_rows(&mut self, _range: Range<usize>) {}
    fn accounts(&self) -> &Accounts;
    /// The Mac choices: Dock badge, notifications, opening at login (`native`).
    fn mac(&self) -> crate::native::MacState;
    /// Once the conversation is open with its messages here: a reply is to one of them.
    fn send_when_read(&mut self, key: inbox_api::Key, event: Event, tx: &mut Tx);
    fn set_mac(&mut self, change: crate::native::MacChange, tx: &mut Tx);
    /// Settings › Remote access: a press on the page, and leaving it (or its question) for the
    /// settings; whether there was something to leave.
    fn remote_act(&mut self, act: crate::remote::Act, tx: &mut Tx);
    fn remote_back(&mut self) -> bool;
    /// Settings › Your iPhone: a press on it.
    fn phone_act(&mut self, _act: crate::phone::Act, _tx: &mut Tx) {}
    /// Settings › Servers: a press on the page, and the invitation as typed.
    fn servers_act(&mut self, act: crate::servers::Act, tx: &mut Tx);
    fn invite_edit(&mut self) -> &mut TextEdit;
    /// This Mac's name as it's being typed.
    fn mac_name_edit(&mut self) -> &mut TextEdit;
    fn form_edit(&mut self, field: Field) -> &mut TextEdit;
    /// The name of the account being renamed, as typed.
    fn rename_edit(&mut self) -> &mut TextEdit;
    /// The name of the Google client being renamed, as typed.
    fn client_rename_edit(&mut self) -> &mut TextEdit;
    /// What the person asked of an account or the add account form.
    fn account(&mut self, action: Action, tx: &mut Tx);
    /// Sender HTML in the reader.
    fn html(&self) -> &Html;
    fn html_mut(&mut self) -> &mut Html;
    /// A link hovered or pressed, or text copied, in a message's HTML.
    fn html_event(&mut self, event: HtmlViewEvent, tx: &mut Tx);
    /// The message being written.
    fn composer(&self) -> &Composer;
    /// The composer's own view state (its recipients' rows shown, files dragged over it).
    fn compose_mut(&mut self) -> &mut Composer;
    fn compose_edit(&mut self, field: ComposeField) -> &mut TextEdit;
    fn compose_edited(&mut self, field: ComposeField, tx: &mut Tx);
    /// Enter in a recipient field: the first suggestion, else what's typed, becomes a token.
    fn compose_enter(&mut self, field: ComposeField);
    /// Moves the highlighted suggestion by `by` (0 asks whether there are any). Returns whether
    /// suggestions are showing.
    fn compose_suggest(&mut self, field: ComposeField, by: i32) -> bool;
    /// Tab: the highlighted suggestion becomes a token. Returns whether there was one.
    fn compose_accept(&mut self, field: ComposeField) -> bool;
    fn compose_hide_people(&mut self);
    fn compose_pick(&mut self, field: ComposeField, token: String);
    fn compose_remove(&mut self, field: ComposeField, at: usize);
    /// Cc and Bcc (true), or the quoted original (false), shown or hidden.
    fn compose_toggle(&mut self, cc: bool);
    /// Bcc shown beside a Cc a reply all brought.
    fn compose_show_bcc(&mut self);
    /// A draft changed or deleted elsewhere: this one saved to the account (the other version,
    /// if any, kept as its own draft first).
    fn compose_keep_this(&mut self);
    /// A draft changed elsewhere: this one set aside, the other version opened.
    fn compose_open_other(&mut self, tx: &mut Tx);
    /// Recipients pasted into a recipient field.
    fn compose_paste(&mut self, field: ComposeField, text: &str);
    /// One quiet line beside Send.
    fn compose_line(&mut self, line: &str);
    /// Files from this computer for the open draft: dropped, pasted or picked.
    fn compose_attach(&mut self, paths: &[std::path::PathBuf], tx: &mut Tx);
    /// A picture pasted from the clipboard (PNG), attached as a file.
    fn compose_attach_picture(&mut self, png: &[u8], tx: &mut Tx);
    /// Takes the draft's file at `at` off it.
    fn compose_unattach(&mut self, at: usize, tx: &mut Tx);
    /// Every file row shown.
    fn compose_all_files(&mut self);
    /// Whether a key reaching a field is the letter that just opened it, held or doubled: the
    /// field doesn't type it (4N7, 4B2).
    fn opener_blocks(&mut self, key: &rune::KeyEvent, tx: &Tx) -> bool;
    /// Closes an account's "Remove account?" if one is open; whether one was.
    fn cancel_remove(&mut self) -> bool;
    /// Settings' signature field for a send-as address (lowercased).
    fn signature_edit(&mut self, address: &str) -> &mut TextEdit;
    /// It was typed in: the setting follows.
    fn signature_changed(&mut self, address: &str, tx: &mut Tx);
    /// Settings' signature editor open for this address (lowercased), or none (97).
    fn signature_open(&mut self, address: Option<String>, tx: &mut Tx);
    /// Settings' addresses: this one is where the account's new mail starts from.
    fn set_default_from(&mut self, account: &str, address: &str, tx: &mut Tx);
    /// Settings › OpenCode's own state: its typed address and password, and the engine's answer.
    fn opencode_edit(&mut self) -> &mut crate::mail::OpenCodeState;
    /// The composer is moving the keys to one of its controls (`tx.focus`), at frame time `at`.
    fn compose_moving(&mut self, at: f64);
    /// The From choices shown or hidden.
    fn compose_from_open(&mut self);
    /// A letter typed in From's open list: the letters so far (a second's pause starts again).
    fn compose_from_typed(&mut self, t: &str) -> String;
    /// Send later's choices shown or put away, and its typed time (round 15).
    fn compose_later_open(&mut self, open: bool);
    fn compose_later(&mut self) -> &mut rune::TextEdit;
    /// Return on a time that can't be read: said beside the field until it's edited.
    fn compose_later_unread(&mut self);
    /// Send as `address` of `account`.
    fn compose_from(&mut self, account: String, address: String);
    /// Draft with OpenCode's change line, as typed (write.rs).
    fn writer_edit(&mut self) -> &mut TextEdit;
    /// Settings › Snippets' open one: its text (true) or its name, as typed.
    fn snippet_edit(&mut self, text: bool) -> &mut TextEdit;
    /// The rule sheet's sentence, or a When or Then row's words.
    fn rule_edit(&mut self, field: crate::mail::rules::Field) -> &mut TextEdit;
    /// Settings › Agents: a press in the section (a setup copied, a choice for an agent).
    fn agents_act(&mut self, act: crate::agents::Act, tx: &mut Tx);
    /// Active section in the full Settings sheet.
    fn settings_section(&self) -> crate::parts::settings::Section;
    /// Switches the active Settings section, leaving any open sub-page or search query.
    fn set_settings_section(&mut self, section: crate::parts::settings::Section);
    /// Live search field in the Settings sidebar.
    fn settings_search(&self) -> &TextEdit;
    fn settings_search_edit(&mut self) -> &mut TextEdit;
}
