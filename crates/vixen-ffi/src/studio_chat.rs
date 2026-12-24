//! Studio: Agent Chat (`studio/AGENT-CHAT-DESIGN.md`). One chat per app process, in `crates/studio-chat`; opening it starts
//! nothing. There are deliberately no MCP tools for any of this: an agent must not start agents, spend the user's money or
//! answer a permission question meant for them.
use crate::core::{FfiError, VixenCore};
use crate::sequence::SequencerSession;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use studio_chat::chat::Limits;
use studio_chat::{Agents, Chat, Part, Session};
use vixen_session::{studio_chat_changes as changes, studio_chat_context as context};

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
            let chat = Chat::new(Limits::default(), |line| vixen_session::logging::info(LOGGER, line)).on_reply(changes::begin_reply);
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

/// Something the user has open, that goes along with a message.
#[derive(uniffi::Record)]
pub struct StudioChatPart {
    pub label: String,
    pub text: String,
}

/// Sends the user's message with what they have open, or says why it can't go.
#[uniffi::export]
pub fn studio_chat_send(text: String, context: Vec<StudioChatPart>) -> Result<(), FfiError> {
    let context = context.into_iter().map(|p| Part { label: p.label, text: p.text }).collect();
    shared()?.chat.send_with(&text, context).map_err(FfiError::new)
}

/// Asks the agent for its past chats; they come in the snapshot.
#[uniffi::export]
pub fn studio_chat_list_past() -> Result<(), FfiError> {
    shared()?.chat.list_past().map_err(FfiError::new)
}

/// A picture of the chat as the file it came as, or nil once it's no longer kept.
#[uniffi::export]
pub fn studio_chat_picture(id: u64) -> Option<Vec<u8>> {
    shared().ok()?.chat.picture(id).map(|bytes| bytes.to_vec())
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
impl SequencerSession {
    /// The sequence and the effects selected in its window, for the chat (`studio_chat_context`): JSON `[{kind, id, label, text}]`.
    pub fn studio_chat_context(&self, selected: Vec<u64>) -> String {
        let selected: Vec<_> = selected.into_iter().map(vixen_session::sequence::EffectId).collect();
        context::sequence(&self.session.lock(), &selected).to_string()
    }
}

#[uniffi::export]
impl VixenCore {
    /// The 3D Preview's scene and what's chosen in it, for the chat, as `studioChatContext` gives a sequence.
    pub fn studio_chat_scene_context(&self, scene: String, selected: Vec<String>) -> String {
        context::scene(&self.inner, &scene, &selected).to_string()
    }
    /// What each reply changed (`studio_chat_changes::changes`), with command names in plain words.
    pub fn studio_chat_changes(&self) -> String {
        let mut all = changes::changes(&self.inner);
        for place in all.as_array_mut().into_iter().flatten().flat_map(|c| c["places"].as_array_mut().into_iter().flatten()) {
            for label in place["labels"].as_array_mut().into_iter().flatten().map(|l| &mut l["label"]) {
                // The show's history names display edits by their command.
                if let Some(command) = label.as_str().filter(|l| l.contains('_') && !l.contains(' ')) {
                    *label = studio_chat::words::plain_tool(command).into();
                }
            }
        }
        all.to_string()
    }
    /// Takes back everything `reply` changed in one place, or says why it can't. The steps are the ones on Edit ▸ Undo, so agents
    /// have this as `sequence_undo` and `display_undo`.
    pub fn studio_chat_undo(&self, reply: u64, place: String) -> Result<u64, FfiError> {
        changes::undo(&self.inner, reply, &place).map(|n| n as u64).map_err(FfiError::new)
    }
    /// Opens one of the agent's past chats in place of this one. May wait on the login shell, as `studio_chat_start`.
    pub fn studio_chat_reopen(&self, agent: String, chat: String) -> Result<(), FfiError> {
        let shared = shared()?;
        let launch = shared.agents.launch(&agent).map_err(FfiError::new)?;
        shared.chat.reopen(launch, Session { helper: helper()?, profile: self.data_root() }, &chat);
        Ok(())
    }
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
