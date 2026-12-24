//! One chat: the agent's process, the ACP conversation with it, and the state the panel shows.
//!
//! Everything is event-driven. A reader thread per process turns the agent's messages into state changes under one lock, a
//! writer thread feeds its stdin, and a watch thread notices exits and missed deadlines; all three end with the process, so
//! nothing runs while there's no agent. Calls from the app never wait for the agent. Each process has a generation number,
//! and whatever a replaced one still says is ignored.
use crate::agents::{signal_group, Launch};
use crate::pictures::{self, Pictures};
use crate::words;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use studio_plugins::rpc::{self, Incoming, Line, RpcError};

const PROTOCOL: u64 = 1;
/// Tool results can carry pictures, so far longer lines than a plugin's are fine.
const MAX_LINE: usize = 64 * 1024 * 1024;
const AUTH_REQUIRED: i64 = -32000;
/// Characters kept of one message, and of a tool call's input or output.
const MAX_TEXT: usize = 400_000;
const MAX_DETAIL: usize = 6_000;
const MAX_ITEMS: usize = 5_000;
const STDERR_LINES: usize = 30;
/// Past chats are asked for a page at a time, this many pages at most.
const MAX_PAGES: usize = 10;

/// What a chat's session is given: the app's MCP helper on the open show.
#[derive(Clone, Debug)]
pub struct Session {
    pub helper: PathBuf,
    pub profile: String,
}

/// Something the user has open, sent along with a message.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// What the message shows of it.
    pub label: String,
    /// What the agent is told.
    pub text: String,
}

/// How long the agent gets for each step.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub start: Duration,
    /// After Stop: adapters give up on a stuck tool themselves after 30 s, so this is a little longer.
    pub stop: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { start: Duration::from_secs(90), stop: Duration::from_secs(35) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// No agent is running.
    Idle,
    Starting,
    /// The agent wants the user to sign in with its provider first.
    SignIn,
    Ready,
    Working,
    Stopping,
    /// It couldn't start, or ended by itself; `problem` says why.
    Failed,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Idle => "idle",
            Status::Starting => "starting",
            Status::SignIn => "signIn",
            Status::Ready => "ready",
            Status::Working => "working",
            Status::Stopping => "stopping",
            Status::Failed => "failed",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Asked {
    Initialize,
    NewSession,
    LoadSession,
    ListSessions,
    Authenticate,
    Prompt,
}

struct Item {
    id: u64,
    revision: u64,
    kind: &'static str,
    text: String,
    /// Tool calls: what the agent has told about it, merged over its updates.
    call: Value,
    /// Tool calls the agent never finished because the turn was stopped or the agent ended.
    ended: bool,
    /// The agent's id for the message, when it gives one: a new id starts a new item.
    message: Option<String>,
    /// `(id, name)` of the pictures to show.
    pictures: Vec<(u64, String)>,
    /// A tool call's answer has been looked at for a picture file.
    looked: bool,
    /// The user's messages: what went along, and the number of the reply, which what the agent changes is known by.
    context: Vec<Part>,
    reply: u64,
}

/// The agent's own list of the chats it can reopen. Studio keeps none.
#[derive(Default)]
struct Past {
    /// Asked for before the agent was ready.
    wanted: bool,
    loading: bool,
    pages: usize,
    chats: Vec<Value>,
    problem: Option<String>,
}

struct Permission {
    id: u64,
    rpc: Value,
    call: Value,
    options: Vec<Value>,
}

struct Agent {
    launch: Launch,
    session: Session,
    pid: u32,
    child: Arc<Mutex<Child>>,
    outbox: Sender<Vec<u8>>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    pending: HashMap<u64, Asked>,
    next_request: u64,
    session_id: Option<String>,
    auth: Vec<Value>,
    /// What it said it can do; null until it has.
    capabilities: Value,
    /// Set while a step has a time limit.
    deadline: Option<Instant>,
}

struct State {
    status: Status,
    revision: u64,
    /// Goes up with each New Chat, so the panel starts over.
    chat: u64,
    /// Goes up with each process; messages from an earlier one are ignored.
    generation: u64,
    agent: Option<Agent>,
    agent_name: String,
    problem: Option<(String, String)>,
    items: Vec<Item>,
    next_item: u64,
    permissions: VecDeque<Permission>,
    /// The last message was sent before the session was ready; it goes as soon as it is.
    queued: bool,
    /// Counts the user's messages over every chat.
    reply: u64,
    begin_reply: Box<dyn Fn(u64) + Send + Sync>,
    /// The past chat being reopened, until the agent has.
    opening: Option<String>,
    /// This chat's own session, being loaded again after signing in, until the agent has. Its messages are already shown.
    resuming: Option<String>,
    past: Past,
    pictures: Pictures,
    cost: Option<String>,
    limits: Limits,
}

type Observer = Box<dyn Fn() + Send + Sync>;

struct Inner {
    state: Mutex<State>,
    observer: Mutex<Option<Arc<Observer>>>,
    /// The observer has been told and hasn't read the state since, so a burst of text is one call.
    told: AtomicBool,
    log: Box<dyn Fn(&str) + Send + Sync>,
}

#[derive(Clone)]
pub struct Chat {
    inner: Arc<Inner>,
}

impl Chat {
    /// `log` gets one line when an agent starts, ends or fails: never what was said, nor what the agent wrote to stderr.
    pub fn new(limits: Limits, log: impl Fn(&str) + Send + Sync + 'static) -> Chat {
        let state = State {
            status: Status::Idle,
            revision: 1,
            chat: 1,
            generation: 0,
            agent: None,
            agent_name: String::new(),
            problem: None,
            items: Vec::new(),
            next_item: 1,
            permissions: VecDeque::new(),
            queued: false,
            reply: 0,
            begin_reply: Box::new(|_| {}),
            opening: None,
            resuming: None,
            past: Past::default(),
            pictures: Pictures::default(),
            cost: None,
            limits,
        };
        Chat { inner: Arc::new(Inner { state: Mutex::new(state), observer: Mutex::default(), told: AtomicBool::new(false), log: Box::new(log) }) }
    }

    /// `begin` gets a message's reply number just before the agent gets the message, under the chat's lock.
    pub fn on_reply(self, begin: impl Fn(u64) + Send + Sync + 'static) -> Chat {
        self.lock().begin_reply = Box::new(begin);
        self
    }

    /// Called on any thread when something changed, once until the next `snapshot`.
    pub fn observe(&self, observer: Option<Observer>) {
        *self.inner.observer.lock().unwrap_or_else(|p| p.into_inner()) = observer.map(Arc::new);
        self.inner.told.store(false, Ordering::SeqCst);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Runs a change, then tells the observer, outside the lock.
    fn change<T>(&self, work: impl FnOnce(&mut State) -> T) -> T {
        let result = {
            let mut state = self.lock();
            state.revision += 1;
            work(&mut state)
        };
        if !self.inner.told.swap(true, Ordering::SeqCst) {
            let observer = self.inner.observer.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if let Some(observer) = observer {
                observer();
            }
        }
        result
    }

    /// What the panel shows: `{revision, chat, status, agent, problem?, queued, opening, cost?, auth, permission?, past, items}`,
    /// with only the items changed after revision `after` of chat `chat` (0, 0: all of them). `past` is `{supported?, loading,
    /// problem?, chats: [{id, title, updated?}]}`, newest first; `supported` is null until an agent has said.
    pub fn snapshot(&self, chat: u64, after: u64) -> Value {
        self.inner.told.store(false, Ordering::SeqCst);
        let state = self.lock();
        let after = if chat == state.chat { after } else { 0 };
        let items: Vec<Value> = state.items.iter().filter(|i| i.revision > after).map(item_json).collect();
        let permission = state.permissions.front().map(|p| {
            let mut json = call_json(&p.call, false);
            json["id"] = json!(p.id);
            json["options"] = json!(p.options);
            json["waiting"] = json!(state.permissions.len() - 1);
            json
        });
        let auth = state.agent.as_ref().map(|a| a.auth.iter().map(|m| json!({
            "id": m["id"], "name": m["name"], "description": m["description"], "terminal": m["type"] == "terminal",
        })).collect::<Vec<_>>()).unwrap_or_default();
        let supported = state.agent.as_ref().filter(|a| !a.capabilities.is_null()).map(Agent::reopens);
        let past = json!({"supported": supported, "loading": state.past.loading || state.past.wanted, "problem": state.past.problem, "chats": state.past.chats});
        json!({
            "revision": state.revision, "chat": state.chat, "status": state.status.name(), "agent": state.agent_name,
            "problem": state.problem.as_ref().map(|(title, detail)| json!({"title": title, "detail": detail})),
            "queued": state.queued, "opening": state.opening.is_some(), "past": past, "cost": state.cost, "auth": auth, "permission": permission, "items": items,
        })
    }

    pub fn status(&self) -> Status {
        self.lock().status
    }

    /// Clears the chat and starts `launch` (New Chat, or picking an agent). Returns at once.
    pub fn start(&self, launch: Launch, session: Session) {
        self.clear(None);
        self.spawn(launch, session);
    }

    /// Clears the chat and starts `launch` on one of its past chats, `id` from `snapshot`'s `past`. The agent tells the messages
    /// again and remembers them.
    pub fn reopen(&self, launch: Launch, session: Session, id: &str) {
        self.clear(Some(id.to_string()));
        self.spawn(launch, session);
    }

    fn clear(&self, opening: Option<String>) {
        self.end_agent();
        self.change(|state| {
            state.clear_items();
            state.queued = false;
            state.cost = None;
            state.opening = opening;
            state.resuming = None;
        });
    }

    /// Asks the agent for its past chats; they come in `snapshot`. Before the agent is ready, it's asked as soon as it is.
    pub fn list_past(&self) -> Result<(), String> {
        self.change(|state| {
            match state.status {
                Status::Idle | Status::Failed => return Err("The agent isn’t running. Start a new chat.".into()),
                Status::Starting | Status::SignIn => state.past.wanted = true,
                Status::Ready | Status::Working | Status::Stopping => state.ask_past(None),
            }
            Ok(())
        })
    }

    /// A picture from an item's `pictures`, as the file it came as. `None` once newer ones have taken its room.
    pub fn picture(&self, id: u64) -> Option<Arc<Vec<u8>>> {
        self.lock().pictures.get(id)
    }

    /// Starts an agent under the messages already shown.
    fn spawn(&self, launch: Launch, session: Session) {
        let generation = self.change(|state| {
            state.generation += 1;
            state.status = Status::Starting;
            state.problem = None;
            state.past = Past { wanted: state.past.wanted, ..Past::default() };
            state.permissions.clear();
            state.agent_name = launch.name.clone();
            state.generation
        });
        if let Err(why) = self.run(generation, launch, session) {
            self.fail(generation, "The agent could not start", why);
        }
    }

    fn run(&self, generation: u64, launch: Launch, session: Session) -> Result<(), String> {
        let mut command = Command::new(&launch.program);
        command.args(&launch.args).current_dir(&launch.workspace).env("PATH", &launch.path);
        // The agent is the user's own program and signs in with the user's own settings, so it gets the app's environment,
        // less Studio's development switches.
        for (name, _) in std::env::vars_os().filter(|(name, _)| name.to_string_lossy().starts_with("VIXEN_")) {
            command.env_remove(name);
        }
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
        let mut child = command.spawn().map_err(|e| format!("{}: {e}", launch.program.display()))?;
        let pid = child.id();
        let (stdin, stdout, stderr) = (child.stdin.take().expect("piped"), child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        let (outbox, waiting) = mpsc::channel::<Vec<u8>>();
        thread::spawn(move || write_loop(stdin, waiting));
        let tail: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let lines = tail.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            while let Ok(line) = rpc::read_line(&mut reader, 16 * 1024) {
                let Line::Message(line) = line else {
                    if line == Line::Eof { break } else { continue }
                };
                let mut lines = lines.lock().unwrap_or_else(|p| p.into_inner());
                if lines.len() == STDERR_LINES {
                    lines.pop_front();
                }
                lines.push_back(words::one_line(&String::from_utf8_lossy(&line), 400));
            }
        });
        (self.inner.log)(&format!("Agent Chat started {} (process {pid})", launch.name));
        let child = Arc::new(Mutex::new(child));
        self.change(|state| {
            let deadline = Some(Instant::now() + state.limits.start);
            state.agent = Some(Agent {
                launch, session, pid, child: child.clone(), outbox, stderr: tail, pending: HashMap::new(), next_request: 1,
                session_id: None, auth: Vec::new(), capabilities: Value::Null, deadline,
            });
            // No file-system or terminal capability: Studio offers the agent nothing but its MCP tools. `auth.terminal` only
            // says that Studio can open the agent's own sign-in in Terminal.
            state.request(Asked::Initialize, "initialize", json!({
                "protocolVersion": PROTOCOL,
                "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false, "auth": {"terminal": true}},
                "clientInfo": {"name": "vixen-studio", "title": "Vixen Studio", "version": env!("CARGO_PKG_VERSION")},
            }));
        });
        let chat = self.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match rpc::read_line(&mut reader, MAX_LINE) {
                    Ok(Line::Message(line)) => {
                        // Something other than JSON-RPC (a banner, a stray print) is skipped, as ACP's own libraries do.
                        if let Ok(message) = rpc::parse(&line) {
                            chat.received(generation, message);
                        }
                    }
                    Ok(Line::TooLong) => {}
                    Ok(Line::Eof) | Err(_) => break,
                }
            }
        });
        let chat = self.clone();
        thread::spawn(move || chat.watch(generation, child));
        Ok(())
    }

    /// Follows one process until it ends or is replaced.
    fn watch(&self, generation: u64, child: Arc<Mutex<Child>>) {
        loop {
            thread::sleep(Duration::from_millis(200));
            let exited = child.lock().unwrap_or_else(|p| p.into_inner()).try_wait();
            let (current, late, status) = {
                let state = self.lock();
                let late = state.agent.as_ref().and_then(|a| a.deadline).is_some_and(|d| Instant::now() >= d);
                (state.generation == generation && state.agent.is_some(), late, state.status)
            };
            if !current {
                return;
            }
            if let Ok(Some(exit)) = exited {
                // Its last words may still be on their way through the reader.
                thread::sleep(Duration::from_millis(150));
                let how = match exit.code() {
                    Some(code) => format!("It exited with status {code}."),
                    None => "Something ended it.".to_string(),
                };
                return self.fail(generation, "The agent stopped unexpectedly", how);
            }
            if late {
                let (title, why) = if status == Status::Stopping {
                    ("The agent didn’t stop", "Vixen Studio ended it. Changes it already made are still in Edit ▸ Undo.")
                } else {
                    ("The agent didn’t answer", "It started but never became ready.")
                };
                return self.fail(generation, title, why.to_string());
            }
        }
    }

    /// Ends the process of `generation` with a problem for the user, and what the agent last wrote to stderr.
    fn fail(&self, generation: u64, title: &str, why: String) {
        let ended = self.change(|state| {
            if state.generation != generation {
                return None;
            }
            let agent = state.agent.take();
            let said = agent.as_ref().map(|a| a.stderr.lock().unwrap_or_else(|p| p.into_inner()).iter().cloned().collect::<Vec<_>>().join("\n")).unwrap_or_default();
            state.status = Status::Failed;
            state.problem = Some((title.to_string(), if said.is_empty() { why } else { format!("{why}\n\n{said}") }));
            state.finish_turn();
            Some((agent, state.agent_name.clone()))
        });
        if let Some((agent, name)) = ended {
            (self.inner.log)(&format!("Agent Chat: {name}: {title}"));
            if let Some(agent) = agent {
                thread::spawn(move || end(agent));
            }
        }
    }

    fn end_agent(&self) {
        let agent = self.change(|state| {
            state.generation += 1;
            state.finish_turn();
            state.agent.take()
        });
        if let Some(agent) = agent {
            thread::spawn(move || end(agent));
        }
    }

    /// Closes the chat's agent; the messages stay.
    pub fn close(&self) {
        self.end_agent();
        self.change(|state| {
            state.status = Status::Idle;
            state.problem = None;
        });
    }

    /// Ends the agent and waits until it's gone: for quitting.
    pub fn shutdown(&self) {
        let agent = self.change(|state| {
            state.generation += 1;
            state.status = Status::Idle;
            state.agent.take()
        });
        if let Some(agent) = agent {
            end(agent);
        }
    }

    /// Sends the user's message. Before the agent is ready it waits, and goes when the agent is. `Err` while it's working.
    pub fn send(&self, text: &str) -> Result<(), String> {
        self.send_with(text, Vec::new())
    }

    /// `send`, telling the agent what the user has open too.
    pub fn send_with(&self, text: &str, context: Vec<Part>) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("Type a message first.".into());
        }
        self.change(|state| {
            match state.status {
                Status::Ready => {}
                Status::Starting | Status::SignIn if state.opening.is_some() => return Err("Wait until the chat has opened.".to_string()),
                Status::Starting | Status::SignIn if !state.queued => {}
                Status::Starting | Status::SignIn => return Err("Your last message is still waiting for the agent.".to_string()),
                Status::Working | Status::Stopping => return Err("The agent is still working. Stop it, or wait for it to finish.".to_string()),
                Status::Idle | Status::Failed => return Err("The agent isn’t running. Start a new chat.".to_string()),
            }
            state.reply += 1;
            let reply = state.reply;
            let item = state.add("user", text.to_string());
            (item.context, item.reply) = (context, reply);
            if state.status == Status::Ready {
                state.prompt();
            } else {
                state.queued = true;
            }
            Ok(())
        })
    }

    /// Stops the current turn: every permission question is answered "cancelled", as ACP requires, and the agent told to stop.
    /// A second Stop while it's still stopping ends the agent.
    pub fn stop(&self) {
        let force = self.change(|state| {
            match state.status {
                Status::Working => {
                    state.status = Status::Stopping;
                    let limit = state.limits.stop;
                    if let Some(agent) = &mut state.agent {
                        agent.deadline = Some(Instant::now() + limit);
                        let session = agent.session_id.clone();
                        agent.send(rpc::notification("session/cancel", json!({"sessionId": session})));
                    }
                    // After the cancel, so the agent never takes a cancelled question for a no and goes on.
                    state.cancel_permissions();
                    None
                }
                Status::Stopping => Some(state.generation),
                _ => None,
            }
        });
        if let Some(generation) = force {
            self.fail(generation, "The agent was ended", "It hadn’t stopped yet. Changes it already made are still in Edit ▸ Undo.".into());
        }
    }

    /// Answers permission question `id` with one of the options the agent offered. Only a person's click calls this.
    pub fn answer(&self, id: u64, option: &str) -> Result<(), String> {
        self.change(|state| {
            let at = state.permissions.iter().position(|p| p.id == id).ok_or("That question was already answered.")?;
            if !state.permissions[at].options.iter().any(|o| o["id"] == option) {
                return Err("The agent didn’t offer that answer.".to_string());
            }
            let question = state.permissions.remove(at).expect("found");
            if question.options.iter().any(|o| o["id"] == option && o["kind"].as_str().is_some_and(|k| k.starts_with("reject"))) {
                state.declined(&question.call["toolCallId"]);
            }
            if let Some(agent) = &mut state.agent {
                agent.send(rpc::response(&question.rpc, Ok(json!({"outcome": {"outcome": "selected", "optionId": option}}))));
            }
            Ok(())
        })
    }

    /// Signs in with one of the agent's methods. The agent does it itself (a browser page, usually); for a terminal method
    /// this returns the command to run in Terminal, and the panel offers Try Again afterwards.
    pub fn sign_in(&self, method: &str) -> Result<Option<String>, String> {
        self.change(|state| {
            let agent = state.agent.as_mut().ok_or("The agent isn’t running.")?;
            let found = agent.auth.iter().find(|m| m["id"] == method).cloned().ok_or("The agent doesn’t offer that.")?;
            if found["type"] == "terminal" {
                return Ok(Some(terminal_command(&agent.launch, &found)));
            }
            state.problem = None;
            state.status = Status::Starting;
            // Signing in takes a person as long as it takes: no deadline.
            state.request(Asked::Authenticate, "authenticate", json!({"methodId": method}));
            Ok(None)
        })
    }

    /// Try Again after signing in elsewhere or a failure: starts the agent afresh. The messages and an unsent one stay. After
    /// signing in, the same agent is asked to go on with its session; after a failure it isn't, as that may be what failed.
    pub fn retry(&self, launch: Launch, session: Session) {
        self.change(|state| {
            let signed_out = state.status == Status::SignIn && state.opening.is_none();
            let open = state.agent.as_ref().filter(|a| signed_out && a.launch.id == launch.id).and_then(|a| a.session_id.clone().or(state.resuming.clone()));
            state.resuming = open;
            if state.resuming.is_none() {
                state.forgotten();
            }
        });
        self.end_agent();
        self.spawn(launch, session);
    }

    fn received(&self, generation: u64, message: Incoming) {
        let files = self.change(|state| {
            if state.generation != generation || state.agent.is_none() {
                return Vec::new();
            }
            match message {
                Incoming::Response { id, result } => {
                    if let Some(asked) = state.agent.as_mut().and_then(|a| a.pending.remove(&id)) {
                        state.answered(asked, result);
                    }
                }
                Incoming::Notification { method, params } if method == "session/update" && state.is_ours(&params) => state.updated(&params["update"]),
                Incoming::Notification { .. } => {}
                Incoming::Request { id, method, params } if method == "session/request_permission" => state.asked(id, &params),
                Incoming::Request { id, method, .. } => {
                    let error = RpcError::new(rpc::METHOD_NOT_FOUND, format!("Vixen Studio doesn't offer {method}"));
                    state.agent.as_mut().expect("checked").send(rpc::response(&id, Err(error)));
                }
            }
            state.picture_files()
        });
        // Read now, before the agent goes on and maybe draws over it, but not under the lock.
        for (item, path, profile) in files {
            if let Some(bytes) = pictures::read(&path, Path::new(&profile)) {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.change(|state| {
                    let revision = state.revision;
                    if state.generation != generation {
                        return;
                    }
                    if let Some(item) = state.items.iter_mut().rfind(|i| i.id == item) {
                        item.pictures.push((state.pictures.add(bytes), name));
                        item.revision = revision;
                    }
                });
            }
        }
        // `answered` may have found the agent unusable.
        let broken = {
            let state = self.lock();
            (state.generation == generation && state.status == Status::Failed && state.agent.is_some()).then(|| state.problem.clone().unwrap_or_default())
        };
        if let Some((title, why)) = broken {
            self.fail(generation, &title, why);
        }
    }
}

impl Agent {
    fn send(&mut self, bytes: Vec<u8>) {
        // The writer only goes away with the process, which the watch thread reports.
        let _ = self.outbox.send(bytes);
    }

    /// It can say which chats it has, and open one again with its messages.
    fn reopens(&self) -> bool {
        self.capabilities["loadSession"] == true && self.capabilities["sessionCapabilities"]["list"].is_object()
    }
}

impl State {
    fn request(&mut self, asked: Asked, method: &str, params: Value) {
        if let Some(agent) = &mut self.agent {
            let id = agent.next_request;
            agent.next_request += 1;
            agent.pending.insert(id, asked);
            agent.send(rpc::request(id, method, params));
        }
    }

    fn is_ours(&self, params: &Value) -> bool {
        self.agent.as_ref().is_some_and(|a| a.session_id.is_some() && params["sessionId"].as_str() == a.session_id.as_deref())
    }

    fn broken(&mut self, title: &str, why: String) {
        self.status = Status::Failed;
        self.problem = Some((title.into(), why));
    }

    /// The panel starts over.
    fn clear_items(&mut self) {
        self.items.clear();
        self.pictures.clear();
        self.chat += 1;
    }

    /// Says that the agent no longer knows the messages shown, if it has answered any.
    fn forgotten(&mut self) {
        if self.items.iter().any(|i| !matches!(i.kind, "user" | "note")) {
            // A waiting message is above the note too, but the agent does get that one.
            let which = if self.queued { "before your last one" } else { "above" };
            self.add("note", format!("The agent started again. It doesn’t remember the messages {which}."));
        }
    }

    /// Starts the session: a new one, the past chat being reopened, or this chat's own after signing in again.
    fn new_session(&mut self) {
        let Some(agent) = &mut self.agent else { return };
        agent.deadline = Some(Instant::now() + self.limits.start);
        let mut params = json!({
            "cwd": agent.launch.workspace,
            "mcpServers": [{"name": words::SERVER, "command": agent.session.helper, "args": ["--profile", agent.session.profile, "--chat"], "env": []}],
        });
        self.status = Status::Starting;
        if let Some(id) = self.opening.clone() {
            if agent.capabilities["loadSession"] != true {
                return self.broken("This agent can’t reopen chats", "Start a new chat instead.".into());
            }
            params["sessionId"] = json!(id);
            // Its messages come before the answer.
            agent.session_id = Some(id);
            self.clear_items();
            return self.request(Asked::LoadSession, "session/load", params);
        }
        if let Some(id) = self.resuming.clone() {
            if agent.capabilities["loadSession"] == true {
                params["sessionId"] = json!(id);
                agent.session_id = Some(id);
                return self.request(Asked::LoadSession, "session/load", params);
            }
            self.resuming = None;
            agent.session_id = None;
            self.forgotten();
        }
        self.request(Asked::NewSession, "session/new", params);
    }

    /// Sends the user's last message.
    fn prompt(&mut self) {
        let Some(item) = self.items.iter().rfind(|i| i.kind == "user") else { return };
        let mut blocks = vec![json!({"type": "text", "text": item.text})];
        if !item.context.is_empty() {
            blocks.push(json!({"type": "text", "text": words::context(item.context.iter().map(|p| p.text.as_str()))}));
        }
        (self.begin_reply)(item.reply);
        let session = self.agent.as_ref().and_then(|a| a.session_id.clone());
        self.queued = false;
        self.status = Status::Working;
        self.problem = None;
        self.request(Asked::Prompt, "session/prompt", json!({"sessionId": session, "prompt": blocks}));
    }

    /// The session is there.
    fn ready(&mut self) {
        self.status = Status::Ready;
        if std::mem::take(&mut self.past.wanted) {
            self.ask_past(None);
        }
        if self.queued {
            self.prompt();
        }
    }

    fn ask_past(&mut self, cursor: Option<&str>) {
        let Some(agent) = self.agent.as_ref().filter(|a| a.reopens()) else { return };
        // The chats of Studio's own folder: the agent may have many others.
        let mut params = json!({"cwd": agent.launch.workspace});
        match cursor {
            Some(cursor) => params["cursor"] = json!(cursor),
            None if self.past.loading => return,
            None => self.past.pages = 0,
        }
        self.past.loading = true;
        self.past.problem = None;
        self.request(Asked::ListSessions, "session/list", params);
    }

    fn listed(&mut self, answer: &Value) {
        let Some(agent) = &self.agent else { return };
        let folder = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let ours = folder(&agent.launch.workspace);
        let mut chats = if self.past.pages == 0 { Vec::new() } else { std::mem::take(&mut self.past.chats) };
        for chat in answer["sessions"].as_array().into_iter().flatten() {
            let (Some(id), Some(cwd)) = (chat["sessionId"].as_str(), chat["cwd"].as_str()) else { continue };
            // Not the open one, nor another folder's from an agent that ignores the filter.
            if agent.session_id.as_deref() == Some(id) || folder(Path::new(cwd)) != ours || chats.iter().any(|c| c["id"] == id) {
                continue;
            }
            let title = words::one_line(&words::without_context(chat["title"].as_str().unwrap_or("")), 120);
            chats.push(json!({"id": id, "title": if title.is_empty() { "Untitled chat".into() } else { title }, "updated": chat["updatedAt"].as_str()}));
        }
        // ISO 8601, so the text sorts as the time does.
        chats.sort_by(|a, b| b["updated"].as_str().cmp(&a["updated"].as_str()));
        self.past.chats = chats;
        self.past.pages += 1;
        match answer["nextCursor"].as_str() {
            Some(cursor) if self.past.pages < MAX_PAGES => self.ask_past(Some(cursor)),
            _ => self.past.loading = false,
        }
    }

    fn needs_sign_in(&mut self) {
        if let Some(agent) = &mut self.agent {
            agent.deadline = None;
        }
        self.status = Status::SignIn;
    }

    fn answered(&mut self, asked: Asked, result: Result<Value, RpcError>) {
        // Listing goes on beside the rest: its answer says nothing about a step with a time limit.
        if let Some(agent) = self.agent.as_mut().filter(|_| asked != Asked::ListSessions) {
            agent.deadline = None;
        }
        match (asked, result) {
            (Asked::ListSessions, Ok(answer)) => self.listed(&answer),
            (Asked::ListSessions, Err(error)) => {
                self.past.loading = false;
                self.past.problem = Some(error_text(&error));
            }
            (Asked::Initialize, Ok(answer)) => {
                if answer["protocolVersion"].as_u64() != Some(PROTOCOL) {
                    return self.broken("This agent speaks a different version of ACP", "Vixen Studio needs an agent that supports ACP version 1. Updating the agent may help.".into());
                }
                if let Some(agent) = &mut self.agent {
                    agent.capabilities = json!({"loadSession": answer["agentCapabilities"]["loadSession"], "sessionCapabilities": answer["agentCapabilities"]["sessionCapabilities"]});
                    // Methods that want Studio to hand over a key are left out: Studio never handles credentials.
                    agent.auth = answer["authMethods"].as_array().cloned().unwrap_or_default().into_iter()
                        .filter(|m| m["id"].is_string() && m["name"].is_string() && m["_meta"].get("api-key").is_none()).collect();
                }
                self.new_session();
            }
            (Asked::NewSession, Ok(answer)) => match answer["sessionId"].as_str() {
                Some(id) => {
                    if let Some(agent) = &mut self.agent {
                        agent.session_id = Some(id.to_string());
                    }
                    self.ready();
                }
                None => self.broken("The agent didn’t start a chat", "It answered without a session.".into()),
            },
            (Asked::LoadSession, Ok(_)) => {
                self.opening = None;
                self.resuming = None;
                self.finish_turn();
                self.ready();
            }
            (Asked::LoadSession, Err(error)) if error.code != AUTH_REQUIRED && self.resuming.take().is_some() => {
                // The chat goes on without its memory, rather than not at all.
                if let Some(agent) = &mut self.agent {
                    agent.session_id = None;
                }
                self.forgotten();
                self.new_session();
            }
            (Asked::LoadSession, Err(error)) if error.code != AUTH_REQUIRED => self.broken("The agent couldn’t open this chat", error_text(&error)),
            (Asked::Authenticate, Ok(_)) => {
                if self.opening.is_none() {
                    // Signed out in the middle of a chat: its session is still the agent's.
                    self.resuming = self.agent.as_ref().and_then(|a| a.session_id.clone()).or(self.resuming.take());
                }
                self.new_session();
            }
            (Asked::Authenticate, Err(error)) => {
                self.needs_sign_in();
                self.problem = Some(("Signing in didn’t work".into(), error_text(&error)));
            }
            (Asked::Prompt, Ok(answer)) => {
                let stopping = self.status == Status::Stopping;
                self.finish_turn();
                self.status = Status::Ready;
                let note = match answer["stopReason"].as_str() {
                    _ if stopping => "Stopped.",
                    Some("cancelled") => "Stopped.",
                    Some("max_tokens") => "The agent reached its length limit and stopped here. Ask it to continue.",
                    Some("max_turn_requests") => "The agent reached its step limit and stopped here. Ask it to continue.",
                    Some("refusal") => "The agent declined to go on with this.",
                    _ => return,
                };
                self.add("note", note.to_string());
            }
            (_, Err(error)) if error.code == AUTH_REQUIRED => {
                self.finish_turn();
                if asked == Asked::Prompt {
                    // Nothing came of it, so it goes again after signing in.
                    self.queued = self.items.iter().any(|i| i.kind == "user");
                }
                self.needs_sign_in();
            }
            (Asked::Prompt, Err(error)) => {
                let stopping = self.status == Status::Stopping;
                self.finish_turn();
                self.status = Status::Ready;
                self.add("note", if stopping { "Stopped.".into() } else { format!("The agent couldn’t finish: {}", error_text(&error)) });
            }
            (Asked::Initialize | Asked::NewSession | Asked::LoadSession, Err(error)) => self.broken("The agent could not start a chat", error_text(&error)),
        }
    }

    /// A turn is over: open questions are cancelled, and calls the agent never closed no longer look busy.
    fn finish_turn(&mut self) {
        self.cancel_permissions();
        let revision = self.revision;
        for item in self.items.iter_mut().filter(|i| i.kind == "tool" && !i.ended) {
            if !matches!(item.call["status"].as_str(), Some("completed" | "failed")) {
                item.ended = true;
                item.revision = revision;
            }
        }
    }

    /// The user said no to a call: whatever the agent reports of it, that's how it ended.
    fn declined(&mut self, id: &Value) {
        let revision = self.revision;
        if let Some(item) = self.items.iter_mut().rfind(|i| i.kind == "tool" && &i.call["toolCallId"] == id) {
            item.call["declined"] = json!(true);
            item.revision = revision;
        }
    }

    fn cancel_permissions(&mut self) {
        for question in self.permissions.drain(..) {
            if let Some(agent) = &mut self.agent {
                agent.send(rpc::response(&question.rpc, Ok(json!({"outcome": {"outcome": "cancelled"}}))));
            }
        }
    }

    fn add(&mut self, kind: &'static str, text: String) -> &mut Item {
        if self.items.len() >= MAX_ITEMS {
            // The panel drops them on the next New Chat; the agent still knows the whole conversation.
            self.items.drain(..MAX_ITEMS / 10);
        }
        let id = self.next_item;
        self.next_item += 1;
        self.items.push(Item { id, revision: self.revision, kind, text, call: Value::Null, ended: false, message: None, pictures: Vec::new(), looked: false, context: Vec::new(), reply: 0 });
        self.items.last_mut().expect("just added")
    }

    fn updated(&mut self, update: &Value) {
        if self.opening.is_some() || self.resuming.is_some() {
            // A long chat takes a while to tell; each message says it's getting there.
            if let Some(agent) = &mut self.agent {
                agent.deadline = Some(Instant::now() + self.limits.start);
            }
        }
        if self.resuming.is_some() {
            // Told again, but still shown, with what the agent doesn't know: each reply's number, for Undo, and its pictures.
            return;
        }
        match update["sessionUpdate"].as_str().unwrap_or("") {
            // Only a chat being reopened: the user's own are there already.
            "user_message_chunk" if self.opening.is_some() => self.append("user", update),
            "agent_message_chunk" => self.append("agent", update),
            "agent_thought_chunk" => self.append("thought", update),
            "tool_call" | "tool_call_update" => self.tool(update),
            "plan" => {
                let lines: Vec<String> = update["entries"].as_array().into_iter().flatten().filter_map(|e| {
                    let mark = match e["status"].as_str() { Some("completed") => "✓", Some("in_progress") => "▸", _ => "○" };
                    Some(format!("{mark} {}", words::one_line(e["content"].as_str()?, 200)))
                }).collect();
                let (text, revision) = (lines.join("\n"), self.revision);
                // One plan per turn, brought up to date in place.
                let turn = self.items.iter().rposition(|i| i.kind == "user").unwrap_or(0);
                match self.items.iter_mut().skip(turn).find(|i| i.kind == "plan") {
                    Some(item) => {
                        item.text = text;
                        item.revision = revision;
                    }
                    None if !text.is_empty() => {
                        self.add("plan", text);
                    }
                    None => {}
                }
            }
            "usage_update" => {
                if let (Some(amount), Some(currency)) = (update["cost"]["amount"].as_f64(), update["cost"]["currency"].as_str()) {
                    self.cost = Some(if currency == "USD" { format!("${amount:.2}") } else { format!("{amount:.2} {}", words::clip(currency, 8)) });
                }
            }
            _ => {}
        }
    }

    fn append(&mut self, kind: &'static str, update: &Value) {
        if kind == "agent" {
            if let Some(bytes) = pictures::in_block(&update["content"]) {
                let id = self.pictures.add(bytes);
                self.add("picture", String::new()).pictures.push((id, "Picture".into()));
                return;
            }
        }
        let Some(text) = words::content_text(&update["content"]).filter(|t| !t.is_empty()) else { return };
        let message = update["messageId"].as_str().map(str::to_string);
        let revision = self.revision;
        if let Some(last) = self.items.last_mut().filter(|i| i.kind == kind && (i.message == message || (kind == "user" && words::is_context(&text)))) {
            if last.text.len() < MAX_TEXT {
                last.text.push_str(&text);
                last.revision = revision;
            }
            return;
        }
        // An agent's leading blank lines aren't a message.
        if !text.trim().is_empty() {
            self.add(kind, text).message = message;
        }
    }

    fn tool(&mut self, update: &Value) {
        let Some(id) = update["toolCallId"].as_str() else { return };
        let revision = self.revision;
        let at = self.items.iter().rposition(|i| i.kind == "tool" && i.call["toolCallId"] == id).unwrap_or_else(|| {
            self.add("tool", String::new());
            self.items.len() - 1
        });
        let item = &mut self.items[at];
        item.revision = revision;
        merge_call(&mut item.call, update);
        // Pictures leave the call, which is copied often. New content replaces the old, pictures too.
        if let Some(blocks) = item.call["content"].as_array_mut().filter(|_| update["content"].is_array()) {
            let mut shown = Vec::new();
            blocks.retain(|block| match pictures::in_block(&block["content"]) {
                Some(bytes) => {
                    shown.push((self.pictures.add(bytes), "Picture".to_string()));
                    false
                }
                None => true,
            });
            if !shown.is_empty() {
                item.pictures = shown;
            }
        }
    }

    /// The picture files that Studio's tools have just said they wrote, as `(item, file, profile)`, each once. A reopened chat's
    /// are left out: something else may have been drawn over them since.
    fn picture_files(&mut self) -> Vec<(u64, PathBuf, String)> {
        let Some(agent) = &self.agent else { return Vec::new() };
        let reopening = self.opening.is_some();
        let mut files = Vec::new();
        for item in self.items.iter_mut().rev().take_while(|i| i.kind != "user").filter(|i| i.kind == "tool" && !i.looked && i.call["status"] == "completed") {
            item.looked = true;
            if !reopening && item.pictures.is_empty() && words::studio_tool(&item.call).is_some() {
                files.extend(pictures::named_in(&words::result_text(&item.call)).map(|path| (item.id, path, agent.session.profile.clone())));
            }
        }
        files
    }

    /// `session/request_permission`: always put to the user, never answered here.
    fn asked(&mut self, rpc: Value, params: &Value) {
        let options: Vec<Value> = params["options"].as_array().into_iter().flatten()
            .filter(|o| o["optionId"].is_string() && o["name"].is_string())
            .map(|o| json!({"id": o["optionId"], "name": words::one_line(o["name"].as_str().unwrap_or(""), 200), "kind": o["kind"]}))
            .collect();
        if !self.is_ours(params) || self.status != Status::Working || options.is_empty() {
            // Nobody to ask: the turn is being stopped, or there's nothing to choose.
            if let Some(agent) = &mut self.agent {
                agent.send(rpc::response(&rpc, Ok(json!({"outcome": {"outcome": "cancelled"}}))));
            }
            return;
        }
        // The question may name only the call's id; what's already known of the call fills in the rest.
        let id = &params["toolCall"]["toolCallId"];
        let mut call = self.items.iter().rfind(|i| i.kind == "tool" && &i.call["toolCallId"] == id).map(|i| i.call.clone()).unwrap_or(Value::Null);
        merge_call(&mut call, &params["toolCall"]);
        let id = self.next_item;
        self.next_item += 1;
        self.permissions.push_back(Permission { id, rpc, call, options });
    }
}

/// Lays an update's fields over a call. A missing or null field leaves what's there.
fn merge_call(call: &mut Value, update: &Value) {
    if !call.is_object() {
        *call = json!({"status": "pending"});
    }
    for key in ["toolCallId", "title", "name", "kind", "status", "content", "rawInput", "rawOutput"] {
        if !update[key].is_null() {
            call[key] = update[key].clone();
        }
    }
}

fn item_json(item: &Item) -> Value {
    let pictures: Vec<Value> = item.pictures.iter().map(|(id, name)| json!({"id": id, "name": name})).collect();
    if item.kind == "user" {
        let context: Vec<&str> = item.context.iter().map(|p| p.label.as_str()).collect();
        return json!({"id": item.id, "kind": "user", "text": words::without_context(&item.text), "context": context, "reply": item.reply});
    }
    if item.kind != "tool" {
        return json!({"id": item.id, "kind": item.kind, "text": item.text, "pictures": pictures});
    }
    let mut json = call_json(&item.call, item.ended);
    json["pictures"] = json!(pictures);
    json["id"] = json!(item.id);
    json["kind"] = json!("tool");
    json
}

/// A tool call for the panel: `{title, studio, subject, status, outcome, input, output}`, `status` being running, done, failed
/// or stopped.
fn call_json(call: &Value, ended: bool) -> Value {
    let tool = words::studio_tool(call);
    let arguments = words::arguments(call);
    let title = match &tool {
        Some(tool) => words::plain_tool(tool),
        None => words::one_line(call["title"].as_str().or(call["name"].as_str()).unwrap_or("Agent’s own tool"), 400),
    };
    let declined = call["declined"] == true;
    let status = match call["status"].as_str() {
        _ if declined => "stopped",
        Some("completed") => "done",
        Some("failed") => "failed",
        _ if ended => "stopped",
        _ => "running",
    };
    let output = words::result_text(call);
    let input = match arguments {
        Value::Null => String::new(),
        Value::Object(o) if o.is_empty() => String::new(),
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    json!({
        "title": title, "studio": tool.is_some(), "subject": words::subject(arguments), "status": status,
        "outcome": match status { _ if declined => "You didn’t allow this.".into(), "done" | "failed" => words::outcome(&output, status == "failed"), _ => String::new() },
        "input": words::clip(&input, MAX_DETAIL), "output": words::clip(&output, MAX_DETAIL),
    })
}

fn error_text(error: &RpcError) -> String {
    // Agents often put the useful part in `data`, under a bare "Internal error".
    let detail = error.data.as_ref().and_then(|d| d.as_str().or(d["details"].as_str()).or(d["message"].as_str()));
    words::one_line(&match detail {
        Some(detail) if !error.message.contains(detail) => format!("{}: {detail}", error.message),
        _ => error.message.clone(),
    }, 600)
}

/// The agent's own command with a terminal sign-in method's arguments, quoted for a shell.
fn terminal_command(launch: &Launch, method: &Value) -> String {
    let mut line = format!("cd {} && env PATH={}", quote(&launch.workspace.to_string_lossy()), quote(&launch.path));
    for (name, value) in method["env"].as_object().into_iter().flatten() {
        // `env` takes the first word without "=" as the program, so a name is never anything else.
        if let Some(value) = value.as_str().filter(|_| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')) {
            line += &format!(" {}", quote(&format!("{name}={value}")));
        }
    }
    line += &format!(" {}", quote(&launch.program.to_string_lossy()));
    for arg in launch.args.iter().map(String::as_str).chain(method["args"].as_array().into_iter().flatten().filter_map(Value::as_str)) {
        line += &format!(" {}", quote(arg));
    }
    line
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn write_loop(mut stdin: ChildStdin, waiting: mpsc::Receiver<Vec<u8>>) {
    while let Ok(bytes) = waiting.recv() {
        if stdin.write_all(&bytes).and_then(|_| stdin.flush()).is_err() {
            break;
        }
    }
}

/// Ends an agent and everything it started: its stdin closes, which asks it to exit, then the whole process group goes.
fn end(agent: Agent) {
    let Agent { pid, child, outbox, .. } = agent;
    drop(outbox);
    let mut child = child.lock().unwrap_or_else(|p| p.into_inner());
    for (signal, patience) in [(None, 500), (Some(libc::SIGTERM), 700)] {
        if let Some(signal) = signal {
            signal_group(pid, signal);
        }
        let deadline = Instant::now() + Duration::from_millis(patience);
        while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
            thread::sleep(Duration::from_millis(20));
        }
    }
    signal_group(pid, libc::SIGKILL);
    let _ = child.wait();
}
