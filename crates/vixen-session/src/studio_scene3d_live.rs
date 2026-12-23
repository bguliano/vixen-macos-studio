//! Open 3D views: element colours from each engine frame, through the same conversion as the 2D preview, and the camera.
use super::{builder, geometry::Compiled, props::Props};
use crate::app::AppCore;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use uuid::Uuid;
use vixen_core::{CombinedState, ElementTree};
use vixen_engine::schedule::ElementMap;
use vixen_render::scene3d::{add, encoded_rgb, length, linear_rgb, normalize, scale, sub, Camera, Layout, Live3d, Model, Renderer3d, Vec3};

/// Elements one light can average. A group past this uses its first ones.
const MAX_SOURCES: usize = 4096;
/// The most lines the plan draws of one room scan.
const MOST_LINES: usize = 4000;

/// What a scene's lights show, resolved once so a frame only looks up states.
#[derive(Default)]
pub struct Sources {
    /// An element's place in the frame's states, and its colours when it can only show some.
    parts: Vec<(usize, Option<Vec<[u8; 3]>>)>,
    lights: Vec<Range<usize>>,
    /// Panels' lights: an element's place in the states, the one colour it shows when it's only one, and the glow it's part of.
    dots: Vec<(usize, Option<[u8; 3]>, Option<u32>)>,
    /// How many dots each glow is of.
    glows: Vec<u32>,
}

/// Each level of an sRGB colour as light.
static LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| std::array::from_fn(|i| linear_rgb([i as u8; 3])[0]));

impl Sources {
    /// What everything in a scene shows.
    pub fn of(compiled: &Compiled, tree: &ElementTree, elements: &ElementMap) -> Sources {
        let mut sources = Sources::new(&compiled.links, tree, elements);
        sources.glows = vec![0; compiled.layout.lights.len() - compiled.links.len()];
        let mut found: HashMap<Uuid, (usize, Vec<[u8; 3]>)> = HashMap::new();
        for (node, slot, glow) in &compiled.dots {
            let (state, colors) = match node {
                None => (usize::MAX, &Vec::new()),
                Some(id) => {
                    let entry = found.entry(*id).or_insert_with(|| {
                        let node = tree.find(id);
                        let state = node.and_then(|n| tree.node(n).element_id).and_then(|e| elements.index_of(&e)).map_or(usize::MAX, |s| s as usize);
                        (state, node.map_or(Vec::new(), |n| tree.valid_colors(n, false).iter().map(|c| [c.r, c.g, c.b]).collect()))
                    });
                    (entry.0, &entry.1)
                }
            };
            let glow = glow.map(|g| g - compiled.links.len() as u32);
            if let Some(glow) = glow {
                sources.glows[glow as usize] += 1;
            }
            sources.dots.push((state, slot.map(|s| colors.get(usize::from(s)).copied().unwrap_or([0; 3])), glow));
        }
        sources
    }

    /// Where the scene's lights, its glows and its dots end in a frame's colours.
    fn ends(&self) -> [usize; 3] {
        let lights = self.lights.len();
        [lights, lights + self.glows.len(), lights + self.glows.len() + self.dots.len()]
    }

    pub fn new(links: &[Option<Uuid>], tree: &ElementTree, elements: &ElementMap) -> Sources {
        let mut sources = Sources::default();
        for link in links {
            let first = sources.parts.len();
            if let Some(node) = link.and_then(|id| tree.find(&id)) {
                let leaves = if tree.node(node).element_id.is_some() { vec![node] } else { tree.leaves(node) };
                for leaf in leaves.into_iter().take(MAX_SOURCES) {
                    if let Some(state) = tree.node(leaf).element_id.and_then(|e| elements.index_of(&e)) {
                        let colors = tree.is_discrete(leaf).then(|| tree.valid_colors(leaf, false).iter().map(|c| [c.r, c.g, c.b]).collect());
                        sources.parts.push((state as usize, colors));
                    }
                }
            }
            sources.lights.push(first..sources.parts.len());
        }
        sources
    }

    /// Each light's colour, in the 2D preview's format. One full-colour element passes through exactly.
    pub fn colors(&self, states: &[CombinedState], out: &mut Vec<u32>) {
        out.clear();
        out.extend(self.lights.iter().map(|range| match &self.parts[range.clone()] {
            [] => 0,
            [(state, None)] => states.get(*state).map_or(0, |s| crate::preview::light_color(s, None)),
            parts => {
                let mut sum = [0.0f32; 3];
                let mut mix = |state: &CombinedState, discrete| {
                    let [r, g, b, a] = crate::preview::light_color(state, discrete).to_le_bytes().map(f32::from);
                    for (held, c) in sum.iter_mut().zip([r, g, b]) {
                        *held += c * a / 255.0;
                    }
                };
                for (state, colors) in parts {
                    let Some(state) = states.get(*state) else { continue };
                    match colors {
                        None => mix(state, None),
                        // Bulbs of several fixed colours side by side: what's lit adds up.
                        Some(colors) => colors.iter().for_each(|c| mix(state, Some(*c))),
                    }
                }
                let [r, g, b] = sum.map(|c| (c / parts.len() as f32).round().min(255.0) as u8);
                if [r, g, b] == [0; 3] { 0 } else { vixen_render::rgba(r, g, b, 255) }
            }
        }));
        if self.dots.is_empty() {
            return;
        }
        // Dots as the 2D preview has them, and each glow the light its dots give off between them.
        let first = out.len();
        out.resize(first + self.glows.len(), 0);
        let mut light = vec![[0.0f32; 3]; self.glows.len()];
        for (state, discrete, glow) in &self.dots {
            let color = states.get(*state).map_or(0, |s| crate::preview::light_color(s, *discrete));
            out.push(color);
            if let Some(glow) = glow.filter(|_| color != 0) {
                let [r, g, b, a] = color.to_le_bytes();
                for (held, c) in light[glow as usize].iter_mut().zip([r, g, b]) {
                    *held += LINEAR[usize::from((u16::from(c) * u16::from(a) + 127) / 255)];
                }
            }
        }
        for ((out, light), count) in out[first..].iter_mut().zip(light).zip(&self.glows) {
            let [r, g, b] = encoded_rgb(light.map(|c| c / (*count).max(1) as f32));
            *out = if [r, g, b] == [0; 3] { 0 } else { vixen_render::rgba(r, g, b, 255) };
        }
    }
}

struct Target {
    id: u64,
    renderer: Arc<Live3d>,
    sources: Sources,
    colors: Vec<u32>,
    next: Vec<u32>,
    /// Every light on, whatever the show is doing, to see where they shine while building.
    all_on: bool,
}

/// The open 3D views, fed beside the 2D previews. With none open a frame costs one atomic read.
#[derive(Default)]
pub struct Hub {
    open: AtomicBool,
    next_id: AtomicU64,
    targets: Mutex<Vec<Target>>,
}

impl Hub {
    /// Called for every engine frame. Only hands colours over; drawing is the view's own thread's.
    pub fn frame(&self, states: &[CombinedState], any_state: bool) {
        if !self.open.load(Ordering::Acquire) {
            return;
        }
        for target in self.targets.lock().iter_mut().filter(|t| !t.all_on) {
            target.sources.colors(if any_state { states } else { &[] }, &mut target.next);
            if target.next != target.colors {
                std::mem::swap(&mut target.next, &mut target.colors);
                target.renderer.publish_colors(&target.colors);
            }
        }
    }

    fn add(&self, renderer: Arc<Live3d>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut targets = self.targets.lock();
        targets.push(Target { id, renderer, sources: Sources::default(), colors: Vec::new(), next: Vec::new(), all_on: false });
        self.open.store(true, Ordering::Release);
        id
    }

    fn set_sources(&self, id: u64, sources: Sources) {
        if let Some(target) = self.targets.lock().iter_mut().find(|t| t.id == id) {
            // Lights that carry on keep showing what they did until the next frame, each sort in its own place.
            let (old, new) = (target.sources.ends(), sources.ends());
            let mut colors = vec![0; new[2]];
            let mut from = (0, 0);
            for (was, now) in old.into_iter().zip(new) {
                let kept = (was - from.0).min(now - from.1);
                colors[from.1..from.1 + kept].copy_from_slice(&target.colors[from.0..from.0 + kept]);
                from = (was, now);
            }
            target.colors = colors;
            target.sources = sources;
            if target.all_on {
                target.colors.fill(super::frame::WARM);
            }
            target.renderer.publish_colors(&target.colors);
        }
    }

    /// Off, they're dark until the show's next frame.
    fn set_all_on(&self, id: u64, on: bool) {
        if let Some(target) = self.targets.lock().iter_mut().find(|t| t.id == id && t.all_on != on) {
            target.all_on = on;
            target.colors.fill(if on { super::frame::WARM } else { 0 });
            target.renderer.publish_colors(&target.colors);
        }
    }

    fn remove(&self, id: u64) {
        let mut targets = self.targets.lock();
        targets.retain(|t| t.id != id);
        self.open.store(!targets.is_empty(), Ordering::Release);
    }
}

/// Turning about a point, as the canvas moves the camera.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Orbit {
    pub target: Vec3,
    pub distance: f32,
    /// Radians. Yaw 0 looks from +z; pitch is up from level.
    pub yaw: f32,
    pub pitch: f32,
    pub field_of_view: f32,
}

const STEEPEST: f32 = 1.5;

impl Orbit {
    pub fn from_camera(camera: &Camera) -> Orbit {
        let back = sub(camera.eye, camera.target);
        let distance = length(back).max(0.05);
        let [x, y, z] = normalize(back);
        Orbit { target: camera.target, distance, yaw: x.atan2(z), pitch: y.clamp(-1.0, 1.0).asin().clamp(-STEEPEST, STEEPEST), field_of_view: camera.field_of_view }
    }

    pub fn camera(&self) -> Camera {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Camera { eye: add(self.target, scale([sy * cp, sp, cy * cp], self.distance)), target: self.target, field_of_view: self.field_of_view }
    }

    /// Points of pointer movement.
    pub fn turn(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.008;
        self.pitch = (self.pitch + dy * 0.008).clamp(-STEEPEST, STEEPEST);
    }

    /// Slides so what's at the target follows the pointer. `height` is the canvas's, in points.
    pub fn pan(&mut self, dx: f32, dy: f32, height: f32) {
        let camera = self.camera();
        let (_, right, up) = camera.basis();
        let unit = 2.0 * self.distance * (self.field_of_view.to_radians() / 2.0).tan() / height.max(1.0);
        self.target = add(self.target, add(scale(right, -dx * unit), scale(up, dy * unit))).map(|v| v.clamp(-2000.0, 2000.0));
    }

    /// Above 1 comes closer.
    pub fn zoom(&mut self, factor: f32) {
        if factor.is_finite() && factor > 0.0 {
            self.distance = (self.distance / factor).clamp(0.1, 500.0);
        }
    }
}

struct Showing {
    scene: Option<String>,
    orbit: Orbit,
    height: f32,
    /// The scene as a drag has it so far, shown instead of the stored one until it's let go.
    draft: Option<Value>,
}

/// What a view's renderer has.
#[derive(Default)]
struct Drawn {
    layout: Arc<Layout>,
    /// Whose each of its meshes is.
    models: Vec<String>,
    model: Arc<Model>,
    light: Light,
    /// Counts changes, so what was worked out for an older one is thrown away.
    turn: u64,
}

/// How far along the light on room models is, which can take a good part of a second. Till then they show what they had.
#[derive(Copy, Clone, Default, PartialEq)]
enum Light {
    #[default]
    Done,
    /// Being worked out.
    Coming,
    /// Left for when a drag ends.
    Waiting,
}

/// One open 3D view. Dropping it stops its renderer and takes it off the frame stream.
pub struct View {
    core: Arc<AppCore>,
    renderer: Arc<Live3d>,
    drawn: Arc<Mutex<Drawn>>,
    target: u64,
    showing: Mutex<Showing>,
}

impl View {
    pub fn open(core: Arc<AppCore>, renderer: Live3d) -> Arc<View> {
        let renderer = Arc::new(renderer);
        let target = core.playback.previews().studio_scene3d.add(renderer.clone());
        let orbit = Orbit::from_camera(&Camera::default());
        let view = Arc::new(View { renderer, drawn: Default::default(), target, showing: Mutex::new(Showing { scene: None, orbit, height: 600.0, draft: None }), core });
        view.core.studio_display.scene3d.add_view(&view);
        view
    }

    /// On a window's `CAMetalLayer`. `readable` keeps each frame for [`Live3d::read_pixels`], for UI test scripts.
    ///
    /// # Safety
    /// `layer` is a live `CAMetalLayer`, or null.
    pub unsafe fn on_layer(core: Arc<AppCore>, layer: *mut std::ffi::c_void, width_px: u32, height_px: u32, readable: bool) -> Result<Arc<View>, String> {
        // SAFETY: passed on from the caller.
        let renderer = unsafe { Renderer3d::for_layer(layer, width_px, height_px, readable) }.map_err(|e| e.to_string())?;
        Ok(View::open(core, Live3d::new(renderer).map_err(|e| e.to_string())?))
    }

    /// Shows a scene from its first saved camera, or all of it when it has none.
    pub fn show(&self, scene: &str) -> Result<(), String> {
        let library = self.core.studio_display.scene3d.library(&self.core);
        let compiled = Compiled::new(library.scene(scene).ok_or("That 3D scene no longer exists")?);
        let camera = compiled.cameras.first().map_or_else(|| compiled.overview(), |c| c.1);
        {
            let mut showing = self.showing.lock();
            showing.scene = Some(scene.to_string());
            showing.draft = None;
        }
        self.refresh(&self.core);
        self.look(&camera);
        Ok(())
    }

    /// Catches up with the scene, the display and the frame order. The camera stays where it is.
    pub(crate) fn refresh(&self, core: &AppCore) {
        let compiled = Compiled::with(&self.scene(core), Some(&Props { core }));
        let sources = Sources::of(&compiled, &core.system.read().tree, core.playback.elements());
        self.draw(compiled);
        core.playback.previews().studio_scene3d.set_sources(self.target, sources);
    }

    /// Hands the renderer a layout, unless it has it. The light on room models follows from a thread of its own.
    fn draw(&self, compiled: Compiled) {
        let dragging = self.showing.lock().draft.is_some();
        let mut drawn = self.drawn.lock();
        drawn.models = compiled.models;
        if *drawn.layout == compiled.layout {
            // The room light's slider may have been tried out since.
            self.renderer.set_ambient(compiled.layout.ambient);
            if drawn.light != Light::Waiting || dragging {
                return;
            }
        } else {
            drawn.turn += 1;
            drawn.layout = Arc::new(compiled.layout);
            let plain = drawn.layout.meshes.is_empty();
            drawn.model = Arc::new(if plain { Model::build(&drawn.layout) } else { Model::build_quickly(&drawn.layout, &drawn.model) });
            drawn.light = if plain { Light::Done } else { Light::Waiting };
            self.renderer.set_model(drawn.model.clone());
        }
        if drawn.light == Light::Waiting && !dragging {
            drawn.light = Light::Coming;
            let (layout, turn, shared, renderer) = (drawn.layout.clone(), drawn.turn, self.drawn.clone(), Arc::downgrade(&self.renderer));
            let work = move || {
                // SAFETY: only affects the calling thread.
                unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0) };
                let Some(model) = Model::build_unless(&layout, &|| shared.lock().turn != turn) else { return };
                let mut drawn = shared.lock();
                if let Some(renderer) = renderer.upgrade().filter(|_| drawn.turn == turn) {
                    drawn.model = Arc::new(model);
                    drawn.light = Light::Done;
                    renderer.set_model(drawn.model.clone());
                }
            };
            if std::thread::Builder::new().name("studio-3d-light".into()).spawn(work).is_err() {
                drawn.light = Light::Waiting;
            }
        }
    }

    /// Whether the light on room models is all there.
    pub fn settled(&self) -> bool {
        self.drawn.lock().light == Light::Done
    }

    /// The scene as it shows now, a drag included. Null when there's none.
    fn scene(&self, core: &AppCore) -> Value {
        let (id, draft) = {
            let showing = self.showing.lock();
            (showing.scene.clone(), showing.draft.clone())
        };
        draft.or_else(|| core.studio_display.scene3d.library(core).scene(&id?).cloned()).unwrap_or(Value::Null)
    }

    // ----- building

    /// The plan of what's showing (`builder::plan`), and each room scan's `section`: its walls and furniture as lines `[x, z, x, z]`.
    pub fn plan(&self) -> Value {
        let mut plan = builder::plan(&self.scene(&self.core));
        let drawn = self.drawn.lock();
        for item in plan["items"].as_array_mut().into_iter().flatten().filter(|i| i["kind"] == "model") {
            let Some(at) = drawn.models.iter().position(|id| item["id"] == id.as_str()) else { continue };
            let lines = drawn.layout.meshes[at].section(MOST_LINES);
            item["section"] = json!(lines.iter().map(|l| l.map(|v| (f64::from(v) * 100.0).round() / 100.0)).collect::<Vec<_>>());
        }
        plan
    }

    /// Shows the scene as one `preview3d_arrange` would leave it, without changing it. Always from the stored scene, so a drag
    /// passes the whole way it has gone. `{ids, guides, text}`.
    pub fn arranging(&self, args: &Value) -> Result<Value, String> {
        let id = self.showing.lock().scene.clone().ok_or("No 3D scene is showing")?;
        let library = self.core.studio_display.scene3d.library(&self.core);
        let mut scene = library.scene(&id).ok_or("That 3D scene no longer exists")?.clone();
        let result = builder::arrange(&mut scene, args)?;
        self.showing.lock().draft = Some(scene);
        self.refresh(&self.core);
        Ok(result)
    }

    /// Lets go of a drag. With `keep` the picture stays until the edit that makes it real, which is just about to come, and
    /// so never shows the old scene in between.
    pub fn arranged(&self, keep: bool) {
        self.showing.lock().draft = None;
        if !keep {
            self.refresh(&self.core);
        }
    }

    pub fn pick_plan(&self, x: f64, z: f64, slack: f64, under: Option<&str>) -> Value {
        builder::pick_plan(&self.scene(&self.core), [x, z], slack, under)
    }

    fn lens(&self, width: f32) -> Lens {
        let showing = self.showing.lock();
        Lens::new(&showing.orbit.camera(), width, showing.height)
    }

    /// What's at a point of the picture (`builder::pick_ray`), in points from the top left.
    pub fn pick(&self, x: f32, y: f32, width: f32) -> Value {
        let lens = self.lens(width);
        // A small bulb takes a click 9 points off.
        let (scene, ray) = (self.scene(&self.core), lens.ray(x, y));
        let drawn = self.drawn.lock();
        let model = |id: &str| {
            let at = drawn.models.iter().position(|m| m == id)?;
            Some(drawn.layout.meshes[at].seen(lens.eye.map(|v| v as f32), ray.map(|v| v as f32)).map(f64::from))
        };
        builder::pick_ray(&scene, lens.eye, ray, |t| t * lens.unit * 9.0, model)
    }

    /// The boxes round `ids` and their beams as lines in the picture, and the knob that raises them: `{lines: [[x, y, x, y]], knob: [x, y],
    /// stem: [x, y]}`, in points.
    pub fn outlines(&self, ids: &[String], width: f32) -> Value {
        let lens = self.lens(width);
        let scene = self.scene(&self.core);
        let (lines, top) = builder::edges(&scene, ids);
        let lines: Vec<Value> = lines.into_iter().chain(builder::beams(&scene, ids)).filter_map(|[a, b]| lens.line(a, b)).map(|l| json!(l)).collect();
        let stem = top.and_then(|t| lens.point(t));
        json!({"lines": lines, "knob": stem.map(|[x, y]| [x, y - 34.0]), "stem": stem})
    }

    /// How far an item grabbed at `held` goes when the pointer moves from one place to another: over the floor, or up and down.
    pub fn dragged(&self, held: [f64; 3], from: [f32; 2], to: [f32; 2], width: f32, upright: bool) -> [f64; 3] {
        self.lens(width).drag(held, from, to, upright)
    }

    fn look(&self, camera: &Camera) {
        self.move_camera(|showing| showing.orbit = Orbit::from_camera(camera));
    }

    fn move_camera(&self, change: impl FnOnce(&mut Showing)) {
        let mut showing = self.showing.lock();
        change(&mut showing);
        self.renderer.set_camera(showing.orbit.camera());
    }

    pub fn turn(&self, dx: f32, dy: f32) {
        self.move_camera(|s| s.orbit.turn(dx, dy));
    }
    pub fn pan(&self, dx: f32, dy: f32) {
        self.move_camera(|s| s.orbit.pan(dx, dy, s.height));
    }
    pub fn zoom(&self, factor: f32) {
        self.move_camera(|s| s.orbit.zoom(factor));
    }

    /// Shows every light on in warm white, or the show's own colours again.
    pub fn set_all_on(&self, on: bool) {
        self.core.playback.previews().studio_scene3d.set_all_on(self.target, on);
    }

    /// Whether all of `ids` are in the picture.
    pub fn in_sight(&self, ids: &[String], width: f32) -> bool {
        let lens = self.lens(width);
        let (lines, _) = builder::edges(&self.scene(&self.core), ids);
        lines.iter().flatten().all(|p| lens.point(*p).is_some_and(|[x, y]| x >= 0.0 && x <= lens.width && y >= 0.0 && y <= lens.height))
    }

    /// A saved camera, or the whole scene for None.
    pub fn go_to(&self, camera: Option<&str>) -> Result<(), String> {
        let library = self.core.studio_display.scene3d.library(&self.core);
        let id = self.showing.lock().scene.clone().ok_or("No 3D scene is showing")?;
        let compiled = Compiled::new(library.scene(&id).ok_or("That 3D scene no longer exists")?);
        let camera = match camera {
            None => compiled.overview(),
            Some(wanted) => compiled.cameras.iter().find(|c| c.0 == wanted).ok_or("That view no longer exists")?.1,
        };
        self.look(&camera);
        Ok(())
    }

    pub fn camera(&self) -> Camera {
        self.showing.lock().orbit.camera()
    }

    pub fn resize(&self, width_px: u32, height_px: u32, height_pt: f32) {
        self.showing.lock().height = height_pt;
        self.renderer.resize(width_px, height_px);
    }

    /// The scene's lights as the canvas shows them now, for VoiceOver and the keyboard: `[{id, label, x, y, size}]`, in points
    /// from the top left. A light behind the camera is left out. `width_pt` is the canvas's; its height came with `resize`.
    pub fn light_items(&self, width_pt: f32) -> Value {
        let (id, camera, height) = {
            let showing = self.showing.lock();
            (showing.scene.clone().unwrap_or_default(), showing.orbit.camera(), showing.height)
        };
        let Ok(scene) = super::describe(&self.core, &id) else { return json!([]) };
        let lights = scene["lights"].as_array().map_or(&[][..], Vec::as_slice);
        let panels = scene["objects"].as_array().map_or(&[][..], Vec::as_slice).iter().filter(|o| o["kind"] == "panel").filter_map(|panel| {
            let (at, up) = builder::middle(&scene, panel["id"].as_str()?)?;
            let [x, y] = camera.project(at.map(|v| v as f32), width_pt, height).filter(|p| p[0] >= 0.0 && p[0] <= width_pt && p[1] >= 0.0 && p[1] <= height)?;
            let shows = match panel["shows"]["lights"].as_u64() {
                Some(lights) => format!("{} from {}, {lights} lights", panel["shows"]["title"].as_str().unwrap_or("a prop"), panel["shows"]["preview"].as_str().unwrap_or("a preview")),
                None => "its 2D prop is gone".into(),
            };
            let size = camera.project(add(at.map(|v| v as f32), up), width_pt, height).map_or(24.0, |p| ((p[0] - x).hypot(p[1] - y) * 2.0).clamp(24.0, 400.0));
            Some(json!({"id": panel["id"], "label": format!("{}, {shows}", panel["name"].as_str().unwrap_or("2D prop")), "x": x, "y": y, "size": size}))
        });
        let items: Vec<Value> = lights
            .iter()
            .filter_map(|light| {
                let at: Vec3 = std::array::from_fn(|i| light["position"][i].as_f64().unwrap_or(0.0) as f32);
                let [x, y] = camera.project(at, width_pt, height).filter(|p| p[0] >= 0.0 && p[0] <= width_pt && p[1] >= 0.0 && p[1] <= height)?;
                let link = match (light["elementName"].as_str(), light["elementId"].is_string()) {
                    (Some(name), _) => format!("linked to {name}"),
                    (None, true) => "its element is gone".into(),
                    (None, false) => "not linked".into(),
                };
                Some(json!({"id": light["id"], "label": format!("{}, {link}", light["name"].as_str().unwrap_or("Light")), "x": x, "y": y, "size": 24}))
            })
            .chain(panels)
            .collect();
        json!(items)
    }

    pub fn renderer(&self) -> &Live3d {
        &self.renderer
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.core.playback.previews().studio_scene3d.remove(self.target);
        // Whatever is still being worked out stops.
        self.drawn.lock().turn += 1;
    }
}

/// Between the picture, in points, and the scene.
struct Lens {
    eye: [f64; 3],
    forward: [f64; 3],
    right: [f64; 3],
    up: [f64; 3],
    width: f64,
    height: f64,
    /// The size of a point, one metre away.
    unit: f64,
}

impl Lens {
    fn new(camera: &Camera, width: f32, height: f32) -> Lens {
        let (forward, right, up) = camera.basis();
        let wide = |v: Vec3| v.map(f64::from);
        let height = f64::from(height.max(1.0));
        let unit = 2.0 * (f64::from(camera.field_of_view).to_radians() / 2.0).tan() / height;
        Lens { eye: wide(camera.eye), forward: wide(forward), right: wide(right), up: wide(up), width: f64::from(width), height, unit }
    }

    fn ray(&self, x: f32, y: f32) -> [f64; 3] {
        let (x, y) = ((f64::from(x) - self.width / 2.0) * self.unit, (self.height / 2.0 - f64::from(y)) * self.unit);
        let ray: [f64; 3] = std::array::from_fn(|i| self.forward[i] + self.right[i] * x + self.up[i] * y);
        let long = ray.iter().map(|v| v * v).sum::<f64>().sqrt();
        ray.map(|v| v / long)
    }

    /// Along the right, up and forward of the camera.
    fn seen(&self, p: [f64; 3]) -> [f64; 3] {
        let d: [f64; 3] = std::array::from_fn(|i| p[i] - self.eye[i]);
        [self.right, self.up, self.forward].map(|a| (0..3).map(|i| a[i] * d[i]).sum())
    }

    fn place(&self, [x, y, depth]: [f64; 3]) -> [f64; 2] {
        [self.width / 2.0 + x / depth / self.unit, self.height / 2.0 - y / depth / self.unit]
    }

    fn point(&self, p: [f64; 3]) -> Option<[f64; 2]> {
        let seen = self.seen(p);
        (seen[2] > 0.05).then(|| self.place(seen))
    }

    /// A line, less what's behind the camera.
    fn line(&self, a: [f64; 3], b: [f64; 3]) -> Option<[f64; 4]> {
        const NEAR: f64 = 0.05;
        let (mut a, mut b) = (self.seen(a), self.seen(b));
        if a[2] < NEAR && b[2] < NEAR {
            return None;
        }
        if a[2] < NEAR {
            std::mem::swap(&mut a, &mut b);
        }
        if b[2] < NEAR {
            let t = (a[2] - NEAR) / (a[2] - b[2]);
            b = std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
        }
        let (a, b) = (self.place(a), self.place(b));
        Some([a[0], a[1], b[0], b[1]])
    }

    fn drag(&self, held: [f64; 3], from: [f32; 2], to: [f32; 2], upright: bool) -> [f64; 3] {
        // One drag stays within sight, however flat the floor looks from here.
        const FAR: f64 = 100.0;
        if upright {
            let depth = self.seen(held)[2].max(0.1);
            let slope = self.up[1].max(0.2);
            return [0.0, (f64::from(from[1] - to[1]) * self.unit * depth / slope).clamp(-FAR, FAR), 0.0];
        }
        let on_floor = |p: [f32; 2]| {
            let ray = self.ray(p[0], p[1]);
            let t = (held[1] - self.eye[1]) / ray[1];
            (t.is_finite() && t > 0.0 && t < FAR * 5.0).then(|| [self.eye[0] + ray[0] * t, self.eye[2] + ray[2] * t])
        };
        match (on_floor(from), on_floor(to)) {
            (Some(a), Some(b)) => [(b[0] - a[0]).clamp(-FAR, FAR), 0.0, (b[1] - a[1]).clamp(-FAR, FAR)],
            // Level with the eye there's no floor to follow: side to side only.
            _ => {
                let across = f64::from(to[0] - from[0]) * self.unit * self.seen(held)[2].max(0.1);
                [self.right[0] * across, 0.0, self.right[2] * across]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_in_the_picture_keeps_the_item_under_the_pointer() {
        let camera = Camera { eye: [2.0, 4.0, 6.0], target: [0.0, 0.5, 0.0], field_of_view: 50.0 };
        let lens = Lens::new(&camera, 800.0, 600.0);
        for held in [[0.0, 0.0, 0.0], [1.0, 1.5, -1.0]] {
            let from = lens.point(held).unwrap();
            let project = camera.project(held.map(|v: f64| v as f32), 800.0, 600.0).unwrap();
            assert!((from[0] - f64::from(project[0])).abs() < 0.1 && (from[1] - f64::from(project[1])).abs() < 0.1, "{from:?} {project:?}");
            let from = from.map(|v| v as f32);
            let to = [from[0] + 90.0, from[1] - 40.0];
            let by = lens.drag(held, from, to, false);
            assert_eq!(by[1], 0.0);
            let after = lens.point(std::array::from_fn(|i| held[i] + by[i])).unwrap();
            assert!((after[0] - f64::from(to[0])).abs() < 0.1 && (after[1] - f64::from(to[1])).abs() < 0.1, "{after:?} {to:?}");
        }
        let up = lens.drag([0.0; 3], [400.0, 300.0], [400.0, 200.0], true);
        assert!(up[1] > 0.5 && up[0] == 0.0 && up[2] == 0.0);
        // Behind the camera there's nothing to draw; partly behind, only what's in front.
        assert!(lens.line([2.0, 4.0, 8.0], [2.0, 4.0, 9.0]).is_none());
        assert!(lens.line([0.0, 0.5, 0.0], [2.0, 4.0, 9.0]).unwrap().iter().all(|v| v.is_finite()));
    }
    use vixen_render::scene3d::cross;

    #[test]
    fn an_orbit_keeps_the_camera_it_came_from() {
        let camera = Camera { eye: [3.0, 1.2, -1.3], target: [-1.6, 1.1, 0.9], field_of_view: 72.0 };
        let back = Orbit::from_camera(&camera).camera();
        for i in 0..3 {
            assert!((back.eye[i] - camera.eye[i]).abs() < 1e-4, "{back:?}");
        }
        let (forward, right, up) = camera.basis();
        assert!(length(sub(cross(right, forward), up)) < 1e-6);
    }

    #[test]
    fn panning_follows_the_pointer_and_zoom_and_tilt_stay_in_range() {
        let mut orbit = Orbit::from_camera(&Camera::default());
        let before = orbit.camera();
        let at = |camera: &Camera| camera.project([0.0, 1.2, 0.0], 800.0, 600.0).unwrap();
        let start = at(&before);
        orbit.pan(40.0, -25.0, 600.0);
        let end = at(&orbit.camera());
        assert!((end[0] - start[0] - 40.0).abs() < 0.5 && (end[1] - start[1] + 25.0).abs() < 0.5, "{start:?} {end:?}");
        orbit.turn(0.0, 1e6);
        orbit.zoom(1e9);
        orbit.zoom(f32::NAN);
        assert_eq!((orbit.pitch, orbit.distance), (STEEPEST, 0.1));
    }
}
