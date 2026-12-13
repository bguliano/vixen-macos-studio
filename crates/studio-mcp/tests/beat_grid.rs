mod support;
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};
/// Removes the test's profile when the test ends, pass or panic.
struct ProfileDir(std::path::PathBuf);
impl Drop for ProfileDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A 16-bit mono WAV of decaying sine bursts: 60 Hz kicks and 6 kHz hats.
fn click_track(path: &std::path::Path, seconds: f64, kicks: &[f64], hats: &[f64]) {
    let sr = 44_100u32;
    let mut samples = vec![0.0f64; (f64::from(sr) * seconds) as usize];
    for (times, freq) in [(kicks, 60.0), (hats, 6000.0)] {
        for t in times {
            let start = (t / 1000.0 * f64::from(sr)) as usize;
            for i in 0..(f64::from(sr) * 0.08) as usize {
                let Some(sample) = samples.get_mut(start + i) else { break };
                let env = (-(i as f64) / (f64::from(sr) * 0.015)).exp();
                *sample += 0.4 * env * (2.0 * std::f64::consts::PI * freq * i as f64 / f64::from(sr)).sin();
            }
        }
    }
    let data: Vec<u8> = samples.iter().flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&sr.to_le_bytes());
    wav.extend_from_slice(&(sr * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    std::fs::write(path, wav).unwrap();
}

/// B127: an agent writes the tracked beat grid as the sequence's "Beat Grid" marks, corrects it (shift, tempo octave,
/// bar phase, off-beat), one undo step each, and music_rhythm, music_analyze, sequence_music_marks and
/// sequence_onset_marks read the corrected grid back instead of re-tracking.
#[test]
fn corrected_beat_grid_is_read_back_and_undone_per_correction() {
    let profile = ProfileDir(support::target_dir().join(format!("studio-mcp-beat-grid-{}", std::process::id())));
    let root = profile.0.clone();
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("Media")).unwrap();
    // 120 BPM: a kick on every beat (louder on 1), hats on the 8ths, from 500 ms for 20 s.
    let beats: Vec<f64> = (0..40).map(|i| 500.0 + i as f64 * 500.0).collect();
    let hats: Vec<f64> = (0..80).map(|i| 500.0 + i as f64 * 250.0).collect();
    click_track(&root.join("Media/clicks.wav"), 21.0, &beats, &hats);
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
    let mut try_call = |name: &str, args: Value| -> Result<Value, String> {
        let result = rpc("tools/call", json!({"name":name,"arguments":args}));
        let text = result["content"][0]["text"].as_str().unwrap().to_string();
        if result["isError"] == true {
            Err(text)
        } else {
            Ok(serde_json::from_str(&text).unwrap())
        }
    };
    macro_rules! call {
        ($name:expr, $args:expr) => {
            try_call($name, $args).unwrap_or_else(|e| panic!("{}: {e}", $name))
        };
    }
    let sequence = call!("sequence_create", json!({"lengthMs":21000,"media":"clicks.wav"}))["sequenceId"].clone();
    let rhythm = |v: &Value| -> (Vec<f64>, Vec<Vec<f64>>) {
        let bars = v["bars"].as_array().unwrap();
        (
            bars.iter().map(|b| b["downbeatMs"].as_f64().unwrap()).collect(),
            bars.iter().map(|b| b["beatsMs"].as_array().unwrap().iter().map(|t| t.as_f64().unwrap()).collect()).collect(),
        )
    };
    let near = |a: &[f64], b: &[f64], tol: f64| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tol);
    macro_rules! read {
        () => {
            call!("music_rhythm", json!({"sequenceId":sequence,"include":["bars"]}))
        };
    }

    // Without a grid the tracker's beats; writing one starts from them and music_rhythm reads them back.
    let tracked = read!();
    assert_eq!(tracked["beatSource"], "tracker", "{tracked}");
    let (tracked_downbeats, tracked_beats) = rhythm(&tracked);
    assert!(tracked_downbeats.len() >= 4, "{tracked}");
    let written = call!("sequence_beat_grid", json!({"sequenceId":sequence,"action":"write"}));
    assert!(written["base"] == "tracked" && written["name"] == "Beat Grid" && written["changed"].as_u64().unwrap() > 0, "{written}");
    let grid = read!();
    assert_eq!(grid["beatSource"], "Beat Grid", "{grid}");
    let (downbeats, bar_beats) = rhythm(&grid);
    assert!(near(&downbeats, &tracked_downbeats, 0.15), "{downbeats:?} vs {tracked_downbeats:?}");
    assert!(near(&bar_beats[1], &tracked_beats[1], 0.15), "{bar_beats:?}");
    let marks = call!("sequence_marks", json!({"sequenceId":sequence}));
    let collection = marks.as_array().unwrap().iter().find(|c| c["name"] == "Beat Grid").unwrap().clone();
    let texts: Vec<&str> = collection["marks"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap()).collect();
    assert_eq!(texts.iter().filter(|t| **t == "1").count(), downbeats.len(), "{texts:?}");

    // Shift: every beat 20 ms later, read back, and one undo puts it back.
    let shifted = call!("sequence_beat_grid", json!({"sequenceId":sequence,"action":"shift","shiftMs":20}));
    assert_eq!(shifted["base"], "marks", "{shifted}");
    let (moved, _) = rhythm(&read!());
    assert!(near(&moved, &downbeats.iter().map(|t| t + 20.0).collect::<Vec<_>>(), 0.15), "{moved:?}");
    let status = call!("sequence_status", json!({"sequenceId":sequence}));
    assert!(status["undo"][0].as_str().unwrap().starts_with("Beat grid: shift"), "{status}");
    call!("sequence_undo", json!({"sequenceId":sequence}));
    assert!(near(&rhythm(&read!()).0, &downbeats, 0.15));

    // Tempo octave: double makes bars half as long at twice the tempo, halve puts the beats back.
    let tempo = |v: &Value| v["tempoMap"][0]["bpm"].as_f64().unwrap();
    let before = tempo(&grid);
    call!("sequence_beat_grid", json!({"sequenceId":sequence,"action":"double"}));
    let doubled = read!();
    assert!((tempo(&doubled) - 2.0 * before).abs() < 2.0, "{} vs {before}", tempo(&doubled));
    let bars_now = rhythm(&doubled).0.len();
    assert!((downbeats.len() * 2 - 1..=downbeats.len() * 2).contains(&bars_now), "{bars_now} bars from {}: {doubled}", downbeats.len());
    call!("sequence_beat_grid", json!({"sequenceId":sequence,"action":"halve"}));
    let halved = read!();
    assert!((tempo(&halved) - before).abs() < 1.0 && near(&rhythm(&halved).1[1], &bar_beats[1], 0.15), "{halved}");
    call!("sequence_undo", json!({"sequenceId":sequence}));
    call!("sequence_undo", json!({"sequenceId":sequence}));

    // Bar phase: beat 2 of bar 2 becomes its downbeat, and bars count on from there.
    let phased = call!("sequence_beat_grid", json!({"sequenceId":sequence,"action":"barPhase","bar":2,"beat":2}));
    assert!(phased["changed"].as_u64().unwrap() >= 2, "{phased}");
    let (rephased, _) = rhythm(&read!());
    assert!((rephased[1] - bar_beats[1][1]).abs() <= 0.15, "{rephased:?} vs {:?}", bar_beats[1]);
    assert!((rephased[2] - bar_beats[2][1]).abs() <= 0.15, "{rephased:?}");
    call!("sequence_undo", json!({"sequenceId":sequence}));

    // Off-beat: every beat half a beat later (bar numbers move with their beats), only inside rangeMs.
    let from = downbeats[2];
    call!("sequence_beat_grid", json!({"sequenceId":sequence,"action":"flipPhase","rangeMs":[from, 21000]}));
    let (flipped, flipped_beats) = rhythm(&read!());
    let half = |a: f64, b: f64| (a + b) / 2.0;
    assert!((flipped[1] - downbeats[1]).abs() <= 0.15 && (flipped[2] - half(bar_beats[2][0], bar_beats[2][1])).abs() <= 0.2, "{flipped:?}");
    assert!((flipped_beats[2][1] - half(bar_beats[2][1], bar_beats[2][2])).abs() <= 0.2, "{flipped_beats:?}");
    call!("sequence_undo", json!({"sequenceId":sequence}));

    // The other readers: the Music marks, music_analyze's bars and slots and aligned onset marks use the grid.
    call!("sequence_beat_grid", json!({"sequenceId":sequence,"action":"shift","shiftMs":30}));
    let shifted_downbeats: Vec<f64> = downbeats.iter().map(|t| t + 30.0).collect();
    call!("sequence_music_marks", json!({"sequenceId":sequence,"media":"clicks.wav"}));
    let marks = call!("sequence_marks", json!({"sequenceId":sequence}));
    let times = |name: &str| -> Vec<f64> {
        marks.as_array().unwrap().iter().find(|c| c["name"].as_str().unwrap().contains(name)).unwrap()["marks"].as_array().unwrap().iter().map(|m| m["timeMs"].as_f64().unwrap()).collect()
    };
    assert!(near(&times("(Bar)"), &shifted_downbeats, 0.15), "{:?}", times("(Bar)"));
    assert!(times("Music - All").len() >= shifted_downbeats.len() * 4 - 4, "{:?}", times("Music - All"));
    let analysed = call!("music_analyze", json!({"media":"clicks.wav","sequenceId":sequence}));
    assert_eq!(analysed["beatSource"], "Beat Grid", "{analysed}");
    let bars: Vec<f64> = analysed["barsMs"].as_array().unwrap().iter().map(|t| t.as_f64().unwrap()).collect();
    assert!(near(&bars, &shifted_downbeats, 0.15) && analysed["slotGrid"].as_array().unwrap().len() == bars.len(), "{bars:?}");
    assert_eq!(call!("music_analyze", json!({"media":"clicks.wav"}))["beatSource"], "tracker");
    let onsets = call!("sequence_onset_marks", json!({"sequenceId":sequence,"onsetMode":"aligned","bands":["low"]}));
    assert!(onsets["gridAlignment"]["low"]["onsets"].as_u64().unwrap() > 0, "{onsets}");
    // trackedBeats ignores the grid; clear empties it so the tools track again, and undoes as one step.
    let again = call!("music_rhythm", json!({"sequenceId":sequence,"include":["bars"],"trackedBeats":true}));
    assert!(again["beatSource"] == "tracker" && near(&rhythm(&again).0, &tracked_downbeats, 0.15), "{again}");
    call!("sequence_beat_grid", json!({"sequenceId":sequence,"action":"clear"}));
    assert_eq!(read!()["beatSource"], "tracker");
    call!("sequence_undo", json!({"sequenceId":sequence}));
    assert!(near(&rhythm(&read!()).0, &shifted_downbeats, 0.15));

    // Refusals: a field for another action, a shift through a neighbour, a bar that doesn't exist.
    assert!(try_call("sequence_beat_grid", json!({"sequenceId":sequence,"action":"double","shiftMs":10})).unwrap_err().contains("shiftMs is for action shift"));
    assert!(try_call("sequence_beat_grid", json!({"sequenceId":sequence,"action":"shift","shiftMs":600,"rangeMs":[from, from + 100.0]})).unwrap_err().contains("neighbours"));
    assert!(try_call("sequence_beat_grid", json!({"sequenceId":sequence,"action":"barPhase","bar":500,"beat":2})).unwrap_err().contains("outside"));
    drop(input);
    child.wait().unwrap();
}
