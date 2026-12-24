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
/// Seconds of a quiet 440 Hz tone as a 16-bit mono WAV.
fn tone(seconds: u32) -> Vec<u8> {
    let bytes = 44_100 * seconds * 2;
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + bytes).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend([16u32, 1 | 1 << 16, 44_100, 88_200, 2 | 16 << 16].iter().flat_map(|v| v.to_le_bytes()));
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    wav.extend((0..bytes / 2).flat_map(|i| (((f64::from(i) * 440.0 / 44_100.0 * std::f64::consts::TAU).sin() * 8000.0) as i16).to_le_bytes()));
    wav
}
fn room_named(scene: &Value, name: &str) -> Value {
    scene["objects"].as_array().unwrap().iter().find(|o| o["name"] == name).unwrap()["id"].clone()
}
/// The 3D preview through the bridge (B164): an agent makes a scene, links a bulb, and preview3d_frame shows a sequence's
/// colours in it; the edits are its own undo steps and Vixen's configuration files never change.
#[test]
fn an_agent_builds_links_and_sees_a_3d_scene() {
    let target = support::target_dir();
    let source = target.join("show-copy");
    let profile = ProfileDir(target.join(format!("studio-mcp-preview3d-{}", std::process::id())));
    let root = profile.0.clone();
    let _ = std::fs::remove_dir_all(&root);
    copy_dir(&source.join("SystemData"), &root.join("SystemData"));
    copy_dir(&source.join("Module Data Files"), &root.join("Module Data Files"));
    std::fs::create_dir_all(root.join("Media")).unwrap();
    std::fs::write(root.join("Media/tone.wav"), tone(4)).unwrap();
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
    let config = || ["SystemConfig.xml", "ModuleStore.xml"].map(|f| std::fs::read(root.join("SystemData").join(f)).unwrap());
    let before = config();
    let scene = call!("preview3d_create", json!({}))["result"]["sceneId"].clone();
    let got = call!("preview3d_get", json!({"sceneId": scene}));
    let (bulbs, camera) = (got["lights"].clone(), got["cameras"][1]["id"].clone());
    assert_eq!((got["lights"].as_array().unwrap().len(), got["cameras"][1]["name"].as_str().unwrap()), (5, "From the kitchen"));

    let elements = call!("display_elements", json!({"limit": 500}));
    let pixel = elements["items"].as_array().unwrap().iter().find(|e| e["name"] == "L Pixel-1").expect("the sample show's light strip")["id"].clone();
    let link: Vec<Value> = (0..4).map(|i| json!({"id": bulbs[i]["id"], "elementId": pixel})).collect();
    call!("preview3d_edit", json!({"sceneId": scene, "lights": link}));
    assert_eq!(call!("preview3d_get", json!({"sceneId": scene}))["lights"][0]["elementName"], "L Pixel-1");
    assert_eq!(call!("preview3d_list", json!({}))["items"][0]["linkedLights"], 4);

    let sequence = call!("sequence_create", json!({"lengthMs": 4000, "media": "tone.wav"}))["sequenceId"].clone();
    let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().type_id.to_string();
    call!("effect_add", json!({"sequenceId": sequence, "typeId": pulse, "targetId": pixel, "startMs": 1000, "durationMs": 1000}));
    let mut shot = |file: &str, more: Value| -> Result<(Value, f64), String> {
        let mut args = json!({"sceneId": scene, "cameraId": camera, "width": 480, "height": 300, "file": file, "confirm": true});
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let reply = try_call("preview3d_frame", args)?;
        let png = std::fs::read(reply["path"].as_str().unwrap()).unwrap();
        assert_eq!((&png[1..4], &png[16..24]), (&b"PNG"[..], &[0, 0, 1, 224, 0, 0, 1, 44][..]), "a 480 x 300 PNG");
        let brightness = reply["brightnessPct"].as_f64().unwrap();
        Ok((reply, brightness))
    };
    let (_, dark) = match shot("dark.png", json!({"lights": "off"})) {
        Err(e) if e.contains("needs a GPU") => return eprintln!("skipped: {e}"),
        other => other.unwrap(),
    };
    let (on, all_on) = shot("on.png", json!({})).unwrap();
    assert!(on["lit"] == 5 && all_on > dark + 8.0, "{all_on} against {dark}");
    let (lit, playing) = shot("playing.png", json!({"sequenceId": sequence, "timeMs": 1900})).unwrap();
    assert!(lit["lit"] == 4 && playing > dark + 2.0, "{playing} against {dark}: {lit}");
    let (rest, quiet) = shot("rest.png", json!({"sequenceId": sequence, "timeMs": 3000})).unwrap();
    assert!(rest["lit"] == 0 && (quiet - dark).abs() < 0.1, "{quiet} against {dark}");
    assert!(shot("../out.png", json!({})).is_err() && shot("on.png", json!({"position": [0, 1, 0]})).is_err());

    // The same as one video with the song (#89), to a file the caller names outside the profile.
    let films = ProfileDir(root.with_extension("films"));
    std::fs::create_dir_all(&films.0).unwrap();
    let preview = call!("preview_list", json!({}))["items"][0]["id"].clone();
    let mut film = |file: Value, more: Value| -> Result<Value, String> {
        let mut args = json!({"sceneId": scene, "cameraId": camera, "sequenceId": sequence, "width": 480, "height": 300, "file": file, "confirm": true});
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        try_call("preview3d_video", args)
    };
    let room = films.0.join("room.mp4");
    let whole = film(json!(room), json!({})).unwrap();
    assert_eq!((&whole["frames"], &whole["width"], &whole["height"], &whole["audio"]), (&json!(100), &json!(480), &json!(300), &json!("tone.wav")), "{whole}");
    assert_eq!((&whole["lights"], &whole["maxLit"], &whole["beside"]), (&json!(5), &json!(4), &Value::Null), "{whole}");
    let (mean, max) = (whole["brightnessPct"]["mean"].as_f64().unwrap(), whole["brightnessPct"]["max"].as_f64().unwrap());
    assert!(max >= playing && mean > dark && mean < max, "lit for one second of four: {whole}");
    assert_eq!(&std::fs::read(&room).unwrap()[4..8], b"ftyp");
    assert!(!root.join("Export/room.mp4").exists());
    let quiet_span = film(json!("quiet.mov"), json!({"startMs": 3000, "endMs": 3500, "fps": 10, "withAudio": false, "codec": "prores"})).unwrap();
    assert_eq!((&quiet_span["frames"], &quiet_span["maxLit"], &quiet_span["audio"]), (&json!(5), &json!(0), &Value::Null), "{quiet_span}");
    assert!(root.join("Export/quiet.mov").is_file());
    let second = film(json!("second.mp4"), json!({"startMs": 1000, "endMs": 2000, "beside": {}})).unwrap();
    assert_eq!(second["beside"], json!({"shows": "scene", "x": 320, "width": 160}), "{second}");
    let close = film(json!("close.mp4"), json!({"startMs": 1000, "endMs": 2000, "beside": {"previewId": preview, "width": 200}})).unwrap();
    assert_eq!(close["beside"], json!({"shows": "preview", "x": 280, "width": 200}), "{close}");
    for (file, more, why) in [
        (json!(room), json!({}), "already exists"),
        (json!(root.join("Media/room.mp4")), json!({}), "only in Export"),
        (json!(films.0.join("missing/room.mp4")), json!({}), "missing"),
        (json!(format!("{}/../room.mp4", films.0.display())), json!({}), "without . or .."),
        (json!("../room.mp4"), json!({}), "not a path"),
        (json!("room.png"), json!({}), ".mp4 or .mov"),
        (json!("room.mp4"), json!({"startMs": 9000}), "inside the sequence"),
        (json!("room.mp4"), json!({"beside": {"width": 450}}), "main view"),
        (json!("room.mp4"), json!({"beside": {"previewId": preview, "cameraId": camera}}), "not both"),
        (json!("room.mp4"), json!({"confirm": false}), "confirm"),
    ] {
        let error = film(file, more).unwrap_err();
        assert!(error.contains(why), "{error}, not {why}");
    }
    assert!(!root.join("Export/room.mp4").exists());

    // STUDIO_KEEP_FRAMES=<folder> keeps pictures and videos to look at.
    if let Some(keep) = std::env::var_os("STUDIO_KEEP_FRAMES").map(std::path::PathBuf::from) {
        let house = call!("preview3d_create", json!({"starter": "house"}))["result"]["sceneId"].clone();
        let street = call!("preview3d_get", json!({"sceneId": house}))["cameras"][0]["id"].clone();
        call!("preview3d_frame", json!({"sceneId": house, "cameraId": street, "file": "house.png", "confirm": true}));
        call!("preview3d_frame", json!({"sceneId": scene, "file": "overview.png", "confirm": true}));
        std::fs::copy(&room, keep.join("room.mp4")).unwrap();
        for name in ["house.png", "overview.png", "playing.png", "second.mp4", "close.mp4"] {
            std::fs::copy(root.join("Export").join(name), keep.join(name)).unwrap();
        }
        call!("display_undo", json!({}));
    }

    // Building as the window does: a third room beside the others, joined on, and its light. Each is one step to undo.
    let add = |try_call: &mut dyn FnMut(&str, Value) -> Result<Value, String>, args: Value| try_call("preview3d_add", args).unwrap()["result"]["ids"].clone();
    let room = add(&mut try_call, json!({"sceneId": scene, "piece": "room"}));
    let door = add(&mut try_call, json!({"sceneId": scene, "piece": "doorway", "near": room[0]}));
    add(&mut try_call, json!({"sceneId": scene, "piece": "ceiling_bulb", "near": room[0]}));
    call!("preview3d_arrange", json!({"sceneId": scene, "ids": room, "action": "resize", "edges": ["front"], "by": [0, 0, 1], "snap": 0.1}));
    let built = call!("preview3d_get", json!({"sceneId": scene}));
    assert_eq!((built["problems"].clone(), built["lights"].as_array().unwrap().len()), (json!([]), 6));
    assert!(built["objects"].as_array().unwrap().iter().any(|o| o["id"] == door[0] && o["kind"] == "opening"));
    assert!(try_call("preview3d_arrange", json!({"sceneId": scene, "ids": room, "action": "resize"})).is_err());
    for _ in 0..4 {
        call!("display_undo", json!({}));
    }
    assert_eq!(call!("preview3d_get", json!({"sceneId": scene}))["objects"], got["objects"]);

    let linked = call!("preview3d_get", json!({"sceneId": scene}))["lights"].clone();
    // A spotlight at a couch (B167): brighter where it points than anywhere it doesn't.
    let couch = add(&mut try_call, json!({"sceneId": scene, "piece": "couch", "near": room_named(&got, "Kitchen")}));
    let spot = add(&mut try_call, json!({"sceneId": scene, "piece": "spotlight", "near": room_named(&got, "Kitchen")}));
    let seen = call!("preview3d_get", json!({"sceneId": scene}));
    let at = seen["objects"].as_array().unwrap().iter().find(|o| o["id"] == couch[0]).unwrap()["position"].clone();
    call!("preview3d_edit", json!({"sceneId": scene, "remove": bulbs.as_array().unwrap().iter().map(|b| b["id"].clone()).collect::<Vec<_>>()}));
    call!("preview3d_settings", json!({"sceneId": scene, "ambient": 0}));
    let mut lit = |aim: Value| {
        try_call("preview3d_arrange", json!({"sceneId": scene, "ids": spot, "action": "aim", "at": aim})).unwrap();
        try_call("preview3d_frame", json!({"sceneId": scene, "cameraId": camera, "width": 480, "height": 300, "file": "spot.png", "confirm": true})).unwrap()["brightnessPct"].as_f64().unwrap()
    };
    let (away, onto) = (lit(json!([-2.2, 9.0, 0.0])), lit(json!([-2.2, 0.0, 0.0])));
    lit(at);
    if let Some(keep) = std::env::var_os("STUDIO_KEEP_FRAMES").map(std::path::PathBuf::from) {
        std::fs::copy(root.join("Export/spot.png"), keep.join("spot.png")).unwrap();
    }
    assert!(onto > away * 2.0 && onto > 0.2, "{onto} against {away}");
    for _ in 0..7 {
        call!("display_undo", json!({}));
    }
    assert_eq!(call!("preview3d_get", json!({"sceneId": scene}))["lights"], linked);

    // The show's own 2D props on the kitchen wall (B166): each light in its colour at that moment, and a glow on the room.
    let props = call!("preview_props", json!({"limit": 500}));
    let prop = props["items"].as_array().unwrap().iter().find(|p| p["kind"] == "Star").expect("the sample show's star").clone();
    let kitchen = room_named(&got, "Kitchen");
    let panel = call!("preview3d_add", json!({"sceneId": scene, "piece": "prop", "previewId": prop["previewId"], "propId": prop["propId"], "near": kitchen}))["result"]["ids"][0].clone();
    let seen = call!("preview3d_get", json!({"sceneId": scene}));
    let hung = seen["objects"].as_array().unwrap().iter().find(|o| o["id"] == panel).unwrap().clone();
    let lights = hung["shows"]["lights"].as_u64().unwrap();
    assert!(lights > 0 && hung["shows"]["propId"] == prop["propId"], "{hung}");
    let mut wall = |file: &str, lights: &str| {
        let at = &hung["position"];
        let near = |by: f64| json!([at[0], at[1].as_f64().unwrap() + hung["size"][1].as_f64().unwrap() / 2.0, at[2].as_f64().unwrap() + by]);
        try_call("preview3d_frame", json!({"sceneId": scene, "position": near(2.5), "target": near(0.0), "width": 480, "height": 300, "lights": lights, "file": file, "confirm": true})).unwrap()
    };
    let (dark, on) = (wall("prop-dark.png", "off"), wall("prop-on.png", "on"));
    assert_eq!((&dark["propLightsLit"], &on["propLights"], &on["propLightsLit"]), (&json!(0), &json!(lights), &json!(lights)));
    assert!(on["brightnessPct"].as_f64() > dark["brightnessPct"].as_f64(), "{on} {dark}");
    if let Some(keep) = std::env::var_os("STUDIO_KEEP_FRAMES").map(std::path::PathBuf::from) {
        std::fs::copy(root.join("Export/prop-on.png"), keep.join("prop-on.png")).unwrap();
    }
    call!("display_undo", json!({}));

    // A room scanned with a phone (B172): RoomPlan's named boxes become a room with a doorway, in a scene of its own, in one step.
    let part = |name: &str, [w, h, d]: [f64; 3], yaw: f64, [x, y, z]: [f64; 3]| {
        let points: Vec<String> = (0..8).map(|i| format!("({}, {}, {})", [-w, w][i & 1] / 2.0, [-h, h][i >> 1 & 1] / 2.0, [-d, 0.0][i >> 2 & 1])).collect();
        let (s, c) = yaw.to_radians().sin_cos();
        format!("def Mesh \"{name}\" {{\nint[] faceVertexCounts = [4,4,4,4,4,4]\nint[] faceVertexIndices = [0,2,3,1,4,5,7,6,0,1,5,4,2,6,7,3,0,4,6,2,1,3,7,5]\npoint3f[] points = [{}]\nmatrix4d xformOp:transform = (({c},0,{},0),(0,1,0,0),({s},0,{c},0),({x},{y},{z},1))\nuniform token[] xformOpOrder = [\"xformOp:transform\"]\n}}\n", points.join(","), -s)
    };
    let walls = [([4.0, 2.4, 0.16], 0.0, [0.0, 0.0, -1.5]), ([3.0, 2.4, 0.16], 90.0, [-2.0, 0.0, 0.0]), ([4.0, 2.4, 0.16], 180.0, [0.0, 0.0, 1.5]), ([3.0, 2.4, 0.16], -90.0, [2.0, 0.0, 0.0])];
    let body: String = walls.iter().enumerate().map(|(i, (size, yaw, at))| part(&format!("Wall{i}"), *size, *yaw, *at)).collect::<String>() + &part("Door0", [0.9, 2.0, 0.08], 180.0, [0.5, -0.2, 1.5]);
    let file = root.join("Den.usda");
    std::fs::write(&file, format!("#usda 1.0\n(\nupAxis = \"Y\"\n)\ndef Xform \"Room\" {{\n{body}}}\n")).unwrap();
    let den = call!("preview3d_import", json!({"path": file}))["result"].clone();
    assert_eq!((&den["kind"], &den["name"], &den["walls"], &den["openings"]), (&json!("room"), &json!("Den"), &json!(4), &json!(1)), "{den}");
    let inside = call!("preview3d_get", json!({"sceneId": den["sceneId"]}));
    assert_eq!((inside["problems"].clone(), inside["objects"][0]["size"].clone()), (json!([]), json!([4.0, 2.4, 3.0])));
    assert!(try_call("preview3d_import", json!({"path": "Den.usda"})).unwrap_err().contains("absolute"));
    call!("display_undo", json!({}));
    assert_eq!(call!("preview3d_list", json!({}))["items"].as_array().unwrap().len(), 1);

    assert!(try_call("preview3d_edit", json!({"sceneId": scene, "lights": [{"brightness": 900}]})).unwrap_err().contains("brightness"));
    call!("display_undo", json!({}));
    assert_eq!(call!("preview3d_list", json!({}))["items"][0]["linkedLights"], 0);
    call!("display_undo", json!({}));
    assert_eq!(call!("preview3d_list", json!({}))["items"], json!([]));
    assert!(config() == before);
    drop(try_call);
    drop(rpc);
    drop(input);
    drop(output);
    assert!(child.wait().unwrap().success());
}
