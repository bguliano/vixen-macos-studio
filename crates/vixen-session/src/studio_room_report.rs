//! render_analyze's room report and preview_sheet's room timeline (#83): what a handful of single-colour lamps do beside a
//! main prop. Lamp changes against the song's notes, changes too fast for network lamps, one-frame dips, stretches where
//! nothing happens, colours the prop doesn't have and whole-room flashes; and a picture with the prop's height over time
//! above one strip per lamp. Read from the schedule's colours, not a decoded video.
use super::{activity::Group, bar_report, caption, rendered_lights, taste, timestamp, Renderer};
use crate::studio_display::cancel;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use uuid::Uuid;

/// Network lamps take at most 20 updates a second; half that leaves every change time to show.
pub const MIN_CHANGE_MS: f64 = 100.0;
/// The most whole-room flashes in any second, the usual limit for photosensitive viewers.
pub const MAX_FLASHES: usize = 3;
/// Lamps that change within this long change together.
const TOGETHER_MS: f64 = 100.0;
/// Frames per second the lamps are sampled at.
const FPS: f64 = 40.0;
/// Lamp colours are held against what the prop shows over this long.
const COLOR_WINDOW_MS: f64 = 1000.0;
/// A colour counts as the prop's when it has at least this share of its light in the window.
const PROP_SHARE: f64 = 0.03;
/// A prop under this mean level has no colours to match.
const DARK: f64 = 0.005;
const LISTED: usize = 50;
/// How far off a gap between two timed changes can be: half a millisecond each, and the 1 ms a curve's step takes.
const TIMING_MS: f64 = 2.0;
/// The most changes timed to the millisecond; past that the frames' own spacing has to do.
const PROBES: usize = 4000;

/// An element: id, name, and the element ids of it and everything under it.
pub type Element = (Uuid, String, HashSet<Uuid>);

pub struct Input {
    /// From left to right.
    pub lamps: Vec<Element>,
    pub prop: Option<Element>,
    /// Sorted note times and what they come from; `None` when there is nothing to hold the changes against.
    pub notes: Option<(Vec<f64>, String)>,
    pub tolerance_ms: f64,
    /// The share of lamp changes off the notes above which they are flagged.
    pub off_note_max: f64,
    pub min_change_ms: f64,
    pub max_flashes: usize,
    pub still_ms: f64,
    pub color_distance: f32,
    pub change: taste::Change,
    pub lit: f32,
    /// Moments between two effect boundaries closer than a frame: (from, to), ms.
    pub gaps: Vec<(f64, f64)>,
}

/// The whole room's flashes among `lit`, sorted (time, lamp, step) of lamps coming on or changing colour: at least 3 in 4
/// lamps within [`TOGETHER_MS`]. Each has the time of the lamp that completes it, and the steps in it.
pub fn flashes(lit: &[(f64, usize, usize)], lamps: usize) -> Vec<(f64, Vec<usize>)> {
    let need = (lamps * 3).div_ceil(4).max(1);
    let mut found = Vec::new();
    let mut first = 0;
    for i in 0..lit.len() {
        while lit[i].0 - lit[first].0 > TOGETHER_MS {
            first += 1;
        }
        let together = &lit[first..=i];
        if together.iter().map(|l| l.1).collect::<HashSet<_>>().len() >= need {
            found.push((lit[i].0, together.iter().map(|l| l.2).collect()));
            first = i + 1;
            if first == lit.len() {
                break;
            }
        }
    }
    found
}

/// The flashes, by index, that are one too many for the second before them when the ones before are kept.
pub fn too_many(times: &[f64], most: usize) -> Vec<usize> {
    let mut kept: Vec<f64> = Vec::new();
    let mut over = Vec::new();
    for (i, &t) in times.iter().enumerate() {
        if kept.len() >= most && t - kept[kept.len() - most] < 1000.0 {
            over.push(i);
        } else {
            kept.push(t);
        }
    }
    over
}

/// A lamp's colour: the brightest of each channel over its lights, as `light_color` packs one.
fn lamp_color(colors: &[u32], lights: &[usize]) -> u32 {
    let mut shown = [0.0f32; 3];
    for &i in lights {
        let [r, g, b, level] = colors[i].to_le_bytes();
        for (s, c) in shown.iter_mut().zip([r, g, b]) {
            *s = s.max(f32::from(c) * f32::from(level) / 255.0);
        }
    }
    let level = shown[0].max(shown[1]).max(shown[2]);
    if level < 0.5 {
        return 0;
    }
    let [r, g, b] = shown.map(|c| (c / level * 255.0).round() as u8);
    u32::from_le_bytes([r, g, b, level.round() as u8])
}

/// A visible change of a lamp between two sampled frames.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Jump {
    from: f64,
    to: f64,
    /// It came on or changed colour, rather than going dark.
    attack: bool,
}

/// When between its two frames a jump happens, within half a millisecond.
fn when(renderer: &mut Renderer, lamp: &Group, jump: &Jump) -> Result<f64, String> {
    cancel::check()?;
    let mut colors = Vec::new();
    let mut at = |t: f64| {
        renderer.colors(t, &mut colors);
        let [r, g, b, level] = lamp_color(&colors, lamp.indices()).to_le_bytes();
        [r, g, b].map(|c| f32::from(c) * f32::from(level) / 65_025.0)
    };
    let (mut from, mut to) = (jump.from, jump.to);
    let (before, after) = (at(from), at(to));
    while to - from > 0.5 {
        let middle = (from + to) / 2.0;
        let shown = at(middle);
        if taste::distance(shown, before) < taste::distance(shown, after) {
            from = middle;
        } else {
            to = middle;
        }
    }
    Ok((from + to) / 2.0)
}

/// The jumps in a lamp's colours. A fade that jumps on several frames in a row in one direction is one.
fn jumps(times: &[f64], colors: &[u32], change: taste::Change, lit: f32) -> Vec<Jump> {
    let mut out = Vec::new();
    let mut running = 0.0f32;
    for (w, t) in colors.windows(2).zip(times.windows(2)) {
        if !taste::changed(w[0], w[1], change, lit) {
            running = 0.0;
            continue;
        }
        let step = taste::level(w[1]) - taste::level(w[0]);
        if running * step <= 0.0 {
            out.push(Jump { from: t[0], to: t[1], attack: taste::attack(w[0], w[1], change, lit) });
        }
        running = step;
    }
    out
}

/// The stretches of at least `min_ms` in which no lamp moves away from what it showed when the stretch began: slow fades
/// end one too. (from, to, lamps lit).
fn still(times: &[f64], end_ms: f64, lamps: &[Vec<u32>], change: taste::Change, lit: f32, min_ms: f64) -> Vec<(f64, f64, usize)> {
    let mut found = Vec::new();
    let mut since = 0;
    for i in 1..=times.len() {
        if i < times.len() && !lamps.iter().any(|l| taste::changed(l[since], l[i], change, lit)) {
            continue;
        }
        let to = times.get(i).copied().unwrap_or(end_ms);
        if to - times[since] >= min_ms {
            found.push((times[since], to, lamps.iter().filter(|l| taste::level(l[since]) >= lit).count()));
        }
        since = i;
    }
    found
}

/// A colour in steps coarse enough to count, and back.
fn coarse(c: [f32; 3]) -> [u8; 3] {
    c.map(|v| (v * 15.0).round() as u8)
}

fn hex(c: u32) -> String {
    taste::hex(taste::rgb(c).map(f64::from))
}

/// The room report over start..end.
pub fn report(renderer: &mut Renderer, start_ms: f64, end_ms: f64, input: &Input) -> Result<Value, String> {
    let groups: Vec<Group> = input.lamps.iter().map(|(id, name, under)| Group::of(renderer, *id, name.clone(), under)).collect();
    if let Some(dark) = groups.iter().find(|g| g.lights() == 0) {
        return Err(format!("room: {} has no lights", dark.name));
    }
    let prop = input.prop.as_ref().map(|(id, name, under)| Group::of(renderer, *id, name.clone(), under));
    let frame = 1000.0 / FPS;
    let times: Vec<f64> = (0..((end_ms - start_ms) / frame).ceil().max(1.0) as usize).map(|i| start_ms + i as f64 * frame).collect();
    let window_of = |t: f64| ((t - start_ms) / COLOR_WINDOW_MS) as usize;
    let mut lamps: Vec<Vec<u32>> = vec![Vec::with_capacity(times.len()); groups.len()];
    // The prop's light per colour in each window, and how many lights were looked at.
    let mut shown: Vec<(HashMap<[u8; 3], f64>, usize)> = vec![Default::default(); window_of(times[times.len() - 1]) + 1];
    let mut colors = Vec::new();
    for (i, &t) in times.iter().enumerate() {
        cancel::check()?;
        renderer.colors(t, &mut colors);
        for (lamp, group) in lamps.iter_mut().zip(&groups) {
            lamp.push(lamp_color(&colors, group.indices()));
        }
        if let Some(prop) = prop.as_ref().filter(|_| i % 4 == 0) {
            let (weights, seen) = &mut shown[window_of(t)];
            *seen += prop.lights();
            for &light in prop.indices() {
                let level = taste::level(colors[light]);
                if level > 0.0 {
                    *weights.entry(coarse(taste::rgb(colors[light]))).or_default() += f64::from(level);
                }
            }
        }
    }
    let round = taste::round;

    // Changes. Those that look close are timed to the millisecond: a frame is too coarse to tell 100 ms from 75, and one
    // that falls inside a curve's 1 ms step sees one change as two.
    let mut found: Vec<Vec<Jump>> = lamps.iter().map(|l| jumps(&times, l, input.change, input.lit)).collect();
    let mut fast: Vec<(f64, usize, f64)> = Vec::new();
    let mut closest: Vec<Option<f64>> = vec![None; groups.len()];
    let mut probes = 0;
    for (l, js) in found.iter_mut().enumerate() {
        let mut kept: Vec<Jump> = Vec::with_capacity(js.len());
        for jump in js.drain(..) {
            if let Some(last) = kept.last() {
                let mut gap = jump.to - last.to;
                if gap <= input.min_change_ms + frame && probes < PROBES {
                    probes += 2;
                    gap = when(renderer, &groups[l], &jump)? - when(renderer, &groups[l], last)?;
                    if gap <= TIMING_MS {
                        continue;
                    }
                }
                closest[l] = Some(closest[l].map_or(gap, |c| c.min(gap)));
                if gap < input.min_change_ms - TIMING_MS {
                    fast.push((jump.to, l, gap));
                }
            }
            kept.push(jump);
        }
        *js = kept;
    }
    fast.sort_by(|a, b| a.0.total_cmp(&b.0));

    // How they sit on the notes.
    let on_note = |j: &Jump, notes: &[f64]| taste::mark_in(notes, j.from - input.tolerance_ms, j.to + input.tolerance_ms);
    let attacks: Vec<(usize, &Jump)> = found.iter().enumerate().flat_map(|(l, js)| js.iter().filter(|j| j.attack).map(move |j| (l, j))).collect();
    let mut off: Vec<(f64, usize)> = Vec::new();
    let notes = input.notes.as_ref().map(|(notes, from)| {
        off = attacks.iter().filter(|(_, j)| !on_note(j, notes)).map(|(l, j)| (j.to, *l)).collect();
        off.sort_by(|a, b| a.0.total_cmp(&b.0));
        let share = (!attacks.is_empty()).then(|| round(1.0 - off.len() as f64 / attacks.len() as f64, 2));
        json!({
            "from": from,
            "count": notes.iter().filter(|t| (start_ms..end_ms).contains(*t)).count(),
            "changes": attacks.len(),
            "onNote": attacks.len() - off.len(),
            "onNoteShare": share,
            "offNote": off.iter().take(LISTED).map(|(t, l)| json!({"timeMs": round(*t, 0), "time": timestamp(*t), "lamp": groups[*l].name})).collect::<Vec<_>>(),
        })
    });
    let off_note = !attacks.is_empty() && off.len() as f64 > attacks.len() as f64 * input.off_note_max;

    // Dips on a lamp: a sampled frame, or a gap between two effects that no frame fell in.
    let mut dips: Vec<(f64, usize, Option<f64>)> = Vec::new();
    for (l, lamp) in lamps.iter().enumerate() {
        let levels: Vec<f32> = lamp.iter().map(|c| taste::level(*c)).collect();
        dips.extend(bar_report::frame_dips(&times, &levels).iter().map(|d| (d.time_ms, l, None)));
    }
    for &(from, to) in &input.gaps {
        cancel::check()?;
        let mut at = |t: f64| {
            renderer.colors(t.max(0.0), &mut colors);
            groups.iter().map(|g| f64::from(taste::level(lamp_color(&colors, g.indices())))).collect::<Vec<_>>()
        };
        let middle = (from + to) / 2.0;
        let (before, inside, after) = (at(from - 1.0), at(middle), at(to + 1.0));
        for l in (0..groups.len()).filter(|&l| bar_report::is_dip(before[l], inside[l], after[l])) {
            dips.retain(|d| d.1 != l || d.2.is_some() || (d.0 - middle).abs() > frame);
            dips.push((middle, l, Some(to - from)));
        }
    }
    dips.sort_by(|a, b| a.0.total_cmp(&b.0));

    let quiet = still(&times, end_ms, &lamps, input.change, input.lit, input.still_ms);

    // Whole-room flashes, and the seconds with too many.
    let mut lit: Vec<(f64, usize, usize)> = attacks.iter().map(|(l, j)| (j.to, *l, 0)).collect();
    lit.sort_by(|a, b| a.0.total_cmp(&b.0));
    let flashed: Vec<f64> = flashes(&lit, groups.len()).into_iter().map(|f| f.0).collect();
    let bursts = taste::bursts(&flashed, input.max_flashes as f64, 1000.0);

    // Lamp colours against the prop's own, window by window; a dark prop has none to match.
    let mut off_color: Vec<(usize, usize, Vec<usize>, u32)> = Vec::new();
    let (mut judged, mut missed) = (0usize, 0usize);
    if let Some(prop) = &prop {
        for (w, (weights, seen)) in shown.iter().enumerate() {
            let total: f64 = weights.values().sum();
            if prop.lights() == 0 || total <= DARK * *seen as f64 {
                continue;
            }
            let has: Vec<[f32; 3]> = weights.iter().filter(|(_, v)| **v >= total * PROP_SHARE).map(|(c, _)| c.map(|v| f32::from(v) / 15.0)).collect();
            let (mut who, mut color) = (Vec::new(), 0);
            for (l, lamp) in lamps.iter().enumerate() {
                let mut any = false;
                for (&c, _) in lamp.iter().zip(&times).filter(|(c, t)| window_of(**t) == w && taste::level(**c) >= input.lit) {
                    judged += 1;
                    if !has.iter().any(|h| taste::distance(*h, taste::rgb(c)) <= input.color_distance) {
                        missed += 1;
                        any = true;
                        color = c;
                    }
                }
                if any {
                    who.push(l);
                }
            }
            if who.is_empty() {
                continue;
            }
            match off_color.last_mut() {
                Some(last) if last.1 + 1 == w && last.2 == who && hex(last.3) == hex(color) => last.1 = w,
                _ => off_color.push((w, w, who, color)),
            }
        }
    }

    let name = |l: usize| groups[l].name.clone();
    let mut out = json!({
        "lamps": groups.iter().zip(&lamps).zip(&found).zip(&closest).map(|(((g, colors), js), closest)| json!({
            "id": g.id.map(|id| id.to_string()),
            "name": g.name,
            "changes": js.len(),
            "litShare": round(colors.iter().filter(|c| taste::level(**c) >= input.lit).count() as f64 / times.len() as f64, 2),
            "closestMs": closest.map(|v| round(v, 0)),
        })).collect::<Vec<_>>(),
        "notes": notes,
        "tooFast": fast.iter().take(LISTED).map(|(t, l, gap)| json!({"timeMs": round(*t, 0), "time": timestamp(*t), "lamp": name(*l), "gapMs": round(*gap, 0)})).collect::<Vec<_>>(),
        "dips": dips.iter().take(LISTED).map(|(t, l, gap)| {
            let mut row = json!({"timeMs": round(*t, 1), "time": timestamp(*t), "lamp": name(*l)});
            if let Some(gap) = gap {
                row["gapMs"] = json!(round(*gap, 1));
            }
            row
        }).collect::<Vec<_>>(),
        "still": quiet.iter().take(LISTED).map(|(a, b, lit)| json!({"startMs": round(*a, 0), "endMs": round(*b, 0), "time": timestamp(*a), "durationMs": round(b - a, 0), "lampsLit": lit})).collect::<Vec<_>>(),
        "roomFlashes": {
            "count": flashed.len(),
            "tooMany": bursts.iter().take(LISTED).map(|b| json!({"startMs": round(b.start_ms, 0), "endMs": round(b.end_ms, 0), "time": timestamp(b.start_ms), "flashes": b.changes, "peakPerSec": b.peak_per_sec})).collect::<Vec<_>>(),
        },
        "flags": {"offNote": usize::from(off_note) * off.len(), "tooFast": fast.len(), "dips": dips.len(), "still": quiet.len(), "roomFlashes": bursts.len(), "offPropColor": off_color.len()},
        "thresholds": {"toleranceMs": input.tolerance_ms, "offNoteMax": input.off_note_max, "minChangeMs": input.min_change_ms, "maxFlashesPerSec": input.max_flashes, "stillMs": input.still_ms, "colorMatchDistance": round(f64::from(input.color_distance), 3)},
        "fps": FPS,
    });
    if let Some(prop) = &prop {
        out["prop"] = json!({"id": prop.id.map(|id| id.to_string()), "name": prop.name, "lights": prop.lights()});
        out["offPropShare"] = json!((judged > 0).then(|| round(missed as f64 / judged as f64, 2)));
        out["offPropColors"] = json!(off_color
            .iter()
            .take(LISTED)
            .map(|(a, b, who, color)| {
                let from = start_ms + *a as f64 * COLOR_WINDOW_MS;
                json!({"startMs": round(from, 0), "endMs": round((start_ms + (*b + 1) as f64 * COLOR_WINDOW_MS).min(end_ms), 0), "time": timestamp(from), "lamps": who.iter().map(|l| name(*l)).collect::<Vec<_>>(), "color": hex(*color)})
            })
            .collect::<Vec<_>>());
    }
    out["ok"] = json!(out["flags"].as_object().unwrap().values().all(|v| v == 0));
    Ok(out)
}

/// Pixels per frame and frames per second along a timeline, so a pixel is 10 ms.
const COLUMN: u32 = 2;
const TIMELINE_FPS: f64 = 50.0;
const LABEL: u32 = 92;
const HEADER: u32 = 14;
const PROP_HEIGHT: u32 = 80;
const STRIP: u32 = 12;
const GAP: u32 = 2;

/// Draws start..end as rows of `row_ms`: the prop's lit colours by height over time, above one strip per lamp in room
/// order, with a tick at every second.
pub fn timeline(renderer: &mut Renderer, start_ms: f64, end_ms: f64, lamps: &[Element], prop: Option<&Element>, row_ms: f64, path: &Path) -> Result<Value, String> {
    let groups: Vec<Group> = lamps.iter().map(|(id, name, under)| Group::of(renderer, *id, name.clone(), under)).collect();
    let prop = prop.map(|(id, name, under)| Group::of(renderer, *id, name.clone(), under));
    // The prop's lights by height, in as many levels as it has, up to one for every two pixels.
    let levels: Vec<Vec<usize>> = match &prop {
        None => Vec::new(),
        Some(prop) => {
            let heights = rendered_lights(renderer, prop.indices());
            if heights.is_empty() {
                return Err(format!("room: this preview doesn't show {}, and its height comes from the preview", prop.name));
            }
            let (top, bottom) = heights.iter().fold((f32::MAX, f32::MIN), |(a, b), (_, y)| (a.min(*y), b.max(*y)));
            let mut rows: Vec<i32> = heights.iter().map(|(_, y)| y.round() as i32).collect();
            rows.sort_unstable();
            rows.dedup();
            let count = rows.len().min(PROP_HEIGHT as usize / 2);
            let mut levels = vec![Vec::new(); count];
            for (light, y) in heights {
                levels[(((y - top) / (bottom - top).max(1.0)) * (count - 1) as f32).round() as usize].push(light);
            }
            // A height with no light of its own shows the one above it.
            for i in 1..count {
                if levels[i].is_empty() {
                    levels[i] = levels[i - 1].clone();
                }
            }
            levels
        }
    };
    let columns = (row_ms * TIMELINE_FPS / 1000.0).round() as usize;
    let rows = ((end_ms - start_ms) / row_ms).ceil().max(1.0) as u32;
    let strips = if levels.is_empty() { 0 } else { PROP_HEIGHT + GAP };
    let row_height = HEADER + strips + groups.len() as u32 * (STRIP + GAP) + 3 * GAP;
    let used = if rows == 1 { (((end_ms - start_ms) * TIMELINE_FPS / 1000.0).ceil() as usize).min(columns) } else { columns };
    let (width, height) = (LABEL + used as u32 * COLUMN + GAP, rows * row_height + GAP);
    if width > 8192 || height > 8192 {
        return Err(format!("The timeline would be {width}x{height}; keep it within 8192 (a shorter span, or another rowMs)"));
    }
    let mut image = image::RgbaImage::from_pixel(width, height, image::Rgba([40, 40, 40, 255]));
    let mut fill = |x: u32, y: u32, w: u32, h: u32, color: u32| {
        let [r, g, b, level] = color.to_le_bytes();
        let shade = |c: u8| (u32::from(c) * u32::from(level) / 255) as u8;
        for (px, py) in (y..(y + h).min(height)).flat_map(|py| (x..(x + w).min(width)).map(move |px| (px, py))) {
            image.put_pixel(px, py, image::Rgba([shade(r), shade(g), shade(b), 255]));
        }
    };
    let mut colors = Vec::new();
    for row in 0..rows {
        let top = GAP + row * row_height;
        for column in 0..used {
            let t = start_ms + (row as usize * columns + column) as f64 * 1000.0 / TIMELINE_FPS;
            if t >= end_ms {
                break;
            }
            cancel::check()?;
            renderer.colors(t, &mut colors);
            let x = LABEL + column as u32 * COLUMN;
            if t.rem_euclid(1000.0) < 1000.0 / TIMELINE_FPS - 1e-6 {
                fill(x, top + HEADER - 4, 1, 3, u32::from_le_bytes([200, 200, 200, 255]));
            }
            for (i, lights) in levels.iter().enumerate() {
                let edge = |i: usize| (i as u32 * PROP_HEIGHT) / levels.len() as u32;
                fill(x, top + HEADER + edge(i), COLUMN, edge(i + 1) - edge(i), lamp_color(&colors, lights));
            }
            for (i, lamp) in groups.iter().enumerate() {
                fill(x, top + HEADER + strips + i as u32 * (STRIP + GAP), COLUMN, STRIP, lamp_color(&colors, lamp.indices()));
            }
        }
    }
    for row in 0..rows {
        let top = GAP + row * row_height;
        let from = start_ms + f64::from(row) * row_ms;
        caption(&mut image, LABEL, top, &format!("{}-{}", timestamp(from), timestamp((from + row_ms).min(end_ms))));
        let mut label = |y: u32, name: &str| caption(&mut image, GAP, y, &name.chars().take(11).collect::<String>());
        if let Some(prop) = prop.as_ref().filter(|_| strips > 0) {
            label(top + HEADER, &prop.name);
        }
        for (i, lamp) in groups.iter().enumerate() {
            label(top + HEADER + strips + i as u32 * (STRIP + GAP) + 1, &lamp.name);
        }
    }
    image.save(path).map_err(|e| e.to_string())?;
    Ok(json!({
        "path": path,
        "width": width,
        "height": height,
        "rows": rows,
        "rowMs": row_ms,
        "msPerPixel": 1000.0 / TIMELINE_FPS / f64::from(COLUMN),
        "prop": prop.map(|p| p.name),
        "lamps": groups.iter().map(|g| g.name.clone()).collect::<Vec<_>>(),
        "renderer": "rendered schedule colours over time: the prop by height above one strip per lamp, a tick every second",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANGE: taste::Change = taste::Change::DEFAULT;

    fn color(r: u8, g: u8, b: u8, level: u8) -> u32 {
        u32::from_le_bytes([r, g, b, level])
    }

    #[test]
    fn a_flash_is_most_of_the_room_at_once() {
        // Five lamps need four within 100 ms.
        let at = |times: [f64; 5]| times.iter().enumerate().map(|(i, t)| (*t, i, i)).collect::<Vec<_>>();
        assert_eq!(flashes(&at([0.0, 0.0, 50.0, 100.0, 400.0]), 5), [(100.0, vec![0, 1, 2, 3])]);
        assert!(flashes(&at([0.0, 50.0, 100.0, 150.0, 200.0]), 5).is_empty(), "a sweep");
        assert!(flashes(&[(0.0, 0, 0), (10.0, 0, 1), (20.0, 0, 2), (30.0, 1, 3)], 5).is_empty(), "two lamps");
        // Every 250 ms: the fourth in a second goes, and the ones after count from those kept.
        let times: Vec<f64> = (0..9).map(|i| f64::from(i) * 250.0).collect();
        assert_eq!(too_many(&times, 3), [3, 7]);
        assert!(too_many(&[0.0, 334.0, 667.0, 1000.0], 3).is_empty());
    }

    #[test]
    fn a_fade_is_one_change_and_a_blink_is_two() {
        let times: Vec<f64> = (0..7).map(|i| f64::from(i) * 25.0).collect();
        let red = |level| color(255, 0, 0, level);
        let fade = jumps(&times, &[0, red(80), red(160), red(240), red(240), red(240), red(240)], CHANGE, 0.1);
        assert_eq!(fade, [Jump { from: 0.0, to: 25.0, attack: true }]);
        let blink = jumps(&times, &[red(255), 0, red(255), red(255), color(0, 255, 0, 255), 0, 0], CHANGE, 0.1);
        assert_eq!(blink.iter().map(|j| (j.to, j.attack)).collect::<Vec<_>>(), [(25.0, false), (50.0, true), (100.0, true), (125.0, false)]);
    }

    #[test]
    fn slow_fades_are_not_still() {
        let times: Vec<f64> = (0..200).map(|i| f64::from(i) * 25.0).collect();
        let held = vec![color(255, 0, 0, 255); 200];
        let fading: Vec<u32> = (0..200).map(|i| color(255, 255, 255, 255 - i as u8)).collect();
        assert_eq!(still(&times, 5000.0, &[held.clone()], CHANGE, 0.1, 4000.0), [(0.0, 5000.0, 1)]);
        assert!(still(&times, 5000.0, &[held, fading], CHANGE, 0.1, 4000.0).is_empty());
    }

    #[test]
    fn a_lamp_adds_up_its_channels() {
        // A lamp made of a red and a green light, half lit, is yellow at half.
        assert_eq!(lamp_color(&[color(255, 0, 0, 128), color(0, 255, 0, 128)], &[0, 1]), color(255, 255, 0, 128));
        assert_eq!(lamp_color(&[0, 0], &[0, 1]), 0);
    }
}
