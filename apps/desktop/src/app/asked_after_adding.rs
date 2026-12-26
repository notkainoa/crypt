//! "Are these yours too?" as the last step of adding an account: the app and its engine as they are, with
//! a made-up mail server (inbox-engine's), and no window.

use super::*;
use rune::{Env, Runtime};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command as Program, Stdio};

const USER: &str = "bea@mail.test";
const ALIAS: &str = "bea@fieldnote.example";

struct Server {
    child: Child,
    to: Option<ChildStdin>,
    from: BufReader<ChildStdout>,
    ports: Value,
    folder: std::path::PathBuf,
}
impl Server {
    /// None: no Python here.
    fn start(name: &str) -> Option<Self> {
        let folder = std::env::temp_dir().join(format!("inbox-asked-{name}-{}", std::process::id()));
        let _left = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).expect("folder");
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/inbox-engine/tests/mailserver/chaos.py");
        for python in ["python3", "python"] {
            let recent = Program::new(python).args(["-c", "import sys; sys.exit(sys.version_info < (3, 10))"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            if !recent.is_ok_and(|s| s.success()) {
                continue;
            }
            let mut c = Program::new(python);
            c.arg("-B").arg(&script).args(["--seed", "1", "--state"]).arg(folder.join("server"));
            let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("the server");
            let (to, mut from) = (child.stdin.take(), BufReader::new(child.stdout.take().expect("stdout")));
            let mut line = String::new();
            from.read_line(&mut line).expect("ports");
            return Some(Self { child, to, from, ports: serde_json::from_str(&line).expect("ports"), folder });
        }
        eprintln!("SKIPPED: the made-up mail server needs Python 3.10 or later");
        None
    }
    fn ask(&mut self, command: Value) {
        writeln!(self.to.as_mut().expect("stdin"), "{command}").expect("asked");
        let mut line = String::new();
        self.from.read_line(&mut line).expect("answer");
        assert!(line.contains("true"), "{command}: {line}");
    }
    fn sent_from(&mut self, from: &str, n: usize) {
        for i in 0..n {
            let raw = format!("From: Bea Moss <{from}>\r\nTo: ana@work.example\r\nSubject: Hello\r\nDate: {{now}}\r\nMessage-ID: <{i}-{from}>\r\n\r\nHello\r\n");
            self.ask(json!({"do": "put", "user": USER, "in": "Sent", "raw": raw}));
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        drop(self.to.take());
        let _killed = self.child.kill();
        let _ended = self.child.wait();
        let _gone = std::fs::remove_dir_all(&self.folder);
    }
}

/// The app on the Add account sheet, its form filled in for this server, and Add pressed.
fn adding(server: &Server) -> App {
    let mut app = opened(server, "profile");
    app.step(Event::AddAccount);
    fill_in(&mut app, server);
    app
}
fn opened(server: &Server, profile: &str) -> App {
    let mut app = App::new(Saved::default(), Store::memory(), Profile { path: server.folder.join(profile), fixture: true, disposable: true }, true, Instant::now());
    // (The first minutes' coach goes first, and needs a window.)
    app.coached = true;
    app.settle(Duration::from_secs(20));
    app
}
fn fill_in(app: &mut App, server: &Server) {
    let port = |name: &str| server.ports[name].as_u64().expect("port").to_string();
    let f = &mut app.accounts.form;
    f.kind = crate::accounts::Kind::Imap;
    f.step = crate::accounts::Step::Password;
    for (field, text) in [
        (Field::Address, USER.to_owned()),
        (Field::Server, "127.0.0.1".to_owned()),
        (Field::Port, port("imap_tls")),
        (Field::Username, USER.to_owned()),
        (Field::Password, "app-pass-1234".to_owned()),
        (Field::OutServer, "127.0.0.1".to_owned()),
        (Field::OutPort, port("smtp_tls")),
    ] {
        f.edit(field).replace_text(text);
        f.edited(field);
    }
    f.out_security = crate::accounts::Security::Tls;
    // As `prepare_imap` does, with the server's own certificate.
    let ca = Some(server.ports["cert"].as_str().expect("certificate").into());
    let connection = f.input(true, ca).unwrap_or_else(|(field, why)| panic!("{field:?}: {why}"));
    let request = app.submit(Command::PrepareImap { connection, identity: None }, Pending::Prepare);
    app.accounts.form.request = request;
    app.accounts.form.status = Status::Testing;
}
/// The app goes on by itself until `done`.
fn until(app: &mut App, what: &str, done: impl Fn(&App) -> bool) -> Duration {
    let began = Instant::now();
    // When its lines were asked for, and how long that was waited for.
    let (mut looked, mut waited) = (None, None);
    while !done(app) {
        looked = looked.or(app.accounts.asking.as_ref().map(|a| a.since));
        if waited.is_none() && app.accounts.asking.is_none() {
            waited = looked.map(|at| at.elapsed());
        }
        assert!(began.elapsed() < Duration::from_secs(40), "{what} (its lines were waited for {waited:?}): {:?}, asking {:?}, asked {:?}, found {:?}, note {:?}", app.accounts.form.status, app.accounts.asking, app.accounts.asked, app.accounts.found, app.accounts.note);
        app.settle(Duration::from_millis(20));
        app.added_tick();
        app.addresses_tick();
        std::thread::sleep(Duration::from_millis(2));
    }
    began.elapsed()
}
fn asks(app: &App) -> bool {
    app.accounts.asking.as_ref().is_some_and(|a| a.shown)
}
fn sheet(app: &App) -> bool {
    matches!(app.mail.overlay(), Overlay::AddAccount { .. })
}
fn from_lists(app: &App) -> Vec<String> {
    app.mail.directory().accounts.iter().flat_map(|a| a.identities.iter().map(|i| i.address.clone())).collect()
}

#[test]
fn an_account_just_added_asks_which_addresses_are_theirs() {
    let Some(mut server) = Server::start("asks") else { return };
    server.sent_from(ALIAS, 2);
    let mut app = adding(&server);
    until(&mut app, "asked", asks);
    assert!(sheet(&app), "on the sheet it was added on");
    let own = &app.accounts.own;
    assert_eq!(own.suggested.iter().map(|s| (s.address.as_str(), own.ticked(s))).collect::<Vec<_>>(), [(ALIAS, true)]);
    assert!(app.accounts.form.password.text.is_empty(), "the password isn't kept while it asks");
    // The one button, as the step has it.
    let (label, act) = crate::parts::own_addresses::answer(own).expect("a button");
    assert_eq!(label, "Add 1 address");
    let Action::AnswerAddresses { account, yes, no } = act else { panic!("{act:?}") };
    app.answer_addresses(account, yes, no);
    assert!(sheet(&app) && app.accounts.own.saving.is_some(), "it stays until that is kept");
    until(&mut app, "kept", |app| app.accounts.asking.is_none());
    assert!(!sheet(&app) && app.accounts.asking.is_none() && app.accounts.asked.len() == 1);
    until(&mut app, "in From", |app| from_lists(app).contains(&ALIAS.to_owned()));
}

/// Skip, and closing the sheet on it, are an answer: the account shows, nothing is added, and it isn't
/// asked again. What was found stays for the account's page.
#[test]
fn skipped_it_is_not_asked_again() {
    let Some(mut server) = Server::start("skips") else { return };
    server.sent_from(ALIAS, 2);
    let mut app = adding(&server);
    until(&mut app, "asked", asks);
    app.step(Event::CloseOverlay);
    app.overlay_moved(&Overlay::AddAccount { from_settings: false });
    assert!(app.accounts.asking.is_none() && app.accounts.asked.len() == 1);
    assert_eq!(app.accounts.form.status, Status::Editing);
    let id = until_synced(&mut app);
    assert_eq!(from_lists(&app), [USER]);
    app.accounts.own = crate::accounts::OwnAddresses::default();
    app.ask_own_addresses(id);
    until(&mut app, "on its page", |app| app.accounts.own.suggested.iter().any(|s| s.address == ALIAS));
    a_while(&mut app);
    assert_eq!(app.accounts.note, None);
}
fn until_synced(app: &mut App) -> String {
    until(app, "its mail is here", |app| app.mail.directory().accounts.iter().any(|a| a.info.kind == "imap" && a.last_synced_ms.is_some() && a.sync == inbox_api::SyncState::Idle));
    app.mail.directory().accounts.iter().find(|a| a.info.kind == "imap").expect("the account").info.id.clone()
}

/// Nothing to ask: no empty step, and nothing later.
#[test]
fn an_account_with_one_address_is_not_asked() {
    let Some(mut server) = Server::start("one") else { return };
    server.sent_from(USER, 2);
    let mut app = adding(&server);
    until(&mut app, "added", |app| !sheet(app));
    assert!(app.accounts.asking.is_none());
    until(&mut app, "looked at once more, with its mail here", |app| app.accounts.asked.len() == 1);
    assert_eq!(app.accounts.note, None);
}

/// Long enough for the mail to be looked at and a note to come.
fn a_while(app: &mut App) {
    for _ in 0..20 {
        app.settle(Duration::from_millis(20));
        app.addresses_tick();
    }
}
/// The app closed and opened again on the same mail, with the window's state as `frame` says.
fn restarted(mut app: App, frame: Option<crate::store::Frame>) -> App {
    let path = app.profile.path.clone();
    app.profile.disposable = false;
    app.take_engine().expect("an engine").join();
    drop(app);
    let mut app = App::new(Saved { frame, ..Saved::default() }, Store::memory(), Profile { path, fixture: true, disposable: true }, true, Instant::now());
    app.coached = true;
    app.settle(Duration::from_secs(20));
    app
}

/// A server that takes its time: the account shows without waiting for it, and it's asked about in a
/// note when its mail is here. The note is there again after a restart, until it's answered.
#[test]
fn a_slow_server_is_asked_about_later_until_it_is_answered() {
    let Some(mut server) = Server::start("slow") else { return };
    server.sent_from(ALIAS, 2);
    // The lines alone are held back; everything else is as quick as ever.
    server.ask(json!({"do": "hold", "asked": "LIST-ID", "in": "Sent"}));
    let mut app = adding(&server);
    until(&mut app, "looking", |app| app.accounts.asking.is_some());
    let waited = until(&mut app, "goes on", |app| app.accounts.asking.is_none());
    assert!(waited < crate::accounts::ASK_GIVEN_UP + Duration::from_secs(1), "{waited:?}");
    assert!(!sheet(&app));
    until(&mut app, "asked later", |app| app.accounts.note.is_some());
    assert!(app.accounts.asked.is_empty());
    let left = app.panes();
    let mut app = restarted(app, Some(left));
    until(&mut app, "asked again", |app| app.accounts.note.is_some());
    // Don't ask again.
    let id = app.accounts.note.clone().expect("the note");
    app.addresses_answered(&id);
    assert_eq!((app.accounts.note.as_ref(), app.accounts.asked.as_slice()), (None, [id.clone()].as_slice()));
    a_while(&mut app);
    assert_eq!(app.accounts.note, None, "asked twice");
    let left = app.panes();
    let mut app = restarted(app, Some(left));
    a_while(&mut app);
    assert_eq!(app.accounts.note, None, "asked again after a restart");
    app.ask_own_addresses(id);
    until(&mut app, "still on its page", |app| app.accounts.own.suggested.iter().any(|s| s.address == ALIAS));
}

/// An account from before the app could ask (its saved state says nothing of it) gets the note too.
#[test]
fn an_account_that_was_here_before_is_asked_about() {
    let Some(mut server) = Server::start("before") else { return };
    server.sent_from(ALIAS, 2);
    let mut app = adding(&server);
    until(&mut app, "asked", asks);
    app.step(Event::CloseOverlay);
    app.overlay_moved(&Overlay::AddAccount { from_settings: false });
    until_synced(&mut app);
    let mut app = restarted(app, None);
    until(&mut app, "asked about", |app| app.accounts.note.is_some());
    assert_eq!(app.accounts.found.values().copied().collect::<Vec<_>>(), [1]);
    assert_eq!(from_lists(&app), [USER], "nothing is added by itself");
}

/// The first run in its window, up to the add account form filled in on its page.
struct FirstRun {
    rt: Runtime<App>,
    now: f64,
}
impl FirstRun {
    fn new(server: &Server) -> Self {
        let mut run = Self { rt: Runtime::new(opened(server, "first-run"), crate::shell::view, (920.0, 740.0), Env::new(true, 1.0)), now: 0.0 };
        run.rt.on_key = Some(on_key);
        run.until("the first run's page", |app| app.onboard.shown);
        run.rt.state.onboard.stage = crate::onboard::Stage::Other;
        fill_in(&mut run.rt.state, server);
        run
    }
    fn frame(&mut self) {
        self.rt.state.settle(Duration::from_millis(20));
        self.now += 0.02;
        let now = self.now;
        self.rt.update(|s, tx| {
            poll(s, now, tx);
        });
        self.rt.frame(0.02);
    }
    fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let began = Instant::now();
        while !done(&self.rt.state) {
            let s = &self.rt.state;
            assert!(began.elapsed() < Duration::from_secs(40), "{what}: {:?}, page {:?} {:?}, asking {:?}", s.accounts.form.status, s.onboard.shown, s.onboard.stage, s.accounts.asking);
            self.frame();
        }
    }
    /// Asked, on the page. False: the computer was too busy for the lines to be read within the time an
    /// account waits for them, and it went on without, as it should.
    fn asked_in_time(&mut self) -> bool {
        let looked = std::cell::Cell::new(None);
        self.until("asked", |app| {
            looked.set(looked.get().or(app.accounts.asking.as_ref().map(|a| a.since)));
            asks(app) || app.onboard.setup.is_some()
        });
        let s = &self.rt.state;
        if asks(s) && s.onboard.shown {
            return true;
        }
        let waited = looked.get().map(|at| at.elapsed());
        assert!(waited.is_some_and(|w| w >= crate::accounts::ASK_WITHIN), "the setup came without the question: looked for {waited:?}, can send {:?}", s.mail.directory().accounts.first().map(|a| a.rights.can_send));
        eprintln!("SKIPPED: the lines took {waited:?}");
        false
    }
    fn at(&self, key: &str) -> Vec<(f32, f32)> {
        self.rt.elements().into_iter().filter(|e| !e.exiting && e.key.as_deref() == Some(key)).map(|e| (e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0)).collect()
    }
}

/// On the first run it is asked on the first run's page, before the inbox comes in.
#[test]
fn the_first_run_asks_on_its_own_page() {
    let Some(mut server) = Server::start("firstrun") else { return };
    server.sent_from(ALIAS, 2);
    let mut run = FirstRun::new(&server);
    // The page never gives way to the inbox before that.
    if !run.asked_in_time() {
        return;
    }
    for _ in 0..5 {
        run.frame();
    }
    let buttons = run.at("own-addresses-add");
    assert_eq!((buttons.len(), run.at("onboard-page").len()), (1, 1), "once, on the page and no sheet over it");
    let (x, y) = buttons[0];
    run.rt.pointer_move(x, y);
    run.rt.pointer_down(x, y);
    run.rt.pointer_up(x, y);
    run.until("the setup", |app| app.onboard.setup.is_some());
    assert!(run.rt.state.accounts.asking.is_none() && !sheet(&run.rt.state));
    run.until("in From", |app| from_lists(app).contains(&ALIAS.to_owned()));
}

/// On a busy computer the account is added, listed and set up within one frame of the window: the page
/// stays for the question all the same.
#[test]
fn the_first_runs_page_stays_when_everything_comes_at_once() {
    let Some(mut server) = Server::start("firstbusy") else { return };
    server.sent_from(ALIAS, 2);
    let mut run = FirstRun::new(&server);
    until(&mut run.rt.state, "set up, with no frame drawn", |app| app.accounts.asking.is_some() && app.accounts.added.is_none());
    if !run.asked_in_time() {
        return;
    }
    // (The page's parts come in one after another.)
    for _ in 0..50 {
        run.frame();
        assert!(run.rt.state.onboard.shown && run.rt.state.onboard.setup.is_none(), "the page gave way");
    }
    assert_eq!(run.at("own-addresses-add").len(), 1);
}

/// Nothing to ask, or not in time: the setup begins, with no sheet over it. The window wakes by itself
/// for that.
#[test]
fn the_first_run_goes_on_without_an_answer() {
    let Some(mut server) = Server::start("firstslow") else { return };
    server.sent_from(ALIAS, 2);
    server.ask(json!({"do": "hold", "asked": "LIST-ID", "in": "Sent"}));
    let mut run = FirstRun::new(&server);
    run.until("looking", |app| app.accounts.asking.is_some());
    run.frame();
    let due = run.rt.wake_deadline().expect("it wakes by itself");
    assert!(due <= run.now + crate::accounts::ASK_GIVEN_UP.as_secs_f64() + 0.1, "{due}");
    run.until("the setup", |app| app.onboard.setup.is_some());
    assert!(run.rt.state.accounts.asking.is_none() && !sheet(&run.rt.state));
}

/// From Connected on, the account's mail is behind the page: no key gets there, and closing the app
/// leaves its setup for the next launch.
#[test]
fn nothing_gets_past_the_question_to_the_mail_behind() {
    let Some(mut server) = Server::start("firstkeys") else { return };
    server.sent_from(ALIAS, 2);
    let mut run = FirstRun::new(&server);
    assert_eq!(run.rt.state.panes().setting_up, None);
    run.until("connected", |app| app.onboard.connected_at.is_some());
    assert!(run.rt.state.panes().setting_up.is_some(), "its setup is still to come");
    let press = |run: &mut FirstRun, key: rune::Key, cmd: bool| {
        run.rt.key(KeyEvent { key, mods: rune::Mods { cmd, ..rune::Mods::default() } });
        run.frame();
    };
    run.until("asked", asks);
    run.until("its mail", |app| !app.mail.list().is_empty());
    for _ in 0..50 {
        run.frame();
    }
    let holds = |run: &FirstRun| run.rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key);
    assert_eq!(holds(&run), Some(format!("own-address-pick-{ALIAS}")), "the keys are the question's");
    // A key pressed just as it came had called that off: Return gives them back, and does no more.
    run.rt.update(|_, tx| tx.blur());
    run.frame();
    assert_eq!(holds(&run), None);
    press(&mut run, rune::Key::Enter, false);
    run.frame();
    assert_eq!(holds(&run), Some(format!("own-address-pick-{ALIAS}")));
    // Return pressed twice on the password, and then whatever is within reach.
    let ticked = |run: &FirstRun| run.rt.state.accounts.own.suggested.iter().map(|s| run.rt.state.accounts.own.ticked(s)).collect::<Vec<_>>();
    // (Not its rows: mail is still coming in, and being sorted.)
    let place = |run: &FirstRun| {
        let mail = &run.rt.state.mail;
        (mail.list().active_tab, mail.route().clone(), mail.cursor_shown(), mail.open_key().cloned(), mail.finder().is_some())
    };
    let (before, there) = (ticked(&run), place(&run));
    press(&mut run, rune::Key::Enter, false);
    press(&mut run, rune::Key::Enter, false);
    for key in ["j", "e", "c", "r", "#", "/", "?", "z", "1", "l", "2", "f", "n"] {
        press(&mut run, rune::Key::Text(key.into()), false);
    }
    press(&mut run, rune::Key::Down, false);
    press(&mut run, rune::Key::Enter, false);
    for key in ['k', ',', 'n', '1'] {
        press(&mut run, rune::Key::Command(key), true);
    }
    let s = &run.rt.state;
    assert!(asks(s) && s.accounts.own.saving.is_none() && s.onboard.shown);
    assert_eq!(ticked(&run), before);
    assert_eq!(place(&run), there, "the list behind it moved");
    assert!(s.composer.draft.is_none() && !s.mail.unified_chat.open && matches!(s.mail.notice(), Notice::None));
    assert!(matches!(s.mail.overlay(), Overlay::None | Overlay::AddAccount { .. }), "{:?}", s.mail.overlay());
    // Escape is Skip, and the setup follows.
    press(&mut run, rune::Key::Escape, false);
    run.until("the setup", |app| app.onboard.setup.is_some());
    assert_eq!(run.rt.state.accounts.asked.len(), 1);
    assert!(run.rt.state.panes().setting_up.is_some());
    for _ in 0..50 {
        run.frame();
    }
    assert_eq!(holds(&run).as_deref(), Some("setup-next-pour"), "and then the setup's, for one press of Return");
}

/// Looking into Settings while it's asked is no answer: the note asks later. (The add account form may be
/// open under the page or not.)
#[test]
fn settings_over_the_question_are_no_answer() {
    for (name, form) in [("overform", true), ("overpage", false)] {
        let Some(mut server) = Server::start(name) else { return };
        server.sent_from(ALIAS, 2);
        let mut run = FirstRun::new(&server);
        run.until("asked", asks);
        assert!(!sheet(&run.rt.state));
        if form {
            // As the first run opens it at launch.
            run.rt.state.mail.step(Event::AddAccount, 0.0);
        }
        run.rt.update(|s, tx| s.send(Event::OpenSettings, tx));
        run.until("the setup", |app| app.onboard.setup.is_some());
        let s = &run.rt.state;
        assert!(s.accounts.asking.is_none() && s.accounts.asked.is_empty() && *s.mail.overlay() == Overlay::Settings, "{name}");
        run.until("found for the note", |app| !app.accounts.found.is_empty());
    }
}

/// Adding from Settings over the setup, the form filled in and Add pressed.
fn adding_over_the_setup(server: &Server) -> App {
    let mut app = opened(server, "profile");
    app.onboard.resume_setup();
    app.step(Event::OpenSettings);
    app.step(Event::AddAccount);
    assert_eq!(*app.mail.overlay(), Overlay::AddAccount { from_settings: true });
    fill_in(&mut app, server);
    app
}
fn sheet_closed(app: &mut App) {
    let before = app.mail.overlay().clone();
    app.step(Event::CloseOverlay);
    app.overlay_moved(&before);
    assert_eq!(*app.mail.overlay(), Overlay::Settings);
}

/// Over the setup the sheet is a sheet as ever: closed early, nothing is asked out of sight, and nothing
/// waits in the way of the next account.
#[test]
fn a_sheet_over_the_setup_closed_early_leaves_it_to_the_note() {
    let Some(mut server) = Server::start("setupearly") else { return };
    server.sent_from(ALIAS, 2);
    let mut app = adding_over_the_setup(&server);
    sheet_closed(&mut app);
    until(&mut app, "found for the note", |app| {
        assert!(app.accounts.asking.is_none(), "asked where nobody sees it");
        !app.accounts.found.is_empty()
    });
    assert!(!app.onboard.added_here && app.accounts.asked.is_empty());
    app.step(Event::AddAccount);
    assert_eq!(crate::parts::accounts::form_title(&app.accounts), "Add an account");
}

/// And closed on the question it's a Skip, though Settings is what comes back.
#[test]
fn a_question_closed_over_the_setup_is_skipped() {
    let Some(mut server) = Server::start("setupskip") else { return };
    server.sent_from(ALIAS, 2);
    let mut app = adding_over_the_setup(&server);
    until(&mut app, "asked", asks);
    sheet_closed(&mut app);
    assert!(app.accounts.asking.is_none() && app.accounts.asked.len() == 1, "{:?}", app.accounts.asked);
}

/// The launch takes a computer with nobody signed in for a first run, and it may still have accounts: another
/// one's, linked. Nothing was added on the page, so it gives way to the inbox, with no setup, now or later.
#[test]
fn an_account_that_is_only_listed_begins_no_setup() {
    let Some(mut server) = Server::start("linked") else { return };
    server.sent_from(ALIAS, 2);
    let mut app = adding(&server);
    until(&mut app, "listed", |app| app.mail.directory().own());
    let mut app = restarted(app, None);
    (app.onboard.expected, app.onboard.shown) = (true, true);
    let mut run = FirstRun { rt: Runtime::new(app, crate::shell::view, (1180.0, 760.0), Env::new(true, 1.0)), now: 0.0 };
    for _ in 0..80 {
        run.frame();
        assert!(run.rt.state.onboard.setup.is_none(), "a setup for an account that was here");
    }
    let s = &run.rt.state;
    assert!(s.mail.directory().own(), "the account is listed: ready {}, {:?}", s.mail.directory().ready, s.mail.directory().accounts.iter().map(|a| (&a.info.id, &a.info.kind)).collect::<Vec<_>>());
    assert!(!s.onboard.shown, "the page stays: expected {}, connected {:?}", s.onboard.expected, s.onboard.connected_at);
    assert_eq!(s.panes().setting_up, None);
}

/// Removed and added again, it's asked about again, after a restart too.
#[test]
fn an_account_added_again_is_a_new_question() {
    let Some(mut server) = Server::start("anew") else { return };
    server.sent_from(ALIAS, 2);
    let mut app = adding(&server);
    until(&mut app, "asked", asks);
    app.asked_addresses(true);
    let id = until_synced(&mut app);
    assert_eq!(app.panes().addresses_asked.len(), 1);
    app.submit(Command::Remove(id.clone()), Pending::Remove(id)).expect("sent");
    until(&mut app, "removed", |app| !app.mail.directory().own());
    until(&mut app, "forgotten", |app| app.accounts.asked.is_empty());
    assert!(app.panes().addresses_asked.is_empty());
    app.step(Event::AddAccount);
    fill_in(&mut app, &server);
    until(&mut app, "asked again", asks);
}

/// Answered on another computer or in another window, there is nothing left to ask here either.
#[test]
fn a_note_answered_elsewhere_goes() {
    let Some(mut server) = Server::start("elsewhere") else { return };
    server.sent_from(ALIAS, 2);
    let mut app = adding(&server);
    app.step(Event::CloseOverlay);
    app.overlay_moved(&Overlay::AddAccount { from_settings: false });
    until(&mut app, "the note", |app| app.accounts.note.is_some());
    let account = app.accounts.note.clone().expect("the note");
    // Not by this window: it only hears of the change.
    let confirm = vec![inbox_api::mail::OwnAddress { address: ALIAS.into(), name: None }];
    app.engine.as_mut().expect("an engine").submit(Command::ChangeAddresses { account, confirm, drop: vec![] }).expect("sent");
    until(&mut app, "gone", |app| app.accounts.note.is_none());
    assert!(app.accounts.found.is_empty());
}

/// The sheet closed while the sign-in is still being checked: nothing is asked out of sight, Add an
/// account opens on its form, and the note comes.
#[test]
fn a_sheet_closed_early_leaves_it_to_the_note() {
    let Some(mut server) = Server::start("closedearly") else { return };
    server.sent_from(ALIAS, 2);
    let mut app = adding(&server);
    app.step(Event::CloseOverlay);
    app.overlay_moved(&Overlay::AddAccount { from_settings: false });
    until(&mut app, "added", |app| {
        assert!(app.accounts.asking.is_none(), "asked where nobody sees it");
        app.mail.directory().own() && app.accounts.added.as_ref().is_none_or(|a| a.shown)
    });
    until(&mut app, "the note", |app| app.accounts.note.is_some());
    app.step(Event::AddAccount);
    assert_eq!(crate::parts::accounts::form_title(&app.accounts), "Add an account");
}
