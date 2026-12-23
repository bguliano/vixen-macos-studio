//! Furniture: each kind is one item of a scene, drawn as the few solids that make it look like what it is and shade what it
//! would. Legs, arms and tops keep their thickness when it's resized. Its front is +z, as a room's is.
use vixen_render::scene3d::{add, scale, Shape, Vec3};

pub struct Furniture {
    pub kind: &'static str,
    pub name: &'static str,
    pub size: [f64; 3],
    pub color: &'static str,
    /// Stands with its back to a wall when there's one to stand at.
    pub wall: bool,
    /// Things can stand on it.
    pub top: bool,
}

const fn one(kind: &'static str, name: &'static str, size: [f64; 3], color: &'static str, wall: bool, top: bool) -> Furniture {
    Furniture { kind, name, size, color, wall, top }
}

pub const ALL: [Furniture; 9] = [
    one("couch", "Couch", [2.1, 0.85, 0.95], "#5E7486", true, false),
    one("armchair", "Armchair", [0.9, 0.85, 0.9], "#8A6F5A", false, false),
    one("chair", "Chair", [0.45, 0.9, 0.5], "#8A6440", false, false),
    one("table", "Table", [1.5, 0.75, 0.9], "#7A5638", false, true),
    one("round_table", "Round Table", [1.1, 0.75, 1.1], "#7A5638", false, true),
    one("bed", "Bed", [1.6, 1.1, 2.1], "#7D8CA3", true, false),
    one("shelves", "Shelves", [0.9, 1.9, 0.32], "#8A6440", true, false),
    one("cabinet", "Cabinet", [1.8, 0.9, 0.6], "#B9B2A6", true, true),
    one("tv", "TV", [1.25, 0.8, 0.25], "#17181B", true, false),
];

pub fn of(kind: &str) -> Option<&'static Furniture> {
    ALL.iter().find(|f| f.kind == kind)
}

/// One solid: its middle from the middle of the item's base, half its size, and its paint.
pub type Part = (Vec3, Vec3, Vec3, Shape);

/// What a piece of furniture is made of, or None for another kind of item.
pub fn parts(kind: &str, half: Vec3, paint: Vec3) -> Option<Vec<Part>> {
    of(kind)?;
    let [w, h, d] = half;
    let tall = h * 2.0;
    let mut out: Vec<Part> = Vec::new();
    // From one corner to the opposite one, which is easier to read than middles and halves.
    let mut block = |from: Vec3, to: Vec3, paint: Vec3, shape: Shape| {
        let size = std::array::from_fn(|i| ((to[i] - from[i]) / 2.0).max(0.001));
        out.push((scale(add(from, to), 0.5), size, paint, shape));
    };
    let (dark, light) = (scale(paint, 0.6), scale(paint, 1.12).map(|c| c.min(1.0)));
    const CLOTH: Vec3 = [0.72, 0.70, 0.66];
    match kind {
        "couch" | "armchair" => {
            let (arm, back) = ((w * 0.3).min(0.18), (d * 0.5).min(0.22));
            let (seat, inside) = (tall * 0.5, w - arm);
            block([-inside, 0.0, -d + back], [inside, seat * 0.6, d], dark, Shape::Box);
            block([-inside, 0.0, -d], [inside, tall, -d + back], paint, Shape::Box);
            for side in [-1.0f32, 1.0] {
                let (a, b) = (side * inside, side * w);
                block([a.min(b), 0.0, -d], [a.max(b), tall * 0.72, d], paint, Shape::Box);
            }
            let cushions = (inside * 2.0 / 0.75).round().clamp(1.0, 5.0);
            let wide = inside * 2.0 / cushions;
            for i in 0..cushions as usize {
                let x = -inside + wide * i as f32;
                block([x + 0.008, seat * 0.6, -d + back], [x + wide - 0.008, seat, d + 0.01], light, Shape::Box);
            }
        }
        "chair" => {
            let (leg, seat) = (0.02f32.min(w * 0.3), tall * 0.5);
            for (x, z) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let (x, z) = (x * (w - leg), z * (d - leg));
                let top = if z < 0.0 { tall } else { seat - 0.04 };
                block([x - leg, 0.0, z - leg], [x + leg, top, z + leg], dark, Shape::Box);
            }
            block([-w, seat - 0.04, -d + leg * 2.0], [w, seat, d], paint, Shape::Box);
            block([-w + leg * 2.0, seat + tall * 0.2, -d + leg * 0.6], [w - leg * 2.0, tall * 0.98, -d + leg * 1.4], paint, Shape::Box);
        }
        "table" => {
            let (leg, top) = (0.035f32.min(w * 0.3).min(d * 0.3), 0.04f32.min(h));
            block([-w, tall - top, -d], [w, tall, d], paint, Shape::Box);
            for (x, z) in [(-1.0f32, -1.0f32), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let (x, z) = (x * (w - leg * 1.6), z * (d - leg * 1.6));
                block([x - leg, 0.0, z - leg], [x + leg, tall - top, z + leg], dark, Shape::Box);
            }
        }
        "round_table" => {
            let top = 0.04f32.min(h);
            block([-w, tall - top, -d], [w, tall, d], paint, Shape::Cylinder);
            block([-w * 0.1, 0.03, -d * 0.1], [w * 0.1, tall - top, d * 0.1], dark, Shape::Cylinder);
            block([-w * 0.5, 0.0, -d * 0.5], [w * 0.5, 0.03, d * 0.5], dark, Shape::Cylinder);
        }
        "bed" => {
            let (head, base, top) = ((d * 0.2).min(0.07), tall * 0.28, tall * 0.5);
            const WOOD: Vec3 = [0.18, 0.10, 0.055];
            block([-w, 0.0, -d], [w, tall, -d + head], WOOD, Shape::Box);
            block([-w, 0.0, -d + head], [w, base, d], WOOD, Shape::Box);
            block([-w * 0.97, base, -d + head], [w * 0.97, top, d * 0.985], CLOTH, Shape::Box);
            // The blanket, turned down below the pillows.
            block([-w * 0.985, base * 1.05, -d * 0.45], [w * 0.985, top + 0.025, d * 0.995], paint, Shape::Box);
            let pillows = if w > 0.6 { 2 } else { 1 };
            let wide = w * 1.8 / pillows as f32;
            for i in 0..pillows {
                let x = -w * 0.9 + wide * i as f32;
                block([x + wide * 0.06, top, -d + head + 0.05], [x + wide * 0.94, top + 0.11, -d * 0.55], [0.82, 0.81, 0.78], Shape::Box);
            }
        }
        "shelves" => {
            let board = 0.0125f32.min(w * 0.2);
            for side in [-1.0f32, 1.0] {
                let x = side * (w - board);
                block([x - board, 0.0, -d], [x + board, tall, d], paint, Shape::Box);
            }
            let inside = w - board * 2.0;
            block([-inside, 0.0, -d], [inside, tall, -d + 0.01], dark, Shape::Box);
            let gaps = (tall / 0.38).round().clamp(1.0, 8.0);
            for i in 0..=gaps as usize {
                let y = (tall - board * 2.0) * i as f32 / gaps;
                block([-inside, y, -d + 0.01], [inside, y + board * 2.0, d * 0.98], paint, Shape::Box);
            }
        }
        "cabinet" => {
            let (toe, top) = ((tall * 0.12).min(0.09), (tall * 0.1).min(0.04));
            block([-w * 0.98, 0.0, -d], [w * 0.98, toe, d - 0.07f32.min(d)], dark, Shape::Box);
            block([-w, toe, -d], [w, tall - top, d - 0.035], dark, Shape::Box);
            block([-w, tall - top, -d], [w, tall, d], light, Shape::Box);
            let doors = (w * 2.0 / 0.55).round().clamp(1.0, 10.0);
            let wide = w * 2.0 / doors;
            for i in 0..doors as usize {
                let x = -w + wide * i as f32;
                block([x + 0.004, toe, d - 0.035], [x + wide - 0.004, tall - top - 0.008, d - 0.017], paint, Shape::Box);
            }
        }
        // A screen on a foot.
        _ => {
            let foot = (tall * 0.1).min(0.07);
            block([-w * 0.3, 0.0, -d], [w * 0.3, 0.015, d], dark, Shape::Box);
            block([-0.04f32.min(w), 0.015, -0.02], [0.04f32.min(w), foot, 0.02], dark, Shape::Box);
            block([-w, foot, -0.025f32.min(d)], [w, tall, 0.025f32.min(d)], paint, Shape::Box);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At its usual size, tiny and huge, everything stays in the box it's picked and lined up by.
    #[test]
    fn furniture_stays_within_its_size() {
        for f in &ALL {
            for by in [0.2f32, 1.0, 4.0] {
                let half = f.size.map(|s| s as f32 * by / 2.0);
                let parts = parts(f.kind, half, [0.5; 3]).unwrap();
                assert!((3..=20).contains(&parts.len()), "{} has {}", f.kind, parts.len());
                let mut top = 0.0f32;
                for (at, size, _, _) in parts {
                    for a in [0, 2] {
                        assert!(at[a].abs() + size[a] <= half[a] + 0.021, "{} at {by}: {at:?} {size:?} of {half:?}", f.kind);
                    }
                    assert!(at[1] - size[1] > -1e-4 && at[1] + size[1] <= half[1] * 2.0 + 0.001, "{} at {by}: {at:?} {size:?} of {half:?}", f.kind);
                    top = top.max(at[1] + size[1]);
                }
                assert!((top - half[1] * 2.0).abs() < half[1] * 0.05 + 0.01, "{} reaches its height", f.kind);
            }
        }
        assert!(parts("box", [1.0; 3], [1.0; 3]).is_none());
    }
}
