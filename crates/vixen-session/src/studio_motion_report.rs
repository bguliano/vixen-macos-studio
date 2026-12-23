//! render_analyze's motion checks (#85), part of its bar report: whether the light moves with the notes or only gets
//! brighter, whole-prop flashes in any second, and whether a viewer can follow it (bars like earlier ones, leaps, how
//! many looks). All of it comes from pictures of the prop: its light by place and colour, from the schedule's colours.
use super::{activity::Group, bar_report::SongBar, taste, timestamp, Renderer};
use crate::studio_display::cancel;
use serde_json::{json, Value};
use std::rc::Rc;

/// Frames are sampled this far apart, whatever render_analyze's fps, so a strobe isn't mistaken for steady light.
const FRAME_MS: f64 = 25.0;
/// Frames fall this far off whole milliseconds: at the instant one effect ends and the next starts, a frame shows both,
/// which would read as a flash.
const OFF_GRID_MS: f64 = 0.37;
/// A note's "before" is the last frame at least this long before it, so light a little early still answers it.
const LEAD_MS: f64 = 20.0;
/// How long after a note the light can answer it.
const ANSWER_MS: f64 = 160.0;
/// The share of the light that must be at another place or in another colour for the picture to have moved.
const MOVED: f32 = 0.25;
/// Brighter by this share of what it was, and by at least this much of full, is a pump.
const PUMP_SHARE: f32 = 0.1;
const PUMP_LEAST: f32 = 0.005;
/// A note at least this strong that gets no answer is listed.
const STRONG: f64 = 0.6;
/// A flash is the mean level falling and rising again by this much of full.
const FLASH: f32 = 0.2;
/// A leap: the middle of the light this far away, as a share of the prop, within LEAP_FRAMES.
const LEAP: f32 = 1.0 / 3.0;
const LEAP_FRAMES: usize = 3;
/// Bars at least this alike show the same thing.
const ALIKE: f32 = 0.7;
/// Moments compared per bar.
const MOMENTS: usize = 16;
const ROWS: usize = 12;
const COLUMNS: usize = 8;
const CELLS: usize = ROWS * COLUMNS * 3;
const MAX_LISTED: usize = 100;

pub struct Thresholds {
    /// The weakest note that counts, 0 to 1.
    pub note_min: f64,
    pub max_flashes: usize,
    /// The level at which a light is lit.
    pub lit: f32,
}

/// Where the prop's light is and in which colours, as shares that add up to 1, so brightness doesn't matter.
#[derive(Clone)]
struct Picture {
    cells: Vec<f32>,
    /// The middle of the light, 0 to 1 across and down the prop.
    middle: [f32; 2],
}

impl Picture {
    /// The share of the light that is elsewhere, or in another colour, in `other`; `flip` turns `other` upside down.
    fn differs(&self, other: &Picture, flip: bool) -> f32 {
        let row = COLUMNS * 3;
        let mut sum = 0.0;
        for r in 0..ROWS {
            let o = if flip { ROWS - 1 - r } else { r };
            sum += self.cells[r * row..(r + 1) * row].iter().zip(&other.cells[o * row..(o + 1) * row]).map(|(a, b)| (a - b).abs()).sum::<f32>();
        }
        sum / 2.0
    }
}

/// The scope's lights with their place on it.
struct Lens {
    /// Light, cell (row and column) and place, 0 to 1.
    lights: Vec<(usize, usize, [f32; 2])>,
    lit: f32,
}

impl Lens {
    fn new(points: &[(usize, f32, f32)], lit: f32) -> Self {
        let bounds = |v: fn(&(usize, f32, f32)) -> f32| points.iter().map(v).fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
        let (x, y) = (bounds(|p| p.1), bounds(|p| p.2));
        let share = |v: f32, (lo, hi): (f32, f32)| if hi - lo > 1e-3 { (v - lo) / (hi - lo) } else { 0.5 };
        let cell = |v: f32, n: usize| ((v * n as f32) as usize).min(n - 1);
        let lights = points
            .iter()
            .map(|&(i, px, py)| {
                let at = [share(px, x), share(py, y)];
                (i, cell(at[1], ROWS) * COLUMNS + cell(at[0], COLUMNS), at)
            })
            .collect();
        Self { lights, lit }
    }

    /// The mean level, and the picture unless no light is lit.
    fn look(&self, colors: &[u32]) -> (f32, Option<Picture>) {
        let (mut cells, mut middle) = (vec![0.0f32; CELLS], [0.0f32; 2]);
        let (mut total, mut levels, mut brightest) = (0.0f32, 0.0f32, 0.0f32);
        for &(i, cell, at) in &self.lights {
            let level = taste::level(colors[i]);
            if level <= 0.0 {
                continue;
            }
            levels += level;
            brightest = brightest.max(level);
            let [r, g, b, _] = colors[i].to_le_bytes();
            for (channel, v) in [r, g, b].into_iter().enumerate() {
                let light = f32::from(v) / 255.0 * level;
                cells[cell * 3 + channel] += light;
                total += light;
            }
            middle = [middle[0] + at[0] * level, middle[1] + at[1] * level];
        }
        let mean = levels / self.lights.len().max(1) as f32;
        if brightest < self.lit || total <= 0.0 {
            return (mean, None);
        }
        cells.iter_mut().for_each(|v| *v /= total);
        (mean, Some(Picture { cells, middle: middle.map(|v| v / levels) }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    Nothing,
    Pumped,
    Moved,
}

/// A note waiting for its answer.
struct Waiting {
    note: usize,
    before: Option<Rc<Picture>>,
    level: f32,
}

/// What each note got, from frames given one by one.
struct Answers<'a> {
    /// Sorted note times.
    notes: &'a [f64],
    next: usize,
    waiting: Vec<Waiting>,
    /// The last picture shown (a pattern that goes dark and comes back the same has only pumped) and the last level.
    shown: Option<Rc<Picture>>,
    level: f32,
    found: Vec<Answer>,
}

impl<'a> Answers<'a> {
    fn new(notes: &'a [f64]) -> Self {
        Self { notes, next: 0, waiting: Vec::new(), shown: None, level: 0.0, found: vec![Answer::Nothing; notes.len()] }
    }

    fn frame(&mut self, time: f64, level: f32, picture: Option<Rc<Picture>>) {
        while self.notes.get(self.next).is_some_and(|n| time > n - LEAD_MS) {
            self.waiting.push(Waiting { note: self.next, before: self.shown.clone(), level: self.level });
            self.next += 1;
        }
        let notes = self.notes;
        self.waiting.retain(|w| time <= notes[w.note] + ANSWER_MS);
        if let Some(now) = &picture {
            for w in &self.waiting {
                let answer = if w.before.as_ref().is_none_or(|b| b.differs(now, false) >= MOVED) {
                    Answer::Moved
                } else if level - w.level >= (w.level * PUMP_SHARE).max(PUMP_LEAST) {
                    Answer::Pumped
                } else {
                    continue;
                };
                if self.found[w.note] != Answer::Moved {
                    self.found[w.note] = answer;
                }
            }
            self.shown = picture;
        }
        self.level = level;
    }
}

/// When the level has fallen and risen again by FLASH or more, from levels given one by one.
#[derive(Default)]
struct Flashes {
    fell: bool,
    /// The highest level since the last flash, or the lowest since it fell.
    turn: f32,
    times: Vec<f64>,
}

impl Flashes {
    fn frame(&mut self, time: f64, level: f32) {
        // Levels are sums of 255ths: a fall of exactly a fifth counts.
        const EDGE: f32 = FLASH - 1e-4;
        if self.fell {
            self.turn = self.turn.min(level);
            if level - self.turn >= EDGE {
                self.times.push(time);
                (self.fell, self.turn) = (false, level);
            }
        } else {
            self.turn = self.turn.max(level);
            if self.turn - level >= EDGE {
                (self.fell, self.turn) = (true, level);
            }
        }
    }
}

/// When the middle of the light jumped, from the middles given one by one (`None` while dark).
#[derive(Default)]
struct Leaps {
    recent: Vec<Option<[f32; 2]>>,
    times: Vec<f64>,
}

impl Leaps {
    fn frame(&mut self, time: f64, middle: Option<[f32; 2]>) {
        if let Some(now) = middle {
            if self.recent.iter().flatten().any(|was| (0..2).any(|i| (now[i] - was[i]).abs() > LEAP)) {
                self.times.push(time);
                // One jump is one leap, however many frames can still see where it came from.
                self.recent.clear();
            }
        }
        self.recent.push(middle);
        if self.recent.len() > LEAP_FRAMES {
            self.recent.remove(0);
        }
    }
}

/// How alike two bars look, 0 to 1, moment by moment; moments dark in both say nothing.
fn alike(a: &[Option<Picture>], b: &[Option<Picture>], flip: bool) -> f32 {
    let (mut sum, mut count) = (0.0, 0);
    for pair in a.iter().zip(b) {
        match pair {
            (None, None) => continue,
            (Some(a), Some(b)) => sum += 1.0 - a.differs(b, flip),
            _ => {}
        }
        count += 1;
    }
    if count == 0 { 1.0 } else { sum / count as f32 }
}

/// An earlier bar this one looks like.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Like {
    bar: usize,
    similarity: f32,
    mirrored: bool,
}

/// For each bar, the earlier bar it looks most like, and which look it shows (from 0, in order of appearance): the first
/// look whose first bar it is ALIKE to, or a new one.
fn looks(bars: &[Vec<Option<Picture>>]) -> Result<(Vec<Option<Like>>, Vec<usize>), String> {
    let (mut likes, mut shown, mut firsts) = (Vec::new(), Vec::new(), Vec::<usize>::new());
    for (i, bar) in bars.iter().enumerate() {
        cancel::check()?;
        let earlier: Vec<Like> = bars[..i]
            .iter()
            .enumerate()
            .map(|(j, other)| {
                let (same, flipped) = (alike(bar, other, false), alike(bar, other, true));
                Like { bar: j, similarity: same.max(flipped), mirrored: flipped > same + 1e-4 }
            })
            .collect();
        let look = firsts.iter().position(|&f| earlier[f].similarity >= ALIKE).unwrap_or_else(|| {
            firsts.push(i);
            firsts.len() - 1
        });
        shown.push(look);
        likes.push(earlier.into_iter().reduce(|best, l| if l.similarity > best.similarity { l } else { best }));
    }
    Ok((likes, shown))
}

/// What the checks add to the bar report: its own fields, and those of each bar.
pub struct Motion {
    pub overall: Vec<(&'static str, Value)>,
    pub bars: Vec<Vec<(&'static str, Value)>>,
    /// Whether each bar lies in a stretch with too many flashes in a second.
    pub flashing: Vec<bool>,
}

/// Checks `scope` from `start_ms` to `end_ms`, and all of every bar.
pub fn measure(renderer: &mut Renderer, start_ms: f64, end_ms: f64, scope: &Group, bars: &[SongBar], input: &Thresholds) -> Result<Motion, String> {
    let points: Vec<(usize, f32, f32)> = scope.indices().iter().map(|&i| (i, renderer.lights[i].x, renderer.lights[i].y)).collect();
    let lens = Lens::new(&points, input.lit);
    // Every note that counts: its time, bar, step (from 0, as the other tools count) and strength.
    let mut notes: Vec<(f64, usize, usize, f64)> = Vec::new();
    for (b, bar) in bars.iter().enumerate() {
        let step = bar.length / bar.notes.len().max(1) as f64;
        notes.extend(bar.notes.iter().enumerate().filter(|(_, v)| **v > 0.0 && **v >= input.note_min).map(|(k, v)| (bar.start + step * k as f64, b, k, *v)));
    }
    notes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let note_times: Vec<f64> = notes.iter().map(|n| n.0).collect();

    let from = bars.first().map_or(start_ms, |b| start_ms.min(b.start - 2.0 * FRAME_MS)).max(0.0);
    let to = bars.last().map_or(end_ms, |b| end_ms.max(b.start + b.length));
    let (mut answers, mut flashes, mut leaps) = (Answers::new(&note_times), Flashes::default(), Leaps::default());
    let mut colors = Vec::new();
    for f in 0..=((to - from) / FRAME_MS).ceil() as usize {
        cancel::check()?;
        let time = from + f as f64 * FRAME_MS + OFF_GRID_MS;
        renderer.colors(time, &mut colors);
        let (level, picture) = lens.look(&colors);
        flashes.frame(time, level);
        leaps.frame(time, picture.as_ref().map(|p| p.middle));
        answers.frame(time, level, picture.map(Rc::new));
    }
    let found = answers.found;

    // The same moments of every bar, so a repeated bar gives the same pictures; not on its 32nds, where effects meet.
    let mut pictures = Vec::with_capacity(bars.len());
    for bar in bars {
        cancel::check()?;
        pictures.push(
            (0..MOMENTS)
                .map(|k| {
                    renderer.colors((bar.start + bar.length * (k as f64 + 0.45) / MOMENTS as f64).max(0.0), &mut colors);
                    lens.look(&colors).1
                })
                .collect::<Vec<_>>(),
        );
    }
    let (likes, shown) = looks(&pictures)?;

    let round = taste::round;
    let inside = |bar: &SongBar, t: f64| t >= bar.start && t < bar.start + bar.length;
    let known = |like: &Option<Like>| like.is_some_and(|l| l.similarity >= ALIKE);
    let over = taste::bursts(&flashes.times, input.max_flashes as f64, 1000.0);
    let crossed = |bar: &SongBar, burst: &taste::Burst| burst.start_ms < bar.start + bar.length && burst.end_ms >= bar.start;
    let peak = (0..flashes.times.len()).map(|i| (flashes.times[i..].iter().take_while(|t| **t < flashes.times[i] + 1000.0).count(), i)).max_by_key(|(n, i)| (*n, std::cmp::Reverse(*i)));
    let count = |answer: Answer| found.iter().filter(|f| **f == answer).count();
    let share = |answer: Answer| (!found.is_empty()).then(|| round(count(answer) as f64 / found.len() as f64, 2));
    let new_bars: Vec<Value> = (0..bars.len())
        .filter(|&i| !known(&likes[i]))
        .map(|i| json!({"bar": bars[i].number, "section": bars[i].section, "sectionStart": i == 0 || bars[i].section != bars[i - 1].section}))
        .collect();
    let rows = bars
        .iter()
        .enumerate()
        .map(|(b, bar)| {
            let here = |answer: Answer| notes.iter().zip(&found).filter(|(n, f)| n.1 == b && **f == answer).count();
            let unanswered: Vec<usize> = notes.iter().zip(&found).filter(|(n, f)| n.1 == b && n.3 >= STRONG && **f == Answer::Nothing).map(|(n, _)| n.2).collect();
            vec![
                ("answers", json!({"moved": here(Answer::Moved), "pumped": here(Answer::Pumped), "nothing": here(Answer::Nothing)})),
                ("unanswered", json!(unanswered)),
                ("flashes", json!(flashes.times.iter().filter(|t| inside(bar, **t)).count())),
                ("leaps", json!(leaps.times.iter().filter(|t| inside(bar, **t)).count())),
                ("look", json!(shown[b] + 1)),
                ("known", json!(known(&likes[b]))),
                ("like", json!(likes[b].map(|l| json!({"bar": bars[l.bar].number, "similarity": round(f64::from(l.similarity), 2), "mirrored": l.mirrored})))),
            ]
        })
        .collect();
    let leapt = leaps.times.iter().filter(|t| bars.iter().any(|b| inside(b, **t))).count();
    let bar_count = bars.len().max(1) as f64;
    Ok(Motion {
        overall: vec![
            ("answers", json!({"notes": found.len(), "moved": share(Answer::Moved), "pumped": share(Answer::Pumped), "nothing": share(Answer::Nothing)})),
            ("flashes", json!({
                "total": flashes.times.len(),
                "peakPerSec": peak.map_or(0, |p| p.0),
                "peakAtMs": peak.map(|p| round(flashes.times[p.1], 0)),
                "over": over.iter().take(MAX_LISTED).map(|o| json!({
                    "startMs": round(o.start_ms, 0),
                    "endMs": round(o.end_ms, 0),
                    "time": timestamp(o.start_ms),
                    "peakPerSec": round(o.peak_per_sec, 0),
                    "bars": bars.iter().filter(|b| crossed(b, o)).map(|b| b.number).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            })),
            ("flow", json!({
                "known": round(likes.iter().filter(|l| known(l)).count() as f64 / bar_count, 2),
                "leapsPerBar": round(leapt as f64 / bar_count, 2),
                "looks": shown.iter().max().map_or(0, |m| m + 1),
                "newBars": new_bars,
            })),
        ],
        flashing: bars.iter().map(|b| over.iter().any(|o| crossed(b, o))).collect(),
        bars: rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A column of 12 lights, each its own row.
    fn lens() -> Lens {
        Lens::new(&(0..12).map(|i| (i, 0.0, i as f32)).collect::<Vec<_>>(), 0.1)
    }

    /// Red light at `level` on `rows`.
    fn frame(rows: std::ops::Range<usize>, level: u8) -> Vec<u32> {
        (0..12).map(|i| if rows.contains(&i) { u32::from_le_bytes([255, 0, 0, level]) } else { 0 }).collect()
    }

    /// What one note at 200 ms gets when `before` shows until then and `after` from then on.
    fn answer(before: &[u32], after: &[u32]) -> Answer {
        let (lens, notes) = (lens(), [200.0]);
        let mut answers = Answers::new(&notes);
        for f in 0..20 {
            let time = f as f64 * FRAME_MS;
            let (level, picture) = lens.look(if time < 200.0 { before } else { after });
            answers.frame(time, level, picture.map(Rc::new));
        }
        answers.found[0]
    }

    #[test]
    fn brighter_in_place_is_a_pump_and_elsewhere_is_a_move() {
        assert_eq!(answer(&frame(0..6, 100), &frame(0..6, 255)), Answer::Pumped);
        assert_eq!(answer(&frame(0..6, 255), &frame(6..12, 255)), Answer::Moved);
        assert_eq!(answer(&frame(0..6, 255), &frame(6..12, 60)), Answer::Moved, "whatever the brightness");
        assert_eq!(answer(&frame(0..6, 200), &frame(0..6, 200)), Answer::Nothing);
        assert_eq!(answer(&frame(0..6, 200), &frame(0..6, 90)), Answer::Nothing, "only dimmer");
        let green: Vec<u32> = frame(0..6, 255).iter().map(|c| if *c == 0 { 0 } else { u32::from_le_bytes([0, 255, 0, 255]) }).collect();
        assert_eq!(answer(&frame(0..6, 255), &green), Answer::Moved, "another colour");
    }

    #[test]
    fn a_pattern_that_blinks_off_and_on_only_pumps() {
        let (lens, notes) = (lens(), [500.0, 1000.0]);
        let mut answers = Answers::new(&notes);
        for f in 0..60 {
            let time = f as f64 * FRAME_MS;
            let on = (500.0..600.0).contains(&time) || (1000.0..1100.0).contains(&time);
            let (level, picture) = lens.look(&if on { frame(0..12, 255) } else { frame(0..0, 0) });
            answers.frame(time, level, picture.map(Rc::new));
        }
        assert_eq!(answers.found, [Answer::Moved, Answer::Pumped], "the first light is new, the second is the same again");
    }

    #[test]
    fn a_flash_falls_and_rises_by_a_fifth() {
        let count = |levels: &[f32]| {
            let mut flashes = Flashes::default();
            levels.iter().enumerate().for_each(|(i, v)| flashes.frame(i as f64 * FRAME_MS, *v));
            flashes.times.len()
        };
        assert_eq!(count(&[0.0, 1.0, 1.0]), 0, "coming on is no flash");
        assert_eq!(count(&[1.0, 0.0, 1.0, 0.0, 1.0]), 2);
        assert_eq!(count(&[1.0, 0.9, 0.8, 0.7, 0.8, 0.9]), 1, "slowly counts too");
        assert_eq!(count(&[1.0, 0.85, 1.0, 0.85, 1.0]), 0, "a flicker under a fifth doesn't");
    }

    #[test]
    fn a_leap_is_far_and_sudden() {
        let count = |rows: &[f32]| {
            let mut leaps = Leaps::default();
            rows.iter().enumerate().for_each(|(i, y)| leaps.frame(i as f64 * FRAME_MS, (*y >= 0.0).then_some([0.5, *y])));
            leaps.times.len()
        };
        assert_eq!(count(&[0.1, 0.1, 0.9, 0.9, 0.9, 0.9]), 1, "one jump counts once");
        assert_eq!(count(&(0..20).map(|i| i as f32 * 0.05).collect::<Vec<_>>()), 0, "a glide isn't one");
        assert_eq!(count(&[0.1, -1.0, -1.0, -1.0, -1.0, 0.9]), 0, "nor is coming back elsewhere after a pause");
    }

    #[test]
    fn bars_are_known_when_they_repeat_or_mirror_an_earlier_one() {
        let lens = lens();
        let climb: Vec<_> = (0..12).map(|i| lens.look(&frame(i..i + 1, 255)).1).collect();
        let dim: Vec<_> = (0..12).map(|i| lens.look(&frame(i..i + 1, 80)).1).collect();
        let fall: Vec<_> = (0..12).map(|i| lens.look(&frame(11 - i..12 - i, 255)).1).collect();
        let still: Vec<_> = (0..12).map(|_| lens.look(&frame(0..12, 255)).1).collect();
        let (likes, shown) = looks(&[climb, dim, fall, still]).unwrap();
        assert_eq!(likes[0], None);
        assert_eq!(likes[1].map(|l| (l.bar, l.mirrored)), Some((0, false)));
        assert!(likes[1].unwrap().similarity > 0.99 && likes[2].unwrap().similarity > 0.99);
        assert!(likes[2].unwrap().mirrored);
        assert!(likes[3].unwrap().similarity < ALIKE);
        assert_eq!(shown, [0, 0, 0, 1]);
    }
}
