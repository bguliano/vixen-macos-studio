use super::*;
use crate::app::AppCore;
use vixen_video::cache::{CacheOptions, VideoCache};

struct Fixture {
    core: AppCore,
    root: PathBuf,
    target: Uuid,
}
impl Fixture {
    fn new() -> Self {
        vixen_video::require_media_tools_for_tests();
        let root = std::env::temp_dir().join(format!("vixen-sequence-video-{}", Uuid::new_v4()));
        let mut core = AppCore::open(root.clone(), true).unwrap();
        core.video_cache = VideoCache::new(root.join("cache"), CacheOptions::default());
        let mut tree = ElementTree::new();
        let grid = vixen_effects::testing::grid(&mut tree, "Video grid", 16, 8);
        let target = tree.node(grid).id;
        core.system.write().tree = tree;
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../vixen-video/tests/assets/colors.mov");
        std::fs::copy(source, core.paths.module_data_dir().join("Video/clip.mov")).unwrap();
        Self { core, root, target }
    }
    fn options(&self, clear: bool, format: &str) {
        let mut options = self.core.options();
        options.clear_effect_cache_on_exit = clear;
        options.video_effect_cache_file_type = format.into();
        self.core.set_options(&options).unwrap();
    }
    fn sequence(&self) -> (SequenceSession, EffectId) {
        let mut sequence = SequenceSession::new_untitled(&self.core.session_environment());
        let descriptor = vixen_effect_registry::all().iter().find(|d| d.name == "Video").unwrap();
        let id = sequence
            .add_new_effect(descriptor.type_id, self.target, "Video grid", TimeSpan::ZERO, TimeSpan::from_ms_i(2000))
            .unwrap();
        let mut params = sequence.effect(id).unwrap().node.params.clone();
        params.set("FileName", ParamValue::Str("clip.mov".into()));
        sequence.set_params(id, params);
        sequence.wait_for_renders();
        assert!(sequence.effect(id).unwrap().intents.as_ref().is_some_and(|intents| !intents.is_empty()));
        (sequence, id)
    }
    fn folders(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.core.video_cache.root())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().join("manifest.json").is_file())
            .map(|entry| entry.path())
            .collect()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.core.video_cache.shutdown();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn options_reach_real_video_cache_and_cache_size_label_then_clear_at_close() {
    let f = Fixture::new();
    f.options(false, "png");
    let mut options = f.core.options();
    options.update_interval_ms = 20;
    f.core.set_options(&options).unwrap();
    let (mut sequence, id) = f.sequence();
    let folder = f.folders().pop().unwrap();
    assert!(folder.join("00000000.png").is_file());
    let bytes: u64 = std::fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|e| e == "png"))
        .map(|e| e.metadata().unwrap().len())
        .sum();
    assert_eq!(
        sequence.effect(id).unwrap().node.params.string("CacheSize"),
        format!("{:.2} MB", bytes as f64 / 1_048_576.0)
    );
    let panel = crate::effect_editor::panel::panel_model(&sequence, &[id], 100);
    let row = panel.categories.iter().flat_map(|category| &category.rows).find(|row| row.label == "Cache Size").unwrap();
    assert!(row.read_only);
    assert_eq!(
        row.control,
        crate::effect_editor::panel::RowControl::Label {
            value: format!("{:.2} MB", bytes as f64 / 1_048_576.0)
        }
    );
    assert_ne!(sequence.effect(id).unwrap().node.params.string("CacheSize"), "0.00 MB");
    let path = f.core.paths.sequence_dir().join("cache.tim");
    sequence.save(Some(&path)).unwrap();
    drop(sequence);
    assert!(folder.exists());
    let mut reopened = SequenceSession::open(&path, &f.core.session_environment()).unwrap();
    reopened.wait_for_renders();
    assert_eq!(f.folders(), [folder.clone()]);
    // A changed option is visible to an already-open lease at close.
    f.options(true, "bmp");
    reopened.close_video_cache();
    assert!(!folder.exists());
}

#[test]
fn actual_delete_undo_and_redo_keep_cache_until_editor_close() {
    let f = Fixture::new();
    f.options(false, "bmp");
    let (mut sequence, id) = f.sequence();
    let folder = f.folders().pop().unwrap();
    let removed = sequence.remove_effects(&[id]);
    sequence.record_undo(UndoAction::EffectsRemoved {
        kind: crate::undo::AddRemoveKind::AddedOrRemoved,
        effects: removed,
    });
    assert!(folder.exists());
    sequence.undo(1);
    assert!(sequence.effect(id).is_some());
    assert!(folder.exists());
    sequence.redo(1);
    assert!(sequence.effect(id).is_none());
    assert!(folder.exists());
    sequence.close_video_cache();
    assert!(!folder.exists());
}

#[test]
fn transferred_non_editor_lease_outlives_temporary_sequence_and_shutdown_closes_it() {
    let f = Fixture::new();
    let (mut sequence, _) = f.sequence();
    let folder = f.folders().pop().unwrap();
    let resource = sequence.take_video_cache_lease().unwrap();
    drop(sequence);
    assert!(folder.exists());
    drop(resource);
    assert!(!folder.exists());
    let (mut sequence, _) = f.sequence();
    let folder = f.folders().pop().unwrap();
    let resource = sequence.take_video_cache_lease().unwrap();
    drop(sequence);
    assert!(folder.exists());
    f.core.shutdown();
    assert!(!folder.exists());
    drop(resource);
}

#[test]
fn legacy_avi_software_frames_reach_disk_cache_intents_and_cache_size() {
    let f = Fixture::new();
    f.options(false, "bmp");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../vixen-video/tests/assets/colors.avi");
    std::fs::copy(source, f.core.paths.module_data_dir().join("Video/legacy.avi")).unwrap();
    let (mut sequence, id) = f.sequence();
    let mut params = sequence.effect(id).unwrap().node.params.clone();
    params.set("FileName", ParamValue::Str("legacy.avi".into()));
    sequence.set_params(id, params);
    sequence.wait_for_renders();
    let entry = sequence.effect(id).unwrap();
    assert!(!entry.intents.as_ref().unwrap().is_empty());
    let folder = f
        .folders()
        .into_iter()
        .find(|folder| std::fs::read_to_string(folder.join("manifest.json")).unwrap().contains("legacy.avi"))
        .unwrap();
    assert!(folder.join("00000000.bmp").is_file());
    let bytes: u64 = std::fs::read_dir(&folder)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|e| e == "bmp"))
        .map(|e| e.metadata().unwrap().len())
        .sum();
    let panel = crate::effect_editor::panel::panel_model(&sequence, &[id], 100);
    let row = panel.categories.iter().flat_map(|category| &category.rows).find(|row| row.label == "Cache Size").unwrap();
    assert_eq!(
        row.control,
        crate::effect_editor::panel::RowControl::Label {
            value: format!("{:.2} MB", bytes as f64 / 1_048_576.0)
        }
    );
    assert!(bytes > 0);
}

#[test]
fn completed_cache_metadata_refreshes_the_editor_without_dirtying_or_undo() {
    let f = Fixture::new();
    f.options(false, "bmp");
    let (mut sequence, id) = f.sequence();
    let mut params = sequence.effect(id).unwrap().node.params.clone();
    params.set("CacheSize", ParamValue::Str("stale metadata".into()));
    sequence.set_params(id, params);
    let path = f.core.paths.sequence_dir().join("cache-label.tim");
    sequence.save(Some(&path)).unwrap();
    drop(sequence);

    let mut reopened = SequenceSession::open(&path, &f.core.session_environment()).unwrap();
    let id = reopened.effects().next().unwrap().id;
    assert_eq!(reopened.effect(id).unwrap().node.params.string("CacheSize"), "stale metadata");
    let revision = reopened.counters.edits.load(Ordering::Relaxed);
    reopened.wait_for_renders();
    assert_eq!(reopened.counters.edits.load(Ordering::Relaxed), revision + 1);
    assert_ne!(reopened.effect(id).unwrap().node.params.string("CacheSize"), "stale metadata");
    assert!(!reopened.is_modified());
    assert!(!reopened.undo_stack().can_undo());
    assert!(!reopened.undo_stack().can_redo());

    reopened.rerender_effects_where(|_| true);
    let revision = reopened.counters.edits.load(Ordering::Relaxed);
    reopened.wait_for_renders();
    assert_eq!(reopened.counters.edits.load(Ordering::Relaxed), revision, "unchanged metadata must not refresh again");
    assert!(!reopened.is_modified());
    assert!(!reopened.undo_stack().can_undo());
}

#[test]
fn a_video_that_converts_to_no_frames_is_reported_without_stopping_a_show() {
    let f = Fixture::new();
    f.options(false, "GIF");
    assert_eq!(f.core.options().video_effect_cache_file_type, "bmp", "an unsupported type becomes the default");
    let (mut sequence, id) = f.sequence();
    assert!(sequence.take_video_failures().is_empty());

    // The cache folder can't be made where a file is.
    let blocked = f.root.join("blocked");
    std::fs::write(&blocked, b"a file").unwrap();
    let lease = VideoCache::new(blocked, CacheOptions::default()).session();
    lease.set_live_effects([sequence.effect(id).unwrap().node.instance_id]);
    sequence.shared.video_cache = Some(lease.session().clone());
    sequence.rerender_effects_where(|_| true);
    sequence.wait_for_renders();
    let failures = sequence.take_video_failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].file_type, "bmp");
    assert!(failures[0].video.ends_with("Video/clip.mov"));
    assert!(sequence.take_video_failures().is_empty());
    assert!(sequence.take_problems().is_empty(), "the scheduler refuses a sequence with problems");
}

// STUDIO-BEGIN dark-video-tests: the MCP tools report a dark video and leave the editor's alert its list (B203)
#[test]
fn agents_hear_about_a_dark_video_and_the_editors_alert_still_does() {
    use crate::studio_sequence::execute;
    use serde_json::json;
    let f = Fixture::new();
    let (sequence, id) = f.sequence();
    let shared = Arc::new(Mutex::new(sequence));
    f.core.register_sequence_session(&shared);
    let args = json!({"sequenceId": shared.lock().playback_id().to_string()});
    let run = |name: &str| execute(&f.core, name, &args, true).unwrap();
    assert!(run("sequence_render").get("videoFailures").is_none() && run("sequence_status").get("videoFailureCount").is_none());

    // The cache folder can't be made where a file is.
    let blocked = f.root.join("blocked");
    std::fs::write(&blocked, b"a file").unwrap();
    let lease = VideoCache::new(blocked, CacheOptions::default()).session();
    let working = {
        let mut s = shared.lock();
        lease.set_live_effects([s.effect(id).unwrap().node.instance_id]);
        let working = s.shared.video_cache.replace(lease.session().clone());
        s.rerender_effects_where(|_| true);
        working
    };
    for name in ["sequence_render", "sequence_render", "sequence_status"] {
        let told = run(name);
        let failure = &told["videoFailures"][0];
        assert_eq!((&told["videoFailureCount"], &failure["video"], &failure["reason"]), (&json!(1), &json!("clip.mov"), &json!("noFrames")), "{name}: {told}");
        assert_eq!(failure["effectIds"], json!([id.0]));
    }
    assert_eq!(shared.lock().take_video_failures().len(), 1, "reading it must not take the alert's message");
    assert_eq!(run("sequence_render")["videoFailureCount"], 1, "nor may the alert take the agent's");

    // A video that can't be read never gets as far as a conversion.
    let video = f.core.paths.module_data_dir().join("Video/clip.mov");
    let good = std::fs::read(&video).unwrap();
    std::fs::write(&video, b"not a movie").unwrap();
    let quality = |value| shared.lock().set_param(id, "VideoQuality", ParamValue::Int(value));
    quality(0);
    assert_eq!(run("sequence_render")["videoFailures"][0]["reason"], "unreadable");
    // A saved effect has its video's details already, so nothing asks for them again: the render itself finds out.
    quality(50);
    assert_eq!(run("sequence_render")["videoFailures"][0]["reason"], "unreadable");
    std::fs::remove_file(&video).unwrap();
    shared.lock().rerender_effects_where(|_| true);
    assert_eq!(run("sequence_render")["videoFailures"][0]["reason"], "unreadable");

    // Fixed and rendered again, it's no longer reported.
    std::fs::write(&video, good).unwrap();
    shared.lock().shared.video_cache = working;
    shared.lock().rerender_effects_where(|_| true);
    assert!(run("sequence_render").get("videoFailures").is_none());
    f.core.studio_display.stop();
}

/// A video no longer than the effect needs is dark by design, and only the tools can tell an agent so (B207).
#[test]
fn agents_hear_about_a_video_too_short_for_its_effect() {
    use crate::studio_sequence::execute;
    use serde_json::json;
    let f = Fixture::new();
    let (sequence, id) = f.sequence();
    let shared = Arc::new(Mutex::new(sequence));
    f.core.register_sequence_session(&shared);
    let args = json!({"sequenceId": shared.lock().playback_id().to_string()});
    let run = |name: &str| execute(&f.core, name, &args, true).unwrap();
    let start = |seconds| shared.lock().set_param(id, "StartTimeSeconds", ParamValue::Double(seconds));
    start(500.0);
    for name in ["sequence_render", "sequence_status"] {
        let told = run(name);
        let failure = &told["videoFailures"][0];
        assert_eq!((&told["videoFailureCount"], &failure["video"], &failure["reason"]), (&json!(1), &json!("clip.mov"), &json!("tooShort")), "{name}: {told}");
        assert!(failure["detail"].as_str().unwrap().contains("up to 502.00 s"), "{failure}");
    }
    assert!(shared.lock().take_problems().is_empty() && shared.lock().take_video_failures().is_empty(), "the show and the alert are as they were");
    start(0.0);
    assert!(run("sequence_render").get("videoFailures").is_none());
    f.core.studio_display.stop();
}

/// A video on a single row of lights is dark by design, and only the tools can tell an agent so (B209).
#[test]
fn agents_hear_about_a_video_too_small_on_its_target() {
    use crate::studio_sequence::execute;
    use serde_json::json;
    let f = Fixture::new();
    let row = {
        let mut system = f.core.system.write();
        let row = vixen_effects::testing::grid(&mut system.tree, "Relays", 16, 1);
        system.tree.node(row).id
    };
    let (mut sequence, wide) = f.sequence();
    let type_id = sequence.effect(wide).unwrap().node.type_id;
    let params = sequence.effect(wide).unwrap().node.params.clone();
    let id = sequence.add_new_effect(type_id, row, "Relays", TimeSpan::ZERO, TimeSpan::from_ms_i(2000)).unwrap();
    sequence.set_params(id, params);
    let shared = Arc::new(Mutex::new(sequence));
    f.core.register_sequence_session(&shared);
    let args = json!({"sequenceId": shared.lock().playback_id().to_string()});
    let run = |name: &str| execute(&f.core, name, &args, true).unwrap();
    // Stretching can't help a grid that is one light high itself.
    for stretch in [false, true] {
        shared.lock().set_param(id, "StretchToGrid", ParamValue::Bool(stretch));
        for name in ["sequence_render", "sequence_status"] {
            let told = run(name);
            let failure = &told["videoFailures"][0];
            assert_eq!((&told["videoFailureCount"], &failure["video"], &failure["reason"]), (&json!(1), &json!("clip.mov"), &json!("tooSmall")), "{name}: {told}");
            assert_eq!(failure["effectIds"], json!([id.0]), "the same video on the 16 x 8 grid shows");
            assert!(failure["detail"].as_str().unwrap().contains("grid of lights"), "{failure}");
        }
    }
    assert!(shared.lock().take_problems().is_empty() && shared.lock().take_video_failures().is_empty(), "the show and the alert are as they were");
    assert_eq!(shared.lock().remove_effects(&[id]).len(), 1);
    assert!(run("sequence_render").get("videoFailures").is_none());
    f.core.studio_display.stop();
}

/// The app and the scheduler take the problems once; the tools read them before and after, until they're fixed (B207).
#[test]
fn agents_hear_about_failed_renders_and_media_without_taking_the_problems() {
    use crate::studio_sequence::execute;
    use serde_json::json;
    let f = Fixture::new();
    let (mut sequence, id) = f.sequence();
    sequence.document.media.push(vixen_io::sequence::MediaEntry { type_id: Uuid::nil(), instance_id: Uuid::nil(), file_name: "gone.mp3".into(), data: None });
    sequence.load_audio(&f.core.session_environment());
    let real = sequence.effect(id).unwrap().descriptor.unwrap();
    let broken: &'static vixen_effects::framework::EffectDescriptor =
        Box::leak(Box::new(vixen_effects::framework::EffectDescriptor { render: |_, _| panic!("boom"), ..*real }));
    sequence.effects.get_mut(&id).unwrap().descriptor = Some(broken);
    sequence.rerender_effects_where(|_| true);
    let shared = Arc::new(Mutex::new(sequence));
    f.core.register_sequence_session(&shared);
    let args = json!({"sequenceId": shared.lock().playback_id().to_string()});
    let run = |name: &str| execute(&f.core, name, &args, true).unwrap();
    let check = |name: &str| {
        let told = run(name);
        let failure = &told["renderFailures"][0];
        assert_eq!((&told["renderFailureCount"], &failure["effect"], &failure["error"]), (&json!(1), &json!("Video"), &json!("boom")), "{name}: {told}");
        assert_eq!((&failure["effectIds"], &told["mediaFailures"][0]["file"]), (&json!([id.0]), &json!("gone.mp3")));
    };
    check("sequence_render");
    check("sequence_status");
    assert_eq!(shared.lock().take_problems().len(), 2, "reading them must not take the app's messages");
    check("sequence_render");

    {
        let mut s = shared.lock();
        s.effects.get_mut(&id).unwrap().descriptor = Some(real);
        s.rerender_effects_where(|_| true);
        s.set_audio_clip(None);
    }
    let told = run("sequence_render");
    assert!(told.get("renderFailures").is_none() && told.get("mediaFailures").is_none(), "{told}");
    f.core.studio_display.stop();
}
// STUDIO-END dark-video-tests
