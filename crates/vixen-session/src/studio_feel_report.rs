//! render_analyze's feel checks (#87), over the span and in each of its sections: whether the motion flows (how long the
//! picture stands still while lit, and lone jumps to somewhere else), and how much brightness each hit of the caller's
//! marks, such as the kicks, adds. Light by light, so a chase that moves one pixel at a time counts as moving.
use super::{activity::Group, taste, taste::Section, timestamp, Renderer};
use crate::studio_display::cancel;
use serde_json::{json, Value};

/// Frames are sampled this far apart, whatever render_analyze's fps.
const FRAME_MS: f64 = 25.0;
/// Frames fall this far off whole milliseconds, where one effect ends as the next starts and a frame shows both.
const OFF_GRID_MS: f64 = 0.37;
/// The picture stands still while less than this share of its light is elsewhere or in another colour than when the
/// stretch began. Compared with its beginning, not the frame before, so a slow glide isn't a pause.
const STILL: f32 = 0.02;
/// The shortest stretch that is a pause.
const PAUSE_MS: f64 = 120.0;
/// The share of the light that changes place from one frame to the next in a jump.
const JUMP: f32 = 0.25;
/// Frames either side of a jump in which the picture moves less than AROUND a frame: otherwise it is part of a movement.
const LONE_FRAMES: usize = 4;
const AROUND: f32 = 0.05;
/// Brighter by this share of what it was, and by at least this much of full, is a flash and not a jump.
const BRIGHTER_SHARE: f32 = 0.1;
const BRIGHTER_LEAST: f32 = 0.005;
/// A hit's "before" is this long before it, so light a little early still answers it.
const LEAD_MS: f64 = 20.0;
/// How long after a hit the light can answer it, and how often it is looked at until then.
const ANSWER_MS: f64 = 120.0;
const ANSWER_STEP_MS: f64 = 10.0;
/// A hit that adds less than this much of full brightness is weak.
const WEAK: f64 = 0.25;
const MAX_LISTED: usize = 50;
const LOWEST: usize = 10;

/// What render_analyze was asked for.
pub struct Input {
    pub motion: bool,
    /// Sorted times of the hits, with their collections' names.
    pub hits: Option<(Vec<f64>, Vec<String>)>,
    /// The level at which a light is lit.
    pub lit: f32,
}

/// One frame of the lights: each one's level, and its share of the picture's light per colour channel.
#[derive(Clone)]
struct Picture {
    levels: Vec<f32>,
    total: f32,
    shares: Vec<f32>,
}

impl Picture {
    /// `None` when no light reaches `lit`.
    fn of(colors: &[u32], lights: &[usize], lit: f32) -> Option<Self> {
        let levels: Vec<f32> = lights.iter().map(|&i| taste::level(colors[i])).collect();
        if !levels.iter().any(|&l| l > 0.0 && l >= lit) {
            return None;
        }
        let mut shares: Vec<f32> = lights
            .iter()
            .zip(&levels)
            .flat_map(|(&i, level)| {
                let [r, g, b, _] = colors[i].to_le_bytes();
                [r, g, b].map(|v| f32::from(v) / 255.0 * level)
            })
            .collect();
        let light: f32 = shares.iter().sum();
        if light <= 0.0 {
            return None;
        }
        shares.iter_mut().for_each(|v| *v /= light);
        Some(Self { total: levels.iter().sum(), levels, shares })
    }

    fn mean(&self) -> f32 {
        self.total / self.levels.len().max(1) as f32
    }

    /// The share of the light that is at another light, or in another colour, in `other`, whatever the brightness.
    fn differs(&self, other: &Picture) -> f32 {
        self.shares.iter().zip(&other.shares).map(|(a, b)| (a - b).abs()).sum::<f32>() / 2.0
    }

    /// The share of the light that went out here and came on elsewhere in `next`. Lights only going out, or only coming
    /// on, change no place.
    fn traveled(&self, next: &Picture) -> f32 {
        let (mut gone, mut come) = (0.0, 0.0);
        for (a, b) in self.levels.iter().zip(&next.levels) {
            gone += (a - b).max(0.0);
            come += (b - a).max(0.0);
        }
        f32::min(gone, come) / self.total
    }
}

/// How the picture got from the frame before to this one.
#[derive(Clone, Copy, Default)]
struct Step {
    lit: bool,
    /// How much of it changed; 0 when either frame is dark.
    moved: f32,
    /// Most of it changed place without getting brighter.
    jumped: bool,
}

/// The motion of frames given one by one.
#[derive(Default)]
struct Motion {
    steps: Vec<Step>,
    previous: Option<Picture>,
    /// The first picture of the stretch that may be a pause, and its frame.
    still: Option<(usize, Picture)>,
    /// Frames from..to in which the picture stands still.
    pauses: Vec<(usize, usize)>,
}

impl Motion {
    fn frame(&mut self, picture: Option<Picture>) {
        let at = self.steps.len();
        let mut step = Step { lit: picture.is_some(), ..Step::default() };
        if let (Some(before), Some(now)) = (&self.previous, &picture) {
            step.moved = before.differs(now);
            let brighter = now.mean() - before.mean() >= (before.mean() * BRIGHTER_SHARE).max(BRIGHTER_LEAST);
            step.jumped = !brighter && before.traveled(now) >= JUMP;
        }
        self.steps.push(step);
        let stays = matches!((&self.still, &picture), (Some((_, first)), Some(now)) if first.differs(now) < STILL);
        if !stays {
            self.end_still(at);
            self.still = picture.clone().map(|p| (at, p));
        }
        self.previous = picture;
    }

    fn end_still(&mut self, to: usize) {
        if let Some((from, _)) = self.still.take() {
            if (to - from) as f64 * FRAME_MS >= PAUSE_MS {
                self.pauses.push((from, to));
            }
        }
    }

    /// The frames that jump while the picture barely moves around them.
    fn jumps(&self) -> Vec<usize> {
        let calm = |steps: &[Step]| steps.iter().all(|s| s.moved < AROUND);
        (0..self.steps.len())
            .filter(|&f| self.steps[f].jumped)
            .filter(|&f| calm(&self.steps[f.saturating_sub(LONE_FRAMES)..f]) && calm(&self.steps[f + 1..(f + 1 + LONE_FRAMES).min(self.steps.len())]))
            .collect()
    }
}

/// What a hit did to the mean level of the lights.
#[derive(Clone, Copy)]
struct Hit {
    time: f64,
    before: f64,
    gain: f64,
}

fn share(part: usize, whole: usize) -> Value {
    json!((whole > 0).then(|| taste::round(part as f64 / whole as f64, 3)))
}

fn motion_json(renderer: &mut Renderer, span: (f64, f64), scope: &Group, sections: &[Section], lit: f32) -> Result<(Value, Vec<Value>), String> {
    let time = |f: usize| span.0 + f as f64 * FRAME_MS;
    let mut motion = Motion::default();
    let mut colors = Vec::new();
    for f in 0..((span.1 - span.0) / FRAME_MS).ceil() as usize {
        cancel::check()?;
        renderer.colors(time(f) + OFF_GRID_MS, &mut colors);
        motion.frame(Picture::of(&colors, scope.indices(), lit));
    }
    motion.end_still(motion.steps.len());
    let jumps = motion.jumps();
    let mut paused = vec![false; motion.steps.len()];
    motion.pauses.iter().for_each(|&(from, to)| paused[from..to].fill(true));
    let of = |from: f64, to: f64| {
        let inside = |f: usize| time(f) >= from && time(f) < to;
        let lit = (0..paused.len()).filter(|&f| inside(f) && motion.steps[f].lit).count();
        let still = (0..paused.len()).filter(|&f| inside(f) && paused[f]).count();
        json!({
            "litMs": lit as f64 * FRAME_MS,
            "pausedMs": still as f64 * FRAME_MS,
            "paused": share(still, lit),
            "jumps": jumps.iter().filter(|&&f| inside(f)).count(),
        })
    };
    let mut overall = of(span.0, span.1);
    let mut longest = motion.pauses.clone();
    longest.sort_by_key(|(from, to)| (std::cmp::Reverse(to - from), *from));
    overall["longestPauses"] = json!(longest
        .iter()
        .take(LOWEST)
        .map(|&(from, to)| json!({"startMs": time(from).round(), "time": timestamp(time(from)), "durationMs": (to - from) as f64 * FRAME_MS}))
        .collect::<Vec<_>>());
    overall["jumpsAt"] = json!(jumps.iter().take(MAX_LISTED).map(|&f| json!({"timeMs": time(f).round(), "time": timestamp(time(f))})).collect::<Vec<_>>());
    Ok((overall, sections.iter().map(|s| of(s.start_ms, s.end_ms)).collect()))
}

fn hits_json(renderer: &mut Renderer, span: (f64, f64), scope: &Group, sections: &[Section], times: &[f64], names: &[String]) -> Result<(Value, Vec<Value>), String> {
    let mut colors = Vec::new();
    let mut level = |time: f64| {
        renderer.colors(time, &mut colors);
        scope.indices().iter().map(|&i| f64::from(taste::level(colors[i]))).sum::<f64>() / scope.lights().max(1) as f64
    };
    let mut hits = Vec::new();
    for &time in times.iter().filter(|t| **t >= span.0 && **t < span.1) {
        cancel::check()?;
        // Nothing shows before the sequence starts.
        let before = if time < LEAD_MS { 0.0 } else { level(time - LEAD_MS + OFF_GRID_MS) };
        let peak = (0..=(ANSWER_MS / ANSWER_STEP_MS) as usize).map(|k| level(time + k as f64 * ANSWER_STEP_MS + OFF_GRID_MS)).fold(0.0, f64::max);
        hits.push(Hit { time, before, gain: (peak - before).max(0.0) });
    }
    let round = |v: f64| taste::round(v, 3);
    let of = |from: f64, to: f64| {
        let here: Vec<&Hit> = hits.iter().filter(|h| h.time >= from && h.time < to).collect();
        let mean = |v: fn(&Hit) -> f64| (!here.is_empty()).then(|| round(here.iter().map(|h| v(h)).sum::<f64>() / here.len() as f64));
        json!({"count": here.len(), "gain": mean(|h| h.gain), "before": mean(|h| h.before), "weak": here.iter().filter(|h| h.gain < WEAK).count()})
    };
    let mut overall = of(span.0, span.1);
    let mut weakest: Vec<&Hit> = hits.iter().filter(|h| h.gain < WEAK).collect();
    weakest.sort_by(|a, b| a.gain.total_cmp(&b.gain));
    overall["collections"] = json!(names);
    overall["weakest"] = json!(weakest
        .iter()
        .take(LOWEST)
        .map(|h| json!({"timeMs": h.time.round(), "time": timestamp(h.time), "gain": round(h.gain), "before": round(h.before)}))
        .collect::<Vec<_>>());
    Ok((overall, sections.iter().map(|s| of(s.start_ms, s.end_ms)).collect()))
}

/// Adds motion and hits, as asked for, to render_analyze's report `out` and to each of its sections.
pub fn add(renderer: &mut Renderer, span: (f64, f64), scope: &Group, sections: &[Section], input: &Input, out: &mut Value) -> Result<(), String> {
    let mut put = |key: &str, (overall, rows): (Value, Vec<Value>)| {
        out[key] = overall;
        for (section, row) in out["sections"].as_array_mut().into_iter().flatten().zip(rows) {
            section[key] = row;
        }
    };
    if input.motion {
        put("motion", motion_json(renderer, span, scope, sections, input.lit)?);
    }
    if let Some((times, names)) = &input.hits {
        put("hits", hits_json(renderer, span, scope, sections, times, names)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIGHTS: usize = 100;

    /// Red light at `level` on `on`, of 100 lights.
    fn picture(on: std::ops::Range<usize>, level: u8) -> Option<Picture> {
        let colors: Vec<u32> = (0..LIGHTS).map(|i| if on.contains(&i) { u32::from_le_bytes([255, 0, 0, level]) } else { 0 }).collect();
        Picture::of(&colors, &(0..LIGHTS).collect::<Vec<_>>(), 0.1)
    }

    fn play(frames: impl IntoIterator<Item = Option<Picture>>) -> Motion {
        let mut motion = Motion::default();
        frames.into_iter().for_each(|p| motion.frame(p));
        motion.end_still(motion.steps.len());
        motion
    }

    #[test]
    fn jump_and_wait_is_paused_and_every_jump_is_found() {
        // Ten lights that jump twenty along every 250 ms.
        let motion = play((0..40).map(|f| picture(f / 10 * 20..f / 10 * 20 + 10, 255)));
        assert_eq!(motion.pauses, [(0, 10), (10, 20), (20, 30), (30, 40)]);
        assert_eq!(motion.jumps(), [10, 20, 30]);
    }

    #[test]
    fn a_glide_flows_however_slow() {
        // Forty lights moving one along every frame, or every 50, 75 or 100 ms.
        for every in 1..=4 {
            let motion = play((0..40).map(|f| picture(f / every..f / every + 40, 255)));
            assert!(motion.pauses.is_empty() && motion.jumps().is_empty(), "{every}: {:?}", motion.pauses);
        }
        // All of them, one brighter spot crossing: under 2% from frame to frame, and still no pause.
        let spot = |f: usize| {
            let colors: Vec<u32> = (0..LIGHTS).map(|i| u32::from_le_bytes([255, 0, 0, if (f..f + 10).contains(&i) { 255 } else { 128 }])).collect();
            Picture::of(&colors, &(0..LIGHTS).collect::<Vec<_>>(), 0.1)
        };
        assert!(spot(0).unwrap().differs(&spot(1).unwrap()) < STILL);
        assert!(play((0..40).map(spot)).pauses.is_empty());
    }

    #[test]
    fn a_chase_of_quick_steps_is_one_movement() {
        let motion = play((0..40).map(|f| picture(f / 2 * 5..f / 2 * 5 + 5, 255)));
        assert!(motion.pauses.is_empty() && motion.jumps().is_empty(), "{:?} {:?}", motion.pauses, motion.jumps());
    }

    #[test]
    fn brightness_alone_is_no_movement_and_dark_is_no_pause() {
        let motion = play((0..20).map(|f| picture(0..50, 255 - f * 10)).chain((0..20).map(|_| None)));
        assert_eq!(motion.pauses, [(0, 20)], "a fade in place stands still, the dark after it isn't lit");
        assert_eq!(motion.steps.iter().filter(|s| s.lit).count(), 20);
        assert!(play((0..5).map(|_| picture(0..50, 255)).chain([None])).pauses.len() == 1, "125 ms is a pause");
        assert!(play((0..4).map(|_| picture(0..50, 255)).chain([None])).pauses.is_empty(), "100 ms isn't");
    }

    #[test]
    fn a_flash_elsewhere_and_lights_going_out_are_no_jumps() {
        let two = |a: (std::ops::Range<usize>, u8), b: (std::ops::Range<usize>, u8)| {
            play((0..10).map(|_| picture(a.0.clone(), a.1)).chain((0..10).map(|_| picture(b.0.clone(), b.1)))).jumps()
        };
        assert_eq!(two((0..50, 200), (50..100, 200)), [10]);
        assert!(two((0..50, 100), (50..100, 255)).is_empty(), "a flash");
        assert!(two((0..100, 255), (0..50, 255)).is_empty(), "half goes out");
        assert!(two((0..50, 255), (0..100, 255)).is_empty(), "the other half comes on");
    }
}
