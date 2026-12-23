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
/// 120 BPM, 4/4 from 500 ms: a click on every beat of 8 bars.
fn song(path: &Path) {
    let sr = 22_050u32;
    let mut samples = vec![0.0f32; (sr as f64 * 17.0) as usize];
    for (i, v) in samples.iter_mut().enumerate() {
        let ms = i as f64 * 1000.0 / f64::from(sr);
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

/// #83 through the bridge: room_move plays lamps in room order around a prop as one Pulse a lamp and one undo step, within
/// its limits; render_analyze with room passes that and catches the same lamps lit badly by hand; preview_sheet with room
/// draws both. The lamps aren't in the preview.
#[test]
fn a_room_of_lamps_plays_with_the_tree_and_is_checked() {
    let target = support::target_dir();
    let source = target.join("show-copy");
    let profile = ProfileDir(target.join(format!("studio-mcp-room-{}", std::process::id())));
    let root = profile.0.clone();
    let _ = std::fs::remove_dir_all(&root);
    copy_dir(&source.join("SystemData"), &root.join("SystemData"));
    copy_dir(&source.join("Module Data Files"), &root.join("Module Data Files"));
    std::fs::create_dir_all(root.join("Media")).unwrap();
    song(&root.join("Media/room.wav"));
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
    let tree = call!("element_template", json!({"kind":"matrix","name":"Room Tree","count":8,"pixels":16,"previewId":preview}))["result"]["id"].clone();
    let lamps: Vec<Value> = ["Door", "Shelf", "Sofa", "Desk", "Window"].iter().map(|n| call!("element_create", json!({"name":n}))["result"]["ids"][0].clone()).collect();
    let group = call!("element_group", json!({"name":"Living Room","ids":[lamps[0], lamps[1], tree, lamps[2], lamps[3], lamps[4]]}))["result"]["id"].clone();
    let room = json!({"groupId":group,"propId":tree});
    let id = call!("sequence_create", json!({"lengthMs":17000,"media":"room.wav"}))["sequenceId"].clone();
    let catalog = call!("effect_catalog", json!({"limit":500}));
    let effect = |name: &str| catalog["items"].as_array().unwrap().iter().find(|e| e["name"] == name).unwrap()["id"].clone();
    let (pulse, curtain) = (effect("Pulse"), effect("Curtain"));
    let effects = |status: &Value| (status["effects"].as_u64().unwrap(), status["undo"].as_array().unwrap().len());
    let beats: Vec<f64> = (0..16).map(|i| 500.0 + f64::from(i) * 500.0).collect();

    // The tree is red, then rises and falls over 4 s; the lamps walk on the beats, then follow it.
    let flat = |target: &Value, start: f64, duration: f64, color: &str| json!({"op":"add","typeId":pulse,"targetId":target,"startMs":start,"durationMs":duration,"params":{"LevelCurve":[[0,100],[100,100]],"ColorGradient":[color]}});
    call!("effects_batch", json!({"sequenceId":id,"ops":[flat(&tree, 0.0, 8500.0, "#ff0000")]}));
    let rise = call!("effect_add", json!({"sequenceId":id,"typeId":curtain,"targetId":tree,"startMs":8500,"durationMs":4000,
        "params":{"MovementType":"Position","Edge":"Top","PositionCurve":[[0,0],[50,100],[100,0]],"Color":["#ff0000"]}}))["effectId"].clone();

    let before = effects(&call!("sequence_status", json!({"sequenceId":id})));
    let walk = json!({"sequenceId":id,"room":room,"move":"walk","stepsMs":beats,"cutAtMs":8500,"colors":["#ff0000"]});
    let mut dry = walk.clone();
    dry["dryRun"] = json!(true);
    assert_eq!(call!("room_move", dry)["wouldAdd"], 5);
    assert_eq!(effects(&call!("sequence_status", json!({"sequenceId":id}))), before, "a dry run changes nothing");
    let walked = call!("room_move", walk);
    assert_eq!(walked["effectIds"].as_array().unwrap().len(), 5, "one Pulse a lamp: {walked}");
    assert_eq!(walked["lamps"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap()).collect::<Vec<_>>(), ["Door", "Shelf", "Sofa", "Desk", "Window"], "in room order, without the tree");
    assert_eq!(effects(&call!("sequence_status", json!({"sequenceId":id}))), (before.0 + 5, before.1 + 1), "one undo step");
    let followed = call!("room_move", json!({"sequenceId":id,"room":room,"move":"follow","effectIds":[rise],"colors":["#ff0000"]}));
    assert_eq!(followed["effectIds"].as_array().unwrap().len(), 5, "{followed}");

    let analyze = |args: Value| {
        let mut all = json!({"sequenceId":id,"previewId":preview,"scope":tree,"room":room});
        all.as_object_mut().unwrap().extend(args.as_object().unwrap().clone());
        all
    };
    let report = call!("render_analyze", analyze(json!({"startMs":0,"endMs":8500})))["roomReport"].clone();
    assert_eq!((&report["ok"], &report["notes"]["onNoteShare"], &report["notes"]["changes"]), (&json!(true), &json!(1.0), &json!(16)), "{report}");
    // Following: Door is first on and last off, Window on around the top at 10.5 s.
    let placed = call!("sequence_effects", json!({"sequenceId":id}))["effects"].as_array().unwrap().clone();
    let span = |lamp: &Value| {
        let e = placed.iter().find(|e| e["targets"][0] == *lamp && e["startMs"].as_f64().unwrap() >= 8500.0).unwrap();
        (e["startMs"].as_f64().unwrap(), e["startMs"].as_f64().unwrap() + e["durationMs"].as_f64().unwrap())
    };
    let near = |got: (f64, f64), want: (f64, f64)| (got.0 - want.0).abs() < 60.0 && (got.1 - want.1).abs() < 60.0;
    assert!(near(span(&lamps[0]), (8700.0, 12340.0)) && near(span(&lamps[4]), (10300.0, 10740.0)), "{:?} {:?}", span(&lamps[0]), span(&lamps[4]));
    let sheet = call!("preview_sheet", json!({"sequenceId":id,"previewId":preview,"startMs":0,"endMs":13000,"room":room,"rowMs":6500,"file":"room.png","confirm":true}));
    assert_eq!((&sheet["rows"], &sheet["prop"], sheet["lamps"].as_array().unwrap().len()), (&json!(2), &json!("Room Tree"), 5), "{sheet}");
    let picture = std::path::PathBuf::from(sheet["path"].as_str().unwrap());
    assert!(picture.is_file(), "{sheet}");
    if let Some(keep) = std::env::var_os("STUDIO_KEEP_ROOM_SHEET") {
        std::fs::copy(&picture, keep).unwrap();
    }

    // Refusals say what to give instead.
    let mut refused = |tool: &str, args: Value, says: &str| {
        let error = try_call(tool, args).unwrap_err();
        assert!(error.contains(says), "{tool}: {error}");
    };
    refused("room_move", json!({"sequenceId":id,"room":{"lampIds":lamps},"move":"burst","stepsMs":[0,1000]}), "propId");
    refused("room_move", json!({"sequenceId":id,"room":room,"move":"sweep","stepsMs":[0,1000]}), "two or more colors");
    refused("room_move", json!({"sequenceId":id,"room":room,"move":"follow","effectIds":[rise],"stepsMs":[0,1000]}), "stepsMs does not apply");
    refused("room_move", json!({"sequenceId":id,"room":room,"move":"follow","effectIds":[walked["effectIds"][0]]}), "no curve named PositionCurve");
    refused("render_analyze", json!({"sequenceId":id,"previewId":preview,"stillMs":2000}), "needs room");
    refused("preview_sheet", json!({"sequenceId":id,"previewId":preview,"startMs":0,"endMs":1000,"room":room,"cols":4,"file":"room.png","confirm":true}), "cols doesn't apply");

    // Four times the beat is more bursts than a room may flash, so most are left out.
    call!("sequence_clear", json!({"sequenceId":id,"confirm":true}));
    let fast: Vec<f64> = (0..32).map(|i| 500.0 + f64::from(i) * 125.0).collect();
    let burst = call!("room_move", json!({"sequenceId":id,"room":room,"move":"burst","stepsMs":fast,"colors":["#ff0000","#00ff00"],"crossMs":0}));
    assert!(burst["limited"]["flashes"].as_u64().unwrap() > 10, "{burst}");
    let report = call!("render_analyze", analyze(json!({"startMs":0,"endMs":6000})))["roomReport"].clone();
    assert!(report["flags"]["roomFlashes"] == 0 && report["flags"]["tooFast"] == 0 && report["roomFlashes"]["count"].as_u64().unwrap() >= 8, "{report}");

    // Colours that change 0.5 ms after a sampled frame, so the frame lands inside the Pulse's 1 ms step: still one change.
    call!("sequence_clear", json!({"sequenceId":id,"confirm":true}));
    let between: Vec<f64> = (0..8).map(|i| 1000.5 + f64::from(i) * 500.0).collect();
    call!("room_move", json!({"sequenceId":id,"room":room,"move":"sweep","stepsMs":between,"crossMs":0,"colors":["#ff0000","#ffffff"]}));
    let report = call!("render_analyze", analyze(json!({"startMs":0,"endMs":4900})))["roomReport"].clone();
    assert!(report["flags"]["tooFast"] == 0 && report["lamps"].as_array().unwrap().iter().all(|l| l["changes"] == 8 && l["closestMs"].as_f64().unwrap() > 450.0), "{report}");

    // By hand: Door off the beats in a colour the tree lacks, Shelf with a 3 ms gap, Sofa blinking for 50 ms, then nothing
    // for the rest; and the whole room at five flashes a second from 12 s.
    call!("sequence_clear", json!({"sequenceId":id,"confirm":true}));
    let mut ops = vec![
        flat(&tree, 0.0, 17000.0, "#ff0000"),
        flat(&lamps[0], 750.0, 300.0, "#0000ff"),
        flat(&lamps[0], 1750.0, 300.0, "#0000ff"),
        flat(&lamps[1], 1000.0, 1011.0, "#ff0000"),
        flat(&lamps[1], 2014.0, 986.0, "#ff0000"),
        flat(&lamps[2], 3000.0, 50.0, "#ff0000"),
    ];
    ops.extend((0..10).flat_map(|i| lamps.iter().map(|l| flat(l, 12000.0 + f64::from(i) * 200.0, 100.0, "#ff0000")).collect::<Vec<_>>()));
    call!("effects_batch", json!({"sequenceId":id,"ops":ops}));
    let result = call!("render_analyze", analyze(json!({})));
    let report = &result["roomReport"];
    assert_eq!(report["ok"], false, "{report}");
    let of = |key: &str, lamp: &str| report[key].as_array().unwrap().iter().filter(|r| r["lamp"] == lamp).cloned().collect::<Vec<_>>();
    assert_eq!(report["notes"]["offNote"].as_array().unwrap().iter().filter(|r| r["lamp"] == "Door" && r["timeMs"].as_f64().unwrap() < 5000.0).count(), 2, "{report}");
    assert_eq!((of("dips", "Shelf").len(), &of("dips", "Shelf")[0]["gapMs"]), (1, &json!(3.0)), "{report}");
    // The room's own 100 ms flashes keep the limit, though both edges fall on sampled frames.
    assert_eq!((report["tooFast"].as_array().unwrap().len(), &of("tooFast", "Sofa")[0]["gapMs"]), (1, &json!(50.0)), "{report}");
    let still = report["still"].as_array().unwrap();
    assert!(still.len() == 1 && (still[0]["startMs"].as_f64().unwrap() - 3050.0).abs() < 30.0 && (still[0]["endMs"].as_f64().unwrap() - 12000.0).abs() < 30.0, "{report}");
    assert_eq!((&report["offPropColors"][0]["lamps"], &report["offPropColors"][0]["color"]), (&json!(["Door"]), &json!("#0000ff")), "{report}");
    assert_eq!((&report["roomFlashes"]["count"], &report["flags"]["roomFlashes"]), (&json!(10), &json!(1)), "{report}");
    assert!(call!("render_analyze", json!({"sequenceId":id,"previewId":preview,"scope":tree})).get("roomReport").is_none(), "opt-in");

    drop(try_call);
    drop(rpc);
    drop(input);
    drop(output);
    assert!(child.wait().unwrap().success());
}
