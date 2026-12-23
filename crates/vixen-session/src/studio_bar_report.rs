//! render_analyze's bar report (#78): how the rendered lights follow the song, bar by bar on music_rhythm's grid. Light
//! added per step against the notes on it, one-frame dips, loudness against brightness, and whether two targets show the
//! same main colour. All of it comes from the schedule's colours, not a decoded video.
use super::{activity::Group, motion_report, taste, timestamp, Renderer};
use crate::studio_display::cancel;
use serde_json::{json, Value};

/// A bar of the song, as music_rhythm reads it, with the caller's offset already added.
pub struct SongBar {
    /// As music_rhythm numbers it, from 1.
    pub number: usize,
    pub start: f64,
    pub length: f64,
    /// Steps per beat group in the bar's text.
    pub group: usize,
    /// The strongest onset of any band on each of the bar's 16 or 12 steps, 0 to 1.
    pub notes: Vec<f64>,
    pub db: f64,
    /// 0 to 1 from the song's quietest 5% of bars to its loudest 5%.
    pub loudness: f64,
    pub section: Value,
}

pub struct Input {
    pub bars: Vec<SongBar>,
    pub offset_ms: f64,
    /// Bars that follow the notes less than this are flagged.
    pub follow_min: f64,
    /// Two main colours further apart than this don't match.
    pub color_distance: f32,
    /// Moments between two effect boundaries closer than a frame: (from, to), ms.
    pub gaps: Vec<(f64, f64)>,
    /// The level at which a light's colour counts.
    pub lit: f32,
    /// The weakest note the light should answer, 0 to 1.
    pub note_min: f64,
    /// More whole-prop flashes in a second than this are flagged.
    pub max_flashes: usize,
}

/// Frames sampled per step of a bar, so a step's light doesn't depend on fps.
const PER_STEP: usize = 4;
/// Steps that differ by less than this (a mean level) are steady light.
const STEADY: f64 = 0.02;
/// Neighbours darker than this (a mean level) have no dip between them.
const DIP_FLOOR: f64 = 0.05;
/// A bar at least this loud is dim when it is darker than DIM_SHARE of the span's bright bars (95th percentile).
const LOUD: f64 = 0.7;
const DIM_SHARE: f64 = 0.5;
/// A mean level up to this has no main colour.
const DARK: f64 = 0.01;
const MAX_DIPS: usize = 100;
const LOWEST: usize = 10;

/// A drop to under half the brightness on both sides.
#[derive(Debug, PartialEq)]
pub struct Dip {
    pub time_ms: f64,
    pub level: f64,
    pub around: f64,
    /// The gap between two effects that makes it, when that is known.
    pub gap_ms: Option<f64>,
}

pub fn is_dip(before: f64, level: f64, after: f64) -> bool {
    let around = before.min(after);
    around >= DIP_FLOOR && level < around / 2.0
}

/// Single frames under half the brightness of both neighbours.
pub fn frame_dips(times: &[f64], brightness: &[f32]) -> Vec<Dip> {
    brightness
        .windows(3)
        .zip(times.iter().skip(1))
        .map(|(w, &time_ms)| (w.iter().map(|v| f64::from(*v)).collect::<Vec<_>>(), time_ms))
        .filter(|(w, _)| is_dip(w[0], w[1], w[2]))
        .map(|(w, time_ms)| Dip { time_ms, level: w[1], around: w[0].min(w[2]), gap_ms: None })
        .collect()
}

/// Neighbouring effect boundaries at least 1 ms and less than `frame_ms` apart: a gap in there can fall between frames.
pub fn short_gaps(mut boundaries: Vec<f64>, frame_ms: f64) -> Vec<(f64, f64)> {
    boundaries.sort_by(f64::total_cmp);
    boundaries.windows(2).map(|w| (w[0], w[1])).filter(|(a, b)| (1.0..frame_ms).contains(&(b - a))).collect()
}

/// How closely two rows move together, -1 to 1; `None` when either doesn't move.
pub fn correlation(a: &[f64], b: &[f64]) -> Option<f64> {
    let n = a.len().min(b.len()) as f64;
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        ab += (x - ma) * (y - mb);
        aa += (x - ma).powi(2);
        bb += (y - mb).powi(2);
    }
    (aa > 1e-9 && bb > 1e-9).then(|| ab / (aa * bb).sqrt())
}

/// The follow score of a bar: 0 for steady light under notes, `None` when the notes themselves say nothing (none, or
/// the same on every step).
pub fn follow(added: &[f64], notes: &[f64]) -> Option<f64> {
    let spread = |v: &[f64]| v.iter().copied().fold(f64::MIN, f64::max) - v.iter().copied().fold(f64::MAX, f64::min);
    if notes.len() < 2 || spread(notes) < 1e-6 {
        return None;
    }
    if spread(added) < STEADY {
        return Some(0.0);
    }
    correlation(added, notes)
}

/// The most a light's red, green or blue rose between two frames, so a new colour adds light as much as coming on does.
fn rise(a: u32, b: u32) -> f64 {
    let shown = |c: u32| {
        let [r, g, b, level] = c.to_le_bytes();
        [r, g, b].map(|v| f64::from(v) * f64::from(level) / (255.0 * 255.0))
    };
    let (a, b) = (shown(a), shown(b));
    (0..3).map(|i| b[i] - a[i]).fold(0.0, f64::max)
}

fn mean_level(colors: &[u32], lights: &[usize]) -> f64 {
    lights.iter().map(|&i| f64::from(taste::level(colors[i]))).sum::<f64>() / lights.len().max(1) as f64
}

/// Lit colours over some frames, weighted by level, per named hue.
#[derive(Clone, Default)]
struct Colors {
    weights: [f64; 9],
    sums: [[f64; 3]; 9],
    /// Lights looked at, lit or not.
    seen: usize,
}

impl Colors {
    fn add(&mut self, colors: &[u32], lights: &[usize], lit: f32) {
        self.seen += lights.len();
        for &i in lights {
            let level = taste::level(colors[i]);
            if level <= 0.0 || level < lit {
                continue;
            }
            let color = taste::rgb(colors[i]);
            let bin = taste::bin(color);
            self.weights[bin] += f64::from(level);
            for (sum, v) in self.sums[bin].iter_mut().zip(color) {
                *sum += f64::from(v) * f64::from(level);
            }
        }
    }

    /// The average colour of the hue with the most light; `None` when it is as good as dark.
    fn main(&self) -> Option<[f64; 3]> {
        let bin = (0..9).max_by(|&a, &b| self.weights[a].total_cmp(&self.weights[b]))?;
        (self.weights.iter().sum::<f64>() > DARK * self.seen as f64).then(|| self.sums[bin].map(|v| v / self.weights[bin]))
    }
}

/// A row of steps as music_rhythm writes them: 1-9 for its share of the row's strongest, . for none.
fn text(steps: &[f64], group: usize, full: f64) -> String {
    let mut out = String::new();
    for (i, v) in steps.iter().enumerate() {
        if i > 0 && i % group.max(1) == 0 {
            out.push(' ');
        }
        out.push(if *v < full * 0.02 || full <= 0.0 { '.' } else { char::from(b'0' + (v / full * 9.0).ceil().clamp(1.0, 9.0) as u8) });
    }
    out
}

/// What one bar's frames showed.
struct Measured {
    added: Vec<f64>,
    brightness: f64,
    halves: [[Colors; 2]; 2],
}

fn measure(renderer: &mut Renderer, bar: &SongBar, scope: &Group, compare: Option<&Group>, lit: f32) -> Result<Measured, String> {
    let step = bar.length / bar.notes.len() as f64;
    let mut added = vec![0.0; bar.notes.len()];
    let mut halves: [[Colors; 2]; 2] = Default::default();
    let (mut sum, mut frames) = (0.0, 0);
    let (mut colors, mut previous) = (Vec::new(), Vec::new());
    // Each step runs from about half a step before its note to half a step after, so light a little early or late
    // counts. The frames fall between the grid's lines, where effects start and end and a frame can show both.
    for k in 0..=added.len() * PER_STEP {
        cancel::check()?;
        let time = bar.start + step * ((k as f64 + 0.5) / PER_STEP as f64 - 0.5);
        renderer.colors(time.max(0.0), &mut colors);
        if k > 0 {
            added[(k - 1) / PER_STEP] += scope.indices().iter().map(|&i| rise(previous[i], colors[i])).sum::<f64>() / scope.lights().max(1) as f64;
        }
        if time >= bar.start {
            sum += mean_level(&colors, scope.indices());
            frames += 1;
            if let Some(compare) = compare {
                let half = &mut halves[usize::from(time >= bar.start + bar.length / 2.0)];
                half[0].add(&colors, scope.indices(), lit);
                half[1].add(&colors, compare.indices(), lit);
            }
        }
        std::mem::swap(&mut previous, &mut colors);
    }
    Ok(Measured { added, brightness: sum / f64::from(frames.max(1)), halves })
}

/// The report on `scope` over `span` (ms), with `frames` (times and mean levels) the frames render_analyze already sampled.
pub fn report(renderer: &mut Renderer, span: (f64, f64), frames: (&[f64], &[f32]), scope: &Group, compare: Option<&Group>, input: &Input) -> Result<Value, String> {
    let mut dips = frame_dips(frames.0, frames.1);
    let frame = frames.0.windows(2).next().map_or(50.0, |w| w[1] - w[0]);
    let mut colors = Vec::new();
    let mut at = |renderer: &mut Renderer, time: f64| {
        renderer.colors(time.max(0.0), &mut colors);
        mean_level(&colors, scope.indices())
    };
    for &(from, to) in &input.gaps {
        cancel::check()?;
        let time_ms = (from + to) / 2.0;
        let level = at(renderer, time_ms);
        let (before, after) = (at(renderer, from - 1.0), at(renderer, to + 1.0));
        if is_dip(before, level, after) {
            // A frame that fell in the gap is the same dip.
            dips.retain(|d| d.gap_ms.is_some() || (d.time_ms - time_ms).abs() > frame);
            dips.push(Dip { time_ms, level, around: before.min(after), gap_ms: Some(to - from) });
        }
    }
    dips.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));

    let measured = input.bars.iter().map(|bar| measure(renderer, bar, scope, compare, input.lit)).collect::<Result<Vec<_>, _>>()?;
    let thresholds = motion_report::Thresholds { note_min: input.note_min, max_flashes: input.max_flashes, lit: input.lit };
    let motion = motion_report::measure(renderer, span.0, span.1, scope, &input.bars, &thresholds)?;
    let mut levels: Vec<f64> = measured.iter().map(|m| m.brightness).collect();
    levels.sort_by(f64::total_cmp);
    let bright = levels.get(levels.len().saturating_sub(1) * 95 / 100).copied().unwrap_or(0.0);
    let round = taste::round;
    let bar_of = |t: f64| input.bars.iter().find(|b| t >= b.start && t < b.start + b.length).map(|b| b.number);

    let (mut low, mut dim, mut mismatched, mut compared) = (0, 0, 0, 0);
    let mut scores: Vec<(usize, f64)> = Vec::new();
    let rows: Vec<Value> = input
        .bars
        .iter()
        .zip(&measured)
        .zip(motion.bars.into_iter().zip(&motion.flashing))
        .map(|((bar, m), (moves, &flashing))| {
            let mut flags = Vec::new();
            let score = follow(&m.added, &bar.notes);
            if let Some(score) = score {
                scores.push((bar.number, score));
                if score < input.follow_min {
                    flags.push("lowFollow");
                    low += 1;
                }
            }
            let count = dips.iter().filter(|d| bar_of(d.time_ms) == Some(bar.number)).count();
            if count > 0 {
                flags.push("dip");
            }
            if bar.loudness >= LOUD && m.brightness < bright * DIM_SHARE {
                flags.push("loudButDim");
                dim += 1;
            }
            if flashing {
                flags.push("flashes");
            }
            let mut row = json!({
                "bar": bar.number,
                "startMs": round(bar.start, 0),
                "time": timestamp(bar.start.max(0.0)),
                "section": bar.section,
                "slotsPerBar": bar.notes.len(),
                "follow": score.map(|s| round(s, 2)),
                "notes": text(&bar.notes, bar.group, 1.0),
                "light": text(&m.added, bar.group, m.added.iter().copied().fold(STEADY, f64::max)),
                "levelDb": round(bar.db, 1),
                "loudness": round(bar.loudness, 2),
                "brightness": round(m.brightness, 3),
                "dips": count,
            });
            for (key, value) in moves {
                row[key] = value;
            }
            if compare.is_some() {
                let mut off = false;
                row["colors"] = json!(m
                    .halves
                    .iter()
                    .map(|[a, b]| {
                        let (a, b) = (a.main(), b.main());
                        let distance = a.zip(b).map(|(a, b)| f64::from(taste::distance(a.map(|v| v as f32), b.map(|v| v as f32))));
                        let matches = distance.map(|d| d <= f64::from(input.color_distance));
                        compared += usize::from(matches.is_some());
                        mismatched += usize::from(matches == Some(false));
                        off |= matches == Some(false);
                        json!({"scope": a.map(taste::hex), "compare": b.map(taste::hex), "distance": distance.map(|d| round(d, 2)), "match": matches})
                    })
                    .collect::<Vec<_>>());
                if off {
                    flags.push("colorMismatch");
                }
            }
            row["flags"] = json!(flags);
            row
        })
        .collect();
    let mean = (!scores.is_empty()).then(|| round(scores.iter().map(|s| s.1).sum::<f64>() / scores.len() as f64, 2));
    scores.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut out = json!({
        "offsetMs": input.offset_ms,
        "barCount": rows.len(),
        "followMean": mean,
        "lowestFollow": scores.iter().take(LOWEST).map(|(bar, s)| json!({"bar": bar, "follow": round(*s, 2)})).collect::<Vec<_>>(),
        "brightLevel": round(bright, 3),
        "flags": {"lowFollow": low, "dips": dips.len(), "loudButDim": dim, "flashes": motion.flashing.iter().filter(|f| **f).count()},
        "dips": dips.iter().take(MAX_DIPS).map(|d| {
            let mut row = json!({"timeMs": round(d.time_ms, 1), "time": timestamp(d.time_ms), "bar": bar_of(d.time_ms), "brightness": round(d.level, 3), "around": round(d.around, 3)});
            if let Some(gap) = d.gap_ms {
                row["gapMs"] = json!(round(gap, 1));
            }
            row
        }).collect::<Vec<_>>(),
        "bars": rows,
        "thresholds": {"followMin": input.follow_min, "loud": LOUD, "dimShare": DIM_SHARE, "noteMin": input.note_min, "maxFlashesPerSec": input.max_flashes},
    });
    for (key, value) in motion.overall {
        out[key] = value;
    }
    if let Some(compare) = compare {
        out["compareScope"] = json!({"id": compare.id.map(|id| id.to_string()), "name": compare.name, "lights": compare.lights()});
        out["flags"]["colorMismatch"] = json!(mismatched);
        out["colorMatchShare"] = json!((compared > 0).then(|| round((compared - mismatched) as f64 / compared as f64, 2)));
        out["thresholds"]["colorMatchDistance"] = json!(round(f64::from(input.color_distance), 3));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_is_high_on_the_notes_low_off_them_and_zero_when_steady() {
        let notes: Vec<f64> = (0..16).map(|i| if i % 4 == 0 { 1.0 } else { 0.0 }).collect();
        let late: Vec<f64> = (0..16).map(|i| if i % 4 == 2 { 0.8 } else { 0.0 }).collect();
        let on: Vec<f64> = notes.iter().map(|n| n * 0.5).collect();
        assert!((follow(&on, &notes).unwrap() - 1.0).abs() < 1e-9);
        assert!(follow(&late, &notes).unwrap() < 0.0);
        assert_eq!(follow(&[0.0; 16], &notes), Some(0.0), "steady light ignores the notes");
        assert_eq!(follow(&on, &[0.0; 16]), None, "no notes, nothing to follow");
    }

    #[test]
    fn a_dip_is_one_frame_under_half_of_both_neighbours() {
        let times: Vec<f64> = (0..8).map(|i| i as f64 * 50.0).collect();
        let found = frame_dips(&times, &[0.8, 0.8, 0.1, 0.8, 0.8, 0.0, 0.0, 0.8]);
        assert_eq!(found.iter().map(|d| d.time_ms).collect::<Vec<_>>(), [100.0], "two dark frames are a pause: {found:?}");
        assert!(frame_dips(&times, &[0.8, 0.4, 0.8, 0.7, 0.02, 0.0, 0.02, 0.02]).is_empty(), "half is allowed, and near dark has no dips");
    }

    #[test]
    fn gaps_are_boundaries_closer_than_a_frame() {
        assert_eq!(short_gaps(vec![1000.0, 500.0, 503.0, 1000.0, 1000.4, 1080.0], 50.0), [(500.0, 503.0)]);
    }

    #[test]
    fn a_new_colour_adds_light_and_going_dark_does_not() {
        let color = |r, g, b, level| u32::from_le_bytes([r, g, b, level]);
        assert_eq!(rise(color(255, 0, 0, 255), color(0, 255, 0, 255)), 1.0);
        assert_eq!(rise(0, color(255, 0, 0, 255)), 1.0);
        assert_eq!(rise(color(255, 0, 0, 255), 0), 0.0);
    }

    #[test]
    fn steps_read_like_the_onset_table() {
        assert_eq!(text(&[0.5, 0.0, 0.0, 0.25, 0.5, 0.0], 3, 0.5), "9.. 59.");
        assert_eq!(text(&[0.0; 4], 4, 0.0), "....");
    }
}
