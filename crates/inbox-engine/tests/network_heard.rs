//! The computer's network, as the engine is told it: whoever shows the mail hears of every change,
//! also where nothing else about the accounts changes with it.
use std::time::{Duration, Instant};

use inbox_api::{Answer, Command, Event, NetworkPath, Notice};
use inbox_engine::{Engine, Options};

fn next(engine: &mut Engine) -> Option<Event> {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if let Some(e) = engine.try_event() {
            return Some(e);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    None
}

#[test]
fn every_change_of_the_network_is_heard_of() {
    let profile = std::env::temp_dir().join(format!("network-heard-{}", std::process::id()));
    // A run that died left its folder behind, and Windows gives its number again.
    let _left = std::fs::remove_dir_all(&profile);
    let mut options = Options::new(&profile);
    options.fixture = true;
    options.demo = false;
    options.network_path = NetworkPath::Unmetered;
    let mut engine = Engine::start(options, || {}).expect("start");
    while !matches!(next(&mut engine).expect("ready"), Event::Ready) {}
    for path in [NetworkPath::Offline, NetworkPath::Unmetered, NetworkPath::Offline] {
        engine.submit(Command::NetworkChanged(path)).expect("told");
        loop {
            match next(&mut engine) {
                Some(Event::Notice(Notice::Changed { directory: true, .. })) => break,
                Some(_) => {}
                None => panic!("nobody heard of {path:?}"),
            }
        }
        let id = engine.submit(Command::Directory).expect("asked");
        loop {
            match next(&mut engine).expect("the directory") {
                Event::Reply { id: got, result: Ok(Answer::Directory(d)) } if got == id => {
                    assert_eq!(d.network, path);
                    break;
                }
                _ => {}
            }
        }
    }
    engine.join();
    let _gone = std::fs::remove_dir_all(&profile);
}
