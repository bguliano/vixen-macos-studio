//! The lead's continuous pitch (#84): every 10 ms inside a pitch range, so slides, bends and vibrato can be followed where
//! music_melody's notes only step, with corrections by hand for a stretch the tracker reads wrong.
use super::{hz, midi, peaks, round, Spectrum, HARMONIC, HIGH_MIDI, LOW_MIDI, PEAK_FLOOR, PEAK_OVER_MEDIAN};
use crate::studio_display::cancel::stopped;
use serde_json::{json, Value};

/// Time between two readings; they fall on multiples of it, so neighbouring effects read the same track.
pub(in super::super) const HOP_MS: f64 = 10.0;
/// Readings that make a sound, counting those above this share of its strongest one: the window spreads a click over some
/// 90 ms, but weakly. Anything shorter is a blip.
const MIN_RUN: usize = 8;
const SOUNDING: f64 = 0.4;
/// Pitches weighed against each other at each moment.
const CANDIDATES: usize = 6;
/// A move of more semitones than this in one hop is a new note, not a slide.
const SLIDE: f64 = 1.0;
/// What a jump to another note costs, against 1 per reading for the strongest pitch: a backing part has to win for longer
/// than a moment to take the track over.
const JUMP: f64 = 1.5;
/// What starting or stopping to sound costs, and what a silent reading earns.
const VOICING: f64 = 0.5;
const SILENT: f64 = 0.2;
/// The widest pitch range: C2 to C8.
const LOWEST: i32 = 36;
const HIGHEST: i32 = 108;
/// The longest range music_melody lists.
const MAX_LIST_MS: f64 = 120_000.0;
/// A listed track's straight lines stay this close to the readings, in semitones.
const LIST_WITHIN: f64 = 0.1;

/// The pitch at one moment (fractional MIDI note, strength 0..1), or None where nothing clear sounds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Reading {
    pub ms: f64,
    pub pitch: Option<(f64, f64)>,
}

/// How a stretch is corrected: straight lines through the caller's (ms, MIDI note) points (none = silence), or tracked
/// again in another pitch range.
#[derive(Clone, Debug)]
pub(in super::super) enum Fix {
    Points(Vec<(f64, f64)>),
    Range((i32, i32)),
}

#[derive(Clone, Debug)]
pub(in super::super) struct Correction {
    pub from: f64,
    pub to: f64,
    pub fix: Fix,
}

fn pair(v: &Value) -> Option<(f64, f64)> {
    match v.as_array()?.as_slice() {
        [a, b] => Some((a.as_f64()?, b.as_f64()?)),
        _ => None,
    }
}

fn pitch_range(v: &Value) -> Result<(i32, i32), String> {
    pair(v)
        .filter(|(lo, hi)| lo < hi && *lo >= f64::from(LOWEST) && *hi <= f64::from(HIGHEST))
        .map(|(lo, hi)| (lo.round() as i32, hi.round() as i32))
        .ok_or(format!("pitchRange must be [low, high] MIDI notes from {LOWEST} to {HIGHEST} with low < high"))
}

/// The call's pitchRange, when it has one.
pub(in super::super) fn asked_range(a: &Value) -> Result<Option<(i32, i32)>, String> {
    a.get("pitchRange").map(pitch_range).transpose()
}

/// The call's corrections, sorted by time.
pub(in super::super) fn corrections(a: &Value) -> Result<Vec<Correction>, String> {
    let Some(list) = a.get("corrections") else { return Ok(Vec::new()) };
    let mut out = list
        .as_array()
        .ok_or("corrections must be a list")?
        .iter()
        .map(|c| {
            let (from, to) = c
                .get("rangeMs")
                .and_then(pair)
                .filter(|(from, to)| *from >= 0.0 && from < to)
                .ok_or("Each correction needs rangeMs [startMs, endMs] with startMs < endMs")?;
            let fix = match (c.get("points"), c.get("pitchRange")) {
                (Some(points), None) => {
                    let mut points = points
                        .as_array()
                        .ok_or("A correction's points must be a list")?
                        .iter()
                        .map(|p| match (p["timeMs"].as_f64(), p["midi"].as_f64()) {
                            (Some(t), Some(m)) if t >= from && t <= to && (0.0..=127.0).contains(&m) => Ok((t, m)),
                            _ => Err(format!("Each point is {{timeMs, midi: 0..127}} inside its correction's rangeMs [{from}, {to}]")),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    points.sort_by(|a, b| a.0.total_cmp(&b.0));
                    if let Some(w) = points.windows(2).find(|w| w[1].0 - w[0].0 < 1.0) {
                        return Err(format!("Two points of a correction are at {} ms", w[0].0));
                    }
                    Fix::Points(points)
                }
                (None, Some(range)) => Fix::Range(pitch_range(range)?),
                _ => return Err("Each correction needs either points or pitchRange".into()),
            };
            Ok(Correction { from, to, fix })
        })
        .collect::<Result<Vec<_>, String>>()?;
    out.sort_by(|a, b| a.from.total_cmp(&b.from));
    match out.windows(2).find(|w| w[1].from < w[0].to) {
        Some(w) => Err(format!("Two corrections overlap at {} ms", w[1].from)),
        None => Ok(out),
    }
}

/// The value at `t` on straight lines through sorted `points`, held before the first and after the last.
pub(in super::super) fn along(points: &[(f64, f64)], t: f64) -> Option<f64> {
    let next = points.partition_point(|p| p.0 <= t);
    match (next.checked_sub(1).map(|i| points[i]), points.get(next)) {
        (Some(a), Some(b)) => Some(a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0)),
        (Some(p), None) => Some(p.1),
        (None, p) => p.map(|p| p.1),
    }
}

/// The pitches that could be the lead at one moment, strongest first: (MIDI note, score as in the lead note's).
fn candidates(m: &[f64], bin_hz: f64, (low, high): (i32, i32)) -> Vec<(f64, f64)> {
    let (low, high) = (hz(f64::from(low) - 0.5), hz(f64::from(high) + 0.5));
    // The noise level is read an octave wider each way: a narrow range may hold little but the note itself.
    let bin = |f: f64| ((f / bin_hz) as usize).min(m.len() - 1);
    let mut around = m[bin(low / 2.0)..=bin(high * 2.0)].to_vec();
    let middle = around.len() / 2;
    let median = *around.select_nth_unstable_by(middle, f64::total_cmp).1;
    let at = |f: f64| {
        let (a, b) = ((f * 0.9857 / bin_hz).round() as usize, (f * 1.0145 / bin_hz).round() as usize);
        m.get(a..=b.min(m.len() - 1)).map_or(0.0, |s| s.iter().copied().fold(0.0, f64::max))
    };
    let mut found: Vec<(f64, f64)> = peaks(m, bin_hz, low, high)
        .into_iter()
        .filter(|(_, v)| *v >= PEAK_OVER_MEDIAN * median)
        .map(|(f, v)| (midi(f), v + (2..=4).map(|h| HARMONIC.powi(h - 1) * at(f * f64::from(h))).sum::<f64>()))
        .collect();
    found.sort_by(|a, b| b.1.total_cmp(&a.1));
    found.truncate(CANDIDATES);
    found
}

/// The smoothest strong path through each moment's candidates (Viterbi): an index into them, or None for silence.
fn path(moments: &[Vec<(f64, f64)>]) -> Vec<Option<usize>> {
    // State 0 is silence, state i + 1 candidate i.
    let mut total = vec![0.0f64];
    let mut back: Vec<Vec<usize>> = Vec::with_capacity(moments.len());
    for (k, now) in moments.iter().enumerate() {
        let before: &[(f64, f64)] = if k == 0 { &[] } else { &moments[k - 1] };
        let best = now.first().map_or(1.0, |c| c.1).max(1e-12);
        let (mut next, mut from) = (Vec::with_capacity(now.len() + 1), Vec::with_capacity(now.len() + 1));
        for state in 0..=now.len() {
            let earns = if state == 0 { SILENT } else { now[state - 1].1 / best };
            let cost = |earlier: usize| match (earlier, state) {
                (0, 0) => 0.0,
                (0, _) | (_, 0) => VOICING,
                (e, s) => match (before[e - 1].0 - now[s - 1].0).abs() {
                    d if d <= SLIDE => 0.1 * d,
                    d => JUMP + 0.05 * d.min(12.0),
                },
            };
            let (earlier, sum) = (0..total.len()).map(|e| (e, total[e] - cost(e))).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
            next.push(sum + earns);
            from.push(earlier);
        }
        total = next;
        back.push(from);
    }
    let mut state = (0..total.len()).max_by(|a, b| total[*a].total_cmp(&total[*b])).unwrap_or(0);
    let mut out = vec![None; moments.len()];
    for k in (0..moments.len()).rev() {
        out[k] = state.checked_sub(1);
        state = back[k][state];
    }
    out
}

/// Stretches of readings that belong to one sound: no silence and no jump inside.
fn runs(track: &[Reading]) -> Vec<std::ops::Range<usize>> {
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    for (i, r) in track.iter().enumerate() {
        let Some((now, _)) = r.pitch else { continue };
        let on = i > 0 && track[i - 1].pitch.is_some_and(|(before, _)| (now - before).abs() <= SLIDE);
        match out.last_mut() {
            Some(last) if on => last.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}

/// The readings in [from, to] ms with one pitch range and no corrections.
fn follow(samples: &[f32], sr: f64, from: f64, to: f64, range: (i32, i32)) -> Vec<Reading> {
    let Some(mut spectrum) = Spectrum::new(samples, sr, 0.08) else { return Vec::new() };
    let bin_hz = spectrum.bin_hz();
    let mut magnitude = vec![0.0; spectrum.window.len() / 2 + 1];
    let times: Vec<f64> = ((from.max(0.0) / HOP_MS).ceil() as usize..=(to.max(0.0) / HOP_MS).floor() as usize).map(|i| i as f64 * HOP_MS).collect();
    let mut moments = Vec::with_capacity(times.len());
    for t in &times {
        if stopped() {
            return Vec::new();
        }
        magnitude.fill(0.0);
        spectrum.add(*t, &mut magnitude);
        moments.push(candidates(&magnitude, bin_hz, range));
    }
    let mut strong: Vec<f64> = moments.iter().filter_map(|m| m.first()).map(|c| c.1).collect();
    strong.sort_by(f64::total_cmp);
    let full = strong.get(strong.len() * 95 / 100).copied().unwrap_or(1.0);
    moments.iter_mut().for_each(|m| m.retain(|c| c.1 >= PEAK_FLOOR * full));
    let mut track: Vec<Reading> = times
        .iter()
        .zip(path(&moments))
        .zip(&moments)
        .map(|((ms, state), found)| Reading { ms: *ms, pitch: state.map(|i| (found[i].0, (found[i].1 / full).min(1.0))) })
        .collect();
    for run in runs(&track) {
        let strength = |r: &Reading| r.pitch.map_or(0.0, |p| p.1);
        let strongest = track[run.clone()].iter().map(strength).fold(0.0, f64::max);
        if track[run.clone()].iter().filter(|r| strength(r) >= SOUNDING * strongest).count() < MIN_RUN {
            track[run].iter_mut().for_each(|r| r.pitch = None);
        }
    }
    track
}

/// The lead's pitch in [from, to] ms: tracked within `range`, with the caller's corrections put in.
pub(in super::super) fn track(samples: &[f32], sr: f64, from: f64, to: f64, range: (i32, i32), corrections: &[Correction]) -> Vec<Reading> {
    let to = to.min(samples.len() as f64 * 1000.0 / sr);
    let mut track = follow(samples, sr, from, to, range);
    for c in corrections.iter().filter(|c| c.from < to && c.to > from) {
        let again = match &c.fix {
            Fix::Points(_) => Vec::new(),
            Fix::Range(range) => follow(samples, sr, c.from.max(from), c.to.min(to), *range),
        };
        for r in track.iter_mut().filter(|r| r.ms >= c.from && r.ms < c.to) {
            r.pitch = match &c.fix {
                Fix::Points(points) => along(points, r.ms).map(|m| (m, 1.0)),
                Fix::Range(_) => again.iter().find(|a| a.ms == r.ms).and_then(|a| a.pitch),
            };
        }
    }
    track
}

/// The points of a line that keep every other one within `within` of the straight lines between them (Douglas-Peucker,
/// measured upright); the first and last always stay.
pub(in super::super) fn thin(points: &[(f64, f64)], within: f64) -> Vec<usize> {
    let mut keep = vec![false; points.len()];
    let mut open = Vec::new();
    if let Some(last) = points.len().checked_sub(1) {
        keep[0] = true;
        keep[last] = true;
        open.push((0, last));
    }
    while let Some((a, b)) = open.pop() {
        let off = |i: usize| (points[i].1 - along(&[points[a], points[b]], points[i].0).unwrap()).abs();
        if let Some((i, far)) = (a + 1..b).map(|i| (i, off(i))).max_by(|x, y| x.1.total_cmp(&y.1)) {
            if far > within {
                keep[i] = true;
                open.push((a, i));
                open.push((i, b));
            }
        }
    }
    (0..points.len()).filter(|i| keep[*i]).collect()
}

/// music_melody's pitch list: every `every` ms, or only the points straight lines need; midi null = nothing clear sounds.
fn list(track: &[Reading], every: Option<f64>) -> Vec<Value> {
    let row = |r: &Reading| json!({"timeMs":round(r.ms, 0),"midi":r.pitch.map(|p| round(p.0, 2)),"strength":r.pitch.map_or(0.0, |p| round(p.1, 2))});
    if let Some(every) = every {
        return track.iter().step_by((every / HOP_MS).round().max(1.0) as usize).map(row).collect();
    }
    let mut out = Vec::new();
    for run in runs(track) {
        let points: Vec<(f64, f64)> = track[run.clone()].iter().map(|r| (r.ms, r.pitch.unwrap().0)).collect();
        out.extend(thin(&points, LIST_WITHIN).into_iter().map(|i| row(&track[run.start + i])));
        if let Some(rest) = track.get(run.end).filter(|r| r.pitch.is_none()) {
            out.push(row(rest));
        }
    }
    out
}

/// Refuses arguments that only mean something for the pitch track, when it isn't asked for; and a range too long to list.
pub(super) fn check(a: &Value, wanted: bool, from: f64, to: f64) -> Result<(), String> {
    if !wanted {
        return match ["pitchRange", "pitchEveryMs", "corrections"].iter().find(|k| a.get(**k).is_some()) {
            Some(k) => Err(format!("{k} needs \"pitch\" in include")),
            None => Ok(()),
        };
    }
    if to - from > MAX_LIST_MS {
        return Err(format!("The pitch track covers at most {} s at a time: pass rangeMs", MAX_LIST_MS / 1000.0));
    }
    asked_range(a)?;
    corrections(a).map(|_| ())
}

/// music_melody's pitch part over [from, to] ms.
pub(super) fn part(a: &Value, samples: &[f32], sr: f64, from: f64, to: f64) -> Result<Value, String> {
    let range = asked_range(a)?.unwrap_or((LOW_MIDI, HIGH_MIDI));
    Ok(list(&track(samples, sr, from, to, range, &corrections(a)?), a.get("pitchEveryMs").and_then(Value::as_f64)).into())
}

pub(in super::super) fn range_schema() -> Value {
    json!({"type":"array","items":{"type":"integer","minimum":LOWEST,"maximum":HIGHEST},"minItems":2,"maxItems":2,"description":"The lowest and highest MIDI note the pitch track listens for (60 = C4). Default [60,96]. A range just around the lead keeps other parts out.","examples":[[67,93]]})
}

pub(in super::super) fn corrections_schema() -> Value {
    json!({
        "type":"array","minItems":1,"maxItems":100,
        "description":"Stretches to correct, leaving the rest as analysed. Each has rangeMs and either points [{timeMs, midi}], the right pitch by hand (straight lines between points, held out to the range's ends; midi may be fractional; an empty list = nothing sounds), or pitchRange, to track the stretch again listening only there.",
        "items":{"type":"object","properties":{
            "rangeMs":{"type":"array","items":{"type":"number","minimum":0,"maximum":3600000},"minItems":2,"maxItems":2},
            "points":{"type":"array","maxItems":1000,"items":{"type":"object","properties":{"timeMs":{"type":"number","minimum":0,"maximum":3600000},"midi":{"type":"number","minimum":0,"maximum":127}},"required":["timeMs","midi"]}},
            "pitchRange":{"type":"array","items":{"type":"integer","minimum":LOWEST,"maximum":HIGHEST},"minItems":2,"maxItems":2}
        },"required":["rangeMs"],"additionalProperties":false},
        "examples":[[{"rangeMs":[61200,63100],"points":[{"timeMs":61200,"midi":76},{"timeMs":62000,"midi":79}]}],[{"rangeMs":[61200,63100],"pitchRange":[74,84]}]]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    const SR: f64 = 44_100.0;

    /// A tone with four falling harmonics whose pitch moves with time, over [from, to] ms.
    fn sing(out: &mut [f32], from: f64, to: f64, gain: f64, pitch: impl Fn(f64) -> f64) {
        let mut phase = 0.0;
        for i in (from * SR / 1000.0) as usize..((to * SR / 1000.0) as usize).min(out.len()) {
            phase += 2.0 * PI * hz(pitch(i as f64 * 1000.0 / SR)) / SR;
            out[i] += (gain * (1..=4).map(|h| (phase * f64::from(h)).sin() / f64::from(h)).sum::<f64>()) as f32;
        }
    }

    fn silence(ms: f64) -> Vec<f32> {
        vec![0.0; (ms * SR / 1000.0) as usize]
    }

    fn at(track: &[Reading], ms: f64) -> Option<f64> {
        track.iter().find(|r| r.ms == ms).unwrap().pitch.map(|p| p.0)
    }

    #[test]
    fn a_slide_and_vibrato_are_followed_over_a_bass() {
        // A4 held, a slide up to E5 over 400 ms, then E5 with a 5.5 Hz vibrato of half a semitone; then a rest.
        let pitch = |t: f64| match t {
            t if t < 600.0 => 69.0,
            t if t < 1000.0 => 69.0 + 7.0 * (t - 600.0) / 400.0,
            t => 76.0 + 0.5 * (2.0 * PI * 5.5 * (t - 1000.0) / 1000.0).sin(),
        };
        let mut audio = silence(3000.0);
        sing(&mut audio, 100.0, 2200.0, 0.15, pitch);
        sing(&mut audio, 0.0, 3000.0, 0.2, |_| 33.0);
        let found = track(&audio, SR, 0.0, 3000.0, (64, 88), &[]);
        for t in (200..=2100).step_by(10).map(f64::from) {
            let heard = at(&found, t).unwrap_or_else(|| panic!("nothing at {t}"));
            assert!((heard - pitch(t)).abs() < 0.3, "{t}: {heard} for {}", pitch(t));
        }
        assert!(found.iter().filter(|r| r.ms > 2300.0).all(|r| r.pitch.is_none()));
        // The list needs far fewer points, and lines through them stay on the pitch.
        let listed: Vec<(f64, f64)> = list(&found, None).iter().filter_map(|p| Some((p["timeMs"].as_f64()?, p["midi"].as_f64()?))).collect();
        assert!(listed.len() < 80, "{}", listed.len());
        assert!((along(&listed, 800.0).unwrap() - 72.5).abs() < 0.3, "{listed:?}");
        assert_eq!(list(&found, None).last().unwrap()["midi"], Value::Null);
        assert_eq!(list(&found, Some(50.0)).len(), 61);
    }

    #[test]
    fn a_blip_and_a_short_louder_part_do_not_take_the_track() {
        let mut audio = silence(2000.0);
        sing(&mut audio, 0.0, 1500.0, 0.1, |_| 72.0);
        sing(&mut audio, 700.0, 740.0, 0.13, |_| 79.0);
        sing(&mut audio, 1750.0, 1770.0, 0.1, |_| 84.0);
        let found = track(&audio, SR, 0.0, 2000.0, (60, 96), &[]);
        assert!((100..1400).step_by(10).all(|t| at(&found, f64::from(t)).is_some_and(|m| (m - 72.0).abs() < 0.3)));
        assert!(found.iter().filter(|r| r.ms > 1600.0).all(|r| r.pitch.is_none()));
        // A fast 16th (88 ms) between two others is no blip.
        let mut audio = silence(1000.0);
        [(300.0, 72.0), (388.0, 76.0), (476.0, 79.0)].iter().for_each(|(from, m)| sing(&mut audio, *from, from + 88.0, 0.1, |_| *m));
        let found = track(&audio, SR, 0.0, 1000.0, (60, 96), &[]);
        assert_eq!([340.0, 430.0, 520.0].map(|t| at(&found, t).map(f64::round)), [Some(72.0), Some(76.0), Some(79.0)]);
    }

    #[test]
    fn a_stretch_is_corrected_by_points_or_another_range() {
        // A louder part a sixth up takes over from 1000 to 1600 ms.
        let mut audio = silence(2600.0);
        sing(&mut audio, 0.0, 2600.0, 0.08, |_| 67.0);
        sing(&mut audio, 1000.0, 1600.0, 0.3, |_| 76.0);
        let read = |corrections: Value| track(&audio, SR, 0.0, 2600.0, (60, 96), &super::corrections(&json!({"corrections":corrections})).unwrap());
        let near = |heard: Option<f64>, wanted: f64| heard.is_some_and(|h| (h - wanted).abs() < 0.3);
        assert!(near(at(&track(&audio, SR, 0.0, 2600.0, (60, 96), &[]), 1300.0), 76.0));
        let again = read(json!([{"rangeMs":[950,1650],"pitchRange":[62,71]}]));
        assert!([500.0, 1300.0, 2000.0].iter().all(|t| near(at(&again, *t), 67.0)));
        let by_hand = read(json!([{"rangeMs":[1000,1600],"points":[{"timeMs":1400,"midi":70},{"timeMs":1200,"midi":68}]}]));
        assert_eq!([1000.0, 1300.0, 1590.0].map(|t| at(&by_hand, t)), [Some(68.0), Some(69.0), Some(70.0)]);
        assert!(near(at(&by_hand, 900.0), 67.0) && near(at(&by_hand, 1700.0), 67.0));
        assert_eq!(at(&read(json!([{"rangeMs":[1000,1600],"points":[]}])), 1300.0), None);
    }

    #[test]
    fn wrong_corrections_are_refused() {
        for (list, says) in [
            (json!([{"rangeMs":[5,5],"points":[]}]), "startMs < endMs"),
            (json!([{"rangeMs":[0,10]}]), "either points or pitchRange"),
            (json!([{"rangeMs":[0,10],"points":[{"timeMs":11,"midi":60}]}]), "inside its correction"),
            (json!([{"rangeMs":[0,10],"pitchRange":[70,60]}]), "low < high"),
            (json!([{"rangeMs":[0,10],"points":[]},{"rangeMs":[9,20],"points":[]}]), "overlap"),
        ] {
            let error = corrections(&json!({"corrections":list})).unwrap_err();
            assert!(error.contains(says), "{error}");
        }
        assert!(check(&json!({"pitchRange":[60,70]}), false, 0.0, 1.0).unwrap_err().contains("include"));
        assert!(check(&json!({}), true, 0.0, 200_000.0).unwrap_err().contains("rangeMs"));
    }
}
