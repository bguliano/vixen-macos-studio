//! Shared Studio sequence authoring, analysis and export commands. No transport or hardware startup.
use crate::{
    app::AppCore,
    sequence::{EffectId, RenderWait, SequenceSession},
    studio_display::cancel,
    undo::{AddRemoveKind, MoveKind, UndoAction},
};
use parking_lot::{Mutex, MutexGuard};
use serde_json::{json, Value};
use std::{
    path::{Component, Path, PathBuf},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use uuid::Uuid;
use vixen_core::{marks::Mark, MarkCollection, TimeSpan};
use vixen_effects::framework::{EffectDescriptor, ParamDesc, ParamValue};

#[path = "studio_onsets.rs"]
mod onsets;
#[path = "studio_mark_effects.rs"]
mod mark_effects;
#[path = "studio_subdivision.rs"]
mod subdivision;
#[path = "studio_drums.rs"]
mod drums;
#[path = "studio_rhythm.rs"]
mod rhythm;
#[path = "studio_melody.rs"]
mod melody;
#[path = "studio_melody_curve.rs"]
mod melody_curve;
#[path = "studio_hit_travel.rs"]
mod hit_travel;
#[path = "studio_start_phase.rs"]
mod start_phase;
#[path = "studio_point_curve.rs"]
mod point_curve;
#[path = "studio_beat_grid.rs"]
mod beat_grid;
#[path = "studio_step_effects.rs"]
mod step_effects;
#[path = "studio_room_moves.rs"]
mod room_moves;
#[path = "studio_motifs.rs"]
mod motifs;
#[path = "studio_library.rs"]
pub mod library;
#[path = "studio_window_chrome.rs"]
pub mod window_chrome;
#[path = "studio_sequence_inspector.rs"]
pub mod inspector;
#[path = "studio_marks_panel.rs"]
pub mod marks_panel;
#[path = "studio_marks_from_sequence.rs"]
pub mod marks_from_sequence;
#[path = "studio_port_sequence.rs"]
mod port_sequence;
#[path = "studio_sequence_audio.rs"]
pub mod audio;
#[path = "studio_effect_gallery.rs"]
pub mod effect_gallery;
#[path = "studio_layer_filters.rs"]
pub mod layer_filters;
#[path = "studio_builds.rs"]
pub mod builds;
#[path = "studio_sequence_palette.rs"]
pub mod seq_palette;
#[path = "studio_passages.rs"]
mod passages;
#[path = "studio_unlit.rs"]
mod unlit;
#[path = "studio_video_failures.rs"]
pub(crate) mod video_failures;
#[path = "studio_layers_report.rs"]
mod layers_report;

/// An effect's words, as VoiceOver reads it on the timeline (`studio_access`, R43): type, targets and times.
fn studio_access_label(e: &crate::sequence::EffectEntry) -> String {
    let type_name = vixen_effect_registry::by_type_id(&e.node.type_id).map(|d| d.name).unwrap_or("Effect");
    let targets: Vec<&str> = e.node.targets.iter().map(|(_, name)| name.as_str()).collect();
    crate::studio_access::effect_label(type_name, &targets.join(", "), e.node.start, e.node.start + e.node.time_span, None)
}

fn string<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a[k].as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .ok_or(format!("{k} must be a nonempty string (max 256 bytes)"))
}
pub(crate) fn uuid(a: &Value, k: &str) -> Result<Uuid, String> {
    Uuid::parse_str(string(a, k)?).map_err(|_| format!("{k} must be a UUID"))
}
fn ms(a: &Value, k: &str) -> Result<f64, String> {
    a[k].as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 3_600_000.0)
        .ok_or(format!("{k} must be milliseconds in 0..3600000"))
}
fn confirm(a: &Value) -> Result<(), String> {
    if a["confirm"] == true {
        Ok(())
    } else {
        Err("Explicit confirm:true required".into())
    }
}
pub(crate) fn filename(a: &Value, k: &str) -> Result<String, String> {
    let s = string(a, k)?;
    if s.contains(['/', '\\']) || s == "." || s == ".." {
        Err("Use a filename, not a path".into())
    } else {
        Ok(s.into())
    }
}
pub(crate) fn output(core: &AppCore, folder: &str, name: &str) -> Result<PathBuf, String> {
    let root = core
        .paths
        .root()
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let candidate = root.join(folder);
    if !candidate.exists() {
        std::fs::create_dir_all(&candidate).map_err(|e| e.to_string())?;
    }
    let directory = candidate.canonicalize().map_err(|e| e.to_string())?;
    if !directory.starts_with(&root) {
        return Err("Output directory escapes profile".into());
    }
    crate::studio_paths::reject_links(&directory, 0)?;
    let out = directory.join(name);
    if let Ok(meta) = std::fs::symlink_metadata(&out) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("Output must be an ordinary file, not a symlink".into());
        }
    }
    Ok(out)
}
/// Where the 3D pictures and videos go (#89): a filename in the profile's Export folder or, as an absolute path, a new file in
/// a folder that exists outside the profile. Nothing outside Export is ever replaced.
pub(crate) fn output_file(core: &AppCore, a: &Value, k: &str) -> Result<PathBuf, String> {
    let file = string(a, k)?;
    if !file.starts_with('/') {
        return output(core, "Export", &filename(a, k)?);
    }
    let path = Path::new(file);
    if path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err("Use an absolute path without . or .. components".into());
    }
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err("Name a file, not a folder".into());
    };
    let folder = folder.canonicalize().map_err(|e| format!("{}: {e}", folder.display()))?;
    if folder.components().any(|c| c.as_os_str() == "vixen-show-original") {
        return Err("Use a folder outside the original archive".into());
    }
    let root = core.paths.root().canonicalize().map_err(|e| e.to_string())?;
    if folder == root.join("Export") {
        return output(core, "Export", &name.to_string_lossy());
    }
    if folder.starts_with(&root) {
        return Err("Inside the profile, pictures and videos go only in Export: give a filename".into());
    }
    let out = folder.join(name);
    if std::fs::symlink_metadata(&out).is_ok() {
        return Err(format!("{} already exists; outside the profile's Export folder files are never replaced", out.display()));
    }
    Ok(out)
}
/// Scratch sequences live here: under Sequence, so writes stay in the profile, but hidden from the sequence list, which
/// only reads Sequence itself.
const SCRATCH_FOLDER: &str = "Sequence/.scratch";
/// The file sequence_open reads: a profile Sequence filename (Sequence/.scratch with scratch:true), or an absolute path to
/// an ordinary .tim file anywhere, opened in place. Saving still writes only into the profile.
fn sequence_source(core: &AppCore, a: &Value) -> Result<PathBuf, String> {
    let file = a["file"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 1024)
        .ok_or("file must be a nonempty string (max 1024 bytes)")?;
    if !file.to_lowercase().ends_with(".tim") {
        return Err("Sequence must be a .tim file".into());
    }
    if !file.starts_with('/') {
        let name = filename(a, "file")?;
        return output(core, if a["scratch"] == true { SCRATCH_FOLDER } else { "Sequence" }, &name);
    }
    if a["scratch"] == true {
        return Err("scratch takes a filename, not a path".into());
    }
    let path = Path::new(file);
    if path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err("Use an absolute path without . or .. components".into());
    }
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{file}: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("The sequence must be an ordinary file, not a symlink or folder".into());
    }
    let path = path.canonicalize().map_err(|e| e.to_string())?;
    if path.components().any(|c| c.as_os_str() == "vixen-show-original") {
        return Err("Use a show copy, not the original archive".into());
    }
    Ok(path)
}
/// Frees a document this Studio session opened so its file can be read again. Refuses one an app window holds, and
/// unsaved changes without confirm:true.
fn release_for_reload(core: &AppCore, shared: Arc<Mutex<SequenceSession>>, a: &Value) -> Result<(), String> {
    let session_id = shared.lock().playback_id();
    if core.studio_display.has_output(session_id) {
        return Err("A preview, analysis or export of this sequence is still running; try again when it finishes".into());
    }
    let mut owned = core.studio_display.owned_sequences.lock();
    let held = owned.get(&session_id).is_some_and(|o| Arc::ptr_eq(o, &shared));
    if Arc::strong_count(&shared) - 1 - usize::from(held) > 0 {
        return Err("The app has this sequence open in a window; close it there (or revert it in the app) before reloading".into());
    }
    if shared.lock().is_modified() && a["confirm"] != true {
        return Err("Unsaved changes would be lost: sequence_save first, or pass confirm:true to discard them".into());
    }
    core.playback.close_session(session_id);
    if held {
        owned.remove(&session_id);
    }
    Ok(())
}
fn canonical(path: &std::path::Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}
/// The agent-facing ID of a document: derived from its canonical file path once it has one, so every connection to this
/// core, and a reopen after the app closed and reopened the file, get the same ID. An unsaved document uses its session ID.
pub fn document_id(s: &SequenceSession) -> Uuid {
    let Some(path) = s.path() else {
        return s.playback_id();
    };
    // FNV-1a over the canonical path: stable across processes and builds, unlike std's hasher.
    let mut hash: u128 = 0x6c62272e07bb014262b821756295c58d;
    for byte in b"vixen-studio-sequence:"
        .iter()
        .chain(canonical(path).to_string_lossy().as_bytes())
    {
        hash = (hash ^ u128::from(*byte)).wrapping_mul(0x0000000001000000000000000000013b);
    }
    uuid::Builder::from_custom_bytes(hash.to_be_bytes()).into_uuid()
}
/// Accepts the document ID or the session ID. Several sessions on one file resolve to the oldest, the one the app reuses.
pub fn find(core: &AppCore, id: Uuid) -> Result<Arc<Mutex<SequenceSession>>, String> {
    core.open_sequence_sessions()
        .into_iter()
        .find(|s| {
            let s = s.lock();
            s.playback_id() == id || document_id(&s) == id
        })
        .ok_or("Sequence is not open in this Studio session; sequence_open its file again (an unsaved document closed in the app, or made by another headless connection, is gone)".into())
}
fn document_json(s: &SequenceSession, already_open: bool) -> Value {
    json!({"sequenceId":document_id(s).to_string(),"sessionId":s.playback_id().to_string(),"alreadyOpen":already_open,"name":s.name(),"file":s.path().and_then(|p|p.file_name()).map(|n|n.to_string_lossy().into_owned()),"path":s.path(),"modified":s.is_modified(),"lengthMs":s.length().total_ms(),"song":window_chrome::song_file(s)})
}
fn record(s: &mut SequenceSession, label: &str, action: UndoAction, agent: bool) {
    if agent {
        s.studio_agent_flash.note(&action); // R39: an open window flashes what the agent touched
    }
    s.record_undo(UndoAction::Group {
        label: format!("{label}{}", if agent { " (Agent)" } else { "" }),
        actions: vec![action],
    });
}
/// Records the effects a placer added as one undo step, tagging them with buildId when it is given (as effects_batch).
fn record_placed(s: &mut SequenceSession, label: &str, ids: Vec<EffectId>, a: &Value, agent: bool) -> Result<(), String> {
    let tags = builds::tag_batch(s, a, &ids)?;
    let mut actions = vec![UndoAction::EffectsAdded { kind: AddRemoveKind::AddedOrRemoved, ids }];
    actions.extend(tags);
    let group = UndoAction::Group { label: format!("{label}{}", if agent { " (Agent)" } else { "" }), actions };
    if agent {
        s.studio_agent_flash.note(&group);
    }
    s.record_undo(group);
    Ok(())
}
fn collections_json(collections: &[MarkCollection]) -> Value {
    json!(collections.iter().map(|c|json!({"id":c.id.to_string(),"name":c.name,"marks":c.marks.iter().map(|m|json!({"timeMs":m.start_time.total_ms(),"durationMs":m.duration.total_ms(),"text":m.text})).collect::<Vec<_>>()})).collect::<Vec<_>>())
}
/// Loads a profile Media file for analysis, within the input-size and length limits.
fn analysis_audio(core: &AppCore, name: &str) -> Result<vixen_audio::AudioClip, String> {
    let path = core.paths.media_dir().join(name);
    if std::fs::metadata(&path).map_err(|e| e.to_string())?.len() > 100 * 1024 * 1024 {
        return Err("Audio analysis input limit is 100 MiB".into());
    }
    let audio = vixen_audio::AudioClip::load_cancellable(&path, &cancel::flag()).map_err(|e| e.to_string())?;
    if audio.duration().total_ms() > 900_000.0 {
        return Err("Analysis is limited to 15 minutes".into());
    }
    Ok(audio)
}
/// Vixen's beat/bar tracker (4/4) on a clip: its mark collections, then bar starts and beats in ms, sorted and deduped.
fn track(audio: &vixen_audio::AudioClip) -> Result<(Vec<MarkCollection>, Vec<f64>, Vec<f64>), String> {
    let tracker = vixen_analysis::BeatsAndBars::from_samples(
        audio.mono().to_vec(),
        audio.sample_rate() as f32,
        1,
    );
    let mut settings = vixen_analysis::BeatBarSettingsData::new("Music");
    settings.beats_per_bar = 4;
    settings.note_size = 4;
    settings.all_features_enabled = true;
    settings.bars_enabled = true;
    let mut collections = Vec::new();
    tracker
        .do_beat_bar_detection(
            &mut collections,
            &settings,
            &mut |_| {},
            &cancel::flag(),
        )
        .map_err(|e| format!("{e:?}"))?;
    // Vixen's "All" collection repeats the first beat; drop that mark from the collection and the beat list.
    for c in collections.iter_mut().filter(|c| c.name == "Music - All") {
        c.marks.dedup_by(|b, a| a.start_time == b.start_time);
    }
    let bars = onsets::dedupe(
        collections
            .iter()
            .filter(|c| c.name.contains("(Bar)"))
            .flat_map(|c| c.marks.iter().map(|m| m.start_time.total_ms()))
            .collect(),
        1.0,
    );
    // Downbeats are beats too; they restore the last beat when it starts a bar ("All" never includes the last beat).
    let beats = onsets::dedupe(
        collections
            .iter()
            .filter(|c| c.name == "Music - All")
            .flat_map(|c| c.marks.iter().map(|m| m.start_time.total_ms()))
            .chain(bars.iter().copied())
            .collect(),
        1.0,
    );
    Ok((collections, bars, beats))
}
/// music_analyze and sequence_music_marks: on `grid` (a sequence's Beat Grid, B127) its beats and bars replace the
/// tracker's, in the result and in the Music - All and bar collections.
fn analyze(core: &AppCore, a: &Value, grid: Option<&beat_grid::Grid>) -> Result<(Value, Vec<MarkCollection>), String> {
    let name = filename(a, "media")?;
    let audio = analysis_audio(core, &name)?;
    let duration = audio.duration().total_ms();
    let (mut collections, mut bars, mut beats) = track(&audio)?;
    if let Some(grid) = grid {
        bars = grid.bar_starts();
        beats = grid.beats.clone();
        for c in collections.iter_mut() {
            let times = if c.name.ends_with(" - All") {
                &beats
            } else if c.name.contains("(Bar)") {
                &bars
            } else {
                continue;
            };
            // As the tracker writes them: 450 ms marks.
            c.marks = times.iter().filter(|t| **t >= 0.0).map(|t| Mark { duration: TimeSpan::from_ms(450.0), ..Mark::new(TimeSpan::from_ms(*t)) }).collect();
        }
    }
    let mut intervals: Vec<_> = beats
        .windows(2)
        .map(|p| p[1] - p[0])
        .filter(|n| *n > 0.0)
        .collect();
    intervals.sort_by(f64::total_cmp);
    let tempo = intervals.get(intervals.len() / 2).map(|d| 60_000.0 / d);
    let chunk = (audio.sample_rate() as usize / 10).max(1);
    let levels: Vec<f64> = audio
        .mono()
        .chunks(chunk)
        .map(|samples| {
            (samples.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>()
                / samples.len().max(1) as f64)
                .sqrt()
        })
        .collect();
    let average = levels.iter().sum::<f64>() / levels.len().max(1) as f64;
    let mode = onsets::Mode::from_args(a)?;
    let (detected, aligned) = match mode {
        onsets::Mode::Classic => (onsets::detect(audio.mono(), audio.sample_rate()), None),
        onsets::Mode::Aligned => {
            let (detected, _, aligned) = match grid {
                Some(_) => rhythm::analyze_fixed(audio.mono(), audio.sample_rate(), &bars, &beats, mode),
                None => rhythm::analyze_with(audio.mono(), audio.sample_rate(), &bars, &beats, mode),
            };
            (detected, aligned)
        }
    };
    let round = |v: f64, places: i32| (v * 10f64.powi(places)).round() / 10f64.powi(places);
    let onset_list: Vec<Value> = detected
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let mut item = json!({"timeMs":round(o.time_ms, 1),"band":onsets::BANDS[o.band],"strength":round(o.strength, 3)});
            if let Some(shift) = aligned.as_ref().map(|x| x.shifts[i]).filter(|s| *s != 0.0) {
                item["snapMs"] = json!(round(shift, 1));
            }
            if let Some((bar, slot, offset)) = onsets::slot(&bars, o.time_ms) {
                item["bar"] = json!(bar);
                item["slot"] = json!(slot);
                item["slotOffsetMs"] = json!(round(offset, 1));
            }
            item
        })
        .collect();
    // Any band, with hits closer than 25 ms merged: one time per audible attack.
    let onsets_ms: Vec<f64> =
        onsets::dedupe(detected.iter().map(|o| round(o.time_ms, 0)).collect(), 25.0);
    let slot_grid: Vec<Value> = onsets::slot_grid(&bars, &detected)
        .iter()
        .zip(&bars)
        .map(|(bands, bar)| {
            let row = |b: usize| bands[b].iter().map(|v| round(*v, 2)).collect::<Vec<_>>();
            json!({"barMs":bar,"low":row(0),"mid":row(1),"high":row(2)})
        })
        .collect();
    let energy: Vec<Value> = levels
        .iter()
        .enumerate()
        .map(|(i, rms)| json!({"timeMs":i as f64*100.0,"rms":rms}))
        .collect();
    let section_candidates: Vec<f64> = levels
        .chunks(50)
        .map(|c| c.iter().sum::<f64>() / c.len() as f64)
        .collect::<Vec<_>>()
        .windows(2)
        .enumerate()
        .filter(|(_, w)| (w[1] - w[0]).abs() > average * 0.5)
        .map(|(i, _)| (i + 1) as f64 * 5000.0)
        .collect();
    let mut out = json!({"media":name,"durationMs":duration,"tempoBpm":tempo,"beatsMs":beats,"barsMs":bars,"assumedBeatsPerBar":4,"energy":energy,"onsetsMs":onsets_ms,"onsets":onset_list,"slotsPerBar":onsets::SLOTS_PER_BAR,"slotGrid":slot_grid,"sectionCandidatesMs":section_candidates,"onsetMethod":"Per-band spectral flux (low <200 Hz, mid 200-2000 Hz, high >2000 Hz), ~46 ms window, ~6 ms hop, adaptive median+MAD threshold; times are estimates, typically within 10 ms","slotMethod":"bar = index into barsMs, slot = nearest 16th of that bar (assumes 4/4); slotGrid holds each band's strongest onset strength per slot","sectionMethod":"5s RMS change candidates, not semantic song sections","notAnalyzed":["lyrics","phonemes"]});
    if let Some(aligned) = &aligned {
        out["onsetMode"] = json!("aligned");
        out["gridAlignment"] = rhythm::alignment_json(aligned);
        out["gridAlignmentFormat"] = json!(rhythm::ALIGNMENT_FORMAT);
    }
    out["beatSource"] = json!(if grid.is_some() { beat_grid::BEAT_GRID } else { "tracker" });
    Ok((out, collections))
}

/// Previews, analyses and exports: they change nothing in the sequence and can take minutes, so they let go of the sequence gate once they
/// have found it. Holding it froze every window, since the inspector rereads the sequence on the main thread after each edit (#76).
pub(crate) fn is_long_output(name: &str) -> bool {
    matches!(
        name,
        "preview_frame" | "preview_video" | "preview_sheet" | "preview_section_sheet" | "sequence_activity" | "sequence_summary" | "sequence_layers_report" | "render_analyze" | "sequence_export_fseq"
    )
}
/// The tools that analyse music, for a few seconds and without the sequence gate (`analyse`); all but the first three then edit.
pub(crate) fn analyses_music(name: &str) -> bool {
    matches!(
        name,
        "music_analyze" | "music_rhythm" | "music_melody" | "sequence_music_marks" | "sequence_onset_marks" | "sequence_section_marks" | "sequence_beat_grid" | "marks_import_from_sequence" | "effects_port_from_sequence" | "effect_curve_from_melody"
    )
}
pub(crate) fn output_turn(core: &AppCore) -> Result<MutexGuard<'_, ()>, String> {
    turn(&core.studio_display.output_gate)
}
/// The output or analysis gate, once whatever holds it is done; a cancelled request stops queueing for it.
fn turn(gate: &Mutex<()>) -> Result<MutexGuard<'_, ()>, String> {
    loop {
        cancel::check()?;
        if let Some(turn) = gate.try_lock_for(Duration::from_millis(50)) {
            return Ok(turn);
        }
    }
}
/// The sequence gate, when this call holds it.
type Gate<'a> = Option<MutexGuard<'a, ()>>;
/// Runs `work`, a music analysis of a few seconds, without the sequence gate: the window's own edits wait for that on the main thread
/// (B158). The gate is held again on return, also after an error, so the caller can go on to its edit. Meanwhile `shared` can't be closed
/// or reloaded, but it can be edited: read what the edit builds on afterwards. A window's read holds no gate and just runs. A cancelled
/// request ends here with the cancel's error, whatever `work` made of being cut short.
fn analyse<'a, T>(core: &'a AppCore, shared: Option<&Arc<Mutex<SequenceSession>>>, gate: &mut Gate<'a>, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    if gate.is_none() {
        return work();
    }
    let in_use = shared.map(|s| core.studio_display.begin_output(s.lock().playback_id()));
    *gate = None;
    let result = turn(&core.studio_display.analysis_gate).and_then(|_turn| work());
    *gate = Some(core.studio_display.sequence_gate.lock());
    drop(in_use);
    if core.studio_display.is_stopped() {
        return Err("Profile is closing".into());
    }
    cancel::check()?;
    result
}
/// `analyse` for a command that then edits `shared`, which the app may have closed or started playing meanwhile.
fn analyse_to_edit<'a, T>(core: &'a AppCore, shared: &Arc<Mutex<SequenceSession>>, agent: bool, gate: &mut Gate<'a>, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let result = analyse(core, Some(shared), gate, work)?;
    if !core.open_sequence_sessions().iter().any(|s| Arc::ptr_eq(s, shared)) {
        return Err("The sequence closed during the analysis; sequence_open it again".into());
    }
    if agent {
        refuse_while_live(core, shared.lock().playback_id())?;
    }
    Ok(result)
}
/// An agent's edit may not change what a sequence is playing on real lights.
fn refuse_while_live(core: &AppCore, session_id: Uuid) -> Result<(), String> {
    if core.playback.hardware_allowed() && core.playback.session_transport(session_id) != crate::playback::Transport::Stopped {
        return Err("Stop this sequence locally before agent edits that may alter live output".into());
    }
    Ok(())
}
fn long_output(core: &AppCore, shared: &Arc<Mutex<SequenceSession>>, name: &str, a: &Value) -> Result<Value, String> {
    match name {
        "preview_frame" => {
            confirm(a)?;
            let file = filename(a, "file")?;
            if !file.to_lowercase().ends_with(".png") {
                return Err("Use .png extension".into());
            }
            let path = output(core, "Export", &file)?;
            let time = ms(a, "timeMs")?;
            if time > shared.lock().length().total_ms() {
                return Err("Time outside sequence".into());
            }
            crate::studio_preview::frame(core, shared, uuid(a, "previewId")?, time, &path)
        }
        "preview_section_sheet" => section_sheet(core, shared, a),
        "sequence_activity" => activity(core, shared, a),
        "sequence_summary" => passages::summary(core, shared, a),
        "sequence_layers_report" => layers_report::execute(core, shared, a),
        "render_analyze" => render_analyze(core, shared, a),
        "sequence_export_fseq" => export_fseq(core, shared, a),
        _ => preview_range(core, shared, name, a),
    }
}
fn export_fseq(core: &AppCore, shared: &Mutex<SequenceSession>, a: &Value) -> Result<Value, String> {
    confirm(a)?;
    let file = filename(a, "file")?;
    if !file.to_lowercase().ends_with(".fseq") {
        return Err("Use .fseq extension".into());
    }
    let path = output(core, "Export", &file)?;
    let system = core.system.read().clone();
    let mut s = crate::studio_preview::rendered(core, shared)?;
    let request = crate::export::ExportRequest {
        format: vixen_export::ExportFormat::FseqV2,
        compress: false,
        out_file_name: path.clone(),
        update_interval_ms: 50,
        audio_filename: crate::export::audio_file_name(s.document(), &core.paths),
        match_audio_name: false,
        controllers: Vec::new(),
    };
    let export = crate::export::PreparedExport::prepare(&mut s, &system, &request).map_err(|e| e.to_string())?;
    drop(s);
    // A cancelled run leaves an earlier export of that name alone.
    if export.run(&cancel::flag(), &mut |_, _| {}).map_err(|e| e.to_string())?.cancelled {
        cancel::check()?;
    }
    Ok(json!({"path":path}))
}

fn execute_inner<'a>(core: &'a AppCore, name: &str, a: &Value, agent: bool, mut gate: Gate<'a>) -> Result<Value, String> {
    let tool = tools()
        .into_iter()
        .find(|t| t["name"] == name)
        .ok_or("Unknown sequence command")?;
    crate::studio_schema::arguments(&tool["inputSchema"], a)?;
    let obj = a.as_object().ok_or("arguments must be an object")?;
    let props = tool["inputSchema"]["properties"].as_object().unwrap();
    if obj.keys().any(|k| !props.contains_key(k)) {
        return Err("Unknown command argument".into());
    }
    if matches!(name, "music_analyze" | "music_rhythm" | "music_melody") {
        let shared = match a.get("sequenceId") {
            Some(_) => Some(find(core, uuid(a, "sequenceId")?)?),
            None => None,
        };
        return analyse(core, shared.as_ref(), &mut gate, || {
            if name == "music_rhythm" {
                return rhythm::music_rhythm(core, a, shared.as_ref());
            }
            if name == "music_melody" {
                return melody::music_melody(core, a, shared.as_ref());
            }
            let media = filename(a, "media")?;
            let grid = shared.as_ref().and_then(|s| beat_grid::for_media(&s.lock(), &media));
            Ok(analyze(core, a, grid.as_ref())?.0)
        });
    }
    if name == "library_export_fseq" {
        return library::export_fseq(core, a, gate);
    }
    if name.starts_with("library_") {
        return library::execute(core, name, a);
    }
    if name == "effects_library" {
        return crate::studio_effects_library::execute(a);
    }
    if name == "effect_gallery" {
        // It renders a sequence of its own.
        drop(gate);
        let _output = output_turn(core)?;
        return effect_gallery::execute(core, a);
    }
    match name {
        "motif_list" => return motifs::list(core),
        "motif_save" => return motifs::save(core, a),
        "motif_delete" => return motifs::delete(core, a),
        _ => {}
    }
    if name == "sequence_open" || name == "sequence_create" {
        let mut reloaded = false;
        let mut session = if name == "sequence_open" {
            let path = sequence_source(core, a)?;
            // Compare canonical paths, as the app's own open does, so a file the app opened by another spelling is reused.
            let wanted = canonical(&path);
            if let Some(existing) = core
                .open_sequence_sessions()
                .into_iter()
                .find(|s| s.lock().path().is_some_and(|p| canonical(p) == wanted))
            {
                if a["reload"] != true {
                    return Ok(document_json(&existing.lock(), true));
                }
                release_for_reload(core, existing, a)?;
                reloaded = true;
            }
            SequenceSession::open(&path, &core.session_environment()).map_err(|e| e.to_string())?
        } else {
            let length = ms(a, "lengthMs")?;
            if length < 25.0 {
                return Err("lengthMs must be at least 25".into());
            }
            let mut s = SequenceSession::new_untitled(&core.session_environment());
            s.set_length(TimeSpan::from_ms(length));
            if a.get("media").is_some() {
                let media = filename(a, "media")?;
                let clip = Arc::new(
                    vixen_audio::AudioClip::load(&core.paths.media_dir().join(&media))
                        .map_err(|e| e.to_string())?,
                );
                s.document_mut().media.push(vixen_io::sequence::MediaEntry {
                    type_id: crate::export::AUDIO_MEDIA_TYPE,
                    instance_id: Uuid::new_v4(),
                    file_name: media,
                    data: None,
                });
                s.set_audio_clip(Some(clip));
            }
            s
        };
        let id = session.playback_id();
        let mut result = document_json(&session, false);
        if reloaded {
            result["reloaded"] = json!(true);
        }
        session.render_all_dirty();
        let shared = Arc::new(Mutex::new(session));
        core.register_sequence_session(&shared);
        core.studio_display
            .owned_sequences
            .lock()
            .insert(id, shared);

        return Ok(result);
    }
    let shared = find(core, uuid(a, "sequenceId")?)?;
    let session_id = shared.lock().playback_id();
    if agent
        && tool["annotations"]["readOnlyHint"] == false
        && !matches!(
            name,
            "sequence_pause" | "sequence_stop" | "sequence_play" | "sequence_seek"
        )
    {
        refuse_while_live(core, session_id)?;
    }
    if name == "sequence_close" {
        return close(core, shared, a);
    }
    if is_long_output(name) {
        let in_use = core.studio_display.begin_output(session_id);
        drop(gate);
        let result = output_turn(core).and_then(|_turn| long_output(core, &shared, name, a)).map(|v| video_failures::warn(&shared.lock(), v));
        // The sequence goes before its mark, so a close never counts this as a window.
        drop(shared);
        drop(in_use);
        return result;
    }
    if name == "sequence_onset_marks" {
        return mark_effects::onset_marks(core, &shared, a, agent, &mut gate);
    }
    if name == "sequence_section_marks" {
        return rhythm::section_marks(core, &shared, a, agent, &mut gate);
    }
    if name == "effect_curve_from_melody" {
        return melody_curve::execute(core, &shared, a, agent, &mut gate);
    }
    if name == "sequence_beat_grid" {
        return beat_grid::execute(core, &shared, a, agent, &mut gate);
    }
    if name == "marks_import_from_sequence" || name == "effects_port_from_sequence" {
        // The music grid is read before the sequence is locked: the analysis takes a few seconds (B79).
        let grid = marks_from_sequence::music_grid(core, &shared, a, agent, &mut gate)?;
        let mut s = shared.lock();
        return if name == "marks_import_from_sequence" {
            marks_from_sequence::execute(&mut s, a, agent, grid)
        } else {
            port_sequence::execute(core, &mut s, a, agent, grid)
        };
    }
    if name == "sequence_music_marks" {
        let grid = beat_grid::for_media(&shared.lock(), &filename(a, "media")?);
        let (analysis, marks) = analyse_to_edit(core, &shared, agent, &mut gate, || analyze(core, a, grid.as_ref()))?;
        let mut s = shared.lock();
        let mut old = s.marks().to_vec();
        let mut combined = old.clone();
        // Undo restores marks into collections it knows and never removes a collection, so it gets the new ones empty.
        old.extend(marks.iter().map(|c| MarkCollection { marks: Vec::new(), ..c.clone() }));
        combined.extend(marks);
        s.set_marks(combined);
        record(
            &mut s,
            "Music marks",
            UndoAction::MarksChanged {
                label: "Music marks".into(),
                marks: old,
            },
            agent,
        );
        drop(s);

        return Ok(analysis);
    }
    let mut s = shared.lock();
    let result = match name {
        "sequence_status" => {
            s.apply_finished_renders();
            let mut status = document_json(&s, true);
            let fields = status.as_object_mut().unwrap();
            fields.remove("alreadyOpen");
            fields.insert("effects".into(), json!(s.effect_count()));
            fields.insert("rendered".into(), json!(s.effects().filter(|e| e.is_rendered()).count()));
            fields.insert("undo".into(), json!(s.undo_stack().undo_descriptions()));
            fields.insert("redo".into(), json!(s.undo_stack().redo_descriptions()));
            fields.extend(window_chrome::window_chrome(&s, &core.paths.media_dir()).json_fields());
            video_failures::warn(&s, status)
        }
        "sequence_effects" => {
            json!({"effects":s.effects().take(10000).map(|e|json!({"id":e.id.0,"typeId":e.node.type_id.to_string(),"startMs":e.node.start.total_ms(),"durationMs":e.node.time_span.total_ms(),"targets":e.node.targets.iter().map(|(id,_)|id.to_string()).collect::<Vec<_>>(),"label":studio_access_label(e)})).collect::<Vec<_>>(),"total":s.effect_count()})
        }
        "effect_band" if a.get("exclusive") == Some(&json!(true)) => {
            let planned = plan_band(core, &s, a)?;
            let (from, to) = (a["fromPct"].as_f64().unwrap(), a["toPct"].as_f64().unwrap());
            let (mut actions, cut) = cut_for_band(core, &mut s, &planned, from, to);
            let ids: Vec<EffectId> = planned.into_iter().map(|new| apply_add(&mut s, new)).collect();
            let all: Vec<u64> = ids.iter().map(|id| id.0).collect();
            actions.push(UndoAction::EffectsAdded { kind: AddRemoveKind::AddedOrRemoved, ids });
            let group = UndoAction::Group { label: format!("Add exclusive band{}", if agent { " (Agent)" } else { "" }), actions };
            if agent {
                s.studio_agent_flash.note(&group);
            }
            s.record_undo(group);
            json!({"effectId":all[0],"effectIds":all,"cut":cut})
        }
        "effect_add" | "effect_band" => {
            let planned = if name == "effect_band" { plan_band(core, &s, a)? } else { plan_add(core, &s, a)? };
            let ids: Vec<EffectId> = planned.into_iter().map(|new| apply_add(&mut s, new)).collect();
            let first = ids[0].0;
            let all: Vec<u64> = ids.iter().map(|id| id.0).collect();
            record(
                &mut s,
                if ids.len() == 1 { "Add effect" } else { "Add effects" },
                UndoAction::EffectsAdded {
                    kind: AddRemoveKind::AddedOrRemoved,
                    ids,
                },
                agent,
            );
            json!({"effectId":first,"effectIds":all})
        }
        "effects_batch" => return effects_batch(core, &mut s, a, agent).map(|v| unlit::warn(&s, seq_palette::warn(&s, v, &[]))),
        "sequence_palette" => seq_palette::execute(&mut s, a, agent)?,
        "effects_on_marks" => return mark_effects::effects_on_marks(core, &mut s, a, agent).map(|v| unlit::warn(&s, v)),
        "effect_step" => return step_effects::effect_step(core, &mut s, a, agent).map(|v| unlit::warn(&s, v)),
        "effect_curve_from_hits" => return hit_travel::execute(core, &mut s, a, agent),
        "effect_continue_phase" => return start_phase::execute(core, &mut s, a, agent),
        "effect_curve_from_points" => return point_curve::execute(core, &mut s, a, agent),
        "room_move" => return room_moves::execute(core, &mut s, a, agent).map(|v| unlit::warn(&s, seq_palette::warn(&s, v, &[]))),
        "motif_place" => return motifs::place(core, &mut s, a, agent).map(|v| unlit::warn(&s, v)),
        "effects_find" => return passages::find(core, &s, a),
        "effects_edit" => return passages::edit(core, &mut s, a, agent),
        "passage_copy" => return passages::copy(core, &mut s, a, agent).map(|v| unlit::warn(&s, seq_palette::warn(&s, v, &[]))),
        "section_rebuild" => return builds::execute(core, &mut s, name, a, agent).map(|v| seq_palette::warn(&s, v, &[])),
        "build_edits" | "build_tag" | "sequence_versions" | "sequence_version_restore" => {
            return builds::execute(core, &mut s, name, a, agent)
        }
        "sequence_clear" => {
            confirm(a)?;
            let ids: Vec<EffectId> = s.effects().map(|e| e.id).collect();
            if !ids.is_empty() {
                let effects = s.remove_effects(&ids);
                record(
                    &mut s,
                    "Clear effects",
                    UndoAction::EffectsRemoved {
                        kind: AddRemoveKind::AddedOrRemoved,
                        effects,
                    },
                    agent,
                );
            }
            json!({"removed":ids.len()})
        }
        "effect_delete" => {
            confirm(a)?;
            let id = effect_id(&s, a)?;
            let effects = s.remove_effects(&[id]);
            record(
                &mut s,
                "Delete effect",
                UndoAction::EffectsRemoved {
                    kind: AddRemoveKind::AddedOrRemoved,
                    effects,
                },
                agent,
            );
            json!({})
        }
        "effect_timing" => {
            let id = effect_id(&s, a)?;
            let start = ms(a, "startMs")?;
            let span = ms(a, "durationMs")?;
            if span < 1.0 || start + span > s.length().total_ms() {
                return Err("Effect must fit within sequence".into());
            }
            let old = s.effect(id).unwrap();
            let times = vec![(id, old.node.start, old.node.time_span)];
            s.set_times(&[(id, TimeSpan::from_ms(start), TimeSpan::from_ms(span))]);
            record(
                &mut s,
                "Move/resize effect",
                UndoAction::TimesChanged {
                    kind: MoveKind::Moved,
                    times,
                },
                agent,
            );
            json!({})
        }
        "effect_parameters"=>{let effect=effect_id(&s,a)?;let entry=s.effect(effect).unwrap();let desc=entry.descriptor.ok_or("Unknown effect type")?;json!({"parameters":desc.params.iter().map(|p|{let mut o=json!({"name":p.name,"value":crate::studio_params::encode_of(p,&entry.node.params),"schema":crate::studio_params::param_schema(p)});if let Some(n)=crate::studio_params::note(desc.name,p.name){o["note"]=json!(n);}o}).collect::<Vec<_>>()})},
        "effect_set_parameter" => {
            let effect = effect_id(&s, a)?;
            let entry = s.effect(effect).unwrap();
            let descriptor = entry.descriptor.ok_or("Unknown effect descriptor")?;
            let (parameter, value) = parameter_value(descriptor, string(a, "parameter")?, &a["value"])?;
            let old = entry.node.params.clone();
            s.set_param(effect, parameter, value);
            record(
                &mut s,
                "Set effect parameter",
                UndoAction::ParamsChanged {
                    label: parameter.into(),
                    params: vec![(effect, old)],
                },
                agent,
            );
            seq_palette::warn(&s, json!({}), &[effect.0])
        }
        "sequence_length" => {
            let length=if a.get("length").is_some() {inspector::parse_length(string(a,"length")?).ok_or("length must be a time such as 2:46.500, 2:46 or 166.5 (seconds)")?} else {ms(a,"lengthMs")?};
            if length<25.0||s.effects().any(|e|e.end().total_ms()>length){return Err("Length must contain all effects and be at least 25ms".into())}
            let old=UndoAction::StudioSettings{label:"Sequence length".into(),length:s.length(),layers:s.document().layers.clone()};
            s.set_length(TimeSpan::from_ms(length));record(&mut s,"Sequence length",old,agent);json!({})
        }
        "sequence_layers" => json!(s.document().layers.layers.iter().map(|l|{let f=l.filter.clone().unwrap_or(vixen_core::layer::MixingFilter::HighestValue);
            json!({"id":l.id.to_string(),"name":l.name,"filter":crate::sequencer::layers::filter_type_name(&f),"filterType":layer_filters::name(&f),"settings":layer_filters::settings_json(&f),"isDefault":crate::sequencer::layers::is_default(l)})}).collect::<Vec<_>>()),
        "layer_create" | "layer_rename" | "layer_delete" | "layer_set_filter" => {
            let old=UndoAction::StudioSettings{label:"Edit layers".into(),length:s.length(),layers:s.document().layers.clone()};
            let layer=if name=="layer_create" {
                let name=string(a,"name")?;let filter=layer_filters::parse(a,None)?;let id=crate::sequencer::layers::add_layer(&mut s.document_mut().layers,filter);
                crate::sequencer::layers::rename_layer(&mut s.document_mut().layers,id,name);id
            }else{let id=uuid(a,"layerId")?;if name=="layer_set_filter" {
                let layer=s.document().layers.layers.iter().find(|l|l.id==id).ok_or("Layer not found")?;
                if crate::sequencer::layers::is_default(layer){return Err("The default layer always mixes by highest value; create a layer for this filter".into())}
                let filter=layer_filters::parse(a,layer.filter.as_ref())?;crate::sequencer::layers::set_layer_filter(&mut s.document_mut().layers,id,filter);
            }else if name=="layer_delete" {confirm(a)?;if !crate::sequencer::layers::remove_layer(&mut s.document_mut().layers,id){return Err("Layer cannot be removed".into())}}
            else if !crate::sequencer::layers::rename_layer(&mut s.document_mut().layers,id,string(a,"name")?){return Err("Layer cannot be renamed".into())}id};
            s.layers_changed();record(&mut s,"Edit layers",old,agent);json!({"layerId":layer.to_string()})
        }
        "effect_layer" => {
            let effect=effect_id(&s,a)?;let layer=uuid(a,"layerId")?;
            if !s.document().layers.layers.iter().any(|l|l.id==layer){return Err("Layer not found".into())}
            let old=s.layer_of(effect).ok_or("Effect layer not found")?;
            s.set_layer(&[effect],layer);record(&mut s,"Assign layer",UndoAction::LayersChanged{layers:vec![(effect,old)]},agent);json!({})
        }
        "effect_copy" => {
            let effect=effect_id(&s,a)?;let target=uuid(a,"targetId")?;let start=ms(a,"startMs")?;
            let node=s.effect(effect).unwrap().node.clone();let span=node.time_span;
            if start+span.total_ms()>s.length().total_ms(){return Err("Copied effect exceeds sequence length".into())}
            let target_name={let system=core.system.read();system.tree.find(&target).map(|n|system.tree.node(n).name.clone()).ok_or("Target not found")?};
            let id=s.add_copy(node,target,&target_name,TimeSpan::from_ms(start),span).ok_or("Effect could not be copied")?;
            record(&mut s,"Copy effect",UndoAction::EffectsAdded{kind:AddRemoveKind::Pasted,ids:vec![id]},agent);json!({"effectId":id.0})
        }
        "sequence_play"=>{
            if core.playback.hardware_allowed() && std::env::var("VIXEN_MUTE").is_ok_and(|v|v=="1"){return Err("Playback is disabled by VIXEN_MUTE".into())}
            if core.playback.hardware_allowed() {confirm(a)?;if !crate::studio_live::allowed(core){return Err("App is not muted: local agent-output permission and confirmation required for playback".into())}}
            let start=ms(a,"timeMs")?;let end=s.length();core.playback.play(&mut s,TimeSpan::from_ms(start),end,false);json!({"playing":true,"muted":!core.playback.hardware_allowed()})
        }
        "sequence_pause"=>{core.playback.pause_session(s.playback_id());json!({})}
        "sequence_stop"=>{core.playback.stop_session(s.playback_id());json!({})}
        "sequence_seek"=>{if core.playback.hardware_allowed(){confirm(a)?;if !crate::studio_live::allowed(core)||std::env::var("VIXEN_MUTE").is_ok_and(|v|v=="1"){return Err("Live seeking requires local output permission and no mute override".into())}}core.playback.seek_session(s.playback_id(),TimeSpan::from_ms(ms(a,"timeMs")?));json!({})}
        "sequence_marks" => collections_json(s.marks()),
        "sequence_overview" => {
            s.apply_finished_renders();
            inspector::overview(&s, &core.paths.media_dir())
        }
        "marks_visibility" => return inspector::set_visibility(&mut s, a, agent),
        "sequence_audio" => return audio::execute(core, &mut s, a, agent),
        "marks_collection_edit" | "marks_collection_delete" | "marks_import" => return marks_panel::execute(&mut s, name, a, agent),
        "sequence_row_height" => return crate::studio_row_height::execute(&mut s, a),
        "marks_create" => {
            let times = a["timesMs"]
                .as_array()
                .filter(|v| v.len() <= 10000)
                .ok_or("timesMs must be an array of at most 10000 times")?;
            let mut marks = Vec::new();
            for t in times {
                let value = t
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.0 && *n < s.length().total_ms())
                    .ok_or("Mark time is outside sequence")?;
                marks.push(Mark::new(TimeSpan::from_ms(value)));
            }
            if let Some(texts)=a.get("texts"){let texts=texts.as_array().ok_or("texts must be an array")?;if texts.len()!=marks.len(){return Err("texts must match timesMs length".into())}for (mark,text) in marks.iter_mut().zip(texts){mark.text=text.as_str().filter(|s|s.len()<=256).ok_or("Mark text must be <=256 bytes")?.into();}}
            let mut old = s.marks().to_vec();
            let mut collections = old.clone();
            let mut collection = MarkCollection::default();
            collection.collection_type=match a["collectionType"].as_str().unwrap_or("generic"){"generic"=>vixen_core::marks::MarkCollectionType::Generic,"phrase"=>vixen_core::marks::MarkCollectionType::Phrase,"word"=>vixen_core::marks::MarkCollectionType::Word,"phoneme"=>vixen_core::marks::MarkCollectionType::Phoneme,"state"=>vixen_core::marks::MarkCollectionType::State,_=>return Err("Invalid collectionType".into())};
            collection.name = string(a, "name")?.into();
            collection.marks = marks;
            collection.sort_marks();
            let id = collection.id;
            // Undo restores marks into collections it knows and never removes a collection, so it gets the new one empty.
            old.push(MarkCollection { marks: Vec::new(), ..collection.clone() });
            collections.push(collection);
            s.set_marks(collections);
            record(
                &mut s,
                "Add marks",
                UndoAction::MarksChanged {
                    label: "Add marks".into(),
                    marks: old,
                },
                agent,
            );
            json!({"collectionId":id.to_string()})
        }
        "sequence_undo" => json!({"steps":s.undo(1)}),
        "sequence_redo" => json!({"steps":s.redo(1)}),
        "sequence_render" => {
            // `execute` waits for it once the sequence gate is free: see `finish_render`.
            s.render_all_dirty();
            Value::Null
        }
        "sequence_save" => {
            confirm(a)?;
            let file = filename(a, "file")?;
            if !file.to_lowercase().ends_with(".tim") {
                return Err("Use .tim extension".into());
            }
            let folder = if a["scratch"] == true { SCRATCH_FOLDER } else { "Sequence" };
            let path = output(core, folder, &file)?;
            if let Some(label) = a.get("label") {
                builds::check_label(&path, label.as_str().unwrap_or_default())?;
            }
            if a["backup"] == false {
                // The same atomic write, without moving the old file to auto_backup or keeping an old-version copy.
                let document = s.begin_save();
                let written = vixen_io::sequence::sequence_to_document(&document)
                    .and_then(|text| vixen_io::file::write_atomic(&path, text.as_bytes()))
                    .map_err(|e| e.to_string());
                s.finish_save(Some(path.clone()), written.is_ok());
                written?;
                s.studio_builds.store(&path)?;
            } else {
                s.save(Some(&path)).map_err(|e| e.to_string())?;
            }
            // The document now has a file, so its ID is the file's; the previous ID keeps working while it stays open.
            let mut saved = json!({"path":path,"sequenceId":document_id(&s).to_string()});
            if let Some(label) = a.get("label") {
                saved["version"] = builds::keep_version(&path, label.as_str().unwrap_or_default(), s.effect_count(), s.length().total_ms())?;
            }
            saved
        }
        _ => return Err("Unknown sequence command".into()),
    };
    let read_only = tool["annotations"]["readOnlyHint"] == true;
    if !read_only {
        s.render_all_dirty();
    }
    let result = if matches!(name, "effect_add" | "effect_band") { unlit::warn(&s, seq_palette::warn(&s, result, &[])) } else { result };
    drop(s);

    Ok(result)
}
fn effect_id(s: &SequenceSession, a: &Value) -> Result<EffectId, String> {
    let id = EffectId(
        a["effectId"]
            .as_u64()
            .ok_or("effectId must be an integer")?,
    );
    s.effect(id).ok_or("Effect not found")?;
    Ok(id)
}

/// Decodes one parameter through the native descriptor and its editor's numeric bounds. Nothing is applied.
fn parameter_value(
    descriptor: &'static EffectDescriptor,
    parameter: &str,
    value: &Value,
) -> Result<(&'static str, ParamValue), String> {
    let param: &ParamDesc = descriptor
        .params
        .iter()
        .find(|p| p.name == parameter)
        .ok_or_else(|| format!("Unknown parameter {parameter}"))?;
    if matches!(param.editor, vixen_effects::framework::Editor::Path(_)) {
        return Err("File-path parameters require a future profile-media selector".into());
    }
    let decoded = crate::studio_params::decode_param(param, value)
        .map_err(|e| format!("{parameter}: {e}"))?;
    if let (Some(number), Some((min, max))) = (value.as_f64(), crate::studio_params::range(param)) {
        if number < min || number > max {
            return Err(format!("{parameter} must be within {min}..{max}"));
        }
    }
    Ok((param.name, decoded))
}
/// Decodes a `params` object of parameter name to value, as effect_parameters reports them.
fn parameter_values(
    descriptor: &'static EffectDescriptor,
    params: &Value,
) -> Result<Vec<(&'static str, ParamValue)>, String> {
    let object = params
        .as_object()
        .filter(|o| o.len() <= 256)
        .ok_or("params must be an object of parameter name to value (max 256)")?;
    let mut values = object
        .iter()
        .map(|(name, value)| parameter_value(descriptor, name, value))
        .collect::<Result<Vec<_>, _>>()?;
    // Morph's other setters trim, refill and rescale the shapes it has, so shapes given with them go last.
    values.sort_by_key(|(name, _)| match *name {
        "MorphPolygonData" => 1,
        "PolygonContainer" => 2,
        _ => 0,
    });
    Ok(values)
}
const TARGET_LIMIT: usize = 4096;
/// The targets of an add, with their names: targetId, targetIds, or targetSlice (a group's children picked by position).
fn targets(core: &AppCore, a: &Value) -> Result<Vec<(Uuid, String)>, String> {
    if ["targetId", "targetIds", "targetSlice", "targetRegion"].iter().filter(|k| a.get(**k).is_some()).count() != 1 {
        return Err("Give exactly one of targetId, targetIds, targetSlice or targetRegion".into());
    }
    let system = core.system.read();
    let tree = &system.tree;
    let named = |id: Uuid| tree.find(&id).map(|n| (id, tree.node(n).name.clone())).ok_or(format!("Target {id} not found"));
    if let Some(spec) = a.get("targetRegion") {
        let nodes = crate::studio_preview::geometry::region(&system, spec)?;
        if nodes.len() > TARGET_LIMIT {
            return Err(format!("targetRegion picks {} lights, more than {TARGET_LIMIT} targets: narrow it, or use effect_band for a height range", nodes.len()));
        }
        return Ok(nodes.into_iter().map(|n| (tree.node(n).id, tree.node(n).name.clone())).collect());
    }
    if a.get("targetId").is_some() {
        return Ok(vec![named(uuid(a, "targetId")?)?]);
    }
    if let Some(list) = a.get("targetIds") {
        let list = list
            .as_array()
            .filter(|l| (1..=TARGET_LIMIT).contains(&l.len()))
            .ok_or(format!("targetIds must list 1..{TARGET_LIMIT} target UUIDs"))?;
        let mut seen = std::collections::HashSet::new();
        return list
            .iter()
            .map(|v| {
                let id = v.as_str().and_then(|s| Uuid::parse_str(s).ok()).ok_or("targetIds must be UUIDs")?;
                if !seen.insert(id) {
                    return Err(format!("Target {id} is listed twice"));
                }
                named(id)
            })
            .collect();
    }
    let slice = &a["targetSlice"];
    let fields = slice.as_object().ok_or("targetSlice must be an object: {groupId, strings?:[from,to], every?, offset?}")?;
    if let Some(extra) = fields.keys().find(|k| !["groupId", "strings", "every", "offset"].contains(&k.as_str())) {
        return Err(format!("{extra} does not apply to targetSlice"));
    }
    let group = tree.find(&uuid(slice, "groupId")?).ok_or("targetSlice group not found")?;
    let children = &tree.node(group).children;
    if children.is_empty() {
        return Err("targetSlice group has no children to pick from".into());
    }
    let count = children.len() as u64;
    let (from, to) = match slice.get("strings") {
        None => (1, count),
        Some(range) => match range.as_array().map(|r| r.iter().map(Value::as_u64).collect::<Vec<_>>()).as_deref() {
            Some([Some(from), Some(to)]) if 1 <= *from && from <= to && *to <= count => (*from, *to),
            _ => return Err(format!("targetSlice strings must be [from, to], counting the group's children from 1 (it has {count})")),
        },
    };
    let every = slice.get("every").map_or(Some(1), Value::as_u64).filter(|n| *n >= 1).ok_or("targetSlice every must be a whole number of at least 1")?;
    let offset = slice.get("offset").map_or(Some(0), Value::as_u64).filter(|n| *n < every).ok_or("targetSlice offset must be a whole number below every")?;
    let picked: Vec<(Uuid, String)> = (from - 1 + offset..to)
        .step_by(every as usize)
        .map(|i| {
            let child = tree.node(children[i as usize]);
            (child.id, child.name.clone())
        })
        .collect();
    if picked.is_empty() {
        return Err("targetSlice picks no children".into());
    }
    Ok(picked)
}
/// A validated effect_add, ready to apply without failing.
#[derive(Clone)]
struct NewEffect {
    type_id: Uuid,
    target: Uuid,
    target_name: String,
    start: TimeSpan,
    duration: TimeSpan,
    params: Vec<(&'static str, ParamValue)>,
    layer: Option<Uuid>,
    /// A level parameter to scale by this factor after params are set (effects_on_marks levelFromStrength).
    level: Option<(&'static str, f64)>,
}
/// One planned effect per target, each with the same type, time, parameters and layer.
fn plan_add(core: &AppCore, s: &SequenceSession, a: &Value) -> Result<Vec<NewEffect>, String> {
    let targets = targets(core, a)?;
    let type_id = uuid(a, "typeId")?;
    let start = ms(a, "startMs")?;
    let mut duration = ms(a, "durationMs")?;
    // An effect ending within a millisecond past the end (a section's end is the sequence length, give or take float
    // rounding) is trimmed to the end rather than refused (B73).
    let length = s.length().total_ms();
    if start + duration > length && start + duration <= length + 1.0 {
        duration = length - start;
    }
    if duration < 1.0 || start + duration > length {
        return Err("Effect must fit within sequence and have positive duration".into());
    }
    let descriptor = vixen_effect_registry::by_type_id(&type_id).ok_or("Effect type not found")?;
    let params = match a.get("params") {
        Some(params) => parameter_values(descriptor, params)?,
        None => Vec::new(),
    };
    let layer = match a.get("layerId") {
        Some(_) => {
            let layer = uuid(a, "layerId")?;
            if !s.document().layers.layers.iter().any(|l| l.id == layer) {
                return Err("Layer not found".into());
            }
            Some(layer)
        }
        None => None,
    };
    Ok(targets
        .into_iter()
        .map(|(target, target_name)| NewEffect {
            type_id,
            target,
            target_name,
            start: TimeSpan::from_ms(start),
            duration: TimeSpan::from_ms(duration),
            params: params.clone(),
            layer,
            level: None,
        })
        .collect())
}
const BAND_FIELDS: &[&str] = &["fromPct", "toPct", "color", "level", "featherPct", "featherLights", "exclusive"];
/// Wipe parameters that hold a still horizontal band from `from` to `to` percent of the targets' height, counted from the
/// bottom: Vertical, Movement mode, a flat MovementCurve and a pulse as wide as the band. A band lights the rows above
/// `from` up to `to`, plus the lowest light when `from` is 0. The whole height needs two Wipes, its lower and upper half:
/// one Wipe's pulse is at most the height, one row short of reaching both the lowest and the highest light.
pub(super) fn band_params(from: f64, to: f64, color: &str, level: f64) -> Vec<Value> {
    feathered_band_params(from, to, 0.0, color, level)
}
/// band_params with soft edges (B76): each edge inside the targets fades over `feather` percent of the height, centred
/// on the edge, so the band is full from `from + feather/2` to `to - feather/2` and dark below `from - feather/2` and
/// above `to + feather/2`; two feathered bands that meet cross-fade. An edge at 0 or 100 has no fade, so the ends of
/// the prop stay lit (#63). The fade is the Wipe's level Curve across its pulse.
pub(super) fn feathered_band_params(from: f64, to: f64, feather: f64, color: &str, level: f64) -> Vec<Value> {
    band_wipes(from, to, if from <= 0.0 { 0.0 } else { feather }, if to >= 100.0 { 0.0 } else { feather }, color, level)
}
fn band_wipes(from: f64, to: f64, below: f64, above: f64, color: &str, level: f64) -> Vec<Value> {
    let reach_low = if from <= 0.0 { 0.0 } else { from - below / 2.0 };
    let reach_high = if to >= 100.0 { 100.0 } else { to + above / 2.0 };
    if reach_high - reach_low >= 100.0 {
        // Wider than one pulse can reach: two Wipes, split in the middle with no fade at the seam.
        let mid = (from + to) / 2.0;
        return [band_wipes(from, mid, below, 0.0, color, level), band_wipes(mid, to, 0.0, above, color, level)].concat();
    }
    // A band touching an end stretches its pulse to the whole height past that end, where there are no lights, so
    // rounding the edge to a preview row can't leave the lowest light or the top row dark.
    let (low, high) = if from <= 0.0 {
        (reach_high - 100.0, reach_high)
    } else if to >= 100.0 {
        (reach_low, reach_low + 100.0)
    } else {
        (reach_low, reach_high)
    };
    let width = high - low;
    // Movement mode spreads the curve over the height plus one band width, and lights the band below that point.
    let position = 100.0 * high / (100.0 + width);
    // The pulse's level Curve runs from its bottom (0) to its top (100).
    let x = |height: f64| (100.0 * (height - low) / width).clamp(0.0, 100.0);
    let mut curve = Vec::new();
    if below > 0.0 {
        curve.extend([(x(from - below / 2.0), 0.0), (x(from + below / 2.0), level)]);
    } else {
        curve.push((0.0, level));
    }
    if above > 0.0 {
        curve.extend([(x(to - above / 2.0), level), (x(to + above / 2.0), 0.0)]);
    } else {
        curve.push((100.0, level));
    }
    curve.dedup_by(|b, a| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9);
    vec![json!({
        "Direction": "Vertical",
        "WipeMovement": "Movement",
        "TargetNodeHandling": "Group",
        "MovementCurve": [[0, position], [100, position]],
        "PulsePercent": width,
        "ColorGradient": [color],
        "Curve": curve.iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>(),
    })]
}
/// The leaves of `target` a band from `from` to `to` lights, as Wipe places them: lights with a Location whose X is above
/// 0, measured on their own height (y grows downward). Rows above `from` up to `to`, and the lowest row when `from` is 0.
fn band_leaves(tree: &vixen_core::ElementTree, target: Uuid, from: f64, to: f64) -> Vec<vixen_core::element::NodeId> {
    let Some(node) = tree.find(&target) else { return Vec::new() };
    let located = located_leaves(tree, node);
    let (Some(min), Some(max)) = (located.iter().map(|l| l.1).min(), located.iter().map(|l| l.1).max()) else { return Vec::new() };
    located
        .into_iter()
        .filter(|(_, y)| {
            let h = if max == min { 0.0 } else { f64::from(max - y) / f64::from(max - min) * 100.0 };
            (h > from + 1e-6 || (from <= 1e-6 && h <= 1e-6)) && h <= to + 1e-6
        })
        .map(|l| l.0)
        .collect()
}
fn located_leaves(tree: &vixen_core::ElementTree, node: vixen_core::element::NodeId) -> Vec<(vixen_core::element::NodeId, i32)> {
    use vixen_core::element::{property_ids, PropertyData};
    let mut seen = std::collections::HashSet::new();
    tree.leaves(node)
        .into_iter()
        .filter_map(|leaf| match tree.property(leaf, &property_ids::LOCATION).map(|p| &p.data) {
            Some(PropertyData::Location { x, y, .. }) if *x > 0 && seen.insert(leaf) => Some((leaf, *y)),
            _ => None,
        })
        .collect()
}
/// The height range (from, to) an existing still band Wipe lights at half its level or more, as band_wipes wrote it;
/// None for any other effect.
fn band_range(e: &crate::sequence::EffectEntry) -> Option<(f64, f64)> {
    if e.descriptor.map(|d| d.name) != Some("Wipe") {
        return None;
    }
    wipe_band_range(&e.node.params)
}
fn wipe_band_range(p: &vixen_effects::framework::Params) -> Option<(f64, f64)> {
    use vixen_effects::framework::ParamValue as P;
    let named = |n: &str, want: &str| matches!(p.get(n), P::Enum(v) if v == want);
    if !named("Direction", "Vertical") || !named("WipeMovement", "Movement") {
        return None;
    }
    let (P::Curve(movement), P::Curve(curve)) = (p.get("MovementCurve"), p.get("Curve")) else { return None };
    let position = movement.points.first()?.1;
    if movement.points.iter().any(|q| (q.1 - position).abs() > 1e-9) {
        return None;
    }
    let width = match p.get("PulsePercent") {
        P::Double(w) | P::Percentage(w) => *w,
        P::Int(w) => f64::from(*w),
        _ => return None,
    };
    let high = position * (100.0 + width) / 100.0;
    let peak = (0..=200).map(|i| curve.get_value(f64::from(i) / 2.0)).fold(0.0, f64::max);
    let lit: Vec<f64> = (0..=200).map(|i| f64::from(i) / 2.0).filter(|x| peak > 0.0 && curve.get_value(*x) >= peak / 2.0 - 1e-9).collect();
    let (first, last) = (*lit.first()?, *lit.last()?);
    let low = high - width;
    Some((low + first * width / 100.0, low + last * width / 100.0))
}
/// effect_band exclusive:true: before the band goes in, every existing effect that lights any of the band's lights during
/// its time is cut out of that time: shortened, split around it (the later part a copy), or removed when it lies wholly
/// inside. Returns the undo actions, in the order they were applied, and how many effects were cut.
fn cut_for_band(core: &AppCore, s: &mut SequenceSession, planned: &[NewEffect], from: f64, to: f64) -> (Vec<UndoAction>, usize) {
    let Some(first) = planned.first() else { return (Vec::new(), 0) };
    let (start, end) = (first.start, first.start + first.duration);
    let tree = core.system.read().tree.clone();
    let lit: std::collections::HashSet<_> = planned.iter().flat_map(|n| band_leaves(&tree, n.target, from, to)).collect();
    let mut cuts = Vec::new();
    for e in s.effects() {
        let (s0, e0) = (e.node.start, e.node.start + e.node.time_span);
        if s0 >= end || e0 <= start {
            continue;
        }
        let range = band_range(e);
        let hits = e.node.targets.iter().any(|(id, _)| match range {
            Some((f, t)) => band_leaves(&tree, *id, f, t).iter().any(|l| lit.contains(l)),
            None => tree.find(id).is_some_and(|n| tree.leaves(n).iter().any(|l| lit.contains(l))),
        });
        if hits {
            cuts.push((e.id, s0, e0, e.node.targets.first().cloned()));
        }
    }
    let mut actions = Vec::new();
    let (mut times, mut old_times, mut copies, mut removed) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (id, s0, e0, target) in &cuts {
        if *s0 >= start && *e0 <= end {
            removed.push(*id);
            continue;
        }
        if *s0 < start && *e0 > end {
            if let Some((target, name)) = target {
                let node = s.effect(*id).unwrap().node.clone();
                let layer = s.layer_of(*id);
                if let Some(copy) = s.add_copy(node, *target, name, end, *e0 - end) {
                    if let Some(layer) = layer {
                        s.set_layer(&[copy], layer);
                    }
                    copies.push(copy);
                }
            }
        }
        let (new_start, new_end) = if *s0 < start { (*s0, start) } else { (end, *e0) };
        old_times.push((*id, *s0, *e0 - *s0));
        times.push((*id, new_start, new_end - new_start));
    }
    if !copies.is_empty() {
        actions.push(UndoAction::EffectsAdded { kind: AddRemoveKind::AddedOrRemoved, ids: copies });
    }
    if !times.is_empty() {
        s.set_times(&times);
        actions.push(UndoAction::TimesChanged { kind: MoveKind::Moved, times: old_times });
    }
    if !removed.is_empty() {
        let effects = s.remove_effects(&removed);
        actions.push(UndoAction::EffectsRemoved { kind: AddRemoveKind::AddedOrRemoved, effects });
    }
    (actions, cuts.len())
}
/// effect_band and the batch band op: a native Wipe set up as a still band, so the show stays readable everywhere.
fn plan_band(core: &AppCore, s: &SequenceSession, a: &Value) -> Result<Vec<NewEffect>, String> {
    let pct = |k: &str, default: Option<f64>| {
        a.get(k).map_or(default, Value::as_f64).filter(|n| (0.0..=100.0).contains(n)).ok_or(format!("{k} must be a percentage in 0..100"))
    };
    if a.get("targetRegion").is_some_and(|r| r.get("heightPct").is_some() || r.get("yPct").is_some()) {
        return Err("A band sets its own height with fromPct and toPct: give targetRegion angleDeg or xPct only".into());
    }
    let (from, to) = (pct("fromPct", None)?, pct("toPct", None)?);
    if to - from < 1.0 {
        return Err("toPct must be at least 1 above fromPct".into());
    }
    let level = pct("level", Some(100.0))?;
    let color = a.get("color").map_or(Some("#ffffff"), Value::as_str).ok_or("color must be #RRGGBB")?;
    let wipe = vixen_effect_registry::all().iter().find(|d| d.name == "Wipe").ok_or("Wipe effect not available")?;
    if a.get("exclusive").is_some_and(|v| !v.is_boolean()) {
        return Err("exclusive must be true or false".into());
    }
    let lights = match (a.get("featherPct"), a.get("featherLights")) {
        (Some(_), Some(_)) => return Err("Give featherPct or featherLights, not both".into()),
        (None, Some(n)) => Some(n.as_u64().filter(|n| (1..=1000).contains(n)).ok_or("featherLights must be a whole number of rows, 1..1000")?),
        _ => None,
    };
    let feather_pct = pct("featherPct", Some(0.0))?;
    let mut add = a.as_object().cloned().unwrap_or_default();
    add.retain(|k, _| !BAND_FIELDS.contains(&k.as_str()) && k != "op");
    add.insert("typeId".into(), json!(wipe.type_id.to_string()));
    let mut planned = Vec::new();
    // featherLights is rows of each target's own lights, so every target gets its own fade; featherPct is shared.
    let per_target: Vec<Option<(Uuid, String)>> = if lights.is_some() { targets(core, a)?.into_iter().map(Some).collect() } else { vec![None] };
    for target in per_target {
        let feather = match (lights, &target) {
            (Some(n), Some((id, name))) => {
                let system = core.system.read();
                let node = system.tree.find(id).ok_or(format!("Target {id} not found"))?;
                let mut rows: Vec<i32> = located_leaves(&system.tree, node).into_iter().map(|l| l.1).collect();
                rows.sort_unstable();
                rows.dedup();
                if rows.len() < 2 {
                    return Err(format!("featherLights counts rows of lights, and {name} has fewer than two rows with Vixen's Location property; use featherPct or give it locations with element_location"));
                }
                n as f64 * 100.0 / (rows.len() - 1) as f64
            }
            _ => feather_pct,
        };
        if feather > to - from + 1e-9 {
            return Err(format!("The feather ({feather:.1}% of the height) must be at most the band's width (toPct - fromPct, {:.1})", to - from));
        }
        if let Some((id, _)) = &target {
            for k in ["targetIds", "targetSlice", "targetRegion"] {
                add.remove(k);
            }
            add.insert("targetId".into(), json!(id.to_string()));
        }
        for params in feathered_band_params(from, to, feather, color, level) {
            add.insert("params".into(), params);
            planned.extend(plan_add(core, s, &Value::Object(add.clone()))?);
        }
    }
    Ok(planned)
}
/// Adds a planned effect with its parameters and layer, with no undo record. The added effect's undo keeps both.
fn apply_add(s: &mut SequenceSession, new: NewEffect) -> EffectId {
    let id = s
        .add_new_effect(new.type_id, new.target, &new.target_name, new.start, new.duration)
        .expect("type checked by plan_add");
    for (name, value) in new.params {
        s.set_param(id, name, value);
    }
    if let Some((name, factor)) = new.level {
        let scaled = mark_effects::scale_level(s.effect(id).unwrap().node.params.get(name), factor);
        s.set_param(id, name, scaled);
    }
    if let Some(layer) = new.layer {
        s.set_layer(&[id], layer);
    }
    id
}
const BATCH_LIMIT: usize = 100_000;
const OPS_FILE_LIMIT: u64 = 64 * 1024 * 1024;
/// Reads batch ops from a JSON file inside the profile: a bare array, or an object with an `ops` array.
fn ops_file(core: &AppCore, relative: &str) -> Result<Vec<Value>, String> {
    use std::path::{Component, Path};
    let rel = Path::new(relative);
    if relative.len() > 1024
        || !relative.to_lowercase().ends_with(".json")
        || !rel.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err("opsFile must be a .json path relative to the profile folder, without .. or a leading /".into());
    }
    let root = core.paths.root().canonicalize().map_err(|e| e.to_string())?;
    let mut path = root.clone();
    for component in rel.components() {
        path.push(component);
        let meta = std::fs::symlink_metadata(&path).map_err(|_| "opsFile not found in the profile folder")?;
        if meta.file_type().is_symlink() {
            return Err("opsFile must not be or pass through a symlink".into());
        }
    }
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > OPS_FILE_LIMIT {
        return Err("opsFile must be an ordinary file of at most 64 MiB".into());
    }
    let text = std::fs::read(&path).map_err(|e| e.to_string())?;
    let value: Value = serde_json::from_slice(&text).map_err(|e| format!("opsFile is not valid JSON: {e}"))?;
    match value {
        Value::Array(ops) => Ok(ops),
        Value::Object(mut object) => match object.remove("ops") {
            Some(Value::Array(ops)) => Ok(ops),
            _ => Err("opsFile must hold an array of ops, or an object with an ops array".into()),
        },
        _ => Err("opsFile must hold an array of ops, or an object with an ops array".into()),
    }
}
fn op_schema() -> Value {
    let string = json!({"type":"string","minLength":1,"maxLength":256});
    let number = json!({"type":"number","minimum":0,"maximum":3600000});
    let percent = json!({"type":"number","minimum":0,"maximum":100});
    json!({"type":"object","properties":{"op":{"type":"string","enum":["add","band","delete","timing","params"]},"typeId":string,"targetId":string,"targetIds":target_ids_schema(),"targetSlice":target_slice_schema(),"targetRegion":target_region_schema(),"startMs":number,"durationMs":number,"params":{"type":"object"},"layerId":string,"effectId":{"type":"integer","minimum":0},"fromPct":percent,"toPct":percent,"color":string,"level":percent,"featherPct":percent,"featherLights":{"type":"integer","minimum":1,"maximum":1000}},"required":["op"],"additionalProperties":false})
}
fn target_ids_schema() -> Value {
    json!({"type":"array","items":{"type":"string","minLength":1,"maxLength":256},"minItems":1,"maxItems":TARGET_LIMIT})
}
fn target_region_schema() -> Value {
    crate::studio_preview::geometry::region_schema()
}
fn target_slice_schema() -> Value {
    let whole = json!({"type":"integer","minimum":0});
    json!({"type":"object","properties":{"groupId":{"type":"string","minLength":1,"maxLength":256},"strings":{"type":"array","items":whole,"minItems":2,"maxItems":2},"every":whole,"offset":whole},"required":["groupId"],"additionalProperties":false})
}
enum BatchOp {
    Add(Vec<NewEffect>),
    Delete(EffectId),
    Timing(EffectId, TimeSpan, TimeSpan),
    Params(EffectId, Vec<(&'static str, ParamValue)>),
}
/// Validates every op before changing anything, applies them in order as one undo step, and renders once at the end.
fn effects_batch(core: &AppCore, s: &mut SequenceSession, a: &Value, agent: bool) -> Result<Value, String> {
    let file;
    let ops: &[Value] = match (a.get("ops"), a.get("opsFile")) {
        (Some(ops), None) => ops.as_array().unwrap(),
        (None, Some(path)) => {
            file = ops_file(core, path.as_str().unwrap_or_default())?;
            &file
        }
        _ => return Err("Give exactly one of ops or opsFile".into()),
    };
    if ops.is_empty() || ops.len() > BATCH_LIMIT {
        return Err(format!("A batch needs 1..{BATCH_LIMIT} ops"));
    }
    builds::check_batch(a)?;
    let schema = op_schema();
    let mut deleted = std::collections::HashSet::new();
    let mut planned = Vec::with_capacity(ops.len());
    let mut adds = 0usize;
    for (index, op) in ops.iter().enumerate() {
        let step = (|| -> Result<BatchOp, String> {
            crate::studio_schema::arguments(&schema, op)?;
            let kind = op["op"].as_str().unwrap();
            let allowed: &[&str] = match kind {
                "add" => &["op", "typeId", "targetId", "targetIds", "targetSlice", "targetRegion", "startMs", "durationMs", "params", "layerId"],
                "band" => &["op", "targetId", "targetIds", "targetSlice", "targetRegion", "startMs", "durationMs", "layerId", "fromPct", "toPct", "color", "level", "featherPct", "featherLights"],
                "delete" => &["op", "effectId"],
                "timing" => &["op", "effectId", "startMs", "durationMs"],
                _ => &["op", "effectId", "params"],
            };
            if let Some(extra) = op.as_object().unwrap().keys().find(|k| !allowed.contains(&k.as_str())) {
                return Err(format!("{extra} does not apply to a {kind} op"));
            }
            if kind == "add" {
                return Ok(BatchOp::Add(plan_add(core, s, op)?));
            }
            if kind == "band" {
                return Ok(BatchOp::Add(plan_band(core, s, op)?));
            }
            let id = effect_id(s, op)?;
            if deleted.contains(&id) {
                return Err("Effect was deleted earlier in this batch".into());
            }
            Ok(match kind {
                "delete" => {
                    confirm(a).map_err(|_| "Batches that delete effects require confirm:true".to_string())?;
                    deleted.insert(id);
                    BatchOp::Delete(id)
                }
                "timing" => {
                    let start = ms(op, "startMs")?;
                    let span = ms(op, "durationMs")?;
                    if span < 1.0 || start + span > s.length().total_ms() {
                        return Err("Effect must fit within sequence and have positive duration".into());
                    }
                    BatchOp::Timing(id, TimeSpan::from_ms(start), TimeSpan::from_ms(span))
                }
                _ => {
                    let descriptor = s.effect(id).unwrap().descriptor.ok_or("Unknown effect descriptor")?;
                    BatchOp::Params(id, parameter_values(descriptor, op.get("params").ok_or("params is required")?)?)
                }
            })
        })()
        .map_err(|e| format!("ops[{index}]: {e}"))?;
        if let BatchOp::Add(new) = &step {
            adds += new.len();
            if adds > BATCH_LIMIT {
                return Err(format!("ops[{index}]: a batch adds at most {BATCH_LIMIT} effects, counting one per target"));
            }
        }
        planned.push(step);
    }
    // Runs of adds and of deletes become one undo action each, so undo and redo stay one pass over the schedule.
    let mut actions = Vec::new();
    let (mut added, mut adding, mut deleting) = (Vec::new(), Vec::new(), Vec::new());
    let (mut removed, mut changed) = (0usize, 0usize);
    for op in planned {
        if !matches!(op, BatchOp::Add(_)) && !adding.is_empty() {
            actions.push(UndoAction::EffectsAdded { kind: AddRemoveKind::AddedOrRemoved, ids: std::mem::take(&mut adding) });
        }
        if !matches!(op, BatchOp::Delete(_)) && !deleting.is_empty() {
            let effects = s.remove_effects(&std::mem::take(&mut deleting));
            actions.push(UndoAction::EffectsRemoved { kind: AddRemoveKind::AddedOrRemoved, effects });
        }
        match op {
            BatchOp::Add(planned) => {
                for new in planned {
                    let id = apply_add(s, new);
                    added.push(id.0);
                    adding.push(id);
                }
            }
            BatchOp::Delete(id) => {
                deleting.push(id);
                removed += 1;
            }
            BatchOp::Timing(id, start, span) => {
                let old = s.effect(id).unwrap();
                let times = vec![(id, old.node.start, old.node.time_span)];
                s.set_times(&[(id, start, span)]);
                actions.push(UndoAction::TimesChanged { kind: MoveKind::Moved, times });
                changed += 1;
            }
            BatchOp::Params(id, values) => {
                let old = s.effect(id).unwrap().node.params.clone();
                for (name, value) in values {
                    s.set_param(id, name, value);
                }
                actions.push(UndoAction::ParamsChanged { label: "Batch parameters".into(), params: vec![(id, old)] });
                changed += 1;
            }
        }
    }
    if !adding.is_empty() {
        actions.push(UndoAction::EffectsAdded { kind: AddRemoveKind::AddedOrRemoved, ids: adding });
    }
    if !deleting.is_empty() {
        let effects = s.remove_effects(&deleting);
        actions.push(UndoAction::EffectsRemoved { kind: AddRemoveKind::AddedOrRemoved, effects });
    }
    let added_ids: Vec<EffectId> = added.iter().map(|id| EffectId(*id)).collect();
    if let Some(tags) = builds::tag_batch(s, a, &added_ids)? {
        actions.push(tags);
    }
    let batch = UndoAction::Group {
        label: format!("Batch edit{}", if agent { " (Agent)" } else { "" }),
        actions,
    };
    if agent {
        s.studio_agent_flash.note(&batch);
    }
    s.record_undo(batch);
    s.render_all_dirty();
    // `changed` repeats `edited` for callers written before `added`/`edited` existed.
    Ok(json!({"effectIds":added,"added":added.len(),"removed":removed,"edited":changed,"changed":changed,"effects":s.effect_count()}))
}
/// Drops this Studio session's hold on a document. An agent-made or agent-opened document that nothing else holds is closed;
/// one the app still has open in a window stays open there.
fn close(core: &AppCore, shared: Arc<Mutex<SequenceSession>>, a: &Value) -> Result<Value, String> {
    let session_id = shared.lock().playback_id();
    if core.studio_display.has_output(session_id) {
        return Err("A preview, analysis or export of this sequence is still running; try again when it finishes".into());
    }
    let mut owned = core.studio_display.owned_sequences.lock();
    let held = owned.get(&session_id).is_some_and(|o| Arc::ptr_eq(o, &shared));
    // Holders besides this call and the owned map: app windows.
    let others = Arc::strong_count(&shared) - 1 - usize::from(held);
    if others == 0 {
        if shared.lock().is_modified() && a["confirm"] != true {
            return Err("Unsaved changes would be lost: sequence_save first, or pass confirm:true to discard them".into());
        }
        core.playback.close_session(session_id);
    }
    if held {
        owned.remove(&session_id);
    }
    drop(owned);
    drop(shared);
    Ok(json!({"closed":others == 0,"openInApp":others > 0}))
}

/// Refuses a video filename whose extension doesn't suit its codec.
pub(crate) fn video_name(a: &Value, file: &str) -> Result<(), String> {
    let lower = file.to_lowercase();
    if a["codec"] == "prores" && !lower.ends_with(".mov") {
        return Err("Use .mov extension for codec prores".into());
    }
    if !(lower.ends_with(".mp4") || lower.ends_with(".mov")) {
        return Err("Use .mp4 or .mov extension".into());
    }
    Ok(())
}

/// preview_video and preview_sheet: many frames from one rendered schedule, without holding the sequence lock while painting.
fn preview_range(core: &AppCore, shared: &Arc<Mutex<SequenceSession>>, name: &str, a: &Value) -> Result<Value, String> {
    confirm(a)?;
    let video = name == "preview_video";
    let file = filename(a, "file")?;
    if video {
        video_name(a, &file)?;
    } else if !file.to_lowercase().ends_with(".png") {
        return Err("Use .png extension".into());
    }
    let path = output(core, "Export", &file)?;
    let (length, audio) = {
        let s = shared.lock();
        let audio = crate::export::audio_file_name(s.document(), &core.paths);
        (s.length().total_ms(), (!audio.is_empty()).then(|| PathBuf::from(audio)).filter(|p| p.is_file()))
    };
    let start = if a.get("startMs").is_some() { ms(a, "startMs")? } else { 0.0 };
    let end = if a.get("endMs").is_some() { ms(a, "endMs")?.min(length) } else { length };
    if start >= end {
        return Err(format!("startMs must be before endMs and inside the sequence (0..{length})"));
    }
    let fps = a.get("fps").map_or(Some(if video { 25.0 } else { 2.0 }), Value::as_f64).ok_or("fps must be a number")?;
    let range = crate::studio_preview::Range {
        preview_id: uuid(a, "previewId")?,
        start_ms: start,
        end_ms: end,
        fps,
        glow: a["glow"] == true,
    };
    if video {
        if fps.fract() != 0.0 || !(1.0..=60.0).contains(&fps) {
            return Err("fps must be a whole number in 1..60".into());
        }
        if end - start > 900_000.0 {
            return Err("A preview video is limited to 15 minutes".into());
        }
        let options = video_options(core, a)?;
        let audio = if a["withAudio"] == false { None } else { audio };
        crate::studio_preview::video(core, shared, &range, &options, audio.as_deref(), &path)
    } else {
        if !(0.1..=30.0).contains(&fps) {
            return Err("fps must be in 0.1..30".into());
        }
        let whole = |k: &str, default: u32, range: std::ops::RangeInclusive<u32>| {
            a.get(k).map_or(Some(default), |v| v.as_u64().and_then(|n| u32::try_from(n).ok())).filter(|n| range.contains(n)).ok_or(format!("{k} must be a whole number in {}..{}", range.start(), range.end()))
        };
        if a.get("room").is_some() {
            if let Some(k) = ["byBar", "framesPerBar", "barOffsetMs", "cols", "fps", "tileWidth", "glow"].into_iter().find(|k| a.get(k).is_some()) {
                return Err(format!("{k} doesn't apply to a room timeline"));
            }
            let (lamps, prop) = room_elements(core, a)?;
            let row_ms = a.get("rowMs").map_or(Some(10_000.0), Value::as_f64).filter(|v| (1000.0..=60_000.0).contains(v)).ok_or("rowMs must be a number in 1000..60000")?;
            return crate::studio_preview::room_sheet(core, shared, &range, &lamps, prop.as_ref(), row_ms, &path);
        }
        if a.get("rowMs").is_some() {
            return Err("rowMs needs room".into());
        }
        if a["byBar"] == true {
            if a.get("cols").is_some() || a.get("fps").is_some() {
                return Err("byBar draws one row per bar: give framesPerBar, not cols or fps".into());
            }
            return bar_sheet(core, shared, &range, a, whole("tileWidth", 96, 64..=640)?, &path);
        }
        if a.get("framesPerBar").is_some() || a.get("barOffsetMs").is_some() {
            return Err("framesPerBar and barOffsetMs need byBar:true".into());
        }
        crate::studio_preview::sheet(core, shared, &range, whole("cols", 8, 1..=30)?, whole("tileWidth", 160, 64..=640)?, &path)
    }
}

/// The song's bars with at least half of them in start..end, moved by barOffsetMs.
fn bars_in(core: &AppCore, shared: &Arc<Mutex<SequenceSession>>, a: &Value, start: f64, end: f64) -> Result<(Vec<crate::studio_preview::bar_report::SongBar>, f64), String> {
    let offset = a.get("barOffsetMs").map_or(Some(0.0), Value::as_f64).filter(|v| (-2000.0..=2000.0).contains(v)).ok_or("barOffsetMs must be a number in -2000..2000")?;
    let bars = {
        let _turn = turn(&core.studio_display.analysis_gate)?;
        rhythm::song_bars(core, shared, offset)?
    };
    let bars: Vec<_> = bars.into_iter().filter(|b| b.start + b.length / 2.0 >= start && b.start + b.length / 2.0 <= end).collect();
    if bars.is_empty() {
        return Err("No bar of the song lies between startMs and endMs".into());
    }
    Ok((bars, offset))
}

/// preview_sheet byBar: one row per bar of the song, framesPerBar frames each (#78). Each frame is a quarter of its step
/// in, so an effect that starts on the step is already showing.
fn bar_sheet(core: &AppCore, shared: &Arc<Mutex<SequenceSession>>, range: &crate::studio_preview::Range, a: &Value, tile_width: u32, path: &Path) -> Result<Value, String> {
    let frames = a.get("framesPerBar").map_or(Some(16), Value::as_u64).filter(|n| (2..=32).contains(n)).ok_or("framesPerBar must be a whole number in 2..32")? as usize;
    let (bars, _) = bars_in(core, shared, a, range.start_ms, range.end_ms)?;
    let rows: Vec<crate::studio_preview::SheetRow> = bars
        .iter()
        .map(|b| crate::studio_preview::SheetRow {
            title: match b.section.as_str().filter(|s| !s.is_empty()) {
                Some(section) => format!("Bar {} {section}", b.number),
                None => format!("Bar {}", b.number),
            },
            start_ms: b.start,
            end_ms: b.start + b.length,
            times: (0..frames).map(|k| (b.start + b.length * (k as f64 + 0.25) / frames as f64).max(0.0)).collect(),
        })
        .collect();
    let mut out = crate::studio_preview::section_sheet(core, shared, range.preview_id, range.glow, &rows, tile_width, path)?;
    let mut listed = out.as_object_mut().and_then(|o| o.remove("sections")).unwrap_or_default();
    for (row, bar) in listed.as_array_mut().into_iter().flatten().zip(&bars) {
        row["bar"] = json!(bar.number);
    }
    out["bars"] = listed;
    out["renderer"] = json!("CPU inspection frames using real scene/schedule, one row per bar, top to bottom");
    Ok(out)
}

/// preview_section_sheet: evenly spaced key moments of every section (or the named ones), one row each, in one PNG (B98).
fn section_sheet(core: &AppCore, shared: &Arc<Mutex<SequenceSession>>, a: &Value) -> Result<Value, String> {
    confirm(a)?;
    let file = filename(a, "file")?;
    if !file.to_lowercase().ends_with(".png") {
        return Err("Use .png extension".into());
    }
    let path = output(core, "Export", &file)?;
    let whole = |k: &str, default: u32, range: std::ops::RangeInclusive<u32>| {
        a.get(k).map_or(Some(default), |v| v.as_u64().and_then(|n| u32::try_from(n).ok())).filter(|n| range.contains(n)).ok_or(format!("{k} must be a whole number in {}..{}", range.start(), range.end()))
    };
    let moments = whole("perSection", 6, 1..=16)? as usize;
    let tile_width = whole("tileWidth", 160, 64..=640)?;
    let sections = {
        let s = shared.lock();
        if a.get("sections").is_some() {
            passages::named_sections(&s, a, "sections")?
        } else {
            passages::sections(&s, a.get("sectionsCollection").map(|_| string(a, "sectionsCollection")).transpose()?)?
        }
    };
    if sections.is_empty() {
        return Err("The sections collection has no marks inside the sequence".into());
    }
    if sections.len() > 64 {
        return Err(format!("{} sections; a sheet holds at most 64 (name the ones to show with sections)", sections.len()));
    }
    let rows: Vec<crate::studio_preview::SheetRow> = sections
        .iter()
        .map(|sec| crate::studio_preview::SheetRow {
            title: sec.name.clone(),
            start_ms: sec.start,
            end_ms: sec.end,
            times: crate::studio_preview::section_moments(sec.start, sec.end, moments),
        })
        .collect();
    crate::studio_preview::section_sheet(core, shared, uuid(a, "previewId")?, a["glow"] == true, &rows, tile_width, &path)
}

/// An element's name and the element ids of it and everything under it.
pub(crate) fn element_and_below(core: &AppCore, target: Uuid) -> Result<(String, std::collections::HashSet<Uuid>), String> {
    let system = core.system.read();
    let node = system.tree.find(&target).ok_or(format!("element {target} not found"))?;
    let elements = system
        .tree
        .leaves(node)
        .into_iter()
        .chain([node])
        .filter_map(|n| system.tree.node(n).element_id)
        .collect();
    Ok((system.tree.node(node).name.clone(), elements))
}

/// The `room` argument's lamps and prop, each with everything under it.
fn room_elements(core: &AppCore, a: &Value) -> Result<(Vec<crate::studio_preview::room_report::Element>, Option<crate::studio_preview::room_report::Element>), String> {
    let room = room_moves::room(core, a)?;
    let below = |(id, _): (Uuid, String)| element_and_below(core, id).map(|(name, under)| (id, name, under));
    Ok((room.lamps.into_iter().map(below).collect::<Result<_, _>>()?, room.prop.map(below).transpose()?))
}

/// render_analyze's room: its lamps and prop, and the notes their changes are held against.
fn room_input(core: &AppCore, shared: &Arc<Mutex<SequenceSession>>, a: &Value, start: f64, end: f64, taste: &crate::studio_preview::taste::Input) -> Result<crate::studio_preview::room_report::Input, String> {
    use crate::studio_preview::room_report;
    let (lamps, prop) = room_elements(core, a)?;
    let number = |k: &str, default: f64| a.get(k).and_then(Value::as_f64).unwrap_or(default);
    let notes = match a.get("noteMarks").and_then(Value::as_array) {
        Some(list) => {
            let s = shared.lock();
            let found = list.iter().map(|n| mark_effects::collection(&s, n.as_str().unwrap_or_default(), "noteMarks")).collect::<Result<Vec<_>, _>>()?;
            let mut times: Vec<f64> = found.iter().flat_map(|c| c.marks.iter().map(|m| m.start_time.total_ms())).collect();
            times.sort_by(f64::total_cmp);
            Some((times, found.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")))
        }
        None => {
            let media = mark_effects::sequence_audio(&shared.lock());
            let _turn = turn(&core.studio_display.analysis_gate)?;
            media.map(|m| rhythm::song_notes(core, &m, number("noteMin", 0.2)).map(|notes| (notes, format!("onsets of {m}")))).transpose()?
        }
    };
    let boundaries = shared.lock().effects().flat_map(|e| [e.node.start.total_ms(), e.end().total_ms()]).filter(|t| *t > start && *t < end).collect();
    Ok(room_report::Input {
        lamps,
        prop,
        notes,
        tolerance_ms: taste.tolerance_ms,
        off_note_max: taste.off_mark_max,
        min_change_ms: number("minChangeMs", room_report::MIN_CHANGE_MS),
        max_flashes: a.get("maxFlashesPerSec").and_then(Value::as_u64).map_or(room_report::MAX_FLASHES, |n| n as usize),
        still_ms: number("stillMs", 4000.0),
        color_distance: number("colorMatchDistance", 0.35) as f32,
        change: taste.change,
        lit: taste.dark.level,
        gaps: crate::studio_preview::bar_report::short_gaps(boundaries, 25.0),
    })
}

/// sequence_activity: how much of a preview, and of chosen props, is lit across a span, and where it goes dark.
fn activity(core: &AppCore, shared: &Arc<Mutex<SequenceSession>>, a: &Value) -> Result<Value, String> {
    use crate::studio_preview::activity::Thresholds;
    let length = shared.lock().length().total_ms();
    let start = if a.get("startMs").is_some() { ms(a, "startMs")? } else { 0.0 };
    let end = if a.get("endMs").is_some() { ms(a, "endMs")?.min(length) } else { length };
    if start >= end {
        return Err(format!("startMs must be before endMs and inside the sequence (0..{length})"));
    }
    let fps = a.get("fps").map_or(Some(20.0), Value::as_f64).filter(|f| (0.5..=100.0).contains(f)).ok_or("fps must be in 0.5..100")?;
    if (end - start) * fps / 1000.0 > 200_000.0 {
        return Err("At most 200000 frames: lower fps or shorten the span".into());
    }
    let share = |k: &str, default: f32| {
        a.get(k).map_or(Some(f64::from(default)), Value::as_f64).filter(|v| (0.0..=1.0).contains(v)).map(|v| v as f32).ok_or(format!("{k} must be in 0..1"))
    };
    let thresholds = Thresholds {
        level: share("level", Thresholds::DEFAULT.level)?,
        min_lit: share("minLit", Thresholds::DEFAULT.min_lit)?,
        min_ms: a.get("minMs").map_or(Some(Thresholds::DEFAULT.min_ms), Value::as_f64).filter(|v| (0.0..=600_000.0).contains(v)).ok_or("minMs must be in 0..600000")?,
    };
    let mut elements = Vec::new();
    for value in a.get("elements").map_or(Some(&[][..]), |v| v.as_array().map(Vec::as_slice)).ok_or("elements must be a list of element ids")? {
        let id = value.as_str().and_then(|v| Uuid::parse_str(v).ok()).ok_or("elements must be a list of element ids")?;
        let (name, below) = element_and_below(core, id)?;
        elements.push((id, name, below));
    }
    if elements.len() > 64 {
        return Err("At most 64 elements".into());
    }
    let range = crate::studio_preview::Range { preview_id: uuid(a, "previewId")?, start_ms: start, end_ms: end, fps, glow: false };
    crate::studio_preview::activity(core, shared, &range, thresholds, &elements, a["series"] == true)
}

/// render_analyze: dark stretches, spazzing, changes off the marks and colours per section, with times to jump to.
fn render_analyze(core: &AppCore, shared: &Arc<Mutex<SequenceSession>>, a: &Value) -> Result<Value, String> {
    use crate::studio_preview::{activity::Thresholds, taste};
    let number = |k: &str, default: f64, lo: f64, hi: f64| {
        a.get(k).map_or(Some(default), Value::as_f64).filter(|v| v.is_finite() && (lo..=hi).contains(v)).ok_or(format!("{k} must be a number in {lo}..{hi}"))
    };
    let length = shared.lock().length().total_ms();
    let start = if a.get("startMs").is_some() { ms(a, "startMs")? } else { 0.0 };
    let end = if a.get("endMs").is_some() { ms(a, "endMs")?.min(length) } else { length };
    if start >= end {
        return Err(format!("startMs must be before endMs and inside the sequence (0..{length})"));
    }
    let fps = number("fps", 20.0, 5.0, 60.0)?;
    if (end - start) * fps / 1000.0 > 200_000.0 {
        return Err("At most 200000 frames: lower fps or shorten the span".into());
    }
    let dark = Thresholds {
        level: number("level", f64::from(Thresholds::DEFAULT.level), 0.0, 1.0)? as f32,
        min_lit: number("minLit", f64::from(Thresholds::DEFAULT.min_lit), 0.0, 1.0)? as f32,
        min_ms: number("minMs", Thresholds::DEFAULT.min_ms, 0.0, 600_000.0)?,
    };
    let change = taste::Change {
        level: number("changeLevel", f64::from(taste::Change::DEFAULT.level), 0.01, 1.0)? as f32,
        color: number("changeColor", f64::from(taste::Change::DEFAULT.color), 0.01, 2.0)? as f32,
        share: number("changeShare", f64::from(taste::Change::DEFAULT.share), 0.01, 1.0)? as f32,
    };
    let ids = |k: &str| -> Result<Vec<Uuid>, String> {
        a.get(k)
            .map_or(Some(&[][..]), |v| v.as_array().map(Vec::as_slice))
            .ok_or(format!("{k} must be a list of element ids"))?
            .iter()
            .map(|v| v.as_str().and_then(|v| Uuid::parse_str(v).ok()).ok_or(format!("{k} must be a list of element ids")))
            .collect()
    };
    let elements = ids("elements")?;
    if elements.len() > 64 {
        return Err("At most 64 elements".into());
    }
    let elements = elements.into_iter().map(|id| element_and_below(core, id).map(|(name, below)| (id, name, below))).collect::<Result<Vec<_>, _>>()?;
    let scope = match a.get("scope") {
        None => None,
        Some(_) => {
            let id = uuid(a, "scope")?;
            let (name, below) = element_and_below(core, id).map_err(|e| format!("scope: {e}"))?;
            Some((id, name, below))
        }
    };
    let mut palette = Vec::new();
    for value in a.get("palette").map_or(Some(&[][..]), |v| v.as_array().map(Vec::as_slice)).ok_or("palette must be a list of #RRGGBB colours")? {
        let text = value.as_str().filter(|t| taste::parse_hex(t).is_some()).ok_or("palette must be a list of #RRGGBB colours (not black)")?;
        palette.push(text.to_string());
    }
    if palette.len() > 32 {
        return Err("At most 32 palette colours".into());
    }
    // Without palette, the sequence's own (sequence_palette), with its distance unless paletteDistance is given.
    let mut palette_distance = number("paletteDistance", seq_palette::DEFAULT_DISTANCE, 0.01, 2.0)?;
    let mut palette_from = if palette.is_empty() { "none" } else { "argument" };
    if a.get("palette").is_none() {
        if let Some((colors, distance)) = seq_palette::current(&shared.lock()) {
            palette = colors;
            if a.get("paletteDistance").is_none() {
                palette_distance = distance;
            }
            palette_from = "sequence";
        }
    }
    let (marks, sections) = {
        let s = shared.lock();
        let marks = match a.get("marks") {
            None => {
                let all: Vec<&MarkCollection> = s.marks().iter().filter(|c| !c.marks.is_empty()).collect();
                (!all.is_empty()).then(|| all)
            }
            Some(list) => {
                let list = list.as_array().ok_or("marks must be a list of mark collection names or ids")?;
                let mut found = Vec::new();
                for name in list {
                    found.push(mark_effects::collection(&s, name.as_str().ok_or("marks must be a list of mark collection names or ids")?, "marks")?);
                }
                (!found.is_empty()).then_some(found)
            }
        };
        let marks = marks.map(|collections| {
            let mut times: Vec<f64> = collections.iter().flat_map(|c| c.marks.iter().map(|m| m.start_time.total_ms())).collect();
            times.sort_by(f64::total_cmp);
            (times, collections.iter().map(|c| c.name.clone()).collect::<Vec<_>>())
        });
        let mut sections = Vec::new();
        if let Some(name) = a.get("sections") {
            if a.get("sectionMs").is_some() {
                return Err("Give sections or sectionMs, not both".into());
            }
            let collection = mark_effects::collection(&s, name.as_str().ok_or("sections must be a mark collection name or id")?, "sections")?;
            let mut starts: Vec<(f64, String)> = collection.marks.iter().map(|m| (m.start_time.total_ms(), m.text.clone())).filter(|(t, _)| *t > start && *t < end).collect();
            starts.sort_by(|x, y| x.0.total_cmp(&y.0));
            starts.insert(0, (start, collection.marks.iter().find(|m| m.start_time.total_ms() == start).map(|m| m.text.clone()).unwrap_or_default()));
            for (i, (at, text)) in starts.iter().enumerate() {
                sections.push(taste::Section { start_ms: *at, end_ms: starts.get(i + 1).map_or(end, |n| n.0), name: text.clone() });
            }
        } else {
            let step = number("sectionMs", 10_000.0, 1000.0, 600_000.0)?;
            let mut at = start;
            while at < end {
                sections.push(taste::Section { start_ms: at, end_ms: (at + step).min(end), name: String::new() });
                at += step;
            }
        }
        if sections.len() > 500 {
            return Err("At most 500 sections: give a larger sectionMs".into());
        }
        (marks, sections)
    };
    let input = taste::Input {
        dark,
        change,
        max_per_sec: number("maxChangesPerSec", 6.0, 0.5, 60.0)?,
        window_ms: number("windowMs", 1000.0, 200.0, 10_000.0)?,
        marks,
        tolerance_ms: number("toleranceMs", 50.0, 0.0, 1000.0)?,
        off_mark_max: number("offMarkMax", 0.25, 0.0, 1.0)?,
        sections,
        palette,
        palette_distance: palette_distance as f32,
        off_palette_max: number("offPaletteMax", 0.15, 0.0, 1.0)?,
        blue_purple_max: number("bluePurpleMax", 0.5, 0.0, 1.0)?,
    };
    let range = crate::studio_preview::Range { preview_id: uuid(a, "previewId")?, start_ms: start, end_ms: end, fps, glow: false };
    let bars = if a["bars"] == true {
        let compare = match a.get("compareScope") {
            None => None,
            Some(_) => {
                let id = uuid(a, "compareScope")?;
                let (name, below) = element_and_below(core, id).map_err(|e| format!("compareScope: {e}"))?;
                Some((id, name, below))
            }
        };
        let (bars, offset_ms) = bars_in(core, shared, a, start, end)?;
        let boundaries = shared.lock().effects().flat_map(|e| [e.node.start.total_ms(), e.end().total_ms()]).filter(|t| *t > start && *t < end).collect();
        let input = crate::studio_preview::bar_report::Input {
            bars,
            offset_ms,
            follow_min: number("followMin", 0.2, -1.0, 1.0)?,
            color_distance: number("colorMatchDistance", 0.35, 0.01, 2.0)? as f32,
            gaps: crate::studio_preview::bar_report::short_gaps(boundaries, 1000.0 / fps),
            lit: input.dark.level,
            note_min: number("noteMin", 0.2, 0.0, 1.0)?,
            max_flashes: number("maxFlashesPerSec", crate::studio_preview::room_report::MAX_FLASHES as f64, 1.0, 10.0)? as usize,
        };
        Some((input, compare))
    } else {
        if let Some(k) = ["barOffsetMs", "followMin", "compareScope", "colorMatchDistance"].into_iter().find(|k| a.get(k).is_some() && !(*k == "colorMatchDistance" && a.get("room").is_some())) {
            return Err(format!("{k} needs bars:true"));
        }
        None
    };
    let room = match a.get("room") {
        Some(_) => Some(room_input(core, shared, a, start, end, &input)?),
        None => match ["noteMarks", "minChangeMs", "stillMs", "noteMin", "maxFlashesPerSec"].into_iter().find(|k| a.get(k).is_some()) {
            Some("noteMin" | "maxFlashesPerSec") if a["bars"] == true => None,
            Some(k @ ("noteMin" | "maxFlashesPerSec")) => return Err(format!("{k} needs bars:true or room")),
            Some(k) => return Err(format!("{k} needs room")),
            None => None,
        },
    };
    let hits = match a.get("hitMarks") {
        None => None,
        Some(list) => {
            let list = list.as_array().filter(|l| !l.is_empty()).ok_or("hitMarks must be a list of mark collection names or ids")?;
            let s = shared.lock();
            let (mut times, mut names) = (Vec::new(), Vec::new());
            for name in list {
                let collection = mark_effects::collection(&s, name.as_str().ok_or("hitMarks must be a list of mark collection names or ids")?, "hitMarks")?;
                times.extend(collection.marks.iter().map(|m| m.start_time.total_ms()));
                names.push(collection.name.clone());
            }
            times.sort_by(f64::total_cmp);
            times.dedup();
            Some((times, names))
        }
    };
    let feel = crate::studio_preview::feel_report::Input { motion: a["motion"] == true, hits, lit: input.dark.level };
    let mut report = crate::studio_preview::analyze(core, shared, &range, scope, &elements, &input, bars, room, &feel)?;
    report["paletteFrom"] = json!(palette_from);
    Ok(report)
}

/// preview_video's framing, size, renderer and encoding.
fn video_options(core: &AppCore, a: &Value) -> Result<crate::studio_preview::VideoOptions, String> {
    use crate::studio_preview::{Framing, Size, VideoOptions};
    let side = |k: &str| {
        a.get(k)
            .map(|v| v.as_u64().filter(|n| (16..=4096).contains(n)).map(|n| n as u32).ok_or(format!("{k} must be a whole number of pixels in 16..4096")))
            .transpose()
    };
    let (width, height) = (side("width")?, side("height")?);
    let size = match (a.get("scale"), width.or(height)) {
        (Some(_), Some(_)) => return Err("Give scale or width/height, not both".into()),
        (Some(v), None) => Size::Scale(v.as_f64().filter(|s| (0.1..=4.0).contains(s)).ok_or("scale must be in 0.1..4")? as f32),
        (None, Some(_)) => Size::Fit(width, height),
        (None, None) => Size::Default,
    };
    let framing = match (a.get("fit"), a.get("crop")) {
        (Some(_), Some(_)) => return Err("Give fit or crop, not both".into()),
        (Some(_), None) => {
            let (_, elements) = element_and_below(core, uuid(a, "fit")?).map_err(|e| format!("fit: {e}"))?;
            let padding = a.get("padding").map_or(Some(12.0), Value::as_f64).filter(|p| (0.0..=2000.0).contains(p)).ok_or("padding must be in 0..2000")?;
            Framing::Fit { elements, padding: padding as f32 }
        }
        (None, Some(crop)) => {
            let value = |k: &str, min: f64| crop[k].as_f64().filter(|v| v.is_finite() && *v >= min && v.abs() <= 20_000.0).ok_or(format!("crop.{k} must be a number"));
            let rect = [value("x", -20_000.0)?, value("y", -20_000.0)?, value("width", 1.0)?, value("height", 1.0)?];
            Framing::Crop(rect.map(|v| v as f32))
        }
        (None, None) => {
            if a.get("padding").is_some() {
                return Err("padding goes with fit".into());
            }
            Framing::Canvas
        }
    };
    let gpu = match a.get("renderer").map(|v| v.as_str()) {
        None | Some(Some("gpu")) => true,
        Some(Some("cpu")) => false,
        _ => return Err("renderer must be gpu or cpu".into()),
    };
    Ok(VideoOptions { framing, size, gpu, encoding: encoding(a)? })
}

/// A video's codec, quality and bitrateKbps.
pub(crate) fn encoding(a: &Value) -> Result<crate::studio_preview::Encoding, String> {
    use crate::studio_preview::Encoding;
    Ok(match (a.get("codec").map(|v| v.as_str()), a.get("quality").map(|v| v.as_str()), a.get("bitrateKbps")) {
        (Some(Some("prores")), None, None) => Encoding::ProRes4444,
        (Some(Some("prores")), _, _) => return Err("quality and bitrateKbps are for codec h264; prores is always near-lossless".into()),
        (None | Some(Some("h264")), _, Some(_)) if a.get("quality").is_some() => return Err("Give quality or bitrateKbps, not both".into()),
        (None | Some(Some("h264")), None, Some(kbps)) => Encoding::H264Bitrate(
            kbps.as_u64().filter(|k| (500..=200_000).contains(k)).ok_or("bitrateKbps must be a whole number in 500..200000")? as u32 * 1000,
        ),
        (None | Some(Some("h264")), quality, None) => match quality {
            None | Some(Some("high")) => Encoding::HIGH,
            Some(Some("standard")) => Encoding::STANDARD,
            Some(Some("max")) => Encoding::MAX,
            _ => return Err("quality must be standard, high or max".into()),
        },
        _ => return Err("codec must be h264 or prores".into()),
    })
}

pub fn tools() -> Vec<Value> {
    let string = json!({"type":"string","minLength":1,"maxLength":256});
    let number = json!({"type":"number","minimum":0,"maximum":3600000});
    let boolean = json!({"type":"boolean"});
    let (filter_schema, settings_schema) = layer_filters::schema();
    let entries=vec![
        ("effect_parameters","Read current typed effect parameter values and writable schemas. Every value writes back as read through effect_add, effects_batch and effect_set_parameter; gradients read as {colors:[{color,position,focus?}]} keep their native stop positions that way, or can be written as a flat #RRGGBB list at evenly spaced stops.",json!({"sequenceId":string,"effectId":{"type":"integer","minimum":0}}),vec!["sequenceId","effectId"],true),
        ("sequence_length","Set length without truncating effects, with shared undo. Give lengthMs, or length as text the inspector's field takes: m:ss.fff, m:ss or seconds.",json!({"sequenceId":string,"lengthMs":number,"length":string}),vec!["sequenceId"],false),
        ("sequence_layers","List layers, top first: id, name, filter (display name), filterType (layer_create's filter name), settings and isDefault.",json!({"sequenceId":string}),vec!["sequenceId"],true),
        ("layer_create","Create a mixing layer with undo, above the existing layers. filter picks how it mixes with the layers below (default highestValue); settings configure lumaKey, chromaKey and maskFill. Put effects on it with layerId (effect_add, effects_batch) or effect_layer.",json!({"sequenceId":string,"name":string,"filter":filter_schema.clone(),"settings":settings_schema.clone()}),vec!["sequenceId","name"],false),
        ("layer_set_filter","Change a non-default layer's mixing filter or its settings with undo. Omit filter to adjust only settings; omitted settings keep their current values.",json!({"sequenceId":string,"layerId":string,"filter":filter_schema,"settings":settings_schema}),vec!["sequenceId","layerId"],false),
        ("layer_rename","Rename a layer with undo.",json!({"sequenceId":string,"layerId":string,"name":string}),vec!["sequenceId","layerId","name"],false),
        ("layer_delete","Delete a non-default layer with confirmation and undo.",json!({"sequenceId":string,"layerId":string,"confirm":boolean}),vec!["sequenceId","layerId","confirm"],false),
        ("effect_layer","Assign an effect to a layer with undo.",json!({"sequenceId":string,"effectId":{"type":"integer","minimum":0},"layerId":string}),vec!["sequenceId","effectId","layerId"],false),
        ("effect_copy","Copy an effect and parameters to another target/time in one undo step.",json!({"sequenceId":string,"effectId":{"type":"integer","minimum":0},"targetId":string,"startMs":number}),vec!["sequenceId","effectId","targetId","startMs"],false),
        ("sequence_play","Play muted in headless mode. A non-muted app requires local agent-output permission and confirm:true because sound/output may occur.",json!({"sequenceId":string,"timeMs":number,"confirm":boolean}),vec!["sequenceId","timeMs"],false),
        ("sequence_stop","Stop this sequence if it owns transport.",json!({"sequenceId":string}),vec!["sequenceId"],false),
        ("sequence_pause","Pause this sequence if it owns transport.",json!({"sequenceId":string}),vec!["sequenceId"],false),
        ("sequence_seek","Seek in milliseconds. Non-muted seeking needs local permission and confirm:true.",json!({"sequenceId":string,"timeMs":number,"confirm":boolean}),vec!["sequenceId","timeMs"],false),

        ("effect_set_parameter","Set one typed parameter through native setters, with undo. See effect_catalog schemas. File-path parameters are not accepted.",json!({"sequenceId":string,"effectId":{"type":"integer","minimum":0},"parameter":string,"value":{}}),vec!["sequenceId","effectId","parameter","value"],false),
        ("preview_frame","Render real preview light geometry at a sequence time to a PNG inspection frame. Omits background/fixture beams. Requires confirmed output filename.",json!({"sequenceId":string,"previewId":string,"timeMs":number,"file":string,"confirm":boolean}),vec!["sequenceId","previewId","timeMs","file","confirm"],false),
        ("preview_video","Render a sequence span as a video of the preview's lights, with the sequence audio for that span as AAC, under profile Export. One call replaces a preview_frame per frame plus ffmpeg. Defaults: whole sequence, 25 fps, audio on, glow off, the app's own GPU preview renderer (antialiased lights and background artwork, as the preview window draws them; renderer cpu gives inspection frames), scale 2 (pixels per preview unit, drawn at that size, not upscaled; less when that would pass the 4096x2304 H.264 limit; or give width and/or height for the largest scale that fits), the whole preview canvas (fit an element id to frame its lights with padding preview units around them, or crop a preview rectangle), H.264 High at quality high in .mp4 or .mov (standard, high or max; or bitrateKbps). codec prores writes a ProRes 4444 .mov master. At most 4096 px a side. Up to 15 minutes. Also reports dark: the stretches of at least 1 s where under 5% of the preview's lights are at 10% or brighter (sequence_activity measures other thresholds and single props). Requires confirmed output filename.",json!({"sequenceId":string,"previewId":string,"startMs":number,"endMs":number,"fps":{"type":"integer","minimum":1,"maximum":60},"withAudio":boolean,"glow":boolean,"renderer":{"type":"string","enum":["gpu","cpu"]},"scale":{"type":"number","minimum":0.1,"maximum":4},"width":{"type":"integer","minimum":16,"maximum":4096},"height":{"type":"integer","minimum":16,"maximum":4096},"fit":string,"padding":{"type":"number","minimum":0,"maximum":2000},"crop":{"type":"object","properties":{"x":{"type":"number"},"y":{"type":"number"},"width":{"type":"number","minimum":1},"height":{"type":"number","minimum":1}},"required":["x","y","width","height"],"additionalProperties":false},"codec":{"type":"string","enum":["h264","prores"]},"quality":{"type":"string","enum":["standard","high","max"]},"bitrateKbps":{"type":"integer","minimum":500,"maximum":200000},"file":string,"confirm":boolean}),vec!["sequenceId","previewId","file","confirm"],false),
        ("sequence_activity","Measure dead air without rendering a video: the share of a preview's linked lights lit (at level or brighter, 0 to 1, a light's brightest channel as the preview draws it, so a red tree is lit) at every frame of a span, from the rendered schedule's exact intensities. Returns lit min/mean/max and dark: every stretch of at least minMs where fewer than minLit of the lights are lit (startMs, endMs, durationMs, meanLit, peakLit), plus darkMs in total. elements (element or group ids) adds the same per prop, measured on its lights in this preview; series adds the lit share of every frame. Defaults: whole sequence, 20 fps, level 0.1, minLit 0.05, minMs 1000. preview_video reports the same dark stretches for the whole preview at the defaults.",json!({"sequenceId":string,"previewId":string,"startMs":number,"endMs":number,"fps":{"type":"number","minimum":0.5,"maximum":100},"level":{"type":"number","minimum":0,"maximum":1},"minLit":{"type":"number","minimum":0,"maximum":1},"minMs":{"type":"number","minimum":0,"maximum":600000},"elements":{"type":"array","items":string,"maxItems":64},"series":boolean}),vec!["sequenceId","previewId"],true),
        ("render_analyze",crate::studio_preview::taste::DESCRIPTION,{let mut p=crate::studio_preview::taste::schema();p["room"]=room_moves::room_schema();p},vec!["sequenceId","previewId"],true),
        ("sequence_layers_report",layers_report::DESCRIPTION,layers_report::schema(),vec!["sequenceId","elementId"],true),
        ("preview_sheet","Render a sequence span as one PNG contact sheet under profile Export: frames every 1/fps seconds tiled left to right, top to bottom, each captioned with its m:ss.cc time. A cheap way to review 10-20 s for dead air, mush or off-beat motion. Defaults: 2 fps, 8 columns, 160 px tiles. At most 400 tiles. byBar:true draws one row per bar of the song instead (music_rhythm's bars, or the sequence's Beat Grid; barOffsetMs shifts them), framesPerBar frames each (default 16, so a tile is a 16th), headed by bar number, section and span: a row reads like a bar of music. It needs the sequence's audio, takes no cols or fps, and defaults to 96 px tiles; the PNG is at most 8192 px a side, so a whole song takes a few sheets. room (as room_move takes it) draws a timeline instead: the prop's lit colours by height over time, above one strip per lamp in room order, with a tick every second and rowMs of the song per row (default 10000); the lamps needn't be in the preview, the prop must be. It takes none of the tile options. Requires confirmed output filename.",json!({"sequenceId":string,"previewId":string,"startMs":number,"endMs":number,"fps":{"type":"number","minimum":0.1,"maximum":30},"cols":{"type":"integer","minimum":1,"maximum":30},"byBar":boolean,"framesPerBar":{"type":"integer","minimum":2,"maximum":32},"room":room_moves::room_schema(),"rowMs":{"type":"number","minimum":1000,"maximum":60000},"barOffsetMs":{"type":"number","minimum":-2000,"maximum":2000},"tileWidth":{"type":"integer","minimum":64,"maximum":640},"glow":boolean,"file":string,"confirm":boolean}),vec!["sequenceId","previewId","startMs","endMs","file","confirm"],false),
        ("preview_section_sheet","Render key moments of every section as one PNG under profile Export: one row per section (the marks of sectionsCollection, default Sections, as sequence_section_marks writes them), headed by the section name and its m:ss.cc span, with perSection frames evenly spaced from the section start, each captioned with its time. Review a whole show in one image instead of a preview_sheet per span. sections picks some by name or pattern (\"Chorus*\"). Defaults: 6 per section, 160 px tiles. At most 64 sections. Requires confirmed output filename.",json!({"sequenceId":string,"previewId":string,"sections":{"anyOf":[{"type":"string","minLength":1},{"type":"array","items":{"type":"string","minLength":1},"minItems":1,"maxItems":64}],"examples":["Chorus*"]},"sectionsCollection":{"type":"string","minLength":1,"maxLength":256,"examples":["Sections"]},"perSection":{"type":"integer","minimum":1,"maximum":16},"tileWidth":{"type":"integer","minimum":64,"maximum":640},"glow":boolean,"file":string,"confirm":boolean}),vec!["sequenceId","previewId","file","confirm"],false),
        ("music_analyze","Analyze actual profile media with Vixen's beat/bar tracker and per-band spectral-flux onsets; returns millisecond beats, bars, tempo, onsets with bar/16th slots and a per-bar slot-strength grid. Assumes 4/4; no playback. onsetMode \"aligned\" (opt-in; default \"classic\") times low-band onsets to the hit's attack, drops low picks where the bass is near silent and snaps onsets within 5 ms of music_rhythm's 16th grid onto it; each moved onset gets snapMs and the result gains gridAlignment. With sequenceId, a \"Beat Grid\" written with sequence_beat_grid for that sequence's audio replaces the tracker's beats and bars (beatSource says which).",json!({"media":string,"sequenceId":string,"onsetMode":rhythm::onset_mode_schema()}),vec!["media"],true),
        ("sequence_create","Create a new in-memory sequence with optional profile audio; never plays sound. Its sequenceId changes to the file's after sequence_save (the old one keeps working). Returns the same fields as sequence_open.",json!({"lengthMs":number,"media":string}),vec!["lengthMs"],false),
        ("sequence_open","Open a profile Sequence filename, a Sequence/.scratch filename with scratch:true, or an absolute path to a .tim file anywhere (opened in place; sequence_save still writes only into the profile). sequenceId is derived from the file, so every connection gets the same ID. alreadyOpen:true means this Studio session already had the file open (in the app or by an agent) and you are attached to that same document and undo stack; reload:true instead discards that copy and reads the file again (same sequenceId; unsaved changes need confirm:true; refused while an app window has it open). sharedWithApp:false means a headless copy the app does not see. Returns file, path, modified, lengthMs and song (the audio's file name, null without audio).",json!({"file":{"type":"string","minLength":1,"maxLength":1024},"scratch":boolean,"reload":boolean,"confirm":boolean}),vec!["file"],false),
        ("sequence_status","Shared document file, path, dirty/render/undo status and sharedWithApp, plus what its window's title bar and toolbar show: title, subtitle (the song, or No audio), song, songMissing, rendering and renderingPercent (rendered of all effects).",json!({"sequenceId":string}),vec!["sequenceId"],true),
        ("sequence_effects","List up to 10000 effects with stable in-session IDs, target UUIDs, millisecond times and label (the words VoiceOver reads for the effect on the timeline).",json!({"sequenceId":string}),vec!["sequenceId"],true),
        ("effect_add","Add an undoable effect. Give one target: targetId (an element or group UUID); targetIds (up to 4096 UUIDs, one effect each); or targetSlice {groupId, strings?:[from,to], every?, offset?}, which picks the group's children by position without changing the display (strings counts children from 1, inclusive; every:2 takes every second one, starting offset children into the range). targetRegion {elementId, heightPct?, angleDeg?, xPct?, yPct?} picks lights by where they sit in the preview, as display_geometry measures them: e.g. {elementId:<megatree>, angleDeg:[315,45]} is the front quarter of a tree, heightPct:[66,100] its top third; strings that match whole are one target each, so an angle range targets whole strings. Several targets add one effect per target, all undone together. Optional params (name to value, as effect_parameters reports them) and layerId are applied in the same undo step. Returns effectId (the first) and effectIds.",json!({"sequenceId":string,"typeId":string,"targetId":string,"targetIds":target_ids_schema(),"targetSlice":target_slice_schema(),"targetRegion":target_region_schema(),"startMs":number,"durationMs":number,"params":{"type":"object"},"layerId":string}),vec!["sequenceId","typeId","startMs","durationMs"],false),
        ("effect_band","Add a still horizontal band of light from fromPct to toPct of the targets' height, counted from the bottom (0 = lowest light, 100 = highest), e.g. a ring on a megatree or rows of a matrix. It is a native Wipe (Vertical, Movement, flat MovementCurve, pulse as wide as the band) that the effect editor and Windows Vixen open normally; band edges land on the nearest preview row, and 0 and 100 include the lowest and highest light. A band over the whole height (0 to 100) is two Wipes, its lower and upper half, since one Wipe's pulse can't reach both ends. Targets as effect_add (targetId, targetIds, targetSlice, or targetRegion with angleDeg or xPct for part of a tree, e.g. a ring on the front half only); several targets give one band each, measured on each target's own height. color is #RRGGBB (default white), level the brightness in percent (default 100). Like any Wipe it only lights elements that have Vixen's Location property; elements without one stay dark (element_location gives them one from their preview positions). Soft edges: featherPct (percent of the height) or featherLights (rows of each target's own lights) fades each edge inside the prop over that much, centred on the edge, so the band is full from fromPct+feather/2 to toPct-feather/2 and dark beyond fromPct-feather/2 and toPct+feather/2; two feathered bands that meet cross-fade, and an edge at 0 or 100 never fades, so the prop's ends stay lit. The feather is at most the band's width. exclusive:true makes the band own its lights for its time: every existing effect that lights any of the band's lights during it is cut out of that time (shortened, split around the band with the later part a copy, or deleted when wholly inside); effects on other lights, including bands on other rows of the same prop, are left alone. The cut and the band are one undo step, and cut reports how many effects were cut. Example: {\"fromPct\":40,\"toPct\":60,\"featherPct\":10,\"exclusive\":true}. Returns effectId and effectIds (and cut with exclusive).",json!({"sequenceId":string,"targetId":string,"targetIds":target_ids_schema(),"targetSlice":target_slice_schema(),"targetRegion":target_region_schema(),"startMs":number,"durationMs":number,"fromPct":{"type":"number","minimum":0,"maximum":100},"toPct":{"type":"number","minimum":0,"maximum":100},"color":string,"level":{"type":"number","minimum":0,"maximum":100},"featherPct":{"type":"number","minimum":0,"maximum":100,"description":"Edge fade in percent of the targets' height, centred on each inner edge","examples":[10,20]},"featherLights":{"type":"integer","minimum":1,"maximum":1000,"description":"Edge fade in rows of each target's own lights (instead of featherPct)","examples":[2,3]},"exclusive":{"type":"boolean","description":"Cut older effects on the band's lights out of its time","examples":[true]},"layerId":string}),vec!["sequenceId","startMs","durationMs","fromPct","toPct"],false),
        ("effects_batch","Apply many effect edits as one undo step with one render pass. Every op is validated before anything changes; an invalid op fails the whole batch and names its index. Ops: {op:\"add\",typeId,targetId|targetIds|targetSlice|targetRegion,startMs,durationMs,params?,layerId?} (one effect per target, as effect_add), {op:\"band\",targetId|targetIds|targetSlice|targetRegion,startMs,durationMs,fromPct,toPct,color?,level?,featherPct?|featherLights?,layerId?} (as effect_band; exclusive is effect_band only), {op:\"delete\",effectId}, {op:\"timing\",effectId,startMs,durationMs}, {op:\"params\",effectId,params}. Give ops inline, or opsFile: a .json path relative to the profile folder holding the same array (or {ops:[...]}), up to 100000 ops and 64 MiB, for shows too large for one request; at most 100000 added effects in all. Deletes need confirm:true. Returns effectIds of the adds in order, every target's effect in its op's order; added (effects added, one per target), removed (effects deleted), edited (timing and params ops applied; changed is the same number, kept for older callers) and effects (the sequence's effect count afterwards). buildId tags every effect the batch adds as placed by that build, so build_edits and section_rebuild can tell later hand edits from it.",json!({"sequenceId":string,"ops":{"type":"array","items":op_schema(),"minItems":1,"maxItems":BATCH_LIMIT},"opsFile":{"type":"string","minLength":1,"maxLength":1024},"buildId":builds::batch_schema(),"confirm":boolean}),vec!["sequenceId"],false),
        ("sequence_clear","Delete every effect in the sequence as one undo step; marks, layers and length stay. Requires confirmation.",json!({"sequenceId":string,"confirm":boolean}),vec!["sequenceId","confirm"],false),
        ("sequence_close","Close a sequence this Studio session created or opened, freeing it. If the app has it open in a window it stays open there (openInApp:true). Discarding unsaved changes requires confirm:true; save first to keep them.",json!({"sequenceId":string,"confirm":boolean}),vec!["sequenceId"],false),
        ("effect_delete","Delete an effect; requires confirmation.",json!({"sequenceId":string,"effectId":{"type":"integer","minimum":0},"confirm":boolean}),vec!["sequenceId","effectId","confirm"],false),
        ("effect_timing","Move/resize an effect in milliseconds, in one undo step.",json!({"sequenceId":string,"effectId":{"type":"integer","minimum":0},"startMs":number,"durationMs":number}),vec!["sequenceId","effectId","startMs","durationMs"],false),
        ("sequence_marks","List mark collections and timestamps.",json!({"sequenceId":string}),vec!["sequenceId"],true),
        ("marks_create","Create undoable timestamp marks, optionally authored phrase/word/phoneme text. No automatic speech recognition.",json!({"sequenceId":string,"name":string,"timesMs":{"type":"array","items":number,"maxItems":10000},"texts":{"type":"array","items":string,"maxItems":10000},"collectionType":{"type":"string","enum":["generic","phrase","word","phoneme","state"]}}),vec!["sequenceId","name","timesMs"],false),
        ("music_rhythm",rhythm::RHYTHM_DESCRIPTION,rhythm::rhythm_schema(),vec![],true),
        ("music_melody",melody::DESCRIPTION,melody::schema(),vec![],true),
        ("sequence_section_marks",rhythm::SECTION_MARKS_DESCRIPTION,rhythm::section_marks_schema(),vec!["sequenceId"],false),
        ("sequence_beat_grid",beat_grid::DESCRIPTION,beat_grid::schema(),vec!["sequenceId","action"],false),
        ("sequence_music_marks","Analyze profile media and append beat/bar collections to the sequence in one undo step. When the sequence has a \"Beat Grid\" (sequence_beat_grid) for this media, Music - All and the bar collection get its corrected beats and downbeats instead of the tracker's.",json!({"sequenceId":string,"media":string}),vec!["sequenceId","media"],false),
        ("sequence_onset_marks","Detect per-band spectral-flux onsets (as music_analyze) in the sequence's audio, or media, and add them as mark collections in one undo step: one per band, named \"<prefix> - low\", \"- mid\" and \"- high\" (prefix default \"Onsets\"). Each mark's text is the hit's strength, 0..1 with two decimals, so the rhythm shows on the timeline and can be hand-edited (move, delete or add marks; retype a strength) before effects_on_marks places effects on it. bands picks which bands to add (default all three); minStrength drops weaker hits (default 0). Onset times are estimates, typically within 10 ms. onsetMode \"aligned\" (opt-in; default \"classic\") times low-band onsets to the hit's attack, drops low picks where the bass is near silent and snaps marks within 5 ms of music_rhythm's 16th grid onto it (the sequence's \"Beat Grid\" from sequence_beat_grid when it has one), and returns gridAlignment. Returns each collection's id, name, band and mark count.",json!({"sequenceId":string,"media":string,"bands":{"type":"array","items":{"type":"string","enum":["low","mid","high"]},"minItems":1,"maxItems":3},"minStrength":{"type":"number","minimum":0,"maximum":1},"prefix":string,"onsetMode":rhythm::onset_mode_schema()}),vec!["sequenceId"],false),
        ("effects_on_marks",mark_effects::DESCRIPTION,mark_effects::schema(),vec!["sequenceId","markCollection","template"],false),
        ("effect_step",step_effects::DESCRIPTION,step_effects::schema(),vec!["sequenceId","mode","segments"],false),
        ("room_move",room_moves::DESCRIPTION,room_moves::schema(),vec!["sequenceId","room","move"],false),
        ("effect_curve_from_melody",melody_curve::DESCRIPTION,melody_curve::schema(),vec!["sequenceId","effectIds"],false),
        ("effect_curve_from_hits",hit_travel::DESCRIPTION,hit_travel::schema(),vec!["sequenceId","effectIds","distance"],false),
        ("effect_continue_phase",start_phase::DESCRIPTION,start_phase::schema(),vec!["sequenceId","effectIds"],false),
        ("effect_curve_from_points",point_curve::DESCRIPTION,point_curve::schema(),vec!["sequenceId","effectIds","parameter","shape"],false),
        ("motif_place",motifs::PLACE_DESCRIPTION,motifs::place_schema(),vec!["sequenceId","markCollection","targetSets"],false),
        ("motif_list",motifs::LIST_DESCRIPTION,json!({}),vec![],true),
        ("motif_save",motifs::SAVE_DESCRIPTION,motifs::save_schema(),vec!["name","recipe"],false),
        ("motif_delete",motifs::DELETE_DESCRIPTION,motifs::delete_schema(),vec!["name","confirm"],false),
        ("effect_gallery",effect_gallery::DESCRIPTION,effect_gallery::schema(),vec!["targetId","variants","file","confirm"],false),
        ("sequence_undo","Undo one shared sequence edit.",json!({"sequenceId":string}),vec!["sequenceId"],false),
        ("sequence_redo","Redo one shared sequence edit.",json!({"sequenceId":string}),vec!["sequenceId"],false),
        ("sequence_render","Render dirty effects and wait for the real sequence schedule; no playback/output. Waits at most 5 minutes, then returns an error while the render carries on: call it again to keep waiting. Also returns an error if the sequence closes meanwhile, or when the user, agent_request_cancel or notifications/cancelled cancels the wait.",json!({"sequenceId":string}),vec!["sequenceId"],false),
        ("sequence_save","Save/overwrite a .tim filename under profile Sequence. scratch:true saves under Sequence/.scratch instead, hidden from the app's sequence list, for throwaway builds and previews (sequence_open with scratch:true reads it back). backup:false overwrites without copying the old file into auto_backup. label (e.g. \"WiW v6\") also keeps a copy of this save under that name, unique per sequence file, which sequence_versions lists and sequence_version_restore puts back. The build tags (section_rebuild, build_edits) are saved beside the file. Requires confirmation.",json!({"sequenceId":string,"file":string,"scratch":boolean,"backup":boolean,"label":builds::label_schema(),"confirm":boolean}),vec!["sequenceId","file","confirm"],false),
        ("sequence_export_fseq","Render and export uncompressed FSEQ v2 at 50 ms under profile Export. Requires confirmation; no network transfer.",json!({"sequenceId":string,"file":string,"confirm":boolean}),vec!["sequenceId","file","confirm"],false),
    ];
    let mut entries=entries;
    entries.extend(builds::tools());
    entries.extend(passages::tools());
    entries.extend(seq_palette::tools());
    entries.extend(library::tools());
    entries.extend(inspector::tools());
    entries.extend(audio::tools());
    entries.extend(marks_panel::tools());
    entries.extend(marks_from_sequence::tools());
    entries.extend(port_sequence::tools());
    entries.extend(crate::studio_row_height::tools());
    entries.extend(crate::studio_effects_library::tools());
    entries.into_iter().map(|(name,description,properties,required,read_only)|(name,video_failures::described(name,unlit::described(name,description)),properties,required,read_only)).map(|(name,description,properties,required,read_only)|json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":read_only,"destructiveHint":matches!(name,"effect_delete"|"effects_batch"|"section_rebuild"|"sequence_version_restore"|"marks_collection_delete"|"motif_delete"|"sequence_clear"|"sequence_close"|"layer_delete"|"sequence_save"|"sequence_export_fseq"|"library_discard"|"library_export_fseq"|"preview_frame"|"preview_video"|"preview_sheet"|"preview_section_sheet"|"effect_gallery"|"sequence_play"|"sequence_seek"),"openWorldHint":matches!(name,"sequence_play"|"sequence_seek")}})).collect()
}

/// How long one `sequence_render` call waits. The render itself isn't stopped.
const RENDER_WAIT: Duration = Duration::from_secs(300);

/// `sequence_render`'s wait. It takes the sequence gate and the sequence's lock only to look, so opening a sequence, other agent calls and
/// quitting never wait for a long render (#75). Between looks it holds no strong reference either: `close` counts those as app windows.
fn finish_render(core: &AppCore, a: &Value, limit: Duration) -> Result<Value, String> {
    let closed = || "The sequence closed before its effects finished rendering; sequence_open it again".to_string();
    let deadline = Instant::now() + limit;
    let mut watched: Option<Weak<Mutex<SequenceSession>>> = None;
    loop {
        cancel::check().map_err(|e| format!("{e}. Only the wait ended: effects already queued still render"))?;
        if cancel::client_gone() {
            return Err("The client disconnected; the render carries on".into());
        }
        {
            let _gate = core.studio_display.sequence_gate.lock();
            if core.studio_display.is_stopped() {
                return Err("Profile is closing".into());
            }
            let shared = match &watched {
                Some(weak) => weak.upgrade().ok_or_else(closed)?,
                None => find(core, uuid(a, "sequenceId")?)?,
            };
            watched.get_or_insert_with(|| Arc::downgrade(&shared));
            let mut s = shared.lock();
            match s.poll_renders() {
                RenderWait::Finished => {
                    return Ok(video_failures::warn(&s, json!({"effects":s.effect_count(),"rendered":s.effects().filter(|e|e.is_rendered()).count(),"scheduleEntries":s.schedule().entry_count()})));
                }
                RenderWait::Closed => return Err(closed()),
                RenderWait::Waiting if Instant::now() >= deadline => {
                    return Err(format!(
                        "Still rendering after {} s: {} of {} effects left. The render carries on; call sequence_render again to keep waiting",
                        limit.as_secs(),
                        s.unrendered_count(),
                        s.effect_count()
                    ));
                }
                RenderWait::Waiting => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub fn execute(core: &AppCore, name: &str, args: &Value, agent: bool) -> Result<Value, String> {
    // The user's favorites and recents touch no document, so they neither wait for the sequence gate (the window reads
    // them while an agent's long batch holds it) nor report a document change.
    if name == "effects_library" {
        return execute_inner(core, name, args, agent, None);
    }
    // Nor do the window's other reads: the inspector makes one on the main thread after every edit, and the sequence's own lock is
    // enough for it (#76).
    let window_read = !agent && !is_long_output(name) && tools().iter().any(|t| t["name"] == name && t["annotations"]["readOnlyHint"] == true);
    let gate = (!window_read).then(|| core.studio_display.sequence_gate.lock());
    if core.studio_display.is_stopped() {
        return Err("Profile is closing".into());
    }
    let mut result = execute_inner(core, name, args, agent, gate);
    if name == "sequence_render" && result.is_ok() {
        result = finish_render(core, args, RENDER_WAIT);
    }
    if result.is_ok()
        && tools()
            .iter()
            .any(|t| t["name"] == name && t["annotations"]["readOnlyHint"] == false)
    {
        core.studio_display.document_changed(
            name,
            args["sequenceId"].as_str().map(str::to_string).or_else(|| {
                result
                    .as_ref()
                    .ok()
                    .and_then(|v| v["sequenceId"].as_str().map(str::to_string))
            }),
            agent,
        );
    }
    result
}

#[doc(hidden)]
/// Tests only: one effect's render never comes back, so everything that waits for renders keeps waiting.
pub fn hang_renders(shared: &Mutex<SequenceSession>) {
    let mut s = shared.lock();
    // One more is counted as sent than the worker has.
    s.counters.queued.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let effect = s.effects().next().unwrap().id;
    let params = s.effect(effect).unwrap().node.params.clone();
    s.set_params(effect, params);
    let generation = s.effect(effect).unwrap().generation;
    s.queued_generations.insert(effect, generation);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closing_a_window_keeps_a_sequence_the_agent_opened_but_ends_one_it_did_not() {
        let root = std::env::temp_dir().join(format!("studio-window-close-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let id: Uuid = execute(&core, "sequence_create", &json!({"lengthMs":10000}), true).unwrap()["sequenceId"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let owned = find(&core, id).unwrap();
        core.unregister_sequence_session(&owned);
        assert!(find(&core, id).is_ok(), "the agent still holds it");

        let window_only = Arc::new(Mutex::new(SequenceSession::new_untitled(&core.session_environment())));
        core.register_sequence_session(&window_only);
        let window_id = window_only.lock().playback_id();
        assert!(find(&core, window_id).is_ok());
        core.unregister_sequence_session(&window_only);
        assert!(find(&core, window_id).is_err(), "closed in the app, even while its views still hold it");
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    /// Runs a call on its own thread, so one that never returns fails the test instead of hanging it.
    fn within_ten_seconds<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> T {
        let (send, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(call());
        });
        done.recv_timeout(Duration::from_secs(10)).expect("the call returns")
    }

    /// A sequence the agent made, with one Pulse on it.
    fn agent_sequence(core: &AppCore) -> (Value, Arc<Mutex<SequenceSession>>) {
        let target = core.studio_display.execute(core, "element_create", &json!({"name":"Light"}), false).unwrap()["result"]["ids"][0].clone();
        let id = execute(core, "sequence_create", &json!({"lengthMs":10000}), true).unwrap()["sequenceId"].clone();
        let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().type_id.to_string();
        execute(core, "effect_add", &json!({"sequenceId":id,"typeId":pulse,"targetId":target,"startMs":0,"durationMs":400}), true).unwrap();
        let shared = find(core, id.as_str().unwrap().parse().unwrap()).unwrap();
        (id, shared)
    }

    #[test]
    fn closing_or_reloading_an_agents_sequence_releases_its_audio() {
        let root = std::env::temp_dir().join(format!("studio-close-audio-{}", Uuid::new_v4()));
        let core = Arc::new(AppCore::open(root.clone(), true).unwrap());
        let (id, shared) = agent_sequence(&core);
        let session_id = shared.lock().playback_id();
        execute(&core, "sequence_save", &json!({"sequenceId":id,"file":"Song.tim","confirm":true}), true).unwrap();

        // The app's window holds it too: closing the agent's side leaves the audio alone.
        let (output, held) = core.playback.hold_test_audio(session_id);
        let closed = execute(&core, "sequence_close", &json!({"sequenceId":id}), true).unwrap();
        assert_eq!(closed["closed"], false);
        assert!(output.is_open() && held.upgrade().is_some());
        drop(shared);

        let open = |reload: bool| {
            let opened = execute(&core, "sequence_open", &json!({"file":"Song.tim","reload":reload,"confirm":true}), true).unwrap();
            let id = opened["sequenceId"].clone();
            let session = find(&core, id.as_str().unwrap().parse().unwrap()).unwrap().lock().playback_id();
            (id, session)
        };
        let (_, session_id) = open(false);
        let (output, held) = core.playback.hold_test_audio(session_id);
        let (id, session_id) = open(true);
        assert!(!output.is_open() && held.upgrade().is_none(), "reloading keeps the old document's audio");

        let (output, held) = core.playback.hold_test_audio(session_id);
        let closed = execute(&core, "sequence_close", &json!({"sequenceId":id,"confirm":true}), true).unwrap();
        assert_eq!(closed["closed"], true);
        assert!(!output.is_open() && held.upgrade().is_none(), "the closed document's audio is still in memory");
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_agents_sequence_still_renders_after_its_window_closes_and_the_display_changes() {
        let root = std::env::temp_dir().join(format!("studio-render-window-{}", Uuid::new_v4()));
        let core = Arc::new(AppCore::open(root.clone(), true).unwrap());
        let (id, shared) = agent_sequence(&core);
        let settings = Arc::new(vixen_io::settings::ProfileSettings::open(root.join("Settings.xml")));
        let mut window = crate::sequencer::state::SequencerState::with_settings(core.clone(), shared.clone(), settings, root.clone());
        window.finish_close();
        core.unregister_sequence_session(&shared);
        drop(window);
        drop(shared);
        // As saving a preview layout does: every effect renders again.
        let system = core.system.read().clone();
        core.apply_display(system);
        let caller = core.clone();
        let rendered = within_ten_seconds(move || execute(&caller, "sequence_render", &json!({"sequenceId":id}), true)).unwrap();
        assert_eq!(rendered["rendered"], 1);
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_render_wait_ends_when_the_sequence_closes_and_blocks_nothing_meanwhile() {
        let root = std::env::temp_dir().join(format!("studio-render-wait-{}", Uuid::new_v4()));
        let core = Arc::new(AppCore::open(root.clone(), true).unwrap());
        let (id, shared) = agent_sequence(&core);
        execute(&core, "sequence_render", &json!({"sequenceId":id}), true).unwrap();
        // A render that never comes back: one more is counted as sent than the worker has.
        {
            let mut s = shared.lock();
            s.counters.queued.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let effect = s.effects().next().unwrap().id;
            let params = s.effect(effect).unwrap().node.params.clone();
            s.set_params(effect, params);
        }
        let args = json!({"sequenceId":id});
        let error = finish_render(&core, &args, Duration::ZERO).unwrap_err();
        assert!(error.contains("Still rendering") && error.contains("1 of 1"), "{error}");

        let (caller, waiting) = (core.clone(), args.clone());
        let wait = std::thread::spawn(move || finish_render(&caller, &waiting, Duration::from_secs(60)));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!wait.is_finished());
        let caller = core.clone();
        within_ten_seconds(move || execute(&caller, "sequence_create", &json!({"lengthMs":1000}), true)).unwrap();
        assert!(shared.try_lock_for(Duration::from_secs(5)).is_some(), "the wait leaves the sequence free");

        shared.lock().close_video_cache();
        let error = within_ten_seconds(move || wait.join().unwrap()).unwrap_err();
        assert!(error.contains("closed"), "{error}");
        core.studio_display.stop();
        drop(shared);
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cancelling_a_request_ends_a_render_wait_a_preview_and_an_export() {
        let root = std::env::temp_dir().join(format!("studio-cancel-{}", Uuid::new_v4()));
        let core = Arc::new(AppCore::open(root.clone(), true).unwrap());
        let preview = core.studio_display.execute(&core, "preview_create", &json!({"name":"Yard"}), false).unwrap()["result"]["previewId"].clone();
        for (name, extra) in [
            ("sequence_render", json!({})),
            ("preview_sheet", json!({"previewId":preview,"startMs":0,"endMs":1000,"file":"sheet.png","confirm":true})),
            ("sequence_export_fseq", json!({"file":"out.fseq","confirm":true})),
        ] {
            let (id, shared) = agent_sequence(&core);
            execute(&core, "sequence_render", &json!({"sequenceId":id}), true).unwrap();
            hang_renders(&shared);
            let mut args = extra;
            args["sequenceId"] = id;
            let caller = core.clone();
            let call = std::thread::spawn(move || {
                let request = cancel::Request::begin(&caller, "client-1", name, None);
                let result = execute(&caller, name, &args, true);
                request.finish(result.is_ok());
                (result, cancel::check())
            });
            std::thread::sleep(Duration::from_millis(100));
            assert!(!call.is_finished(), "{name}");
            let listed = core.studio_display.activity_snapshot()["requests"][0].clone();
            assert_eq!((&listed["tool"], &listed["cancellable"], &listed["cancelling"]), (&json!(name), &json!(true), &json!(false)));
            let request = listed["id"].as_u64().unwrap();
            assert_eq!(core.studio_display.cancel_request(request, cancel::By::User).unwrap()["cancelling"], true);
            let (result, after) = within_ten_seconds(move || call.join().unwrap());
            let error = result.unwrap_err();
            assert!(error.contains("Cancelled by the user"), "{name}: {error}");
            assert!(after.is_ok(), "the thread's next request starts afresh");
            let snapshot = core.studio_display.activity_snapshot();
            assert_eq!(snapshot["requests"], json!([]));
            let last = snapshot["actions"].as_array().unwrap().last().unwrap().clone();
            assert_eq!((&last["command"], &last["succeeded"], &last["cancelled"]), (&json!(name), &json!(false), &json!(true)));
            assert!(core.studio_display.cancel_request(request, cancel::By::User).is_err(), "already over");
        }
        assert!(!root.join("Export/sheet.png").exists() && !root.join("Export/out.fseq").exists());
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_edit_cannot_be_cancelled_and_a_panicking_request_leaves_the_list() {
        let root = std::env::temp_dir().join(format!("studio-cancel-edit-{}", Uuid::new_v4()));
        let core = Arc::new(AppCore::open(root.clone(), true).unwrap());
        let request = cancel::Request::begin(&core, "client-1", "effect_add", None);
        let id = core.studio_display.running_requests()[0]["id"].as_u64().unwrap();
        assert!(core.studio_display.cancel_request(id, cancel::By::User).unwrap_err().contains("can't be cancelled"));
        assert!(cancel::check().is_ok());
        request.finish(true);
        let caller = core.clone();
        let panicked = std::thread::spawn(move || {
            let _request = cancel::Request::begin(&caller, "client-1", "effect_add", None);
            panic!("boom");
        });
        assert!(panicked.join().is_err());
        assert_eq!(core.studio_display.running_requests(), json!([]));
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_cancelled_music_analysis_stops_at_any_step_and_edits_nothing() {
        let root = std::env::temp_dir().join(format!("studio-cancel-analysis-{}", Uuid::new_v4()));
        let core = Arc::new(AppCore::open(root.clone(), true).unwrap());
        std::fs::create_dir_all(core.paths.media_dir()).unwrap();
        let beats: Vec<f64> = (1..32).map(|i| i as f64 * 500.0).collect();
        click_track(&core.paths.media_dir().join("clicks.wav"), 16.0, &beats, &[]);
        let id = execute(&core, "sequence_create", &json!({"lengthMs":16000,"media":"clicks.wav"}), true).unwrap()["sequenceId"].clone();
        let shared = find(&core, id.as_str().unwrap().parse().unwrap()).unwrap();
        for (name, extra) in [
            ("music_analyze", json!({"media":"clicks.wav"})),
            ("music_rhythm", json!({})),
            ("music_melody", json!({})),
            ("sequence_music_marks", json!({"media":"clicks.wav"})),
            ("sequence_onset_marks", json!({})),
            ("sequence_section_marks", json!({})),
            ("sequence_beat_grid", json!({"action":"write"})),
        ] {
            // Another analysis holds the turn, so the cancel always comes before this one is through.
            let turn = core.studio_display.analysis_gate.lock();
            let mut args = extra;
            args["sequenceId"] = id.clone();
            let caller = core.clone();
            let call = std::thread::spawn(move || {
                let request = cancel::Request::begin(&caller, "client-1", name, None);
                let result = execute(&caller, name, &args, true);
                request.finish(result.is_ok());
                result
            });
            let deadline = Instant::now() + Duration::from_secs(10);
            while !core.studio_display.has_output(shared.lock().playback_id()) {
                assert!(Instant::now() < deadline, "{name} never analysed");
                std::thread::sleep(Duration::from_millis(2));
            }
            let request = core.studio_display.running_requests()[0].clone();
            assert_eq!(request["cancellable"], true, "{name}");
            core.studio_display.cancel_request(request["id"].as_u64().unwrap(), cancel::By::User).unwrap();
            let error = within_ten_seconds(move || call.join().unwrap()).unwrap_err();
            assert!(error.contains("Cancelled by the user"), "{name}: {error}");
            drop(turn);
        }
        assert!(shared.lock().marks().iter().all(|c| c.marks.is_empty()), "nothing was edited");

        // Each step of an analysis by itself, cancelled as it starts.
        let audio = analysis_audio(&core, "clicks.wav").unwrap();
        assert!(!onsets::detect(audio.mono(), audio.sample_rate()).is_empty());
        let token = Arc::new(cancel::Token::default());
        let request = cancel::Request::begin_with(&core, "client-1", "music_analyze", None, token.clone());
        assert!(track(&audio).is_ok());
        token.cancel(cancel::By::Client);
        token.cancel(cancel::By::User);
        assert!(cancel::check().unwrap_err().contains("by the client"), "the first cancel counts");
        assert!(analysis_audio(&core, "clicks.wav").is_err());
        assert!(track(&audio).is_err());
        assert!(onsets::detect(audio.mono(), audio.sample_rate()).is_empty());
        // Work that was cut short never passes for a result.
        let mut gate = Some(core.studio_display.sequence_gate.lock());
        assert!(analyse(&core, None, &mut gate, || Ok(())).unwrap_err().contains("by the client"));
        assert!(gate.is_some());
        drop(gate);
        request.finish(false);

        // An edit that can't be cancelled doesn't hear of its client's cancel.
        let request = cancel::Request::begin_with(&core, "client-1", "effect_add", None, token);
        assert!(cancel::check().is_ok());
        request.finish(true);
        core.studio_display.stop();
        drop(shared);
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    /// #76: an agent edits, then previews. The edit makes the inspector reread the sequence on the main thread, which must not wait for
    /// the preview, and nor must the window's own edits or anything it draws.
    #[test]
    fn the_window_never_waits_for_an_agents_preview_or_export() {
        let root = std::env::temp_dir().join(format!("studio-preview-wait-{}", Uuid::new_v4()));
        let core = Arc::new(AppCore::open(root.clone(), true).unwrap());
        let preview = core.studio_display.execute(&core, "preview_create", &json!({"name":"Yard"}), false).unwrap()["result"]["previewId"].clone();
        for (name, extra) in [
            ("preview_sheet", json!({"previewId":preview,"startMs":0,"endMs":1000,"file":"sheet.png","confirm":true})),
            ("preview_frame", json!({"previewId":preview,"timeMs":0,"file":"frame.png","confirm":true})),
            ("sequence_export_fseq", json!({"file":"out.fseq","confirm":true})),
        ] {
            let (id, shared) = agent_sequence(&core);
            execute(&core, "sequence_render", &json!({"sequenceId":id}), true).unwrap();
            // A render that never comes back.
            {
                let mut s = shared.lock();
                s.counters.queued.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let effect = s.effects().next().unwrap().id;
                let params = s.effect(effect).unwrap().node.params.clone();
                s.set_params(effect, params);
                let generation = s.effect(effect).unwrap().generation;
                s.queued_generations.insert(effect, generation);
            }
            let mut args = extra;
            args["sequenceId"] = id.clone();
            let caller = core.clone();
            let output = std::thread::spawn(move || execute(&caller, name, &args, true));
            std::thread::sleep(Duration::from_millis(100));
            if output.is_finished() {
                panic!("{name} waits for the render, but returned {:?}", output.join().unwrap());
            }

            assert!(shared.try_lock_for(Duration::from_secs(5)).is_some(), "{name} leaves the sequence free");
            for (command, args) in [("sequence_overview", json!({"sequenceId":id})), ("sequence_length", json!({"sequenceId":id,"lengthMs":9000}))] {
                let caller = core.clone();
                within_ten_seconds(move || execute(&caller, command, &args, false)).unwrap();
            }
            // Closing it under the preview would leave a sequence that is neither open nor gone.
            let (caller, close) = (core.clone(), json!({"sequenceId":id,"confirm":true}));
            let error = within_ten_seconds(move || execute(&caller, "sequence_close", &close, true)).unwrap_err();
            assert!(error.contains("still running"), "{error}");

            shared.lock().close_video_cache();
            let error = within_ten_seconds(move || output.join().unwrap()).unwrap_err();
            assert!(error.contains("closed"), "{name}: {error}");
            drop(shared);
            let closed = execute(&core, "sequence_close", &json!({"sequenceId":id,"confirm":true}), true).unwrap();
            assert_eq!(closed["closed"], true, "{name}");
        }
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    /// B158: the analysis is held up by the test, so every command is caught in the middle of it.
    #[test]
    fn a_music_analysis_leaves_the_window_free_to_edit() {
        let root = std::env::temp_dir().join(format!("studio-analysis-gate-{}", Uuid::new_v4()));
        let core = Arc::new(AppCore::open(root.clone(), true).unwrap());
        std::fs::create_dir_all(core.paths.media_dir()).unwrap();
        let beats: Vec<f64> = (1..32).map(|i| i as f64 * 500.0).collect();
        click_track(&core.paths.media_dir().join("clicks.wav"), 16.0, &beats, &[]);
        let source = root.join("Source.tim");
        {
            let mut other = SequenceSession::new_untitled(&core.session_environment());
            other.set_length(TimeSpan::from_ms(16000.0));
            let mut hits = MarkCollection { name: "Hits".into(), ..Default::default() };
            hits.marks = vec![Mark::new(TimeSpan::from_ms(1010.0))];
            other.set_marks(vec![hits]);
            other.save(Some(&source)).unwrap();
        }
        let start = |name: &'static str, extra: Value| {
            let id = execute(&core, "sequence_create", &json!({"lengthMs":16000,"media":"clicks.wav"}), true).unwrap()["sequenceId"].clone();
            let shared = find(&core, id.as_str().unwrap().parse().unwrap()).unwrap();
            let session = shared.lock().playback_id();
            let mut args = extra;
            args["sequenceId"] = id.clone();
            let caller = core.clone();
            let call = std::thread::spawn(move || execute(&caller, name, &args, true));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !core.studio_display.has_output(session) {
                if call.is_finished() {
                    panic!("{name} never analysed: {:?}", call.join().unwrap());
                }
                assert!(Instant::now() < deadline, "{name} never let go of the gate");
                std::thread::sleep(Duration::from_millis(2));
            }
            (id, shared, call)
        };

        for (name, extra) in [
            ("music_analyze", json!({"media":"clicks.wav"})),
            ("music_rhythm", json!({})),
            ("music_melody", json!({})),
            ("sequence_music_marks", json!({"media":"clicks.wav"})),
            ("sequence_onset_marks", json!({})),
            ("sequence_section_marks", json!({})),
            ("sequence_beat_grid", json!({"action":"write"})),
            ("marks_import_from_sequence", json!({"path":source,"grid":"16th"})),
            ("effects_port_from_sequence", json!({"path":source,"grid":"16th"})),
        ] {
            let turn = core.studio_display.analysis_gate.lock();
            let (id, shared, call) = start(name, extra);
            let (caller, edit) = (core.clone(), json!({"sequenceId":id,"lengthMs":15000}));
            within_ten_seconds(move || execute(&caller, "sequence_length", &edit, false)).unwrap();
            let caller = core.clone();
            within_ten_seconds(move || crate::studio_live::set_allowed_locally(&caller, false));
            let (caller, close) = (core.clone(), json!({"sequenceId":id,"confirm":true}));
            let error = within_ten_seconds(move || execute(&caller, "sequence_close", &close, true)).unwrap_err();
            assert!(error.contains("still running"), "{name}: {error}");
            assert!(!call.is_finished(), "{name}");
            drop(turn);
            let result = call.join().unwrap();
            // The source has no effects to port; that is only found out after the analysis.
            if name != "effects_port_from_sequence" {
                result.unwrap_or_else(|e| panic!("{name}: {e}"));
            }
            assert_eq!(shared.lock().length().total_ms(), 15000.0, "{name} keeps the edit made meanwhile");
            drop(shared);
            let closed = execute(&core, "sequence_close", &json!({"sequenceId":id,"confirm":true}), true).unwrap();
            assert_eq!(closed["closed"], true, "{name}");
        }

        // A grid written during the analysis is the one a correction starts from.
        let turn = core.studio_display.analysis_gate.lock();
        let (id, shared, call) = start("sequence_beat_grid", json!({"action":"shift","shiftMs":20}));
        let given: Vec<f64> = (0..12).map(|i| 1000.0 + i as f64 * 1000.0).collect();
        execute(&core, "sequence_beat_grid", &json!({"sequenceId":id,"action":"write","beatsMs":given}), true).unwrap();
        drop(turn);
        let shifted = call.join().unwrap().unwrap();
        assert_eq!((&shifted["base"], &shifted["beats"], &shifted["firstDownbeatMs"]), (&json!("marks"), &json!(12), &json!(1020.0)), "{shifted}");

        // Closed in the app, or the profile closed, during the analysis: nothing is edited.
        let turn = core.studio_display.analysis_gate.lock();
        let marks = shared.lock().marks().len();
        let (_, closing, call) = start("sequence_music_marks", json!({"media":"clicks.wav"}));
        let session = closing.lock().playback_id();
        core.studio_display.owned_sequences.lock().remove(&session);
        core.unregister_sequence_session(&closing);
        drop(turn);
        assert!(call.join().unwrap().unwrap_err().contains("closed during the analysis"));
        assert!(closing.lock().marks().iter().all(|c| !c.name.starts_with("Music")));

        let turn = core.studio_display.analysis_gate.lock();
        let (_, stopped, call) = start("sequence_music_marks", json!({"media":"clicks.wav"}));
        let caller = core.clone();
        within_ten_seconds(move || caller.studio_display.stop());
        drop(turn);
        assert_eq!(call.join().unwrap().unwrap_err(), "Profile is closing");
        assert!(stopped.lock().marks().iter().all(|c| !c.name.starts_with("Music")));
        assert_eq!(shared.lock().marks().len(), marks);
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_window_reads_a_sequence_while_an_agent_call_holds_the_gate() {
        let root = std::env::temp_dir().join(format!("studio-window-read-{}", Uuid::new_v4()));
        let core = Arc::new(AppCore::open(root.clone(), true).unwrap());
        let (id, _shared) = agent_sequence(&core);
        let gate = core.studio_display.sequence_gate.lock();
        let caller = core.clone();
        let read = within_ten_seconds(move || execute(&caller, "sequence_overview", &json!({"sequenceId":id}), false)).unwrap();
        assert_eq!(read["lengthMs"], 10000.0);
        drop(gate);
        core.studio_display.stop();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn motifs_vary_per_mark_save_by_name_and_undo_in_one_step() {
        let root = std::env::temp_dir().join(format!("studio-motifs-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let element = |name: &str| {
            let id = core.studio_display.execute(&core, "element_create", &json!({"name":name}), false).unwrap()["result"]["ids"][0].clone();
            core.studio_display.execute(&core, "element_color", &json!({"id":id,"mode":"rgb"}), false).unwrap();
            id
        };
        let (a, b) = (element("Left"), element("Right"));
        // Profiles often link folders elsewhere (the Media folder); saved motifs still work.
        std::os::unix::fs::symlink(std::env::temp_dir(), root.join("Linked")).unwrap();
        let run = |name: &str, args: Value| execute(&core, name, &args, true).unwrap();
        let fail = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_err();
        let id = run("sequence_create", json!({"lengthMs":4000}))["sequenceId"].clone();
        let hits = run("marks_create", json!({"sequenceId":id,"name":"Hits","timesMs":[0,500,1000,1500],"texts":["1","0.5","0.75","1"]}));
        let hits_id = hits["id"].as_str().map(str::to_string).unwrap_or_else(|| {
            run("sequence_marks", json!({"sequenceId":id})).as_array().unwrap().iter().find(|c| c["name"] == "Hits").unwrap()["id"].as_str().unwrap().to_string()
        });
        let sets = json!([{"targetId":a},{"targetId":b}]);
        let dry = |motif: &str, extra: Value| {
            let mut args = json!({"sequenceId":id,"markCollection":"Hits","motif":motif,"targetSets":sets,"dryRun":true});
            args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            run("motif_place", args)
        };
        let count = || run("sequence_status", json!({"sequenceId":id}))["effects"].as_u64().unwrap();

        // swoosh_glow: a swoosh then a glow per mark, alternating sets and swoosh direction, colours from the palette.
        let plan = dry("swoosh_glow", json!({"palette":["#ff0000","#0000ff"]}));
        assert_eq!((plan["events"].as_u64(), plan["total"].as_u64()), (Some(4), Some(8)), "{plan}");
        let effects = plan["effects"].as_array().unwrap();
        let swooshes: Vec<&Value> = effects.iter().filter(|e| e["step"] == 0).collect();
        assert_eq!(swooshes.iter().map(|e| e["target"].as_str().unwrap()).collect::<Vec<_>>(), ["Left", "Right", "Left", "Right"]);
        assert_eq!(swooshes.iter().map(|e| e["params"]["ReverseDirection"].as_bool().unwrap()).collect::<Vec<_>>(), [false, true, false, true]);
        assert_eq!(swooshes[1]["params"]["ColorGradient"], json!(["#0000ff"]));
        assert_eq!((swooshes[0]["startMs"].as_f64(), swooshes[0]["durationMs"].as_f64()), (Some(0.0), Some(175.0)));
        let glow = effects.iter().find(|e| e["step"] == 1 && e["mark"] == 0).unwrap();
        assert_eq!((glow["effect"].as_str(), glow["startMs"].as_f64(), glow["durationMs"].as_f64()), (Some("Pulse"), Some(175.0), Some(325.0)));
        // The last mark holds the median gap; maxMs caps every hold.
        let last = effects.iter().find(|e| e["step"] == 1 && e["mark"] == 3).unwrap();
        assert_eq!(last["durationMs"].as_f64(), Some(325.0));
        let capped = dry("pingpong", json!({"maxMs":200}));
        assert!(capped["effects"].as_array().unwrap().iter().all(|e| e["durationMs"].as_f64().unwrap() <= 200.0), "{capped}");
        assert_eq!(count(), 0, "a dry run adds nothing");

        // ramp raises the level from the first mark to the last.
        let ramped = dry("pingpong", json!({"ramp":[50,100]}));
        let factors: Vec<f64> = ramped["effects"].as_array().unwrap().iter().map(|e| e["levelFactor"].as_f64().unwrap_or(1.0)).collect();
        assert_eq!(factors.len(), 4);
        assert!((factors[0] - 0.5).abs() < 1e-9 && (factors[3] - 1.0).abs() < 1e-9 && factors[1] < factors[2], "{factors:?}");
        // Bands step per mark; a step shifted before the first mark is skipped.
        let hop = dry("hop", json!({}));
        let froms: Vec<f64> = hop["effects"].as_array().unwrap().iter().map(|e| e["params"]["fromPct"].as_f64().unwrap()).collect();
        assert_eq!(froms, [0.0, 35.0, 70.0, 0.0]);
        assert_eq!(dry("climb", json!({}))["total"], 7);
        // march is one Bars across the run, stepping on the motif's own mark collection.
        let march = dry("march", json!({}));
        assert_eq!(march["total"], 2, "one per target set: {march}");
        let bars = &march["effects"][0];
        assert_eq!((bars["effect"].as_str(), bars["startMs"].as_f64(), bars["durationMs"].as_f64()), (Some("Bars"), Some(0.0), Some(2000.0)));
        assert_eq!(bars["params"]["MarkCollectionId"], json!(hits_id));
        assert_eq!(bars["params"]["Colors"], json!([["#ff0000"], ["#ffffff"]]));

        // Placing for real is one undo step.
        let placed = run("motif_place", json!({"sequenceId":id,"markCollection":"Hits","motif":"slam","targetSets":sets}));
        assert_eq!(placed["effectIds"].as_array().unwrap().len(), 16, "{placed}");
        assert_eq!(count(), 16);
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(count(), 0, "one undo removes the whole motif");
        for motif in ["train", "stab_run", "climb", "march"] {
            run("motif_place", json!({"sequenceId":id,"markCollection":"Hits","motif":motif,"targetSets":sets}));
        }
        assert!(count() > 0);

        // Agents save their own recipes by name.
        let recipe = json!({"palette":["#00ff00"],"steps":[{"effect":"set level","length":0.5,"params":{"IntensityLevel":0.4},"stepParams":{"IntensityLevel":0.2},"stepWrap":3},{"effect":"Pulse","set":"all","start":0.5,"length":0.5}]});
        run("motif_save", json!({"name":"big hit","recipe":recipe}));
        assert!(fail("motif_save", json!({"name":"big hit","recipe":recipe})).contains("replace:true"));
        assert!(fail("motif_save", json!({"name":"March","recipe":recipe})).contains("built-in"));
        assert!(fail("motif_save", json!({"name":"x","recipe":{"steps":[{"effect":"Wipe","params":{"Nope":1}}]}})).contains("Nope"));
        run("motif_save", json!({"name":"big hit","recipe":recipe,"replace":true}));
        let listed = run("motif_list", json!({}));
        let mine = listed["motifs"].as_array().unwrap().iter().find(|m| m["name"] == "big hit").unwrap().clone();
        assert_eq!((mine["builtIn"].as_bool(), &mine["recipe"]), (Some(false), &recipe));
        assert_eq!(listed["motifs"].as_array().unwrap().iter().filter(|m| m["builtIn"] == true).count(), 8);
        let saved = run("motif_place", json!({"sequenceId":id,"markCollection":"Hits","motif":"Big Hit","targetSets":sets,"dryRun":true}));
        let levels: Vec<f64> = saved["effects"].as_array().unwrap().iter().filter(|e| e["step"] == 0).map(|e| e["params"]["IntensityLevel"].as_f64().unwrap()).collect();
        assert!(levels.iter().zip([0.4, 0.6, 0.8, 0.4]).all(|(l, w)| (l - w).abs() < 1e-9), "{levels:?}");
        assert_eq!(saved["total"], 12, "4 stabs plus a Pulse on both sets per mark");
        assert!(fail("motif_delete", json!({"name":"big hit"})).contains("confirm"));
        assert!(fail("motif_delete", json!({"name":"climb","confirm":true})).contains("built-in"));
        run("motif_delete", json!({"name":"big hit","confirm":true}));
        assert!(fail("motif_place", json!({"sequenceId":id,"markCollection":"Hits","motif":"big hit","targetSets":sets})).contains("Unknown motif"));

        // Inline recipes, checked against the target sets.
        let inline = json!({"steps":[{"effect":"Pulse","set":2}]});
        assert!(fail("motif_place", json!({"sequenceId":id,"markCollection":"Hits","recipe":inline,"targetSets":sets})).contains("uses set 2"));
        assert!(fail("motif_place", json!({"sequenceId":id,"markCollection":"Hits","targetSets":sets})).contains("exactly one of motif or recipe"));
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn rapid_agent_edits_schedule_each_effect_once() {
        let root = std::env::temp_dir().join(format!("studio-rapid-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let group = core.studio_display
            .execute(&core, "element_template", &json!({"kind":"megatree","name":"Tree","count":4,"pixels":50}), false)
            .unwrap()["result"]["id"]
            .clone();
        let run = |name: &str, args: Value| execute(&core, name, &args, true).unwrap();
        let id = run("sequence_create", json!({"lengthMs":60000}))["sequenceId"].clone();
        let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().type_id.to_string();
        // One effect's entries, measured alone after its render has finished.
        run("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetId":group,"startMs":0,"durationMs":400}));
        let one = run("sequence_render", json!({"sequenceId":id}))["scheduleEntries"].as_u64().unwrap();
        assert!(one > 0);
        // Back-to-back edits, as an agent sends them, without waiting for renders in between.
        for i in 1..120u64 {
            run("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetId":group,"startMs":i*450,"durationMs":400}));
        }
        let all = run("sequence_render", json!({"sequenceId":id}));
        assert_eq!(all["rendered"], 120);
        assert_eq!(all["scheduleEntries"].as_u64().unwrap(), one * 120, "every effect is scheduled exactly once");
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn shared_length_layers_effects_and_parameter_undo() {
        let root = std::env::temp_dir().join(format!("studio-sequence-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let target = core
            .studio_display
            .execute(&core, "element_create", &json!({"name":"Pixel"}), false)
            .unwrap()["result"]["ids"][0]
            .clone();
        core.studio_display
            .execute(
                &core,
                "element_color",
                &json!({"id":target,"mode":"rgb"}),
                false,
            )
            .unwrap();
        let run = |name: &str, args: Value| execute(&core, name, &args, true).unwrap();
        let id = run("sequence_create", json!({"lengthMs":30000}))["sequenceId"].clone();
        run("sequence_length", json!({"sequenceId":id,"lengthMs":40000}));
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(
            run("sequence_status", json!({"sequenceId":id}))["lengthMs"],
            30000.0
        );
        let layers = run("sequence_layers", json!({"sequenceId":id}))
            .as_array()
            .unwrap()
            .len();
        run("layer_create", json!({"sequenceId":id,"name":"Overlay"}));
        assert_eq!(
            run("sequence_layers", json!({"sequenceId":id}))
                .as_array()
                .unwrap()
                .len(),
            layers + 1
        );
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(
            run("sequence_layers", json!({"sequenceId":id}))
                .as_array()
                .unwrap()
                .len(),
            layers
        );
        // #66: any mixing filter, configured, and changed afterwards on the same Undo.
        let overlay = run("layer_create", json!({"sequenceId":id,"name":"Envelope","filter":"intensityOverlay"}))["layerId"].clone();
        let find = |layer: &Value| {
            run("sequence_layers", json!({"sequenceId":id})).as_array().unwrap().iter().find(|l| l["id"] == *layer).cloned().unwrap()
        };
        assert_eq!(find(&overlay)["filterType"], "intensityOverlay");
        assert_eq!(find(&overlay)["filter"], "Intensity Overlay");
        run("layer_set_filter", json!({"sequenceId":id,"layerId":overlay,"filter":"lumaKey","settings":{"lowerLimit":0.25,"upperLimit":0.75}}));
        assert_eq!(find(&overlay)["settings"], json!({"lowerLimit":0.25,"upperLimit":0.75}));
        run("layer_set_filter", json!({"sequenceId":id,"layerId":overlay,"settings":{"upperLimit":0.5}}));
        assert_eq!(find(&overlay)["settings"], json!({"lowerLimit":0.25,"upperLimit":0.5}));
        run("sequence_undo", json!({"sequenceId":id}));
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(find(&overlay)["filterType"], "intensityOverlay");
        let default = run("sequence_layers", json!({"sequenceId":id})).as_array().unwrap().iter().find(|l| l["isDefault"] == true).unwrap()["id"].clone();
        assert!(execute(&core, "layer_set_filter", &json!({"sequenceId":id,"layerId":default,"filter":"mask"}), true).is_err());
        assert!(execute(&core, "layer_create", &json!({"sequenceId":id,"name":"Bad","filter":"mask","settings":{"lowerLimit":0.1}}), true).is_err());
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(run("sequence_layers", json!({"sequenceId":id})).as_array().unwrap().len(), layers);
        let desc = *vixen_effect_registry::all()
            .iter()
            .find(|d| d.name == "Pulse")
            .unwrap();
        let effect=run("effect_add",json!({"sequenceId":id,"typeId":desc.type_id.to_string(),"targetId":target,"startMs":100,"durationMs":500}))["effectId"].clone();
        let parameter = desc
            .params
            .iter()
            .find(|p| matches!(p.kind, vixen_effects::framework::ParamKind::Curve))
            .unwrap();
        run(
            "effect_set_parameter",
            json!({"sequenceId":id,"effectId":effect,"parameter":parameter.name,"value":[[0,0],[50,100],[100,0]]}),
        );
        let values = run(
            "effect_parameters",
            json!({"sequenceId":id,"effectId":effect}),
        );
        assert!(values["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == parameter.name));
        assert!(execute(
            &core,
            "sequence_save",
            &json!({"sequenceId":id,"file":"../escape.tim","confirm":true}),
            true
        )
        .is_err());
        core.studio_display.stop();
        assert!(execute(
            &core,
            "sequence_length",
            &json!({"sequenceId":id,"lengthMs":50000}),
            true
        )
        .is_err());
        drop(core);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn batch_clear_and_close() {
        let root = std::env::temp_dir().join(format!("studio-batch-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let target = core.studio_display.execute(&core, "element_create", &json!({"name":"Pixel"}), false).unwrap()["result"]["ids"][0].clone();
        let run = |name: &str, args: Value| execute(&core, name, &args, true).unwrap();
        let fail = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_err();
        let id = run("sequence_create", json!({"lengthMs":3_600_000}))["sequenceId"].clone();
        let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().type_id.to_string();
        let curve = json!([[0,0],[50,100],[100,0]]);

        // Inline params on effect_add, kept by one undo/redo.
        let single = run("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetId":target,"startMs":0,"durationMs":400,"params":{"LevelCurve":curve,"ColorGradient":["#ff0000","#0000ff"]}}))["effectId"].clone();
        let level = |effect: &Value| run("effect_parameters", json!({"sequenceId":id,"effectId":effect}))["parameters"].as_array().unwrap().iter().find(|p| p["name"]=="LevelCurve").unwrap()["value"].clone();
        let shaped = level(&single);
        let default = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().params.iter().find(|p| p.name == "LevelCurve").unwrap().default;
        assert_ne!(shaped, crate::studio_params::encode(&default()), "the inline curve was applied");
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(run("sequence_status", json!({"sequenceId":id}))["effects"], 0);
        run("sequence_redo", json!({"sequenceId":id}));
        assert_eq!(level(&single), shaped, "redo restores the inline parameters");
        // sequence_effects reads each effect as VoiceOver does on the timeline (R43).
        let listed = run("sequence_effects", json!({"sequenceId":id}))["effects"][0]["label"].clone();
        assert_eq!(listed, json!("Pulse on Pixel, 0:00.000 to 0:00.400"));
        // Color-array gradients keep evenly spaced stops through every write path.
        let stops = |effect: &Value| {
            let parameters = run("effect_parameters", json!({"sequenceId":id,"effectId":effect}))["parameters"].clone();
            let gradient = parameters.as_array().unwrap().iter().find(|p| p["name"] == "ColorGradient").unwrap()["value"]["colors"].clone();
            gradient.as_array().unwrap().iter().map(|c| c["position"].as_f64().unwrap()).collect::<Vec<_>>()
        };
        assert_eq!(stops(&single), vec![0.0, 1.0], "effect_add params");
        run("effect_set_parameter", json!({"sequenceId":id,"effectId":single,"parameter":"ColorGradient","value":["#ff0000","#00ff00","#0000ff"]}));
        assert_eq!(stops(&single), vec![0.0, 0.5, 1.0], "effect_set_parameter");
        run("effects_batch", json!({"sequenceId":id,"ops":[{"op":"params","effectId":single,"params":{"ColorGradient":["#ff0000","#00ff00"]}}]}));
        assert_eq!(stops(&single), vec![0.0, 1.0], "effects_batch");
        // What effect_parameters reads writes back unchanged through every write path, native stops included (B95).
        let gradient = |effect: &Value| run("effect_parameters", json!({"sequenceId":id,"effectId":effect}))["parameters"].as_array().unwrap().iter().find(|p| p["name"] == "ColorGradient").unwrap()["value"].clone();
        run("effect_set_parameter", json!({"sequenceId":id,"effectId":single,"parameter":"ColorGradient","value":{"colors":[{"color":"#ff0000","position":0},{"color":"#00ff00","position":0.2,"focus":0.3},{"color":"#0000ff","position":1}]}}));
        let uneven = gradient(&single);
        assert_eq!(stops(&single), vec![0.0, 0.2, 1.0], "effect_set_parameter takes the read shape");
        let copy = run("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetId":target,"startMs":1000,"durationMs":400,"params":{"ColorGradient":uneven}}))["effectId"].clone();
        assert_eq!(gradient(&copy), uneven, "effect_add params");
        run("effects_batch", json!({"sequenceId":id,"ops":[{"op":"params","effectId":copy,"params":{"ColorGradient":["#ffffff"]}},{"op":"params","effectId":copy,"params":{"ColorGradient":uneven}}]}));
        assert_eq!(gradient(&copy), uneven, "effects_batch");
        for _ in 0..5 {
            run("sequence_undo", json!({"sequenceId":id}));
        }
        assert!(fail("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetId":target,"startMs":0,"durationMs":400,"params":{"Nope":1}})).contains("Unknown parameter"));
        assert_eq!(run("sequence_status", json!({"sequenceId":id}))["effects"], 1, "a rejected add adds nothing");

        // A show-sized batch: one undo step, one render pass.
        let ops: Vec<Value> = (0..6000u64).map(|i| json!({"op":"add","typeId":pulse,"targetId":target,"startMs":i*500,"durationMs":400,"params":{"LevelCurve":curve}})).collect();
        let started = std::time::Instant::now();
        let batch = run("effects_batch", json!({"sequenceId":id,"ops":ops}));
        let applied = started.elapsed();
        let ids = batch["effectIds"].as_array().unwrap().clone();
        assert_eq!(ids.len(), 6000);
        assert_eq!(batch["effects"], 6001);
        assert_eq!((batch["added"].clone(), batch["removed"].clone(), batch["edited"].clone()), (json!(6000), json!(0), json!(0)));
        assert_eq!(level(&ids[5999]), shaped);
        let render = run("sequence_render", json!({"sequenceId":id}));
        eprintln!("6000-effect batch applied in {applied:?}, rendered in {:?}", started.elapsed());
        assert_eq!(render["rendered"], 6001);
        assert!(applied < std::time::Duration::from_secs(20));
        let undo = run("sequence_status", json!({"sequenceId":id}))["undo"].clone();
        assert_eq!(undo[0], "Batch edit (Agent)");

        // Mixed ops in order, validated first: a bad op changes nothing and names its index.
        let before = run("sequence_status", json!({"sequenceId":id}))["undo"].as_array().unwrap().len();
        let bad = fail("effects_batch", json!({"sequenceId":id,"confirm":true,"ops":[{"op":"delete","effectId":ids[0]},{"op":"timing","effectId":ids[0],"startMs":0,"durationMs":10}]}));
        assert!(bad.starts_with("ops[1]:"), "{bad}");
        assert!(fail("effects_batch", json!({"sequenceId":id,"ops":[{"op":"delete","effectId":ids[0]}]})).contains("confirm"));
        assert!(fail("effects_batch", json!({"sequenceId":id,"ops":[{"op":"delete","effectId":ids[0],"typeId":pulse}]})).contains("does not apply"));
        assert_eq!(run("sequence_status", json!({"sequenceId":id}))["effects"], 6001);
        assert_eq!(run("sequence_status", json!({"sequenceId":id}))["undo"].as_array().unwrap().len(), before);
        let mixed = run("effects_batch", json!({"sequenceId":id,"confirm":true,"ops":[
            {"op":"delete","effectId":ids[0]},{"op":"delete","effectId":ids[1]},
            {"op":"timing","effectId":ids[2],"startMs":5,"durationMs":50},
            {"op":"params","effectId":ids[3],"params":{"LevelCurve":[[0,100],[100,100]]}},
            {"op":"add","typeId":pulse,"targetId":target,"startMs":10,"durationMs":20}]}));
        assert_eq!((mixed["added"].clone(), mixed["removed"].clone(), mixed["edited"].clone(), mixed["changed"].clone(), mixed["effects"].clone()), (json!(1), json!(2), json!(2), json!(2), json!(6000)));
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(run("sequence_status", json!({"sequenceId":id}))["effects"], 6001);
        assert_eq!(level(&ids[3]), shaped);
        let timing = run("sequence_effects", json!({"sequenceId":id}))["effects"].as_array().unwrap().iter().find(|e| e["id"]==ids[2]).unwrap()["startMs"].clone();
        assert_eq!(timing, 1000.0);

        // Ops from a profile file, never outside it or through a link.
        std::fs::create_dir_all(root.join("_show_tools")).unwrap();
        std::fs::write(root.join("_show_tools/spec.json"), json!({"name":"spec","ops":[{"op":"add","typeId":pulse,"targetId":target,"startMs":0,"durationMs":100}]}).to_string()).unwrap();
        assert_eq!(run("effects_batch", json!({"sequenceId":id,"opsFile":"_show_tools/spec.json"}))["effectIds"].as_array().unwrap().len(), 1);
        let outside = root.with_extension("ops.json");
        std::fs::write(&outside, "[]").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link.json")).unwrap();
        assert!(fail("effects_batch", json!({"sequenceId":id,"opsFile":"link.json"})).contains("symlink"));
        assert!(fail("effects_batch", json!({"sequenceId":id,"opsFile":"../x.json"})).contains("relative"));
        assert!(fail("effects_batch", json!({"sequenceId":id,"opsFile":outside.to_string_lossy()})).contains("relative"));
        assert!(fail("effects_batch", json!({"sequenceId":id})).contains("exactly one"));

        // Clear is one undo step.
        assert!(fail("sequence_clear", json!({"sequenceId":id,"confirm":false})).contains("confirm"));
        assert_eq!(run("sequence_clear", json!({"sequenceId":id,"confirm":true}))["removed"], 6002);
        assert_eq!(run("sequence_status", json!({"sequenceId":id}))["effects"], 0);
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(run("sequence_status", json!({"sequenceId":id}))["effects"], 6002);

        // Close: unsaved changes need confirm; afterwards the document is gone.
        assert!(fail("sequence_close", json!({"sequenceId":id})).contains("Unsaved"));
        assert_eq!(run("sequence_close", json!({"sequenceId":id,"confirm":true})), json!({"closed":true,"openInApp":false}));
        assert!(fail("sequence_status", json!({"sequenceId":id})).contains("not open"));
        // A window's hold keeps it open in the app.
        let kept = run("sequence_create", json!({"lengthMs":1000}))["sequenceId"].clone();
        let window = find(&core, Uuid::parse_str(kept.as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(run("sequence_close", json!({"sequenceId":kept})), json!({"closed":false,"openInApp":true}));
        assert!(core.studio_display.owned_sequences.lock().is_empty());
        drop(window);
        assert!(fail("sequence_status", json!({"sequenceId":kept})).contains("not open"));

        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_file(outside);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn scratch_saves_skip_backups_and_open_reads_paths_and_reloads() {
        let root = std::env::temp_dir().join(format!("studio-scratch-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let run = |name: &str, args: Value| execute(&core, name, &args, true).unwrap();
        let fail = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_err();
        let sequence_dir = core.paths.sequence_dir();
        let scratch_dir = sequence_dir.join(".scratch");
        let id = run("sequence_create", json!({"lengthMs":1000}))["sequenceId"].clone();

        // Scratch saves land in Sequence/.scratch, never beside the user's sequences, and backup:false keeps no copies.
        let saved = run("sequence_save", json!({"sequenceId":id,"file":"_preview.tim","scratch":true,"backup":false,"confirm":true}));
        assert_eq!(PathBuf::from(saved["path"].as_str().unwrap()), scratch_dir.canonicalize().unwrap().join("_preview.tim"));
        assert!(!sequence_dir.join("_preview.tim").exists());
        let scratch_id = saved["sequenceId"].clone();
        run("sequence_length", json!({"sequenceId":scratch_id,"lengthMs":2000}));
        run("sequence_save", json!({"sequenceId":scratch_id,"file":"_preview.tim","scratch":true,"backup":false,"confirm":true}));
        assert!(!scratch_dir.join("auto_backup").exists(), "backup:false copies nothing into auto_backup");
        assert!(std::fs::read_dir(sequence_dir.join("auto_backup")).map_or(true, |mut d| d.next().is_none()));
        assert_eq!(run("sequence_status", json!({"sequenceId":scratch_id}))["modified"], false);
        // The default still keeps Vixen's backup, inside the hidden folder.
        run("sequence_length", json!({"sequenceId":scratch_id,"lengthMs":3000}));
        run("sequence_save", json!({"sequenceId":scratch_id,"file":"_preview.tim","scratch":true,"confirm":true}));
        assert_eq!(std::fs::read_dir(scratch_dir.join("auto_backup")).unwrap().count(), 1);
        assert!(fail("sequence_save", json!({"sequenceId":id,"file":"../x.tim","scratch":true,"confirm":true})).contains("filename"));

        // Reopening by scratch name attaches; reload reads the file again under the same ID, and guards unsaved edits.
        let opened = run("sequence_open", json!({"file":"_preview.tim","scratch":true}));
        assert_eq!((opened["sequenceId"].clone(), opened["alreadyOpen"].clone()), (scratch_id.clone(), json!(true)));
        run("sequence_length", json!({"sequenceId":scratch_id,"lengthMs":9000}));
        assert!(fail("sequence_open", json!({"file":"_preview.tim","scratch":true,"reload":true})).contains("Unsaved"));
        let reloaded = run("sequence_open", json!({"file":"_preview.tim","scratch":true,"reload":true,"confirm":true}));
        assert_eq!((reloaded["sequenceId"].clone(), reloaded["alreadyOpen"].clone(), reloaded["reloaded"].clone()), (scratch_id.clone(), json!(false), json!(true)));
        assert_eq!(run("sequence_status", json!({"sequenceId":scratch_id}))["lengthMs"], 3000.0);
        // A window's hold keeps the document; reload refuses rather than swapping it under the app.
        let window = find(&core, Uuid::parse_str(scratch_id.as_str().unwrap()).unwrap()).unwrap();
        assert!(fail("sequence_open", json!({"file":"_preview.tim","scratch":true,"reload":true})).contains("window"));
        drop(window);

        // An absolute path outside the profile opens in place; links, relative paths and the original archive are refused.
        let outside = root.with_extension("builds");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::copy(scratch_dir.join("_preview.tim"), outside.join("Build.tim")).unwrap();
        let build = outside.join("Build.tim").canonicalize().unwrap();
        let external = run("sequence_open", json!({"file":build.to_string_lossy()}));
        assert_eq!(PathBuf::from(external["path"].as_str().unwrap()), build);
        assert_eq!(external["alreadyOpen"], false);
        std::os::unix::fs::symlink(&build, outside.join("Link.tim")).unwrap();
        assert!(fail("sequence_open", json!({"file":outside.join("Link.tim").to_string_lossy()})).contains("symlink"));
        assert!(fail("sequence_open", json!({"file":format!("{}/../Build.tim", outside.display())})).contains(".."));
        assert!(fail("sequence_open", json!({"file":build.to_string_lossy(),"scratch":true})).contains("filename"));
        let original = outside.join("vixen-show-original");
        std::fs::create_dir_all(&original).unwrap();
        std::fs::copy(&build, original.join("Show.tim")).unwrap();
        assert!(fail("sequence_open", json!({"file":original.join("Show.tim").to_string_lossy()})).contains("original"));
        assert!(!sequence_dir.join("Build.tim").exists(), "opening by path copies nothing into the profile");

        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(outside);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn agent_edits_note_the_effects_an_open_window_flashes() {
        let root = std::env::temp_dir().join(format!("studio-flash-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let tree = core.studio_display
            .execute(&core, "element_template", &json!({"kind":"megatree","name":"Tree","count":4,"pixels":10}), false)
            .unwrap()["result"]["id"]
            .clone();
        let agent = |name: &str, args: Value| execute(&core, name, &args, true).unwrap();
        let user = |name: &str, args: Value| execute(&core, name, &args, false).unwrap();
        let id = agent("sequence_create", json!({"lengthMs":10_000}))["sequenceId"].clone();
        let session = find(&core, Uuid::parse_str(id.as_str().unwrap()).unwrap()).unwrap();
        let flashing = |since: u64| {
            let (revision, ids) = session.lock().studio_agent_flash().since(since);
            (revision, ids.iter().map(|e| e.0).collect::<Vec<_>>())
        };
        let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().type_id.to_string();
        let add = |run: &dyn Fn(&str, Value) -> Value, start: u64| {
            run("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetId":tree,"startMs":start,"durationMs":200}))["effectId"].as_u64().unwrap()
        };

        // The user's own edits never flash.
        let mine = add(&user, 0);
        assert_eq!(flashing(0), (0, vec![]));
        // An agent's added effect flashes, and so does one it changes.
        let theirs = add(&agent, 400);
        assert_eq!(flashing(0), (1, vec![theirs]));
        agent("effect_timing", json!({"sequenceId":id,"effectId":mine,"startMs":1000,"durationMs":300}));
        assert_eq!(flashing(1), (2, vec![mine]));
        // A batch notes every effect it adds or changes, as one revision; deleted ones have nothing to flash.
        let batch = agent("effects_batch", json!({"sequenceId":id,"ops":[
            {"op":"add","typeId":pulse,"targetId":tree,"startMs":2000,"durationMs":200},
            {"op":"timing","effectId":theirs,"startMs":500,"durationMs":200},
            {"op":"delete","effectId":mine}],"confirm":true}));
        let mut expected = vec![batch["effectIds"][0].as_u64().unwrap(), theirs];
        expected.sort_unstable();
        assert_eq!(flashing(2), (3, expected));
        // Undo is the user's, so it notes nothing.
        user("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(flashing(3), (3, vec![]));
        drop(session);
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn several_targets_and_slices_add_one_effect_each_in_one_undo_step() {
        let root = std::env::temp_dir().join(format!("studio-targets-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let tree = core.studio_display
            .execute(&core, "element_template", &json!({"kind":"megatree","name":"Tree","count":8,"pixels":10}), false)
            .unwrap()["result"]["id"]
            .clone();
        let strings: Vec<String> = {
            let system = core.system.read();
            let node = system.tree.find(&Uuid::parse_str(tree.as_str().unwrap()).unwrap()).unwrap();
            system.tree.node(node).children.iter().map(|c| system.tree.node(*c).id.to_string()).collect()
        };
        assert_eq!(strings.len(), 8);
        let run = |name: &str, args: Value| execute(&core, name, &args, true).unwrap();
        let fail = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_err();
        let id = run("sequence_create", json!({"lengthMs":10_000}))["sequenceId"].clone();
        let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().type_id.to_string();
        let targets_of = |ids: &Value| -> Vec<String> {
            let effects = run("sequence_effects", json!({"sequenceId":id}))["effects"].as_array().unwrap().clone();
            ids.as_array().unwrap().iter().map(|e| effects.iter().find(|x| x["id"] == *e).unwrap()["targets"][0].as_str().unwrap().to_string()).collect()
        };

        // targetIds: one effect per target, one undo step.
        let added = run("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetIds":&strings[..4],"startMs":0,"durationMs":200,"params":{"LevelCurve":[[0,100],[100,0]]}}));
        assert_eq!(targets_of(&added["effectIds"]), strings[..4].to_vec());
        assert_eq!(added["effectId"], added["effectIds"][0]);
        assert_eq!(run("sequence_status", json!({"sequenceId":id}))["undo"][0], "Add effects (Agent)");
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(run("sequence_status", json!({"sequenceId":id}))["effects"], 0, "one undo removes every target's effect");

        // targetSlice: alternating halves, and a range, without touching the display.
        let revision = core.studio_display.snapshot(&core)["revision"].clone();
        let even = run("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetSlice":{"groupId":tree,"every":2},"startMs":0,"durationMs":200}));
        assert_eq!(targets_of(&even["effectIds"]), vec![strings[0].clone(), strings[2].clone(), strings[4].clone(), strings[6].clone()]);
        let odd = run("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetSlice":{"groupId":tree,"every":2,"offset":1},"startMs":200,"durationMs":200}));
        assert_eq!(targets_of(&odd["effectIds"]), vec![strings[1].clone(), strings[3].clone(), strings[5].clone(), strings[7].clone()]);
        let range = run("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetSlice":{"groupId":tree,"strings":[3,5]},"startMs":400,"durationMs":200}));
        assert_eq!(targets_of(&range["effectIds"]), strings[2..5].to_vec());
        assert_eq!(core.studio_display.snapshot(&core)["revision"].clone(), revision, "slicing leaves the display alone");

        // Bad targets add nothing.
        let before = run("sequence_status", json!({"sequenceId":id}))["effects"].clone();
        assert!(fail("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetId":strings[0],"targetIds":[strings[1]],"startMs":0,"durationMs":200})).contains("exactly one"));
        assert!(fail("effect_add", json!({"sequenceId":id,"typeId":pulse,"startMs":0,"durationMs":200})).contains("exactly one"));
        assert!(fail("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetIds":[strings[1],strings[1]],"startMs":0,"durationMs":200})).contains("twice"));
        assert!(fail("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetIds":[strings[1],Uuid::new_v4().to_string()],"startMs":0,"durationMs":200})).contains("not found"));
        assert!(fail("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetSlice":{"groupId":tree,"strings":[5,9]},"startMs":0,"durationMs":200})).contains("has 8"));
        assert!(fail("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetSlice":{"groupId":tree,"every":2,"offset":2},"startMs":0,"durationMs":200})).contains("offset"));
        assert_eq!(run("sequence_status", json!({"sequenceId":id}))["effects"], before);

        // Batch adds and bands take the same targets; effectIds follow op order, then target order.
        let batch = run("effects_batch", json!({"sequenceId":id,"ops":[
            {"op":"add","typeId":pulse,"targetSlice":{"groupId":tree,"strings":[1,2]},"startMs":1000,"durationMs":100},
            {"op":"band","targetId":tree,"startMs":1000,"durationMs":500,"fromPct":40,"toPct":60,"color":"#00ff00"},
            {"op":"band","targetIds":[strings[0],strings[1]],"startMs":2000,"durationMs":500,"fromPct":0,"toPct":25}]}));
        let ids = batch["effectIds"].as_array().unwrap();
        assert_eq!(ids.len(), 5);
        assert_eq!(targets_of(&batch["effectIds"]), vec![strings[0].clone(), strings[1].clone(), tree.as_str().unwrap().to_string(), strings[0].clone(), strings[1].clone()]);
        let band = run("effect_parameters", json!({"sequenceId":id,"effectId":ids[2]}))["parameters"].as_array().unwrap().clone();
        let param = |n: &str| band.iter().find(|p| p["name"] == n).unwrap()["value"].clone();
        assert_eq!(param("WipeMovement"), "Movement");
        assert_eq!(param("Direction"), "Vertical");
        assert!(fail("effects_batch", json!({"sequenceId":id,"ops":[{"op":"band","targetId":tree,"startMs":0,"durationMs":100,"fromPct":50,"toPct":50}]})).contains("ops[0]"));
        assert!(fail("effects_batch", json!({"sequenceId":id,"ops":[{"op":"band","typeId":pulse,"targetId":tree,"startMs":0,"durationMs":100,"fromPct":0,"toPct":50}]})).contains("typeId does not apply"));
        let single = run("effect_band", json!({"sequenceId":id,"targetId":tree,"startMs":3000,"durationMs":500,"fromPct":10,"toPct":30,"level":50}));
        assert_eq!(single["effectIds"].as_array().unwrap().len(), 1);
        run("sequence_render", json!({"sequenceId":id}));

        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    /// Renders band_params on a megatree-like grid and checks that exactly the requested height range lights.
    #[test]
    fn band_lights_the_requested_rows_and_holds_still() {
        use vixen_core::element::{property_ids, PropertyData, PropertyInstance};
        let wipe = vixen_effect_registry::all().iter().find(|d| d.name == "Wipe").unwrap();
        assert_eq!(vixen_effect_registry::all().iter().filter(|d| d.name == "Wipe").count(), 1);
        for (pixels, spacing) in [(50usize, 2i32), (37, 3), (100, 1), (24, 5), (28, 7)] {
            let mut tree = vixen_core::ElementTree::new();
            let group = vixen_effects::testing::grid(&mut tree, "T", 6, pixels);
            let mut located = Vec::new();
            for (s, string) in tree.node(group).children.clone().into_iter().enumerate() {
                for (p, leaf) in tree.node(string).children.clone().into_iter().enumerate() {
                    // Pixel 0 at the top, as preview coordinates grow downward.
                    let (x, y) = (10 + s as i32 * 4, 20 + p as i32 * spacing);
                    tree.node_mut(leaf).properties.push(PropertyInstance { type_id: property_ids::LOCATION, instance_id: Uuid::new_v4(), data: PropertyData::Location { x, y, z: 0 } });
                    located.push((tree.node(leaf).element_id.unwrap(), y));
                }
            }
            let max_y = located.iter().map(|l| l.1).max().unwrap();
            let height = (max_y - 20) as f64;
            for (from, to) in [(40.0, 60.0), (0.0, 20.0), (80.0, 100.0), (10.0, 90.0), (0.0, 100.0), (45.0, 50.0), (0.0, 34.0), (87.0, 100.0), (34.0, 100.0), (0.0, 99.0), (1.0, 100.0)] {
                // A whole-height band is two Wipes; the lights are lit where any of them is.
                let outs: Vec<_> = band_params(from, to, "#ff0000", 100.0)
                    .iter()
                    .map(|band| {
                        let values = parameter_values(wipe, band).unwrap();
                        vixen_effects::testing::render_with(wipe, &tree, &[group], 1000, |p| {
                            for (name, value) in values {
                                p.set(name, value);
                            }
                        })
                    })
                    .collect();
                assert_eq!(outs.len(), if from == 0.0 && to == 100.0 { 2 } else { 1 });
                let lit_at = |ms: f64| -> Vec<f64> {
                    let mut rows: Vec<f64> = located
                        .iter()
                        .filter(|(e, _)| outs.iter().any(|out| out.nodes_for(e).is_some_and(|n| n.iter().any(|i| i.contains(TimeSpan::from_ms(ms))))))
                        .map(|(_, y)| (max_y - y) as f64 / height * 100.0)
                        .collect();
                    rows.sort_by(f64::total_cmp);
                    rows.dedup();
                    rows
                };
                let rows = lit_at(500.0);
                assert!(!rows.is_empty(), "{pixels}px {from}-{to}: nothing lit");
                // Edges land on the nearest preview row: within one coordinate unit plus one row spacing.
                let slack = (1.0 + spacing as f64) / height * 100.0 + 1e-9;
                assert!(rows[0] >= from - slack && rows[0] <= from + slack, "{pixels}px {from}-{to}: bottom {rows:?}");
                assert!(*rows.last().unwrap() <= to + slack && *rows.last().unwrap() >= to - slack, "{pixels}px {from}-{to}: top {rows:?}");
                // No gaps: every row between the band's edges is lit.
                let mut all: Vec<f64> = located.iter().map(|(_, y)| (max_y - y) as f64 / height * 100.0).collect();
                all.sort_by(f64::total_cmp);
                all.dedup();
                all.retain(|r| *r >= rows[0] && r <= rows.last().unwrap());
                assert_eq!(rows, all, "{pixels}px {from}-{to}: a row inside the band is dark");
                // 0 and 100 include the lowest and highest light exactly.
                if from == 0.0 {
                    assert_eq!(rows[0], 0.0, "{pixels}px {from}-{to}: the lowest light is lit");
                }
                if to == 100.0 {
                    assert_eq!(*rows.last().unwrap(), 100.0, "{pixels}px {from}-{to}: the highest light is lit");
                }
                assert_eq!(lit_at(10.0), rows, "{pixels}px {from}-{to}: the band holds still");
                assert_eq!(lit_at(990.0), rows, "{pixels}px {from}-{to}: the band holds still");
            }
        }
    }

    /// B76: a feathered band ramps its inner edges over the feather, centred on each edge, keeps the ends of the prop at
    /// full level (#63), holds still, and reads back as the band it was asked for (what exclusive cuts compare).
    #[test]
    fn feathered_band_fades_its_inner_edges_and_keeps_the_ends_lit() {
        use vixen_core::element::{property_ids, PropertyData, PropertyInstance};
        use vixen_core::intent::StateValue;
        let wipe = vixen_effect_registry::all().iter().find(|d| d.name == "Wipe").unwrap();
        let mut tree = vixen_core::ElementTree::new();
        let group = vixen_effects::testing::grid(&mut tree, "T", 4, 51);
        let mut located = Vec::new();
        for (s, string) in tree.node(group).children.clone().into_iter().enumerate() {
            for (p, leaf) in tree.node(string).children.clone().into_iter().enumerate() {
                let (x, y) = (10 + s as i32 * 4, 20 + p as i32 * 2);
                tree.node_mut(leaf).properties.push(PropertyInstance { type_id: property_ids::LOCATION, instance_id: Uuid::new_v4(), data: PropertyData::Location { x, y, z: 0 } });
                // Height in percent: pixel 0 at the top, 50 rows of 2 units.
                located.push((tree.node(leaf).element_id.unwrap(), 100.0 - p as f64 * 2.0));
            }
        }
        // (from, to, feather, expected level at a height): linear fades centred on inner edges, none at 0 and 100.
        let ramp = |h: f64, edge: f64, f: f64, rising: bool| {
            let t = ((h - (edge - f / 2.0)) / f).clamp(0.0, 1.0);
            if rising { t } else { 1.0 - t }
        };
        let cases: [(f64, f64, f64, usize); 5] = [(30.0, 70.0, 20.0, 1), (0.0, 50.0, 20.0, 1), (50.0, 100.0, 20.0, 1), (5.0, 95.0, 40.0, 2), (20.0, 40.0, 20.0, 1)];
        for (from, to, f, wipes) in cases {
            let bands = feathered_band_params(from, to, f, "#ff0000", 100.0);
            assert_eq!(bands.len(), wipes, "{from}-{to} feather {f}");
            let outs: Vec<_> = bands
                .iter()
                .map(|band| {
                    let values = parameter_values(wipe, band).unwrap();
                    vixen_effects::testing::render_with(wipe, &tree, &[group], 1000, |p| {
                        for (name, value) in values {
                            p.set(name, value);
                        }
                    })
                })
                .collect();
            let level_at = |element: &Uuid, ms: f64| -> f64 {
                let t = TimeSpan::from_ms(ms);
                outs.iter()
                    .flat_map(|out| out.nodes_for(element).into_iter().flatten())
                    .filter(|n| n.contains(t))
                    .map(|n| match n.intent.state_at(t - n.start) {
                        StateValue::Lighting(v) => v.intensity,
                        _ => 0.0,
                    })
                    .fold(0.0, f64::max)
            };
            for (element, h) in &located {
                let low = if from <= 0.0 { 1.0 } else { ramp(*h, from, f, true) };
                let high = if to >= 100.0 { 1.0 } else { ramp(*h, to, f, false) };
                let want = low.min(high);
                let got = level_at(element, 500.0);
                // One row of rounding where Wipe places the pulse: 2% of the height is 0.1 of a 20% fade.
                assert!((got - want).abs() <= 0.12, "{from}-{to} feather {f}: height {h} lit {got:.2}, want {want:.2}");
                assert!((level_at(element, 30.0) - got).abs() < 1e-9 && (level_at(element, 970.0) - got).abs() < 1e-9, "{from}-{to}: holds still at {h}");
            }
            if from <= 0.0 {
                assert!(level_at(&located.iter().find(|l| l.1 == 0.0).unwrap().0, 500.0) > 0.99, "{from}-{to}: the lowest light stays lit");
            }
            if to >= 100.0 {
                assert!(level_at(&located.iter().find(|l| l.1 == 100.0).unwrap().0, 500.0) > 0.99, "{from}-{to}: the highest light stays lit");
            }
            // Read back from the Wipe parameters, each Wipe of a band covers part of it and together they cover it all.
            let ranges: Vec<(f64, f64)> = bands
                .iter()
                .map(|band| {
                    let mut p = wipe.new_params();
                    for (name, value) in parameter_values(wipe, band).unwrap() {
                        p.set(name, value);
                    }
                    wipe_band_range(&p).unwrap()
                })
                .collect();
            let (lo, hi) = (ranges.iter().map(|r| r.0).fold(f64::MAX, f64::min), ranges.iter().map(|r| r.1).fold(f64::MIN, f64::max));
            assert!((lo.max(0.0) - from).abs() < 0.6 && (hi.min(100.0) - to).abs() < 0.6, "{from}-{to}: read back {ranges:?}");
        }
        // Without a feather the read-back is the band itself, and other effects aren't bands.
        let mut p = wipe.new_params();
        for (name, value) in parameter_values(wipe, &band_params(40.0, 60.0, "#ffffff", 100.0)[0]).unwrap() {
            p.set(name, value);
        }
        let (lo, hi) = wipe_band_range(&p).unwrap();
        assert!((lo - 40.0).abs() < 1e-6 && (hi - 60.0).abs() < 1e-6, "{lo}-{hi}");
        assert_eq!(wipe_band_range(&wipe.new_params()), None);
    }

    /// A 16-bit mono WAV of decaying sine bursts: 60 Hz kicks and 6 kHz hats.
    fn click_track(path: &std::path::Path, seconds: f64, kicks: &[f64], hats: &[f64]) {
        let sr = 44_100u32;
        let mut samples = vec![0.0f64; (f64::from(sr) * seconds) as usize];
        for (times, freq) in [(kicks, 60.0), (hats, 6000.0)] {
            for t in times {
                let start = (t / 1000.0 * f64::from(sr)) as usize;
                for i in 0..(f64::from(sr) * 0.08) as usize {
                    let Some(sample) = samples.get_mut(start + i) else { break };
                    let env = (-(i as f64) / (f64::from(sr) * 0.015)).exp();
                    *sample += 0.4 * env * (2.0 * std::f64::consts::PI * freq * i as f64 / f64::from(sr)).sin();
                }
            }
        }
        let data: Vec<u8> = samples.iter().flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&sr.to_le_bytes());
        wav.extend_from_slice(&(sr * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
        wav.extend_from_slice(&data);
        std::fs::write(path, wav).unwrap();
    }

    #[test]
    fn marks_create_and_music_marks_undo_empties_added_collections() {
        let root = std::env::temp_dir().join(format!("studio-marks-undo-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        std::fs::create_dir_all(core.paths.media_dir()).unwrap();
        let beats: Vec<f64> = (1..16).map(|i| i as f64 * 500.0).collect();
        click_track(&core.paths.media_dir().join("clicks.wav"), 8.0, &beats, &[]);
        let run = |name: &str, args: Value| execute(&core, name, &args, true).unwrap();
        let id = run("sequence_create", json!({"lengthMs":8000,"media":"clicks.wav"}))["sequenceId"].clone();
        let marks = || run("sequence_marks", json!({"sequenceId":id}));
        let empty = |v: &Value| v.as_array().unwrap().iter().all(|c| c["marks"].as_array().unwrap().is_empty());

        run("marks_create", json!({"sequenceId":id,"name":"Hits","timesMs":[100,200,300]}));
        let created = marks();
        assert!(!empty(&created));
        run("sequence_undo", json!({"sequenceId":id}));
        assert!(empty(&marks()), "{}", marks());
        run("sequence_redo", json!({"sequenceId":id}));
        assert_eq!(marks(), created, "redo puts every mark back");

        run("sequence_music_marks", json!({"sequenceId":id,"media":"clicks.wav"}));
        let music = marks();
        let music_count = |v: &Value| v.as_array().unwrap().iter().filter(|c| c["name"].as_str().unwrap().starts_with("Music")).map(|c| c["marks"].as_array().unwrap().len()).sum::<usize>();
        assert!(music_count(&music) > 0, "{music}");
        run("sequence_undo", json!({"sequenceId":id}));
        let undone = marks();
        assert_eq!(music_count(&undone), 0, "{undone}");
        assert_eq!(undone.as_array().unwrap().iter().find(|c| c["name"] == "Hits").unwrap()["marks"].as_array().unwrap().len(), 3, "earlier marks stay");
        run("sequence_redo", json!({"sequenceId":id}));
        assert_eq!(marks(), music, "redo puts every mark back");
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn onset_marks_then_effects_on_marks() {
        let root = std::env::temp_dir().join(format!("studio-onset-marks-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        std::fs::create_dir_all(core.paths.media_dir()).unwrap();
        let kicks = [500.0, 1500.0, 2500.0, 3500.0];
        let hats = [1000.0, 2000.0, 3000.0];
        click_track(&core.paths.media_dir().join("clicks.wav"), 4.5, &kicks, &hats);
        let element = |name: &str| {
            let id = core.studio_display.execute(&core, "element_create", &json!({"name":name}), false).unwrap()["result"]["ids"][0].clone();
            core.studio_display.execute(&core, "element_color", &json!({"id":id,"mode":"rgb"}), false).unwrap();
            id
        };
        let (a, b) = (element("A"), element("B"));
        let run = |name: &str, args: Value| execute(&core, name, &args, true).unwrap();
        let fail = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_err();
        let id = run("sequence_create", json!({"lengthMs":4500,"media":"clicks.wav"}))["sequenceId"].clone();
        let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap();
        let effects = || run("sequence_effects", json!({"sequenceId":id}))["effects"].as_array().unwrap().clone();

        // Onsets become one collection per band, from the sequence's own audio, each mark's text its strength.
        let made = run("sequence_onset_marks", json!({"sequenceId":id}));
        assert_eq!(made["collections"].as_array().unwrap().len(), 3, "{made}");
        let marks = run("sequence_marks", json!({"sequenceId":id}));
        let low = marks.as_array().unwrap().iter().find(|c| c["name"] == "Onsets - low").unwrap()["marks"].as_array().unwrap().clone();
        let near = |t: f64| low.iter().any(|m| (m["timeMs"].as_f64().unwrap() - t).abs() <= 12.0);
        assert!(kicks.iter().all(|t| near(*t)) && !hats.iter().any(|t| near(*t)), "{low:?}");
        assert!(low.iter().all(|m| m["text"].as_str().unwrap().parse::<f64>().is_ok_and(|s| s > 0.0 && s <= 1.0)));
        run("sequence_undo", json!({"sequenceId":id}));
        // Undo never removes a collection (as with the native panel), so it empties the new ones in one step.
        let undone = run("sequence_marks", json!({"sequenceId":id}));
        assert!(undone.as_array().unwrap().iter().all(|c| c["marks"].as_array().unwrap().is_empty()), "{undone}");
        run("sequence_redo", json!({"sequenceId":id}));
        assert_eq!(run("sequence_marks", json!({"sequenceId":id})), marks, "redo puts every mark back");

        // Snapping needs a beat grid; the error says how to get one.
        let template = json!({"typeId":pulse.type_id.to_string(),"targetId":a});
        assert!(fail("effects_on_marks", json!({"sequenceId":id,"markCollection":"Onsets - low","snap":"8th","template":template})).contains("sequence_music_marks"));
        assert!(fail("effects_on_marks", json!({"sequenceId":id,"markCollection":"Nope","template":template})).contains("\"Onsets - mid\""));
        run("marks_create", json!({"sequenceId":id,"name":"Music - All","timesMs":[500,1000,1500,2000,2500,3000,3500,4000]}));

        // One Pulse per kick, snapped onto the 8th grid, lasting 80% of the gap, level scaled by strength.
        let placed = run("effects_on_marks", json!({"sequenceId":id,"markCollection":"Onsets - low","snap":"8th","template":template,"levelFromStrength":true}));
        assert_eq!(placed["effectIds"].as_array().unwrap().len(), 4, "{placed}");
        let list = effects();
        let starts: Vec<f64> = list.iter().map(|e| e["startMs"].as_f64().unwrap()).collect();
        assert_eq!(starts, kicks);
        assert!(list.iter().all(|e| (e["durationMs"].as_f64().unwrap() - 800.0).abs() < 0.01), "{list:?}");
        let default_peak = match (pulse.params.iter().find(|p| p.name == "LevelCurve").unwrap().default)() {
            ParamValue::Curve(c) => c.points.iter().map(|p| p.1).fold(0.0, f64::max),
            _ => unreachable!(),
        };
        for (effect, mark) in list.iter().zip(low.iter().filter(|m| kicks.iter().any(|k| (m["timeMs"].as_f64().unwrap() - k).abs() <= 12.0))) {
            let curve = run("effect_parameters", json!({"sequenceId":id,"effectId":effect["id"]}))["parameters"].as_array().unwrap().iter().find(|p| p["name"] == "LevelCurve").unwrap()["value"].clone();
            let peak = curve.as_array().unwrap().iter().map(|p| p[1].as_f64().unwrap()).fold(0.0, f64::max);
            let strength: f64 = mark["text"].as_str().unwrap().parse().unwrap();
            assert!((peak - default_peak * strength).abs() < 0.01, "peak {peak} for strength {strength}");
        }
        run("sequence_undo", json!({"sequenceId":id}));
        assert!(effects().is_empty(), "one undo step removes every placed effect");

        // range and minStrength limit the marks (a faint ghost trails one kick); hand-made marks: minStrength, non-numeric text counts as 1, targets and colours rotate.
        let ranged = run("effects_on_marks", json!({"sequenceId":id,"markCollection":"Onsets - low","range":[1000,4500],"minStrength":0.2,"template":template}));
        assert_eq!(ranged["effectIds"].as_array().unwrap().len(), 3, "{low:?}");
        run("sequence_undo", json!({"sequenceId":id}));
        run("marks_create", json!({"sequenceId":id,"name":"Hits","timesMs":[100,200,260,1200],"texts":["0.9","0.2","accent","0.5"]}));
        let rotating = json!({"typeId":pulse.type_id.to_string(),"targetIds":[a,b],"rotateTargets":true});
        let cycle = json!({"param":"ColorGradient","values":[["#ff0000"],["#0000ff"]]});
        let hits = run("effects_on_marks", json!({"sequenceId":id,"markCollection":"Hits","minStrength":0.3,"duration":50,"template":rotating,"cycle":cycle}));
        assert_eq!(hits["skipped"]["belowMinStrength"], 1, "{hits}");
        let list = effects();
        let summary: Vec<(f64, f64, String)> = list.iter().map(|e| (e["startMs"].as_f64().unwrap(), e["durationMs"].as_f64().unwrap(), e["targets"][0].as_str().unwrap().to_string())).collect();
        let (a, b) = (a.as_str().unwrap().to_string(), b.as_str().unwrap().to_string());
        assert_eq!(summary, vec![(100.0, 50.0, a.clone()), (260.0, 50.0, b), (1200.0, 50.0, a)]);
        let color = |e: &Value| run("effect_parameters", json!({"sequenceId":id,"effectId":e["id"]}))["parameters"].as_array().unwrap().iter().find(|p| p["name"] == "ColorGradient").unwrap()["value"].clone();
        assert_ne!(color(&list[0]), color(&list[1]));
        assert_eq!(color(&list[0]), color(&list[2]));
        assert!(fail("effects_on_marks", json!({"sequenceId":id,"markCollection":"Hits","template":template,"cycle":{"param":"Nope","values":[1]}})).starts_with("cycle[0]"));
        run("sequence_undo", json!({"sequenceId":id}));

        // dryRun counts without adding (the Place Effect on Marks sheet's summary); cycleColors finds the colour parameter itself.
        let undo_before = run("sequence_status", json!({"sequenceId":id}))["undo"].clone();
        let dry = run("effects_on_marks", json!({"sequenceId":id,"markCollection":"Hits","minStrength":0.3,"duration":50,"template":rotating,"cycleColors":["#ff0000","#0000ff"],"dryRun":true}));
        assert_eq!((dry["dryRun"].clone(), dry["effects"].clone(), dry["marksUsed"].clone(), dry["skipped"]["belowMinStrength"].clone()), (json!(true), json!(3), json!(3), json!(1)), "{dry}");
        assert!(effects().is_empty() && run("sequence_status", json!({"sequenceId":id}))["undo"] == undo_before, "a dry run changes nothing");
        run("effects_on_marks", json!({"sequenceId":id,"markCollection":"Hits","minStrength":0.3,"duration":50,"template":rotating,"cycleColors":["#ff0000","#0000ff"]}));
        let list = effects();
        assert_eq!(color(&list[0]), color(&list[2]));
        assert_ne!(color(&list[0]), color(&list[1]));
        assert_eq!(color(&list[1])["colors"][0]["color"], "#0000ff", "{}", color(&list[1]));
        assert!(fail("effects_on_marks", json!({"sequenceId":id,"markCollection":"Hits","template":template,"cycle":cycle,"cycleColors":["#ff0000"]})).contains("use one"));
        assert!(fail("effects_on_marks", json!({"sequenceId":id,"markCollection":"Hits","template":template,"cycleColors":["#zzzzzz"]})).starts_with("cycleColors[0]"));
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effect_step_walks_alternates_stacks_and_jumps_in_one_undo_step() {
        let root = std::env::temp_dir().join(format!("studio-step-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let tree = core.studio_display
            .execute(&core, "element_template", &json!({"kind":"megatree","name":"Tree","count":8,"pixels":10}), false)
            .unwrap()["result"]["id"]
            .clone();
        let strings: Vec<String> = {
            let system = core.system.read();
            let node = system.tree.find(&Uuid::parse_str(tree.as_str().unwrap()).unwrap()).unwrap();
            system.tree.node(node).children.iter().map(|c| system.tree.node(*c).id.to_string()).collect()
        };
        let run = |name: &str, args: Value| execute(&core, name, &args, true).unwrap();
        let fail = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_err();
        let id = run("sequence_create", json!({"lengthMs":10_000}))["sequenceId"].clone();
        let effects = || run("sequence_effects", json!({"sequenceId":id}))["effects"].as_array().unwrap().clone();
        let summary = || -> Vec<(f64, f64, String)> {
            effects().iter().map(|e| (e["startMs"].as_f64().unwrap(), e["durationMs"].as_f64().unwrap(), e["targets"][0].as_str().unwrap().to_string())).collect()
        };
        let param = |effect: &Value, name: &str| run("effect_parameters", json!({"sequenceId":id,"effectId":effect["id"]}))["parameters"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap()["value"].clone();

        // walk: one string per hit around the tree, 80% of each gap lit, colours cycling, Set Level effects.
        let around = json!({"axis":"around","groupId":tree});
        let walk = run("effect_step", json!({"sequenceId":id,"mode":"walk","segments":around,"stepsMs":[1000,1500,2000,2500],"colors":["#ff0000","#00ff00"]}));
        assert_eq!(walk["steps"], 4, "{walk}");
        assert_eq!(walk["endMs"], 3000.0, "without cutAtMs the last hit lasts the median gap");
        assert_eq!(summary(), vec![(1000.0, 400.0, strings[0].clone()), (1500.0, 400.0, strings[1].clone()), (2000.0, 400.0, strings[2].clone()), (2500.0, 400.0, strings[3].clone())]);
        let list = effects();
        let set_level = vixen_effect_registry::all().iter().find(|d| d.name == "Set Level").unwrap().type_id.to_string();
        assert!(list.iter().all(|e| e["typeId"] == set_level));
        assert_eq!(param(&list[0], "Color"), "#ff0000");
        assert_eq!(param(&list[1], "Color"), "#00ff00");
        assert_eq!(param(&list[2], "Color"), "#ff0000");
        assert_eq!(run("sequence_status", json!({"sequenceId":id}))["undo"][0], "Step effect (Agent)");
        run("sequence_undo", json!({"sequenceId":id}));
        assert!(effects().is_empty(), "one undo removes the whole figure");

        // walk reversed, two of four segments (two strings each), cut short.
        run("effect_step", json!({"sequenceId":id,"mode":"walk","segments":{"axis":"around","groupId":tree,"count":4,"width":2},"reverse":true,"stepsMs":[0,1000,2000],"cutAtMs":2500,"holdFraction":1}));
        let lit: Vec<(f64, Vec<String>)> = [0.0, 1000.0, 2000.0].iter().map(|t| (*t, summary().into_iter().filter(|e| e.0 == *t).map(|e| e.2).collect())).collect();
        let s = |i: usize| strings[i].clone();
        assert_eq!(lit[0].1, vec![s(0), s(1), s(2), s(3)], "segments 0-1 = strings 1-4");
        assert_eq!(lit[1].1, vec![s(0), s(1), s(6), s(7)], "reverse steps to segment 3, wrapping to 0");
        assert_eq!(lit[2].1, vec![s(4), s(5), s(6), s(7)]);
        assert!(summary().iter().filter(|e| e.0 == 2000.0).all(|e| e.1 == 500.0), "the last hit ends at cutAtMs");
        run("sequence_undo", json!({"sequenceId":id}));

        // alternate halves on marks; minStrength skips a weak mark.
        run("marks_create", json!({"sequenceId":id,"name":"Stabs","timesMs":[1000,1250,1500,1750],"texts":["1","0.1","1","1"]}));
        let alt = run("effect_step", json!({"sequenceId":id,"mode":"alternate","segments":{"axis":"around","groupId":tree,"count":2},"markCollection":"Stabs","minStrength":0.5,"cutAtMs":2000}));
        assert_eq!(alt["skipped"]["belowMinStrength"], 1, "{alt}");
        let front: Vec<String> = strings[..4].to_vec();
        let at = |t: f64| -> Vec<String> { summary().into_iter().filter(|e| e.0 == t).map(|e| e.2).collect() };
        assert_eq!(at(1000.0), front);
        assert_eq!(at(1500.0), strings[4..].to_vec());
        assert_eq!(at(1750.0), front);
        run("sequence_undo", json!({"sequenceId":id}));

        // stack: vertical bands accumulate bottom to top and all cut together, then start again.
        let stack = run("effect_step", json!({"sequenceId":id,"mode":"stack","segments":{"axis":"vertical","targetId":tree,"count":4},"stepsMs":[0,500,1000,1500,2000],"cutAtMs":2500,"holdFraction":1,"colors":["#ffffff","#0000ff"]}));
        assert_eq!(stack["effectIds"].as_array().unwrap().len(), 5, "{stack}");
        let list = effects();
        let wipe = vixen_effect_registry::all().iter().find(|d| d.name == "Wipe").unwrap().type_id.to_string();
        assert!(list.iter().all(|e| e["typeId"] == wipe && e["targets"][0] == tree));
        let spans: Vec<(f64, f64)> = list.iter().map(|e| (e["startMs"].as_f64().unwrap(), e["startMs"].as_f64().unwrap() + e["durationMs"].as_f64().unwrap())).collect();
        assert_eq!(spans, vec![(0.0, 2000.0), (500.0, 2000.0), (1000.0, 2000.0), (1500.0, 2000.0), (2000.0, 2500.0)]);
        // The bottom and top bands stretch their pulse to the whole height past their end, so they reach the end lights.
        let pulse_width: Vec<f64> = list.iter().map(|e| param(e, "PulsePercent").as_f64().unwrap()).collect();
        assert_eq!(pulse_width, vec![100.0, 25.0, 25.0, 100.0, 100.0]);
        let positions: Vec<f64> = list.iter().map(|e| param(e, "MovementCurve")[0][1].as_f64().unwrap()).collect();
        let expected = [12.5, 100.0 * 50.0 / 125.0, 100.0 * 75.0 / 125.0, 87.5, 12.5];
        assert!(positions.iter().zip(&expected).all(|(p, e)| (p - e).abs() < 0.01), "{positions:?}");
        assert_eq!(param(&list[1], "ColorGradient"), param(&list[3], "ColorGradient"));
        assert_ne!(param(&list[0], "ColorGradient"), param(&list[1], "ColorGradient"));
        run("sequence_render", json!({"sequenceId":id}));
        run("sequence_undo", json!({"sequenceId":id}));

        // maxMs caps each hold after holdFraction, so a sparse run stays staccato (#65).
        run("effect_step", json!({"sequenceId":id,"mode":"walk","segments":{"axis":"around","groupId":tree,"count":8},"stepsMs":[1000,1250,1500,2500,4000],"cutAtMs":5000,"maxMs":264}));
        let holds: Vec<(f64, f64)> = [1000.0, 1250.0, 1500.0, 2500.0, 4000.0].iter().map(|t| summary().into_iter().find(|e| e.0 == *t).map(|e| (e.0, e.1)).unwrap()).collect();
        assert_eq!(holds, vec![(1000.0, 200.0), (1250.0, 200.0), (1500.0, 264.0), (2500.0, 264.0), (4000.0, 264.0)]);
        run("sequence_undo", json!({"sequenceId":id}));
        run("effect_step", json!({"sequenceId":id,"mode":"stack","segments":{"axis":"around","groupId":tree,"count":2},"stepsMs":[0,500,1000],"cutAtMs":3000,"holdFraction":1,"maxMs":300}));
        assert!(summary().iter().filter(|e| e.0 < 1000.0).all(|e| e.0 + e.1 == 800.0), "a stack goes dark together, maxMs after its last hit");
        assert!(summary().iter().filter(|e| e.0 == 1000.0).all(|e| e.1 == 300.0));
        run("sequence_undo", json!({"sequenceId":id}));

        // jump: seeded, two strings per hit, never the previous hit's strings.
        let args = json!({"sequenceId":id,"mode":"jump","segments":{"axis":"around","groupId":tree,"width":2},"stepsMs":[0,200,400,600,800,1000],"seed":3});
        run("effect_step", args.clone());
        let first = summary();
        run("sequence_undo", json!({"sequenceId":id}));
        run("effect_step", args);
        assert_eq!(summary(), first, "the same seed gives the same figure");
        for t in [200.0, 400.0, 600.0, 800.0, 1000.0] {
            let now = at(t);
            assert_eq!(now.len(), 2);
            assert!(now.iter().all(|s| !at(t - 200.0).contains(s)), "{t}: {now:?}");
        }
        run("sequence_undo", json!({"sequenceId":id}));

        // Bad arguments add nothing.
        assert!(fail("effect_step", json!({"sequenceId":id,"mode":"walk","segments":around})).contains("exactly one of markCollection or stepsMs"));
        assert!(fail("effect_step", json!({"sequenceId":id,"mode":"walk","segments":around,"stepsMs":[100]})).contains("cutAtMs"));
        assert!(fail("effect_step", json!({"sequenceId":id,"mode":"jump","segments":{"axis":"around","groupId":tree,"width":5},"stepsMs":[0,100]})).contains("1..4"));
        assert!(fail("effect_step", json!({"sequenceId":id,"mode":"alternate","segments":{"axis":"around","groupId":tree,"width":2},"stepsMs":[0,100]})).contains("width does not apply"));
        assert!(fail("effect_step", json!({"sequenceId":id,"mode":"stack","segments":{"axis":"vertical","targetId":tree},"stepsMs":[0,100]})).contains("count is required"));
        assert!(fail("effect_step", json!({"sequenceId":id,"mode":"walk","segments":{"axis":"vertical","groupId":tree,"count":4},"stepsMs":[0,100]})).contains("groupId does not apply"));
        assert!(fail("effect_step", json!({"sequenceId":id,"mode":"walk","segments":{"axis":"around","groupId":tree,"count":9},"stepsMs":[0,100]})).contains("2..8"));
        assert!(fail("effect_step", json!({"sequenceId":id,"mode":"walk","segments":around,"stepsMs":[0,100],"colors":["red"]})).contains("#RRGGBB"));
        assert!(effects().is_empty());
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn placers_tag_their_effects_with_build_id_in_one_undo_step() {
        let root = std::env::temp_dir().join(format!("studio-placer-builds-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let tree = core.studio_display
            .execute(&core, "element_template", &json!({"kind":"megatree","name":"Tree","count":4,"pixels":10}), false)
            .unwrap()["result"]["id"]
            .clone();
        let strings: Vec<String> = {
            let system = core.system.read();
            let node = system.tree.find(&Uuid::parse_str(tree.as_str().unwrap()).unwrap()).unwrap();
            system.tree.node(node).children.iter().map(|c| system.tree.node(*c).id.to_string()).collect()
        };
        let run = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_or_else(|e| panic!("{name}: {e}"));
        let fail = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_err();
        let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().type_id.to_string();
        let id = run("sequence_create", json!({"lengthMs":8000}))["sequenceId"].clone();
        run("marks_create", json!({"sequenceId":id,"name":"Hits","timesMs":[0,500,1000,1500]}));
        let count = || run("sequence_status", json!({"sequenceId":id}))["effects"].as_u64().unwrap();
        let edits = || run("build_edits", json!({"sequenceId":id}));
        let builds = || edits()["builds"].as_array().unwrap().iter().map(|b| (b["buildId"].as_str().unwrap().to_string(), b["placed"].as_u64().unwrap())).collect::<Vec<_>>();
        let marks = json!({"sequenceId":id,"markCollection":"Hits","template":{"typeId":pulse,"targetId":strings[0]},"buildId":"marks v1"});
        let step = json!({"sequenceId":id,"mode":"walk","segments":{"axis":"around","groupId":tree},"stepsMs":[2000,2500,3000],"buildId":"step v1"});
        let motif = json!({"sequenceId":id,"markCollection":"Hits","motif":"pingpong","targetSets":[{"targetId":strings[1]},{"targetId":strings[2]}],"range":[0,1600],"buildId":"motif v1"});

        // A bad buildId fails before anything is added, dry runs included.
        for (name, args) in [("effects_on_marks", &marks), ("effect_step", &step), ("motif_place", &motif)] {
            let mut bad = args.clone();
            bad["buildId"] = json!("no/slashes");
            assert!(fail(name, bad.clone()).contains("buildId must be"), "{name}");
            bad["dryRun"] = json!(true);
            if name != "effect_step" {
                assert!(fail(name, bad).contains("buildId must be"), "{name} dry run");
            }
        }
        assert_eq!(count(), 0);

        // Each placer tags what it adds; undo takes the effects and the tags back in one step.
        let placed = run("effects_on_marks", marks.clone())["effectIds"].as_array().unwrap().len() as u64;
        assert_eq!((count(), builds()), (placed, vec![("marks v1".to_string(), placed)]));
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!((count(), edits()["builds"].as_array().unwrap().len()), (0, 0), "one undo step removes effects and tags");
        run("sequence_redo", json!({"sequenceId":id}));
        assert_eq!((count(), builds()), (placed, vec![("marks v1".to_string(), placed)]), "redo brings both back");
        let stepped = run("effect_step", step.clone())["effectIds"].as_array().unwrap().len() as u64;
        let motifs = run("motif_place", motif.clone())["effectIds"].as_array().unwrap().len() as u64;
        assert_eq!(builds(), vec![("marks v1".to_string(), placed), ("step v1".to_string(), stepped), ("motif v1".to_string(), motifs)]);
        let report = edits();
        assert_eq!((report["clean"].as_bool(), report["counts"]["untracked"].as_u64()), (Some(true), Some(0)), "{report}");

        // So a rebuild sees them as the build's: no hand edits to refuse, and they are replaced.
        let rebuilt = run("section_rebuild", json!({"sequenceId":id,"range":[0,4000],"buildId":"v2","ops":[{"op":"add","typeId":pulse,"targetId":strings[3],"startMs":0,"durationMs":500}]}));
        // The last mark's effect runs to the sequence end, so it is trimmed to the part after the section.
        assert_eq!((rebuilt["added"].as_u64(), rebuilt["removed"].as_u64(), rebuilt["trimmed"].as_u64()), (Some(1), Some(placed + stepped + motifs - 1), Some(1)), "{rebuilt}");
        assert_eq!(count(), 2);

        // Without buildId nothing is tagged, as before.
        run("effects_on_marks", json!({"sequenceId":id,"markCollection":"Hits","template":{"typeId":pulse,"targetId":strings[0]}}));
        assert_eq!(edits()["counts"]["added"].as_u64(), Some(placed));
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn section_rebuilds_respect_hand_edits_and_labelled_saves_restore() {
        let root = std::env::temp_dir().join(format!("studio-builds-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let element = |name: &str| {
            let id = core.studio_display.execute(&core, "element_create", &json!({"name":name}), false).unwrap()["result"]["ids"][0].clone();
            core.studio_display.execute(&core, "element_color", &json!({"id":id,"mode":"rgb"}), false).unwrap();
            id
        };
        let (tree, arch) = (element("Tree"), element("Arch"));
        // agent: an agent's call; human: the same tool as the GUI would make the edit (no build involved).
        let agent = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_or_else(|e| panic!("{name}: {e}"));
        let human = |name: &str, args: Value| execute(&core, name, &args, false).unwrap_or_else(|e| panic!("{name}: {e}"));
        let fail = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_err();
        let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().type_id.to_string();
        let add = |target: &Value, start: f64, len: f64| json!({"op":"add","typeId":pulse,"targetId":target,"startMs":start,"durationMs":len});
        let created = agent("sequence_create", json!({"lengthMs":8000}))["sequenceId"].clone();
        let id = agent("sequence_save", json!({"sequenceId":created,"file":"Builds.tim","confirm":true}))["sequenceId"].clone();
        let count = || agent("sequence_status", json!({"sequenceId":id}))["effects"].as_u64().unwrap();
        let edits = |extra: Value| {
            let mut args = json!({"sequenceId":id});
            args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            agent("build_edits", args)
        };

        // The first build: four hits on the tree in 0-2 s and one on the arch at 4 s, outside the section.
        let v1 = agent("section_rebuild", json!({"sequenceId":id,"range":[0,2000],"buildId":"v1","ops":[add(&tree,0.0,400.0),add(&tree,500.0,400.0),add(&tree,1000.0,400.0),add(&tree,1500.0,400.0)]}));
        assert_eq!(v1["added"], 4, "{v1}");
        agent("effects_batch", json!({"sequenceId":id,"buildId":"arch","ops":[add(&arch,4000.0,500.0)]}));
        assert_eq!(count(), 5);
        let clean = edits(json!({}));
        assert_eq!((clean["clean"].as_bool(), clean["builds"].as_array().unwrap().len()), (Some(true), 2), "{clean}");
        assert!(fail("section_rebuild", json!({"sequenceId":id,"range":[0,2000],"buildId":"v2","ops":[add(&tree,2500.0,100.0)]})).contains("inside the range"));

        // Hand edits in the GUI: move one hit, delete another, add an effect of its own.
        let ids: Vec<u64> = v1["effectIds"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
        human("effect_timing", json!({"sequenceId":id,"effectId":ids[1],"startMs":600,"durationMs":400}));
        human("effect_delete", json!({"sequenceId":id,"effectId":ids[2],"confirm":true}));
        let hand = human("effect_add", json!({"sequenceId":id,"typeId":pulse,"targetId":tree,"startMs":1200,"durationMs":200}))["effectId"].as_u64().unwrap();
        let report = edits(json!({}));
        assert_eq!(report["counts"], json!({"edited":1,"added":1,"removed":1,"untracked":0}), "{report}");
        assert_eq!((report["edited"][0]["effectId"].as_u64(), report["edited"][0]["changed"].clone()), (Some(ids[1]), json!(["timing"])));
        assert_eq!(report["added"][0]["effectId"].as_u64(), Some(hand));
        assert_eq!(edits(json!({"range":[3000,8000]}))["clean"], true, "the arch's section has no edits");

        // A rebuild over them refuses and changes nothing; a dry run says so; "keep" keeps them and replaces the rest.
        let rebuild = json!({"sequenceId":id,"range":[0,2000],"buildId":"v2","ops":[add(&tree,0.0,1000.0),add(&tree,1000.0,1000.0)]});
        let refused = fail("section_rebuild", rebuild.clone());
        assert!(refused.contains("3 hand edits") && refused.contains("Nothing changed"), "{refused}");
        assert_eq!(count(), 5);
        let mut dry = rebuild.clone();
        dry["dryRun"] = json!(true);
        assert_eq!(agent("section_rebuild", dry)["wouldRefuse"], true);
        let mut keep = rebuild.clone();
        keep["onHandEdits"] = json!("keep");
        let kept = agent("section_rebuild", keep);
        assert_eq!((kept["removed"].as_u64(), kept["added"].as_u64(), kept["handEditsKept"].as_u64()), (Some(2), Some(2), Some(2)), "{kept}");
        assert_eq!(count(), 5, "2 untouched v1 hits out, 2 v2 effects in, the moved hit, the hand-made effect and the arch stay");
        let after = edits(json!({}));
        assert_eq!(after["counts"], json!({"edited":1,"added":1,"removed":0,"untracked":0}), "the deletion was acknowledged: {after}");
        // One undo step puts the section and the manifest back.
        agent("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(count(), 5);
        assert_eq!(edits(json!({}))["counts"], report["counts"]);
        agent("sequence_redo", json!({"sequenceId":id}));
        assert_eq!(edits(json!({}))["counts"], after["counts"]);

        // Accepting the edits with build_tag lets a plain rebuild through; an effect across the section's edges is trimmed.
        agent("build_tag", json!({"sequenceId":id,"buildId":"accepted","range":[0,2000]}));
        assert_eq!(edits(json!({}))["clean"], true);
        let long = agent("effects_batch", json!({"sequenceId":id,"buildId":"long","ops":[add(&arch,3000.0,4000.0)]}))["effectIds"][0].as_u64().unwrap();
        let split = agent("section_rebuild", json!({"sequenceId":id,"range":[4200,5000],"targetIds":[arch],"buildId":"v3","ops":[]}));
        assert_eq!((split["removed"].as_u64(), split["split"].as_u64(), split["trimmed"].as_u64()), (Some(0), Some(1), Some(1)), "{split}");
        let effects = agent("sequence_effects", json!({"sequenceId":id}))["effects"].as_array().unwrap().clone();
        let long_now = effects.iter().find(|e| e["id"] == long).unwrap();
        assert_eq!((long_now["startMs"].as_f64(), long_now["durationMs"].as_f64()), (Some(3000.0), Some(1200.0)));
        assert!(effects.iter().any(|e| e["startMs"] == 5000.0 && e["durationMs"] == 2000.0), "the split copy");
        assert_eq!(edits(json!({}))["clean"], true, "trims and splits stay this build's: {}", edits(json!({})));

        // Build tags survive a save and reopen; a labelled save restores in place, in one undo step.
        let saved = agent("sequence_save", json!({"sequenceId":id,"file":"Builds.tim","label":"WiW v6","confirm":true}));
        assert_eq!(saved["version"]["label"], "WiW v6");
        assert!(root.join("Sequence/Builds.studio-builds.json").exists());
        assert!(fail("sequence_save", json!({"sequenceId":id,"file":"Builds.tim","label":"wiw V6","confirm":true})).contains("already has"));
        agent("sequence_close", json!({"sequenceId":id}));
        let id = agent("sequence_open", json!({"file":"Builds.tim"}))["sequenceId"].clone();
        let reopened = agent("build_edits", json!({"sequenceId":id}));
        assert_eq!((reopened["clean"].as_bool(), reopened["builds"].as_array().unwrap().len()), (Some(true), 6), "{reopened}");
        let before = agent("sequence_status", json!({"sequenceId":id}))["effects"].as_u64().unwrap();
        agent("sequence_clear", json!({"sequenceId":id,"confirm":true}));
        agent("sequence_length", json!({"sequenceId":id,"lengthMs":9000}));
        assert_eq!(agent("sequence_versions", json!({"sequenceId":id}))["versions"][0]["label"], "WiW v6");
        assert!(fail("sequence_version_restore", json!({"sequenceId":id,"label":"nope","confirm":true})).contains("No save labelled"));
        let restored = agent("sequence_version_restore", json!({"sequenceId":id,"label":"wiw v6","confirm":true}));
        assert_eq!((restored["restored"].as_u64(), restored["lengthMs"].as_f64()), (Some(before), Some(8000.0)), "{restored}");
        assert_eq!(agent("build_edits", json!({"sequenceId":id}))["clean"], true, "the version's build tags came back with it");
        agent("sequence_undo", json!({"sequenceId":id}));
        let status = agent("sequence_status", json!({"sequenceId":id}));
        assert_eq!((status["effects"].as_u64(), status["lengthMs"].as_f64()), (Some(0), Some(9000.0)));
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }
}
