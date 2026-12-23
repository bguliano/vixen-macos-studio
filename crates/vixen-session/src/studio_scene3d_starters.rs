//! The scenes a new 3D scene can start from. All of them are ordinary items, made from what the editor offers.
use serde_json::{json, Value};
use uuid::Uuid;

pub const NAMES: [&str; 4] = ["two_rooms", "one_room", "house", "empty"];

fn object(name: &str, kind: &str, position: [f64; 3], size: [f64; 3], color: &str) -> Value {
    json!({"id": Uuid::new_v4().to_string(), "name": name, "kind": kind, "position": position, "rotation": [0.0, 0.0, 0.0], "size": size, "color": color})
}

fn turned(mut object: Value, rotation: [f64; 3]) -> Value {
    object["rotation"] = json!(rotation);
    object
}

fn light(name: &str, position: [f64; 3], radius: f64, brightness: f64) -> Value {
    json!({"id": Uuid::new_v4().to_string(), "name": name, "position": position, "radius": radius, "brightness": brightness})
}

fn camera(name: &str, position: [f64; 3], target: [f64; 3], field_of_view: f64) -> Value {
    json!({"id": Uuid::new_v4().to_string(), "name": name, "position": position, "target": target, "fieldOfView": field_of_view})
}

/// Without its id, which whoever adds it gives it.
pub fn scene(starter: &str) -> Option<Value> {
    let (name, ambient, sky, objects, lights, cameras) = match starter {
        "two_rooms" => ("Two Rooms", 0.16, "none", two_rooms(), two_rooms_lights(), two_rooms_cameras()),
        "one_room" => {
            let mut room = object("Room", "room", [0.0, 0.0, 0.0], [4.6, 2.5, 4.0], "#D8CFC0");
            room["floorColor"] = json!("#8A6B4A");
            let objects = vec![room, object("Table", "box", [0.6, 0.0, -0.4], [1.4, 0.74, 0.8], "#7A5638")];
            let lights = vec![light("Ceiling Light", [0.0, 2.3, 0.0], 0.07, 1.0)];
            ("Room", 0.16, "none", objects, lights, vec![camera("From the corner", [-2.0, 1.6, 1.75], [0.8, 0.9, -1.0], 70.0)])
        }
        "house" => ("House and Yard", 0.2, "night", house(), house_lights(), vec![camera("From the street", [3.5, 1.7, 13.0], [0.0, 2.0, 0.0], 50.0), camera("From the front walk", [-2.5, 1.65, 6.0], [0.8, 1.9, 0.0], 65.0)]),
        "empty" => ("3D Scene", 0.3, "none", Vec::new(), Vec::new(), Vec::new()),
        _ => return None,
    };
    Some(json!({"name": name, "units": "feet", "ambient": ambient, "sky": sky, "objects": objects, "lights": lights, "cameras": cameras}))
}

/// A kitchen on the left and a living room on the right, sharing an archway. Each room has its own wall there, so the
/// archway goes through two.
fn two_rooms() -> Vec<Value> {
    let mut kitchen = object("Kitchen", "room", [-2.22, 0.0, 0.0], [4.2, 2.5, 4.4], "#D5DAD6");
    kitchen["floorColor"] = json!("#9C9488");
    let mut living = object("Living Room", "room", [2.82, 0.0, 0.0], [5.4, 2.5, 4.4], "#D8CBB5");
    living["floorColor"] = json!("#7D5E40");
    vec![
        kitchen,
        living,
        object("Archway", "opening", [0.0, 0.0, 0.5], [0.4, 2.1, 1.8], "#D8CBB5"),
        object("Counter", "box", [-2.4, 0.0, -1.89], [3.4, 0.92, 0.62], "#B9B2A6"),
        object("Island", "box", [-2.4, 0.0, 0.5], [1.7, 0.92, 0.8], "#8C97A0"),
        object("Couch Seat", "box", [2.6, 0.0, -1.55], [2.1, 0.44, 0.95], "#5E7486"),
        object("Couch Back", "box", [2.6, 0.44, -1.94], [2.1, 0.42, 0.18], "#5E7486"),
        object("Side Table", "box", [4.3, 0.0, -1.6], [0.5, 0.55, 0.5], "#6E4E34"),
        object("Lamp Stand", "cylinder", [4.3, 0.55, -1.6], [0.07, 0.34, 0.07], "#C9B27A"),
        object("Rug", "box", [2.7, 0.0, 0.2], [2.6, 0.015, 1.7], "#A65A4B"),
    ]
}

fn two_rooms_lights() -> Vec<Value> {
    let mut lights: Vec<Value> =
        [(-3.3, -0.9), (-1.2, -0.9), (-3.3, 1.1), (-1.2, 1.1)].iter().enumerate().map(|(i, (x, z))| light(&format!("Kitchen Bulb {}", i + 1), [*x, 2.4, *z], 0.06, 0.55)).collect();
    lights.push(light("Living Room Lamp", [4.3, 1.0, -1.6], 0.12, 0.9));
    lights
}

fn two_rooms_cameras() -> Vec<Value> {
    vec![
        camera("From the couch", [3.3, 1.25, -1.35], [-1.6, 1.15, 0.9], 72.0),
        camera("From the kitchen", [-3.9, 1.6, 1.9], [2.4, 1.0, -0.5], 68.0),
        camera("Living room", [0.5, 1.6, 2.0], [3.6, 0.9, -1.4], 68.0),
    ]
}

fn house() -> Vec<Value> {
    // Two roof slabs leaning on each other, their ridge along x.
    let roof = |name: &str, z: f64, tilt: f64| turned(object(name, "box", [0.0, 3.62, z], [10.8, 0.14, 4.7], "#4A4442"), [tilt, 0.0, 0.0]);
    let window = |name: &str, x: f64| object(name, "box", [x, 1.0, 0.01], [1.5, 1.2, 0.06], "#24303C");
    vec![
        object("Yard", "ground", [0.0, 0.0, 4.0], [44.0, 0.2, 36.0], "#4C5F3A"),
        object("Driveway", "box", [6.8, 0.0, 6.0], [3.0, 0.02, 12.0], "#77746E"),
        object("Front Walk", "box", [0.0, 0.0, 6.0], [1.3, 0.02, 12.0], "#8A857C"),
        object("House", "box", [0.0, 0.0, -3.5], [10.0, 2.8, 7.0], "#CFC6B4"),
        roof("Roof Front", -1.45, 25.0),
        roof("Roof Back", -5.55, -25.0),
        object("Front Door", "box", [0.0, 0.0, 0.01], [1.0, 2.1, 0.06], "#7C2F2A"),
        window("Left Window", -2.8),
        window("Right Window", 2.8),
        object("Tree Trunk", "cylinder", [-6.6, 0.0, 3.4], [0.35, 1.3, 0.35], "#5C4433"),
        object("Tree", "sphere", [-6.6, 1.0, 3.4], [2.6, 3.0, 2.6], "#3E5A34"),
        object("Bush Left", "sphere", [-1.6, -0.15, 0.75], [1.1, 0.9, 0.9], "#3F5C36"),
        object("Bush Right", "sphere", [1.6, -0.15, 0.75], [1.1, 0.9, 0.9], "#3F5C36"),
    ]
}

fn house_lights() -> Vec<Value> {
    let mut lights: Vec<Value> = (0..14).map(|i| light(&format!("Eave Light {}", i + 1), [-5.2 + 0.8 * f64::from(i), 2.62, 0.78], 0.045, 0.1)).collect();
    lights.push(light("Porch Light Left", [-0.85, 1.95, 0.16], 0.07, 0.35));
    lights.push(light("Porch Light Right", [0.85, 1.95, 0.16], 0.07, 0.35));
    lights.push(light("Yard Light", [-4.6, 0.25, 4.6], 0.07, 0.6));
    lights
}
