# Beat detection benchmark

`scripts/studio_beat_benchmark.py` scores Studio's beat, downbeat and onset detection (`music_rhythm`: Vixen's QM
bar/beat tracker, Studio's regrid and the per-band onsets) against fixed references, so a detector change, and later an
agent that corrects beats, is judged by numbers instead of by ear (B125). It drives the `vixen-studio-mcp` helper,
standard-library Python only.

```sh
cargo build -p studio-mcp                                   # the helper the scorer runs
scripts/studio_beat_benchmark.py --markdown                 # score today's detector (target/show-copy/Media)
scripts/studio_beat_benchmark.py --json new.json --compare studio/benchmark/baseline-default.json   # against the baseline
scripts/studio_beat_benchmark.py --detector aligned --compare studio/benchmark/baseline-default.json   # B92's opt-in
scripts/studio_beat_benchmark.py --beat-checks --markdown   # also score music_rhythm's per-bar beat checks (B126)
scripts/studio_beat_benchmark.py --self-test                # the scoring arithmetic and the synthetic renderer
```

`--detector` picks a named preset (`PRESETS` in the script) and `--detector-args` adds any `music_rhythm` arguments, so
an opt-in detector option (B92's `onsetMode: "aligned"`, preset `aligned`; B129's `beatMode: "checked"`, preset `checked`, the default since B131; the classic beats before it, preset `classic`) is scored on the same songs as the default. `--songs` limits the run,
`--min-strength` ignores weaker onsets. Songs missing from the Media folder are skipped with a note.

## References (`studio/benchmark/beats/`)

One JSON file per song: beats in ms on Vixen's timeline, the scored range, downbeats, and each band's quiet stretches.
Never audio. Each file says how it was made (`method`) and how far to trust it (`confidence`).

| Reference | Kind | Beats | Downbeats | Confidence |
|---|---|---|---|---|
| sandstorm | Darude, *Sandstorm*: electronic, 136 BPM | constant DAW grid fitted on 412 kick attacks, within 1.6 ms median | two checkpoints, 4 bars each: 17.06 s (the bar after B77's 16.6 s entrance, a one-beat pickup) and 94.65 s, both checked by ear (B130) | high (beats), checkpoints only (downbeats) |
| run-rudolph-run | Chuck Berry, *Run Rudolph Run*: 1958 shuffle, ~153 BPM, live drums | grid locally fitted to the drummer, strong hits within 5 ms median | every 4th beat; all five of B77's entrances agree | medium / high |
| wizards-in-winter | Trans-Siberian Orchestra, *Wizards in Winter*: ~148 BPM | locally fitted, within 5 ms median | every 4th beat; 22 of 26 level jumps agree | medium / high (the grid may sit ~15 ms early, see the file) |
| christmas-canon | Trans-Siberian Orchestra, *Christmas Canon*: ballad, ~66 BPM | locally fitted, within 9 ms median | none (no clear entrances) | medium: quarter-note level and phase checked by ear (B130) |
| synthetic-electro-128 | rendered: pad intro, four-on-the-floor, off-beat bass swells, 16th hats, a drumless breakdown | exact | exact | exact |
| synthetic-rock-tempo-change | rendered: 100 then 132 BPM, kick on 1, 3 and the and of 3, snare fills | exact | exact | exact |
| synthetic-ballad-72 | rendered: soft chords on every beat, bass on 1 and 3, a pad-only bridge | exact | exact | exact |

The real songs' beats were not tapped by ear. They come from an onset envelope (log spectral flux) of the song decoded
the way Studio decodes it (MP3 decoder delay removed, as `AudioClip` does), fitted with a beat grid whose residuals were
checked across the whole song, then shifted +9.6 ms (the flux peak's lead on a synthetic attack). The phase was checked
band by band (on Sandstorm the broadband peaks fall on the off-beat; the kick's low burst sets the beat), and downbeats
against B77's hand-located entrances and level jumps. Braden checked two by ear with the reference beats played as
clicks (2026-12-16, B130): Christmas Canon's beat is the ~66 BPM quarter note and the clicks are on it; Sandstorm's bar
starts at 94.65 s, and B77's 16.6 s entrance is a one-beat pickup into the bar at 17.06 s. Synthetic tracks are rendered
by the script from the spec in their file, so every beat, downbeat and hit is exact; their quiet stretches are the parts
where nothing in a band plays.

## What is scored

Per song:
- **Beat F**: F-measure of detected beats against reference beats, one-to-one within ±70 ms (precision / recall shown).
- **Other level F**: the best F against the reference doubled, halved (either phase) or moved to the off-beat. A low
  beat F with a high other-level F is a tempo-octave or phase error, not noise.
- **Offset**: median and interquartile range of matched beats' detected-minus-reference time.
- **Downbeats**: the share of reference downbeats with a detected downbeat within 70 ms (of the checkpoints' bars only,
  where the reference gives checkpoints).

Per band (low < 200 Hz, mid 200-2000 Hz, high > 2 kHz):
- **Within 8 ms of 16th**: the share of onsets (outside quiet stretches, inside the range) within 8 ms of the reference
  16th grid, with the median and spread of their offset to the nearest 16th (offsets beyond 30 ms are left out of the
  median). Swung or played music sits off the straight 16th by nature (Run Rudolph Run's shuffle), so compare a song
  with itself across detectors.
- **Quiet picks**: onsets per minute in the band's quiet stretches (more than 30 dB below the band's loud level for a
  second or more, measured per song), with the count and the seconds of quiet.
- **Onset F** (synthetic only): recall of the band's own rendered hits and precision against every rendered hit
  (a hat's attack reaches the mid band too; a pick there is real), within 25 ms.

## Baseline: the classic detector (2026-12-13, `studio` at d58d72edb)

All onsets, any strength. `studio/benchmark/baseline-default.json` holds the same run for `--compare` (re-scored
2026-12-16 at 88853deae with B130's corrected references: `--detector classic --json studio/benchmark/baseline-default.json`;
only Sandstorm's downbeats changed; re-scored again 2026-12-17 for B138, where again only Sandstorm's downbeats changed,
38% to 75%). This was the default until B131 made `beatMode: "checked"` the default
(2026-12-15); `--detector classic` scores it now, and the default scores as the `checked` table below.

| Song | Ref | Beat F | P / R | Other level F | Offset median (IQR) ms | Tempo | Downbeats |
|---|---|---|---|---|---|---|---|
| christmas-canon | real, medium | 0.55 | 0.41 / 0.82 | 0.81 double | +10.3 (17.4) | 133.4 | – of 0 |
| run-rudolph-run | real, medium | 1.00 | 1.00 / 1.00 | 0.67 half | -20.4 (10.0) | 153.2 | 100% of 120 |
| sandstorm | real, high | 0.25 | 0.25 / 0.24 | 0.67 offbeat | -12.1 (21.0) | 134.7 | 75% of 8 |
| synthetic-ballad-72 | synthetic, exact | 0.99 | 0.98 / 1.00 | 0.67 double | -19.0 (6.7) | 72.0 | 100% of 16 |
| synthetic-electro-128 | synthetic, exact | 0.99 | 0.99 / 1.00 | 0.67 double | -21.9 (7.2) | 128.2 | 100% of 22 |
| synthetic-rock-tempo-change | synthetic, exact | 0.94 | 0.93 / 0.95 | 0.65 double | -22.6 (6.4) | 119.8 | 35% of 20 |
| wizards-in-winter | real, medium | 1.00 | 1.00 / 1.00 | 0.67 double | +3.5 (9.3) | 148.4 | 100% of 113 |

| Song | Band | Onsets | Within 8 ms of 16th | Grid offset median (IQR) ms | Quiet picks /min (n, s) | Onset F (P / R, offset), synthetic |
|---|---|---|---|---|---|---|
| christmas-canon | low | 550 | 7% | +8.0 (30.0) | – | – |
| christmas-canon | mid | 383 | 13% | +8.5 (26.3) | – | – |
| christmas-canon | high | 232 | 9% | +1.2 (27.7) | 0.0 (0, 1) | – |
| run-rudolph-run | low | 1104 | 32% | +0.2 (19.7) | 0.0 (0, 5) | – |
| run-rudolph-run | mid | 848 | 38% | -1.3 (18.6) | 0.0 (0, 5) | – |
| run-rudolph-run | high | 888 | 44% | -1.6 (15.6) | 0.0 (0, 5) | – |
| sandstorm | low | 1272 | 29% | +5.8 (17.5) | 5.8 (2, 21) | – |
| sandstorm | mid | 1478 | 72% | -3.5 (5.1) | 0.0 (0, 3) | – |
| sandstorm | high | 1196 | 70% | -5.0 (5.8) | 0.0 (0, 2) | – |
| synthetic-ballad-72 | low | 409 | 14% | +1.7 (28.8) | 0.0 (0, 9) | 0.19 (0.11 / 1.00, +2.8 ms) |
| synthetic-ballad-72 | mid | 120 | 46% | +6.0 (8.0) | 0.0 (0, 2) | 0.55 (0.40 / 0.86, +6.0 ms) |
| synthetic-ballad-72 | high | 1 | 100% | +0.0 (0.0) | 89.7 (83, 56) | 0.00 (0.67 / 0.00, – ms) |
| synthetic-electro-128 | low | 176 | 49% | +1.0 (12.1) | 0.0 (0, 13) | 0.80 (0.76 / 0.84, +1.8 ms) |
| synthetic-electro-128 | mid | 288 | 54% | -0.4 (5.5) | 0.0 (0, 2) | 0.85 (0.74 / 1.00, -0.2 ms) |
| synthetic-electro-128 | high | 288 | 99% | -0.5 (0.5) | 0.0 (0, 6) | 1.00 (1.00 / 1.00, -0.5 ms) |
| synthetic-rock-tempo-change | low | 177 | 69% | +1.0 (0.5) | 0.0 (0, 2) | 0.81 (0.68 / 1.00, +1.0 ms) |
| synthetic-rock-tempo-change | mid | 212 | 80% | -0.3 (0.8) | 0.0 (0, 2) | 0.88 (0.79 / 1.00, -0.1 ms) |
| synthetic-rock-tempo-change | high | 169 | 99% | -0.1 (0.5) | 0.0 (0, 2) | 1.00 (0.99 / 1.00, -0.1 ms) |
| wizards-in-winter | low | 993 | 14% | +6.1 (31.1) | 8.8 (2, 14) | – |
| wizards-in-winter | mid | 748 | 17% | +12.9 (22.6) | 0.0 (0, 6) | – |
| wizards-in-winter | high | 668 | 19% | +16.3 (18.1) | 0.0 (0, 6) | – |

What it shows:
- **Beats are ~20 ms early.** On every exact synthetic track the tracker's beats sit 19-23 ms before the true beat
  (Run Rudolph Run agrees: -20 ms). Onsets are timed right (within ±1 ms on the synthetic drums), so it is the beat
  tracker's own output, not the timeline.
- **Sandstorm is tracked on the off-beat.** Beat F 0.25, off-beat F 0.67, and a tempo map that wanders through the
  breakdown: the off-beat bass and hats outweigh the kick in the tracker's broadband onset function. Downbeats: 6 of 8
  checkpoint bars (3 of 8 from B130's corrected early checkpoint until B138): the kick and bass hit beat 4 at 16.6 s as
  a one-beat pickup, and since B138 a jump that dies away within its bar is no entrance, so the bars start at 17.06 s.
- **Christmas Canon runs at double tempo** (133 vs ~66 BPM): other-level F 0.81 (double). Whether a ballad's beat
  should be the quarter or the eighth note is a choice; Braden's ear check (B130) says the quarter, so this is an error.
- **Downbeats miss on syncopated rock**: 35% on the synthetic rock track (kick on 1, 3 and the and of 3), where a
  backbeat isn't enough to fix the bar phase; 100% on the songs with clear entrances.
- **Low-band onsets** fit the 16th grid worst everywhere (29% on Sandstorm, as B92 found), and the low band picks many
  weak ripples on a held bass (the synthetic ballad: 409 low picks for 28 hits at any strength, 64 at strength 0.2 or
  more). Quiet-stretch picks are rare (2 each on Sandstorm and Wizards in Winter), but a band with nothing in it at all
  gets weak picks on other bands' attacks (the synthetic ballad's high band: 83 picks in 56 s of quiet, strength about 0.12).

## B92's opt-in: `--detector aligned` (`onsetMode: "aligned"`)

The same run with B92's aligned onsets (low band timed to the hit's attack, low picks dropped where the bass is near
silent, beats and onsets moved onto the 16th grid when close). Brackets: change against the default above. The default
scores the same as before B92 landed.

| Song | Ref | Beat F | P / R | Other level F | Offset median (IQR) ms | Tempo | Downbeats |
|---|---|---|---|---|---|---|---|
| christmas-canon | real, medium | 0.53 (-0.01) | 0.40 / 0.81 | 0.80 double | +18.8 (17.0) | 133.4 | – of 0 |
| run-rudolph-run | real, medium | 1.00 (+0.00) | 1.00 / 1.00 | 0.67 half | -6.3 (7.2) | 153.2 | 100% (+0.00) of 120 |
| sandstorm | real, high | 0.25 (+0.01) | 0.25 / 0.25 | 0.67 offbeat | -3.6 (7.8) | 136.3 | 38% (+0.00) of 8 |
| synthetic-ballad-72 | synthetic, exact | 0.99 (+0.00) | 0.98 / 1.00 | 0.67 double | +0.3 (2.4) | 72.0 | 100% (+0.00) of 16 |
| synthetic-electro-128 | synthetic, exact | 0.99 (+0.00) | 0.99 / 1.00 | 0.67 double | -1.2 (0.7) | 128.2 | 100% (+0.00) of 22 |
| synthetic-rock-tempo-change | synthetic, exact | 0.94 (+0.00) | 0.93 / 0.95 | 0.65 double | -0.1 (0.5) | 119.8 | 35% (+0.00) of 20 |
| wizards-in-winter | real, medium | 1.00 (+0.00) | 1.00 / 1.00 | 0.67 double | +16.3 (10.8) | 148.4 | 100% (+0.00) of 113 |

| Song | Band | Onsets | Within 8 ms of 16th | Grid offset median (IQR) ms | Quiet picks /min (n, s) | Onset F (P / R, offset), synthetic |
|---|---|---|---|---|---|---|
| christmas-canon | low | 552 | 9% (+1) | +9.6 (27.9) | – | – |
| christmas-canon | mid | 383 | 13% (+0) | +8.5 (26.3) | – | – |
| christmas-canon | high | 232 | 9% (+0) | +1.2 (27.7) | 0.0 (0, 1) | – |
| run-rudolph-run | low | 1074 | 30% (-2) | -4.3 (19.8) | 0.0 (0, 5) | – |
| run-rudolph-run | mid | 848 | 38% (-0) | -2.0 (18.6) | 0.0 (0, 5) | – |
| run-rudolph-run | high | 888 | 43% (-1) | -2.2 (15.9) | 0.0 (0, 5) | – |
| sandstorm | low | 964 | 51% (+22) | -4.9 (5.7) | 0.0 (0, 21) | – |
| sandstorm | mid | 1478 | 75% (+3) | -4.8 (3.6) | 0.0 (0, 3) | – |
| sandstorm | high | 1196 | 84% (+14) | -5.0 (2.5) | 0.0 (0, 2) | – |
| synthetic-ballad-72 | low | 226 | 17% (+4) | +0.0 (24.3) | 6.8 (1, 9) | 0.21 (0.13 / 0.50, +0.3 ms) |
| synthetic-ballad-72 | mid | 120 | 46% (+0) | +4.0 (7.8) | 0.0 (0, 2) | 0.55 (0.40 / 0.86, +4.0 ms) |
| synthetic-ballad-72 | high | 1 | 100% (+0) | +0.0 (0.0) | 89.7 (83, 56) | 0.00 (0.67 / 0.00, – ms) |
| synthetic-electro-128 | low | 177 | 44% (-5) | -1.8 (19.8) | 4.7 (1, 13) | 0.65 (0.61 / 0.70, -1.5 ms) |
| synthetic-electro-128 | mid | 288 | 54% (+0) | -1.5 (1.7) | 0.0 (0, 2) | 0.85 (0.74 / 1.00, -1.2 ms) |
| synthetic-electro-128 | high | 288 | 99% (+0) | -1.4 (0.7) | 0.0 (0, 6) | 1.00 (1.00 / 1.00, -1.4 ms) |
| synthetic-rock-tempo-change | low | 153 | 69% (-1) | -0.0 (0.5) | 0.0 (0, 2) | 0.80 (0.67 / 1.00, -0.0 ms) |
| synthetic-rock-tempo-change | mid | 212 | 80% (+0) | -0.0 (0.5) | 0.0 (0, 2) | 0.88 (0.79 / 1.00, +0.0 ms) |
| synthetic-rock-tempo-change | high | 169 | 99% (+0) | +0.0 (0.3) | 0.0 (0, 2) | 1.00 (0.99 / 1.00, +0.0 ms) |
| wizards-in-winter | low | 937 | 15% (+0) | +6.0 (31.6) | 0.0 (0, 14) | – |
| wizards-in-winter | mid | 748 | 16% (-1) | +13.1 (22.1) | 0.0 (0, 6) | – |
| wizards-in-winter | high | 668 | 18% (-1) | +16.6 (17.4) | 0.0 (0, 6) | – |

What it shows:
- **The beat lag is gone where the grid is clear:** beat offsets -19..-23 ms become -1..+0 ms on the synthetic tracks,
  -20 to -6 ms on Run Rudolph Run, -12 to -4 ms on Sandstorm. On Wizards in Winter and Christmas Canon they move to
  +16 and +19 ms, which fits the caveat that those two references may sit early; beat F is unchanged everywhere.
- **Sandstorm's low band follows the grid** (29% to 51% within 8 ms, quiet picks 2 to 0), the high band 70% to 84%.
  Part of any grid-share gain is by construction (onsets within a few ms are snapped), so read it with the offsets.
- **It loses real low hits on the synthetic tracks:** low-band recall 0.84 to 0.70 on the electro track (kick and
  off-beat bass) and 1.00 to 0.50 on the ballad (soft bass on 1 and 3); one new quiet pick on each. The quiet gate or
  the attack re-timing drops some genuine soft low hits: worth a look before the default flips.
- Phase and tempo-octave errors (Sandstorm on the off-beat, Canon at double tempo) and the rock track's downbeats are
  unchanged: aligned mode corrects timing, not the grid's choice.

## Beat checks (B126)

`music_rhythm` with `beatChecks: true` adds per-bar checks an agent reads instead of doing arithmetic on the onset lists
(the beat review in [MCP-AGENT-GUIDE.md](MCP-AGENT-GUIDE.md), steps 2-4): per band the on-beat vs off-beat onset
strength (within 20 ms of beats vs half-beats) and the share of onsets within 8 ms of the bar's 16ths; low/mid hits per
beat on and between beats; a `phase` verdict (on / off / unclear) and an `octaveHint` (0.5 / 1 / 2); the same summed per
section in `sectionChecks`. They measure around the beats moved by `beatLagMs`, the song's median onset offset from its
beats and half-beats (11-18 ms on these songs): at the tracker's own beat times the 20 ms windows missed most on-beat
hits (the synthetic electro track's phase was called wrong in every bar before the lag was added).

`--beat-checks` scores them per bar against the reference: for each bar, the reference says whether its tracked beats
are at the right tempo octave (0.5, 1 or 2 times the reference beat, within 20%) and, at the right octave, on the beat
(within a fifth of a beat of reference beats) or off it (30-50% away). "Phase right" is of the bars with a verdict
(`unclear` and `unknown` don't count), "off-beat bars flagged" of the bars that really are off-beat.

2026-12-13, default detector:

| Song | Bars | Phase called (of known) | Phase right | Off-beat bars flagged | Octave hinted (of known) | Octave right | Wrong-octave bars flagged |
|---|---|---|---|---|---|---|---|
| christmas-canon | 95 | 0 of 0 | – | 0 of 0 | 87 of 95 | 49% | 43 of 95 |
| run-rudolph-run | 120 | 116 of 120 | 99% | 0 of 0 | 120 of 120 | 98% | 0 of 0 |
| sandstorm | 125 | 70 of 114 | 80% | 38 of 84 | 107 of 119 | 98% | 0 of 0 |
| synthetic-ballad-72 | 16 | 13 of 15 | 100% | 0 of 0 | 13 of 15 | 100% | 0 of 0 |
| synthetic-electro-128 | 23 | 16 of 22 | 100% | 0 of 0 | 20 of 22 | 100% | 0 of 0 |
| synthetic-rock-tempo-change | 20 | 18 of 18 | 100% | 0 of 0 | 19 of 19 | 95% | 0 of 1 |
| wizards-in-winter | 113 | 86 of 112 | 80% | 0 of 0 | 112 of 113 | 94% | 0 of 1 |

With `--detector aligned` the same except Sandstorm: phase right 86%, 56 of 86 off-beat bars flagged (attack-timed low
onsets separate the kick from the off-beat bass better).

What it shows:
- **The octave hint is right in 93-100% of bars** wherever the tracker has the right tempo, and flags Christmas Canon's
  double tempo in 45% of its bars and 4 of its 5 sections (`sectionChecks`). The hint for 0.5 rests on "nothing between
  the beats at 100+ BPM, beats 2 and 4 weaker": B125's other songs have 0.5-1.7 low/mid hits between beats per beat in every section with a beat,
  Canon 0.08-0.13. One Sandstorm breakdown section (sparse hits) gets a wrong 0.5.
- **Phase verdicts are right in 99-100% of called bars on clear material** (the rock and synthetic tracks, Run Rudolph
  Run) and 80% on Sandstorm and Wizards in Winter. On Sandstorm the check sees what the detector sees: in the first
  chorus kick and off-beat bass weigh alike in the low band, so it says `unclear` (not `on`); the second chorus comes
  out `off`. Fewer than half of Sandstorm's off-beat bars are flagged per bar, so an agent should read `sectionChecks`
  and the bands' `balance`, not single bars.

## B129's `beatMode: "checked"` (`--detector checked`; the default since B131)

`music_rhythm`'s `beatMode: "checked"` repairs the beat grid itself (B129), with the classic onsets left as they are.
Braden made it the default on 2026-12-15 (B131); `beatMode: "classic"` keeps the tracker's beats as an opt-in.
- **Off-beat stretches move onto the kick.** Where, for 32 beats or more, the low band hits clearly harder on the
  half-beats than on the beats (1.3 times and 0.15 per beat more, over 16 beats each side), those beats move half a beat;
  the seams are re-spaced so no beat is lost or doubled.
- **A drift that comes back is refilled** (B140): from the end of each steady run, its tempo is carried forward; where
  the tracker strays more than 0.12 beat from it (or gains or loses a beat) and within 16 bars is back in step (a whole
  number of beats on at that tempo within 2%, then 9 beats in a row within 0.08 beat of that step), the beats between
  become an even fill when they sit at least as close to the low/mid onsets. `beatRepair.driftMs` lists the stretches.
- **A sparse intro is carried back along the steady line** (B141): beats before the first steady run are replaced by
  the line fitted to that run's first 32 periods (as far as it stays steady), reaching 0.4 beat before the music's
  start so a soft entrance keeps its first beat. Classic steps back from the run's first beat by its first 8 periods.
- **A tempo change starts a fresh bar count** (the middle of the 8 periods before and after a beat differ by more than
  8%, so a stray period or two, like the short pair at a half-beat seam, don't count; B136): the tracker often gains or
  loses a beat while it catches up, so the bar phase is chosen again after it, from the tracker's own bar phase in that
  passage. A bar of one beat or less left where a fresh count starts joins the bar before it.
- **Drum fills point at the next 1**: one to four beats with two or more extra mid/high onsets each, followed by a beat
  back to normal, count towards that beat being a downbeat (half as much as a full section entrance), and a fill's own
  burst no longer counts as an entrance. A level jump now only counts by what it adds to the same beat's jump a bar
  before or after, so a groove that is louder on one beat of every bar is no entrance. Fills count only by how far they
  outnumber those half a bar away (B140): a figure that recurs every two beats says nothing about which beat is 1.
- **Beats move onto the onsets** around them, as aligned mode does (B92's rephase), fixing the tracker's 15-25 ms lag
  (B131).

`beatRepair` in the result lists the moved stretches, refilled drifts, tempo cuts, fill downbeats and the median beat move. Brackets:
change against the default (2026-12-13, `studio` at 6f09191af; the default scores exactly as the baseline above).

| Song | Ref | Beat F | P / R | Other level F | Offset median (IQR) ms | Tempo | Downbeats |
|---|---|---|---|---|---|---|---|
| christmas-canon | real, medium | 0.54 (-0.01) | 0.40 / 0.81 | 0.81 double | +21.4 (19.7) | 133.4 | – of 0 |
| run-rudolph-run | real, medium | 1.00 (+0.00) | 1.00 / 1.00 | 0.67 half | -5.2 (7.5) | 153.2 | 100% (+0.00) of 120 |
| sandstorm | real, high | 1.00 (+0.75) | 1.00 / 1.00 | 0.67 half-odd | -4.6 (2.6) | 136.1 | 100% (+0.25) of 8 |
| synthetic-ballad-72 | synthetic, exact | 0.99 (+0.00) | 0.98 / 1.00 | 0.67 double | +1.8 (3.0) | 72.0 | 100% (+0.00) of 16 |
| synthetic-electro-128 | synthetic, exact | 0.99 (+0.00) | 0.99 / 1.00 | 0.67 double | -1.0 (0.8) | 128.0 | 100% (+0.00) of 22 |
| synthetic-rock-tempo-change | synthetic, exact | 0.93 (-0.01) | 0.93 / 0.93 | 0.64 double | -0.0 (0.6) | 120.4 | 60% (+0.25) of 20 |
| wizards-in-winter | real, medium | 1.00 (+0.00) | 1.00 / 1.00 | 0.67 double | +16.7 (11.4) | 148.4 | 100% (+0.00) of 113 |

The onset table is unchanged (classic onsets). `--detector checked-aligned` (both opt-ins) scores the same beats
(Sandstorm 1.00 and 100% of downbeats since B141, rock downbeats 60%) on top of aligned mode's onset table, unchanged
from the aligned run above.

What it shows:
- **Sandstorm is on the beat**: beat F 0.25 to 0.89. Both loud sections (about 31-85 s and 146-222 s) were tracked on
  the off-beat and move; the drumless intro and the breakdown stay as tracked. The same test finds no stretch to move on
  any other song (the closest, Wizards in Winter's intro, leans that way for under 32 beats).
- **The beat lag is gone** where the grid is clear: -19..-23 ms to -1..+2 ms on the synthetic tracks, -20 to -5 ms on
  Run Rudolph Run. Wizards in Winter and Christmas Canon move to +17 and +21 ms, as in aligned mode (their references
  may sit early).
- **Syncopated rock downbeats 35% to 60%**: after the tempo change the fills put the bars right (bars 9-20). The first
  7 bars (before the change, no fill) still follow the tracker's bar phase, which is on beat 3 there: the groove alone
  (kick on 1, 3 and the and of 3) doesn't say which kick is 1. The classic 35% was partly luck: its single bar count
  slipped two beats at the tempo change.
- **Sandstorm's pickup is no downbeat** (B138, both modes): 3 to 6 of 8 checkpoint bars. A level jump counts as an
  entrance only as far as the bar after the entrance's bar still stands above the beat before the jump (plus 3 dB),
  so the kick-and-bass stabs on beat 4 at 16.6 s and 20.1 s, which die away within their bar, no longer outvote the
  band entering on 1 at 24.1 s. Every other song and beat F score as before. The two bars it still missed (checked mode)
  were each checkpoint's fourth bar, 75-90 ms off where the beats drift (from about 21 s in the intro, and at 100 s).
- **Sandstorm's drifts are refilled** (B140, checked mode): beat F 0.89 to 0.98, downbeats 6 to 8 of 8 checkpoint bars
  (2026-12-17, `studio` at 8817b72a4 plus B140). At 21-31 s the tracker ran ~418 ms beats over the 16th-note bass riff
  (no kick to hold it) onto the off-beat and back a beat on, and through the breakdown (84-147 s) it ran 2-4% fast;
  both are now even beats at the carried 441 ms, and the bar count no longer slips a beat between passages (it had
  read 3, 2, then 1 beats off the reference grid). With one unbroken count, the riff's bursts every other beat had
  read as fills pointing at beats 2 and 4 and outvoted the entrances; fills now count only by their excess over the
  beat half a bar away. Every other song scores exactly as before, in every preset, and classic is unchanged. What is
  left on Sandstorm is the drumless intro (3-8 s), whose beats, carried back from the first steady run, sit 75-100 ms
  late.
- **Sandstorm's intro is on the beat** (B141, checked mode): beat F 0.98 to 1.00 (2026-12-17, `studio` at 79fa78334
  plus B141); no beat is more than 40 ms off the reference grid (18 were, all at 3-10.5 s). The intro was carried back
  from the first steady run's first beat (12.24 s, 23 ms late) by the mean of its first 8 periods (437 ms, the true beat
  440.9), so the error grew toward the song start; the line through the run's 32 periods puts the intro within 20 ms.
  electro-128's tempo reads 128.0 instead of 128.2 (its pad intro likewise); every other score, song and preset is
  unchanged, and classic is unchanged.
- **A drum fill no longer costs a beat** (#92, checked mode; 2026-12-24): a stretch the tracker wandered through is
  refilled with even beats, and the bar count used to restart after it on whatever beat then scored best, so one bar
  could come out at two or three beats with every later downbeat off. Where the tempo fitted on both sides agrees and
  the stretch is a whole number of beats (within a quarter beat, up to 64 beats) the count now runs on; elsewhere it
  still restarts and `beatRepair.unsureCountMs` says where. Every score above is unchanged in the default, classic and
  checked-aligned presets. Of 26 show songs, three lose their short bars (Nightmare on My Street, Deck the Halls, one
  Coldest Winter file; in the first, chord changes after the fill move back onto beat 1) and the rest keep every bar.
  Which beat is 1 in Coldest Winter stays a near tie.
- Christmas Canon's double tempo is unchanged: checked mode corrects phase, not the metrical level (B126's checks
  report that).

## Comparing a detector change

Run the default first if the songs or the build changed (`--json`), then the change with `--compare` on that file:
every beat F, downbeat share and 16th-grid share prints its change in brackets. A change is better when it raises
beat F / downbeat share / grid share or lowers quiet picks on the exact synthetic tracks without lowering them on the
real songs; on the real songs, differences under about 5 ms in offsets are within the references' own accuracy.
Real-song references improve by correction: when an agent or a listener finds a wrong beat, fix the file and say so in
its `method`.
