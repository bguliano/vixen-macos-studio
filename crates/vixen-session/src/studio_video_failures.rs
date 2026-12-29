//! Video effects that stay dark because their video gave no frames (B203). The app tells the user with an alert; the tools
//! that render or draw a sequence add `videoFailures`, so an agent doesn't take a black prop for a finished render.
use crate::sequence::SequenceSession;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;
use vixen_video::cache::StudioDarkVideo;

/// Videos listed in a result; `videoFailureCount` always counts every effect.
const LISTED: usize = 20;
/// Effect ids listed per video.
const IDS_LISTED: usize = 5;

/// The tools that report `videoFailures`.
const REPORTERS: &[&str] = &[
    "sequence_render", "sequence_status", "sequence_summary", "sequence_activity", "sequence_layers_report", "sequence_export_fseq",
    "render_analyze", "preview_frame", "preview_video", "preview_sheet", "preview_section_sheet", "preview3d_frame",
    "preview3d_video",
];
const NOTE: &str = " Video effects anywhere in the sequence that render dark because their video gave no frames are listed in videoFailures ({video, reason: noFrames or unreadable, detail, effects, effectIds, startMs}; videoFailureCount counts every such effect); both are absent when there are none.";

/// A rendering tool's description with the videoFailures note; other tools' as they are.
pub(crate) fn described<'a>(name: &str, description: Cow<'a, str>) -> Cow<'a, str> {
    if REPORTERS.contains(&name) {
        Cow::Owned(format!("{description}{NOTE}"))
    } else {
        description
    }
}

/// Adds `videoFailures` and `videoFailureCount` when effects are dark for want of their video, grouped by video and reason.
/// It only reads what the latest renders found, so the editor's alert still gets its messages.
pub(crate) fn warn(s: &SequenceSession, mut result: Value) -> Value {
    // (video, reason) -> (detail, first start, effect ids)
    let mut groups: BTreeMap<(String, &'static str), (String, f64, Vec<u64>)> = BTreeMap::new();
    let mut count = 0;
    for e in s.effects() {
        let Some(why) = s.studio_dark_video(e) else { continue };
        count += 1;
        let (reason, detail) = match why {
            StudioDarkVideo::NoFrames(file_type) => ("noFrames", format!("converting the video to '{file_type}' frames produced none")),
            StudioDarkVideo::Unreadable => ("unreadable", "the video is missing or can't be read".into()),
        };
        let video = e.node.params.string("FileName").to_string();
        let start = e.node.start.total_ms();
        let group = groups.entry((video, reason)).or_insert_with(|| (detail, start, Vec::new()));
        group.1 = group.1.min(start);
        group.2.push(e.id.0);
    }
    if count == 0 {
        return result;
    }
    let listed: Vec<Value> = groups
        .into_iter()
        .take(LISTED)
        .map(|((video, reason), (detail, start, mut ids))| {
            ids.sort_unstable();
            json!({
                "video": video, "reason": reason,
                "detail": format!("{detail}, so these effects are dark. Check that the video plays in another app and that this Mac has free disk space, then change the effect or reopen the sequence to render it again"),
                "effects": ids.len(), "effectIds": &ids[..ids.len().min(IDS_LISTED)], "startMs": start,
            })
        })
        .collect();
    result["videoFailures"] = json!(listed);
    result["videoFailureCount"] = json!(count);
    result
}
