# Agent guide: building shows with Vixen Studio over MCP

How to build a show through the `vixen-studio-mcp` bridge, from an empty sequence to a finished, checked show. Setup is
in [MCP-CLIENTS.md](MCP-CLIENTS.md), every tool in [MCP-TOOLS.md](MCP-TOOLS.md), the server's design in [MCP.md](MCP.md),
and what was learned building a whole show this way in [MCP-AGENT-GAPS.md](MCP-AGENT-GAPS.md).

The low-level tools (`effect_add`, `effects_batch`, `effect_set_parameter`...) are always there; the tools below are
compositions of them with predictable results. Every edit is one undo step (`sequence_undo`), most take `dryRun:true`,
and none of them restricts what you can still do by hand.

## The workflow

1. **Learn the display: `display_layout`.** One call: every prop in the main preview with the element id to target,
   `channels` and `control` (a "one channel" prop is a single string that only changes level and colour as a whole:
   Wipes, Chases, Meteors and Spins show nothing on it), `colors` (`"full"` for RGB, otherwise the only colours it can
   show: a red effect on a white-only string is dark), where it sits (centre, box and area, 0–100 of the display),
   `order` (left to right, inside out, bottom to top) and `mirrorPairs`. For one prop's lights, strings and angles use
   `display_geometry` (megatrees, matrices, arches) or the `display://summary` resource.
2. **Make the sequence: `library_new_from_audio`** with the song's path, then `sequence_open` its file.
3. **Plan by bar: `music_rhythm`** with the `sequenceId`: tempo, one row per bar (downbeat, the onset table per band on
   `slotsPerBar` slots: 16, or 12 in triplet, 6/8 and swung sections, so place by that row's slot length; loudness, which earlier bar it repeats) and estimated sections. **`sequence_section_marks`** with no sections
   writes the estimate as the "Sections" marks; correct names and starts by ear and write them again (`sections` by
   `bar` or `startMs`). From here on, tools take a section name.
4. **Beat and hit marks:** `sequence_music_marks` (beats as "Music - All", bars as "Music 1/4 Beat #1 (Bar)") and, for
   rhythm that shows on the timeline, `sequence_onset_marks` (low, mid and high hits with strengths).
5. **Palette: `sequence_palette`** with the show's colours. For fixed-colour props use the colours `display_layout` lists.
   Adds and edits then report `paletteWarnings`, and `render_analyze` checks against it.
6. **Build one example of each section**, by section name:
   - effects on every beat or hit: `effects_on_marks` (`section:"Verse 1"`, `rotateTargets:true` to alternate props);
   - a group of effects per hit (slams, swooshes, marching stripes, a chase across props): `motif_place` with
     `targetSets` from `display_layout`'s `order` (e.g. `leftToRight`), `section`, and `dryRun:true` first;
   - staccato stabs: `effect_step`; still zones on a tree or matrix: `effect_band` (`featherPct`, `exclusive`);
   - long washes, twinkles and fades: `effects_batch` adds, with the section's `startMs`/`endMs` from `sequence_summary`.
   Every placer's result lists `unlitTargets` when an effect it placed can't show on its target (movement on a
   one-channel prop, a Wipe without Location, a colour the prop can't show): fix those before moving on.
7. **Repeat it: `passage_copy`.** `{section:"Chorus 1", toSections:"Chorus*", repeat:true}` puts the chorus on every
   other chorus, laid end to end until each is full; `targetMap` retargets on the way (`mirrorPairs` gives left/right
   twins), `replace:true` clears what was there. Copies keep every parameter.
8. **Review: `sequence_summary`** with `previewId`: per section the effects by type and the props used, and the
   problems: empty sections, effects past the song's end, duplicates, props that stay dark in a section they have
   effects in, props nothing lights. Fix and read it again until `ok`.
9. **Adjust in bulk: `effects_find` / `effects_edit`.** Same filter for both: `range` or `section` (`"Chorus*"`),
   `types`, `targetIds`, `fromBuild`, `layerId`. `effects_edit` sets `params`, `color`, `levelFromEnergy`, `levelScale`,
   `shiftMs`, `stretch`, or deletes (`delete:true, confirm:true`). `levelFromEnergy` (`{range:[20,100]}`) shapes each
   effect's level curve from the song's loudness over its span: a build-up or swell that follows the music. A `Wipe` has
   `LevelCurve` for this too (Studio only: Windows Vixen plays the wipe at full brightness); its `Curve` shapes each
   pulse, and `levelScale` scales that one until `LevelCurve` is set.
10. **Taste check: `render_analyze`** (`marks:["Music - All"]`, `sections:"Sections"`) flags dark stretches, spazzing,
    changes off the beat and colours that lean blue/purple or leave the palette, each with a time to jump to. Watch only
    what it flags: `preview_section_sheet` (key moments of every section in one image), `preview_sheet` (a contact
    sheet of a span) or `preview_video`. **Bar by bar:** `bars:true` adds `barReport`: which bars ignore the notes
    (`follow`, with the notes and the light on each step as text), one-frame dips, loud bars lit dimly, and with
    `compareScope` whether the room lights show the tree's colour. Read three more numbers there: `answers` (aim for
    mostly `moved`; mostly `pumped` is one pattern flickering in place), `flashes` (never more than 3 in a second) and
    `flow` (few bars `known` and many `leapsPerBar` look random; `newBars` should fall where the music changes).
    `preview_sheet` `byBar:true` draws the same bars, one
    per row. **Stuttery, or weak on the drums?** `motion:true` gives the share of time the picture stands still
    (`paused`) and its lone `jumps`; `hitMarks` with your kick marks gives what each kick adds (`gain`) and how bright
    it was `before`: dim the prop ahead of a kick that can't land. Both also per section. **Random colours rather than a
    pattern?** `sequence_layers_report` on the main prop says how much of the show stacks effects: thin out where `moving`
    or `sparkle` is high, slow the `quickWipes`, and vary a white strike that comes in every bar (`longestRun`).
11. **Save: `sequence_save`** with `confirm:true`, and a `label` for milestones (`sequence_versions`,
    `sequence_version_restore`).

## Which tool for which job

| Job | Tool |
|---|---|
| What props are there, where, how controllable, which colours | `display_layout` |
| Where each light of a prop is (strings, height, angle) | `display_geometry` |
| Song structure, bars, tempo, loudness, repeats | `music_rhythm`, then `sequence_section_marks` |
| Which hits are kicks and snares, and which bars have no drums | `music_rhythm` with `include:["drums"]` |
| Which note plays when, chords, lead voice or crowd (stereo width) | `music_melody` |
| Beat, bar and hit marks | `sequence_music_marks`, `sequence_onset_marks` |
| One effect on every mark | `effects_on_marks` |
| A multi-effect figure on every mark, chases across props | `motif_place` (`motif_list`, `motif_save`) |
| Staccato segment walks | `effect_step` |
| Bands and zones by height | `effect_band`; `targetRegion` on adds for angle/height |
| Many explicit edits at once | `effects_batch` (`opsFile` for big ones) |
| Repeat or mirror a passage | `passage_copy` |
| Find effects by section, type, prop, build | `effects_find` |
| Change many effects at once | `effects_edit` |
| Brightness that follows the song's loudness | `effects_edit` `levelFromEnergy` |
| A Curtain, Wipe or other curve that follows the tune's height | `effect_curve_from_melody` |
| A curve that follows a violin's or voice's slides and vibrato | `music_melody` `include:["pitch"]`, then `effect_curve_from_melody` `shape:"pitch"` |
| A Wipe, Curtain or other curve that arrives on each of your own timed points | `effect_curve_from_points` `shape:"smooth"` (or `step`) |
| A level that jumps on every hit and fades before the next | `effect_curve_from_points` `shape:"hitDecay"`, `markCollection`; it puts each hit on the nearest moment the effect reads its curve, which `effect_set_parameter` doesn't |
| Bars or a Spiral that rush on every hit, coast, and land in the same place | `effect_curve_from_hits` (`unit:"pattern"`) |
| Two or more Bars or Spirals in a row that should look like one, e.g. a turn that changes colors | `effect_continue_phase` (sets `StartPhase`) |
| A few single lamps around a main prop | `room_move`; check with `render_analyze` `room`, look with `preview_sheet` `room` |
| What is on at a moment | `effects_find` with `range:[t, t+1]`, `match:"overlaps"` |
| Rebuild one section without losing hand edits | `section_rebuild`, `build_edits`, `build_tag` |
| The whole sequence in one read, with problems | `sequence_summary` |
| Taste checks on the rendered show | `render_analyze`, `sequence_activity` |
| Does the light follow the music, bar by bar; does it move or only get brighter; can you follow it | `render_analyze` `bars:true`, `preview_sheet` `byBar:true` |
| Does the motion flow or stutter; do the kicks land | `render_analyze` `motion:true`, `hitMarks:["<kick marks>"]` |
| Is too much stacked on one prop: layers, moving patterns, sparkle, colours, quick wipes, white strikes | `sequence_layers_report` |
| See it | `preview_section_sheet`, `preview_sheet`, `preview_video`, `preview_frame`, `effect_gallery` |
| See it in the room, with what the room lights do to the walls | `preview3d_video`, `preview3d_frame` |
| Port an old show | `effects_port_from_sequence`, `marks_import_from_sequence` |

## Worked example: a 3-minute show in 23 calls

*Wizards in Winter* on a display of ten one-channel relay strings (each in one fixed colour) and two pixel strips (the
walkthrough in [MCP-AGENT-GAPS.md](MCP-AGENT-GAPS.md); before these tools it took 532 calls and still failed).

1. `display_layout` → ten props are "one channel" with fixed colours (mini trees white, tiers red, bulbs green, star
   blue); `order.leftToRight` is Mini Tree L, Light Strip L, the centre tree, Light Strip R, Mini Tree R;
   `mirrorPairs` pairs the mini trees and the strips.
2. `library_new_from_audio`, `sequence_open`, `music_rhythm`, `sequence_section_marks` (Intro, Verse 1–4, Chorus 1–3,
   Bridge 1–2), `sequence_music_marks`, `sequence_palette` (the props' own colours).
3. `sequence_summary` once, for the section times. Intro: one `effects_batch` (twinkles on the strips, a red fade-up
   on the tiers, the star rising).
4. Verse 1: `effects_on_marks` on "Music - All" with `section:"Verse 1"`, a white Pulse alternating the mini trees
   (`rotateTargets`); a second one on the bars stepping up the tiers. Then `passage_copy`
   `{section:"Verse 1", toSections:"Verse*", repeat:true}`.
5. Chorus 1: `motif_place` `slam` on "Music - All", `section:"Chorus 1"`, one target set per prop in `leftToRight`
   order: a chase across the yard on every beat. One `effects_batch` for meteors on the strips and a glow on the white
   tiers. Then `passage_copy` `{section:"Chorus 1", toSections:"Chorus*", repeat:true}`: the 19 s pattern fills the
   26 s and 41 s choruses.
6. Bridges: one `effects_batch` of twinkles on the centre tree.
7. `sequence_summary` with `previewId` → one problem: Large Bulbs dark through Chorus 1 (white slams on a green-only
   string). `effects_edit` `{section:"Chorus*", targetIds:[<Large Bulbs>], color:"#0aff00"}` fixes all three
   choruses; `effects_edit` `{section:"Bridge*", types:["Twinkle"], levelScale:0.6}` calms the bridges.
8. `sequence_summary` → `ok`. `sequence_render`, `render_analyze` → no dark stretch, no spazzing, changes on the beat.
   `sequence_save` with `label:"walk v2"`.

## Connecting

- **Several clients share one profile; no daemon of your own is needed.** Every bridge on a profile attaches to whoever
  serves it: the app when the profile is open in it, otherwise the first headless bridge, or a session started with
  `vixen-studio-mcp --profile PATH --serve`. Claude Code, your scripts (`--persist`, `call`, `studio/python/vixen_studio.py`)
  and other agents then see the same documents, sequence IDs and undo. Only the process serving the profile holds its lock.
- To keep one session running for a whole build while clients come and go, start `--serve` yourself (no idle limit), or
  point clients at `--persist`, which starts a background session that stops after 10 minutes with no clients.
- Up to eight connections at once. A ninth is refused with a message saying so; a connection idle for 120 seconds frees
  its slot, but a bridge's own keepalive keeps a quiet MCP client connected for as long as the client runs.
- Nothing a single request does ends the connection: a request over 1 MiB, a response over 8 MiB or a tool that fails
  internally gets a JSON-RPC error and the connection carries on. Pass a big batch as `opsFile`; page large lists with
  `limit`. An internal error is logged to the profile log; read the state back before retrying.
- Save explicitly (`sequence_save`); unsaved headless documents end with the session.

## Building notes

- **Pick effects by their look first.** `effect_catalog` (and `effects_library`) give each effect a `looks` text: what it
  does on a megatree, matrix, arch or line in plain words. Two surprises it spells out: plain Vertical `Wipe` moves
  *downward* (set ReverseDirection to rise), and `Chase` and `Spin` on a megatree group light only a one-string sliver
  at a time unless DepthOfEffect is 1, which steps whole strings around the trunk.
- **Left and right can be the other way round from what the names suggest**, as in Vixen on Windows, and Studio keeps
  it so shows look the same everywhere. `Curtain`'s Edge is the side that goes dark first: Edge Left half open lights the
  viewer's *right* half (with TargetPositioning Locations). A `Wipe` in WipeMovement Movement runs Horizontal *right to
  left* as MovementCurve rises, while Count and PulseLength go left to right. Check with `effect_gallery` when it matters.
- **Match effects to props.** One-channel props get level effects (Pulse, Set Level, Twinkle across several of them);
  movement belongs on pixel props, or across props with `motif_place` target sets. Fixed-colour props show only their
  own colours. `sequence_summary` catches what slipped through.
- **Target by where lights sit**, not by guessing string numbers: `targetRegion` on `effect_add`, `effect_band`,
  `effects_batch` and `section_rebuild` ops takes `elementId` plus `angleDeg` (megatrees, 0 front, 90 viewer's right,
  `[315,45]` wraps through the front), `heightPct` (along the strings from the base), `xPct`/`yPct`, measured exactly as
  `display_geometry` reports them. Whole strings that match are one target each; for a height range on a whole tree,
  `effect_band` is one Wipe per string instead of one effect per light.
- **Motifs:** pick a built-in (`motif_list`) or save your own with `motif_save`; two `targetSets` alternate left/right,
  more walk across them in order. `palette`, `ramp` and `levelFromStrength` vary it per hit.
- **Soft zones:** `effect_band` with `featherPct` (or `featherLights`) instead of tuning a parked Wipe by hand; add
  `exclusive:true` and the band cuts whatever was lighting its rows for its time, so stacked zones never overlap.
- **Builds and hand edits:** to rebuild one section, use `section_rebuild` with the section's `range` and a `buildId`
  (e.g. `"chorus-2 v3"`) instead of deleting and re-adding effects: it replaces only that range, tags the new effects,
  and refuses when Braden has hand-edited the section since your build, listing the edits; read them with
  `build_edits`, then rebuild around them with `onHandEdits:"keep"`, or ask before using `"replace"`. Pass `buildId`
  to `effects_batch`, `passage_copy`, `effects_edit`, `motif_place`, `effects_on_marks` and `effect_step` too, so
  `build_edits` and `section_rebuild` see their effects as the build's. Run `build_edits` at the start of a session on an existing show.
- **Porting an old show:** start with `effects_port_from_sequence` `dryRun:true` and `autoZones:true` on the old `.tim`:
  it lists the zones (the old rig's channels grouped by name) to route. Take out the old rig's lag with `offsetMs`
  (e.g. -35), snap with `grid:"16th"` and a `snapToleranceMs` so hand-placed syncopation isn't forced onto the grid,
  read `moves.furthest`, then add `map` (zone → Studio targets) and run it for real with a `buildId`.
  `marks_import_from_sequence` takes the same options when you only want the old timing as marks.
- A step that takes several calls isn't atomic: if one fails, read the state (`sequence_summary`, `effects_find`)
  before retrying, or undo, so nothing is placed twice.

## Checking

- Edits to a sequence playing in the app with output are refused. Once it is stopped, poll `studio_status` until
  `transport` is `stopped` (`activeSequences` names whatever still plays). `execution` is Live Output, which stopping
  playback leaves `open`; it reads `closing` until the controllers have really stopped, then `closed`.
- `sequence_summary` (structure and problems, seconds) before `render_analyze` (taste, from the rendered schedule).
- Before showing anyone a build, run `render_analyze` on the sequence (`scope` your main prop, `marks` your beat
  collection, `palette` your colours). It flags what viewers reject: dark stretches (a dark intro), spazzing (more than 6
  whole-prop changes a second), changes on no mark, and sections that lean blue/purple or leave the palette. Fix what it
  flags, starting from `jumpTo`, then run it again until `ok` is true; watch a `preview_video` of the flagged times only
  when the report isn't enough. It changes nothing.

## Reviewing beats section by section (planned AI-assisted pass)

Beats, downbeats and hits from `music_rhythm` are estimates, and every placer above inherits their errors. This is how
an agent reviews them before building, using `music_rhythm`'s beat checks and the checks of the beat benchmark
(`scripts/studio_beat_benchmark.py`, results in [BEAT-BENCHMARK.md](BEAT-BENCHMARK.md)). It is a procedure, not a tool
yet: corrections are written with `sequence_beat_grid` (step 7).

1. **Read the song once:** `music_rhythm` with `include:["bars","onsets","sections"]` and `beatChecks:true`. Note
   `tempoMap` (a change that doesn't come back is fine; a short detour in the middle of a steady song, as on Sandstorm's
   breakdown, is suspect) and the sections. Start from `sectionChecks` (one row per section: steps 2-4 summed over its
   bars), then look at the bars' `checks` where a section is flagged. Work one section at a time with `rangeMs`.
2. **Tempo octave: `octaveHint`.** How many times faster the music's beat likely is than the tracked one. 0.5 means
   the tracker counts eighths: every tracked beat is hit, almost nothing falls between (`hitsBetweenBeats` a fifth of
   `hitsPerBeat` or less) and beats 2 and 4 are weaker than 1 and 3 (Christmas Canon: 133 BPM for a 66 BPM ballad).
   2 means it found every other beat: the half-beats are hit as often and as hard as the beats, at a tracked 100 BPM
   or less. Trust it per section more than per bar, and remember a ballad's beat can be read either way. The
   benchmark's "other level F" is this check against a reference.
3. **Beat phase: `phase` and each band's `balance`.** `onBeat`/`offBeat` are the summed strengths of onsets within
   20 ms of each beat and each half-beat (the "and"), around the beats moved by `beatLagMs` (the tracker runs 15-25 ms
   early). In music with a kick the beat side must win clearly; `phase` is `off` when the low band's half-beats win
   (balance below -0.2) and `unclear` when it is close, which is what a section whose kick and off-beat bass weigh
   alike shows (Sandstorm's first chorus: the detector sits on the off-beat there, the check can't tell; its second
   chorus comes out `off`). Mid hits on 2 and 4 stronger than on 1 and 3 (the slot table's `mid` row) confirm a
   backbeat, and so the phase.
4. **Grid fit: `onGrid` per band.** The share of the band's onsets within 8 ms of the bar's slots (16 or 12, its `slotsPerBar`): in produced music
   60-100% in the high band is normal; a share near chance (about 25%) for a section whose neighbours score well
   means the beats drifted there. `gridOffsetMs` (per section) says which way, up to
   30 ms; `subdivision`'s `onsetOffsetMs` measures further (sung or played ahead of the beat), and is a steady shift only
   when `offsetSpreadMs` is small.
5. **Downbeats.** Section entrances land on beat 1: compare each section's start and the bars where `levelDb` jumps
   3 dB or more with the downbeats. A jump that keeps landing on beat 2 or 4 means the bar phase is off from there on
   (count how many beats, it can change across a breakdown).
6. **Quiet stretches.** Onsets in a band during a stretch where `energy` (or the band's own level, `energy.bands` with
   `energyBands:true`, B128) is far below the song's loud level are suspect; don't put effects on them.
7. **Correct, then check again.** Beats: `sequence_beat_grid` writes the sequence's `Beat Grid` mark collection (one
   mark per beat, text `1` on a downbeat) and corrects it, one undo step per call. Once it exists, `music_rhythm`
   (`beatSource: "Beat Grid"`), `music_analyze` and `sequence_onset_marks` with the `sequenceId`, `sequence_music_marks`
   (so `effects_on_marks` snaps to the corrected beats) and the porting grid use it as given instead of re-tracking.
   - `action:"write"` first: the grid as `music_rhythm` tracks it now (its default `beatMode:"checked"` already moves
     the beats onto the onsets; `beatMode:"classic"` for the tracker's own), or `beatsMs`/`downbeatsMs` when you have the times.
   - Early or late beats (`gridOffsetMs`, `beatLagMs`, `onsetOffsetMs`): `shift` with `shiftMs` (positive = later), e.g. `20`.
   - `phase: "off"`: `flipPhase` (half a beat later; `toward:"earlier"` for earlier) over that section's `rangeMs`.
   - `octaveHint` 2 or 0.5: `double` or `halve` over the section's `rangeMs`.
   - Entrances landing on beat 2, 3 or 4: `barPhase` with that `bar` and `beat` (bars as `music_rhythm` numbers them
     now); it counts bars of four from there to the end, or to `rangeMs`'s end.
   - `clear` empties the grid; `music_rhythm` with `trackedBeats:true` shows the tracker's beats without clearing it.
   Sections: `sequence_section_marks` with the right starts (by `startMs` where the bar numbers are wrong). Re-run
   step 1 after each correction (the checks now measure the corrected beats) and undo one that made them worse.
   Record each correction (section, what was wrong, by how much) in your notes so it can become a benchmark reference.

The gaps the first version of this procedure ran into are closed: band energy is `energyBands` (B128) and the corrected
beat grid is `sequence_beat_grid` (B127). The per-bar checks of steps 2-4 are `beatChecks` (B126); how often they are right
on the benchmark songs is in [BEAT-BENCHMARK.md](BEAT-BENCHMARK.md#beat-checks-b126).
