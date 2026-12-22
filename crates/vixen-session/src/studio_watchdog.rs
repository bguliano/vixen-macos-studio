//! A main-thread watchdog, so a frozen window leaves evidence in the logs. Once a second it asks the main run loop to answer. When
//! an answer takes longer than three seconds it logs the main thread's stack, once per hang, and when the answer comes, how long the
//! hang lasted. It asks in the run loop's common modes, so an open menu, a drag or a modal panel still answers and isn't a hang.
use crate::logging;
use std::{
    ffi::{c_char, c_int, c_void, CStr, CString},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

const LOGGER: &str = "VixenApplication.Program";
const EVERY: Duration = Duration::from_secs(1);
const LIMIT: Duration = Duration::from_secs(3);
/// The deepest stack read. SwiftUI layout runs to a few hundred frames.
const DEPTH: usize = 512;
/// How many of them are logged, innermost first.
const LOGGED: usize = 200;

type CFRunLoopRef = *mut c_void;
type CFRunLoopSourceRef = *mut c_void;

/// `CFRunLoopSourceContext`, version 0.
#[repr(C)]
struct SourceContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
    equal: *const c_void,
    hash: *const c_void,
    schedule: *const c_void,
    cancel: *const c_void,
    perform: extern "C" fn(*mut c_void),
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    fn CFRunLoopGetMain() -> CFRunLoopRef;
    fn CFRunLoopWakeUp(run_loop: CFRunLoopRef);
    fn CFRunLoopAddSource(run_loop: CFRunLoopRef, source: CFRunLoopSourceRef, mode: *const c_void);
    fn CFRunLoopSourceCreate(allocator: *const c_void, order: isize, context: *mut SourceContext) -> CFRunLoopSourceRef;
    fn CFRunLoopSourceSignal(source: CFRunLoopSourceRef);
    fn CFRunLoopSourceInvalidate(source: CFRunLoopSourceRef);
    fn CFRelease(object: *const c_void);
}

/// The watched thread, as it describes itself in its first answer.
#[derive(Clone, Copy)]
struct Thread {
    port: u32,
    stack: (u64, u64),
}

/// What the watched run loop has answered. Leaked with its source: one per launch.
struct Answers {
    base: Instant,
    asked: AtomicU64,
    answered: AtomicU64,
    /// When the latest answer came, in nanoseconds after `base`.
    at: AtomicU64,
    thread: OnceLock<Thread>,
}

extern "C" fn answer(info: *mut c_void) {
    // SAFETY: `info` is the leaked `Answers` the source was created with.
    let answers = unsafe { &*(info as *const Answers) };
    answers.thread.get_or_init(|| {
        // SAFETY: these only describe the calling thread.
        unsafe {
            let me = libc::pthread_self();
            let top = libc::pthread_get_stackaddr_np(me) as u64;
            Thread { port: libc::pthread_mach_thread_np(me), stack: (top - libc::pthread_get_stacksize_np(me) as u64, top) }
        }
    });
    let asked = answers.asked.load(Ordering::Acquire);
    if answers.answered.load(Ordering::Relaxed) != asked {
        answers.at.store(answers.base.elapsed().as_nanos() as u64, Ordering::Relaxed);
        answers.answered.store(asked, Ordering::Release);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// The question is answered: ask the next one. Carries the length of a hang that was reported and is now over.
    Answered(Option<Duration>),
    Waiting,
    /// The limit just passed: log the stack.
    Hung,
}

/// One question's wait, apart from the clock and the run loop.
struct Wait {
    since: Duration,
    checked: Duration,
    reported: bool,
}

impl Wait {
    fn new(now: Duration) -> Wait {
        Wait { since: now, checked: now, reported: false }
    }

    /// `answered` is when the answer came, if it has.
    fn check(&mut self, now: Duration, answered: Option<Duration>, limit: Duration) -> Step {
        // The watchdog itself didn't run for a while: the whole process was stopped (a debugger, SIGSTOP), so that time isn't a hang.
        let paused = now.saturating_sub(self.checked) > limit;
        self.checked = now;
        if let Some(at) = answered {
            return Step::Answered(self.reported.then(|| at.saturating_sub(self.since)));
        }
        if paused && !self.reported {
            self.since = now;
        }
        if !self.reported && now.saturating_sub(self.since) >= limit {
            self.reported = true;
            return Step::Hung;
        }
        Step::Waiting
    }
}

/// Watches `run_loop` until `stop`, giving `report` each line for the log. The run loop must outlive the watch.
fn watch(run_loop: CFRunLoopRef, every: Duration, limit: Duration, stop: &AtomicBool, report: impl Fn(String)) {
    let base = Instant::now();
    let answers: &'static Answers = Box::leak(Box::new(Answers {
        base,
        asked: AtomicU64::new(0),
        answered: AtomicU64::new(0),
        at: AtomicU64::new(0),
        thread: OnceLock::new(),
    }));
    let none = std::ptr::null::<c_void>();
    let mut context = SourceContext {
        version: 0,
        info: answers as *const Answers as *mut c_void,
        retain: none,
        release: none,
        copy_description: none,
        equal: none,
        hash: none,
        schedule: none,
        cancel: none,
        perform: answer,
    };
    // SAFETY: the context is copied; its `info` is never freed.
    let source = unsafe { CFRunLoopSourceCreate(none, 0, &mut context) };
    if source.is_null() {
        return;
    }
    // SAFETY: both are live; Core Foundation run loops take sources from any thread.
    unsafe { CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes) };
    while !stop.load(Ordering::Acquire) {
        let question = answers.asked.load(Ordering::Relaxed) + 1;
        let mut wait = Wait::new(base.elapsed());
        answers.asked.store(question, Ordering::Release);
        // SAFETY: as above.
        unsafe {
            CFRunLoopSourceSignal(source);
            CFRunLoopWakeUp(run_loop);
        }
        loop {
            std::thread::sleep(every);
            if stop.load(Ordering::Acquire) {
                break;
            }
            let answered = (answers.answered.load(Ordering::Acquire) == question)
                .then(|| Duration::from_nanos(answers.at.load(Ordering::Relaxed)));
            // Until the first answer there is no thread to look at: a run loop nobody runs yet isn't a hang.
            let Some(thread) = answers.thread.get() else { continue };
            match wait.check(base.elapsed(), answered, limit) {
                Step::Waiting => {}
                Step::Hung => report(format!(
                    "The main thread hasn't responded for {:.0} seconds, so the windows are frozen. Its stack, innermost call first:\n{}",
                    limit.as_secs_f64(),
                    describe(&stack(thread))
                )),
                Step::Answered(hang) => {
                    if let Some(hang) = hang {
                        report(format!("The main thread is responding again. It was frozen for about {:.1} seconds.", hang.as_secs_f64()));
                    }
                    break;
                }
            }
        }
    }
    // SAFETY: invalidating takes the source off its run loop; this was the only reference held here.
    unsafe {
        CFRunLoopSourceInvalidate(source);
        CFRelease(source);
    }
}

/// `arm_thread_state64_t`.
#[cfg(target_arch = "aarch64")]
#[repr(C)]
#[derive(Default)]
struct ArmState {
    x: [u64; 29],
    fp: u64,
    lr: u64,
    sp: u64,
    pc: u64,
    cpsr: u32,
    flags: u32,
}

/// A stopped thread's code addresses, innermost first. The second is the link register, which `describe` drops when it is stale.
#[cfg(target_arch = "aarch64")]
fn stack(thread: &Thread) -> Vec<u64> {
    extern "C" {
        fn thread_suspend(thread: u32) -> c_int;
        fn thread_resume(thread: u32) -> c_int;
        fn thread_get_state(thread: u32, flavor: c_int, state: *mut ArmState, count: *mut u32) -> c_int;
    }
    const ARM_THREAD_STATE64: c_int = 6;
    /// Drops a pointer's authentication code, and the bit Swift sets in an async function's saved frame pointer.
    const ADDRESS: u64 = 0x0000_7fff_ffff_ffff;
    let mut state = ArmState::default();
    let mut size = (std::mem::size_of::<ArmState>() / 4) as u32;
    let mut found = [0u64; DEPTH];
    let mut count = 0;
    let (low, high) = thread.stack;
    // SAFETY: while the thread is suspended it may hold the allocator's lock or any other, so nothing here allocates, logs or locks.
    // Every read is inside its own stack, above its stack pointer, which can't change until it resumes.
    unsafe {
        if thread_suspend(thread.port) != 0 {
            return Vec::new();
        }
        if thread_get_state(thread.port, ARM_THREAD_STATE64, &mut state, &mut size) == 0 {
            found[0] = state.pc & ADDRESS;
            found[1] = state.lr & ADDRESS;
            count = 2;
            let mut frame = state.fp & ADDRESS;
            let mut floor = (state.sp & ADDRESS).max(low);
            while count < DEPTH && frame >= floor && frame % 8 == 0 && frame.saturating_add(16) <= high {
                let next = *(frame as *const u64) & ADDRESS;
                let from = *((frame + 8) as *const u64) & ADDRESS;
                if from == 0 {
                    break;
                }
                found[count] = from;
                count += 1;
                floor = frame + 16;
                frame = next;
            }
        }
        thread_resume(thread.port);
    }
    found[..count].to_vec()
}

/// Studio is built for Apple silicon only.
#[cfg(not(target_arch = "aarch64"))]
fn stack(_: &Thread) -> Vec<u64> {
    Vec::new()
}

/// An address's place: the binary's name and load address, and the function's name and start when it has one.
struct Place {
    image: String,
    base: u64,
    symbol: Option<(String, u64)>,
}

fn place(address: u64) -> Option<Place> {
    // SAFETY: dladdr only looks the address up; its strings belong to loaded binaries.
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        if libc::dladdr(address as *const c_void, &mut info) == 0 || info.dli_fname.is_null() {
            return None;
        }
        let path = CStr::from_ptr(info.dli_fname).to_string_lossy();
        let symbol = (!info.dli_sname.is_null())
            .then(|| CStr::from_ptr(info.dli_sname))
            .filter(|name| name.to_bytes() != b"<redacted>")
            .map(|name| (readable(name), info.dli_saddr as u64));
        Some(Place { image: path.rsplit('/').next().unwrap_or_default().to_string(), base: info.dli_fbase as u64, symbol })
    }
}

/// A Swift or C++ name as written in the source, through the demanglers the app has loaded; any other name as it is.
fn readable(name: &CStr) -> String {
    type Swift = unsafe extern "C" fn(*const c_char, usize, *mut c_char, *mut usize, u32) -> *mut c_char;
    type Cxx = unsafe extern "C" fn(*const c_char, *mut c_char, *mut usize, *mut c_int) -> *mut c_char;
    let raw = name.to_string_lossy();
    let find = |function: &str| {
        let function = CString::new(function).unwrap_or_default();
        // SAFETY: a lookup by name in the loaded binaries.
        unsafe { libc::dlsym(libc::RTLD_DEFAULT, function.as_ptr()) }
    };
    let null = std::ptr::null_mut();
    // SAFETY: both functions have these signatures and return null or a string from malloc.
    let text = unsafe {
        if raw.starts_with("$s") {
            let function = find("swift_demangle");
            if function.is_null() {
                return raw.into_owned();
            }
            std::mem::transmute::<*mut c_void, Swift>(function)(name.as_ptr(), name.to_bytes().len(), null, std::ptr::null_mut(), 0)
        } else if raw.starts_with("_Z") {
            let function = find("__cxa_demangle");
            if function.is_null() {
                return raw.into_owned();
            }
            std::mem::transmute::<*mut c_void, Cxx>(function)(name.as_ptr(), null, std::ptr::null_mut(), std::ptr::null_mut())
        } else {
            return raw.into_owned();
        }
    };
    if text.is_null() {
        return raw.into_owned();
    }
    // SAFETY: checked above; freed once, here.
    unsafe {
        let shown = CStr::from_ptr(text).to_string_lossy().into_owned();
        libc::free(text.cast());
        shown
    }
}

/// The stack as log lines: the binary, then the function and offset, or the offset in the binary (for `atos`) where it has no name.
fn describe(addresses: &[u64]) -> String {
    let start = |address: u64| place(address).and_then(|p| p.symbol).map(|(_, start)| start);
    let mut kept = Vec::with_capacity(addresses.len());
    for (i, &address) in addresses.iter().enumerate() {
        // A return address can be the first byte after its function, so look up the call before it.
        let lookup = if i == 0 { address } else { address.saturating_sub(4) };
        if i == 1 {
            // The link register is the caller only in a function that keeps no frame, such as a system call. Otherwise it repeats the
            // first frame's return address or is left over from a call this function already made.
            let caller = addresses.get(2) != Some(&address) && place(lookup).is_some() && start(lookup) != start(addresses[0]);
            if !caller {
                continue;
            }
        }
        kept.push((address, lookup));
    }
    if kept.is_empty() {
        return "  (the stack couldn't be read)".to_string();
    }
    let mut lines: Vec<String> = kept
        .iter()
        .take(LOGGED)
        .enumerate()
        .map(|(i, &(address, lookup))| match place(lookup) {
            Some(Place { image, symbol: Some((name, start)), .. }) => format!("  {i:<3} {image}  {name} + {}", address - start),
            Some(Place { image, base, symbol: None }) => format!("  {i:<3} {image}  +{:#x}", address - base),
            None => format!("  {i:<3} {address:#x}"),
        })
        .collect();
    if kept.len() > LOGGED {
        lines.push(format!("  ... and {} outer calls", kept.len() - LOGGED));
    }
    lines.join("\n")
}

static WATCH: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// Starts watching the app's main thread. Does nothing when it is being watched already.
pub fn start() {
    let mut running = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    if running.is_some() {
        return;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let thread = std::thread::Builder::new().name("main thread watchdog".into()).spawn(move || {
        // SAFETY: the main run loop lives as long as the process.
        watch(unsafe { CFRunLoopGetMain() }, EVERY, LIMIT, &stopped, |line| logging::warn(LOGGER, &line));
    });
    if thread.is_ok() {
        *running = Some(stop);
    }
}

pub fn stop() {
    if let Some(stop) = WATCH.lock().unwrap_or_else(|e| e.into_inner()).take() {
        stop.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    extern "C" {
        static kCFRunLoopDefaultMode: *const c_void;
        fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source_handled: u8) -> i32;
    }

    fn secs(s: f64) -> Duration {
        Duration::from_secs_f64(s)
    }

    #[inline(never)]
    #[no_mangle]
    extern "C" fn studio_watchdog_test_block(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
        std::hint::black_box(ms);
    }

    /// Watches a thread that runs its run loop, blocks for each of `blocks` milliseconds with a pause after each, and returns the log.
    fn watched(blocks: &'static [u64]) -> Vec<String> {
        let (send, receive) = mpsc::channel();
        let (done, finished) = mpsc::channel::<()>();
        let ui = std::thread::spawn(move || {
            // SAFETY: this thread's own run loop.
            let run = |s| unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, s, 0) };
            send.send(unsafe { CFRunLoopGetCurrent() } as usize).unwrap();
            // An empty run loop returns at once, so keep going until the watchdog's source is there.
            let settle = |s: f64| {
                let until = Instant::now() + secs(s);
                while Instant::now() < until {
                    run(0.05);
                    std::thread::sleep(Duration::from_millis(1));
                }
            };
            settle(0.5);
            for &ms in blocks {
                studio_watchdog_test_block(ms);
                settle(0.5);
            }
            // The run loop dies with this thread, so stay until the watch has ended.
            let _ = finished.recv();
        });
        let run_loop = receive.recv().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let lines = Arc::new(Mutex::new(Vec::new()));
        let watcher = {
            let (stop, lines) = (stop.clone(), lines.clone());
            std::thread::spawn(move || {
                watch(run_loop as CFRunLoopRef, Duration::from_millis(20), Duration::from_millis(400), &stop, |line| {
                    lines.lock().unwrap().push(line)
                })
            })
        };
        std::thread::sleep(Duration::from_millis(800 + blocks.iter().map(|ms| ms + 500).sum::<u64>() - 500 * blocks.len().min(1) as u64));
        stop.store(true, Ordering::Release);
        watcher.join().unwrap();
        done.send(()).unwrap();
        ui.join().unwrap();
        let lines = lines.lock().unwrap().clone();
        lines
    }

    #[test]
    fn each_hang_logs_one_stack_and_how_long_it_lasted() {
        let lines = watched(&[1500, 1200]);
        assert_eq!(lines.len(), 4, "{lines:#?}");
        for (stack, over, length) in [(&lines[0], &lines[1], 1.5), (&lines[2], &lines[3], 1.2)] {
            assert!(stack.contains("hasn't responded") && stack.contains("studio_watchdog_test_block"), "{stack}");
            let said: f64 = over.split("about ").nth(1).and_then(|s| s.split(' ').next()).unwrap().parse().unwrap();
            assert!((said - length).abs() < 0.4, "{over}");
        }
    }

    #[test]
    fn a_thread_that_keeps_answering_logs_nothing() {
        assert_eq!(watched(&[100]), Vec::<String>::new());
    }

    #[test]
    fn a_hang_is_reported_once_and_ends_with_its_length() {
        let limit = secs(3.0);
        let mut wait = Wait::new(secs(10.0));
        assert_eq!(wait.check(secs(11.0), None, limit), Step::Waiting);
        assert_eq!(wait.check(secs(13.0), None, limit), Step::Hung);
        assert_eq!(wait.check(secs(14.0), None, limit), Step::Waiting);
        assert_eq!(wait.check(secs(18.0), Some(secs(17.5)), limit), Step::Answered(Some(secs(7.5))));
        assert_eq!(Wait::new(secs(20.0)).check(secs(21.0), Some(secs(20.1)), limit), Step::Answered(None));
    }

    #[test]
    fn time_the_whole_process_was_stopped_is_not_a_hang() {
        let limit = secs(3.0);
        let mut wait = Wait::new(secs(10.0));
        assert_eq!(wait.check(secs(600.0), None, limit), Step::Waiting);
        assert_eq!(wait.check(secs(601.0), Some(secs(600.1)), limit), Step::Answered(None));
    }
}
