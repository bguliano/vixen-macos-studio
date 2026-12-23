use super::*;
use vixen_core::{Color, CombinedState, LightingValue};
use vixen_render::scene3d::{Camera, Live3d, Model, Renderer3d};

pub(super) struct Profile {
    pub core: Arc<AppCore>,
    pub root: PathBuf,
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
impl Profile {
    pub fn new() -> Profile {
        let root = std::env::temp_dir().join(format!("studio-scene3d-{}", Uuid::new_v4()));
        Profile { core: Arc::new(AppCore::open(root.clone(), true).unwrap()), root }
    }
    pub fn run(&self, command: &str, args: Value) -> Value {
        self.try_run(command, args).unwrap()
    }
    pub fn try_run(&self, command: &str, args: Value) -> Result<Value, String> {
        self.core.studio_display.execute(&self.core, command, &args, false)
    }
    pub fn scene(&self, starter: &str) -> String {
        self.run("preview3d_create", json!({"starter": starter}))["result"]["sceneId"].as_str().unwrap().to_string()
    }
    pub fn get(&self, id: &str) -> Value {
        describe(&self.core, id).unwrap()
    }
    fn element(&self, name: &str) -> String {
        self.run("element_create", json!({"name": name}))["result"]["ids"][0].as_str().unwrap().to_string()
    }
}

/// A test that draws skips on a machine without a GPU, unless told it has one.
pub(super) fn gpu() -> bool {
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
fn a_light_gets_and_loses_a_beam_and_furniture_is_one_item() {
    let p = Profile::new();
    let id = p.scene("one_room");
    let light = p.get(&id)["lights"][0]["id"].clone();
    p.run("preview3d_edit", json!({"sceneId": id, "lights": [{"id": light, "beam": 40, "turn": 90, "tilt": 0}], "objects": [{"kind": "couch"}]}));
    let compiled = |p: &Profile| geometry::Compiled::new(p.core.studio_display.scene3d.library(&p.core).scene(&id).unwrap());
    let beam = compiled(&p).layout.lights[0].beam.unwrap();
    assert!((beam.aim[0] - 1.0).abs() < 1e-6 && (beam.half - 20f32.to_radians()).abs() < 1e-6, "{beam:?}");
    let couch = p.get(&id)["objects"].as_array().unwrap().last().unwrap().clone();
    assert_eq!((&couch["name"], &couch["size"]), (&json!("Couch"), &json!([2.1, 0.85, 0.95])));
    // Aimed as one step of its own, which Undo takes back.
    p.run("preview3d_arrange", json!({"sceneId": id, "ids": [light], "action": "aim", "at": [0, 0, 0]}));
    assert_eq!(history(&p.core)["undo"], "Aim 3D Light");
    assert_eq!(p.get(&id)["lights"][0]["tilt"], -90.0);
    step(&p.core, false).unwrap();
    assert_eq!(p.get(&id)["lights"][0]["tilt"], 0);
    p.run("preview3d_edit", json!({"sceneId": id, "lights": [{"id": light, "beam": 0}]}));
    assert!(compiled(&p).layout.lights[0].beam.is_none() && p.get(&id)["lights"][0].get("beam").is_none());
    for bad in [json!({"beam": 3}), json!({"beam": 171}), json!({"tilt": 91}), json!({"beam": "wide"})] {
        assert!(p.try_run("preview3d_edit", json!({"sceneId": id, "lights": [bad]})).is_err(), "{bad}");
    }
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
    // A 2D preview of 40 matrices of 500 lights, all of it standing in ten rooms' length.
    let p = Profile::new();
    let preview = p.run("preview_create", json!({}))["result"]["previewId"].as_str().unwrap().to_string();
    for i in 0..40 {
        let element = p.run("element_template", json!({"kind": "matrix", "name": format!("Matrix {i}"), "count": 20, "pixels": 25}))["result"]["id"].clone();
        p.run("preview_prop_create", json!({"previewId": preview, "kind": "matrix", "elementId": element}));
    }
    let id = p.scene("empty");
    p.run("preview3d_edit", json!({"sceneId": id, "objects": wide(10, 0)["objects"].as_array().unwrap().iter().map(|o| { let mut o = o.clone(); o.as_object_mut().unwrap().remove("id"); o }).collect::<Vec<_>>()}));
    let listed = props::list(&p.core, "", 100)["previews"][0]["props"].clone();
    for i in 0..40 {
        p.run("preview3d_add", json!({"sceneId": id, "piece": "prop", "previewId": preview, "propId": listed[i]["propId"], "at": [i as f64 * 1.05 - 1.9, (i % 3) as f64 - 1.0]}));
    }
    let panels = p.core.studio_display.scene3d.library(&p.core).scene(&id).unwrap().clone();
    {
        *p.core.studio_display.scene3d.props.lock() = Default::default();
        let started = std::time::Instant::now();
        p.core.studio_display.scene3d.refresh(&p.core);
        println!("after a display change: {:?}", started.elapsed());
        let compiled = geometry::Compiled::with(&panels, Some(&props::Props { core: &p.core }));
        let sources = live::Sources::of(&compiled, &p.core.system.read().tree, p.core.playback.elements());
        let states = vec![lit(Color::rgb(255, 120, 10), 0.7); p.core.playback.elements().ids.len()];
        let mut colors = Vec::new();
        let started = std::time::Instant::now();
        (0..100).for_each(|_| sources.colors(&states, &mut colors));
        println!("colours of one engine frame, {} dots: {:?}", compiled.dots.len(), started.elapsed() / 100);
    }
    for (name, scene) in [("10 rooms, 40 props of 500 lights", panels), ("two rooms", starters::scene("two_rooms").unwrap()), ("house", starters::scene("house").unwrap()), ("10 rooms, 40 bulbs", wide(10, 40)), ("10 rooms, 1000 lights", wide(10, 1000))] {
        let started = std::time::Instant::now();
        let props = props::Props { core: &p.core };
        let compiled = geometry::Compiled::with(&scene, Some(&props));
        let model = Model::build(&compiled.layout);
        let build = started.elapsed();
        let mut renderer = Renderer3d::headless(2560, 1600).unwrap();
        renderer.set_model(&model);
        let camera: Camera = compiled.cameras.first().map_or_else(|| compiled.overview(), |c| c.1);
        renderer.set_camera(camera);
        let mut cpu = std::time::Duration::ZERO;
        let mut frame = |n: u32| {
            renderer.set_light_colors(&(0..(model.light_count() + model.dot_count()) as u32).map(|i| vixen_render::rgba((n * 7 + i) as u8 | 1, 200, 90, 255)).collect::<Vec<_>>());
            cpu += renderer.render().unwrap().cpu_time;
            renderer.wait_for_gpu();
        };
        (0..10).for_each(&mut frame);
        let started = std::time::Instant::now();
        (0..60).for_each(&mut frame);
        println!("{name}: {} lights, {} dots, {} patches, {} triangles, {} left out; build {build:?}; frame {:?} at 2560x1600, CPU {:?}", model.light_count(), model.dot_count(), model.patches(), model.triangles(), model.lights_left_out, started.elapsed() / 60, cpu / 70);
    }
}

// ----- 2D props in 3D

impl Profile {
    /// A preview with a linked 8 x 10 matrix and an unnamed, unlinked star. `(previewId, matrix's propId, its element)`.
    fn preview(&self) -> (String, Value, String) {
        let preview = self.run("preview_create", json!({"name": "Yard"}))["result"]["previewId"].as_str().unwrap().to_string();
        let made = self.run("element_template", json!({"kind": "matrix", "name": "Wall Matrix", "count": 8, "pixels": 10}));
        let element = made["result"]["id"].as_str().unwrap_or_else(|| panic!("{made}")).to_string();
        let prop = self.run("preview_prop_create", json!({"previewId": preview, "kind": "matrix", "elementId": element}))["result"]["propId"].clone();
        self.run("preview_prop_create", json!({"previewId": preview, "kind": "star", "name": "Star"}));
        (preview, prop, element)
    }
    fn set_prop(&self, preview: &str, prop: &Value, property: &str, kind: &str, value: Value) {
        self.run("preview_prop_set", json!({"previewId": preview, "propId": prop, "property": property, "valueType": kind, "value": value, "expectedRevision": self.core.display.revision()}));
    }
    /// Changes the stored layout as the preview designer does when it closes.
    fn design(&self, preview: &str, change: impl FnOnce(&mut vixen_preview::PreviewData)) {
        self.core.studio_display.record_preview_edit(&self.core, "Edit Preview Layout", true, |system| {
            let entry = crate::preview::preview_entries(system).into_iter().find(|p| p.id.to_string() == preview).unwrap();
            let mut data = crate::preview::load_preview_data(&system.module_store, &entry).unwrap();
            change(&mut data);
            crate::preview_design::save_preview_data(system, &entry, &data);
        });
    }
    fn leaves(&self, element: &str) -> Vec<String> {
        let system = self.core.system.read();
        let node = system.tree.find(&Uuid::parse_str(element).unwrap()).unwrap();
        system.tree.leaves(node).iter().map(|n| system.tree.node(*n).id.to_string()).collect()
    }
    fn panel(&self, scene: &str, name: &str) -> Value {
        self.get(scene)["objects"].as_array().unwrap().iter().find(|o| o["name"] == name).unwrap_or_else(|| panic!("no {name}")).clone()
    }
    fn on_disk(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.root.join(FILE_NAME)).unwrap()).unwrap()
    }
}

fn close(a: &Value, b: f64) -> bool {
    (a.as_f64().unwrap() - b).abs() < 0.002
}

#[test]
fn a_panel_follows_its_2d_prop_through_every_edit() {
    let p = Profile::new();
    let (preview, matrix, _) = p.preview();
    p.run("profile_save", json!({"confirm": true}));
    let config = |p: &Profile| (std::fs::read(p.core.paths.system_config_file()).unwrap(), std::fs::read(p.core.paths.module_store_file()).unwrap());
    let before = config(&p);
    let id = p.scene("one_room");
    p.run("preview3d_add", json!({"sceneId": id, "piece": "prop", "previewId": preview, "propId": matrix}));
    assert_eq!(p.core.studio_display.history()["undo"][0], "Add 2D Prop");
    p.run("profile_save", json!({"confirm": true}));
    assert!(config(&p) == before, "3D edits must not touch Vixen's files");
    let first = p.panel(&id, "Wall Matrix");
    assert_eq!((&first["shows"]["title"], &first["shows"]["preview"], &first["shows"]["lights"]), (&json!("Wall Matrix"), &json!("Yard"), &json!(80)));
    let size = |panel: &Value| [0, 1].map(|i| panel["size"][i].as_f64().unwrap());
    let px = |panel: &Value| [2, 3].map(|i| panel["prop"]["at"][i].as_f64().unwrap());
    let scale = size(&first)[0] / px(&first)[0];
    assert!((size(&first)[1] / px(&first)[1] - scale).abs() < 1e-4, "not stretched: {first}");

    // Twice as wide in 2D is twice as wide here, at the same place, without a 3D step of its own.
    let steps = p.core.studio_display.history()["undo"].as_array().unwrap().len();
    let corner = p.core.studio_display.scene3d.library(&p.core).scene(&id).unwrap()["objects"].as_array().unwrap().iter().find(|o| o["kind"] == "panel").unwrap()["prop"]["at"].clone();
    let right = corner[0].as_f64().unwrap() + corner[2].as_f64().unwrap() * 2.0;
    p.set_prop(&preview, &matrix, "BottomRight", "point", json!({"x": right as i32, "y": corner[1].as_f64().unwrap() as i32}));
    let wide = p.panel(&id, "Wall Matrix");
    assert!(px(&wide)[0] > px(&first)[0] * 1.8, "{wide}");
    assert!(close(&wide["size"][0], px(&wide)[0] * scale) && close(&wide["size"][1], px(&wide)[1] * scale), "{wide}");
    assert_eq!(wide["position"], first["position"]);
    assert_eq!(p.core.studio_display.history()["undo"].as_array().unwrap().len(), steps + 1);

    // The file learns of it when the show is saved, not before.
    let stored = |p: &Profile| p.on_disk()["scenes"][0]["objects"].as_array().unwrap().iter().find(|o| o["kind"] == "panel").unwrap().clone();
    assert_eq!(stored(&p)["prop"], first["prop"]);
    p.run("profile_save", json!({"confirm": true}));
    assert_eq!(stored(&p)["prop"], wide["prop"]);

    // Renamed, moved, linked to something else and made another number, one after the other, it's still the one.
    p.set_prop(&preview, &matrix, "Name", "text", json!("Garage"));
    assert_eq!(p.panel(&id, "Wall Matrix")["shows"]["title"], "Garage", "the panel's own name is its own");
    let other = p.run("element_template", json!({"kind": "matrix", "name": "Other", "count": 8, "pixels": 10}))["result"]["id"].clone();
    let lights = p.leaves(other.as_str().unwrap());
    p.design(&preview, |data| {
        let mut next = lights.iter();
        data.display_items[0].shape.for_each_pixel_mut(&mut |pixel| pixel.node_id = Uuid::parse_str(next.next().unwrap()).unwrap());
    });
    let linked = p.panel(&id, "Wall Matrix");
    assert!(linked["shows"]["title"] == "Garage" && linked["prop"]["elements"] != wide["prop"]["elements"], "{linked}");
    p.design(&preview, |data| data.display_items.reverse());
    assert_eq!(p.panel(&id, "Wall Matrix")["shows"]["title"], "Garage");

    // Deleted, it says so and keeps its place; undone, it's back.
    p.design(&preview, |data| data.display_items.retain(|i| i.shape.name() != Some("Garage")));
    let gone = p.get(&id);
    assert!(gone["problems"][0]["problem"].as_str().unwrap().contains("gone"), "{}", gone["problems"]);
    assert!(p.panel(&id, "Wall Matrix")["shows"].is_null(), "and isn't the star");
    p.run("display_undo", json!({}));
    assert_eq!((p.get(&id)["problems"].clone(), p.panel(&id, "Wall Matrix")["shows"]["title"].clone()), (json!([]), json!("Garage")));

    // Another session finds it from what the file has.
    p.run("profile_save", json!({"confirm": true}));
    let again = AppCore::open(p.root.clone(), true).unwrap();
    assert_eq!(describe(&again, &id).unwrap()["objects"], p.get(&id)["objects"]);

    // Another prop in its place keeps its height, and can be asked for by what's in preview_props.
    let props = props::list(&p.core, "star", 10);
    let star = props["previews"][0]["props"][0].clone();
    assert_eq!((&star["title"], props["previews"][0]["total"].as_u64()), (&json!("Star"), Some(1)));
    let panel = p.panel(&id, "Wall Matrix");
    p.run("preview3d_edit", json!({"sceneId": id, "objects": [{"id": panel["id"], "prop": {"previewId": preview, "propId": star["propId"]}}]}));
    let shown = p.panel(&id, "Wall Matrix");
    assert_eq!((&shown["shows"]["title"], &shown["size"][1]), (&json!("Star"), &panel["size"][1]));
    assert!(p.try_run("preview3d_edit", json!({"sceneId": id, "objects": [{"kind": "panel"}]})).unwrap_err().contains("needs prop"));
    assert!(p.try_run("preview3d_add", json!({"sceneId": id, "piece": "prop", "previewId": preview, "propId": 999})).is_err());
}

/// Without a name, as in most shows, it's told by its elements, and one that has them among many others isn't it.
#[test]
fn unnamed_props_are_told_apart() {
    let p = Profile::new();
    let preview = p.run("preview_create", json!({}))["result"]["previewId"].as_str().unwrap().to_string();
    let group = |name: &str, count: usize| p.run("element_template", json!({"kind": "arch", "name": name, "count": count}))["result"]["id"].clone();
    let (left, right, whole) = (group("Left", 6), group("Right", 6), group("Whole", 12));
    for element in [&left, &right, &whole] {
        let made = p.run("preview_prop_create", json!({"previewId": preview, "kind": "arch", "elementId": element}))["result"]["propId"].clone();
        p.set_prop(&preview, &made, "Name", "text", json!(""));
    }
    // The third shows the other two's elements.
    let both = [p.leaves(left.as_str().unwrap()), p.leaves(right.as_str().unwrap())].concat();
    p.design(&preview, |data| {
        let mut next = both.iter();
        data.display_items[2].shape.for_each_pixel_mut(&mut |pixel| pixel.node_id = Uuid::parse_str(next.next().unwrap()).unwrap());
    });
    let id = p.scene("empty");
    let titles: Vec<Value> = props::list(&p.core, "", 10)["previews"][0]["props"].as_array().unwrap().iter().map(|p| p["title"].clone()).collect();
    assert_eq!(titles[..2], ["Left", "Right"], "{titles:?}");
    p.run("preview3d_add", json!({"sceneId": id, "piece": "prop", "previewId": preview, "propId": 1}));
    let elements = |p: &Profile| p.get(&id)["objects"][0]["prop"]["elements"].clone();
    let own = elements(&p);
    p.design(&preview, |data| data.display_items.swap(0, 1));
    assert_eq!(elements(&p), own);
    p.design(&preview, |data| { data.display_items.remove(1); });
    let shows = |p: &Profile| p.get(&id)["objects"][0]["shows"]["title"].clone();
    assert!(shows(&p).is_null(), "{}", p.get(&id)["objects"][0]);
    p.run("element_create", json!({"name": "Else"}));
    assert!(shows(&p).is_null(), "nor after anything else changes");
    p.run("display_undo", json!({}));
    p.run("display_undo", json!({}));
    assert_eq!(shows(&p), "Left");
}

#[test]
fn props_hang_stand_and_keep_their_shape() {
    let p = Profile::new();
    let (preview, matrix, _) = p.preview();
    let add = |scene: &str, more: Value| -> Vec<Value> {
        let mut args = json!({"sceneId": scene, "piece": "prop", "previewId": preview});
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let ids = p.run("preview3d_add", args)["result"]["ids"].clone();
        let scene = p.get(scene);
        ids.as_array().unwrap().iter().map(|id| scene["objects"].as_array().unwrap().iter().find(|o| o["id"] == *id).unwrap().clone()).collect()
    };
    let id = p.scene("empty");
    p.run("preview3d_edit", json!({"sceneId": id, "objects": [{"kind": "room", "name": "Den", "size": [4, 2.5, 6]}]}));
    let one = add(&id, json!({"propId": matrix}))[0].clone();
    assert!(close(&one["position"][0], 0.0) && close(&one["position"][2], -3.0 + 0.022) && one["rotation"][1] == 0.0, "flat on the back wall: {one}");
    let two = add(&id, json!({"propId": matrix}))[0].clone();
    assert!((two["position"][0].as_f64().unwrap().abs() - 0.0 > 0.5) || !close(&two["position"][2], -2.978), "not on top of the first: {two}");
    // Pulled near the left wall it turns to face the room; into the middle, it comes off and stays turned.
    let arrange = |more: Value| {
        let mut args = json!({"sceneId": id, "ids": [one["id"]]});
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        p.run("preview3d_arrange", args);
        p.get(&id)["objects"].as_array().unwrap().iter().find(|o| o["id"] == one["id"]).unwrap().clone()
    };
    let left = arrange(json!({"action": "move", "by": [-1.8, 0, 2.9], "snap": 0.1}));
    assert!(close(&left["position"][0], -1.978) && left["rotation"][1] == 90.0, "{left}");
    // The room gets wider, and it's still on the wall; the room moves, and it goes along.
    let room = p.panel(&id, "Den")["id"].clone();
    p.run("preview3d_arrange", json!({"sceneId": id, "ids": [room], "action": "resize", "size": [5, 2.5, 6]}));
    p.run("preview3d_arrange", json!({"sceneId": id, "ids": [room], "action": "move", "by": [10, 0, 0]}));
    assert!(close(&p.get(&id)["objects"][1]["position"][0], 10.0 - 2.478), "{}", p.get(&id)["objects"][1]);
    let free = arrange(json!({"action": "move", "by": [2, 0, 0], "snap": 0.1}));
    assert!(free["position"][0].as_f64().unwrap() > 9.0 && free["rotation"][1] == 90.0, "{free}");
    // Bigger by one side, or by a typed height, it keeps its proportions.
    let ratio = |v: &Value| v["size"][0].as_f64().unwrap() / v["size"][1].as_f64().unwrap();
    for more in [json!({"action": "resize", "edges": ["right"], "by": [0, 0, -0.5]}), json!({"action": "resize", "size": [free["size"][0], 2.0, 0.04]})] {
        let next = arrange(more);
        assert!((ratio(&next) - ratio(&free)).abs() < 0.01 && next["size"] != free["size"], "{next} {free}");
    }
    // Laid on the floor it takes up room on the plan.
    p.run("preview3d_edit", json!({"sceneId": id, "objects": [{"id": one["id"], "rotation": [-90, 0, 0]}]}));
    let plan = builder::plan(p.core.studio_display.scene3d.library(&p.core).scene(&id).unwrap());
    let item = plan["items"].as_array().unwrap().iter().find(|i| i["id"] == one["id"]).unwrap();
    let deep = item["outline"][0][1].as_f64().unwrap() - item["outline"][3][1].as_f64().unwrap();
    assert!((deep.abs() - 2.04).abs() < 0.01, "{item}");
    assert!(item["label"].as_str().unwrap().contains("2D prop"), "{item}");

    // Outdoors it stands in front of the house, on the ground; chosen, the house has it on its front.
    let yard = p.scene("house");
    let stands = add(&yard, json!({"propId": matrix}))[0].clone();
    assert_eq!(stands["position"][1], 0.0);
    let house = p.get(&yard)["objects"].as_array().unwrap().iter().find(|o| o["kind"] == "box" && o["size"][1].as_f64().unwrap() > 2.0).unwrap().clone();
    let front = house["position"][2].as_f64().unwrap() + house["size"][2].as_f64().unwrap() / 2.0;
    assert!(stands["position"][2].as_f64().unwrap() > front, "{stands}");
    let hung = add(&yard, json!({"propId": matrix, "near": house["id"]}))[0].clone();
    assert!(close(&hung["position"][2], front + 0.022) && hung["position"][1].as_f64().unwrap() > 0.0, "{hung}");
    assert!((hung["size"][0].as_f64().unwrap() - stands["size"][0].as_f64().unwrap()).abs() < 0.01, "to one scale");

    // The whole preview comes as it's laid out there, in one group and one step.
    let empty = p.scene("empty");
    let all = add(&empty, json!({}));
    assert_eq!(p.core.studio_display.history()["undo"][0], "Add 2D Preview");
    assert!(all.len() == 2 && all[0]["group"].is_string() && all[0]["group"] == all[1]["group"]);
    let middle = |o: &Value, a: usize| o["prop"]["at"][a].as_f64().unwrap() + if a == 0 { o["prop"]["at"][2].as_f64().unwrap() / 2.0 } else { 0.0 };
    let scale = all[0]["size"][0].as_f64().unwrap() / all[0]["prop"]["at"][2].as_f64().unwrap();
    let apart = |i: usize| all[1]["position"][i].as_f64().unwrap() - all[0]["position"][i].as_f64().unwrap();
    assert!((apart(0) - (middle(&all[1], 0) - middle(&all[0], 0)) * scale).abs() < 0.002);
    assert!((apart(1) + (middle(&all[1], 1) - middle(&all[0], 1)) * scale).abs() < 0.002);
    p.run("display_undo", json!({}));
    assert_eq!(p.get(&empty)["objects"], json!([]));
}

/// S3's proof without the window: a prop on a wall shows each light's 2D colour as frames come, its glow lights the wall and
/// floor, and an edit in 2D changes the picture at once.
#[test]
fn an_open_view_shows_a_prop_live_and_follows_it() {
    if !gpu() {
        return;
    }
    let p = Profile::new();
    let (preview, matrix, element) = p.preview();
    let id = p.scene("empty");
    p.run("preview3d_settings", json!({"sceneId": id, "ambient": 0}));
    p.run("preview3d_edit", json!({"sceneId": id, "objects": [{"kind": "room", "name": "Den", "size": [4, 2.5, 4]}]}));
    p.run("preview3d_add", json!({"sceneId": id, "piece": "prop", "previewId": preview, "propId": matrix}));
    let leaves = p.leaves(&element);
    const W: u32 = 800;
    let hub = p.core.playback.previews().studio_scene3d.clone();
    let view = live::View::open(p.core.clone(), Live3d::new(Renderer3d::headless(W, 500).unwrap()).unwrap());
    view.show(&id).unwrap();
    // Near enough that a light is more than its smooth edge.
    let camera = Camera { eye: [0.0, 1.3, -0.4], target: [0.0, 0.9, -2.0], field_of_view: 75.0 };
    view.renderer().set_camera(camera);
    let at = |point: [f32; 3]| pixel(&view.renderer().read_pixels(), W, camera.project(point, W as f32, 500.0).unwrap());
    let dots = |p: &Profile| {
        let props = props::Props { core: &p.core };
        geometry::Compiled::with(p.core.studio_display.scene3d.library(&p.core).scene(&id).unwrap(), Some(&props))
    };
    let compiled = dots(&p);
    assert_eq!((compiled.links.len(), compiled.dots.len()), (0, 80));
    assert!((1..=9).contains(&compiled.layout.lights.len()), "{}", compiled.layout.lights.len());
    assert!(compiled.layout.lights.iter().all(|l| l.position[2] > -1.95 && l.position[2] < -1.5), "the glow is on the room's side of the wall");

    // One light red and one blue: exactly those colours where those two are.
    hub.frame(&states(&p.core, &[(&leaves[0], Color::rgb(255, 0, 0), 1.0), (&leaves[45], Color::rgb(20, 60, 255), 1.0)]), true);
    for (leaf, wanted) in [(0, [255, 0, 0]), (45, [20, 60, 255])] {
        let n = compiled.dots.iter().position(|d| d.0.unwrap().to_string() == leaves[leaf]).unwrap();
        let got = at(compiled.layout.dots[n].position);
        assert!(got.iter().zip(wanted).all(|(g, w): (&i32, i32)| (g - w).abs() <= 2), "{got:?} {wanted:?}");
    }
    let floor = [0.0, 0.0, -1.5];
    let few = at(floor);
    let all: Vec<(&str, Color, f64)> = leaves.iter().map(|l| (l.as_str(), Color::rgb(0, 255, 0), 1.0)).collect();
    hub.frame(&states(&p.core, &all), true);
    let many = at(floor);
    assert!(many[1] > few[1] + 40 && many[0] < 3 && many[1] < 250, "the whole prop lights the floor, two of its lights hardly do: {few:?} {many:?}");

    // Paused, a bulb added to the scene doesn't disturb the prop's colours.
    let lit = |view: &live::View| view.renderer().read_pixels().chunks_exact(4).filter(|p| p[..3] == [0, 255, 0]).count();
    let before = lit(&view);
    assert!(before > 80, "{before}");
    p.run("preview3d_add", json!({"sceneId": id, "piece": "bulb", "at": [1.5, 1.5]}));
    assert!(lit(&view) as f64 > before as f64 * 0.95, "{} of {before}", lit(&view));
    // A 2D edit shows at once.
    p.design(&preview, |data| data.display_items.retain(|i| i.shape.name() == Some("Star")));
    assert_eq!(lit(&view), 0);
    p.run("display_undo", json!({}));
    hub.frame(&states(&p.core, &all), true);
    assert!(lit(&view) as f64 > before as f64 * 0.95);
    let items = view.light_items(W as f32);
    assert!(items.as_array().unwrap().iter().any(|i| i["label"] == "Wall Matrix, Wall Matrix from Yard, 80 lights"), "{items}");
    assert_eq!(view.renderer().stats().last_error, None);
}

/// The inside corners of a lit room are as bright as the walls beside them from anywhere: none of the dark behind a wall shows.
#[test]
fn no_dark_shows_through_the_corners_of_a_room() {
    if !gpu() {
        return;
    }
    const W: u32 = 640;
    const H: u32 = 400;
    let mut renderer = Renderer3d::headless(W, H).unwrap();
    let [w, h, d] = [2.35f32, 2.5, 1.85];
    let room = json!({"id":"r","name":"Room","kind":"room","position":[0,0,0],"size":[w * 2.0, h, d * 2.0],"color":"#E0E0E0"});
    let light = json!({"id":"l","name":"Bulb","position":[0,1.6,0],"radius":0.05,"brightness":2});
    let compiled = geometry::Compiled::new(&json!({"objects":[room],"lights":[light],"ambient":0.02}));
    renderer.set_model(&Model::build(&compiled.layout));
    renderer.set_light_colors(&[vixen_render::rgba(255, 255, 255, 255)]);
    let (mut dark, mut looked) = (0, 0);
    for step in 0..48 {
        let turn = step as f32 / 48.0 * std::f32::consts::TAU;
        let camera = Camera { eye: [turn.sin() * 1.3, 1.1 + step as f32 * 0.013, turn.cos() * 1.1], target: [-turn.sin() * 2.0, 1.2, -turn.cos() * 2.0], field_of_view: 75.0 };
        renderer.set_camera(camera);
        renderer.render().unwrap();
        let pixels = renderer.read_pixels();
        for (x, z) in [(-w, -d), (-w, d), (w, -d), (w, d)] {
            for i in 0..600 {
                let Some([px, py]) = camera.project([x, 0.1 + (h - 0.2) * i as f32 / 600.0, z], W as f32, H as f32) else { continue };
                if px < 8.0 || py < 1.0 || px > W as f32 - 8.0 || py > H as f32 - 1.0 {
                    continue;
                }
                let at = |by: i32| i32::from(pixels[((py as u32 * W + (px as i32 + by) as u32) * 4) as usize]);
                let beside = at(-2).min(at(2));
                looked += 1;
                dark += u32::from((-1..=1).any(|by| at(by) < beside - 12));
            }
        }
    }
    assert!(looked > 5000, "{looked}");
    assert_eq!(dark, 0, "of {looked}");
}
