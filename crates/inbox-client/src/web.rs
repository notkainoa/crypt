//! The transport: the browser's WebSocket, its callbacks kept alive for the client, and a
//! reconnect on a timer. Sign-in is the session cookie the page already has.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use js_sys::Function;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use web_sys::{BinaryType, MessageEvent, WebSocket};

use inbox_api::wire::{ClientMessage, FRAME_LIMIT};
use inbox_api::{Command, Event, Fault};

use crate::{AI_ASK, Link, Out, Shared, Step, Target};

/// The first wait before another attempt, doubled each close.
const WAIT_MS: u32 = 100;
/// The longest wait between attempts.
const MAX_WAIT_MS: u32 = 5_000;
/// Closes before a socket ever opened that may mean no credential this service takes: /api/info
/// says, and until it does the link keeps trying.
const FAILS: u32 = 2;

/// The socket, its waiting commands and the timers that keep a connection coming back.
pub(crate) struct Transport {
    web: Rc<Web>,
}

impl Transport {
    pub(crate) fn connect(target: Target, shared: Arc<Shared>) -> Transport {
        // The token stays unused: the browser sends its session cookie with the socket.
        let web = Rc::new(Web {
            shared,
            url: target.url,
            socket: RefCell::new(None),
            queue: RefCell::new(VecDeque::new()),
            opened: Cell::new(false),
            asked_ai: Cell::new(false),
            fails: Cell::new(0),
            wait_ms: Cell::new(WAIT_MS),
            timer: Cell::new(None),
            handlers: RefCell::new(None),
        });
        *web.handlers.borrow_mut() = Some(Handlers::new(&web));
        web.open();
        Transport { web }
    }

    /// Queues a command (it goes when the service has said hello) or closes the link.
    pub(crate) fn send(&self, out: Out) -> bool {
        match out {
            Out::Command(message) => {
                self.web.queue(message);
                true
            }
            Out::Stop => {
                self.web.close();
                true
            }
        }
    }

    /// A page has no thread to wait for: the socket closes in this call.
    pub(crate) fn stop_within(&mut self, limit: Duration) -> bool {
        let _limit = limit;
        self.web.shared.ended()
    }

    /// Nothing to wait for: a page's socket closes in shutdown.
    pub(crate) fn join(&mut self) {}
}

struct Web {
    shared: Arc<Shared>,
    url: String,
    socket: RefCell<Option<WebSocket>>,
    /// Frames waiting to go, in the order they were asked for. Before hello, or while a new
    /// socket connects, they wait here.
    queue: RefCell<VecDeque<(u64, String)>>,
    /// Whether this socket fired open: a close before it never reached the service's upgrade.
    opened: Cell<bool>,
    /// Whether `Command::AiSubscribe` has been sent on the current connection.
    asked_ai: Cell<bool>,
    /// How many connections in a row closed before opening.
    fails: Cell<u32>,
    wait_ms: Cell<u32>,
    /// The reconnect timer waiting in the page, so it can be cancelled.
    timer: Cell<Option<i32>>,
    handlers: RefCell<Option<Handlers>>,
}

impl Web {
    /// Opens a socket to the target; the callbacks are the same for every connection.
    fn open(self: &Rc<Self>) {
        self.cancel_retry();
        if self.shared.closing() || self.shared.ended() {
            return;
        }
        let socket = match WebSocket::new(&self.url) {
            Ok(socket) => socket,
            Err(_) => {
                // A target the browser will not take is not something a retry mends.
                self.shared.post(Event::StartupFailed(Fault::Invalid));
                self.shared.finish();
                return;
            }
        };
        socket.set_binary_type(BinaryType::Arraybuffer);
        if let Some(handlers) = self.handlers.borrow().as_ref() {
            socket.set_onopen(handlers.open.as_js_value().dyn_ref::<Function>());
            socket.set_onmessage(handlers.message.as_js_value().dyn_ref::<Function>());
            socket.set_onclose(handlers.close.as_js_value().dyn_ref::<Function>());
        }
        self.opened.set(false);
        self.asked_ai.set(false);
        *self.socket.borrow_mut() = Some(socket);
    }

    /// Queues one command, serialised here (a page has no transport thread to do it on).
    fn queue(&self, message: ClientMessage) {
        let id = message.id;
        match serde_json::to_string(&message) {
            Ok(text) if text.len() <= FRAME_LIMIT => {
                self.queue.borrow_mut().push_back((id, text));
                self.flush();
            }
            // A command that cannot be a frame is refused now rather than lost.
            _ => self.shared.reply(id, Err(Fault::Invalid)),
        }
    }

    /// Sends what waits, in order, once the service has said hello.
    fn flush(&self) {
        if !self.shared.is_open() {
            return;
        }
        let Some(socket) = self.socket.borrow().as_ref().cloned() else { return; };
        // Aplos pushes, once on each connection (an older service answers Invalid, unheard).
        if !self.asked_ai.get() {
            self.asked_ai.set(true);
            let message = ClientMessage {
                id: AI_ASK,
                at: None,
                key: None,
                command: Command::AiSubscribe,
            };
            if let Ok(text) = serde_json::to_string(&message)
                && socket.send_with_str(&text).is_err()
            {
                self.lost();
                return;
            }
        }
        loop {
            let next = self.queue.borrow_mut().pop_front();
            let Some((id, text)) = next else { break; };
            // Written before it leaves: a failed link answers it Closed.
            self.shared.sent(id);
            if socket.send_with_str(&text).is_err() {
                self.lost();
                return;
            }
        }
    }

    /// The link is gone but the service may be back: tell the requests already sent their
    /// answers will not come, and open another socket later.
    fn lost(&self) {
        self.drop_socket();
        self.shared.lost();
        self.shared.set_link(Link::Lost);
        self.retry_later();
    }

    /// Asks the page to open another socket after the wait, which doubles up to MAX_WAIT_MS.
    fn retry_later(&self) {
        if self.shared.closing() || self.shared.ended() {
            return;
        }
        let Some(window) = web_sys::window() else { return; };
        let retry = self.handlers.borrow().as_ref().and_then(|handlers| handlers.retry.as_js_value().dyn_ref::<Function>().cloned());
        let Some(retry) = retry else { return; };
        let wait = self.wait_ms.get();
        self.wait_ms.set((wait * 2).min(MAX_WAIT_MS));
        if let Ok(timer) = window.set_timeout_with_callback_and_timeout_and_arguments_0(&retry, wait as i32) {
            self.timer.set(Some(timer));
        }
    }

    /// Cancels a reconnect that has not fired yet: another attempt started, or the client is
    /// going, and a callback after its closure is dropped would throw.
    fn cancel_retry(&self) {
        if let Some(timer) = self.timer.take()
            && let Some(window) = web_sys::window()
        {
            window.clear_timeout_with_handle(timer);
        }
    }

    /// Closes this socket for good: its callbacks go first, so its close is not taken for a
    /// connection to retry.
    fn drop_socket(&self) {
        if let Some(socket) = self.socket.borrow_mut().take() {
            socket.set_onopen(None);
            socket.set_onmessage(None);
            socket.set_onclose(None);
            let _closed = socket.close();
        }
    }

    /// The client is finished: close the link and let try_event say Stopped.
    fn close(&self) {
        self.cancel_retry();
        self.drop_socket();
        self.shared.finish();
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        self.cancel_retry();
        self.drop_socket();
        let _handlers = self.handlers.take();
    }
}

/// Whether the service answers that this page isn't signed in.
async fn refused() -> bool {
    let Some(window) = web_sys::window() else { return false };
    match wasm_bindgen_futures::JsFuture::from(window.fetch_with_str("/api/info")).await {
        Ok(response) => response.dyn_into::<web_sys::Response>().is_ok_and(|r| r.status() == 401 || r.status() == 403),
        Err(_) => false,
    }
}

/// The socket's callbacks, kept for the client's life and used by every connection. They hold
/// the link weakly: the client owns them, and they must not keep it alive.
struct Handlers {
    open: Closure<dyn FnMut()>,
    message: Closure<dyn FnMut(MessageEvent)>,
    close: Closure<dyn FnMut()>,
    retry: Closure<dyn FnMut()>,
}

impl Handlers {
    fn new(web: &Rc<Web>) -> Handlers {
        let opening = Rc::downgrade(web);
        let open = Closure::<dyn FnMut()>::own_aborting(move || {
            let Some(web) = opening.upgrade() else { return; };
            web.opened.set(true);
            web.fails.set(0);
            web.wait_ms.set(WAIT_MS);
        });
        let incoming = Rc::downgrade(web);
        let message = Closure::<dyn FnMut(MessageEvent)>::own_aborting(move |event: MessageEvent| {
            let Some(web) = incoming.upgrade() else { return; };
            let Some(text) = event.data().as_string() else { return; };
            match web.shared.receive(&text) {
                Step::Next => web.flush(),
                Step::Lost => web.lost(),
                Step::End => {
                    web.drop_socket();
                    web.shared.finish();
                }
            }
        });
        let closing = Rc::downgrade(web);
        let close = Closure::<dyn FnMut()>::own_aborting(move || {
            let Some(web) = closing.upgrade() else { return; };
            if web.shared.closing() || web.shared.ended() {
                web.drop_socket();
                return;
            }
            if !web.opened.get() {
                let fails = web.fails.get() + 1;
                web.fails.set(fails);
                if fails >= FAILS {
                    // Refused, or not reached (asleep, offline, restarting)? Only an answer says.
                    let asking = Rc::downgrade(&web);
                    wasm_bindgen_futures::spawn_local(async move {
                        let refused = refused().await;
                        if let Some(web) = asking.upgrade()
                            && refused
                            && !web.shared.ended()
                        {
                            web.cancel_retry();
                            web.drop_socket();
                            web.shared.set_link(Link::Unauthorized);
                            web.shared.finish();
                        }
                    });
                }
            }
            web.lost();
        });
        let retrying = Rc::downgrade(web);
        let retry = Closure::<dyn FnMut()>::own_aborting(move || {
            let Some(web) = retrying.upgrade() else { return; };
            web.open();
        });
        Handlers { open, message, close, retry }
    }
}
