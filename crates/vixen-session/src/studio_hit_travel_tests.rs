use super::*;
use std::sync::atomic::AtomicBool;
use vixen_core::{ElementTree, RgbValue, TimeSpan};
use vixen_effects::framework::{EffectDescriptor, RenderCtx};
use vixen_effects::{prelude::IntentData, testing};

const STRINGS: usize = 24;
const HIGH: usize = 54;

fn descriptor(name: &str) -> &'static EffectDescriptor {
    vixen_effect_registry::all().iter().copied().find(|d| d.name == name).unwrap()
}

fn ask(hits: &[(f64, f64)], distance: f64, pattern: bool) -> Ask {
    Ask { hits: hits.to_vec(), distance, pattern, coast: 0.3, rush_ms: 300.0 }
}

/// The effect on a 24-string, 54-high tree, as rendered: every light's colour on every frame.
fn pictures(name: &str, ms: i64, curve: Curve, edit: impl FnOnce(&mut Params)) -> Vec<Vec<RgbValue>> {
    let mut tree = ElementTree::new();
    let group = testing::grid(&mut tree, "Tree", STRINGS, HIGH);
    let (targets, cancel) = ([group], AtomicBool::new(false));
    let ctx = RenderCtx {
        video_cache: None,
        tree: &tree,
        targets: &targets,
        start_time: TimeSpan::ZERO,
        time_span: TimeSpan::from_ms_i(ms),
        frame_ms: 50,
        marks: &[],
        audio: None,
        module_data_root: None,
        cancel: &cancel,
    };
    let d = descriptor(name);
    let mut p = d.new_params();
    d.set_targets(&mut p, &ctx.target_info());
    p.set("StringOrientation", ParamValue::Enum("Vertical".into()));
    p.set("MovementType", ParamValue::Enum("Speed".into()));
    p.set("SpeedCurve", ParamValue::Curve(curve));
    edit(&mut p);
    let out = (d.render)(&ctx, &p);
    let mut frames = vec![Vec::new(); (ms / 50) as usize];
    for e in tree.distinct_elements(group) {
        let nodes = out.nodes_for(&e);
        for (f, frame) in frames.iter_mut().enumerate() {
            frame.push(match nodes.map(|n| &n[0].intent.data) {
                Some(IntentData::ArrayRgb(a)) => a.at(TimeSpan::from_ms_i(f as i64 * 50)),
                _ => RgbValue::BLACK,
            });
        }
    }
    frames
}

fn colors(p: &mut Params, effect: &str, list: &[&str]) {
    let kind = descriptor(effect).params.iter().find(|p| p.name == "Colors").unwrap().kind;
    let each: Vec<Value> = list.iter().map(|c| json!([c])).collect();
    p.set("Colors", crate::studio_params::decode(kind, &json!(each)).unwrap());
}

fn made(name: &str, ask: &Ask, ms: f64) -> Made {
    made_repeated(name, ask, ms, 1)
}

fn made_repeated(name: &str, ask: &Ask, ms: f64, repeat: i32) -> Made {
    let mut p = descriptor(name).new_params();
    p.set("Repeat", ParamValue::Int(repeat));
    curve(ask, &motion(name, &p, 50.0).unwrap(), 0.0, ms, 50.0).unwrap().unwrap()
}

/// Hits at uneven gaps, one of them off the frames.
const HITS: [(f64, f64); 5] = [(500.0, 1.0), (1000.0, 1.0), (2210.0, 1.0), (2700.0, 1.0), (3200.0, 1.0)];
/// The last frame before each hit.
const BEFORE: [usize; 5] = [9, 19, 43, 53, 63];

#[test]
fn a_whole_pattern_per_hit_lands_on_the_same_picture_as_rendered() {
    for (name, distance, repeat) in [("Bars", 1.0, 1), ("Bars", 1.0, 3), ("Spiral", 1.0, 2), ("Spiral", -1.0, 2)] {
        let curve = Curve::from_points(made_repeated(name, &ask(&HITS, distance, true), 4000.0, repeat).points);
        let f = pictures(name, 4000, curve, |p| {
            p.set("Repeat", ParamValue::Int(repeat));
        });
        assert!(f[0].iter().any(|c| *c != RgbValue::BLACK), "{name} is lit");
        for (k, at) in BEFORE.into_iter().enumerate().skip(1) {
            assert_eq!(f[at], f[BEFORE[0]], "{name} {distance}: hit {k} lands elsewhere");
        }
        for at in BEFORE {
            assert_ne!(f[at + 1], f[at], "{name}: the pattern moves on the hit itself");
        }
        assert_eq!(f[79], f[BEFORE[0]], "{name}: the last hit's distance is reached by the end");
    }
}

#[test]
fn parts_of_the_whole_add_up_as_rendered() {
    // Four quarters are the whole height, or a full turn, and no two quarters look alike on the way.
    for name in ["Bars", "Spiral"] {
        let curve = Curve::from_points(made(name, &ask(&HITS, 0.25, false), 4000.0).points);
        let f = pictures(name, 4000, curve, |p| colors(p, name, &["#ff0000", "#00ff00"]));
        assert_eq!(f[BEFORE[4]], f[BEFORE[0]], "{name}");
        assert_ne!(f[BEFORE[1]], f[BEFORE[0]], "{name}");
        assert_eq!(f[79], f[BEFORE[1]], "{name}");
    }
}

#[test]
fn the_catalog_notes_say_how_far_a_value_travels() {
    // Bars at 60: 0.6 of the height a second, so 5 seconds are 3 whole heights. Spiral at 75: 0.8 turns a second.
    let bars = pictures("Bars", 6000, Curve::flat(60.0), |_| ());
    assert_eq!(bars[1], bars[101]);
    assert_ne!(bars[1], bars[11]);
    let spiral = pictures("Spiral", 6000, Curve::flat(75.0), |_| ());
    assert_eq!(spiral[3], spiral[28], "a turn takes 1.25 s");
    // Bars below 50 end up going nowhere: the pattern stays within a light of where it is.
    let back = pictures("Bars", 12000, Curve::flat(40.0), |_| ());
    let mut seen = back[150..].to_vec();
    seen.sort_by_key(|f| format!("{f:?}"));
    seen.dedup();
    assert!(seen.len() <= 4, "{} pictures", seen.len());
    // 18 colours on 24 strings leave 6 strings dark.
    let many = pictures("Spiral", 1000, Curve::flat(50.0), |p| colors(p, "Spiral", &["#ffffff"; 18]));
    assert_eq!(many[0].iter().filter(|c| **c == RgbValue::BLACK).count(), 6 * HIGH);
}

/// Each frame's speed, away from 50, as the effects read it.
fn speeds(points: &[(f64, f64)], ms: f64) -> Vec<f64> {
    let curve = Curve::from_points(points.to_vec());
    (0..(ms / 50.0) as usize).map(|f| curve.get_value(f as f64 * 50.0 / ms * 100.0) - 50.0).collect()
}

#[test]
fn it_rushes_coasts_never_stops_and_weighs_hits() {
    let hits = [(0.0, 1.0), (1000.0, 0.5), (2000.0, 1.0)];
    let made = made("Spiral", &ask(&hits, 0.3, false), 3000.0);
    let v = speeds(&made.points, 3000.0);
    let turns = |from: usize| v[from..from + 20].iter().sum::<f64>() * 0.0016;
    for (from, wanted) in [(0, 0.3), (20, 0.15), (40, 0.3)] {
        assert!((turns(from) - wanted).abs() < 1e-4, "{}", turns(from));
    }
    assert!(v.iter().all(|v| *v > 0.0), "{v:?}");
    assert!(v[0] > 2.0 * v[10] && (v[10] - v[19]).abs() < 1e-9, "{v:?}");
    // The steady speed covers its share: 30% of the distance over the stretch.
    assert!((v[10] * 20.0 * 0.0016 - 0.09).abs() < 1e-4);
    // An effect that starts and ends between hits: it drifts in, and the last hit is cut off part-way.
    let m = motion("Spiral", &descriptor("Spiral").new_params(), 50.0).unwrap();
    let cut = curve(&ask(&hits, 0.3, false), &m, 500.0, 1700.0, 50.0).unwrap().unwrap();
    assert_eq!(cut.hits, 2);
    assert!(cut.points[0].0 == 0.0 && cut.points.last().unwrap().0 == 100.0 && cut.points.windows(2).all(|w| w[0].0 < w[1].0), "{:?}", cut.points);
    let v = speeds(&cut.points, 1700.0);
    assert!((v[10..30].iter().sum::<f64>() * 0.0016 - 0.15).abs() < 1e-4, "{v:?}");
    assert!(curve(&ask(&hits, 0.5, false), &m, 2100.0, 500.0, 50.0).unwrap().is_none());
}

#[test]
fn a_distance_near_the_limit_coasts_faster_and_beyond_it_is_refused() {
    // A Spiral makes at most 0.8 of a turn in half a second.
    let hits = [(0.0, 1.0), (500.0, 1.0)];
    let near = made("Spiral", &ask(&hits, 0.7, false), 1000.0);
    assert_eq!(near.limited, vec![0.0, 500.0]);
    let v = speeds(&near.points, 1000.0);
    assert!((v[..10].iter().sum::<f64>() * 0.0016 - 0.7).abs() < 1e-4 && v.iter().all(|v| *v <= 50.0), "{v:?}");
    let m = motion("Spiral", &descriptor("Spiral").new_params(), 50.0).unwrap();
    let refused = curve(&ask(&hits, 0.9, false), &m, 0.0, 1000.0, 50.0).err().unwrap();
    assert!(refused.contains("at most 0.8 "), "{refused}");
    // Two hits on one frame count once.
    assert_eq!(made("Bars", &ask(&[(500.0, 1.0), (510.0, 1.0), (1000.0, 1.0)], 0.2, false), 2000.0).close, 1);
}

#[test]
fn the_tool_writes_the_curve_in_one_undo_step() {
    let base = std::env::temp_dir().join(format!("studio-hit-travel-{}", uuid::Uuid::new_v4()));
    let core = AppCore::open(base.clone(), true).unwrap();
    let try_run = |name: &str, args: Value| crate::studio_sequence::execute(&core, name, &args, true);
    let run = |name: &str, args: Value| try_run(name, args).unwrap();
    let tree = core.studio_display.execute(&core, "element_create", &json!({"name": "Tree"}), false).unwrap()["result"]["ids"][0].clone();
    let id = run("sequence_create", json!({"lengthMs": 60000}))["sequenceId"].clone();
    let add = |effect: &str, start: f64, params: Value| {
        run("effect_add", json!({"sequenceId":id,"typeId":descriptor(effect).type_id.to_string(),"targetId":tree,"startMs":start,"durationMs":4000,"params":params}))["effectId"].clone()
    };
    let read = |effect: &Value| {
        let all = run("effect_parameters", json!({"sequenceId":id,"effectId":effect}));
        let of = |name: &str| all["parameters"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap()["value"].clone();
        (of("MovementType"), of("StepToMarks"), of("SpeedCurve"))
    };
    let undo = || run("sequence_status", json!({"sequenceId":id}))["undo"].as_array().unwrap().len();
    run("marks_create", json!({"sequenceId":id,"name":"Kicks","timesMs":[500,1000,1500,2500],"texts":["1","0.1","0.5","1"]}));
    let (bars, spiral, late) = (add("Bars", 0.0, json!({"StepToMarks":true})), add("Spiral", 0.0, json!({})), add("Spiral", 9000.0, json!({})));
    let zig_zag = add("Bars", 0.0, json!({"BarType":"ZigZag"}));
    let wipe = add("Wipe", 0.0, json!({}));
    let before = (read(&bars), read(&spiral), undo());
    let args = json!({"sequenceId":id,"effectIds":[bars,spiral,late],"markCollection":"Kicks","distance":0.5});

    let mut dry = args.clone();
    dry["dryRun"] = json!(true);
    assert_eq!(run("effect_curve_from_hits", dry)["dryRun"], true);
    assert_eq!((read(&bars), read(&spiral), undo()), before, "a dry run changes nothing");

    let done = run("effect_curve_from_hits", args.clone());
    assert!(done["effects"][0]["hits"] == 4 && done["skipped"][0]["effectId"] == late, "{done}");
    for effect in [&bars, &spiral] {
        let (movement, step, curve) = read(effect);
        assert_eq!((movement, step), (json!("Speed"), json!(false)));
        // What was written can be read and written back as it is.
        run("effect_set_parameter", json!({"sequenceId":id,"effectId":effect,"parameter":"SpeedCurve","value":curve}));
        run("sequence_undo", json!({"sequenceId":id}));
    }
    run("sequence_undo", json!({"sequenceId":id}));
    assert_eq!((read(&bars), read(&spiral), undo()), before, "one Undo puts both back");

    let with = |change: Value| {
        let mut args = args.clone();
        args.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        args["dryRun"] = json!(true);
        try_run("effect_curve_from_hits", args)
    };
    assert_eq!(with(json!({"minStrength":0.5,"byStrength":true})).unwrap()["effects"][0]["hits"], 3);
    for (change, words) in [
        (json!({"effectIds":[zig_zag]}), "Zig Zag"),
        (json!({"effectIds":[wipe]}), "works on Bars and Spiral"),
        (json!({"effectIds":[late]}), "No hit lands"),
        (json!({"distance":0}), "must not be 0"),
        (json!({"distance":-0.5}), "set Direction"),
        (json!({"distance":3}), "at most 1.5"),
        (json!({"hitsMs":[500]}), "exactly one"),
        (json!({"weights":[1]}), "byStrength"),
    ] {
        let refused = with(change.clone()).unwrap_err();
        assert!(refused.contains(words), "{change}: {refused}");
    }
    assert!(with(json!({"effectIds":[spiral],"distance":-0.5})).is_ok());
    let listed = |more: Value| {
        let mut args = json!({"sequenceId":id,"effectIds":[spiral],"distance":0.01,"dryRun":true});
        args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        try_run("effect_curve_from_hits", args)
    };
    assert_eq!(listed(json!({"hitsMs":[1500,500],"weights":[1,2]})).unwrap()["effects"][0]["hits"], 2);
    assert!(listed(json!({"hitsMs":[500],"weights":[1,2]})).unwrap_err().contains("one number for each"));
    assert!(listed(json!({"hitsMs":(0..70).map(|i| i * 50).collect::<Vec<_>>()})).is_ok());
    assert!(listed(json!({"hitsMs":(0..45).map(|i| i * 88).collect::<Vec<_>>(),"rushMs":50})).is_ok());
    assert_eq!(undo(), before.2);
    core.studio_display.stop();
    drop(core);
    let _ = std::fs::remove_dir_all(&base);
}
