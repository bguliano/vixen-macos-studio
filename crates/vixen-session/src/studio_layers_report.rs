//! sequence_layers_report (#90): how much of a show is stacked effects, read from the effects on one prop and not from the
//! picture, where one busy effect and three stacked ones look alike. Every 50 ms it asks which effects show, by their own
//! level, and how many lie over each other on the same lights, so patterns side by side aren't layers. It renders nothing.
use super::{mark_effects, ms, rhythm, seq_palette, turn, uuid};
use crate::{app::AppCore, sequence::SequenceSession, studio_display::cancel, studio_preview::{taste, timestamp}};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
};
use uuid::Uuid;
use vixen_core::{ColorGradient, Curve};
use vixen_effects::framework::{EffectDescriptor, ParamValue, Params};

const STEP_MS: f64 = 50.0;
/// Effects that light nothing by themselves: moving heads, show commands and raw values.
const NO_LIGHT: &[&str] = &["Custom Value", "Launcher", "RDS", "Fixture", "Fixture Strobe", "Frost", "Gobo", "Line Dance", "Prism", "Set Position", "Set Zoom", "Spin Color Wheel"];
/// Effects that light the whole of their target alike or hold a picture still; every other type is a moving pattern.
const STILL: &[&str] = &["Pulse", "Set Level", "Strobe", "Candle Flicker", "Colorwash", "LipSync", "State", "Border"];
/// Effects that light single lights here and there.
const SPARKLE: &[&str] = &["Twinkle", "Dissolve", "Snowflakes", "Plasma"];
/// A white strike starts at least this bright, on at least this share of the prop. Pulses this close in time are one strike.
const FULL: f64 = 0.9;
const WHOLE: f64 = 0.9;
const TOGETHER_MS: f64 = 10.0;
/// A strike this little before a bar line belongs to the bar it announces.
const EARLY_MS: f64 = 25.0;
const LONGEST: usize = 5;
const LISTED: usize = 50;

pub(super) const DESCRIPTION: &str = "How layered a show is on one prop (elementId, an element or group): what makes a show look like random colours on the real lights although each effect is fine. Read from the sequence's effects in 50 ms steps, without rendering, because the picture can't tell one busy effect from three stacked ones. An effect counts while its own level (LevelCurve, or Set Level's intensity; a Pulse's or Set Level's colour too) is at least level. Effects are over each other when they cover the same lights, on at least overlapMin of the prop: patterns side by side aren't layers. Each of these gives share (of the time anything is lit), ms, and longest (its longest stretches, with the effect types in them); a stretch must last holdMs: layered, layersMin or more effects over each other; moving, movingMin or more moving patterns over each other (every type but Pulse, Set Level, Strobe, Candle Flicker, Colorwash, LipSync, State and Border; movingTypes replaces the list); sparkle, per-light sparkle (Twinkle, Dissolve, Snowflakes, Plasma; sparkleTypes replaces it) over or under another moving pattern; colors, colorsMin or more colour families (render_analyze's nine hues, white one of them) anywhere on the prop, from the effects' colour parameters (a Pulse's colour at that moment). quickWipes: Wipes that cross the prop in under quickWipeMs. whiteStrikes: Pulses shorter than strikeMs that start white and at full on the whole prop (pulses on its parts that start together are one strike): count, barsWith, longestRun (bars in a row with one) and fromBar. bars has the same per bar of the song (music_rhythm's bars, or the sequence's Beat Grid; barOffsetMs shifts them), with most, the most effects over each other; bars:false, or a sequence without audio, leaves them out (barsFrom says which). Read-only, no verdict: compare versions of a show with it, and thin out where moving or sparkle is high. Defaults: level 0.2, layersMin 3, movingMin 2, colorsMin 3, holdMs 150, overlapMin 0.25, quickWipeMs 450, strikeMs 700. Example: {sequenceId, elementId:\"<megatree id>\"}.";

pub(super) fn schema() -> Value {
    let string = json!({"type":"string","minLength":1,"maxLength":256});
    let time = json!({"type":"number","minimum":0,"maximum":3600000});
    let types = |what: &str, example: Value| json!({"type":"array","items":string.clone(),"maxItems":64,"description":what,"examples":[example]});
    json!({
        "sequenceId": string,
        "elementId": {"type":"string","minLength":1,"maxLength":256,"description":"The prop: an element or group"},
        "startMs": time,
        "endMs": time,
        "level": {"type":"number","minimum":0.01,"maximum":1,"description":"An effect counts while its own level is at least this, 0 to 1","examples":[0.2]},
        "layersMin": {"type":"integer","minimum":2,"maximum":20,"description":"Effects over each other that count as layered","examples":[3]},
        "movingMin": {"type":"integer","minimum":2,"maximum":20,"description":"Moving patterns over each other that count","examples":[2]},
        "colorsMin": {"type":"integer","minimum":2,"maximum":9,"description":"Colour families at once that count","examples":[3]},
        "holdMs": {"type":"number","minimum":0,"maximum":10000,"description":"Shorter stretches don't count","examples":[150]},
        "overlapMin": {"type":"number","minimum":0.01,"maximum":1,"description":"The share of the prop's lights effects must share to be over each other","examples":[0.25]},
        "movingTypes": types("Effect names that count as moving patterns, in place of the default", json!(["Spiral","Wipe","Curtain"])),
        "sparkleTypes": types("Effect names that count as per-light sparkle, in place of the default", json!(["Twinkle","Dissolve"])),
        "quickWipeMs": {"type":"number","minimum":1,"maximum":60000,"description":"A Wipe that crosses the prop in less is quick","examples":[450]},
        "strikeMs": {"type":"number","minimum":1,"maximum":60000,"description":"A white Pulse shorter than this can be a strike","examples":[700]},
        "bars": {"type":"boolean","description":"false leaves the bars out, and the few seconds of music analysis they need"},
        "barOffsetMs": {"type":"number","minimum":-2000,"maximum":2000,"description":"Moves the bars, as in render_analyze","examples":[-20]}
    })
}

/// How bright an effect is over its own time, 0 to 1.
enum Level {
    Flat(f64),
    Over(Curve),
}

/// The colour families of an effect, one bit each.
enum Colors {
    Always(u16),
    /// A Pulse shows its gradient's colours one after another.
    Over(ColorGradient),
}

/// One effect as it lies on the prop.
struct Layer {
    id: u64,
    name: &'static str,
    start: f64,
    end: f64,
    level: Level,
    colors: Colors,
    moving: bool,
    sparkle: bool,
    /// Which of the prop's lights it covers.
    lights: Arc<Vec<usize>>,
}

/// Red, green and blue, 0 to 1, and the brightest of them.
fn rgb(c: vixen_core::Color) -> ([f32; 3], f64) {
    let v = [c.r, c.g, c.b].map(|v| f32::from(v) / 255.0);
    (v, f64::from(v.into_iter().fold(0.0, f32::max)))
}

impl Layer {
    /// Its brightness and colour families at `t`.
    fn at(&self, t: f64) -> (f64, u16) {
        let along = ((t - self.start) / (self.end - self.start).max(1e-6)).clamp(0.0, 1.0);
        let level = match &self.level {
            Level::Flat(v) => *v,
            Level::Over(curve) => curve.get_value(along * 100.0) / 100.0,
        };
        match &self.colors {
            Colors::Always(families) => (level, *families),
            Colors::Over(gradient) => {
                let (color, bright) = rgb(gradient.get_color_at(along));
                (level * bright, if bright > 0.0 { 1 << taste::bin(color) } else { 0 })
            }
        }
    }

    /// Whether it starts at full and white.
    fn strikes(&self) -> bool {
        let white = 1 << taste::bin([1.0; 3]);
        self.name == "Pulse" && matches!(self.at(self.start), (level, families) if level >= FULL && families == white)
    }
}

struct Limits {
    level: f64,
    layers: usize,
    moving: usize,
    colors: usize,
    hold_ms: f64,
    overlap: f64,
}

/// What a step shows.
#[derive(Clone, Default)]
struct Step {
    /// The effects showing, with their colour families then.
    shown: Vec<(usize, u16)>,
    /// The most effects over each other on enough of the prop.
    most: usize,
    /// layered, moving, sparkle and colors, in that order.
    counts: [bool; 4],
}

const CHECKS: [&str; 4] = ["layered", "moving", "sparkle", "colors"];

/// Reads `layers` (sorted by start) on a prop of `lights` lights, step by step.
fn steps(layers: &[Layer], lights: usize, span: (f64, f64), limits: &Limits) -> Result<Vec<Step>, String> {
    let need = ((lights as f64 * limits.overlap).ceil() as usize).max(1);
    let mut out: Vec<Step> = Vec::new();
    let (mut next, mut open) = (0, Vec::<usize>::new());
    for k in 0..((span.1 - span.0) / STEP_MS).ceil() as usize {
        cancel::check()?;
        // The middle of the step, where no effect ends as another starts.
        let t = span.0 + (k as f64 + 0.5) * STEP_MS;
        while next < layers.len() && layers[next].start <= t {
            open.push(next);
            next += 1;
        }
        open.retain(|&i| layers[i].end > t);
        let shown: Vec<(usize, u16)> = open.iter().filter_map(|&i| Some(layers[i].at(t)).filter(|(level, _)| *level >= limits.level).map(|(_, families)| (i, families))).collect();
        if let Some(last) = out.last().filter(|last| last.shown == shown) {
            let same = last.clone();
            out.push(same);
            continue;
        }
        // Per light: effects, moving patterns, sparkle, and either of those two.
        let mut on = vec![[0usize; 4]; lights];
        for &(i, _) in &shown {
            let layer = &layers[i];
            for &l in layer.lights.iter() {
                on[l][0] += 1;
                on[l][1] += usize::from(layer.moving);
                on[l][2] += usize::from(layer.sparkle);
                on[l][3] += usize::from(layer.moving || layer.sparkle);
            }
        }
        let enough = |test: &dyn Fn(&[usize; 4]) -> bool| on.iter().filter(|l| test(l)).count() >= need;
        let most = (1..=shown.len()).rev().find(|&n| enough(&|l| l[0] >= n)).unwrap_or(0);
        let families = shown.iter().fold(0u16, |all, (_, f)| all | f).count_ones() as usize;
        let counts = [most >= limits.layers, enough(&|l| l[1] >= limits.moving), enough(&|l| l[2] >= 1 && l[3] >= 2), families >= limits.colors];
        out.push(Step { shown, most, counts });
    }
    // Stretches shorter than the hold don't count.
    for check in 0..CHECKS.len() {
        for (from, to) in runs(&out, check) {
            if ((to - from) as f64) * STEP_MS < limits.hold_ms {
                out[from..to].iter_mut().for_each(|s| s.counts[check] = false);
            }
        }
    }
    Ok(out)
}

/// The stretches, from..to in steps, in which a check holds.
fn runs(steps: &[Step], check: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for (i, _) in steps.iter().enumerate().filter(|(_, s)| s.counts[check]) {
        match out.last_mut() {
            Some(last) if last.1 == i => last.1 = i + 1,
            _ => out.push((i, i + 1)),
        }
    }
    out
}

/// How long a Wipe takes to cross its target at its quickest, as it renders; `None` when it never moves.
fn crossing_ms(p: &Params, span: f64) -> Option<f64> {
    match p.enum_name("WipeMovement") {
        "PulseLength" => Some(f64::from(p.int("PulseTime"))),
        "Movement" => {
            // It reads its curve every 50 ms. Each way the curve goes is a sweep; a waypoint it rests on is part of it.
            let curve = p.curve("MovementCurve");
            let steps = (span / STEP_MS).ceil().max(1.0) as usize;
            let at: Vec<f64> = (0..steps).map(|k| curve.get_value(100.0 * k as f64 / steps as f64)).collect();
            let mut best: Option<f64> = None;
            let mut sweep: Option<(usize, usize, f64)> = None;
            let mut close = |sweep: Option<(usize, usize, f64)>| {
                if let Some((from, to, _)) = sweep {
                    let moved = (at[to] - at[from]).abs();
                    // One step is the curve jumping back to where the next sweep starts, and half the prop is no crossing.
                    if to - from > 1 && moved >= 50.0 {
                        let ms = (to - from) as f64 * STEP_MS * 100.0 / moved;
                        best = Some(best.map_or(ms, |b| b.min(ms)));
                    }
                }
            };
            for k in 1..at.len() {
                let moved = at[k] - at[k - 1];
                if moved.abs() < 1e-9 {
                    continue;
                }
                match &mut sweep {
                    Some((_, to, way)) if *way == moved.signum() => *to = k,
                    _ => {
                        close(sweep.take());
                        sweep = Some((k - 1, k, moved.signum()));
                    }
                }
            }
            close(sweep);
            best
        }
        _ => Some(p.int("PassCount")).filter(|n| *n > 0).map(|n| span / f64::from(n)),
    }
}

fn level_of(d: &EffectDescriptor, p: &Params) -> Level {
    let has = |name: &str| d.params.iter().any(|q| q.name == name);
    if has("LevelCurve") {
        return Level::Over(p.curve("LevelCurve"));
    }
    if has("IntensityLevel") {
        if let ParamValue::Double(v) | ParamValue::Percentage(v) = p.get("IntensityLevel") {
            return Level::Flat(*v);
        }
    }
    Level::Flat(1.0)
}

/// The type names of `key`, spelled as the effects are, or `default`.
fn type_names(a: &Value, key: &str, default: impl Fn(&str) -> bool) -> Result<HashSet<&'static str>, String> {
    let all = vixen_effect_registry::all();
    match a.get(key) {
        None => Ok(all.iter().map(|d| d.name).filter(|n| default(n)).collect()),
        Some(list) => list
            .as_array()
            .ok_or(format!("{key} must be a list of effect names"))?
            .iter()
            .map(|v| {
                let wanted = v.as_str().ok_or(format!("{key} must be a list of effect names"))?.trim();
                all.iter().find(|d| d.name.eq_ignore_ascii_case(wanted)).map(|d| d.name).ok_or(format!("Unknown effect type {wanted}; effect_catalog lists them"))
            })
            .collect(),
    }
}

/// White strikes on the whole prop, by start time.
fn strikes(layers: &[Layer], lights: usize, span: (f64, f64), shorter_than: f64) -> Vec<f64> {
    let whole = lights as f64 * WHOLE;
    let mut groups: Vec<(f64, HashSet<usize>)> = Vec::new();
    for layer in layers.iter().filter(|l| l.start >= span.0 && l.start < span.1 && l.end - l.start < shorter_than && l.strikes()) {
        match groups.last_mut() {
            Some((start, covered)) if layer.start - *start <= TOGETHER_MS => covered.extend(layer.lights.iter()),
            _ => groups.push((layer.start, layer.lights.iter().copied().collect())),
        }
    }
    groups.into_iter().filter(|(_, covered)| covered.len() as f64 >= whole).map(|(start, _)| start).collect()
}

/// The longest run of bars in a row that hold one, and its first bar's place.
fn longest_run(has: &[bool]) -> (usize, usize) {
    let (mut best, mut from) = ((0, 0), 0);
    for (i, h) in has.iter().enumerate() {
        if !h {
            from = i + 1;
        } else if i + 1 - from > best.0 {
            best = (i + 1 - from, from);
        }
    }
    best
}

fn share(part: usize, whole: usize) -> Value {
    json!((whole > 0).then(|| (part as f64 / whole as f64 * 1000.0).round() / 1000.0))
}

pub(super) fn execute(core: &AppCore, shared: &Arc<Mutex<SequenceSession>>, a: &Value) -> Result<Value, String> {
    let number = |k: &str, default: f64| a.get(k).and_then(Value::as_f64).unwrap_or(default);
    let length = shared.lock().length().total_ms();
    let start = if a.get("startMs").is_some() { ms(a, "startMs")? } else { 0.0 };
    let end = if a.get("endMs").is_some() { ms(a, "endMs")?.min(length) } else { length };
    if start >= end {
        return Err(format!("startMs must be before endMs and inside the sequence (0..{length})"));
    }
    let span = (start, end);
    let limits = Limits {
        level: number("level", 0.2),
        layers: number("layersMin", 3.0) as usize,
        moving: number("movingMin", 2.0) as usize,
        colors: number("colorsMin", 3.0) as usize,
        hold_ms: number("holdMs", 150.0),
        overlap: number("overlapMin", 0.25),
    };
    let moving = type_names(a, "movingTypes", |n| !STILL.contains(&n))?;
    let sparkle = type_names(a, "sparkleTypes", |n| SPARKLE.contains(&n))?;

    let element = uuid(a, "elementId")?;
    let (name, below) = super::element_and_below(core, element)?;
    let place: HashMap<Uuid, usize> = below.into_iter().enumerate().map(|(i, id)| (id, i)).collect();
    let lights = place.len();
    if lights == 0 {
        return Err(format!("{name} has no lights"));
    }
    let targets: HashSet<Uuid> = shared.lock().effects().flat_map(|e| e.node.targets.iter().map(|(id, _)| *id).collect::<Vec<_>>()).collect();
    // What each target covers of the prop.
    let covers: HashMap<Uuid, Vec<usize>> = {
        let system = core.system.read();
        let tree = &system.tree;
        targets
            .into_iter()
            .filter_map(|id| {
                let node = tree.find(&id)?;
                let on: Vec<usize> = tree.leaves(node).into_iter().filter_map(|n| place.get(&tree.node(n).element_id?).copied()).collect();
                (!on.is_empty()).then_some((id, on))
            })
            .collect()
    };
    let (mut layers, mut wipes, mut quick) = (Vec::new(), 0usize, Vec::new());
    let quick_ms = number("quickWipeMs", 450.0);
    let need = lights as f64 * limits.overlap;
    let has_audio = {
        let s = shared.lock();
        let mut same: HashMap<Vec<Uuid>, Arc<Vec<usize>>> = HashMap::new();
        for e in s.effects() {
            let (from, to) = (e.node.start.total_ms(), e.end().total_ms());
            let Some(d) = e.descriptor.filter(|d| !NO_LIGHT.contains(&d.name)) else { continue };
            if to <= span.0 || from >= span.1 {
                continue;
            }
            let on = same
                .entry(e.node.targets.iter().map(|(id, _)| *id).collect())
                .or_insert_with_key(|ids| Arc::new(ids.iter().filter_map(|id| covers.get(id)).flatten().copied().collect::<BTreeSet<_>>().into_iter().collect()))
                .clone();
            if on.is_empty() {
                continue;
            }
            let p = &e.node.params;
            if d.name == "Wipe" && on.len() as f64 >= need && from >= span.0 {
                wipes += 1;
                if let Some(ms) = crossing_ms(p, to - from).filter(|ms| *ms < quick_ms) {
                    quick.push((from, ms, e.id.0));
                }
            }
            let colors = match d.name {
                "Pulse" => Colors::Over(p.gradient("ColorGradient")),
                "Set Level" => Colors::Over(ColorGradient::solid(p.color("Color"))),
                _ => Colors::Always(seq_palette::colors(&s, e).iter().filter_map(|c| taste::parse_hex(c)).fold(0, |all, c| all | 1 << taste::bin(c))),
            };
            layers.push(Layer { id: e.id.0, name: d.name, start: from, end: to, level: level_of(d, p), colors, moving: moving.contains(d.name), sparkle: sparkle.contains(d.name), lights: on });
        }
        mark_effects::sequence_audio(&s).is_some()
    };
    layers.sort_by(|x, y| x.start.total_cmp(&y.start).then(x.id.cmp(&y.id)));
    quick.sort_by(|x, y| x.0.total_cmp(&y.0));
    let steps = steps(&layers, lights, span, &limits)?;
    let strikes = strikes(&layers, lights, span, number("strikeMs", 700.0));

    let lit = |part: &[Step]| part.iter().filter(|s| !s.shown.is_empty()).count();
    let holds = |part: &[Step], check: usize| part.iter().filter(|s| s.counts[check]).count();
    let mut out = json!({
        "element": {"id": element.to_string(), "name": name, "lights": lights},
        "startMs": start,
        "endMs": end,
        "effects": layers.len(),
        "litMs": lit(&steps) as f64 * STEP_MS,
    });
    for (check, key) in CHECKS.iter().enumerate() {
        let mut stretches = runs(&steps, check);
        stretches.sort_by_key(|(from, to)| (std::cmp::Reverse(to - from), *from));
        let longest: Vec<Value> = stretches
            .iter()
            .take(LONGEST)
            .map(|&(from, to)| {
                let types: BTreeSet<&str> = steps[from..to].iter().flat_map(|s| s.shown.iter().map(|(i, _)| layers[*i].name)).collect();
                let at = start + from as f64 * STEP_MS;
                json!({"startMs": at, "time": timestamp(at), "durationMs": (to - from) as f64 * STEP_MS, "types": types})
            })
            .collect();
        out[*key] = json!({"share": share(holds(&steps, check), lit(&steps)), "ms": holds(&steps, check) as f64 * STEP_MS, "stretches": stretches.len(), "longest": longest});
    }
    out["quickWipes"] = json!({
        "count": quick.len(),
        "wipes": wipes,
        "listed": quick.iter().take(LISTED).map(|(at, ms, id)| json!({"effectId": id, "startMs": at, "time": timestamp(*at), "crossingMs": ms.round()})).collect::<Vec<_>>(),
    });
    out["whiteStrikes"] = json!({"count": strikes.len(), "startsMs": strikes.iter().take(LISTED).collect::<Vec<_>>()});

    if a["bars"] == false || !has_audio {
        out["barsFrom"] = json!(if has_audio { "off" } else { "no audio" });
        return Ok(out);
    }
    let bars: Vec<_> = {
        let _turn = turn(&core.studio_display.analysis_gate)?;
        rhythm::song_bars(core, shared, number("barOffsetMs", 0.0))?
    }
    .into_iter()
    .filter(|b| b.start < end && b.start + b.length > start)
    .collect();
    let struck: Vec<usize> = bars.iter().map(|b| strikes.iter().filter(|&&t| t + EARLY_MS >= b.start && t + EARLY_MS < b.start + b.length).count()).collect();
    let (run, from) = longest_run(&struck.iter().map(|n| *n > 0).collect::<Vec<_>>());
    out["whiteStrikes"]["barsWith"] = json!(struck.iter().filter(|n| **n > 0).count());
    out["whiteStrikes"]["longestRun"] = json!(run);
    out["whiteStrikes"]["fromBar"] = json!((run > 0).then(|| bars[from].number));
    out["bars"] = json!(bars
        .iter()
        .zip(&struck)
        .map(|(b, struck)| {
            let step = |t: f64| (((t - start) / STEP_MS).round().max(0.0) as usize).min(steps.len());
            let part = &steps[step(b.start)..step(b.start + b.length)];
            let of = |check: usize| share(holds(part, check), lit(part));
            json!({
                "bar": b.number,
                "section": b.section,
                "startMs": b.start.round(),
                "most": part.iter().map(|s| s.most).max().unwrap_or(0),
                "layered": of(0),
                "moving": of(1),
                "sparkle": of(2),
                "colors": of(3),
                "quickWipes": quick.iter().filter(|(t, _, _)| t + EARLY_MS >= b.start && t + EARLY_MS < b.start + b.length).count(),
                "whiteStrikes": struck,
            })
        })
        .collect::<Vec<_>>());
    out["barsFrom"] = json!("song");
    Ok(out)
}

#[cfg(test)]
#[path = "studio_layers_report_tests.rs"]
mod tests;
