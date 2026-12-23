//! Open 3D views: element colours from each engine frame, through the same conversion as the 2D preview, and the camera.
use super::geometry::Compiled;
use crate::app::AppCore;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;
use vixen_core::{CombinedState, ElementTree};
use vixen_engine::schedule::ElementMap;
use vixen_render::scene3d::{add, length, normalize, scale, sub, Camera, Live3d, Model, Renderer3d, Vec3};

/// Elements one light can average. A group past this uses its first ones.
const MAX_SOURCES: usize = 4096;

/// What a scene's lights show, resolved once so a frame only looks up states.
#[derive(Default)]
pub struct Sources {
    /// An element's place in the frame's states, and its colours when it can only show some.
    parts: Vec<(usize, Option<Vec<[u8; 3]>>)>,
    lights: Vec<Range<usize>>,
}

impl Sources {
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
    }
}

struct Target {
    id: u64,
    renderer: Arc<Live3d>,
    sources: Sources,
    colors: Vec<u32>,
    next: Vec<u32>,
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
        for target in self.targets.lock().iter_mut() {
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
        targets.push(Target { id, renderer, sources: Sources::default(), colors: Vec::new(), next: Vec::new() });
        self.open.store(true, Ordering::Release);
        id
    }

    fn set_sources(&self, id: u64, sources: Sources) {
        if let Some(target) = self.targets.lock().iter_mut().find(|t| t.id == id) {
            // Lights that carry on keep showing what they did until the next frame.
            target.colors.resize(sources.lights.len(), 0);
            target.sources = sources;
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
}

/// One open 3D view. Dropping it stops its renderer and takes it off the frame stream.
pub struct View {
    core: Arc<AppCore>,
    renderer: Arc<Live3d>,
    target: u64,
    showing: Mutex<Showing>,
}

impl View {
    pub fn open(core: Arc<AppCore>, renderer: Live3d) -> Arc<View> {
        let renderer = Arc::new(renderer);
        let target = core.playback.previews().studio_scene3d.add(renderer.clone());
        let orbit = Orbit::from_camera(&Camera::default());
        let view = Arc::new(View { renderer, target, showing: Mutex::new(Showing { scene: None, orbit, height: 600.0 }), core });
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
        self.showing.lock().scene = Some(scene.to_string());
        self.refresh(&self.core);
        self.look(&camera);
        Ok(())
    }

    /// Catches up with the scene, the display and the frame order. The camera stays where it is.
    pub(crate) fn refresh(&self, core: &AppCore) {
        let Some(id) = self.showing.lock().scene.clone() else { return };
        let library = core.studio_display.scene3d.library(core);
        let compiled = Compiled::new(library.scene(&id).unwrap_or(&Value::Null));
        let sources = Sources::new(&compiled.links, &core.system.read().tree, core.playback.elements());
        self.renderer.set_model(Arc::new(Model::build(&compiled.layout)));
        core.playback.previews().studio_scene3d.set_sources(self.target, sources);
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
