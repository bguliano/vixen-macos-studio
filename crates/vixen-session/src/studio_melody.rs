//! music_melody (#80): what is played and by whom, bar by bar on music_rhythm's grid: the lead note on each step, a chord
//! guess, the level per band and the stereo width.
use super::{
    beat_grid, onsets,
    rhythm::{self, round, Bar, BeatMode},
    subdivision,
};
use crate::{app::AppCore, sequence::SequenceSession, studio_display::cancel::stopped};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{f64::consts::PI, sync::Arc};
use vixen_analysis::fft::FftReal;

#[path = "studio_pitch.rs"]
pub(super) mod pitch;

/// The lead's range: C4 to C7.
const LOW_MIDI: i32 = 60;
const HIGH_MIDI: i32 = 96;
/// A lead peak stands this far above the median of the range's spectrum (noise peaks at about 2.7 times it)...
const PEAK_OVER_MEDIAN: f64 = 4.0;
/// ...and within this much (30 dB) of the song's strong leads.
const PEAK_FLOOR: f64 = 0.03;
/// Weight of each further harmonic in a pitch's score.
const HARMONIC: f64 = 0.6;
/// A note sounding on is struck again when its own level rises by this much (3 dB) around the step.
const RESTRIKE: f64 = 1.41;
/// A chord's fit below this is no chord (a flat chroma scores 0.5).
const MIN_CHORD_FIT: f64 = 0.65;
const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

fn hz(midi: f64) -> f64 {
    440.0 * ((midi - 69.0) / 12.0).exp2()
}

fn midi(hz: f64) -> f64 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

fn name(midi: i32) -> String {
    format!("{}{}", NAMES[midi.rem_euclid(12) as usize], midi.div_euclid(12) - 1)
}

/// Hann-windowed magnitude spectra at any time of a clip.
struct Spectrum<'a> {
    samples: &'a [f32],
    sr: f64,
    fft: FftReal,
    window: Vec<f64>,
    input: Vec<f64>,
    re: Vec<f64>,
    im: Vec<f64>,
}

impl<'a> Spectrum<'a> {
    fn new(samples: &'a [f32], sr: f64, seconds: f64) -> Option<Self> {
        let n = ((sr * seconds).round() as usize).max(256).next_power_of_two();
        let window = (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos()).collect();
        Some(Spectrum { samples, sr, fft: FftReal::new(n)?, window, input: vec![0.0; n], re: vec![0.0; n], im: vec![0.0; n] })
    }

    fn bin_hz(&self) -> f64 {
        self.sr / self.window.len() as f64
    }

    /// Adds the magnitudes of the window centred on `ms` to `out` (n / 2 + 1 bins); silence outside the clip.
    fn add(&mut self, ms: f64, out: &mut [f64]) {
        let n = self.window.len();
        let first = (ms * self.sr / 1000.0).round() as isize - (n / 2) as isize;
        for (i, x) in self.input.iter_mut().enumerate() {
            let sample = usize::try_from(first + i as isize).ok().and_then(|k| self.samples.get(k)).copied().unwrap_or(0.0);
            *x = f64::from(sample) * self.window[i];
        }
        self.fft.forward(&self.input, &mut self.re, &mut self.im);
        for (k, m) in out.iter_mut().enumerate() {
            *m += self.re[k].hypot(self.im[k]);
        }
    }
}

/// Spectral peaks between two frequencies: (Hz, magnitude), placed between bins by a parabola through the logs.
fn peaks(m: &[f64], bin_hz: f64, low: f64, high: f64) -> Vec<(f64, f64)> {
    let (from, to) = (((low / bin_hz) as usize).max(1), ((high / bin_hz) as usize + 1).min(m.len().saturating_sub(2)));
    (from..=to)
        .filter(|&k| m[k] > m[k - 1] && m[k] >= m[k + 1] && m[k] > 1e-9)
        .map(|k| {
            let [a, b, c] = [m[k - 1], m[k], m[k + 1]].map(|v| v.max(1e-12).ln());
            let shift = if a - 2.0 * b + c < 0.0 { (0.5 * (a - c) / (a - 2.0 * b + c)).clamp(-0.5, 0.5) } else { 0.0 };
            ((k as f64 + shift) * bin_hz, m[k])
        })
        .filter(|(f, _)| *f >= low && *f <= high)
        .collect()
}

/// The strongest pitch from C4 to C7 in a spectrum, with its magnitude: a peak scores its own magnitude plus its
/// harmonics', so a note wins over its overtones and over a lone partial of another.
fn lead(m: &[f64], bin_hz: f64) -> Option<(i32, f64)> {
    let (low, high) = (hz(f64::from(LOW_MIDI) - 0.5), hz(f64::from(HIGH_MIDI) + 0.5));
    let range = m.get((low / bin_hz) as usize..=(high / bin_hz) as usize)?;
    let mut sorted = range.to_vec();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    // The strongest bin within a quarter tone of a harmonic.
    let at = |f: f64| {
        let (a, b) = ((f * 0.9857 / bin_hz).round() as usize, (f * 1.0145 / bin_hz).round() as usize);
        m.get(a..=b.min(m.len() - 1)).map_or(0.0, |s| s.iter().copied().fold(0.0, f64::max))
    };
    peaks(m, bin_hz, low, high)
        .into_iter()
        .filter(|(_, v)| *v >= PEAK_OVER_MEDIAN * median)
        .map(|(f, v)| (f, v, v + (2..=4).map(|h| HARMONIC.powi(h - 1) * at(f * f64::from(h))).sum::<f64>()))
        .max_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(f, v, _)| ((midi(f).round() as i32).clamp(LOW_MIDI, HIGH_MIDI), v))
}

/// Magnitude of one frequency in a ~46 ms Hann window centred on `ms`.
fn level_at(samples: &[f32], sr: f64, f: f64, ms: f64) -> f64 {
    let n = (sr * 0.046) as usize;
    let first = (ms * sr / 1000.0) as isize - (n / 2) as isize;
    let (mut re, mut im) = (0.0, 0.0);
    for i in 0..n {
        let Some(s) = usize::try_from(first + i as isize).ok().and_then(|k| samples.get(k)) else { continue };
        let v = f64::from(*s) * (0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos());
        let (sin, cos) = (2.0 * PI * f * i as f64 / sr).sin_cos();
        re += v * cos;
        im += v * sin;
    }
    re.hypot(im)
}

/// Whether a pitch sounding before `start` is struck again there: its level climbs RESTRIKE above an earlier low.
fn struck(samples: &[f32], sr: f64, pitch: i32, start: f64, step: f64) -> bool {
    const POINTS: usize = 12;
    let mut lowest = f64::MAX;
    (0..=POINTS).any(|i| {
        let v = level_at(samples, sr, hz(f64::from(pitch)), start + step * (-0.25 + 0.85 * i as f64 / POINTS as f64));
        lowest = lowest.min(v);
        v > RESTRIKE * lowest.max(1e-9)
    })
}

/// A lead note: the step it starts on, its pitch, how many steps of the bar it lasts, and whether it sounds on from the
/// bar before.
#[derive(Clone, Debug, PartialEq)]
struct Note {
    step: usize,
    midi: i32,
    steps: usize,
    held: bool,
}

/// Each bar's lead notes on its own number of steps; steps with no clear pitch belong to no note.
fn notes(samples: &[f32], sr: f64, bars: &[Bar], slots: &[usize]) -> Vec<Vec<Note>> {
    let Some(mut spectrum) = Spectrum::new(samples, sr, 0.08) else { return vec![Vec::new(); bars.len()] };
    let bin_hz = spectrum.bin_hz();
    let mut magnitude = vec![0.0; spectrum.window.len() / 2 + 1];
    let mut found: Vec<Vec<Option<(i32, f64)>>> = Vec::with_capacity(bars.len());
    for (bar, &count) in bars.iter().zip(slots) {
        if stopped() {
            return vec![Vec::new(); bars.len()];
        }
        let step = bar.length / count as f64;
        found.push(
            (0..count)
                .map(|k| {
                    magnitude.fill(0.0);
                    // Mid-step, where the window (~93 ms) holds little of the notes before and after.
                    [0.35, 0.5, 0.65].iter().for_each(|at| spectrum.add(bar.start + (k as f64 + at) * step, &mut magnitude));
                    lead(&magnitude, bin_hz)
                })
                .collect(),
        );
    }
    let mut strong: Vec<f64> = found.iter().flatten().flatten().map(|n| n.1).collect();
    strong.sort_by(f64::total_cmp);
    let floor = strong.get(strong.len() * 95 / 100).map_or(0.0, |s| s * PEAK_FLOOR);
    let mut before: Option<i32> = None;
    bars.iter()
        .zip(&found)
        .map(|(bar, steps)| {
            let step = bar.length / steps.len() as f64;
            let mut out: Vec<Note> = Vec::new();
            for (k, pitch) in steps.iter().enumerate() {
                let pitch = pitch.filter(|n| n.1 >= floor).map(|n| n.0);
                if let Some(midi) = pitch {
                    let on = before == pitch && !struck(samples, sr, midi, bar.start + k as f64 * step, step);
                    match out.last_mut() {
                        Some(last) if on => last.steps += 1,
                        _ => out.push(Note { step: k, midi, steps: 1, held: on }),
                    }
                }
                before = pitch;
            }
            out
        })
        .collect()
}

/// A bar's notes as text: the name where a note starts, - while it is held, . where there is none, in beat groups.
fn text(notes: &[Note], slots: usize, group: usize) -> String {
    let mut cells = vec![".".to_string(); slots];
    for n in notes {
        cells[n.step..n.step + n.steps].fill("-".into());
        if !n.held {
            cells[n.step] = name(n.midi);
        }
    }
    cells.chunks(group.max(1)).map(|c| c.join(" ")).collect::<Vec<_>>().join(" | ")
}

/// The major or minor triad that fits a bar best, with its fit (0..1): the cosine of the bar's chroma, taken from its
/// spectral peaks from 55 to 1500 Hz, with the triad. The bass (under 200 Hz) settles near ties by its share on the root.
fn chord(spectrum: &mut Spectrum, bar: &Bar) -> Option<(String, f64)> {
    let mut magnitude = vec![0.0; spectrum.window.len() / 2 + 1];
    let (mut chroma, mut bass) = ([0.0f64; 12], [0.0f64; 12]);
    let hop = spectrum.window.len() as f64 * 500.0 / spectrum.sr;
    let mut at = bar.start + hop / 2.0;
    while at < bar.start + bar.length {
        magnitude.fill(0.0);
        spectrum.add(at, &mut magnitude);
        for (f, m) in peaks(&magnitude, spectrum.bin_hz(), 55.0, 1500.0) {
            let class = (midi(f).round() as i64).rem_euclid(12) as usize;
            chroma[class] += m;
            if f < 200.0 {
                bass[class] += m;
            }
        }
        at += hop;
    }
    let norm = chroma.iter().map(|v| v * v).sum::<f64>().sqrt();
    if norm <= 1e-6 {
        return None;
    }
    let low = bass.iter().sum::<f64>().max(1e-9);
    (0..12)
        .flat_map(|root| [(root, 4, ""), (root, 3, "m")])
        .map(|(root, third, suffix)| {
            let fit = (chroma[root] + chroma[(root + third) % 12] + chroma[(root + 7) % 12]) / (norm * 3f64.sqrt());
            (format!("{}{suffix}", NAMES[root]), fit, fit + 0.1 * bass[root] / low)
        })
        .max_by(|a, b| a.2.total_cmp(&b.2))
        .filter(|c| c.1 >= MIN_CHORD_FIT)
        .map(|c| (c.0, c.1))
}

/// Power of the middle (L+R)/2 and side (L-R)/2 of interleaved audio between two times.
fn mid_side(samples: &[f32], channels: usize, sr: f64, from: f64, to: f64) -> (f64, f64) {
    let frame = |ms: f64| ((ms.max(0.0) * sr / 1000.0) as usize * channels).min(samples.len());
    let part = &samples[frame(from)..frame(to).max(frame(from))];
    let count = (part.len() / channels).max(1) as f64;
    let (m, s) = part.chunks_exact(channels).fold((0.0, 0.0), |(m, s), f| {
        let (l, r) = (f64::from(f[0]), f64::from(f[1]));
        (m + ((l + r) / 2.0).powi(2), s + ((l - r) / 2.0).powi(2))
    });
    (m / count, s / count)
}

fn width((mid, side): (f64, f64)) -> Option<f64> {
    (mid + side > 1e-9).then(|| round(side / (mid + side), 3))
}

/// A song as this module reads it: its audio, bars, sections and steps per bar, on the sequence's Beat Grid when it has one.
struct Song {
    run: rhythm::Run,
    sections: Vec<Value>,
    slots: Vec<usize>,
    on_grid: bool,
}

fn song(core: &AppCore, a: &Value, shared: Option<&Arc<Mutex<SequenceSession>>>, media: &str) -> Result<Song, String> {
    let asked = subdivision::from_args(a)?;
    let grid = shared.filter(|_| a["trackedBeats"] != true).and_then(|s| beat_grid::for_media(&s.lock(), media));
    let run = rhythm::run_on(core, media, onsets::Mode::default(), BeatMode::default(), grid.as_ref())?;
    let sections = rhythm::named_sections(shared, &run.analysis, run.duration);
    let starts: Vec<f64> = sections.iter().map(|s| s["startMs"].as_f64().unwrap_or(0.0)).collect();
    let slots = subdivision::pick(&run.analysis.bars, &starts, &run.detected, asked).bars;
    Ok(Song { run, sections, slots, on_grid: grid.is_some() })
}

/// The song's lead range: the 5th and 95th percentile of its notes.
fn lead_range(lead: &[Vec<Note>]) -> Option<(i32, i32)> {
    let mut pitches: Vec<i32> = lead.iter().flatten().map(|n| n.midi).collect();
    pitches.sort_unstable();
    (!pitches.is_empty()).then(|| (pitches[(pitches.len() - 1) * 5 / 100], pitches[(pitches.len() - 1) * 95 / 100]))
}

fn height(midi: i32, range: (i32, i32)) -> f64 {
    round(share(f64::from(midi), range), 2)
}

/// Where a pitch lies in a range, 0..1.
fn share(midi: f64, (low, high): (i32, i32)) -> f64 {
    ((midi - f64::from(low)) / f64::from((high - low).max(1))).clamp(0.0, 1.0)
}

/// When each lead note of a sequence's song starts (ms) and its height, as music_melody lists them, without the ones only
/// held from the bar before. Notes starting in a corrected stretch give way to the correction's points.
pub(super) fn heights(core: &AppCore, a: &Value, shared: &Arc<Mutex<SequenceSession>>) -> Result<Vec<(f64, f64)>, String> {
    let corrections = pitch::corrections(a)?;
    let Song { run, slots, .. } = song(core, a, Some(shared), &rhythm::source(a, Some(shared))?)?;
    let bars = &run.analysis.bars;
    let lead = notes(run.audio.mono(), f64::from(run.audio.sample_rate()), bars, &slots);
    let Some(range) = lead_range(&lead) else { return Ok(Vec::new()) };
    let mut out: Vec<(f64, f64)> = bars
        .iter()
        .zip(&slots)
        .zip(&lead)
        .flat_map(|((b, count), notes)| {
            let step = b.length / *count as f64;
            notes.iter().filter(|n| !n.held).map(move |n| (round(b.start + n.step as f64 * step, 0), height(n.midi, range)))
        })
        .filter(|n| !corrections.iter().any(|c| n.0 >= c.from && n.0 < c.to))
        .collect();
    for c in &corrections {
        if let pitch::Fix::Points(points) = &c.fix {
            // A point on the stretch's end gives way to a note there.
            let free = |t: f64| out.iter().all(|n| (n.0 - t).abs() >= 1.0);
            let added: Vec<(f64, f64)> = points.iter().filter(|p| free(p.0)).map(|p| (p.0, share(p.1, range))).collect();
            out.extend(added);
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(out)
}

/// The lead's continuous pitch around [from, to] ms of a sequence's song as (ms, height) points for straight lines, and the
/// times with a pitch. Heights run over pitchRange, or without one over the song's lead range as the notes' do. A rest
/// holds the pitch before it.
pub(super) fn pitch_heights(core: &AppCore, a: &Value, shared: &Arc<Mutex<SequenceSession>>, from: f64, to: f64) -> Result<Vec<(f64, f64)>, String> {
    let (asked, corrections) = (pitch::asked_range(a)?, pitch::corrections(a)?);
    let Song { run, slots, .. } = song(core, a, Some(shared), &rhythm::source(a, Some(shared))?)?;
    let (mono, sr) = (run.audio.mono(), f64::from(run.audio.sample_rate()));
    let all = (LOW_MIDI, HIGH_MIDI);
    let over = asked.or_else(|| lead_range(&notes(mono, sr, &run.analysis.bars, &slots))).unwrap_or(all);
    // A second either side, for the pitch an effect that starts or ends in a rest joins up with.
    let track = pitch::track(mono, sr, from - 1000.0, to + 1000.0, asked.unwrap_or(all), &corrections);
    Ok(track.iter().filter_map(|r| r.pitch.map(|p| (r.ms, share(p.0, over)))).collect())
}

/// music_melody, on `shared` when the call names a sequence.
pub(super) fn music_melody(core: &AppCore, a: &Value, shared: Option<&Arc<Mutex<SequenceSession>>>) -> Result<Value, String> {
    let media = rhythm::source(a, shared)?;
    let (from, to) = match a.get("rangeMs").and_then(Value::as_array) {
        Some(r) => (r[0].as_f64().unwrap_or(0.0), r[1].as_f64().unwrap_or(f64::MAX)),
        None => (0.0, f64::MAX),
    };
    if from >= to {
        return Err("rangeMs must be [startMs, endMs] with startMs < endMs".into());
    }
    // The pitch track only when asked for by name: it is long.
    let with_pitch = a.get("include").and_then(Value::as_array).is_some_and(|l| l.iter().any(|v| v == "pitch"));
    // Without rangeMs, the song's own length decides.
    pitch::check(a, with_pitch, from, if to == f64::MAX { from } else { to })?;
    let Song { run, sections, slots, on_grid } = song(core, a, shared, &media)?;
    let rhythm::Run { audio, duration, analysis, .. } = run;
    let include = |part: &str| a.get("include").and_then(Value::as_array).is_none_or(|l| l.iter().any(|v| v == part));
    let bars = &analysis.bars;
    let (mono, sr) = (audio.mono(), f64::from(audio.sample_rate()));
    let channels = audio.channels() as usize;
    pitch::check(a, with_pitch, from, to.min(duration))?;

    // The whole song's notes, so heights don't depend on rangeMs.
    let lead = include("notes").then(|| notes(mono, sr, bars, &slots));
    let range = lead.as_deref().and_then(lead_range);
    let mut chords = include("chord").then(|| Spectrum::new(mono, sr, 0.186)).flatten();
    const BLOCK_MS: f64 = 10.0;
    let per = ((sr * BLOCK_MS / 1000.0).round() as usize).max(1);
    let bands = include("bands").then(|| onsets::band_power(mono, sr, per));
    let block = |ms: f64| (ms.max(0.0) * sr / 1000.0) as usize / per;

    let mut rows = Vec::new();
    for (i, b) in bars.iter().enumerate() {
        let end = b.start + b.length;
        if stopped() || !((from..to).contains(&b.start) || (from..to).contains(&(end - 1.0))) {
            continue;
        }
        let step = b.length / slots[i] as f64;
        let mut row = json!({
            "bar": i + 1,
            "downbeatMs": round(b.start, 1),
            "lengthMs": round(b.length, 1),
            "slotsPerBar": slots[i],
            "section": sections.iter().rev().find(|s| s["startMs"].as_f64().is_some_and(|t| t <= b.start + 0.5)).map_or(Value::Null, |s| s["name"].clone()),
        });
        if let Some(lead) = &lead {
            row["lead"] = json!(text(&lead[i], slots[i], subdivision::group(slots[i], b.beats.len())));
            row["notes"] = lead[i]
                .iter()
                .map(|n| json!({"step":n.step,"timeMs":round(b.start + n.step as f64 * step, 0),"midi":n.midi,"name":name(n.midi),"steps":n.steps,"held":n.held,"height":range.map(|r| height(n.midi, r))}))
                .collect();
        }
        if let Some(spectrum) = &mut chords {
            let guess = chord(spectrum, b);
            row["chord"] = json!(guess.as_ref().map(|c| &c.0));
            row["chordFit"] = json!(guess.map(|c| round(c.1, 2)));
        }
        if let Some(bands) = &bands {
            let mut levels = serde_json::Map::new();
            for (band, power) in onsets::BANDS.iter().zip(bands) {
                let part = &power[block(b.start).min(power.len())..block(end).min(power.len())];
                levels.insert((*band).into(), json!(round(rhythm::db(part.iter().sum::<f64>() / part.len().max(1) as f64), 1)));
            }
            row["bands"] = Value::Object(levels);
        }
        if include("width") {
            let measure = |from: f64, to: f64| mid_side(audio.samples(), channels, sr, from, to);
            row["width"] = json!(if channels >= 2 { width(measure(b.start, end)) } else { None });
            row["sideDbByBeat"] = if channels >= 2 {
                b.beats.iter().enumerate().map(|(k, t)| json!(round(rhythm::db(measure(*t, b.beats.get(k + 1).copied().unwrap_or(end)).1), 1))).collect()
            } else {
                Value::Null
            };
        }
        rows.push(row);
    }
    let mut out = json!({
        "media": media,
        "durationMs": round(duration, 0),
        "barCount": bars.len(),
        "beatSource": if on_grid { beat_grid::BEAT_GRID } else { "tracker" },
        "stereo": channels >= 2,
        "bars": rows,
        "format": FORMAT,
    });
    if with_pitch {
        out["pitch"] = pitch::part(a, mono, sr, from, to.min(duration))?;
    }
    if lead.is_some() {
        out["leadRange"] = json!(range.map(|(lo, hi)| json!({"lowMidi":lo,"low":name(lo),"highMidi":hi,"high":name(hi)})));
    }
    Ok(out)
}

const FORMAT: &str = "Bars, slotsPerBar and sections are music_rhythm's. lead: the bar's steps in beat groups: a note's name where it starts (C4 = middle C, midi 60; sharps only, so B flat is A#), - while it is held, . where no clear pitch sounds. notes: the same as a list, one entry per note: step (0-based) and its timeMs, midi, name, steps = how many steps of this bar it lasts, held = true when it sounds on from the bar before (no new attack), height = 0..1 from leadRange's low to its high (the 5th and 95th percentile of the song's lead notes; clamped outside). chord: the best-fitting major or minor triad over the bar and chordFit, 0..1 (0.5 = no harmony at all; null under 0.65). bands: mean level in dB, low <200 Hz, mid 200-2000 Hz, high >2000 Hz. width: the side channel's share of the power, 0 = mono, 0.5 = left and right unrelated, above = out of phase. sideDbByBeat: the side channel's level in dB on each beat of the bar. Both null in mono media. pitch (only with include \"pitch\"): the lead's pitch as it moves, with straight lines between the points: timeMs, midi (fractional: 69.5 is halfway from A4 to A#4; null = nothing clear sounds from here to the next point) and strength, 0..1 against the strongest moments of the range. Two points 10 ms apart on different notes are a jump, not a slide.";

pub(super) const DESCRIPTION: &str = "Which notes are played and by whom, one row per bar, for choreographing a tune: reads profile media (media) or a sequence's audio (sequenceId) on the same bars, slots and sections as music_rhythm, which says when things are hit. Each row: lead, the lead note on every 16th (or 12th in triplet bars) as text, e.g. \"C5 - - - | E5 - G5 - | . . . . | C6 - - -\" (- = held, . = none), and notes, the same as a list [{step, timeMs, midi, name, steps, held, height}], height 0..1 over the song's lead range, ready for a position or level that follows the tune (effect_curve_from_melody writes it into an effect's curve); chord (a major or minor triad guess such as F#m, with chordFit) for telling verse from chorus; bands {low, mid, high} mean level in dB; width 0..1 (narrow = a lead voice in the middle, wide = a band, pads or a crowd) and sideDbByBeat, where a crowd shouting on the beat shows as a jump. The lead is the strongest pitch from C4 to C7: in a dense mix it can be a guitar, a backing part or an overtone of a lower voice (a tune sung below C4 reads an octave up), so check a passage by ear before building on it. For a voice or an instrument that slides and bends between notes, include \"pitch\" adds its continuous pitch, pitch [{timeMs, midi, strength}], read every 10 ms over rangeMs (at most 120 s) within pitchRange [low, high] MIDI notes; sounds under about 80 ms are left out, and points a straight line covers to a tenth of a semitone are too (pitchEveryMs lists it evenly instead). Where it loses the lead, corrections puts a stretch right; effect_curve_from_melody with shape pitch takes the same pitchRange and corrections. include picks parts (default all but pitch); rangeMs [startMs,endMs] limits the rows (the analysis still covers the whole song); subdivision and trackedBeats as in music_rhythm. Reads only; no playback.";

pub(super) fn schema() -> Value {
    json!({
        "media": {"type":"string","minLength":1,"maxLength":256,"examples":["Darude_Sandstorm.mp3"]},
        "sequenceId": {"type":"string","minLength":1,"maxLength":256},
        "include": {"type":"array","items":{"type":"string","enum":["notes","chord","bands","width","pitch"]},"minItems":1,"maxItems":5,"examples":[["notes"],["chord","width"],["pitch"]]},
        "rangeMs": {"type":"array","items":{"type":"number","minimum":0,"maximum":3600000},"minItems":2,"maxItems":2,"examples":[[30000,60000]]},
        "subdivision": {"type":"string","enum":["auto","16","12"],"description":"Steps per bar, as in music_rhythm. auto (default): 16, or 12 in sections that fit triplets clearly better."},
        "trackedBeats": {"type":"boolean","description":"true ignores the sequence's Beat Grid (sequence_beat_grid) and re-tracks the beats. Default false."},
        "pitchRange": pitch::range_schema(),
        "pitchEveryMs": {"type":"integer","minimum":10,"maximum":1000,"multipleOf":10,"description":"List the pitch track at even times this far apart instead of only the points it needs."},
        "corrections": pitch::corrections_schema(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 44_100.0;

    fn bar_of(start: f64, length: f64) -> Bar {
        Bar { start, length, beats: (0..4).map(|i| start + i as f64 * length / 4.0).collect(), tempo: 120.0, db: 0.0 }
    }

    /// Adds a tone with four falling harmonics, 5 ms attack and release.
    fn tone(out: &mut [f32], pitch: i32, from: f64, to: f64, gain: f64) {
        let at = |ms: f64| (ms * SR / 1000.0) as usize;
        for i in at(from)..at(to).min(out.len()) {
            let edge = ((i - at(from)).min(at(to) - i) as f64 / (SR * 0.005)).min(1.0);
            let x = i as f64 / SR;
            let v: f64 = (1..=4).map(|h| (2.0 * PI * hz(f64::from(pitch)) * f64::from(h) * x).sin() / f64::from(h)).sum();
            out[i] += (gain * edge * v) as f32;
        }
    }

    fn silence(ms: f64) -> Vec<f32> {
        vec![0.0; (ms * SR / 1000.0) as usize]
    }

    #[test]
    fn names_follow_middle_c() {
        assert_eq!([60, 69, 73, 96].map(name), ["C4", "A4", "C#5", "C7"]);
        assert!((midi(hz(64.0)) - 64.0).abs() < 1e-9);
    }

    #[test]
    fn a_tune_over_bass_and_drums_reads_note_by_note() {
        // Two bars at 120 BPM: a run of 16ths, a held note over the bar line, a repeated note, and a rest; a loud A1
        // bass and a noise burst on every beat underneath.
        let mut audio = silence(4300.0);
        let s = 125.0;
        let tune = [(72, 0, 1), (76, 1, 1), (79, 2, 1), (84, 3, 1), (60, 4, 4), (69, 12, 8), (74, 20, 2), (74, 22, 2), (96, 28, 4)];
        for (pitch, step, steps) in tune {
            // The first D5 lets go 25 ms before it is struck again.
            let release = if step == 20 { 25.0 } else { 0.0 };
            tone(&mut audio, pitch, 100.0 + step as f64 * s, 100.0 + (step + steps) as f64 * s - release, 0.12);
        }
        tone(&mut audio, 33, 100.0, 4100.0, 0.3);
        let mut seed = 7u32;
        for beat in 0..8 {
            let first = ((100.0 + beat as f64 * 500.0) * SR / 1000.0) as usize;
            for i in 0..2000 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let noise = f64::from(seed >> 8) / f64::from(1u32 << 24) * 2.0 - 1.0;
                audio[first + i] += (0.2 * (-(i as f64) / 500.0).exp() * noise) as f32;
            }
        }
        let bars = [bar_of(100.0, 2000.0), bar_of(2100.0, 2000.0)];
        let found = notes(&audio, SR, &bars, &[16, 16]);
        let started: Vec<(i32, usize)> = found.iter().enumerate().flat_map(|(b, n)| n.iter().filter(|n| !n.held).map(move |n| (n.midi, b * 16 + n.step))).collect();
        for (pitch, step, _) in tune {
            assert!(started.contains(&(pitch, step)), "{} at step {step}: {found:?}", name(pitch));
        }
        // A4 sounds on into bar 2 without a new attack, for its other four steps.
        assert_eq!(found[1][0], Note { step: 0, midi: 69, steps: 4, held: true }, "{found:?}");
        assert_eq!(started.len(), tune.len(), "{found:?}");
        assert!(text(&found[0], 16, 4).starts_with("C5 E5 G5 C6 | C4 - - - | "), "{}", text(&found[0], 16, 4));
        assert!(text(&found[1], 16, 4).starts_with("- - - - | D5 - D5 - | "), "{}", text(&found[1], 16, 4));
    }

    #[test]
    fn noise_and_silence_have_no_lead_or_chord() {
        let bars = [bar_of(0.0, 2000.0)];
        let mut seed = 3u32;
        let noise: Vec<f32> = (0..(2.0 * SR) as usize)
            .map(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (f64::from(seed >> 8) / f64::from(1u32 << 24) - 0.5) as f32
            })
            .collect();
        for audio in [silence(2000.0), noise] {
            let found = notes(&audio, SR, &bars, &[16]);
            assert!(found[0].is_empty(), "{found:?}");
            assert_eq!(chord(&mut Spectrum::new(&audio, SR, 0.186).unwrap(), &bars[0]), None);
        }
    }

    #[test]
    fn triads_are_named_in_any_inversion() {
        // F#m with A in the bass, G major, and C major in second inversion.
        for (pitches, wanted) in [([57, 61, 66, 73], "F#m"), ([43, 59, 62, 67], "G"), ([55, 60, 64, 72], "C")] {
            let mut audio = silence(2000.0);
            pitches.iter().for_each(|p| tone(&mut audio, *p, 0.0, 2000.0, 0.1));
            let (name, fit) = chord(&mut Spectrum::new(&audio, SR, 0.186).unwrap(), &bar_of(0.0, 2000.0)).unwrap();
            assert!(name == wanted && fit > 0.8, "{wanted}: {name} {fit}");
        }
    }

    #[test]
    fn width_tells_the_middle_from_the_sides() {
        let stereo = |f: &dyn Fn(f64) -> (f64, f64)| -> Vec<f32> {
            (0..SR as usize).flat_map(|i| { let (l, r) = f(i as f64 / SR); [l as f32, r as f32] }).collect()
        };
        let wave = |f: f64, x: f64| (2.0 * PI * f * x).sin();
        let share = |audio: &[f32]| width(mid_side(audio, 2, SR, 0.0, 1000.0));
        assert_eq!(share(&stereo(&|x| (wave(440.0, x), wave(440.0, x)))), Some(0.0));
        assert_eq!(share(&stereo(&|x| (wave(440.0, x), -wave(440.0, x)))), Some(1.0));
        assert!((share(&stereo(&|x| (wave(440.0, x), wave(660.0, x)))).unwrap() - 0.5).abs() < 0.01);
        assert_eq!(share(&[0.0; 2000]), None);
    }
}
