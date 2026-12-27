//! A window on the real service with the demo's mail, let in as this computer's own app or with a one-use
//! code, as another device is.

use super::questions::Ran;
use super::*;
use inbox_client::Target;
use inbox_server::{local::call, registration, service};

/// The service on a profile of its own, until the test is over.
pub(super) struct Service {
    pub(super) path: std::path::PathBuf,
    runs: Option<std::thread::JoinHandle<i32>>,
}
impl Service {
    pub(super) fn start(name: &str) -> Service {
        let path = std::env::temp_dir().join(format!("inbox-{name}-{}", std::process::id()));
        let options = crate::backend::options(&Profile { path: path.clone(), fixture: true, disposable: true }, true);
        let runs = Some(std::thread::spawn(move || service::run(service::Config { options, version: "test".into(), quiet: None })));
        let service = Service { path, runs };
        let until = Instant::now() + Duration::from_secs(30);
        while call(&service.path, "GET", "/api/info", None).is_err() {
            assert!(Instant::now() < until, "the service didn't start");
            std::thread::sleep(Duration::from_millis(20));
        }
        service
    }
    /// Let in as this computer's own app, or as another device.
    pub(super) fn target(&self, own: bool) -> Target {
        let here = registration::read(&self.path).expect("the service's address");
        let token = if own {
            here.secret
        } else {
            let code = call(&self.path, "POST", "/api/pair", None).expect("a code");
            let session = call(&self.path, "POST", code["path"].as_str().expect("its path"), Some(&serde_json::json!({ "device": "Another device" }))).expect("let in");
            session["token"].as_str().expect("a token").to_owned()
        };
        Target::new(format!("{}/api/connect", here.url.replacen("http://", "ws://", 1)), Some(token))
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        let _asked = call(&self.path, "POST", "/api/service/stop", None);
        if let Some(runs) = self.runs.take() {
            let _ended = runs.join();
        }
        let _gone = std::fs::remove_dir_all(&self.path);
    }
}

/// A window on that service, once it has said hello.
pub(super) fn window(name: &str, target: Target, path: &std::path::Path) -> (Ran, String) {
    let mut ran = Ran::new(name);
    let account = ran.rt.state.mail.directory().accounts.first().expect("the demo's accounts").info.id.clone();
    let _embedded = ran.rt.state.engine.replace(Mailer::to(target, path));
    let until = Instant::now() + Duration::from_secs(30);
    while ran.rt.state.engine.as_ref().and_then(Mailer::service).is_none() {
        assert!(Instant::now() < until, "no hello");
        std::thread::sleep(Duration::from_millis(10));
    }
    ran.send(Event::OpenSettings);
    ran.rt.state.accounts.detail = Some(account.clone());
    (ran, account)
}
