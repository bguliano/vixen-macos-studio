//! Same-user local transport. No TCP or network output. A leftover endpoint is removed only when it provably has no owner
//! (`recover_stale`); everything else fails closed.
use crate::{Server, MAX_MESSAGE};
use std::{
    fs,
    io::{self, BufRead, BufReader, Write},
    os::fd::AsRawFd,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use vixen_session::app::AppCore;

/// A connection that sends nothing for this long is closed, freeing one of the eight client slots.
pub const IDLE_READ: Duration = Duration::from_secs(120);
/// Connections served at once, across the app or hosting session's own clients, bridges and scripts.
pub const MAX_CLIENTS: usize = 8;
/// A proxying bridge pings the session after this long without writing, so an idle MCP client keeps its connection while
/// the bridge's stdin is open. Well under `IDLE_READ`.
pub const KEEPALIVE: Duration = Duration::from_secs(30);
/// The id of the bridge's own pings; their replies never reach the MCP client.
const KEEPALIVE_ID: &str = "vixen-studio-mcp-keepalive";

pub fn socket_path(profile: &Path) -> io::Result<PathBuf> {
    let root = profile.canonicalize()?;
    let mut hash = 0xcbf29ce484222325u64;
    for b in root.as_os_str().as_encoded_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
    Ok(PathBuf::from(home)
        .join("Library/Application Support/Vixen Studio")
        .join(format!("mcp-{hash:016x}.sock")))
}
fn secure(path: &Path, socket: bool) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
        || (socket && !metadata.file_type().is_socket())
        || (!socket && !metadata.is_dir())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "MCP endpoint must be same-user, private and not a symlink",
        ));
    }
    Ok(())
}
pub struct SocketServer {
    stop: Arc<AtomicBool>,
    path: PathBuf,
    inode: u64,
    clients: Arc<AtomicUsize>,
}
#[doc(hidden)]
/// Tests only: a headless endpoint with a shorter idle limit.
pub fn start_headless_idle(core: &Arc<AppCore>, idle: Duration) -> io::Result<SocketServer> {
    SocketServer::serve(core, false, idle)
}
/// The endpoint a stop signal removes (`remove_on_stop_signal`), with its inode.
static SERVED: std::sync::Mutex<Option<(PathBuf, u64)>> = std::sync::Mutex::new(None);
fn remove_if_same(path: &Path, inode: u64) {
    if fs::symlink_metadata(path).is_ok_and(|m| m.ino() == inode) {
        let _ = fs::remove_file(path);
    }
}
/// Called by the stop-signal thread before the process exits.
pub(crate) fn remove_served_endpoint() {
    if let Some((path, inode)) = SERVED.lock().unwrap_or_else(|e| e.into_inner()).take() {
        remove_if_same(&path, inode);
    }
}
impl SocketServer {
    /// Serves the running app's core.
    pub fn start(core: &Arc<AppCore>) -> io::Result<Self> {
        Self::serve(core, true, IDLE_READ)
    }
    /// Serves a headless bridge's own muted core, so later bridges and scripts on the profile attach to its session instead
    /// of failing on the profile lock it holds.
    pub fn start_headless(core: &Arc<AppCore>) -> io::Result<Self> {
        Self::serve(core, false, IDLE_READ)
    }
    /// Connected clients right now.
    pub fn clients(&self) -> usize {
        self.clients.load(Ordering::Acquire)
    }
    /// A bridge's stop signals exit without running destructors: remove this endpoint then too, with the profile lock.
    pub fn remove_on_stop_signal(&self) {
        *SERVED.lock().unwrap_or_else(|e| e.into_inner()) = Some((self.path.clone(), self.inode));
    }
    fn serve(core: &Arc<AppCore>, shared: bool, idle: Duration) -> io::Result<Self> {
        let path = socket_path(core.paths.root())?;
        let dir = path.parent().unwrap();
        if !dir.exists() {
            fs::create_dir_all(dir)?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        secure(dir, false)?;
        let listener = match UnixListener::bind(&path) {
            Err(e) if e.kind() == io::ErrorKind::AddrInUse
                && recover_stale(&path, lock_held_here(core.paths.root()))? =>
            {
                UnixListener::bind(&path)?
            }
            other => other?,
        };
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        let inode = fs::metadata(&path)?.ino();
        sweep_orphans(dir, &path, ORPHAN_AGE);
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let weak = Arc::downgrade(core);
        let clients = Arc::new(AtomicUsize::new(0));
        let counted = clients.clone();
        thread::spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if clients.load(Ordering::Acquire) >= MAX_CLIENTS {
                            // Say why, so the client reports the limit instead of a bare closed connection.
                            let mut stream = stream;
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                            let _ = writeln!(stream, "{}", serde_json::json!({"ready":false,"error":format!(
                                "The profile's MCP session already has {MAX_CLIENTS} clients; close one (an idle connection frees its slot after {} s)",
                                idle.as_secs())}));
                            continue;
                        }
                        let Some(core) = weak.upgrade() else { break };
                        clients.fetch_add(1, Ordering::AcqRel);
                        let clients = clients.clone();
                        thread::spawn(move || {
                            let _ = handle(stream, core, shared, idle);
                            clients.fetch_sub(1, Ordering::AcqRel);
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(50))
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self { stop, path, inode, clients: counted })
    }
}
impl Drop for SocketServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let mut served = SERVED.lock().unwrap_or_else(|e| e.into_inner());
        if served.as_ref().is_some_and(|(_, inode)| *inode == self.inode) {
            *served = None;
        }
        remove_if_same(&self.path, self.inode);
    }
}
/// Whether the other end of a socket or pipe has closed altogether. A client that only finished sending still wants its replies: that
/// doesn't count, so this never asks about reading.
pub fn hung_up(writer: &impl AsRawFd) -> bool {
    let mut fd = libc::pollfd { fd: writer.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
    // One valid pollfd, and no waiting.
    unsafe { libc::poll(&mut fd, 1, 0) > 0 && fd.revents & (libc::POLLHUP | libc::POLLERR) != 0 }
}
fn handle(mut stream: UnixStream, core: Arc<AppCore>, shared: bool, idle: Duration) -> io::Result<()> {
    // Darwin may inherit the listener nonblocking flag on accepted sockets.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(idle))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut input = BufReader::new(stream.try_clone()?);
    let mut identity = Vec::new();
    std::io::Read::take(&mut input, (MAX_MESSAGE + 1) as u64).read_until(b'\n', &mut identity)?;
    if identity.len() > MAX_MESSAGE {
        return Err(io::Error::other("Handshake too large"));
    }
    let handshake: serde_json::Value = serde_json::from_slice(&identity)?;
    let expected = core
        .paths
        .root()
        .canonicalize()?
        .to_string_lossy()
        .into_owned();
    if handshake["profile"] != expected {
        return Err(io::Error::other("Wrong profile"));
    }
    writeln!(stream, "{{\"ready\":true}}")?;
    let peer = stream.try_clone()?;
    let mut server = Server::attach(core, shared).with_hang_up(Arc::new(move || hung_up(&peer)));
    // The reader looks at the idle limit each time a read times out.
    stream.set_read_timeout(Some((idle / 4).min(Duration::from_secs(1))))?;
    let served = crate::serve_idle(&mut server, input, &stream, Some(idle));
    // Lets the reader go when it was a failed write that ended this.
    let _ = stream.shutdown(std::net::Shutdown::Both);
    served
}
/// None only when no endpoint exists. Any existing-but-broken endpoint fails closed.
/// Whether this process holds the profile's exclusive Vixen lock: the lock file is a regular file naming this pid on this machine.
pub fn lock_held_here(profile: &Path) -> bool {
    let lock = profile.join(vixen_io::lock::LOCK_FILE);
    let Ok(metadata) = fs::symlink_metadata(&lock) else { return false };
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } {
        return false;
    }
    let Ok(text) = fs::read_to_string(&lock) else { return false };
    text.trim() == format!("{}@{}", std::process::id(), vixen_io::lock::machine_name())
}

/// A leftover endpoint from a crash or force-quit. Removed, and true returned, only if all of these hold:
/// this process holds the profile lock (`lock_held`), the directory and socket pass `secure`, `connect` is refused (no listener),
/// and the path is still the same file (device and inode) just before unlinking. Anything else returns false or the error, and
/// the caller fails closed as before. Never retries; never touches the profile lock.
pub fn recover_stale(path: &Path, lock_held: bool) -> io::Result<bool> {
    if !lock_held {
        return Ok(false);
    }
    secure(path.parent().ok_or_else(|| io::Error::other("socket has no directory"))?, false)?;
    secure(path, true)?;
    let seen = fs::symlink_metadata(path)?;
    match UnixStream::connect(path) {
        Ok(_) => return Ok(false), // a live server owns it
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {}
        Err(e) => return Err(e),
    }
    let now = fs::symlink_metadata(path)?;
    if now.dev() != seen.dev() || now.ino() != seen.ino() {
        return Ok(false);
    }
    fs::remove_file(path)?;
    vixen_session::logging::warn(
        "Vixen.Studio.MCP",
        &format!("Removed stale MCP socket {} (no listener; profile lock held)", path.display()),
    );
    Ok(true)
}

/// A leftover endpoint at least this old with no listener is an orphan (`sweep_orphans`). Far longer than a server takes
/// between binding its socket and listening on it.
pub const ORPHAN_AGE: Duration = Duration::from_secs(60);

/// Removes endpoints of other profiles left by sessions that never ran their destructors: a force-quit or killed app or
/// bridge, or a crash. Their profiles are often deleted temporary ones (UI checks, tests), whose path nobody binds again, so
/// `recover_stale` never gets to them. Each `mcp-*.sock` beside `keep` is removed only if it passes `secure`, is at least
/// `min_age` old, refuses `connect` (no listener), and is still the same file just before unlinking. Anything else is left
/// alone; errors are ignored, since the caller's own endpoint is already serving. Returns how many were removed.
pub fn sweep_orphans(dir: &Path, keep: &Path, min_age: Duration) -> usize {
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path == keep || !name.starts_with("mcp-") || !name.ends_with(".sock") || secure(&path, true).is_err() {
            continue;
        }
        let Ok(seen) = fs::symlink_metadata(&path) else { continue };
        if !seen.modified().is_ok_and(|m| m.elapsed().is_ok_and(|age| age >= min_age)) {
            continue;
        }
        match UnixStream::connect(&path) {
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {}
            _ => continue, // a live server, or an answer we can't read as "nobody"
        }
        if fs::symlink_metadata(&path).is_ok_and(|now| now.dev() == seen.dev() && now.ino() == seen.ino())
            && fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    if removed > 0 {
        vixen_session::logging::info(
            "Vixen.Studio.MCP",
            &format!("Removed {removed} orphaned MCP socket(s) of other profiles (no listener)"),
        );
    }
    removed
}

pub fn connect(profile: &Path) -> io::Result<Option<UnixStream>> {
    let path = socket_path(profile)?;
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(_) => {}
    }
    secure(path.parent().unwrap(), false)?;
    secure(&path, true)?;
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    writeln!(
        stream,
        "{}",
        serde_json::json!({"profile":profile.canonicalize()?.to_string_lossy()})
    )?;
    let mut input = BufReader::new(stream.try_clone()?);
    let mut reply = Vec::new();
    std::io::Read::take(&mut input, 1024).read_until(b'\n', &mut reply)?;
    let reply = serde_json::from_slice::<serde_json::Value>(&reply)
        .map_err(|_| io::Error::other("MCP server closed the connection before it was ready"))?;
    if reply["ready"] != true {
        return Err(io::Error::other(reply["error"].as_str().unwrap_or("MCP server rejected profile").to_string()));
    }
    stream.set_read_timeout(None)?;
    Ok(Some(stream))
}

/// A stdio bridge attached to someone else's session: copies `input` lines to the session and its replies to `output`.
/// After `keepalive` without a write it sends a `ping` and drops the reply, so the session's idle limit closes the connection
/// only when the bridge itself is gone or stuck, never because its MCP client is quiet. Returns when `input` ends and the
/// session has answered everything sent before it, or once `gone` says nobody reads `output` any more: hanging up then ends a render
/// wait the client left behind.
pub fn proxy(
    socket: UnixStream,
    mut input: impl BufRead,
    output: impl Write + Send + 'static,
    keepalive: Duration,
    gone: impl Fn() -> bool,
) -> io::Result<()> {
    let writer = Arc::new(Mutex::new((socket.try_clone()?, Instant::now())));
    let reader = BufReader::new(socket.try_clone()?);
    let inbound = thread::spawn(move || copy_replies(reader, output));
    let (stop, stopped) = mpsc::channel::<()>();
    let pinging = writer.clone();
    let pinger = thread::spawn(move || {
        let ping = format!("{{\"jsonrpc\":\"2.0\",\"id\":\"{KEEPALIVE_ID}\",\"method\":\"ping\"}}\n");
        let mut wait = keepalive;
        while let Err(mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(wait) {
            let mut guard = pinging.lock().unwrap_or_else(|e| e.into_inner());
            let (stream, last) = &mut *guard;
            let quiet = last.elapsed();
            if quiet >= keepalive {
                if stream.write_all(ping.as_bytes()).is_err() {
                    return;
                }
                *last = Instant::now();
                wait = keepalive;
            } else {
                wait = keepalive - quiet;
            }
        }
    });
    let forwarded = (|| -> io::Result<()> {
        loop {
            // Whole lines, so a ping never lands inside a client message. The session rejects lines over 1 MiB anyway.
            let mut line = Vec::new();
            if io::Read::take(&mut input, (MAX_MESSAGE + 1) as u64).read_until(b'\n', &mut line)? == 0 {
                return Ok(());
            }
            let mut guard = writer.lock().unwrap_or_else(|e| e.into_inner());
            guard.0.write_all(&line)?;
            guard.1 = Instant::now();
        }
    })();
    drop(stop);
    let _ = pinger.join();
    // A failed forward is the error worth reporting; the shutdown then fails too, with a less useful "not connected".
    let shutdown = socket.shutdown(std::net::Shutdown::Write);
    forwarded?;
    shutdown?;
    while !inbound.is_finished() {
        if gone() {
            // Already closed by the session: nothing left to hang up.
            let _ = socket.shutdown(std::net::Shutdown::Both);
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    inbound.join().map_err(|_| io::Error::other("socket reader failed"))?
}
fn copy_replies(mut reader: impl BufRead, mut output: impl Write) -> io::Result<()> {
    loop {
        let mut line = Vec::new();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let own = line.windows(KEEPALIVE_ID.len()).any(|w| w == KEEPALIVE_ID.as_bytes())
            && serde_json::from_slice::<serde_json::Value>(&line).is_ok_and(|v| v["id"] == KEEPALIVE_ID);
        if !own {
            output.write_all(&line)?;
            output.flush()?;
        }
    }
}

#[cfg(test)]
mod stale_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn dir(tag: &str) -> PathBuf {
        let d = PathBuf::from(format!("/tmp/vxs-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::set_permissions(&d, fs::Permissions::from_mode(0o700)).unwrap();
        d
    }
    /// A socket with no listener: binding then dropping leaves the file behind, as a crash does.
    fn leftover(path: &Path, mode: u32) {
        drop(UnixListener::bind(path).unwrap());
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn removes_a_refused_socket_only_with_the_lock() {
        let d = dir("refused");
        let s = d.join("mcp.sock");
        leftover(&s, 0o600);
        assert!(!recover_stale(&s, false).unwrap(), "no lock, no recovery");
        assert!(s.exists());
        assert!(recover_stale(&s, true).unwrap());
        assert!(!s.exists());
        UnixListener::bind(&s).unwrap();
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn never_removes_a_live_listener() {
        let d = dir("live");
        let s = d.join("mcp.sock");
        let _listener = UnixListener::bind(&s).unwrap();
        fs::set_permissions(&s, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(!recover_stale(&s, true).unwrap());
        assert!(s.exists());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn insecure_or_linked_endpoints_stay_fail_closed() {
        let d = dir("insecure");
        let open = d.join("open.sock");
        leftover(&open, 0o644);
        assert!(recover_stale(&open, true).is_err());
        assert!(open.exists());
        let target = d.join("target.sock");
        leftover(&target, 0o600);
        let link = d.join("link.sock");
        symlink(&target, &link).unwrap();
        assert!(recover_stale(&link, true).is_err());
        assert!(target.exists() && fs::symlink_metadata(&link).is_ok());
        let file = d.join("file.sock");
        fs::write(&file, b"").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(recover_stale(&file, true).is_err());
        assert!(file.exists());
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn sweep_removes_only_old_refused_endpoints_of_other_profiles() {
        let d = dir("sweep");
        let own = d.join("mcp-0000000000000001.sock");
        let _own = UnixListener::bind(&own).unwrap();
        fs::set_permissions(&own, fs::Permissions::from_mode(0o600)).unwrap();
        let dead = d.join("mcp-0000000000000002.sock");
        leftover(&dead, 0o600);
        let live = d.join("mcp-0000000000000003.sock");
        let _live = UnixListener::bind(&live).unwrap();
        fs::set_permissions(&live, fs::Permissions::from_mode(0o600)).unwrap();
        let open = d.join("mcp-0000000000000004.sock");
        leftover(&open, 0o644);
        let other = d.join("control.sock");
        leftover(&other, 0o600);
        let file = d.join("mcp-0000000000000005.sock");
        fs::write(&file, b"").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        // Just created, so younger than the orphan age: a server between bind and listen looks like this.
        assert_eq!(sweep_orphans(&d, &own, ORPHAN_AGE), 0);
        assert!(dead.exists());
        assert_eq!(sweep_orphans(&d, &own, Duration::ZERO), 1);
        assert!(!dead.exists(), "an old endpoint with no listener is an orphan");
        assert!(own.exists() && live.exists(), "the caller's own and live endpoints stay");
        assert!(open.exists() && other.exists() && file.exists(), "insecure, foreign and non-socket files stay");
        drop(_own);
        assert_eq!(sweep_orphans(&d, &own, Duration::ZERO), 0, "never the caller's own endpoint");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn lock_is_held_only_when_it_names_this_process() {
        let d = dir("lock");
        let lock = d.join(vixen_io::lock::LOCK_FILE);
        assert!(!lock_held_here(&d));
        fs::write(&lock, format!("{}@{}", std::process::id(), vixen_io::lock::machine_name())).unwrap();
        assert!(lock_held_here(&d));
        fs::write(&lock, format!("1@{}", vixen_io::lock::machine_name())).unwrap();
        assert!(!lock_held_here(&d));
        fs::remove_file(&lock).unwrap();
        let real = d.join("real");
        fs::write(&real, format!("{}@{}", std::process::id(), vixen_io::lock::machine_name())).unwrap();
        symlink(&real, &lock).unwrap();
        assert!(!lock_held_here(&d), "a linked lock never counts");
        let _ = fs::remove_dir_all(d);
    }
}
