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
        Arc, OnceLock,
    },
};

/// Whether the client waiting for the reply has gone. Must be quick: a render wait asks every few milliseconds.
pub type HangUp = Arc<dyn Fn() -> bool + Send + Sync>;

/// Who cancelled a request, for what its client is told.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum By {
    User,
    Agent,
    /// The client that made it: MCP's `notifications/cancelled` (B160).
    Client,
}
/// Stops one request. The first cancel is the one that counts.
#[derive(Default)]
pub struct Token {
    /// Shared with exports, which take a plain flag.
    stop: Arc<AtomicBool>,
    by: OnceLock<By>,
}
impl Token {
    pub fn cancel(&self, by: By) {
        let _ = self.by.set(by);
        self.stop.store(true, Ordering::Release);
    }
    pub fn cancelled_by(&self) -> Option<By> {
        self.by.get().copied()
    }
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

/// The tools that look for a cancel while they work. The rest are over at once, or are edits that must finish whole. The ones that analyse
/// music and then edit can be cancelled until the edit starts; for a plugin's tools only the wait ends.
pub fn can_cancel(tool: &str) -> bool {
    matches!(tool, "sequence_render" | "preview3d_video" | "library_export_fseq" | "effect_gallery" | "controller_action")
        || tool.starts_with("plugin__")
        || crate::studio_sequence::is_long_output(tool)
        || crate::studio_sequence::analyses_music(tool)
}

/// An error once this thread's request has been cancelled.
pub fn check() -> Result<(), String> {
    CURRENT.with_borrow(|current| match current {
        Some(c) if c.token.stop.load(Ordering::Acquire) => Err(match c.token.cancelled_by() {
            Some(By::Agent) => "Cancelled by an agent (agent_request_cancel)",
            Some(By::Client) => "Cancelled by the client (notifications/cancelled)",
            Some(By::User) | None => "Cancelled by the user in Agent Activity; ask before running it again",
        }
        .into()),
        _ => Ok(()),
    })
}
/// `check` for an inner loop that can't return its error: it leaves early, and whoever called it checks.
pub(crate) fn stopped() -> bool {
    CURRENT.with_borrow(|current| current.as_ref().is_some_and(|c| c.token.stop.load(Ordering::Acquire)))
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
        Self::begin_with(core, client, tool, hang_up, Arc::default())
    }
    /// `begin` with a token its client may hold, and may have cancelled already. A tool that can't be cancelled never hears of it.
    pub fn begin_with(core: &Arc<AppCore>, client: &str, tool: &str, hang_up: Option<HangUp>, token: Arc<Token>) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let token = if can_cancel(tool) { token } else { Arc::default() };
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
            running.token.cancel(by);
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
