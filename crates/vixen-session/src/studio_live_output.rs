//! Live Output comes back the way it was left (B122). Each time the user turns it on or off, the choice is written to
//! `Studio Live Output.json` in the settings folder, straight away rather than at quit, so a crash or force-quit keeps it
//! too. Launch reads it: nothing saved (a first launch, or an unreadable file) keeps vanilla's default of on.
//!
//! Only the user's own toggles count. The engine also closes and reopens itself (quitting, a reload, rebuilding the output),
//! and none of that is a choice to remember: quitting with Live Output on must come back on.
use crate::app::AppCore;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "Studio Live Output.json";

#[cfg(test)]
thread_local! {
    // Each test thread gets its own file and never touches the user's own setting.
    static TEST_PATH: PathBuf = std::env::temp_dir()
        .join(format!("studio-live-output-{}", uuid::Uuid::new_v4()))
        .join(FILE_NAME);
}

fn path() -> PathBuf {
    #[cfg(test)]
    return TEST_PATH.with(|p| p.clone());
    #[cfg(not(test))]
    vixen_io::settings_dir().join(FILE_NAME)
}

/// The saved choice at `path`, or None when nothing (readable) is saved there.
pub fn saved_at(path: &Path) -> Option<bool> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&text).ok()?.get("liveOutput")?.as_bool()
}

/// Writes the choice to `path` atomically, so a crash mid-write leaves the previous choice rather than half a file.
pub fn save_at(path: &Path, on: bool) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&json!({ "liveOutput": on })).map_err(|e| e.to_string())?;
    vixen_io::file::write_atomic(path, text.as_bytes()).map_err(|e| e.to_string())
}

/// Whether launch opens the engine: the last choice, or on when there is none.
pub fn open_at_launch() -> bool {
    saved_at(&path()).unwrap_or(true)
}

/// The user turned Live Output on or off: remember where the engine ended up. Under the UI test harness the settings
/// folder is the run's own output folder, so a script never changes the user's setting. A failed write is logged and never
/// fails the toggle.
pub fn remember(core: &AppCore) {
    let on = core.execution().is_open();
    if let Err(e) = save_at(&path(), on) {
        crate::logging::warn("Studio.LiveOutput", &format!("Couldn't save the Live Output setting: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::LaunchOptions;
    use crate::execution::ExecutionState;

    struct NoProgress;
    impl crate::boot::StartupProgress for NoProgress {
        fn report(&self, _: i32, _: &str) {}
    }

    fn launch(dir: &Path) -> std::sync::Arc<AppCore> {
        let options = LaunchOptions { muted: true, under_test: true, ..LaunchOptions::default() };
        AppCore::start(dir.to_path_buf(), None, options, None, &NoProgress).unwrap()
    }

    #[test]
    fn nothing_saved_opens_as_before() {
        assert_eq!(saved_at(&path()), None);
        assert!(open_at_launch());
        let dir = std::env::temp_dir().join(format!("studio-live-output-first-{}", uuid::Uuid::new_v4()));
        assert_eq!(launch(&dir).execution().state(), ExecutionState::Open);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn off_stays_off_and_on_stays_on_across_a_relaunch() {
        let dir = std::env::temp_dir().join(format!("studio-live-output-relaunch-{}", uuid::Uuid::new_v4()));
        // Off -> quit -> relaunch -> off. The quit closes the engine itself, which mustn't count either way.
        save_at(&path(), false).unwrap();
        let core = launch(&dir);
        assert_eq!(core.execution().state(), ExecutionState::Closed);
        core.shutdown();
        drop(core);
        assert_eq!(saved_at(&path()), Some(false));
        assert_eq!(launch(&dir).execution().state(), ExecutionState::Closed);
        // On -> quit -> relaunch -> on, even though quitting closed the engine on the way out.
        save_at(&path(), true).unwrap();
        let core = launch(&dir);
        assert_eq!(core.execution().state(), ExecutionState::Open);
        core.shutdown();
        drop(core);
        assert_eq!(saved_at(&path()), Some(true));
        assert_eq!(launch(&dir).execution().state(), ExecutionState::Open);
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(path().parent().unwrap());
    }

    #[test]
    fn a_damaged_file_falls_back_to_on() {
        let p = path();
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "{\"liveOutput\": tru").unwrap();
        assert_eq!(saved_at(&p), None);
        assert!(open_at_launch());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
