//! effect_curve_from_melody (B163): music_melody's note heights as an effect's curve, such as a Curtain's PositionCurve, so
//! the light rises and falls with the tune.
use super::{
    analyse_to_edit,
    melody::{self, pitch},
    parameter_values,
    point_curve::{on_readings, sampling, Sampling, Shape},
    record,
    rhythm::round,
    seq_palette, string, Gate,
};
use crate::{
    app::AppCore,
    sequence::{EffectId, SequenceSession},
    undo::UndoAction,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use vixen_core::Curve;
use vixen_effects::framework::{EffectDescriptor, ParamKind, ParamValue, Params};

/// The most points effect_set_parameter takes, so a curve written here writes back as read.
pub(super) const MAX_POINTS: usize = 128;
/// A step's jump takes this long, since a curve's points need their own x.
pub(super) const JUMP_MS: f64 = 1.0;

/// A note's start in ms and its height, 0..1.
type Note = (f64, f64);

/// The curve over [start, start + span] ms through `notes` (sorted by time), and how many of them start inside; None when
/// none does. Steps hold each note until the next; a glide runs straight from each note's start to the next one's. The
/// notes either side of the span count too, so a tune split over several effects joins up.
fn curve(notes: &[Note], start: f64, span: f64, glide: bool, low: f64, high: f64) -> Option<(Vec<(f64, f64)>, usize)> {
    let level = |height: f64| (low + (high - low) * height).clamp(0.0, 100.0);
    let x = |t: f64| (t - start) / span * 100.0;
    // Notes up to the jump's length early count as on the effect's start: note times are rounded to a millisecond.
    let first = notes.partition_point(|n| n.0 < start - JUMP_MS);
    let after = notes.partition_point(|n| n.0 < start + span - JUMP_MS);
    let inside = &notes[first..after];
    if inside.is_empty() {
        return None;
    }
    let at = |t: f64| {
        let next = notes.partition_point(|n| n.0 <= t);
        match (next.checked_sub(1).map(|i| notes[i]), notes.get(next)) {
            (Some(a), Some(b)) if glide => level(a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0)),
            (Some(a), _) => level(a.1),
            (None, b) => level(b.map_or(0.0, |b| b.1)),
        }
    };
    let on_start = inside.iter().take_while(|n| n.0 <= start + JUMP_MS).last();
    let mut points = vec![(0.0, on_start.map_or_else(|| at(start), |n| level(n.1)))];
    for n in inside.iter().filter(|n| n.0 > start + JUMP_MS) {
        let (last, to) = (*points.last().unwrap(), (x(n.0), level(n.1)));
        if glide {
            points.push(to);
        } else if to.1 != last.1 {
            points.push(((to.0 - JUMP_MS / span * 100.0).max((last.0 + to.0) / 2.0), last.1));
            points.push(to);
        }
    }
    points.push((100.0, if glide { at(start + span) } else { points.last().unwrap().1 }));
    // A repeated note adds nothing in the middle of a level stretch.
    let mut kept: Vec<(f64, f64)> = Vec::with_capacity(points.len());
    for (i, p) in points.iter().enumerate() {
        let level_on = |other: Option<&(f64, f64)>| other.is_some_and(|o| o.1 == p.1);
        if !(level_on(kept.last()) && level_on(points.get(i + 1))) {
            kept.push(*p);
        }
    }
    Some((kept, inside.len()))
}

/// Steps for an effect of `length` ms at `start`, and how far a jump was moved: when the effect reads its curve only every so
/// often (`by`), each goes to the nearest reading instead of showing up to a whole one late.
fn step_curve(notes: &[Note], start: f64, length: f64, by: Option<Sampling>, low: f64, high: f64) -> (Option<(Vec<(f64, f64)>, usize)>, f64) {
    let Some(by) = by else {
        return (curve(notes, start, length, false, low, high), 0.0);
    };
    // From the effect's start, as it counts its readings.
    let timed: Vec<Note> = notes.iter().map(|n| (n.0 - start, n.1)).collect();
    let (timed, moved) = on_readings(&timed, Shape::Step, by, length);
    (curve(&timed, 0.0, by.span, false, low, high), moved)
}

/// The curve over [start, start + span] ms along the lead's pitch (sorted (ms, height) readings with none in a rest), and
/// how far in percent it may be off it; None when nothing sounds inside. A rest holds the pitch before it. As many points
/// as MAX_POINTS allows: the closest fit that takes no more.
fn pitch_curve(track: &[Note], start: f64, span: f64, low: f64, high: f64) -> Option<(Vec<(f64, f64)>, f64)> {
    let end = start + span;
    if !track.iter().any(|r| r.0 >= start && r.0 < end) {
        return None;
    }
    let mut line: Vec<Note> = Vec::with_capacity(track.len());
    for r in track {
        if let Some(last) = line.last().copied().filter(|l| r.0 - l.0 > pitch::HOP_MS * 1.5) {
            line.push((r.0 - JUMP_MS, last.1));
        }
        line.push(*r);
    }
    let level = |t: f64| (low + (high - low) * pitch::along(&line, t).unwrap_or(0.0)).clamp(0.0, 100.0);
    let mut points = vec![(0.0, level(start))];
    points.extend(line.iter().filter(|r| r.0 > start + JUMP_MS / 2.0 && r.0 < end - JUMP_MS / 2.0).map(|r| ((r.0 - start) / span * 100.0, level(r.0))));
    points.push((100.0, level(end)));
    let mut within = 0.5;
    loop {
        let kept = pitch::thin(&points, within);
        if kept.len() <= MAX_POINTS {
            return Some((kept.into_iter().map(|i| points[i]).collect(), within));
        }
        within *= 1.25;
    }
}

/// The caller's own notes, sorted.
fn given(list: &[Value]) -> Result<Vec<Note>, String> {
    let mut notes = list
        .iter()
        .map(|n| match (n["timeMs"].as_f64(), n["height"].as_f64()) {
            (Some(t), Some(h)) if (0.0..=3_600_000.0).contains(&t) && (0.0..=1.0).contains(&h) => Ok((t, h)),
            _ => Err("Each note is {timeMs: 0..3600000, height: 0..1}".to_string()),
        })
        .collect::<Result<Vec<Note>, _>>()?;
    notes.sort_by(|a, b| a.0.total_cmp(&b.0));
    match notes.windows(2).find(|w| w[1].0 - w[0].0 < 1.0) {
        Some(w) => Err(format!("Two notes start at {} ms", w[0].0)),
        None => Ok(notes),
    }
}

/// The effect's type and its curve parameter of that name.
pub(super) fn target(s: &SequenceSession, id: EffectId, parameter: &str) -> Result<(&'static EffectDescriptor, &'static str), String> {
    let e = s.effect(id).ok_or(format!("Effect {} not found", id.0))?;
    let descriptor = e.descriptor.ok_or(format!("Effect {} has an unknown type", id.0))?;
    let curves = || descriptor.params.iter().filter(|p| matches!(p.kind, ParamKind::Curve)).map(|p| p.name);
    let name = curves().find(|n| *n == parameter).ok_or_else(|| {
        format!("Effect {} ({}) has no curve named {parameter}; its curves: {}", id.0, descriptor.name, curves().collect::<Vec<_>>().join(", "))
    })?;
    Ok((descriptor, name))
}

/// The effects a call names, each once.
pub(super) fn effect_ids(a: &Value) -> Result<Vec<EffectId>, String> {
    let mut ids: Vec<EffectId> = Vec::new();
    for v in a["effectIds"].as_array().ok_or("effectIds must be a list of effect ids")? {
        let id = EffectId(v.as_u64().ok_or("effectIds must be whole numbers")?);
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

type Values = Vec<(&'static str, ParamValue)>;

/// The call's `params` with the curve, and whether the effect uses the curve once they are set.
pub(super) fn with_curve(
    descriptor: &'static EffectDescriptor,
    name: &'static str,
    now: &Params,
    a: &Value,
    points: Vec<(f64, f64)>,
) -> Result<(Values, bool), String> {
    let mut values = a.get("params").map_or(Ok(Vec::new()), |p| parameter_values(descriptor, p)).map_err(|e| format!("params: {e}"))?;
    values.retain(|(n, _)| *n != name);
    values.push((name, ParamValue::Curve(Curve::from_points(points))));
    let mut after = now.clone();
    for (n, v) in &values {
        after.set(n, v.clone());
    }
    let used = descriptor.visible_params(&after).into_iter().any(|i| descriptor.params[i].name == name);
    Ok((values, used))
}

pub(super) fn unused_warning(out: &mut Value, parameter: &str, unused: Vec<u64>) {
    if !unused.is_empty() {
        out["warning"] = json!(format!("{parameter} is not in use with these effects' other settings; set the mode that uses it with params (Curtain: MovementType Position, Wipe: WipeMovement Movement)"));
        out["unusedIn"] = json!(unused);
    }
}

/// Sets every planned value in one undo step.
pub(super) fn write(s: &mut SequenceSession, plans: Vec<(EffectId, Values)>, label: &str, agent: bool) {
    let old = plans.iter().map(|(id, _)| (*id, s.effect(*id).unwrap().node.params.clone())).collect();
    for (id, values) in plans {
        for (name, value) in values {
            s.set_param(id, name, value);
        }
    }
    record(s, label, UndoAction::ParamsChanged { label: label.into(), params: old }, agent);
    s.render_all_dirty();
}

pub(super) fn execute<'a>(core: &'a AppCore, shared: &Arc<Mutex<SequenceSession>>, a: &Value, agent: bool, gate: &mut Gate<'a>) -> Result<Value, String> {
    let ids = effect_ids(a)?;
    let parameter = if a.get("parameter").is_some() { string(a, "parameter")? } else { "PositionCurve" };
    let follow = a["shape"] == "pitch";
    let glide = a["shape"] != "step";
    if follow && a.get("notes").is_some() {
        return Err("notes go with shape glide or step; shape pitch follows the song (corrections puts a stretch right)".into());
    }
    if !follow && a.get("pitchRange").is_some() {
        return Err("pitchRange goes with shape pitch".into());
    }
    if a.get("notes").is_some() && a.get("corrections").is_some() {
        return Err("corrections change the analysed tune; with notes, change the notes".into());
    }
    pitch::asked_range(a)?;
    if !follow && pitch::corrections(a)?.iter().any(|c| matches!(c.fix, pitch::Fix::Range(_))) {
        return Err("A correction's pitchRange goes with shape pitch; give points for glide or step".into());
    }
    let (low, high) = match a.get("range").and_then(Value::as_array) {
        Some(r) => (r[0].as_f64().unwrap_or(0.0), r[1].as_f64().unwrap_or(100.0)),
        None => (0.0, 100.0),
    };
    // A wrong id or parameter is told before the analysis, which takes seconds.
    let (mut from, mut to) = (f64::MAX, 0.0f64);
    {
        let s = shared.lock();
        for id in &ids {
            target(&s, *id, parameter)?;
            let node = &s.effect(*id).unwrap().node;
            from = from.min(node.start.total_ms());
            to = to.max(node.start.total_ms() + node.time_span.total_ms());
        }
    }
    let notes = match a.get("notes").and_then(Value::as_array) {
        Some(list) => given(list)?,
        None if follow => analyse_to_edit(core, shared, agent, gate, || melody::pitch_heights(core, a, shared, from, to))?,
        None => analyse_to_edit(core, shared, agent, gate, || melody::heights(core, a, shared))?,
    };
    let frame_ms = f64::from(core.session_environment().frame_ms.max(1));
    let mut s = shared.lock();
    // Plan every effect first; an error leaves them all alone.
    let (mut plans, mut rows, mut skipped, mut unused) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for id in &ids {
        let (descriptor, name) = target(&s, *id, parameter)?;
        let node = &s.effect(*id).unwrap().node;
        let (start, span) = (node.start.total_ms(), node.time_span.total_ms());
        let by = sampling(descriptor, name, span, frame_ms).filter(|_| !follow && !glide);
        let mut moved = 0.0;
        let made = if follow {
            pitch_curve(&notes, start, span, low, high).map(|(points, within)| (points, 0, Some(within)))
        } else {
            let made = if glide {
                curve(&notes, start, span, true, low, high)
            } else {
                let (made, by_up_to) = step_curve(&notes, start, span, by, low, high);
                moved = by_up_to;
                made
            };
            made.map(|(points, count)| (points, count, None))
        };
        let Some((points, count, within)) = made else {
            skipped.push(json!({"effectId":id.0,"reason":if follow { "no lead pitch sounds inside it" } else { "no lead note starts inside it" }}));
            continue;
        };
        if points.len() > MAX_POINTS {
            return Err(format!(
                "Effect {} spans {count} notes, {} curve points (max {MAX_POINTS}): split it into shorter effects and pass them all in effectIds; their curves join up",
                id.0,
                points.len()
            ));
        }
        let mut row = json!({"effectId":id.0,"points":points.iter().map(|p| [round(p.0, 3), round(p.1, 2)]).collect::<Vec<_>>()});
        match within {
            Some(within) => row["withinPercent"] = json!(round(within, 1)),
            None => row["notes"] = json!(count),
        }
        if let Some(by) = by {
            row["sampledEveryMs"] = json!(round(by.step, 3));
            row["movedUpToMs"] = json!(round(moved, 1));
        }
        rows.push(row);
        let (values, used) = with_curve(descriptor, name, &node.params, a, points)?;
        if !used {
            unused.push(id.0);
        }
        plans.push((*id, values));
    }
    if plans.is_empty() {
        return Err(if follow {
            "No lead pitch sounds inside any of these effects; see music_melody's pitch for where it is, or change pitchRange".into()
        } else {
            "No lead note starts inside any of these effects; see music_melody for where the tune is, or pass notes".to_string()
        });
    }
    let mut out = json!({"parameter":parameter,"shape":if follow { "pitch" } else if glide { "glide" } else { "step" },"effects":rows,"skipped":skipped});
    unused_warning(&mut out, parameter, unused);
    if a["dryRun"] == true {
        out["dryRun"] = json!(true);
        return Ok(out);
    }
    let edited: Vec<u64> = plans.iter().map(|p| p.0 .0).collect();
    write(&mut s, plans, "Curve from melody", agent);
    Ok(seq_palette::warn(&s, out, &edited))
}

pub(super) const DESCRIPTION: &str = "Make effects follow the tune: writes the heights of the song's lead notes (music_melody's height, 0..1 over the song's lead range) over each effect's own time span into one of its curves, in one undo step. For a Curtain's PositionCurve (the default parameter) and any other curve parameter: a Wipe's MovementCurve, a LevelCurve, a position or size curve. effectIds are the effects, all in one call (the song is analysed once, a few seconds). shape: glide (default) runs straight from each note's start to the next one's; step holds each note and jumps at the next; pitch follows the lead's continuous pitch (music_melody's pitch part), for a violin or a voice whose slides, bends and vibrato should show: it listens within pitchRange [low, high] MIDI notes, and heights then run from that range's low to its high (without pitchRange, over the song's lead range). Pixel effects (Curtain, Bars...) read their curves once per update interval of the show (sampledEveryMs, usually 50), counted from the effect's start, and a Wipe its MovementCurve every 50 ms, so with step each jump is moved to the nearest reading, at most half an interval away (movedUpToMs; more only in the last moments of an effect whose length isn't whole intervals), instead of showing late; of two notes on one reading the later counts. glide and pitch aren't moved, nor are curves that play continuously (Pulse, a Wipe's LevelCurve). Moving or resizing the effect afterwards, or changing the update interval, needs the call again. Through a rest, pitch and step holds the last note and glide moves on to the next. range [low,high] is the percent for the lowest and the highest note, default [0,100]; [100,0] turns it upside down. params sets other parameters in the same step, e.g. {\"Edge\":\"Top\"} so a Curtain's light rises from the bottom; a warning says when the effect's settings leave the curve unused. The lead can be read wrong in a dense mix, so check music_melody's rows for the passage first; to correct it pass notes [{timeMs, height}] (times in the sequence), which are used instead and need no song, or put one stretch right with corrections [{rangeMs, points [{timeMs, midi}]}] and keep the rest (with shape pitch a correction can instead give a pitchRange to listen in there). Notes just before and after an effect count, so a tune split over effects end to end joins up; a curve holds at most 128 points (128 changing notes in a glide, 64 in steps), and a longer passage is refused with nothing changed; shape pitch never is, but fits the curve more loosely (withinPercent, how far it may be off), so split a long solo over effects end to end. subdivision and trackedBeats as in music_melody. Returns each effect's note count and points, and effects with no lead note, left alone, in skipped. dryRun:true only returns them. Example: {sequenceId, effectIds:[12], shape:\"step\", range:[10,100], params:{\"Edge\":\"Top\"}}.";

pub(super) fn schema() -> Value {
    json!({
        "sequenceId": {"type":"string","minLength":1,"maxLength":256},
        "effectIds": {"type":"array","items":{"type":"integer","minimum":0},"minItems":1,"maxItems":256,"examples":[[12]]},
        "parameter": {"type":"string","minLength":1,"maxLength":256,"description":"The curve parameter's name, as effect_parameters reports it. Default PositionCurve.","examples":["PositionCurve","MovementCurve"]},
        "shape": {"type":"string","enum":["glide","step","pitch"]},
        "range": {"type":"array","items":{"type":"number","minimum":0,"maximum":100},"minItems":2,"maxItems":2,"examples":[[10,100]]},
        "params": {"type":"object","description":"Other parameters to set in the same undo step, name to value as effect_parameters reports them","examples":[{"Edge":"Top"}]},
        "notes": {"type":"array","items":{"type":"object","properties":{"timeMs":{"type":"number","minimum":0,"maximum":3600000},"height":{"type":"number","minimum":0,"maximum":1}},"required":["timeMs","height"]},"minItems":1,"maxItems":10000,"description":"The notes to follow instead of the analysis. Extra fields are ignored, so music_melody's notes can be passed as they are.","examples":[[{"timeMs":1000,"height":0.2},{"timeMs":1500,"height":0.8}]]},
        "subdivision": {"type":"string","enum":["auto","16","12"],"description":"Steps per bar, as in music_rhythm."},
        "trackedBeats": {"type":"boolean","description":"true ignores the sequence's Beat Grid. Default false."},
        "pitchRange": pitch::range_schema(),
        "corrections": pitch::corrections_schema(),
        "dryRun": {"type":"boolean"},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_hold_and_glides_connect() {
        let notes = [(0.0, 0.0), (1000.0, 0.5), (1500.0, 0.5), (2000.0, 1.0), (4000.0, 0.0)];
        let shape = |start, span, glide| Curve::from_points(curve(&notes, start, span, glide, 20.0, 80.0).unwrap().0);
        let step = shape(1000.0, 2000.0, false);
        // A repeated note adds no point: the start, the jump and the end.
        assert_eq!(step.points.len(), 4, "{step:?}");
        assert_eq!([0.0, 49.0, 50.0, 100.0].map(|x| step.get_value(x)), [50.0, 50.0, 80.0, 80.0]);
        let glide = shape(1000.0, 2000.0, true);
        assert_eq!([0.0, 25.0, 37.5, 50.0, 75.0, 100.0].map(|x| glide.get_value(x)), [50.0, 50.0, 65.0, 80.0, 65.0, 50.0]);
        // The next effect picks up where this one ends, and one that starts between notes knows the note before.
        assert_eq!(shape(3000.0, 2000.0, true).get_value(0.0), 50.0);
        assert_eq!(shape(500.0, 1000.0, false).get_value(0.0), 20.0);
        // Before the first note the light waits at its height; upside down works too.
        let (late, count) = curve(&[(500.0, 1.0)], 0.0, 1000.0, false, 100.0, 0.0).unwrap();
        assert_eq!((late, count), (vec![(0.0, 0.0), (100.0, 0.0)], 1));
        assert!(curve(&notes, 2100.0, 1000.0, true, 0.0, 100.0).is_none());
        // Every x is its own, however close the notes.
        let dense: Vec<Note> = (0..40).map(|i| (i as f64 * 1.5, f64::from(i % 2))).collect();
        let points = curve(&dense, 0.0, 60.0, false, 0.0, 100.0).unwrap().0;
        assert!(points.windows(2).all(|w| w[0].0 < w[1].0), "{points:?}");
    }

    #[test]
    fn rendered_steps_show_on_the_reading_nearest_each_note() {
        // Notes late in the Wipe's 50 ms steps, in an effect that starts at an odd time.
        let notes = [(1013.0, 0.2), (1633.0, 0.5), (2243.0, 0.8), (2853.0, 0.3)];
        let wipe = vixen_effect_registry::all().iter().find(|d| d.name == "Wipe").unwrap();
        let changes = |points: Vec<(f64, f64)>| -> Vec<usize> {
            let params = [("WipeMovement", ParamValue::Enum("Movement".into())), ("MovementCurve", ParamValue::Curve(Curve::from_points(points)))];
            let frames = super::super::point_curve::tests::rendered("Wipe", 1980, &params);
            (1..frames.len()).filter(|k| frames[*k] != frames[*k - 1]).map(|k| k * 5).collect()
        };
        let by = sampling(wipe, "MovementCurve", 1980.0, 50.0);
        let (made, moved) = step_curve(&notes, 1013.0, 1980.0, by, 0.0, 100.0);
        // The notes are 620, 1230 and 1840 ms in.
        assert_eq!((changes(made.unwrap().0), moved), (vec![600, 1250, 1850], 20.0));
        let before = changes(curve(&notes, 1013.0, 1980.0, false, 0.0, 100.0).unwrap().0);
        assert_eq!(before[0], 650, "at its own time the first shows 30 ms late: {before:?}");
        // A note just before a join is on the next effect's first reading, not lost between the two.
        let notes = [(0.0, 0.2), (1980.0, 0.9)];
        let part = |start: f64| step_curve(&notes, start, 2000.0, sampling(wipe, "MovementCurve", 2000.0, 50.0), 0.0, 100.0).0;
        assert_eq!(part(0.0), Some((vec![(0.0, 20.0), (100.0, 20.0)], 1)));
        assert_eq!(part(2000.0), Some((vec![(0.0, 90.0), (100.0, 90.0)], 1)));
    }

    #[test]
    fn a_pitch_curve_keeps_slides_holds_rests_and_fits() {
        // A slide from 0 to 1 over a second, a rest, then a steady middle.
        let mut track: Vec<Note> = (0..=100).map(|i| (f64::from(i) * 10.0, f64::from(i) / 100.0)).collect();
        track.extend((150..=200).map(|i| (f64::from(i) * 10.0, 0.5)));
        let (points, within) = pitch_curve(&track, 0.0, 2000.0, 0.0, 100.0).unwrap();
        assert!(points.len() == 5 && within == 0.5, "{points:?}");
        let shape = Curve::from_points(points);
        for (x, wanted) in [(0.0, 0.0), (25.0, 50.0), (50.0, 100.0), (74.0, 100.0), (75.0, 50.0), (100.0, 50.0)] {
            assert!((shape.get_value(x) - wanted).abs() < 0.6, "{x}: {}", shape.get_value(x));
        }
        // Two effects end to end meet, upside down too, and one in the rest is left alone.
        let ends = |start: f64| pitch_curve(&track, start, 500.0, 100.0, 0.0).unwrap().0;
        assert_eq!((ends(0.0).last().unwrap().1, ends(500.0)[0].1), (50.0, 50.0));
        assert!(pitch_curve(&track, 1100.0, 300.0, 0.0, 100.0).is_none());
        // A minute of vibrato still fits.
        let wobble: Vec<Note> = (0..6000).map(|i| (f64::from(i) * 10.0, 0.5 + 0.1 * (f64::from(i) * 0.35).sin())).collect();
        let (points, within) = pitch_curve(&wobble, 0.0, 60_000.0, 0.0, 100.0).unwrap();
        assert!(points.len() <= MAX_POINTS && within > 0.5, "{} {within}", points.len());
    }

    #[test]
    fn a_curtain_follows_given_notes_in_one_undo_step() {
        let base = std::env::temp_dir().join(format!("studio-melody-curve-{}", uuid::Uuid::new_v4()));
        let core = AppCore::open(base.clone(), true).unwrap();
        let try_run = |name: &str, args: Value| crate::studio_sequence::execute(&core, name, &args, true);
        let run = |name: &str, args: Value| try_run(name, args).unwrap();
        let tree = core.studio_display.execute(&core, "element_create", &json!({"name": "Tree"}), false).unwrap()["result"]["ids"][0].clone();
        let id = run("sequence_create", json!({"lengthMs": 60000}))["sequenceId"].clone();
        let add = |effect: &str, start: f64, params: Value| {
            let type_id = vixen_effect_registry::all().iter().find(|d| d.name == effect).unwrap().type_id.to_string();
            run("effect_add", json!({"sequenceId":id,"typeId":type_id,"targetId":tree,"startMs":start,"durationMs":2000,"params":params}))["effectId"].clone()
        };
        let read = |effect: &Value, name: &str| {
            let all = run("effect_parameters", json!({"sequenceId":id,"effectId":effect}));
            all["parameters"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap()["value"].clone()
        };
        let undo = || run("sequence_status", json!({"sequenceId":id}))["undo"].as_array().unwrap().len();
        let (one, two, late) = (add("Curtain", 0.0, json!({})), add("Curtain", 2000.0, json!({})), add("Curtain", 9000.0, json!({})));
        let before = (read(&one, "PositionCurve"), read(&two, "Edge"), undo());
        let notes = json!([{"timeMs":3000,"height":1},{"timeMs":0,"height":0,"name":"C4"},{"timeMs":1000,"height":0.5}]);
        let args = json!({"sequenceId":id,"effectIds":[one,two,late],"notes":notes,"shape":"step","params":{"Edge":"Top"}});

        let mut dry = args.clone();
        dry["dryRun"] = json!(true);
        assert_eq!(run("effect_curve_from_melody", dry)["effects"].as_array().unwrap().len(), 2);
        assert_eq!((read(&one, "PositionCurve"), undo()), (before.0.clone(), before.2), "a dry run changes nothing");

        let done = run("effect_curve_from_melody", args);
        assert!(done["skipped"][0]["effectId"] == late && done.get("warning").is_none(), "{done}");
        assert_eq!(read(&one, "PositionCurve"), json!([[0.0,0.0],[49.95,0.0],[50.0,50.0],[100.0,50.0]]));
        assert_eq!(read(&two, "PositionCurve"), json!([[0.0,50.0],[49.95,50.0],[50.0,100.0],[100.0,100.0]]));
        assert_eq!((read(&two, "Edge"), undo()), (json!("Top"), before.2 + 1));
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!((read(&one, "PositionCurve"), read(&two, "Edge"), undo()), before, "one Undo puts both back");

        // A Wipe only reads MovementCurve in Movement mode, which params can set.
        let wipe = add("Wipe", 0.0, json!({"WipeMovement":"Count"}));
        let mut args = json!({"sequenceId":id,"effectIds":[wipe],"parameter":"MovementCurve","notes":notes});
        assert_eq!(run("effect_curve_from_melody", args.clone())["unusedIn"], json!([wipe]));
        args["params"] = json!({"WipeMovement":"Movement"});
        assert!(run("effect_curve_from_melody", args.clone()).get("warning").is_none());

        // Steps go to a pixel effect's readings, and the answer says how far; glides and a Pulse's steps stay where they are.
        let pulse = add("Pulse", 0.0, json!({}));
        for (effect, parameter, shape, x, told) in [
            (&one, "PositionCurve", "step", 50.0, [json!(50.0), json!(13.0)]),
            (&one, "PositionCurve", "glide", 49.35, [Value::Null, Value::Null]),
            (&pulse, "LevelCurve", "step", 49.35, [Value::Null, Value::Null]),
        ] {
            let args = json!({"sequenceId":id,"effectIds":[effect],"parameter":parameter,"shape":shape,"notes":[{"timeMs":0,"height":0},{"timeMs":987,"height":1}],"dryRun":true});
            let out = run("effect_curve_from_melody", args)["effects"][0].clone();
            assert!(out["points"].as_array().unwrap().contains(&json!([x, 100.0])), "{out}");
            assert_eq!([out["sampledEveryMs"].clone(), out["movedUpToMs"].clone()], told);
        }

        // Refusals change nothing.
        let steps = undo();
        let fail = |change: Value| {
            let mut args = json!({"sequenceId":id,"effectIds":[one],"notes":notes});
            args.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            try_run("effect_curve_from_melody", args).unwrap_err()
        };
        let wrong = fail(json!({"parameter":"Edge"}));
        assert!(wrong.contains("no curve named Edge") && wrong.contains("PositionCurve"), "{wrong}");
        assert!(fail(json!({"effectIds":[one, 999_999]})).contains("999999 not found"));
        assert!(fail(json!({"effectIds":[late]})).contains("No lead note"));
        assert!(fail(json!({"shape":"pitch"})).contains("shape glide or step"));
        assert!(fail(json!({"pitchRange":[60,70]})).contains("shape pitch"));
        assert!(fail(json!({"corrections":[{"rangeMs":[0,10],"points":[]}]})).contains("change the notes"));
        assert!(fail(json!({"notes":[{"timeMs":5,"height":0},{"timeMs":5,"height":1}]})).contains("Two notes"));
        let run_of_notes: Vec<Value> = (0..180).map(|i| json!({"timeMs":i * 10,"height":f64::from(i % 2)})).collect();
        assert!(fail(json!({"notes":run_of_notes})).contains("split it"));
        assert_eq!(undo(), steps);
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(&base);
    }
}
