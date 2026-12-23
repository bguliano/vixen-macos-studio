//! A stored 3D scene as solids and lights: rooms become slabs, and openings are cut out of every wall-like slab they overlap.
use super::{check_item, furniture, models, props::{Prop, Props, LIGHT_EACH}};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;
use vixen_render::scene3d::{add, dot, face, linear_rgb, scale, sub, Beam, Camera, Dot, Layout, Light, Placed, Shape, Solid, Vec3, MAX_LIGHTS};

/// How thick a room's walls, floor and ceiling are, outside its inside size.
pub const WALL: f32 = 0.12;
/// How well an opening has to line up with a wall to cut it: the cosine of about 20 degrees.
const ALIGNED: f32 = 0.94;
/// The most lights of 2D props a scene draws.
pub const MAX_DOTS: usize = 60_000;

pub struct Compiled {
    /// The scene's own lights come first in its `lights`, then the glows of its panels.
    pub layout: Layout,
    /// What each of the scene's own lights is linked to.
    pub links: Vec<Option<Uuid>>,
    /// For each dot of `layout`: its element, which of the element's colours it shows when it's only one, and the glow it's part of.
    pub dots: Vec<(Option<Uuid>, Option<u16>, Option<u32>)>,
    /// Whose each of `layout`'s meshes is.
    pub models: Vec<String>,
    pub cameras: Vec<(String, Camera)>,
    /// `{id, problem}` for each item that was left out or does nothing.
    pub problems: Vec<Value>,
    /// The ids of openings that go through nothing.
    pub unused: Vec<String>,
    /// The corners of what there is to look at, the ground and sky apart.
    pub bounds: Option<(Vec3, Vec3)>,
}

fn vector(value: &Value) -> Vec3 {
    std::array::from_fn(|i| value[i].as_f64().unwrap_or(0.0) as f32)
}

/// The directions of an object's own x, y and z: turned about z, then x, then y.
pub(super) fn axes(rotation: Vec3) -> [Vec3; 3] {
    let [(sx, cx), (sy, cy), (sz, cz)] = rotation.map(|d| d.to_radians().sin_cos());
    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|v: Vec3| {
        let v = [v[0] * cz - v[1] * sz, v[0] * sz + v[1] * cz, v[2]];
        let v = [v[0], v[1] * cx - v[2] * sx, v[1] * sx + v[2] * cx];
        [v[0] * cy + v[2] * sy, v[1], -v[0] * sy + v[2] * cy]
    })
}

/// Which way a light's beam points and how wide it is, whole, in degrees. None shines all round.
pub(super) fn beam(light: &Value) -> Option<([f64; 3], f64)> {
    let wide = light["beam"].as_f64().filter(|b| *b > 0.0)?;
    let (turn, tilt) = (light["turn"].as_f64().unwrap_or(0.0).to_radians(), light["tilt"].as_f64().unwrap_or(-90.0).to_radians());
    Some(([turn.sin() * tilt.cos(), tilt.sin(), turn.cos() * tilt.cos()], wide))
}

fn color(item: &Value, key: &str, fallback: &str) -> Vec3 {
    let rgb = item[key].as_str().or(item["color"].as_str().filter(|_| fallback.is_empty())).unwrap_or(if fallback.is_empty() { "#A8A29A" } else { fallback });
    linear_rgb(super::parse_color(rgb).unwrap_or([168, 162, 154]))
}

struct Opening {
    id: Value,
    solid: Solid,
    used: bool,
}

/// A panel, once everything that could stand behind it is known.
struct Panel<'a> {
    item: &'a Value,
    prop: Arc<Prop>,
    axes: [Vec3; 3],
}

impl Compiled {
    /// Without what panels show and room models.
    pub fn new(scene: &Value) -> Compiled {
        Compiled::with(scene, None)
    }

    pub fn with(scene: &Value, props: Option<&Props>) -> Compiled {
        let mut problems = Vec::new();
        let mut good = |list: &str| -> Vec<Value> {
            let items = scene[list].as_array().map_or(&[][..], Vec::as_slice);
            items
                .iter()
                .filter(|item| match check_item(list, item) {
                    Ok(()) => true,
                    Err(why) => {
                        problems.push(json!({"id": item["id"], "problem": format!("Left out of the picture: {why}")}));
                        false
                    }
                })
                .cloned()
                .collect()
        };
        let (objects, lights, cameras) = (good("objects"), good("lights"), good("cameras"));

        let mut solids = Vec::new();
        let mut slabs = Vec::new();
        let mut openings = Vec::new();
        let mut panels: Vec<Panel> = Vec::new();
        let (mut meshes, mut models_shown) = (Vec::new(), Vec::new());
        let mut lost = Vec::new();
        let mut around: Option<(Vec3, Vec3)> = None;
        let mut include = |low: Vec3, high: Vec3| {
            let (l, h) = around.unwrap_or((low, high));
            around = Some((std::array::from_fn(|i| l[i].min(low[i])), std::array::from_fn(|i| h[i].max(high[i]))));
        };
        for item in &objects {
            let axes = axes(vector(&item["rotation"]));
            let (base, half) = (vector(&item["position"]), scale(vector(&item["size"]), 0.5));
            let kind = item["kind"].as_str().unwrap_or("");
            // `at` is measured in the object's own directions from its position.
            let place = |at: Vec3, half: Vec3, color: Vec3, faces: u8, shape: Shape| {
                let center = (0..3).fold(base, |p, a| add(p, scale(axes[a], at[a])));
                Solid { shape, center, axes, half, color, faces }
            };
            let paint = color(item, "color", "");
            match kind {
                "room" => {
                    let out = |part: &str| item["without"].as_array().is_some_and(|a| a.iter().any(|p| p == part));
                    let (t, [w, h, d]) = (WALL / 2.0, half);
                    // Only the inside faces are drawn, so the camera looks in from outside through whichever wall is nearest.
                    let floor = color(item, "floorColor", "#8A6B4A");
                    let ceiling = color(item, "ceilingColor", "#E8E6E0");
                    // The side walls run on behind the back and front ones. That end only blocks light: painted, it would show as dark
                    // specks along the corner. Where there's no wall to be behind, it's in sight and painted.
                    let [back, front] = ["back", "front"].map(|p| if out(p) { WALL } else { 0.0 });
                    let (middle, long) = ((front - back) / 2.0, d + (front + back) / 2.0);
                    for (side, x) in [("left", -w - t), ("right", w + t)] {
                        let ends = [("back", -d - t), ("front", d + t)].into_iter().filter(|(end, _)| !out(side) && !out(end));
                        slabs.extend(ends.map(|(_, z)| place([x, h, z], [t, h, t], paint, 0, Shape::Box)));
                    }
                    let parts = [
                        ("left", [-w - t, h, middle], [t, h, long], paint, face::RIGHT),
                        ("right", [w + t, h, middle], [t, h, long], paint, face::LEFT),
                        ("back", [0.0, h, -d - t], [w, h, t], paint, face::FRONT),
                        ("front", [0.0, h, d + t], [w, h, t], paint, face::BACK),
                        ("floor", [0.0, -t, 0.0], [w + WALL, t, d + WALL], floor, face::TOP),
                        ("ceiling", [0.0, 2.0 * h + t, 0.0], [w + WALL, t, d + WALL], ceiling, face::BOTTOM),
                    ];
                    slabs.extend(parts.into_iter().filter(|p| !out(p.0)).map(|(_, at, half, color, faces)| place(at, half, color, faces, Shape::Box)));
                }
                "wall" | "ceiling" => slabs.push(place([0.0, half[1], 0.0], half, paint, face::ALL, Shape::Box)),
                "floor" => slabs.push(place([0.0, -half[1], 0.0], half, paint, face::ALL, Shape::Box)),
                "ground" => solids.push(place([0.0, -half[1], 0.0], half, paint, face::TOP, Shape::Box)),
                "opening" => openings.push(Opening { id: item["id"].clone(), solid: place([0.0, half[1], 0.0], half, paint, 0, Shape::Box), used: false }),
                "cylinder" => solids.push(place([0.0, half[1], 0.0], half, paint, 0, Shape::Cylinder)),
                "roof" => solids.push(place([0.0, half[1], 0.0], half, paint, face::ALL, Shape::Roof)),
                "tree" => {
                    // A trunk under a round crown, its paint the leaves'.
                    let [w, h, d] = half;
                    solids.push(place([0.0, h * 0.35, 0.0], [w * 0.13, h * 0.35, d * 0.13], linear_rgb([92, 68, 51]), 0, Shape::Cylinder));
                    solids.push(place([0.0, h * 1.25, 0.0], [w, h * 0.75, d], paint, 0, Shape::Sphere));
                }
                "panel" => match props.map(|p| p.of(&item["prop"])) {
                    Some(Some(prop)) => panels.push(Panel { item, prop, axes }),
                    Some(None) => lost.push(json!({"id": item["id"], "problem": "The 2D prop this showed is gone from its preview. Choose another for it, or delete it."})),
                    None => {}
                },
                "model" => match props.map(|p| models::load(p.core, item["model"]["file"].as_str().unwrap_or(""))) {
                    Some(Ok(mesh)) => {
                        let (made, wanted) = (mesh.size(), scale(half, 2.0));
                        meshes.push(Placed { by: std::array::from_fn(|a| if made[a] > 1e-3 { wanted[a] / made[a] } else { 1.0 }), mesh, at: base, axes });
                        models_shown.push(item["id"].as_str().unwrap_or("").to_string());
                    }
                    Some(Err(why)) => lost.push(json!({"id": item["id"], "problem": why})),
                    None => {}
                },
                "sphere" => solids.push(place([0.0, half[1], 0.0], half, paint, 0, Shape::Sphere)),
                _ => match furniture::parts(kind, half, paint) {
                    Some(parts) => solids.extend(parts.into_iter().map(|(at, half, paint, shape)| place(at, half, paint, face::ALL, shape))),
                    None => solids.push(place([0.0, half[1], 0.0], half, paint, face::ALL, Shape::Box)),
                },
            }
            if !matches!(kind, "ground" | "opening") {
                let reach: Vec3 = std::array::from_fn(|i| (0..3).map(|a| (axes[a][i] * half[a]).abs()).sum());
                let middle = add(base, scale(axes[1], if kind == "floor" { -half[1] } else { half[1] }));
                include(sub(middle, reach), add(middle, reach));
            }
        }
        for slab in slabs {
            cut(&slab, &mut openings, &mut solids);
        }
        let unused: Vec<String> = openings.iter().filter(|o| !o.used).filter_map(|o| o.id.as_str().map(str::to_string)).collect();
        for opening in openings.iter().filter(|o| !o.used) {
            problems.push(json!({"id": opening.id, "problem": "This opening doesn't go through a wall, floor or ceiling, or isn't lined up with it, so it does nothing."}));
        }

        problems.extend(lost);

        let mut links = Vec::new();
        let mut lights: Vec<Light> = lights
            .iter()
            .map(|item| {
                links.push(item["elementId"].as_str().and_then(|e| Uuid::parse_str(e).ok()));
                let position = vector(&item["position"]);
                include(position, position);
                let bulb = Light::bulb(position, item["radius"].as_f64().unwrap_or(0.05) as f32, item["brightness"].as_f64().unwrap_or(1.0) as f32);
                Light { beam: beam(item).map(|(aim, wide)| Beam { aim: aim.map(|v| v as f32), half: (wide / 2.0).to_radians() as f32 }), ..bulb }
            })
            .collect();
        lights.truncate(MAX_LIGHTS);
        links.truncate(MAX_LIGHTS);
        let (mut dots, mut shown) = (Vec::new(), Vec::new());
        for panel in &panels {
            if shown.len() + panel.prop.dots.len() > MAX_DOTS {
                problems.push(json!({"id": panel.item["id"], "problem": format!("Left out of the picture: a 3D scene draws at most {MAX_DOTS} lights of 2D props.")}));
                continue;
            }
            panel.draw(&solids, &mut lights, &mut dots, &mut shown);
        }
        let cameras = cameras
            .iter()
            .map(|c| {
                let camera = Camera { eye: vector(&c["position"]), target: vector(&c["target"]), field_of_view: c["fieldOfView"].as_f64().unwrap_or(50.0) as f32 };
                (c["id"].as_str().unwrap_or("").to_string(), camera)
            })
            .collect();
        let ambient = scene["ambient"].as_f64().filter(|a| a.is_finite()).unwrap_or(0.15).clamp(0.0, 1.0) as f32;
        Compiled { dots: shown, layout: Layout { solids, meshes, lights, dots, ambient, night_sky: scene["sky"] == "night" }, links, models: models_shown, cameras, problems, unused, bounds: around }
    }

    /// How many colours a frame has.
    pub fn colors(&self) -> usize {
        self.layout.lights.len() + self.dots.len()
    }

    /// A view of everything, from the front, a little above.
    pub fn overview(&self) -> Camera {
        let (low, high) = self.bounds.unwrap_or(([-2.0, 0.0, -2.0], [2.0, 2.5, 2.0]));
        let field_of_view = 45.0f32;
        let target = scale(add(low, high), 0.5);
        let size = sub(high, low);
        let radius = (dot(size, size).sqrt() / 2.0).max(1.0);
        let distance = radius / (field_of_view.to_radians() / 2.0).sin() * 0.92;
        let (pitch, yaw) = (32f32.to_radians(), 20f32.to_radians());
        let eye = add(target, scale([yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()], distance));
        Camera { eye, target, field_of_view }
    }
}

impl Panel<'_> {
    /// Puts the prop's lights on the panel, and a few glows before it that light what's around as they do together.
    fn draw(&self, solids: &[Solid], lights: &mut Vec<Light>, dots: &mut Vec<Dot>, shown: &mut Vec<(Option<Uuid>, Option<u16>, Option<u32>)>) {
        let (base, size) = (vector(&self.item["position"]), vector(&self.item["size"]));
        let (w, h) = (size[0] / self.prop.size[0].max(1e-3), size[1] / self.prop.size[1].max(1e-3));
        let place = |x: f32, y: f32| add(base, add(scale(self.axes[0], x * w - size[0] / 2.0), scale(self.axes[1], y * h)));
        // About a glow a metre, so a tall tree lights the ground by its foot and the wall by its top.
        let cells = [size[0], size[1]].map(|s| (s / 0.9).ceil().clamp(1.0, 3.0));
        let cell = |dot: &super::props::Dot| {
            let [x, y] = std::array::from_fn(|a| (dot.at[a] / self.prop.size[a].max(1e-3) * cells[a]).floor().clamp(0.0, cells[a] - 1.0) as usize);
            y * 3 + x
        };
        let mut sums = [([0.0f32; 2], 0u32); 9];
        for dot in &self.prop.dots {
            let (at, count) = &mut sums[cell(dot)];
            *at = [at[0] + dot.at[0], at[1] + dot.at[1]];
            *count += 1;
        }
        let strength = LIGHT_EACH * self.item["brightness"].as_f64().unwrap_or(1.0) as f32;
        let wide = (size[0] / cells[0]).max(size[1] / cells[1]);
        // Before the panel by enough that a wall it hangs on is lit evenly, on whichever side isn't inside that wall.
        let out = (wide * 0.3).clamp(0.06, 0.35);
        let mut glows = [None; 9];
        for (glow, (at, count)) in glows.iter_mut().zip(sums) {
            if count == 0 || lights.len() >= MAX_LIGHTS {
                continue;
            }
            let from = place(at[0] / count as f32, at[1] / count as f32);
            let position = [out, -out].map(|o| add(from, scale(self.axes[2], o))).into_iter().find(|to| !solids.iter().any(|s| between(s, from, *to))).unwrap_or(from);
            *glow = Some(lights.len() as u32);
            lights.push(Light::glow(position, strength * count as f32, wide * 0.35));
        }
        for dot in &self.prop.dots {
            dots.push(Dot { position: place(dot.at[0], dot.at[1]), radius: dot.radius * w.min(h) });
            shown.push((dot.node, dot.slot, glows[cell(dot)]));
        }
    }
}

/// Whether a solid's box is anywhere between two points.
fn between(solid: &Solid, a: Vec3, b: Vec3) -> bool {
    let (mut near, mut far) = (0.0f32, 1.0f32);
    for axis in 0..3 {
        let (from, to) = (dot(sub(a, solid.center), solid.axes[axis]), dot(sub(b, solid.center), solid.axes[axis]));
        let (along, half) = (to - from, solid.half[axis]);
        if along.abs() < 1e-6 {
            if from.abs() >= half {
                return false;
            }
            continue;
        }
        let (t, u) = ((-half - from) / along, (half - from) / along);
        near = near.max(t.min(u));
        far = far.min(t.max(u));
    }
    near < far
}

/// Splits a slab round the openings through it: a grid at the openings' edges, less the cells inside one, with neighbours
/// joined back up. Edges facing an opening are drawn, so a doorway has sides.
fn cut(slab: &Solid, openings: &mut [Opening], out: &mut Vec<Solid>) {
    // The direction the slab is thin in, and the two it is flat in.
    let thin = (0..3).min_by(|a, b| slab.half[*a].total_cmp(&slab.half[*b])).unwrap();
    let (u, v) = ((thin + 1) % 3, (thin + 2) % 3);
    let mut holes: Vec<[f32; 4]> = Vec::new();
    for opening in openings.iter_mut() {
        let o = &opening.solid;
        let lined_up = (0..3).all(|a| (0..3).any(|b| dot(slab.axes[a], o.axes[b]).abs() > ALIGNED));
        if !lined_up {
            continue;
        }
        let offset = sub(o.center, slab.center);
        let at: Vec3 = std::array::from_fn(|a| dot(offset, slab.axes[a]));
        // Along whichever of its own directions lies closest to the slab's.
        let half: Vec3 = std::array::from_fn(|a| (0..3).max_by(|b, c| dot(slab.axes[a], o.axes[*b]).abs().total_cmp(&dot(slab.axes[a], o.axes[*c]).abs())).map_or(0.0, |b| o.half[b]));
        if at[thin].abs() >= slab.half[thin] + half[thin] {
            continue;
        }
        let hole = [(at[u] - half[u]).max(-slab.half[u]), (at[u] + half[u]).min(slab.half[u]), (at[v] - half[v]).max(-slab.half[v]), (at[v] + half[v]).min(slab.half[v])];
        if hole[1] - hole[0] > 1e-3 && hole[3] - hole[2] > 1e-3 {
            opening.used = true;
            holes.push(hole);
        }
    }
    if holes.is_empty() {
        out.push(*slab);
        return;
    }
    let edges = |axis: usize, from: usize| {
        let mut e: Vec<f32> = vec![-slab.half[axis], slab.half[axis]];
        e.extend(holes.iter().flat_map(|h| [h[from], h[from + 1]]));
        e.sort_by(f32::total_cmp);
        e.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
        e
    };
    let (us, vs) = (edges(u, 0), edges(v, 2));
    let (nu, nv) = (us.len() - 1, vs.len() - 1);
    let mut solid = vec![vec![true; nu]; nv];
    for (j, row) in solid.iter_mut().enumerate() {
        for (i, cell) in row.iter_mut().enumerate() {
            let (cu, cv) = ((us[i] + us[i + 1]) / 2.0, (vs[j] + vs[j + 1]) / 2.0);
            *cell = !holes.iter().any(|h| cu > h[0] && cu < h[1] && cv > h[2] && cv < h[3]);
        }
    }
    let bits = |axis: usize| (1u8 << (axis * 2), 2u8 << (axis * 2));
    let mut taken = vec![vec![false; nu]; nv];
    for j in 0..nv {
        for i in 0..nu {
            if !solid[j][i] || taken[j][i] {
                continue;
            }
            let free = |j: usize, i: usize, taken: &[Vec<bool>]| solid[j][i] && !taken[j][i];
            let mut right = i + 1;
            while right < nu && free(j, right, &taken) {
                right += 1;
            }
            let mut top = j + 1;
            while top < nv && (i..right).all(|c| free(top, c, &taken)) {
                top += 1;
            }
            for row in &mut taken[j..top] {
                row[i..right].fill(true);
            }
            let mut piece = *slab;
            piece.half[u] = (us[right] - us[i]) / 2.0;
            piece.half[v] = (vs[top] - vs[j]) / 2.0;
            piece.center = add(slab.center, add(scale(slab.axes[u], (us[right] + us[i]) / 2.0), scale(slab.axes[v], (vs[top] + vs[j]) / 2.0)));
            // An edge of the slab itself stays as it was; an inner one is drawn (against another piece it can't be seen).
            for (axis, first, last) in [(u, i == 0, right == nu), (v, j == 0, top == nv)] {
                let (low, high) = bits(axis);
                if !first {
                    piece.faces |= low;
                }
                if !last {
                    piece.faces |= high;
                }
            }
            out.push(piece);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wall_with(openings: Value) -> Compiled {
        let mut objects = vec![json!({"id":"w","name":"Wall","kind":"wall","position":[0,0,0],"size":[4,2.5,0.12]})];
        objects.extend(openings.as_array().unwrap().iter().cloned());
        Compiled::new(&json!({"objects": objects}))
    }

    /// Paint area of the wall's front, which is what's left after cutting.
    fn front(c: &Compiled) -> f32 {
        c.layout.solids.iter().map(|s| s.half[0] * s.half[1] * 4.0).sum()
    }

    #[test]
    fn openings_cut_exactly_their_size() {
        let door = json!({"id":"d","name":"Door","kind":"opening","position":[0,0,0],"size":[1,2,0.5]});
        let window = json!({"id":"o","name":"Window","kind":"opening","position":[1.4,1,0],"size":[0.6,0.8,0.5]});
        let c = wall_with(json!([door, window]));
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        assert!((front(&c) - (10.0 - 2.0 - 0.48)).abs() < 1e-3, "{}", front(&c));
        // The middle of each hole is clear of every piece.
        for p in [[0.0f32, 1.0], [1.4, 1.4]] {
            assert!(!c.layout.solids.iter().any(|s| (p[0] - s.center[0]).abs() < s.half[0] && (p[1] - s.center[1]).abs() < s.half[1]));
        }
        // Overlapping openings aren't cut twice.
        let c = wall_with(json!([{"id":"a","name":"A","kind":"opening","position":[0,0,0],"size":[1,2,0.5]}, {"id":"b","name":"B","kind":"opening","position":[0.5,0,0],"size":[1,2,0.5]}]));
        assert!((front(&c) - 7.0).abs() < 1e-3);
    }

    #[test]
    fn an_opening_turned_a_quarter_uses_its_other_side() {
        let c = wall_with(json!([{"id":"d","name":"Door","kind":"opening","position":[0,0,0],"rotation":[0,90,0],"size":[0.5,2,1]}]));
        assert!((front(&c) - 8.0).abs() < 1e-3, "{}", front(&c));
    }

    #[test]
    fn one_opening_goes_through_both_rooms_walls() {
        let room = |id: &str, x: f64| json!({"id":id,"name":id,"kind":"room","position":[x,0,0],"size":[4,2.5,4]});
        let c = Compiled::new(&json!({"objects":[room("a", -2.12), room("b", 2.12), {"id":"o","name":"Arch","kind":"opening","position":[0,0,0],"size":[0.5,2,1.5]}]}));
        // Straight through the archway, nothing is in the way; beside it, both walls are.
        let crossing = |z: f32| c.layout.solids.iter().filter(|s| s.center[0].abs() < 0.13 && s.half[0] < 0.1 && (1.0 - s.center[1]).abs() < s.half[1] && (z - s.center[2]).abs() < s.half[2]).count();
        assert_eq!((crossing(0.0), crossing(1.5)), (0, 2));
    }

    /// Side walls are painted as far as the inside corners, or to their ends where the room is open, and block light to their ends.
    #[test]
    fn side_walls_are_painted_only_where_they_can_be_seen() {
        for (without, painted) in [(json!([]), [-2.0, 2.0]), (json!(["back"]), [-2.0 - WALL, 2.0]), (json!(["back", "front"]), [-2.0 - WALL, 2.0 + WALL])] {
            let c = Compiled::new(&json!({"objects":[{"id":"r","name":"Room","kind":"room","position":[0,0,0],"size":[4,2.5,4],"without":without}]}));
            for side in [-1.0f32, 1.0] {
                let reach = |any: bool| {
                    let wall = c.layout.solids.iter().filter(|s| s.center[0] * side > 2.0 && s.half[0] < WALL && (any || s.faces != 0));
                    wall.fold([f32::MAX, f32::MIN], |[l, h], s| [l.min(s.center[2] - s.half[2]), h.max(s.center[2] + s.half[2])])
                };
                let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
                assert!(near(reach(false), painted), "{without} {:?}", reach(false));
                assert!(near(reach(true), [-2.0 - WALL, 2.0 + WALL]), "{without} {:?}", reach(true));
            }
        }
    }

    #[test]
    fn what_cannot_be_drawn_is_reported_and_the_rest_still_is() {
        let c = Compiled::new(&json!({"objects":[
            {"id":"bad","name":"Bad","kind":"box","position":[0,0],"size":[1,1,1]},
            {"id":"new","name":"New","kind":"hologram","position":[0,0,0],"size":[1,1,1]},
            {"id":"lost","name":"Lost","kind":"opening","position":[50,0,0],"size":[1,2,1]},
            {"id":"good","name":"Good","kind":"box","position":[0,0,0],"size":[1,1,1]}],
            "lights":"none","ambient":"dark"}));
        assert_eq!(c.layout.solids.len(), 1);
        assert_eq!(c.problems.iter().map(|p| p["id"].as_str().unwrap()).collect::<Vec<_>>(), ["bad", "new", "lost"]);
        assert!(Compiled::new(&json!(7)).layout.solids.is_empty());
    }
}
