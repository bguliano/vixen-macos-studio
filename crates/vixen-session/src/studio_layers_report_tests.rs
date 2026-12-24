use super::*;
use crate::app::AppCore;

fn near(v: &Value, want: f64) {
    assert!(v.as_f64().is_some_and(|v| (v - want).abs() < 0.002), "{v} is not {want}");
}

fn wipe(params: &[(&str, ParamValue)]) -> Params {
    let mut p = vixen_effect_registry::all().iter().find(|d| d.name == "Wipe").unwrap().new_params();
    for (name, value) in params {
        assert!(p.set(name, value.clone()), "{name}");
    }
    p
}

#[test]
fn a_wipes_quickest_crossing_is_read_from_each_movement_mode() {
    let mode = |m: &str| ("WipeMovement", ParamValue::Enum(m.into()));
    let count = wipe(&[mode("Count"), ("PassCount", ParamValue::Int(4))]);
    assert_eq!(crossing_ms(&count, 2000.0), Some(500.0));
    let pulses = wipe(&[mode("PulseLength"), ("PulseTime", ParamValue::Int(300))]);
    assert_eq!(crossing_ms(&pulses, 5000.0), Some(300.0));

    let moves = |points: &[(f64, f64)]| crossing_ms(&wipe(&[mode("Movement"), ("MovementCurve", ParamValue::Curve(Curve::from_points(points.to_vec())))]), 2000.0);
    // Up in 400 ms, a rest, and back in the other 1200: the way up counts, without the rest.
    let quick = moves(&[(0.0, 0.0), (20.0, 100.0), (40.0, 100.0), (100.0, 0.0)]).unwrap();
    assert!((quick - 400.0).abs() < 1.0, "{quick}");
    // Two slow sweeps the same way: the jump back between them is no sweep.
    let slow = moves(&[(0.0, 0.0), (50.0, 100.0), (50.01, 0.0), (100.0, 100.0)]).unwrap();
    assert!(slow > 900.0, "{slow}");
    assert_eq!(moves(&[(0.0, 50.0), (100.0, 50.0)]), None);
    assert_eq!(moves(&[(0.0, 0.0), (5.0, 20.0), (100.0, 20.0)]), None, "a nudge crosses nothing");
}

#[test]
fn the_longest_run_of_bars_is_found() {
    assert_eq!(longest_run(&[true, false, true, true, true, false, true]), (3, 2));
    assert_eq!(longest_run(&[false, false]), (0, 0));
    assert_eq!(longest_run(&[]), (0, 0));
}

#[test]
fn layers_are_effects_over_each_other_and_not_side_by_side() {
    let base = std::env::temp_dir().join(format!("studio-layers-{}", Uuid::new_v4()));
    let core = AppCore::open(base.clone(), true).unwrap();
    let display = |name: &str, args: Value| core.studio_display.execute(&core, name, &args, false).unwrap()["result"].clone();
    let tree = display("element_template", json!({"kind":"megatree","name":"Tree","count":4,"pixels":5,"color":"rgb"}))["id"].clone();
    let other = display("element_template", json!({"kind":"megatree","name":"Other","count":4,"pixels":5,"color":"rgb"}))["id"].clone();
    let strings: Vec<Value> = {
        let system = core.system.read();
        let node = system.tree.find(&Uuid::parse_str(tree.as_str().unwrap()).unwrap()).unwrap();
        system.tree.node(node).children.iter().map(|c| json!(system.tree.node(*c).id.to_string())).collect()
    };
    assert_eq!(strings.len(), 4);
    let try_run = |name: &str, args: Value| crate::studio_sequence::execute(&core, name, &args, true);
    let run = |name: &str, args: Value| try_run(name, args).unwrap();
    let id = run("sequence_create", json!({"lengthMs":20_000}))["sequenceId"].clone();
    let add = |effect: &str, target: &Value, start: f64, duration: f64, params: Value| {
        let type_id = vixen_effect_registry::all().iter().find(|d| d.name == effect).unwrap().type_id.to_string();
        run("effect_add", json!({"sequenceId":id,"typeId":type_id,"targetId":target,"startMs":start,"durationMs":duration,"params":params}))
    };
    let flat = |level: f64| json!([[0, level], [100, level]]);
    let red = json!([["#ff0000"]]);
    // 0..4 s: a Spiral, from 2 s with a Curtain over it, and a Pulse under both that is too dim until 3 s.
    add("Spiral", &tree, 0.0, 4000.0, json!({"LevelCurve":flat(100.0),"Colors":red}));
    add("Curtain", &tree, 2000.0, 2000.0, json!({"LevelCurve":flat(100.0),"Color":["#00ff00"]}));
    add("Pulse", &tree, 0.0, 4000.0, json!({"LevelCurve":[[0,10],[75,10],[75.01,60],[100,60]],"ColorGradient":["#0000ff"]}));
    // 4..6 s: a pattern on each string, side by side. 6..8 s: Twinkle over a still wash. 8..9 s: Twinkle over a Spiral.
    for s in &strings {
        add("Spiral", s, 4000.0, 2000.0, json!({"LevelCurve":flat(100.0),"Colors":red}));
    }
    add("Set Level", &tree, 6000.0, 2000.0, json!({"Color":"#ff0000"}));
    add("Twinkle", &tree, 6000.0, 3000.0, json!({"ColorGradient":["#ff0000"]}));
    add("Spiral", &tree, 8000.0, 1000.0, json!({"LevelCurve":flat(100.0),"Colors":red}));
    // On another prop, and a brush of two patterns too short to see.
    add("Spiral", &other, 0.0, 20_000.0, json!({}));
    add("Spiral", &tree, 8900.0, 200.0, json!({"LevelCurve":flat(100.0),"Colors":red}));

    let undo = || run("sequence_status", json!({"sequenceId":id}))["undo"].as_array().unwrap().len();
    let before = undo();
    let ask = |extra: Value| {
        let mut args = json!({"sequenceId":id,"elementId":tree});
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        try_run("sequence_layers_report", args)
    };
    let report = ask(json!({"endMs":10_000})).unwrap();
    assert_eq!((&report["element"]["lights"], &report["litMs"], &report["barsFrom"]), (&json!(20), &json!(9100.0), &json!("no audio")), "{report}");
    // Spiral, Curtain and Pulse from 3 s.
    assert_eq!((&report["layered"]["ms"], &report["layered"]["longest"][0]["startMs"]), (&json!(1000.0), &json!(3000.0)), "{report}");
    assert_eq!(report["layered"]["longest"][0]["types"], json!(["Curtain", "Pulse", "Spiral"]));
    near(&report["layered"]["share"], 1000.0 / 9100.0);
    // Spiral and Curtain for 2 s, Twinkle and Spiral for 1; the strings are side by side, the wash is still.
    assert_eq!((&report["moving"]["ms"], &report["sparkle"]["ms"]), (&json!(3000.0), &json!(1000.0)), "{report}");
    assert_eq!((&report["colors"]["ms"], &report["colors"]["stretches"]), (&json!(1000.0), &json!(1)), "{report}");

    // The thresholds are the caller's.
    assert_eq!(ask(json!({"endMs":4000,"level":0.05})).unwrap()["layered"]["ms"], 2000.0);
    assert_eq!(ask(json!({"endMs":4000,"layersMin":2,"level":0.05})).unwrap()["layered"]["ms"], 4000.0);
    assert_eq!(ask(json!({"endMs":4000,"movingTypes":["spiral"]})).unwrap()["moving"]["ms"], 0.0);
    assert_eq!(ask(json!({"startMs":4000,"endMs":9100,"holdMs":1200})).unwrap()["moving"]["ms"], 0.0);
    assert!(ask(json!({"movingTypes":["Nope"]})).unwrap_err().contains("Unknown effect type Nope"));
    assert!(ask(json!({"startMs":30_000})).unwrap_err().contains("startMs"));
    assert!(ask(json!({"elementId":Uuid::new_v4().to_string()})).unwrap_err().contains("not found"));
    let dark = ask(json!({"startMs":12_000})).unwrap();
    assert_eq!((&dark["litMs"], &dark["moving"]["share"]), (&json!(0.0), &Value::Null), "{dark}");
    assert_eq!(undo(), before, "it changes nothing");

    // Strikes: whole and white from the start, in one Pulse or one per string; not red, slow, fading in or on one string.
    let fall = json!([[0, 100], [100, 0]]);
    let white = json!(["#ffffff"]);
    add("Pulse", &tree, 10_000.0, 300.0, json!({"LevelCurve":fall,"ColorGradient":white}));
    for s in &strings {
        add("Pulse", s, 11_000.0, 300.0, json!({"LevelCurve":fall,"ColorGradient":white}));
    }
    add("Pulse", &strings[0], 12_000.0, 300.0, json!({"LevelCurve":fall,"ColorGradient":white}));
    add("Pulse", &tree, 13_000.0, 300.0, json!({"LevelCurve":fall,"ColorGradient":["#ff0000"]}));
    add("Pulse", &tree, 14_000.0, 900.0, json!({"LevelCurve":fall,"ColorGradient":white}));
    add("Pulse", &tree, 15_000.0, 300.0, json!({"LevelCurve":[[0,0],[100,100]],"ColorGradient":white}));
    // One quick Wipe of two.
    add("Wipe", &tree, 16_000.0, 400.0, json!({"WipeMovement":"Count","PassCount":1}));
    add("Wipe", &tree, 17_000.0, 1000.0, json!({"WipeMovement":"Count","PassCount":1}));
    let report = ask(json!({"startMs":10_000})).unwrap();
    assert_eq!((&report["whiteStrikes"]["count"], &report["whiteStrikes"]["startsMs"]), (&json!(2), &json!([10_000.0, 11_000.0])), "{report}");
    assert_eq!((&report["quickWipes"]["count"], &report["quickWipes"]["wipes"]), (&json!(1), &json!(2)), "{report}");
    assert_eq!((&report["quickWipes"]["listed"][0]["startMs"], &report["quickWipes"]["listed"][0]["crossingMs"]), (&json!(16_000.0), &json!(400.0)), "{report}");

    core.studio_display.stop();
    drop(core);
    let _ = std::fs::remove_dir_all(base);
}
