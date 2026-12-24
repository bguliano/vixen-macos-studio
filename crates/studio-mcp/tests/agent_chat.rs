//! What Agent Chat's agent changes is known by the reply it belongs to; other clients' changes aren't (B177).
use serde_json::{json, Value};
use std::sync::Arc;
use vixen_session::{app::AppCore, studio_chat_changes as changes};

#[test]
fn only_the_chats_own_connection_counts() {
    let root = std::env::temp_dir().join(format!("studio-agent-chat-{}", std::process::id()));
    let core = Arc::new(AppCore::open(root.clone(), true).unwrap());
    let client = |chat: bool| {
        let mut server = studio_mcp::Server::from_core(core.clone());
        assert!(server.dispatch(serde_json::from_str(&studio_mcp::bridge_notification(chat)).unwrap()).is_none());
        server.dispatch(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05", "clientInfo": {"name": "t"}, "capabilities": {}}})).unwrap();
        move |name: &str| {
            let answer = server.dispatch(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "preview3d_create", "arguments": {"name": name}}})).unwrap();
            assert_eq!(answer["result"]["isError"], false, "{answer}");
        }
    };
    let (mut chat, mut other) = (client(true), client(false));
    other("Before");
    changes::begin_reply(1);
    chat("Garden");
    changes::begin_reply(2);
    chat("Porch");
    let replies = || changes::changes(&core).as_array().unwrap().iter().map(|c| (c["reply"].clone(), c["places"][0]["steps"].clone())).collect::<Vec<(Value, Value)>>();
    assert_eq!(replies(), [(json!(1), json!(1)), (json!(2), json!(1))]);
    // The other agent's change came later, so the chat can't take its own back from under it.
    other("After");
    assert!(changes::undo(&core, 2, "show").is_err());
    core.studio_display.execute(&core, "display_undo", &json!({}), false).unwrap();
    assert_eq!(changes::undo(&core, 2, "show"), Ok(1));
    assert_eq!(changes::undo(&core, 1, "show"), Ok(1));
    let left = vixen_session::studio_scene3d::list(&core)["items"].as_array().unwrap().iter().map(|s| s["name"].clone()).collect::<Vec<_>>();
    assert_eq!(left, ["Before"]);
    core.studio_display.stop();
    drop((chat, other, core));
    let _ = std::fs::remove_dir_all(root);
}
