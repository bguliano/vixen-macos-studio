//! effect_curve_from_points (#88): an effect's curve from timed values, as a smooth path through them, steps, or hits that
//! jump to a level and die away.
use super::{
    mark_effects,
    melody::pitch,
    melody_curve::{effect_ids, target, unused_warning, with_curve, write, JUMP_MS, MAX_POINTS},
    rhythm::round,
    seq_palette, string,
};
use crate::{app::AppCore, sequence::SequenceSession};
use serde_json::{json, Value};
use vixen_effects::framework::{EffectDescriptor, EffectGroup};

/// A time in the sequence in ms and the curve's value there, 0..100.
type Point = (f64, f64);

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Shape {
    Smooth,
    Step,
    /// Falls to `lo` (0..1) of each hit's level over `fall_ms`.
    HitDecay { lo: f64, fall_ms: f64 },
}

/// The moments an effect reads its curve: every `step` ms from its start, `frames` times, holding each reading until the next.
#[derive(Clone, Copy)]
pub(super) struct Sampling {
    pub(super) step: f64,
    frames: usize,
    /// The time the curve's 0..100 covers.
    pub(super) span: f64,
}

/// How an effect of `span` ms reads its curve `name`; None when it plays the curve continuously, as Pulse does.
pub(super) fn sampling(descriptor: &EffectDescriptor, name: &str, span: f64, frame_ms: f64) -> Option<Sampling> {
    let made = match (descriptor.name, name) {
        // Its own 50 ms steps, whatever the update interval, spread evenly over the curve.
        ("Wipe", "MovementCurve") => {
            let frames = (span / 50.0).ceil();
            Sampling { step: 50.0, frames: frames as usize, span: frames * 50.0 }
        }
        // These fade from reading to reading.
        ("VU Meter" | "Vertical Meter" | "Waveform", _) => return None,
        _ if descriptor.group == EffectGroup::Pixel => Sampling { step: frame_ms, frames: (span / frame_ms) as usize, span },
        _ => return None,
    };
    (made.frames > 0).then_some(made)
}

/// `points` (times from the effect's start) with each jump moved to the reading nearest it, so it shows at full height and
/// at most half a step off instead of up to a whole step late, and the furthest one inside moved. Points on one reading
/// become one: the strongest hit, or the last step. One nearer the effect's end than its last reading is left to the effect
/// that follows. `length` is the effect's own.
pub(super) fn on_readings(points: &[Point], shape: Shape, by: Sampling, length: f64) -> (Vec<Point>, f64) {
    let last = by.frames as f64 - 1.0;
    let (mut out, mut moved): (Vec<Point>, f64) = (Vec::with_capacity(points.len()), 0.0);
    for p in points {
        // Half-way goes to the later one, also at a join: one half a step before an effect is on its first reading.
        let mut reading = (p.0 / by.step + 0.5).floor();
        if reading > last && p.0 < length - by.step / 2.0 {
            reading = last;
        }
        let t = if reading < 0.0 {
            p.0
        } else if reading > last {
            p.0.max(by.span)
        } else {
            moved = moved.max((reading * by.step - p.0).abs());
            reading * by.step
        };
        match out.last_mut().filter(|l| l.0 == t) {
            Some(l) => l.1 = if shape == Shape::Step { p.1 } else { l.1.max(p.1) },
            None => out.push((t, p.1)),
        }
    }
    (out, moved)
}

/// The path's slope at each point: none where it turns, rests or ends, and otherwise the weighted harmonic mean of the
/// slopes either side (Fritsch and Butland), which keeps a cubic between its two points.
fn slopes(points: &[Point]) -> Vec<f64> {
    let mut out = vec![0.0; points.len()];
    for (i, w) in points.windows(3).enumerate() {
        let (before, after) = (w[1].0 - w[0].0, w[2].0 - w[1].0);
        let (rise, next) = ((w[1].1 - w[0].1) / before, (w[2].1 - w[1].1) / after);
        if rise * next > 0.0 {
            let (a, b) = (2.0 * after + before, after + 2.0 * before);
            out[i + 1] = (a + b) / (a / rise + b / next);
        }
    }
    out
}

/// The value at `t`. Before the first point a path or step waits at its value, and a hit's light rests where it will fall to.
fn value(points: &[Point], slopes: &[f64], shape: Shape, t: f64) -> f64 {
    let next = points.partition_point(|p| p.0 <= t);
    let Some(i) = next.checked_sub(1) else {
        return match shape {
            Shape::HitDecay { lo, .. } => points[0].1 * lo,
            _ => points[0].1,
        };
    };
    let a = points[i];
    match (shape, points.get(next)) {
        (Shape::HitDecay { lo, fall_ms }, _) => {
            let left = (1.0 - (t - a.0) / fall_ms).max(0.0);
            a.1 * (lo + (1.0 - lo) * left * left)
        }
        (Shape::Smooth, Some(b)) => {
            let (h, u) = (b.0 - a.0, (t - a.0) / (b.0 - a.0));
            let (u2, u3) = (u * u, u * u * u);
            a.1 * (2.0 * u3 - 3.0 * u2 + 1.0) + b.1 * (3.0 * u2 - 2.0 * u3) + h * (slopes[i] * (u3 - 2.0 * u2 + u) + slopes[next] * (u3 - u2))
        }
        _ => a.1,
    }
}

struct Made {
    points: Vec<Point>,
    inside: usize,
    /// How far in percent the curve may be off the shape between the points.
    within: f64,
}

/// The curve over [start, start + span] ms; None when the points have nothing to say there, and the number of points it
/// would need when that is over MAX_POINTS. Points either side count too, so effects end to end join up.
fn curve(points: &[Point], shape: Shape, start: f64, span: f64) -> Option<Result<Made, usize>> {
    let end = start + span;
    // Up to the jump's length off the start counts as on it, and as far before the end belongs to the next effect.
    let first = points.partition_point(|p| p.0 < start - JUMP_MS);
    let after = points.partition_point(|p| p.0 < end - JUMP_MS);
    let inside = after.saturating_sub(first);
    let passing = shape == Shape::Smooth && first > 0 && first < points.len();
    if inside == 0 && !passing {
        return None;
    }
    let snapped: Vec<Point> = points.iter().map(|p| if (p.0 - start).abs() <= JUMP_MS { (start, p.1) } else { *p }).collect();
    // A jump at the very end is the next effect's; a path runs on to its next point.
    let known = if shape == Shape::Smooth { &snapped[..] } else { &snapped[..after] };
    let slopes = slopes(known);
    let at = |t: f64| value(known, &slopes, shape, t).clamp(0.0, 100.0);
    // The moments the curve has to have: the points, both sides of a jump, and where a fall ends.
    let mut moments = vec![start];
    for (i, p) in known.iter().enumerate().take(after).skip(first).filter(|(_, p)| p.0 > start) {
        if shape != Shape::Smooth {
            moments.push((p.0 - JUMP_MS).max((moments[moments.len() - 1] + p.0) / 2.0));
        }
        moments.push(p.0);
        fall_end(shape, *p, known.get(i + 1), end).into_iter().for_each(|t| moments.push(t));
    }
    // The hit sounding at the start ends its fall in here too.
    if let Some(i) = known.partition_point(|p| p.0 <= start).checked_sub(1) {
        if let Some(t) = fall_end(shape, known[i], known.get(i + 1), end).filter(|t| *t > start) {
            moments.insert(1, t);
        }
    }
    moments.push(end);
    let x = |t: f64| ((t - start) / span * 100.0).min(100.0);
    // Nothing is lost by leaving out the middle of a level stretch.
    let level = |a: f64, b: f64| (0..=4).all(|k| (at(a + (b - a) * f64::from(k) / 4.0) - at(a)).abs() < 1e-9);
    let mut needed: Vec<f64> = Vec::with_capacity(moments.len());
    for (i, t) in moments.iter().enumerate() {
        let flat = i > 0 && i + 1 < moments.len() && level(needed[needed.len() - 1], *t) && level(*t, moments[i + 1]);
        if !flat {
            needed.push(*t);
        }
    }
    if needed.len() > MAX_POINTS {
        return Some(Err(needed.len()));
    }
    const FINE: usize = 48;
    let jumps = |t: f64| shape != Shape::Smooth && t > start && known.iter().any(|p| p.0 == t);
    let stretches: Vec<Vec<Point>> = needed
        .windows(2)
        .map(|w| {
            let parts = if jumps(w[1]) { 1 } else { FINE };
            (0..=parts).map(|k| if k == parts { w[1] } else { w[0] + (w[1] - w[0]) * k as f64 / parts as f64 }).map(|t| (x(t), at(t))).collect()
        })
        .collect();
    let mut within = 0.5;
    loop {
        let mut out = vec![stretches[0][0]];
        for s in &stretches {
            out.extend(pitch::thin(s, within).into_iter().skip(1).map(|i| s[i]));
        }
        if out.len() <= MAX_POINTS {
            return Some(Ok(Made { points: out, inside, within }));
        }
        within *= 1.25;
    }
}

/// When a hit has died away, if that is before the next one jumps and before the end.
fn fall_end(shape: Shape, hit: Point, next: Option<&Point>, end: f64) -> Option<f64> {
    let Shape::HitDecay { fall_ms, .. } = shape else { return None };
    let t = hit.0 + fall_ms;
    (t < next.map_or(end, |n| n.0 - JUMP_MS).min(end)).then_some(t)
}

/// The timed values, sorted: as listed in `through`, or the marks' times with `values` in turn or, for hits, their strengths.
fn timed(s: &SequenceSession, a: &Value, hits: bool) -> Result<Vec<Point>, String> {
    if a.get("through").is_some() == a.get("markCollection").is_some() {
        return Err("Give exactly one of through or markCollection".into());
    }
    if let Some(list) = a.get("through").and_then(Value::as_array) {
        if a.get("values").is_some() || a.get("minStrength").is_some() {
            return Err("values and minStrength go with markCollection; through has a value with each time".into());
        }
        let mut points = list
            .iter()
            .map(|p| match (p[0].as_f64(), p[1].as_f64()) {
                (Some(t), Some(v)) if (0.0..=3_600_000.0).contains(&t) && (0.0..=100.0).contains(&v) => Ok((t, v)),
                _ => Err(format!("Each point in through is [ms 0..3600000, value 0..100], got {p}")),
            })
            .collect::<Result<Vec<Point>, _>>()?;
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        return match points.windows(2).find(|w| w[1].0 - w[0].0 < JUMP_MS) {
            Some(w) => Err(format!("Two points are at {} ms", w[0].0)),
            None => Ok(points),
        };
    }
    let min = a.get("minStrength").and_then(Value::as_f64).unwrap_or(0.0);
    let mut marks: Vec<Point> = mark_effects::collection(s, string(a, "markCollection")?, "markCollection")?
        .marks
        .iter()
        .map(|m| (m.start_time.total_ms(), mark_effects::strength(m)))
        .filter(|m| m.1 >= min)
        .collect();
    // Marks at the same time count once, as the strongest.
    marks.sort_by(|a, b| a.0.total_cmp(&b.0));
    marks.dedup_by(|b, a| {
        let same = b.0 - a.0 < JUMP_MS;
        if same {
            a.1 = a.1.max(b.1);
        }
        same
    });
    if marks.is_empty() {
        return Err("No marks to use in markCollection".into());
    }
    let values: Vec<f64> = a.get("values").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_f64).collect();
    if values.is_empty() && !hits {
        return Err("With markCollection, smooth and step need values, one for each mark in turn (a shorter list repeats)".into());
    }
    Ok(marks.iter().enumerate().map(|(i, m)| (m.0, if values.is_empty() { m.1 * 100.0 } else { values[i % values.len()] })).collect())
}

pub(super) fn execute(core: &AppCore, s: &mut SequenceSession, a: &Value, agent: bool) -> Result<Value, String> {
    let ids = effect_ids(a)?;
    let parameter = string(a, "parameter")?;
    let number = |k: &str, or: f64| a.get(k).and_then(Value::as_f64).unwrap_or(or);
    let shape = match string(a, "shape")? {
        "hitDecay" => Shape::HitDecay { lo: number("lo", 50.0) / 100.0, fall_ms: number("fallMs", 500.0) },
        _ if a.get("lo").is_some() || a.get("fallMs").is_some() => return Err("lo and fallMs go with shape hitDecay".into()),
        "smooth" => Shape::Smooth,
        _ => Shape::Step,
    };
    let points = timed(s, a, matches!(shape, Shape::HitDecay { .. }))?;
    let frame_ms = f64::from(core.session_environment().frame_ms.max(1));
    // Plan every effect first; an error leaves them all alone.
    let (mut plans, mut rows, mut skipped, mut unused) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for id in &ids {
        let (descriptor, name) = target(s, *id, parameter)?;
        let node = &s.effect(*id).unwrap().node;
        let (start, length) = (node.start.total_ms(), node.time_span.total_ms());
        let by = sampling(descriptor, name, length, frame_ms);
        // From the effect's start, as it counts its readings, so a jump falls on one to the last digit.
        let mut timed: Vec<Point> = points.iter().map(|p| (p.0 - start, p.1)).collect();
        let mut moved = 0.0;
        if let Some(by) = by.filter(|_| shape != Shape::Smooth) {
            (timed, moved) = on_readings(&timed, shape, by, length);
        }
        let made = match curve(&timed, shape, 0.0, by.map_or(length, |b| b.span)) {
            None => {
                skipped.push(json!({"effectId":id.0,"reason":"no point falls inside it"}));
                continue;
            }
            Some(Err(needed)) => {
                return Err(format!(
                    "Effect {} needs {needed} curve points (max {MAX_POINTS}): split it into shorter effects and pass them all in effectIds; their curves join up",
                    id.0
                ))
            }
            Some(Ok(made)) => made,
        };
        let mut row = json!({
            "effectId": id.0,
            "inside": made.inside,
            "withinPercent": round(made.within, 1),
            "points": made.points.iter().map(|p| [round(p.0, 3), round(p.1, 2)]).collect::<Vec<_>>(),
        });
        if let Some(by) = by {
            row["sampledEveryMs"] = json!(round(by.step, 3));
            row["movedUpToMs"] = json!(round(moved, 1));
        }
        rows.push(row);
        let (values, used) = with_curve(descriptor, name, &node.params, a, made.points)?;
        if !used {
            unused.push(id.0);
        }
        plans.push((*id, values));
    }
    if plans.is_empty() {
        return Err("No point falls inside any of these effects; times are in the sequence, not from the effect's start".into());
    }
    let mut out = json!({"parameter":parameter,"shape":a["shape"],"effects":rows,"skipped":skipped});
    unused_warning(&mut out, parameter, unused);
    if a["dryRun"] == true {
        out["dryRun"] = json!(true);
        return Ok(out);
    }
    let edited: Vec<u64> = plans.iter().map(|p| p.0 .0).collect();
    write(s, plans, "Curve from points", agent);
    Ok(seq_palette::warn(s, out, &edited))
}

pub(super) const DESCRIPTION: &str = "Write any curve parameter of effects from timed values, in one undo step: a Wipe's MovementCurve, a Curtain's PositionCurve, a LevelCurve. Points: through [[ms, value], ...], times in the sequence (not from the effect's start) and curve values 0..100; or markCollection (id or exact name; minStrength 0..1 drops weaker marks) for the times, with values, one for each mark in turn, a shorter list repeating ([0,100] goes back and forth). shape: smooth is a path that passes every point on time, never overshoots, and slows to a stop where it turns, so the light arrives on each note instead of jumping there and waiting; step holds each value and jumps at the next; hitDecay jumps to each hit's value at once and dies away, fast at first, to lo percent of it (default 50) within fallMs (default 500), then holds, so the next hit lands on a prop that has faded. With hitDecay, markCollection needs no values: each hit's level is its mark's strength x 100 (100 for a mark without one). Before the first point smooth and step wait at its value and hitDecay at lo percent of it; after the last, the curve stays where it ended. Pixel effects (Bars, Curtain, Colorwash...) read their curves once per update interval of the show (sampledEveryMs, usually 50), counted from the effect's start, and a Wipe its MovementCurve every 50 ms: a jump written between two readings would show late and a hit weaker. So with step and hitDecay each jump is moved to the nearest reading, at most half an interval away (movedUpToMs; more only when the effect's length isn't whole intervals and the point is in its last moments), where it shows at full height; two on one reading become the strongest hit or the last step. For exact times start an effect on the hit, or use a Pulse, or a Wipe's LevelCurve, which play continuously and are never moved. smooth isn't moved. Moving or resizing the effect afterwards, or changing the update interval, needs the call again. Points just before and after an effect count, so a passage split over effects end to end joins up: pass them all in effectIds. The curve stays within 128 points by itself: every point, jump and end of a fall is kept, and the bends between are fitted as closely as the rest allows (withinPercent, how far they may be off). Only when those alone are too many (about 126 points for smooth, 63 changes for step, 42 to 63 hits) is the call refused, nothing changed: split the effect. params sets other parameters in the same step, e.g. {\"WipeMovement\":\"Movement\"} or {\"MovementType\":\"Position\"}; a warning says when the effect's settings leave the curve unused. Returns each effect's points and how many of yours are inside, and effects none falls in, left alone, in skipped. dryRun:true only returns them. effect_curve_from_melody reads the tune itself; effect_curve_from_hits is for how far Bars and Spirals travel. Example: {sequenceId, effectIds:[12], parameter:\"LevelCurve\", shape:\"hitDecay\", markCollection:\"Kicks\", lo:50, fallMs:560}.";

pub(super) fn schema() -> Value {
    let percent = json!({"type":"number","minimum":0,"maximum":100});
    json!({
        "sequenceId": {"type":"string","minLength":1,"maxLength":256},
        "effectIds": {"type":"array","items":{"type":"integer","minimum":0},"minItems":1,"maxItems":256,"examples":[[12]]},
        "parameter": {"type":"string","minLength":1,"maxLength":256,"description":"The curve parameter's name, as effect_parameters reports it","examples":["MovementCurve","PositionCurve","LevelCurve"]},
        "shape": {"type":"string","enum":["smooth","step","hitDecay"]},
        "through": {"type":"array","items":{"type":"array","items":{"type":"number","minimum":0,"maximum":3600000},"minItems":2,"maxItems":2},"minItems":1,"maxItems":10000,"description":"[time in the sequence in ms, curve value 0..100] pairs","examples":[[[1000,20],[1500,80],[2000,40]]]},
        "markCollection": {"type":"string","minLength":1,"maxLength":256},
        "minStrength": {"type":"number","minimum":0,"maximum":1},
        "values": {"type":"array","items":percent,"minItems":1,"maxItems":10000,"examples":[[0,100]]},
        "lo": percent,
        "fallMs": {"type":"number","minimum":1,"maximum":60000},
        "params": {"type":"object","description":"Other parameters to set in the same undo step, name to value as effect_parameters reports them","examples":[{"WipeMovement":"Movement"}]},
        "dryRun": {"type":"boolean"},
    })
}

#[cfg(test)]
#[path = "studio_point_curve_tests.rs"]
pub(super) mod tests;
