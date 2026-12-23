//! The 3D renderer, drawn offscreen and read back.
use vixen_render::scene3d::{encoded_rgb, normalize, Beam, face, linear_rgb, Camera, Dot, Layout, Light, Live3d, Mesh, Model, Placed, Renderer3d, Shape, Solid};
use vixen_render::{rgba, RenderError};

const W: u32 = 320;
const H: u32 = 240;

fn renderer() -> Option<Renderer3d> {
    match Renderer3d::headless(W, H) {
        Ok(r) => Some(r),
        Err(RenderError::NoAdapter) if std::env::var_os("VIXEN_RENDER_REQUIRE_GPU").is_none() => None,
        Err(e) => panic!("{e}"),
    }
}

fn block(shape: Shape, center: [f32; 3], half: [f32; 3]) -> Solid {
    Solid { shape, center, axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], half, color: [0.8; 3], faces: face::ALL }
}

fn floor() -> Solid {
    Solid { faces: face::TOP, ..block(Shape::Box, [0.0, -0.1, 0.0], [6.0, 0.1, 6.0]) }
}

fn bulb(position: [f32; 3]) -> Light {
    Light::bulb(position, 0.1, 1.0)
}

/// High over the floor, looking down and a little forward.
const ABOVE: Camera = Camera { eye: [0.0, 9.0, 4.0], target: [0.0, 0.0, 0.0], field_of_view: 60.0 };

struct Shot(Vec<u8>);
impl Shot {
    fn at(&self, camera: &Camera, p: [f32; 3]) -> [i32; 3] {
        let [x, y] = camera.project(p, W as f32, H as f32).unwrap();
        let i = ((y as u32 * W + x as u32) * 4) as usize;
        [self.0[i], self.0[i + 1], self.0[i + 2]].map(i32::from)
    }
}

fn shoot(r: &mut Renderer3d, layout: &Layout, colors: &[u32]) -> Shot {
    r.set_model(&Model::build(layout));
    r.set_camera(ABOVE);
    r.set_light_colors(colors);
    r.render().unwrap();
    Shot(r.read_pixels())
}

const WHITE: u32 = rgba(255, 255, 255, 255);

#[test]
fn light_falls_off_with_distance_and_colours_add() {
    let Some(mut r) = renderer() else { return };
    let layout = Layout { solids: vec![floor()], lights: vec![bulb([-2.0, 1.0, 0.0]), bulb([2.0, 1.0, 0.0])], ..Layout::default() };
    let shot = shoot(&mut r, &layout, &[rgba(255, 0, 0, 255), 0]);
    let (near, middle, far) = (shot.at(&ABOVE, [-2.0, 0.0, 0.6]), shot.at(&ABOVE, [0.0, 0.0, 0.0]), shot.at(&ABOVE, [3.0, 0.0, 0.0]));
    assert!(near[0] > middle[0] + 20 && middle[0] > far[0] + 10, "{near:?} {middle:?} {far:?}");
    assert!(near[1] <= 1 && near[2] <= 1);

    let one = middle[0];
    let mixed = shoot(&mut r, &layout, &[rgba(255, 0, 0, 255), rgba(0, 0, 255, 255)]).at(&ABOVE, [0.0, 0.0, 0.0]);
    assert!((mixed[0] - one).abs() <= 2 && (mixed[2] - one).abs() <= 2 && mixed[1] <= 1, "{mixed:?} against {one}");
    let half = shoot(&mut r, &layout, &[rgba(255, 0, 0, 128), 0]).at(&ABOVE, [0.0, 0.0, 0.0]);
    assert!(half[0] < one - 10 && half[0] > 0, "{half:?}");
}

#[test]
fn each_shape_casts_a_shadow_of_its_own_outline() {
    let Some(mut r) = renderer() else { return };
    for shape in [Shape::Box, Shape::Cylinder, Shape::Sphere] {
        let layout = Layout { solids: vec![floor(), block(shape, [0.0, 1.0, 0.0], [0.5, 0.1, 0.5])], lights: vec![bulb([0.0, 2.0, 0.0])], ..Layout::default() };
        let shot = shoot(&mut r, &layout, &[WHITE]);
        // The shape at 1 m under a bulb at 2 m doubles in size on the floor. (0.85, 0.85) is inside a square's shadow
        // and outside a round one's.
        assert!(shot.at(&ABOVE, [0.75, 0.0, 0.0])[0] < 3, "{shape:?}");
        assert!(shot.at(&ABOVE, [1.4, 0.0, 0.0])[0] > 40, "{shape:?}");
        assert_eq!(shot.at(&ABOVE, [0.85, 0.0, 0.85])[0] < 3, shape == Shape::Box, "{shape:?}");
    }
}

/// A bigger bulb blurs its shadows' edges about where a small one has them sharp, and nothing else changes.
#[test]
fn a_wide_bulb_softens_only_the_edges_of_shadows() {
    let Some(mut r) = renderer() else { return };
    for shape in [Shape::Box, Shape::Cylinder, Shape::Sphere, Shape::Roof] {
        let mut across = |radius: f32| {
            let layout = Layout { solids: vec![floor(), block(shape, [0.0, 1.0, 0.0], [0.5, 0.1, 0.5])], lights: vec![Light::bulb([0.0, 2.0, 0.0], radius, 1.0)], ..Layout::default() };
            let shot = shoot(&mut r, &layout, &[WHITE]);
            // Averaged along the edge, as the eye does.
            [0.75f32, 0.95, 1.2, 1.7].map(|x| (-6..=6).map(|z| shot.at(&ABOVE, [x, 0.0, z as f32 * 0.03])[0]).sum::<i32>() / 13)
        };
        let (sharp, soft) = (across(0.005), across(0.25));
        assert!(sharp[1] < 3 && soft[1] > 8, "light gets in under the edge, {shape:?}: {sharp:?} {soft:?}");
        assert!(soft[2] + 3 < sharp[2], "and is lost outside it, {shape:?}: {sharp:?} {soft:?}");
        assert!(soft[0] < soft[1] && soft[1] < soft[2] && (soft[3] - sharp[3]).abs() <= 2, "{shape:?}: {sharp:?} {soft:?}");
    }
}

#[test]
fn a_beam_lights_only_where_it_points() {
    let Some(mut r) = renderer() else { return };
    let mut spot = |aim: [f32; 3], half: f32| {
        let light = Light { beam: Some(Beam { aim: normalize(aim), half }), ..bulb([0.0, 2.0, 0.0]) };
        shoot(&mut r, &Layout { solids: vec![floor()], lights: vec![light], ..Layout::default() }, &[WHITE])
    };
    // 30 degrees each way from 2 m up reaches 1.15 m out.
    let down = spot([0.0, -1.0, 0.0], 30f32.to_radians());
    assert!(down.at(&ABOVE, [0.35, 0.0, 0.0])[0] > 60 && down.at(&ABOVE, [1.05, 0.0, 0.0])[0] < down.at(&ABOVE, [0.6, 0.0, 0.0])[0]);
    assert!(down.at(&ABOVE, [1.25, 0.0, 0.0])[0] < 3);
    let aside = spot([1.0, -1.0, 0.0], 15f32.to_radians());
    assert!(aside.at(&ABOVE, [2.0, 0.0, 0.0])[0] > 30 && aside.at(&ABOVE, [0.4, 0.0, 0.0])[0] < 3 && aside.at(&ABOVE, [-2.0, 0.0, 0.0])[0] < 3);
}

/// Light going over a roof's back slope reaches the ground a box of the same size would shade, and its ridge still shades.
#[test]
fn a_roof_shades_as_a_gable_not_as_its_box() {
    let Some(mut r) = renderer() else { return };
    let mut shot = |shape| {
        let light = Light { brightness: 8.0, ..bulb([0.0, 3.0, 2.0]) };
        shoot(&mut r, &Layout { solids: vec![floor(), block(shape, [0.0, 1.0, 0.0], [0.5, 1.0, 1.0])], lights: vec![light], ..Layout::default() }, &[WHITE])
    };
    let (roof, boxy) = (shot(Shape::Roof), shot(Shape::Box));
    let (over, behind) = ([0.0, 0.0, -4.0], [0.0, 0.0, -2.0]);
    assert!(roof.at(&ABOVE, over)[0] > 10 && boxy.at(&ABOVE, over)[0] < 3, "{:?} {:?}", roof.at(&ABOVE, over), boxy.at(&ABOVE, over));
    assert!(roof.at(&ABOVE, behind)[0] < 3, "{:?}", roof.at(&ABOVE, behind));
}

#[test]
fn a_dark_room_is_dark_and_ambient_lifts_it() {
    let Some(mut r) = renderer() else { return };
    let mut layout = Layout { solids: vec![floor()], lights: vec![bulb([0.0, 1.0, 0.0])], ..Layout::default() };
    let mut last = -1;
    for ambient in [0.0, 0.3, 1.0] {
        layout.ambient = ambient;
        let level = shoot(&mut r, &layout, &[0]).at(&ABOVE, [2.0, 0.0, 0.0])[0];
        assert!(level > last && (ambient > 0.0 || level == 0), "{ambient}: {level}");
        last = level;
    }
    assert!(last > 120, "a bright room is bright: {last}");
}

/// A bulb is the colour the 2D preview draws for the same light: straight alpha over black, in encoded values.
#[test]
fn a_bulb_is_exactly_its_2d_colour() {
    let Some(mut r) = renderer() else { return };
    let layout = Layout { lights: vec![Light { radius: 0.5, ..bulb([0.0, 0.0, 0.0]) }], ..Layout::default() };
    for (color, wanted) in [(rgba(255, 128, 0, 255), [255, 128, 0]), (rgba(40, 90, 200, 255), [40, 90, 200])] {
        let got = shoot(&mut r, &layout, &[color]).at(&ABOVE, [0.0, 0.0, 0.0]);
        assert!(got.iter().zip(wanted).all(|(g, w): (&i32, i32)| (g - w).abs() <= 1), "{got:?} {wanted:?}");
    }
    let half = shoot(&mut r, &layout, &[rgba(255, 0, 0, 128)]).at(&ABOVE, [0.0, 0.0, 0.0]);
    assert!((half[0] - 128).abs() <= 14, "half level over dim glass: {half:?}");
}

/// A prop's dots are their 2D colours with nothing round them, light nothing, and cover what's behind whichever is drawn first;
/// its glow lights what's near and isn't drawn itself.
#[test]
fn dots_are_exact_and_only_their_glow_lights() {
    let Some(mut r) = renderer() else { return };
    let dot = |y: f32, radius: f32| Dot { position: [0.0, y, 0.0], radius };
    let camera = Camera { eye: [0.0, 9.0, 0.01], target: [0.0, 0.0, 0.0], field_of_view: 60.0 };
    let mut shoot = |layout: &Layout, colors: &[u32]| {
        r.set_model(&Model::build(layout));
        r.set_camera(camera);
        r.set_light_colors(colors);
        r.render().unwrap();
        Shot(r.read_pixels())
    };
    let (red, blue) = (rgba(255, 0, 0, 255), rgba(0, 0, 255, 255));
    let layout = Layout { solids: vec![floor()], lights: vec![Light::glow([2.0, 0.5, 0.0], 1.0, 0.3)], dots: vec![dot(2.0, 0.4), dot(1.0, 0.6)], ..Layout::default() };
    let shot = shoot(&layout, &[0, red, blue]);
    assert_eq!(shot.at(&camera, [0.0, 2.0, 0.0]), [255, 0, 0], "the nearer one, though it's drawn first");
    assert_eq!(shot.at(&camera, [0.55, 1.0, 0.0]), [0, 0, 255], "the edge of the farther one");
    assert!(shot.at(&camera, [0.9, 1.0, 0.0]).iter().all(|c| *c < 3), "no halo and no light: {:?}", shot.at(&camera, [0.9, 1.0, 0.0]));
    let shot = shoot(&layout, &[WHITE, 0, 0]);
    let (under, beside) = (shot.at(&camera, [2.0, 0.0, 0.0])[0], shot.at(&camera, [2.6, 0.0, 0.0])[0]);
    assert!(under > 60 && under < 250 && beside > 40, "{under} {beside}");
    for rgb in [[0, 1, 9], [90, 128, 255]] {
        assert_eq!(encoded_rgb(linear_rgb(rgb)), rgb);
    }
}

#[test]
fn an_empty_scene_and_a_zero_size_are_fine() {
    let Some(mut r) = renderer() else { return };
    shoot(&mut r, &Layout::default(), &[WHITE, WHITE]);
    r.resize(0, 0);
    assert!(r.render().unwrap().skipped.is_some());
    assert!(r.read_pixels().is_empty());
    r.resize(64, 64);
    r.render().unwrap();
    assert_eq!(r.read_pixels().len(), 64 * 64 * 4);
}

#[test]
fn a_live_renderer_draws_only_when_something_changed() {
    let Some(r) = renderer() else { return };
    let live = Live3d::new(r).unwrap();
    let layout = Layout { solids: vec![Solid { color: linear_rgb([200, 200, 200]), ..floor() }], lights: vec![bulb([0.0, 1.0, 0.0])], ..Layout::default() };
    live.set_camera(ABOVE);
    // Colours that arrive before the scene still count.
    live.publish_colors(&[WHITE]);
    live.set_model(Model::build(&layout).into());
    let lit = Shot(live.read_pixels()).at(&ABOVE, [1.0, 0.0, 0.0]);
    assert!(lit[0] > 40, "{lit:?}");
    let frames = live.stats().frames_rendered;
    for _ in 0..20 {
        live.publish_colors(&[WHITE]);
        live.set_camera(ABOVE);
    }
    live.read_pixels();
    assert_eq!(live.stats().frames_rendered, frames);
    live.publish_colors(&[0]);
    assert!(Shot(live.read_pixels()).at(&ABOVE, [1.0, 0.0, 0.0])[0] < 3);
    assert_eq!(live.stats().last_error, None);
}

/// A level sheet of small triangles, `half` metres to each side, facing up or down, as part of a room model.
fn sheet(half: f32, y: f32, up: bool) -> Placed {
    const CELLS: u32 = 40;
    let points: Vec<[f32; 3]> = (0..=CELLS).flat_map(|j| (0..=CELLS).map(move |i| [(i as f32 / CELLS as f32 * 2.0 - 1.0) * half, 0.0, (j as f32 / CELLS as f32 * 2.0 - 1.0) * half])).collect();
    let mut triangles = Vec::new();
    for a in (0..CELLS).flat_map(|j| (0..CELLS).map(move |i| j * (CELLS + 1) + i)) {
        let b = a + CELLS + 1;
        for [p, q, r] in [[a, b, a + 1], [a + 1, b, b + 1]] {
            triangles.push(if up { [p, q, r] } else { [p, r, q] });
        }
    }
    let colors = vec![encoded_rgb([0.8; 3]); points.len()];
    let mesh = Mesh::new(format!("{half} {y} {up}"), points, colors, triangles).unwrap();
    Placed { mesh: mesh.into(), at: [0.0, y, 0.0], axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], by: [1.0; 3] }
}

#[test]
fn a_room_model_is_lit_as_a_solid_is_and_shades_and_is_shaded() {
    let Some(mut r) = renderer() else { return };
    let light = || vec![bulb([0.0, 3.0, 0.0])];
    let table = block(Shape::Box, [0.0, 1.0, 0.0], [0.6, 0.05, 0.6]);
    let solid = Layout { solids: vec![floor(), table], lights: light(), ..Layout::default() };
    let scanned_floor = Layout { solids: vec![table], meshes: vec![sheet(6.0, 0.0, true)], lights: light(), ..Layout::default() };
    // Facing down, so it isn't seen from above, but still in the light's way.
    let scanned_table = Layout { solids: vec![floor()], meshes: vec![sheet(0.6, 1.0, false)], lights: light(), ..Layout::default() };
    let [a, b, c] = [&solid, &scanned_floor, &scanned_table].map(|l| shoot(&mut r, l, &[WHITE]));
    // In the open beside the table, and further off.
    for p in [[2.5, 0.0, 0.0], [-3.0, 0.0, 1.0], [0.0, 0.0, 3.0]] {
        let (solid, mesh, other) = (a.at(&ABOVE, p), b.at(&ABOVE, p), c.at(&ABOVE, p));
        assert!(solid[0] > 40 && (0..3).all(|i| (solid[i] - mesh[i]).abs() <= 6 && (solid[i] - other[i]).abs() <= 3), "{p:?}: {solid:?} {mesh:?} {other:?}");
    }
    // Under it, by the edge nearest the camera, where the table doesn't hide it.
    let under = [0.0, 0.0, 0.7];
    for (shot, what) in [(&a, "solid"), (&b, "scanned floor"), (&c, "scanned table")] {
        assert!(shot.at(&ABOVE, under)[0] < 45, "{what}: {:?}", shot.at(&ABOVE, under));
    }
}

#[test]
fn a_room_model_keeps_its_light_while_something_is_dragged() {
    let Some(mut r) = renderer() else { return };
    let layout = |x: f32, more: &[Light]| Layout { meshes: vec![sheet(6.0, 0.0, true)], lights: [&[bulb([x, 2.0, 0.0])], more].concat(), ..Layout::default() };
    let full = Model::build(&layout(-2.0, &[]));
    let at = |r: &mut Renderer3d, model: &Model, colors: &[u32]| {
        r.set_model(model);
        r.set_camera(ABOVE);
        r.set_light_colors(colors);
        r.render().unwrap();
        Shot(r.read_pixels()).at(&ABOVE, [-2.0, 0.0, 0.8])[0]
    };
    let lit = at(&mut r, &full, &[WHITE]);
    assert_eq!(at(&mut r, &Model::build_quickly(&layout(3.0, &[]), &full), &[WHITE]), lit, "as it was");
    // A light added before it in the list takes its place there, not its light.
    let quick = Model::build_quickly(&Layout { lights: vec![bulb([4.0, 2.0, 4.0]), bulb([-2.0, 2.0, 0.0])], ..layout(0.0, &[]) }, &full);
    assert_eq!((at(&mut r, &quick, &[0, WHITE]), at(&mut r, &quick, &[WHITE, 0])), (lit, 0));
    assert!(at(&mut r, &Model::build(&layout(3.0, &[])), &[WHITE]) < lit - 30);
    assert!(Model::build_unless(&layout(3.0, &[]), &|| true).is_none());
}
