//! Building a 3D scene by hand: `preview3d_add` puts in a ready-made piece where it makes sense, and `preview3d_arrange` moves,
//! resizes, turns, copies, removes, groups and links what's there. Everything that makes it easy is here, so the window and
//! agents get the same: doors keep to walls, edges line up, a room takes along what's in it.
//!
//! [`arrange`] is a function of the scene, so the window shows a drag by arranging a copy, and what it shows is what the edit
//! then does.
use super::{check_item, furniture, geometry, props::Prop};
use crate::app::AppCore;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;
use vixen_render::scene3d::{cross, normalize};

const WALL: f64 = geometry::WALL as f64;
/// How far from a wall a door still jumps to it.
const WALL_PULL: f64 = 1.5;
/// Lights this close to a room's ceiling hang from it, and follow it.
const HANGING: f64 = 0.6;
/// A box at least this big is a building, which doors, windows and roofs fit to.
const BUILDING: f64 = 2.0;
/// How far from a wall a panel jumps onto it. Less than a door, which has to be in one.
const HANG_PULL: f64 = 0.4;
/// How thick a panel is taken to be.
pub const PANEL: f64 = 0.04;
/// The piece that puts in props of a 2D preview. The window has a picker for it, not a row in the Add list.
pub const PROP: &str = "prop";
const WARM_WALL: &str = "#D8CFC0";
/// A spotlight's usual width, in degrees.
const BEAM: f64 = 45.0;
/// How far along a beam is drawn when it lands on nothing nearer, in metres.
const BEAM_SHOWN: f64 = 4.0;

pub struct Piece {
    pub id: &'static str,
    pub title: &'static str,
    /// An SF Symbol.
    pub symbol: &'static str,
    pub section: &'static str,
    pub label: &'static str,
    pub help: &'static str,
}

const fn piece(section: &'static str, id: &'static str, title: &'static str, symbol: &'static str, label: &'static str, help: &'static str) -> Piece {
    Piece { id, title, symbol, section, label, help }
}

/// What the window's Add list and `preview3d_add` offer.
pub const PIECES: [Piece; 28] = [
    piece("Lights", "ceiling_bulb", "Ceiling Bulb", "lightbulb", "Add Ceiling Bulb", "A bulb just under the ceiling"),
    piece("Lights", "lamp", "Lamp", "lamp.table", "Add Lamp", "A bulb on a stand, on the floor or a table"),
    piece("Lights", "light_row", "Row of Lights", "lightbulb.2", "Add Row of Lights", "Ten small lights in a line; along the eaves of a selected roof or building"),
    piece("Lights", "bulb", "Single Bulb", "circle.circle", "Add Bulb", "One bulb, to put anywhere"),
    piece("Lights", "spotlight", "Spotlight", "light.recessed", "Add Spotlight", "A light with a beam: down from the ceiling, or up at a selected building"),
    piece("Rooms", "room", "Room", "square", "Add Room", "Four walls, a floor and a ceiling, beside the room that's there"),
    piece("Rooms", "doorway", "Doorway", "door.left.hand.open", "Add Doorway", "Lets light through a wall. It keeps to the nearest wall"),
    piece("Rooms", "window", "Window", "window.vertical.closed", "Add Window", "A window in the nearest wall"),
    piece("Rooms", "archway", "Archway", "door.french.open", "Add Archway", "A wide opening between two rooms"),
    piece("Rooms", "wall", "Wall", "rectangle.portrait", "Add Wall", "One wall on its own"),
    piece("Rooms", "floor", "Floor", "square.bottomhalf.filled", "Add Floor", "A floor, deck or platform"),
    piece("Rooms", "ceiling", "Ceiling", "square.tophalf.filled", "Add Ceiling", "A ceiling or porch cover on its own"),
    piece("Furniture", "couch", "Couch", "sofa", "Add Couch", "Stands against a wall of the room"),
    piece("Furniture", "armchair", "Armchair", "chair.lounge", "Add Armchair", "One seat with arms"),
    piece("Furniture", "table", "Table", "table.furniture", "Add Table", "A table, a desk or, made lower, a coffee table"),
    piece("Furniture", "round_table", "Round Table", "circle.grid.cross", "Add Round Table", "A round table on one leg"),
    piece("Furniture", "chair", "Chair", "chair", "Add Chair", "Goes up to a selected table, each on a side of its own"),
    piece("Furniture", "bed", "Bed", "bed.double", "Add Bed", "Stands with its head to a wall"),
    piece("Furniture", "shelves", "Shelves", "books.vertical", "Add Shelves", "A bookcase against a wall"),
    piece("Furniture", "cabinet", "Cabinet", "cabinet", "Add Cabinet", "A kitchen counter, a sideboard or a dresser"),
    piece("Furniture", "tv", "TV", "tv", "Add TV", "On the selected table or cabinet, or against a wall"),
    piece("Outdoors", "ground", "Ground", "leaf", "Add Ground", "Grass for a yard. Turn on Night sky for outdoors"),
    piece("Outdoors", "house", "House", "house", "Add House", "A building with a roof, a door and two windows"),
    piece("Outdoors", "roof", "Roof", "triangle", "Add Roof", "A pitched roof, fitted to the building under it"),
    piece("Outdoors", "tree", "Tree", "tree", "Add Tree", "A tree or, made smaller, a bush"),
    piece("Shapes", "box", "Box", "cube", "Add Box", "A step, a shelf, a present: anything square"),
    piece("Shapes", "cylinder", "Cylinder", "cylinder", "Add Cylinder", "A post, a pot, a candle"),
    piece("Shapes", "ball", "Ball", "circle.fill", "Add Ball", "Anything round"),
];

pub fn pieces() -> Value {
    json!(PIECES.iter().map(|p| json!({"id": p.id, "title": p.title, "symbol": p.symbol, "section": p.section, "help": p.help})).collect::<Vec<_>>())
}

pub const ACTIONS: [&str; 9] = ["move", "resize", "turn", "duplicate", "remove", "group", "ungroup", "link", "aim"];
pub const EDGES: [&str; 5] = ["left", "right", "back", "front", "top"];

pub fn label(command: &str, args: &Value) -> &'static str {
    if command == "preview3d_add" {
        if args["piece"] == PROP {
            return if args.get("propId").is_some() { "Add 2D Prop" } else { "Add 2D Preview" };
        }
        return PIECES.iter().find(|p| p.id == args["piece"]).map_or("Add 3D Item", |p| p.label);
    }
    match args["action"].as_str() {
        Some("move") => "Move 3D Item",
        Some("resize") => "Resize 3D Item",
        Some("turn") => "Turn 3D Item",
        Some("duplicate") => "Duplicate 3D Item",
        Some("remove") => "Delete 3D Item",
        Some("group") => "Group 3D Items",
        Some("ungroup") => "Ungroup 3D Items",
        Some("link") => "Link 3D Light",
        Some("aim") => "Aim 3D Light",
        _ => "Edit 3D Scene",
    }
}

// ----- lengths in words

const FOOT: f64 = 0.3048;
const INCH: f64 = 0.0254;

/// A tenth of a millimetre, so the file doesn't fill up with rounding.
pub(super) fn tidy(v: f64) -> f64 {
    let v = (v * 1e4).round() / 1e4;
    if v == 0.0 { 0.0 } else { v }
}

fn metric(units: &str) -> bool {
    units == "metres"
}

/// What things snap to when nothing else is near: 3 inches or 5 cm.
fn grid(units: &str) -> f64 {
    if metric(units) { 0.05 } else { 3.0 * INCH }
}

/// `5' 6"` or `1.68 m`.
pub fn length_text(metres: f64, units: &str) -> String {
    if metric(units) {
        let text = format!("{:.2}", metres);
        return format!("{} m", if text == "-0.00" { "0.00" } else { &text });
    }
    let half_inches = (metres.abs() / INCH * 2.0).round();
    let sign = if metres < 0.0 && half_inches > 0.0 { "-" } else { "" };
    let (feet, inches) = ((half_inches / 24.0).floor(), (half_inches % 24.0) / 2.0);
    match (feet > 0.0, inches > 0.0) {
        (true, true) => format!("{sign}{feet}' {inches}\""),
        (true, false) => format!("{sign}{feet}'"),
        _ => format!("{sign}{inches}\""),
    }
}

/// The same for VoiceOver.
fn length_words(metres: f64, units: &str) -> String {
    if metric(units) {
        return format!("{} metres", tidy((metres * 100.0).round() / 100.0));
    }
    length_text(metres, units).replace("' ", " feet ").replace('\'', " feet").replace('"', " inches")
}

/// What someone types for a length: `5' 6"`, `5 ft 6`, `66 in`, `1.7 m`, `170cm`, or a bare number in the scene's units.
pub fn parse_length(text: &str, units: &str) -> Option<f64> {
    let text = text.trim().to_lowercase().replace(['’', '′'], "'").replace(['”', '″'], "\"").replace("''", "\"").replace(',', ".");
    let (sign, text) = text.strip_prefix(['-', '−']).map_or((1.0, text.as_str()), |t| (-1.0, t));
    let mut rest = text.trim_start();
    let mut total = 0.0;
    let mut last: Option<f64> = None;
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let number: f64 = rest[..end].parse().ok()?;
        rest = rest[end..].trim_start();
        let end = rest.find(|c: char| c.is_ascii_digit() || c == '.' || c.is_whitespace()).unwrap_or(rest.len());
        let unit = match rest[..end].trim_end_matches('.') {
            "'" | "ft" | "foot" | "feet" => FOOT,
            "\"" | "in" | "inch" | "inches" => INCH,
            "m" | "metre" | "metres" | "meter" | "meters" => 1.0,
            "cm" => 0.01,
            "mm" => 0.001,
            // After feet come inches; after metres, nothing.
            "" => match last {
                Some(FOOT) => INCH,
                Some(_) => return None,
                None if metric(units) => 1.0,
                None => FOOT,
            },
            _ => return None,
        };
        // Units only get smaller: 5' 6", not 6" 5'.
        if last.is_some_and(|l| unit >= l) {
            return None;
        }
        last = Some(unit);
        total += number * unit;
        rest = rest[end..].trim_start();
    }
    last.filter(|_| total.is_finite()).map(|_| sign * total)
}

// ----- items

/// One object or light, as arranging needs it.
#[derive(Clone, Debug)]
struct Item {
    id: String,
    name: String,
    /// The object's kind, or `light`.
    kind: String,
    group: Option<String>,
    at: [f64; 3],
    /// A light's is its bulb.
    size: [f64; 3],
    yaw: f64,
    /// How far its top leans to the front, in degrees. Only a panel's counts on the plan.
    lean: f64,
    /// Stands upright, so its sides are where the plan shows them.
    level: bool,
    /// A spotlight's: which way it points, and how wide, whole, in degrees.
    beam: Option<([f64; 3], f64)>,
}

fn numbers(value: &Value) -> [f64; 3] {
    std::array::from_fn(|i| value[i].as_f64().unwrap_or(0.0))
}

fn items(scene: &Value) -> Vec<Item> {
    let list = |list: &'static str| {
        let all = scene[list].as_array().map_or(&[][..], Vec::as_slice);
        all.iter().filter(move |item| check_item(list, item).is_ok()).map(move |item| {
            let turn = numbers(&item["rotation"]);
            let bulb = item["radius"].as_f64().unwrap_or(0.05) * 2.0;
            let light = list == "lights";
            Item {
                id: item["id"].as_str().unwrap_or("").into(),
                name: item["name"].as_str().unwrap_or("").into(),
                kind: if light { "light" } else { item["kind"].as_str().unwrap_or("box") }.into(),
                group: item["group"].as_str().map(str::to_string),
                at: numbers(&item["position"]),
                size: if light { [bulb; 3] } else { numbers(&item["size"]) },
                yaw: if light { item["turn"].as_f64().unwrap_or(0.0) } else { turn[1] },
                lean: if item["kind"] == "panel" { turn[0] } else { 0.0 },
                level: turn[0].abs() < 0.5 && turn[2].abs() < 0.5,
                beam: if light { geometry::beam(item) } else { None },
            }
        })
    };
    list("objects").chain(list("lights")).collect()
}

fn stored<'a>(scene: &'a mut Value, id: &str) -> Option<&'a mut Value> {
    let list = if scene["objects"].as_array().is_some_and(|a| a.iter().any(|i| i["id"] == id)) { "objects" } else { "lights" };
    scene[list].as_array_mut()?.iter_mut().find(|i| i["id"] == id)
}

fn write(scene: &mut Value, item: &Item) {
    let at = item.at.map(tidy);
    let Some(value) = stored(scene, &item.id) else { return };
    value["position"] = json!(at);
    if item.kind != "light" {
        value["size"] = json!(item.size.map(tidy));
        let turn = numbers(&value["rotation"]);
        if turn[1] != item.yaw {
            value["rotation"] = json!([turn[0], tidy(item.yaw), turn[2]]);
        }
    } else if item.beam.is_some() && value["turn"].as_f64().unwrap_or(0.0) != item.yaw {
        value["turn"] = json!(tidy(item.yaw));
    }
}

/// An item's own left-to-right and back-to-front directions on the plan, as x and z.
fn across(yaw: f64) -> [[f64; 2]; 2] {
    let (s, c) = yaw.to_radians().sin_cos();
    [[c, -s], [s, c]]
}

fn turned(d: [f64; 2], yaw: f64) -> [f64; 2] {
    let [x, z] = across(yaw);
    [d[0] * x[0] + d[1] * z[0], d[0] * x[1] + d[1] * z[1]]
}

impl Item {
    fn is(&self, kinds: &[&str]) -> bool {
        kinds.contains(&self.kind.as_str())
    }
    /// Half its width and depth on the plan: a room's with its walls, the inside without.
    fn half(&self, outside: bool) -> [f64; 2] {
        let wall = if self.kind == "room" && outside { WALL } else { 0.0 };
        [self.size[0] / 2.0 + wall, self.size[2] / 2.0 + wall]
    }
    /// How far back and front of its position it goes: a leaning panel further one way.
    fn deep(&self, outside: bool) -> [f64; 2] {
        let (d, over) = (self.half(outside)[1], self.size[1] * self.lean.to_radians().sin());
        [over.min(0.0) - d, over.max(0.0) + d]
    }
    /// Its outline on the plan, back left first and round clockwise.
    fn corners(&self, outside: bool) -> [[f64; 2]; 4] {
        let (w, [back, front]) = (self.half(outside)[0], self.deep(outside));
        [[-w, back], [w, back], [w, front], [-w, front]].map(|c| {
            let [x, z] = turned(c, self.yaw);
            [self.at[0] + x, self.at[2] + z]
        })
    }
    /// Lowest and highest x and z.
    fn reach(&self, outside: bool) -> [[f64; 2]; 2] {
        let corners = self.corners(outside);
        [0, 1].map(|a| [corners.iter().map(|c| c[a]).fold(f64::MAX, f64::min), corners.iter().map(|c| c[a]).fold(f64::MIN, f64::max)])
    }
    /// Lowest and highest point.
    fn heights(&self) -> [f64; 2] {
        match self.kind.as_str() {
            "floor" | "ground" => [self.at[1] - self.size[1], self.at[1]],
            "light" => [self.at[1] - self.size[1] / 2.0, self.at[1] + self.size[1] / 2.0],
            "panel" => {
                let up = self.size[1] * self.lean.to_radians().cos();
                [self.at[1] + up.min(0.0), self.at[1] + up.max(0.0)]
            }
            _ => [self.at[1], self.at[1] + self.size[1]],
        }
    }
    /// A plan point in the item's own directions, from its middle.
    fn local(&self, p: [f64; 2]) -> [f64; 2] {
        let d = [p[0] - self.at[0], p[1] - self.at[2]];
        across(self.yaw).map(|a| d[0] * a[0] + d[1] * a[1])
    }
    fn covers(&self, p: [f64; 2], outside: bool, slack: f64) -> bool {
        let (l, w, [back, front]) = (self.local(p), self.half(outside)[0], self.deep(outside));
        l[0].abs() <= w + slack && l[1] >= back - slack && l[1] <= front + slack
    }
    fn plan(&self) -> [f64; 2] {
        [self.at[0], self.at[2]]
    }
    /// Furniture that things stand on.
    fn top(&self) -> bool {
        furniture::of(&self.kind).is_some_and(|f| f.top)
    }
    /// A room, or a scan of one: things are in it.
    fn roomy(&self) -> bool {
        self.kind == "room" || self.kind == "model" && self.level && self.size[0].min(self.size[2]) >= BUILDING && self.size[1] >= 1.8
    }
    fn building(&self) -> bool {
        self.kind == "box" && self.level && self.size.iter().all(|s| *s >= BUILDING)
    }
}

/// One flat side doors and windows can go in.
struct Side<'a> {
    owner: &'a Item,
    middle: [f64; 2],
    along: [f64; 2],
    half: f64,
    /// A door's turn there.
    yaw: f64,
}

/// The sides of rooms (their walls' middles) and walls, or of buildings (their faces).
fn sides(items: &[Item], buildings: bool) -> Vec<Side<'_>> {
    let mut sides = Vec::new();
    for owner in items.iter().filter(|i| i.level) {
        let side = |d, half, turn| Side::of(owner, d, half, turn);
        let [w, d] = owner.half(false);
        match owner.kind.as_str() {
            "wall" if !buildings => sides.push(if w >= d { side([0.0, 0.0], w, 0.0) } else { side([0.0, 0.0], d, 90.0) }),
            "room" if !buildings => sides.extend([
                side([0.0, d + WALL / 2.0], w, 0.0),
                side([0.0, -d - WALL / 2.0], w, 0.0),
                side([-w - WALL / 2.0, 0.0], d, 90.0),
                side([w + WALL / 2.0, 0.0], d, 90.0),
            ]),
            "box" if buildings && owner.building() => {
                sides.extend([side([0.0, d], w, 0.0), side([0.0, -d], w, 180.0), side([-w, 0.0], d, -90.0), side([w, 0.0], d, 90.0)]);
            }
            _ => {}
        }
    }
    sides
}

/// What a panel hangs on, each turned the way it faces: the inside of a room's walls, back wall first, both sides of a wall,
/// and the outside of a building.
fn faces(items: &[Item]) -> Vec<Side<'_>> {
    let mut faces = Vec::new();
    for owner in items.iter().filter(|i| i.level) {
        let side = |d, half, turn| Side::of(owner, d, half, turn);
        let [w, d] = owner.half(false);
        match owner.kind.as_str() {
            "room" => faces.extend([side([0.0, -d], w, 0.0), side([-w, 0.0], d, 90.0), side([w, 0.0], d, -90.0), side([0.0, d], w, 180.0)]),
            "wall" if w >= d => faces.extend([side([0.0, d], w, 0.0), side([0.0, -d], w, 180.0)]),
            "wall" => faces.extend([side([w, 0.0], d, 90.0), side([-w, 0.0], d, -90.0)]),
            "box" if owner.building() => faces.extend([side([0.0, d], w, 0.0), side([-w, 0.0], d, -90.0), side([w, 0.0], d, 90.0), side([0.0, -d], w, 180.0)]),
            _ => {}
        }
    }
    faces
}

/// Hangs a panel at `t` along a side, flat against it, and no further along than the side goes.
fn hang_at(panel: &mut Item, side: &Side, t: f64) {
    let room = (side.half - panel.size[0] / 2.0).max(0.0);
    let ([x, z], out) = (side.point(t.clamp(-room, room)), across(side.yaw)[1]);
    // A hair off it, so nothing of the two is in the same place.
    let off = panel.size[2] / 2.0 + 0.002;
    panel.at = [x + out[0] * off, panel.at[1], z + out[1] * off];
    panel.yaw = angle(side.yaw);
}

/// Hangs a panel on the nearest of `sides` within reach, in the middle of it or a round distance from its end.
fn hang(panel: &mut Item, sides: &[Side], within: f64, step: f64) -> bool {
    let p = panel.plan();
    let nearest = sides.iter().map(|s| (s, s.nearest(p))).filter(|(_, (_, away))| *away <= within).min_by(|a, b| a.1 .1.total_cmp(&b.1 .1));
    let Some((side, (t, _))) = nearest.filter(|_| panel.level) else { return false };
    let half = panel.size[0] / 2.0;
    hang_at(panel, side, if t.abs() < step * 1.5 { 0.0 } else { ((t - half + side.half) / step).round() * step + half - side.half });
    true
}

impl<'a> Side<'a> {
    /// The side of `owner` whose middle is `d` from the owner's, in the owner's own directions.
    fn of(owner: &'a Item, d: [f64; 2], half: f64, turn: f64) -> Side<'a> {
        let [x, z] = turned(d, owner.yaw);
        Side { owner, middle: [owner.at[0] + x, owner.at[2] + z], along: across(owner.yaw + turn)[0], half, yaw: owner.yaw + turn }
    }
    /// How far along it the nearest point to `p` is, and how far away.
    fn nearest(&self, p: [f64; 2]) -> (f64, f64) {
        let d = [p[0] - self.middle[0], p[1] - self.middle[1]];
        let t = (d[0] * self.along[0] + d[1] * self.along[1]).clamp(-self.half, self.half);
        let off = [d[0] - t * self.along[0], d[1] - t * self.along[1]];
        (t, off[0].hypot(off[1]))
    }
    fn point(&self, t: f64) -> [f64; 2] {
        [self.middle[0] + t * self.along[0], self.middle[1] + t * self.along[1]]
    }
}

/// Puts an opening in the nearest side: its middle on the wall, turned with it, and wholly between the wall's ends.
fn glue(opening: &mut Item, sides: &[Side], within: f64, step: Option<f64>) -> bool {
    let p = opening.plan();
    let nearest = sides.iter().map(|s| (s, s.nearest(p))).filter(|(_, (_, away))| *away <= within).min_by(|a, b| a.1 .1.total_cmp(&b.1 .1));
    let Some((side, (mut t, _))) = nearest else { return false };
    // Its wide direction runs along the wall, whichever of its own that is.
    let wide = opening.size[0] >= opening.size[2];
    let half = opening.size[0].max(opening.size[2]) / 2.0;
    if let Some(step) = step {
        // In the middle of the wall, or a round distance from its end.
        let from_end = ((t - half + side.half) / step).round() * step;
        t = if t.abs() < step * 1.5 { 0.0 } else { from_end + half - side.half };
    }
    let room = (side.half - half).max(0.0);
    let [x, z] = side.point(t.clamp(-room, room));
    let (low, high) = (side.owner.at[1], side.owner.at[1] + side.owner.size[1]);
    opening.at = [x, opening.at[1].min(high - opening.size[1]).max(low), z];
    opening.yaw = angle(side.yaw + if wide { 0.0 } else { 90.0 });
    true
}

/// Between -180 and 180.
fn angle(degrees: f64) -> f64 {
    let a = degrees.rem_euclid(360.0);
    tidy(if a > 180.0 { a - 360.0 } else { a })
}

/// What goes along when `ids` move: everything in a room, the doors and windows in a wall, and the panels on a wall or building.
fn along(all: &[Item], ids: &BTreeSet<String>) -> BTreeSet<String> {
    let mut out = ids.clone();
    for owner in all.iter().filter(|i| ids.contains(&i.id) && (i.kind == "wall" || i.roomy()) || i.building()) {
        let slack = if owner.roomy() { 0.02 } else { 0.1 };
        let [low, high] = owner.heights();
        for item in all {
            let fits = match owner.kind.as_str() {
                "room" | "model" => !item.is(&["room", "model", "ground"]),
                "wall" => item.is(&["opening", "panel"]),
                _ => item.kind == "panel",
            };
            if fits && owner.covers(item.plan(), true, slack) && item.at[1] >= low - 0.2 && item.at[1] <= high + 0.2 {
                out.insert(item.id.clone());
            }
        }
    }
    out
}

/// The space all of `ids` take up on the plan.
fn reach_of<'a>(items: impl Iterator<Item = &'a Item>, outside: bool) -> Option<[[f64; 2]; 2]> {
    items.map(|i| i.reach(outside)).reduce(|a, b| [0, 1].map(|i| [a[i][0].min(b[i][0]), a[i][1].max(b[i][1])]))
}

/// What's being lined up, and so with what: rooms with rooms, bulbs with anything, and nothing else with a bulb.
#[derive(Copy, Clone, PartialEq)]
enum Lining {
    Rooms,
    Things,
    Lights,
}

impl Lining {
    fn of<'a>(mut items: impl Iterator<Item = &'a Item> + Clone) -> Lining {
        if items.clone().any(|i| i.kind == "room") {
            Lining::Rooms
        } else if items.all(|i| i.kind == "light") {
            Lining::Lights
        } else {
            Lining::Things
        }
    }
}

/// The smallest shift along axis `a` that brings one of `mine` to an edge or middle of what's still, and where that is.
fn line_up(mine: &[f64], still: &[&Item], a: usize, what: Lining, within: f64) -> Option<(f64, f64)> {
    let mut best: Option<(f64, f64)> = None;
    let fits = |i: &&&Item| match what {
        Lining::Rooms => i.is(&["room", "wall", "floor"]),
        Lining::Things => !i.is(&["ground", "opening", "light"]),
        Lining::Lights => !i.is(&["ground", "opening"]),
    };
    for item in still.iter().filter(fits) {
        let mut offer = |target: f64| {
            for m in mine {
                let shift = target - m;
                if shift.abs() <= within && best.is_none_or(|b| shift.abs() < b.0.abs()) {
                    best = Some((shift, target));
                }
            }
        };
        offer(item.at[a * 2]);
        if item.kind != "light" {
            // Rooms stand wall against wall; anything else stands against the inside.
            let [low, high] = item.reach(what == Lining::Rooms || item.kind != "room")[a];
            offer(low);
            offer(high);
        }
    }
    best
}

fn guide(a: usize, target: f64, around: [[f64; 2]; 2]) -> Value {
    let [low, high] = around[1 - a];
    if a == 0 { json!([target, low, target, high]) } else { json!([low, target, high, target]) }
}

fn ids_of(args: &Value) -> BTreeSet<String> {
    args["ids"].as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str).map(str::to_string).collect()
}

/// A name nothing else has: "Lamp", "Lamp 2" and so on.
fn fresh(name: &str, taken: &mut BTreeSet<String>) -> String {
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
    let base = if base.is_empty() { name } else { base };
    let found = if taken.contains(name) { (2..).map(|n| format!("{base} {n}")).find(|n| !taken.contains(n)).unwrap() } else { name.to_string() };
    taken.insert(found.clone());
    found
}

/// One `preview3d_arrange`, but for linking. Changes `scene` and says what it did: `{ids, guides, text}`.
pub fn arrange(scene: &mut Value, args: &Value) -> Result<Value, String> {
    let all = items(scene);
    let ids = ids_of(args);
    if ids.is_empty() {
        return Err("ids must name at least one object or light".into());
    }
    if let Some(id) = ids.iter().find(|id| !all.iter().any(|i| i.id == **id)) {
        return Err(format!("Nothing in this scene has the id {id}"));
    }
    let units = scene["units"].as_str().unwrap_or("feet").to_string();
    let snap = args["snap"].as_f64().unwrap_or(0.0);
    let by = numbers(&args["by"]);
    let need = |key: &str| args.get(key).map(|_| ()).ok_or(format!("{} needs {key}", args["action"].as_str().unwrap_or("")));
    let mut result = json!({"ids": ids, "guides": [], "text": ""});
    match args["action"].as_str().unwrap_or("") {
        "move" => {
            need("by")?;
            move_items(scene, &all, &ids, by, snap, &units, args["alone"] == true, &mut result);
        }
        "resize" => {
            let [id] = ids.iter().collect::<Vec<_>>()[..] else { return Err("resize takes one object".into()) };
            let item = all.iter().find(|i| i.id == *id).unwrap();
            if item.kind == "light" {
                return Err("A light has no sides to resize; change its radius with preview3d_edit".into());
            }
            resize(scene, &all, item, args, by, snap, &units, &mut result)?;
        }
        "turn" => {
            need("degrees")?;
            turn(scene, &all, &ids, args["degrees"].as_f64().unwrap_or(0.0), snap > 0.0, &mut result);
        }
        "duplicate" => duplicate(scene, &all, &ids, args.get("by").map(|_| by), &mut result),
        "remove" => remove(scene, &ids),
        "aim" => {
            need("at")?;
            aim(scene, &all, &ids, numbers(&args["at"]))?;
        }
        action @ ("group" | "ungroup") => {
            let group = Uuid::new_v4().to_string();
            for id in &ids {
                let Some(item) = stored(scene, id).and_then(Value::as_object_mut) else { continue };
                if action == "group" { item.insert("group".into(), json!(group)) } else { item.remove("group") };
            }
        }
        _ => return Err(format!("action must be one of {}", ACTIONS.join(", "))),
    }
    // Moved or grown out of range, or an item the arithmetic spoilt: nothing changes.
    for list in ["objects", "lights"] {
        for item in scene[list].as_array().map_or(&[][..], Vec::as_slice) {
            let id = item["id"].as_str().unwrap_or("");
            if all.iter().any(|i| i.id == id) {
                check_item(list, item).map_err(|e| format!("{}: {e}", item["name"].as_str().unwrap_or(id)))?;
            }
        }
    }
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn move_items(scene: &mut Value, all: &[Item], ids: &BTreeSet<String>, by: [f64; 3], snap: f64, units: &str, alone: bool, result: &mut Value) {
    let moving = if alone { ids.clone() } else { along(all, ids) };
    let still: Vec<&Item> = all.iter().filter(|i| !moving.contains(&i.id)).collect();
    let mut by = by;
    // One door keeps to the walls, whether or not it was asked to line up.
    if let [id] = ids.iter().collect::<Vec<_>>()[..] {
        let mut item = all.iter().find(|i| i.id == *id).unwrap().clone();
        if item.kind == "opening" {
            item.at = std::array::from_fn(|i| item.at[i] + by[i]);
            let step = (snap > 0.0).then(|| grid(units));
            if let (Some(step), true) = (step, by[1] != 0.0) {
                item.at[1] = (item.at[1] / step).round() * step;
            }
            if snap > 0.0 {
                glue(&mut item, &sides(all, false), WALL_PULL, step);
            }
            write(scene, &item);
            return;
        }
    }
    // One panel goes onto a wall it comes near, and off again when it's pulled away.
    if let ([id], true) = (&ids.iter().collect::<Vec<_>>()[..], snap >= 0.01) {
        let mut item = all.iter().find(|i| i.id == **id).unwrap().clone();
        item.at = std::array::from_fn(|i| item.at[i] + by[i]);
        let step = grid(units);
        if item.kind == "panel" && (by[0] != 0.0 || by[2] != 0.0) && hang(&mut item, &faces(all), HANG_PULL, step) {
            if by[1] != 0.0 {
                item.at[1] = (item.at[1] / step).round() * step;
            }
            write(scene, &item);
            return;
        }
    }
    let named = || all.iter().filter(|i| ids.contains(&i.id));
    let first = named().next().unwrap();
    if snap > 0.0 {
        let step = grid(units);
        let round = |v: f64| (v / step).round() * step;
        let what = Lining::of(named());
        if let Some(reach) = reach_of(named(), true) {
            let mut guides = Vec::new();
            for a in [0, 1] {
                let axis = a * 2;
                // Straight along one axis stays straight along it.
                if by[axis] == 0.0 {
                    continue;
                }
                let [low, high] = reach[a].map(|v| v + by[axis]);
                let middle = (low + high) / 2.0;
                // A bulb is where its middle is.
                let lines = if what == Lining::Lights { vec![middle] } else { vec![low, high, middle] };
                match line_up(&lines, &still, a, what, snap) {
                    Some((shift, target)) => {
                        by[axis] += shift;
                        guides.push((a, target));
                    }
                    None => by[axis] = round(first.at[axis] + by[axis]) - first.at[axis],
                }
            }
            let around = reach_of(named().chain(still.iter().copied().filter(|i| !i.is(&["ground"]))), true).unwrap_or(reach);
            result["guides"] = json!(guides.into_iter().map(|(a, target)| guide(a, target, around)).collect::<Vec<_>>());
        }
        if by[1] != 0.0 {
            by[1] = round(first.at[1] + by[1]) - first.at[1];
        }
    }
    for item in all.iter().filter(|i| moving.contains(&i.id)) {
        write(scene, &Item { at: std::array::from_fn(|i| item.at[i] + by[i]), ..item.clone() });
    }
    if by[1] != 0.0 {
        result["text"] = json!(format!("{} up", length_text(first.at[1] + by[1], units)));
    }
}

#[allow(clippy::too_many_arguments)]
fn resize(scene: &mut Value, all: &[Item], item: &Item, args: &Value, by: [f64; 3], snap: f64, units: &str, result: &mut Value) -> Result<(), String> {
    let least = if item.kind == "room" { 0.5 } else { 0.02 };
    let mut next = item.clone();
    if let Some(size) = args.get("size") {
        next.size = numbers(size);
        if next.size.iter().any(|s| *s < 0.005) {
            return Err("size must be at least 0.005 each way".into());
        }
    }
    let edges: Vec<&str> = args["edges"].as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str).collect();
    if edges.is_empty() && args.get("size").is_none() {
        return Err("resize needs size, or edges with by".into());
    }
    let step = grid(units);
    let axes = across(item.yaw);
    let still: Vec<&Item> = all.iter().filter(|i| i.id != item.id && i.kind != "light").collect();
    let mut guides = Vec::new();
    for edge in edges {
        let (axis, sign) = match edge {
            "left" => (0, -1.0),
            "right" => (0, 1.0),
            "back" => (2, -1.0),
            "front" => (2, 1.0),
            _ => (1, 1.0),
        };
        if axis == 1 {
            let grown = item.size[1] + by[1];
            next.size[1] = (if snap > 0.0 { (grown / step).round() * step } else { grown }).max(least);
            continue;
        }
        let d = axes[axis / 2];
        let mut grow = (by[0] * d[0] + by[2] * d[1]) * sign;
        if snap > 0.0 {
            // Where this edge would be on the plan, when it faces squarely along one of the plan's own directions.
            let facing = [0, 1].into_iter().find(|a| d[*a].abs() > 0.9999);
            let lined = facing.and_then(|a| {
                let out = sign * d[a].signum();
                let edge = item.reach(true)[a][usize::from(out > 0.0)] + grow * out;
                line_up(&[edge], &still, a, Lining::of(std::iter::once(item)), snap).map(|(shift, target)| (a, shift * out, target))
            });
            match lined {
                Some((a, shift, target)) => {
                    grow += shift;
                    guides.push((a, target));
                }
                None => grow = ((item.size[axis] + grow) / step).round() * step - item.size[axis],
            }
        }
        grow = grow.max(least - item.size[axis]);
        next.size[axis] = item.size[axis] + grow;
        // The other side stays put.
        next.at[0] += d[0] * grow / 2.0 * sign;
        next.at[2] += d[1] * grow / 2.0 * sign;
    }
    if item.kind == "model" {
        // A scan keeps its proportions.
        let by = [0, 1, 2].map(|a| next.size[a] / item.size[a]).into_iter().max_by(|a, b| (a - 1.0).abs().total_cmp(&(b - 1.0).abs())).unwrap_or(1.0);
        next.size = item.size.map(|s| s * by);
        if next.size.iter().any(|s| *s < 0.005) {
            return Err("That's too small".into());
        }
    }
    if item.kind == "panel" {
        // A picture keeps its shape: whichever way it was pulled, the other goes with it.
        let by = [0, 1].map(|a| next.size[a] / item.size[a]);
        let by = if (by[0] - 1.0).abs() >= (by[1] - 1.0).abs() { by[0] } else { by[1] };
        next.size = [item.size[0] * by, item.size[1] * by, item.size[2]];
        if next.size.iter().any(|s| *s < 0.005) {
            return Err("That's too small".into());
        }
    }
    write(scene, &next);
    follow(scene, all, item, &next);
    let around = next.reach(true);
    result["guides"] = json!(guides.into_iter().map(|(a, t)| guide(a, t, around)).collect::<Vec<_>>());
    result["text"] = json!(size_text(&next, units));
    Ok(())
}

/// Doors stay in a wall that moved, panels on it, and lights that hang from a ceiling stay just under it.
fn follow(scene: &mut Value, all: &[Item], before: &Item, after: &Item) {
    if !before.is(&["room", "wall"]) {
        return;
    }
    let (old, new) = (std::slice::from_ref(before), std::slice::from_ref(after));
    let (old_faces, new_faces) = (faces(old), faces(new));
    let (old, new) = (sides(old, false), sides(new, false));
    let raised = after.size[1] - before.size[1];
    for item in all {
        let mut item = item.clone();
        if item.kind == "opening" {
            let on = old.iter().position(|s| s.nearest(item.plan()).1 < 0.15 && angle(s.yaw - item.yaw).abs().rem_euclid(90.0) < 1.0 && item.at[1] < before.heights()[1]);
            let Some(on) = on.filter(|_| old.len() == new.len()) else { continue };
            // Back to where it was along the wall, as far as the wall still goes there.
            // One through two rooms' walls sits between them, off the middle of either.
            let was = item.plan();
            let on_wall = old[on].point(old[on].nearest(was).0);
            glue(&mut item, &new[on..=on], f64::MAX, None);
            item.at[0] += was[0] - on_wall[0];
            item.at[2] += was[1] - on_wall[1];
        } else if item.kind == "light" && before.kind == "room" && raised != 0.0 && before.covers(item.plan(), false, 0.0) {
            let below = before.heights()[1] - item.at[1];
            if !(0.0..=HANGING).contains(&below) {
                continue;
            }
            item.at[1] += raised;
        } else if item.kind == "panel" && item.level {
            let on = |s: &Side| s.nearest(item.plan()).1 < 0.1 && angle(s.yaw - item.yaw).abs() < 1.0;
            let Some(on) = old_faces.iter().position(on).filter(|_| old_faces.len() == new_faces.len()) else { continue };
            let (t, _) = old_faces[on].nearest(item.plan());
            hang_at(&mut item, &new_faces[on], t);
        } else {
            continue;
        }
        write(scene, &item);
    }
}

/// Points lights at a place. One that shone all round gets a beam.
fn aim(scene: &mut Value, all: &[Item], ids: &BTreeSet<String>, at: [f64; 3]) -> Result<(), String> {
    let lights: Vec<&Item> = all.iter().filter(|i| ids.contains(&i.id) && i.kind == "light").collect();
    if lights.is_empty() {
        return Err("Only a light can be aimed".into());
    }
    for item in lights {
        let [x, y, z]: [f64; 3] = std::array::from_fn(|i| at[i] - item.at[i]);
        let across = x.hypot(z);
        if across.hypot(y) < 0.01 {
            return Err(format!("{} is already there: aim it at something else", item.name));
        }
        let Some(light) = stored(scene, &item.id) else { continue };
        if item.beam.is_none() {
            light["beam"] = json!(BEAM);
        }
        // Straight up or down it keeps facing the way it did.
        if across > 1e-3 {
            light["turn"] = json!(angle(x.atan2(z).to_degrees()));
        }
        light["tilt"] = json!(tidy(y.atan2(across).to_degrees()));
    }
    Ok(())
}

fn turn(scene: &mut Value, all: &[Item], ids: &BTreeSet<String>, degrees: f64, snap: bool, result: &mut Value) {
    let moving = along(all, ids);
    let named: Vec<&Item> = all.iter().filter(|i| ids.contains(&i.id)).collect();
    let first = named.iter().find(|i| i.kind != "light").unwrap_or(&named[0]);
    let degrees = if snap { ((first.yaw + degrees) / 15.0).round() * 15.0 - first.yaw } else { degrees };
    let middle = match named[..] {
        [one] => one.plan(),
        _ => reach_of(named.iter().copied(), true).map_or(first.plan(), |r| r.map(|[l, h]| (l + h) / 2.0)),
    };
    for item in all.iter().filter(|i| moving.contains(&i.id)) {
        let [x, z] = turned([item.at[0] - middle[0], item.at[2] - middle[1]], degrees);
        write(scene, &Item { at: [middle[0] + x, item.at[1], middle[1] + z], yaw: angle(item.yaw + degrees), ..item.clone() });
    }
    result["text"] = json!(format!("{}°", angle(first.yaw + degrees)));
}

fn duplicate(scene: &mut Value, all: &[Item], ids: &BTreeSet<String>, by: Option<[f64; 3]>, result: &mut Value) {
    let copied = along(all, ids);
    let reach = reach_of(all.iter().filter(|i| ids.contains(&i.id)), true).unwrap_or_default();
    // Beside the original: a room wall to wall, anything else a hand's width off.
    let room = all.iter().any(|i| ids.contains(&i.id) && i.kind == "room");
    let by = by.unwrap_or([reach[0][1] - reach[0][0] + if room { 0.0 } else { 0.25 }, 0.0, 0.0]);
    let mut taken: BTreeSet<String> = all.iter().map(|i| i.name.clone()).collect();
    let mut groups = std::collections::BTreeMap::new();
    let mut made = Vec::new();
    for item in all.iter().filter(|i| copied.contains(&i.id)) {
        let list = if item.kind == "light" { "lights" } else { "objects" };
        let mut copy = stored(scene, &item.id).unwrap().clone();
        let id = Uuid::new_v4().to_string();
        copy["id"] = json!(id);
        copy["name"] = json!(fresh(&item.name, &mut taken));
        copy["position"] = json!(std::array::from_fn::<f64, 3, _>(|i| tidy(item.at[i] + by[i])));
        if let Some(group) = &item.group {
            copy["group"] = json!(groups.entry(group.clone()).or_insert_with(|| Uuid::new_v4().to_string()));
        }
        scene[list].as_array_mut().unwrap().push(copy);
        if ids.contains(&item.id) {
            made.push(id);
        }
    }
    result["ids"] = json!(made);
}

/// Also takes away the doors and windows that are left in no wall.
fn remove(scene: &mut Value, ids: &BTreeSet<String>) {
    let lost = |scene: &Value| -> BTreeSet<String> { geometry::Compiled::new(scene).unused.into_iter().collect() };
    let had = lost(scene);
    let mut drop_all = |gone: &BTreeSet<String>| {
        for list in ["objects", "lights"] {
            if let Some(all) = scene[list].as_array_mut() {
                all.retain(|i| i["id"].as_str().is_none_or(|id| !gone.contains(id)));
            }
        }
        lost(scene)
    };
    let left: BTreeSet<String> = drop_all(ids).difference(&had).cloned().collect();
    if !left.is_empty() {
        drop_all(&left);
    }
}

/// Links lights to an element, or to a group's lights one each, in order, when there are several of both.
pub fn link(core: &AppCore, scene: &mut Value, args: &Value) -> Result<Value, String> {
    let ids = ids_of(args);
    let element = args["elementId"].as_str().ok_or("link needs elementId; empty unlinks")?;
    let mut lights: Vec<&mut Value> = scene["lights"].as_array_mut().map_or(Vec::new(), |a| a.iter_mut().filter(|l| l["id"].as_str().is_some_and(|id| ids.contains(id))).collect());
    if lights.is_empty() {
        return Err("ids must name at least one light".into());
    }
    if element.is_empty() {
        lights.iter_mut().filter_map(|l| l.as_object_mut()).for_each(|l| drop(l.remove("elementId")));
        return Ok(json!({"ids": ids}));
    }
    let system = core.system.read();
    let tree = &system.tree;
    let node = Uuid::parse_str(element).ok().and_then(|id| tree.find(&id)).ok_or(format!("no element {element} in this display"))?;
    let leaves = tree.leaves(node);
    let count = lights.len();
    for (i, light) in lights.into_iter().enumerate() {
        let each = count > 1 && leaves.len() > 1;
        // Spread evenly over a longer string; a shorter one starts again.
        let leaf = if leaves.len() >= count { i * leaves.len() / count } else { i % leaves.len().max(1) };
        light["elementId"] = json!(if each { tree.node(leaves[leaf]).id.to_string() } else { element.to_string() });
    }
    Ok(json!({"ids": ids}))
}

// ----- adding

fn object(kind: &str, name: &str, at: [f64; 3], size: [f64; 3], color: &str) -> Value {
    json!({"kind": kind, "name": name, "position": at, "rotation": [0.0, 0.0, 0.0], "size": size, "color": color})
}

fn bulb(name: &str, at: [f64; 3], radius: f64, brightness: f64) -> Value {
    json!({"name": name, "position": at, "radius": radius, "brightness": brightness})
}

/// What something new isn't put in the middle of.
const STANDING: [&str; 17] = [
    "box", "cylinder", "sphere", "tree", "wall", "floor", "ceiling", "light", "couch", "armchair", "chair", "table", "round_table", "bed", "shelves", "cabinet", "tv",
];

/// Whether two things would stand in each other on the plan, and at the same height.
fn collide(a: &Item, b: &Item) -> bool {
    let ([ax, az], [bx, bz]) = (a.reach(true), b.reach(true));
    let ([al, ah], [bl, bh]) = (a.heights(), b.heights());
    const TOUCH: f64 = 0.01;
    let apart = |a: [f64; 2], b: [f64; 2]| a[0] > b[1] - TOUCH || a[1] < b[0] + TOUCH;
    !(apart(ax, bx) || apart(az, bz) || apart([al, ah], [bl, bh]))
}

/// Where a new piece of furniture goes: where it's dropped, up to a table (a chair), on a table or cabinet (a TV), with its back to
/// a wall of the room, or None for wherever there's space.
fn furnish(all: &[Item], item: &Item, wall: bool, near: Option<&Item>, dropped: Option<[f64; 2]>, step: f64) -> Option<Item> {
    let faces = faces(all);
    let rooms = || all.iter().filter(|i| i.kind == "room" && i.level);
    let blocks = |i: &Item| !i.is(&["room", "model", "ground", "floor", "ceiling", "roof", "light", "panel", "wall"]);
    let clear = |new: &Item| !all.iter().any(|i| blocks(i) && collide(new, i));
    let mut item = item.clone();
    if let Some(p) = dropped {
        item.at = [p[0], rooms().find(|r| r.covers(p, false, 0.0)).map_or(0.0, |r| r.at[1]), p[1]];
        let within = HANG_PULL + item.size[2] / 2.0;
        return (wall && hang(&mut item, &faces, within, step)).then_some(item);
    }
    if item.kind == "tv" {
        if let Some(on) = near.filter(|n| n.top() && n.level) {
            return Some(Item { at: [on.at[0], on.heights()[1], on.at[2]], yaw: on.yaw, ..item });
        }
    }
    if item.kind == "chair" {
        // The chosen table, or the one the chosen chair is at.
        let table = near.and_then(|n| if n.is(&["table", "round_table"]) { Some(n) } else { all.iter().find(|t| n.kind == "chair" && t.is(&["table", "round_table"]) && t.covers(n.plan(), true, 0.6)) })?;
        let [w, d] = table.half(false);
        // Its seat a little way under.
        let out = item.size[2] / 2.0 - 0.12;
        let along = if table.kind == "table" && w > 0.6 { w / 2.0 } else { 0.0 };
        let places = [(-along, -d - out, 0.0), (-along, d + out, 180.0), (along, -d - out, 0.0), (along, d + out, 180.0), (-w - out, 0.0, 90.0), (w + out, 0.0, -90.0)];
        return places
            .map(|(x, z, yaw)| {
                let [x, z] = turned([x, z], table.yaw);
                Item { at: [table.at[0] + x, table.at[1], table.at[2] + z], yaw: angle(table.yaw + yaw), ..item.clone() }
            })
            .into_iter()
            .find(|c| !all.iter().any(|i| i.id != table.id && blocks(i) && collide(c, i)));
    }
    if !wall {
        return None;
    }
    let room = near.and_then(|n| rooms().find(|r| r.id == n.id || r.covers(n.plan(), true, 0.0))).or_else(|| if near.is_none() { rooms().next() } else { None })?;
    item.at[1] = room.at[1];
    let sides: Vec<&Side> = faces.iter().filter(|s| s.owner.id == room.id && s.half * 2.0 >= item.size[0]).collect();
    for side in sides {
        let spare = (side.half - item.size[0] / 2.0).max(0.0);
        for t in (0..=20).flat_map(|i| [1.0, -1.0].map(|d| d * f64::from(i) / 20.0 * spare)) {
            hang_at(&mut item, side, t);
            if clear(&item) {
                return Some(item);
            }
        }
    }
    None
}

/// Adds a piece where it makes sense and returns `{ids}`. `at` is where it was dropped; without it, by `near` (what's
/// selected) or the middle of the scene.
pub fn add(scene: &mut Value, args: &Value) -> Result<Value, String> {
    let wanted = args["piece"].as_str().unwrap_or("");
    if !PIECES.iter().any(|p| p.id == wanted) {
        return Err(format!("piece must be one of {}", PIECES.map(|p| p.id).join(", ")));
    }
    let all = items(scene);
    let units = scene["units"].as_str().unwrap_or("feet").to_string();
    let near = args["near"].as_str().map(|id| all.iter().find(|i| i.id == id).ok_or(format!("Nothing in this scene has the id {id}"))).transpose()?;
    let dropped = args["at"].as_array().map(|a| [a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0)]);
    let rooms = || all.iter().filter(|i| i.roomy() && i.level);
    let room_at = |p: [f64; 2]| rooms().find(|r| r.covers(p, false, 0.0));
    let base = near.map_or_else(|| rooms().next().map_or([0.0, 0.0], Item::plan), Item::plan);
    let step = grid(&units);
    let round = |p: [f64; 2]| p.map(|v| (v / step).round() * step);
    // Somewhere none of these already is, spreading out from `base` and staying in its room.
    let free = |kinds: &[&str], apart: f64| {
        let inside = room_at(base);
        let from = inside.filter(|_| near.is_none_or(|n| n.kind == "room" || n.kind == "light")).map_or(base, Item::plan);
        let reach = inside.map_or([3.0, 3.0], |r| r.half(false).map(|h| h / 2.0));
        const SPOTS: [[f64; 2]; 13] = [
            [0.0, 0.0], [-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0], [0.0, -1.0], [0.0, 1.0], [-1.0, 0.0], [1.0, 0.0], [-0.5, -0.5], [0.5, -0.5], [-0.5, 0.5], [0.5, 0.5],
        ];
        SPOTS
            .map(|s| [from[0] + s[0] * reach[0], from[1] + s[1] * reach[1]])
            .into_iter()
            .find(|p| !all.iter().any(|i| i.is(kinds) && (i.at[0] - p[0]).hypot(i.at[2] - p[1]) < apart))
            .unwrap_or([from[0] + 0.3, from[1] + 0.3])
    };
    // The top of what's under a point: a table, a building, or the floor.
    let on = |p: [f64; 2]| {
        let floor = room_at(p).map_or(0.0, |r| r.at[1]);
        all.iter().filter(|i| (i.is(&["box", "cylinder", "floor"]) || i.top()) && i.level && i.covers(p, true, 0.0)).map(|i| i.heights()[1]).fold(floor, f64::max)
    };
    let mut objects = Vec::new();
    let mut lights = Vec::new();
    match wanted {
        "ceiling_bulb" => {
            let [x, z] = dropped.map_or_else(|| free(&["light"], 0.4), round);
            let y = room_at([x, z]).map_or(2.4, |r| r.heights()[1] - 0.1);
            lights.push(bulb("Ceiling Bulb", [x, y, z], 0.06, 0.6));
        }
        "bulb" => {
            let [x, z] = dropped.map_or_else(|| free(&["light"], 0.4), round);
            lights.push(bulb("Bulb", [x, on([x, z]) + 1.0, z], 0.05, 0.5));
        }
        "spotlight" => {
            let at_building = near.filter(|n| dropped.is_none() && n.building());
            let mut light = match at_building {
                // On the ground before it, pointing up at its front.
                Some(b) => {
                    let out = b.half(false)[1] + 1.5;
                    let spots = [0.0, -0.5, 0.5, -0.25, 0.25, -0.75, 0.75].map(|t| turned([t * b.half(false)[0], out], b.yaw)).map(|[x, z]| [b.at[0] + x, b.at[2] + z]);
                    let [x, z] = spots.into_iter().find(|p| !all.iter().any(|i| i.kind == "light" && (i.at[0] - p[0]).hypot(i.at[2] - p[1]) < 0.4)).unwrap_or(spots[0]);
                    let mut light = bulb("Spotlight", [x, b.at[1] + 0.15, z], 0.06, 2.0);
                    (light["turn"], light["tilt"]) = (json!(angle(b.yaw + 180.0)), json!(40.0));
                    light
                }
                None => {
                    let [x, z] = dropped.map_or_else(|| free(&["light"], 0.4), round);
                    let mut light = bulb("Spotlight", [x, room_at([x, z]).map_or(2.4, |r| r.heights()[1] - 0.08), z], 0.05, 1.5);
                    (light["turn"], light["tilt"]) = (json!(0.0), json!(-90.0));
                    light
                }
            };
            light["beam"] = json!(BEAM);
            lights.push(light);
        }
        "lamp" => {
            let table = near.filter(|n| dropped.is_none() && (n.is(&["box", "cylinder"]) || n.top()) && !n.building());
            let [x, z] = dropped.map_or_else(|| table.map_or_else(|| free(&STANDING, 0.5), Item::plan), round);
            let floor = on([x, z]);
            // A table lamp on something, a floor lamp otherwise.
            let tall = if floor > room_at([x, z]).map_or(0.0, |r| r.at[1]) + 0.2 { 0.35 } else { 1.4 };
            objects.push(object("cylinder", "Lamp Stand", [x, floor, z], [0.07, tall, 0.07], "#C9B27A"));
            lights.push(bulb("Lamp", [x, floor + tall + 0.1, z], 0.1, 0.8));
        }
        "light_row" => {
            const COUNT: usize = 10;
            // Along the front eave of a roof, the top of a building or wall; else in the open.
            let edge = near.filter(|n| dropped.is_none() && n.level && (n.is(&["roof", "wall"]) || n.building()));
            let (middle, half, yaw, y) = match edge {
                Some(n) => {
                    let [w, d] = n.half(false);
                    let [x, z] = turned([0.0, d + 0.06], n.yaw);
                    ([n.at[0] + x, n.at[2] + z], w - 0.1, n.yaw, if n.kind == "roof" { n.at[1] - 0.08 } else { n.heights()[1] - 0.1 })
                }
                None => {
                    let p = dropped.map_or_else(|| free(&["light"], 0.4), round);
                    let room = room_at(p);
                    let half = room.map_or(2.0, |r| (r.size[0] / 2.0 - 0.3).clamp(0.3, 2.0));
                    let mut p = p;
                    if let Some(r) = room.filter(|r| r.yaw == 0.0) {
                        p[0] = p[0].clamp(r.at[0] - r.size[0] / 2.0 + half, r.at[0] + r.size[0] / 2.0 - half);
                    }
                    (p, half, 0.0, room.map_or_else(|| on(p) + 0.1, |r| r.heights()[1] - 0.15))
                }
            };
            for i in 0..COUNT {
                let [x, z] = turned([half * (2.0 * i as f64 / (COUNT - 1) as f64 - 1.0), 0.0], yaw);
                lights.push(bulb(&format!("String Light {}", i + 1), [middle[0] + x, y, middle[1] + z], 0.04, 0.1));
            }
        }
        "room" => {
            let size = [4.0, 2.5, 4.0];
            // Wall to wall with the room it's added beside.
            let beside = near.filter(|n| n.kind == "room" && n.level).or_else(|| rooms().last());
            let at = match (dropped, beside) {
                (Some(p), _) => round(p),
                (None, None) => [0.0, 0.0],
                (None, Some(r)) => {
                    let clear = |p: [f64; 2]| !rooms().any(|o| (o.at[0] - p[0]).abs() < o.half(true)[0] + 2.0 + WALL - 0.01 && (o.at[2] - p[1]).abs() < o.half(true)[1] + 2.0 + WALL - 0.01);
                    let [w, d] = r.half(true).map(|h| h + size[0] / 2.0 + WALL);
                    let turn = |d: [f64; 2]| { let [x, z] = turned(d, r.yaw); [r.at[0] + x, r.at[2] + z] };
                    let places = [[w, 0.0], [0.0, d], [0.0, -d], [-w, 0.0]].map(turn);
                    let end = reach_of(rooms(), true).map_or([0.0, 0.0], |e| [e[0][1] + 2.0 + WALL, r.at[2]]);
                    places.into_iter().find(|p| clear(*p)).unwrap_or(end)
                }
            };
            let level = beside.filter(|_| dropped.is_none());
            let mut room = object("room", "Room", [at[0], level.map_or(0.0, |r| r.at[1]), at[1]], size, WARM_WALL);
            room["floorColor"] = json!("#8A6B4A");
            room["rotation"][1] = json!(level.map_or(0.0, |r| r.yaw));
            objects.push(room);
        }
        "doorway" | "window" | "archway" => {
            let (name, size, y) = match wanted {
                "doorway" => ("Doorway", [0.9, 2.05, 0.4], 0.0),
                "window" => ("Window", [1.2, 1.1, 0.4], 0.95),
                _ => ("Archway", [1.8, 2.1, 0.4], 0.0),
            };
            let walls = sides(&all, false);
            let faces = sides(&all, true);
            let choose = |sides: &[Side], p: [f64; 2]| sides.iter().map(|s| s.nearest(p).1).fold(f64::MAX, f64::min);
            // On a building's face when that's what's selected, or what it was dropped by.
            let panel = match dropped {
                Some(p) => choose(&faces, p) < choose(&walls, p) || (walls.is_empty() && !faces.is_empty()),
                None => near.is_some_and(Item::building) || (walls.is_empty() && !faces.is_empty()),
            };
            if !panel && walls.is_empty() {
                return Err("Add a room or a wall first: a door or window goes in a wall".into());
            }
            let sides = if panel { &faces } else { &walls };
            let taken = |p: [f64; 2]| all.iter().any(|i| (i.kind == "opening" || (panel && i.size[2] < 0.1)) && (i.at[0] - p[0]).hypot(i.at[2] - p[1]) < (size[0] + i.size[0]) / 2.0 + 0.1);
            let ours = |s: &&Side| near.is_none_or(|n| s.owner.id == n.id || !(n.building() || n.is(&["room", "wall"])));
            let at = dropped.unwrap_or_else(|| {
                let mine: Vec<&Side> = sides.iter().filter(ours).collect();
                let fits = |s: &&&Side| s.half * 2.0 >= size[0];
                // Between two rooms first, which is what it's most often for.
                let shared = mine.iter().filter(fits).find(|s| wanted != "window" && sides.iter().any(|o| o.owner.id != s.owner.id && o.nearest(s.middle).1 < WALL * 1.5) && !taken(s.middle));
                let spots = || mine.iter().filter(fits).flat_map(|s| [0.0, -0.5, 0.5].map(|t| s.point(t * s.half)));
                shared.map(|s| s.middle).or_else(|| spots().find(|p| !taken(*p))).or_else(|| spots().next()).unwrap_or(base)
            });
            let mut item = Item { id: String::new(), name: name.into(), kind: "opening".into(), group: None, at: [at[0], y, at[1]], size, yaw: 0.0, lean: 0.0, level: true, beam: None };
            // `y` is over the wall's own floor.
            if let Some(owner) = sides.iter().min_by(|a, b| a.nearest(at).1.total_cmp(&b.nearest(at).1)).map(|s| s.owner) {
                item.at[1] += owner.at[1];
            }
            glue(&mut item, sides, f64::MAX, dropped.map(|_| step));
            let mut made = if panel {
                let [x, z] = turned([0.0, 0.01], item.yaw);
                let color = if wanted == "window" { "#24303C" } else { "#7C2F2A" };
                object("box", if wanted == "window" { "Window" } else { "Door" }, [item.at[0] + x, item.at[1], item.at[2] + z], [size[0], size[1], 0.06], color)
            } else {
                object("opening", name, item.at, size, WARM_WALL)
            };
            made["rotation"][1] = json!(item.yaw);
            objects.push(made);
        }
        "ground" => objects.push(object("ground", "Ground", { let p = dropped.unwrap_or_else(|| reach_of(all.iter(), true).map_or([0.0, 0.0], |r| r.map(|[l, h]| (l + h) / 2.0))); [p[0], 0.0, p[1]] }, [40.0, 0.2, 40.0], "#4C5F3A")),
        "house" => {
            let [x, z] = round(dropped.unwrap_or_else(|| {
                // Clear of anything that's there.
                let taken = reach_of(all.iter().filter(|i| !i.is(&["ground"])), true);
                taken.map_or([0.0, 0.0], |r| [r[0][1] + 6.0, (r[1][0] + r[1][1]) / 2.0])
            }));
            let front = z + 3.5 + 0.01;
            objects.push(object("box", "House", [x, 0.0, z], [10.0, 2.8, 7.0], "#CFC6B4"));
            objects.push(object("roof", "Roof", [x, 2.8, z], [10.8, 2.0, 7.8], "#4A4442"));
            objects.push(object("box", "Front Door", [x, 0.0, front], [1.0, 2.1, 0.06], "#7C2F2A"));
            objects.push(object("box", "Left Window", [x - 2.8, 1.0, front], [1.5, 1.2, 0.06], "#24303C"));
            objects.push(object("box", "Right Window", [x + 2.8, 1.0, front], [1.5, 1.2, 0.06], "#24303C"));
        }
        "roof" => {
            let bare = |b: &&Item| (b.building() || b.kind == "room") && !all.iter().any(|r| r.kind == "roof" && b.covers(r.plan(), true, 0.0));
            let under = match dropped {
                Some(p) => all.iter().filter(bare).find(|b| b.covers(p, true, 0.0)),
                None => near.filter(bare).or_else(|| all.iter().find(bare)),
            };
            let roof = match under {
                Some(b) => {
                    let [w, d] = b.half(true).map(|h| h * 2.0 + 0.8);
                    let mut roof = object("roof", "Roof", [b.at[0], b.heights()[1] + if b.kind == "room" { WALL } else { 0.0 }, b.at[2]], [w, (d * 0.26).max(0.5), d], "#4A4442");
                    roof["rotation"][1] = json!(b.yaw);
                    roof
                }
                None => {
                    let [x, z] = dropped.map_or_else(|| free(&["roof"], 1.0), round);
                    object("roof", "Roof", [x, 2.5, z], [5.0, 1.3, 5.0], "#4A4442")
                }
            };
            objects.push(roof);
        }
        _ => {
            let (kind, name, size, color): (_, _, [f64; 3], _) = match wanted {
                "wall" => ("wall", "Wall", [4.0, 2.5, 0.12], WARM_WALL),
                "floor" => ("floor", "Floor", [4.0, 0.12, 4.0], "#8A6B4A"),
                "ceiling" => ("ceiling", "Ceiling", [4.0, 0.12, 4.0], "#E8E6E0"),
                "tree" => ("tree", "Tree", [2.4, 3.6, 2.4], "#3E5A34"),
                "cylinder" => ("cylinder", "Cylinder", [0.5, 0.8, 0.5], "#A8A29A"),
                "ball" => ("sphere", "Ball", [0.5, 0.5, 0.5], "#A8A29A"),
                _ => furniture::of(wanted).map_or(("box", "Box", [1.0, 0.75, 0.6], "#7A5638"), |f| (f.kind, f.name, f.size, f.color)),
            };
            if let Some(f) = furniture::of(wanted) {
                let item = Item { id: String::new(), name: name.into(), kind: kind.into(), group: None, at: [0.0; 3], size, yaw: 0.0, lean: 0.0, level: true, beam: None };
                if let Some(placed) = furnish(&all, &item, f.wall, near, dropped, step) {
                    let mut made = object(kind, name, placed.at, size, color);
                    made["rotation"][1] = json!(placed.yaw);
                    return put(scene, &all, vec![made], Vec::new(), wanted);
                }
            }
            let near_building = near.is_some_and(|n| n.building() || n.is(&["roof"]));
            let [x, z] = dropped.map_or_else(|| {
                let p = free(&STANDING, size[0].clamp(0.6, 3.0));
                // Not inside a building: in front of it.
                let blocked = all.iter().filter(|b| b.building() && b.covers(p, true, 0.3)).map(|b| b.reach(true)[1][1]).fold(f64::MIN, f64::max);
                if near_building || blocked > f64::MIN { [p[0], blocked.max(p[1]) + size[2] / 2.0 + 0.5] } else { p }
            }, round);
            let y = match kind {
                "ceiling" => room_at([x, z]).map_or(2.5, |r| r.heights()[1] - 0.12),
                // Dropped on a table it stands on it; walls, floors and trees stand on the ground.
                "box" | "cylinder" | "sphere" | "tv" if dropped.is_some() => on([x, z]),
                _ => room_at([x, z]).map_or(0.0, |r| r.at[1]) + if kind == "floor" { 0.02 } else { 0.0 },
            };
            objects.push(object(kind, name, [x, y, z], size, color));
        }
    }
    put(scene, &all, objects, lights, wanted)
}

/// Puts what was made in the scene, each with an id and a name of its own, and in a group when there are several. `{ids}`.
fn put(scene: &mut Value, all: &[Item], objects: Vec<Value>, lights: Vec<Value>, what: &str) -> Result<Value, String> {
    let group = (objects.len() + lights.len() > 1).then(|| Uuid::new_v4().to_string());
    put_each(scene, all, objects, lights, what, group)
}

fn put_each(scene: &mut Value, all: &[Item], objects: Vec<Value>, lights: Vec<Value>, what: &str, group: Option<String>) -> Result<Value, String> {
    let mut taken: BTreeSet<String> = all.iter().map(|i| i.name.clone()).collect();
    let mut ids = Vec::new();
    for (list, made) in [("objects", objects), ("lights", lights)] {
        if !scene[list].is_array() {
            scene[list] = json!([]);
        }
        for mut item in made {
            let id = Uuid::new_v4().to_string();
            item["id"] = json!(id);
            item["name"] = json!(fresh(item["name"].as_str().unwrap_or("Item"), &mut taken));
            item["position"] = json!(numbers(&item["position"]).map(tidy));
            if item["size"].is_array() {
                item["size"] = json!(numbers(&item["size"]).map(tidy));
            }
            if let Some(group) = &group {
                item["group"] = json!(group);
            }
            check_item(list, &item).map_err(|e| format!("{what}: {e}"))?;
            scene[list].as_array_mut().unwrap().push(item);
            ids.push(id);
        }
        if scene[list].as_array().unwrap().len() > super::MAX_ITEMS {
            return Err(format!("A 3D scene can have {} {list}", super::MAX_ITEMS));
        }
    }
    Ok(json!({"ids": ids}))
}

/// Puts an imported room in, beside what's there. Its parts aren't a group: they're walls and furniture like any others.
pub(super) fn add_room(scene: &mut Value, mut objects: Vec<Value>) -> Result<Value, String> {
    let all = items(scene);
    // Not in the scene yet, so they've no ids; the plan only needs their places.
    let own: Vec<Value> = objects.iter().cloned().map(|mut o| { o["id"] = json!("new"); o }).collect();
    let (new, there) = (reach_of(items(&json!({"objects": own})).iter(), true), reach_of(all.iter().filter(|i| i.kind != "ground"), true));
    if let (Some(new), Some(there)) = (new, there) {
        let middle = |r: [f64; 2]| (r[0] + r[1]) / 2.0;
        let by = [there[0][1] + 1.0 - new[0][0], 0.0, middle(there[1]) - middle(new[1])];
        for item in &mut objects {
            let at = numbers(&item["position"]);
            item["position"] = json!(std::array::from_fn::<f64, 3, _>(|i| at[i] + by[i]));
        }
    }
    put_each(scene, &all, objects, Vec::new(), "scanned room", None)
}

fn panel(prop: &Prop, scale: f64) -> Value {
    let mut item = object("panel", &prop.title, [0.0; 3], [f64::from(prop.size[0]) * scale, f64::from(prop.size[1]) * scale, PANEL], "#A8A29A");
    item["prop"] = prop.sign.clone();
    item
}

/// Makes a panel show `prop`, as tall as it was and as wide as that takes, unless `fields` give its size.
pub(super) fn show_prop(item: &mut Value, prop: &Prop, fields: &serde_json::Map<String, Value>) {
    item["prop"] = prop.sign.clone();
    if !fields.contains_key("name") && !fields.contains_key("id") {
        item["name"] = json!(prop.title);
    }
    if !fields.contains_key("size") {
        let high = item["size"][1].as_f64().unwrap_or(1.0);
        item["size"][0] = json!(tidy((high * f64::from(prop.size[0]) / f64::from(prop.size[1])).clamp(0.005, 1000.0)));
    }
}

/// Puts 2D props in as panels: one, or a whole preview's, laid out as they are there and grouped. They go on a wall of the room
/// that's chosen or there, on the front of a building that's chosen, where they're dropped, or else stand in the open. Props of
/// one preview are to one scale.
pub(super) fn add_props(scene: &mut Value, args: &Value, props: &[Arc<Prop>]) -> Result<Value, String> {
    let all = items(scene);
    let step = grid(scene["units"].as_str().unwrap_or("feet"));
    let near = args["near"].as_str().map(|id| all.iter().find(|i| i.id == id).ok_or(format!("Nothing in this scene has the id {id}"))).transpose()?;
    let dropped = args["at"].as_array().map(|a| [a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0)]);
    // All of them, in the preview's units: left, bottom, width and height.
    let edge = |a: usize, far: bool| {
        let of = |p: &Arc<Prop>| f64::from(match (a, far) { (0, false) => p.corner[0], (0, true) => p.corner[0] + p.size[0], (_, false) => p.corner[1] - p.size[1], _ => p.corner[1] });
        props.iter().map(of).fold(if far { f64::MIN } else { f64::MAX }, if far { f64::max } else { f64::min })
    };
    let (left, bottom) = (edge(0, false), edge(1, true));
    let (wide, high) = ((edge(0, true) - left).max(1.0), (bottom - edge(1, false)).max(1.0));

    let faces = faces(&all);
    let rooms = || all.iter().filter(|i| i.kind == "room" && i.level);
    let on: Vec<&Side> = match (dropped, near) {
        (Some(p), _) => faces.iter().filter(|s| s.nearest(p).1 <= HANG_PULL).collect(),
        (None, Some(n)) if n.building() || n.is(&["wall", "room"]) => faces.iter().filter(|s| s.owner.id == n.id).collect(),
        (None, n) => {
            let room = n.and_then(|n| rooms().find(|r| r.covers(n.plan(), true, 0.0))).or_else(|| rooms().next());
            faces.iter().filter(|s| room.is_some_and(|r| r.id == s.owner.id)).collect()
        }
    };
    // The scale this preview's props already have here; else a size that's easy to see and to hang.
    let known = scene["objects"].as_array().into_iter().flatten().find(|o| o["kind"] == "panel" && o["prop"]["previewId"] == props[0].sign["previewId"]).and_then(|o| {
        let a = usize::from(o["prop"]["at"][3].as_f64()? > o["prop"]["at"][2].as_f64()?);
        Some(o["size"][a].as_f64()? / o["prop"]["at"][a + 2].as_f64().filter(|v| *v > 0.0)?)
    });
    let usual = match (props.len() > 1, on.is_empty()) {
        (true, true) => 8.0,
        (true, false) => 1000.0,
        (false, true) => 2.4,
        (false, false) => 1.2,
    };
    let mut scale = known.unwrap_or(usual / wide.max(high));
    if let Some(s) = on.first() {
        scale = scale.min(s.half * 1.8 / wide).min(s.owner.size[1] * 0.9 / high);
    }
    let (w, h) = (wide * scale, high * scale);

    // One flat thing to find a place for, then each prop at its own place on it.
    let mut whole = Item { id: String::new(), name: String::new(), kind: "panel".into(), group: None, at: [0.0; 3], size: [w, h, PANEL], yaw: 0.0, lean: 0.0, level: true, beam: None };
    let panels: Vec<&Item> = all.iter().filter(|i| i.kind == "panel").collect();
    let clear = |i: &Item| {
        let [x, z] = i.reach(true);
        let [low, high] = i.heights();
        !panels.iter().any(|p| {
            let ([px, pz], [pl, ph]) = (p.reach(true), p.heights());
            x[0] < px[1] && x[1] > px[0] && z[0] < pz[1] && z[1] > pz[0] && low < ph && high > pl
        })
    };
    if let (Some(p), true) = (dropped, on.is_empty()) {
        let [x, z] = p.map(|v| (v / step).round() * step);
        whole.at = [x, rooms().find(|r| r.covers(p, false, 0.0)).map_or(0.0, |r| r.at[1]), z];
    } else if let Some(first) = on.first() {
        let owner = first.owner;
        // Up a building's or a room's wall by as much as there is over it.
        whole.at[1] = owner.at[1] + (owner.size[1] - h) / 2.0;
        if let Some(p) = dropped {
            whole.at = [p[0], whole.at[1], p[1]];
            hang(&mut whole, &faces, HANG_PULL, step);
        } else {
            // The middle of a wall, then further and further along, then the next wall.
            let spots = on.iter().filter(|s| s.half * 2.0 >= w).flat_map(|s| (0..=20).flat_map(move |i| [1.0, -1.0].map(|d| (*s, d * f64::from(i) / 20.0 * (s.half - w / 2.0).max(0.0)))));
            let place = |(side, t): (&Side, f64)| {
                let mut i = whole.clone();
                hang_at(&mut i, side, t);
                i
            };
            whole = spots.map(place).find(clear).unwrap_or_else(|| place((first, 0.0)));
        }
    } else {
        // In front of everything, beside the ones that are there.
        let around = reach_of(all.iter().filter(|i| !i.is(&["ground", "panel"])), true);
        let (x, z) = near.filter(|n| n.kind == "panel").map(|n| (n.at[0], n.at[2])).unwrap_or_else(|| around.map_or((0.0, 0.0), |[x, z]| ((x[0] + x[1]) / 2.0, z[1] + 1.0)));
        let places = (0..200).flat_map(|i| [1.0, -1.0].map(|d| Item { at: [x + d * f64::from(i) * 0.25, 0.0, z], ..whole.clone() }));
        whole = places.into_iter().find(clear).unwrap_or(Item { at: [x, 0.0, z], ..whole.clone() });
    }
    let made = props
        .iter()
        .map(|prop| {
            let mut item = panel(prop, scale);
            let [across, up] = [f64::from(prop.corner[0] + prop.size[0] / 2.0) - left, bottom - f64::from(prop.corner[1])].map(|v| v * scale);
            let [x, z] = turned([across - w / 2.0, 0.0], whole.yaw);
            item["position"] = json!([whole.at[0] + x, whole.at[1] + up, whole.at[2] + z]);
            item["rotation"][1] = json!(whole.yaw);
            // A single light on its side has next to no height, and still has to be there to take hold of.
            for a in 0..2 {
                item["size"][a] = json!(item["size"][a].as_f64().unwrap_or(1.0).max(0.005));
            }
            item
        })
        .collect();
    put(scene, &all, made, Vec::new(), "2D prop")
}

// ----- the plan

fn kind_words(item: &Item) -> &str {
    match item.kind.as_str() {
        "sphere" => "ball",
        "panel" => "2D prop",
        "tv" => "TV",
        "round_table" => "round table",
        "model" => "room scan",
        other => other,
    }
}

fn size_text(item: &Item, units: &str) -> String {
    let text = |v| length_text(v, units);
    match item.kind.as_str() {
        "light" => format!("{} up", text(item.at[1])),
        "opening" => format!("{} × {}", text(item.size[0].max(item.size[2])), text(item.size[1])),
        "wall" => text(item.size[0].max(item.size[2])),
        "panel" => format!("{} × {}", text(item.size[0]), text(item.size[1])),
        _ => format!("{} × {}", text(item.size[0]), text(item.size[2])),
    }
}

fn describe(item: &Item, units: &str) -> String {
    let words = |v| length_words(v, units);
    let what = kind_words(item);
    // "Tree, tree" says nothing twice.
    let name = if item.name.to_lowercase().starts_with(what) { item.name.clone() } else { format!("{}, {what}", item.name) };
    match item.kind.as_str() {
        "light" => match item.beam {
            Some((aim, wide)) => {
                let tilt = aim[1].asin().to_degrees().round();
                let way = if tilt <= -80.0 { "straight down".into() } else if tilt >= 80.0 { "straight up".into() } else if tilt.abs() < 5.0 { "level".into() } else { format!("{} degrees {}", tilt.abs(), if tilt < 0.0 { "down" } else { "up" }) };
                format!("{name}, {} up, a {} degree beam pointing {way}", words(item.at[1]), wide.round())
            }
            None => format!("{name}, {} up", words(item.at[1])),
        },
        "panel" => format!("{name}, {} wide, {} high", words(item.size[0]), words(item.size[1])),
        _ => format!("{name}, {} wide, {} deep, {} high", words(item.size[0]), words(item.size[2]), words(item.size[1])),
    }
}

/// Lowest first, as the plan draws them; picking goes the other way.
fn layered(all: &[Item]) -> Vec<&Item> {
    let layer = |i: &Item| match i.kind.as_str() {
        "ground" => 0,
        "floor" => 1,
        "room" | "model" => 2,
        "ceiling" | "roof" => 4,
        "opening" => 5,
        "light" => 6,
        _ => 3,
    };
    let mut order: Vec<&Item> = all.iter().collect();
    order.sort_by(|a, b| layer(a).cmp(&layer(b)).then(a.heights()[1].total_cmp(&b.heights()[1])));
    order
}

/// Points round the end of a light's beam: on the floor, walls and ceiling of its room, or the ground, or a few metres off when it
/// doesn't get there.
fn beam_end(all: &[Item], light: &Item) -> Option<Vec<[f64; 3]>> {
    let (aim, wide) = light.beam?;
    let room = all.iter().find(|r| r.roomy() && r.level && r.covers(light.plan(), false, 0.0) && (r.heights()[0]..=r.heights()[1]).contains(&light.at[1]));
    let axis = aim.map(|v| v as f32);
    let side = normalize(cross(axis, if axis[1].abs() > 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] }));
    let up = cross(side, axis);
    let (s, c) = (wide / 2.0).to_radians().sin_cos();
    let points = (0..24).map(|i| {
        let (a, b) = (f64::from(i) / 24.0 * std::f64::consts::TAU).sin_cos();
        let ray: [f64; 3] = std::array::from_fn(|k| aim[k] * c + (f64::from(side[k]) * a + f64::from(up[k]) * b) * s);
        // How far it goes along one direction before it gets to the end of the room there.
        let until = |at: f64, by: f64, low: f64, high: f64| if by > 1e-6 { (high - at) / by } else if by < -1e-6 { (low - at) / by } else { f64::MAX };
        let far = match room {
            Some(r) => {
                let ([x, z], [w, d], [low, high]) = (r.local(light.plan()), r.half(false), r.heights());
                let [along, deep] = across(r.yaw).map(|a| ray[0] * a[0] + ray[2] * a[1]);
                until(x, along, -w, w).min(until(z, deep, -d, d)).min(until(light.at[1], ray[1], low, high))
            }
            None if light.at[1] > 0.0 => until(light.at[1], ray[1], 0.0, f64::MAX),
            None => f64::MAX,
        }
        .clamp(0.0, BEAM_SHOWN);
        std::array::from_fn(|k| light.at[k] + ray[k] * far)
    });
    Some(points.collect())
}

/// The outline round some points of the plan, anticlockwise.
fn hull(mut points: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let half = |points: &mut dyn Iterator<Item = [f64; 2]>| {
        let mut out: Vec<[f64; 2]> = Vec::new();
        for p in points {
            while let [.., a, b] = out[..] {
                if (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]) > 0.0 {
                    break;
                }
                out.pop();
            }
            out.push(p);
        }
        out.pop();
        out
    };
    let mut out = half(&mut points.iter().copied());
    out.extend(half(&mut points.iter().rev().copied()));
    out
}

/// The beams of the lights among `ids`, as lines from the light and round its end.
pub fn beams(scene: &Value, ids: &[String]) -> Vec<[[f64; 3]; 2]> {
    let all = items(scene);
    let mut lines = Vec::new();
    for light in all.iter().filter(|i| ids.contains(&i.id)) {
        let Some(end) = beam_end(&all, light) else { continue };
        for (i, p) in end.iter().enumerate() {
            lines.push([*p, end[(i + 1) % end.len()]]);
            if i % 6 == 0 {
                lines.push([light.at, *p]);
            }
        }
    }
    lines
}

/// The scene from above, for the window's plan: `{items, bounds}`, x and z in metres, lowest item first. `outline` is an item's
/// outside; `inside` is a room's floor; `beam` is where a spotlight shines, and `points` which way, when it isn't straight up or down.
pub fn plan(scene: &Value) -> Value {
    let all = items(scene);
    let units = scene["units"].as_str().unwrap_or("feet");
    let shown: Vec<Value> = layered(&all)
        .into_iter()
        .map(|i| {
            json!({
                "id": i.id, "name": i.name, "kind": i.kind, "group": i.group, "at": i.plan(), "yaw": i.yaw,
                "outline": i.corners(true), "inside": (i.kind == "room").then(|| i.corners(false)),
                "beam": beam_end(&all, i).map(|end| hull(end.iter().map(|p| [p[0], p[2]]).chain([i.plan()]).collect())),
                "points": i.beam.filter(|(aim, _)| aim[0].hypot(aim[2]) > 0.02).map(|(aim, _)| { let long = aim[0].hypot(aim[2]); [aim[0] / long, aim[2] / long] }),
                "round": i.is(&["cylinder", "sphere", "tree", "light", "round_table"]), "text": size_text(i, units), "label": describe(i, units),
            })
        })
        .collect();
    // The ground only counts when there's nothing on it.
    let bounds = reach_of(all.iter().filter(|i| i.kind != "ground"), true).or_else(|| reach_of(all.iter(), true));
    json!({"items": shown, "bounds": bounds.map(|[x, z]| [x[0], z[0], x[1], z[1]]), "grid": grid(units), "units": units})
}

/// Everything in the same group, which is picked together.
fn with_group(all: &[Item], item: &Item) -> Value {
    let ids: Vec<&str> = all.iter().filter(|i| i.id == item.id || (item.group.is_some() && i.group == item.group)).map(|i| i.id.as_str()).collect();
    json!({"id": item.id, "ids": ids})
}

/// What's at a point of the plan, topmost first, or the next one under `under`. `{id, ids}`, or null.
pub fn pick_plan(scene: &Value, at: [f64; 2], slack: f64, under: Option<&str>) -> Value {
    let all = items(scene);
    let here: Vec<&Item> = layered(&all)
        .into_iter()
        .rev()
        .filter(|i| {
            let thin = i.is(&["light", "opening", "wall"]) || i.size[0].min(i.size[2]) < slack;
            i.covers(at, true, if thin { slack } else { 0.0 })
        })
        .collect();
    let from = under.and_then(|id| here.iter().position(|i| i.id == id)).map_or(0, |n| (n + 1) % here.len().max(1));
    here.get(from).map_or(Value::Null, |i| with_group(&all, i))
}

// ----- the 3D picture

/// What a ray from the camera meets first: `{id, ids, point}`, or null. The near walls of a room, which aren't drawn, don't
/// count, and neither does a door in one. `model` says how far off the ray meets the surface of a room scan, if it does; for one that
/// can't be shown it's None, and its box stands for it.
pub fn pick_ray(scene: &Value, eye: [f64; 3], ray: [f64; 3], slack: impl Fn(f64) -> f64, model: impl Fn(&str) -> Option<Option<f64>>) -> Value {
    let all = items(scene);
    let at = |t: f64| -> [f64; 3] { std::array::from_fn(|i| eye[i] + ray[i] * t) };
    let mut found: Vec<(f64, &Item)> = Vec::new();
    let mut walls: Vec<f64> = Vec::new();
    let mut doors = Vec::new();
    for item in &all {
        if item.kind == "light" {
            let d: [f64; 3] = std::array::from_fn(|i| item.at[i] - eye[i]);
            let t = (0..3).map(|i| d[i] * ray[i]).sum::<f64>();
            let away = (0..3).map(|i| (at(t)[i] - item.at[i]).powi(2)).sum::<f64>().sqrt();
            if t > 0.0 && away <= slack(t).max(item.size[0] / 2.0) {
                // A bulb on a surface is in front of it.
                found.push(((t - 0.3).max(0.01), item));
            }
            continue;
        }
        if let Some(met) = Some(item).filter(|i| i.kind == "model").and_then(|i| model(&i.id)) {
            found.extend(met.map(|t| (t, item)));
            continue;
        }
        let Some((near, far)) = crossing(scene, item, eye, ray) else { continue };
        match item.kind.as_str() {
            // Seen from outside, a room is its far walls and floor.
            "room" | "model" => {
                walls.push(far);
                found.push((far, item));
            }
            "opening" => doors.push((near.max(0.0), far, item)),
            _ => {
                if item.kind == "wall" {
                    walls.push(near);
                }
                found.push((if near > 0.0 { near } else { far }, item));
            }
        }
    }
    for (near, far, item) in doors {
        if walls.iter().any(|w| *w >= near - 0.2 && *w <= far + 0.2) {
            found.push((near, item));
        }
    }
    match found.iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
        Some((t, item)) => {
            let mut picked = with_group(&all, item);
            picked["point"] = json!(at(*t));
            picked
        }
        None => Value::Null,
    }
}

/// The box round an item: its middle, own directions and half size.
fn frame(scene: &Value, item: &Item) -> ([f64; 3], [[f64; 3]; 3], [f64; 3]) {
    let turn = scene["objects"].as_array().and_then(|a| a.iter().find(|o| o["id"] == item.id.as_str())).map_or([0.0; 3], |o| numbers(&o["rotation"]));
    let axes = geometry::axes(turn.map(|d| d as f32)).map(|a| a.map(f64::from));
    let half = item.size.map(|s| s / 2.0);
    let up = match item.kind.as_str() {
        "light" => 0.0,
        "floor" | "ground" => -half[1],
        _ => half[1],
    };
    (std::array::from_fn(|i| item.at[i] + axes[1][i] * up), axes, half)
}

/// The middle of an item, and from there to its top.
pub fn middle(scene: &Value, id: &str) -> Option<([f64; 3], [f32; 3])> {
    let item = items(scene).into_iter().find(|i| i.id == id)?;
    let (middle, axes, half) = frame(scene, &item);
    Some((middle, axes[1].map(|a| (a * half[1]) as f32)))
}

/// Where a ray goes into and out of an item's box.
fn crossing(scene: &Value, item: &Item, eye: [f64; 3], ray: [f64; 3]) -> Option<(f64, f64)> {
    let (middle, axes, half) = frame(scene, item);
    let (mut near, mut far) = (f64::MIN, f64::MAX);
    for (axis, half) in axes.iter().zip(half) {
        let from: f64 = (0..3).map(|i| (eye[i] - middle[i]) * axis[i]).sum();
        let along: f64 = (0..3).map(|i| ray[i] * axis[i]).sum();
        if along.abs() < 1e-9 {
            if from.abs() > half {
                return None;
            }
            continue;
        }
        let (a, b) = ((-half - from) / along, (half - from) / along);
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (near <= far && far > 0.0).then_some((near, far))
}

/// The edges of the boxes round `ids`, and the point over them all to raise them by.
pub fn edges(scene: &Value, ids: &[String]) -> (Vec<[[f64; 3]; 2]>, Option<[f64; 3]>) {
    let all = items(scene);
    let mut lines = Vec::new();
    let mut top: Option<[f64; 3]> = None;
    let chosen: Vec<&Item> = all.iter().filter(|i| ids.contains(&i.id)).collect();
    for item in &chosen {
        let (middle, axes, half) = frame(scene, item);
        let half = if item.kind == "light" { half.map(|h| h.max(0.06)) } else { half };
        let corner = |n: usize| -> [f64; 3] { std::array::from_fn(|i| middle[i] + (0..3).map(|a| axes[a][i] * half[a] * if n >> a & 1 == 1 { 1.0 } else { -1.0 }).sum::<f64>()) };
        for n in 0..8usize {
            for a in 0..3 {
                if n >> a & 1 == 0 {
                    lines.push([corner(n), corner(n | 1 << a)]);
                }
            }
        }
        let high = item.heights()[1];
        top = Some(top.map_or([0.0, high, 0.0], |t| [0.0, t[1].max(high), 0.0]));
    }
    let top = top.zip(reach_of(chosen.into_iter(), true)).map(|(t, [x, z])| [(x[0] + x[1]) / 2.0, t[1], (z[0] + z[1]) / 2.0]);
    (lines, top)
}

pub fn tools(string: &Value, point: impl Fn(&str) -> Value) -> Vec<(&'static str, &'static str, Value, Vec<&'static str>, bool)> {
    let ids = json!({"type":"array","items":string,"minItems":1,"maxItems":1000,"description":"ids of objects and lights"});
    let pieces: Vec<&str> = PIECES.iter().map(|p| p.id).chain([PROP]).collect();
    vec![
        ("preview3d_add","Add a ready-made piece to a 3D scene, placed as the 3D window's Add list places it: a room goes wall to wall beside the last one, a doorway, window or archway into the nearest wall (an archway between two rooms when there are two), a ceiling bulb just under the ceiling, a lamp on the table it's dropped on, a roof on its building, a couch, bed, shelves, cabinet or tv with its back to a free stretch of the room's wall, a tv on the table or cabinet given as near, a chair up to the table given as near, a spotlight straight down from the ceiling or up at the building given as near, a light_row of ten along the eaves of the roof given as near. at ([x, z] in metres) is where to drop it; without it, it goes by near (an object's id) or in the middle, clear of its own kind. Pieces of several items (house, lamp, light_row) come grouped. piece prop with previewId and propId (from preview_props) puts a prop of a 2D preview in as a flat panel of its live lights, hung on a wall of the room, on the building given as near, or standing in the open; without propId every prop of the preview comes, laid out as there and grouped. Panels follow later 2D changes to the prop's shape, lights and links; where it is in the scene is the scene's own. Returns the new ids.",json!({"sceneId":string,"previewId":string,"propId":{"type":"integer","minimum":0},"piece":{"type":"string","enum":pieces},"at":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2},"near":string}),vec!["sceneId","piece"],false),
        ("preview3d_arrange","Move, resize, turn, duplicate, remove, group, ungroup, link or aim items of a 3D scene as dragging them in the 3D window does, in one undo step. A room, or a scan of one, takes along everything in it (alone:true leaves it), a wall its doors; doors stay in a wall that moves, and lights hanging from a ceiling follow its height. move: by ([x, y, z] metres). resize (one object): edges (left -x, right, back -z, front, top, in the object's own directions) with by, the far side staying put, or size about its middle; a panel and a model keep their proportions. turn: degrees, about the middle. duplicate: by, or beside the original. snap is how near, in metres, an edge or middle has to be to another's to line up with it, else things go to 3 inches or 5 cm, turns to 15 degrees, a door to the nearest wall, and a panel onto a wall within 0.4 m; leave it out for exact. link: elementId, empty to unlink; several lights and a group of elements link one to one in order, so a row of lights follows a light string. aim: points lights at the place at ([x, y, z] metres), giving one that shone all round a 45 degree beam; turn and a room's turning swing beams too. preview3d_edit sets exact fields.",json!({"sceneId":string,"ids":ids,"action":{"type":"string","enum":ACTIONS},"by":point("metres; x right, y up, z toward the front"),"edges":{"type":"array","items":{"type":"string","enum":EDGES},"maxItems":3},"size":point("width, height, depth"),"degrees":{"type":"number","minimum":-360,"maximum":360},"snap":{"type":"number","minimum":0,"maximum":10},"alone":{"type":"boolean"},"at":point("metres; where aim points"),"elementId":{"type":"string","maxLength":64}}),vec!["sceneId","ids","action"],false),
    ]
}

#[cfg(test)]
#[path = "studio_scene3d_builder_tests.rs"]
mod tests;
