use super::*;
use vixen_core::{Color, CombinedState, LightingValue};
use vixen_render::scene3d::{Camera, Live3d, Model, Renderer3d};

struct Profile {
    core: Arc<AppCore>,
    root: PathBuf,
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
impl Profile {
    fn new() -> Profile {
        let root = std::env::temp_dir().join(format!("studio-scene3d-{}", Uuid::new_v4()));
        Profile { core: Arc::new(AppCore::open(root.clone(), true).unwrap()), root }
    }
    fn run(&self, command: &str, args: Value) -> Value {
        self.try_run(command, args).unwrap()
    }
    fn try_run(&self, command: &str, args: Value) -> Result<Value, String> {
        self.core.studio_display.execute(&self.core, command, &args, false)
    }
    fn scene(&self, starter: &str) -> String {
        self.run("preview3d_create", json!({"starter": starter}))["result"]["sceneId"].as_str().unwrap().to_string()
    }
    fn get(&self, id: &str) -> Value {
        describe(&self.core, id).unwrap()
    }
    fn element(&self, name: &str) -> String {
        self.run("element_create", json!({"name": name}))["result"]["ids"][0].as_str().unwrap().to_string()
    }
}

/// A test that draws skips on a machine without a GPU, unless told it has one.
fn gpu() -> bool {
    match Renderer3d::headless(8, 8) {
        Ok(_) => true,
        Err(e) if std::env::var_os("VIXEN_RENDER_REQUIRE_GPU").is_some() => panic!("{e}"),
        Err(_) => false,
    }
}

#[test]
fn every_starter_is_whole() {
    for name in starters::NAMES {
        let compiled = geometry::Compiled::new(&starters::scene(name).unwrap());
        assert!(compiled.problems.is_empty(), "{name}: {:?}", compiled.problems);
        // The house shows that nothing depends on rooms.
        assert_eq!(name == "empty", compiled.layout.solids.is_empty(), "{name}");
    }
    let house = starters::scene("house").unwrap();
    assert!(house["objects"].as_array().unwrap().iter().all(|o| !matches!(o["kind"].as_str().unwrap(), "room" | "ceiling")));
}

#[test]
fn edits_are_saved_at_once_in_their_own_file_and_undone_from_the_shared_history() {
    let p = Profile::new();
    p.run("profile_save", json!({"confirm": true}));
    let config = |p: &Profile| (std::fs::read(p.core.paths.system_config_file()).unwrap(), std::fs::read(p.core.paths.module_store_file()).unwrap());
    let before = config(&p);
    let revision = p.core.display.revision();

    let id = p.scene("two_rooms");
    let bulb = p.get(&id)["lights"][0]["id"].clone();
    let made = p.run("preview3d_edit", json!({"sceneId": id, "lights": [{"id": bulb, "brightness": 2.0}], "objects": [{"kind": "sphere", "position": [1, 0, 1]}]}));
    assert_eq!(p.get(&id)["lights"][0]["brightness"], 2.0);
    assert_eq!(p.get(&id)["lights"][0]["name"], "Kitchen Bulb 1", "fields not given stay");
    let sphere = made["result"]["objects"][0].clone();
    p.run("preview3d_edit", json!({"sceneId": id, "remove": [sphere]}));

    // Another session reads the same scenes, and nothing of Vixen's own has moved.
    let on_disk = Library::parse(&std::fs::read_to_string(p.root.join(FILE_NAME)).unwrap());
    assert_eq!(on_disk.scene(&id).unwrap(), p.core.studio_display.scene3d.library(&p.core).scene(&id).unwrap());
    assert_eq!(p.core.display.revision(), revision);
    p.run("profile_save", json!({"confirm": true}));
    assert!(config(&p) == before, "3D edits must not touch Vixen's files");

    assert_eq!(p.core.studio_display.history()["undo"], json!(["Edit 3D Scene", "Edit 3D Scene", "Add 3D Scene"]));
    p.run("display_undo", json!({}));
    assert!(p.get(&id)["objects"].as_array().unwrap().iter().any(|o| o["id"] == sphere));
    p.run("display_undo", json!({}));
    assert_eq!(p.get(&id)["lights"][0]["brightness"], 0.55);
    p.run("display_undo", json!({}));
    assert_eq!(list(&p.core)["items"], json!([]));
    p.run("display_redo", json!({}));
    assert_eq!(list(&p.core)["items"][0]["name"], "Two Rooms");
    // Unchanged adds no step.
    assert_eq!(p.run("preview3d_settings", json!({"sceneId": id, "name": "Two Rooms"}))["changed"], false);
}

#[test]
fn a_bad_edit_changes_nothing() {
    let p = Profile::new();
    let id = p.scene("one_room");
    let before = p.get(&id);
    for (bad, why) in [
        (json!({"sceneId": id, "objects": [{"kind": "box"}, {"kind": "box", "size": [0, 1, 1]}]}), "objects[1]: size"),
        (json!({"sceneId": id, "lights": [{"id": "nope", "brightness": 1}]}), "no light"),
        (json!({"sceneId": id, "lights": [{"elementId": Uuid::new_v4().to_string()}]}), "no element"),
        (json!({"sceneId": id, "remove": ["nope"]}), "nothing in this scene"),
        (json!({"sceneId": id, "cameras": [{"position": [1, 1, 1], "target": [1, 1, 1]}]}), "target must differ"),
        (json!({"sceneId": "nope", "remove": []}), "not found"),
    ] {
        let error = p.try_run("preview3d_edit", bad).unwrap_err();
        assert!(error.contains(why), "{error}");
    }
    assert!(p.try_run("preview3d_delete", json!({"sceneId": id, "confirm": false})).is_err());
    assert_eq!(p.get(&id), before);
}

#[test]
fn a_damaged_or_newer_file_never_gets_in_the_way() {
    for contents in [&b"{ not json"[..], b"", b"\xff\xfe\x00", b"[]", br#"{"format":"vixen-studio-3d","version":1,"scenes":7}"#] {
        let p = Profile::new();
        std::fs::write(p.root.join(FILE_NAME), contents).unwrap();
        // The profile still opens and saves.
        let again = AppCore::open(p.root.clone(), true).unwrap();
        assert!(list(&again)["problem"].is_string());
        p.run("profile_save", json!({"confirm": true}));
        // The first edit keeps the damaged file and starts afresh; undoing it doesn't set aside a good one.
        p.scene("empty");
        assert_eq!(std::fs::read(p.root.join("Studio 3D Scenes (damaged 1).json")).unwrap(), contents);
        assert!(list(&p.core)["problem"].is_null());
        p.run("display_undo", json!({}));
        p.scene("empty");
        assert!(!p.root.join("Studio 3D Scenes (damaged 2).json").exists());
    }

    let p = Profile::new();
    let newer = r#"{"format":"vixen-studio-3d","version":2,"scenes":[{"id":"a","name":"Later","objects":[{"id":"x","name":"X","kind":"hologram"}]}]}"#;
    std::fs::write(p.root.join(FILE_NAME), newer).unwrap();
    assert_eq!(list(&p.core)["items"][0]["name"], "Later");
    assert!(p.try_run("preview3d_create", json!({})).unwrap_err().contains("newer"));
    assert_eq!(std::fs::read_to_string(p.root.join(FILE_NAME)).unwrap(), newer);
}

#[test]
fn what_this_version_does_not_know_is_kept() {
    let p = Profile::new();
    let file = json!({"format": FORMAT, "version": 1, "later": 1, "scenes": [{"id": "a", "name": "A", "fog": 0.5, "lights": [{"id": "l", "name": "L", "position": [0, 1, 0], "beam": 40}]}]});
    std::fs::write(p.root.join(FILE_NAME), file.to_string()).unwrap();
    p.run("preview3d_edit", json!({"sceneId": "a", "lights": [{"id": "l", "brightness": 3}]}));
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(p.root.join(FILE_NAME)).unwrap()).unwrap();
    assert_eq!((&saved["later"], &saved["scenes"][0]["fog"], &saved["scenes"][0]["lights"][0]["beam"]), (&json!(1), &json!(0.5), &json!(40)));
}

fn lit(color: Color, level: f64) -> CombinedState {
    CombinedState { lighting: Some(LightingValue::new(color, level)), ..CombinedState::default() }
}

/// The states of a frame in which only `elements` are lit.
fn states(core: &AppCore, elements: &[(&str, Color, f64)]) -> Vec<CombinedState> {
    let map = core.playback.elements();
    let mut states = vec![CombinedState::default(); map.ids.len()];
    let system = core.system.read();
    for (id, color, level) in elements {
        let node = system.tree.find(&Uuid::parse_str(id).unwrap()).unwrap();
        states[map.index_of(&system.tree.node(node).element_id.unwrap()).unwrap() as usize] = lit(*color, *level);
    }
    states
}

#[test]
fn links_show_the_2d_colour_and_groups_their_average() {
    let p = Profile::new();
    let (a, b) = (p.element("A"), p.element("B"));
    let group = p.run("element_group", json!({"name": "Both", "ids": [a, b]}))["result"]["id"].as_str().unwrap().to_string();
    let links: Vec<Option<Uuid>> = [Some(&a), Some(&group), None].map(|l| l.map(|l| Uuid::parse_str(l).unwrap())).to_vec();
    let sources = live::Sources::new(&links, &p.core.system.read().tree, p.core.playback.elements());
    let states = states(&p.core, &[(&a, Color::rgb(255, 100, 0), 0.5)]);
    let mut colors = Vec::new();
    sources.colors(&states, &mut colors);
    assert_eq!(colors[0], vixen_render::rgba(255, 100, 0, 127), "exactly what a 2D light linked to it gets");
    assert_eq!(colors[1], vixen_render::rgba(64, 25, 0, 255), "half its lights, at half level");
    assert_eq!(colors[2], 0);
    sources.colors(&[], &mut colors);
    assert_eq!(colors, [0, 0, 0]);
}

/// The 3D window's Undo stays with 3D steps, and its element picker searches the display.
#[test]
fn the_window_undoes_only_its_own_steps_and_finds_elements() {
    let p = Profile::new();
    p.scene("one_room");
    assert_eq!(history(&p.core)["undo"], "Add 3D Scene");
    let (a, b) = (p.element("Kitchen Bulb"), p.element("Lamp"));
    p.run("element_group", json!({"name": "Kitchen", "ids": [a, b]}));
    assert!(history(&p.core)["undo"].is_null() && step(&p.core, false).is_err());
    assert_eq!(list(&p.core)["items"].as_array().unwrap().len(), 1);
    let found = elements(&p.core, "kit BULB", 10);
    assert_eq!((&found["items"][0]["id"], &found["items"][0]["parent"], &found["total"]), (&json!(a), &json!("Kitchen"), &json!(1)));
    assert_eq!(elements(&p.core, "", 2)["items"].as_array().unwrap().len(), 2);

    let id = p.scene("empty");
    step(&p.core, false).unwrap();
    assert!(p.try_run("preview3d_delete", json!({"sceneId": id, "confirm": true})).is_err(), "undone");
    assert_eq!(history(&p.core)["redo"], "Add 3D Scene");
    step(&p.core, true).unwrap();
    assert_eq!(list(&p.core)["items"][1]["name"], "3D Scene");
}

fn pixel(pixels: &[u8], width: u32, at: [f32; 2]) -> [i32; 3] {
    let i = ((at[1] as u32 * width + at[0] as u32) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2]].map(i32::from)
}

/// Placing and arranging are single steps on the shared history, and a row of lights follows a string light for light.
#[test]
fn building_is_undone_a_step_at_a_time_and_rows_link_in_order() {
    let p = Profile::new();
    let id = p.scene("empty");
    let made = p.run("preview3d_add", json!({"sceneId": id, "piece": "light_row"}))["result"]["ids"].clone();
    assert_eq!(p.core.studio_display.history()["undo"][0], "Add Row of Lights");
    let pixels: Vec<String> = (0..20).map(|i| p.element(&format!("Pixel {i}"))).collect();
    let string = p.run("element_group", json!({"name": "String", "ids": pixels}))["result"]["id"].clone();
    p.run("preview3d_arrange", json!({"sceneId": id, "ids": made, "action": "link", "elementId": string}));
    let names = |p: &Profile| -> Vec<Value> { p.get(&id)["lights"].as_array().unwrap().iter().map(|l| l["elementName"].clone()).collect() };
    assert_eq!((&names(&p)[0], &names(&p)[1], &names(&p)[9]), (&json!("Pixel 0"), &json!("Pixel 2"), &json!("Pixel 18")));
    p.run("preview3d_arrange", json!({"sceneId": id, "ids": [made[3]], "action": "link", "elementId": string}));
    assert_eq!(names(&p)[3], "String", "one light shows a group's average");
    p.run("preview3d_arrange", json!({"sceneId": id, "ids": made, "action": "link", "elementId": ""}));
    assert!(names(&p).iter().all(Value::is_null));
    let before = p.get(&id);
    p.run("preview3d_arrange", json!({"sceneId": id, "ids": made, "action": "move", "by": [1, 0, 0]}));
    assert_eq!(p.core.studio_display.history()["undo"][0], "Move 3D Item");
    assert!(p.get(&id) != before);
    step(&p.core, false).unwrap();
    assert_eq!(p.get(&id), before);
    // Refused whole, and moving nowhere adds no step.
    assert!(p.try_run("preview3d_arrange", json!({"sceneId": id, "ids": made, "action": "move", "by": [9000, 0, 0]})).is_err());
    assert_eq!(p.run("preview3d_arrange", json!({"sceneId": id, "ids": made, "action": "move", "by": [0, 0, 0]}))["changed"], false);
    assert_eq!(p.get(&id), before);
}

/// S1's proof without the window: engine frames reach an open view, the kitchen's light goes through the archway and
/// nowhere else, and the scene follows edits, display changes and undo.
#[test]
fn an_open_view_follows_frames_edits_and_the_display() {
    if !gpu() {
        return;
    }
    let p = Profile::new();
    let (bulb, lamp) = (p.element("Kitchen"), p.element("Lamp"));
    let id = p.scene("two_rooms");
    let lights = p.get(&id)["lights"].clone();
    let link: Vec<Value> = (0..5).map(|i| json!({"id": lights[i]["id"], "elementId": if i < 4 { &bulb } else { &lamp }})).collect();
    p.run("preview3d_edit", json!({"sceneId": id, "lights": link}));
    assert_eq!(p.core.studio_display.history()["undo"][0], "Link 3D Light");
    assert_eq!(p.get(&id)["lights"][4]["elementName"], "Lamp");
    p.run("preview3d_settings", json!({"sceneId": id, "ambient": 0}));

    const W: u32 = 640;
    let hub = p.core.playback.previews().studio_scene3d.clone();
    let view = live::View::open(p.core.clone(), Live3d::new(Renderer3d::headless(W, 400).unwrap()).unwrap());
    view.show(&id).unwrap();
    // From the couch, whose floor shows both rooms.
    let camera = view.camera();
    let at = |point: [f32; 3]| pixel(&view.renderer().read_pixels(), W, camera.project(point, W as f32, 400.0).unwrap());
    let (kitchen_floor, through_arch, behind_wall) = ([-0.7, 0.0, 1.3], [0.75, 0.0, 0.5], [0.4, 0.0, -1.7]);
    for point in [kitchen_floor, through_arch, behind_wall] {
        assert_eq!(at(point), [0, 0, 0], "dark before the first frame, {point:?}");
    }

    let red = states(&p.core, &[(&bulb, Color::rgb(255, 0, 0), 1.0)]);
    hub.frame(&red, true);
    assert!(at(kitchen_floor)[0] > 60, "{:?}", at(kitchen_floor));
    assert!(at(through_arch)[0] > 15, "light passes through the archway: {:?}", at(through_arch));
    assert!(at(behind_wall)[0] < 3, "and stops at the wall: {:?}", at(behind_wall));

    let items = view.light_items(640.0);
    assert!(items.as_array().unwrap().iter().any(|i| i["label"].as_str().unwrap().ends_with("linked to Kitchen")), "{items}");

    // Filling the archway stops it; undo opens it again. The show doesn't have to send another frame.
    let arch = p.get(&id)["objects"].as_array().unwrap().iter().find(|o| o["kind"] == "opening").unwrap()["id"].clone();
    p.run("preview3d_edit", json!({"sceneId": id, "remove": [arch]}));
    assert!(at(through_arch)[0] < 3);
    p.run("display_undo", json!({}));
    assert!(at(through_arch)[0] > 15);

    // Both rooms' colours mix where they meet. The floor is brown, so the kitchen's stronger light is the blue one.
    let both = states(&p.core, &[(&bulb, Color::rgb(0, 0, 255), 1.0), (&lamp, Color::rgb(255, 0, 0), 1.0)]);
    hub.frame(&both, true);
    let mixed = at(through_arch);
    assert!(mixed[0] > 5 && mixed[2] > 5 && mixed[1] < 3, "{mixed:?}");

    // A new element moves every element's place in the frames, and the links follow.
    p.run("element_delete", json!({"id": p.element("Other"), "confirm": true}));
    p.run("element_create", json!({"name": "AAA"}));
    hub.frame(&states(&p.core, &[(&bulb, Color::rgb(0, 255, 0), 1.0)]), true);
    assert!(at(kitchen_floor)[1] > 60 && at(kitchen_floor)[0] < 3);

    // A drag shows as it goes, changes nothing, and lets go cleanly.
    let kitchen = p.get(&id)["objects"][0]["id"].clone();
    let stored = p.get(&id);
    view.arranging(&json!({"ids": [kitchen], "action": "move", "by": [-30, 0, 0]})).unwrap();
    assert_eq!(at(kitchen_floor), [0, 0, 0], "the kitchen is elsewhere");
    assert_eq!(p.get(&id), stored);
    view.arranged(false);
    assert!(at(kitchen_floor)[1] > 60);
    let picked = view.pick(camera.project(kitchen_floor, W as f32, 400.0).unwrap()[0], camera.project(kitchen_floor, W as f32, 400.0).unwrap()[1], W as f32);
    assert!(picked["id"].is_string(), "{picked}");

    // Every light on, whatever the show does and whatever is edited, and then the show's again.
    view.set_all_on(true);
    let warm = at(kitchen_floor);
    assert!(warm[0] > 60 && warm[0] > warm[2], "{warm:?}");
    hub.frame(&states(&p.core, &[(&bulb, Color::rgb(0, 255, 0), 1.0)]), true);
    p.run("preview3d_add", json!({"sceneId": id, "piece": "ceiling_bulb"}));
    assert!(at(kitchen_floor)[0] >= warm[0]);
    p.run("display_undo", json!({}));
    view.set_all_on(false);
    hub.frame(&states(&p.core, &[(&bulb, Color::rgb(0, 255, 0), 1.0)]), true);
    assert!(at(kitchen_floor)[1] > 60 && at(kitchen_floor)[0] < 3);

    hub.frame(&[], false);
    assert_eq!(at(kitchen_floor), [0, 0, 0], "off when the show is");
    p.run("preview3d_delete", json!({"sceneId": id, "confirm": true}));
    view.renderer().read_pixels();
    assert_eq!(view.renderer().stats().last_error, None);
}

/// Frame costs for a scene far bigger than a real one. Run with --release --nocapture for real numbers.
#[test]
#[ignore = "a measurement"]
fn measure_large_scenes() {
    let wide = |rooms: usize, lights: usize| {
        let mut objects = Vec::new();
        for i in 0..rooms {
            objects.push(json!({"id": format!("r{i}"), "name": "Room", "kind": "room", "position": [i as f64 * 4.24, 0, 0], "size": [4, 2.5, 4]}));
            objects.push(json!({"id": format!("o{i}"), "name": "Door", "kind": "opening", "position": [i as f64 * 4.24 + 2.12, 0, 0], "size": [0.5, 2, 1]}));
        }
        let lamps: Vec<Value> = (0..lights)
            .map(|i| json!({"id": format!("l{i}"), "name": "L", "position": [(i as f64 / lights as f64) * 4.24 * rooms as f64 - 1.9, 2.3, (i % 7) as f64 * 0.5 - 1.5], "brightness": if lights > 100 { 0.05 } else { 0.6 }}))
            .collect();
        json!({"objects": objects, "lights": lamps, "ambient": 0.1})
    };
    for (name, scene) in [("two rooms", starters::scene("two_rooms").unwrap()), ("house", starters::scene("house").unwrap()), ("10 rooms, 40 bulbs", wide(10, 40)), ("10 rooms, 1000 lights", wide(10, 1000))] {
        let started = std::time::Instant::now();
        let compiled = geometry::Compiled::new(&scene);
        let model = Model::build(&compiled.layout);
        let build = started.elapsed();
        let mut renderer = Renderer3d::headless(2560, 1600).unwrap();
        renderer.set_model(&model);
        let camera: Camera = compiled.cameras.first().map_or_else(|| compiled.overview(), |c| c.1);
        renderer.set_camera(camera);
        let mut cpu = std::time::Duration::ZERO;
        let mut frame = |n: u32| {
            renderer.set_light_colors(&(0..model.light_count() as u32).map(|i| vixen_render::rgba((n * 7 + i) as u8 | 1, 200, 90, 255)).collect::<Vec<_>>());
            cpu += renderer.render().unwrap().cpu_time;
            renderer.wait_for_gpu();
        };
        (0..10).for_each(&mut frame);
        let started = std::time::Instant::now();
        (0..60).for_each(&mut frame);
        println!("{name}: {} lights, {} patches, {} triangles, {} left out; build {build:?}; frame {:?} at 2560x1600, CPU {:?}", model.light_count(), model.patches(), model.triangles(), model.lights_left_out, started.elapsed() / 60, cpu / 70);
    }
}
