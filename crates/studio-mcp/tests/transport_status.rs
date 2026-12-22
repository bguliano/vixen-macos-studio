//! B157: studio_status follows a sequence through play, pause and stop.
use serde_json::{json, Value};

#[test]
fn status_reports_transport_and_execution() {
    let root = std::env::temp_dir().join(format!("studio-transport-status-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mut server = studio_mcp::Server::open(&root).unwrap();
    server.dispatch(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","clientInfo":{},"capabilities":{}}}));
    let mut call = |name: &str, arguments: Value| -> Value {
        let reply = server.dispatch(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":name,"arguments":arguments}})).unwrap();
        assert_ne!(reply["result"]["isError"], true, "{reply}");
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let expect = |status: Value, transport: &str, active: usize| {
        assert_eq!(status["transport"], transport, "{status}");
        assert_eq!(status["activeSequences"].as_array().unwrap().len(), active, "{status}");
        assert_eq!(status["execution"], "closed", "{status}");
        assert!(status["build"].is_object() && status["revision"].is_u64(), "{status}");
    };
    // Before anything opened a core, then through a real sequence.
    expect(call("studio_status", json!({})), "stopped", 0);
    let id = call("sequence_create", json!({"lengthMs":60000}))["sequenceId"].clone();
    expect(call("studio_status", json!({})), "stopped", 0);
    call("sequence_play", json!({"sequenceId":id,"timeMs":0}));
    expect(call("studio_status", json!({})), "playing", 1);
    call("sequence_pause", json!({"sequenceId":id}));
    expect(call("studio_status", json!({})), "paused", 1);
    call("sequence_stop", json!({"sequenceId":id}));
    expect(call("studio_status", json!({})), "stopped", 0);
    drop(server);
    std::fs::remove_dir_all(root).unwrap();
}
