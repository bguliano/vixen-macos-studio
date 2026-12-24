//! `preview3d_frame`: one picture of a 3D scene, at a moment of a sequence or with every light on or off.
use super::{geometry::Compiled, live::Sources, props::Props};
use crate::app::AppCore;
use serde_json::{json, Value};
use uuid::Uuid;
use vixen_core::TimeSpan;
use vixen_render::scene3d::{Camera, Model, Renderer3d};

/// What a picture with every light on lights its bulbs with: an ordinary warm bulb.
pub(super) const WARM: u32 = vixen_render::rgba(255, 197, 128, 255);

fn point(value: &Value) -> Option<[f32; 3]> {
    let p = value.as_array()?;
    Some(std::array::from_fn(|i| p.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32))
}

/// The view `cameraId`, or `position` and `target`, asks for; the whole scene without either.
pub(super) fn camera(compiled: &Compiled, args: &Value) -> Result<Camera, String> {
    Ok(match (args.get("cameraId").and_then(Value::as_str), point(&args["position"]), point(&args["target"])) {
        (Some(id), None, None) => compiled.cameras.iter().find(|c| c.0 == id).ok_or("That camera isn't in this scene")?.1,
        (None, Some(eye), Some(target)) if eye != target => Camera { eye, target, field_of_view: 60.0 },
        (None, None, None) => compiled.overview(),
        _ => return Err("Give cameraId, or both position and target, or neither".into()),
    })
}

/// The average of a picture's channels, in percent of full brightness.
pub(super) fn brightness(pixels: &[u8]) -> f64 {
    let sum: u64 = pixels.chunks_exact(4).flat_map(|p| &p[..3]).map(|c| u64::from(*c)).sum();
    (sum as f64 / (pixels.len() as f64 / 4.0 * 3.0 * 2.55) * 10.0).round() / 10.0
}

/// Each light's colour at a moment of an open sequence, as the live view shows it.
fn sequence_colors(core: &AppCore, compiled: &Compiled, sequence: &str, time_ms: f64) -> Result<Vec<u32>, String> {
    let id = Uuid::parse_str(sequence).map_err(|_| "sequenceId must be a UUID")?;
    let session = crate::studio_sequence::find(core, id)?;
    let _in_use = {
        let session = session.lock();
        if time_ms > session.length().total_ms() {
            return Err("Time outside sequence".into());
        }
        core.studio_display.begin_output(session.playback_id())
    };
    let schedule = crate::studio_preview::rendered(core, &session)?.schedule();
    let mut states = Vec::new();
    schedule.evaluate(TimeSpan::from_ms(time_ms), &mut Default::default(), &mut states);
    let mut colors = Vec::new();
    Sources::of(compiled, &core.system.read().tree, schedule.elements()).colors(&states, &mut colors);
    Ok(colors)
}

pub fn execute(core: &AppCore, args: &Value) -> Result<Value, String> {
    if args["confirm"] != true {
        return Err("Explicit confirm:true is required".into());
    }
    let library = core.studio_display.scene3d.library(core);
    let scene = library.scene(args["sceneId"].as_str().unwrap_or("")).ok_or("3D scene not found; preview3d_list gives the ids")?;
    let compiled = Compiled::with(scene, Some(&Props { core }));
    let camera = camera(&compiled, args)?;
    let colors = match (args["sequenceId"].as_str(), args["timeMs"].as_f64()) {
        (Some(sequence), Some(time)) if args.get("lights").is_none() => sequence_colors(core, &compiled, sequence, time)?,
        (None, None) => vec![if args["lights"] == "off" { 0 } else { WARM }; compiled.colors()],
        _ => return Err("Give sequenceId and timeMs together, or lights on its own".into()),
    };
    let size = |key: &str, default: u64| args[key].as_u64().unwrap_or(default) as u32;
    let (width, height) = (size("width", 1280), size("height", 800));
    let file = args["file"].as_str().unwrap_or("");
    if !file.to_lowercase().ends_with(".png") {
        return Err("Use .png extension".into());
    }
    let path = crate::studio_sequence::output_file(core, args, "file")?;
    let _turn = crate::studio_sequence::output_turn(core)?;
    let model = Model::build(&compiled.layout);
    let pixels = picture(&model, &camera, &colors, width, height)?;
    let brightness = brightness(&pixels);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_raw(width, height, pixels)
        .ok_or("The GPU returned no picture")?
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    vixen_io::file::write_atomic(&path, &png.into_inner()).map_err(|e| e.to_string())?;
    let lit = |colors: &[u32]| colors.iter().filter(|c| **c != 0).count();
    let (lights, dots) = (&colors[..compiled.links.len()], &colors[compiled.layout.lights.len()..]);
    Ok(json!({"path": path, "width": width, "height": height, "lights": lights.len(), "lit": lit(lights), "propLights": dots.len(), "propLightsLit": lit(dots), "brightnessPct": brightness, "problems": compiled.problems}))
}

pub fn picture(model: &Model, camera: &Camera, colors: &[u32], width: u32, height: u32) -> Result<Vec<u8>, String> {
    let mut renderer = Renderer3d::headless(width, height).map_err(|e| format!("The 3D preview needs a GPU: {e}"))?;
    renderer.set_model(model);
    renderer.set_camera(*camera);
    renderer.set_light_colors(colors);
    renderer.render().map_err(|e| e.to_string())?;
    let pixels = renderer.read_pixels();
    (pixels.len() == (width * height * 4) as usize).then_some(pixels).ok_or("The GPU returned no picture".into())
}
