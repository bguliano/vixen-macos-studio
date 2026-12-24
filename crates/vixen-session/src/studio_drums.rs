//! The drum kit in music_rhythm (#91): which of the hits are kicks and snares, as times and one pattern per bar.
//!
//! The spectrum is split into what sustains and what doesn't: each row's median over MEDIAN_MS is its sustained part (a
//! bass line, held or galloping, a pad, a voice), and what stands above it is percussive. A kick is a percussive burst
//! under 150 Hz; a snare one that has body (400-1000 Hz), crack and noise at once, which a hi-hat or a consonant hasn't.
use super::{
    onsets::{self, Onset},
    rhythm::{round, Bar},
};
use crate::studio_display::cancel::stopped;
use serde_json::{json, Value};
use vixen_analysis::fft::FftReal;

/// Longer than a drum hit, shorter than two notes of a riff: a sound there for half of it counts as sustained.
const MEDIAN_MS: f64 = 330.0;
/// Hz: the kick's body, then the snare's body, crack and noise.
const BANDS: [[f64; 2]; 4] = [[35.0, 150.0], [400.0, 1000.0], [1000.0, 2500.0], [2500.0, 8000.0]];
/// Rows above this frequency are groups of GROUP bins (noise needs no pitch resolution).
const FINE_HZ: f64 = 1000.0;
const GROUP: usize = 4;
/// A hit belongs to a step when it is this near, or 0.45 of a step when steps are short.
const STEP_MS: f64 = 45.0;
/// An onset this far from its step may be another sound's.
const FAR_MS: f64 = 25.0;
/// A hit is at least this strong against the song's strong ones (amplitude).
const KICK: f64 = 0.4;
/// A snare on beats 2 and 4, and anywhere else.
const BACKBEAT: f64 = 0.35;
const SNARE: f64 = 0.6;
/// A step the bars around it hit counts from this share of the threshold.
const FILL: f64 = 0.7;
/// The percussive share of the power a hit needs: of the kick's band, and of the snare's three on average. Kicks over a
/// loud bass sit at 0.4-0.65, bass notes under 0.25; live snares in a full mix average 0.3 and up.
const KICK_SHARE: f64 = 0.3;
const SNARE_SHARE: f64 = 0.3;
/// A snare's body against its noise (amplitude): a hi-hat has next to none. And its noise against its body, which a
/// struck chord has none of.
const BODY: f64 = 0.12;
const NOISE: f64 = 0.08;
/// Bars either side that vote on a step, by default.
pub(super) const REPEAT_BARS: usize = 2;

/// The percussive amplitude and share of each of BANDS, per frame.
struct Percussive {
    hop_ms: f64,
    first_ms: f64,
    level: [Vec<f64>; 4],
    share: [Vec<f64>; 4],
}

impl Percussive {
    fn new(samples: &[f32], sample_rate: u32) -> Option<Percussive> {
        let sr = f64::from(sample_rate);
        let n = ((sr * 0.0464).round() as usize).max(64).next_power_of_two();
        let hop = n / 4;
        if samples.len() < n {
            return None;
        }
        let mut fft = FftReal::new(n)?;
        let window: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()).collect();
        let hz = sr / n as f64;
        // Rows: the bins of every band, one by one or in groups. (band, first bin, one past the last)
        let mut rows: Vec<(usize, usize, usize)> = Vec::new();
        for (band, [low, high]) in BANDS.iter().enumerate() {
            let (mut k, end) = (((low / hz).ceil() as usize).max(1), ((high / hz).ceil() as usize).min(n / 2));
            let step = if *low >= FINE_HZ { GROUP } else { 1 };
            while k < end {
                rows.push((band, k, (k + step).min(end)));
                k += step;
            }
        }
        let frames = (samples.len() - n) / hop + 1;
        let mut magnitude = vec![vec![0.0f32; frames]; rows.len()];
        let (mut input, mut re, mut im) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
        for frame in 0..frames {
            if stopped() {
                return None;
            }
            for (i, x) in input.iter_mut().enumerate() {
                *x = f64::from(samples[frame * hop + i]) * window[i];
            }
            fft.forward(&input, &mut re, &mut im);
            for (row, (_, a, b)) in magnitude.iter_mut().zip(&rows) {
                row[frame] = (*a..*b).map(|k| re[k] * re[k] + im[k] * im[k]).sum::<f64>().sqrt() as f32;
            }
        }
        let hop_ms = hop as f64 * 1000.0 / sr;
        let half = (MEDIAN_MS / hop_ms / 2.0).round() as usize;
        let mut level = std::array::from_fn(|_| vec![0.0f64; frames]);
        let mut total: [Vec<f64>; 4] = std::array::from_fn(|_| vec![0.0f64; frames]);
        let mut scratch = Vec::with_capacity(2 * half + 1);
        for (row, (band, _, _)) in magnitude.iter().zip(&rows) {
            if stopped() {
                return None;
            }
            for t in 0..frames {
                scratch.clear();
                scratch.extend_from_slice(&row[t.saturating_sub(half)..(t + half + 1).min(frames)]);
                let middle = scratch.len() / 2;
                let sustained = *scratch.select_nth_unstable_by(middle, f32::total_cmp).1;
                level[*band][t] += f64::from((row[t] - sustained).max(0.0)).powi(2);
                total[*band][t] += f64::from(row[t]).powi(2);
            }
        }
        let share = std::array::from_fn(|b| level[b].iter().zip(&total[b]).map(|(p, t)| if *t > 0.0 { p / t } else { 0.0 }).collect());
        level.iter_mut().flatten().for_each(|v| *v = v.sqrt());
        Some(Percussive { hop_ms, first_ms: n as f64 * 500.0 / sr, level, share })
    }

    fn frames(&self, from: f64, to: f64) -> std::ops::Range<usize> {
        let index = |t: f64| ((t - self.first_ms) / self.hop_ms).round().max(0.0) as usize;
        let len = self.level[0].len();
        index(from).min(len)..(index(to) + 1).min(len)
    }

    /// How far a band's percussive level rises at `time`, and its percussive share at the top.
    fn rise(&self, band: usize, time: f64) -> (f64, f64) {
        let level = &self.level[band];
        let Some(top) = self.frames(time - 10.0, time + 40.0).max_by(|a, b| level[*a].total_cmp(&level[*b])) else { return (0.0, 0.0) };
        let before = self.frames(time - 75.0, time - 25.0).map(|i| level[i]).fold(f64::INFINITY, f64::min);
        ((level[top] - if before.is_finite() { before } else { 0.0 }).max(0.0), self.share[band][top])
    }

    fn kick(&self, time: f64) -> f64 {
        let (rise, share) = self.rise(0, time);
        if share >= KICK_SHARE { rise } else { 0.0 }
    }

    /// The geometric mean of body, crack and noise, so all three have to be there.
    fn snare(&self, time: f64) -> f64 {
        let [body, crack, noise] = [1, 2, 3].map(|band| self.rise(band, time));
        if body.0 < BODY * noise.0 || noise.0 < NOISE * body.0 || (body.1 + crack.1 + noise.1) / 3.0 < SNARE_SHARE {
            return 0.0;
        }
        (body.0 * crack.0 * noise.0).cbrt()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Hit {
    pub time_ms: f64,
    /// 0-based bar and step.
    pub bar: usize,
    pub step: usize,
    /// Only the bars around it made this a hit.
    pub filled: bool,
}

pub(super) struct Drums {
    pub kicks: Vec<Hit>,
    pub snares: Vec<Hit>,
}

/// One drum's level on every step, relative to the song's strong hits, with the time it was measured at.
type Steps = Vec<Vec<(f64, f64)>>;

/// Kicks and snares on the bars' steps (`slots` per bar, `lag` = how much later than the beats the onsets sit).
/// `repeat` bars either side vote on a step just under the threshold; 0 turns that off.
pub(super) fn find(samples: &[f32], sample_rate: u32, bars: &[Bar], slots: &[usize], lag: f64, detected: &[Onset], repeat: usize) -> Drums {
    let none = Drums { kicks: Vec::new(), snares: Vec::new() };
    let Some(percussive) = Percussive::new(samples, sample_rate) else { return none };
    let low: Vec<f64> = detected.iter().filter(|o| o.band == 0).map(|o| o.time_ms).collect();
    let mut kick_times = onsets::attack_times(samples, sample_rate, &low);
    kick_times.sort_by(f64::total_cmp);
    let snare_times: Vec<f64> = detected.iter().filter(|o| o.band > 0).map(|o| o.time_ms).collect();
    let kick = steps(bars, slots, lag, &kick_times, |t| percussive.kick(t));
    let snare = steps(bars, slots, lag, &snare_times, |t| percussive.snare(t));
    let backbeat = |bar: usize, step: usize| {
        let beats = slots[bar] / super::subdivision::group(slots[bar], bars[bar].beats.len());
        beats == 4 && (step == slots[bar] / 4 || step == slots[bar] * 3 / 4)
    };
    Drums {
        kicks: pick(&kick, slots, repeat, |_, _| KICK),
        snares: pick(&snare, slots, repeat, |bar, step| if backbeat(bar, step) { BACKBEAT } else { SNARE }),
    }
}

/// The best `score` among the times near each step (or the step itself, when no onset there is as strong), over the song's strong hits.
fn steps(bars: &[Bar], slots: &[usize], lag: f64, times: &[f64], score: impl Fn(f64) -> f64) -> Steps {
    let mut out: Steps = bars
        .iter()
        .zip(slots)
        .map(|(bar, slots)| {
            let step = bar.length / *slots as f64;
            let near = STEP_MS.min(0.45 * step);
            (0..*slots)
                .map(|k| {
                    let at = bar.start + step * k as f64 + lag;
                    let from = times.partition_point(|t| *t < at - near);
                    let scored: Vec<(f64, f64)> = times[from..].iter().take_while(|t| **t <= at + near).map(|t| (score(*t), *t)).collect();
                    // The step itself counts too: the only onset near it may be a bass note's, beside a kick that has none.
                    let here = score(at);
                    let best = scored.iter().map(|s| s.0).fold(here, f64::max);
                    // Of the onsets about as strong, the nearest: a bass note just before or after a kick sees the kick
                    // too. When only a far one does, the step's own time is the better guess.
                    let strong = scored.into_iter().filter(|s| s.0 >= 0.8 * best);
                    let nearest = strong.min_by(|a, b| (a.1 - at).abs().total_cmp(&(b.1 - at).abs()));
                    nearest.filter(|s| (s.1 - at).abs() <= FAR_MS || here < 0.8 * best).unwrap_or((here, at))
                })
                .collect()
        })
        .collect();
    let mut levels: Vec<f64> = out.iter().flatten().map(|s| s.0).filter(|v| *v > 0.0).collect();
    levels.sort_by(f64::total_cmp);
    let strong = levels.get(levels.len() * 98 / 100).copied().unwrap_or(1.0);
    out.iter_mut().flatten().for_each(|s| s.0 /= strong);
    out
}

fn pick(levels: &Steps, slots: &[usize], repeat: usize, threshold: impl Fn(usize, usize) -> f64) -> Vec<Hit> {
    let sure: Vec<Vec<bool>> = levels.iter().enumerate().map(|(b, bar)| bar.iter().enumerate().map(|(k, s)| s.0 >= threshold(b, k)).collect()).collect();
    let mut hits = Vec::new();
    for (b, bar) in levels.iter().enumerate() {
        // Bars with this drum in them, on the same steps; a break has no vote and gets nothing filled in.
        let voters: Vec<usize> = (b.saturating_sub(repeat)..(b + repeat + 1).min(levels.len())).filter(|j| *j != b && slots[*j] == slots[b] && sure[*j].contains(&true)).collect();
        let plays = sure[b].contains(&true);
        for (k, (level, time_ms)) in bar.iter().enumerate() {
            let agreed = plays && voters.len() >= 2 && 2 * voters.iter().filter(|j| sure[**j][k]).count() >= voters.len();
            if sure[b][k] || (agreed && *level >= FILL * threshold(b, k)) {
                hits.push(Hit { time_ms: *time_ms, bar: b, step: k, filled: !sure[b][k] });
            }
        }
    }
    hits
}

impl Drums {
    /// music_rhythm's `drums`, over the bars `shown` and the hits `in_range`.
    pub fn json(&self, bars: &[Bar], slots: &[usize], shown: impl Fn(usize) -> bool, in_range: impl Fn(f64) -> bool) -> Value {
        let times = |hits: &[Hit], filled: bool| -> Vec<f64> { hits.iter().filter(|h| in_range(h.time_ms) && (h.filled || !filled)).map(|h| round(h.time_ms, 0)).collect() };
        let mut patterns = Vec::new();
        let mut without: Vec<[usize; 2]> = Vec::new();
        for i in (0..bars.len()).filter(|i| shown(*i)) {
            let mut row = vec!['.'; slots[i]];
            for (hits, letter) in [(&self.kicks, 'K'), (&self.snares, 'S')] {
                for h in &hits[hits.partition_point(|h| h.bar < i)..hits.partition_point(|h| h.bar <= i)] {
                    let mark = if row[h.step] == '.' { letter } else { 'B' };
                    row[h.step] = mark;
                }
            }
            if row.iter().all(|c| *c == '.') {
                match without.last_mut() {
                    Some(run) if run[1] == i => run[1] = i + 1,
                    _ => without.push([i + 1, i + 1]),
                }
                continue;
            }
            let group = super::subdivision::group(slots[i], bars[i].beats.len());
            let text = row.chunks(group).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join(" ");
            patterns.push(json!({"bar": i + 1, "pattern": text}));
        }
        json!({
            "kicks": times(&self.kicks, false),
            "snares": times(&self.snares, false),
            "filledIn": {"kicks": times(&self.kicks, true), "snares": times(&self.snares, true)},
            "bars": patterns,
            "barsWithoutDrums": without,
        })
    }
}

pub(super) const FORMAT: &str = "kicks and snares in ms, at the hit's attack; filledIn = those of them that were just under the threshold and count because at least half the bars around (drumRepeatBars either side) hit that step. bars: one row per bar with drums, the bar's steps in beat groups, K = kick, S = snare, B = both, . = neither. barsWithoutDrums: [first, last] runs of bars with neither. An estimate from what is percussive in the low band (kick) and in body, crack and noise together (snare, more readily on beats 2 and 4): claps, toms and hard-struck low notes can read as either. Check the rows by eye.";

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    const SR: u32 = 22_050;
    /// A bar at 140 BPM, and its 16th.
    const BAR: f64 = 4.0 * 60_000.0 / 140.0;
    const STEP: f64 = BAR / 16.0;

    struct Song {
        out: Vec<f32>,
        seed: u32,
    }

    impl Song {
        fn new(bars: usize) -> Song {
            Song { out: vec![0.0; ((bars as f64 * BAR + 1000.0) / 1000.0 * f64::from(SR)) as usize], seed: 7 }
        }

        fn noise(&mut self) -> f64 {
            self.seed = self.seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            f64::from(self.seed >> 8) / f64::from(1u32 << 24) * 2.0 - 1.0
        }

        /// Plays `sound` at every `x` of a 16-step pattern in a bar.
        fn play(&mut self, bar: usize, pattern: &str, gain: f64, length_ms: f64, sound: impl Fn(&mut Song, f64) -> f64) {
            for (k, _) in pattern.chars().enumerate().filter(|(_, c)| *c == 'x') {
                let start = ((500.0 + bar as f64 * BAR + k as f64 * STEP) / 1000.0 * f64::from(SR)).round() as usize;
                let n = (length_ms / 1000.0 * f64::from(SR)) as usize;
                for i in 0..n {
                    // A short fade out, so the end is no click.
                    let v = gain * sound(self, i as f64 / f64::from(SR)) * ((n - i) as f64 / 200.0).min(1.0);
                    if let Some(s) = self.out.get_mut(start + i) {
                        *s += v as f32;
                    }
                }
            }
        }

        fn kick(&mut self, bar: usize, pattern: &str, gain: f64) {
            // Swept from 150 down to 50 Hz.
            self.play(bar, pattern, gain * 0.6, 250.0, |_, x| (x / 0.002).min(1.0) * (-x / 0.09).exp() * (2.0 * PI * (50.0 * x + 3.0 * (1.0 - (-x / 0.03).exp()))).sin());
        }

        fn snare(&mut self, bar: usize, pattern: &str) {
            self.play(bar, pattern, 0.3, 150.0, |s, x| (-x / 0.04).exp() * (s.noise() + 0.6 * (2.0 * PI * 190.0 * x).sin()));
        }

        fn hat(&mut self, bar: usize, pattern: &str) {
            // Differenced noise: its energy sits above 2 kHz (as in the beat benchmark's hat).
            let last = std::cell::Cell::new(0.0);
            self.play(bar, pattern, 0.25, 60.0, |s, x| {
                let v = s.noise();
                (-x / 0.015).exp() * (v - last.replace(v))
            });
        }

        fn bass(&mut self, bar: usize, pattern: &str) {
            self.play(bar, pattern, 0.3, 2.0 * STEP, |_, x| (x / 0.01).min(1.0) * (-x / 0.25).exp() * ((2.0 * PI * 98.0 * x).sin() + 0.4 * (2.0 * PI * 196.0 * x).sin()));
        }

        fn drums(&self, bars: usize, repeat: usize) -> (Drums, Vec<Bar>) {
            let grid: Vec<Bar> = (0..bars)
                .map(|i| 500.0 + i as f64 * BAR)
                .map(|start| Bar { start, length: BAR, beats: (0..4).map(|b| start + f64::from(b) * BAR / 4.0).collect(), tempo: 140.0, db: -10.0 })
                .collect();
            let detected = onsets::detect(&self.out, SR);
            (find(&self.out, SR, &grid, &vec![16; bars], 0.0, &detected, repeat), grid)
        }
    }

    fn rows(hits: &[Hit], bars: usize) -> Vec<String> {
        (0..bars).map(|b| (0..16).map(|k| if hits.iter().any(|h| h.bar == b && h.step == k) { 'x' } else { '.' }).collect()).collect()
    }

    const GALLOP: &str = "x.xxx.xxx.xxx.xx";
    const HATS: &str = "x.x.x.x.x.x.x.x.";

    #[test]
    fn a_galloping_bass_is_no_kick_and_hats_are_no_snare() {
        // Bars 4-7 have the bass and hats without the kit.
        let mut song = Song::new(12);
        for bar in 0..12 {
            song.bass(bar, GALLOP);
            song.hat(bar, HATS);
            if !(4..8).contains(&bar) {
                song.kick(bar, "x.......x.x.....", 1.0);
                song.snare(bar, "....x.......x...");
            }
        }
        let (drums, grid) = song.drums(12, REPEAT_BARS);
        let expect = |pattern: &str| (0..12).map(|b| if (4..8).contains(&b) { ".".repeat(16) } else { pattern.to_string() }).collect::<Vec<_>>();
        assert_eq!(rows(&drums.kicks, 12), expect("x.......x.x....."));
        assert_eq!(rows(&drums.snares, 12), expect("....x.......x..."));
        // On time, although a step may be up to 45 ms off.
        assert!(drums.kicks.iter().chain(&drums.snares).all(|h| (h.time_ms - grid[h.bar].start - h.step as f64 * STEP).abs() <= 12.0), "{:?}", drums.kicks);

        let out = drums.json(&grid, &[16; 12], |_| true, |_| true);
        assert_eq!(out["barsWithoutDrums"], json!([[5, 8]]));
        assert_eq!(out["bars"][0], json!({"bar":1,"pattern":"K... S... K.K. S..."}));
        assert_eq!((out["kicks"].as_array().unwrap().len(), out["snares"].as_array().unwrap().len()), (24, 16));
        // A range cuts the times and the rows.
        let part = drums.json(&grid, &[16; 12], |i| i < 2, |t| t < 500.0 + 2.0 * BAR - 60.0);
        assert_eq!((part["bars"].as_array().unwrap().len(), part["kicks"].as_array().unwrap().len()), (2, 6));
    }

    #[test]
    fn a_kick_under_a_snare_is_both() {
        let mut song = Song::new(6);
        for bar in 0..6 {
            song.kick(bar, "x...x...x...x...", 1.0);
            song.snare(bar, "....x.......x...");
        }
        let (drums, grid) = song.drums(6, 0);
        let out = drums.json(&grid, &[16; 6], |_| true, |_| true);
        assert!(out["bars"].as_array().unwrap().iter().all(|b| b["pattern"] == "K... B... K... B..."), "{out}");
    }

    #[test]
    fn the_bars_around_fill_in_a_weak_step_but_not_a_break() {
        // Levels against the song's strong hits: bar 2 plays its second kick softly, bar 5 is a break with a rumble on
        // the same steps.
        let bar = |a: f64, b: f64| (0..16).map(|k| (if k == 0 { a } else if k == 8 { b } else { 0.0 }, k as f64)).collect::<Vec<_>>();
        let levels = vec![bar(1.0, 1.0), bar(1.0, 1.0), bar(1.0, 0.8 * KICK), bar(1.0, 1.0), bar(1.0, 1.0), bar(0.8 * KICK, 0.8 * KICK), bar(1.0, 1.0)];
        let steps = |repeat: usize| pick(&levels, &[16; 7], repeat, |_, _| KICK).iter().map(|h| (h.bar, h.step, h.filled)).collect::<Vec<_>>();
        let filled: Vec<_> = steps(2).into_iter().filter(|h| h.2).collect();
        assert_eq!(filled, [(2, 8, true)]);
        assert!(steps(0).iter().all(|h| !h.2 && (h.0, h.1) != (2, 8)));
        // Too soft, or alone in the bars around: no fill.
        let mut soft = levels.clone();
        soft[2][8].0 = 0.5 * KICK;
        soft[2][4].0 = 0.8 * KICK;
        assert!(pick(&soft, &[16; 7], 2, |_, _| KICK).iter().all(|h| !h.filled));
    }

    #[test]
    fn silence_and_short_audio_have_no_drums() {
        let (drums, grid) = Song::new(4).drums(4, REPEAT_BARS);
        assert!(drums.kicks.is_empty() && drums.snares.is_empty());
        assert_eq!(drums.json(&grid, &[16; 4], |_| true, |_| true)["barsWithoutDrums"], json!([[1, 4]]));
        assert!(find(&[0.0; 10], SR, &grid, &[16; 4], 0.0, &[], 2).kicks.is_empty());
    }
}
