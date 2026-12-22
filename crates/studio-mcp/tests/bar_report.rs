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
/// 120 BPM, 4/4 from 500 ms: a click on every beat of 8 bars, over a tone in bars 5 to 8 that makes them the loud ones.
fn song(path: &Path) {
    let sr = 22_050u32;
    let mut samples = vec![0.0f32; (sr as f64 * 17.0) as usize];
    for (i, v) in samples.iter_mut().enumerate() {
        let ms = i as f64 * 1000.0 / f64::from(sr);
        if (8500.0..16_500.0).contains(&ms) {
            *v += 0.25 * (ms / 1000.0 * 400.0 * std::f64::consts::TAU).sin() as f32;
        }
        let since = (ms - 500.0).rem_euclid(500.0);
        if (500.0..16_500.0).contains(&ms) && since < 40.0 {
            *v += 0.6 * ((since / 1000.0 * 3000.0 * std::f64::consts::TAU).sin() * (-since / 10.0).exp()) as f32;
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

/// #78 through the bridge: render_analyze bars:true tells bars that follow the notes from bars that ignore them, finds a
/// 3 ms gap between two effects that no sampled frame shows, a loud bar lit dimly and room lights in another colour (on
/// an element the preview doesn't show), and preview_sheet byBar draws a row per bar.
#[test]
fn bar_report_finds_what_each_bar_gets_wrong() {
    let target = support::target_dir();
    let source = target.join("show-copy");
    let profile = ProfileDir(target.join(format!("studio-mcp-bars-{}", std::process::id())));
    let root = profile.0.clone();
    let _ = std::fs::remove_dir_all(&root);
    copy_dir(&source.join("SystemData"), &root.join("SystemData"));
    copy_dir(&source.join("Module Data Files"), &root.join("Module Data Files"));
    std::fs::create_dir_all(root.join("Media")).unwrap();
    song(&root.join("Media/bars.wav"));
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
        let id = next;
        next += 1;
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).unwrap();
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

    let preview = call!("preview_list", json!({}))["items"][0]["id"].as_str().unwrap().to_string();
    let tree = call!("element_template", json!({"kind":"matrix","name":"Bar Tree","count":8,"pixels":8,"previewId":preview}))["result"]["id"].clone();
    let room = call!("element_template", json!({"kind":"matrix","name":"Room","count":1,"pixels":4}))["result"]["id"].clone();
    let sequence = call!("sequence_create", json!({"lengthMs":17000,"media":"bars.wav"}))["sequenceId"].clone();
    let beats: Vec<f64> = (0..32).map(|i| 500.0 + i as f64 * 500.0).collect();
    call!("sequence_beat_grid", json!({"sequenceId":sequence,"action":"write","beatsMs":beats}));
    let catalog = call!("effect_catalog", json!({"limit":500}));
    let pulse = catalog["items"].as_array().unwrap().iter().find(|e| e["name"] == "Pulse").unwrap()["id"].clone();
    let flat = |target: &Value, start: f64, duration: f64, color: &str, level: f64| {
        json!({"op":"add","typeId":pulse,"targetId":target,"startMs":start,"durationMs":duration,"params":{"LevelCurve":[[0,level],[100,level]],"ColorGradient":[color]}})
    };
    // Bar 1 flashes on the beats, bar 2 between them; bars 3 and 4 are steady but for a 3 ms gap; 5 and 6 are bright, 7
    // is dim, 8 bright. The room shows the tree's red until halfway through bar 6, then green.
    let mut ops: Vec<Value> = (0..4).map(|i| flat(&tree, 500.0 + i as f64 * 500.0, 200.0, "#ff0000", 100.0)).collect();
    ops.extend((0..4).map(|i| flat(&tree, 2750.0 + i as f64 * 500.0, 200.0, "#ff0000", 100.0)));
    ops.extend([
        flat(&tree, 4500.0, 1021.0, "#ffffff", 100.0),
        flat(&tree, 5524.0, 2976.0, "#ffffff", 100.0),
        flat(&tree, 8500.0, 4000.0, "#ff0000", 100.0),
        flat(&tree, 12500.0, 2000.0, "#ff0000", 15.0),
        flat(&tree, 14500.0, 2000.0, "#ff0000", 100.0),
        flat(&room, 8500.0, 3000.0, "#ff0000", 60.0),
        flat(&room, 11500.0, 1000.0, "#00ff00", 60.0),
    ]);
    call!("effects_batch", json!({"sequenceId":sequence,"ops":ops}));

    let plain = call!("render_analyze", json!({"sequenceId":sequence,"previewId":preview,"scope":tree}));
    assert!(plain.get("barReport").is_none(), "opt-in: {plain}");
    let result = call!("render_analyze", json!({"sequenceId":sequence,"previewId":preview,"scope":tree,"bars":true,"compareScope":room}));
    assert_eq!((&result["ok"], &result["flags"], &result["jumpTo"]), (&plain["ok"], &plain["flags"], &plain["jumpTo"]), "the other checks are unchanged");
    let report = &result["barReport"];
    let bars = report["bars"].as_array().unwrap();
    assert_eq!(bars.len(), 8, "{report}");
    assert_eq!((&bars[0]["bar"], &bars[0]["startMs"], &bars[0]["slotsPerBar"]), (&json!(1), &json!(500.0), &json!(16)), "{report}");
    let follow = |i: usize| bars[i]["follow"].as_f64().unwrap();
    assert!(follow(0) > 0.9, "on the beats: {}", bars[0]);
    assert!(follow(1) < 0.0, "between the beats: {}", bars[1]);
    assert_eq!(follow(3), 0.0, "steady: {}", bars[3]);
    assert_eq!(bars[0]["light"], "9... 9... 9... 9...", "{}", bars[0]);
    assert_eq!(bars[1]["light"], "..9. ..9. ..9. ..9.", "{}", bars[1]);
    let flagged = |i: usize, flag: &str| bars[i]["flags"].as_array().unwrap().iter().any(|f| f == flag);
    assert!(!flagged(0, "lowFollow") && flagged(1, "lowFollow") && flagged(3, "lowFollow"), "{report}");
    // The gap at 5521..5524 ms lies between the 20 fps frames, and is the only dip.
    let dips = report["dips"].as_array().unwrap();
    assert_eq!(dips.len(), 1, "{report}");
    assert_eq!((&dips[0]["bar"], &dips[0]["gapMs"], &dips[0]["timeMs"]), (&json!(3), &json!(3.0), &json!(5522.5)), "{report}");
    assert!(flagged(2, "dip") && bars[2]["dips"] == 1, "{report}");
    // Bars 5 to 8 are the loud ones; only 7 is dim.
    assert!(bars[4]["loudness"].as_f64().unwrap() > 0.9 && bars[0]["loudness"].as_f64().unwrap() < 0.1, "{report}");
    assert_eq!((0..8).filter(|&i| flagged(i, "loudButDim")).collect::<Vec<_>>(), [6], "{report}");
    // Colours per half bar: the room turns green halfway through bar 6; a dark room matches nothing and is no mismatch.
    assert_eq!(bars[4]["colors"][0]["match"], true, "{report}");
    assert_eq!((&bars[5]["colors"][0]["match"], &bars[5]["colors"][1]["match"]), (&json!(true), &json!(false)), "{report}");
    assert_eq!((&bars[5]["colors"][1]["scope"], &bars[5]["colors"][1]["compare"]), (&json!("#ff0000"), &json!("#00ff00")), "{report}");
    assert_eq!(bars[7]["colors"][0]["match"], Value::Null, "{report}");
    assert_eq!(report["flags"]["colorMismatch"], 1, "{report}");
    assert_eq!(report["compareScope"]["name"], "Room", "{report}");

    // The offset moves the grid: a step later, bar 2's flashes are one step into its beats, not two, and bar 3's light
    // coming on at 4500 ms is on its last step.
    let moved = call!("render_analyze", json!({"sequenceId":sequence,"previewId":preview,"scope":tree,"bars":true,"barOffsetMs":125,"startMs":2500,"endMs":4700}));
    assert_eq!(moved["barReport"]["bars"].as_array().unwrap().len(), 1, "{moved}");
    assert_eq!((&moved["barReport"]["bars"][0]["startMs"], &moved["barReport"]["bars"][0]["light"]), (&json!(2625.0), &json!(".9.. .9.. .9.. .9.9")), "{moved}");
    assert!(try_call("render_analyze", json!({"sequenceId":sequence,"previewId":preview,"compareScope":room})).unwrap_err().contains("bars:true"));
    let silent = call!("sequence_create", json!({"lengthMs":4000}))["sequenceId"].clone();
    assert!(try_call("render_analyze", json!({"sequenceId":silent,"previewId":preview,"bars":true})).unwrap_err().contains("no audio"));

    // One row per bar, 16 frames each.
    let sheet = call!("preview_sheet", json!({"sequenceId":sequence,"previewId":preview,"startMs":500,"endMs":8500,"byBar":true,"file":"bars.png","confirm":true}));
    assert_eq!((&sheet["rows"], &sheet["columns"], &sheet["tiles"]), (&json!(4), &json!(16), &json!(64)), "{sheet}");
    assert_eq!((&sheet["bars"][1]["bar"], &sheet["bars"][1]["startMs"]), (&json!(2), &json!(2500.0)), "{sheet}");
    assert!(sheet["bars"][0]["illuminated"][0].as_u64().unwrap() >= 64 && sheet["bars"][1]["illuminated"][0] == 0, "{sheet}");
    assert!(std::path::Path::new(sheet["path"].as_str().unwrap()).is_file(), "{sheet}");
    let error = try_call("preview_sheet", json!({"sequenceId":sequence,"previewId":preview,"startMs":0,"endMs":8000,"byBar":true,"fps":2,"file":"bars.png","confirm":true})).unwrap_err();
    assert!(error.contains("framesPerBar"), "{error}");
    if let Some(keep) = std::env::var_os("STUDIO_KEEP_BAR_SHEET") {
        std::fs::copy(sheet["path"].as_str().unwrap(), keep).unwrap();
    }

    drop(try_call);
    drop(rpc);
    drop(input);
    drop(output);
    assert!(child.wait().unwrap().success());
}
