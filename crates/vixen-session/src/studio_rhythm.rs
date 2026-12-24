//! music_rhythm and sequence_section_marks: a song's bars, onset table by slot, energy, estimated sections and
//! repeated bars, and named section marks an agent can write and read back.
use super::{analyse_to_edit, analysis_audio, beat_grid, drums, filename, mark_effects::sequence_audio, onsets, record, string, subdivision, track, Gate};
use crate::{app::AppCore, sequence::SequenceSession, studio_display::cancel::stopped, studio_preview::bar_report::SongBar, undo::UndoAction};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use vixen_analysis::fft::FftReal;
use vixen_core::{marks::Mark, Color, MarkCollection, TimeSpan};

pub(super) const SECTIONS: &str = "Sections";
/// Bars each side of a boundary that the section novelty compares.
const KERNEL_BARS: usize = 4;
const MIN_SECTION_BARS: usize = 4;
/// Window, in bars, that two passages are compared over to call one a repeat of the other.
const REPEAT_BARS: usize = 4;

pub(super) struct Bar {
    pub start: f64,
    pub length: f64,
    pub beats: Vec<f64>,
    pub tempo: f64,
    pub db: f64,
}

pub(super) struct Section {
    /// intro, verse, chorus, bridge, drop or outro.
    pub kind: &'static str,
    /// The kind numbered by occurrence when it occurs more than once ("Chorus 2").
    pub label: String,
    /// Letter shared by sections that sound alike (A, B, ...).
    pub group: char,
    /// First bar and one past the last, 0-based.
    pub bars: (usize, usize),
    pub db: f64,
}

pub(super) struct Analysis {
    pub bars: Vec<Bar>,
    pub grid: Vec<[[f64; onsets::SLOTS_PER_BAR]; 3]>,
    /// For each bar, the earlier bar it best repeats and the similarity, when it is a repeat.
    pub repeat_of: Vec<Option<(usize, f64)>>,
    /// Runs of at least REPEAT_BARS consecutive repeated bars: (first bar, bar count, first bar repeated, similarity).
    pub repeats: Vec<(usize, usize, usize, f64)>,
    pub sections: Vec<Section>,
    /// Tempo segments: (first bar, bpm).
    pub tempo_map: Vec<(usize, f64)>,
    /// What beatMode "checked" changed; None in classic.
    pub repair: Option<BeatRepair>,
}

/// How music_rhythm places beats and bars. Checked (B129, the default since B131) takes the tracker's beats as regrid
/// repairs them, then moves long stretches the tracker followed on the off-beat back onto the kick, counts bars afresh
/// after a tempo change, takes drum fills as a sign of the next bar's 1, and moves each beat onto the onsets around it
/// (the tracker's beats run 15-25 ms early). Classic (opt-in) is the repaired tracker's beats alone. The shared vanilla
/// tracker is unchanged either way; scores are in studio/BEAT-BENCHMARK.md.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BeatMode {
    Classic,
    #[default]
    Checked,
}

impl BeatMode {
    pub const NAMES: [&str; 2] = ["classic", "checked"];

    /// The beatMode argument of music_rhythm (checked when absent).
    pub fn from_args(a: &Value) -> Result<BeatMode, String> {
        match a.get("beatMode").map(|v| v.as_str()) {
            Some(Some("classic")) => Ok(BeatMode::Classic),
            None | Some(Some("checked")) => Ok(BeatMode::Checked),
            _ => Err("beatMode must be \"classic\" or \"checked\"".into()),
        }
    }
}

/// What beatMode "checked" did, for music_rhythm's beatRepair.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct BeatRepair {
    /// Stretches (first and last moved beat, ms) moved by half a beat onto the kick.
    pub half_beat: Vec<(f64, f64)>,
    /// Stretches (first and last replaced beat, ms) where the tracker drifted off a steady tempo and came back, refilled
    /// with even beats at that tempo (B140).
    pub drift: Vec<(f64, f64)>,
    /// Beats where a tempo change starts a fresh bar count.
    pub tempo_cuts: Vec<f64>,
    /// Beats where the bar count starts afresh after a refilled stretch whose number of beats is unsure (#92).
    pub unsure_count: Vec<f64>,
    /// Drum fills that pointed at a downbeat.
    pub fills: usize,
    /// Median move of the beats onto the onsets (ms; positive = later).
    pub beat_shift: f64,
}

/// Bars from the tracker's downbeats (the last bar as long as the median), each with its beats, tempo and level.
pub(super) fn bars(samples: &[f32], sr: f64, bar_starts: &[f64], beats: &[f64]) -> Vec<Bar> {
    let mut lengths: Vec<f64> = bar_starts.windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 0.0).collect();
    lengths.sort_by(f64::total_cmp);
    let Some(typical) = lengths.get(lengths.len() / 2).copied() else { return Vec::new() };
    bar_starts
        .iter()
        .enumerate()
        .map(|(i, start)| {
            // The last bar is as long as a typical one even where the song ends inside it, so its tempo stays real.
            let length = bar_starts.get(i + 1).map_or(typical, |next| next - start);
            let in_bar: Vec<f64> = beats.iter().copied().filter(|b| *b >= start - 1.0 && *b < start + length - 1.0).collect();
            // A short bar where a breakdown left beats over counts what it has; the song's last bar, cut off, counts 4.
            let count = if (2..=6).contains(&in_bar.len()) && i + 1 < bar_starts.len() { in_bar.len() } else { 4 };
            let (from, to) = ((start * sr / 1000.0) as usize, (((start + length) * sr / 1000.0) as usize).min(samples.len()));
            let power = samples.get(from..to).filter(|s| !s.is_empty()).map_or(0.0, |s| {
                s.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / s.len() as f64
            });
            Bar { start: *start, length, beats: in_bar, tempo: count as f64 * 60_000.0 / length, db: db(power) }
        })
        .collect()
}

pub(super) fn db(power: f64) -> f64 {
    (10.0 * power.max(1e-9).log10()).max(-90.0)
}

/// Per-bar chroma (12 pitch classes, 100..2100 Hz) and spectral shape (8 log-spaced bands, 60..12000 Hz), from a
/// ~186 ms STFT with a quarter-window hop.
fn bar_spectra(samples: &[f32], sr: f64, bars: &[Bar]) -> (Vec<[f64; 12]>, Vec<[f64; 8]>) {
    let mut chroma = vec![[0.0; 12]; bars.len()];
    let mut shape = vec![[0.0; 8]; bars.len()];
    let n = ((sr * 0.186).round() as usize).max(256).next_power_of_two();
    let hop = n / 4;
    let Some(mut fft) = FftReal::new(n) else { return (chroma, shape) };
    if samples.len() < n || bars.is_empty() {
        return (chroma, shape);
    }
    let window: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()).collect();
    let bin_hz = sr / n as f64;
    let pitch_class: Vec<Option<usize>> = (0..=n / 2)
        .map(|k| {
            let f = k as f64 * bin_hz;
            (100.0..2100.0).contains(&f).then(|| ((12.0 * (f / 440.0).log2()).round() as i64).rem_euclid(12) as usize)
        })
        .collect();
    let band: Vec<Option<usize>> = (0..=n / 2)
        .map(|k| {
            let f = k as f64 * bin_hz;
            (60.0..12_000.0).contains(&f).then(|| ((f / 60.0).log2() / (200f64).log2() * 8.0) as usize).map(|b| b.min(7))
        })
        .collect();
    let (mut input, mut re, mut im) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    let starts: Vec<f64> = bars.iter().map(|b| b.start).collect();
    let end = bars.last().map_or(0.0, |b| b.start + b.length);
    for frame in 0..=(samples.len() - n) / hop {
        let time = (frame * hop + n / 2) as f64 * 1000.0 / sr;
        if time < starts[0] || time >= end {
            continue;
        }
        if stopped() {
            break;
        }
        let bar = starts.partition_point(|s| *s <= time) - 1;
        for (i, x) in input.iter_mut().enumerate() {
            *x = f64::from(samples[frame * hop + i]) * window[i];
        }
        fft.forward(&input, &mut re, &mut im);
        for k in 1..=n / 2 {
            let power = re[k] * re[k] + im[k] * im[k];
            if let Some(pc) = pitch_class[k] {
                chroma[bar][pc] += power.sqrt();
            }
            if let Some(b) = band[k] {
                shape[bar][b] += power;
            }
        }
    }
    for s in &mut shape {
        let logs = s.map(|p| (p + 1e-9).ln());
        let mean = logs.iter().sum::<f64>() / 8.0;
        *s = logs.map(|l| l - mean);
    }
    (chroma, shape)
}

fn cosine(a: &[f64], b: &[f64]) -> f64 {
    let (dot, na, nb) = a.iter().zip(b).fold((0.0, 0.0, 0.0), |(d, x, y), (p, q)| (d + p * q, x + p * p, y + q * q));
    if na <= 1e-12 && nb <= 1e-12 {
        1.0
    } else if na <= 1e-12 || nb <= 1e-12 {
        0.0
    } else {
        dot / (na * nb).sqrt()
    }
}

/// Bar-to-bar similarity 0..1: harmony (chroma), sound (spectral shape) and rhythm (16th-slot onsets), scaled down by
/// the level difference.
fn similarity(bars: &[Bar], chroma: &[[f64; 12]], shape: &[[f64; 8]], grid: &[[[f64; 16]; 3]]) -> Vec<Vec<f64>> {
    let rhythm: Vec<Vec<f64>> = grid.iter().map(|g| g.iter().flatten().copied().collect()).collect();
    let n = bars.len();
    let mut s = vec![vec![1.0; n]; n];
    for i in 0..n {
        for j in 0..i {
            let harmony = cosine(&chroma[i], &chroma[j]);
            let sound = (cosine(&shape[i], &shape[j]) + 1.0) / 2.0;
            let beat = cosine(&rhythm[i], &rhythm[j]);
            let level = (-(bars[i].db - bars[j].db).abs() / 8.0).exp();
            let v = (0.45 * harmony + 0.25 * sound + 0.3 * beat) * level;
            s[i][j] = v;
            s[j][i] = v;
        }
    }
    s
}

fn percentile(mut values: Vec<f64>, p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    values[((values.len() - 1) as f64 * p).round() as usize]
}

/// Mean similarity of the `len` bars from i against the `len` bars from j.
fn window(s: &[Vec<f64>], i: usize, j: usize, len: usize) -> f64 {
    let n = s.len();
    let k = len.min(n - i).min(n - j);
    (0..k).map(|d| s[i + d][j + d]).sum::<f64>() / k.max(1) as f64
}

/// Foote novelty at each bar start (a checkerboard kernel over the similarity matrix) plus the level jump across it.
fn novelty(s: &[Vec<f64>], bars: &[Bar]) -> Vec<f64> {
    let n = s.len();
    let l = KERNEL_BARS as isize;
    let mut raw = vec![0.0; n];
    for (b, value) in raw.iter_mut().enumerate().skip(1) {
        let (mut sum, mut weight) = (0.0, 0.0);
        for x in -l..l {
            for y in -l..l {
                let (i, j) = (b as isize + x, b as isize + y);
                if i < 0 || j < 0 || i >= n as isize || j >= n as isize {
                    continue;
                }
                let sign = if (x < 0) == (y < 0) { 1.0 } else { -1.0 };
                let taper = (-((x as f64 + 0.5).powi(2) + (y as f64 + 0.5).powi(2)) / (2.0 * (l as f64 / 2.0).powi(2))).exp();
                sum += sign * taper * s[i as usize][j as usize];
                weight += taper;
            }
        }
        *value = (sum / weight.max(1e-9)).max(0.0);
    }
    let top = raw.iter().copied().fold(0.0, f64::max).max(1e-9);
    let mean_db = |r: std::ops::Range<usize>| r.clone().map(|i| bars[i].db).sum::<f64>() / r.len().max(1) as f64;
    (0..n)
        .map(|b| {
            let jump = if b == 0 { 0.0 } else { (mean_db(b..(b + KERNEL_BARS).min(n)) - mean_db(b.saturating_sub(KERNEL_BARS)..b)).abs() };
            raw[b] / top + (jump / 12.0).min(1.0) * 0.6
        })
        .collect()
}

/// Section starts: novelty peaks at least MIN_SECTION_BARS apart, moved to the song's 4-bar phrase grid when a
/// boundary there is nearly as strong.
fn boundaries(nov: &[f64]) -> Vec<usize> {
    let n = nov.len();
    if n < 2 * MIN_SECTION_BARS {
        return vec![0];
    }
    let phase = (0..4)
        .max_by(|a, b| {
            let score = |p: usize| (p..n).step_by(4).map(|i| nov[i]).sum::<f64>();
            score(*a).total_cmp(&score(*b))
        })
        .unwrap_or(0);
    let inner = &nov[2..n - 2];
    let mean = inner.iter().sum::<f64>() / inner.len() as f64;
    let std = (inner.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / inner.len() as f64).sqrt();
    let mut candidates: Vec<usize> = (2..n - 2)
        .filter(|&b| nov[b] >= mean + 0.5 * std && (b.saturating_sub(2)..=(b + 2).min(n - 1)).all(|o| nov[o] <= nov[b]))
        .map(|b| {
            let aligned = [b.saturating_sub(1), b, b + 1].into_iter().find(|o| *o < n && *o % 4 == phase);
            match aligned {
                Some(a) if nov[a] >= 0.75 * nov[b] => a,
                _ => b,
            }
        })
        .collect();
    candidates.sort_by(|a, b| nov[*b].total_cmp(&nov[*a]));
    let mut accepted = vec![0usize];
    for b in candidates {
        if b >= 2 && n - b >= MIN_SECTION_BARS && accepted.iter().all(|a| a.abs_diff(b) >= MIN_SECTION_BARS || (*a == 0 && b >= 2)) {
            accepted.push(b);
        }
    }
    accepted.sort_unstable();
    accepted.dedup();
    accepted
}

/// Groups alike sections and names them: an unrepeated (or short, quiet) first and last section is the intro and outro, the
/// loudest repeated group the chorus (a drop when it bursts in after a much quieter section with heavy low hits),
/// other repeated groups verses, and the rest bridges (or a drop, by the same test).
fn sections(s: &[Vec<f64>], bars: &[Bar], grid: &[[[f64; 16]; 3]], starts: &[usize], threshold: f64) -> Vec<Section> {
    let n = bars.len();
    let spans: Vec<(usize, usize)> = starts.iter().enumerate().map(|(i, b)| (*b, starts.get(i + 1).copied().unwrap_or(n))).collect();
    let level = |(a, b): (usize, usize)| bars[a..b].iter().map(|x| x.db).sum::<f64>() / (b - a).max(1) as f64;
    let lows = |(a, b): (usize, usize)| grid[a..b].iter().map(|g| g[0].iter().filter(|v| **v > 0.0).count()).sum::<usize>() as f64 / (b - a).max(1) as f64;
    let mut group = vec![usize::MAX; spans.len()];
    let mut leaders: Vec<usize> = Vec::new();
    for (i, span) in spans.iter().enumerate() {
        let len = |x: (usize, usize)| x.1 - x.0;
        let found = leaders.iter().position(|&l| {
            let other = spans[l];
            len(*span).min(len(other)) * 2 >= len(*span).max(len(other)) && window(s, span.0, other.0, len(*span).min(len(other))) >= threshold
        });
        group[i] = found.unwrap_or_else(|| {
            leaders.push(i);
            leaders.len() - 1
        });
    }
    let count = |g: usize| group.iter().filter(|x| **x == g).count();
    let mut bar_levels: Vec<f64> = bars.iter().map(|b| b.db).collect();
    bar_levels.sort_by(f64::total_cmp);
    let reference = bar_levels[bar_levels.len() / 2];
    let median_lows = percentile(spans.iter().map(|x| lows(*x)).collect(), 0.5);
    let last = spans.len() - 1;
    let mut kinds: Vec<&'static str> = vec![""; spans.len()];
    // A quiet end that recurs later at full length is a verse, not an intro; a short quiet one is still an intro.
    let end_part = |i: usize| count(group[i]) == 1 || (level(spans[i]) < reference - 3.0 && spans[i].1 - spans[i].0 <= MIN_SECTION_BARS);
    if spans.len() > 2 {
        if end_part(0) {
            kinds[0] = "intro";
        }
        if end_part(last) {
            kinds[last] = "outro";
        }
    }
    let repeated: Vec<usize> = (0..leaders.len()).filter(|g| (0..spans.len()).filter(|i| group[*i] == *g && kinds[*i].is_empty()).count() >= 2).collect();
    let group_level = |g: usize| {
        let members: Vec<f64> = (0..spans.len()).filter(|i| group[*i] == g).map(|i| level(spans[i])).collect();
        members.iter().sum::<f64>() / members.len().max(1) as f64
    };
    let chorus = repeated.iter().copied().max_by(|a, b| group_level(*a).total_cmp(&group_level(*b)));
    let loudest = spans.iter().map(|x| level(*x)).fold(f64::MIN, f64::max);
    let bursts = |i: usize| {
        i > 0 && level(spans[i]) - level(spans[i - 1]) >= 6.0 && level(spans[i]) >= loudest - 2.0 && lows(spans[i]) >= 1.3 * median_lows.max(0.5)
    };
    for i in 0..spans.len() {
        if !kinds[i].is_empty() {
            continue;
        }
        kinds[i] = if Some(group[i]) == chorus {
            if bursts(i) { "drop" } else { "chorus" }
        } else if repeated.contains(&group[i]) {
            "verse"
        } else if bursts(i) {
            "drop"
        } else {
            "bridge"
        };
    }
    let mut seen: Vec<(&str, usize)> = Vec::new();
    spans
        .iter()
        .enumerate()
        .map(|(i, span)| {
            let total = kinds.iter().filter(|k| **k == kinds[i]).count();
            let nth = match seen.iter_mut().find(|(k, _)| *k == kinds[i]) {
                Some(entry) => {
                    entry.1 += 1;
                    entry.1
                }
                None => {
                    seen.push((kinds[i], 1));
                    1
                }
            };
            let mut label = kinds[i][..1].to_uppercase() + &kinds[i][1..];
            if total > 1 {
                label = format!("{label} {nth}");
            }
            Section { kind: kinds[i], label, group: (b'A' + (group[i] % 26) as u8) as char, bars: *span, db: level(*span) }
        })
        .collect()
}

/// Tempo segments: a new segment starts where the bar tempo (median of three) moves more than 4% from the current
/// segment's and stays there for two bars. Neighbours whose average tempos end up within 4% of each other (a few bars
/// of wandering beats, then back) are one segment (B138).
fn tempo_map(bars: &[Bar]) -> Vec<(usize, f64)> {
    let smooth: Vec<f64> = (0..bars.len())
        .map(|i| {
            let mut w: Vec<f64> = bars[i.saturating_sub(1)..(i + 2).min(bars.len())].iter().map(|b| b.tempo).collect();
            w.sort_by(f64::total_cmp);
            w[w.len() / 2]
        })
        .collect();
    let mut map: Vec<(usize, f64)> = Vec::new();
    let mut from = 0;
    for i in 0..smooth.len() {
        let current = smooth[from..i.max(from + 1)].iter().sum::<f64>() / (i.max(from + 1) - from) as f64;
        let away = |t: f64| (t - current).abs() / current > 0.04;
        if i > from && away(smooth[i]) && smooth.get(i + 1).is_none_or(|t| away(*t)) {
            map.push((from, current));
            from = i;
        }
    }
    if !smooth.is_empty() {
        map.push((from, smooth[from..].iter().sum::<f64>() / (smooth.len() - from) as f64));
    }
    let mut merged: Vec<(usize, f64)> = Vec::new();
    for (k, &(start, bpm)) in map.iter().enumerate() {
        let end = map.get(k + 1).map_or(smooth.len(), |m| m.0);
        match merged.last_mut() {
            Some(last) if (bpm - last.1).abs() / last.1 <= 0.04 => {
                *last = (last.0, smooth[last.0..end].iter().sum::<f64>() / (end - last.0) as f64);
            }
            _ => merged.push((start, bpm)),
        }
    }
    merged
}

/// Level in dB of the samples between two times.
fn level(samples: &[f32], sr: f64, from: f64, to: f64) -> f64 {
    let (a, b) = (((from.max(0.0) * sr / 1000.0) as usize).min(samples.len()), ((to.max(0.0) * sr / 1000.0) as usize).min(samples.len()));
    if b <= a {
        return -90.0;
    }
    db(samples[a..b].iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / (b - a) as f64)
}

/// The song's loudness over time for level envelopes (effects_edit levelFromEnergy, B94): the RMS level every
/// LOUDNESS_STEP_MS, smoothed over a centred window, as 0..1 from the song's quietest 5% to its loudest 5% of windows
/// with music in them (within 30 dB of the loud level, so silence before and after the song doesn't set the floor).
pub(super) struct Loudness {
    values: Vec<f64>,
}

const LOUDNESS_STEP_MS: f64 = 50.0;

impl Loudness {
    pub(super) fn new(samples: &[f32], sample_rate: u32, smooth_ms: f64) -> Self {
        let per = ((LOUDNESS_STEP_MS / 1000.0 * f64::from(sample_rate)).round() as usize).max(1);
        let raw: Vec<f64> = samples.chunks(per).map(|c| db(c.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / c.len() as f64)).collect();
        let half = (smooth_ms / LOUDNESS_STEP_MS / 2.0).round() as usize;
        let smoothed: Vec<f64> = (0..raw.len())
            .map(|i| {
                let w = &raw[i.saturating_sub(half)..(i + half + 1).min(raw.len())];
                w.iter().sum::<f64>() / w.len() as f64
            })
            .collect();
        let top = percentile(raw.clone(), 0.95);
        let music: Vec<f64> = smoothed.iter().copied().filter(|d| *d >= top - 30.0).collect();
        let (quiet, loud) = (percentile(music.clone(), 0.05), percentile(music, 0.95));
        let values = smoothed.iter().map(|d| ((d - quiet) / (loud - quiet).max(1.0)).clamp(0.0, 1.0)).collect();
        Self { values }
    }

    /// Loudness 0..1 at a time in ms, between the two nearest windows (0 past the end of the song).
    pub(super) fn at(&self, ms: f64) -> f64 {
        let x = (ms / LOUDNESS_STEP_MS - 0.5).max(0.0);
        let i = x.floor() as usize;
        match (self.values.get(i), self.values.get(i + 1)) {
            (Some(a), Some(b)) => a + (b - a) * x.fract(),
            (Some(a), None) => *a,
            _ => 0.0,
        }
    }
}

/// Where the music starts and ends: the first and last 50 ms within 30 dB of its loud level (95th percentile).
fn music_span(samples: &[f32], sr: f64) -> Option<(f64, f64)> {
    let block = ((sr * 0.05) as usize).max(1);
    let power: Vec<f64> = samples.chunks(block).map(|c| c.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / c.len() as f64).collect();
    let loud = percentile(power.clone(), 0.95);
    let first = power.iter().position(|p| *p >= loud * 1e-3)?;
    let last = power.iter().rposition(|p| *p >= loud * 1e-3)?;
    Some((first as f64 * 50.0, (last + 1) as f64 * 50.0))
}

/// The strongest low/mid onset within 40 ms of a time, per band.
fn hit(detected: &[onsets::Onset], band: usize, time: f64) -> f64 {
    let from = detected.partition_point(|o| o.time_ms < time - 40.0);
    detected[from..].iter().take_while(|o| o.time_ms <= time + 40.0).filter(|o| o.band == band).map(|o| o.strength).fold(0.0, f64::max)
}

/// How well a beat grid explains the low and mid onsets between two times: the F-measure of beats with a hit within
/// 40 ms and hits within 40 ms of a beat.
fn fit(grid: &[f64], detected: &[onsets::Onset], from: f64, to: f64) -> f64 {
    let hits: Vec<f64> = detected.iter().filter(|o| o.band < 2 && o.strength >= 0.2 && o.time_ms >= from && o.time_ms < to).map(|o| o.time_ms).collect();
    let beats: Vec<f64> = grid.iter().copied().filter(|t| *t >= from && *t < to).collect();
    if hits.is_empty() || beats.is_empty() {
        return 0.0;
    }
    let near = |t: f64, list: &[f64]| list.iter().any(|x| (x - t).abs() <= 40.0);
    let precision = beats.iter().filter(|b| near(**b, &hits)).count() as f64 / beats.len() as f64;
    let recall = hits.iter().filter(|h| near(**h, &beats)).count() as f64 / hits.len() as f64;
    if precision + recall == 0.0 { 0.0 } else { 2.0 * precision * recall / (precision + recall) }
}

/// Repairs the tracker's beats, then numbers bars from the beat that sounds like beat 1. Beats in the silence before or
/// after the music go; a stretch at either end tracked off the steady tempo (a sparse intro or outro) is replaced by the
/// steady beat carried out to the music's edge, unless the stretch holds a steady, kick-driven tempo of its own that fits
/// its onsets better.
/// The downbeat is the beat phase (of 4) where the level jumps (sections enter on 1), the low hits fall on 1 and 3
/// and the backbeat (mid) on 2 and 4, with the tracker's own bar phase breaking ties. Returns bar starts and beats.
/// With `checked` (beatMode "checked"), off-beat stretches are first moved onto the kick (kick_phase), each tempo change
/// starts a fresh bar count, a repaired breakdown only does when its length in beats is unsure, and drum fills count
/// towards the bar phase; `repair` says what changed.
fn regrid(samples: &[f32], sr: f64, bar_starts: &[f64], beats: &[f64], detected: &[onsets::Onset], mut repair: Option<&mut BeatRepair>) -> (Vec<f64>, Vec<f64>) {
    let Some((start, end)) = music_span(samples, sr) else { return (bar_starts.to_vec(), beats.to_vec()) };
    let mut periods: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    let dominant = percentile(periods.clone(), 0.5);
    let mut beats: Vec<f64> = beats.iter().copied().filter(|t| *t >= start - 0.25 * dominant && *t < end).collect();
    if beats.len() < 16 || dominant <= 0.0 {
        return (bar_starts.to_vec(), beats);
    }
    if let Some(r) = repair.as_deref_mut() {
        let (moved, spans) = kick_phase(&beats, detected);
        let (carried, drift) = carry_drift(&moved, detected);
        beats = carried;
        r.half_beat = spans;
        r.drift = drift;
    }
    periods = beats.windows(2).map(|w| w[1] - w[0]).collect();
    let steady = |i: usize| periods[i..i + 8].iter().all(|p| (p / dominant - 1.0).abs() <= 0.06);
    // A real tempo of its own keeps 80% of its beats within 6% of its median and has a low hit (a kick) on at least half
    // of them; a tracker that locked onto syncopated stabs (Sandstorm's intro) or wanders through a drumless intro doesn't.
    let own_tempo = |p: &[f64], b: &[f64]| {
        let m = percentile(p.to_vec(), 0.5);
        let steady = p.len() >= 8 && p.iter().filter(|x| (*x / m - 1.0).abs() <= 0.06).count() * 5 >= p.len() * 4;
        steady && b.iter().filter(|t| hit(detected, 0, **t) >= 0.3).count() * 2 >= b.len()
    };
    let runs: Vec<usize> = (0..periods.len().saturating_sub(7)).filter(|i| steady(*i)).collect();
    let mut cuts: Vec<f64> = Vec::new();
    if let (Some(&first), Some(&last)) = (runs.first(), runs.last()) {
        // Repairs run from the end so earlier indices stay valid.
        let last = last + 8;
        if last + 1 < beats.len() {
            let step = (beats[last] - beats[last - 8]) / 8.0;
            let carried: Vec<f64> = (1..).map(|k| beats[last] + k as f64 * step).take_while(|t| *t < end).collect();
            if !own_tempo(&periods[last..], &beats[last + 1..]) || fit(&carried, detected, beats[last] + 1.0, end) >= fit(&beats[last + 1..], detected, beats[last] + 1.0, end) {
                beats.truncate(last + 1);
                beats.extend(carried);
            }
        }
        // A wandering stretch between two steady passages at the same tempo (a breakdown the tracker lost) gets evenly
        // spaced beats at that tempo, so the bar count through it stays right.
        let mut covered = vec![false; periods.len() + 1];
        for &r in &runs {
            covered[r..=r + 8].iter_mut().for_each(|c| *c = true);
        }
        let mut gaps = Vec::new();
        let mut j = first;
        while j < last {
            if covered[j] && !covered[j + 1] {
                let next = (j + 1..=last).find(|k| covered[*k]).unwrap_or(last);
                gaps.push((j, next));
                j = next;
            } else {
                j += 1;
            }
        }
        for &(a, b) in gaps.iter().rev() {
            let side = |p: &[f64]| percentile(p.to_vec(), 0.5);
            let (before, after) = (side(&periods[a.saturating_sub(8)..a]), side(&periods[b..(b + 8).min(periods.len())]));
            let local = (before + after) / 2.0;
            let count = ((beats[b] - beats[a]) / local).round().max(1.0) as usize;
            let step = (beats[b] - beats[a]) / count as f64;
            let even: Vec<f64> = (1..count).map(|k| beats[a] + k as f64 * step).collect();
            let keep = own_tempo(&periods[a..b], &beats[a + 1..b]) && fit(&beats[a + 1..b], detected, beats[a] + 1.0, beats[b]) > fit(&even, detected, beats[a] + 1.0, beats[b]);
            if (before / after - 1.0).abs() <= 0.06 && !keep {
                // #92, checked: where the steady tempo either side says how many beats went by (a drum fill the tracker
                // wandered through), the bar count runs on; a fresh one could land a beat off and leave a three-beat bar.
                let sure = repair.is_some() && whole_beats(&beats, &covered, a, b, count);
                if !sure {
                    cuts.push(beats[a] + 1.0);
                    if let Some(r) = repair.as_deref_mut() {
                        r.unsure_count.insert(0, beats[a]);
                    }
                }
                beats.splice(a + 1..b, even);
            }
        }
        if first > 0 {
            // B141, checked: carried back along the line fitted to the first steady passage's leading 32 periods (as far
            // as its runs reach), not stepped from its first beat by the mean of its first 8: on Sandstorm that beat sat
            // 23 ms late and the step 0.9% short, which put the drumless intro 75-100 ms late by the song start. The carry
            // reaches 0.4 beat before the music's start, since a soft entrance (a pad swelling in) reaches music_span's
            // level a block or more after its first beat.
            let (anchor, step, lead) = if repair.is_some() {
                let reach = runs.iter().take_while(|r| **r <= first + 24).zip(first..).take_while(|(r, i)| **r == *i).count();
                let (anchor, step) = line(&beats[first..=first + reach.max(1) + 7]);
                (anchor, step, 0.4)
            } else {
                (beats[first], periods[first..first + 8].iter().sum::<f64>() / 8.0, 0.25)
            };
            let mut carried: Vec<f64> = (1..).map(|k| anchor - k as f64 * step).take_while(|t| *t >= start - lead * step).collect();
            carried.reverse();
            if !own_tempo(&periods[..first], &beats[..first]) || fit(&carried, detected, start, beats[first] - 1.0) >= fit(&beats[..first], detected, start, beats[first] - 1.0) {
                beats.splice(..first, carried);
            }
        }
    }
    if let Some(r) = repair.as_deref_mut() {
        r.tempo_cuts = tempo_cuts(&beats);
        cuts.extend(r.tempo_cuts.iter().map(|t| t - 1.0));
    }
    let (fills, in_fill) = if repair.is_some() { fill_ends(&beats, detected) } else { (vec![0.0; beats.len()], vec![false; beats.len()]) };
    // Beat phase, chosen on each side of a repaired breakdown (checked: only one whose number of beats is unsure): level jumps of 3 dB
    // or more (capped at 12) a beat apart, skipping the music's first entrance, and the low/mid balance on each beat.
    cuts.sort_by(f64::total_cmp);
    let tracked = bar_starts.iter().find_map(|b| beats.iter().position(|t| (t - b).abs() < 0.25 * dominant)).map(|i| i % 4);
    let mut starts = Vec::new();
    let mut from = 0;
    let mut prior = tracked;
    for segment in 0..=cuts.len() {
        let to = cuts.get(segment).map_or(beats.len(), |c| beats.partition_point(|t| *t < *c));
        if to <= from {
            continue;
        }
        if repair.is_some() {
            // A fresh count (after a tempo change, or a stretch moved by half a beat) takes the tracker's bar phase in
            // that passage when it has one: the previous passage's phase doesn't carry over a count that may have slipped.
            let own = bar_starts.iter().find_map(|b| (from..to).find(|i| (beats[*i] - b).abs() < 0.25 * dominant)).map(|i| i % 4);
            prior = own.or(prior);
        }
        let (mut entrance, mut backbeat, mut hits, mut fill) = ([0.0; 4], [0.0; 4], 0.0, [0.0; 4]);
        for i in from..to {
            fill[i % 4] += fills[i];
            // A fill's burst of drums is no entrance (it starts on beat 3 or 4, not on 1).
            if i > 0 && i + 1 < beats.len() && beats[i] > start + 2.0 * dominant && !in_fill[i] {
                let jump = |k: usize| level(samples, sr, beats[k], beats[k + 1]) - level(samples, sr, beats[k - 1], beats[k]);
                let mut rise = jump(i);
                // Checked: only what a jump adds to the same beat's jump a bar before or after (the smaller, fills left
                // out), so a groove that is louder on one beat of every bar (a syncopated kick after 3) is no entrance,
                // while a build that rises bar after bar still is.
                if repair.is_some() && rise > 3.0 {
                    let near = [i.checked_sub(4).filter(|k| *k >= 1), Some(i + 4).filter(|k| k + 1 < beats.len())];
                    let usual = near.into_iter().flatten().filter(|k| !in_fill[*k]).map(jump).reduce(f64::min);
                    rise -= usual.unwrap_or(0.0).max(0.0);
                }
                // B138: a section that enters stays. The jump counts only as far as the bar after the entrance's bar
                // still stands above the beat before it (plus the 3 dB an entrance needs), so a stab that dies away
                // within its bar (Sandstorm's kick and bass hitting beat 4 as a pickup at 16.6 s and 20.1 s) is none.
                if rise > 3.0 && i + 5 < beats.len() {
                    let held = level(samples, sr, beats[i + 4], beats[(i + 8).min(beats.len() - 1)]) - level(samples, sr, beats[i - 1], beats[i]);
                    rise = rise.min(held + 3.0);
                }
                entrance[i % 4] += (rise - 3.0).clamp(0.0, 9.0);
            }
            let (low, mid) = (hit(detected, 0, beats[i]), hit(detected, 1, beats[i]));
            backbeat[i % 4] += low - mid;
            backbeat[(i + 2) % 4] += low - mid;
            hits += low + mid;
        }
        // Scaled so that one capped entrance, or a backbeat a quarter of all hits strong, counts 1; a passage with neither
        // (a kick on every beat, no breaks) keeps the tracker's phase, or the previous passage's.
        let entrance = entrance.map(|e| e / 9.0);
        let backbeat = backbeat.map(|b| (b / (0.25 * hits).max(1.0)).clamp(-1.0, 1.0));
        let phase = (0..4)
            .max_by(|a, b| {
                // Fills count by how far they outnumber those half a bar away: a figure that recurs every two beats
                // (Sandstorm's riff, once a long passage is one count, B140) says nothing about which beat is 1.
                let fill = |p: usize| (fill[p] - fill[(p + 2) % 4]).max(0.0);
                let score = |p: usize| entrance[p] + 0.5 * backbeat[p] + FILL_WEIGHT * fill(p) + if prior == Some(p) { 0.3 } else { 0.0 };
                score(*a).total_cmp(&score(*b))
            })
            .unwrap_or(0);
        if let Some(r) = repair.as_deref_mut() {
            r.fills += (from..to).filter(|i| i % 4 == phase && fills[*i] > 0.0).count();
        }
        starts.extend((from..to).filter(|i| i % 4 == phase).map(|i| beats[i]));
        prior = Some(phase);
        from = to;
    }
    if repair.is_some() {
        merge_stubs(&mut starts, dominant);
    }
    (starts, beats)
}

/// Whether `count` beats surely went by between the steady passages ending at beat a and starting at beat b: the tempo
/// fitted to up to 32 covered (steady) periods on each side agrees within 3%, and at their mean the gap lasts `count`
/// beats within a quarter beat. Not past DRIFT_MAX beats, where a small tempo error adds up to a beat.
fn whole_beats(beats: &[f64], covered: &[bool], a: usize, b: usize, count: usize) -> bool {
    let from = (a.saturating_sub(32)..a).rev().take_while(|k| covered[*k]).last().unwrap_or(a);
    let to = (b + 1..covered.len().min(beats.len()).min(b + 33)).take_while(|k| covered[*k]).last().unwrap_or(b);
    if to - b < 8 || a - from < 8 || count > DRIFT_MAX {
        return false;
    }
    let (before, after) = (line(&beats[from..=a]).1, line(&beats[b..=to]).1);
    (before / after - 1.0).abs() <= 0.03 && ((beats[b] - beats[a]) / ((before + after) / 2.0) - count as f64).abs() <= 0.25
}

/// The least-squares line through evenly numbered beats: where it puts the first one, and its step.
fn line(beats: &[f64]) -> (f64, f64) {
    let n = beats.len() as f64;
    let (mx, my) = ((n - 1.0) / 2.0, beats.iter().sum::<f64>() / n);
    let (mut sxy, mut sxx) = (0.0, 0.0);
    for (k, t) in beats.iter().enumerate() {
        sxy += (k as f64 - mx) * (t - my);
        sxx += (k as f64 - mx).powi(2);
    }
    let step = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    (my - step * mx, step)
}

/// A bar of one beat or less (where a fresh count starts just after the previous count's downbeat) is no bar: it joins
/// the bar before it, or the one after it when it is the first.
fn merge_stubs(starts: &mut Vec<f64>, beat: f64) {
    let mut k = 0;
    while k + 1 < starts.len() {
        if starts[k + 1] - starts[k] < 1.5 * beat {
            starts.remove(if k == 0 { 1 } else { k });
        } else {
            k += 1;
        }
    }
}

/// Beats each side of a beat over which kick_phase weighs the kick on the beat against the kick on the half-beat.
const PHASE_WINDOW: usize = 16;
/// The shortest stretch (beats) kick_phase moves: a few bars of a song whose kick plays off the beat stay as tracked.
const PHASE_RUN: usize = 32;
/// The half-beats must carry this many times the beats' low-band strength, and PHASE_MARGIN more per beat.
const PHASE_RATIO: f64 = 1.3;
const PHASE_MARGIN: f64 = 0.15;

/// Vixen's tracker sometimes follows the off-beat through a whole passage (Sandstorm: off-beat bass and hats outweigh the
/// kick in its broadband onset function). Where, over PHASE_RUN beats or more, the low band (the kick) hits clearly harder
/// on the half-beats than on the beats, those beats move to the half-beats; the stretch extends beat by beat while the
/// next beat beyond it still has the stronger kick on its half-beat (the tracker drifts in and out over a few beats). At each seam a beat closer than 0.7 of the local period to the previous one goes and a gap of
/// 1.5 periods or more gets evenly spaced beats. Returns the beats and the moved stretches (first and last moved beat).
fn kick_phase(beats: &[f64], detected: &[onsets::Onset]) -> (Vec<f64>, Vec<(f64, f64)>) {
    let n = beats.len();
    if n < PHASE_RUN {
        return (beats.to_vec(), Vec::new());
    }
    let half_of = |i: usize| if i + 1 < n { (beats[i] + beats[i + 1]) / 2.0 } else { beats[i] + (beats[i] - beats[i - 1]) / 2.0 };
    let on: Vec<f64> = beats.iter().map(|t| hit(detected, 0, *t)).collect();
    let half: Vec<f64> = (0..n).map(|i| hit(detected, 0, half_of(i))).collect();
    let sums = |a: usize, b: usize| (on[a..b].iter().sum::<f64>(), half[a..b].iter().sum::<f64>());
    let flag: Vec<bool> = (0..n)
        .map(|i| {
            let (a, b) = (i.saturating_sub(PHASE_WINDOW), (i + PHASE_WINDOW + 1).min(n));
            let (o, h) = sums(a, b);
            h >= PHASE_RATIO * o && (h - o) / (b - a) as f64 >= PHASE_MARGIN
        })
        .collect();
    let mut spans = Vec::new();
    let mut i = 0;
    while i < n {
        if !flag[i] {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < n && flag[j] {
            j += 1;
        }
        if j - i >= PHASE_RUN {
            let (mut a, mut b) = (i, j);
            while a > 0 && half[a - 1] > on[a - 1] {
                a -= 1;
            }
            while b < n && half[b] > on[b] {
                b += 1;
            }
            spans.push((a, b));
        }
        i = j;
    }
    if spans.is_empty() {
        return (beats.to_vec(), Vec::new());
    }
    let mut moved = beats.to_vec();
    for &(a, b) in &spans {
        for k in a..b {
            moved[k] = half_of(k);
        }
    }
    let periods: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    let local = |k: usize| percentile(periods[k.saturating_sub(4)..(k + 4).min(periods.len())].to_vec(), 0.5);
    let mut out: Vec<f64> = Vec::with_capacity(n);
    for (k, &t) in moved.iter().enumerate() {
        if let Some(&last) = out.last() {
            let (gap, period) = (t - last, local(k));
            if gap < 0.7 * period {
                continue;
            }
            let count = (gap / period).round() as usize;
            out.extend((1..count).map(|m| last + gap * m as f64 / count as f64));
        }
        out.push(t);
    }
    (out, spans.iter().map(|(a, b)| (moved[*a], moved[b - 1])).collect())
}

/// The longest stretch (beats, 16 bars) carry_drift refills: a tempo carried further is no longer trusted.
const DRIFT_MAX: usize = 64;
/// How far (in beats) a tracked beat may stray from the even fill before carry_drift counts the stretch as drifted.
const DRIFT_OFF: f64 = 0.12;
/// The tracker is back in step where 9 beats in a row sit within this much (in beats) of an even step.
const DRIFT_REJOIN: f64 = 0.08;

/// B140: the tracker can run a few percent fast or slow for some bars and come back in step a beat later (Sandstorm's
/// 16th-note bass riff at 21-31 s, which has no kick to hold it, and its kickless breakdown), so the bar count slips a
/// beat while every period still looks steady enough. From the end of each steady run (8 periods within 3% of their
/// mean), the run's tempo is carried forward. Where the tracker leaves it and within DRIFT_MAX beats is back in step (a
/// whole number of beats on at that tempo within 2%, then 9 beats in a row within DRIFT_REJOIN of that step), and the beats
/// in between strayed more than DRIFT_OFF from an even fill or number more or fewer, they become that even fill when it
/// explains the onsets at least as well. Returns the beats and the refilled stretches (first and last new beat).
fn carry_drift(beats: &[f64], detected: &[onsets::Onset]) -> (Vec<f64>, Vec<(f64, f64)>) {
    let mut beats = beats.to_vec();
    let mut spans = Vec::new();
    let mean = |x: &[f64]| x.iter().sum::<f64>() / x.len() as f64;
    // How far beats sit from the low and mid onsets: the mean distance to the nearest one (strength 0.2 or more), capped
    // at 60 ms. Finer than fit's 40 ms window, which any beat passes on a riff of 16ths.
    let hits: Vec<f64> = detected.iter().filter(|o| o.band < 2 && o.strength >= 0.2).map(|o| o.time_ms).collect();
    let distance = |grid: &[f64]| {
        let near = |t: f64| {
            let i = hits.partition_point(|h| *h < t);
            [i.checked_sub(1), Some(i)].into_iter().flatten().filter_map(|i| hits.get(i)).map(|h| (h - t).abs()).fold(60.0, f64::min)
        };
        grid.iter().map(|t| near(*t)).sum::<f64>() / grid.len().max(1) as f64
    };
    let mut a = 8;
    while a + 10 < beats.len() {
        let p: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
        let steady = |i: usize| {
            let m = mean(&p[i - 8..i]);
            p[i - 8..i].iter().all(|x| (x / m - 1.0).abs() <= 0.03)
        };
        if !steady(a) || steady(a + 1) {
            a += 1;
            continue;
        }
        // The run's tempo over up to 32 periods, so a carried grid stays within a quarter beat over 16 bars.
        let from = (a.saturating_sub(24).max(8)..=a).find(|i| (*i..=a).all(steady)).unwrap_or(a);
        let step = (beats[a] - beats[from - 8]) / (a - from + 8) as f64;
        let within = |b: &usize| beats[*b] - beats[a] <= (DRIFT_MAX as f64 + 0.5) * step;
        // Where the tracker first leaves the carried grid (off by more than DRIFT_OFF, or a beat gained or lost).
        let Some(left) = (a + 1..beats.len()).take_while(within).find(|&j| {
            let x = (beats[j] - beats[a]) / step;
            (x - (j - a) as f64).abs() > DRIFT_OFF
        }) else {
            a += 1;
            continue;
        };
        // Back in step: a whole number of beats from the anchor at the run's tempo (within 2%, the count unambiguous),
        // and the 8 beats after it march at that same step.
        // The worst of the 8 beats after b against that step, when b qualifies; the best of the first qualifying beat and
        // the 4 after it wins (the last drifted beat can qualify too, a beat too early).
        let misfit = |b: usize| {
            let x = (beats[b] - beats[a]) / step;
            let k = x.round();
            let implied = (beats[b] - beats[a]) / k;
            let worst = (0..=8).map(|j| ((beats[b + j] - beats[b]) / implied - j as f64).abs()).fold(0.0, f64::max);
            ((x - k).abs() <= 0.3 && (implied / step - 1.0).abs() <= 0.02 && worst <= DRIFT_REJOIN).then_some(worst)
        };
        let rejoin = (left + 1..beats.len() - 8).take_while(within).find(|b| misfit(*b).is_some()).map(|first| {
            (first..(first + 5).min(beats.len() - 8)).filter_map(|b| misfit(b).map(|m| (b, m))).min_by(|x, y| x.1.total_cmp(&y.1)).map_or(first, |(b, _)| b)
        });
        let Some(b) = rejoin else {
            a += 1;
            continue;
        };
        let count = ((beats[b] - beats[a]) / step).round() as usize;
        let even: Vec<f64> = (1..count).map(|k| beats[a] + (beats[b] - beats[a]) * k as f64 / count as f64).collect();
        let tracked = &beats[a + 1..b];
        let strayed = tracked.len() != even.len() || tracked.iter().zip(&even).any(|(t, e)| (t - e).abs() > DRIFT_OFF * step);
        if strayed && !even.is_empty() && distance(&even) <= distance(tracked) {
            spans.push((even[0], even[even.len() - 1]));
            beats.splice(a + 1..b, even);
            a += count;
        } else {
            a += 1;
        }
    }
    (beats, spans)
}

/// Where the tempo changes by more than 8% between the 8 beat periods before a beat and the 8 after it (the biggest such
/// change within 8 beats): the beats that start the new tempo. A tracker crossing a tempo change often gains or loses a
/// beat or two, so the bar count starts afresh there.
fn tempo_cuts(beats: &[f64]) -> Vec<f64> {
    let p: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    // Found on the middle two of the 8 periods each side, so a tempo change holds for at least 4 beats and a stray period
    // or two don't count (B136: kick_phase's half-beat seam splits one and a half periods into two short ones), placed on
    // the means of 4 (the exact beat where the new tempo starts).
    let change = |i: usize, w: usize, f: fn(&[f64]) -> f64| (f(&p[i..i + w]) / f(&p[i - w..i])).ln().abs();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let mut cuts = Vec::new();
    let mut i = 8;
    while i + 8 <= p.len() {
        if change(i, 8, middle) > 0.08f64.ln_1p() {
            let best = (i..(i + 8).min(p.len() - 3)).max_by(|a, b| change(*a, 4, mean).total_cmp(&change(*b, 4, mean))).unwrap_or(i);
            cuts.push(beats[best]);
            i = best + 8;
        } else {
            i += 1;
        }
    }
    cuts
}

/// The mean of the middle two of an even number of periods.
fn middle(p: &[f64]) -> f64 {
    let mut v = p.to_vec();
    v.sort_by(f64::total_cmp);
    (v[v.len() / 2 - 1] + v[v.len() / 2]) / 2.0
}

/// How much a drum fill counts towards the bar phase, per fill (one capped entrance counts 1).
const FILL_WEIGHT: f64 = 0.5;

/// Drum fills: runs of one to four beats with at least two more mid/high onsets (strength 0.2 or more) each than the
/// passage's usual beat, followed by a beat back to normal, where fills lead (the next bar's 1). Returns per beat how
/// strongly it ends a fill (0..1, by how far the last fill beat stands above the beat after it) and whether it is part of
/// one. Counts from just before each beat (the tracker's beats run early).
fn fill_ends(beats: &[f64], detected: &[onsets::Onset]) -> (Vec<f64>, Vec<bool>) {
    let n = beats.len();
    let hits: Vec<f64> = detected.iter().filter(|o| o.band > 0 && o.strength >= 0.2).map(|o| o.time_ms).collect();
    let count = |from: f64, to: f64| (hits.partition_point(|t| *t < to - 10.0) - hits.partition_point(|t| *t < from - 10.0)) as f64;
    let density: Vec<f64> = (0..n).map(|i| count(beats[i], beats.get(i + 1).copied().unwrap_or(beats[i] + (beats[i] - beats[i.max(1) - 1])))).collect();
    let usual = percentile(density.clone(), 0.5);
    let dense: Vec<bool> = density.iter().map(|d| *d >= usual + 2.0).collect();
    let (mut ends, mut in_fill) = (vec![0.0; n], vec![false; n]);
    let mut i = 0;
    while i < n {
        if !dense[i] {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < n && dense[j] {
            j += 1;
        }
        if j - i <= 4 && j < n {
            let excess = density[j - 1] - usual.max(density[j]);
            ends[j] = ((excess - 1.0) / 3.0).clamp(0.0, 1.0);
            in_fill[i..j].iter_mut().for_each(|f| *f = true);
        }
        i = j;
    }
    (ends, in_fill)
}

#[cfg(test)]
pub(super) fn analyze(samples: &[f32], sample_rate: u32, bar_starts: &[f64], beats: &[f64], detected: &[onsets::Onset]) -> Analysis {
    analyze_beats(samples, sample_rate, bar_starts, beats, detected, BeatMode::Classic)
}

fn analyze_beats(samples: &[f32], sample_rate: u32, bar_starts: &[f64], beats: &[f64], detected: &[onsets::Onset], beat: BeatMode) -> Analysis {
    let mut repair = (beat == BeatMode::Checked).then(BeatRepair::default);
    let (bar_starts, beats) = regrid(samples, f64::from(sample_rate), bar_starts, beats, detected, repair.as_mut());
    Analysis { repair, ..analyze_bars(samples, sample_rate, &bar_starts, &beats, detected) }
}

/// The analysis on bars taken as given (a sequence's Beat Grid, B127): no regrid.
pub(super) fn analyze_bars(samples: &[f32], sample_rate: u32, bar_starts: &[f64], beats: &[f64], detected: &[onsets::Onset]) -> Analysis {
    let sr = f64::from(sample_rate);
    let bars = bars(samples, sr, bar_starts, beats);
    let starts: Vec<f64> = bars.iter().map(|b| b.start).collect();
    let grid = onsets::slot_grid(&starts, detected);
    let (chroma, shape) = bar_spectra(samples, sr, &bars);
    let s = similarity(&bars, &chroma, &shape, &grid);
    let n = bars.len();
    // Repeats are judged against the song's own spread: well above its typical bar pair, and never below 0.75.
    let windows: Vec<f64> = (0..n).flat_map(|i| (0..(i + 1).saturating_sub(REPEAT_BARS)).map(move |j| (i, j))).map(|(i, j)| window(&s, i, j, REPEAT_BARS)).collect();
    let threshold = percentile(windows, 0.85).max(0.75);
    // A bar repeats an earlier bar at least REPEAT_BARS back (so a steady passage doesn't just repeat itself). Among
    // near-equal matches it continues the previous bar's run, else takes the first occurrence.
    let mut repeat_of: Vec<Option<(usize, f64)>> = Vec::with_capacity(n);
    for i in 0..n {
        let scores: Vec<(usize, f64)> = (0..(i + 1).saturating_sub(REPEAT_BARS)).map(|j| (j, window(&s, i, j, REPEAT_BARS))).collect();
        let best = scores.iter().map(|x| x.1).fold(f64::MIN, f64::max);
        let near = |j: usize| scores.get(j).is_some_and(|x| x.1 >= best - 0.02);
        let previous = i.checked_sub(1).and_then(|p| repeat_of[p]).map(|(k, _)| k + 1);
        let pick = previous.filter(|k| near(*k)).or_else(|| scores.iter().position(|x| x.1 >= best - 0.02));
        repeat_of.push(pick.map(|j| scores[j]).filter(|(_, v)| *v >= threshold));
    }
    let mut repeats = Vec::new();
    let mut i = 0;
    while i < n {
        let Some((j, _)) = repeat_of[i] else {
            i += 1;
            continue;
        };
        let mut len = 1;
        while i + len < n && repeat_of[i + len].is_some_and(|(k, _)| k == j + len) {
            len += 1;
        }
        if len >= REPEAT_BARS {
            repeats.push((i, len, j, window(&s, i, j, len)));
        }
        i += len;
    }
    // Whole sections are alike at a slightly looser bar: onset strengths shift with what comes before (a quiet verse
    // after a loud chorus), which a bar-for-bar repeat would not forgive.
    let group_threshold = (threshold - 0.08).max(0.72);
    let sections = if n == 0 { Vec::new() } else { sections(&s, &bars, &grid, &boundaries(&novelty(&s, &bars)), group_threshold) };
    let tempo_map = tempo_map(&bars);
    Analysis { bars, grid, repeat_of, repeats, sections, tempo_map, repair: None }
}

/// Onsets at most this far from a 16th of music_rhythm's grid are moved onto it (onsetMode "aligned").
const SNAP_MS: f64 = 5.0;
/// "Near the grid" for the alignment measure, as the benchmark (B125) counts it.
const NEAR_GRID_MS: f64 = 8.0;
/// A band is only snapped when it follows the grid this much better than chance.
const SNAP_CONFIDENCE: f64 = 0.25;

/// How one band's onsets sit on the 16th grid, measured before snapping.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct BandAlignment {
    /// Onsets on or after the first bar.
    pub onsets: usize,
    /// Within NEAR_GRID_MS of a 16th.
    pub near: usize,
    pub snapped: usize,
    /// Median signed offset from the nearest 16th (positive = late).
    pub median_offset: f64,
    /// 0..1: how much more often than chance the band's onsets fall near a 16th ((near share - chance) / (1 - chance)).
    pub confidence: f64,
}

/// What aligned mode did: per onset (parallel to the onsets) the snap in ms, each band's alignment, and the median move
/// of the beats when the grid was re-phased.
pub(super) struct Aligned {
    pub shifts: Vec<f64>,
    pub bands: [BandAlignment; 3],
    pub grid_shift: f64,
}

/// How far a beat may be moved onto the onsets around it.
const REPHASE_MS: f64 = 30.0;

/// Vixen's tracker places beats on its analysis frames, about 15-25 ms ahead of the attacks (measured on synthetic songs
/// with exact beats, B92). Each beat moves by the median offset of the onsets (strength 0.2 or more, any band) within
/// REPHASE_MS of the 16ths of a grid anchored on that beat over two beats each side, when at least four are found.
/// Beats stay in order.
fn rephase(beats: &[f64], detected: &[onsets::Onset]) -> Vec<f64> {
    let mut out: Vec<f64> = beats
        .iter()
        .enumerate()
        .map(|(j, &beat)| {
            let lo = j.saturating_sub(2);
            let hi = (j + 2).min(beats.len() - 1);
            if hi == lo {
                return beat;
            }
            let period = (beats[hi] - beats[lo]) / (hi - lo) as f64;
            let step = period / 4.0;
            let (from, to) = (beat - 2.0 * period - REPHASE_MS, beat + 2.0 * period + REPHASE_MS);
            let first = detected.partition_point(|o| o.time_ms < from);
            let offsets: Vec<f64> = detected[first..]
                .iter()
                .take_while(|o| o.time_ms < to)
                .filter(|o| o.strength >= 0.2)
                .map(|o| {
                    let k = ((o.time_ms - beat) / step).round();
                    o.time_ms - (beat + k * step)
                })
                .filter(|d| d.abs() <= REPHASE_MS)
                .collect();
            if offsets.len() < 4 {
                beat
            } else {
                beat + percentile(offsets, 0.5)
            }
        })
        .collect();
    for i in 1..out.len() {
        if out[i] <= out[i - 1] {
            out[i] = beats[i].max(out[i - 1] + 1.0);
        }
    }
    out
}

/// Snaps onsets within SNAP_MS of a 16th of the bars onto it, in bands that follow the grid (SNAP_CONFIDENCE). Times
/// stay sorted (a move is far smaller than the gap between two onsets of a band; across bands, re-sorted).
pub(super) fn snap_onsets(bar_starts: &[f64], detected: &mut Vec<onsets::Onset>) -> Aligned {
    let offsets: Vec<Option<(f64, f64)>> = detected
        .iter()
        .map(|o| {
            let (bar, _, offset) = onsets::slot(bar_starts, o.time_ms)?;
            let length = bar_starts.get(bar + 1).map(|n| n - bar_starts[bar]).or_else(|| {
                let mut l: Vec<f64> = bar_starts.windows(2).map(|w| w[1] - w[0]).collect();
                l.sort_by(f64::total_cmp);
                l.get(l.len() / 2).copied()
            })?;
            Some((offset, length / onsets::SLOTS_PER_BAR as f64))
        })
        .collect();
    let mut bands = [BandAlignment::default(); 3];
    for (band, out) in bands.iter_mut().enumerate() {
        let mine: Vec<(f64, f64)> = detected.iter().zip(&offsets).filter(|(o, _)| o.band == band).filter_map(|(_, x)| *x).collect();
        if mine.is_empty() {
            continue;
        }
        out.onsets = mine.len();
        out.near = mine.iter().filter(|(off, _)| off.abs() <= NEAR_GRID_MS).count();
        out.median_offset = percentile(mine.iter().map(|x| x.0).collect(), 0.5);
        let chance = mine.iter().map(|(_, step)| (2.0 * NEAR_GRID_MS / step).min(1.0)).sum::<f64>() / mine.len() as f64;
        let share = out.near as f64 / mine.len() as f64;
        out.confidence = if chance >= 1.0 { 0.0 } else { ((share - chance) / (1.0 - chance)).clamp(0.0, 1.0) };
    }
    let mut shifts = vec![0.0; detected.len()];
    for (i, (o, x)) in detected.iter_mut().zip(&offsets).enumerate() {
        if let Some((offset, _)) = x {
            if offset.abs() <= SNAP_MS && bands[o.band].confidence >= SNAP_CONFIDENCE {
                o.time_ms -= offset;
                shifts[i] = -offset;
                bands[o.band].snapped += 1;
            }
        }
    }
    let mut order: Vec<usize> = (0..detected.len()).collect();
    order.sort_by(|a, b| detected[*a].time_ms.total_cmp(&detected[*b].time_ms));
    *detected = order.iter().map(|i| detected[*i].clone()).collect();
    let shifts = order.iter().map(|i| shifts[*i]).collect();
    Aligned { shifts, bands, grid_shift: 0.0 }
}

/// Onsets and the rhythm analysis in a mode: classic is detect + analyze; aligned detects with attack timing and the
/// quiet gate, analyzes, then snaps the onsets to the analysis's 16th grid and rebuilds the slot table from them.
pub(super) fn analyze_with(samples: &[f32], sample_rate: u32, bar_starts: &[f64], beats: &[f64], mode: onsets::Mode) -> (Vec<onsets::Onset>, Analysis, Option<Aligned>) {
    analyze_modes(samples, sample_rate, bar_starts, beats, mode, BeatMode::Classic)
}

/// analyze_with in a beat mode too: checked repairs the beats in regrid and re-phases them onto the onsets as aligned
/// mode does, leaving classic onsets as they are.
pub(super) fn analyze_modes(samples: &[f32], sample_rate: u32, bar_starts: &[f64], beats: &[f64], mode: onsets::Mode, beat: BeatMode) -> (Vec<onsets::Onset>, Analysis, Option<Aligned>) {
    let mut detected = onsets::detect_with(samples, sample_rate, mode.options());
    let mut analysis = analyze_beats(samples, sample_rate, bar_starts, beats, &detected, beat);
    if (mode == onsets::Mode::Classic && beat == BeatMode::Classic) || analysis.bars.is_empty() {
        return (detected, analysis, None);
    }
    // Re-phase the repaired beats onto the onsets, then rebuild the bars from them (bar indices, so sections and repeats,
    // stay as they are).
    let old_beats: Vec<f64> = analysis.bars.iter().flat_map(|b| b.beats.iter().copied()).collect();
    let mut all = old_beats.clone();
    all.extend(analysis.bars.iter().map(|b| b.start));
    let all = onsets::dedupe(all, 1.0);
    let moved = rephase(&all, &detected);
    let at = |t: f64| moved[all.partition_point(|x| *x < t - 0.5).min(moved.len() - 1)];
    let starts: Vec<f64> = analysis.bars.iter().map(|b| at(b.start)).collect();
    let grid_shift = percentile(all.iter().zip(&moved).map(|(a, b)| b - a).collect(), 0.5);
    let sr = f64::from(sample_rate);
    analysis.bars = bars(samples, sr, &starts, &moved);
    if let Some(r) = analysis.repair.as_mut() {
        r.beat_shift = grid_shift;
    }
    if mode == onsets::Mode::Classic {
        analysis.grid = onsets::slot_grid(&starts, &detected);
        return (detected, analysis, None);
    }
    let mut aligned = snap_onsets(&starts, &mut detected);
    aligned.grid_shift = grid_shift;
    analysis.grid = onsets::slot_grid(&starts, &detected);
    (detected, analysis, Some(aligned))
}

/// analyze_with on a Beat Grid (B127): its bars as given, never regridded or re-phased; aligned mode still times and
/// snaps the onsets to them.
pub(super) fn analyze_fixed(samples: &[f32], sample_rate: u32, bar_starts: &[f64], beats: &[f64], mode: onsets::Mode) -> (Vec<onsets::Onset>, Analysis, Option<Aligned>) {
    let mut detected = onsets::detect_with(samples, sample_rate, mode.options());
    let mut analysis = analyze_bars(samples, sample_rate, bar_starts, beats, &detected);
    if mode == onsets::Mode::Classic || analysis.bars.is_empty() {
        return (detected, analysis, None);
    }
    let aligned = snap_onsets(bar_starts, &mut detected);
    analysis.grid = onsets::slot_grid(bar_starts, &detected);
    (detected, analysis, Some(aligned))
}

/// gridAlignment, for the tools' output.
pub(super) fn alignment_json(aligned: &Aligned) -> Value {
    let mut out = serde_json::Map::new();
    for (band, name) in onsets::BANDS.iter().enumerate() {
        let b = &aligned.bands[band];
        out.insert((*name).into(), json!({"onsets":b.onsets,"within8ms":b.near,"snapped":b.snapped,"medianOffsetMs":round(b.median_offset, 1),"confidence":round(b.confidence, 2)}));
    }
    out.insert("beatShiftMs".into(), json!(round(aligned.grid_shift, 1)));
    Value::Object(out)
}

pub(super) const BEAT_REPAIR_FORMAT: &str = "beatMode checked: halfBeatMs = stretches [first, last moved beat] the tracker followed on the off-beat, moved half a beat onto the kick (the low band hit clearly harder on the half-beats for 32 beats or more); driftMs = stretches [first, last new beat] where the tracker drifted off a steady tempo and came back in step within 16 bars, refilled with even beats at that tempo; tempoCutsMs = beats where a tempo change starts a fresh bar count; unsureCountMs = beats after which the tracker lost the beat for a stretch whose number of beats is unsure, so the bar count starts afresh there: the bar around it may be short or long and the downbeats after it a beat or more off, check them (a stretch of a sure number of beats, such as a drum fill, keeps the count); fillDownbeats = downbeats that follow a drum fill (fills count towards which beat is 1); beatShiftMs = median move of the beats onto the onsets around them (the tracker's beats run 15-25 ms early). Beats, downbeats and the slot table in this result are the repaired ones.";

pub(super) const ALIGNMENT_FORMAT: &str = "onsetMode aligned: low-band onsets timed to the hit's 200-500 Hz attack (up to 30 ms earlier), low picks dropped where the bass is near silent, each beat moved (up to 30 ms) onto the onsets around it (the tracker's beats run 15-25 ms early; beatShiftMs is the median move, and downbeats/beats in this result are the moved ones), and onsets within 5 ms of a 16th of music_rhythm's bar grid moved onto it (only in bands whose confidence is 0.25 or more). gridAlignment per band, measured before snapping: onsets on or after the first bar, how many lie within 8 ms of a 16th, how many were snapped, the median offset from the nearest 16th (positive = late), and confidence 0..1 = how much more often than chance the band's onsets fall within 8 ms of a 16th.";

/// A band's 16 slots as text, a beat per group: a digit 1-9 for the strongest onset's strength in tenths (rounded up),
/// "." for none. "9... 3... 9.3. 3..." is a kick on every beat with offbeat fills.
pub(super) fn slot_text(slots: &[f64; onsets::SLOTS_PER_BAR]) -> String {
    grouped_text(slots, 4)
}

/// slot_text for any number of slots, a space after every `group`.
fn grouped_text(slots: &[f64], group: usize) -> String {
    let mut out = String::with_capacity(19);
    for (i, v) in slots.iter().enumerate() {
        if i > 0 && i % group == 0 {
            out.push(' ');
        }
        out.push(if *v <= 0.0 { '.' } else { char::from(b'0' + (v * 9.0).ceil().clamp(1.0, 9.0) as u8) });
    }
    out
}

/// Beat checks (B126): an onset counts as on a beat or half-beat when it lies this close to it.
const BEAT_WINDOW_MS: f64 = 20.0;
/// How far from a beat or half-beat an onset counts towards the song's beat lag.
const LAG_MS: f64 = 40.0;
/// Low and mid onsets at least this strong count as hits for the tempo-octave hint.
const HIT_STRENGTH: f64 = 0.3;

/// One bar's beat checks, from which the bar row's `checks` and the per-section summary are made.
#[derive(Clone, Debug, Default)]
struct BeatCheck {
    /// Per band: summed strength of onsets within BEAT_WINDOW_MS of a beat, and of a half-beat (the "and").
    on: [f64; 3],
    off: [f64; 3],
    /// Per band: onsets in the bar and how many lie within NEAR_GRID_MS of one of its 16ths.
    onsets: [usize; 3],
    near: [usize; 3],
    /// Beats in the bar; low+mid hits (HIT_STRENGTH or more) on a beat and on a half-beat; low+mid strength on the
    /// bar's odd beats (1 and 3) and even beats (2 and 4).
    beats: usize,
    /// The bar's (or bars') length, for the tracked tempo.
    length: f64,
    hits_on: usize,
    hits_between: usize,
    strong_beats: f64,
    weak_beats: f64,
    /// Per band: signed offsets from the nearest 16th, those within 30 ms (as the benchmark's median).
    offset: [Vec<f64>; 3],
}

impl BeatCheck {
    fn add(&mut self, o: &Self) {
        for b in 0..3 {
            self.on[b] += o.on[b];
            self.off[b] += o.off[b];
            self.onsets[b] += o.onsets[b];
            self.near[b] += o.near[b];
            self.offset[b].extend_from_slice(&o.offset[b]);
        }
        self.beats += o.beats;
        self.length += o.length;
        self.hits_on += o.hits_on;
        self.hits_between += o.hits_between;
        self.strong_beats += o.strong_beats;
        self.weak_beats += o.weak_beats;
    }

    /// How many times faster the music's beat likely is than the tracked one, None with too few hits:
    /// - 2 (the tracker found every other beat) when the tracked tempo is 100 BPM or less and the half-beats carry
    ///   about as many and as strong low/mid hits as the beats;
    /// - 0.5 (the tracker counts eighths) when it is 100 BPM or more, hardly anything falls between beats (at most a
    ///   fifth as many low/mid hits as on them) and beats 2 and 4 are clearly weaker than 1 and 3 (under 3/4): at a real
    ///   100+ BPM, bass and chords fill the "and"s (B125's songs: 0.33-0.6 hits between per hit on; Christmas Canon,
    ///   tracked at 133 for 66 BPM: 0.08-0.13);
    /// - 1 otherwise.
    fn octave(&self) -> Option<f64> {
        let n = self.beats.max(1) as f64;
        let (on, between) = (self.hits_on as f64 / n, self.hits_between as f64 / n);
        if on + between < 0.5 {
            return None;
        }
        let tempo = if self.length > 0.0 { n * 60_000.0 / self.length } else { 0.0 };
        let (beat, half) = (self.on[0] + self.on[1], self.off[0] + self.off[1]);
        let alike = half >= 0.75 * beat && half <= 1.33 * beat;
        Some(if tempo <= 100.0 && between >= 0.5 && between >= 0.8 * on && alike {
            2.0
        } else if tempo >= 100.0 && on >= 0.5 && between <= 0.2 * on && self.weak_beats < 0.75 * self.strong_beats {
            0.5
        } else {
            1.0
        })
    }

    /// on-beat vs off-beat balance in one band: -1 (all strength on the half-beats) .. 1 (all on the beats).
    fn balance(&self, band: usize) -> Option<f64> {
        let total = self.on[band] + self.off[band];
        (total > 0.0).then(|| (self.on[band] - self.off[band]) / total)
    }

    fn json(&self, section: bool) -> Value {
        let mut out = serde_json::Map::new();
        for (band, name) in onsets::BANDS.iter().enumerate() {
            let share = (self.onsets[band] > 0).then(|| round(self.near[band] as f64 / self.onsets[band] as f64, 2));
            let mut row = json!({
                "onBeat": round(self.on[band], 2),
                "offBeat": round(self.off[band], 2),
                "balance": self.balance(band).map(|v| round(v, 2)),
                "onsets": self.onsets[band],
                "onGrid": share,
            });
            if section && !self.offset[band].is_empty() {
                row["gridOffsetMs"] = json!(round(percentile(self.offset[band].clone(), 0.5), 1));
            }
            out.insert((*name).into(), row);
        }
        let n = self.beats.max(1) as f64;
        out.insert("hitsPerBeat".into(), json!(round(self.hits_on as f64 / n, 2)));
        out.insert("hitsBetweenBeats".into(), json!(round(self.hits_between as f64 / n, 2)));
        out.insert("octaveHint".into(), json!(self.octave()));
        out.insert("phase".into(), json!(self.phase()));
        Value::Object(out)
    }

    /// Whether the beats sit on the beat: the low band decides (the mid band when the low one has little in it); "off"
    /// when the half-beats carry clearly more strength (balance below -0.2), "on" above 0.2, else "unclear".
    fn phase(&self) -> &'static str {
        let band = if self.on[0] + self.off[0] >= 0.25 * (self.on[1] + self.off[1]) && self.on[0] + self.off[0] > 0.0 { 0 } else { 1 };
        match self.balance(band) {
            Some(v) if v > 0.2 => "on",
            Some(v) if v < -0.2 => "off",
            Some(_) => "unclear",
            None => "unknown",
        }
    }
}

/// The beats and the half-beats between them of one bar.
fn beat_points(bar: &Bar) -> (Vec<f64>, Vec<f64>) {
    let end = bar.start + bar.length;
    let beats: Vec<f64> = if bar.beats.is_empty() { vec![bar.start] } else { bar.beats.clone() };
    let halves = beats.iter().enumerate().map(|(i, b)| (b + beats.get(i + 1).copied().unwrap_or(end)) / 2.0).collect();
    (beats, halves)
}

/// How late the song's hits sit after its tracked beats and half-beats: the median signed offset of onsets (strength
/// 0.2 or more) within LAG_MS of one, or 0 with fewer than 16. Vixen's tracker runs 15-25 ms early (B92, B125), which
/// would push on-beat hits to the edge of BEAT_WINDOW_MS, so the checks measure around the beats moved by this.
fn beat_lag(bars: &[Bar], detected: &[onsets::Onset]) -> f64 {
    let mut points: Vec<f64> = bars.iter().flat_map(|b| {
        let (beats, halves) = beat_points(b);
        beats.into_iter().chain(halves)
    }).collect();
    points.sort_by(f64::total_cmp);
    let offsets: Vec<f64> = detected
        .iter()
        .filter(|o| o.strength >= 0.2)
        .filter_map(|o| {
            let i = points.partition_point(|p| *p < o.time_ms);
            [i.checked_sub(1), Some(i)].into_iter().flatten().filter_map(|k| points.get(k)).map(|p| o.time_ms - p).min_by(|a, b| a.abs().total_cmp(&b.abs()))
        })
        .filter(|d| d.abs() <= LAG_MS)
        .collect();
    if offsets.len() < 16 { 0.0 } else { percentile(offsets, 0.5) }
}

/// Beat checks for one bar, with its beats, half-beats and `slots` equal steps moved `lag` ms later: the onsets from
/// BEAT_WINDOW_MS before its (moved) downbeat to BEAT_WINDOW_MS before the next one (`detected` sorted by time).
fn beat_check(bar: &Bar, detected: &[onsets::Onset], lag: f64, slots: usize) -> BeatCheck {
    let bar = &Bar { start: bar.start + lag, length: bar.length, beats: bar.beats.iter().map(|b| b + lag).collect(), tempo: bar.tempo, db: bar.db };
    let end = bar.start + bar.length;
    let beats: Vec<f64> = if bar.beats.is_empty() { vec![bar.start] } else { bar.beats.clone() };
    let halves: Vec<f64> = beats.iter().enumerate().map(|(i, b)| (b + beats.get(i + 1).copied().unwrap_or(end)) / 2.0).collect();
    let near = |points: &[f64], t: f64| points.iter().position(|p| (t - p).abs() <= BEAT_WINDOW_MS);
    let step = bar.length / slots as f64;
    let mut c = BeatCheck { beats: beats.len(), length: bar.length, ..BeatCheck::default() };
    let (from, to) = (bar.start - BEAT_WINDOW_MS, end - BEAT_WINDOW_MS);
    let first = detected.partition_point(|o| o.time_ms < from);
    for o in detected[first..].iter().take_while(|o| o.time_ms < to) {
        let b = o.band;
        let k = ((o.time_ms - bar.start) / step).round().clamp(0.0, slots as f64);
        let offset = o.time_ms - (bar.start + k * step);
        c.onsets[b] += 1;
        if offset.abs() <= NEAR_GRID_MS {
            c.near[b] += 1;
        }
        if offset.abs() <= 30.0 {
            c.offset[b].push(offset);
        }
        let hit = b < 2 && o.strength >= HIT_STRENGTH;
        if let Some(i) = near(&beats, o.time_ms) {
            c.on[b] += o.strength;
            if b < 2 {
                if i % 2 == 0 { c.strong_beats += o.strength } else { c.weak_beats += o.strength }
            }
            c.hits_on += usize::from(hit);
        } else if near(&halves, o.time_ms).is_some() {
            c.off[b] += o.strength;
            c.hits_between += usize::from(hit);
        }
    }
    c
}

pub(super) const BEAT_CHECKS_FORMAT: &str = "beatChecks (B126), per bar row (checks) and per section (sectionChecks); measured on the onsets this call returns (onsetMode applies), from 20 ms before the downbeat to 20 ms before the next, around the beats moved beatLagMs later (the median offset of the song's onsets from its nearest beat or half-beat, within 40 ms: the tracker's beats run 15-25 ms early, aligned mode's already moved ones about 0). Per band low/mid/high: onBeat and offBeat = summed strength of onsets within 20 ms of a beat (beatsMs) and of a half-beat (the \"and\" between two beats); balance = (onBeat - offBeat) / (onBeat + offBeat), -1..1, null with neither; onsets in the bar; onGrid = share of them within 8 ms of the bar's equal steps, 16 or 12 as its slotsPerBar (also moved by beatLagMs) (null with none; chance is about 25-30% at these tempos; produced music typically scores 60-100% in the high band). hitsPerBeat / hitsBetweenBeats = low+mid onsets of strength 0.3+ on a beat / on a half-beat, per beat. octaveHint = how many times faster the music's beat likely is than the tracked one: 2 when the tracked tempo is 100 BPM or less and half-beats get about as many and as strong low/mid hits as beats; 0.5 when it is 100 BPM or more, hardly anything falls between beats (hitsBetweenBeats at most a fifth of hitsPerBeat) and beats 2 and 4 are clearly weaker than 1 and 3; 1 otherwise; null with too few hits. A hint, steadier per section than per bar; a ballad's beat can be read either way. phase = on / off / unclear from the low band's balance (the mid band's when the low band has under a quarter of the mid band's strength) beyond +-0.2, unknown with no onsets. sectionChecks sum a section's bars (those in rangeMs) and add gridOffsetMs per band (median signed offset from the nearest step of onsets within 30 ms, positive = late).";

pub(super) fn round(v: f64, places: i32) -> f64 {
    (v * 10f64.powi(places)).round() / 10f64.powi(places)
}

/// The media to analyse.
pub(super) fn source(a: &Value, shared: Option<&Arc<Mutex<SequenceSession>>>) -> Result<String, String> {
    match (a.get("media"), shared) {
        (Some(_), _) => filename(a, "media"),
        (None, Some(s)) => Ok(sequence_audio(&s.lock()).ok_or("The sequence has no audio; pass media, a profile Media filename")?),
        (None, None) => Err("Pass media (a profile Media filename) or sequenceId".into()),
    }
}

pub(super) struct Run {
    media: String,
    pub audio: vixen_audio::AudioClip,
    pub duration: f64,
    pub detected: Vec<onsets::Onset>,
    pub analysis: Analysis,
    aligned: Option<Aligned>,
}

fn run(core: &AppCore, media: &str, mode: onsets::Mode, beat: BeatMode) -> Result<Run, String> {
    let audio = analysis_audio(core, media)?;
    let duration = audio.duration().total_ms();
    let (_, bar_starts, beats) = track(&audio)?;
    let (detected, analysis, aligned) = analyze_modes(audio.mono(), audio.sample_rate(), &bar_starts, &beats, mode, beat);
    if analysis.bars.is_empty() {
        return Err("No bars were detected in this media (too short, or no steady beat)".into());
    }
    Ok(Run { media: media.into(), audio, duration, detected, analysis, aligned })
}

/// run on a sequence's Beat Grid (B127) when it has one for this media, else on the tracker.
pub(super) fn run_on(core: &AppCore, media: &str, mode: onsets::Mode, beat: BeatMode, grid: Option<&beat_grid::Grid>) -> Result<Run, String> {
    let Some(grid) = grid else { return run(core, media, mode, beat) };
    let audio = analysis_audio(core, media)?;
    let duration = audio.duration().total_ms();
    let (detected, analysis, aligned) = analyze_fixed(audio.mono(), audio.sample_rate(), &grid.bar_starts(), &grid.beats, mode);
    if analysis.bars.is_empty() {
        return Err("The sequence's Beat Grid has fewer than two bars (marks with text 1)".into());
    }
    Ok(Run { media: media.into(), audio, duration, detected, analysis, aligned })
}

/// The bar starts and beats music_rhythm reports for media without a Beat Grid, for sequence_beat_grid to write.
pub(super) fn tracked_grid(core: &AppCore, media: &str, mode: onsets::Mode, beat: BeatMode) -> Result<(Vec<f64>, Vec<f64>), String> {
    let bars = run(core, media, mode, beat)?.analysis.bars;
    Ok((bars.iter().map(|b| b.start).collect(), bars.iter().flat_map(|b| b.beats.iter().copied()).collect()))
}

/// 1-based number of the bar containing a time (0 before the first downbeat).
fn bar_at(bars: &[Bar], time: f64) -> usize {
    bars.partition_point(|b| b.start <= time + 0.5)
}

fn sections_from_marks(collection: &MarkCollection, bars: &[Bar], length: f64) -> Vec<Value> {
    let mut marks: Vec<&Mark> = collection.marks.iter().collect();
    marks.sort_by(|a, b| a.start_time.total_ms().total_cmp(&b.start_time.total_ms()));
    marks
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let start = m.start_time.total_ms();
            let end = marks.get(i + 1).map_or(length, |n| n.start_time.total_ms());
            json!({"name":m.text,"startMs":start,"endMs":end,"startBar":bar_at(bars, start),"source":"marks"})
        })
        .collect()
}

fn estimated_sections(analysis: &Analysis, duration: f64) -> Vec<Value> {
    let bars = &analysis.bars;
    analysis
        .sections
        .iter()
        .enumerate()
        .map(|(i, s)| {
            // The first section starts at 0 so a pickup before the first downbeat belongs to it.
            let start = if i == 0 { 0.0 } else { bars[s.bars.0].start };
            let end = bars.get(s.bars.1).map_or(duration, |b| b.start);
            json!({"name":s.label,"kind":s.kind,"group":s.group.to_string(),"startMs":round(start, 0),"endMs":round(end, 0),"startBar":s.bars.0 + 1,"endBar":s.bars.1,"levelDb":round(s.db, 1),"source":"estimate"})
        })
        .collect()
}

/// The song's sections: the sequence's "Sections" marks when it has them, else the estimate.
pub(super) fn named_sections(shared: Option<&Arc<Mutex<SequenceSession>>>, analysis: &Analysis, duration: f64) -> Vec<Value> {
    let marked = shared.and_then(|s| {
        let s = s.lock();
        let length = s.length().total_ms();
        s.marks().iter().find(|c| c.name == SECTIONS && !c.marks.is_empty()).map(|c| sections_from_marks(c, &analysis.bars, length))
    });
    marked.unwrap_or_else(|| estimated_sections(analysis, duration))
}

/// music_rhythm, on `shared` when the call names a sequence.
pub(super) fn music_rhythm(core: &AppCore, a: &Value, shared: Option<&Arc<Mutex<SequenceSession>>>) -> Result<Value, String> {
    let media = source(a, shared)?;
    let mode = onsets::Mode::from_args(a)?;
    let beat = BeatMode::from_args(a)?;
    let asked = subdivision::from_args(a)?;
    let grid = shared.filter(|_| a["trackedBeats"] != true).and_then(|s| beat_grid::for_media(&s.lock(), &media));
    let Run { audio, duration, detected, analysis, aligned, .. } = run_on(core, &media, mode, beat, grid.as_ref())?;
    let include = |part: &str| a.get("include").and_then(Value::as_array).is_none_or(|l| l.iter().any(|v| v == part));
    let (from, to) = match a.get("rangeMs").and_then(Value::as_array) {
        Some(r) => (r[0].as_f64().unwrap_or(0.0), r[1].as_f64().unwrap_or(f64::MAX)),
        None => (0.0, f64::MAX),
    };
    if from >= to {
        return Err("rangeMs must be [startMs, endMs] with startMs < endMs".into());
    }
    let bars = &analysis.bars;
    let collection_name = if a.get("sectionsCollection").is_some() { string(a, "sectionsCollection")? } else { SECTIONS };
    let marked = shared.and_then(|s| {
        let s = s.lock();
        let length = s.length().total_ms();
        s.marks().iter().find(|c| c.name == collection_name && !c.marks.is_empty()).map(|c| sections_from_marks(c, bars, length))
    });
    let sections = marked.unwrap_or_else(|| estimated_sections(&analysis, duration));
    let section_of = |bar: usize| {
        let start = bars[bar].start;
        sections.iter().rev().find(|s| s["startMs"].as_f64().is_some_and(|t| t <= start + 0.5)).map(|s| s["name"].clone()).unwrap_or(Value::Null)
    };
    let loudness = loudness_scale(bars);
    let in_range = |t: f64| t >= from && t < to;
    let mut out = json!({
        "media": media,
        "durationMs": round(duration, 0),
        "assumedBeatsPerBar": 4,
        "barCount": bars.len(),
        "firstDownbeatMs": round(bars[0].start, 1),
        "tempoMap": analysis.tempo_map.iter().map(|(bar, bpm)| json!({"bar":bar + 1,"timeMs":round(bars[*bar].start, 0),"bpm":round(*bpm, 1)})).collect::<Vec<_>>(),
        "beatSource": if grid.is_some() { beat_grid::BEAT_GRID } else { "tracker" },
    });
    let lag = beat_lag(bars, &detected);
    let starts: Vec<f64> = sections.iter().map(|s| s["startMs"].as_f64().unwrap_or(0.0)).collect();
    let split = subdivision::pick(bars, &starts, &detected, asked);
    let shown = |b: &Bar| in_range(b.start) || in_range(b.start + b.length - 1.0);
    if include("bars") || include("sections") {
        let names: Vec<Value> = sections.iter().map(|s| s["name"].clone()).collect();
        out["subdivision"] = split.json(&names, |i| shown(&bars[i]));
        out["subdivisionFormat"] = json!(subdivision::FORMAT);
    }
    let checks: Option<Vec<BeatCheck>> = a.get("beatChecks").and_then(Value::as_bool).unwrap_or(false).then(|| bars.iter().zip(&split.bars).map(|(b, slots)| beat_check(b, &detected, lag, *slots)).collect());
    if include("bars") {
        let twelve = split.bars.contains(&12).then(|| subdivision::slot_grid(bars, &detected, 12));
        out["bars"] = json!(bars
            .iter()
            .enumerate()
            .filter(|(_, b)| shown(b))
            .map(|(i, b)| {
                let slots = split.bars[i];
                let text = |band: usize| match &twelve {
                    Some(grid) if slots == 12 => grouped_text(&grid[i][band], subdivision::group(12, b.beats.len())),
                    _ => slot_text(&analysis.grid[i][band]),
                };
                let mut row = json!({
                    "bar": i + 1,
                    "downbeatMs": round(b.start, 1),
                    "lengthMs": round(b.length, 1),
                    "tempoBpm": round(b.tempo, 1),
                    "beatsMs": b.beats.iter().map(|t| round(*t, 1)).collect::<Vec<_>>(),
                    "slotsPerBar": slots,
                    "low": text(0), "mid": text(1), "high": text(2),
                    "levelDb": round(b.db, 1),
                    "loudness": loudness(b.db),
                    "section": section_of(i),
                });
                if let Some((j, v)) = analysis.repeat_of[i] {
                    row["repeatOf"] = json!(j + 1);
                    row["repeatSimilarity"] = json!(round(v, 2));
                }
                if let Some(c) = &checks {
                    row["checks"] = c[i].json(false);
                }
                row
            })
            .collect::<Vec<_>>());
        out["slotFormat"] = json!("low/mid/high: the bar's equal slots in beat groups, 16 (4 per beat) or 12 (3 per beat; 4 in a bar of three beats) as the row's slotsPerBar; digit 1-9 = strongest onset in that slot (strength 0..1, in ninths rounded up), . = none. loudness 0..1 spans the song's quietest 5% to loudest 5% of bars.");
    }
    if include("onsets") {
        let min = a.get("minStrength").and_then(Value::as_f64).unwrap_or(0.0);
        let mut bands = serde_json::Map::new();
        for (band, name) in onsets::BANDS.iter().enumerate() {
            let list: Vec<Value> = detected
                .iter()
                .filter(|o| o.band == band && o.strength >= min && in_range(o.time_ms))
                .map(|o| json!([round(o.time_ms, 0), round(o.strength, 2)]))
                .collect();
            bands.insert((*name).into(), json!(list));
        }
        out["onsets"] = Value::Object(bands);
        if let Some(aligned) = &aligned {
            let mut shifts = serde_json::Map::new();
            for (band, name) in onsets::BANDS.iter().enumerate() {
                let list: Vec<Value> = detected
                    .iter()
                    .zip(&aligned.shifts)
                    .filter(|(o, _)| o.band == band && o.strength >= min && in_range(o.time_ms))
                    .map(|(_, s)| json!(round(*s, 1)))
                    .collect();
                shifts.insert((*name).into(), json!(list));
            }
            out["onsetShiftMs"] = Value::Object(shifts);
        }
        out["onsetFormat"] = json!("Per band, [timeMs, strength 0..1]; low <200 Hz, mid 200-2000 Hz, high >2000 Hz. Timed on a 1 ms band envelope, typically within 10 ms of the attack.");
    }
    if include("drums") {
        let repeat = a.get("drumRepeatBars").and_then(Value::as_u64).map_or(drums::REPEAT_BARS, |n| n as usize);
        let found = drums::find(audio.mono(), audio.sample_rate(), bars, &split.bars, lag, &detected, repeat);
        out["drums"] = found.json(bars, &split.bars, |i| shown(&bars[i]), in_range);
        out["drumsFormat"] = json!(drums::FORMAT);
    }
    if let Some(aligned) = &aligned {
        out["onsetMode"] = json!("aligned");
        out["gridAlignment"] = alignment_json(aligned);
        out["gridAlignmentFormat"] = json!(ALIGNMENT_FORMAT);
    }
    if let Some(r) = &analysis.repair {
        out["beatMode"] = json!("checked");
        out["beatRepair"] = json!({
            "halfBeatMs": r.half_beat.iter().map(|(a, b)| json!([round(*a, 0), round(*b, 0)])).collect::<Vec<_>>(),
            "driftMs": r.drift.iter().map(|(a, b)| json!([round(*a, 0), round(*b, 0)])).collect::<Vec<_>>(),
            "tempoCutsMs": r.tempo_cuts.iter().map(|t| round(*t, 0)).collect::<Vec<_>>(),
            "unsureCountMs": r.unsure_count.iter().map(|t| round(*t, 0)).collect::<Vec<_>>(),
            "fillDownbeats": r.fills,
            "beatShiftMs": round(r.beat_shift, 1),
        });
        out["beatRepairFormat"] = json!(BEAT_REPAIR_FORMAT);
    } else if beat == BeatMode::Classic && grid.is_none() {
        out["beatMode"] = json!("classic");
    }
    if include("energy") {
        let step = a.get("energyStepMs").and_then(Value::as_f64).unwrap_or(250.0);
        let samples = audio.mono();
        let per = ((step / 1000.0 * f64::from(audio.sample_rate())).round() as usize).max(1);
        let first = (from.min(duration) / step) as usize;
        let values: Vec<f64> = samples
            .chunks(per)
            .enumerate()
            .skip(first)
            .take_while(|(i, _)| (*i as f64 * step) < to)
            .map(|(_, c)| round(db(c.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / c.len() as f64), 1))
            .collect();
        out["energy"] = json!({"startMs": first as f64 * step, "stepMs": step, "db": values});
        // B128: the same blocks per band, so a band dropping out (the low band in a breakdown) shows before its onsets
        // are trusted.
        if a.get("energyBands").and_then(Value::as_bool).unwrap_or(false) {
            let power = onsets::band_power(&samples, f64::from(audio.sample_rate()), per);
            let mut bands = serde_json::Map::new();
            for (name, curve) in onsets::BANDS.iter().zip(power) {
                let list: Vec<f64> = curve.into_iter().skip(first).take(values.len()).map(|p| round(db(p), 1)).collect();
                bands.insert((*name).into(), json!(list));
            }
            out["energy"]["bands"] = Value::Object(bands);
        }
    }
    if let Some(checks) = &checks {
        // Per section (or the whole song without sections), over the section's bars in range.
        let spans: Vec<(Value, f64, f64)> = if sections.is_empty() {
            vec![(Value::Null, 0.0, f64::MAX)]
        } else {
            sections.iter().map(|s| (s["name"].clone(), s["startMs"].as_f64().unwrap_or(0.0), s["endMs"].as_f64().unwrap_or(f64::MAX))).collect()
        };
        out["sectionChecks"] = json!(spans
            .iter()
            .filter_map(|(name, start, end)| {
                let mine: Vec<usize> = (0..bars.len())
                    .filter(|i| bars[*i].start >= start - 0.5 && bars[*i].start < *end - 0.5)
                    .filter(|i| in_range(bars[*i].start) || in_range(bars[*i].start + bars[*i].length - 1.0))
                    .collect();
                let mut total = BeatCheck::default();
                mine.iter().for_each(|i| total.add(&checks[*i]));
                let mut row = total.json(true);
                let (first, last) = (*mine.first()?, *mine.last()?);
                row["section"] = name.clone();
                row["bars"] = json!([first + 1, last + 1]);
                Some(row)
            })
            .collect::<Vec<_>>());
        out["beatLagMs"] = json!(round(lag, 1));
        out["beatChecksFormat"] = json!(BEAT_CHECKS_FORMAT);
    }
    if include("sections") {
        out["sections"] = json!(sections);
        out["sectionMethod"] = json!(if sections.first().is_some_and(|s| s["source"] == "marks") {
            format!("Read from the sequence's \"{collection_name}\" mark collection (each mark's text is a section name).")
        } else {
            "Estimate: boundaries where harmony, sound, rhythm or level change (novelty over bar similarity, aligned to 4-bar phrases); alike sections share a group letter; names are heuristic (unrepeated or short quiet ends = intro/outro, loudest repeated group = chorus, other repeated = verse, rest = bridge; drop = a loud, low-heavy burst after a much quieter section). Check them by ear; write corrected ones with sequence_section_marks.".into()
        });
    }
    if include("repeats") {
        out["repeats"] = json!(analysis
            .repeats
            .iter()
            .filter(|(i, len, _, _)| in_range(bars[*i].start) || in_range(bars[i + len - 1].start))
            .map(|(i, len, j, v)| json!({"bars":[i + 1, i + len],"sameAs":[j + 1, j + len],"similarity":round(*v, 2)}))
            .collect::<Vec<_>>());
    }
    Ok(out)
}

/// The times of the song's onsets at least `min` strong, sorted: the notes render_analyze's room report measures against.
pub(super) fn song_notes(core: &AppCore, media: &str, min: f64) -> Result<Vec<f64>, String> {
    let audio = analysis_audio(core, media)?;
    let mut notes: Vec<f64> = onsets::detect(audio.mono(), audio.sample_rate()).into_iter().filter(|o| o.strength >= min).map(|o| o.time_ms).collect();
    notes.sort_by(f64::total_cmp);
    Ok(notes)
}

/// The song's bars for render_analyze's bar report and preview_sheet byBar (#78), as music_rhythm reads them by default
/// (on the sequence's Beat Grid when it has one), moved by `offset` ms, with the strongest note on each step.
pub(super) fn song_bars(core: &AppCore, shared: &Arc<Mutex<SequenceSession>>, offset: f64) -> Result<Vec<SongBar>, String> {
    let (media, grid, marked) = {
        let s = shared.lock();
        let media = sequence_audio(&s).ok_or("The sequence has no audio in the profile's Media folder, so it has no bars")?;
        let grid = beat_grid::for_media(&s, &media);
        (media, grid, s.marks().iter().find(|c| c.name == SECTIONS && !c.marks.is_empty()).cloned())
    };
    let Run { duration, detected, analysis, .. } = run_on(core, &media, onsets::Mode::default(), BeatMode::default(), grid.as_ref())?;
    let bars = &analysis.bars;
    let sections = marked.map_or_else(|| estimated_sections(&analysis, duration), |c| sections_from_marks(&c, bars, duration));
    let starts: Vec<f64> = sections.iter().map(|s| s["startMs"].as_f64().unwrap_or(0.0)).collect();
    let split = subdivision::pick(bars, &starts, &detected, None);
    // The notes on the moved grid.
    let moved: Vec<onsets::Onset> = detected.iter().map(|o| onsets::Onset { time_ms: o.time_ms - offset, ..o.clone() }).collect();
    let grids = [16, 12].map(|slots| (slots, split.bars.contains(&slots).then(|| subdivision::slot_grid(bars, &moved, slots))));
    let loudness = loudness_scale(bars);
    Ok(bars
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let slots = split.bars[i];
            let bands = &grids.iter().find(|g| g.0 == slots).and_then(|g| g.1.as_ref()).expect("a grid for every bar's slots")[i];
            SongBar {
                number: i + 1,
                start: b.start + offset,
                length: b.length,
                group: subdivision::group(slots, b.beats.len()),
                notes: (0..slots).map(|k| bands.iter().map(|band| band[k]).fold(0.0, f64::max)).collect(),
                db: b.db,
                loudness: loudness(b.db),
                section: sections.iter().rev().find(|s| s["startMs"].as_f64().is_some_and(|t| t <= b.start + 0.5)).map_or(Value::Null, |s| s["name"].clone()),
            }
        })
        .collect())
}

/// A bar's level as 0 to 1, from the song's quietest 5% of bars to its loudest 5%.
fn loudness_scale(bars: &[Bar]) -> impl Fn(f64) -> f64 {
    let mut levels: Vec<f64> = bars.iter().map(|b| b.db).collect();
    levels.sort_by(f64::total_cmp);
    let (quiet, loud) = (levels[levels.len() * 5 / 100], levels[levels.len() * 95 / 100]);
    move |d| round(((d - quiet) / (loud - quiet).max(1.0)).clamp(0.0, 1.0), 2)
}

/// A song's music grid for porting old sequences (B79): every bar split into `per_bar` equal slots (16 for the 16ths of
/// music_rhythm's slot table, 8, 4 for beats, 1 for downbeats), from the same repaired downbeats (music_rhythm's default
/// beatMode), extended back to 0 at the first bar's spacing. Sorted.
pub(super) fn grid_points(core: &AppCore, media: &str, per_bar: usize) -> Result<Vec<f64>, String> {
    Ok(bar_grid(&run(core, media, onsets::Mode::Classic, BeatMode::default())?.analysis.bars, per_bar))
}

/// grid_points on a Beat Grid (B127), which needs no audio.
pub(super) fn beat_grid_points(grid: &beat_grid::Grid, per_bar: usize) -> Vec<f64> {
    bar_grid(&bars(&[], 1.0, &grid.bar_starts(), &grid.beats), per_bar)
}

fn bar_grid(bars: &[Bar], per_bar: usize) -> Vec<f64> {
    let Some(first) = bars.first() else { return Vec::new() };
    let step0 = first.length / per_bar as f64;
    let mut points: Vec<f64> = (1..).map(|k| first.start - step0 * k as f64).take_while(|t| *t >= -0.5).collect();
    points.reverse();
    for bar in bars {
        points.extend((0..per_bar).map(|k| bar.start + bar.length * k as f64 / per_bar as f64));
    }
    if let Some(last) = bars.last() {
        points.push(last.start + last.length);
    }
    points.sort_by(f64::total_cmp);
    points
}

pub(super) fn section_marks<'a>(core: &'a AppCore, shared: &Arc<Mutex<SequenceSession>>, a: &Value, agent: bool, gate: &mut Gate<'a>) -> Result<Value, String> {
    let name = if a.get("collection").is_some() { string(a, "collection")? } else { SECTIONS };
    let given = a.get("sections").and_then(Value::as_array);
    let needs_audio = given.is_none_or(|list| list.iter().any(|s| s.get("bar").is_some()));
    let analysed = if needs_audio {
        let media = match a.get("media") {
            Some(_) => filename(a, "media")?,
            None => sequence_audio(&shared.lock()).ok_or("The sequence has no audio; pass media, or give every section a startMs")?,
        };
        let grid = beat_grid::for_media(&shared.lock(), &media);
        // Bars as music_rhythm numbers them by default.
        Some(analyse_to_edit(core, shared, agent, gate, || run_on(core, &media, onsets::Mode::Classic, BeatMode::default(), grid.as_ref()))?)
    } else {
        None
    };
    let mut wanted: Vec<(f64, String)> = match given {
        Some(list) => list
            .iter()
            .map(|s| {
                let label = string(s, "name")?.to_string();
                let start = match (s.get("startMs").and_then(Value::as_f64), s.get("bar").and_then(Value::as_u64)) {
                    (Some(t), None) => t,
                    (None, Some(bar)) => {
                        let bars = &analysed.as_ref().unwrap().analysis.bars;
                        bars.get((bar as usize).wrapping_sub(1)).ok_or(format!("bar {bar} is outside 1..{}", bars.len()))?.start.round()
                    }
                    _ => return Err(format!("section \"{label}\": give exactly one of startMs or bar")),
                };
                Ok((start, label))
            })
            .collect::<Result<_, String>>()?,
        None => {
            let run = analysed.as_ref().unwrap();
            estimated_sections(&run.analysis, run.duration)
                .iter()
                .map(|s| (s["startMs"].as_f64().unwrap(), s["name"].as_str().unwrap().to_string()))
                .collect()
        }
    };
    wanted.sort_by(|x, y| x.0.total_cmp(&y.0));
    if wanted.windows(2).any(|w| w[1].0 - w[0].0 < 1.0) {
        return Err("Two sections start at the same time".into());
    }
    let mut s = shared.lock();
    let length = s.length().total_ms();
    if given.is_none() {
        // An estimate covers the whole song; a sequence shorter than its media gets the sections that start in it.
        wanted.retain(|(t, _)| *t < length);
    }
    if let Some((start, label)) = wanted.iter().find(|(t, _)| *t >= length) {
        return Err(format!("section \"{label}\" starts at {start} ms, at or after the sequence end ({length} ms)"));
    }
    let marks: Vec<Mark> = wanted
        .iter()
        .enumerate()
        .map(|(i, (start, label))| {
            let end = wanted.get(i + 1).map_or(length, |n| n.0);
            let mut mark = Mark::new(TimeSpan::from_ms(*start));
            mark.duration = TimeSpan::from_ms((end - start).max(1.0));
            mark.text = label.clone();
            mark
        })
        .collect();
    let mut old = s.marks().to_vec();
    let mut collections = old.clone();
    let id = match collections.iter_mut().find(|c| c.name == name) {
        Some(existing) => {
            if a["replace"] == false {
                return Err(format!("A mark collection named \"{name}\" exists; pass replace:true or another collection name"));
            }
            existing.marks = marks;
            existing.sort_marks();
            existing.id
        }
        None => {
            let mut collection = MarkCollection::default();
            collection.name = name.to_string();
            collection.decorator.color = Color::rgb(240, 190, 60);
            collection.marks = marks;
            collection.sort_marks();
            // Undo restores marks into collections it knows and never removes a collection, so it gets the new one empty.
            old.push(MarkCollection { marks: Vec::new(), ..collection.clone() });
            let id = collection.id;
            collections.push(collection);
            id
        }
    };
    s.set_marks(collections);
    record(&mut s, "Section marks", UndoAction::MarksChanged { label: "Section marks".into(), marks: old }, agent);
    let bars = analysed.as_ref().map(|r| &r.analysis.bars);
    Ok(json!({
        "collectionId": id.to_string(),
        "name": name,
        "source": if given.is_some() { "given" } else { "estimate" },
        "media": analysed.as_ref().map(|r| r.media.clone()),
        "sections": wanted.iter().enumerate().map(|(i, (start, label))| {
            let mut item = json!({"name":label,"startMs":start,"endMs":wanted.get(i + 1).map_or(length, |n| n.0)});
            if let Some(bars) = bars {
                item["startBar"] = json!(bar_at(bars, *start));
            }
            item
        }).collect::<Vec<_>>(),
    }))
}

pub(super) const RHYTHM_DESCRIPTION: &str = "Rhythm analysis of profile media (media) or a sequence's audio (sequenceId), for planning a show by bar. Returns: tempoMap (tempo segments; a change is a move of more than 4% that lasts), firstDownbeatMs, and bars: one row per bar (bar numbers from 1 at the first downbeat; 4/4 assumed) with downbeatMs, lengthMs, tempoBpm, beatsMs, slotsPerBar and the onset table as text per band (low/mid/high, e.g. \"9... 3... 9.3. 3...\" on 16 slots or \"9.3 33. 9.3 33.\" on 12: a digit 1-9 for the strongest hit in that slot, . for none), levelDb and loudness 0..1, its section, and repeatOf (the earlier bar it best repeats, with repeatSimilarity) when it repeats one; onsets: per band [timeMs, strength] at 1 ms precision (typically within 10 ms); drums: which hits are the drum kit, from the percussive part of the sound, so a bass line is not read as kicks nor a hi-hat as snares: kicks and snares in ms, a K/S pattern per bar and barsWithoutDrums, with hits a little too weak filled in where the bars around repeat them (drumRepeatBars, listed in filledIn); energy: an RMS level curve in dB every energyStepMs (default 250), plus with energyBands:true (opt-in) energy.bands {low, mid, high}: the same curve per onset band, parallel to db; sections: named sections with start/end ms and bars, and a group letter shared by alike ones (estimated, or read from the sequence's \"Sections\" mark collection when it has one, so corrections written with sequence_section_marks come back); repeats: runs of 4+ bars that repeat earlier bars. subdivision: 16 slots (straight) or 12 (triplets, 6/8, swing) for the song and per section with the fit of each, and onsetOffsetMs / offsetSpreadMs: how far the onsets sit from the beats (negative = earlier). The subdivision argument forces 16 or 12 (default auto, by section). include picks parts (default all); rangeMs [startMs,endMs] limits bars, onsets, drums, energy and repeats to a time range (the analysis still covers the whole song); minStrength drops weaker onsets. Downbeats, sections and repeats are estimates: check them before relying on them. onsetMode \"aligned\" (opt-in; default \"classic\") times low-band onsets to the hit's attack, drops low picks where the bass is near silent and snaps onsets within 5 ms of a 16th onto the grid; it adds onsetShiftMs (per onset, parallel to onsets: ms moved by the snap) and gridAlignment (per band: onsets, within8ms, snapped, medianOffsetMs, confidence 0..1). beatChecks:true (opt-in) adds checks to each bar row (per band onBeat/offBeat onset strength within 20 ms of beats vs half-beats with their balance, onGrid = share of onsets within 8 ms of the bar's slots; hitsPerBeat, hitsBetweenBeats and octaveHint 2/1/0.5) and sectionChecks (the same per section with gridOffsetMs and a phase verdict on/off/unclear), so a beat review needs no arithmetic on the onset lists. beatMode \"checked\" (the default) moves passages the tracker followed on the off-beat onto the kick, restarts the bar count at tempo changes, takes drum fills as a sign of the next bar's 1 and moves beats onto the onsets around them (the tracker's run ~20 ms early), refills stretches where the tracker drifted off a steady tempo and came back a beat on, and reports beatRepair (halfBeatMs, driftMs, tempoCutsMs, unsureCountMs, fillDownbeats, beatShiftMs); beatMode \"classic\" (opt-in) gives the tracker's beats without those repairs. With sequenceId, a \"Beat Grid\" mark collection written with sequence_beat_grid is used as given (beats, downbeats, slot tables, sections, checks; beatMode does not apply; beatSource says which); trackedBeats:true re-tracks anyway, to compare. Reads only; no playback.";

pub(super) const SECTION_MARKS_DESCRIPTION: &str = "Write named section marks (intro, verse, chorus, bridge, drop, outro or any name) to a sequence as one mark collection, in one undo step: each mark starts a section, lasts until the next, and its text is the section's name. sections [{name, startMs|bar}] gives them (bar is a 1-based bar number from music_rhythm, placed on that bar's downbeat); without sections the estimate from music_rhythm is written. The collection is \"Sections\" unless collection names another; an existing collection of that name is replaced (replace:false refuses instead). music_rhythm reads the collection back, so hand-moved or retyped marks are what later analysis reports. Returns the collection id and each section's start, end and bar.";

pub(super) fn rhythm_schema() -> Value {
    let string = json!({"type":"string","minLength":1,"maxLength":256});
    json!({
        "media": {"type":"string","minLength":1,"maxLength":256,"examples":["Darude_Sandstorm.mp3"]},
        "sequenceId": string,
        "include": {"type":"array","items":{"type":"string","enum":["bars","onsets","drums","energy","sections","repeats"]},"minItems":1,"maxItems":6,"examples":[["bars","sections"],["onsets"]]},
        "rangeMs": {"type":"array","items":{"type":"number","minimum":0,"maximum":3600000},"minItems":2,"maxItems":2,"examples":[[30000,60000]]},
        "energyStepMs": {"type":"number","minimum":20,"maximum":5000,"examples":[250]},
        "energyBands": {"type":"boolean","description":"true adds energy.bands: low (<200 Hz), mid (200-2000 Hz) and high (>2000 Hz) level curves in dB, same step and length as energy.db, to see a band drop out before trusting its onsets. Default false."},
        "minStrength": {"type":"number","minimum":0,"maximum":1,"examples":[0.3]},
        "drumRepeatBars": {"type":"integer","minimum":0,"maximum":16,"description":"Bars either side that vote on a drum step: one a little under the threshold counts as a hit when at least half of them hit it. 0 turns the fill-in off. Default 2."},
        "sectionsCollection": {"type":"string","minLength":1,"maxLength":256,"examples":["Sections"]},
        "subdivision": {"type":"string","enum":["auto","16","12"],"description":"Slots per bar in the low/mid/high tables. auto (default): 16, or 12 in sections whose onsets fit triplets (6/8, swing) clearly better. 16 or 12 forces it for every bar; the fits are reported either way."},
        "onsetMode": onset_mode_schema(),
        "trackedBeats": {"type":"boolean","description":"true ignores the sequence's Beat Grid (sequence_beat_grid) and re-tracks the beats. Default false."},
        "beatChecks": {"type":"boolean","description":"true adds per-bar beat checks (checks on each bar row: on/off-beat onset strength and 16th-grid share per band, hits on and between beats, a tempo-octave hint) and sectionChecks (the same per section, with a phase verdict). Default false."},
        "beatMode": {"type":"string","enum":BeatMode::NAMES,"description":"checked (default): the tracker's beats with passages tracked on the off-beat moved onto the kick, the bar count restarted at tempo changes, drum fills used for the bar's 1 and beats moved onto the onsets (~20 ms later); adds beatRepair. classic (opt-in): the tracker's beats without those repairs."},
    })
}

/// The onsetMode argument shared by music_rhythm, music_analyze and sequence_onset_marks.
pub(super) fn onset_mode_schema() -> Value {
    json!({"type":"string","enum":onsets::Mode::NAMES,"description":"classic (default): onsets as always. aligned (opt-in, being evaluated): low-band hits timed to their attack, low picks dropped where the bass is near silent, and onsets within 5 ms of music_rhythm's 16th grid snapped onto it; adds gridAlignment (and onsetShiftMs in music_rhythm)."})
}

pub(super) fn section_marks_schema() -> Value {
    let string = json!({"type":"string","minLength":1,"maxLength":256});
    json!({
        "sequenceId": string,
        "sections": {"type":"array","minItems":1,"maxItems":200,"items":{"type":"object","properties":{
            "name":{"type":"string","minLength":1,"maxLength":64},
            "startMs":{"type":"number","minimum":0,"maximum":3600000},
            "bar":{"type":"integer","minimum":1,"maximum":10000}},"required":["name"],"additionalProperties":false},
            "examples":[[{"name":"Intro","startMs":0},{"name":"Verse 1","bar":5},{"name":"Chorus 1","bar":21},{"name":"Drop","startMs":61250}]]},
        "media": {"type":"string","minLength":1,"maxLength":256},
        "collection": {"type":"string","minLength":1,"maxLength":256,"examples":["Sections"]},
        "replace": {"type":"boolean"},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 22_050;

    /// A synthetic song in 4/4: each part is (bars, ms per bar, loud?). Quiet parts: a kick on every beat and an A pad.
    /// Loud parts: kick, snare on 2 and 4, 8th-note hats and a C major pad, 12 dB louder.
    fn song(parts: &[(usize, f64, bool)]) -> (Vec<f32>, Vec<f64>, Vec<f64>) {
        let total: f64 = parts.iter().map(|(n, len, _)| *n as f64 * len).sum::<f64>() + 500.0;
        let mut out = vec![0.0f32; (total / 1000.0 * f64::from(SR)) as usize];
        let (mut bars, mut beats) = (Vec::new(), Vec::new());
        let mut t = 200.0;
        let mut seed = 99u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            f64::from(seed >> 8) / f64::from(1u32 << 24) * 2.0 - 1.0
        };
        let at = |ms: f64| (ms / 1000.0 * f64::from(SR)) as usize;
        for &(count, len, loud) in parts {
            let gain = if loud { 1.0 } else { 0.25 };
            let pad: &[f64] = if loud { &[261.63, 329.63, 392.0] } else { &[220.0, 277.18] };
            for _ in 0..count {
                bars.push(t);
                for b in 0..4 {
                    let beat = t + b as f64 * len / 4.0;
                    beats.push(beat);
                    for i in 0..at(120.0) {
                        let x = i as f64 / f64::from(SR);
                        if let Some(s) = out.get_mut(at(beat) + i) {
                            *s += (gain * 0.6 * (-x / 0.04).exp() * (2.0 * std::f64::consts::PI * 55.0 * x).sin()) as f32;
                        }
                    }
                    if loud && b % 2 == 1 {
                        for i in 0..at(100.0) {
                            if let Some(s) = out.get_mut(at(beat) + i) {
                                *s += (0.3 * (-(i as f64) / f64::from(SR) / 0.03).exp() * noise()) as f32;
                            }
                        }
                    }
                    if loud {
                        for half in 0..2 {
                            let hat = at(beat + half as f64 * len / 8.0);
                            // Differenced noise: a hat's energy sits above 2 kHz.
                            let mut last = 0.0;
                            for i in 0..at(60.0) {
                                let v = noise();
                                if let Some(s) = out.get_mut(hat + i) {
                                    *s += (0.5 * (-(i as f64) / f64::from(SR) / 0.02).exp() * (v - last)) as f32;
                                }
                                last = v;
                            }
                        }
                    }
                }
                for i in at(t)..at(t + len).min(out.len()) {
                    let x = i as f64 / f64::from(SR);
                    out[i] += (gain * 0.08 * pad.iter().map(|f| (2.0 * std::f64::consts::PI * f * x).sin()).sum::<f64>()) as f32;
                }
                t += len;
            }
        }
        (out, bars, beats)
    }

    fn run_song(parts: &[(usize, f64, bool)]) -> Analysis {
        let (samples, bars, beats) = song(parts);
        let detected = onsets::detect(&samples, SR);
        analyze(&samples, SR, &bars, &beats, &detected)
    }

    fn onset(time_ms: f64, band: usize, strength: f64) -> onsets::Onset {
        onsets::Onset { time_ms, band, strength }
    }

    fn bar_of(start: f64, length: f64, beats: usize) -> Bar {
        let beats = (0..beats).map(|i| start + i as f64 * length / beats as f64).collect();
        Bar { start, length, beats, tempo: 0.0, db: 0.0 }
    }

    #[test]
    fn beat_checks_tell_phase_grid_and_tempo_octave() {
        // Kicks on the beat (a few ms late) and hats on every 16th: on phase, all on the grid, tracked tempo right.
        let bar = bar_of(1000.0, 2000.0, 4);
        let mut on: Vec<onsets::Onset> = (0..4).map(|b| onset(1003.0 + b as f64 * 500.0, 0, 0.9)).collect();
        on.extend((0..16).map(|s| onset(1000.0 + s as f64 * 125.0 + 2.0, 2, 0.5)));
        on.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
        let c = beat_check(&bar, &on, 0.0, 16);
        assert_eq!((c.onsets[0], c.near[0], c.onsets[2], c.near[2]), (4, 4, 16, 16));
        assert_eq!(c.balance(0), Some(1.0));
        assert_eq!((c.phase(), c.octave()), ("on", Some(1.0)));
        let row = c.json(true);
        assert_eq!(row["low"]["onGrid"], json!(1.0));
        assert_eq!(row["hitsPerBeat"], json!(1.0));
        assert_eq!(row["mid"]["balance"], Value::Null);
        // The same kicks while the tracked beats sit on the "and": off phase. Onsets before the bar stay out of it.
        let shifted = bar_of(750.0, 2000.0, 4);
        let c = beat_check(&shifted, &on, 0.0, 16);
        assert!(c.on[0] == 0.0 && (c.off[0] - 3.6).abs() < 1e-9, "{:?}", c);
        assert_eq!(c.phase(), "off");
        // Kicks every half-beat at the same strength: the tracker found every other beat (real tempo x2).
        let slow = bar_of(0.0, 4000.0, 4);
        let half: Vec<onsets::Onset> = (0..8).map(|i| onset(i as f64 * 500.0, 0, 0.8)).collect();
        assert_eq!(beat_check(&slow, &half, 0.0, 16).octave(), Some(2.0));
        // Hits only on tracked beats 1 and 3, nothing between: the tracker counts eighths (real tempo x0.5).
        let fast = bar_of(0.0, 1000.0, 4);
        let eighths = [onset(0.0, 0, 0.9), onset(500.0, 1, 0.7)];
        assert_eq!(beat_check(&fast, &eighths, 0.0, 16).octave(), Some(0.5));
        // Every beat hit alike at 120 BPM with nothing between: no reason to halve it.
        let even: Vec<onsets::Onset> = (0..4).map(|b| onset(500.0 * b as f64, 0, 0.8)).collect();
        assert_eq!(beat_check(&bar_of(0.0, 2000.0, 4), &even, 0.0, 16).octave(), Some(1.0));
        // Half-beats hit like beats at 136 BPM: too fast to double (an off-beat grid looks the same).
        let busy: Vec<onsets::Onset> = (0..8).map(|i| onset(i as f64 * 220.6, 0, 0.8)).collect();
        assert_eq!(beat_check(&bar_of(0.0, 1765.0, 4), &busy, 0.0, 16).octave(), Some(1.0));
        // A backbeat (kick 1 and 3, snare 2 and 4) is the tracked tempo.
        let backbeat = [onset(0.0, 0, 0.9), onset(250.0, 1, 0.8), onset(500.0, 0, 0.9), onset(750.0, 1, 0.8)];
        assert_eq!(beat_check(&fast, &backbeat, 0.0, 16).octave(), Some(1.0));
        // A bar with nothing in it: no hint, unknown phase.
        let empty = beat_check(&fast, &[], 0.0, 16);
        assert_eq!((empty.octave(), empty.phase()), (None, "unknown"));
        // Off-grid onsets: 40 ms past each 16th.
        let late: Vec<onsets::Onset> = (0..8).map(|s| onset(s as f64 * 125.0 + 40.0, 2, 0.5)).collect();
        let c = beat_check(&bar_of(0.0, 2000.0, 4), &late, 0.0, 16);
        assert_eq!((c.onsets[2], c.near[2]), (8, 0));
        assert!(c.offset[2].is_empty());
        // Beats tracked 20 ms early: the kicks sit at the window's edge until the song's lag moves the beats onto them.
        let early: Vec<Bar> = (0..4).map(|i| bar_of(980.0 + 2000.0 * i as f64, 2000.0, 4)).collect();
        let kicks: Vec<onsets::Onset> = (0..16).map(|b| onset(1000.0 + 500.0 * b as f64 + if b % 2 == 0 { 1.0 } else { -1.0 }, 0, 0.9)).collect();
        assert_eq!(beat_check(&early[1], &kicks, 0.0, 16).hits_on, 2);
        let lag = beat_lag(&early, &kicks);
        assert!((lag - 20.0).abs() <= 1.0, "{lag}");
        let c = beat_check(&early[1], &kicks, lag, 16);
        assert_eq!((c.hits_on, c.near[0], c.phase()), (4, 4, "on"));
    }

    #[test]
    fn verse_chorus_song_has_sections_repeats_and_slots() {
        let a = run_song(&[(8, 2000.0, false), (8, 2000.0, true), (8, 2000.0, false), (8, 2000.0, true)]);
        assert_eq!(a.bars.len(), 32);
        let starts: Vec<usize> = a.sections.iter().map(|s| s.bars.0).collect();
        assert_eq!(starts, vec![0, 8, 16, 24], "{:?}", a.sections.iter().map(|s| &s.label).collect::<Vec<_>>());
        let kinds: Vec<&str> = a.sections.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, vec!["verse", "chorus", "verse", "chorus"]);
        assert_eq!(a.sections[3].label, "Chorus 2");
        assert_eq!(a.sections[0].group, a.sections[2].group);
        assert_ne!(a.sections[0].group, a.sections[1].group);
        // The second chorus repeats the first, bar for bar.
        assert!(a.repeats.iter().any(|(i, len, j, _)| *i <= 24 && i + len >= 28 && i - j == 16), "{:?}", a.repeats);
        for bar in 24..28 {
            assert_eq!(a.repeat_of[bar].map(|r| r.0), Some(bar - 16), "{:?}", a.repeats);
        }
        // A chorus bar: kick on every beat (low; the snare's and the kick tail's faint low bleed stays below 0.3).
        let row = &a.grid[12];
        let strong: Vec<usize> = (0..16).filter(|s| row[0][*s] >= 0.5).collect();
        assert_eq!(strong, vec![0, 4, 8, 12], "{}", slot_text(&row[0]));
        assert!((0..16).filter(|s| s % 4 != 0).all(|s| row[0][s] < 0.3), "{}", slot_text(&row[0]));
        // High: every 8th-note hat of the chorus, in both choruses (late bars too), and nothing in a verse bar.
        for bar in [8, 12, 15, 24, 31] {
            let high = &a.grid[bar][2];
            assert!((0..16).all(|s| (high[s] >= 0.5) == (s % 2 == 0)), "bar {bar}: {}", slot_text(high));
        }
        assert!(a.grid[4][2].iter().all(|v| *v == 0.0), "{}", slot_text(&a.grid[4][2]));
        assert!(a.bars[12].db > a.bars[4].db + 6.0);
        assert!((a.bars[3].tempo - 120.0).abs() < 0.5);
    }

    #[test]
    fn tempo_changes_split_the_tempo_map() {
        let a = run_song(&[(8, 2000.0, false), (8, 1500.0, false)]);
        assert_eq!(a.tempo_map.len(), 2, "{:?}", a.tempo_map);
        assert_eq!(a.tempo_map[1].0, 8);
        assert!((a.tempo_map[0].1 - 120.0).abs() < 1.0 && (a.tempo_map[1].1 - 160.0).abs() < 2.0, "{:?}", a.tempo_map);
    }

    #[test]
    fn a_few_wandering_bars_are_no_tempo_change() {
        // B138, after Sandstorm's checked beats at 20-27 s: three bars run ~4.5% fast, then the song is back at 136.
        let tempos = [[136.0; 10].as_slice(), &[142.0, 142.9, 140.4, 137.1], &[136.0; 30]].concat();
        let bars: Vec<Bar> = tempos.iter().map(|t| Bar { start: 0.0, length: 240_000.0 / t, beats: Vec::new(), tempo: *t, db: 0.0 }).collect();
        let map = tempo_map(&bars);
        assert_eq!(map.len(), 1, "{map:?}");
        assert!((map[0].1 - 136.4).abs() < 0.2, "{map:?}");
    }

    #[test]
    fn a_stab_on_beat_4_is_no_entrance() {
        // B138, after Sandstorm: 2 s bars over a quiet intro, two stabs on beat 4 that die away within their bar (beats
        // 15-16 and 23-24, like the kick and bass at 16.6 s and 20.1 s), then the band entering on 1 (beat 32) and staying.
        let loud = |k: usize| matches!(k, 15 | 16 | 23 | 24) || k >= 32;
        let at = |ms: f64| (ms / 1000.0 * f64::from(SR)) as usize;
        let mut samples = vec![0.0f32; at(200.0 + 64.0 * 500.0 + 300.0)];
        for k in 0..64 {
            let amp = if loud(k) { 0.5 } else { 0.05 };
            for i in at(200.0 + k as f64 * 500.0)..at(200.0 + (k + 1) as f64 * 500.0) {
                samples[i] = (amp * (2.0 * std::f64::consts::PI * 110.0 * i as f64 / f64::from(SR)).sin()) as f32;
            }
        }
        let beats: Vec<f64> = (0..64).map(|k| 200.0 + k as f64 * 500.0).collect();
        let bars: Vec<f64> = beats.iter().copied().step_by(4).collect();
        let (starts, _) = regrid(&samples, f64::from(SR), &bars, &beats, &[], None);
        let is_start = |ms: f64| starts.iter().any(|s| (s - ms).abs() < 50.0);
        // The bar starts with the band (beat 32, 16.2 s), not on the stabs (beats 15 and 23).
        assert!(is_start(16_200.0) && !is_start(7_700.0) && !is_start(11_700.0), "{starts:?}");
    }

    #[test]
    fn carry_drift_refills_a_stretch_the_tracker_ran_fast() {
        // B140, after Sandstorm at 21-31 s: 500 ms beats over a riff of 16ths in the low band (no kick to tell the beat
        // from the off-beat). The tracker runs 4% fast from beat 40 for 25 periods and is back in step on beat 64, one beat
        // ahead in its count.
        let truth: Vec<f64> = (0..120).map(|k| 1000.0 + 500.0 * k as f64).collect();
        let detected: Vec<onsets::Onset> = truth.iter().flat_map(|t| (0..4).map(move |s| onset(t + 125.0 * s as f64, 0, 0.6))).collect();
        let mut tracked: Vec<f64> = truth[..=40].to_vec();
        tracked.extend((1..25).map(|k| truth[40] + 480.0 * k as f64));
        tracked.extend(&truth[64..]);
        let (beats, spans) = carry_drift(&tracked, &detected);
        assert_eq!(beats.len(), truth.len(), "{beats:?}");
        assert!(beats.iter().zip(&truth).all(|(b, t)| (b - t).abs() < 1.0), "{beats:?}");
        assert_eq!(spans, vec![(truth[41], truth[63])]);
        // Beats in step stay as they are, and so does a real tempo change (the tracker never comes back to the old tempo).
        assert_eq!(carry_drift(&truth, &detected), (truth.clone(), Vec::new()));
        let mut change: Vec<f64> = truth[..=40].to_vec();
        change.extend((1..80).map(|k| truth[40] + 450.0 * k as f64));
        assert_eq!(carry_drift(&change, &detected).0, change);
    }

    #[test]
    fn checked_carries_a_drumless_intro_back_along_the_steady_line() {
        // B141, after Sandstorm's intro: the tracker wanders (330 ms periods) until beat 16, then holds the 500 ms beat,
        // but its first steady beat sits 20 ms late. Stepping back from that beat by its run's first 8 periods put the
        // intro 60 ms late at the song start; the line through the run's 32 periods puts it on the beat.
        let (samples, bar_starts, truth) = song(&[(40, 2000.0, true)]);
        let mut tracked: Vec<f64> = (0..).map(|k| truth[0] + 330.0 * k as f64).take_while(|t| *t < truth[16] - 350.0).collect();
        tracked.push(truth[16] + 20.0);
        tracked.extend(&truth[17..]);
        let (_, classic) = regrid(&samples, f64::from(SR), &bar_starts, &tracked, &[], None);
        let (_, checked) = regrid(&samples, f64::from(SR), &bar_starts, &tracked, &[], Some(&mut BeatRepair::default()));
        let intro = |beats: &[f64]| beats.iter().take_while(|t| **t < truth[16] - 100.0).map(|t| truth.iter().map(|x| (t - x).abs()).fold(f64::MAX, f64::min)).fold(0.0, f64::max);
        assert!(intro(&checked) < 8.0, "{:?}", &checked[..17]);
        assert_eq!(checked.iter().filter(|t| **t < truth[16] - 100.0).count(), 16, "{:?}", &checked[..17]);
        // Classic keeps its old step.
        assert!(intro(&classic) > 40.0, "{:?}", &classic[..17]);
    }

    /// 24 bars at 158 BPM with a kick on every beat, bar 12 held `hold` ms longer, tracked with a hop's jitter; the tracker
    /// wanders through six beats from bar 12 on (a fill) and puts its own bar lines a beat early from there.
    fn wandering_fill(hold: f64) -> (Vec<f64>, Analysis) {
        let (samples, bars, beats) = song(&[(11, 1520.0, false), (1, 1520.0 + hold, false), (12, 1520.0, false)]);
        let jitter = |k: usize| if (44..50).contains(&k) { [30.0, -30.0][k % 2] } else { [6.0, -6.0, 0.0][k % 3] };
        let tracked: Vec<f64> = beats.iter().enumerate().map(|(k, t)| t + jitter(k)).collect();
        let starts: Vec<f64> = (0..tracked.len()).filter(|k| if *k < 44 { k % 4 == 0 } else { k % 4 == 3 }).map(|k| tracked[k]).collect();
        let detected = onsets::detect(&samples, SR);
        (bars, analyze_beats(&samples, SR, &starts, &tracked, &detected, BeatMode::Checked))
    }

    #[test]
    fn a_fill_the_tracker_wandered_through_keeps_the_bar_count() {
        // #92: a fill refilled with a whole number of beats left a short bar, every later downbeat a beat early.
        let (truth, a) = wandering_fill(0.0);
        let repair = a.repair.as_ref().unwrap();
        assert!(repair.drift.is_empty() && repair.half_beat.is_empty() && repair.tempo_cuts.is_empty(), "{repair:?}");
        assert!(repair.unsure_count.is_empty(), "{repair:?}");
        assert_eq!(a.bars.iter().map(|b| b.beats.len()).collect::<Vec<_>>(), vec![4; 24]);
        for (bar, start) in a.bars.iter().zip(&truth) {
            assert!((bar.start - start).abs() <= 40.0, "{} vs {start}", bar.start);
        }
        // Held by almost half a beat, how many beats went by is a guess: the count starts afresh, and says where.
        let (truth, a) = wandering_fill(160.0);
        let unsure = &a.repair.as_ref().unwrap().unsure_count;
        assert!(unsure.len() == 1 && (truth[10]..truth[12]).contains(&unsure[0]), "{:?}", a.repair);
    }

    #[test]
    fn a_figure_every_half_bar_is_no_fill() {
        // B140, after Sandstorm: once a long passage is one count, its riff (a burst of mid hits every other beat, each
        // read as a fill) pointed at beats 2 and 4 more often than the band's one entrance pointed at 1. The band enters on
        // beat 32 and stays; bursts on beats 34, 36, .. 48 "lead" into the odd beats after them.
        let at = |ms: f64| (ms / 1000.0 * f64::from(SR)) as usize;
        let mut samples = vec![0.0f32; at(200.0 + 64.0 * 500.0 + 300.0)];
        for k in 0..64 {
            let amp = if k >= 32 { 0.5 } else { 0.05 };
            for i in at(200.0 + k as f64 * 500.0)..at(200.0 + (k + 1) as f64 * 500.0) {
                samples[i] = (amp * (2.0 * std::f64::consts::PI * 110.0 * i as f64 / f64::from(SR)).sin()) as f32;
            }
        }
        let beats: Vec<f64> = (0..64).map(|k| 200.0 + k as f64 * 500.0).collect();
        let burst = |k: usize| (34..=48).contains(&k) && k % 2 == 0;
        let detected: Vec<onsets::Onset> = beats
            .iter()
            .enumerate()
            .flat_map(|(k, t)| (0..if burst(k) { 4 } else { 1 }).map(move |s| onset(t + 100.0 * s as f64, 1, 0.5)))
            .collect();
        let mut repair = BeatRepair::default();
        let (starts, _) = regrid(&samples, f64::from(SR), &[], &beats, &detected, Some(&mut repair));
        let is_start = |ms: f64| starts.iter().any(|s| (s - ms).abs() < 50.0);
        assert!(is_start(16_200.0) && !is_start(16_700.0) && !is_start(17_700.0), "{starts:?}");
    }

    #[test]
    fn bar_grid_splits_bars_and_reaches_back_to_zero() {
        let bar = |start: f64| Bar { start, length: 2000.0, beats: Vec::new(), tempo: 120.0, db: 0.0 };
        let points = bar_grid(&[bar(1000.0), bar(3000.0)], 4);
        assert_eq!(points, [0.0, 500.0, 1000.0, 1500.0, 2000.0, 2500.0, 3000.0, 3500.0, 4000.0, 4500.0, 5000.0]);
        assert_eq!(bar_grid(&[bar(1000.0)], 16)[..3], [0.0, 125.0, 250.0]);
        assert!(bar_grid(&[], 16).is_empty());
    }

    #[test]
    fn slot_text_shows_strength_per_beat() {
        let mut slots = [0.0; 16];
        slots[0] = 1.0;
        slots[6] = 0.3;
        slots[15] = 0.01;
        assert_eq!(slot_text(&slots), "9... ..3. .... ...1");
    }

    #[test]
    fn section_marks_write_replace_and_undo() {
        use super::super::execute;
        let root = std::env::temp_dir().join(format!("studio-section-marks-{}", uuid::Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let run = |name: &str, args: Value| execute(&core, name, &args, true).unwrap();
        let fail = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_err();
        let id = run("sequence_create", json!({"lengthMs":60000}))["sequenceId"].clone();
        let sections = |v: &Value| -> Vec<(f64, f64, String)> {
            v.as_array().unwrap().iter().filter(|c| c["name"] == SECTIONS).flat_map(|c| c["marks"].as_array().unwrap().iter())
                .map(|m| (m["timeMs"].as_f64().unwrap(), m["durationMs"].as_f64().unwrap(), m["text"].as_str().unwrap().to_string())).collect()
        };
        let marks = || run("sequence_marks", json!({"sequenceId":id}));
        let written = run("sequence_section_marks", json!({"sequenceId":id,"sections":[{"name":"Chorus","startMs":30000},{"name":"Intro","startMs":0}]}));
        assert_eq!(written["source"], "given");
        assert_eq!(sections(&marks()), vec![(0.0, 30000.0, "Intro".into()), (30000.0, 30000.0, "Chorus".into())]);
        // Replacing keeps one collection; undo brings the first set back, a second undo empties it.
        run("sequence_section_marks", json!({"sequenceId":id,"sections":[{"name":"Drop","startMs":45000}]}));
        assert_eq!(sections(&marks()), vec![(45000.0, 15000.0, "Drop".into())]);
        assert_eq!(marks().as_array().unwrap().iter().filter(|c| c["name"] == SECTIONS).count(), 1);
        assert!(fail("sequence_section_marks", json!({"sequenceId":id,"replace":false,"sections":[{"name":"X","startMs":0}]})).contains("replace"));
        assert!(fail("sequence_section_marks", json!({"sequenceId":id,"sections":[{"name":"Late","startMs":60000}]})).contains("sequence end"));
        assert!(fail("sequence_section_marks", json!({"sequenceId":id,"sections":[{"name":"A","startMs":10},{"name":"B","startMs":10}]})).contains("same time"));
        assert!(fail("sequence_section_marks", json!({"sequenceId":id,"sections":[{"name":"V","bar":2}]})).contains("no audio"));
        assert!(fail("music_rhythm", json!({})).contains("media"));
        run("sequence_undo", json!({"sequenceId":id}));
        assert_eq!(sections(&marks()).len(), 2);
        run("sequence_undo", json!({"sequenceId":id}));
        assert!(sections(&marks()).is_empty());
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn no_bars_no_sections() {
        let a = analyze(&vec![0.0; 22_050], SR, &[], &[], &[]);
        assert!(a.bars.is_empty() && a.sections.is_empty() && a.tempo_map.is_empty());
    }
    #[test]
    fn aligned_rephases_early_beats_and_snaps_onsets() {
        let (samples, bars, beats) = song(&[(4, 2000.0, false), (12, 2000.0, true)]);
        // Vixen's tracker runs ~20 ms early; hand the analysis beats like that.
        let early = |v: &[f64]| v.iter().map(|t| t - 20.0).collect::<Vec<_>>();
        let (detected, a, aligned) = analyze_with(&samples, SR, &early(&bars), &early(&beats), onsets::Mode::Aligned);
        let aligned = aligned.expect("aligned mode reports its alignment");
        assert_eq!(a.bars.len(), 16);
        assert!((aligned.grid_shift - 20.0).abs() <= 4.0, "{}", aligned.grid_shift);
        for (bar, truth) in a.bars.iter().zip(&bars).skip(4) {
            assert!((bar.start - truth).abs() <= 4.0, "{} vs {truth}", bar.start);
        }
        assert_eq!(aligned.shifts.len(), detected.len());
        assert!(aligned.shifts.iter().all(|s| s.abs() <= SNAP_MS));
        assert!(detected.windows(2).all(|w| w[0].time_ms <= w[1].time_ms));
        // The chorus hats sit on the grid: confident, and snapped exactly onto 16ths.
        let high = &aligned.bands[2];
        assert!(high.confidence >= 0.8 && high.snapped * 10 >= high.onsets * 8, "{high:?}");
        let starts: Vec<f64> = a.bars.iter().map(|b| b.start).collect();
        let snapped: Vec<f64> = detected.iter().zip(&aligned.shifts).filter(|(o, s)| o.band == 2 && **s != 0.0).map(|(o, _)| onsets::slot(&starts, o.time_ms).unwrap().2).collect();
        assert!(!snapped.is_empty() && snapped.iter().all(|d| d.abs() < 1e-6), "{snapped:?}");
        assert!(a.grid[8][2].iter().enumerate().all(|(s, v)| (*v >= 0.5) == (s % 2 == 0)), "{}", slot_text(&a.grid[8][2]));
        // Classic leaves the grid and onsets as they were.
        let (classic, c, none) = analyze_with(&samples, SR, &early(&bars), &early(&beats), onsets::Mode::Classic);
        assert!(none.is_none());
        assert_eq!(classic, onsets::detect(&samples, SR));
        assert!((c.bars[8].start - (bars[8] - 20.0)).abs() <= 1.0);
    }

    #[test]
    fn snapping_skips_bands_off_the_grid() {
        let bars = [0.0, 2000.0, 4000.0, 6000.0];
        let mut detected: Vec<onsets::Onset> = (0..40).map(|i| onsets::Onset { time_ms: 37.0 + i as f64 * 151.3, band: 0, strength: 1.0 }).collect();
        let before = detected.clone();
        let aligned = snap_onsets(&bars, &mut detected);
        assert!(aligned.bands[0].confidence < SNAP_CONFIDENCE, "{:?}", aligned.bands[0]);
        assert_eq!(aligned.bands[0].snapped, 0);
        assert_eq!(detected, before);
    }

    #[test]
    fn kick_phase_moves_an_off_beat_stretch_onto_the_kick() {
        // 120 beats of 500 ms; the kick (low) on every beat, an off-beat bass (low, weaker) and hats (high) between.
        let truth: Vec<f64> = (0..120).map(|k| 1000.0 + 500.0 * k as f64).collect();
        let mut detected: Vec<onsets::Onset> = truth.iter().flat_map(|t| [onset(*t, 0, 0.9), onset(t + 250.0, 0, 0.3), onset(t + 250.0, 2, 0.9)]).collect();
        detected.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
        // The tracker follows the off-beat from beat 40 to beat 99: a slip of half a beat in, and back out.
        let mut tracked: Vec<f64> = truth[..40].to_vec();
        tracked.extend(truth[40..100].iter().map(|t| t + 250.0));
        tracked.extend(&truth[100..]);
        let (beats, spans) = kick_phase(&tracked, &detected);
        assert_eq!(spans.len(), 1, "{spans:?}");
        // Within a beat of the slips (the seam beats themselves are off the kick on either side).
        assert!((spans[0].0 - truth[40]).abs() <= 500.0 && (spans[0].1 - truth[99]).abs() <= 500.0, "{spans:?}");
        // Every beat is back on the kick, none lost or doubled at the seams.
        assert_eq!(beats.len(), truth.len(), "{beats:?}");
        assert!(beats.iter().zip(&truth).all(|(b, t)| (b - t).abs() < 1.0), "{beats:?}");
        // Beats already on the kick stay as they are, and so does a short off-beat stretch (8 bars or less).
        assert_eq!(kick_phase(&truth, &detected).0, truth);
        let mut short = truth.clone();
        short[40..64].iter_mut().for_each(|t| *t += 250.0);
        assert!(kick_phase(&short, &detected).1.is_empty());
    }

    #[test]
    fn tempo_cuts_mark_where_the_tempo_changes() {
        let mut beats: Vec<f64> = (0..30).map(|k| 600.0 * k as f64).collect();
        let last = *beats.last().unwrap();
        beats.extend((1..30).map(|k| last + 450.0 * k as f64));
        assert_eq!(tempo_cuts(&beats), vec![last]);
        // A steady tempo with a little jitter has none.
        let steady: Vec<f64> = (0..60).map(|k| 500.0 * k as f64 + if k % 3 == 0 { 8.0 } else { 0.0 }).collect();
        assert!(tempo_cuts(&steady).is_empty());
        // B136: kick_phase's seam (one and a half periods split into two of 0.75, Sandstorm at 31 s) is no tempo change.
        let mut seam: Vec<f64> = (0..30).map(|k| 441.0 * k as f64).collect();
        let last = *seam.last().unwrap();
        seam.push(last + 330.75);
        seam.extend((0..30).map(|k| last + 661.5 + 441.0 * k as f64));
        assert!(tempo_cuts(&seam).is_empty(), "{:?}", tempo_cuts(&seam));
    }

    #[test]
    fn stub_bars_join_a_neighbour() {
        // B136: a fresh count one beat after the last downbeat leaves a bar of one beat; it joins the bar before it.
        let mut starts = vec![0.0, 2000.0, 4000.0, 4500.0, 6500.0];
        merge_stubs(&mut starts, 500.0);
        assert_eq!(starts, vec![0.0, 2000.0, 4500.0, 6500.0]);
        // A stub first bar joins the next; bars of two beats or more stay.
        let mut starts = vec![0.0, 400.0, 2400.0, 3400.0];
        merge_stubs(&mut starts, 500.0);
        assert_eq!(starts, vec![0.0, 2400.0, 3400.0]);
    }

    #[test]
    fn fills_point_at_the_next_bar() {
        // 8 bars of 4 beats: hats on the 8ths (high), snare on 2 and 4 (mid); bar 4 ends with two beats of 16th snares.
        let beats: Vec<f64> = (0..32).map(|k| 500.0 * k as f64).collect();
        let mut detected = Vec::new();
        for (k, &t) in beats.iter().enumerate() {
            if k == 14 || k == 15 {
                detected.extend((0..4).map(|s| onset(t + 125.0 * s as f64, 1, 0.8)));
                detected.extend((0..4).map(|s| onset(t + 125.0 * s as f64 + 1.0, 2, 0.8)));
            } else {
                detected.extend([onset(t, 2, 0.6), onset(t + 250.0, 2, 0.6)]);
                if k % 2 == 1 {
                    detected.push(onset(t + 1.0, 1, 0.7));
                }
            }
        }
        detected.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
        let (ends, in_fill) = fill_ends(&beats, &detected);
        let pointed: Vec<usize> = (0..32).filter(|i| ends[*i] > 0.0).collect();
        assert_eq!(pointed, vec![16]);
        assert!(ends[16] >= 0.9, "{}", ends[16]);
        assert_eq!((0..32).filter(|i| in_fill[*i]).collect::<Vec<_>>(), vec![14, 15]);
    }

    #[test]
    fn checked_beats_rephase_early_beats_and_keep_classic_onsets() {
        let (samples, bars, beats) = song(&[(4, 2000.0, false), (12, 2000.0, true)]);
        let early = |v: &[f64]| v.iter().map(|t| t - 20.0).collect::<Vec<_>>();
        let (detected, a, aligned) = analyze_modes(&samples, SR, &early(&bars), &early(&beats), onsets::Mode::Classic, BeatMode::Checked);
        assert!(aligned.is_none());
        assert_eq!(detected, onsets::detect(&samples, SR));
        let repair = a.repair.expect("checked mode reports its repair");
        assert!((repair.beat_shift - 20.0).abs() <= 4.0, "{repair:?}");
        assert!(repair.half_beat.is_empty() && repair.tempo_cuts.is_empty(), "{repair:?}");
        assert_eq!(a.bars.len(), 16);
        for (bar, truth) in a.bars.iter().zip(&bars).skip(4) {
            assert!((bar.start - truth).abs() <= 4.0, "{} vs {truth}", bar.start);
        }
        // The slot table follows the moved bars: the chorus hats sit in the even slots.
        assert!(a.grid[8][2].iter().enumerate().all(|(s, v)| (*v >= 0.5) == (s % 2 == 0)), "{}", slot_text(&a.grid[8][2]));
        // Classic stays as it was, without a repair.
        let (_, c, _) = analyze_modes(&samples, SR, &early(&bars), &early(&beats), onsets::Mode::Classic, BeatMode::Classic);
        assert!(c.repair.is_none());
        assert!((c.bars[8].start - (bars[8] - 20.0)).abs() <= 1.0);
    }

    #[test]
    fn beat_mode_defaults_to_checked() {
        // B131: checked is music_rhythm's default (the tracker runs 15-25 ms early); classic stays as an opt-in.
        assert_eq!(BeatMode::default(), BeatMode::Checked);
        assert_eq!(BeatMode::from_args(&json!({})), Ok(BeatMode::Checked));
        assert_eq!(BeatMode::from_args(&json!({"beatMode":"checked"})), Ok(BeatMode::Checked));
        assert_eq!(BeatMode::from_args(&json!({"beatMode":"classic"})), Ok(BeatMode::Classic));
        assert!(BeatMode::from_args(&json!({"beatMode":null})).is_err());
        let schema = rhythm_schema();
        let described = schema["beatMode"]["description"].as_str().unwrap();
        assert!(described.starts_with("checked (default)"), "{described}");
    }

    #[test]
    fn onset_mode_is_optional_on_the_tools() {
        use super::super::execute;
        let root = std::env::temp_dir().join(format!("studio-onset-mode-{}", uuid::Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let fail = |name: &str, args: Value| execute(&core, name, &args, true).unwrap_err();
        // The argument is accepted (the missing media is what fails), and only its two values are.
        for tool in ["music_rhythm", "music_analyze"] {
            let aligned = fail(tool, json!({"media":"missing.mp3","onsetMode":"aligned"}));
            assert!(!aligned.contains("Unknown command argument"), "{aligned}");
            assert_eq!(aligned, fail(tool, json!({"media":"missing.mp3"})));
            assert_ne!(aligned, fail(tool, json!({"media":"missing.mp3","onsetMode":"snap"})));
        }
        let checked = fail("music_rhythm", json!({"media":"missing.mp3","beatMode":"checked"}));
        assert_eq!(checked, fail("music_rhythm", json!({"media":"missing.mp3"})));
        assert_eq!(checked, fail("music_rhythm", json!({"media":"missing.mp3","beatMode":"classic"})));
        assert!(fail("music_rhythm", json!({"media":"missing.mp3","beatMode":"kick"})).contains("beatMode"));
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }

}
