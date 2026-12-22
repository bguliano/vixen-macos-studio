use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    sync::Arc,
};
#[test]
fn local_socket_edits_are_live_and_share_ui_undo() {
    let root = std::env::temp_dir().join(format!("studio-socket-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let core = Arc::new(vixen_session::app::AppCore::open(root.clone(), true).unwrap());
    let server = studio_mcp::socket::SocketServer::start(&core).unwrap();
    let path = studio_mcp::socket::socket_path(&root).unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut stream = studio_mcp::socket::connect(&root).unwrap().unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request = |value: Value| -> Value {
        writeln!(stream, "{value}").unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    assert!(request(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","clientInfo":{},"capabilities":{}}}))["result"].is_object());
    let result = request(
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"element_create","arguments":{"name":"From MCP"}}}),
    );
    assert_eq!(result["result"]["isError"], false, "{result}");
    assert!(core
        .system
        .read()
        .tree
        .all_nodes()
        .any(|(_, n)| n.name == "From MCP"));
    assert!(core.studio_display.history()["undo"][0]
        .as_str()
        .unwrap()
        .ends_with("(Agent)"));
    core.studio_display
        .execute(&core, "display_undo", &json!({}), false)
        .unwrap();
    assert!(!core
        .system
        .read()
        .tree
        .all_nodes()
        .any(|(_, n)| n.name == "From MCP"));
    let events = core.studio_display.events(0);
    assert!(events.iter().any(|e| e.kind == "clientConnected"));
    assert!(events.iter().any(|e| e.kind == "commandFinished"));
    core.studio_display.stop();
    let result = request(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"element_create","arguments":{"name":"After shutdown"}}}),
    );
    assert_eq!(result["result"]["isError"], true);
    drop(reader);
    drop(stream);
    drop(server);
    assert!(!path.exists());
    drop(core);
    std::fs::remove_dir_all(root).unwrap();
}

/// A proxying bridge (one attached to the app's or another bridge's session) runs `socket::proxy` with an MCP client on
/// `client`. The endpoint here closes connections after one idle second.
fn proxied(tag: &str, keepalive: std::time::Duration) -> (std::os::unix::net::UnixStream, BufReader<std::os::unix::net::UnixStream>, std::path::PathBuf, studio_mcp::socket::SocketServer, Arc<vixen_session::app::AppCore>) {
    use std::os::unix::net::UnixStream;
    let root = std::env::temp_dir().join(format!("studio-keepalive-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let core = Arc::new(vixen_session::app::AppCore::open(root.clone(), true).unwrap());
    let server = studio_mcp::socket::start_headless_idle(&core, std::time::Duration::from_secs(1)).unwrap();
    let socket = studio_mcp::socket::connect(&root).unwrap().unwrap();
    let (client, bridge_in) = UnixStream::pair().unwrap();
    let (bridge_out, client_out) = UnixStream::pair().unwrap();
    std::thread::spawn(move || studio_mcp::socket::proxy(socket, BufReader::new(bridge_in), bridge_out, keepalive, || false));
    client_out.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
    (client, BufReader::new(client_out), root, server, core)
}

#[test]
fn a_proxying_bridge_outlives_the_idle_limit_and_hides_its_pings() {
    let (mut client, mut replies, root, _server, _core) = proxied("ping", std::time::Duration::from_millis(200));
    let mut request = |id: u32, method: &str, params: Value| -> Value {
        writeln!(client, "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).unwrap();
        let mut line = String::new();
        replies.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or(Value::Null)
    };
    assert!(request(1, "initialize", json!({"protocolVersion":"2024-11-05","clientInfo":{},"capabilities":{}}))["result"].is_object());
    std::thread::sleep(std::time::Duration::from_millis(2500));
    // The next line read is this request's reply: the bridge's own ping replies never reach the client.
    let reply = request(2, "tools/list", json!({}));
    assert_eq!(reply["id"], 2, "{reply}");
    assert!(reply["result"]["tools"].is_array());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn an_idle_connection_without_pings_is_still_closed() {
    let (mut client, mut replies, root, server, _core) = proxied("quiet", std::time::Duration::from_secs(60));
    writeln!(client, "{}", json!({"jsonrpc":"2.0","id":1,"method":"ping"})).unwrap();
    let mut line = String::new();
    replies.read_line(&mut line).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2500));
    assert_eq!(server.clients(), 0, "the idle limit still frees the slot");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn an_oversized_request_through_a_bridge_is_answered_and_the_connection_stays() {
    let (mut client, mut replies, root, server, _core) = proxied("oversized", std::time::Duration::from_secs(60));
    let mut read = || -> Value {
        let mut line = String::new();
        replies.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or(Value::Null)
    };
    writeln!(client, "{}", json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","clientInfo":{},"capabilities":{}}})).unwrap();
    assert!(read()["result"].is_object());
    // Over 1 MiB: before B74 the session closed the connection without a word, and the bridge's next write failed with a
    // broken pipe.
    let pad = "x".repeat(studio_mcp::MAX_MESSAGE + 1);
    writeln!(client, "{}", json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"studio_status","arguments":{"pad":pad}}})).unwrap();
    let refused = read();
    assert_eq!(refused["error"]["code"], -32600, "{refused}");
    writeln!(client, "{}", json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})).unwrap();
    let reply = read();
    assert_eq!(reply["id"], 3, "{reply}");
    assert_eq!(server.clients(), 1);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_client_over_the_limit_is_told_why() {
    let root = std::env::temp_dir().join(format!("studio-limit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let core = Arc::new(vixen_session::app::AppCore::open(root.clone(), true).unwrap());
    let server = studio_mcp::socket::start_headless_idle(&core, std::time::Duration::from_secs(30)).unwrap();
    let held: Vec<_> = (0..studio_mcp::socket::MAX_CLIENTS)
        .map(|_| studio_mcp::socket::connect(&root).unwrap().unwrap())
        .collect();
    let error = studio_mcp::socket::connect(&root).unwrap_err().to_string();
    assert!(error.contains("already has 8 clients"), "{error}");
    drop(held);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while server.clients() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(studio_mcp::socket::connect(&root).unwrap().is_some(), "a freed slot takes the next client");
    drop(server);
    let _ = std::fs::remove_dir_all(root);
}

fn send(stream: &mut impl Write, id: u32, method: &str, params: Value) {
    writeln!(stream, "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).unwrap();
}
fn reply(reader: &mut impl BufRead) -> Value {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap_or(Value::Null)
}
fn initialize(stream: &mut impl Write, reader: &mut impl BufRead) {
    send(stream, 1, "initialize", json!({"protocolVersion":"2024-11-05","clientInfo":{},"capabilities":{}}));
    assert!(reply(reader)["result"].is_object());
}
fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
/// A session whose one sequence has an effect that never finishes rendering, and that sequence's id.
fn stuck_render(tag: &str) -> (std::path::PathBuf, Arc<vixen_session::app::AppCore>, studio_mcp::socket::SocketServer, Value) {
    use vixen_session::studio_sequence::{execute, find};
    let root = std::env::temp_dir().join(format!("studio-stuck-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let core = Arc::new(vixen_session::app::AppCore::open(root.clone(), true).unwrap());
    let server = studio_mcp::socket::start_headless_idle(&core, std::time::Duration::from_secs(30)).unwrap();
    let target = core.studio_display.execute(&core, "element_create", &json!({"name":"Light"}), false).unwrap()["result"]["ids"][0].clone();
    let id = execute(&core, "sequence_create", &json!({"lengthMs":10000}), true).unwrap()["sequenceId"].clone();
    let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().type_id.to_string();
    execute(&core, "effect_add", &json!({"sequenceId":id,"typeId":pulse,"targetId":target,"startMs":0,"durationMs":400}), true).unwrap();
    execute(&core, "sequence_render", &json!({"sequenceId":id}), true).unwrap();
    let shared = find(&core, id.as_str().unwrap().parse().unwrap()).unwrap();
    vixen_session::studio_sequence::hang_renders(&shared);
    drop(shared);
    (root, core, server, id)
}
fn rendering(core: &vixen_session::app::AppCore) -> bool {
    core.studio_display.running_requests()[0]["tool"] == "sequence_render"
}

#[test]
fn a_render_wait_ends_when_its_client_disconnects_but_not_when_it_only_stops_sending() {
    let (root, core, server, id) = stuck_render("gone");
    let mut stream = studio_mcp::socket::connect(&root).unwrap().unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    initialize(&mut stream, &mut reader);
    send(&mut stream, 2, "tools/call", json!({"name":"sequence_render","arguments":{"sequenceId":id}}));
    wait_until("the wait starts", || rendering(&core));
    // What a script piping its requests in does: it still wants the reply.
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert!(rendering(&core), "a half-closed client is still waiting");
    drop(reader);
    drop(stream);
    wait_until("the wait ends and frees the client's slot", || !rendering(&core) && server.clients() == 0);
    drop(server);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_bridge_hangs_up_once_nobody_reads_its_replies() {
    use std::process::{Command, Stdio};
    let (root, core, server, id) = stuck_render("bridge");
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_vixen-studio-mcp"))
        .arg("--profile")
        .arg(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut client = bridge.stdin.take().unwrap();
    let mut replies = BufReader::new(bridge.stdout.take().unwrap());
    initialize(&mut client, &mut replies);
    send(&mut client, 2, "tools/call", json!({"name":"sequence_render","arguments":{"sequenceId":id}}));
    wait_until("the wait starts", || rendering(&core));
    drop(client);
    std::thread::sleep(std::time::Duration::from_millis(400));
    assert!(rendering(&core), "the client still reads");
    drop(replies);
    wait_until("the wait ends", || !rendering(&core) && server.clients() == 0);
    bridge.wait().unwrap();
    drop(server);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn another_connection_lists_and_cancels_a_running_request() {
    let (root, core, server, id) = stuck_render("cancel");
    let mut stream = studio_mcp::socket::connect(&root).unwrap().unwrap();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    initialize(&mut stream, &mut reader);
    send(&mut stream, 2, "tools/call", json!({"name":"sequence_render","arguments":{"sequenceId":id}}));
    wait_until("the wait starts", || rendering(&core));

    let mut other = studio_mcp::socket::connect(&root).unwrap().unwrap();
    other.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let mut answers = BufReader::new(other.try_clone().unwrap());
    initialize(&mut other, &mut answers);
    send(&mut other, 2, "tools/call", json!({"name":"agent_requests","arguments":{}}));
    let listed: Value = serde_json::from_str(reply(&mut answers)["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(listed["requests"][0]["tool"], "sequence_render", "{listed}");
    assert_eq!(listed["requests"][1]["tool"], "agent_requests", "{listed}");
    assert_eq!(listed["requests"][1]["cancellable"], false, "{listed}");
    send(&mut other, 3, "tools/call", json!({"name":"agent_request_cancel","arguments":{"requestId":listed["requests"][0]["id"]}}));
    assert_eq!(reply(&mut answers)["result"]["isError"], false);

    let ended = reply(&mut reader);
    assert_eq!(ended["result"]["isError"], true, "{ended}");
    assert!(ended["result"]["content"][0]["text"].as_str().unwrap().contains("Cancelled by an agent"), "{ended}");
    send(&mut stream, 3, "tools/call", json!({"name":"sequence_status","arguments":{"sequenceId":id}}));
    assert_eq!(reply(&mut reader)["result"]["isError"], false, "the connection carries on");
    drop(server);
    let _ = std::fs::remove_dir_all(root);
}

fn withdraw(stream: &mut impl Write, id: u32) {
    writeln!(stream, "{}", json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id,"reason":"Esc"}})).unwrap();
}

/// B160: what Claude Code sends when its user presses Esc.
#[test]
fn a_client_cancels_its_own_running_and_waiting_requests_through_a_bridge() {
    use std::process::{Command, Stdio};
    let (root, core, server, id) = stuck_render("withdraw");
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_vixen-studio-mcp"))
        .arg("--profile")
        .arg(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut client = bridge.stdin.take().unwrap();
    let mut replies = BufReader::new(bridge.stdout.take().unwrap());
    initialize(&mut client, &mut replies);
    send(&mut client, 2, "tools/call", json!({"name":"sequence_render","arguments":{"sequenceId":id}}));
    wait_until("the wait starts", || rendering(&core));
    send(&mut client, 3, "tools/call", json!({"name":"element_create","arguments":{"name":"Withdrawn"}}));
    send(&mut client, 4, "tools/call", json!({"name":"element_create","arguments":{"name":"Wanted"}}));
    withdraw(&mut client, 3);
    withdraw(&mut client, 99);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(rendering(&core), "only the request named is cancelled");
    withdraw(&mut client, 2);
    // Neither cancelled request is answered, so the next line is the third one's reply.
    let next = reply(&mut replies);
    assert_eq!((&next["id"], &next["result"]["isError"]), (&json!(4), &json!(false)), "{next}");
    let made = |name: &str| core.system.read().tree.all_nodes().any(|(_, n)| n.name == name);
    assert!(made("Wanted") && !made("Withdrawn"));
    let actions = core.studio_display.activity_snapshot()["actions"].clone();
    assert!(actions.as_array().unwrap().iter().any(|a| a["command"] == "sequence_render" && a["cancelled"] == true), "{actions}");
    drop(client);
    bridge.wait().unwrap();
    drop(server);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_idle_limit_waits_for_a_running_call() {
    let (root, core, _server, id) = stuck_render("busy");
    // The endpoint of stuck_render has a 30 s limit; this one is on its own connection with 1 s.
    drop(_server);
    let server = studio_mcp::socket::start_headless_idle(&core, std::time::Duration::from_secs(1)).unwrap();
    let mut stream = studio_mcp::socket::connect(&root).unwrap().unwrap();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    initialize(&mut stream, &mut reader);
    send(&mut stream, 2, "tools/call", json!({"name":"sequence_render","arguments":{"sequenceId":id}}));
    std::thread::sleep(std::time::Duration::from_millis(2500));
    assert!(rendering(&core) && server.clients() == 1);
    withdraw(&mut stream, 2);
    send(&mut stream, 3, "ping", json!({}));
    assert_eq!(reply(&mut reader)["id"], 3);
    wait_until("then the limit frees the slot", || server.clients() == 0);
    drop(server);
    let _ = std::fs::remove_dir_all(root);
}
