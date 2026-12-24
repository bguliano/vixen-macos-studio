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
