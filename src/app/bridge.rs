//! Between the agent and the window: events go to the window, typed requests come back.

use std::sync::atomic::AtomicBool;

use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use crate::voice::Event;

/// The window (`ui`), when there is one: it receives every logged event, and sends typed requests.
// ponytail: process-wide, one session per process; pass handles if there are ever two.
pub static UI: std::sync::OnceLock<std::sync::mpsc::Sender<Value>> = std::sync::OnceLock::new();
pub(crate) static TYPED: std::sync::OnceLock<UnboundedSender<Event>> = std::sync::OnceLock::new();

/// The app window is up (it fills the screen). The agent minimizes it before looking at or acting
/// on the desktop; the window sets this again when it gets focus.
pub static WINDOW_UP: AtomicBool = AtomicBool::new(false);

/// Set once the agent follows window focus: the app window waits for this before it takes the focus.
pub static WATCHING: std::sync::OnceLock<()> = std::sync::OnceLock::new();

/// "Stop" from a button, a typed word or another program: ends the running request at once.
pub static STOP: AtomicBool = AtomicBool::new(false);

/// What the agent is doing, for `status` from other programs: every event passes through `ui_send`.
pub static NOW: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(None);

pub fn ui_send(v: Value) {
    match v["event"].as_str() {
        Some("typed" | "heard" | "ask" | "action") => *NOW.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.clone()),
        Some("end" | "ignored" | "stopped") => *NOW.lock().unwrap_or_else(|e| e.into_inner()) = None,
        _ => {}
    }
    if let Some(tx) = UI.get() {
        let _ = tx.send(v);
    }
}

/// Give the agent a request from another program. Its outcome comes back on the channel. It is never
/// taken as an answer to "Do it?": only the person at the computer can allow a risky step.
pub fn send_task(text: String) -> Option<tokio::sync::oneshot::Receiver<Value>> {
    let (reply, rx) = tokio::sync::oneshot::channel();
    TYPED.get()?.send(Event::Task { text, reply }).ok()?;
    Some(rx)
}

/// A request typed in the window (also "y"/"n" for a confirmation).
pub fn send_typed(text: String) {
    if let Some(tx) = TYPED.get() {
        let _ = tx.send(Event::Typed(text));
    }
}
