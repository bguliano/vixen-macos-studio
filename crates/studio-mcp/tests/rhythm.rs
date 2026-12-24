mod support;
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};
fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let to = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to)
        } else if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}
/// Removes the test's profile copy when the test ends, pass or panic.
struct ProfileDir(std::path::PathBuf);
impl Drop for ProfileDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const SANDSTORM: &str = "Darude_Sandstorm.mp3";
const RUDOLPH: &str = "10 Run Rudolph Run.mp3";
const CANON: &str = "Christmas Canon.mp3";
const CAROL: &str = "Carol Of The Bells (lindsey stirling).mp3";

/// B77 on two real songs of different tempo, against downbeats checked by hand on the level envelope (where a section
/// enters after a break): Darude's Sandstorm (136 BPM; a drumless intro the tracker reads at ~207 BPM, kick and bass
/// entering on a one-beat pickup, and a breakdown of whole bars) and Chuck Berry's Run Rudolph Run (153 BPM shuffle with
/// a backbeat on 2 and 4).
#[test]
fn music_rhythm_downbeats_match_hand_checked_entrances() {
    let target = support::target_dir();
    let source = target.join("show-copy");
    let media = source.join("Media");
    if ![SANDSTORM, RUDOLPH].iter().all(|song| media.join(song).exists()) {
        eprintln!("skipped: {SANDSTORM} and {RUDOLPH} are not in the show copy's Media");
        return;
    }
    let profile = ProfileDir(target.join(format!("studio-mcp-rhythm-{}", std::process::id())));
    let root = profile.0.clone();
    let _ = std::fs::remove_dir_all(&root);
    copy_dir(&source.join("SystemData"), &root.join("SystemData"));
    copy_dir(&source.join("Module Data Files"), &root.join("Module Data Files"));
    std::os::unix::fs::symlink(media.canonicalize().unwrap(), root.join("Media")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_vixen-studio-mcp"))
        .args(["--profile", root.to_str().unwrap()])
        .env("VIXEN_MUTE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut next = 1;
    let mut rpc = |method: &str, params: Value| -> Value {
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":next,"method":method,"params":params})).unwrap();
        next += 1;
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    };
    rpc("initialize", json!({"protocolVersion":"2024-11-05","clientInfo":{},"capabilities":{}}));
    let mut call = |arguments: Value| -> Value {
        let result = rpc("tools/call", json!({"name":"music_rhythm","arguments":arguments}));
        assert_eq!(result["isError"], false, "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let downbeats = |v: &Value| -> Vec<f64> { v["bars"].as_array().unwrap().iter().map(|b| b["downbeatMs"].as_f64().unwrap()).collect() };
    let on_a_downbeat = |v: &Value, entrance: f64| {
        let nearest = downbeats(v).into_iter().map(|d| (d - entrance).abs()).fold(f64::MAX, f64::min);
        assert!(nearest <= 60.0, "{entrance} ms is {nearest} ms from the nearest downbeat: {:?}", downbeats(v));
    };

    // Both beat modes: the default (checked, B131) and classic.
    for beat_mode in [None, Some("classic")] {
        let mut rhythm = |song: &str| {
            let mut args = json!({"media":song,"include":["bars"]});
            if let Some(mode) = beat_mode {
                args["beatMode"] = json!(mode);
            }
            call(args)
        };
        let sandstorm = rhythm(SANDSTORM);
        assert_eq!(sandstorm["beatMode"], beat_mode.unwrap_or("checked"));
        // Beat checks are opt-in: the default rows don't change shape.
        assert!(sandstorm["bars"].as_array().unwrap().iter().all(|b| b.get("checks").is_none()) && sandstorm.get("sectionChecks").is_none());
        let first = &sandstorm["tempoMap"][0];
        assert!((first["bpm"].as_f64().unwrap() - 136.0).abs() < 1.5 && first["bar"] == 1, "{beat_mode:?}: {}", sandstorm["tempoMap"]);
        if beat_mode.is_none() {
            // B136: the half-beat seam at the first chorus (31 s) is no tempo change: Sandstorm is one steady tempo, with no
            // bar of a beat or less.
            assert_eq!(sandstorm["tempoMap"].as_array().unwrap().len(), 1, "{}", sandstorm["tempoMap"]);
            let starts = downbeats(&sandstorm);
            assert!(starts.windows(2).all(|w| w[1] - w[0] > 1.5 * 60_000.0 / 136.0), "{starts:?}");
            // B140: the beats hold the constant grid through the bass riff at 21-31 s and the breakdown, where the tracker
            // drifts and comes back a beat on, so all four bars from each entrance start on the grid (440.92 ms beats).
            for entrance in [17_063.0, 94_650.0] {
                for bar in 1..4 {
                    on_a_downbeat(&sandstorm, entrance + bar as f64 * 4.0 * 440.92);
                }
            }
            assert!(!sandstorm["beatRepair"]["driftMs"].as_array().unwrap().is_empty(), "{}", sandstorm["beatRepair"]);
        }
        // The music starts at ~2.15 s; no bar starts in the silence before it.
        assert!(sandstorm["firstDownbeatMs"].as_f64().unwrap() >= 2100.0, "{}", sandstorm["firstDownbeatMs"]);
        // B138: the kick and bass enter at 16.6 s on beat 4 (a pickup, by Braden's ear, B130); the bar starts at 17.06 s,
        // in phase with 94.65 s on Sandstorm's constant grid (44 bars on).
        for entrance in [17_063.0, 94_650.0] {
            on_a_downbeat(&sandstorm, entrance);
        }
        let nearest = downbeats(&sandstorm).into_iter().map(|d| (d - 16_600.0).abs()).fold(f64::MAX, f64::min);
        assert!(nearest > 200.0, "{beat_mode:?}: the 16.6 s pickup is a downbeat");

        let rudolph = rhythm(RUDOLPH);
        assert!((rudolph["tempoMap"][0]["bpm"].as_f64().unwrap() - 153.0).abs() < 2.0, "{}", rudolph["tempoMap"]);
        assert!((rudolph["firstDownbeatMs"].as_f64().unwrap() - 400.0).abs() <= 60.0, "{}", rudolph["firstDownbeatMs"]);
        for entrance in [12_950.0, 44_300.0, 56_825.0, 132_050.0] {
            on_a_downbeat(&rudolph, entrance);
        }
        // The backbeat: mid hits are stronger on 2 and 4 than on 1 and 3, summed over the song.
        let strength = |c: char| c.to_digit(10).unwrap_or(0);
        let (mut on_backbeat, mut on_downbeat) = (0, 0);
        for bar in rudolph["bars"].as_array().unwrap() {
            let mid: Vec<char> = bar["mid"].as_str().unwrap().chars().filter(|c| *c != ' ').collect();
            on_downbeat += strength(mid[0]) + strength(mid[8]);
            on_backbeat += strength(mid[4]) + strength(mid[12]);
        }
        assert!(on_backbeat as f64 > 1.3 * on_downbeat as f64, "{beat_mode:?}: backbeat {on_backbeat} vs 1 and 3 {on_downbeat}");
    }

    // Beat checks (B126) on the classic tracker (beatMode "classic", opt-in since B131): Run Rudolph Run is tracked
    // right, every section on the beat at the right tempo; Sandstorm's detector sits on the off-beat in its second
    // chorus (B125), and the check says so. The tracker runs early, so the beats are checked some 10-25 ms later.
    let sections = |v: &Value| -> Vec<(String, String, Value)> {
        v["sectionChecks"].as_array().unwrap().iter().map(|s| (s["section"].to_string(), s["phase"].as_str().unwrap().into(), s["octaveHint"].clone())).collect()
    };
    let checked = call(json!({"media":RUDOLPH,"include":["bars","sections"],"beatChecks":true,"beatMode":"classic"}));
    assert!(checked["beatMode"] == "classic" && checked.get("beatRepair").is_none(), "{}", checked["beatMode"]);
    let lag = checked["beatLagMs"].as_f64().unwrap();
    assert!((10.0..=25.0).contains(&lag), "{lag}");
    assert!(sections(&checked).iter().all(|(_, phase, octave)| phase == "on" && *octave == json!(1.0)), "{:?}", sections(&checked));
    let row = &checked["bars"][20]["checks"];
    assert!(row["low"]["onGrid"].is_number() && row["hitsPerBeat"].is_number() && row["mid"]["balance"].is_number(), "{row}");
    let checked = call(json!({"media":SANDSTORM,"include":["sections"],"beatChecks":true,"beatMode":"classic"}));
    assert!(checked.get("bars").is_none());
    assert!(sections(&checked).iter().any(|(name, phase, _)| name.contains("Chorus") && phase == "off"), "{:?}", sections(&checked));

    // The default since B131 is beatMode "checked": the beats move onto the onsets (no early lag left) and Sandstorm's
    // off-beat loud sections move onto the kick, so no chorus is off the beat (the drumless intro and a bridge still
    // read off: their checks have no kick to go by).
    let default = call(json!({"media":RUDOLPH,"include":["sections"],"beatChecks":true}));
    assert!(default["beatMode"] == "checked" && default["beatRepair"]["beatShiftMs"].as_f64().unwrap() > 5.0, "{}", default["beatRepair"]);
    let lag = default["beatLagMs"].as_f64().unwrap();
    assert!(lag.abs() < 10.0, "{lag}");
    assert!(sections(&default).iter().all(|(_, phase, octave)| phase == "on" && *octave == json!(1.0)), "{:?}", sections(&default));
    let default = call(json!({"media":SANDSTORM,"include":["sections"],"beatChecks":true}));
    assert!(!default["beatRepair"]["halfBeatMs"].as_array().unwrap().is_empty(), "{}", default["beatRepair"]);
    assert!(sections(&default).iter().all(|(name, phase, _)| !(name.contains("Chorus") && phase == "off")), "{:?}", sections(&default));

    // #91: Sandstorm's first chorus has a kick on nearly every beat of its constant grid (440.92 ms), where its off-beat
    // bass, as loud in the low band, is mostly left out; the ambient intro has bars without drums. Run Rudolph Run's
    // snares sit on 2 and 4.
    let drums = call(json!({"media":SANDSTORM,"include":["drums"]}))["drums"].clone();
    let kicks: Vec<f64> = drums["kicks"].as_array().unwrap().iter().map(|k| k.as_f64().unwrap()).filter(|k| (33_000.0..60_000.0).contains(k)).collect();
    let near = |phase: f64| kicks.iter().filter(|k| ((*k - 94_650.0) / 440.92 - phase + 0.5).rem_euclid(1.0) - 0.5 < 0.12 && ((*k - 94_650.0) / 440.92 - phase + 0.5).rem_euclid(1.0) - 0.5 > -0.12).count();
    let (on_beat, off_beat) = (near(0.0), near(0.5));
    assert!(on_beat >= 50 && on_beat > 3 * off_beat, "{on_beat} on the beat, {off_beat} off it: {kicks:?}");
    assert!(!drums["barsWithoutDrums"].as_array().unwrap().is_empty(), "{drums}");
    let drums = call(json!({"media":RUDOLPH,"include":["drums"]}))["drums"].clone();
    let snares = |step: usize| drums["bars"].as_array().unwrap().iter().filter(|b| matches!(b["pattern"].as_str().unwrap().replace(' ', "").as_bytes()[step], b'S' | b'B')).count();
    assert!(snares(4) + snares(12) > 2 * (snares(0) + snares(8)) && snares(4) >= 60, "{drums}");

    // #77: Carol of the Bells in triplets (steps 0, 2, 3 and 4 of 6 per half bar) reads on 12 slots in every section, the
    // straight songs on 16, and the caller can force either.
    assert_eq!(default["subdivision"]["slotsPerBar"], 16, "{}", default["subdivision"]);
    if media.join(CAROL).exists() {
        let carol = call(json!({"media":CAROL,"include":["bars","sections"]}));
        let split = &carol["subdivision"];
        assert!(split["slotsPerBar"] == 12 && split["fit12"].as_f64().unwrap() + 0.08 < split["fit16"].as_f64().unwrap(), "{split}");
        assert!(split["onsetOffsetMs"].is_number() && split["sections"].as_array().unwrap().iter().all(|s| s["slotsPerBar"] == 12), "{split}");
        let rows = carol["bars"].as_array().unwrap();
        assert!(rows.iter().all(|b| b["slotsPerBar"] == 12 && b["mid"].as_str().unwrap().len() == 15), "{}", rows[0]);
        let figure = rows.iter().filter(|b| {
            let hits: String = ["mid", "high"].map(|band| b[band].as_str().unwrap().replace(' ', "")).join("");
            [0, 2, 3, 4, 6, 8, 9, 10].iter().all(|s| [*s, s + 12].iter().any(|i| hits.as_bytes()[*i] != b'.'))
        });
        assert!(figure.count() >= 8, "{rows:?}");
        let forced = call(json!({"media":CAROL,"include":["bars"],"subdivision":"16"}));
        assert!(forced["subdivision"]["chosenBy"] == "caller" && forced["bars"][0]["mid"].as_str().unwrap().len() == 19, "{}", forced["bars"][0]);
    }

    // #80: music_melody reads Sandstorm's riff note by note on the same bars, and Pachelbel's chords in the Christmas Canon.
    let mut melody = |arguments: Value| -> Value {
        let result = rpc("tools/call", json!({"name":"music_melody","arguments":arguments}));
        assert_eq!(result["isError"], false, "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let riff = melody(json!({"media":SANDSTORM,"rangeMs":[34000,50000],"include":["notes","width"]}));
    let rows = riff["bars"].as_array().unwrap();
    let on_b = rows.iter().filter(|b| b["lead"].as_str().unwrap().starts_with("B4 B4 B4 B4 | B4 - B4 B4 | B4 B4 B4 B4 | B4 ")).count();
    assert!(on_b >= 5 && riff["stereo"] == true && rows[0].get("chord").is_none(), "{rows:?}");
    assert!(rows.iter().all(|b| b["width"].as_f64().is_some_and(|w| w < 0.2) && b["sideDbByBeat"].as_array().unwrap().len() == 4), "{rows:?}");
    let first = &rows.iter().find(|b| b["notes"][0]["step"] == 0).unwrap();
    assert!((first["notes"][0]["timeMs"].as_f64().unwrap() - first["downbeatMs"].as_f64().unwrap()).abs() <= 1.0, "{first}");
    // B163: a Curtain over two of those bars gets the same notes' heights, held until the next note, and one Undo clears them.
    let mut tool = |name: &str, arguments: Value| -> Value {
        let result = rpc("tools/call", json!({"name":name,"arguments":arguments}));
        assert_eq!(result["isError"], false, "{name}: {result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    };
    let element = tool("element_create", json!({"name":"Melody Tree"}))["result"]["ids"][0].clone();
    let sequence = tool("sequence_create", json!({"lengthMs":60000,"media":SANDSTORM}))["sequenceId"].clone();
    let (start, span) = (rows[2]["downbeatMs"].as_f64().unwrap(), rows[2]["lengthMs"].as_f64().unwrap() + rows[3]["lengthMs"].as_f64().unwrap());
    let curtain = tool("effect_add", json!({"sequenceId":sequence,"typeId":vixen_effect_registry::all().iter().find(|d| d.name == "Curtain").unwrap().type_id.to_string(),"targetId":element,"startMs":start,"durationMs":span}))["effectId"].clone();
    let position = |parameters: Value| parameters["parameters"].as_array().unwrap().iter().find(|p| p["name"] == "PositionCurve").unwrap()["value"].clone();
    let before = position(tool("effect_parameters", json!({"sequenceId":sequence,"effectId":curtain})));
    let written = tool("effect_curve_from_melody", json!({"sequenceId":sequence,"effectIds":[curtain],"shape":"step"}));
    let points: Vec<(f64, f64)> = serde_json::from_value(position(tool("effect_parameters", json!({"sequenceId":sequence,"effectId":curtain})))).unwrap();
    let heard: Vec<&Value> = rows[2..4].iter().flat_map(|b| b["notes"].as_array().unwrap()).filter(|n| n["held"] == false).collect();
    assert_eq!(written["effects"][0]["notes"], heard.len(), "{written}");
    for note in heard {
        // Just after the note starts, the curtain is at its height.
        let x = (note["timeMs"].as_f64().unwrap() + 2.0 - start) / span * 100.0;
        let level = points.iter().rev().find(|p| p.0 <= x).unwrap().1;
        assert!((level - note["height"].as_f64().unwrap() * 100.0).abs() < 0.01, "{note}: {level} in {points:?}");
    }
    tool("sequence_undo", json!({"sequenceId":sequence}));
    assert_eq!(position(tool("effect_parameters", json!({"sequenceId":sequence,"effectId":curtain}))), before);
    // #84: the riff's continuous pitch sits on its B4s, and shape pitch puts it on the Curtain; a correction moves one stretch.
    let (from, to) = (start, start + span);
    let sung = tool("music_melody", json!({"media":SANDSTORM,"rangeMs":[from,to],"include":["pitch"],"pitchRange":[64,88],"pitchEveryMs":10}));
    let heard: Vec<f64> = sung["pitch"].as_array().unwrap().iter().filter_map(|p| p["midi"].as_f64()).collect();
    assert!(heard.iter().filter(|m| (*m - 71.0).abs() < 0.3).count() * 2 > heard.len() && heard.len() * 10 > (span * 0.6) as usize, "{heard:?}");
    let thinned = tool("music_melody", json!({"media":SANDSTORM,"rangeMs":[from,to],"include":["pitch"],"pitchRange":[64,88]}));
    assert!(thinned["pitch"].as_array().unwrap().len() < sung["pitch"].as_array().unwrap().len() / 2 && riff.get("pitch").is_none());
    let mut args = json!({"sequenceId":sequence,"effectIds":[curtain],"shape":"pitch","pitchRange":[64,88],"range":[0,100]});
    args["corrections"] = json!([{"rangeMs":[from + 200.0, from + 800.0],"points":[{"timeMs":from + 200.0,"midi":64},{"timeMs":from + 800.0,"midi":88}]}]);
    let written = tool("effect_curve_from_melody", args);
    let points: Vec<(f64, f64)> = serde_json::from_value(position(tool("effect_parameters", json!({"sequenceId":sequence,"effectId":curtain})))).unwrap();
    assert!(points.len() <= 128 && written["effects"][0]["withinPercent"].is_number(), "{written}");
    let level = |ms: f64| {
        let x = ms / span * 100.0;
        let next = points.iter().position(|p| p.0 >= x).unwrap().max(1);
        let (a, b) = (points[next - 1], points[next]);
        a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0)
    };
    assert!((level(350.0) - 25.0).abs() < 4.0 && (level(650.0) - 75.0).abs() < 4.0, "{points:?}");
    tool("sequence_undo", json!({"sequenceId":sequence}));
    let mut melody = |arguments: Value| tool("music_melody", arguments);
    if media.join(CANON).exists() {
        let canon = melody(json!({"media":CANON,"rangeMs":[10000,60000],"include":["chord"]}));
        let chords: Vec<&str> = canon["bars"].as_array().unwrap().iter().map(|b| b["chord"].as_str().unwrap_or("-")).collect();
        assert!(chords.join(" ").contains("D A Bm F#m G D G A D A Bm F#m G"), "{chords:?}");
    }
    drop(input);
    child.wait().unwrap();
}
