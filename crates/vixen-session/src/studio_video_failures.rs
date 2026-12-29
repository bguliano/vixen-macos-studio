//! Effects that stay dark because their video gave no frames (B203), is too short or comes out too small (B209), or their render failed, and media that
//! failed to load (B207). The app tells the user with an alert; the tools that render or draw a sequence add `videoFailures`,
//! `renderFailures` and `mediaFailures`, so an agent doesn't take a black prop for a finished render.
use crate::sequence::{EffectEntry, SequenceSession};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;
use vixen_video::cache::StudioDarkVideo;

/// Rows listed per key in a result; `videoFailureCount` and `renderFailureCount` always count every effect.
const LISTED: usize = 20;
/// Effect ids listed per row.
const IDS_LISTED: usize = 5;

/// The tools that report them.
const REPORTERS: &[&str] = &[
    "sequence_render", "sequence_status", "sequence_summary", "sequence_activity", "sequence_layers_report", "sequence_export_fseq",
    "render_analyze", "preview_frame", "preview_video", "preview_sheet", "preview_section_sheet", "preview3d_frame",
    "preview3d_video",
];
const NOTE: &str = " Video effects anywhere in the sequence that render dark because their video gave no frames, is too short or comes out 2 pixels or less wide or high on their target are listed in videoFailures ({video, reason: noFrames, unreadable, tooShort or tooSmall, detail, effects, effectIds, startMs}; videoFailureCount counts every such effect), effects whose render stopped with an error in renderFailures ({effect, error, detail, effects, effectIds, startMs}; renderFailureCount), and media that failed to load when the sequence opened in mediaFailures ({file, error}); each is absent when there are none.";

/// A rendering tool's description with the note on failures; other tools' as they are.
pub(crate) fn described<'a>(name: &str, description: Cow<'a, str>) -> Cow<'a, str> {
    if REPORTERS.contains(&name) {
        Cow::Owned(format!("{description}{NOTE}"))
    } else {
        description
    }
}

/// Adds what the sequence can't show, each key only when there is something to tell: `videoFailures`, `renderFailures` and
/// `mediaFailures`. It only reads what the latest renders and the open found, so the app and the scheduler still get their messages.
pub(crate) fn warn(s: &SequenceSession, mut result: Value) -> Value {
    videos(s, &mut result);
    renders(s, &mut result);
    let media: Vec<Value> = s.studio_media_errors().map(|(file, error)| json!({"file": file, "error": error})).collect();
    if !media.is_empty() {
        result["mediaFailures"] = json!(media);
    }
    result
}

/// Effects that share a reason.
struct Group {
    detail: String,
    start: f64,
    ids: Vec<u64>,
    /// The longest video any of them needs, for tooShort.
    needed: f64,
}
impl Group {
    fn new(detail: String) -> Self {
        Self { detail, start: f64::INFINITY, ids: Vec::new(), needed: 0.0 }
    }
    fn add(&mut self, e: &EffectEntry) {
        self.start = self.start.min(e.node.start.total_ms());
        self.ids.push(e.id.0);
    }
    fn json(mut self, detail: String) -> Value {
        self.ids.sort_unstable();
        json!({"detail": detail, "effects": self.ids.len(), "effectIds": &self.ids[..self.ids.len().min(IDS_LISTED)], "startMs": self.start})
    }
}

/// Effects dark for want of their video, grouped by video and reason.
fn videos(s: &SequenceSession, result: &mut Value) {
    let mut groups: BTreeMap<(String, &'static str), Group> = BTreeMap::new();
    let mut count = 0;
    for e in s.effects() {
        let Some(why) = s.studio_dark_video(e) else { continue };
        count += 1;
        let (reason, detail, needed) = match why {
            StudioDarkVideo::NoFrames(file_type) => ("noFrames", format!("converting the video to '{file_type}' frames produced none"), 0.0),
            StudioDarkVideo::Unreadable => ("unreadable", "the video is missing or can't be read".into(), 0.0),
            StudioDarkVideo::TooShort { video_seconds, needed_seconds } => ("tooShort", format!("the video is {video_seconds:.2} s long"), needed_seconds),
            StudioDarkVideo::TooSmall { picture, grid } => ("tooSmall", format!("the picture comes out {} x {} pixels on a {} x {} grid of lights", picture.0, picture.1, grid.0, grid.1), 0.0),
        };
        let group = groups.entry((e.node.params.string("FileName").to_string(), reason)).or_insert_with(|| Group::new(detail));
        group.needed = group.needed.max(needed);
        group.add(e);
    }
    if count == 0 {
        return;
    }
    let listed: Vec<Value> = groups
        .into_iter()
        .take(LISTED)
        .map(|((video, reason), group)| {
            let detail = if reason == "tooShort" {
                format!("{}, and Vixen shows a video only when it is longer than StartTimeSeconds plus the effect's length at its PlayBackSpeed (up to {:.2} s here), so these effects are dark. Shorten the effect, lower StartTimeSeconds or PlayBackSpeed, or use a longer video", group.detail, group.needed)
            } else if reason == "tooSmall" {
                format!("{} (the first of these effects), and Vixen shows a video only when its picture is more than 2 pixels wide and high, so these effects are dark. Put the video on a prop or group with more rows and columns, or use another effect here; if the grid itself is big enough, turn on StretchToGrid or raise ScalePercent", group.detail)
            } else {
                format!("{}, so these effects are dark. Check that the video plays in another app and that this Mac has free disk space, then change the effect or reopen the sequence to render it again", group.detail)
            };
            let mut row = group.json(detail);
            row["video"] = json!(video);
            row["reason"] = json!(reason);
            row
        })
        .collect();
    result["videoFailures"] = json!(listed);
    result["videoFailureCount"] = json!(count);
}

/// Effects whose render failed, grouped by effect type and error.
fn renders(s: &SequenceSession, result: &mut Value) {
    let mut groups: BTreeMap<(&'static str, String), Group> = BTreeMap::new();
    let mut count = 0;
    for e in s.effects() {
        let Some(message) = s.studio_render_error(e) else { continue };
        count += 1;
        // The message names the one effect; without that, effects that failed alike are one row.
        let error = message.split_once(" failed to render: ").map_or(message.as_str(), |(_, error)| error).to_string();
        groups.entry((e.descriptor.map_or("Unknown", |d| d.name), error)).or_insert_with(|| Group::new(String::new())).add(e);
    }
    if count == 0 {
        return;
    }
    let listed: Vec<Value> = groups
        .into_iter()
        .take(LISTED)
        .map(|((effect, error), group)| {
            let mut row = group.json("the effect stopped with an error while rendering, so these effects are dark. Change their parameters or targets, or use another effect".into());
            row["effect"] = json!(effect);
            row["error"] = json!(error);
            row
        })
        .collect();
    result["renderFailures"] = json!(listed);
    result["renderFailureCount"] = json!(count);
}
