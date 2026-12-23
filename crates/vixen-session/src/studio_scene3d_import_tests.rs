use super::super::tests::{gpu, Profile};
use super::super::{frame, geometry::Compiled, live, models, props::Props, usd};
use super::*;
use std::path::{Path, PathBuf};
use vixen_render::scene3d::{Camera, Live3d, Model, Renderer3d};

/// A box from one corner to the opposite one, as RoomPlan writes a part: a mesh in a group of its own name, or not.
fn boxed(name: &str, from: Vec3, to: Vec3, yaw: f32, at: Vec3) -> String {
    let p: Vec<String> = (0..8).map(|i| format!("({}, {}, {})", [from[0], to[0]][i & 1], [from[1], to[1]][i >> 1 & 1], [from[2], to[2]][i >> 2 & 1])).collect();
    let (s, c) = yaw.to_radians().sin_cos();
    format!(
        "def Xform \"{name}_grp\" {{\n def Mesh \"{name}\" {{\n int[] faceVertexCounts = [3,3,3,3,3,3,3,3,3,3,3,3]\n int[] faceVertexIndices = [0,2,3,0,3,1, 4,5,7,4,7,6, 0,1,5,0,5,4, 2,6,7,2,7,3, 0,4,6,0,6,2, 1,3,7,1,7,5]\n \
         point3f[] points = [{}]\n uniform token subdivisionScheme = \"none\"\n matrix4d xformOp:transform = (({c},0,{},0),(0,1,0,0),({s},0,{c},0),({},{},{},1))\n uniform token[] xformOpOrder = [\"xformOp:transform\"]\n }}\n}}\n",
        p.join(", "), -s, at[0], at[1], at[2]
    )
}

fn usda(body: &str) -> String {
    format!("#usda 1.0\n(\n defaultPrim = \"Room\"\n metersPerUnit = 1\n upAxis = \"Y\"\n)\ndef Xform \"Room\" {{\n{body}}}\n")
}

/// A room 5 by 4 by 2.4 as RoomPlan has one: turned by 21 degrees, its floor 1.3 under zero, walls with their inside at z 0. The
/// parts' places are given in the room's own directions, from the middle of its floor.
fn plan(group: &str, corner: bool) -> String {
    const YAW: f32 = 21.0;
    let part = |name: &str, from: Vec3, to: Vec3, yaw: f32, at: Vec3| boxed(name, from, to, yaw + YAW, add(turned(at, YAW), [3.0, -1.3, -2.0]));
    let wall = |n: u32, half: f32, yaw: f32, at: Vec3| part(&format!("Wall{n}"), [-half, -1.2, -0.16], [half, 1.2, 0.0], yaw, add(at, [0.0, 1.2, 0.0]));
    let mut out = wall(0, 2.5, 0.0, [0.0, 0.0, -2.0]) + &wall(1, 2.0, 90.0, [-2.5, 0.0, 0.0]) + &wall(2, 2.5, 180.0, [0.0, 0.0, 2.0]) + &wall(3, 2.0, -90.0, [2.5, 0.0, 0.0]);
    if corner {
        out += &wall(4, 0.6, 0.0, [0.0, 0.0, 0.5]);
    }
    out += &part("Door0", [-0.45, -1.0, -0.08], [0.45, 1.0, 0.0], 180.0, [1.0, 1.0, 2.0]);
    out += &part("Window0", [-0.6, -0.5, -0.08], [0.6, 0.5, 0.0], 90.0, [-2.5, 1.5, 0.3]);
    out += &part("Sofa0", [-1.0, -0.4, -0.45], [1.0, 0.4, 0.45], 0.0, [0.5, 0.4, -1.5]);
    out += &part("Chair0", [-0.24, -0.4, -0.28], [0.24, 0.2, 0.28], -90.0, [1.4, 0.4, 0.6]);
    out += &part("Television0", [-0.6, -0.4, -0.05], [0.6, 0.4, 0.05], 90.0, [-2.3, 1.3, -0.9]);
    out += &part("Stairs0", [-0.5, -1.0, -1.0], [0.5, 1.0, 1.0], 0.0, [2.0, 1.0, 1.0]);
    format!("def Xform \"{group}\" {{\n{out}}}\n")
}

fn write(root: &Path, name: &str, text: &str) -> PathBuf {
    let path = root.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

fn close(a: &Value, b: [f64; 3], by: f64) -> bool {
    (0..3).all(|i| (a[i].as_f64().unwrap() - b[i]).abs() <= by)
}

#[test]
fn a_room_plan_file_becomes_a_room_with_its_doors_and_furniture() {
    let p = Profile::new();
    // The same room twice over, as an export with everything in it has.
    let path = write(&p.root, "Living Room.usda", &usda(&(plan("Mesh_grp", false) + &plan("Parametric_grp", false))));
    let made = p.run("preview3d_import", json!({"path": path}))["result"].clone();
    assert_eq!((&made["kind"], &made["name"], &made["walls"], &made["openings"], &made["furniture"]), (&json!("room"), &json!("Living Room"), &json!(4), &json!(2), &json!(3)), "{made}");
    assert_eq!(made["notes"], json!(["Stairs were left out."]));
    let scene = p.get(made["sceneId"].as_str().unwrap());
    assert_eq!(scene["problems"], json!([]));
    let of = |name: &str| scene["objects"].as_array().unwrap().iter().find(|o| o["name"] == name).unwrap_or_else(|| panic!("no {name}: {scene:#}")).clone();
    let room = of("Room");
    assert!(room["kind"] == "room" && close(&room["position"], [0.0; 3], 0.02) && close(&room["size"], [5.0, 2.4, 4.0], 0.02), "{room}");
    // Where they were in the room, the way they faced, whatever way the scan was turned.
    for (name, kind, at, yaw, size) in [
        ("Doorway", "opening", [1.0, 0.0, 2.04], 180.0, [0.9, 2.0, 0.4]),
        ("Window", "opening", [-2.54, 1.0, 0.3], 90.0, [1.2, 1.0, 0.4]),
        ("Couch", "couch", [0.5, 0.0, -1.5], 0.0, [2.0, 0.8, 0.9]),
        ("Chair", "chair", [1.4, 0.0, 0.6], -90.0, [0.48, 0.6, 0.56]),
        ("TV", "tv", [-2.3, 0.9, -0.9], 90.0, [1.2, 0.8, 0.1]),
    ] {
        let item = of(name);
        let turn = item["rotation"][1].as_f64().unwrap() - yaw;
        assert!(item["kind"] == kind && close(&item["position"], at, 0.02) && close(&item["size"], size, 0.02) && turn.rem_euclid(360.0) < 0.5, "{name}: {item}");
        assert!(item.get("group").is_none(), "each is a thing of its own");
    }
    assert_eq!(scene["cameras"][0]["name"], "Inside");

    // One step to undo, and again beside what's there: a metre off, in the same scene.
    let first = made["sceneId"].clone();
    let again = p.run("preview3d_import", json!({"path": path, "sceneId": first}))["result"].clone();
    let both = p.get(first.as_str().unwrap());
    let second = both["objects"].as_array().unwrap().iter().find(|o| o["name"] == "Room 2").unwrap();
    assert!((second["position"][0].as_f64().unwrap() - (2.5 + 0.12 + 1.0 + 0.24 + 2.5)).abs() < 0.02, "{second}");
    assert_eq!((again["ids"].as_array().unwrap().len(), both["problems"].clone()), (6, json!([])));
    p.run("display_undo", json!({}));
    assert_eq!(p.get(first.as_str().unwrap())["objects"], scene["objects"]);
    p.run("display_undo", json!({}));
    assert!(super::super::list(&p.core)["items"].as_array().unwrap().is_empty());
    // No scan, no file.
    assert!(!p.root.join(models::FOLDER).exists());
}

#[test]
fn a_room_that_is_not_a_plain_rectangle_keeps_its_walls() {
    let p = Profile::new();
    let made = p.run("preview3d_import", json!({"path": write(&p.root, "Den.usda", &usda(&plan("Mesh_grp", true)))}))["result"].clone();
    assert_eq!((&made["walls"], &made["openings"]), (&json!(5), &json!(2)), "{made}");
    assert!(made["notes"][0].as_str().unwrap().contains("no ceiling"));
    let scene = p.get(made["sceneId"].as_str().unwrap());
    // Both openings go through a wall, and the inside of the walls is where it was.
    assert_eq!(scene["problems"], json!([]));
    let walls: Vec<&Value> = scene["objects"].as_array().unwrap().iter().filter(|o| o["kind"] == "wall").collect();
    assert!(close(&walls[0]["position"], [0.0, 0.0, -2.08], 0.02) && close(&walls[0]["size"], [5.0, 2.4, 0.16], 0.02), "{}", walls[0]);
    assert!(scene["objects"].as_array().unwrap().iter().any(|o| o["kind"] == "floor" && close(&o["size"], [5.32, 0.12, 4.32], 0.05)));
}

#[test]
fn a_floor_is_covered_and_nothing_else() {
    // An L: 4 by 4 without its far right quarter.
    let points = vec![[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [4.0, 0.0, 2.0], [2.0, 0.0, 2.0], [2.0, 0.0, 4.0], [0.0, 0.0, 4.0]];
    let part = Part {
        names: vec!["Floor0".into()], matrix: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]], points, normals: None, uv: None, colors: None,
        faces: vec![(vec![[0, 2, 1], [0, 3, 2], [0, 5, 3], [5, 4, 3]], Paint::Plain([0; 3]))],
    };
    let mut found = tiles(&[&Placed::new(&part, false)], &|p| p);
    found.sort_by(|a, b| a[1][0].total_cmp(&b[1][0]));
    assert_eq!(found, [[[0.0, 4.0], [0.0, 2.0]], [[0.0, 2.0], [2.0, 4.0]]]);
}

/// A scan of a room 4 by 3 by 2.5: one bumpy sheet facing in, turned by 17 degrees, its floor 1.3 under zero, and a picture for its
/// paint: red floor, green ceiling, blue walls, and each with a grey bottom left quarter.
fn scan_file(root: &Path, z_up: bool, unit: f32) -> PathBuf {
    let picture = image::RgbImage::from_fn(192, 64, |x, y| {
        if x % 64 < 32 && y >= 32 { image::Rgb([128, 128, 128]) } else { image::Rgb([[220, 30, 30], [30, 220, 30], [30, 30, 220]][x as usize / 64]) }
    });
    picture.save(root.join("paint.png")).unwrap();
    let (mut points, mut uv, mut faces) = (Vec::new(), Vec::new(), Vec::new());
    let mut sheet = |from: Vec3, u: Vec3, v: Vec3, tile: usize| {
        const CELLS: usize = 6;
        let (base, out) = (points.len(), normalize(cross(u, v)));
        for (i, j) in (0..=CELLS).flat_map(|j| (0..=CELLS).map(move |i| (i, j))) {
            let (s, t) = (i as f32 / CELLS as f32, j as f32 / CELLS as f32);
            let bump = if i % CELLS == 0 || j % CELLS == 0 { 0.0 } else { ((i * 7 + j * 3) % 5) as f32 * 0.004 - 0.008 };
            let p = add(turned(add(from, add(add(scale(u, s), scale(v, t)), scale(out, bump))), 17.0), [2.0, -1.3, 5.0]);
            let p = scale(if z_up { [p[0], -p[2], p[1]] } else { p }, 1.0 / unit);
            points.push(format!("({}, {}, {})", p[0], p[1], p[2]));
            uv.push(format!("({}, {t})", (tile as f32 + s) / 3.0));
        }
        for a in (0..CELLS).flat_map(|j| (0..CELLS).map(move |i| base + j * (CELLS + 1) + i)) {
            faces.push(format!("{}, {}, {}, {}, {}, {}", a, a + 1, a + CELLS + 2, a, a + CELLS + 2, a + CELLS + 1));
        }
    };
    sheet([-2.0, 0.0, 1.5], [4.0, 0.0, 0.0], [0.0, 0.0, -3.0], 0);
    sheet([-2.0, 2.5, -1.5], [4.0, 0.0, 0.0], [0.0, 0.0, 3.0], 1);
    sheet([-2.0, 0.0, -1.5], [4.0, 0.0, 0.0], [0.0, 2.5, 0.0], 2);
    sheet([2.0, 0.0, 1.5], [-4.0, 0.0, 0.0], [0.0, 2.5, 0.0], 2);
    sheet([-2.0, 0.0, 1.5], [0.0, 0.0, -3.0], [0.0, 2.5, 0.0], 2);
    sheet([2.0, 0.0, -1.5], [0.0, 0.0, 3.0], [0.0, 2.5, 0.0], 2);
    let count = faces.len() * 2;
    let text = format!(
        "#usda 1.0\n(\n defaultPrim = \"Scan\"\n metersPerUnit = {unit}\n upAxis = \"{}\"\n)\ndef Xform \"Scan\" {{\n def Mesh \"mesh\" {{\n int[] faceVertexCounts = [{}]\n int[] faceVertexIndices = [{}]\n point3f[] points = [{}]\n \
         texCoord2f[] primvars:st = [{}] ( interpolation = \"vertex\" )\n uniform token subdivisionScheme = \"none\"\n rel material:binding = </Scan/paint>\n }}\n def Material \"paint\" {{\n \
         token outputs:surface.connect = </Scan/paint/s.outputs:surface>\n def Shader \"s\" {{\n uniform token info:id = \"UsdPreviewSurface\"\n color3f inputs:diffuseColor.connect = </Scan/paint/t.outputs:rgb>\n token outputs:surface\n }}\n \
         def Shader \"t\" {{\n uniform token info:id = \"UsdUVTexture\"\n asset inputs:file = @paint.png@\n float2 inputs:st.connect = </Scan/paint/r.outputs:result>\n float3 outputs:rgb\n }}\n \
         def Shader \"r\" {{\n uniform token info:id = \"UsdPrimvarReader_float2\"\n token inputs:varname = \"st\"\n float2 outputs:result\n }}\n }}\n}}\n",
        if z_up { "Z" } else { "Y" }, vec!["3"; count].join(", "), faces.join(", "), points.join(", "), uv.join(", ")
    );
    // As a package: its files as they are, each starting at a multiple of 64 bytes.
    let path = root.join("Scan.usdz");
    let mut package = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    for (name, bytes) in [("Scan.usda", text.into_bytes()), ("paint.png", std::fs::read(root.join("paint.png")).unwrap())] {
        package.start_file(name, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).with_alignment(64)).unwrap();
        std::io::Write::write_all(&mut package, &bytes).unwrap();
    }
    package.finish().unwrap();
    path
}

#[test]
fn a_scan_is_squared_stood_on_its_floor_and_painted() {
    let p = Profile::new();
    for (z_up, unit) in [(false, 1.0), (true, 1.0), (false, 0.01)] {
        let read = import(&usd::read(&scan_file(&p.root, z_up, unit)).unwrap(), "Scan").unwrap();
        let mesh = read.mesh.unwrap();
        assert_eq!(read.notes.len(), usize::from(unit != 1.0), "{:?}", read.notes);
        let size = mesh.size();
        // Which side is x is open: a square turned by a quarter is square too.
        assert!((size[0] - 4.0).abs() < 0.03 && (size[2] - 3.0).abs() < 0.03 && (size[1] - 2.5).abs() < 0.03, "{size:?}");
        assert!(read.objects[0]["position"][1].as_f64().unwrap().abs() < 0.02, "{}", read.objects[0]);
        assert!(mesh.triangles().len() > 10_000 && mesh.triangles().len() <= MOST_TRIANGLES);
        // Every surface has its colour, and the grey is at the bottom left of the back wall, seen from inside.
        let near = |at: Vec3| {
            let i = (0..mesh.points().len()).min_by(|a, b| length(sub(mesh.points()[*a], at)).total_cmp(&length(sub(mesh.points()[*b], at)))).unwrap();
            mesh.colors()[i]
        };
        let like = |c: [u8; 3], d: [u8; 3]| (0..3).all(|i| c[i].abs_diff(d[i]) < 12);
        assert!(like(near([1.0, 0.0, -0.8]), [220, 30, 30]), "floor {:?}", near([1.0, 0.0, -0.8]));
        assert!(like(near([1.0, 2.5, 0.8]), [30, 220, 30]), "ceiling {:?}", near([1.0, 2.5, 0.8]));
        for (at, color) in [([1.0, 0.6, -1.5], [30, 30, 220]), ([-1.0, 1.9, -1.5], [30, 30, 220]), ([-1.0, 0.6, -1.5], [128; 3])] {
            assert!(like(near(at), color), "back wall {at:?} {:?}", near(at));
        }
    }
}

#[test]
fn a_scan_with_too_many_triangles_is_made_coarser() {
    const CELLS: u32 = 420;
    let points: Vec<Vec3> = (0..=CELLS).flat_map(|j| (0..=CELLS).map(move |i| [i as f32 * 0.01, 0.0, j as f32 * 0.01])).collect();
    let row = CELLS + 1;
    let faces = (0..CELLS).flat_map(|j| (0..CELLS).flat_map(move |i| { let a = j * row + i; [[a, a + row, a + 1], [a + 1, a + row, a + row + 1]] })).collect();
    let still = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
    let part = Part { names: vec!["mesh".into()], matrix: still, points, normals: None, uv: None, colors: None, faces: vec![(faces, Paint::Plain([10, 200, 90]))] };
    let read = import(&Reading { parts: vec![part], pictures: Vec::new(), z_up: false }, "Big").unwrap();
    let mesh = read.mesh.unwrap();
    assert!(mesh.triangles().len() <= MOST_TRIANGLES && mesh.triangles().len() > MOST_TRIANGLES / 10, "{}", mesh.triangles().len());
    assert!(read.notes[0].contains("352800 triangles") && mesh.colors().iter().all(|c| *c == [10, 200, 90]), "{:?}", read.notes);
    let area: f32 = mesh.triangles().iter().map(|t| length(normal(mesh.points(), t)) / 2.0).sum();
    assert!((area - 4.2 * 4.2).abs() < 0.3, "no holes: {area}");
}

#[test]
fn a_scan_is_one_item_that_is_lit_kept_and_moved_with_what_is_in_it() {
    let p = Profile::new();
    let made = p.run("preview3d_import", json!({"path": scan_file(&p.root, false, 1.0)}))["result"].clone();
    let (scene, scan) = (made["sceneId"].as_str().unwrap().to_string(), made["ids"][0].as_str().unwrap().to_string());
    assert!(made["kind"] == "scan" && made["ids"].as_array().unwrap().len() == 1 && made["triangles"].as_u64().unwrap() > 10_000, "{made}");
    let stored = p.get(&scene)["objects"][0].clone();
    let name = stored["model"]["file"].as_str().unwrap().to_string();
    let file = p.root.join(models::FOLDER).join(format!("{name}.model"));
    assert!(models::is_name(&name) && std::fs::metadata(&file).unwrap().len() < 600_000, "{:?}", std::fs::metadata(&file));
    // The original isn't needed again.
    std::fs::remove_file(p.root.join("Scan.usdz")).unwrap();
    std::fs::remove_file(p.root.join("paint.png")).unwrap();

    // A bulb under its ceiling is in it, goes with it, and a copy of it is the same file.
    let bulb = p.run("preview3d_add", json!({"sceneId": scene, "piece": "ceiling_bulb", "near": scan}))["result"]["ids"][0].clone();
    let height = |s: &Value| s["lights"][0]["position"][1].as_f64().unwrap();
    assert!((height(&p.get(&scene)) - 2.4).abs() < 0.05, "{}", p.get(&scene)["lights"]);
    let before = p.get(&scene)["lights"][0]["position"][0].as_f64().unwrap();
    p.run("preview3d_arrange", json!({"sceneId": scene, "ids": [scan], "action": "move", "by": [1.5, 0, 0]}));
    assert!((p.get(&scene)["lights"][0]["position"][0].as_f64().unwrap() - before - 1.5).abs() < 1e-3);
    p.run("preview3d_arrange", json!({"sceneId": scene, "ids": [scan], "action": "duplicate"}));
    assert_eq!(std::fs::read_dir(p.root.join(models::FOLDER)).unwrap().count(), 1);
    p.run("display_undo", json!({}));
    p.run("display_undo", json!({}));
    // It keeps its proportions.
    p.run("preview3d_arrange", json!({"sceneId": scene, "ids": [scan], "action": "resize", "edges": ["right"], "by": [4, 0, 0]}));
    assert!(close(&p.get(&scene)["objects"][0]["size"], [8.0, 5.0, 6.0], 0.06), "{}", p.get(&scene)["objects"][0]);
    p.run("display_undo", json!({}));

    if gpu() {
        let props = Props { core: &p.core };
        let shot = |scene: &Value, lights: u32| {
            let compiled = Compiled::with(scene, Some(&props));
            assert_eq!((compiled.models.len(), compiled.problems.len()), (1, 0));
            let camera = Camera { eye: [1.2, 1.4, 1.0], target: [-0.4, 0.9, -1.5], field_of_view: 70.0 };
            let colors = vec![lights; compiled.colors()];
            let pixels = frame::picture(&Model::build(&compiled.layout), &camera, &colors, 200, 150).unwrap();
            std::array::from_fn::<u64, 3, _>(|c| pixels.iter().skip(c).step_by(4).map(|v| u64::from(*v)).sum::<u64>() / (200 * 150))
        };
        let scene = p.get(&scene);
        let (off, on) = (shot(&scene, 0), shot(&scene, vixen_render::rgba(255, 255, 255, 255)));
        assert!(on[2] > off[2] + 15 && on[2] > on[1] + 30, "a blue wall in the light: {on:?} against {off:?}");
    }

    // Undo and redo of the import work without the scan, and so does the file being read afresh.
    p.run("preview3d_edit", json!({"sceneId": scene, "remove": [bulb]}));
    for _ in 0..3 {
        p.run("display_undo", json!({}));
    }
    p.run("display_redo", json!({}));
    p.core.studio_display.scene3d.models.lock().clear();
    assert_eq!(p.get(&scene)["problems"], json!([]));

    // Damaged, and then gone: that item says so, and nothing else minds.
    let packed = std::fs::read(&file).unwrap();
    let mut bad = packed.clone();
    let middle = bad.len() / 2;
    bad[middle] ^= 0x55;
    for (bytes, word) in [(Some(bad), "damaged"), (Some(packed[..packed.len() / 3].to_vec()), "damaged"), (Some(Vec::new()), "damaged"), (None, "missing")] {
        match bytes {
            Some(bytes) => std::fs::write(&file, bytes).unwrap(),
            None => std::fs::remove_file(&file).unwrap(),
        }
        p.core.studio_display.scene3d.models.lock().clear();
        let problems = p.get(&scene)["problems"].clone();
        assert!(problems[0]["id"] == scan.as_str() && problems[0]["problem"].as_str().unwrap().contains(word), "{problems}");
    }
    p.run("preview3d_arrange", json!({"sceneId": scene, "ids": [scan], "action": "move", "by": [1, 0, 0]}));
    // An item can't name any other file.
    let edit = |fields: Value| p.try_run("preview3d_edit", json!({"sceneId": scene, "objects": [fields]}));
    assert!(edit(json!({"kind": "model"})).unwrap_err().contains("preview3d_import"));
    // Importing it again mends every scene that has it.
    let again = p.run("preview3d_import", json!({"path": scan_file(&p.root, false, 1.0), "sceneId": scene}));
    assert_eq!((p.get(&scene)["problems"].clone(), again["result"]["kind"].clone()), (json!([]), json!("scan")));
}

#[test]
fn what_is_not_a_room_is_refused_and_changes_nothing() {
    let p = Profile::new();
    let refused = |path: &Path, word: &str| {
        let why = p.try_run("preview3d_import", json!({"path": path})).unwrap_err();
        assert!(why.contains(word), "{why}");
    };
    refused(Path::new("Room.usdz"), "absolute");
    refused(&p.root.join("gone.usdz"), "Couldn't open");
    refused(&write(&p.root, "Room.obj", "v 0 0 0"), "isn't a USDZ");
    refused(&write(&p.root, "Junk.usdz", "not a zip at all"), "damaged");
    refused(&write(&p.root, "Cut.usda", "#usda 1.0\ndef Mesh \"a\" {"), "damaged");
    refused(&write(&p.root, "Empty.usda", &usda("")), "Couldn't import Empty");
    std::fs::create_dir(p.root.join("Folder.usdz")).unwrap();
    refused(&p.root.join("Folder.usdz"), "isn't a file");
    let good = write(&p.root, "Good.usda", &usda(&plan("Mesh_grp", false)));
    assert!(p.try_run("preview3d_import", json!({"path": good, "sceneId": "nowhere"})).unwrap_err().contains("not found"));
    assert!(super::super::list(&p.core)["items"].as_array().unwrap().is_empty() && !p.root.join(super::super::FILE_NAME).exists());
}

/// The window: a change shows at once with the light the scan had, and the rest of the light follows. Its plan has the scan's walls,
/// and a click goes to the surface that's seen.
#[test]
fn a_view_of_a_scan_shows_at_once_and_its_light_settles() {
    if !gpu() {
        return;
    }
    let p = Profile::new();
    let made = p.run("preview3d_import", json!({"path": scan_file(&p.root, false, 1.0)}))["result"].clone();
    let (scene, scan) = (made["sceneId"].as_str().unwrap().to_string(), made["ids"][0].clone());
    let bulb = p.run("preview3d_add", json!({"sceneId": scene, "piece": "ceiling_bulb"}))["result"]["ids"][0].clone();
    let view = live::View::open(p.core.clone(), Live3d::new(Renderer3d::headless(160, 120).unwrap()).unwrap());
    let settle = || {
        let start = std::time::Instant::now();
        while !view.settled() {
            assert!(start.elapsed().as_secs() < 30, "the light never came");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let light = || view.renderer().read_pixels().chunks_exact(4).map(|p| p[..3].iter().map(|v| u64::from(*v)).sum::<u64>()).sum::<u64>() / (160 * 120);
    view.show(&scene).unwrap();
    view.set_all_on(true);
    settle();
    let lit = light();
    // Dragged out of the room, the bulb leaves the scan its light until it's let go.
    view.arranging(&json!({"ids": [bulb], "action": "move", "by": [0, 9, 0]})).unwrap();
    assert!(!view.settled() && light() + 12 > lit, "{} against {lit}", light());
    view.arranged(true);
    p.run("preview3d_arrange", json!({"sceneId": scene, "ids": [bulb], "action": "move", "by": [0, 9, 0]}));
    settle();
    let dark = light();
    assert!(dark + 15 < lit, "{dark} against {lit}");
    p.run("display_undo", json!({}));
    settle();
    assert_eq!(light(), lit);
    // A display change that leaves the layout alone starts nothing over.
    p.run("element_create", json!({"name": "Something else"}));
    assert!(view.settled());

    let plan = view.plan();
    let drawn = plan["items"].as_array().unwrap().iter().find(|i| i["id"] == scan).unwrap();
    let long: f64 = drawn["section"].as_array().unwrap().iter().map(|l| { let v = |i: usize| l[i].as_f64().unwrap(); (v(0) - v(2)).hypot(v(1) - v(3)) }).sum();
    assert!((long - 28.0).abs() < 2.5, "round the room at two heights: {long}");
    view.resize(160, 120, 120.0);
    view.go_to(None).unwrap();
    let hit = view.pick(80.0, 70.0, 160.0);
    let at: Vec<f64> = hit["point"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    let on = at[1].abs() < 0.03 || (at[2] + 1.5).abs() < 0.03 || (at[0].abs() - 2.0).abs() < 0.03;
    assert!(hit["id"] == scan && on, "on the floor or a wall: {hit}");
}

/// Imports every file of a folder and leaves a picture of each from inside and from above, to look at:
/// `STUDIO_SCANS=<folder of .usdz> STUDIO_KEEP_FRAMES=<folder> cargo test --release -p vixen-session --lib look_at_scans -- --ignored --nocapture`
#[test]
#[ignore = "needs scans"]
fn look_at_scans() {
    let folder = std::env::var_os("STUDIO_SCANS").expect("STUDIO_SCANS");
    let keep = PathBuf::from(std::env::var_os("STUDIO_KEEP_FRAMES").expect("STUDIO_KEEP_FRAMES"));
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder).unwrap().map(|f| f.unwrap().path()).filter(|f| f.extension().is_some_and(|e| e == "usdz")).collect();
    files.sort();
    let timed = |from: std::time::Instant| from.elapsed().as_secs_f64() * 1000.0;
    for file in files {
        let p = Profile::new();
        let start = std::time::Instant::now();
        let made = match p.try_run("preview3d_import", json!({"path": file})) {
            Ok(made) => made["result"].clone(),
            Err(why) => {
                println!("{}: {why}", file.display());
                continue;
            }
        };
        println!("{}: {:.0} ms, {}", made["name"], timed(start), json!({"kind": made["kind"], "walls": made["walls"], "openings": made["openings"], "furniture": made["furniture"], "triangles": made["triangles"], "notes": made["notes"]}));
        let id = made["sceneId"].as_str().unwrap();
        let first = made["ids"][0].clone();
        for by in [[0.0, 0.0, 0.0], [-1.2, 0.0, 0.8], [1.2, 0.0, -0.8]] {
            let bulb = p.run("preview3d_add", json!({"sceneId": id, "piece": "ceiling_bulb", "near": first}))["result"]["ids"].clone();
            let at = p.get(id)["lights"].as_array().unwrap().last().unwrap()["position"].clone();
            let to: [f64; 3] = std::array::from_fn(|i| by[i] - if i == 1 { 0.0 } else { at[i].as_f64().unwrap() });
            p.run("preview3d_arrange", json!({"sceneId": id, "ids": bulb, "action": "move", "by": to, "alone": true}));
        }
        let scene = p.get(id);
        println!("  problems {}", scene["problems"]);
        let compiled = Compiled::with(&scene, Some(&Props { core: &p.core }));
        let start = std::time::Instant::now();
        let model = Model::build(&compiled.layout);
        let full = timed(start);
        let start = std::time::Instant::now();
        let quick = Model::build_quickly(&compiled.layout, &model);
        println!("  light {full:.1} ms, a drag's step {:.1} ms, {} triangles drawn, {} patches", timed(start), quick.triangles(), quick.patches());
        let mut renderer = Renderer3d::headless(2560, 1600).unwrap();
        renderer.set_model(&model);
        renderer.set_camera(compiled.cameras[0].1);
        let mut frame = |n: u32| {
            renderer.set_light_colors(&(0..compiled.colors() as u32).map(|i| vixen_render::rgba((n * 7 + i) as u8 | 1, 200, 90, 255)).collect::<Vec<_>>());
            renderer.render().unwrap();
            renderer.wait_for_gpu();
        };
        (0..10).for_each(&mut frame);
        let start = std::time::Instant::now();
        (0..60).for_each(&mut frame);
        println!("  a frame {:.1} ms at 2560x1600", timed(start) / 60.0);
        for (name, camera) in [("inside", compiled.cameras[0].1), ("above", compiled.overview())] {
            let pixels = frame::picture(&model, &camera, &vec![frame::WARM; compiled.colors()], 960, 640).unwrap();
            image::RgbaImage::from_raw(960, 640, pixels).unwrap().save(keep.join(format!("{}-{name}.png", made["name"].as_str().unwrap()))).unwrap();
        }
    }
}
