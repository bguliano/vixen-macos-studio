//! The 3D preview's scenes: what they hold, their file, and the `preview3d_*` commands the 3D window and agents share. The
//! design is in `studio/PREVIEW-3D-DESIGN.md`.
//!
//! Scenes live in `Studio 3D Scenes.json` in the profile folder and nowhere else, so nothing Vixen reads or writes changes. The
//! file is read when something first asks for a scene, never while a show opens. Items are kept as JSON: one this version
//! can't use is left out of the picture and reported, and everything it doesn't know is written back as it was.
//!
//! Metres and degrees, y up. An object's position is the middle of its base (the walking surface, for a floor or the
//! ground), so 0 stands on the ground.
use crate::app::AppCore;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use uuid::Uuid;

#[path = "studio_scene3d_builder.rs"]
pub mod builder;
#[path = "studio_scene3d_frame.rs"]
pub mod frame;
#[path = "studio_scene3d_furniture.rs"]
pub mod furniture;
#[path = "studio_scene3d_geometry.rs"]
pub mod geometry;
#[path = "studio_scene3d_import.rs"]
pub mod import;
#[path = "studio_scene3d_live.rs"]
pub mod live;
#[path = "studio_scene3d_models.rs"]
pub mod models;
#[path = "studio_scene3d_props.rs"]
pub mod props;
#[path = "studio_scene3d_starters.rs"]
pub mod starters;
#[path = "studio_scene3d_usd.rs"]
mod usd;
#[path = "studio_scene3d_video.rs"]
mod video;

pub const FILE_NAME: &str = "Studio 3D Scenes.json";
const FORMAT: &str = "vixen-studio-3d";
const VERSION: u64 = 1;
const MAX_SCENES: usize = 50;
const MAX_ITEMS: usize = 5000;

pub const OBJECT_KINDS: [&str; 22] = [
    "room", "wall", "floor", "ceiling", "ground", "opening", "box", "cylinder", "sphere", "roof", "tree", "panel", "couch", "armchair", "chair", "table", "round_table", "bed", "shelves",
    "cabinet", "tv", "model",
];
pub const ROOM_PARTS: [&str; 6] = ["left", "right", "back", "front", "floor", "ceiling"];
/// The three lists of a scene, with what one of each is called.
const LISTS: [(&str, &str); 3] = [("objects", "object"), ("lights", "light"), ("cameras", "camera")];

pub const COMMANDS: [&str; 7] = ["preview3d_create", "preview3d_settings", "preview3d_edit", "preview3d_delete", "preview3d_add", "preview3d_arrange", "preview3d_import"];

pub fn is_command(command: &str) -> bool {
    COMMANDS.contains(&command)
}

/// The undo history's label.
pub fn label(command: &str, args: &Value) -> &'static str {
    let given = |key: &str| args[key].as_array().is_some_and(|a| !a.is_empty());
    match command {
        "preview3d_create" => "Add 3D Scene",
        "preview3d_delete" => "Delete 3D Scene",
        "preview3d_settings" => "Change 3D Scene",
        "preview3d_import" => "Import Scanned Room",
        "preview3d_add" | "preview3d_arrange" => builder::label(command, args),
        _ if given("cameras") && !given("objects") && !given("lights") => "Save 3D View",
        _ if given("lights")
            && !given("objects")
            && args["lights"].as_array().unwrap().iter().all(|l| l.as_object().is_some_and(|o| o.len() == 2 && o.contains_key("id") && o.contains_key("elementId"))) =>
        {
            "Link 3D Light"
        }
        _ => "Edit 3D Scene",
    }
}

/// Everything in the file.
#[derive(Clone, Debug)]
pub struct Library {
    document: Value,
    /// Why the file on disk couldn't be used, when it couldn't.
    pub problem: Option<String>,
    /// A newer Studio's file: shown as well as this one can, and never written.
    read_only: bool,
}

impl Default for Library {
    fn default() -> Library {
        Library { document: json!({"format": FORMAT, "version": VERSION, "scenes": []}), problem: None, read_only: false }
    }
}

impl Library {
    /// Never fails: a file that can't be read is an empty library that says why.
    fn parse(text: &str) -> Library {
        let damaged = |why: String| Library { problem: Some(why), ..Library::default() };
        let document: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(e) => return damaged(format!("The 3D scenes file is damaged ({e}). The show isn't affected. It's kept under another name when you next change a 3D scene.")),
        };
        if document["format"] != FORMAT || !document["scenes"].is_array() {
            return damaged("The 3D scenes file isn't one Studio wrote. The show isn't affected. It's kept under another name when you next change a 3D scene.".into());
        }
        let newer = document["version"].as_u64().is_none_or(|v| v > VERSION);
        Library {
            document,
            problem: newer.then(|| "These 3D scenes were made by a newer Vixen Studio, so they can be viewed here but not changed.".into()),
            read_only: newer,
        }
    }

    pub fn scenes(&self) -> &[Value] {
        self.document["scenes"].as_array().map_or(&[], Vec::as_slice)
    }

    pub fn scene(&self, id: &str) -> Option<&Value> {
        self.scenes().iter().find(|s| s["id"] == id)
    }

    /// `base`, or with a number when a scene has that name.
    fn free_name(&self, base: &str) -> String {
        let taken = |name: &str| self.scenes().iter().any(|s| s["name"] == name);
        if taken(base) { (2..).map(|n| format!("{base} {n}")).find(|n| !taken(n)).unwrap() } else { base.to_string() }
    }

    fn scenes_mut(&mut self) -> &mut Vec<Value> {
        self.document["scenes"].as_array_mut().expect("checked when parsed")
    }
}

/// The profile's 3D scenes, part of `StudioDisplay`. Empty and untouched until something asks.
#[derive(Default)]
pub struct Store {
    library: Mutex<Option<Arc<Library>>>,
    /// What panels remember their props by has moved on since the file was written. It's written when the show is saved, so the
    /// file never knows of 2D edits the show then forgets.
    behind: std::sync::atomic::AtomicBool,
    props: Mutex<props::Cache>,
    pub(crate) models: Mutex<models::Cache>,
    /// A file [`prepare`](Self::prepare) has read for the import that's just about to come.
    prepared: Mutex<Option<(PathBuf, import::Imported)>>,
    views: Mutex<Vec<Weak<live::View>>>,
    listeners: Mutex<Vec<Weak<dyn Fn() + Send + Sync>>>,
}

fn path(core: &AppCore) -> PathBuf {
    core.paths.root().join(FILE_NAME)
}

impl Store {
    pub fn library(&self, core: &AppCore) -> Arc<Library> {
        self.library
            .lock()
            .get_or_insert_with(|| {
                let library = match std::fs::read(path(core)) {
                    Ok(bytes) => Library::parse(&String::from_utf8_lossy(&bytes)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Library::default(),
                    // Not knowing what's there, writing over it isn't safe.
                    Err(e) => Library { problem: Some(format!("The 3D scenes file can't be read: {e}")), read_only: true, ..Library::default() },
                };
                Arc::new(self.caught_up(core, &library, &Default::default()).unwrap_or(library))
            })
            .clone()
    }

    /// The slow part of an import, reading the file, which needs nothing of the show and so holds nothing up.
    pub fn prepare(&self, command: &str, args: &Value) -> Result<(), String> {
        if command == "preview3d_import" {
            let path = import_path(args)?;
            let read = read_room(&path)?;
            *self.prepared.lock() = Some((path, read));
        }
        Ok(())
    }

    fn caught_up(&self, core: &AppCore, library: &Library, before: &props::Cache) -> Option<Library> {
        let next = props::sync(core, library, before)?;
        self.behind.store(true, std::sync::atomic::Ordering::Release);
        Some(next)
    }

    /// The show was saved, and with it whatever was done to its 2D props: what panels remember them by goes with it.
    pub fn show_saved(&self, core: &AppCore) {
        if !self.behind.swap(false, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        let library = self.library(core);
        if library.read_only || library.problem.is_some() {
            return;
        }
        if let Err(error) = write(core, &library) {
            self.behind.store(true, std::sync::atomic::Ordering::Release);
            crate::logging::error("Studio", &error, None);
        }
    }

    /// Writes `next` and then shows it. A damaged file it replaces is kept beside it.
    pub(crate) fn publish(&self, core: &AppCore, next: Arc<Library>) -> Result<(), String> {
        let path = path(core);
        if self.library(core).problem.is_some() && path.exists() {
            let kept = (1..).map(|n| path.with_file_name(format!("Studio 3D Scenes (damaged {n}).json"))).find(|p| !p.exists()).unwrap();
            std::fs::rename(&path, &kept).map_err(|e| format!("Couldn't set the damaged 3D scenes file aside: {e}"))?;
        }
        // An undone step's scenes may be older than the 2D props they show.
        let next = self.caught_up(core, &next, &Default::default()).map_or(next, Arc::new);
        write(core, &next)?;
        self.behind.store(false, std::sync::atomic::Ordering::Release);
        // Undoing the edit that replaced a damaged file goes back to no scenes, not to a damaged file.
        let next = if next.problem.is_some() { Arc::new(Library { problem: None, ..(*next).clone() }) } else { next };
        *self.library.lock() = Some(next);
        self.show(core);
        Ok(())
    }

    /// The display changed: panels catch up with their 2D props, and open views with everything. With no 3D scenes it costs a
    /// look for their file.
    pub fn refresh(&self, core: &AppCore) {
        let before = std::mem::take(&mut *self.props.lock());
        if self.library.lock().is_some() || path(core).exists() {
            let library = self.library(core);
            if let Some(next) = self.caught_up(core, &library, &before) {
                *self.library.lock() = Some(Arc::new(next));
            }
        }
        self.show(core);
    }

    /// Open views follow the scenes, the display and the frame order. Costs a look at an empty list when none are open.
    fn show(&self, core: &AppCore) {
        let views: Vec<Arc<live::View>> = {
            let mut views = self.views.lock();
            views.retain(|v| v.strong_count() > 0);
            views.iter().filter_map(Weak::upgrade).collect()
        };
        for view in views {
            view.refresh(core);
        }
        let listeners: Vec<_> = {
            let mut listeners = self.listeners.lock();
            listeners.retain(|l| l.strong_count() > 0);
            listeners.iter().filter_map(Weak::upgrade).collect()
        };
        for listener in listeners {
            listener();
        }
    }

    pub(crate) fn add_view(&self, view: &Arc<live::View>) {
        self.views.lock().push(Arc::downgrade(view));
    }

    /// Calls `listener` after any change to the scenes or the display, on the thread that made it, for as long as it's held.
    pub fn listen(&self, listener: &Arc<dyn Fn() + Send + Sync>) {
        self.listeners.lock().push(Arc::downgrade(listener));
    }
}

fn write(core: &AppCore, library: &Library) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&library.document).map_err(|e| e.to_string())?;
    vixen_io::file::write_atomic(&path(core), text.as_bytes()).map_err(|e| format!("Couldn't save the 3D scenes: {e}"))
}

// ----- editing

fn text(args: &Value, key: &str) -> Result<String, String> {
    args[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 256)
        .map(str::to_string)
        .ok_or(format!("{key} must be a nonempty string of at most 256 characters"))
}

fn vector(value: &Value, what: &str, low: f64, high: f64) -> Result<(), String> {
    let ok = value.as_array().is_some_and(|a| a.len() == 3 && a.iter().all(|n| n.as_f64().is_some_and(|n| (low..=high).contains(&n))));
    ok.then_some(()).ok_or(format!("{what} must be three numbers between {low} and {high}"))
}

fn number(value: &Value, what: &str, low: f64, high: f64) -> Result<(), String> {
    value.as_f64().is_some_and(|n| (low..=high).contains(&n)).then_some(()).ok_or(format!("{what} must be a number between {low} and {high}"))
}

pub(crate) fn parse_color(value: &str) -> Option<[u8; 3]> {
    let hex = value.strip_prefix('#').filter(|h| h.len() == 6 && h.is_ascii())?;
    let part = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

/// Whether a whole item can be used. The same check decides what an edit may write and what a loaded file shows.
pub(crate) fn check_item(list: &str, item: &Value) -> Result<(), String> {
    let object = item.as_object().ok_or("must be an object")?;
    text(item, "id")?;
    text(item, "name")?;
    vector(&item["position"], "position", -1000.0, 1000.0)?;
    let optional = |key: &str, check: &dyn Fn(&Value) -> Result<(), String>| object.get(key).map_or(Ok(()), check);
    optional("group", &|v| v.as_str().map(|_| ()).ok_or("group must be a string".into()))?;
    match list {
        "objects" => {
            let kind = item["kind"].as_str().filter(|k| OBJECT_KINDS.contains(k)).ok_or(format!("kind must be one of {}", OBJECT_KINDS.join(", ")))?;
            vector(&item["size"], "size (width, height, depth)", 0.005, 1000.0)?;
            optional("rotation", &|v| vector(v, "rotation", -360.0, 360.0))?;
            for key in ["color", "floorColor", "ceilingColor"] {
                optional(key, &|v| v.as_str().and_then(parse_color).map(|_| ()).ok_or(format!("{key} must be a colour like #C8B89A")))?;
            }
            optional("brightness", &|v| number(v, "brightness", 0.0, 50.0))?;
            if kind == "model" && !item["model"]["file"].as_str().is_some_and(models::is_name) {
                return Err("a room model comes from preview3d_import".into());
            }
            if kind == "panel" && !item["prop"]["previewId"].is_string() {
                return Err("a panel needs prop: the previewId and propId of a prop of a 2D preview".into());
            }
            optional("without", &|v| {
                let ok = kind == "room" && v.as_array().is_some_and(|a| a.iter().all(|p| p.as_str().is_some_and(|p| ROOM_PARTS.contains(&p))));
                ok.then_some(()).ok_or(format!("without lists the parts of a room to leave out: {}", ROOM_PARTS.join(", ")))
            })
        }
        "lights" => {
            optional("radius", &|v| number(v, "radius", 0.005, 2.0))?;
            optional("brightness", &|v| number(v, "brightness", 0.0, 50.0))?;
            optional("beam", &|v| number(v, "beam", 5.0, 170.0))?;
            optional("turn", &|v| number(v, "turn", -360.0, 360.0))?;
            optional("tilt", &|v| number(v, "tilt", -90.0, 90.0))?;
            optional("elementId", &|v| v.as_str().filter(|s| Uuid::parse_str(s).is_ok()).map(|_| ()).ok_or("elementId must be an element's UUID".into()))
        }
        _ => {
            vector(&item["target"], "target", -1000.0, 1000.0)?;
            optional("fieldOfView", &|v| number(v, "fieldOfView", 10.0, 120.0))?;
            if item["position"] == item["target"] {
                return Err("target must differ from position".into());
            }
            Ok(())
        }
    }
}

/// What an item gets when an edit adds it without saying.
fn defaults(list: &str, item: &Map<String, Value>) -> Value {
    match list {
        "objects" => {
            let kind = item.get("kind").and_then(Value::as_str).unwrap_or("box");
            let made = furniture::of(kind).map(|f| (f.name, f.size, f.color));
            let (name, size, color) = made.unwrap_or(match kind {
                "room" => ("Room", [4.0, 2.5, 4.0], "#D9D2C5"),
                "wall" => ("Wall", [4.0, 2.5, 0.12], "#D9D2C5"),
                "floor" => ("Floor", [4.0, 0.12, 4.0], "#8A6B4A"),
                "ceiling" => ("Ceiling", [4.0, 0.12, 4.0], "#E8E6E0"),
                "ground" => ("Ground", [40.0, 0.2, 40.0], "#4C5F3A"),
                "opening" => ("Doorway", [0.9, 2.05, 0.5], "#D9D2C5"),
                "cylinder" => ("Cylinder", [0.5, 1.0, 0.5], "#A8A29A"),
                "sphere" => ("Ball", [0.5, 0.5, 0.5], "#A8A29A"),
                "roof" => ("Roof", [5.0, 1.3, 5.0], "#4A4442"),
                "tree" => ("Tree", [2.4, 3.6, 2.4], "#3E5A34"),
                "panel" => ("2D Prop", [1.0, 1.0, builder::PANEL], "#A8A29A"),
                _ => ("Box", [1.0, 1.0, 1.0], "#A8A29A"),
            });
            json!({"kind": kind, "name": name, "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "size": size, "color": color})
        }
        "lights" => json!({"name": "Light", "position": [0.0, 2.2, 0.0], "radius": 0.05, "brightness": 1.0}),
        _ => json!({"name": "View", "position": [0.0, 1.6, 5.0], "target": [0.0, 1.2, 0.0], "fieldOfView": 50.0}),
    }
}

/// One edit of a copy of the library. Returns the result, or no library when nothing changed.
pub(crate) fn edit(core: &AppCore, library: &Library, command: &str, args: &Value) -> Result<(Value, Option<Library>), String> {
    if library.read_only {
        return Err(library.problem.clone().unwrap_or("These 3D scenes can't be changed".into()));
    }
    let mut next = Library { document: library.document.clone(), problem: None, read_only: false };
    if command == "preview3d_import" {
        let result = import_room(core, &mut next, args)?;
        return Ok((result, Some(next)));
    }
    if command == "preview3d_create" {
        if next.scenes().len() >= MAX_SCENES {
            return Err(format!("A show can have {MAX_SCENES} 3D scenes"));
        }
        let starter = args["starter"].as_str().unwrap_or("two_rooms");
        let mut scene = starters::scene(starter).ok_or(format!("starter must be one of {}", starters::NAMES.join(", ")))?;
        let base = if args.get("name").is_some() { text(args, "name")? } else { scene["name"].as_str().unwrap_or("3D Scene").to_string() };
        let name = if args.get("name").is_some() { base } else { next.free_name(&base) };
        let id = Uuid::new_v4().to_string();
        scene["id"] = json!(id);
        scene["name"] = json!(name);
        if let Some(units) = args.get("units") {
            scene["units"] = units.clone();
        }
        next.scenes_mut().push(scene);
        return Ok((json!({"sceneId": id, "name": name}), Some(next)));
    }

    let id = text(args, "sceneId")?;
    let index = next.scenes().iter().position(|s| s["id"] == id.as_str()).ok_or("3D scene not found; preview3d_list gives the ids")?;
    if command == "preview3d_delete" {
        if args["confirm"] != true {
            return Err("Explicit confirm:true is required".into());
        }
        next.scenes_mut().remove(index);
        return Ok((json!({"sceneId": id}), Some(next)));
    }
    let scene = &mut next.scenes_mut()[index];
    let mut result = json!({"sceneId": id});
    if command == "preview3d_settings" {
        if args.get("name").is_some() {
            scene["name"] = json!(text(args, "name")?);
        }
        for key in ["units", "ambient", "sky"] {
            if let Some(value) = args.get(key) {
                scene[key] = value.clone();
            }
        }
    } else if command == "preview3d_edit" {
        edit_items(core, scene, args, &mut result)?;
    } else {
        let done = match command {
            "preview3d_add" if args["piece"] == builder::PROP => builder::add_props(scene, args, &props::Props { core }.named(args)?)?,
            "preview3d_add" => builder::add(scene, args)?,
            _ if args["action"] == "link" => builder::link(core, scene, args)?,
            _ => builder::arrange(scene, args)?,
        };
        result["ids"] = done["ids"].clone();
    }
    if next.scenes()[index] == library.scenes()[index] {
        return Ok((result, None));
    }
    Ok((result, Some(next)))
}

fn import_path(args: &Value) -> Result<PathBuf, String> {
    let path = PathBuf::from(args["path"].as_str().unwrap_or(""));
    if path.is_absolute() { Ok(path) } else { Err("path must be absolute".into()) }
}

fn read_room(path: &std::path::Path) -> Result<import::Imported, String> {
    let name = path.file_stem().map(|n| n.to_string_lossy().trim().chars().take(100).collect::<String>()).filter(|n| !n.is_empty()).unwrap_or("Scanned Room".into());
    import::import(&usd::read(path)?, &name).map_err(|why| format!("Couldn't import {name}: {why}"))
}

/// Puts a scanned room in a scene, beside what's there, or in a new one of its own.
fn import_room(core: &AppCore, next: &mut Library, args: &Value) -> Result<Value, String> {
    let path = import_path(args)?;
    let ready = core.studio_display.scene3d.prepared.lock().take().filter(|p| p.0 == path);
    let import::Imported { mut objects, mesh, notes, inside } = ready.map_or_else(|| read_room(&path), |p| Ok(p.1))?;
    let index = match args.get("sceneId") {
        Some(id) => next.scenes().iter().position(|s| s["id"] == *id).ok_or("3D scene not found; preview3d_list gives the ids")?,
        None => {
            if next.scenes().len() >= MAX_SCENES {
                return Err(format!("A show can have {MAX_SCENES} 3D scenes"));
            }
            let mut scene = starters::scene("empty").ok_or("no empty scene to start from")?;
            let stem = path.file_stem().map_or("Scanned Room".into(), |n| n.to_string_lossy().chars().take(100).collect::<String>());
            let [eye, target] = inside.map(|p| p.map(|v| (f64::from(v) * 100.0).round() / 100.0));
            scene["id"] = json!(Uuid::new_v4().to_string());
            scene["name"] = json!(next.free_name(&stem));
            scene["cameras"] = json!([{"id": Uuid::new_v4().to_string(), "name": "Inside", "position": eye, "target": target, "fieldOfView": 72.0}]);
            next.scenes_mut().push(scene);
            next.scenes().len() - 1
        }
    };
    if let Some(mesh) = &mesh {
        let saved = models::save(core, mesh)?;
        for item in objects.iter_mut().filter(|o| o["kind"] == "model") {
            item["model"]["file"] = json!(saved.name());
        }
    }
    let count = |kinds: &[&str]| objects.iter().filter(|o| o["kind"].as_str().is_some_and(|k| kinds.contains(&k))).count();
    let mut result = json!({
        "kind": if mesh.is_some() { "scan" } else { "room" }, "walls": count(&["wall"]) + 4 * count(&["room"]), "openings": count(&["opening"]),
        "furniture": objects.len() - count(&["room", "wall", "floor", "opening", "model"]), "notes": notes,
    });
    if let Some(mesh) = &mesh {
        result["triangles"] = json!(mesh.triangles().len());
    }
    let scene = &mut next.scenes_mut()[index];
    let ids = builder::add_room(scene, objects)?;
    result["sceneId"] = scene["id"].clone();
    result["name"] = scene["name"].clone();
    result["ids"] = ids["ids"].clone();
    Ok(result)
}

fn edit_items(core: &AppCore, scene: &mut Value, args: &Value, result: &mut Value) -> Result<(), String> {
    let remove: Vec<&str> = args["remove"].as_array().map_or(Vec::new(), |a| a.iter().filter_map(Value::as_str).collect());
    let mut missing: Vec<&str> = remove.clone();
    for (list, one) in LISTS {
        if !scene[list].is_array() {
            scene[list] = json!([]);
        }
        let items = scene[list].as_array_mut().unwrap();
        items.retain(|item| {
            let gone = item["id"].as_str().is_some_and(|id| remove.contains(&id));
            if gone {
                missing.retain(|id| item["id"] != *id);
            }
            !gone
        });
        let mut ids = Vec::new();
        for (n, change) in args[list].as_array().map_or(&[][..], Vec::as_slice).iter().enumerate() {
            let fields = change.as_object().ok_or(format!("{list}[{n}] must be an object"))?;
            let at = match fields.get("id") {
                Some(id) => items.iter().position(|i| i["id"] == *id).ok_or(format!("{list}[{n}]: no {one} {id} in this scene; leave id out to add one"))?,
                None => {
                    if items.len() >= MAX_ITEMS {
                        return Err(format!("A 3D scene can have {MAX_ITEMS} {list}"));
                    }
                    let mut item = defaults(list, fields);
                    item["id"] = json!(Uuid::new_v4().to_string());
                    items.push(item);
                    items.len() - 1
                }
            };
            for (key, value) in fields {
                if key == "prop" && list == "objects" {
                    let [prop] = &props::Props { core }.named(value).map_err(|e| format!("{list}[{n}]: {e}"))?[..] else {
                        return Err(format!("{list}[{n}]: prop needs a propId"));
                    };
                    builder::show_prop(&mut items[at], prop, fields);
                    continue;
                }
                // An empty link unlinks, and no beam shines all round.
                if key == "elementId" && (value.is_null() || value == "") || key == "beam" && value.as_f64() == Some(0.0) {
                    items[at].as_object_mut().unwrap().remove(key);
                } else {
                    items[at][key] = value.clone();
                }
            }
            check_item(list, &items[at]).map_err(|e| format!("{list}[{n}]: {e}"))?;
            if let Some(element) = fields.get("elementId").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let element = Uuid::parse_str(element).map_err(|e| e.to_string())?;
                if core.system.read().tree.find(&element).is_none() {
                    return Err(format!("{list}[{n}]: no element {element} in this display"));
                }
            }
            ids.push(items[at]["id"].clone());
        }
        if !ids.is_empty() {
            result[list] = json!(ids);
        }
    }
    if let Some(id) = missing.first() {
        return Err(format!("remove: nothing in this scene has the id {id}"));
    }
    Ok(())
}

// ----- reading

pub fn is_query(name: &str) -> bool {
    matches!(name, "preview3d_list" | "preview3d_get" | "preview3d_frame" | "preview3d_video")
}

/// The tools that change no scene.
pub fn query(core: &AppCore, name: &str, args: &Value) -> Result<Value, String> {
    let tool = query_tools().into_iter().find(|t| t["name"] == name).ok_or("Unknown tool")?;
    crate::studio_schema::arguments(&tool["inputSchema"], args)?;
    let result = match name {
        "preview3d_list" => Ok(list(core)),
        "preview3d_get" => describe(core, args["sceneId"].as_str().unwrap_or("")),
        "preview3d_video" => video::execute(core, args),
        _ => frame::execute(core, args),
    }?;
    // Closed since: the picture still stands.
    let Some(shared) = args["sequenceId"].as_str().and_then(|id| id.parse().ok()).and_then(|id| crate::studio_sequence::find(core, id).ok()) else {
        return Ok(result);
    };
    let session = shared.lock();
    Ok(crate::studio_sequence::video_failures::warn(&session, result))
}

pub fn list(core: &AppCore) -> Value {
    let library = core.studio_display.scene3d.library(core);
    let count = |s: &Value, key: &str| s[key].as_array().map_or(0, Vec::len);
    let items: Vec<Value> = library
        .scenes()
        .iter()
        .map(|s| {
            let linked = s["lights"].as_array().map_or(0, |l| l.iter().filter(|l| l["elementId"].is_string()).count());
            json!({"id": s["id"], "name": s["name"], "objects": count(s, "objects"), "lights": count(s, "lights"), "linkedLights": linked, "cameras": count(s, "cameras")})
        })
        .collect();
    json!({"items": items, "problem": library.problem, "readOnly": library.read_only})
}

/// A whole scene as stored, each linked light with its element's name, and anything in it that needs attention.
pub fn describe(core: &AppCore, id: &str) -> Result<Value, String> {
    let library = core.studio_display.scene3d.library(core);
    let mut scene = library.scene(id).cloned().ok_or("3D scene not found; preview3d_list gives the ids")?;
    let props = props::Props { core };
    let compiled = geometry::Compiled::with(&scene, Some(&props));
    let mut problems = compiled.problems;
    for panel in scene["objects"].as_array_mut().into_iter().flatten().filter(|o| o["kind"] == "panel") {
        let Some(prop) = props.of(&panel["prop"]) else { continue };
        let preview = panel["prop"]["previewId"].as_str().and_then(|p| Uuid::parse_str(p).ok()).and_then(|p| props.sheet(p));
        panel["shows"] = json!({"propId": prop.id, "title": prop.title, "kind": prop.sign["kind"], "preview": preview.map(|p| p.title.clone()), "lights": prop.dots.len()});
    }
    let system = core.system.read();
    if let Some(lights) = scene["lights"].as_array_mut() {
        for light in lights {
            let Some(element) = light["elementId"].as_str().and_then(|e| Uuid::parse_str(e).ok()) else { continue };
            match system.tree.find(&element) {
                Some(node) => light["elementName"] = json!(system.tree.node(node).name),
                None => problems.push(json!({"id": light["id"], "problem": "The element this light was linked to is gone, so it stays off. Link it again."})),
            }
        }
    }
    scene["problems"] = json!(problems);
    scene["readOnly"] = json!(library.read_only);
    Ok(scene)
}

/// Elements and groups to link a light to, for the 3D window's picker: those whose name has every word of `search`, in display
/// order, `{items: [{id, name, parent, lights}], total}`. Agents have `display_elements`.
pub fn elements(core: &AppCore, search: &str, limit: usize) -> Value {
    let words: Vec<String> = search.to_lowercase().split_whitespace().map(str::to_string).collect();
    let system = core.system.read();
    let tree = &system.tree;
    let mut total = 0;
    let mut items = Vec::new();
    for (node, element) in tree.all_nodes() {
        let name = element.name.to_lowercase();
        if !words.iter().all(|w| name.contains(w.as_str())) {
            continue;
        }
        total += 1;
        if items.len() < limit {
            let parent = tree.all_parents(node).first().map(|p| tree.node(*p).name.clone());
            items.push(json!({"id": element.id.to_string(), "name": element.name, "parent": parent, "lights": tree.element_count(node)}));
        }
    }
    json!({"items": items, "total": total})
}

/// The shared history as the 3D window's Edit menu has it: only its newest step, and only when that step is a 3D one, so the
/// window never takes back a change it doesn't show. `{undo, redo}`, null where there's nothing.
pub fn history(core: &AppCore) -> Value {
    let all = core.studio_display.history();
    let top = |list: &str, ours: &str| if all[ours] == true { all[list][0].clone() } else { Value::Null };
    json!({"undo": top("undo", "undoScene3d"), "redo": top("redo", "redoScene3d")})
}

/// Undoes or redoes that step. An error when the newest one isn't the 3D window's.
pub fn step(core: &AppCore, redo: bool) -> Result<Value, String> {
    let (key, command) = if redo { ("redo", "display_redo") } else { ("undo", "display_undo") };
    if history(core)[key].is_null() {
        return Err(format!("The newest change to {key} isn't a 3D scene's. {} it from the show window.", if redo { "Redo" } else { "Undo" }));
    }
    core.studio_display.execute(core, command, &json!({}), false)
}

fn point(description: &str) -> Value {
    json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3,"description":description})
}

pub fn tools() -> Vec<Value> {
    let string = json!({"type":"string","minLength":1,"maxLength":256});
    let color = json!({"type":"string","pattern":"^#[0-9a-fA-F]{6}$"});
    let object = json!({"type":"object","additionalProperties":false,"properties":{
        "id":string,"name":string,"group":string,"kind":{"type":"string","enum":OBJECT_KINDS},
        "position":point("middle of the base; the walking surface for floor and ground"),"rotation":point("degrees about x, y and z; y turns it on the spot"),"size":point("width (x), height (y), depth (z); a room's inside"),
        "color":color,"floorColor":color,"ceilingColor":color,"without":{"type":"array","items":{"type":"string","enum":ROOM_PARTS},"maxItems":6},
        "prop":{"type":"object","additionalProperties":false,"required":["previewId","propId"],"properties":{"previewId":string,"propId":{"type":"integer","minimum":0}},"description":"panel only: the 2D preview's prop it shows (ids from preview_props)"},
        "brightness":{"type":"number","minimum":0,"maximum":50,"description":"panel only: how strongly its lights shine on what's around it; 1 is the default, and a prop with many lights can wash out the walls of a room at that: about 0.3 suits a tree"}}});
    let light = json!({"type":"object","additionalProperties":false,"properties":{
        "id":string,"name":string,"group":string,"position":point("middle of the bulb"),"radius":{"type":"number","minimum":0.005,"maximum":2},
        "brightness":{"type":"number","minimum":0,"maximum":50,"description":"1 is about an ordinary room bulb; 0.05 a string light"},"elementId":{"type":"string","maxLength":64,"description":"element or group whose live colour it shows; empty unlinks"},
        "beam":{"type":"number","minimum":0,"maximum":170,"description":"a spotlight's whole width in degrees, from 5; 0 or none shines all round"},"turn":{"type":"number","minimum":-360,"maximum":360,"description":"which way a beam points, as an object turns: 0 the front (+z), 90 the right"},"tilt":{"type":"number","minimum":-90,"maximum":90,"description":"a beam's tilt: -90 straight down (default), 0 level, 90 straight up"}}});
    let camera = json!({"type":"object","additionalProperties":false,"properties":{
        "id":string,"name":string,"position":point("where the viewer's eye is"),"target":point("what they look at"),"fieldOfView":{"type":"number","minimum":10,"maximum":120}}});
    vec![
        ("preview3d_create","Add a scene to the 3D preview, a second way of watching the show in which lights shine on walls, floors and yards; the 2D previews stay as they are. starter: two_rooms (default; four kitchen ceiling bulbs, a living room lamp, an archway between), one_room, house (outside at night, with a yard) or empty. Its lights aren't linked: link them to elements with preview3d_edit. Scenes are kept in a file of Studio's own, which regular Vixen ignores. Metres, y up.",json!({"name":string,"starter":{"type":"string","enum":starters::NAMES},"units":{"type":"string","enum":["feet","metres"]}}),vec![],false),
        ("preview3d_settings","Change a 3D scene: its name, units (what the window shows lengths in; tools always use metres), ambient (the light there is with every bulb off, 0 dark to 1 bright) or sky (none or night).",json!({"sceneId":string,"name":string,"units":{"type":"string","enum":["feet","metres"]},"ambient":{"type":"number","minimum":0,"maximum":1},"sky":{"type":"string","enum":["none","night"]}}),vec!["sceneId"],false),
        ("preview3d_edit","Add, change and remove a 3D scene's objects, lights and saved cameras in one undo step. An item with an id changes only the fields given; one without is added, with sensible defaults. Objects: room (walls, floor and ceiling in one; without leaves parts out: left is -x, back is -z), wall, floor, ceiling, ground, box, cylinder, sphere, roof (a gable, its ridge along x), tree, furniture (couch, armchair, chair, table, round_table, bed, shelves, cabinet, tv; its front is +z), model (a scanned room, only from preview3d_import), and opening (a doorway, window or archway), which cuts through every room, wall, floor or ceiling it overlaps and lets light through; panel, a prop of a 2D preview as a flat picture made of its live lights (its middle is its position, rotation x -90 lays it on the floor), which follows later changes to the prop's shape, lights and links; nothing ties a scene to rooms or a house. A light with an elementId shows that element's live colour (a group's average), in every sequence, with no patching. A light with a beam is a spotlight; preview3d_arrange's aim points it at a place. A bigger radius softens the shadows it casts. Lengths in metres, position the middle of an object's base. Items with the same group are picked and moved together in the window. Everything is checked first; one bad item changes nothing. preview3d_add and preview3d_arrange place, snap and line things up for you.",json!({"sceneId":string,"objects":{"type":"array","items":object,"maxItems":1000},"lights":{"type":"array","items":light,"maxItems":1000},"cameras":{"type":"array","items":camera,"maxItems":100},"remove":{"type":"array","items":string,"maxItems":1000,"description":"ids of any objects, lights or cameras"}}),vec!["sceneId"],false),
        ("preview3d_import","Import a room scanned with an iPhone or iPad (LiDAR) from a USDZ file, into a new 3D scene or, with sceneId, beside what's in that one, in one undo step. path is an absolute path to a .usdz (or .usd, .usda, .usdc) anywhere on disk; it's only read, once, and not needed afterwards. A RoomPlan export becomes ordinary items to edit: a room when four walls shut in a rectangle, else walls and floors, with openings for its doors and windows, and furniture. Any other scan becomes one model item: its triangles, painted from its pictures, lit by the scene's lights and casting shadows; it moves, turns and resizes as a whole. Everything is squared to the plan with its floor at 0. The result gives kind (room or scan), the ids, how many walls, openings, furniture or triangles, and notes on anything that was changed or left out. Lights aren't part of a scan: add them and link them after.",json!({"path":{"type":"string","minLength":1,"maxLength":1024,"examples":["/Users/me/Downloads/Living Room.usdz"]},"sceneId":string}),vec!["path"],false),
        ("preview3d_delete","Delete a 3D scene. Undo brings it back. Requires explicit confirmation.",json!({"sceneId":string,"confirm":{"type":"boolean"}}),vec!["sceneId","confirm"],true),
    ]
    .into_iter()
    .chain(builder::tools(&string, point))
    .map(|(name, description, mut properties, required, destructive)| {
        properties["expectedRevision"] = json!({"type":"integer","minimum":0});
        json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":destructive,"openWorldHint":false}})
    })
    .collect()
}

pub fn query_tools() -> Vec<Value> {
    let string = json!({"type":"string","minLength":1,"maxLength":256});
    let file = json!({"type":"string","minLength":1,"maxLength":1024});
    let time = json!({"type":"number","minimum":0,"maximum":3600000});
    vec![
        ("preview3d_list","List the 3D preview's scenes: id, name, and how many objects, lights, linked lights and saved cameras each has. problem says why the scenes file couldn't be used, when it couldn't; the show is unaffected.",json!({}),vec![],true),
        ("preview3d_get","Read a whole 3D scene: objects, lights (with elementName when linked), cameras, units, ambient and sky, plus problems, such as an opening that touches no wall or a light whose element is gone. A panel's shows is the 2D prop it shows now, with its propId. Metres and degrees, y up.",json!({"sceneId":string}),vec!["sceneId"],true),
        ("preview3d_frame","Render a 3D scene to a PNG, with the renderer the 3D window uses. With sequenceId and timeMs the linked lights show that moment of the sequence; without, lights says whether every light is on in warm white (on, default) or off. cameraId picks a saved camera; otherwise position and target, or a view of the whole scene. The result gives how many lights are lit, of the scene's own (lights, lit) and of its 2D props' (propLights, propLightsLit), and the picture's average brightnessPct. The lighting is an approximation, not a photometric calculation; if a 2D prop's panel washes out the walls, lower the panel's brightness with preview3d_edit (about 0.3 suits a tree). file is a filename under profile Export, or an absolute path to a new file in an existing folder outside the profile. Requires confirm.",json!({"sceneId":string,"sequenceId":string,"timeMs":{"type":"number","minimum":0},"lights":{"type":"string","enum":["on","off"]},"cameraId":string,"position":point("metres"),"target":point("metres"),"width":{"type":"integer","minimum":64,"maximum":4096},"height":{"type":"integer","minimum":64,"maximum":4096},"file":file,"confirm":{"type":"boolean"}}),vec!["sceneId","file","confirm"],false),
        ("preview3d_video","Render a sequence span through a 3D scene as one video, with the sequence audio for that span as AAC: what preview_video is for a 2D preview, including what room lights do to the walls and ceiling. One call replaces a preview3d_frame per frame plus ffmpeg. cameraId, or position and target, as for preview3d_frame. beside puts a second view at the right of the picture, its width px wide (default a third): another view of the scene (cameraId, or position and target), or a 2D preview (previewId, framed on the lights of element id fit with padding preview units around them), for a prop that is small from across the room. Defaults: whole sequence, 25 fps, audio on, 1280x720 (width and height include beside; odd sizes grow by a pixel), H.264 High at quality high in .mp4 or .mov (standard, high or max; or bitrateKbps). codec prores writes a ProRes 4444 .mov master. Up to 15 minutes. The result gives the most lights lit in one frame (maxLit, and maxPropLightsLit of 2D props' lights) and the main view's brightnessPct, mean and max. The lighting is an approximation; if a 2D prop's panel washes out the walls, lower the panel's brightness with preview3d_edit (about 0.3 suits a tree). file is a filename under profile Export, or an absolute path to a new file in an existing folder outside the profile. Requires confirm.",json!({"sceneId":string,"sequenceId":string,"cameraId":string,"position":point("metres"),"target":point("metres"),"startMs":time,"endMs":time,"fps":{"type":"integer","minimum":1,"maximum":60},"withAudio":{"type":"boolean"},"width":{"type":"integer","minimum":128,"maximum":4096},"height":{"type":"integer","minimum":64,"maximum":4096},"beside":{"type":"object","properties":{"cameraId":string,"position":point("metres"),"target":point("metres"),"previewId":string,"fit":string,"padding":{"type":"number","minimum":0,"maximum":2000},"width":{"type":"integer","minimum":64,"maximum":4032}},"additionalProperties":false},"codec":{"type":"string","enum":["h264","prores"]},"quality":{"type":"string","enum":["standard","high","max"]},"bitrateKbps":{"type":"integer","minimum":500,"maximum":200000},"file":file,"confirm":{"type":"boolean"}}),vec!["sceneId","sequenceId","file","confirm"],false),
    ]
    .into_iter()
    .map(|(name, description, properties, required, read_only)| {
        json!({"name":name,"description":crate::studio_sequence::video_failures::described(name,description.into()),"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":read_only,"destructiveHint":!read_only,"openWorldHint":false}})
    })
    .collect()
}

#[cfg(test)]
#[path = "studio_scene3d_tests.rs"]
mod tests;
