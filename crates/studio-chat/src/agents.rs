//! The agents Agent Chat can run: finding one that's installed, installing one when the user clicks Install, and the
//! command that starts it. No agent is bundled and nothing is downloaded without that click.
//!
//! An app opened from Finder gets a bare PATH, so the user's own is asked of their login shell once, when setup is shown.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use studio_plugins::registry::{private_dir, read_json, write_atomic};

/// An agent Studio can install. Versions are pinned, so what a click downloads is what Studio was written against.
struct Known {
    id: &'static str,
    name: &'static str,
    provider: &'static str,
    /// The command an agent installed by the user has.
    command: &'static str,
    package: &'static str,
    version: &'static str,
    download: &'static str,
    /// The oldest Node.js it runs on.
    node: u32,
}

const KNOWN: [Known; 2] = [
    Known {
        id: "claude",
        name: "Claude",
        provider: "Anthropic",
        command: "claude-agent-acp",
        package: "@agentclientprotocol/claude-agent-acp",
        version: "0.119.2",
        download: "350 MB",
        node: 22,
    },
    Known {
        id: "codex",
        name: "Codex",
        provider: "OpenAI",
        command: "codex-acp",
        package: "@agentclientprotocol/codex-acp",
        version: "2.17.0",
        download: "390 MB",
        node: 22,
    },
];
pub const CUSTOM: &str = "custom";

/// How to start an agent.
#[derive(Clone, Debug, PartialEq)]
pub struct Launch {
    pub id: String,
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    /// PATH for the agent, which starts tools of its own.
    pub path: String,
    /// Where it works: a folder of Studio's own, never the show folder, so its file tools don't start among show files.
    pub workspace: PathBuf,
}

/// An install in progress, or how the last one went.
#[derive(Clone, Default)]
struct Install {
    agent: String,
    running: bool,
    line: String,
    error: Option<String>,
    pid: u32,
    cancelled: bool,
}

pub struct Agents {
    root: PathBuf,
    path: OnceLock<String>,
    install: Arc<Mutex<Install>>,
}

impl Agents {
    pub fn new(root: &Path) -> Agents {
        Agents { root: root.to_path_buf(), path: OnceLock::new(), install: Arc::default() }
    }

    fn settings(&self) -> Value {
        read_json(&self.root.join("settings.json"), 64 * 1024).ok().flatten().filter(Value::is_object).unwrap_or_else(|| json!({}))
    }

    fn save(&self, change: impl FnOnce(&mut Value)) -> Result<(), String> {
        private_dir(&self.root)?;
        let mut settings = self.settings();
        change(&mut settings);
        write_atomic(&self.root.join("settings.json"), settings.to_string().as_bytes())
    }

    /// The agent the user picked last, if any.
    pub fn chosen(&self) -> Option<String> {
        self.settings()["agent"].as_str().map(str::to_string)
    }

    pub fn choose(&self, id: &str) -> Result<(), String> {
        self.save(|s| s["agent"] = json!(id))
    }

    /// Remembers the custom agent's command line, refusing one that can't run.
    pub fn set_custom(&self, line: &str) -> Result<(), String> {
        let words = split_command(line)?;
        self.find(&words[0]).ok_or_else(|| format!("“{}” wasn't found. Use the full path of the agent's command.", words[0]))?;
        self.save(|s| s["custom"] = json!(line.trim()))
    }

    /// PATH for agents: the login shell's, then the usual places. Blocks up to a few seconds the first time.
    pub fn path(&self) -> &str {
        self.path.get_or_init(|| {
            let home = std::env::var("HOME").unwrap_or_default();
            let mut folders: Vec<String> = Vec::new();
            let shell = shell_path().unwrap_or_default();
            let own = std::env::var("PATH").unwrap_or_default();
            let usual = format!("{home}/.local/bin:{home}/.volta/bin:{home}/.bun/bin:{home}/.npm-global/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin");
            for folder in shell.split(':').chain(own.split(':')).chain(usual.split(':')) {
                if folder.starts_with('/') && !folders.iter().any(|f| f == folder) {
                    folders.push(folder.to_string());
                }
            }
            folders.join(":")
        })
    }

    /// A command by name on `path`, or by absolute or `~/` path.
    fn find(&self, command: &str) -> Option<PathBuf> {
        if let Some(rest) = command.strip_prefix("~/") {
            return self.find(&format!("{}/{rest}", std::env::var("HOME").ok()?));
        }
        if command.contains('/') {
            return Some(PathBuf::from(command)).filter(|p| p.is_absolute() && runnable(p));
        }
        self.path().split(':').map(|dir| Path::new(dir).join(command)).find(|p| runnable(p))
    }

    fn installed_dir(&self, id: &str) -> PathBuf {
        self.root.join("Agents").join(id)
    }

    /// The package's entry script in Studio's own install of an agent.
    fn installed_script(&self, known: &Known) -> Option<PathBuf> {
        Some(self.installed_dir(known.id).join("node_modules").join(known.package).join("dist/index.js")).filter(|p| p.is_file())
    }

    fn installed_version(&self, known: &Known) -> Option<String> {
        let package = self.installed_dir(known.id).join("node_modules").join(known.package).join("package.json");
        read_json(&package, 1024 * 1024).ok().flatten()?["version"].as_str().map(str::to_string)
    }

    /// Everything the setup screen shows: `{chosen, custom, node, install, agents: [{id, name, provider, state:
    /// ready|installable|needsNode, detail, download, installed, update}]}`.
    pub fn list(&self) -> Value {
        let settings = self.settings();
        let node = self.find("node").and_then(|node| node_version(&node));
        let npm = self.find("npm").is_some();
        let agents: Vec<Value> = KNOWN
            .iter()
            .map(|known| {
                let own = self.find(known.command);
                let installed = self.installed_script(known).is_some();
                let node_ok = node.is_some_and(|major| major >= known.node);
                let (state, detail) = match (&own, installed, node_ok, npm) {
                    (Some(path), ..) => ("ready", format!("Found at {}", tilde(path))),
                    (None, true, true, _) => ("ready", "Installed by Vixen Studio".to_string()),
                    (None, false, true, true) => ("installable", format!("Not installed. A {} download from npm.", known.download)),
                    _ => ("needsNode", format!("Needs Node.js {} or later, a free download from nodejs.org.", known.node)),
                };
                let update = own.is_none() && installed && self.installed_version(known).as_deref() != Some(known.version);
                json!({"id": known.id, "name": known.name, "provider": known.provider, "state": state, "detail": detail,
                       "download": known.download, "installed": installed, "update": update})
            })
            .collect();
        let install = self.install.lock().unwrap_or_else(|p| p.into_inner()).clone();
        json!({"chosen": settings["agent"], "custom": settings["custom"].as_str().unwrap_or(""), "node": node,
               "install": {"agent": install.agent, "running": install.running, "line": install.line, "error": install.error},
               "agents": agents})
    }

    /// The command that starts agent `id`. The error says what to do.
    pub fn launch(&self, id: &str) -> Result<Launch, String> {
        let workspace = self.workspace()?;
        let launch = |name: &str, program: PathBuf, args: Vec<String>| Launch {
            id: id.to_string(), name: name.to_string(), program, args, path: self.path().to_string(), workspace: workspace.clone(),
        };
        if id == CUSTOM {
            let line = self.settings()["custom"].as_str().unwrap_or("").to_string();
            let mut words = split_command(&line)?;
            let program = self.find(&words[0]).ok_or_else(|| format!("“{}” wasn't found.", words[0]))?;
            let name = program.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Agent".into());
            words.remove(0);
            return Ok(launch(&name, program, words));
        }
        let known = KNOWN.iter().find(|k| k.id == id).ok_or("Choose an agent first.")?;
        if let Some(program) = self.find(known.command) {
            return Ok(launch(known.name, program, Vec::new()));
        }
        let script = self.installed_script(known).ok_or_else(|| format!("{} isn't installed.", known.name))?;
        let node = self.find("node").ok_or("Node.js wasn't found. Install it from nodejs.org, then try again.")?;
        Ok(launch(known.name, node, vec![script.to_string_lossy().into_owned()]))
    }

    /// The agent's working folder, holding the notes agents read about where they are.
    fn workspace(&self) -> Result<PathBuf, String> {
        let folder = self.root.join("Workspace");
        private_dir(&folder)?;
        for name in ["AGENTS.md", "CLAUDE.md"] {
            let path = folder.join(name);
            if std::fs::read_to_string(&path).ok().as_deref() != Some(WORKSPACE_NOTES) {
                write_atomic(&path, WORKSPACE_NOTES.as_bytes())?;
            }
        }
        Ok(folder)
    }

    /// Downloads agent `id` with npm in the background, into a folder of Studio's own. Only the user's click calls this.
    /// Install scripts are off (neither package has one), and a stopped or failed download leaves nothing behind.
    pub fn install(&self, id: &str, changed: Arc<dyn Fn() + Send + Sync>) -> Result<(), String> {
        let known = KNOWN.iter().find(|k| k.id == id).ok_or("Unknown agent")?;
        let npm = self.find("npm").ok_or("npm wasn't found. Install Node.js from nodejs.org, then try again.")?;
        let (target, partial) = (self.installed_dir(id), self.root.join("Agents").join(format!("{id}.partial")));
        let mut state = self.install.lock().unwrap_or_else(|p| p.into_inner());
        if state.running {
            return Err("An install is already running.".into());
        }
        private_dir(&self.root)?;
        private_dir(&self.root.join("Agents"))?;
        remove_folder(&partial)?;
        private_dir(&partial)?;
        let mut child = Command::new(npm)
            .args(["install", "--prefix"])
            .arg(&partial)
            .args(["--no-audit", "--no-fund", "--ignore-scripts", "--omit=dev", "--save-exact"])
            .arg(format!("{}@{}", known.package, known.version))
            .current_dir(&partial)
            .env("PATH", self.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|e| format!("npm could not start: {e}"))?;
        *state = Install { agent: id.into(), running: true, line: format!("Downloading {}…", known.name), pid: child.id(), ..Install::default() };
        drop(state);
        let (install, name) = (self.install.clone(), known.name);
        let entry = partial.join("node_modules").join(known.package).join("dist/index.js");
        thread::spawn(move || {
            let mut last = String::new();
            if let Some(stderr) = child.stderr.take() {
                for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                    let line = String::from_utf8_lossy(&line).trim().to_string();
                    // npm ends its errors with where its log is; the first real error says more.
                    if line.starts_with("npm error") && last.is_empty() && !line.contains("npm error code") {
                        last = crate::words::one_line(line.trim_start_matches("npm error").trim(), 300);
                    }
                }
            }
            let ok = child.wait().is_ok_and(|status| status.success());
            let cancelled = install.lock().unwrap_or_else(|p| p.into_inner()).cancelled;
            let error = if cancelled {
                None
            } else if !ok {
                Some(format!("{name} could not be downloaded. {}", if last.is_empty() { "Check your internet connection and try again." } else { &last }))
            } else if !entry.is_file() {
                Some(format!("The {name} download is missing its program."))
            } else {
                remove_folder(&target).and_then(|_| std::fs::rename(&partial, &target).map_err(|e| e.to_string())).err()
            };
            let _ = remove_folder(&partial);
            {
                let mut state = install.lock().unwrap_or_else(|p| p.into_inner());
                state.running = false;
                state.line.clear();
                state.error = error;
            }
            changed();
        });
        Ok(())
    }

    pub fn cancel_install(&self) {
        let mut state = self.install.lock().unwrap_or_else(|p| p.into_inner());
        if state.running {
            state.cancelled = true;
            signal_group(state.pid, libc::SIGTERM);
        }
    }

    /// Deletes Studio's own install of an agent. One the user installed is never touched.
    pub fn remove(&self, id: &str) -> Result<(), String> {
        let known = KNOWN.iter().find(|k| k.id == id).ok_or("Unknown agent")?;
        remove_folder(&self.installed_dir(known.id))
    }
}

/// What an agent reads on starting: where it is, and how to work on the show.
const WORKSPACE_NOTES: &str = "\
# Vixen Studio Agent Chat

You are chatting with someone inside Vixen Studio, a Mac app for programming light shows. They may not be technical: answer
in plain words, briefly, and say what you changed.

- Their show is open in the app. Read and change it only with the `vixen-studio` MCP tools: the user sees each change at
  once, and Edit > Undo reverses it. Read the `studio://contract` resource before large edits.
- Never read or edit show files directly, and don't look for the show on disk. This folder is only a place to start in.
- Saving and exporting are the user's choice: do them only when asked.
- Real lights stay off unless the user has allowed agents to control them in Settings > Agents. If a tool refuses for that
  reason, tell them; don't look for another way.
";

fn remove_folder(folder: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(folder) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", folder.display())),
        _ => Ok(()),
    }
}

pub(crate) fn signal_group(pid: u32, signal: libc::c_int) {
    if pid > 1 {
        // SAFETY: plain syscall; the negative pid names the group process_group(0) made for this child.
        unsafe {
            libc::kill(-(pid as libc::pid_t), signal);
        }
    }
}

fn runnable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn tilde(path: &Path) -> String {
    let text = path.display().to_string();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && text.starts_with(&format!("{home}/")) => format!("~{}", &text[home.len()..]),
        _ => text,
    }
}

/// PATH as the user's login shell sets it (Homebrew, nvm, volta…), or `None` when it won't say within three seconds.
fn shell_path() -> Option<String> {
    let shell = std::env::var("SHELL").ok().filter(|s| s.starts_with('/')).unwrap_or_else(|| "/bin/zsh".into());
    let mut command = Command::new(shell);
    // Markers, since a profile may print a greeting.
    command.args(["-l", "-i", "-c", "printf '\\n<studio-path>%s</studio-path>\\n' \"$PATH\""]);
    let text = output_within(command, Duration::from_secs(3))?;
    let path = text.split_once("<studio-path>")?.1.split_once("</studio-path>")?.0;
    // fish prints its PATH with spaces between folders.
    Some(if path.contains(':') { path.to_string() } else { path.replace(' ', ":") })
}

fn node_version(node: &Path) -> Option<u32> {
    let mut command = Command::new(node);
    command.arg("--version");
    output_within(command, Duration::from_secs(5))?.trim().trim_start_matches('v').split('.').next()?.parse().ok()
}

/// A command's stdout, or `None` when it fails to start or takes longer than `limit`; it is killed then.
fn output_within(mut command: Command, limit: Duration) -> Option<String> {
    let mut child: Child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).process_group(0).spawn().ok()?;
    let pid = child.id();
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.by_ref().take(256 * 1024).read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
    let started = Instant::now();
    let bytes = rx.recv_timeout(limit).ok();
    while bytes.is_some() && started.elapsed() < limit && matches!(child.try_wait(), Ok(None)) {
        thread::sleep(Duration::from_millis(10));
    }
    if matches!(child.try_wait(), Ok(None)) {
        signal_group(pid, libc::SIGKILL);
    }
    let _ = child.wait();
    bytes.map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Splits a command line into words with quotes and backslashes as a shell would, but runs no shell: no variables, pipes
/// or substitution.
pub fn split_command(line: &str) -> Result<Vec<String>, String> {
    let (mut words, mut word, mut quote, mut open) = (Vec::new(), String::new(), None::<char>, false);
    let mut chars = line.trim().chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => word.push(c),
            (_, '\\') => word.push(chars.next().ok_or("The command ends with a backslash.")?),
            (Some(_), c) => word.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                open = true;
            }
            (None, c) if c.is_whitespace() => {
                if open || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                open = false;
            }
            (None, c) => word.push(c),
        }
    }
    if quote.is_some() {
        return Err("The command has a quote that isn't closed.".into());
    }
    if open || !word.is_empty() {
        words.push(word);
    }
    if words.first().is_none_or(String::is_empty) {
        return Err("Type the command that starts your agent.".into());
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("studio-chat-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn script(path: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn with_path(root: &Path, path: &str) -> Agents {
        let agents = Agents::new(root);
        agents.path.set(path.to_string()).unwrap();
        agents
    }

    fn wait(agents: &Agents) -> Value {
        for _ in 0..200 {
            let list = agents.list();
            if list["install"]["running"] == false {
                return list;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("the install never ended");
    }

    #[test]
    fn command_lines_split_without_a_shell() {
        assert_eq!(split_command(r#" "/My Agents/run" --acp 'a b' c\ d "" $HOME"#).unwrap(), ["/My Agents/run", "--acp", "a b", "c d", "", "$HOME"]);
        for bad in ["", "  ", "'open", "x \\", "''"] {
            assert!(split_command(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn setup_says_what_each_agent_needs() {
        let root = temp("setup");
        let bin = root.join("bin");
        let agents = with_path(&root, bin.to_str().unwrap());
        assert_eq!(agents.list()["agents"][0]["state"], "needsNode");
        script(&bin.join("node"), "#!/bin/sh\necho v18.1.0\n");
        script(&bin.join("npm"), "#!/bin/sh\nexit 1\n");
        assert_eq!(agents.list()["agents"][0]["state"], "needsNode", "too old");
        script(&bin.join("node"), "#!/bin/sh\necho v26.1.0\n");
        assert_eq!(agents.list()["agents"][0]["state"], "installable");
        assert!(agents.launch("claude").unwrap_err().contains("isn't installed"));
        script(&bin.join("claude-agent-acp"), "#!/bin/sh\n");
        assert_eq!(agents.list()["agents"][0]["state"], "ready");
        assert_eq!(agents.launch("claude").unwrap().program, bin.join("claude-agent-acp"));
        assert!(agents.set_custom("nope --acp").is_err());
        agents.set_custom("npm --acp 'a b'").unwrap();
        assert_eq!(agents.launch(CUSTOM).unwrap().args, ["--acp", "a b"]);
        assert!(agents.workspace().unwrap().join("CLAUDE.md").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_install_is_whole_or_absent() {
        let root = temp("install");
        let bin = root.join("bin");
        let agents = with_path(&root, &format!("{}:/usr/bin:/bin", bin.display()));
        script(&bin.join("node"), "#!/bin/sh\necho v26.1.0\n");
        // A stand-in for npm: records its arguments and lays the package out as npm does.
        script(&bin.join("npm"), "#!/bin/sh\necho \"$@\" > \"$3/../../args\"\nd=\"$3/node_modules/@agentclientprotocol/codex-acp\"\nmkdir -p \"$d/dist\"\necho x > \"$d/dist/index.js\"\necho '{\"version\":\"2.17.0\"}' > \"$d/package.json\"\n");
        agents.install("codex", Arc::new(|| {})).unwrap();
        let list = wait(&agents);
        assert_eq!((&list["agents"][1]["state"], &list["agents"][1]["update"], &list["install"]["error"]), (&json!("ready"), &json!(false), &Value::Null));
        let args = std::fs::read_to_string(root.join("args")).unwrap();
        assert!(args.contains("--ignore-scripts") && args.contains("@agentclientprotocol/codex-acp@2.17.0"), "{args}");
        assert_eq!(agents.launch("codex").unwrap().program, bin.join("node"));
        // A failed download says why, leaves no half install, and keeps the one that worked.
        script(&bin.join("npm"), "#!/bin/sh\nmkdir -p \"$3/node_modules\"\necho 'npm error code ENOTFOUND' >&2\necho 'npm error network is down' >&2\nexit 1\n");
        agents.install("codex", Arc::new(|| {})).unwrap();
        let list = wait(&agents);
        assert!(list["install"]["error"].as_str().unwrap().contains("network is down"), "{list}");
        assert_eq!(list["agents"][1]["state"], "ready");
        assert!(!root.join("Agents/codex.partial").exists());
        // Cancel stops it without an error.
        script(&bin.join("npm"), "#!/bin/sh\nsleep 30\n");
        agents.install("claude", Arc::new(|| {})).unwrap();
        assert!(agents.install("codex", Arc::new(|| {})).is_err(), "one at a time");
        agents.cancel_install();
        assert_eq!(wait(&agents)["install"]["error"], Value::Null);
        agents.remove("codex").unwrap();
        assert_eq!(agents.list()["agents"][1]["state"], "installable");
        std::fs::remove_dir_all(root).unwrap();
    }
}
