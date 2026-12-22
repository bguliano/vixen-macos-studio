//! What `studio_status` says about playback and Live Output (B157), so an agent can wait for a real stop before editing:
//! whether any sequence plays, which ones, and where the execution engine is between closed and open.
use crate::app::AppCore;
use crate::execution::ExecutionState;
use serde_json::{json, Value};
use vixen_engine::Transport;

fn transport_name(transport: Transport) -> &'static str {
    match transport {
        Transport::Stopped => "stopped",
        Transport::Playing => "playing",
        Transport::Paused => "paused",
    }
}

fn execution_name(state: ExecutionState) -> &'static str {
    match state {
        ExecutionState::Closed => "closed",
        ExecutionState::Opening | ExecutionState::OpeningForTesting => "opening",
        ExecutionState::Open | ExecutionState::OpenForTesting => "open",
        ExecutionState::Closing => "closing",
    }
}

/// `{transport, activeSequences, execution}`. Without a core (a headless bridge that hasn't opened one) nothing can be running.
pub fn describe(core: Option<&AppCore>) -> Value {
    let Some(core) = core else {
        return json!({"transport":"stopped","activeSequences":[],"execution":"closed"});
    };
    let sequences = core.playback.sequence_states();
    let any = |transport| sequences.iter().any(|s| s.transport == transport);
    let transport = if any(Transport::Playing) {
        Transport::Playing
    } else if any(Transport::Paused) {
        Transport::Paused
    } else {
        Transport::Stopped
    };
    let active: Vec<Value> = sequences
        .iter()
        .map(|s| {
            let file = (!s.file_name.is_empty()).then_some(&s.file_name);
            json!({"name":s.name,"file":file,"transport":transport_name(s.transport),"positionMs":s.position.total_ms()})
        })
        .collect();
    json!({"transport":transport_name(transport),"activeSequences":active,"execution":execution_name(core.playback.execution_state())})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sequence::SequenceSession;
    use parking_lot::Mutex;
    use std::sync::Arc;
    use vixen_core::TimeSpan;

    fn core() -> (Arc<AppCore>, std::path::PathBuf) {
        let root = std::env::temp_dir().join(format!("studio-transport-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        (Arc::new(AppCore::open(root.clone(), true).unwrap()), root)
    }

    #[test]
    fn transport_covers_the_editor_and_scheduled_sequences() {
        let (core, root) = core();
        let status = || describe(Some(&core));
        assert_eq!(status(), describe(None));
        let length = TimeSpan::from_secs(60.0);
        let mut session = SequenceSession::new_untitled(&core.session_environment());
        session.set_length(length);

        core.playback.play(&mut session, TimeSpan::ZERO, length, false);
        assert_eq!(status()["transport"], "playing");
        assert_eq!(status()["activeSequences"][0]["file"], Value::Null, "never saved");
        core.playback.pause();
        assert_eq!(status()["transport"], "paused");
        assert_eq!(status()["activeSequences"][0]["transport"], "paused");

        // A scheduled song counts too, and playing wins over paused.
        let scheduled = core.playback.start_named_context("Song", "Song.tim", session.schedule(), None, length);
        assert_eq!(status()["transport"], "playing");
        assert_eq!(status()["activeSequences"][1]["file"], "Song.tim");
        core.playback.stop();
        assert_eq!(status()["transport"], "playing", "the scheduled song still plays");
        scheduled.stop();
        assert_eq!(status()["transport"], "stopped");
        assert_eq!(status()["activeSequences"], json!([]));
        drop(core);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn live_effects_and_the_effect_preview_are_not_a_playing_sequence() {
        let (core, root) = core();
        let session = SequenceSession::new_untitled(&core.session_environment());
        let claim = core.playback.begin_effect_preview(session.schedule()).unwrap();
        assert!(core.playback.effect_preview_is_playing(claim));
        assert_eq!(describe(Some(&core))["transport"], "stopped");
        core.playback.end_effect_preview(claim);
        let _live = core.playback.start_live_context("State Preview", session.schedule());
        assert_eq!(describe(Some(&core)), describe(None));
        drop(core);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn execution_reports_each_step_of_turning_live_output_on_and_off() {
        let (core, root) = core();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (weak, log) = (Arc::downgrade(&core), seen.clone());
        core.execution().subscribe(Box::new(move |_| {
            if let Some(core) = weak.upgrade() {
                log.lock().push(describe(Some(&core))["execution"].as_str().unwrap().to_string());
            }
        }));
        core.execution().open();
        core.execution().close();
        assert_eq!(*seen.lock(), ["opening", "open", "closing", "closed"]);
        drop(core);
        std::fs::remove_dir_all(root).unwrap();
    }
}
