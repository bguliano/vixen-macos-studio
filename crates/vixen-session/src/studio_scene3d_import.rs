//! Turns a scanned room into a 3D scene's items. Apple's RoomPlan, which many scanning apps export, names its parts ("Wall0",
//! "Door1", "Chair3"): those become ordinary walls, openings and furniture. Anything else is a mesh, and becomes one `model` item,
//! stood on the floor, squared to the plan and with its pictures made into paint at each corner.
//!
//! Checked against real RoomPlan exports: metres and y up, in any turn, the floor off zero; +z is the front of furniture and the
//! inside of a wall; the same room can be in one file up to three times, under `Mesh_grp`, `Parametric_grp` and `Model_grp`.
use super::{furniture, geometry::WALL};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use vixen_render::scene3d::{add, cross, dot, length, normalize, scale, sub, Mesh, Vec3};

/// The most triangles a model keeps. A scan with more is made coarser until it fits.
pub const MOST_TRIANGLES: usize = 200_000;
/// About how many a scan with few big ones is cut into, so its paint and light have corners to be at.
const FINE_TRIANGLES: f32 = 110_000.0;
/// The longest and shortest sides triangles are cut to, in metres.
const LONGEST: f32 = 0.10;
const SHORTEST: f32 = 0.03;
/// Dips in a scanned floor and bumps in its ceiling no bigger than this are the scanner's.
const UNEVEN: f32 = 0.15;

pub enum Paint {
    Plain([u8; 3]),
    /// Its place in [`Reading::pictures`].
    Picture(usize),
}

pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// Top row first, sRGB.
    pub colors: Vec<[u8; 3]>,
}

/// One mesh of a file.
pub struct Part {
    /// Its own name last, after those of everything it's in.
    pub names: Vec<String>,
    /// Takes `points` to where they are, in columns.
    pub matrix: [[f32; 4]; 4],
    pub points: Vec<Vec3>,
    pub normals: Option<Vec<Vec3>>,
    pub uv: Option<Vec<[f32; 2]>>,
    /// Linear.
    pub colors: Option<Vec<Vec3>>,
    pub faces: Vec<(Vec<[u32; 3]>, Paint)>,
}

/// What's in a file.
pub struct Reading {
    pub parts: Vec<Part>,
    pub pictures: Vec<Picture>,
    pub z_up: bool,
}

/// What an import puts in a scene. The middle of it is at x 0, z 0, and its floor at y 0.
pub struct Imported {
    pub objects: Vec<Value>,
    /// The scan, still to be saved: the one `model` in `objects` has no file yet.
    pub mesh: Option<Mesh>,
    pub notes: Vec<String>,
    /// A place to look from inside, and where to.
    pub inside: [Vec3; 2],
}

pub fn import(reading: &Reading, name: &str) -> Result<Imported, String> {
    let mut notes = Vec::new();
    let mut parts: Vec<Placed> = reading.parts.iter().map(|p| Placed::new(p, reading.z_up)).collect();
    parts.retain(|p| !p.points.is_empty() && p.points.iter().flatten().all(|v| v.is_finite()) && p.part.faces.iter().any(|f| !f.0.is_empty()));
    let (low, high) = around(parts.iter().flat_map(|p| &p.points)).ok_or("there are no surfaces in it")?;
    let widest = (0..3).map(|a| high[a] - low[a]).fold(0.0, f32::max);
    if widest < 1e-4 {
        return Err("there are no surfaces in it".into());
    }
    // The file's own unit doesn't come with it. Nobody scans a room 100 metres long, and an app that works in centimetres makes one so.
    let (by, unit) = if widest > 10_000.0 { (0.001, "millimetres") } else if widest > 100.0 { (0.01, "centimetres") } else { (1.0, "") };
    if by != 1.0 {
        notes.push(format!("At {} across it can't be in metres, so it was read as {unit}.", widest.round()));
        parts.iter_mut().flat_map(|p| &mut p.points).for_each(|p| *p = scale(*p, by));
    }
    if let Some(room) = room_plan(&parts, &mut notes) {
        return Ok(Imported { inside: room.1, objects: room.0, mesh: None, notes });
    }
    scan(&parts, &reading.pictures, name, notes)
}

fn around<'a>(points: impl Iterator<Item = &'a Vec3>) -> Option<(Vec3, Vec3)> {
    points.fold(None, |held, p| {
        let (l, h) = held.unwrap_or((*p, *p));
        Some((std::array::from_fn(|i| l[i].min(p[i])), std::array::from_fn(|i| h[i].max(p[i]))))
    })
}

/// A part with its points where they are in the file, y up.
struct Placed<'a> {
    part: &'a Part,
    points: Vec<Vec3>,
    /// Which way its own x, y and z go, unit length.
    axes: [Vec3; 3],
    /// It's a mirror image, so its triangles go round the other way.
    mirrored: bool,
}

impl Placed<'_> {
    fn new(part: &Part, z_up: bool) -> Placed<'_> {
        let up = |[x, y, z]: Vec3| if z_up { [x, z, -y] } else { [x, y, z] };
        let m = &part.matrix;
        let points = part.points.iter().map(|p| up(std::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r]))).collect();
        let columns: [Vec3; 3] = std::array::from_fn(|c| up([m[c][0], m[c][1], m[c][2]]));
        Placed { part, points, axes: columns.map(normalize), mirrored: dot(cross(columns[0], columns[1]), columns[2]) < 0.0 }
    }
}

// ----- turning on the plan

/// Turns a point about y, as an item's `rotation` does.
fn turned(p: Vec3, degrees: f32) -> Vec3 {
    let (s, c) = degrees.to_radians().sin_cos();
    [p[0] * c + p[2] * s, p[1], -p[0] * s + p[2] * c]
}

/// How far to turn everything so that lines at these angles, in degrees, each as strong as its weight, are square to the plan:
/// between -45 and 45. None when they go every way alike.
fn squaring(lines: impl Iterator<Item = (f32, f32)>) -> Option<f32> {
    let (mut x, mut y, mut all) = (0.0f64, 0.0f64, 0.0f64);
    for (angle, weight) in lines {
        // Four times the angle, so all four directions of a square count as one.
        let (s, c) = (f64::from(angle) * 4.0).to_radians().sin_cos();
        (x, y, all) = (x + c * f64::from(weight), y + s * f64::from(weight), all + f64::from(weight));
    }
    (all > 0.0 && x.hypot(y) > all * 0.12).then(|| (-y.atan2(x).to_degrees() / 4.0) as f32)
}

fn degrees_of(way: Vec3) -> f32 {
    way[0].atan2(way[2]).to_degrees()
}

/// Between -180 and 180.
fn angle(degrees: f32) -> f32 {
    let a = degrees.rem_euclid(360.0);
    if a > 180.0 { a - 360.0 } else { a }
}

fn tidy(v: f32) -> f64 {
    let v = (f64::from(v) * 1000.0).round() / 1000.0;
    if v == 0.0 { 0.0 } else { v }
}

// ----- RoomPlan

/// What RoomPlan calls things, what they become, and what they're then called.
const KNOWN: [(&str, &str, &str); 21] = [
    ("wall", "wall", "Wall"),
    ("floor", "floor", "Floor"),
    ("door", "opening", "Doorway"),
    ("window", "opening", "Window"),
    ("opening", "opening", "Opening"),
    ("storage", "cabinet", "Cabinet"),
    ("table", "table", "Table"),
    ("chair", "chair", "Chair"),
    ("sofa", "couch", "Couch"),
    ("bed", "bed", "Bed"),
    ("television", "tv", "TV"),
    ("refrigerator", "box", "Refrigerator"),
    ("stove", "box", "Stove"),
    ("oven", "box", "Oven"),
    ("dishwasher", "box", "Dishwasher"),
    ("washerdryer", "box", "Washer or Dryer"),
    ("sink", "box", "Sink"),
    ("toilet", "box", "Toilet"),
    ("bathtub", "box", "Bathtub"),
    ("fireplace", "box", "Fireplace"),
    ("stairs", "", "Stairs"),
];

/// `Chair12` or `Chair_12`: which of [`KNOWN`] it is.
fn known(name: &str) -> Option<usize> {
    let word = name.trim_end_matches(|c: char| c.is_ascii_digit());
    if word.len() == name.len() {
        return None;
    }
    let word = word.trim_end_matches('_').to_lowercase().replace('_', "");
    KNOWN.iter().position(|k| k.0 == word)
}

/// A thing of a room as a box that's upright, on the plan as it will be.
struct Boxed {
    known: usize,
    /// The middle of its base.
    at: Vec3,
    size: Vec3,
    /// Which way its front (+z) faces, in degrees.
    yaw: f32,
}

impl Boxed {
    /// Round some points: turned the way the part itself is, unless a box turned otherwise fits them much better.
    fn new(known: usize, points: &[Vec3], axes: &[Vec3; 3]) -> Boxed {
        let fit = |yaw: f32| {
            let (low, high) = around(points.iter().map(|p| turned(*p, -yaw)).collect::<Vec<_>>().iter()).unwrap_or_default();
            (low, high, (high[0] - low[0] + 0.01) * (high[2] - low[2] + 0.01))
        };
        // Whichever of its own directions is most nearly level, its front first.
        let level = [2, 0, 1].into_iter().find(|a| axes[*a][1].abs() < 0.2).unwrap_or(2);
        let own = degrees_of(axes[level]) - if level == 0 { 90.0 } else { 0.0 };
        let best = (0..90).map(|d| own + d as f32).min_by(|a, b| fit(*a).2.total_cmp(&fit(*b).2)).unwrap_or(own);
        let yaw = if fit(own).2 <= fit(best).2 * 1.05 { own } else { best };
        let (low, high, _) = fit(yaw);
        let middle = turned([(low[0] + high[0]) / 2.0, low[1], (low[2] + high[2]) / 2.0], yaw);
        Boxed { known, at: middle, size: sub(high, low), yaw: angle(yaw) }
    }

    fn is(&self, name: &str) -> bool {
        KNOWN[self.known].0 == name
    }

    fn turn(&mut self, degrees: f32) {
        self.at = turned(self.at, degrees);
        self.yaw = angle(self.yaw + degrees);
        // A hair off square is the scanner's.
        let square = (self.yaw / 90.0).round() * 90.0;
        if (self.yaw - square).abs() < 0.4 {
            self.yaw = angle(square);
        }
    }

    /// Lowest and highest x, then z, once it's all square to the plan.
    fn reach(&self) -> [[f32; 2]; 2] {
        let (s, c) = self.yaw.to_radians().sin_cos();
        let (x, z) = ((self.size[0] * c).abs() + (self.size[2] * s).abs(), (self.size[0] * s).abs() + (self.size[2] * c).abs());
        [[self.at[0] - x / 2.0, self.at[0] + x / 2.0], [self.at[2] - z / 2.0, self.at[2] + z / 2.0]]
    }
}

fn object(kind: &str, name: &str, at: Vec3, yaw: f32, size: Vec3) -> Value {
    json!({"kind": kind, "name": name, "position": at.map(tidy), "rotation": [0.0, tidy(yaw), 0.0], "size": size.map(|s| tidy(s.max(0.01)))})
}

/// The room's items and a view from inside, or None when this isn't a RoomPlan file.
fn room_plan(parts: &[Placed], notes: &mut Vec<String>) -> Option<(Vec<Value>, [Vec3; 2])> {
    // A thing can be of several meshes, all under its name.
    let mut found: Vec<(usize, String, Vec<&Placed>)> = Vec::new();
    for part in parts {
        let names = &part.part.names;
        let Some((depth, what)) = names.iter().enumerate().rev().find_map(|(i, n)| known(n).map(|k| (i, k))) else { continue };
        // The group round a mesh is often of the same name.
        let depth = if depth > 0 && names[depth - 1] == names[depth] { depth - 1 } else { depth };
        let path = names[..=depth].join("/");
        match found.iter_mut().find(|f| f.1 == path) {
            Some(f) => f.2.push(part),
            None => found.push((what, path, vec![part])),
        }
    }
    if found.iter().filter(|f| KNOWN[f.0].0 == "wall").count() < 2 {
        return None;
    }
    let mut things: Vec<(Boxed, &[&Placed])> = Vec::new();
    for (what, _, of) in &found {
        let points: Vec<Vec3> = of.iter().flat_map(|p| p.points.iter().copied()).collect();
        let next = Boxed::new(*what, &points, &of[0].axes);
        let middle = |b: &Boxed| add(b.at, [0.0, b.size[1] / 2.0, 0.0]);
        // The same thing again, from another of the file's groups. The first is the one most like what was scanned.
        let again = things.iter().any(|(b, _)| b.known == next.known && length(sub(middle(b), middle(&next))) < 0.12 && length(sub(b.size, next.size)) < 0.5);
        if !again {
            things.push((next, of));
        }
    }

    // Square to the plan by the walls, on the floor, and with the middle of the walls in the middle.
    let walls = |things: &[(Boxed, &[&Placed])]| things.iter().filter(|t| t.0.is("wall")).map(|t| (t.0.yaw, t.0.size[0].max(t.0.size[2]), t.0.at[1], t.0.reach())).collect::<Vec<_>>();
    let turn = squaring(walls(&things).iter().map(|w| (w.0, w.1))).unwrap_or(0.0);
    things.iter_mut().for_each(|t| t.0.turn(turn));
    let all = walls(&things);
    let floor = all.iter().map(|w| w.2).fold(f32::MAX, f32::min);
    let ends = [0, 1].map(|a| [all.iter().map(|w| w.3[a][0]).fold(f32::MAX, f32::min), all.iter().map(|w| w.3[a][1]).fold(f32::MIN, f32::max)]);
    let shift = [-(ends[0][0] + ends[0][1]) / 2.0, -floor, -(ends[1][0] + ends[1][1]) / 2.0];
    for (thing, _) in &mut things {
        thing.at = add(thing.at, shift);
        // Standing on the floor, near enough.
        if thing.at[1].abs() < 0.06 {
            thing.size[1] += thing.at[1];
            thing.at[1] = 0.0;
        }
    }

    let mut objects = Vec::new();
    let boxes = || things.iter().map(|t| &t.0);
    // The biggest open floor there is to stand on.
    let mut open = ends.map(|[l, h]| [l - (l + h) / 2.0, h - (l + h) / 2.0]);
    let plain = plain_room(&boxes().filter(|b| b.is("wall")).collect::<Vec<_>>());
    let whole = plain.is_some();
    if let Some((at, size)) = plain {
        objects.push(object("room", "Room", at, 0.0, size));
    } else {
        let place = |p: Vec3| add(turned(p, turn), shift);
        let floors: Vec<_> = things.iter().filter(|t| t.0.is("floor")).flat_map(|t| tiles(t.1, &place)).collect();
        let floors = if floors.is_empty() { vec![ends.map(|[l, h]| [l - (l + h) / 2.0, h - (l + h) / 2.0])] } else { floors };
        let area = |t: &[[f32; 2]; 2]| (t[0][1] - t[0][0]) * (t[1][1] - t[1][0]);
        open = floors.iter().copied().max_by(|a, b| area(a).total_cmp(&area(b))).unwrap_or(open);
        for [x, z] in floors {
            let at = [(x[0] + x[1]) / 2.0, 0.0, (z[0] + z[1]) / 2.0];
            let mut item = object("floor", "Floor", at, 0.0, [x[1] - x[0], WALL, z[1] - z[0]]);
            item["color"] = json!("#8A6B4A");
            objects.push(item);
        }
        notes.push("Room scans have no ceiling. Add one from the Add list if you want to see light on it.".into());
    }
    let mut stairs = false;
    for thing in boxes() {
        let (word, kind, name) = KNOWN[thing.known];
        let (mut at, mut size, mut yaw) = (thing.at, thing.size, thing.yaw);
        match word {
            "floor" => continue,
            "wall" if whole => continue,
            "stairs" => {
                stairs = true;
                continue;
            }
            "wall" => {
                // Along its own x, whichever way it was drawn.
                if size[0] < size[2] {
                    size.swap(0, 2);
                    yaw = angle(yaw + 90.0);
                }
                // A plane has no thickness: it gets some, behind its face.
                if size[2] < 0.02 {
                    at = add(at, turned([0.0, 0.0, -WALL / 2.0], yaw));
                    size[2] = WALL;
                } else if size[2] > 0.6 {
                    notes.push("A curved wall was made straight.".into());
                    size[2] = WALL;
                }
            }
            "door" | "window" | "opening" => {
                if size[0] < size[2] {
                    size.swap(0, 2);
                    yaw = angle(yaw + 90.0);
                }
                // Right through its wall, and the plaster on both sides.
                size[2] = 0.4;
            }
            _ => {}
        }
        let (kind, name) = match word {
            "sofa" if size[0] < 1.15 => ("armchair", "Armchair"),
            "storage" if size[1] > 1.2 && size[2] < 0.4 => ("shelves", "Shelves"),
            _ => (kind, name),
        };
        let mut item = object(kind, name, at, yaw, size);
        let color = furniture::of(kind).map(|f| f.color).or(match word {
            "refrigerator" | "sink" | "toilet" | "bathtub" | "dishwasher" | "washerdryer" => Some("#E4E4E0"),
            "stove" | "oven" => Some("#4A4C50"),
            _ => None,
        });
        if let Some(color) = color {
            item["color"] = json!(color);
        }
        objects.push(item);
    }
    if stairs {
        notes.push("Stairs were left out.".into());
    }
    // From whichever corner sees furthest before something is in the way.
    let blocked = |p: Vec3| boxes().any(|b| !b.is("floor") && p[1] < b.at[1] + b.size[1] && p[1] > b.at[1] && {
        let d = turned(sub(p, b.at), -b.yaw);
        d[0].abs() < b.size[0] / 2.0 + 0.1 && d[2].abs() < b.size[2] / 2.0 + 0.1
    });
    let clear = |[eye, to]: &[Vec3; 2]| (0..60).take_while(|i| !blocked(add(*eye, scale(sub(*to, *eye), *i as f32 / 60.0)))).count();
    let views = [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)].map(|corner| looking(open, 1.6, corner));
    let best = views.into_iter().rev().max_by_key(clear).unwrap_or(views[0]);
    Some((objects, best))
}

/// From near a corner of a floor (lowest and highest x, then z) at eye height, across to the other.
fn looking(floor: [[f32; 2]; 2], eye: f32, corner: (f32, f32)) -> [Vec3; 2] {
    let at = |a: usize, by: f32| (floor[a][0] + floor[a][1]) / 2.0 + (floor[a][1] - floor[a][0]) / 2.0 * by;
    [[at(0, corner.0 * 0.72), eye, at(1, corner.1 * 0.72)], [at(0, corner.0 * -0.5), eye * 0.6, at(1, corner.1 * -0.5)]]
}

/// Four walls square to the plan that shut in one rectangle are one `room`: easier to change, with a ceiling, and seen into from
/// outside. Its middle and its size inside.
fn plain_room(walls: &[&Boxed]) -> Option<(Vec3, Vec3)> {
    if walls.len() != 4 || walls.iter().any(|w| (w.yaw / 90.0 - (w.yaw / 90.0).round()).abs() > 0.02) {
        return None;
    }
    // The inside face of the wall on each side: left, right, back, front.
    let mut inside: [Option<f32>; 4] = [None; 4];
    let mut spans = Vec::new();
    for wall in walls {
        let reach = wall.reach();
        let along = usize::from(reach[0][1] - reach[0][0] < reach[1][1] - reach[1][0]);
        let thin = 1 - along;
        let low = reach[thin][0] + reach[thin][1] < 0.0;
        let side = &mut inside[thin * 2 + usize::from(!low)];
        if side.replace(reach[thin][usize::from(low)]).is_some() {
            return None;
        }
        spans.push((along, reach[along], wall.size[1]));
    }
    let [left, right, back, front] = [inside[0]?, inside[1]?, inside[2]?, inside[3]?];
    // Each goes from corner to corner, and they're all as high, near enough.
    let ends = [[left, right], [back, front]];
    let tall = spans.iter().map(|s| s.2).fold(0.0, f32::max);
    let shut = spans.iter().all(|(a, [l, h], high)| *l < ends[*a][0] + 0.3 && *h > ends[*a][1] - 0.3 && *high > tall - 0.25);
    (shut && right - left > 0.5 && front - back > 0.5 && walls.iter().all(|w| w.at[1].abs() < 0.1))
        .then(|| ([(left + right) / 2.0, 0.0, (back + front) / 2.0], [right - left, tall, front - back]))
}

/// A floor as rectangles square to the plan: just what it covers, when its own edges are square, or else all round it. Lowest and
/// highest x, then z.
fn tiles(parts: &[&Placed], place: &dyn Fn(Vec3) -> Vec3) -> Vec<[[f32; 2]; 2]> {
    let faces: Vec<[Vec3; 3]> = parts
        .iter()
        .flat_map(|p| p.part.faces.iter().flat_map(|f| &f.0).map(|t| t.map(|i| place(p.points[i as usize]))))
        .filter(|[a, b, c]| {
            let n = cross(sub(*b, *a), sub(*c, *a));
            n[1].abs() > length(n) * 0.9 && length(n) > 1e-6
        })
        .collect();
    let Some((low, high)) = around(faces.iter().flatten()) else { return Vec::new() };
    let whole = vec![[[low[0], high[0]], [low[2], high[2]]]];
    let edges = |a: usize| {
        let mut e: Vec<f32> = faces.iter().flatten().map(|p| p[a]).collect();
        e.sort_by(f32::total_cmp);
        e.dedup_by(|a, b| (*a - *b).abs() < 0.03);
        e
    };
    let (xs, zs) = (edges(0), edges(2));
    if xs.len() > 24 || zs.len() > 24 {
        return whole;
    }
    let covered = |x: f32, z: f32| {
        faces.iter().any(|f| {
            let side = |a: Vec3, b: Vec3| (b[0] - a[0]) * (z - a[2]) - (b[2] - a[2]) * (x - a[0]);
            let s = [side(f[0], f[1]), side(f[1], f[2]), side(f[2], f[0])];
            s.iter().all(|v| *v >= 0.0) || s.iter().all(|v| *v <= 0.0)
        })
    };
    let mut out: Vec<[[f32; 2]; 2]> = Vec::new();
    for z in zs.windows(2) {
        let mut row: Vec<[f32; 2]> = Vec::new();
        for x in xs.windows(2).filter(|x| covered((x[0] + x[1]) / 2.0, (z[0] + z[1]) / 2.0)) {
            match row.last_mut() {
                Some(last) if last[1] == x[0] => last[1] = x[1],
                _ => row.push([x[0], x[1]]),
            }
        }
        for x in row {
            // On from the row before, when it's as wide.
            match out.iter_mut().find(|t| t[0] == x && t[1][1] == z[0]) {
                Some(t) => t[1][1] = z[1],
                None => out.push([x, [z[0], z[1]]]),
            }
        }
    }
    if out.is_empty() || out.len() > 12 { whole } else { out }
}

// ----- scans

/// Triangles with paint at each corner while they're cut and joined.
struct Soup {
    points: Vec<Vec3>,
    /// Red, green and blue, and how much it counts for.
    paint: Vec<[f32; 4]>,
    triangles: Vec<[u32; 3]>,
}

fn normal(points: &[Vec3], t: &[u32; 3]) -> Vec3 {
    let [a, b, c] = t.map(|i| points[i as usize]);
    cross(sub(b, a), sub(c, a))
}

fn scan(parts: &[Placed], pictures: &[Picture], name: &str, mut notes: Vec<String>) -> Result<Imported, String> {
    let read: usize = parts.iter().flat_map(|p| &p.part.faces).map(|f| f.0.len()).sum();
    let area: f32 = parts.iter().flat_map(|p| p.part.faces.iter().flat_map(|f| &f.0).map(|t| length(normal(&p.points, t)) / 2.0)).sum();
    // A triangle whose sides are cut to under this is about a third of a square of it.
    let mut longest = (area / (FINE_TRIANGLES * 0.3)).sqrt().clamp(SHORTEST, LONGEST);
    let mut soup = loop {
        let mut soup = Soup { points: Vec::new(), paint: Vec::new(), triangles: Vec::new() };
        let fits = parts.iter().all(|p| soup.take(p, pictures, if read > MOST_TRIANGLES { f32::MAX } else { longest }));
        if fits {
            break soup;
        }
        longest *= 1.4;
    };
    soup.join(0.001, true);
    if soup.triangles.len() > MOST_TRIANGLES {
        let mut cell = 0.01;
        while soup.triangles.len() > MOST_TRIANGLES {
            soup.join(cell, false);
            cell *= 1.25;
        }
        notes.push(format!("The scan has {read} triangles, more than are drawn smoothly here, so it was made a little coarser ({}).", soup.triangles.len()));
    }
    if soup.triangles.is_empty() {
        return Err("there are no surfaces in it".into());
    }
    let (size, base) = soup.settle();
    let count = soup.triangles.len();
    let colors = soup.paint.iter().map(|c| [0, 1, 2].map(|i| if c[3] > 0.0 { (c[i] / c[3]).round().clamp(0.0, 255.0) as u8 } else { 200 })).collect();
    let mesh = Mesh::new(String::new(), soup.points, colors, soup.triangles).ok_or("its surfaces make no sense")?;
    let mut item = object("model", name, [0.0, base, 0.0], 0.0, size);
    item["model"] = json!({"triangles": count});
    Ok(Imported { objects: vec![item], mesh: Some(mesh), notes, inside: looking([0, 2].map(|a| [-size[a] / 2.0, size[a] / 2.0]), (size[1] * 0.65).min(1.6), (1.0, 1.0)) })
}

impl Soup {
    /// Adds a part, its sides cut until none is over `longest`, painted. False when that would be far too many.
    fn take(&mut self, placed: &Placed, pictures: &[Picture], longest: f32) -> bool {
        let part = placed.part;
        for (faces, paint) in &part.faces {
            let mut points = placed.points.clone();
            let mut uv = part.uv.clone().unwrap_or_default();
            let mut colors = part.colors.clone().unwrap_or_default();
            let mut triangles = faces.clone();
            if inside_out(placed, faces) {
                triangles.iter_mut().for_each(|t| t.swap(1, 2));
            }
            // Each pass halves the sides that are too long. Whether one is only depends on itself, so both its triangles agree.
            while longest < f32::MAX {
                let mut halves: HashMap<(u32, u32), u32> = HashMap::new();
                let mut next = Vec::with_capacity(triangles.len() * 2);
                for [a, b, c] in &triangles {
                    let mut half = |i: u32, j: u32| {
                        if length(sub(points[i as usize], points[j as usize])) <= longest {
                            return None;
                        }
                        Some(*halves.entry((i.min(j), i.max(j))).or_insert_with(|| {
                            let (i, j) = (i as usize, j as usize);
                            points.push(scale(add(points[i], points[j]), 0.5));
                            if !uv.is_empty() {
                                uv.push([0, 1].map(|a| (uv[i][a] + uv[j][a]) / 2.0));
                            }
                            if !colors.is_empty() {
                                colors.push(scale(add(colors[i], colors[j]), 0.5));
                            }
                            points.len() as u32 - 1
                        }))
                    };
                    let (a, b, c) = (*a, *b, *c);
                    match (half(a, b), half(b, c), half(c, a)) {
                        (None, None, None) => next.push([a, b, c]),
                        (Some(x), None, None) => next.extend([[a, x, c], [x, b, c]]),
                        (None, Some(x), None) => next.extend([[a, b, x], [a, x, c]]),
                        (None, None, Some(x)) => next.extend([[a, b, x], [x, b, c]]),
                        (Some(x), Some(y), None) => next.extend([[x, b, y], [a, x, y], [a, y, c]]),
                        (None, Some(x), Some(y)) => next.extend([[y, x, c], [a, b, x], [a, x, y]]),
                        (Some(x), None, Some(y)) => next.extend([[a, x, y], [x, b, c], [x, c, y]]),
                        (Some(x), Some(y), Some(z)) => next.extend([[a, x, z], [x, b, y], [z, y, c], [x, y, z]]),
                    }
                }
                triangles = next;
                if self.triangles.len() + triangles.len() > MOST_TRIANGLES {
                    return false;
                }
                if halves.is_empty() {
                    break;
                }
            }
            let base = self.points.len() as u32;
            self.paint.resize(self.points.len() + points.len(), [0.0; 4]);
            let picture = match paint {
                Paint::Picture(p) if uv.len() == points.len() => pictures.get(*p),
                _ => None,
            };
            let plain = match paint {
                Paint::Plain(c) => c.map(f32::from),
                Paint::Picture(_) => [200.0; 3],
            };
            for t in &triangles {
                // Looked up well inside the triangle, since what's past its edge in the picture can be anything.
                let weight = length(normal(&points, t)).max(1e-9);
                for n in 0..3 {
                    let color = match picture {
                        Some(p) => {
                            let at = |own: f32, next: f32| {
                                let share = [own, next, 1.0 - own - next];
                                let uv: [f32; 2] = std::array::from_fn(|a| (0..3).map(|k| uv[t[(n + k) % 3] as usize][a] * share[k]).sum());
                                p.at(uv)
                            };
                            let looks = [at(0.85, 0.075), at(0.6, 0.3), at(0.6, 0.1), at(0.5, 0.25)];
                            std::array::from_fn(|c| looks.iter().map(|l| l[c]).sum::<f32>() / 4.0)
                        }
                        None if colors.len() == points.len() => vixen_render::scene3d::encoded_rgb(colors[t[n] as usize]).map(f32::from),
                        None => plain,
                    };
                    let held = &mut self.paint[(base + t[n]) as usize];
                    (0..3).for_each(|c| held[c] += color[c] * weight);
                    held[3] += weight;
                }
            }
            self.points.append(&mut points);
            self.triangles.extend(triangles.iter().map(|t| t.map(|i| base + i)));
        }
        true
    }

    /// Makes one of all points in the same `cell`, and drops what that leaves of the triangles between them. With `apart`, points
    /// painted differently stay two, so a red wall doesn't run into the floor it stands on.
    fn join(&mut self, cell: f32, apart: bool) {
        let mut cells: HashMap<([i32; 3], u8), u32> = HashMap::new();
        let mut sums: Vec<(Vec3, f32, [f32; 4])> = Vec::new();
        let new: Vec<u32> = self
            .points
            .iter()
            .zip(&self.paint)
            .map(|(p, paint)| {
                let place = p.map(|v| (v / cell).round() as i32);
                let unlike = |held: &[f32; 4]| apart && (0..3).any(|c| (held[c] / held[3].max(1e-12) - paint[c] / paint[3].max(1e-12)).abs() > 25.0);
                let mut nth = 0;
                while nth < 7 && cells.get(&(place, nth)).is_some_and(|at| unlike(&sums[*at as usize].2)) {
                    nth += 1;
                }
                let at = *cells.entry((place, nth)).or_insert_with(|| {
                    sums.push(([0.0; 3], 0.0, [0.0; 4]));
                    sums.len() as u32 - 1
                });
                let held = &mut sums[at as usize];
                *held = (add(held.0, *p), held.1 + 1.0, std::array::from_fn(|i| held.2[i] + paint[i]));
                at
            })
            .collect();
        let points: Vec<Vec3> = sums.iter().map(|s| scale(s.0, 1.0 / s.1)).collect();
        let mut had = HashSet::new();
        self.triangles = self
            .triangles
            .iter()
            .map(|t| t.map(|i| new[i as usize]))
            .filter(|t| {
                let mut key = *t;
                // The same three the same way round are the same triangle; the other way round, its back.
                let first = (0..3).min_by_key(|i| t[*i]).unwrap_or(0);
                key.rotate_left(first);
                t[0] != t[1] && t[1] != t[2] && t[2] != t[0] && length(normal(&points, t)) > 1e-9 && had.insert(key)
            })
            .collect();
        self.points = points;
        self.paint = sums.into_iter().map(|s| s.2).collect();
        self.drop_unused();
    }

    fn drop_unused(&mut self) {
        let mut new = vec![u32::MAX; self.points.len()];
        let (mut points, mut paint) = (Vec::new(), Vec::new());
        for i in self.triangles.iter_mut().flatten() {
            let old = *i as usize;
            if new[old] == u32::MAX {
                new[old] = points.len() as u32;
                points.push(self.points[old]);
                paint.push(self.paint[old]);
            }
            *i = new[old];
        }
        (self.points, self.paint) = (points, paint);
    }

    /// Squares it to the plan and moves its middle over x 0, z 0, its lowest point at y 0. Its size, and how far under the floor (or, at
    /// 0, on it) its lowest point is.
    fn settle(&mut self) -> (Vec3, f32) {
        let faces: Vec<(Vec3, f32)> = self
            .triangles
            .iter()
            .map(|t| {
                let n = normal(&self.points, t);
                (normalize(n), t.iter().map(|i| self.points[*i as usize][1]).sum::<f32>() / 3.0)
            })
            .collect();
        let areas: Vec<f32> = self.triangles.iter().map(|t| length(normal(&self.points, t)) / 2.0).collect();
        let upright = faces.iter().zip(&areas).filter(|(f, _)| f.0[1].abs() < 0.3).map(|(f, a)| (degrees_of(f.0), *a));
        if let Some(turn) = squaring(upright) {
            self.points.iter_mut().for_each(|p| *p = turned(*p, turn));
        }
        let (low, high) = around(self.points.iter()).unwrap_or_default();
        // The biggest level surface near the bottom, and near the top.
        let level = |up: f32, from: f32, to: f32| {
            const STEP: f32 = 0.02;
            let mut bins = vec![(0.0f32, 0.0f32); ((to - from) / STEP) as usize + 1];
            for ((n, y), area) in faces.iter().zip(&areas) {
                if n[1] * up > 0.9 && *y >= from && *y <= to {
                    let bin = &mut bins[((y - from) / STEP) as usize];
                    *bin = (bin.0 + area, bin.1 + area * y);
                }
            }
            let near = |i: usize| bins[i.saturating_sub(2)..(i + 3).min(bins.len())].iter().fold((0.0, 0.0), |s, b| (s.0 + b.0, s.1 + b.1));
            let best = (0..bins.len()).map(near).fold(0.0, |m, b| b.0.max(m));
            // A table can be as big as a floor that's half hidden, but not lower.
            let ok = |i: &usize| best > 0.0 && near(*i).0 > best * 0.4;
            let at = if up > 0.0 { (0..bins.len()).find(ok) } else { (0..bins.len()).rev().find(ok) }?;
            // On to the top of that hump.
            let top = (at.saturating_sub(4)..(at + 5).min(bins.len())).max_by(|a, b| near(*a).0.total_cmp(&near(*b).0))?;
            Some(near(top).1 / near(top).0)
        };
        let middle = (low[1] + high[1]) / 2.0;
        let floor = level(1.0, low[1], middle);
        let ceiling = level(-1.0, middle, high[1]);
        let few = |out: &dyn Fn(&Vec3) -> bool| self.points.iter().filter(|p| out(p)).count() * 200 < self.points.len();
        // Level is where the floor is, not at the lowest speck under it.
        let bottom = floor.filter(|f| f - low[1] < UNEVEN || few(&|p| p[1] < f - UNEVEN)).unwrap_or(low[1]);
        let top = ceiling.filter(|c| high[1] - c < UNEVEN || few(&|p| p[1] > c + UNEVEN)).unwrap_or(high[1]);
        self.points.iter_mut().for_each(|p| p[1] = p[1].clamp(bottom, top));
        let (low, high) = around(self.points.iter()).unwrap_or_default();
        let to = [-(low[0] + high[0]) / 2.0, -low[1], -(low[2] + high[2]) / 2.0];
        self.points.iter_mut().for_each(|p| *p = add(*p, to));
        (sub(high, low), low[1] - floor.unwrap_or(low[1]))
    }
}

/// Whether most of these triangles go round the wrong way for the side they're seen from.
fn inside_out(placed: &Placed, faces: &[[u32; 3]]) -> bool {
    let Some(normals) = placed.part.normals.as_ref().filter(|n| n.len() == placed.part.points.len()) else { return placed.mirrored };
    // In the part's own space, where both are.
    let agree: f32 = faces
        .iter()
        .map(|t| {
            let n = normal(&placed.part.points, t);
            let given = t.iter().fold([0.0; 3], |s, i| add(s, normals[*i as usize]));
            if dot(n, given) >= 0.0 { length(n) } else { -length(n) }
        })
        .sum();
    (agree < 0.0) != placed.mirrored
}

impl Picture {
    /// The colour at a place given as USD does: from the bottom left, 0 to 1, and round again past that.
    fn at(&self, uv: [f32; 2]) -> [f32; 3] {
        let place = |v: f32, size: usize| ((v.rem_euclid(1.0) * size as f32) as usize).min(size - 1);
        let v = if uv[1] == 1.0 { 0.0 } else { 1.0 - uv[1] };
        self.colors[place(v, self.height) * self.width + if uv[0] == 1.0 { self.width - 1 } else { place(uv[0], self.width) }].map(f32::from)
    }
}

#[cfg(test)]
#[path = "studio_scene3d_import_tests.rs"]
mod tests;
