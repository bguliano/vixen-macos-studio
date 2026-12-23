//! room_move (#83): moves across a room of single-colour lamps with a main prop between them (walk, sweep, burst, call and
//! answer, count down, or following the prop's own curve). Each lamp gets one native Pulse per phrase, its level curve and
//! gradient carrying every change, so the result opens in the effect editor and in Windows Vixen. The room is an ordinary
//! element group whose children stand in it from left to right, the prop among them.
use super::{mark_effects, parameter_value, step_effects, string, uuid, NewEffect, BATCH_LIMIT};
use crate::{
    app::AppCore,
    sequence::{EffectId, SequenceSession},
    studio_display::cancel,
    studio_preview::room_report::{flashes, too_many, MAX_FLASHES, MIN_CHANGE_MS},
};
use serde_json::{json, Value};
use uuid::Uuid;
use vixen_core::{Color, ColorGradient, ColorPoint, Curve, TimeSpan};
use vixen_effects::framework::ParamValue;

const MOVES: &[&str] = &["walk", "sweep", "burst", "call", "countdown", "follow"];
const LAMP_LIMIT: usize = 64;
/// The most points effect_set_parameter takes for a curve and a gradient, so what is written here writes back as read.
const MAX_POINTS: usize = 128;
const MAX_STOPS: usize = 64;
/// A change inside a Pulse takes this long, since a curve's points need their own x.
const JUMP_MS: f64 = 1.0;
/// How far below its share the prop must fall before a following lamp goes dark, so a curve resting on it doesn't flicker.
const HYSTERESIS: f64 = 0.02;

/// The lamps from left to right, and the prop with how many lamps stand to its left.
pub(super) struct Room {
    pub lamps: Vec<(Uuid, String)>,
    pub prop: Option<(Uuid, String)>,
    pub prop_after: Option<usize>,
}

pub(super) fn room_schema() -> Value {
    let id = json!({"type":"string","minLength":1,"maxLength":256});
    json!({
        "type":"object",
        "properties":{
            "groupId":{"type":"string","minLength":1,"maxLength":256,"description":"A group whose children are the lamps from left to right, with the prop as a child where it stands (element_group makes one)"},
            "lampIds":{"type":"array","items":id,"minItems":2,"maxItems":LAMP_LIMIT,"description":"In place of groupId: the lamps from left to right"},
            "propId":{"type":"string","minLength":1,"maxLength":256,"description":"The main prop, e.g. the tree"},
            "propAfter":{"type":"integer","minimum":0,"maximum":LAMP_LIMIT,"description":"How many lamps stand left of the prop, when the prop isn't a child of groupId"},
        },
        "additionalProperties":false,
        "examples":[{"groupId":"<room group id>","propId":"<tree id>"}],
    })
}

/// The `room` argument.
pub(super) fn room(core: &AppCore, a: &Value) -> Result<Room, String> {
    let a = &a["room"];
    let system = core.system.read();
    let tree = &system.tree;
    let named = |id: Uuid| {
        let node = tree.find(&id).ok_or(format!("room: element {id} not found"))?;
        Ok::<_, String>((id, tree.node(node).name.clone()))
    };
    let prop = a.get("propId").map(|_| uuid(a, "propId").and_then(named)).transpose()?;
    let mut lamps: Vec<(Uuid, String)> = match (a.get("groupId"), a.get("lampIds").and_then(Value::as_array)) {
        (Some(_), None) => {
            let group = tree.find(&uuid(a, "groupId")?).ok_or("room.groupId not found")?;
            tree.node(group).children.iter().map(|c| (tree.node(*c).id, tree.node(*c).name.clone())).collect()
        }
        (None, Some(ids)) => ids
            .iter()
            .map(|v| v.as_str().and_then(|v| Uuid::parse_str(v).ok()).ok_or("room.lampIds must be element ids".to_string()).and_then(named))
            .collect::<Result<_, _>>()?,
        _ => return Err("room needs groupId or lampIds, one of them".into()),
    };
    let given = a.get("propAfter").and_then(Value::as_u64).map(|n| n as usize);
    let inside = prop.as_ref().and_then(|p| lamps.iter().position(|l| l.0 == p.0));
    if let Some(at) = inside {
        lamps.remove(at);
    }
    if given.is_some() && (prop.is_none() || inside.is_some()) {
        return Err("room.propAfter goes with a propId that isn't one of the room's own children".into());
    }
    let prop_after = inside.or(given);
    if prop_after.is_some_and(|n| n > lamps.len()) {
        return Err(format!("room.propAfter must be 0..{}", lamps.len()));
    }
    if !(2..=LAMP_LIMIT).contains(&lamps.len()) {
        return Err(format!("A room has 2..{LAMP_LIMIT} lamps besides the prop; this one has {}", lamps.len()));
    }
    for (i, lamp) in lamps.iter().enumerate() {
        if lamps[..i].iter().any(|l| l.0 == lamp.0) {
            return Err(format!("room lists {} twice", lamp.1));
        }
    }
    Ok(Room { lamps, prop, prop_after })
}

impl Room {
    /// Each lamp's place in the room, the prop taking one of its own, and how many places there are.
    fn places(&self) -> (Vec<usize>, usize) {
        let after = self.prop_after.unwrap_or(usize::MAX);
        let places = (0..self.lamps.len()).map(|i| i + usize::from(i >= after)).collect();
        (places, self.lamps.len() + usize::from(self.prop_after.is_some()))
    }

    /// How many lamps from the prop each lamp stands, 1 for its neighbours.
    fn distances(&self, what: &str) -> Result<Vec<usize>, String> {
        let prop = self.prop_after.ok_or(format!("{what} starts at the prop: give room.propId as a child of the group, or with propAfter"))?;
        Ok(self.places().0.iter().map(|p| p.abs_diff(prop)).collect())
    }
}

/// One lamp lit from `on` to `off` in the colour with that index, by that step.
#[derive(Clone, Debug, PartialEq)]
struct Span {
    lamp: usize,
    on: f64,
    off: f64,
    color: usize,
    step: usize,
}

/// How a stepped move is played.
struct Play<'a> {
    name: &'a str,
    direction: &'a str,
    hold: f64,
    max_ms: f64,
    cross_ms: Option<f64>,
    min_change: f64,
}

/// The spans of a stepped move over `times`, the last step ending at `end`.
fn stepped(play: &Play, room: &Room, times: &[f64], end: f64) -> Result<Vec<Span>, String> {
    let n = room.lamps.len();
    let left = play.direction == "left";
    let next = |k: usize| times.get(k + 1).copied().unwrap_or(end);
    // When each lamp's turn comes in a move that crosses the room, 0 to 1.
    let turn: Vec<f64> = match play.name {
        "sweep" => {
            let (places, count) = room.places();
            places.iter().map(|p| *p as f64 / (count - 1) as f64).map(|f| if left { 1.0 - f } else { f }).collect()
        }
        "burst" => {
            let distances = room.distances("burst")?;
            let far = distances.iter().max().map_or(1, |d| (*d - 1).max(1));
            distances.iter().map(|d| (d - 1) as f64 / far as f64).collect()
        }
        _ => vec![0.0; n],
    };
    let cross = |k: usize| {
        let gap = next(k) - times[k];
        play.cross_ms.unwrap_or(gap * 0.5).min(gap * play.hold - play.min_change).max(0.0)
    };
    let side = room.prop_after.unwrap_or(n.div_ceil(2));
    if play.name == "call" && !(1..n).contains(&side) {
        return Err("call needs lamps on both sides of the prop".into());
    }
    let mut spans = Vec::new();
    for (k, &t) in times.iter().enumerate() {
        let off = t + (next(k) - t) * play.hold;
        let mut light = |lamp: usize, on: f64, off: f64, color: usize| spans.push(Span { lamp, on, off: off.min(on + play.max_ms), color, step: k });
        match play.name {
            "walk" => {
                let lamp = match play.direction {
                    "left" => n - 1 - k % n,
                    "bounce" => {
                        let at = k % (2 * (n - 1));
                        at.min(2 * (n - 1) - at)
                    }
                    _ => k % n,
                };
                light(lamp, t, off, k);
            }
            "sweep" => {
                // Each lamp keeps its colour until the next sweep gets to it.
                for (lamp, f) in turn.iter().enumerate() {
                    let on = t + f * cross(k);
                    let until = if k + 1 < times.len() { next(k) + f * cross(k + 1) } else { end };
                    light(lamp, on, on + (until - on) * play.hold, k);
                }
            }
            "burst" => turn.iter().enumerate().for_each(|(lamp, f)| light(lamp, t + f * cross(k), off, k)),
            "call" => {
                let right = (k % 2 == 1) != left;
                (0..n).filter(|i| (*i >= side) == right).for_each(|lamp| light(lamp, t, off, k));
            }
            _ => {
                // countdown: every lamp on the first step, then one fewer on each.
                if k % n == 0 {
                    for j in 0..n {
                        let last = (k + j).min(times.len() - 1);
                        let off = if j + 1 < n && k + j + 1 < times.len() { times[k + j + 1] } else { times[last] + (next(last) - times[last]) * play.hold };
                        light(if left { n - 1 - j } else { j }, t, off, k / n);
                    }
                }
            }
        }
    }
    spans.retain(|s| end - s.on >= play.min_change);
    Ok(spans)
}

/// The spans of lamps that light while a curve is at or above their share. `effects` are (start, length, colour, height 0 to
/// 1 at a share of the length); every span is its own step.
fn following(shares: &[f64], effects: &[(f64, f64, usize, Box<dyn Fn(f64) -> f64 + '_>)], min_change: f64) -> Result<Vec<Span>, String> {
    let mut spans = Vec::new();
    for (start, length, color, height) in effects {
        let mut since: Vec<Option<f64>> = vec![None; shares.len()];
        let steps = length.floor() as usize;
        for ms in 0..=steps {
            if ms % 4096 == 0 {
                cancel::check()?;
            }
            let at = height(ms as f64 / length);
            for (lamp, share) in shares.iter().enumerate() {
                let (on, now) = (since[lamp], start + ms as f64);
                match on {
                    None if at >= *share - 1e-9 && ms < steps => since[lamp] = Some(now),
                    Some(on) if at < share - HYSTERESIS || ms == steps => {
                        let off = if ms == steps { start + length } else { now };
                        if start + length - on >= min_change {
                            spans.push(Span { lamp, on, off, color: *color, step: spans.len() });
                        }
                        since[lamp] = None;
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(spans)
}

/// A lamp from `at` on: a colour, or dark.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Change {
    at: f64,
    color: Option<usize>,
    step: usize,
}

/// Each lamp's changes, none closer together than `min_change`: a gap too short to show is held through, light too short
/// is held longer, and a new colour that comes too soon is left out. Also how many changes that moved or dropped.
fn changes(spans: &[Span], lamps: usize, min_change: f64) -> (Vec<Vec<Change>>, usize) {
    let near = |a: f64, b: f64| b - a < min_change - 1e-6;
    let mut held = 0;
    let all = (0..lamps)
        .map(|lamp| {
            let mut mine: Vec<&Span> = spans.iter().filter(|s| s.lamp == lamp && s.off > s.on).collect();
            mine.sort_by(|a, b| a.on.total_cmp(&b.on));
            let mut wanted: Vec<Change> = Vec::new();
            for (i, s) in mine.iter().enumerate() {
                wanted.push(Change { at: s.on, color: Some(s.color), step: s.step });
                if mine.get(i + 1).is_none_or(|n| n.on > s.off) {
                    wanted.push(Change { at: s.off, color: None, step: s.step });
                }
            }
            let mut out: Vec<Change> = Vec::new();
            for mut c in wanted {
                if out.last().is_some_and(|l| near(l.at, c.at) && l.color.is_none() && c.color.is_some()) {
                    out.pop();
                    held += 1;
                }
                match out.last() {
                    Some(last) if last.color == c.color => continue,
                    None if c.color.is_none() => continue,
                    Some(last) if near(last.at, c.at) => {
                        held += 1;
                        if c.color.is_some() {
                            continue;
                        }
                        c.at = last.at + min_change;
                    }
                    _ => {}
                }
                out.push(c);
            }
            out
        })
        .collect();
    (all, held)
}

/// The room's flashes: the time of each and the steps that made it.
fn flash_steps(all: &[Vec<Change>]) -> Vec<(f64, Vec<usize>)> {
    let mut lit: Vec<(f64, usize, usize)> = all
        .iter()
        .enumerate()
        .flat_map(|(lamp, list)| list.iter().filter(|c| c.color.is_some()).map(move |c| (c.at, lamp, c.step)))
        .collect();
    lit.sort_by(|a, b| a.0.total_cmp(&b.0));
    flashes(&lit, all.len())
}

/// A lamp's stretches of one state between its first light and its last, cut at `phrases`: (from, to, colour).
type Stretch = (f64, f64, Option<usize>);

/// One lamp's Pulses, each a run of stretches that starts and ends lit.
fn pulses(list: &[Change], phrases: &[f64]) -> Vec<Vec<Stretch>> {
    let mut out: Vec<Vec<Stretch>> = vec![Vec::new()];
    let mut stops = 1;
    for pair in list.windows(2) {
        let (mut from, to, color) = (pair[0].at, pair[1].at, pair[0].color);
        loop {
            let run = out.last_mut().unwrap();
            // A mark within the jump's length of a change is that change.
            let starts = !run.is_empty() && phrases.iter().any(|p| (p - from).abs() < JUMP_MS);
            let recolors = color.is_some() && run.iter().rev().find_map(|s| s.2).is_some_and(|c| Some(c) != color);
            stops += 2 * usize::from(recolors);
            // Two more points for this stretch, and one for the end.
            if starts || 2 * run.len() + 2 > MAX_POINTS || stops > MAX_STOPS {
                out.push(Vec::new());
                stops = 1;
            }
            let cut = phrases.iter().copied().find(|p| *p >= from + JUMP_MS && *p <= to - JUMP_MS).unwrap_or(to);
            out.last_mut().unwrap().push((from, cut, color));
            if cut >= to {
                break;
            }
            from = cut;
        }
    }
    for run in &mut out {
        while run.last().is_some_and(|s| s.2.is_none()) {
            run.pop();
        }
        let dark = run.iter().take_while(|s| s.2.is_none()).count();
        run.drain(..dark);
    }
    out.retain(|run| !run.is_empty());
    out
}

/// The level curve and gradient that play a run over its own span.
fn shape(run: &[Stretch], colors: &[Color], level: f64) -> (Curve, ColorGradient) {
    let (start, span) = (run[0].0, run[run.len() - 1].1 - run[0].0);
    let x = |t: f64| ((t - start) / span).clamp(0.0, 1.0);
    let of = |s: &Stretch| if s.2.is_some() { level } else { 0.0 };
    let paint = |c: Option<usize>| colors[c.unwrap_or(0) % colors.len()];
    let mut color = paint(run[0].2);
    let mut points = vec![(0.0, of(&run[0]))];
    let mut stops = vec![ColorPoint::new(color, 0.0)];
    for pair in run.windows(2) {
        let (before, at) = (x(pair[1].0 - JUMP_MS), x(pair[1].0));
        if of(&pair[0]) != of(&pair[1]) {
            points.extend([(before * 100.0, of(&pair[0])), (at * 100.0, of(&pair[1]))]);
        }
        if pair[1].2.is_some() && paint(pair[1].2) != color {
            stops.push(ColorPoint::new(color, before));
            color = paint(pair[1].2);
            stops.push(ColorPoint::new(color, at));
        }
    }
    points.push((100.0, points[points.len() - 1].1));
    let mut gradient = ColorGradient::solid(stops[0].rgb_color());
    gradient.set_colors(stops);
    (Curve::from_points(points), gradient)
}

/// The prop effects a follow move reads: (start, length, colour index, height 0 to 1 at a share of the length).
fn followed<'a>(s: &SequenceSession, a: &'a Value) -> Result<Vec<(f64, f64, usize, Box<dyn Fn(f64) -> f64 + 'a>)>, String> {
    let ids = a.get("effectIds").and_then(Value::as_array).ok_or("follow needs effectIds: the prop's effects to follow, e.g. its Curtains")?;
    let parameter = if a.get("parameter").is_some() { string(a, "parameter")? } else { "PositionCurve" };
    let mut out: Vec<(f64, f64, usize, Box<dyn Fn(f64) -> f64 + 'a>)> = Vec::new();
    for v in ids {
        let id = EffectId(v.as_u64().ok_or("effectIds must be whole numbers")?);
        let e = s.effect(id).ok_or(format!("Effect {} not found", id.0))?;
        let d = e.descriptor.ok_or(format!("Effect {} has an unknown type", id.0))?;
        let params = &e.node.params;
        let index = d.params.iter().position(|p| p.name == parameter);
        let curve = match index.map(|i| params.get(d.params[i].name)) {
            Some(ParamValue::Curve(c)) => c.clone(),
            _ => return Err(format!("Effect {} ({}) has no curve named {parameter}", id.0, d.name)),
        };
        if !index.is_some_and(|i| d.visible_params(params).into_iter().any(|v| v == i)) {
            return Err(format!("Effect {} ({}) doesn't use {parameter} with its other settings, so there is nothing to follow (a Curtain needs MovementType Position)", id.0, d.name));
        }
        // A Curtain saved with these directions plays its PositionCurve upside down.
        let reversed = d.name == "Curtain" && matches!(params.enum_name("Direction"), "CurtainClose" | "CurtainCloseOpen");
        let height = move |share: f64| {
            let v = curve.get_value(share * 100.0) / 100.0;
            if reversed { 1.0 - v } else { v }
        };
        out.push((e.node.start.total_ms(), e.node.time_span.total_ms(), out.len(), Box::new(height)));
    }
    out.sort_by(|x, y| x.0.total_cmp(&y.0));
    out.iter_mut().enumerate().for_each(|(i, e)| e.2 = i);
    Ok(out)
}

/// The share of the prop's height at which each lamp comes on.
fn shares(room: &Room, direction: &str) -> Result<Vec<f64>, String> {
    let n = room.lamps.len();
    let rank: Vec<usize> = match direction {
        "left" => (0..n).rev().collect(),
        "out" => {
            let distances = room.distances("follow with direction out")?;
            let mut order = distances.clone();
            order.sort_unstable();
            order.dedup();
            distances.iter().map(|d| order.partition_point(|o| o < d)).collect()
        }
        _ => (0..n).collect(),
    };
    let count = rank.iter().max().map_or(1, |r| r + 1) as f64;
    Ok(rank.iter().map(|r| (*r as f64 + 0.5) / count).collect())
}

/// room_move: validates everything, then adds the whole move as one undo step and renders once.
pub(super) fn execute(core: &AppCore, s: &mut SequenceSession, a: &Value, agent: bool) -> Result<Value, String> {
    super::builds::check_batch(a)?;
    let room = room(core, a)?;
    let name = string(a, "move")?;
    let direction = if a.get("direction").is_some() { string(a, "direction")? } else { "right" };
    let allowed: &[&str] = match name {
        "walk" => &["right", "left", "bounce"],
        "follow" => &["right", "left", "out"],
        "burst" => &["right"],
        _ => &["right", "left"],
    };
    if !allowed.contains(&direction) {
        return Err(format!("{name} takes direction {}", if name == "burst" { "none: it always runs outward".into() } else { allowed.join(", ") }));
    }
    let follow = name == "follow";
    let foreign: &[&str] = if follow {
        &["markCollection", "stepsMs", "range", "section", "sectionsCollection", "minStrength", "cutAtMs", "holdFraction", "maxMs", "crossMs"]
    } else {
        &["effectIds", "parameter"]
    };
    if let Some(k) = foreign.iter().find(|k| a.get(**k).is_some()) {
        return Err(format!("{k} does not apply to {name}"));
    }
    if a.get("crossMs").is_some() && !matches!(name, "sweep" | "burst") {
        return Err("crossMs goes with sweep and burst".into());
    }
    let number = |k: &str, default: f64| a.get(k).and_then(Value::as_f64).unwrap_or(default);
    let texts: Vec<&str> = a.get("colors").and_then(Value::as_array).map_or(vec!["#ffffff"], |l| l.iter().filter_map(Value::as_str).collect());
    let colors = texts
        .iter()
        .map(|c| {
            let hex = c.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
            hex.and_then(|h| u32::from_str_radix(h, 16).ok()).map(|v| Color::from_argb_u32(0xff00_0000 | v)).ok_or(format!("colors must be #RRGGBB; got {c}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let play = Play {
        name,
        direction,
        hold: number("holdFraction", if name == "sweep" { 1.0 } else { 0.8 }),
        max_ms: number("maxMs", f64::INFINITY),
        cross_ms: a.get("crossMs").and_then(Value::as_f64),
        min_change: number("minChangeMs", MIN_CHANGE_MS),
    };
    let most = a.get("maxFlashesPerSec").and_then(Value::as_u64).map_or(MAX_FLASHES, |n| n as usize);
    if name == "sweep" && play.hold >= 1.0 && play.max_ms.is_infinite() && colors.windows(2).all(|w| w[0] == w[1]) {
        return Err("A sweep in one colour that holds until the next one shows nothing moving: give two or more colors, or holdFraction under 1".into());
    }
    let layer = match a.get("layerId") {
        Some(_) => {
            let layer = uuid(a, "layerId")?;
            Some(s.document().layers.layers.iter().find(|l| l.id == layer).map(|l| l.id).ok_or("Layer not found")?)
        }
        None => None,
    };
    let phrases: Vec<f64> = match a.get("phrases") {
        Some(_) => mark_effects::collection(s, string(a, "phrases")?, "phrases")?.marks.iter().map(|m| m.start_time.total_ms()).collect(),
        None => Vec::new(),
    };

    // The move, with whole-room flashes past the limit left out. Leaving one out changes the holds around it, so it is
    // built again until none is left.
    let (mut weak, mut late, mut flashed) = (0, 0, 0);
    let (all, held, steps) = if follow {
        let effects = followed(s, a)?;
        if effects.iter().map(|e| e.1).sum::<f64>() > 3_600_000.0 {
            return Err("The effects to follow last more than an hour in all".into());
        }
        let mut spans = following(&shares(&room, direction)?, &effects, play.min_change)?;
        loop {
            cancel::check()?;
            let (all, held) = changes(&spans, room.lamps.len(), play.min_change);
            let made = flash_steps(&all);
            let over = too_many(&made.iter().map(|f| f.0).collect::<Vec<_>>(), most);
            if over.is_empty() {
                break (all, held, effects.len());
            }
            flashed += over.len();
            let gone: std::collections::HashSet<usize> = over.into_iter().flat_map(|i| made[i].1.iter().copied()).collect();
            spans.retain(|s| !gone.contains(&s.step));
        }
    } else {
        let (mut times, end, below) = step_effects::step_times(s, a, s.length().total_ms())?;
        weak = below;
        let given = times.len();
        times.retain(|t| end - t >= play.min_change);
        late = given - times.len();
        if times.is_empty() {
            return Err(format!("Every step is under minChangeMs ({} ms) from the end of the run", play.min_change));
        }
        loop {
            cancel::check()?;
            let (all, held) = changes(&stepped(&play, &room, &times, end)?, room.lamps.len(), play.min_change);
            let made = flash_steps(&all);
            let mut gone: Vec<usize> = too_many(&made.iter().map(|f| f.0).collect::<Vec<_>>(), most)
                .into_iter()
                .filter_map(|i| made[i].1.iter().max().copied())
                // countdown's steps are whole cycles; the flash is the step that lights them all.
                .map(|k| if name == "countdown" { k * room.lamps.len() } else { k })
                .collect();
            gone.dedup();
            if gone.is_empty() {
                break (all, held, times.len());
            }
            flashed += gone.len();
            let mut k = 0;
            times.retain(|_| {
                k += 1;
                gone.binary_search(&(k - 1)).is_err()
            });
        }
    };

    let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").ok_or("Pulse effect not available")?;
    let curve_name = parameter_value(pulse, "LevelCurve", &json!([[0, 100], [100, 100]]))?.0;
    let color_name = parameter_value(pulse, "ColorGradient", &json!(["#ffffff"]))?.0;
    let level = number("level", 100.0);
    let mut planned = Vec::new();
    let mut rows = Vec::new();
    for ((id, lamp), list) in room.lamps.iter().zip(&all) {
        let runs = pulses(list, &phrases);
        rows.push(json!({"id":id.to_string(),"name":lamp,"changes":list.len(),"pulses":runs.len()}));
        for run in runs {
            let (curve, gradient) = shape(&run, &colors, level);
            let (start, end) = (TimeSpan::from_ms(run[0].0), TimeSpan::from_ms(run[run.len() - 1].1));
            planned.push(NewEffect {
                type_id: pulse.type_id,
                target: *id,
                target_name: lamp.clone(),
                start,
                duration: end - start,
                params: vec![(curve_name, ParamValue::Curve(curve)), (color_name, ParamValue::Gradient(gradient))],
                layer,
                level: None,
            });
        }
    }
    if planned.is_empty() {
        return Err(if follow { "The effects never reach a lamp's share of the height; nothing to add" } else { "Nothing to add" }.into());
    }
    if planned.len() > BATCH_LIMIT {
        return Err(format!("room_move adds at most {BATCH_LIMIT} effects"));
    }
    let mut out = json!({"move":name,"steps":steps,"lamps":rows,"limited":{"flashes":flashed,"changes":held,"tooLate":late,"belowMinStrength":weak}});
    if a["dryRun"] == true {
        out["dryRun"] = json!(true);
        out["wouldAdd"] = json!(planned.len());
        return Ok(out);
    }
    let ids: Vec<EffectId> = planned.into_iter().map(|new| super::apply_add(s, new)).collect();
    out["effectIds"] = json!(ids.iter().map(|id| id.0).collect::<Vec<_>>());
    super::record_placed(s, "Room move", ids, a, agent)?;
    s.render_all_dirty();
    out["effects"] = json!(s.effect_count());
    Ok(out)
}

pub(super) const DESCRIPTION: &str = "Choreograph a handful of single-colour lamps (smart bulbs, floor lamps, room lights) around a main prop, in one undo step. room says who stands where: {groupId, propId}, a group whose children are the lamps from left to right with the prop as a child where it stands (element_group makes one from existing elements, in the order given; it is saved with the display, so it is made once), or {lampIds, propId, propAfter}. move: \"walk\" lights one lamp per step (direction right, left or bounce); \"sweep\" sends a new colour across the room on every step, each lamp keeping it until the next sweep arrives (right or left; crossMs is how long it takes to cross, default half the step); \"burst\" goes from the prop outward on every step (crossMs as sweep); \"call\" lights the left of the prop, then the right, in turn (direction left starts on the right); \"countdown\" lights every lamp, then puts one out per step, over and over; \"follow\" lights each lamp while the prop is lit up to that lamp's share of its height, read from the curve of effectIds (the prop's Curtains; parameter defaults to PositionCurve), the first lamp at the lowest share (right, left, or out from the prop). Steps for all but follow: markCollection (range or section, minStrength) or stepsMs, and cutAtMs, as effect_step; one mark per note or per beat. colors: #RRGGBB list cycled per step (per cycle for countdown, per effect for follow; default white). level percent (default 100). holdFraction of the step a lamp stays lit (default 0.8; 1 for sweep), maxMs caps it. Each lamp gets one native Pulse for the whole move, its LevelCurve and ColorGradient holding every change, or one per phrase with phrases, a mark collection whose marks start phrases (e.g. Sections); a very long one is split where a curve would pass 128 points. Limits, always on: no lamp changes twice within minChangeMs (default 100, at least 50: network lamps take at most 20 updates a second), and the whole room (3 in 4 lamps coming on or changing colour within 100 ms) flashes at most maxFlashesPerSec times in any second (default and most 3, for photosensitive viewers). limited counts what that left out: flashes dropped, changes held or dropped, steps too close to the end. The limits cover this move, not effects already on the lamps: check with render_analyze and room, and look at it with preview_sheet and room. dryRun:true returns the counts only. buildId as effects_batch. Example: {sequenceId, room:{groupId:\"<room>\",propId:\"<tree>\"}, move:\"walk\", markCollection:\"Onsets - high\", section:\"Verse\", colors:[\"#ff0000\",\"#00ff00\"]}.";

pub(super) fn schema() -> Value {
    let string = json!({"type":"string","minLength":1,"maxLength":256});
    let number = json!({"type":"number","minimum":0,"maximum":3600000});
    json!({
        "sequenceId": string,
        "room": room_schema(),
        "move": {"type":"string","enum":MOVES},
        "direction": {"type":"string","enum":["right","left","bounce","out"],"description":"Default right. bounce is for walk, out for follow"},
        "markCollection": string,
        "stepsMs": {"type":"array","items":number,"minItems":1,"maxItems":10000},
        "range": {"type":"array","items":number,"minItems":2,"maxItems":2},
        "section": {"type":"string","minLength":1,"maxLength":256,"description":"In place of range: one section's name from the Sections marks (sequence_section_marks), e.g. \"Chorus 2\"","examples":["Chorus 2"]},
        "sectionsCollection": string,
        "minStrength": {"type":"number","minimum":0,"maximum":1},
        "cutAtMs": number,
        "effectIds": {"type":"array","items":{"type":"integer","minimum":0},"minItems":1,"maxItems":256,"description":"With follow: the prop's effects to follow","examples":[[12]]},
        "parameter": {"type":"string","minLength":1,"maxLength":256,"description":"With follow: the curve that is the prop's height. Default PositionCurve","examples":["PositionCurve"]},
        "colors": {"type":"array","items":string,"minItems":1,"maxItems":64,"examples":[["#ff0000","#00ff00"]]},
        "level": {"type":"number","minimum":1,"maximum":100},
        "holdFraction": {"type":"number","minimum":0.05,"maximum":1},
        "maxMs": {"type":"number","minimum":1,"maximum":3600000},
        "crossMs": {"type":"number","minimum":0,"maximum":60000,"description":"With sweep and burst: how long it takes to cross the room"},
        "phrases": {"type":"string","minLength":1,"maxLength":256,"description":"A mark collection whose marks start a new Pulse on every lamp","examples":["Sections"]},
        "minChangeMs": {"type":"number","minimum":50,"maximum":1000},
        "maxFlashesPerSec": {"type":"integer","minimum":1,"maximum":MAX_FLASHES},
        "layerId": string,
        "buildId": super::builds::batch_schema(),
        "dryRun": {"type":"boolean"},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Five lamps with the prop after the second.
    fn five() -> Room {
        let named = |n: &str| (Uuid::new_v4(), n.to_string());
        Room { lamps: ["A", "B", "C", "D", "E"].map(named).to_vec(), prop: Some(named("Tree")), prop_after: Some(2) }
    }

    fn play<'a>(name: &'a str, direction: &'a str, hold: f64) -> Play<'a> {
        Play { name, direction, hold, max_ms: f64::INFINITY, cross_ms: None, min_change: 100.0 }
    }

    /// (lamp, on, off) of a move over steps a second apart.
    fn lit(name: &str, direction: &str, hold: f64, steps: usize) -> Vec<(usize, f64, f64)> {
        let times: Vec<f64> = (0..steps).map(|i| i as f64 * 1000.0).collect();
        stepped(&play(name, direction, hold), &five(), &times, steps as f64 * 1000.0).unwrap().iter().map(|s| (s.lamp, s.on, s.off)).collect()
    }

    #[test]
    fn moves_light_the_lamps_in_room_order() {
        let lamps = |v: Vec<(usize, f64, f64)>| v.into_iter().map(|s| s.0).collect::<Vec<_>>();
        assert_eq!(lamps(lit("walk", "right", 0.5, 6)), [0, 1, 2, 3, 4, 0]);
        assert_eq!(lamps(lit("walk", "left", 0.5, 3)), [4, 3, 2]);
        assert_eq!(lamps(lit("walk", "bounce", 0.5, 10)), [0, 1, 2, 3, 4, 3, 2, 1, 0, 1]);
        // The prop takes a place of its own, so the sweep takes twice as long from B to C as from A to B.
        let on: Vec<f64> = lit("sweep", "right", 1.0, 2).iter().take(5).map(|s| s.1).collect();
        assert_eq!(on, [0.0, 100.0, 300.0, 400.0, 500.0]);
        assert_eq!(lit("sweep", "right", 1.0, 2)[1], (1, 100.0, 1100.0), "lit until the next sweep arrives");
        // Outward from between B and C: they come first, then A and D, then E.
        let on: Vec<f64> = lit("burst", "right", 0.8, 1).iter().map(|s| s.1).collect();
        assert_eq!(on, [250.0, 0.0, 0.0, 250.0, 500.0]);
        assert_eq!(lamps(lit("call", "right", 0.5, 2)), [0, 1, 2, 3, 4]);
        assert_eq!(lamps(lit("call", "left", 0.5, 1)), [2, 3, 4]);
        let off: Vec<f64> = lit("countdown", "right", 0.5, 5).iter().map(|s| s.2).collect();
        assert_eq!(off, [1000.0, 2000.0, 3000.0, 4000.0, 4500.0]);
        let mut alone = five();
        alone.prop_after = None;
        assert!(stepped(&play("burst", "right", 0.8), &alone, &[0.0], 1000.0).unwrap_err().contains("propId"));
    }

    #[test]
    fn no_lamp_changes_twice_within_the_limit() {
        let span = |on, off, color| Span { lamp: 0, on, off, color, step: color };
        // A 40 ms gap is held through, a 30 ms flash lasts 100, and a colour that comes 50 ms after another is left out.
        let (all, held) = changes(&[span(0.0, 460.0, 0), span(500.0, 700.0, 1), span(1000.0, 1030.0, 0), span(2000.0, 2050.0, 0), span(2050.0, 2400.0, 1)], 1, 100.0);
        let got: Vec<(f64, Option<usize>)> = all[0].iter().map(|c| (c.at, c.color)).collect();
        assert_eq!(got, [(0.0, Some(0)), (500.0, Some(1)), (700.0, None), (1000.0, Some(0)), (1100.0, None), (2000.0, Some(0)), (2400.0, None)]);
        assert_eq!(held, 3);
        // Whatever the spans, the changes keep their distance.
        let busy: Vec<Span> = (0..400).map(|i| span(i as f64 * 37.0, i as f64 * 37.0 + f64::from(i % 5) * 17.0, (i % 3) as usize)).collect();
        assert!(changes(&busy, 1, 100.0).0[0].windows(2).all(|w| w[1].at - w[0].at >= 99.999 && w[0].color != w[1].color));
    }

    #[test]
    fn lamps_follow_their_share_of_the_height() {
        let room = five();
        assert_eq!(shares(&room, "right").unwrap(), [0.1, 0.3, 0.5, 0.7, 0.9]);
        // B and C are nearest the prop, A and D next, E last.
        assert_eq!(shares(&room, "out").unwrap().map_to_tenths(), [5, 2, 2, 5, 8]);
        // Up over the first second, down over the next.
        let height = |x: f64| 1.0 - (2.0 * x - 1.0).abs();
        let spans = following(&shares(&room, "right").unwrap(), &[(5000.0, 2000.0, 0, Box::new(height))], 100.0).unwrap();
        let of = |lamp: usize| spans.iter().find(|s| s.lamp == lamp).map(|s| (s.on, s.off)).unwrap();
        assert_eq!((of(0).0, of(2).0, of(4).0), (5100.0, 5500.0, 5900.0));
        assert!(of(4).1 < of(2).1 && of(2).1 < of(0).1, "the last on is the first off: {spans:?}");
    }

    trait Tenths {
        fn map_to_tenths(self) -> Vec<u32>;
    }
    impl Tenths for Vec<f64> {
        fn map_to_tenths(self) -> Vec<u32> {
            self.into_iter().map(|v| (v * 10.0).round() as u32).collect()
        }
    }

    #[test]
    fn a_run_becomes_one_pulse_that_plays_every_change() {
        let change = |at, color| Change { at, color, step: 0 };
        let list = [change(1000.0, Some(0)), change(1400.0, None), change(2000.0, Some(1)), change(3000.0, Some(0)), change(5000.0, None)];
        let runs = pulses(&list, &[]);
        assert_eq!(runs.len(), 1);
        let (curve, gradient) = shape(&runs[0], &[Color::rgb(255, 0, 0), Color::rgb(0, 255, 0)], 60.0);
        let at = |ms: f64| (curve.get_value((ms - 1000.0) / 40.0).round(), gradient.get_color_at((ms - 1000.0) / 4000.0));
        assert_eq!(at(1200.0), (60.0, Color::rgb(255, 0, 0)));
        assert_eq!(at(1700.0).0, 0.0);
        assert_eq!(at(2100.0), (60.0, Color::rgb(0, 255, 0)));
        assert_eq!(at(2990.0), (60.0, Color::rgb(0, 255, 0)));
        assert_eq!(at(3010.0), (60.0, Color::rgb(255, 0, 0)));
        // A phrase mark splits it, in the middle of light too, and a dark end is not part of a Pulse.
        let spans = |phrases: &[f64]| pulses(&list, phrases).iter().map(|r| (r[0].0, r[r.len() - 1].1)).collect::<Vec<_>>();
        assert_eq!(spans(&[1700.0, 4000.0]), [(1000.0, 1400.0), (2000.0, 4000.0), (4000.0, 5000.0)]);
        // A long run is split before its curve or gradient has more points than a tool can write back.
        let many: Vec<Change> = (0..=400).map(|i| change(f64::from(i) * 200.0, (i % 2 == 0 && i < 400).then_some((i / 2 % 2) as usize))).collect();
        let runs = pulses(&many, &[]);
        assert!(runs.len() > 1);
        for run in &runs {
            let (curve, gradient) = shape(run, &[Color::rgb(255, 0, 0), Color::rgb(0, 255, 0)], 100.0);
            assert!(curve.points.len() <= MAX_POINTS && gradient.colors().len() <= MAX_STOPS, "{} {}", curve.points.len(), gradient.colors().len());
        }
        assert_eq!(runs.iter().flatten().filter(|s| s.2.is_some()).count(), 200, "nothing lost");
    }
}
