//! Turns solids and lights into what the 3D renderer draws: triangles, and for each patch of surface the lights that can
//! reach it and the solids that could stand between them. All of this depends only on the layout, so playback pays for
//! none of it: a frame of a playing show changes light colours and nothing else.
//!
//! Metres, y up, right-handed.

use std::f32::consts::{PI, TAU};
use std::sync::Arc;

#[path = "studio_scene3d_mesh.rs"]
mod mesh;
pub(crate) use mesh::Share;
pub use mesh::{Mesh, Placed, MAX_LIGHTS_PER_CORNER};
use mesh::{Around, Lit};

pub type Vec3 = [f32; 3];

/// Lights kept per patch, strongest first. Past this a patch's faintest lights are left out ([`Model::lights_left_out`]).
pub const MAX_LIGHTS_PER_SURFACE: usize = 96;
/// Of those, how many have soft edges to their shadows. Among more, nobody can tell one faint light's edge.
const SOFT_PER_SURFACE: usize = 8;
/// The most lights a scene can have; more are ignored.
pub const MAX_LIGHTS: usize = 4096;
/// Below this share of full scale a light's contribution can't be seen, which sets how far it reaches.
const FAINTEST: f32 = 0.004;
/// How big patches are where a room model's shadow can fall, which is found at their corners.
const SHADED_PATCH: f32 = 0.25;
/// Slack for solids that only touch, in metres.
const TOUCH: f32 = 0.001;

pub fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn scale(a: Vec3, s: f32) -> Vec3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn length(a: Vec3) -> f32 {
    dot(a, a).sqrt()
}
pub fn normalize(a: Vec3) -> Vec3 {
    let l = length(a);
    if l > 1e-12 { scale(a, 1.0 / l) } else { [0.0, 1.0, 0.0] }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    Box,
    /// Upright: round in x and z.
    Cylinder,
    Sphere,
    /// A gable roof: its ridge along x at the top, its eaves front and back at the bottom.
    Roof,
}

/// Which faces of a box are drawn. The whole box blocks light either way.
pub mod face {
    pub const LEFT: u8 = 1;
    pub const RIGHT: u8 = 2;
    pub const BOTTOM: u8 = 4;
    pub const TOP: u8 = 8;
    pub const BACK: u8 = 16;
    pub const FRONT: u8 = 32;
    pub const ALL: u8 = 63;
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Solid {
    pub shape: Shape,
    pub center: Vec3,
    /// Its own x, y and z directions, unit length.
    pub axes: [Vec3; 3],
    /// Half its size along each.
    pub half: Vec3,
    /// Paint, linear.
    pub color: Vec3,
    /// Boxes only: [`face`].
    pub faces: u8,
}

impl Solid {
    fn corners(&self) -> [Vec3; 8] {
        std::array::from_fn(|i| {
            let mut p = self.center;
            for axis in 0..3 {
                let sign = if i >> axis & 1 == 1 { 1.0 } else { -1.0 };
                p = add(p, scale(self.axes[axis], self.half[axis] * sign));
            }
            p
        })
    }

    /// A world point in the solid's own space, where it spans -1 to 1.
    fn unit(&self, p: Vec3) -> Vec3 {
        let d = sub(p, self.center);
        std::array::from_fn(|i| dot(d, self.axes[i]) / self.half[i].max(1e-6))
    }

    /// How far a point is from the box round it.
    fn distance(&self, p: Vec3) -> f32 {
        let d = sub(p, self.center);
        length(std::array::from_fn(|i| (dot(d, self.axes[i]).abs() - self.half[i]).max(0.0)))
    }

    /// Whether a line from one place to another goes through it.
    fn crosses(&self, a: Vec3, b: Vec3) -> bool {
        let (p, end) = (self.unit(a), self.unit(b));
        let d = sub(end, p);
        let (mut near, mut far) = (0.0f32, 1.0f32);
        // Between two values of `from` + `by` * t, or never.
        let mut within = |from: f32, by: f32, low: f32, high: f32| {
            if by.abs() < 1e-9 {
                if from <= low || from >= high {
                    far = -1.0;
                }
                return;
            }
            let (t, u) = ((low - from) / by, (high - from) / by);
            near = near.max(t.min(u));
            far = far.min(t.max(u));
        };
        let round = match self.shape {
            Shape::Box => {
                (0..3).for_each(|i| within(p[i], d[i], -1.0, 1.0));
                None
            }
            Shape::Roof => {
                within(p[0], d[0], -1.0, 1.0);
                within(p[1], d[1], -1.0, f32::MAX);
                within(p[1] + 2.0 * p[2], d[1] + 2.0 * d[2], f32::MIN, 1.0);
                within(p[1] - 2.0 * p[2], d[1] - 2.0 * d[2], f32::MIN, 1.0);
                None
            }
            Shape::Cylinder => {
                within(p[1], d[1], -1.0, 1.0);
                Some(([p[0], 0.0, p[2]], [d[0], 0.0, d[2]]))
            }
            Shape::Sphere => Some((p, d)),
        };
        if let Some((p, d)) = round {
            let (a, b, c) = (dot(d, d), dot(p, d), dot(p, p) - 1.0);
            let inside = b * b - a * c;
            if a < 1e-12 {
                return c < 0.0 && near < far;
            }
            if inside <= 0.0 {
                return false;
            }
            near = near.max((-b - inside.sqrt()) / a);
            far = far.min((-b + inside.sqrt()) / a);
        }
        far - near > 1e-5
    }

    fn contains(&self, p: Vec3) -> bool {
        let u = self.unit(p);
        match self.shape {
            Shape::Box => u.iter().all(|c| c.abs() < 1.0),
            Shape::Cylinder => u[0] * u[0] + u[2] * u[2] < 1.0 && u[1].abs() < 1.0,
            Shape::Sphere => dot(u, u) < 1.0,
            Shape::Roof => u[0].abs() < 1.0 && u[1] > -1.0 && u[1] + 2.0 * u[2].abs() < 1.0,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Light {
    pub position: Vec3,
    /// How big the bulb is drawn. 0 draws none: a [`Light::glow`].
    pub radius: f32,
    /// 1 is about an ordinary room bulb.
    pub brightness: f32,
    /// How wide what shines is, which evens its light out close by.
    pub spread: f32,
    /// Shines one way only.
    pub beam: Option<Beam>,
}

/// Which way a spotlight points and how wide it shines.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Beam {
    /// Unit length.
    pub aim: Vec3,
    /// From its middle to where its light ends, in radians.
    pub half: f32,
}

impl Light {
    /// A bulb.
    pub fn bulb(position: Vec3, radius: f32, brightness: f32) -> Light {
        Light { position, radius, brightness, spread: 0.0, beam: None }
    }

    /// The light many [`Dot`]s give off together.
    pub fn glow(position: Vec3, brightness: f32, spread: f32) -> Light {
        Light { position, radius: 0.0, brightness, spread, beam: None }
    }

    /// How far it can visibly light anything.
    pub fn reach(&self) -> f32 {
        (self.brightness.max(0.0) / FAINTEST).sqrt().clamp(0.0, 60.0)
    }

    /// Whether its beam can touch a ball.
    fn shines_on(&self, center: Vec3, radius: f32) -> bool {
        let Some(beam) = self.beam else { return true };
        let to = sub(center, self.position);
        let distance = length(to);
        distance <= radius || (dot(to, beam.aim) / distance).clamp(-1.0, 1.0).acos() <= beam.half + (radius / distance).asin()
    }

    /// How wide it is to what it shines on, which is what softens a shadow's edge. Never so wide that it comes near the ceiling or
    /// stand beside it, which would be in the way of its own edge everywhere. A glow has none: there can be nine to a panel.
    fn width(&self, solids: &[Solid]) -> f32 {
        let clear = solids.iter().filter(|s| !s.contains(self.position)).map(|s| s.distance(self.position)).fold(f32::MAX, f32::min);
        self.radius.min(clear * 0.5)
    }
}

/// One light of a prop: drawn exactly in its colour, and too faint to light anything alone.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Dot {
    pub position: Vec3,
    pub radius: f32,
}

/// A scene's layout.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub solids: Vec<Solid>,
    /// Room models.
    pub meshes: Vec<Placed>,
    pub lights: Vec<Light>,
    /// Their colours come after the lights'.
    pub dots: Vec<Dot>,
    /// The light there is with every bulb off, 0 to 1.
    pub ambient: f32,
    /// A night sky behind everything, rather than plain darkness.
    pub night_sky: bool,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Vertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub color: Vec3,
    /// Its patch, or on a mesh its run in `shares`: where it starts, and in the top [`COUNT_BITS`] how many.
    pub surface: u32,
    /// Where on its patch it is, 0 to 1 each way.
    pub at: [f32; 2],
}

pub(crate) const COUNT_BITS: u32 = 5;
const STARTS: u32 = 32 - COUNT_BITS;

/// A patch's run in `links`.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Surface {
    pub first: u32,
    pub count: u32,
}

/// One light on one patch, and its run in `blockers`.
#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Link {
    pub light: u32,
    pub first: u32,
    pub count: u32,
    /// 1 when its shadows have soft edges here.
    pub soft: u32,
    /// How much of the light the meshes let through to the patch's corners, a byte each, going round.
    pub open: u32,
}

/// Takes a world point into a solid's own space: three rows of a 3 x 4 matrix. The last row's `w` slot isn't needed, so the
/// shape rides in `shape`.
#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Occluder {
    pub rows: [[f32; 4]; 3],
    /// 0 box, 1 cylinder, 2 sphere, 3 roof.
    pub shape: [u32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct GpuLight {
    pub position: Vec3,
    pub radius: f32,
    pub brightness: f32,
    pub reach: f32,
    /// Squared, and never under what keeps a bulb's nearest surface from burning out.
    pub softness: f32,
    /// How strong the halo round it is drawn: 1 for a bulb, 0 for a dot.
    pub halo: f32,
    pub aim: Vec3,
    /// The cosine of half its beam, or under -1 when it shines all round.
    pub edge: f32,
    /// [`Light::width`].
    pub width: f32,
    pub pad: [f32; 3],
}

const ALL_ROUND: f32 = -2.0;

/// A layout, ready to draw.
#[derive(Clone, Debug, Default)]
pub struct Model {
    pub(crate) vertices: Vec<Vertex>,
    pub(crate) indices: Vec<u32>,
    pub(crate) surfaces: Vec<Surface>,
    pub(crate) links: Vec<Link>,
    pub(crate) blockers: Vec<u32>,
    pub(crate) occluders: Vec<Occluder>,
    pub(crate) lights: Vec<GpuLight>,
    pub(crate) dots: Vec<GpuLight>,
    pub(crate) mesh_vertices: Vec<Vertex>,
    pub(crate) mesh_indices: Vec<u32>,
    pub(crate) shares: Vec<Share>,
    /// What `shares` was made of, for the next model of the same scene to keep while its own is worked out.
    lit: Vec<(Arc<Mesh>, Arc<Lit>)>,
    pub(crate) ambient: f32,
    pub(crate) night_sky: bool,
    /// How many times a patch had more than [`MAX_LIGHTS_PER_SURFACE`] lights and left one out.
    pub lights_left_out: usize,
}

impl Model {
    pub fn triangles(&self) -> usize {
        (self.indices.len() + self.mesh_indices.len()) / 3
    }
    pub fn light_count(&self) -> usize {
        self.lights.len()
    }
    pub fn dot_count(&self) -> usize {
        self.dots.len()
    }
    pub fn patches(&self) -> usize {
        self.surfaces.len()
    }

    pub fn build(layout: &Layout) -> Model {
        Model::make(layout, Meshes::Light(&|| false)).unwrap_or_default()
    }

    /// As [`build`](Self::build), but gives up once `stop` says so. Lighting a big room model takes a good part of a second.
    pub fn build_unless(layout: &Layout, stop: &(dyn Fn() -> bool + Sync)) -> Option<Model> {
        Model::make(layout, Meshes::Light(stop))
    }

    /// At once, for a drag or until the full one is ready: room models keep the light they had in `before`, and what they
    /// shade is worked out more coarsely.
    pub fn build_quickly(layout: &Layout, before: &Model) -> Model {
        Model::make(layout, Meshes::Keep(before)).unwrap_or_default()
    }

    fn make(layout: &Layout, meshes: Meshes) -> Option<Model> {
        let mut model = Model { ambient: layout.ambient.clamp(0.0, 1.0), night_sky: layout.night_sky, ..Model::default() };
        let lights = &layout.lights[..layout.lights.len().min(MAX_LIGHTS)];
        model.lights = lights
            .iter()
            .map(|l| GpuLight {
                position: l.position,
                radius: if l.radius > 0.0 { l.radius.max(0.005) } else { 0.0 },
                brightness: l.brightness.max(0.0),
                reach: l.reach(),
                softness: (l.spread * l.spread).max(0.04),
                halo: 1.0,
                aim: l.beam.map_or([0.0; 3], |b| b.aim),
                edge: l.beam.map_or(ALL_ROUND, |b| b.half.cos()),
                width: l.width(&layout.solids),
                pad: [0.0; 3],
            })
            .collect();
        model.dots = layout
            .dots
            .iter()
            .map(|d| GpuLight { position: d.position, radius: d.radius.max(0.001), softness: 0.04, edge: ALL_ROUND, ..bytemuck::Zeroable::zeroed() })
            .collect();
        model.occluders = layout.solids.iter().map(occluder).collect();
        let shade = Shade { meshes: &layout.meshes, bounds: layout.meshes.iter().map(|m| Blocking::new(&m.bounds())).collect(), quick: matches!(meshes, Meshes::Keep(_)) };
        let blocking: Vec<Blocking> = layout.solids.iter().map(Blocking::new).collect();
        // A bulb inside a solid, such as a recessed one, isn't shut in by it.
        let inside: Vec<Vec<u32>> = lights
            .iter()
            .map(|l| layout.solids.iter().enumerate().filter(|(_, s)| s.contains(l.position)).map(|(i, _)| i as u32).collect())
            .collect();
        for (index, solid) in layout.solids.iter().enumerate() {
            match solid.shape {
                Shape::Box => {
                    for quad in box_quads(solid) {
                        model.quad(&quad, solid.color, lights, &blocking, &inside, &shade);
                    }
                }
                Shape::Roof => {
                    for quad in roof_quads(solid) {
                        model.quad(&quad, solid.color, lights, &blocking, &inside, &shade);
                    }
                    for side in [-1.0, 1.0] {
                        model.gable(solid, side, lights, &blocking, &inside, &shade);
                    }
                }
                Shape::Cylinder | Shape::Sphere => model.round(index, solid, lights, &blocking, &inside, &shade),
            }
        }
        if !layout.meshes.is_empty() {
            model.add_meshes(layout, lights, &inside, meshes)?;
        }
        Some(model)
    }

    fn add_meshes(&mut self, layout: &Layout, lights: &[Light], inside: &[Vec<u32>], meshes: Meshes) -> Option<()> {
        for (nth, placed) in layout.meshes.iter().enumerate() {
            let (corners, indices) = placed.corners();
            let lit = match &meshes {
                Meshes::Light(stop) => Arc::new(Around { lights, gpu: &self.lights, solids: &layout.solids, inside, meshes: &layout.meshes }.light(&corners, stop)?),
                Meshes::Keep(before) => before.kept(nth, placed, &self.lights),
            };
            let base = self.mesh_vertices.len() as u32;
            let mut start = self.shares.len();
            let full = start + lit.shares.len() >= 1 << STARTS;
            for (i, (position, normal, color)) in corners.into_iter().enumerate() {
                let count = if full { 0 } else { lit.counts.get(i).copied().unwrap_or(0) };
                self.mesh_vertices.push(Vertex { position, normal, color, surface: start as u32 | u32::from(count) << STARTS, at: [0.0; 2] });
                start += usize::from(count);
            }
            self.mesh_indices.extend(indices.iter().map(|i| base + i));
            if !full {
                self.shares.extend_from_slice(&lit.shares);
            }
            self.lit.push((placed.mesh.clone(), lit));
        }
        Some(())
    }

    /// The light the `nth` mesh had here, for a model with these lights. Each light goes by its place in the list while there are as
    /// many, else by where it is.
    fn kept(&self, nth: usize, placed: &Placed, lights: &[GpuLight]) -> Arc<Lit> {
        let Some((_, lit)) = self.lit.get(nth).filter(|l| l.0 == placed.mesh).or_else(|| self.lit.iter().find(|l| l.0 == placed.mesh)) else {
            return Arc::default();
        };
        if self.lights.len() == lights.len() {
            return lit.clone();
        }
        let now: Vec<Option<u32>> = self.lights.iter().map(|was| lights.iter().position(|l| l.position == was.position).map(|i| i as u32)).collect();
        let mut kept = Lit::default();
        let mut start = 0;
        for count in &lit.counts {
            let own = &lit.shares[start..start + usize::from(*count)];
            start += usize::from(*count);
            let before = kept.shares.len();
            kept.shares.extend(own.iter().filter_map(|s| now[s.light as usize].map(|light| Share { light, ..*s })));
            kept.counts.push((kept.shares.len() - before) as u8);
        }
        Arc::new(kept)
    }

    /// One flat face, in patches, so a long wall's light lists stay local.
    fn quad(&mut self, quad: &Quad, color: Vec3, lights: &[Light], blocking: &[Blocking], inside: &[Vec<u32>], shade: &Shade) {
        let (w, h) = (length(quad.u), length(quad.v));
        if w < 1e-5 || h < 1e-5 {
            return;
        }
        let whole = [quad.origin, add(quad.origin, quad.u), add(quad.origin, add(quad.u, quad.v)), add(quad.origin, quad.v)];
        // Small ones where a room model's shadow can fall, for all of the face or none of it, so they always meet.
        let patch = if shade.falls_on(&whole, quad.normal, lights) { shade.patch(w.max(h)) } else { (w.max(h) / 24.0).max(2.0) };
        let (nu, nv) = ((w / patch).ceil().max(1.0) as u32, (h / patch).ceil().max(1.0) as u32);
        for j in 0..nv {
            for i in 0..nu {
                let at = |a: u32, b: u32| add(quad.origin, add(scale(quad.u, a as f32 / nu as f32), scale(quad.v, b as f32 / nv as f32)));
                let corners = [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)];
                let surface = self.flat_surface(&corners, quad.normal, lights, blocking, inside, shade);
                let base = self.vertices.len() as u32;
                self.vertices.extend(std::array::from_fn::<_, 4, _>(|i| Vertex { position: corners[i], normal: quad.normal, color, surface, at: ROUND[i] }));
                self.indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
            }
        }
    }

    /// A roof's triangular end, one patch.
    fn gable(&mut self, solid: &Solid, side: f32, lights: &[Light], blocking: &[Blocking], inside: &[Vec<u32>], shade: &Shade) {
        let at = |y: f32, z: f32| [side, y, z].iter().enumerate().fold(solid.center, |p, (a, u)| add(p, scale(solid.axes[a], u * solid.half[a])));
        let normal = scale(solid.axes[0], side);
        let surface = self.flat_surface(&[at(-1.0, -1.0), at(-1.0, 1.0), at(1.0, 1.0), at(1.0, -1.0)], normal, lights, blocking, inside, shade);
        let base = self.vertices.len() as u32;
        let corners = [(-1.0, -side), (1.0, 0.0), (-1.0, side)];
        self.vertices.extend(corners.map(|(y, z)| Vertex { position: at(y, z), normal, color: solid.color, surface, at: [(z + 1.0) / 2.0, (y + 1.0) / 2.0] }));
        self.indices.extend([base, base + 1, base + 2]);
    }

    fn flat_surface(&mut self, corners: &[Vec3; 4], normal: Vec3, lights: &[Light], blocking: &[Blocking], inside: &[Vec<u32>], shade: &Shade) -> u32 {
        let mut near: Vec<(f32, u32)> = Vec::new();
        let middle = scale(add(corners[0], corners[2]), 0.5);
        let around = length(sub(corners[0], middle)).max(length(sub(corners[1], middle)));
        for (index, light) in lights.iter().enumerate() {
            let height = dot(sub(light.position, corners[0]), normal);
            if height <= -light.radius || !light.shines_on(middle, around) {
                continue;
            }
            let distance = distance_to_rect(light.position, corners);
            if distance < light.reach() {
                near.push((light.brightness / (distance * distance + 0.01), index as u32));
            }
        }
        let first = self.links.len() as u32;
        for (nth, light) in self.strongest(near).into_iter().enumerate() {
            let position = lights[light as usize].position;
            let cone = Cone::new(position, self.lights[light as usize].width, corners, normal);
            let blockers = self.blockers.len() as u32;
            for (i, solid) in blocking.iter().enumerate() {
                if cone.may_hit(solid) && !inside[light as usize].contains(&(i as u32)) {
                    self.blockers.push(i as u32);
                }
            }
            let open = u32::from_le_bytes(corners.map(|c| if shade.shades(add(c, scale(normal, 0.01)), position) { 0 } else { 255 }));
            if open == 0 {
                self.blockers.truncate(blockers as usize);
                continue;
            }
            self.links.push(Link { light, first: blockers, count: self.blockers.len() as u32 - blockers, soft: u32::from(nth < SOFT_PER_SURFACE), open });
        }
        self.surfaces.push(Surface { first, count: self.links.len() as u32 - first });
        self.surfaces.len() as u32 - 1
    }

    fn strongest(&mut self, mut near: Vec<(f32, u32)>) -> Vec<u32> {
        near.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        self.lights_left_out += near.len().saturating_sub(MAX_LIGHTS_PER_SURFACE);
        near.truncate(MAX_LIGHTS_PER_SURFACE);
        near.into_iter().map(|(_, light)| light).collect()
    }

    /// A cylinder or sphere: one patch, whose lights and blockers come from its bounds.
    fn round(&mut self, index: usize, solid: &Solid, lights: &[Light], blocking: &[Blocking], inside: &[Vec<u32>], shade: &Shade) {
        let own = Blocking::new(solid);
        let radius = length(solid.half);
        let near = lights
            .iter()
            .enumerate()
            .filter_map(|(index, light)| {
                let distance = (length(sub(light.position, solid.center)) - radius).max(0.0);
                (distance < light.reach() && light.shines_on(solid.center, radius)).then_some((light.brightness / (distance * distance + 0.01), index as u32))
            })
            .collect();
        let first = self.links.len() as u32;
        for (nth, light) in self.strongest(near).into_iter().enumerate() {
            let position = lights[light as usize].position;
            let blockers = self.blockers.len() as u32;
            let width = self.lights[light as usize].width;
            let low: Vec3 = std::array::from_fn(|i| own.low[i].min(position[i] - width) + TOUCH);
            let high: Vec3 = std::array::from_fn(|i| own.high[i].max(position[i] + width) - TOUCH);
            for (i, other) in blocking.iter().enumerate() {
                let apart = (0..3).any(|a| other.low[a] > high[a] || other.high[a] < low[a]);
                // Its own far side is dark because it faces away. Testing it against itself would speckle it, since its flat
                // triangles lie just inside the true curve.
                if i != index && !apart && !inside[light as usize].contains(&(i as u32)) {
                    self.blockers.push(i as u32);
                }
            }
            // The same all over: how much of the side toward the light a mesh leaves in it.
            let open = shade.round(solid, position);
            self.links.push(Link { light, first: blockers, count: self.blockers.len() as u32 - blockers, soft: u32::from(nth < SOFT_PER_SURFACE), open: u32::from_le_bytes([open; 4]) });
        }
        self.surfaces.push(Surface { first, count: self.links.len() as u32 - first });
        let surface = self.surfaces.len() as u32 - 1;
        let place = |unit: Vec3, normal: Vec3| {
            let mut position = solid.center;
            let mut n = [0.0; 3];
            for a in 0..3 {
                position = add(position, scale(solid.axes[a], unit[a] * solid.half[a]));
                n = add(n, scale(solid.axes[a], normal[a] / solid.half[a].max(1e-6)));
            }
            Vertex { position, normal: normalize(n), color: solid.color, surface, at: [0.0; 2] }
        };
        const AROUND: u32 = 32;
        let ring = |i: u32| {
            let angle = i as f32 / AROUND as f32 * TAU;
            (angle.cos(), angle.sin())
        };
        if solid.shape == Shape::Sphere {
            const UP: u32 = 16;
            let base = self.vertices.len() as u32;
            for j in 0..=UP {
                let (s, c) = (j as f32 / UP as f32 * PI).sin_cos();
                for i in 0..=AROUND {
                    let (x, z) = ring(i);
                    let p = [x * s, -c, z * s];
                    self.vertices.push(place(p, p));
                }
            }
            for j in 0..UP {
                for i in 0..AROUND {
                    let a = base + j * (AROUND + 1) + i;
                    let b = a + AROUND + 1;
                    self.indices.extend([a, b, b + 1, a, b + 1, a + 1]);
                }
            }
            return;
        }
        let base = self.vertices.len() as u32;
        for i in 0..=AROUND {
            let (x, z) = ring(i);
            self.vertices.push(place([x, -1.0, z], [x, 0.0, z]));
            self.vertices.push(place([x, 1.0, z], [x, 0.0, z]));
        }
        for i in 0..AROUND {
            let a = base + i * 2;
            self.indices.extend([a, a + 1, a + 3, a, a + 3, a + 2]);
        }
        for y in [-1.0f32, 1.0] {
            let center = self.vertices.len() as u32;
            self.vertices.push(place([0.0, y, 0.0], [0.0, y, 0.0]));
            for i in 0..=AROUND {
                let (x, z) = ring(i);
                self.vertices.push(place([x, y, z], [0.0, y, 0.0]));
            }
            for i in 1..=AROUND {
                let (a, b) = (center + i, center + i + 1);
                self.indices.extend(if y > 0.0 { [center, b, a] } else { [center, a, b] });
            }
        }
    }
}

/// The corners of a patch in the order they're kept.
const ROUND: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];

/// How room models are lit.
enum Meshes<'a> {
    Light(&'a (dyn Fn() -> bool + Sync)),
    Keep(&'a Model),
}

/// The shadows of room models on everything else.
struct Shade<'a> {
    meshes: &'a [Placed],
    bounds: Vec<Blocking>,
    quick: bool,
}

impl Shade<'_> {
    fn falls_on(&self, corners: &[Vec3; 4], normal: Vec3, lights: &[Light]) -> bool {
        !self.meshes.is_empty()
            && lights.iter().any(|l| {
                dot(sub(l.position, corners[0]), normal) > 0.0 && distance_to_rect(l.position, corners) < l.reach() && {
                    let cone = Cone::new(l.position, 0.0, corners, normal);
                    self.bounds.iter().any(|b| cone.may_hit(b))
                }
            })
    }

    /// How big patches of a face this long are.
    fn patch(&self, long: f32) -> f32 {
        if self.quick { (long / 16.0).max(SHADED_PATCH * 2.0) } else { (long / 64.0).max(SHADED_PATCH) }
    }

    fn shades(&self, from: Vec3, light: Vec3) -> bool {
        self.meshes.iter().any(|m| m.shades(from, light))
    }

    fn round(&self, solid: &Solid, light: Vec3) -> u8 {
        if self.meshes.is_empty() {
            return 255;
        }
        let to = normalize(sub(light, solid.center));
        let side = normalize(cross(to, if to[1].abs() > 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] }));
        let up = cross(side, to);
        // Just outside it, on the side toward the light.
        let place = |way: Vec3| {
            let unit: Vec3 = std::array::from_fn(|a| dot(way, solid.axes[a]) / solid.half[a].max(1e-6));
            add(solid.center, scale(way, 1.02 / length(unit).max(1e-6)))
        };
        let ways = [(0.0, 0.0), (0.7, 0.0), (-0.7, 0.0), (0.0, 0.7), (0.0, -0.7)].map(|(x, y)| normalize(add(to, add(scale(side, x), scale(up, y)))));
        let open = ways.iter().filter(|w| !self.shades(place(**w), light)).count();
        (open * 255 / ways.len()) as u8
    }
}

fn occluder(solid: &Solid) -> Occluder {
    let rows = std::array::from_fn(|i| {
        let axis = scale(solid.axes[i], 1.0 / solid.half[i].max(1e-6));
        [axis[0], axis[1], axis[2], -dot(axis, solid.center)]
    });
    let shape = match solid.shape {
        Shape::Box => 0,
        Shape::Cylinder => 1,
        Shape::Sphere => 2,
        Shape::Roof => 3,
    };
    Occluder { rows, shape: [shape, 0, 0, 0] }
}

struct Quad {
    origin: Vec3,
    u: Vec3,
    v: Vec3,
    normal: Vec3,
}

/// A box's drawn faces, wound anticlockwise seen from outside.
fn box_quads(solid: &Solid) -> Vec<Quad> {
    let mut quads = Vec::with_capacity(6);
    for axis in 0..3 {
        for (side, bit) in [(-1.0f32, 1u8 << (axis * 2)), (1.0, 2u8 << (axis * 2))] {
            if solid.faces & bit == 0 {
                continue;
            }
            let normal = scale(solid.axes[axis], side);
            let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
            let (mut u, mut v) = (scale(solid.axes[a], solid.half[a] * 2.0), scale(solid.axes[b], solid.half[b] * 2.0));
            if dot(cross(u, v), normal) < 0.0 {
                std::mem::swap(&mut u, &mut v);
            }
            let middle = add(solid.center, scale(normal, solid.half[axis]));
            let origin = sub(middle, scale(add(u, v), 0.5));
            quads.push(Quad { origin, u, v, normal });
        }
    }
    quads
}

/// A roof's underside and two slopes.
fn roof_quads(solid: &Solid) -> Vec<Quad> {
    let at = |u: Vec3| (0..3).fold(solid.center, |p, a| add(p, scale(solid.axes[a], u[a] * solid.half[a])));
    [([-1.0, -1.0, -1.0], [1.0, -1.0, -1.0], [-1.0, -1.0, 1.0]), ([-1.0, -1.0, 1.0], [1.0, -1.0, 1.0], [-1.0, 1.0, 0.0]), ([1.0, -1.0, -1.0], [-1.0, -1.0, -1.0], [1.0, 1.0, 0.0])]
        .map(|(origin, along, up)| {
            let (origin, u, v) = (at(origin), sub(at(along), at(origin)), sub(at(up), at(origin)));
            Quad { origin, u, v, normal: normalize(cross(u, v)) }
        })
        .into()
}

/// A solid's corners and bounds, for working out what it could shade.
struct Blocking {
    corners: [Vec3; 8],
    low: Vec3,
    high: Vec3,
}

impl Blocking {
    fn new(solid: &Solid) -> Blocking {
        let corners = solid.corners();
        Blocking {
            low: std::array::from_fn(|i| corners.iter().map(|c| c[i]).fold(f32::MAX, f32::min)),
            high: std::array::from_fn(|i| corners.iter().map(|c| c[i]).fold(f32::MIN, f32::max)),
            corners,
        }
    }
}

/// The space between a light, `width` round its middle, and a patch: every ray from one to the other is inside it.
struct Cone {
    /// Outward planes: a solid wholly outside one of them can't be in the way.
    planes: [(Vec3, f32); 6],
    low: Vec3,
    high: Vec3,
}

impl Cone {
    fn new(light: Vec3, width: f32, corners: &[Vec3; 4], normal: Vec3) -> Cone {
        let middle = scale(add(add(corners[0], corners[1]), add(corners[2], corners[3])), 0.25);
        let mut planes = [([0.0; 3], 0.0); 6];
        planes[0] = (scale(normal, -1.0), -dot(normal, corners[0]));
        planes[1] = (normal, (dot(normal, light) + width).max(dot(normal, corners[0])));
        for i in 0..4 {
            let side = cross(sub(corners[i], light), sub(corners[(i + 1) % 4], light));
            // A light in the patch's own plane has no side planes; an empty one rules nothing out.
            if length(side) < 1e-6 {
                planes[i + 2] = ([0.0; 3], 0.0);
                continue;
            }
            let mut n = normalize(side);
            if dot(n, sub(middle, light)) > 0.0 {
                n = scale(n, -1.0);
            }
            // Turned about the patch's edge until it only touches the light's ball.
            let along = normalize(sub(corners[(i + 1) % 4], corners[i]));
            let out = sub(light, corners[i]);
            let out = sub(out, scale(along, dot(out, along)));
            let sine = width / length(out).max(1e-6);
            if sine >= 1.0 {
                continue;
            }
            n = sub(scale(n, (1.0 - sine * sine).sqrt()), scale(normalize(out), sine));
            let edge = dot(n, corners[i]);
            if corners.iter().all(|c| dot(n, *c) <= edge + TOUCH) {
                planes[i + 2] = (n, edge);
            }
        }
        let points = [sub(light, [width; 3]), add(light, [width; 3]), corners[0], corners[1], corners[2], corners[3]];
        Cone {
            planes,
            low: std::array::from_fn(|i| points.iter().map(|c| c[i]).fold(f32::MAX, f32::min)),
            high: std::array::from_fn(|i| points.iter().map(|c| c[i]).fold(f32::MIN, f32::max)),
        }
    }

    fn may_hit(&self, solid: &Blocking) -> bool {
        if (0..3).any(|a| solid.low[a] > self.high[a] - TOUCH.min((self.high[a] - self.low[a]) * 0.5) || solid.high[a] < self.low[a] + TOUCH.min((self.high[a] - self.low[a]) * 0.5)) {
            return false;
        }
        !self.planes.iter().any(|(n, d)| *n != [0.0; 3] && solid.corners.iter().all(|c| dot(*n, *c) >= d - TOUCH))
    }
}

/// `corners` go round a rectangle.
fn distance_to_rect(p: Vec3, corners: &[Vec3; 4]) -> f32 {
    let (u, v) = (sub(corners[1], corners[0]), sub(corners[3], corners[0]));
    let d = sub(p, corners[0]);
    let along = |axis: Vec3| (dot(d, axis) / dot(axis, axis).max(1e-12)).clamp(0.0, 1.0);
    let nearest = add(corners[0], add(scale(u, along(u)), scale(v, along(v))));
    length(sub(p, nearest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slab(center: Vec3, half: Vec3) -> Solid {
        Solid { shape: Shape::Box, center, axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], half, color: [0.8; 3], faces: face::ALL }
    }

    fn bulb(position: Vec3) -> Light {
        Light::bulb(position, 0.05, 1.0)
    }

    #[test]
    fn faces_wind_outwards() {
        for shape in [Shape::Box, Shape::Cylinder, Shape::Sphere, Shape::Roof] {
            let solid = Solid { shape, ..slab([1.0, 2.0, 3.0], [0.5, 0.7, 0.9]) };
            let model = Model::build(&Layout { solids: vec![solid], ..Layout::default() });
            assert!(model.triangles() > 0);
            for t in model.indices.chunks_exact(3) {
                let [a, b, c] = [0, 1, 2].map(|i| model.vertices[t[i] as usize]);
                let winding = cross(sub(b.position, a.position), sub(c.position, a.position));
                // A sphere's poles have empty triangles.
                if length(winding) > 1e-6 {
                    assert!(dot(winding, a.normal) > 0.0, "{shape:?}");
                    assert!(dot(a.normal, sub(a.position, solid.center)) > 0.0, "{shape:?}");
                }
            }
        }
    }

    #[test]
    fn a_patch_lists_only_what_can_stand_in_its_light() {
        let floor = slab([0.0, -0.05, 0.0], [1.0, 0.05, 1.0]);
        let between = slab([0.0, 1.0, 0.0], [0.2, 0.1, 0.2]);
        let beside = slab([5.0, 1.0, 0.0], [0.2, 0.1, 0.2]);
        let above = slab([0.0, 3.0, 0.0], [0.2, 0.1, 0.2]);
        let model = Model::build(&Layout { solids: vec![Solid { faces: face::TOP, ..floor }, between, beside, above], lights: vec![bulb([0.0, 2.0, 0.0])], ..Layout::default() });
        let link = model.links[model.surfaces[0].first as usize];
        assert_eq!(&model.blockers[link.first as usize..(link.first + link.count) as usize], [1]);
    }

    #[test]
    fn a_light_behind_or_out_of_reach_of_a_face_is_left_out() {
        let floor = Solid { faces: face::TOP, ..slab([0.0, -0.05, 0.0], [1.0, 0.05, 1.0]) };
        let model = Model::build(&Layout { solids: vec![floor], lights: vec![bulb([0.0, -2.0, 0.0]), bulb([0.0, 200.0, 0.0]), bulb([0.0, 2.0, 0.0])], ..Layout::default() });
        assert_eq!(model.surfaces[0].count, 1);
        assert_eq!(model.links[0].light, 2);
    }

    #[test]
    fn a_beam_is_only_listed_where_it_shines() {
        let floor = Solid { faces: face::TOP, ..slab([0.0, -0.05, 0.0], [1.0, 0.05, 1.0]) };
        let count = |aim: Vec3| {
            let light = Light { beam: Some(Beam { aim, half: 0.35 }), ..bulb([0.0, 2.0, 0.0]) };
            Model::build(&Layout { solids: vec![floor], lights: vec![light], ..Layout::default() }).surfaces[0].count
        };
        assert_eq!((count([0.0, -1.0, 0.0]), count([1.0, 0.0, 0.0]), count([0.0, 1.0, 0.0])), (1, 0, 0));
        // Aimed past the middle of the patch, its edge still catches it.
        assert_eq!(count(normalize([1.0, -1.0, 0.0])), 1);
    }

    #[test]
    fn a_wide_light_counts_what_only_shades_part_of_it_and_is_never_wider_than_its_place() {
        let floor = Solid { faces: face::TOP, ..slab([0.0, -0.05, 0.0], [1.0, 0.05, 1.0]) };
        // Just outside every ray from the bulb's middle to the floor, and inside some from its side.
        let beside = slab([0.5, 1.5, 0.0], [0.2, 0.05, 0.2]);
        let shaded = |radius: f32, more: &[Solid]| {
            let solids = [&[floor, beside], more].concat();
            let model = Model::build(&Layout { solids, lights: vec![Light::bulb([0.0, 2.0, 0.0], radius, 1.0)], ..Layout::default() });
            (model.links[model.surfaces[0].first as usize].count, model.lights[0].width)
        };
        assert_eq!(shaded(0.01, &[]).0, 0);
        assert_eq!(shaded(0.5, &[]).0, 1);
        let under = slab([0.0, 2.2, 0.0], [2.0, 0.1, 2.0]);
        assert!((shaded(0.5, &[under]).1 - 0.05).abs() < 1e-4);
    }

    #[test]
    fn a_crowded_patch_keeps_its_strongest_lights() {
        let floor = Solid { faces: face::TOP, ..slab([0.0, -0.05, 0.0], [1.0, 0.05, 1.0]) };
        let lights = (0..MAX_LIGHTS_PER_SURFACE + 10).map(|i| bulb([0.0, 1.0 + i as f32 * 0.01, 0.0])).collect();
        let model = Model::build(&Layout { solids: vec![floor], lights, ..Layout::default() });
        assert_eq!((model.surfaces[0].count as usize, model.lights_left_out), (MAX_LIGHTS_PER_SURFACE, 10));
        assert_eq!(model.links[0].light, 0, "nearest first");
    }

    #[test]
    fn a_round_solid_does_not_shade_itself() {
        let ball = Solid { shape: Shape::Sphere, ..slab([0.0, 1.0, 0.0], [1.0, 1.0, 1.0]) };
        let above = slab([0.0, 2.5, 0.0], [0.3, 0.1, 0.3]);
        let model = Model::build(&Layout { solids: vec![ball, above], lights: vec![bulb([0.0, 4.0, 0.0])], ..Layout::default() });
        let link = model.links[model.surfaces[0].first as usize];
        assert_eq!(&model.blockers[link.first as usize..(link.first + link.count) as usize], [1]);
    }

    #[test]
    fn a_line_crosses_a_solid_when_a_point_of_it_is_inside() {
        let turned = [normalize([1.0, 0.0, 1.0]), [0.0, 1.0, 0.0], normalize([-1.0, 0.0, 1.0])];
        let mut seed = 3u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / 8_388_608.0 - 1.0
        };
        for shape in [Shape::Box, Shape::Cylinder, Shape::Sphere, Shape::Roof] {
            let solid = Solid { shape, axes: turned, ..slab([0.2, 0.1, 0.0], [0.7, 0.4, 0.5]) };
            let mut hits = 0;
            for _ in 0..500 {
                let (a, b): (Vec3, Vec3) = (std::array::from_fn(|_| random() * 1.5), std::array::from_fn(|_| random() * 1.5));
                let inside = (0..=400).filter(|i| solid.contains(add(a, scale(sub(b, a), *i as f32 / 400.0)))).count();
                // One step or none is a graze, which the steps can miss.
                if inside > 1 {
                    hits += 1;
                    assert!(solid.crosses(a, b), "{shape:?} {a:?} {b:?}");
                } else if inside == 0 {
                    let near = (0..=400).any(|i| Solid { half: scale(solid.half, 1.02), ..solid }.contains(add(a, scale(sub(b, a), i as f32 / 400.0))));
                    assert!(near || !solid.crosses(a, b), "{shape:?} {a:?} {b:?}");
                }
            }
            assert!(hits > 50, "{shape:?} {hits}");
        }
    }

    #[test]
    fn a_recessed_bulb_is_not_shut_in_by_what_holds_it() {
        let floor = Solid { faces: face::TOP, ..slab([0.0, -0.05, 0.0], [1.0, 0.05, 1.0]) };
        let ceiling = slab([0.0, 2.5, 0.0], [2.0, 0.1, 2.0]);
        let model = Model::build(&Layout { solids: vec![floor, ceiling], lights: vec![bulb([0.0, 2.45, 0.0])], ..Layout::default() });
        assert_eq!(model.links[model.surfaces[0].first as usize].count, 0);
    }
}
