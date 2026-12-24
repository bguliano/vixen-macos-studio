//! Studio: Agent Chat (`studio/AGENT-CHAT-DESIGN.md`). One chat per app process, in `crates/studio-chat`; opening it starts
//! nothing. There are deliberately no MCP tools for any of this: an agent must not start agents, spend the user's money or
//! answer a permission question meant for them.
use crate::core::{FfiError, VixenCore};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use studio_chat::chat::Limits;
use studio_chat::{Agents, Chat, Session};

const LOGGER: &str = "Vixen.Studio.AgentChat";

struct Shared {
    root: PathBuf,
    agents: Agents,
    chat: Chat,
    observer: std::sync::Mutex<Option<Arc<dyn StudioChatObserver>>>,
}

static SHARED: OnceLock<Result<Shared, String>> = OnceLock::new();

fn shared() -> Result<&'static Shared, FfiError> {
    SHARED
        .get_or_init(|| {
            let root = studio_chat::default_root()?;
            let chat = Chat::new(Limits::default(), |line| vixen_session::logging::info(LOGGER, line));
            Ok(Shared { agents: Agents::new(&root), root, chat, observer: Default::default() })
        })
        .as_ref()
        .map_err(|why| FfiError::new(why.clone()))
}

#[uniffi::export(callback_interface)]
pub trait StudioChatObserver: Send + Sync {
    /// Something changed; called on any thread, once until the next `studio_chat_snapshot`.
    fn changed(&self);
}

#[uniffi::export]
pub fn studio_chat_observe(observer: Box<dyn StudioChatObserver>) -> Result<(), FfiError> {
    let shared = shared()?;
    let observer: Arc<dyn StudioChatObserver> = observer.into();
    *shared.observer.lock().unwrap_or_else(|p| p.into_inner()) = Some(observer.clone());
    shared.chat.observe(Some(Box::new(move || observer.changed())));
    Ok(())
}

/// The chat as JSON (`studio_chat::Chat::snapshot`), with only the items changed since `after` of chat number `chat`.
#[uniffi::export]
pub fn studio_chat_snapshot(chat: u64, after: u64) -> Result<String, FfiError> {
    Ok(shared()?.chat.snapshot(chat, after).to_string())
}

/// The agents for the setup screen (`studio_chat::Agents::list`). Asks the login shell for PATH the first time, so call it
/// off the main actor.
#[uniffi::export]
pub fn studio_chat_agents() -> Result<String, FfiError> {
    Ok(shared()?.agents.list().to_string())
}

/// Remembers the command line of an agent of the user's own.
#[uniffi::export]
pub fn studio_chat_set_custom(command: String) -> Result<(), FfiError> {
    shared()?.agents.set_custom(&command).map_err(FfiError::new)
}

/// Downloads an agent with npm, in the background. Only the Install and Update buttons call this.
#[uniffi::export]
pub fn studio_chat_install(agent: String) -> Result<(), FfiError> {
    let shared = shared()?;
    let changed = || {
        let observer = SHARED.get().and_then(|s| s.as_ref().ok()).and_then(|s| s.observer.lock().unwrap_or_else(|p| p.into_inner()).clone());
        if let Some(observer) = observer {
            observer.changed();
        }
    };
    vixen_session::logging::info(LOGGER, &format!("Installing {agent} for Agent Chat"));
    shared.agents.install(&agent, Arc::new(changed)).map_err(FfiError::new)
}

#[uniffi::export]
pub fn studio_chat_cancel_install() -> Result<(), FfiError> {
    shared()?.agents.cancel_install();
    Ok(())
}

/// Deletes an agent Studio installed, ending the chat first.
#[uniffi::export]
pub fn studio_chat_remove(agent: String) -> Result<(), FfiError> {
    let shared = shared()?;
    shared.chat.shutdown();
    shared.agents.remove(&agent).map_err(FfiError::new)
}

/// Sends the user's message, or says why it can't go.
#[uniffi::export]
pub fn studio_chat_send(text: String) -> Result<(), FfiError> {
    shared()?.chat.send(&text).map_err(FfiError::new)
}

#[uniffi::export]
pub fn studio_chat_stop() -> Result<(), FfiError> {
    shared()?.chat.stop();
    Ok(())
}

/// The user's answer to a permission question: one of the options the agent offered.
#[uniffi::export]
pub fn studio_chat_answer(id: u64, option: String) -> Result<(), FfiError> {
    shared()?.chat.answer(id, &option).map_err(FfiError::new)
}

/// Signs in with one of the agent's methods. Returns the path of a `.command` file to open in Terminal when the method runs
/// there; otherwise the agent does it itself.
#[uniffi::export]
pub fn studio_chat_sign_in(method: String) -> Result<Option<String>, FfiError> {
    use std::os::unix::fs::PermissionsExt;
    let shared = shared()?;
    let Some(command) = shared.chat.sign_in(&method).map_err(FfiError::new)? else { return Ok(None) };
    let path = shared.root.join("Sign In.command");
    let script = format!("#!/bin/sh\n{command}\necho\necho 'When you have signed in, go back to Vixen Studio and click Try Again.'\n");
    std::fs::write(&path, script)
        .and_then(|_| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)))
        .map_err(|e| FfiError::new(format!("{}: {e}", path.display())))?;
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Ends the chat's agent and waits for it. Call when the app quits; without a chat it does nothing.
#[uniffi::export]
pub fn studio_chat_shutdown() {
    if let Some(Ok(shared)) = SHARED.get() {
        shared.agents.cancel_install();
        shared.chat.shutdown();
    }
}

#[uniffi::export]
impl VixenCore {
    /// Starts agent `agent` ("claude", "codex" or "custom") in a new chat on this show, and remembers the choice. With
    /// `keep`, the messages stay (Try Again). The agent gets the app's own MCP helper, so it joins this session. May wait on
    /// the login shell, so call it off the main actor.
    pub fn studio_chat_start(&self, agent: String, keep: bool) -> Result<(), FfiError> {
        let shared = shared()?;
        let launch = shared.agents.launch(&agent).map_err(FfiError::new)?;
        shared.agents.choose(&agent).map_err(FfiError::new)?;
        let session = Session { helper: helper()?, profile: self.data_root() };
        if keep {
            shared.chat.retry(launch, session);
        } else {
            shared.chat.start(launch, session);
        }
        Ok(())
    }
}

/// `Contents/Helpers/vixen-studio-mcp` of the running app.
fn helper() -> Result<PathBuf, FfiError> {
    let app = std::env::current_exe().map_err(|e| FfiError::new(e.to_string()))?;
    app.parent()
        .and_then(|macos| macos.parent())
        .map(|contents| contents.join("Helpers/vixen-studio-mcp"))
        .filter(|path| path.is_file())
        .ok_or_else(|| FfiError::new("Vixen Studio’s tools for agents are missing from the app. Reinstall Vixen Studio."))
}
