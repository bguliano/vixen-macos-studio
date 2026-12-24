use super::*;
use crate::app::AppCore;
use vixen_core::Curve;

const DECAY: Shape = Shape::HitDecay { lo: 0.5, fall_ms: 400.0 };

fn made(points: &[Point], shape: Shape, start: f64, span: f64) -> Made {
    curve(points, shape, start, span).unwrap().unwrap()
}

/// The curve's value at a time in the sequence, as an effect reads it.
fn read(points: &[Point], shape: Shape, start: f64, span: f64) -> impl Fn(f64) -> f64 {
    let c = Curve::from_points(made(points, shape, start, span).points);
    move |t| c.get_value((t - start) / span * 100.0)
}

fn near(a: f64, b: f64, within: f64) {
    assert!((a - b).abs() <= within, "{a} is not {b}");
}

#[test]
fn a_smooth_path_passes_every_point_never_overshoots_and_stops_where_it_turns() {
    let notes = [(1000.0, 10.0), (1300.0, 40.0), (2000.0, 90.0), (2500.0, 90.0), (3100.0, 20.0), (3400.0, 60.0)];
    let at = read(&notes, Shape::Smooth, 0.0, 4000.0);
    for (t, v) in notes {
        near(at(t), v, 0.01);
    }
    // It waits at the first point's value, rests between equal ones and stays at the last.
    for (t, v) in [(0.0, 10.0), (700.0, 10.0), (2250.0, 90.0), (4000.0, 60.0)] {
        near(at(t), v, 0.01);
    }
    for w in notes.windows(2) {
        let (low, high) = (w[0].1.min(w[1].1), w[0].1.max(w[1].1));
        let steps: Vec<f64> = (0..=50).map(|k| at(w[0].0 + (w[1].0 - w[0].0) * f64::from(k) / 50.0)).collect();
        assert!(steps.iter().all(|v| (low - 0.01..=high + 0.01).contains(v)), "{w:?}: {steps:?}");
        assert!(steps.windows(2).all(|s| (s[1] - s[0]) * (w[1].1 - w[0].1) >= -1e-9), "{w:?} goes one way: {steps:?}");
    }
    // Slow at the turn at 3100, quick half-way to it, and moving through 1300, where it doesn't turn.
    let moved = |t: f64| (at(t + 20.0) - at(t - 20.0)).abs();
    assert!(moved(3100.0) < 0.3 * moved(2800.0) && moved(1300.0) > 2.0, "{} {} {}", moved(3100.0), moved(2800.0), moved(1300.0));
}

#[test]
fn effects_end_to_end_join_up() {
    let notes = [(500.0, 0.0), (1700.0, 100.0), (2600.0, 30.0)];
    let whole = read(&notes, Shape::Smooth, 0.0, 3000.0);
    // The second effect has no point of its own, but the path runs through it.
    for start in [0.0, 1000.0, 2000.0] {
        let part = read(&notes, Shape::Smooth, start, 1000.0);
        for k in 0..=10 {
            let t = start + f64::from(k) * 100.0;
            near(part(t), whole(t), 1.1);
        }
    }
    assert_eq!(made(&notes, Shape::Smooth, 600.0, 500.0).inside, 0);
    assert!(curve(&notes, Shape::Smooth, 2700.0, 500.0).is_none() && curve(&notes, Shape::Smooth, 0.0, 400.0).is_none());
    assert!(curve(&notes, Shape::Step, 600.0, 500.0).is_none());
    // A hit's fall goes on in the next effect, and a hit on the join belongs to that one.
    let hits = [(800.0, 100.0), (1300.0, 80.0), (2000.0, 60.0)];
    near(read(&hits, DECAY, 0.0, 1000.0)(1000.0), read(&hits, DECAY, 1000.0, 1000.0)(1000.0), 0.01);
    near(read(&hits, DECAY, 1000.0, 1000.0)(2000.0), 40.0, 0.01);
    near(read(&hits, DECAY, 2000.0, 1000.0)(2000.0), 60.0, 0.01);
}

#[test]
fn steps_hold_and_hits_jump_and_die_away() {
    let points = [(500.0, 20.0), (1000.0, 80.0), (1500.0, 80.0), (2000.0, 0.0)];
    let step = made(&points, Shape::Step, 0.0, 3000.0);
    assert_eq!(step.points.len(), 6, "the repeated value adds nothing: {:?}", step.points);
    let at = read(&points, Shape::Step, 0.0, 3000.0);
    for (t, v) in [(0.0, 20.0), (998.0, 20.0), (1000.0, 80.0), (1998.0, 80.0), (2000.0, 0.0), (3000.0, 0.0)] {
        near(at(t), v, 0.01);
    }
    let hits = [(500.0, 100.0), (1500.0, 60.0), (1700.0, 90.0)];
    let at = read(&hits, DECAY, 0.0, 3000.0);
    // Resting, the hit, half-way down the fall (a quarter of it left), faded, held, the weaker hit, cut off by the next one.
    for (t, v) in [(0.0, 50.0), (498.0, 50.0), (500.0, 100.0), (700.0, 62.5), (900.0, 50.0), (1498.0, 50.0), (1500.0, 60.0), (1698.9, 37.6), (1700.0, 90.0), (2100.0, 45.0), (3000.0, 45.0)] {
        near(at(t), v, 0.7);
    }
    // A hit within a millisecond of the effect's start is on it.
    near(read(&[(1000.6, 90.0)], DECAY, 1000.0, 1000.0)(1000.0), 90.0, 0.01);
}

#[test]
fn it_stays_within_the_limit_by_itself_until_the_points_alone_are_too_many() {
    let zigzag = |n: usize| (0..n).map(|i| (100.0 + i as f64 * 150.0, if i % 2 == 0 { 10.0 } else { 90.0 })).collect::<Vec<Point>>();
    for (shape, most) in [(Shape::Smooth, 126), (Shape::Step, 63), (DECAY, 63), (Shape::HitDecay { lo: 0.5, fall_ms: 80.0 }, 42)] {
        for n in [5, most / 2, most] {
            let points = zigzag(n);
            let m = made(&points, shape, 0.0, 150.0 * n as f64 + 100.0);
            assert!(m.points.len() <= MAX_POINTS, "{n}: {}", m.points.len());
            // Steps have no bends to give up, and a few points leave room for all of them.
            assert!(m.within == 0.5 || (n > 5 && shape != Shape::Step), "{n}: {}", m.within);
            assert!(m.points.windows(2).all(|w| w[0].0 < w[1].0), "{:?}", m.points);
            let at = read(&points, shape, 0.0, 150.0 * n as f64 + 100.0);
            points.iter().for_each(|p| near(at(p.0), p.1, 0.01));
        }
        let points = zigzag(most + 3);
        assert!(curve(&points, shape, 0.0, 150.0 * points.len() as f64 + 100.0).unwrap().is_err(), "{most}");
    }
    // Points crammed closer than a jump takes still come out in order.
    let close: Vec<Point> = (0..30).map(|i| (f64::from(i) * 1.2, f64::from(i % 2) * 100.0)).collect();
    for shape in [Shape::Smooth, Shape::Step, DECAY] {
        let m = made(&close, shape, 0.0, 50.0);
        assert!(m.points.windows(2).all(|w| w[0].0 < w[1].0), "{:?}", m.points);
    }
}

/// A pixel effect of `span` ms at the default update interval.
fn every_50(span: f64) -> Sampling {
    Sampling { step: 50.0, frames: (span / 50.0) as usize, span }
}

#[test]
fn jumps_move_to_the_nearest_reading() {
    let hits = [(-26.0, 10.0), (-25.0, 20.0), (120.0, 90.0), (140.0, 60.0), (174.0, 50.0), (974.0, 80.0), (975.0, 70.0)];
    let (out, moved) = on_readings(&hits, DECAY, every_50(1000.0), 1000.0);
    // Too early, on the start, two on 100 and 150 with the strongest kept, the last reading, and the next effect's.
    assert_eq!(out, [(-26.0, 10.0), (0.0, 20.0), (100.0, 90.0), (150.0, 60.0), (950.0, 80.0), (1000.0, 70.0)]);
    assert_eq!(moved, 25.0);
    assert_eq!(on_readings(&[(130.0, 90.0), (160.0, 40.0)], DECAY, every_50(1000.0), 1000.0).0, [(150.0, 90.0)]);
    assert_eq!(on_readings(&[(130.0, 90.0), (160.0, 40.0)], Shape::Step, every_50(1000.0), 1000.0).0, [(150.0, 40.0)]);
    // 1040 ms is 20 readings, the last held for 90: what is nearer the end is the next effect's, the rest isn't lost.
    let (out, _) = on_readings(&[(1010.0, 90.0), (1020.0, 80.0)], DECAY, every_50(1040.0), 1040.0);
    assert_eq!(out, [(950.0, 90.0), (1040.0, 80.0)]);
}

/// Each light's level (or on and off) every 5 ms, as `effect` really renders over `ms`.
pub(crate) fn rendered(effect: &str, ms: i64, params: &[(&'static str, vixen_effects::framework::ParamValue)]) -> Vec<Vec<f64>> {
    use vixen_core::{ElementTree, StateValue, TimeSpan};
    let mut tree = ElementTree::new();
    let strings: Vec<_> = (0..11).map(|i| tree.add_string(&format!("S{i}"), 1)).collect();
    let group = tree.add_node(uuid::Uuid::new_v4(), "Tree", None);
    strings.iter().for_each(|s| tree.add_child(group, *s));
    // A Wipe only lights elements that have a place.
    vixen_effects::testing::add_locations(&mut tree, group);
    let d = vixen_effect_registry::all().iter().find(|d| d.name == effect).unwrap();
    let out = vixen_effects::testing::render_with(d, &tree, &[group], ms, |p| {
        for (name, value) in params {
            assert!(p.set(name, value.clone()), "{name}");
        }
    });
    let lights: Vec<_> = strings.iter().flat_map(|s| tree.distinct_elements(*s)).collect();
    (0..ms / 5)
        .map(|k| {
            let t = TimeSpan::from_ms_i(k * 5);
            let level = |e| {
                let states = out.map.get(e).into_iter().flatten().filter(|n| n.start <= t && t < n.end);
                states
                    .map(|n| match n.intent.state_at(t - n.start) {
                        StateValue::Rgb(c) => f64::from(c.r.max(c.g).max(c.b)) / 2.55,
                        StateValue::Lighting(l) => l.intensity * 100.0,
                        _ => 0.0,
                    })
                    .fold(0.0, f64::max)
            };
            lights.iter().map(level).collect()
        })
        .collect()
}

/// The points as the tool plans them for an effect that starts at `start`.
fn planned(effect: &str, name: &str, points: &[Point], shape: Shape, start: f64, length: f64) -> vixen_effects::framework::ParamValue {
    let d = vixen_effect_registry::all().iter().find(|d| d.name == effect).unwrap();
    let by = sampling(d, name, length, 50.0);
    let from_start: Vec<Point> = points.iter().map(|p| (p.0 - start, p.1)).collect();
    let timed = by.map_or(from_start.clone(), |by| on_readings(&from_start, shape, by, length).0);
    let made = curve(&timed, shape, 0.0, by.map_or(length, |b| b.span)).unwrap().unwrap();
    vixen_effects::framework::ParamValue::Curve(Curve::from_points(made.points))
}

#[test]
fn rendered_hits_land_within_half_a_reading_at_full_height() {
    use vixen_effects::framework::ParamValue;
    // Off the effect's 50 ms readings by every amount, in an effect that starts at an odd time.
    let hits: Vec<Point> = (0..9).map(|i| (1013.0 + 300.0 + f64::from(i) * 407.0, 100.0)).collect();
    let decay = Shape::HitDecay { lo: 0.2, fall_ms: 200.0 };
    let white = ParamValue::Gradient(vixen_core::ColorGradient::solid(vixen_core::Color::rgb(255, 255, 255)));
    let seen = |curve: ParamValue| {
        let frames = rendered("Colorwash", 4000, &[("LevelCurve", curve), ("Color", white.clone())]);
        let level: Vec<f64> = frames.iter().map(|f| f[0]).collect();
        // When each hit's light comes up, how late, and how bright.
        hits.iter().map(|h| {
            let from = ((h.0 - 1013.0 - 40.0) / 5.0) as usize;
            let up = (from..from + 24).find(|k| level[*k] > level[*k - 1] + 20.0).unwrap();
            (up as f64 * 5.0 - (h.0 - 1013.0), level[up])
        }).collect::<Vec<_>>()
    };
    let landed = seen(planned("Colorwash", "LevelCurve", &hits, decay, 1013.0, 4000.0));
    assert!(landed.iter().all(|(late, level)| late.abs() <= 25.0 && *level > 99.0), "{landed:?}");
    // The same hits at their own times, which is what this replaces: later and weaker.
    let before = seen(ParamValue::Curve(Curve::from_points(made(&hits, decay, 1013.0, 4000.0).points)));
    assert!(before.iter().any(|(late, level)| *late > 30.0 && *level < 80.0), "{before:?}");
}

#[test]
fn a_wipe_moves_on_its_own_readings_and_continuous_curves_are_left_alone() {
    use vixen_effects::framework::ParamValue;
    // 1980 ms is 40 steps of 50, over which the Wipe spreads its curve.
    let steps = [(0.0, 20.0), (620.0, 50.0), (1230.0, 80.0), (1840.0, 30.0)];
    let frames = rendered("Wipe", 1980, &[
        ("WipeMovement", ParamValue::Enum("Movement".into())),
        ("MovementCurve", planned("Wipe", "MovementCurve", &steps, Shape::Step, 0.0, 1980.0)),
    ]);
    let changes: Vec<i32> = (1..frames.len()).filter(|k| frames[*k] != frames[*k - 1]).map(|k| k as i32 * 5).collect();
    assert_eq!(changes, [600, 1250, 1850], "each step shows once, on the reading nearest it");
    let reads = |effect: &str, name: &str| {
        let d = vixen_effect_registry::all().iter().find(|d| d.name == effect).unwrap();
        sampling(d, name, 1000.0, 25.0).map(|by| by.step)
    };
    assert_eq!([reads("Bars", "SpeedCurve"), reads("Wipe", "MovementCurve")], [Some(25.0), Some(50.0)]);
    for (effect, name) in [("Pulse", "LevelCurve"), ("Wipe", "LevelCurve"), ("VU Meter", "MeterIntensityCurve"), ("Set Position", "Pan")] {
        assert_eq!(reads(effect, name), None, "{effect}");
    }
    let d = vixen_effect_registry::all().iter().find(|d| d.name == "Bars").unwrap();
    assert!(sampling(d, "LevelCurve", 30.0, 50.0).is_none(), "shorter than one reading");
}

#[test]
fn the_tool_writes_the_curves_in_one_undo_step() {
    let base = std::env::temp_dir().join(format!("studio-point-curve-{}", uuid::Uuid::new_v4()));
    let core = AppCore::open(base.clone(), true).unwrap();
    let try_run = |name: &str, args: Value| crate::studio_sequence::execute(&core, name, &args, true);
    let run = |name: &str, args: Value| try_run(name, args).unwrap();
    let tree = core.studio_display.execute(&core, "element_create", &json!({"name": "Tree"}), false).unwrap()["result"]["ids"][0].clone();
    let id = run("sequence_create", json!({"lengthMs": 60000}))["sequenceId"].clone();
    let add = |effect: &str, start: f64, params: Value| {
        let type_id = vixen_effect_registry::all().iter().find(|d| d.name == effect).unwrap().type_id.to_string();
        run("effect_add", json!({"sequenceId":id,"typeId":type_id,"targetId":tree,"startMs":start,"durationMs":2000,"params":params}))["effectId"].clone()
    };
    let read = |effect: &Value, name: &str| {
        let all = run("effect_parameters", json!({"sequenceId":id,"effectId":effect}));
        all["parameters"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap()["value"].clone()
    };
    let undo = || run("sequence_status", json!({"sequenceId":id}))["undo"].as_array().unwrap().len();
    run("marks_create", json!({"sequenceId":id,"name":"Kicks","timesMs":[0,500,1000,3000],"texts":["1","0.1","0.5","kick"]}));
    let (one, two, late) = (add("Wipe", 0.0, json!({"WipeMovement":"Count"})), add("Wipe", 2000.0, json!({"WipeMovement":"Count"})), add("Wipe", 9000.0, json!({})));
    let state = || (read(&one, "MovementCurve"), read(&two, "MovementCurve"), read(&one, "WipeMovement"), read(&one, "LevelCurve"), undo());
    let before = state();
    let args = json!({"sequenceId":id,"effectIds":[one,two,late],"parameter":"MovementCurve","shape":"smooth","through":[[3000,30],[500,20],[1500,80]],"params":{"WipeMovement":"Movement"}});

    let mut dry = args.clone();
    dry["dryRun"] = json!(true);
    let planned = run("effect_curve_from_points", dry);
    assert_eq!(state(), before, "a dry run changes nothing");
    let done = run("effect_curve_from_points", args.clone());
    assert_eq!(done["effects"], planned["effects"]);
    assert!(done["effects"][0]["inside"] == 2 && done["skipped"][0]["effectId"] == late && done.get("warning").is_none(), "{done}");
    assert_eq!((read(&one, "WipeMovement"), undo()), (json!("Movement"), before.4 + 1));
    // What was written can be read and written back as it is.
    run("effect_set_parameter", json!({"sequenceId":id,"effectId":one,"parameter":"MovementCurve","value":read(&one, "MovementCurve")}));
    run("sequence_undo", json!({"sequenceId":id}));
    run("sequence_undo", json!({"sequenceId":id}));
    assert_eq!(state(), before, "one Undo puts all of it back");

    let with = |change: Value| {
        let mut args = json!({"sequenceId":id,"effectIds":[one],"parameter":"LevelCurve","shape":"hitDecay","markCollection":"Kicks","dryRun":true});
        for (k, v) in change.as_object().unwrap() {
            if v.is_null() {
                args.as_object_mut().unwrap().remove(k);
            } else {
                args[k.as_str()] = v.clone();
            }
        }
        try_run("effect_curve_from_points", args)
    };
    let value_at = |out: Value, percent: f64| {
        let points = out["effects"][0]["points"].as_array().unwrap().iter().map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap())).collect();
        Curve::from_points(points).get_value(percent)
    };
    // The marks' strengths are the levels, or the values given, in turn.
    near(value_at(with(json!({"lo":20})).unwrap(), 50.0), 50.0, 0.01);
    near(value_at(with(json!({"lo":20})).unwrap(), 100.0), 10.0, 0.01);
    assert_eq!(with(json!({"minStrength":0.5})).unwrap()["effects"][0]["inside"], 2);
    near(value_at(with(json!({"values":[90,70]})).unwrap(), 50.0), 90.0, 0.01);
    near(value_at(with(json!({"values":[90,70],"shape":"step"})).unwrap(), 30.0), 70.0, 0.01);
    // A pixel effect's hits go to its readings, and the answer says how far; a Pulse's stay where they are.
    for (effect, wanted) in [("Colorwash", 1950.0), ("Pulse", 1937.0)] {
        let late = add(effect, 9000.0, json!({}));
        let out = with(json!({"effectIds":[late],"markCollection":null,"through":[[10_937, 100]]})).unwrap()["effects"][0].clone();
        assert!(out["points"].as_array().unwrap().contains(&json!([wanted / 20.0, 100.0])), "{out}");
        let told = if effect == "Pulse" { [Value::Null, Value::Null] } else { [json!(50.0), json!(13.0)] };
        assert_eq!([out["sampledEveryMs"].clone(), out["movedUpToMs"].clone()], told);
    }
    let before = state();
    // A Wipe that counts doesn't read its MovementCurve.
    assert_eq!(with(json!({"parameter":"MovementCurve"})).unwrap()["unusedIn"], json!([one]));

    for (change, words) in [
        (json!({"through":[[0,1]]}), "exactly one"),
        (json!({"markCollection":null}), "exactly one"),
        (json!({"shape":"smooth"}), "need values"),
        (json!({"shape":"step","values":[1],"lo":5}), "shape hitDecay"),
        (json!({"markCollection":null,"through":[[0,101]]}), "value 0..100"),
        (json!({"markCollection":null,"through":[[5,1],[5,2]]}), "Two points"),
        (json!({"markCollection":null,"through":[[5,1]],"values":[2]}), "go with markCollection"),
        (json!({"parameter":"WipeMovement"}), "no curve named"),
        (json!({"effectIds":[late]}), "No point falls inside"),
        (json!({"effectIds":[one,999_999]}), "999999 not found"),
        (json!({"markCollection":null,"through":(0..70).map(|i| json!([i * 25, i % 2 * 50])).collect::<Vec<_>>()}), "split it"),
    ] {
        let refused = with(change.clone()).unwrap_err();
        assert!(refused.contains(words), "{change}: {refused}");
    }
    assert_eq!(state(), before);
    core.studio_display.stop();
    drop(core);
    let _ = std::fs::remove_dir_all(&base);
}
