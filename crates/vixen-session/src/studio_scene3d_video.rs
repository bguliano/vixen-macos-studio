//! `preview3d_video`: a span of a sequence through a 3D scene as one video with its audio, and, if asked, a second view of
//! the scene or a 2D preview beside it (#89).
use super::{frame, geometry::Compiled, live::Sources, props::Props};
use crate::app::AppCore;
use crate::sequence::SequenceSession;
use crate::studio_preview::{self as flat, video, Range};
use crate::studio_sequence as sequence;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::path::PathBuf;
use uuid::Uuid;
use vixen_core::TimeSpan;
use vixen_render::scene3d::{Camera, Model, Renderer3d};

const LONGEST_MS: f64 = 900_000.0;
/// The narrowest either view may be.
const NARROWEST: u32 = 64;

/// One view of the scene, kept on the GPU between frames.
fn scene_view(model: &Model, camera: Camera, width: u32, height: u32) -> Result<Renderer3d, String> {
    let mut renderer = Renderer3d::headless(width, height).map_err(|e| format!("The 3D preview needs a GPU: {e}"))?;
    renderer.set_model(model);
    renderer.set_camera(camera);
    Ok(renderer)
}

fn draw_scene(renderer: &mut Renderer3d, colors: &[u32], width: u32, height: u32) -> Result<image::RgbaImage, String> {
    renderer.set_light_colors(colors);
    renderer.render().map_err(|e| e.to_string())?;
    image::RgbaImage::from_raw(width, height, renderer.read_pixels()).ok_or("The GPU returned no picture".into())
}

/// What's at the right of the main view.
enum Beside {
    Scene(Renderer3d),
    /// A 2D preview, and the picture it paints, in the middle of its part of the frame.
    Flat(Box<flat::Renderer>, image::RgbaImage),
}

/// A 2D preview, or one element's lights in it, as large as fits.
fn flat_view(core: &AppCore, shared: &Mutex<SequenceSession>, args: &Value, width: u32, height: u32) -> Result<Beside, String> {
    let mut renderer = flat::Renderer::new(core, shared, sequence::uuid(args, "previewId")?, 1.0, false)?;
    let [x, y, w, h] = if args.get("fit").is_some() {
        let (_, elements) = sequence::element_and_below(core, sequence::uuid(args, "fit")?).map_err(|e| format!("fit: {e}"))?;
        let padding = args["padding"].as_f64().unwrap_or(12.0) as f32;
        let [x, y, w, h] = renderer.bounds_of(&elements).ok_or("This preview shows none of the fit target's lights")?;
        [x - padding, y - padding, w + 2.0 * padding, h + 2.0 * padding]
    } else if args.get("padding").is_some() {
        return Err("padding goes with fit".into());
    } else {
        let (w, h) = renderer.canvas();
        [0.0, 0.0, w, h]
    };
    renderer.frame([x, y, w, h], (width as f32 / w).min(height as f32 / h).min(8.0));
    renderer.smooth(true);
    // Without the 2D renderer's GPU path it paints on the CPU, as preview_video does.
    let _ = renderer.use_gpu();
    let (w, h) = renderer.size();
    Ok(Beside::Flat(Box::new(renderer), image::RgbaImage::new(w, h)))
}

pub fn execute(core: &AppCore, args: &Value) -> Result<Value, String> {
    if args["confirm"] != true {
        return Err("Explicit confirm:true is required".into());
    }
    sequence::video_name(args, args["file"].as_str().unwrap_or(""))?;
    let encoding = sequence::encoding(args)?;
    let size = |key: &str, default: u64| args[key].as_u64().unwrap_or(default).next_multiple_of(2) as u32;
    let (width, height) = (size("width", 1280), size("height", 720));
    if !matches!(encoding, flat::Encoding::ProRes4444) && u64::from(width) * u64::from(height) > flat::MAX_H264_PIXELS {
        return Err(format!("Keep within 4096x2304 pixels for H.264, not {width}x{height}"));
    }
    let beside = args.get("beside");
    let beside_width = beside.map_or(0, |b| b["width"].as_u64().map_or((width / 3).max(NARROWEST), |w| w as u32));
    if beside_width + NARROWEST > width {
        return Err(format!("beside leaves less than {NARROWEST} px of {width} for the main view"));
    }
    let main_width = width - beside_width;

    let library = core.studio_display.scene3d.library(core);
    let scene = library.scene(args["sceneId"].as_str().unwrap_or("")).ok_or("3D scene not found; preview3d_list gives the ids")?;
    let compiled = Compiled::with(scene, Some(&Props { core }));
    drop(library);
    let camera = frame::camera(&compiled, args)?;
    let beside_camera = match beside {
        Some(b) if b.get("previewId").is_some() => {
            if ["cameraId", "position", "target"].iter().any(|k| b.get(*k).is_some()) {
                return Err("beside takes previewId, or a view of the scene, not both".into());
            }
            None
        }
        Some(b) if b.get("fit").is_some() || b.get("padding").is_some() => return Err("beside: fit and padding go with previewId".into()),
        Some(b) => Some(frame::camera(&compiled, b).map_err(|e| format!("beside: {e}"))?),
        None => None,
    };

    let session = sequence::find(core, sequence::uuid(args, "sequenceId")?)?;
    let (length, audio, _in_use) = {
        let s = session.lock();
        let audio = crate::export::audio_file_name(s.document(), &core.paths);
        let audio = (!audio.is_empty()).then(|| PathBuf::from(audio)).filter(|p| p.is_file());
        (s.length().total_ms(), audio, core.studio_display.begin_output(s.playback_id()))
    };
    let start_ms = args["startMs"].as_f64().unwrap_or(0.0);
    let end_ms = args["endMs"].as_f64().unwrap_or(length).min(length);
    if start_ms >= end_ms {
        return Err(format!("startMs must be before endMs and inside the sequence (0..{length})"));
    }
    if end_ms - start_ms > LONGEST_MS {
        return Err("A preview video is limited to 15 minutes".into());
    }
    let range = Range { preview_id: Uuid::nil(), start_ms, end_ms, fps: args["fps"].as_f64().unwrap_or(25.0), glow: false };
    let path = sequence::output_file(core, args, "file")?;

    let _turn = sequence::output_turn(core)?;
    let started = std::time::Instant::now();
    let schedule = flat::rendered(core, &session)?.schedule();
    let sources = Sources::of(&compiled, &core.system.read().tree, schedule.elements());
    let model = Model::build(&compiled.layout);
    let mut main = scene_view(&model, camera, main_width, height)?;
    let mut side = match (beside, beside_camera) {
        (Some(_), Some(camera)) => Some(Beside::Scene(scene_view(&model, camera, beside_width, height)?)),
        (Some(b), None) => Some(flat_view(core, &session, b, beside_width, height)?),
        (None, _) => None,
    };

    let mut image = image::RgbaImage::from_pixel(width, height, image::Rgba([0, 0, 0, 255]));
    let (mut scratch, mut states) = (Default::default(), Vec::new());
    let (mut colors, mut shown) = (Vec::new(), None::<Vec<u32>>);
    let (mut max_lit, mut max_dots, mut bright, mut brightest, mut total) = (0, 0, 0.0f64, 0.0f64, 0.0f64);
    let (first_dot, links) = (compiled.layout.lights.len(), compiled.links.len());
    let mut times = range.times();
    let codec = encoding.codec(width, height, range.fps);
    let written = video::write(&path, codec, width, height, range.fps, start_ms, end_ms, audio.as_deref().filter(|_| args["withAudio"] != false), &mut |bgra, row| {
        let Some(time) = times.next() else { return Ok(false) };
        schedule.evaluate(TimeSpan::from_ms(time), &mut scratch, &mut states);
        sources.colors(&states, &mut colors);
        // The camera stands still, so the scene only changes when a light does.
        if shown.as_ref() != Some(&colors) {
            let picture = draw_scene(&mut main, &colors, main_width, height)?;
            bright = frame::brightness(&picture);
            image::imageops::replace(&mut image, &picture, 0, 0);
            if let Some(Beside::Scene(renderer)) = &mut side {
                let picture = draw_scene(renderer, &colors, beside_width, height)?;
                image::imageops::replace(&mut image, &picture, i64::from(main_width), 0);
            }
            let lit = |colors: &[u32]| colors.iter().filter(|c| **c != 0).count();
            max_lit = max_lit.max(lit(&colors[..links]));
            max_dots = max_dots.max(lit(&colors[first_dot..]));
            shown = Some(colors.clone());
        }
        if let Some(Beside::Flat(renderer, picture)) = &mut side {
            renderer.paint(time, picture);
            let middle = |room: u32, size: u32| i64::from(room.saturating_sub(size) / 2);
            image::imageops::replace(&mut image, picture, i64::from(main_width) + middle(beside_width, picture.width()), middle(height, picture.height()));
        }
        brightest = brightest.max(bright);
        total += bright;
        flat::fill_bgra(&image, bgra, row);
        Ok(true)
    })?;
    let mean = (total / written.frames.max(1) as f64 * 10.0).round() / 10.0;
    Ok(json!({
        "path": path,
        "width": width,
        "height": height,
        "beside": side.as_ref().map(|s| json!({"shows": if matches!(s, Beside::Scene(_)) { "scene" } else { "preview" }, "x": main_width, "width": beside_width})),
        "fps": range.fps,
        "frames": written.frames,
        "startMs": start_ms,
        "endMs": end_ms,
        "audio": written.audio,
        "lights": links,
        "maxLit": max_lit,
        "propLights": colors.len().saturating_sub(first_dot),
        "maxPropLightsLit": max_dots,
        "brightnessPct": {"mean": mean, "max": brightest},
        "codec": codec.describe(),
        "seconds": (started.elapsed().as_secs_f64() * 100.0).round() / 100.0,
        "problems": compiled.problems,
    }))
}
