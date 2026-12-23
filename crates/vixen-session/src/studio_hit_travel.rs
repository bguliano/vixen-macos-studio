//! effect_curve_from_hits (#86): how far a flat Bars or a Spiral travels on each hit, solved into its SpeedCurve, so the
//! pattern rushes on the hit, coasts, and has gone exactly that far when the next one lands.
use super::{mark_effects, record, rhythm::round, string};
use crate::{
    app::AppCore,
    sequence::{EffectId, SequenceSession},
    undo::UndoAction,
};
use serde_json::{json, Value};
use vixen_core::Curve;
use vixen_effects::framework::{ParamValue, Params};

/// The most points effect_set_parameter takes, so a curve written here writes back as read.
const MAX_POINTS: usize = 128;
/// 50 is still; a curve value can be this far from it.
const FULL: f64 = 50.0;
/// Travel added once, before the first landing: the effects round down to a light, and a sum of speeds can end a hair short.
const NUDGE: f64 = 2e-5;

/// How an effect turns its SpeedCurve into travel.
struct Motion {
    /// Travel per frame for each point the curve is away from 50. 1 is Bars' whole height (or width), or one turn of a Spiral.
    per_point: f64,
    /// Bars take the first frame's speed a hundred times over as their starting place, so that frame has to be 50.
    still_start: bool,
    repeat: f64,
}

/// Bars (CalculateFlatBarSpeed: -15..15 hundredths a frame, however long the frame) and Spiral (CalculateSpeed: -80..80
/// thousandths per 50 ms).
fn motion(effect: &str, p: &Params, frame_ms: f64) -> Result<Motion, String> {
    let repeat = || f64::from(p.int("Repeat").max(1));
    match effect {
        "Bars" if p.enum_name("BarType") == "ZigZag" => Err("Zig Zag bars move by a different rule; set BarType to Flat".into()),
        "Bars" if p.enum_name("TargetPositioning") == "Locations" && p.enum_name("Direction").starts_with("Alternate") => {
            Err("Alternate directions with TargetPositioning Locations move by the number of lights, not by the speed; use another Direction, or Strings".into())
        }
        "Bars" => Ok(Motion { per_point: 30.0 / 100.0 / 100.0, still_start: true, repeat: repeat() }),
        "Spiral" => Ok(Motion { per_point: 160.0 / 100.0 / 1000.0 * frame_ms / 50.0, still_start: false, repeat: repeat() }),
        other => Err(format!("{other} has no travel to set; this works on Bars and Spiral")),
    }
}

/// One stretch from a hit to the next: `peak` falls to `coast` over `rush` frames, then holds. Both are points away from 50.
struct Stretch {
    peak: f64,
    coast: f64,
    rush: usize,
    /// The peak hit the curve's limit, so the coast is faster than asked.
    limited: bool,
}

/// The stretch of `frames` frames whose speeds add up to `sum`, `coast` (0..1) of it at the steady speed; None if even full
/// speed throughout falls short.
fn stretch(sum: f64, frames: usize, rush: usize, coast: f64) -> Option<Stretch> {
    let n = frames as f64;
    if sum > FULL * n {
        return None;
    }
    if frames == 1 {
        return Some(Stretch { peak: sum, coast: sum, rush: 0, limited: false });
    }
    let rush = rush.clamp(1, frames - 1);
    // The ramp's share of the peak: 1, 1 - 1/rush, ... on the frames before it ends.
    let ramp = (rush as f64 + 1.0) / 2.0;
    let slow = coast * sum / n;
    let peak = slow + (sum - slow * n) / ramp;
    if peak <= FULL {
        return Some(Stretch { peak, coast: slow, rush, limited: false });
    }
    Some(Stretch { peak: FULL, coast: (sum - FULL * ramp) / (n - ramp), rush, limited: true })
}

struct Made {
    points: Vec<(f64, f64)>,
    hits: usize,
    limited: Vec<f64>,
    close: usize,
}

/// What every effect in a call shares.
struct Ask {
    /// Time in the sequence and weight, sorted.
    hits: Vec<(f64, f64)>,
    distance: f64,
    pattern: bool,
    coast: f64,
    rush_ms: f64,
}

/// The curve over [start, start + span] ms, or why there is none. Everything is counted in the effect's own frames, so the
/// travel comes out exact; a hit acts on the frame nearest to it.
fn curve(ask: &Ask, m: &Motion, start: f64, span: f64, frame_ms: f64) -> Result<Option<Made>, String> {
    let frames = (span / frame_ms) as usize;
    let first = usize::from(m.still_start);
    let mut close = 0;
    // (frame, time, weight) of the hits inside, then where the last one's stretch ends.
    let (mut inside, mut after): (Vec<(usize, f64, f64)>, Option<usize>) = (Vec::new(), None);
    for (time, weight) in &ask.hits {
        let at = ((time - start) / frame_ms).round();
        if at < 0.0 {
            continue;
        }
        let at = (at as usize).max(first);
        if at >= frames {
            after = Some(at);
            break;
        }
        if inside.last().is_some_and(|l| l.0 == at) {
            close += 1;
        } else {
            inside.push((at, *time, *weight));
        }
    }
    if inside.is_empty() {
        return Ok(None);
    }
    // With no later hit, the last stretch runs to the effect's end, but no shorter than the usual gap.
    let mut gaps: Vec<usize> = inside.windows(2).map(|w| w[1].0 - w[0].0).collect();
    gaps.sort_unstable();
    let last = inside[inside.len() - 1].0;
    let end = after.unwrap_or_else(|| frames.max(last + gaps.get(gaps.len() / 2).copied().unwrap_or(0)));

    let rush = ((ask.rush_ms / frame_ms).round() as usize).max(1);
    let unit = ask.distance.abs() / if ask.pattern { m.repeat } else { 1.0 };
    let sign = ask.distance.signum();
    // Speeds by frame, as points away from 50.
    let mut line: Vec<(f64, f64)> = Vec::new();
    if m.still_start {
        line.push((0.0, 0.0));
    }
    let mut limited = Vec::new();
    for (i, (at, time, weight)) in inside.iter().enumerate() {
        let next = inside.get(i + 1).map_or(end, |n| n.0);
        let count = next - at;
        let travel = unit * weight + if i == 0 { NUDGE } else { 0.0 };
        let Some(s) = stretch(travel / m.per_point, count, rush, ask.coast) else {
            let most = FULL * count as f64 * m.per_point * if ask.pattern { m.repeat } else { 1.0 } / weight;
            return Err(format!(
                "the hit at {} ms has {} ms to travel in, enough for a distance of at most {} at full speed; lower distance, or leave hits out",
                round(*time, 0),
                round(count as f64 * frame_ms, 0),
                (most * 1000.0).floor() / 1000.0
            ));
        };
        if i == 0 && *at > first {
            // Up to the first hit the pattern drifts at the speed it will coast at.
            line.push((first as f64, s.coast));
            if at - 1 > first {
                line.push((*at as f64 - 1.0, s.coast));
            }
        }
        line.push((*at as f64, s.peak));
        if s.rush > 0 {
            line.push(((at + s.rush) as f64, s.coast));
        }
        if at + s.rush < next - 1 {
            line.push((next as f64 - 1.0, s.coast));
        }
        if s.limited {
            limited.push(round(*time, 1));
        }
    }
    // Cut the line at the effect's end, or hold its last speed up to there.
    let total = span / frame_ms;
    let past = line.iter().position(|p| p.0 >= total);
    let stop = match past {
        Some(i) => {
            let (a, b) = (line[i - 1], line[i]);
            line.truncate(i);
            a.1 + (b.1 - a.1) * (total - a.0) / (b.0 - a.0)
        }
        None => line[line.len() - 1].1,
    };
    line.push((total, stop));
    let points = line.into_iter().map(|(f, v)| ((f * frame_ms / span * 100.0).min(100.0), FULL + sign * v)).collect();
    Ok(Some(Made { points, hits: inside.len(), limited, close }))
}

/// The hits, from the marks or as listed, sorted, each with its weight.
fn hits(s: &SequenceSession, a: &Value) -> Result<Vec<(f64, f64)>, String> {
    if a.get("markCollection").is_some() == a.get("hitsMs").is_some() {
        return Err("Give exactly one of markCollection or hitsMs".into());
    }
    let mut hits: Vec<(f64, f64)> = if a.get("markCollection").is_some() {
        if a.get("weights").is_some() {
            return Err("weights go with hitsMs; with markCollection, byStrength:true weighs each hit by its mark's strength".into());
        }
        let min = a.get("minStrength").and_then(Value::as_f64).unwrap_or(0.0);
        let weigh = a["byStrength"] == true;
        mark_effects::collection(s, string(a, "markCollection")?, "markCollection")?
            .marks
            .iter()
            .map(|m| (m.start_time.total_ms(), mark_effects::strength(m)))
            .filter(|(_, strength)| *strength >= min && (*strength > 0.0 || !weigh))
            .map(|(time, strength)| (time, if weigh { strength } else { 1.0 }))
            .collect()
    } else {
        if a.get("minStrength").is_some() || a.get("byStrength").is_some() {
            return Err("minStrength and byStrength go with markCollection; with hitsMs, pass weights".into());
        }
        let times: Vec<f64> = a["hitsMs"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
        let weights: Vec<f64> = match a.get("weights").and_then(Value::as_array) {
            Some(w) => w.iter().filter_map(Value::as_f64).collect(),
            None => vec![1.0; times.len()],
        };
        if weights.len() != times.len() {
            return Err(format!("weights needs one number for each of the {} hitsMs, got {}", times.len(), weights.len()));
        }
        if weights.iter().any(|w| *w <= 0.0) {
            return Err("Each weight must be above 0; leave a hit out instead".into());
        }
        times.into_iter().zip(weights).collect()
    };
    hits.sort_by(|x, y| x.0.total_cmp(&y.0));
    Ok(hits)
}

pub(super) fn execute(core: &AppCore, s: &mut SequenceSession, a: &Value, agent: bool) -> Result<Value, String> {
    let mut ids: Vec<EffectId> = Vec::new();
    for v in a["effectIds"].as_array().ok_or("effectIds must be a list of effect ids")? {
        let id = EffectId(v.as_u64().ok_or("effectIds must be whole numbers")?);
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let number = |k: &str, or: f64| a.get(k).and_then(Value::as_f64).unwrap_or(or);
    let ask = Ask {
        hits: hits(s, a)?,
        distance: a["distance"].as_f64().ok_or("distance must be a number")?,
        pattern: a["unit"] == "pattern",
        coast: number("coast", 0.3),
        rush_ms: number("rushMs", 300.0),
    };
    if ask.distance == 0.0 {
        return Err("distance must not be 0; a SpeedCurve of 50 keeps the pattern still".into());
    }
    let frame_ms = f64::from(core.session_environment().frame_ms.max(1));
    // Plan every effect first; an error leaves them all alone.
    let (mut plans, mut rows, mut skipped) = (Vec::new(), Vec::new(), Vec::new());
    for id in &ids {
        let e = s.effect(*id).ok_or(format!("Effect {} not found", id.0))?;
        let descriptor = e.descriptor.ok_or(format!("Effect {} has an unknown type", id.0))?;
        let told = |e: String| format!("Effect {} ({}): {e}", id.0, descriptor.name);
        let m = motion(descriptor.name, &e.node.params, frame_ms).map_err(told)?;
        if m.still_start && ask.distance < 0.0 {
            return Err(told("Bars can't travel backwards by speed (they stall); set Direction the other way and give a distance above 0".into()));
        }
        let (start, span) = (e.node.start.total_ms(), e.node.time_span.total_ms());
        let Some(made) = curve(&ask, &m, start, span, frame_ms).map_err(told)? else {
            skipped.push(json!({"effectId":id.0,"reason":"no hit lands inside it"}));
            continue;
        };
        if made.points.len() > MAX_POINTS {
            return Err(told(format!(
                "{} hits need {} curve points (max {MAX_POINTS}, three a hit): split it into shorter effects and pass them all in effectIds",
                made.hits,
                made.points.len()
            )));
        }
        let mut row = json!({"effectId":id.0,"hits":made.hits,"points":made.points.iter().map(|p| [round(p.0, 3), round(p.1, 2)]).collect::<Vec<_>>()});
        if !made.limited.is_empty() {
            row["fasterCoastAtMs"] = json!(made.limited);
        }
        if made.close > 0 {
            row["tooClose"] = json!(made.close);
        }
        rows.push(row);
        plans.push((*id, made.points));
    }
    if plans.is_empty() {
        return Err("No hit lands inside any of these effects".into());
    }
    let mut out = json!({"unit":if ask.pattern { "pattern" } else { "whole" },"distance":ask.distance,"effects":rows,"skipped":skipped});
    if a["dryRun"] == true {
        out["dryRun"] = json!(true);
        return Ok(out);
    }
    let old = plans.iter().map(|(id, _)| (*id, s.effect(*id).unwrap().node.params.clone())).collect();
    for (id, points) in plans {
        s.set_param(id, "StepToMarks", ParamValue::Bool(false));
        s.set_param(id, "MovementType", ParamValue::Enum("Speed".into()));
        s.set_param(id, "SpeedCurve", ParamValue::Curve(Curve::from_points(points)));
    }
    record(s, "Travel on hits", UndoAction::ParamsChanged { label: "Travel on hits".into(), params: old }, agent);
    s.render_all_dirty();
    Ok(out)
}

pub(super) const DESCRIPTION: &str = "Set how far a flat Bars or a Spiral travels on each hit, instead of how fast it runs: solves the SpeedCurve so the pattern rushes on every hit, coasts, never stops, and has gone exactly distance when the next hit lands, so it lands in the same place each time. One call, one undo step, any number of effects; it also sets MovementType Speed and turns StepToMarks off (effect_step and StepToMarks are the hard-stepped versions). Hits: markCollection (id or exact name; minStrength 0..1 drops weaker marks, byStrength:true multiplies the distance by each mark's strength) or hitsMs, times in the sequence, with optional weights, one multiplier each. distance is per hit, in unit: whole (default), where 1 is the prop's whole height for Bars (its width when they move sideways) or one full turn for a Spiral; or pattern, where 1 is one whole color pattern (1/Repeat of that), so distance 1 always lands on the same picture and 1 over the number of Colors moves one band. A negative distance turns a Spiral the other way; for Bars change Direction instead. coast (0.05..1, default 0.3) is the share of the distance covered at the steady speed; 1 is one even speed from hit to hit. rushMs (default 300) is how long the rush takes to settle into the coast. Hits act on the nearest frame, and two on the same frame count once (tooClose). Before the first hit the pattern drifts at the coast speed; the last hit's distance is reached at the next hit after the effect; with none, at the effect's end, or past it if that is sooner than the usual gap between hits. A distance too far for the time to the next hit is refused with the most that fits, nothing changed; one that only just fits coasts faster than asked (fasterCoastAtMs). A curve holds 128 points, about 42 hits: split a longer effect. Zig Zag bars are refused. Returns each effect's hits and points, and effects with no hit inside, left alone, in skipped. dryRun:true only returns them. Example: {sequenceId, effectIds:[12], markCollection:\"Kicks\", distance:1, unit:\"pattern\"}.";

pub(super) fn schema() -> Value {
    let time = json!({"type":"number","minimum":0,"maximum":3600000});
    json!({
        "sequenceId": {"type":"string","minLength":1,"maxLength":256},
        "effectIds": {"type":"array","items":{"type":"integer","minimum":0},"minItems":1,"maxItems":256,"examples":[[12]]},
        "markCollection": {"type":"string","minLength":1,"maxLength":256},
        "minStrength": {"type":"number","minimum":0,"maximum":1},
        "byStrength": {"type":"boolean"},
        "hitsMs": {"type":"array","items":time,"minItems":1,"maxItems":10000,"examples":[[1000,1500,2000]]},
        "weights": {"type":"array","items":{"type":"number","minimum":0,"maximum":100},"minItems":1,"maxItems":10000},
        "distance": {"type":"number","minimum":-100,"maximum":100,"description":"How far the pattern travels from each hit to the next, in unit","examples":[1,0.25]},
        "unit": {"type":"string","enum":["whole","pattern"]},
        "coast": {"type":"number","minimum":0.05,"maximum":1},
        "rushMs": {"type":"number","minimum":1,"maximum":60000},
        "dryRun": {"type":"boolean"},
    })
}

#[cfg(test)]
#[path = "studio_hit_travel_tests.rs"]
mod tests;
