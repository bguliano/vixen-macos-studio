//! A scripted ACP agent for tests: no account, no network, no cost. It does what the message says, one line at a time:
//!
//! - `call TOOL {json}`: asks permission, then runs a Studio tool through the MCP server the session was given. `$name` in the
//!   JSON is the value of `name` last seen in a tool's answer.
//! - `shell TEXT`: asks to run a command of its own (and never runs it); `slow`: talks until stopped; `stuck`: ignores Stop;
//!   `crash`, `limit`, `refuse`, `client-file`: what they say; `signout`: once, the account is signed out.
//! - `picture`: sends one, alone and with a tool call; `context`: says what came along with the message; `recall`: says which
//!   session this is, and whether it was loaded.
//! - anything else is said back in pieces, with a thought and a plan first.
//!
//! Arguments: `--sign-in` and `--sign-in-terminal` want signing in first, `--version-2` speaks another ACP, `--silent` never
//! answers, `--fail` exits at once, `--past` has two past chats in this folder (on two pages) and one in another, and `--past-broken`
//! can list them but not open them.
use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

/// A plain blue PNG, 160 by 160.
const PICTURE: &str = "iVBORw0KGgoAAAANSUhEUgAAAKAAAACgCAIAAAAErfB6AAABCklEQVR42u3RQQ0AAAjEsBOBHPwHWbjgQZpMwZrq0eNiAWABFmABFmABFmDAAizAAizAAizAgAVYgAVYgAVYgAUYsAALsAALsAALMGABFmABFmABFmDAAizAAizAAizAAgxYgAVYgAVYgAUYsAALsAALsAALMGAXAAuwAAuwAAuwAAMWYAEWYAEWYAEGLMACLMACLMACLMCABViABViABViAAQuwAAuwAAuwAAMWYAEWYAEWYAEWYMACLMACLMACLMCABViABViABViAAbsAWIAFWIAFWIAFGLAAC7AAC7AACzBgARZgARZgARZgAQYswAIswAIswAIMWIAFWIAFWIAFGLAAC7AA67YFX3RmZBUoUKcAAAAASUVORK5CYII=";

struct Fixture {
    input: Receiver<Value>,
    mcp: Option<Mcp>,
    server: Value,
    next: u64,
    cancelled: bool,
    signed_out: bool,
    seen: Map<String, Value>,
    context: String,
    sessions: usize,
    loaded: bool,
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next: u64,
}

fn send(message: Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{message}").and_then(|_| out.flush()).unwrap_or_else(|_| std::process::exit(0));
}

/// The open session: `s1` (`s2` for a second one in this process), or the chat that was loaded.
static SESSION: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

fn session() -> String {
    SESSION.lock().unwrap().clone()
}

fn update(update: Value) {
    send(json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session(), "update": update}}));
}

fn say(text: &str) {
    update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}));
}

impl Mcp {
    fn start(server: &Value) -> Mcp {
        let args: Vec<&str> = server["args"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        let mut child = Command::new(server["command"].as_str().unwrap()).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap();
        let (stdin, stdout) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let mut mcp = Mcp { child, stdin, stdout, next: 0 };
        mcp.request("initialize", json!({"protocolVersion": "2024-11-05", "clientInfo": {"name": "chat-fixture", "version": "1"}, "capabilities": {}}));
        mcp
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        writeln!(self.stdin, "{}", json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params})).unwrap();
        self.stdin.flush().unwrap();
        loop {
            let mut line = String::new();
            if self.stdout.read_line(&mut line).unwrap_or(0) == 0 {
                return json!({"content": [{"type": "text", "text": "Vixen Studio's tools went away"}], "isError": true});
            }
            let answer: Value = serde_json::from_str(&line).unwrap();
            if answer["id"] == self.next {
                return if answer["result"].is_null() { json!({"content": [{"type": "text", "text": answer["error"]["message"]}], "isError": true}) } else { answer["result"].clone() };
            }
        }
    }
}

impl Fixture {
    /// Waits, taking a Stop meanwhile. True once the turn is cancelled.
    fn pause(&mut self, ms: u64) -> bool {
        match self.input.recv_timeout(Duration::from_millis(ms)) {
            Ok(message) if message["method"] == "session/cancel" => self.cancelled = true,
            Err(RecvTimeoutError::Disconnected) => std::process::exit(0),
            _ => {}
        }
        self.cancelled
    }

    /// A request to the client, and its answer.
    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = format!("ask-{}", self.next);
        send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let Ok(message) = self.input.recv() else { std::process::exit(0) };
            if message["method"] == "session/cancel" {
                self.cancelled = true;
            } else if message["id"] == id.as_str() {
                return message;
            }
        }
    }

    fn allowed(&mut self, call: Value) -> bool {
        let answer = self.ask("session/request_permission", json!({"sessionId": session(), "toolCall": call, "options": [
            {"optionId": "always", "name": "Always Allow", "kind": "allow_always"},
            {"optionId": "allow", "name": "Allow Once", "kind": "allow_once"},
            {"optionId": "reject", "name": "Reject", "kind": "reject_once"},
        ]}));
        matches!(answer["result"]["outcome"]["optionId"].as_str(), Some("allow" | "always"))
    }

    fn call(&mut self, tool: &str, arguments: &str) {
        let mut arguments = arguments.to_string();
        for (name, value) in &self.seen {
            arguments = arguments.replace(&format!("\"${name}\""), &value.to_string());
        }
        let arguments: Value = serde_json::from_str(&arguments).unwrap_or_else(|_| json!({}));
        self.next += 1;
        let id = format!("call-{}", self.next);
        update(json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": format!("mcp__vixen-studio__{tool}"), "kind": "other", "status": "pending", "rawInput": arguments}));
        if !self.allowed(json!({"toolCallId": id})) {
            update(json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "failed", "content": [{"type": "content", "content": {"type": "text", "text": "You didn't allow it."}}]}));
            return;
        }
        update(json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "in_progress"}));
        let server = self.server.clone();
        let result = self.mcp.get_or_insert_with(|| Mcp::start(&server)).request("tools/call", json!({"name": tool, "arguments": arguments}));
        let text = result["content"][0]["text"].as_str().unwrap_or("").to_string();
        if let Ok(Value::Object(answer)) = serde_json::from_str(&text) {
            // Display commands put what they made under `result`.
            self.seen.extend(answer.get("result").and_then(Value::as_object).cloned().unwrap_or_default());
            self.seen.extend(answer);
        }
        let status = if result["isError"] == true { "failed" } else { "completed" };
        update(json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": status, "content": [{"type": "content", "content": {"type": "text", "text": text}}]}));
    }

    /// Carries out one message; the stop reason, or an error code.
    fn turn(&mut self, text: &str) -> Result<&'static str, i64> {
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            match word {
                "call" => {
                    let (tool, arguments) = rest.split_once(' ').unwrap_or((rest, "{}"));
                    self.call(tool, arguments);
                }
                "shell" => {
                    let id = "shell";
                    update(json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": rest, "kind": "execute", "status": "pending", "rawInput": {"command": rest}}));
                    let allowed = self.allowed(json!({"toolCallId": id, "title": rest, "kind": "execute"}));
                    update(json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": if allowed { "completed" } else { "failed" }}));
                    say(if allowed { "You allowed it." } else { "You said no." });
                }
                "slow" => {
                    update(json!({"sessionUpdate": "tool_call", "toolCallId": "slow", "title": "mcp__vixen-studio__sequence_render", "status": "in_progress"}));
                    while !self.pause(20) {
                        say("tick ");
                    }
                }
                "stuck" => {
                    say("Not stopping.");
                    loop {
                        self.pause(1000);
                    }
                }
                "crash" => {
                    say("Oh no");
                    eprintln!("fixture: out of glitter");
                    std::process::exit(3);
                }
                "picture" => {
                    let image = json!({"type": "image", "data": PICTURE, "mimeType": "image/png"});
                    update(json!({"sessionUpdate": "tool_call", "toolCallId": "look", "title": "Look", "kind": "read", "status": "completed", "content": [
                        {"type": "content", "content": {"type": "text", "text": "Here"}}, {"type": "content", "content": image}]}));
                    update(json!({"sessionUpdate": "agent_message_chunk", "content": image}));
                }
                "context" => say(&self.context.clone()),
                "recall" => say(&format!("{} {}", session(), if self.loaded { "loaded" } else { "new" })),
                "limit" => return Ok("max_tokens"),
                "refuse" => return Ok("refusal"),
                "signout" if !std::mem::replace(&mut self.signed_out, true) => return Err(-32000),
                "signout" => say("Welcome back"),
                "client-file" => {
                    let answer = self.ask("fs/read_text_file", json!({"sessionId": session(), "path": "/etc/hosts"}));
                    say(&format!("error {}", answer["error"]["code"]));
                }
                _ => {
                    update(json!({"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Thinking it over"}}));
                    update(json!({"sessionUpdate": "plan", "entries": [{"content": "Say it back", "priority": "medium", "status": "in_progress"}]}));
                    for piece in line.split_inclusive(' ') {
                        say(piece);
                        if self.pause(5) {
                            break;
                        }
                    }
                    update(json!({"sessionUpdate": "plan", "entries": [{"content": "Say it back", "priority": "medium", "status": "completed"}]}));
                }
            }
            if self.cancelled {
                return Ok("cancelled");
            }
        }
        Ok("end_turn")
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |name: &str| args.iter().any(|a| a == name);
    if has("--fail") {
        eprintln!("fixture: no batteries");
        std::process::exit(1);
    }
    println!("Welcome to the fixture agent"); // Not JSON-RPC: the client must shrug it off.
    let (tx, input) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(serde_json::from_str::<Value>(&line).expect("the client sends JSON")).is_err() {
                break;
            }
        }
    });
    let mut fixture = Fixture { input, mcp: None, server: Value::Null, next: 0, cancelled: false, signed_out: false, seen: Map::new(), context: String::new(), sessions: 0, loaded: false };
    let mut signed_in = !has("--sign-in") && !has("--sign-in-terminal");
    while let Ok(message) = fixture.input.recv() {
        let id = &message["id"];
        let answer = |result: Value| send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        let refuse = |code: i64, text: &str| send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": text}}));
        match message["method"].as_str().unwrap_or("") {
            _ if has("--silent") => {}
            "initialize" => {
                let methods = if has("--sign-in-terminal") {
                    json!([{"id": "term", "name": "Glitter Account", "type": "terminal", "args": ["--login", "it's me"], "env": {"GLITTER": "1"}}])
                } else {
                    json!([{"id": "web", "name": "Glitter Account", "description": "Opens your browser"}, {"id": "bad", "name": "Broken"},
                           {"id": "key", "name": "API Key", "_meta": {"api-key": {"provider": "glitter"}}}])
                };
                let capabilities = if has("--past") || has("--past-broken") { json!({"loadSession": true, "sessionCapabilities": {"list": {}}}) } else { json!({}) };
                answer(json!({"protocolVersion": if has("--version-2") { 2 } else { 1 }, "agentCapabilities": capabilities, "authMethods": methods}));
            }
            "authenticate" if message["params"]["methodId"] == "web" => {
                signed_in = true;
                answer(json!({}));
            }
            "authenticate" => refuse(-32603, "No such account"),
            "session/new" if !signed_in => refuse(-32000, "Authentication required"),
            "session/new" => {
                fixture.server = message["params"]["mcpServers"][0].clone();
                fixture.sessions += 1;
                fixture.loaded = false;
                *SESSION.lock().unwrap() = format!("s{}", fixture.sessions);
                answer(json!({"sessionId": session()}));
            }
            "session/list" => {
                let cwd = &message["params"]["cwd"];
                if message["params"]["cursor"] == "more" {
                    answer(json!({"sessions": [{"sessionId": "past-2", "cwd": cwd, "title": "Blue roof <vixen-studio-context> What", "updatedAt": "2026-12-20T10:00:00Z"}]}));
                } else {
                    answer(json!({"nextCursor": "more", "sessions": [
                        {"sessionId": "past-1", "cwd": cwd, "title": "Older chat", "updatedAt": "2026-12-01T10:00:00Z"},
                        {"sessionId": "elsewhere", "cwd": "/", "title": "Not Studio's", "updatedAt": "2026-12-22T10:00:00Z"},
                        {"sessionId": "s1", "cwd": cwd, "title": "This one"}]}));
                }
            }
            "session/load" if !signed_in => refuse(-32000, "Authentication required"),
            "session/load" if has("--past-broken") => refuse(-32002, "No such chat"),
            "session/load" => {
                fixture.server = message["params"]["mcpServers"][0].clone();
                *SESSION.lock().unwrap() = message["params"]["sessionId"].as_str().unwrap().to_string();
                // `signout` has happened in this chat, if in an earlier process.
                (fixture.loaded, fixture.signed_out) = (true, true);
                let text = |kind: &str, text: &str| update(json!({"sessionUpdate": kind, "content": {"type": "text", "text": text}}));
                text("user_message_chunk", "Make the roof blue");
                text("user_message_chunk", "<vixen-studio-context>\nSequence “Old”\n</vixen-studio-context>");
                update(json!({"sessionUpdate": "tool_call", "toolCallId": "old", "title": "mcp__vixen-studio__effect_add", "status": "completed"}));
                text("agent_message_chunk", "The roof is blue.");
                text("user_message_chunk", "Thanks");
                text("agent_message_chunk", "Any time.");
                answer(json!({}));
            }
            "session/prompt" => {
                fixture.cancelled = false;
                fixture.context = message["params"]["prompt"][1]["text"].as_str().unwrap_or("nothing").to_string();
                let text = message["params"]["prompt"][0]["text"].as_str().unwrap_or("").to_string();
                match fixture.turn(&text) {
                    Ok(reason) => answer(json!({"stopReason": reason})),
                    Err(code) => {
                        signed_in = false;
                        refuse(code, "Authentication required");
                    }
                }
                update(json!({"sessionUpdate": "usage_update", "used": 10, "size": 100, "cost": {"amount": 0.02, "currency": "USD"}}));
            }
            "" | "session/cancel" => {}
            _ => refuse(-32601, "Method not found"),
        }
    }
    if let Some(mut mcp) = fixture.mcp {
        let _ = mcp.child.kill();
    }
}
