//! Agent Chat: chat with an AI agent inside Vixen Studio, over ACP (Agent Client Protocol).
//!
//! Studio is the ACP client. It runs an agent the user picked as a child process, speaks JSON-RPC 2.0 with it over
//! stdin/stdout (`chat`), and hands it the app's own MCP helper, so the agent changes the open show with the same tools,
//! documents and undo as any other MCP client. Nothing here edits a show. `agents` finds, installs and starts agents;
//! `pictures` keeps the pictures shown, and `words` turns tool calls into plain words. See `studio/AGENT-CHAT-DESIGN.md`.
pub mod agents;
pub mod chat;
pub mod pictures;
pub mod words;

pub use agents::{Agents, Launch};
pub use chat::{Chat, Part, Session};

use std::path::PathBuf;

/// `~/Library/Application Support/Vixen Studio/Agent Chat`, or `VIXEN_STUDIO_CHAT` when set (an absolute folder: UI tests
/// use a throwaway one, so they never start the user's agents).
pub fn default_root() -> Result<PathBuf, String> {
    if let Some(folder) = std::env::var_os("VIXEN_STUDIO_CHAT").map(PathBuf::from).filter(|p| p.is_absolute()) {
        return Ok(folder);
    }
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).ok_or("HOME is not set")?;
    Ok(PathBuf::from(home).join("Library/Application Support/Vixen Studio/Agent Chat"))
}
