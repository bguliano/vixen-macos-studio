//! A corrected beat grid an agent writes and the rhythm tools read back (B127): the sequence's "Beat Grid" mark
//! collection, one mark per beat, text "1" on a downbeat and the beat's number in its bar otherwise. sequence_beat_grid
//! writes it from the tracker and corrects it (shift, off-beat phase, half or double tempo, bar phase from a bar on), one
//! undo step per call. When a sequence has one, music_rhythm, music_analyze, sequence_music_marks, sequence_onset_marks
//! and the porting grid (grid_points) take its beats and bars as given instead of re-tracking.
use super::{analyse_to_edit, filename, mark_effects::sequence_audio, onsets, record, rhythm, string, Gate};
use crate::{app::AppCore, sequence::SequenceSession, undo::UndoAction};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use vixen_core::{marks::Mark, Color, MarkCollection, TimeSpan};

pub(super) const BEAT_GRID: &str = "Beat Grid";
/// Beat marks are drawn this long; Vixen's minimum mark duration, as onset marks.
const BEAT_MARK_MS: f64 = 25.0;
/// 4/4, as everywhere in the rhythm tools.
const BEATS_PER_BAR: i64 = 4;
/// At most this many downbeats are listed in a result.
const LISTED_DOWNBEATS: usize = 64;

/// Beat times (sorted, at least 1 ms apart) and which of them start a bar.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Grid {
    pub beats: Vec<f64>,
    pub downbeat: Vec<bool>,
}

impl Grid {
    /// From beats and bar starts (a bar start that is no beat becomes one). Without bar starts, every 4th beat from the
    /// first starts a bar.
    pub fn new(beats: &[f64], bar_starts: &[f64]) -> Self {
        let beats = onsets::dedupe(beats.iter().chain(bar_starts).copied().collect(), 1.0);
        let downbeat = if bar_starts.is_empty() {
            (0..beats.len()).map(|i| i % BEATS_PER_BAR as usize == 0).collect()
        } else {
            beats.iter().map(|t| bar_starts.iter().any(|b| (b - t).abs() < 1.0)).collect()
        };
        let mut grid = Grid { beats, downbeat };
        grid.normalize();
        grid
    }

    /// From a collection's marks: each mark a beat, text "1" a downbeat (marks within 1 ms are one beat). A collection
    /// without any "1" counts bars from its first mark.
    pub fn from_marks(collection: &MarkCollection) -> Self {
        let mut marks: Vec<(f64, bool)> = collection.marks.iter().map(|m| (m.start_time.total_ms(), m.text.trim() == "1")).collect();
        marks.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut grid = Grid { beats: Vec::new(), downbeat: Vec::new() };
        for (t, down) in marks {
            match grid.beats.last() {
                Some(last) if t - last < 1.0 => *grid.downbeat.last_mut().unwrap() |= down,
                _ => {
                    grid.beats.push(t);
                    grid.downbeat.push(down);
                }
            }
        }
        if !grid.downbeat.iter().any(|d| *d) {
            grid.downbeat.iter_mut().enumerate().for_each(|(i, d)| *d = i % BEATS_PER_BAR as usize == 0);
        }
        grid.normalize();
        grid
    }

    /// Whole 4/4 bars before the first downbeat, counted back from it, start bars too.
    fn normalize(&mut self) {
        if let Some(first) = self.downbeat.iter().position(|d| *d) {
            for i in 0..first {
                if (first - i) as i64 % BEATS_PER_BAR == 0 {
                    self.downbeat[i] = true;
                }
            }
        }
    }

    pub fn bar_starts(&self) -> Vec<f64> {
        self.beats.iter().zip(&self.downbeat).filter(|(_, d)| **d).map(|(t, _)| *t).collect()
    }

    /// Each beat's number in its bar: 1 on a downbeat, counting up to the next; beats before the first bar count back
    /// from 4.
    fn numbers(&self) -> Vec<usize> {
        let first = self.downbeat.iter().position(|d| *d).unwrap_or(self.beats.len());
        let mut count = 0;
        (0..self.beats.len())
            .map(|i| {
                if i < first {
                    return (BEATS_PER_BAR as usize + 1 - (first - i)).max(2);
                }
                count = if self.downbeat[i] { 1 } else { count + 1 };
                count
            })
            .collect()
    }

    /// The marks of the collection: beats inside the sequence, each 25 ms long, text its number in the bar.
    fn marks(&self, length: f64) -> Vec<Mark> {
        self.beats
            .iter()
            .zip(self.numbers())
            .filter(|(t, _)| **t >= 0.0 && **t < length)
            .map(|(t, n)| {
                let mut mark = Mark::new(TimeSpan::from_ms((t * 10.0).round() / 10.0));
                mark.duration = TimeSpan::from_ms(BEAT_MARK_MS.min(length - t).max(1.0));
                mark.text = n.to_string();
                mark
            })
            .collect()
    }

    /// Indices of the beats in [from, to).
    fn in_range(&self, (from, to): (f64, f64)) -> Vec<usize> {
        (0..self.beats.len()).filter(|i| self.beats[*i] >= from && self.beats[*i] < to).collect()
    }

    /// Half the gap to the next beat (the previous one for the last beat).
    fn half_gap(&self, i: usize) -> f64 {
        match (self.beats.get(i + 1), i.checked_sub(1).map(|p| self.beats[p])) {
            (Some(next), _) => (next - self.beats[i]) / 2.0,
            (None, Some(prev)) => (self.beats[i] - prev) / 2.0,
            (None, None) => 0.0,
        }
    }

    /// Every beat in range moved by ms; beats moved before 0 are dropped. Refused when a moved beat would pass one
    /// outside the range.
    fn shift(&self, ms: f64, range: (f64, f64)) -> Result<(Grid, usize), String> {
        let moved = self.in_range(range);
        let mut g = self.clone();
        moved.iter().for_each(|i| g.beats[*i] += ms);
        if g.beats.windows(2).any(|w| w[1] - w[0] < 1.0) {
            return Err(format!("A shift of {ms} ms moves beats onto or past their neighbours outside rangeMs; shift less, or widen rangeMs"));
        }
        let keep: Vec<bool> = g.beats.iter().map(|t| *t >= 0.0).collect();
        g.retain(&keep);
        Ok((g, moved.len()))
    }

    /// Every beat in range moved half a beat later (or earlier) onto the off-beat; bar numbers stay with the beats.
    fn flip(&self, earlier: bool, range: (f64, f64)) -> Result<(Grid, usize), String> {
        if self.beats.len() < 2 {
            return Err("The grid needs at least two beats".into());
        }
        let moved = self.in_range(range);
        let mut g = self.clone();
        for i in &moved {
            g.beats[*i] = if earlier {
                self.beats[*i] - i.checked_sub(1).map_or(self.half_gap(*i), |p| (self.beats[*i] - self.beats[p]) / 2.0)
            } else {
                self.beats[*i] + self.half_gap(*i)
            };
        }
        let keep: Vec<bool> = g.beats.iter().map(|t| *t >= 0.0).collect();
        g.retain(&keep);
        Ok((g, moved.len()))
    }

    /// Twice the tempo in range: a beat halfway to the next after every beat (inside the range), and bars of four of
    /// the new beats counted from the range's first downbeat.
    fn double(&self, range: (f64, f64)) -> Result<(Grid, usize), String> {
        let inside = self.in_range(range);
        let mut beats = Vec::with_capacity(self.beats.len() * 2);
        let mut downbeat = Vec::with_capacity(beats.capacity());
        let mut block = Vec::new();
        let mut added = 0;
        for i in 0..self.beats.len() {
            let mine = inside.contains(&i);
            if mine {
                block.push(beats.len());
            }
            beats.push(self.beats[i]);
            downbeat.push(self.downbeat[i]);
            let half = self.half_gap(i);
            if mine && half >= 1.0 && self.beats[i] + half < range.1 {
                block.push(beats.len());
                beats.push(self.beats[i] + half);
                downbeat.push(false);
                added += 1;
            }
        }
        let mut g = Grid { beats, downbeat };
        g.recount(&block);
        Ok((g, added))
    }

    /// Half the tempo in range: every other beat, keeping the range's first downbeat and the beats an even count from
    /// it, then bars of four of the beats left.
    fn halve(&self, range: (f64, f64)) -> Result<(Grid, usize), String> {
        let inside = self.in_range(range);
        let anchor = inside.iter().position(|i| self.downbeat[*i]).unwrap_or(0) as i64;
        let mut keep = vec![true; self.beats.len()];
        for (p, i) in inside.iter().enumerate() {
            keep[*i] = (p as i64 - anchor).rem_euclid(2) == 0;
        }
        let dropped = keep.iter().filter(|k| !**k).count();
        let mut g = self.clone();
        g.retain(&keep);
        let block = g.in_range(range);
        g.recount(&block);
        Ok((g, dropped))
    }

    /// Bars of four counted, in a run of consecutive beat indices, from its first downbeat (forward and back). A run
    /// without one is left as it is.
    fn recount(&mut self, block: &[usize]) {
        let Some(anchor) = block.iter().position(|i| self.downbeat[*i]) else { return };
        for (p, i) in block.iter().enumerate() {
            self.downbeat[*i] = (p as i64 - anchor as i64).rem_euclid(BEATS_PER_BAR) == 0;
        }
        self.normalize();
    }

    /// Beat `beat` of bar `bar` (1-based, as music_rhythm numbers them) becomes a downbeat, with bars of four from
    /// there to the range's end (default the end of the song). Returns how many beats changed.
    fn bar_phase(&self, bar: usize, beat: usize, to: f64) -> Result<(Grid, usize), String> {
        let starts: Vec<usize> = (0..self.beats.len()).filter(|i| self.downbeat[*i]).collect();
        let first_bar = starts.iter().position(|i| self.beats[*i] >= 0.0).unwrap_or(0);
        let Some(&start) = starts.get(first_bar + bar.wrapping_sub(1)) else {
            return Err(format!("bar {bar} is outside 1..{}", starts.len() - first_bar));
        };
        let end = starts.get(first_bar + bar).copied().unwrap_or(self.beats.len());
        if beat == 0 || start + beat - 1 >= end {
            return Err(format!("bar {bar} has {} beats; beat must be 1..{}", end - start, end - start));
        }
        let at = start + beat - 1;
        let mut g = self.clone();
        // The beats before the new downbeat join the bar before.
        g.downbeat[start..at].iter_mut().for_each(|d| *d = false);
        for (k, i) in (at..self.beats.len()).take_while(|i| self.beats[*i] < to).enumerate() {
            g.downbeat[i] = k as i64 % BEATS_PER_BAR == 0;
        }
        g.normalize();
        let changed = g.downbeat.iter().zip(&self.downbeat).filter(|(a, b)| a != b).count();
        Ok((g, changed))
    }

    fn retain(&mut self, keep: &[bool]) {
        let mut k = keep.iter();
        let mut d = keep.iter();
        self.beats.retain(|_| *k.next().unwrap());
        self.downbeat.retain(|_| *d.next().unwrap());
    }

    /// Median tempo of the beats in BPM.
    fn tempo(&self) -> Option<f64> {
        let mut gaps: Vec<f64> = self.beats.windows(2).map(|w| w[1] - w[0]).collect();
        gaps.sort_by(f64::total_cmp);
        gaps.get(gaps.len() / 2).map(|g| 60_000.0 / g)
    }
}

/// The sequence's Beat Grid when it has one with at least two bars.
pub(super) fn stored(s: &SequenceSession) -> Option<Grid> {
    let collection = s.marks().iter().find(|c| c.name == BEAT_GRID && !c.marks.is_empty())?;
    Some(Grid::from_marks(collection)).filter(|g| g.bar_starts().len() >= 2)
}

/// The Beat Grid to analyse `media` on: the sequence's own, when `media` is the sequence's audio.
pub(super) fn for_media(s: &SequenceSession, media: &str) -> Option<Grid> {
    (sequence_audio(s).as_deref() == Some(media)).then(|| stored(s)).flatten()
}

pub(super) const DESCRIPTION: &str = "Write or correct a sequence's beat grid, in one undo step per call: the \"Beat Grid\" mark collection, one mark per beat, text 1 on a downbeat (beat 1 of a bar) and the beat's number in its bar otherwise (4/4). Once a sequence has one, music_rhythm (beats, bars, slot tables, sections and beat checks), music_analyze and sequence_onset_marks (with sequenceId; their bar/16th slots and aligned snapping), sequence_music_marks (its Music - All and bar collections, so effects_on_marks snaps to the corrected beats) and the porting grid of marks_import_from_sequence and effects_port_from_sequence use its beats and bars as given instead of re-tracking the song (with media naming other audio, they track that). action: write (the grid as music_rhythm tracks it now, with onsetMode and beatMode as music_rhythm takes them, default checked; or beatsMs with optional downbeatsMs, else bars of four from the first beat; replaces an existing grid), shift (shiftMs, -2000..2000, positive = later), flipPhase (every beat moved half a beat onto the off-beat, later or with toward:\"earlier\" earlier; bar numbers move with their beats), double (a beat halfway between every two, bars of four of the new beats from the first downbeat in range), halve (every other beat, keeping the first downbeat in range), barPhase (beat `beat` of bar `bar`, as music_rhythm numbers bars now, becomes beat 1, with bars of four from there on), clear (empties it, so the tools re-track). shift, flipPhase, double and halve change only the beats in rangeMs [startMs, endMs] (default all); barPhase recounts up to rangeMs's end. Without a grid yet, a correction starts from the tracked one (media or the sequence's audio). Refused when it changes nothing or would move a beat past a neighbour. Returns the collection, the base it started from (marks, tracked or given), changed (beats moved, added, removed or renumbered), beats, bars, tempoBpm (median), firstDownbeatMs and the downbeats in rangeMs (up to 64).";

pub(super) fn schema() -> Value {
    let string = json!({"type":"string","minLength":1,"maxLength":256});
    let times = json!({"type":"array","items":{"type":"number","minimum":0,"maximum":3600000},"minItems":1,"maxItems":20000});
    json!({
        "sequenceId": string,
        "action": {"type":"string","enum":["write","shift","flipPhase","double","halve","barPhase","clear"]},
        "media": {"type":"string","minLength":1,"maxLength":256,"description":"Profile Media file to track when there is no grid yet (default the sequence's audio)"},
        "onsetMode": rhythm::onset_mode_schema(),
        "beatMode": {"type":"string","enum":rhythm::BeatMode::NAMES,"description":"For write from the tracker: music_rhythm's beatMode, checked (default) or classic."},
        "beatsMs": times.clone(),
        "downbeatsMs": times,
        "shiftMs": {"type":"number","minimum":-2000,"maximum":2000,"examples":[20,-15]},
        "toward": {"type":"string","enum":["later","earlier"]},
        "bar": {"type":"integer","minimum":1,"maximum":10000},
        "beat": {"type":"integer","minimum":1,"maximum":8},
        "rangeMs": {"type":"array","items":{"type":"number","minimum":0,"maximum":3600000},"minItems":2,"maxItems":2,"examples":[[30000,60000]]},
    })
}

/// sequence_beat_grid.
pub(super) fn execute<'a>(core: &'a AppCore, shared: &Arc<Mutex<SequenceSession>>, a: &Value, agent: bool, gate: &mut Gate<'a>) -> Result<Value, String> {
    let action = string(a, "action")?;
    let range = match a.get("rangeMs").and_then(Value::as_array) {
        Some(r) => (r[0].as_f64().unwrap_or(0.0), r[1].as_f64().unwrap_or(f64::MAX)),
        None => (f64::MIN, f64::MAX),
    };
    if range.0 >= range.1 {
        return Err("rangeMs must be [startMs, endMs] with startMs < endMs".into());
    }
    let needs = |field: &str| a.get(field).ok_or_else(|| format!("{action} needs {field}"));
    for (field, only) in [("beatMode", "write"), ("shiftMs", "shift"), ("toward", "flipPhase"), ("bar", "barPhase"), ("beat", "barPhase"), ("beatsMs", "write"), ("downbeatsMs", "write")] {
        if a.get(field).is_some() && action != only {
            return Err(format!("{field} is for action {only}"));
        }
    }
    if action == "clear" {
        let mut s = shared.lock();
        let old = s.marks().to_vec();
        let mut collections = old.clone();
        let collection = collections.iter_mut().find(|c| c.name == BEAT_GRID && !c.marks.is_empty()).ok_or("This sequence has no Beat Grid")?;
        collection.marks.clear();
        let id = collection.id;
        s.set_marks(collections);
        record(&mut s, "Beat grid: clear", UndoAction::MarksChanged { label: "Beat grid: clear".into(), marks: old }, agent);
        return Ok(json!({"collectionId":id.to_string(),"name":BEAT_GRID,"action":action,"beats":0}));
    }
    let current = || if action == "write" { None } else { stored(&shared.lock()) };
    let given = a.get("beatsMs").and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_f64).collect::<Vec<f64>>());
    let mut media = None;
    let (base, source) = match (current(), given) {
        (Some(grid), _) => (grid, "marks"),
        (None, Some(beats)) => {
            let downbeats: Vec<f64> = a.get("downbeatsMs").and_then(Value::as_array).map_or(Vec::new(), |l| l.iter().filter_map(Value::as_f64).collect());
            (Grid::new(&beats, &downbeats), "given")
        }
        (None, None) => {
            if a.get("downbeatsMs").is_some() {
                return Err("downbeatsMs needs beatsMs".into());
            }
            let name = match a.get("media") {
                Some(_) => filename(a, "media")?.to_string(),
                None => sequence_audio(&shared.lock()).ok_or("The sequence has no audio; pass media, or beatsMs")?,
            };
            let (mode, beat) = (onsets::Mode::from_args(a)?, rhythm::BeatMode::from_args(a)?);
            let (starts, beats) = analyse_to_edit(core, shared, agent, gate, || rhythm::tracked_grid(core, &name, mode, beat))?;
            match current() {
                // Someone wrote a grid during the analysis: correct that one rather than replace it.
                Some(grid) => (grid, "marks"),
                None => {
                    media = Some(name);
                    (Grid::new(&beats, &starts), "tracked")
                }
            }
        }
    };
    let (grid, changed) = match action {
        "write" => {
            let n = base.beats.len();
            (base.clone(), n)
        }
        "shift" => base.shift(needs("shiftMs")?.as_f64().unwrap_or(0.0), range)?,
        "flipPhase" => base.flip(a["toward"] == "earlier", range)?,
        "double" => base.double(range)?,
        "halve" => base.halve(range)?,
        "barPhase" => {
            let bar = needs("bar")?.as_u64().unwrap_or(0) as usize;
            let beat = needs("beat")?.as_u64().unwrap_or(0) as usize;
            base.bar_phase(bar, beat, range.1)?
        }
        _ => return Err("Unknown action".into()),
    };
    if changed == 0 {
        return Err(format!("{action} changes nothing here (no beats in rangeMs, or the grid already reads that way)"));
    }
    if grid.bar_starts().len() < 2 {
        return Err("The grid needs at least two bars (two beats with text 1)".into());
    }
    let mut s = shared.lock();
    let length = s.length().total_ms();
    let marks = grid.marks(length);
    if marks.len() < 2 {
        return Err("Fewer than two beats fall inside the sequence".into());
    }
    let mut old = s.marks().to_vec();
    let mut collections = old.clone();
    let id = match collections.iter_mut().find(|c| c.name == BEAT_GRID) {
        Some(existing) => {
            existing.marks = marks;
            existing.sort_marks();
            existing.id
        }
        None => {
            let mut collection = MarkCollection::default();
            collection.name = BEAT_GRID.to_string();
            collection.decorator.color = Color::rgb(250, 120, 200);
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
    let label = format!("Beat grid: {action}");
    record(&mut s, &label, UndoAction::MarksChanged { label: label.clone(), marks: old }, agent);
    let kept = Grid::from_marks(s.marks().iter().find(|c| c.id == id).unwrap());
    let starts = kept.bar_starts();
    let listed: Vec<f64> = starts.iter().copied().filter(|t| *t >= range.0 && *t < range.1).collect();
    let round = |v: f64| (v * 10.0).round() / 10.0;
    let mut out = json!({
        "collectionId": id.to_string(),
        "name": BEAT_GRID,
        "action": action,
        "base": source,
        "changed": changed,
        "beats": kept.beats.len(),
        "bars": starts.len(),
        "tempoBpm": kept.tempo().map(|t| (t * 10.0).round() / 10.0),
        "firstDownbeatMs": starts.first().map(|t| round(*t)),
        "downbeatsMs": listed.iter().take(LISTED_DOWNBEATS).map(|t| round(*t)).collect::<Vec<_>>(),
    });
    if listed.len() > LISTED_DOWNBEATS {
        out["downbeatsTruncated"] = json!(true);
    }
    if let Some(media) = media {
        out["media"] = json!(media);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A steady grid: `bars` bars of four beats `period` ms apart from `start`.
    fn steady(start: f64, period: f64, bars: usize) -> Grid {
        let beats: Vec<f64> = (0..bars * 4).map(|i| start + i as f64 * period).collect();
        let starts: Vec<f64> = beats.iter().step_by(4).copied().collect();
        Grid::new(&beats, &starts)
    }
    const ALL: (f64, f64) = (f64::MIN, f64::MAX);

    #[test]
    fn marks_round_trip_with_bar_numbers_and_pickups() {
        let mut g = steady(1000.0, 500.0, 3);
        g.downbeat = vec![false, false, true, false, false, false, true, false, false, false, true, false];
        let mut c = MarkCollection::default();
        c.marks = g.marks(60_000.0);
        let texts: Vec<&str> = c.marks.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["3", "4", "1", "2", "3", "4", "1", "2", "3", "4", "1", "2"]);
        assert_eq!(Grid::from_marks(&c), g);
        // Marks without numbers count bars from the first; a hand-added mark is a beat inside its bar.
        c.marks.iter_mut().for_each(|m| m.text.clear());
        let plain = Grid::from_marks(&c);
        assert_eq!(plain.bar_starts(), [1000.0, 3000.0, 5000.0]);
        // Beats past the sequence's end aren't written.
        assert_eq!(g.marks(2600.0).len(), 4);
    }

    #[test]
    fn shift_moves_beats_in_range_and_refuses_crossing() {
        let g = steady(1000.0, 500.0, 2);
        let (all, n) = g.shift(20.0, ALL).unwrap();
        assert_eq!(n, 8);
        assert_eq!(all.beats[0], 1020.0);
        assert_eq!(all.bar_starts(), [1020.0, 3020.0]);
        let (part, n) = g.shift(-10.0, (3000.0, 4000.0)).unwrap();
        assert_eq!(n, 2);
        assert_eq!(&part.beats[3..6], [2500.0, 2990.0, 3490.0]);
        assert!(g.shift(600.0, (3000.0, 3400.0)).unwrap_err().contains("neighbours"));
        // Beats moved before 0 are dropped.
        let (early, _) = steady(0.0, 500.0, 2).shift(-100.0, ALL).unwrap();
        assert_eq!(early.beats.len(), 7);
    }

    #[test]
    fn flip_moves_onto_the_off_beat_keeping_bar_numbers() {
        let g = steady(1000.0, 500.0, 2);
        let (later, n) = g.flip(false, ALL).unwrap();
        assert_eq!(n, 8);
        assert_eq!(later.beats[..3], [1250.0, 1750.0, 2250.0]);
        assert_eq!(later.beats[7], 4750.0, "the last beat moves half the previous gap");
        assert_eq!(later.downbeat, g.downbeat);
        let (earlier, _) = g.flip(true, (3000.0, f64::MAX)).unwrap();
        assert_eq!(earlier.beats[3..5], [2500.0, 2750.0]);
    }

    #[test]
    fn double_and_halve_change_the_tempo_octave_and_bars() {
        let g = steady(1000.0, 500.0, 2);
        let (fast, added) = g.double(ALL).unwrap();
        assert_eq!(added, 8);
        assert_eq!(fast.beats.len(), 16);
        assert_eq!(fast.tempo(), Some(240.0));
        assert_eq!(fast.bar_starts(), [1000.0, 2000.0, 3000.0, 4000.0], "bars of four of the new beats");
        let (back, dropped) = fast.halve(ALL).unwrap();
        assert_eq!(dropped, 8);
        assert_eq!(back, g, "halving puts back the beats and bars twice as long");
        // Only inside the range: bar 2 at double speed, bar 1 untouched.
        let (part, added) = g.double((3000.0, f64::MAX)).unwrap();
        assert_eq!(added, 4);
        assert_eq!(part.beats[..5], [1000.0, 1500.0, 2000.0, 2500.0, 3000.0]);
        assert_eq!(part.bar_starts(), [1000.0, 3000.0, 4000.0]);
        // Halving keeps the downbeat's parity even when the range starts on an off-beat.
        let (slow, _) = g.halve((1500.0, f64::MAX)).unwrap();
        assert!(slow.beats.contains(&3000.0) && !slow.beats.contains(&2500.0), "{:?}", slow.beats);
    }

    #[test]
    fn bar_phase_recounts_from_a_bar() {
        let g = steady(1000.0, 500.0, 4);
        let (moved, changed) = g.bar_phase(2, 2, f64::MAX).unwrap();
        assert_eq!(moved.bar_starts(), [1000.0, 3500.0, 5500.0, 7500.0]);
        assert_eq!(changed, 6, "three old downbeats lose it, three beats gain it");
        // Up to the range's end only: later bars keep their old downbeats.
        let (part, _) = g.bar_phase(2, 3, 5000.0).unwrap();
        assert_eq!(part.bar_starts(), [1000.0, 4000.0, 5000.0, 7000.0], "a two-beat bar where the old count resumes");
        assert!(g.bar_phase(5, 1, f64::MAX).unwrap_err().contains("outside 1..4"));
        assert!(g.bar_phase(1, 5, f64::MAX).unwrap_err().contains("beat must be 1..4"));
        assert_eq!(g.bar_phase(1, 1, f64::MAX).unwrap().1, 0, "already so");
    }
}
