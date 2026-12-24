//! effect_continue_phase (#94): sets StartPhase on Bars and Spirals that follow one another on a prop, so each starts
//! where the one before it stopped and the pattern runs through without a jump.
use super::{record, rhythm::round};
use crate::{
    app::AppCore,
    sequence::{EffectId, SequenceSession},
    undo::UndoAction,
};
use serde_json::{json, Value};
use vixen_effects::{
    framework::{ParamValue, Params, TargetInfo},
    pixel::display_element_size,
    studio_mark_steps::MarkSteps,
};

/// What joining needs to know of one effect. Lengths are in lights along the way the pattern moves.
struct Motion {
    /// One whole color pattern.
    pattern: f64,
    /// How far the pattern gets by the effect's end, StartPhase left out. For a Spiral, Forward is positive.
    travel: f64,
    /// How far the first frame already is past StartPhase: Bars take their first speed a hundred times over as their start.
    lead: f64,
    /// A Spiral's strings don't divide into whole patterns, so some stay dark and that gap can still jump.
    uneven: bool,
}

/// The step source of an effect's Step on Marks, and how many steps it has made when the next effect takes over. A mark
/// on the boundary belongs to the next effect, which counts it on its own first frame.
fn steps(p: &Params, t: &TargetInfo) -> f64 {
    let every = p.int("StepEveryMs");
    let marks = t.marks.iter().find(|c| c.id == p.guid("MarkCollectionId"));
    let span = t.time_span.total_ms();
    let source = MarkSteps::for_effect(marks, every, t.start_time, t.time_span);
    source.passed(if every > 0 { span } else { span - 0.01 }) as f64
}

/// The speed curve at each frame, as points away from 50 (still).
fn speeds(p: &Params, span: f64, frame_ms: f64) -> Vec<f64> {
    let curve = p.curve("SpeedCurve");
    (0..(span / frame_ms) as usize).map(|f| curve.get_value(f as f64 * frame_ms / span * 100.0) - 50.0).collect()
}

fn motion(effect: &str, p: &Params, t: &TargetInfo, frame_ms: f64) -> Result<Motion, String> {
    if !matches!(effect, "Bars" | "Spiral") {
        return Err(format!("{effect} has no StartPhase; this works on Bars and Spiral"));
    }
    let colors = p.gradients("Colors").len() as i32;
    let repeat = p.int("Repeat").max(1);
    let (wi, ht) = display_element_size(t, p);
    let span = t.time_span.total_ms();
    let by_speed = p.enum_name("MovementType") == "Speed";
    if colors == 0 {
        return Err("it has no Colors".into());
    }
    match effect {
        "Spiral" => {
            let pattern = wi / (colors * repeat) * colors;
            if pattern == 0 {
                return Err(format!("{} stripes don't fit on {wi} strings", colors * repeat));
            }
            let way = match p.enum_name("Direction") {
                "None" => 0.0,
                "Backwards" => -1.0,
                _ => 1.0,
            };
            let travel = if p.boolean("StepToMarks") {
                way * (steps(p, t) * f64::from(pattern) / f64::from(p.int("StepsPerCycle").max(1))).round()
            } else if by_speed {
                // CalculateSpeed: -80..80 thousandths of a turn per 50 ms.
                speeds(p, span, frame_ms).iter().sum::<f64>() * 1.6 / 1000.0 * frame_ms / 50.0 * f64::from(wi)
            } else {
                way * f64::from(p.int("Speed")) * f64::from(wi)
            };
            Ok(Motion { pattern: pattern.into(), travel, lead: 0.0, uneven: wi % pattern != 0 })
        }
        _ => {
            let direction = p.enum_name("Direction");
            let locations = p.enum_name("TargetPositioning") == "Locations";
            if p.enum_name("BarType") == "ZigZag" {
                return Err("Zig Zag bars move by a different rule; set their StartPhase yourself, or BarType to Flat".into());
            }
            let along = if matches!(direction, "Left" | "Right" | "HExpand" | "HCompress" | "AlternateLeft" | "AlternateRight") { wi } else { ht };
            let pattern = f64::from(colors * (along / (colors * repeat) + 1));
            // A position of 1 is Repeat patterns.
            let whole = pattern * f64::from(repeat);
            let (mut travel, mut lead) = (f64::from(p.int("Speed")) * whole, 0.0);
            if p.boolean("StepToMarks") {
                travel = steps(p, t) / f64::from(p.int("StepsPerCycle").max(1)) * pattern;
            } else if by_speed {
                if locations && direction.starts_with("Alternate") {
                    return Err("Alternate directions with TargetPositioning Locations move by the number of lights, not by the speed; use another Direction, or Strings".into());
                }
                // CalculateFlatBarSpeed: -15..15 hundredths a frame, the first frame's a hundred times over.
                let speeds = speeds(p, span, frame_ms);
                let first = speeds.first().copied().unwrap_or(0.0) * 0.3;
                let mut position = first;
                for v in &speeds {
                    position += v * 0.3 / 100.0;
                    if position < 0.0 && !locations {
                        return Err("its SpeedCurve runs below 50, where Bars stall instead of moving back; set Direction the other way".into());
                    }
                }
                (travel, lead) = (position * whole, first * whole);
            }
            Ok(Motion { pattern, travel, lead, uneven: false })
        }
    }
}

/// The StartPhase (0..100) that has `next` carry on from `last`, which itself started at `phase`.
fn joined(last: &Motion, phase: f64, next: &Motion) -> f64 {
    let at = phase / 100.0 * last.pattern + last.travel - next.lead;
    let share = (at / next.pattern).rem_euclid(1.0);
    // A whole pattern that came out a hair short or over is no phase at all.
    if share < 1e-9 || share > 1.0 - 1e-9 {
        0.0
    } else {
        share * 100.0
    }
}

pub(super) fn execute(core: &AppCore, s: &mut SequenceSession, a: &Value, agent: bool) -> Result<Value, String> {
    let mut ids: Vec<EffectId> = Vec::new();
    for v in a["effectIds"].as_array().ok_or("effectIds must be a list of effect ids")? {
        let id = EffectId(v.as_u64().ok_or("effectIds must be whole numbers")?);
        if s.effect(id).is_none() {
            return Err(format!("Effect {} not found", id.0));
        }
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.sort_by_key(|id| s.effect(*id).unwrap().node.start);
    let frame_ms = f64::from(core.session_environment().frame_ms.max(1));

    struct Link {
        id: EffectId,
        motion: Motion,
        phase: f64,
        end: f64,
        /// Settings that lay the pattern out another way, so no phase joins two effects that differ in them.
        layout: Vec<(&'static str, String)>,
    }
    // Plan every effect first; an error leaves them all alone. The last link of each chain, by effect type and targets.
    let mut chains: Vec<(&'static str, Vec<_>, Link)> = Vec::new();
    let (mut plans, mut rows, mut first) = (Vec::new(), Vec::new(), Vec::new());
    for id in ids {
        let e = s.effect(id).unwrap();
        let descriptor = e.descriptor.ok_or(format!("Effect {} has an unknown type", id.0))?;
        let (name, p) = (descriptor.name, &e.node.params);
        let told = |e: String| format!("Effect {} ({name}): {e}", id.0);
        let motion = motion(name, p, &s.target_info(id).unwrap(), frame_ms).map_err(told)?;
        let mut layout = vec!["TargetPositioning", "StringOrientation"];
        if name == "Bars" {
            layout.push("Direction");
        }
        let layout: Vec<_> = layout.into_iter().map(|k| (k, p.enum_name(k).to_string())).collect();
        let start = e.node.start.total_ms();
        let mut link = Link { id, motion, phase: p.double("StartPhase"), end: start + e.node.time_span.total_ms(), layout };
        let Some(chain) = chains.iter_mut().find(|c| c.0 == name && c.1 == e.targets) else {
            first.push(json!({"effectId":id.0,"startPhase":round(link.phase, 3)}));
            chains.push((name, e.targets.clone(), link));
            continue;
        };
        let last = &chain.2;
        if start < last.end - frame_ms {
            return Err(told(format!("it starts before effect {} on the same targets ends, so it can't carry on from it", last.id.0)));
        }
        if let Some((l, _)) = last.layout.iter().zip(&link.layout).find(|(l, n)| l != n) {
            return Err(told(format!("its {} differs from effect {}'s, so no StartPhase joins them", l.0, last.id.0)));
        }
        link.phase = joined(&last.motion, last.phase, &link.motion);
        let mut row = json!({"effectId":id.0,"after":last.id.0,"startPhase":round(link.phase, 3)});
        if last.motion.uneven || link.motion.uneven {
            row["unevenStrings"] = json!(true);
        }
        rows.push(row);
        plans.push((id, link.phase));
        chain.2 = link;
    }
    if plans.is_empty() {
        return Err("Give at least two Bars, or two Spirals, on the same targets: the first keeps its StartPhase and the later ones carry on from it".into());
    }
    let mut out = json!({"effects":rows,"first":first});
    if a["dryRun"] == true {
        out["dryRun"] = json!(true);
        return Ok(out);
    }
    let old = plans.iter().map(|(id, _)| (*id, s.effect(*id).unwrap().node.params.clone())).collect();
    for (id, phase) in plans {
        s.set_param(id, "StartPhase", ParamValue::Double(phase));
    }
    record(s, "Continue pattern", UndoAction::ParamsChanged { label: "Continue pattern".into(), params: old }, agent);
    s.render_all_dirty();
    Ok(out)
}

pub(super) const DESCRIPTION: &str = "Join flat Bars or Spirals that follow one another on a prop, so the pattern runs on without a jump: sets each one's StartPhase to where the one before it stopped, e.g. when a long turn is several effects because it changes colors or its curve is full. Pass all the effects in effectIds, in any order; they are chained by start time, separately for each effect type and set of targets, and the first of each chain keeps its own StartPhase. One undo step. It works out the travel from MovementType, Speed, SpeedCurve or Step on Marks, so call it again after changing any of those, a length, or the frame rate. Across a gap the pattern picks up where it stopped. Effects in a chain need the same TargetPositioning and StringOrientation, and Bars the same Direction; a Spiral may turn the other way. The picture joins exactly when Colors, Repeat, ThicknessCurve and RotationCurve also match at the seam; other Colors take over at the same place. unevenStrings:true means the Spiral's Colors x Repeat don't divide the strings, so its dark gap can still jump. Zig Zag bars, overlapping effects, and Bars whose SpeedCurve runs below 50 (Strings) are refused, nothing changed. Returns each effect's startPhase and the effect it comes after, and the first of each chain in first. dryRun:true only returns them. Example: {sequenceId, effectIds:[12,13,14]}.";

pub(super) fn schema() -> Value {
    json!({
        "sequenceId": {"type":"string","minLength":1,"maxLength":256},
        "effectIds": {"type":"array","items":{"type":"integer","minimum":0},"minItems":2,"maxItems":256,"examples":[[12,13]]},
        "dryRun": {"type":"boolean"},
    })
}

#[cfg(test)]
#[path = "studio_start_phase_tests.rs"]
mod tests;
