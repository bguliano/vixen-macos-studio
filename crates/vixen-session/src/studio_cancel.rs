//! Stopping an agent's running request (B155). Each MCP connection runs its calls on its own thread, so the running request is that
//! thread's: long commands call `check` between steps and pass its error on. On any other thread (the window's own commands) nothing
//! is ever cancelled.
use super::StudioDisplay;
use crate::app::AppCore;
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    marker::PhantomData,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

/// Whether the client waiting for the reply has gone. Must be quick: a render wait asks every few milliseconds.
pub type HangUp = Arc<dyn Fn() -> bool + Send + Sync>;

/// Who cancelled a request, for what its client is told.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum By {
    User,
    Agent,
}
#[derive(Default)]
struct Token {
    /// Shared with exports, which take a plain flag.
    stop: Arc<AtomicBool>,
    by_agent: AtomicBool,
}
/// A request being served, as Agent Activity lists it.
pub(super) struct Running {
    id: u64,
    tool: String,
    client: String,
    token: Arc<Token>,
}
impl Running {
    pub(super) fn json(&self) -> Value {
        json!({"id":self.id,"tool":self.tool,"client":self.client,"cancellable":can_cancel(&self.tool),"cancelling":self.token.stop.load(Ordering::Acquire)})
    }
    pub(super) fn tool(&self) -> &str {
        &self.tool
    }
}
struct Current {
    token: Arc<Token>,
    hang_up: Option<HangUp>,
}
thread_local! {
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
}

/// The tools that look for a cancel while they work. The rest are over at once, or are edits that must finish whole.
pub fn can_cancel(tool: &str) -> bool {
    matches!(tool, "sequence_render" | "library_export_fseq" | "effect_gallery") || crate::studio_sequence::is_long_output(tool)
}

/// An error once this thread's request has been cancelled.
pub fn check() -> Result<(), String> {
    CURRENT.with_borrow(|current| match current {
        Some(c) if c.token.stop.load(Ordering::Acquire) => Err(if c.token.by_agent.load(Ordering::Acquire) {
            "Cancelled by an agent (agent_request_cancel)".into()
        } else {
            "Cancelled by the user in Agent Activity; ask before running it again".into()
        }),
        _ => Ok(()),
    })
}
/// The flag `check` reads, for an export; never set on a thread serving no request.
pub fn flag() -> Arc<AtomicBool> {
    CURRENT.with_borrow(|current| current.as_ref().map(|c| c.token.stop.clone()).unwrap_or_default())
}
/// Whether this thread's client has disconnected, so nobody will read the reply.
pub fn client_gone() -> bool {
    let hang_up = CURRENT.with_borrow(|current| current.as_ref().and_then(|c| c.hang_up.clone()));
    hang_up.is_some_and(|gone| gone())
}

/// One request being served on this thread, from `begin` until it's dropped. Dropped without `finish` (a panic), it counts as failed.
pub struct Request {
    core: Arc<AppCore>,
    id: u64,
    tool: String,
    outcome: &'static str,
    /// It belongs to the thread that began it.
    _thread: PhantomData<*const ()>,
}
impl Request {
    pub fn begin(core: &Arc<AppCore>, client: &str, tool: &str, hang_up: Option<HangUp>) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let token = Arc::new(Token::default());
        CURRENT.set(Some(Current { token: token.clone(), hang_up }));
        core.studio_display.activity_state.lock().running.push(Running { id, tool: tool.into(), client: client.into(), token });
        core.studio_display.activity("commandStarted", tool);
        Self { core: core.clone(), id, tool: tool.into(), outcome: "commandFailed", _thread: PhantomData }
    }
    pub fn finish(mut self, succeeded: bool) {
        self.outcome = if succeeded {
            "commandFinished"
        } else if check().is_err() || (can_cancel(&self.tool) && client_gone()) {
            "commandCancelled"
        } else {
            "commandFailed"
        };
    }
}
impl Drop for Request {
    fn drop(&mut self) {
        CURRENT.set(None);
        self.core.studio_display.activity_state.lock().running.retain(|r| r.id != self.id);
        self.core.studio_display.activity(self.outcome, &self.tool);
    }
}

impl StudioDisplay {
    /// Asks a running request to stop; it ends at its next step. An error when it's already over or can't be stopped.
    pub fn cancel_request(&self, id: u64, by: By) -> Result<Value, String> {
        let request = {
            let activity = self.activity_state.lock();
            let running = activity.running.iter().find(|r| r.id == id).ok_or("That request has already finished")?;
            if !can_cancel(&running.tool) {
                return Err(format!("{} can't be cancelled; it will finish shortly", running.tool));
            }
            // The first cancel is the one the client hears about.
            if !running.token.stop.load(Ordering::Acquire) {
                running.token.by_agent.store(by == By::Agent, Ordering::Release);
                running.token.stop.store(true, Ordering::Release);
            }
            running.json()
        };
        self.activity("commandCancelling", request["tool"].as_str().unwrap_or_default());
        Ok(request)
    }
    /// The requests being served now, oldest first.
    pub fn running_requests(&self) -> Value {
        self.activity_state.lock().running.iter().map(Running::json).collect()
    }
}
