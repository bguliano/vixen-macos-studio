//! Room models in the 3D preview: a scan's triangles, a tree of them to ask what's in the way of what, and the light at each
//! corner. What can be seen from where depends only on the layout, so it's found here once, on the CPU, and a playing show
//! only adds up a few colours for each corner on the GPU.
use super::{add, cross, dot, length, normalize, scale, sub, GpuLight, Light, Solid, Vec3};
use std::sync::{Arc, OnceLock};

/// Lights kept for each corner of a mesh, strongest first.
pub const MAX_LIGHTS_PER_CORNER: usize = 16;
/// What's this close to a light doesn't stand in its way: a bulb is usually put in the middle of the scanned lamp it stands for.
const ROUND_A_LIGHT: f32 = 0.18;
/// A scan's surface is uneven, and lies in the same place as the floor or wall it's put on.
const SLACK: f32 = 0.03;
/// Corners whose faces turn less than this against each other are smooth: the cosine of about 50 degrees.
const SMOOTH: f32 = 0.64;
/// A light adding less than this can't be seen.
const FAINT: f32 = 0.0008;

/// A model's triangles, its middle at x 0, z 0 and its lowest point at y 0. Made once and shared by everything that shows it.
#[derive(Debug)]
pub struct Mesh {
    /// The same name is the same model.
    name: String,
    points: Vec<Vec3>,
    /// Paint at each point, sRGB.
    colors: Vec<[u8; 3]>,
    triangles: Vec<[u32; 3]>,
    low: Vec3,
    high: Vec3,
    shaded: OnceLock<Shaded>,
    tree: OnceLock<Tree>,
}

/// Points as they're drawn: one for each way the surface faces there.
#[derive(Debug)]
struct Shaded {
    /// The point and its normal.
    corners: Vec<(u32, Vec3)>,
    indices: Vec<u32>,
}

impl PartialEq for Mesh {
    fn eq(&self, other: &Mesh) -> bool {
        self.name == other.name
    }
}

impl Mesh {
    /// None when a triangle names a point that isn't there, or a point is nowhere.
    pub fn new(name: String, points: Vec<Vec3>, colors: Vec<[u8; 3]>, triangles: Vec<[u32; 3]>) -> Option<Mesh> {
        let count = points.len() as u32;
        if triangles.is_empty() || colors.len() != points.len() || triangles.iter().flatten().any(|i| *i >= count) || points.iter().flatten().any(|v| !v.is_finite()) {
            return None;
        }
        let edge = |of: fn(f32, f32) -> f32, from: f32| std::array::from_fn(|a| points.iter().map(|p| p[a]).fold(from, of));
        let (low, high) = (edge(f32::min, f32::MAX), edge(f32::max, f32::MIN));
        Some(Mesh { name, points, colors, triangles, low, high, shaded: OnceLock::new(), tree: OnceLock::new() })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn points(&self) -> &[Vec3] {
        &self.points
    }
    pub fn colors(&self) -> &[[u8; 3]] {
        &self.colors
    }
    pub fn triangles(&self) -> &[[u32; 3]] {
        &self.triangles
    }
    pub fn size(&self) -> Vec3 {
        sub(self.high, self.low)
    }

    fn face(&self, triangle: usize) -> [Vec3; 3] {
        self.triangles[triangle].map(|i| self.points[i as usize])
    }

    fn shaded(&self) -> &Shaded {
        self.shaded.get_or_init(|| {
            // As long as each face is big, which is how much it counts for.
            let normals: Vec<Vec3> = (0..self.triangles.len())
                .map(|t| {
                    let [a, b, c] = self.face(t);
                    cross(sub(b, a), sub(c, a))
                })
                .collect();
            let units: Vec<Vec3> = normals.iter().map(|n| normalize(*n)).collect();
            let mut first = vec![0u32; self.points.len() + 1];
            for i in self.triangles.iter().flatten() {
                first[*i as usize + 1] += 1;
            }
            for i in 1..first.len() {
                first[i] += first[i - 1];
            }
            let mut next = first.clone();
            let mut faces = vec![0u32; self.triangles.len() * 3];
            for (t, triangle) in self.triangles.iter().enumerate() {
                for i in triangle {
                    faces[next[*i as usize] as usize] = t as u32;
                    next[*i as usize] += 1;
                }
            }
            let mut corners: Vec<(u32, Vec3)> = Vec::with_capacity(self.points.len());
            let mut indices = vec![0u32; self.triangles.len() * 3];
            for point in 0..self.points.len() {
                let around = &faces[first[point] as usize..first[point + 1] as usize];
                let own = corners.len();
                for t in around {
                    let sum = around.iter().filter(|o| dot(units[**o as usize], units[*t as usize]) > SMOOTH).fold([0.0; 3], |s, o| add(s, normals[*o as usize]));
                    let normal = if length(sum) > 1e-12 { normalize(sum) } else { units[*t as usize] };
                    let corner = corners[own..].iter().position(|c| dot(c.1, normal) > 0.995).map_or_else(
                        || {
                            corners.push((point as u32, normal));
                            corners.len() - 1
                        },
                        |n| own + n,
                    );
                    for (n, i) in self.triangles[*t as usize].iter().enumerate() {
                        if *i as usize == point {
                            indices[*t as usize * 3 + n] = corner as u32;
                        }
                    }
                }
            }
            Shaded { corners, indices }
        })
    }

    fn tree(&self) -> &Tree {
        self.tree.get_or_init(|| Tree::new(self))
    }

    /// Whether anything is between `a` and `b`, leaving out the first `from` and what's after `to` of the way.
    fn blocks(&self, a: Vec3, b: Vec3, from: f32, to: f32) -> bool {
        let way = sub(b, a);
        self.tree().walk(a, way, from, to, |t| meets(self.face(t), a, way).is_some_and(|(at, _)| at > from && at < to).then_some(0.0)).is_some()
    }

    /// How far along `way` from `a` the first face that's drawn from there is.
    fn first(&self, a: Vec3, way: Vec3) -> Option<f32> {
        self.tree().walk(a, way, 0.0, f32::MAX, |t| meets(self.face(t), a, way).filter(|(at, front)| *front && *at > 0.0).map(|(at, _)| at))
    }

    /// Where a level plane cuts it, as lines `[x, z, x, z]`: a plan of a scanned room. `y` is from its lowest point.
    fn section(&self, y: f32) -> Vec<[f32; 4]> {
        let mut lines = Vec::new();
        for t in 0..self.triangles.len() {
            let face = self.face(t);
            let mut cut = [[0.0; 2]; 3];
            let mut count = 0;
            for i in 0..3 {
                let (a, b) = (face[i], face[(i + 1) % 3]);
                if (a[1] < y) != (b[1] < y) {
                    let at = (y - a[1]) / (b[1] - a[1]);
                    cut[count] = [a[0] + (b[0] - a[0]) * at, a[2] + (b[2] - a[2]) * at];
                    count += 1;
                }
            }
            if count == 2 {
                lines.push([cut[0][0], cut[0][1], cut[1][0], cut[1][1]]);
            }
        }
        lines
    }
}

/// How far along `way` a line meets a triangle, and whether from its front.
fn meets([a, b, c]: [Vec3; 3], from: Vec3, way: Vec3) -> Option<(f32, bool)> {
    let (u, v) = (sub(b, a), sub(c, a));
    let p = cross(way, v);
    let det = dot(u, p);
    if det.abs() < 1e-14 {
        return None;
    }
    let to = sub(from, a);
    let s = dot(to, p) / det;
    if !(0.0..=1.0).contains(&s) {
        return None;
    }
    let q = cross(to, u);
    let t = dot(way, q) / det;
    (t >= 0.0 && s + t <= 1.0).then(|| (dot(v, q) / det, det > 0.0))
}

/// Boxes round boxes round a few triangles each.
#[derive(Debug)]
struct Tree {
    nodes: Vec<Node>,
    faces: Vec<u32>,
}

#[derive(Debug)]
struct Node {
    low: Vec3,
    high: Vec3,
    /// Its first triangle, or its second half: the first is the next node.
    at: u32,
    /// How many triangles; none has halves.
    count: u32,
}

impl Tree {
    fn new(mesh: &Mesh) -> Tree {
        let boxes: Vec<(Vec3, Vec3)> = (0..mesh.triangles.len())
            .map(|t| {
                let [a, b, c] = mesh.face(t);
                (std::array::from_fn(|i| a[i].min(b[i]).min(c[i])), std::array::from_fn(|i| a[i].max(b[i]).max(c[i])))
            })
            .collect();
        let mut tree = Tree { nodes: Vec::new(), faces: (0..mesh.triangles.len() as u32).collect() };
        tree.split(&boxes, 0, mesh.triangles.len());
        tree
    }

    fn split(&mut self, boxes: &[(Vec3, Vec3)], from: usize, to: usize) {
        let around = |faces: &[u32]| {
            faces.iter().fold(([f32::MAX; 3], [f32::MIN; 3]), |(l, h), f| {
                let (low, high) = boxes[*f as usize];
                (std::array::from_fn(|i| l[i].min(low[i])), std::array::from_fn(|i| h[i].max(high[i])))
            })
        };
        let (low, high) = around(&self.faces[from..to]);
        let node = self.nodes.len();
        self.nodes.push(Node { low, high, at: from as u32, count: (to - from) as u32 });
        if to - from <= 4 {
            return;
        }
        let size = sub(high, low);
        let axis = if size[0] >= size[1] && size[0] >= size[2] { 0 } else if size[1] >= size[2] { 1 } else { 2 };
        let middle = (from + to) / 2;
        let place = |f: &u32| boxes[*f as usize].0[axis] + boxes[*f as usize].1[axis];
        self.faces[from..to].select_nth_unstable_by(middle - from, |a, b| place(a).total_cmp(&place(b)));
        self.split(boxes, from, middle);
        let second = self.nodes.len() as u32;
        self.split(boxes, middle, to);
        (self.nodes[node].at, self.nodes[node].count) = (second, 0);
    }

    /// The nearest place `hit` gives between `from` and `to` along `way`. At 0 it stops looking, for when any will do.
    fn walk(&self, a: Vec3, way: Vec3, from: f32, to: f32, hit: impl Fn(usize) -> Option<f32>) -> Option<f32> {
        let over = way.map(|w| 1.0 / if w.abs() < 1e-12 { 1e-12f32.copysign(w) } else { w });
        let mut best: Option<f32> = None;
        // Halved each time, so this is deeper than any model goes.
        let mut stack = [0u32; 64];
        let mut left = 1;
        while left > 0 {
            left -= 1;
            let this = stack[left];
            let node = &self.nodes[this as usize];
            let (mut near, mut far) = (from, best.unwrap_or(to));
            for i in 0..3 {
                let (t, u) = ((node.low[i] - a[i]) * over[i], (node.high[i] - a[i]) * over[i]);
                near = near.max(t.min(u));
                far = far.min(t.max(u));
            }
            // A flat box is still a box.
            if near > far * 1.00001 + 1e-6 {
                continue;
            }
            if node.count == 0 {
                (stack[left], stack[left + 1]) = (node.at, this + 1);
                left += 2;
                continue;
            }
            for face in &self.faces[node.at as usize..(node.at + node.count) as usize] {
                if let Some(t) = hit(*face as usize) {
                    if t <= 0.0 {
                        return Some(0.0);
                    }
                    if best.is_none_or(|b| t < b) {
                        best = Some(t);
                    }
                }
            }
        }
        best
    }
}

/// A mesh where it stands in a scene.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub mesh: Arc<Mesh>,
    /// Where its middle at its lowest point is.
    pub at: Vec3,
    /// Its own x, y and z directions, unit length.
    pub axes: [Vec3; 3],
    /// How much bigger it is than it was made, along each.
    pub by: Vec3,
}

impl Placed {
    fn place(&self, p: Vec3) -> Vec3 {
        (0..3).fold(self.at, |to, a| add(to, scale(self.axes[a], p[a] * self.by[a])))
    }
    fn facing(&self, n: Vec3) -> Vec3 {
        normalize((0..3).fold([0.0; 3], |to, a| add(to, scale(self.axes[a], n[a] / self.by[a].max(1e-6)))))
    }
    fn own_way(&self, d: Vec3) -> Vec3 {
        std::array::from_fn(|a| dot(d, self.axes[a]) / self.by[a].max(1e-6))
    }

    /// The box round it, as a solid that's never drawn.
    pub fn bounds(&self) -> Solid {
        let (low, high) = (self.mesh.low, self.mesh.high);
        let half: Vec3 = std::array::from_fn(|a| ((high[a] - low[a]) / 2.0 * self.by[a]).max(1e-3));
        Solid { shape: super::Shape::Box, center: self.place(scale(add(low, high), 0.5)), axes: self.axes, half, color: [0.0; 3], faces: 0 }
    }

    /// Whether it's anywhere between a place and a light.
    pub(super) fn shades(&self, from: Vec3, light: Vec3) -> bool {
        let far = length(sub(light, from));
        if far <= ROUND_A_LIGHT + SLACK {
            return false;
        }
        let a = self.own_way(sub(from, self.at));
        self.mesh.blocks(a, add(a, self.own_way(sub(light, from))), SLACK / far, 1.0 - ROUND_A_LIGHT / far)
    }

    /// Where its walls and furniture are from above, as lines `[x, z, x, z]`: cut level at the height of a seat and of a window, or a small
    /// thing halfway up. At most `most`, the longest.
    pub fn section(&self, most: usize) -> Vec<[f32; 4]> {
        let tall = self.mesh.size()[1] * self.by[1];
        let heights = if tall > 1.8 { vec![0.35, 1.3] } else { vec![tall / 2.0] };
        let mut lines: Vec<[f32; 4]> = heights.iter().flat_map(|y| self.mesh.section(y / self.by[1].max(1e-6))).collect();
        let long = |l: &[f32; 4]| (l[0] - l[2]).hypot(l[1] - l[3]);
        if lines.len() > most {
            lines.select_nth_unstable_by(most, |a, b| long(b).total_cmp(&long(a)));
            lines.truncate(most);
        }
        let place = |x: f32, z: f32| self.place([x, 0.0, z]);
        lines.into_iter().map(|[a, b, c, d]| { let (p, q) = (place(a, b), place(c, d)); [p[0], p[2], q[0], q[2]] }).collect()
    }

    /// How far along `way` it's first seen from `eye`.
    pub fn seen(&self, eye: Vec3, way: Vec3) -> Option<f32> {
        self.mesh.first(self.own_way(sub(eye, self.at)), self.own_way(way))
    }

    /// Each drawn corner: where it is, the way it faces and its paint, linear. Then what they're corners of.
    pub(super) fn corners(&self) -> (Vec<(Vec3, Vec3, Vec3)>, &[u32]) {
        let shaded = self.mesh.shaded();
        let corners = shaded.corners.iter().map(|(p, n)| {
            let p = *p as usize;
            (self.place(self.mesh.points[p]), self.facing(*n), super::super::linear_rgb(self.mesh.colors[p]))
        });
        (corners.collect(), &shaded.indices)
    }
}

/// What one light adds to a corner, before its colour.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct Share {
    pub light: u32,
    pub strength: f32,
}

/// The lights of every corner of a placed mesh.
#[derive(Clone, Debug, Default)]
pub(crate) struct Lit {
    /// For each corner, how many of `shares` are its own, one corner after another.
    pub counts: Vec<u8>,
    pub shares: Vec<Share>,
}

/// Everything that decides how a mesh is lit.
pub(super) struct Around<'a> {
    pub lights: &'a [Light],
    pub gpu: &'a [GpuLight],
    pub solids: &'a [Solid],
    /// The solids each light is inside of, which don't shut it in.
    pub inside: &'a [Vec<u32>],
    pub meshes: &'a [Placed],
}

impl Around<'_> {
    /// How much of a light gets to a place, 0 to 1. `rays` look at that many points over it.
    fn seen(&self, light: usize, from: Vec3, rays: usize) -> f32 {
        let at = self.gpu[light].position;
        let to = normalize(sub(at, from));
        let side = normalize(cross(to, if to[1].abs() > 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] }));
        let up = cross(side, to);
        let width = self.gpu[light].width;
        let clear = (0..rays).filter(|i| {
            let end = if rays == 1 {
                at
            } else {
                let (s, c) = (*i as f32 / rays as f32 * std::f32::consts::TAU + 0.6).sin_cos();
                add(at, add(scale(side, c * width * 0.7), scale(up, s * width * 0.7)))
            };
            let solid = |(i, s): (usize, &Solid)| !self.inside[light].contains(&(i as u32)) && s.crosses(from, end) && !s.contains(from);
            !self.solids.iter().enumerate().any(solid) && !self.meshes.iter().any(|m| m.shades(from, end))
        });
        clear.count() as f32 / rays as f32
    }

    fn corner(&self, p: Vec3, normal: Vec3, near: &mut Vec<Share>, out: &mut Vec<Share>) -> u8 {
        near.clear();
        for (i, light) in self.gpu.iter().enumerate() {
            // As the shader has it for everything else (`surface_fs`).
            let to = sub(light.position, p);
            let d2 = dot(to, to);
            let reach = light.reach * light.reach;
            if d2 >= reach {
                continue;
            }
            let far = d2.max(1e-8).sqrt();
            let facing = (dot(normal, to) / far + 0.12) / 1.12;
            if facing <= 0.0 {
                continue;
            }
            let mut beam = 1.0;
            if light.edge > -1.5 {
                let along = -dot(light.aim, to) / far;
                let t = ((along - light.edge) / ((1.0 - light.edge) * 0.5)).clamp(0.0, 1.0);
                beam = t * t * (3.0 - 2.0 * t);
            }
            let fade = 1.0 - (d2 / reach) * (d2 / reach);
            let strength = light.brightness * facing * fade * fade * beam / (d2 + light.softness);
            if strength > FAINT {
                near.push(Share { light: i as u32, strength });
            }
        }
        near.sort_unstable_by(|a, b| b.strength.total_cmp(&a.strength).then(a.light.cmp(&b.light)));
        let from = add(p, scale(normal, 0.01));
        let had = out.len();
        for (nth, share) in near.iter().enumerate() {
            if out.len() - had == MAX_LIGHTS_PER_CORNER {
                break;
            }
            let wide = self.gpu[share.light as usize].width > 0.02 && nth < 4;
            let open = self.seen(share.light as usize, from, if wide { 4 } else { 1 });
            if open * share.strength > FAINT {
                out.push(Share { strength: share.strength * open, ..*share });
            }
        }
        (out.len() - had) as u8
    }

    /// Lights a mesh, on every core but only when nothing more pressing wants them. None once `stop` says so.
    pub(super) fn light(&self, corners: &[(Vec3, Vec3, Vec3)], stop: &(dyn Fn() -> bool + Sync)) -> Option<Lit> {
        if self.lights.is_empty() {
            return Some(Lit { counts: vec![0; corners.len()], shares: Vec::new() });
        }
        const AT_ONCE: usize = 2048;
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(corners.len().div_ceil(AT_ONCE)).max(1);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            let mut near = Vec::new();
            loop {
                let nth = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let from = nth * AT_ONCE;
                if from >= corners.len() || stop() {
                    return done;
                }
                let mut lit = Lit::default();
                for (p, normal, _) in &corners[from..corners.len().min(from + AT_ONCE)] {
                    let count = self.corner(*p, *normal, &mut near, &mut lit.shares);
                    lit.counts.push(count);
                }
                done.push((nth, lit));
            }
        };
        let mut parts: Vec<(usize, Lit)> = std::thread::scope(|scope| {
            let helpers: Vec<_> = (0..threads)
                .map(|_| {
                    scope.spawn(|| {
                        // SAFETY: only affects the calling thread.
                        unsafe { libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0) };
                        work()
                    })
                })
                .collect();
            helpers.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
        });
        if stop() || parts.len() != corners.len().div_ceil(AT_ONCE) {
            return None;
        }
        parts.sort_unstable_by_key(|p| p.0);
        let mut lit = Lit::default();
        for (_, mut part) in parts {
            lit.counts.append(&mut part.counts);
            lit.shares.append(&mut part.shares);
        }
        Some(lit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `cells` by `cells` sheet from -1 to 1 at height `y`, facing up.
    pub(crate) fn sheet(cells: u32, y: f32) -> Mesh {
        let points: Vec<Vec3> = (0..=cells).flat_map(|j| (0..=cells).map(move |i| [i as f32 / cells as f32 * 2.0 - 1.0, y, j as f32 / cells as f32 * 2.0 - 1.0])).collect();
        let row = cells + 1;
        let triangles = (0..cells).flat_map(|j| (0..cells).flat_map(move |i| { let a = j * row + i; [[a, a + row, a + 1], [a + 1, a + row, a + row + 1]] })).collect();
        Mesh::new(format!("sheet {cells} {y}"), points.clone(), vec![[200; 3]; points.len()], triangles).unwrap()
    }

    #[test]
    fn the_tree_finds_what_trying_every_triangle_does() {
        // Hills, so nothing is in line with the boxes.
        let mut mesh = sheet(24, 0.0);
        let points = mesh.points().iter().map(|p| [p[0], (p[0] * 7.0).sin() * 0.3 + (p[2] * 5.0).cos() * 0.2 + 0.5, p[2]]).collect();
        mesh = Mesh::new("hills".into(), points, mesh.colors.clone(), mesh.triangles.clone()).unwrap();
        let mut seed = 7u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / 8_388_608.0 - 1.0
        };
        let (mut hits, mut misses) = (0, 0);
        for _ in 0..2000 {
            let (a, b) = ([random() * 1.5, random() * 2.0, random() * 1.5], [random() * 1.5, random() * 2.0, random() * 1.5]);
            let way = sub(b, a);
            let all: Vec<(f32, bool)> = (0..mesh.triangles.len()).filter_map(|t| meets(mesh.face(t), a, way)).filter(|h| h.0 > 0.0).collect();
            let between = all.iter().any(|h| h.0 < 1.0);
            assert_eq!(mesh.blocks(a, b, 0.0, 1.0), between, "{a:?} {b:?}");
            let front = all.iter().filter(|h| h.1).map(|h| h.0).fold(f32::MAX, f32::min);
            assert_eq!(mesh.first(a, way), (front < f32::MAX).then_some(front), "{a:?} {b:?}");
            if between { hits += 1 } else { misses += 1 }
        }
        assert!(hits > 200 && misses > 200, "{hits} {misses}");
    }

    #[test]
    fn a_model_that_makes_no_sense_is_none() {
        let good = |points: Vec<Vec3>, triangles| Mesh::new("m".into(), points.clone(), vec![[0; 3]; points.len()], triangles).is_some();
        let points = vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        assert!(good(points.clone(), vec![[0, 1, 2]]));
        assert!(!good(points.clone(), vec![[0, 1, 3]]) && !good(points, vec![]));
        assert!(!good(vec![[0.0; 3], [f32::NAN, 0.0, 0.0], [0.0, 1.0, 0.0]], vec![[0, 1, 2]]));
    }

    #[test]
    fn a_crease_stays_sharp_and_a_curve_smooth() {
        // Two sheets meeting at a right angle along the z axis, and the same nearly flat.
        let fold = |down: f32| {
            let points = vec![[-1.0, 0.0, -1.0], [-1.0, 0.0, 1.0], [0.0, 0.0, -1.0], [0.0, 0.0, 1.0], [1.0 - down, -down, -1.0], [1.0 - down, -down, 1.0]];
            let mesh = Mesh::new("fold".into(), points, vec![[0; 3]; 6], vec![[0, 1, 2], [2, 1, 3], [2, 3, 4], [4, 3, 5]]).unwrap();
            mesh.shaded().corners.len()
        };
        assert_eq!((fold(1.0), fold(0.1)), (8, 6));
    }

    #[test]
    fn a_level_cut_gives_a_rooms_outline() {
        let points = vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [2.0, 2.0, 0.0], [0.0, 2.0, 0.0]];
        let wall = Mesh::new("wall".into(), points, vec![[0; 3]; 4], vec![[0, 1, 2], [0, 2, 3]]).unwrap();
        let long: f32 = wall.section(1.0).iter().map(|l| (l[0] - l[2]).hypot(l[1] - l[3])).sum();
        assert!((long - 2.0).abs() < 1e-5 && wall.section(3.0).is_empty());
    }
}
