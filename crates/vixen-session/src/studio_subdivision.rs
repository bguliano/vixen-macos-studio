//! How a song's bars divide, for music_rhythm (#77): 16 slots (straight sixteenths) or 12 (triplets, 6/8, a swung
//! shuffle), chosen per section by which grid the onsets fit, and how far the onsets sit from the beats.
use super::{
    onsets::{self, Onset},
    rhythm::{round, Bar},
};
use serde_json::{json, Value};

/// Slots per bar: straight and triplet.
const SLOTS: [usize; 2] = [16, 12];
/// Onsets weaker than this say little about the grid.
const MIN_STRENGTH: f64 = 0.2;
/// One grid must fit this much better (as a share of a step) to be picked over the other. Below that, a section follows
/// the song and the song stays on 16. On 26 songs, triplet passages differ by 0.05-0.18 and straight ones by 0.05-0.2.
const MARGIN: f64 = 0.04;
/// A grid that fits no better than this is close to chance (0.25), whatever the other one does.
const MAX_FIT: f64 = 0.21;
/// Fewer onsets than this decide nothing.
const MIN_ONSETS: usize = 24;
/// Onsets this close to a beat (or a sixth of a beat, when shorter) measure the offset: nearer than any neighbouring
/// slot of either grid.
const OFFSET_MS: f64 = 60.0;
/// Fewer onsets near beats than this give no offset.
const MIN_OFFSETS: usize = 8;

/// The subdivision argument: None picks per section.
pub(super) fn from_args(a: &Value) -> Result<Option<usize>, String> {
    match a.get("subdivision").map(|v| v.as_str()) {
        None | Some(Some("auto")) => Ok(None),
        Some(Some("16")) => Ok(Some(16)),
        Some(Some("12")) => Ok(Some(12)),
        _ => Err("subdivision must be \"auto\", \"16\" or \"12\"".into()),
    }
}

/// How the onsets of a stretch of bars sit on the beats and on the two grids.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Fit {
    /// Mean distance of the onsets from the nearest of the bar's 16 and 12 equal steps, as a share of a step (0 = all on
    /// it, 0.25 = chance), after taking off the offset.
    pub fit: [f64; 2],
    pub onsets: usize,
    /// Median signed distance of the onsets near a beat from it (positive = the onsets come later), and the spread
    /// (interquartile range) around it.
    pub offset: Option<(f64, f64)>,
}

impl Fit {
    /// The better grid when the onsets tell the two apart.
    fn slots(&self) -> Option<usize> {
        let best = usize::from(self.fit[1] < self.fit[0]);
        (self.onsets >= MIN_ONSETS && self.fit[best] <= MAX_FIT && self.fit[1 - best] - self.fit[best] >= MARGIN).then_some(SLOTS[best])
    }

    fn json(&self, slots: usize) -> Value {
        let fit = |i: usize| (self.onsets > 0).then(|| round(self.fit[i], 3));
        json!({
            "slotsPerBar": slots,
            "fit16": fit(0),
            "fit12": fit(1),
            "onsets": self.onsets,
            "onsetOffsetMs": self.offset.map(|o| round(o.0, 1)),
            "offsetSpreadMs": self.offset.map(|o| round(o.1, 1)),
        })
    }
}

fn quantile(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

/// The onsets' offset from the beats, and its spread. The window follows the median, so an offset near its edge isn't
/// pulled back towards 0.
fn offset(times: &[f64], bars: &[Bar]) -> Option<(f64, f64)> {
    let mut beats: Vec<f64> = bars.iter().flat_map(|b| b.beats.iter().copied()).collect();
    beats.sort_by(f64::total_cmp);
    let mut gaps: Vec<f64> = beats.windows(2).map(|w| w[1] - w[0]).collect();
    gaps.sort_by(f64::total_cmp);
    if gaps.is_empty() {
        return None;
    }
    let window = OFFSET_MS.min(quantile(&gaps, 0.5) / 6.0);
    let mut centre = 0.0f64;
    let mut found = None;
    for _ in 0..4 {
        let mut near: Vec<f64> = times
            .iter()
            .filter_map(|t| {
                let i = beats.partition_point(|b| *b < t - centre);
                [i.checked_sub(1), Some(i)].into_iter().flatten().filter_map(|k| beats.get(k)).map(|b| t - b).min_by(|a, b| (a - centre).abs().total_cmp(&(b - centre).abs()))
            })
            .filter(|d| (d - centre).abs() <= window)
            .collect();
        if near.len() < MIN_OFFSETS {
            break;
        }
        near.sort_by(f64::total_cmp);
        centre = quantile(&near, 0.5).clamp(-window, window);
        found = Some((centre, quantile(&near, 0.75) - quantile(&near, 0.25)));
    }
    found
}

/// Mid and high onsets of `bars` (consecutive) on both grids. The low band is left out: its picks are the least exact
/// and mostly on the beat, where both grids agree. `fallback` is the offset to take off when the stretch has too few
/// onsets near beats for its own.
fn measure(bars: &[Bar], detected: &[Onset], fallback: f64) -> Fit {
    let (Some(first), Some(last)) = (bars.first(), bars.last()) else { return Fit::default() };
    let (from, to) = (first.start - OFFSET_MS, last.start + last.length - OFFSET_MS);
    let times: Vec<f64> = detected.iter().filter(|o| o.band > 0 && o.strength >= MIN_STRENGTH && o.time_ms >= from && o.time_ms < to).map(|o| o.time_ms).collect();
    let offset = offset(&times, bars);
    let shift = offset.map_or(fallback, |o| o.0);
    let mut sum = [0.0; 2];
    let mut count = 0;
    for t in times.iter().map(|t| t - shift) {
        let Some(bar) = bars.partition_point(|b| b.start <= t).checked_sub(1).map(|i| &bars[i]) else { continue };
        if t > bar.start + bar.length {
            continue;
        }
        count += 1;
        for (total, slots) in sum.iter_mut().zip(SLOTS) {
            let x = (t - bar.start) / bar.length * slots as f64;
            *total += (x - x.round()).abs();
        }
    }
    Fit { fit: sum.map(|s| s / f64::from(count.max(1))), onsets: count as usize, offset }
}

/// The slots of every bar, and what they were chosen from.
pub(super) struct Subdivision {
    asked: Option<usize>,
    /// The song's slots per bar and fit.
    pub song: (usize, Fit),
    /// Per section with bars: its index, first bar and one past the last (0-based), slots and fit.
    pub sections: Vec<(usize, (usize, usize), usize, Fit)>,
    /// Slots per bar, for each bar.
    pub bars: Vec<usize>,
}

/// Picks each section's subdivision (or takes `asked`). `starts` are the sections' start times, sorted; bars before the
/// first follow the song.
pub(super) fn pick(bars: &[Bar], starts: &[f64], detected: &[Onset], asked: Option<usize>) -> Subdivision {
    let song = measure(bars, detected, 0.0);
    let song_slots = asked.or(song.slots()).unwrap_or(16);
    let mut per_bar = vec![song_slots; bars.len()];
    let first_bar = |t: f64| bars.partition_point(|b| b.start < t - 0.5);
    let mut sections = Vec::new();
    for (i, start) in starts.iter().enumerate() {
        let (a, b) = (first_bar(*start), starts.get(i + 1).map_or(bars.len(), |n| first_bar(*n)));
        if a >= b {
            continue;
        }
        let fit = measure(&bars[a..b], detected, song.offset.map_or(0.0, |o| o.0));
        let slots = asked.or(fit.slots()).unwrap_or(song_slots);
        per_bar[a..b].fill(slots);
        sections.push((i, (a, b), slots, fit));
    }
    Subdivision { asked, song: (song_slots, song), sections, bars: per_bar }
}

impl Subdivision {
    /// music_rhythm's `subdivision`: the song's, then each section's (`names` parallel to the starts given to pick) that
    /// has a bar `shown`.
    pub fn json(&self, names: &[Value], shown: impl Fn(usize) -> bool) -> Value {
        let mut out = self.song.1.json(self.song.0);
        out["chosenBy"] = json!(if self.asked.is_some() { "caller" } else { "fit" });
        out["sections"] = self
            .sections
            .iter()
            .filter(|(_, (a, b), _, _)| (*a..*b).any(&shown))
            .map(|(i, (a, b), slots, fit)| {
                let mut row = fit.json(*slots);
                row["section"] = names[*i].clone();
                row["bars"] = json!([a + 1, b]);
                row
            })
            .collect();
        out
    }
}

/// Each band's strongest onset in every slot of one bar, for a bar on 12 slots (16 is the analysis's own table).
pub(super) fn slot_grid(bars: &[Bar], detected: &[Onset], slots: usize) -> Vec<[Vec<f64>; 3]> {
    let starts: Vec<f64> = bars.iter().map(|b| b.start).collect();
    let mut grid = vec![[vec![0.0f64; slots], vec![0.0; slots], vec![0.0; slots]]; bars.len()];
    for o in detected {
        if let Some((bar, slot, _)) = onsets::slot_of(&starts, o.time_ms, slots) {
            let cell = &mut grid[bar][o.band][slot];
            *cell = cell.max(o.strength);
        }
    }
    grid
}

/// Slots per beat group in a bar's text: 4 of 16, 3 of 12, or 4 of 12 where a Beat Grid bar counts three beats.
pub(super) fn group(slots: usize, beats: usize) -> usize {
    if slots == 12 && beats == 3 { 4 } else { slots / 4 }
}

pub(super) const FORMAT: &str = "How the bars divide: slotsPerBar 16 (straight sixteenths) or 12 (triplets, 6/8, swing: a beat of 4 is 3 slots), for the song and per section; each bar row's slotsPerBar is its section's. fit16 / fit12 = mean distance of the mid and high onsets (strength 0.2+) from the nearest of the bar's 16 or 12 equal steps, as a share of a step: 0 = all on it, 0.25 = chance. chosenBy fit: a section takes the grid that fits at least 0.04 better (with 24+ onsets and a fit of 0.21 or less), else the song's, which is 16 when undecided; chosenBy caller: the subdivision argument. onsetOffsetMs = median signed distance of the onsets near a beat (within 60 ms or a sixth of a beat) from that beat: positive = the onsets come later than the beats, negative = earlier (the beats sit late); offsetSpreadMs = the interquartile range around it. A small spread is a steady shift you can add to grid times; a spread as large as the offset is loose timing, not a shift. Both null with too few onsets. The fits have the offset taken off; beats, bars and slot tables do not.";

#[cfg(test)]
mod tests {
    use super::*;

    /// `count` bars of 2000 ms in four beats.
    fn bars(count: usize) -> Vec<Bar> {
        (0..count).map(|i| i as f64 * 2000.0 + 500.0).map(|start| Bar { start, length: 2000.0, beats: (0..4).map(|b| start + f64::from(b) * 500.0).collect(), tempo: 120.0, db: -10.0 }).collect()
    }

    /// Mid onsets on `steps` of `slots` in each of bars `range`, `late` ms after them.
    fn figure(range: std::ops::Range<usize>, slots: usize, steps: &[usize], late: f64) -> Vec<Onset> {
        range.flat_map(|bar| steps.iter().map(move |s| Onset { time_ms: 500.0 + bar as f64 * 2000.0 + *s as f64 * 2000.0 / slots as f64 + late, band: 1, strength: 0.8 })).collect()
    }

    /// Carol of the Bells' figure: steps 0, 2, 3 and 4 of 6 in each half bar.
    const CAROL: [usize; 8] = [0, 2, 3, 4, 6, 8, 9, 10];

    #[test]
    fn sections_pick_their_own_subdivision() {
        // Eight straight bars, eight of the carol's triplets, eight of plain beats (which both grids fit).
        let bars = bars(24);
        let mut on = figure(0..8, 16, &[0, 2, 4, 7, 8, 10, 12, 14], 0.0);
        on.extend(figure(8..16, 12, &CAROL, 0.0));
        on.extend(figure(16..24, 4, &[0, 1, 2, 3], 0.0));
        let starts = [0.0, bars[8].start, bars[16].start];
        let s = pick(&bars, &starts, &on, None);
        assert_eq!(s.sections.iter().map(|x| x.2).collect::<Vec<_>>(), [16, 12, 16]);
        assert_eq!((s.bars[7], s.bars[8], s.bars[15], s.bars[16]), (16, 12, 12, 16));
        let carol = s.sections[1].3;
        assert!(carol.fit[1] < 0.01 && carol.fit[0] > 0.15, "{carol:?}");
        // A song in triplets throughout carries the plain beats with it; the caller's choice overrides everything.
        let mut on = figure(0..16, 12, &CAROL, 0.0);
        on.extend(figure(16..24, 4, &[0, 1, 2, 3], 0.0));
        assert_eq!(pick(&bars, &starts, &on, None).bars, vec![12; 24]);
        assert_eq!(pick(&bars, &starts, &on, Some(16)).bars, vec![16; 24]);
        // Nothing to go on: 16.
        assert_eq!(pick(&bars, &[], &[], None).song.0, 16);
    }

    #[test]
    fn a_steady_offset_is_reported_and_does_not_sway_the_choice() {
        // Sung onsets 35 ms ahead of the beats: over a quarter of a 16th step, less of a 12th.
        let bars = bars(12);
        for (slots, steps) in [(16, &[0, 2, 4, 6, 7, 8, 10, 12, 14][..]), (12, &CAROL[..])] {
            let s = pick(&bars, &[0.0], &figure(1..12, slots, steps, -35.0), None);
            assert_eq!(s.song.0, slots);
            let (offset, spread) = s.song.1.offset.unwrap();
            assert!((offset + 35.0).abs() < 0.01 && spread < 0.01, "{offset} {spread}");
            assert!(s.song.1.fit[usize::from(slots == 12)] < 0.01, "{:?}", s.song.1);
        }
    }

    #[test]
    fn scattered_onsets_stay_on_16() {
        let bars = bars(16);
        let mut seed = 7u32;
        let on: Vec<Onset> = (0..200)
            .map(|i| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                Onset { time_ms: 500.0 + f64::from(i) * 160.0 + f64::from(seed >> 16) / 65536.0 * 160.0, band: 2, strength: 0.6 }
            })
            .collect();
        let s = pick(&bars, &[0.0], &on, None);
        assert_eq!(s.song.0, 16, "{:?}", s.song.1);
    }

    #[test]
    fn twelve_slots_show_the_figure_in_its_own_slots() {
        let bars = bars(3);
        let grid = slot_grid(&bars, &figure(0..3, 12, &CAROL, 0.0), 12);
        let hits: Vec<usize> = (0..12).filter(|s| grid[1][1][*s] > 0.0).collect();
        assert_eq!(hits, CAROL);
        assert_eq!((group(16, 4), group(12, 4), group(12, 3)), (4, 3, 4));
    }

    #[test]
    fn subdivision_is_auto_16_or_12() {
        assert_eq!(from_args(&json!({})), Ok(None));
        assert_eq!(from_args(&json!({"subdivision":"auto"})), Ok(None));
        assert_eq!(from_args(&json!({"subdivision":"12"})), Ok(Some(12)));
        assert!(from_args(&json!({"subdivision":"24"})).is_err());
    }
}
