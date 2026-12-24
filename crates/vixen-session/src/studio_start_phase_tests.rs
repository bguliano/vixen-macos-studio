use super::*;
use std::sync::atomic::AtomicBool;
use vixen_core::{element::property_ids, Curve, ElementTree, Mark, MarkCollection, NodeId, PropertyData, PropertyInstance, RgbValue, TimeSpan};
use vixen_effects::framework::{EffectDescriptor, RenderCtx};
use vixen_effects::{prelude::IntentData, testing};

const HIGH: usize = 54;

fn descriptor(name: &str) -> &'static EffectDescriptor {
    vixen_effect_registry::all().iter().copied().find(|d| d.name == name).unwrap()
}

struct Prop {
    tree: ElementTree,
    group: NodeId,
    marks: Vec<MarkCollection>,
}

impl Prop {
    fn new() -> Prop {
        let mut tree = ElementTree::new();
        let group = testing::grid(&mut tree, "Tree", 24, HIGH);
        // One column per string, so by location the Spiral has the same 24 columns.
        for (i, leaf) in tree.distinct_leaves(group).into_iter().enumerate() {
            let data = PropertyData::Location { x: (i / HIGH) as i32, y: (i % HIGH) as i32, z: 0 };
            tree.node_mut(leaf).properties.push(PropertyInstance { type_id: property_ids::LOCATION, instance_id: uuid::Uuid::new_v4(), data });
        }
        let marks = vec![MarkCollection { marks: (1..40).map(|i| Mark::new(TimeSpan::from_ms_i(i * 250))).collect(), ..MarkCollection::default() }];
        Prop { tree, group, marks }
    }

    fn params(&self, name: &str, edit: &dyn Fn(&mut Params)) -> Params {
        let mut p = descriptor(name).new_params();
        p.set("StringOrientation", ParamValue::Enum("Vertical".into()));
        edit(&mut p);
        p
    }

    fn info<'a>(&'a self, targets: &'a [NodeId], start: i64, ms: i64) -> TargetInfo<'a> {
        TargetInfo {
            tree: &self.tree,
            targets,
            marks: &self.marks,
            start_time: TimeSpan::from_ms_i(start),
            time_span: TimeSpan::from_ms_i(ms),
            audio_loaded: false,
        }
    }

    /// Every light's colour on every frame, as rendered.
    fn pictures(&self, name: &str, p: &Params, start: i64, ms: i64) -> Vec<Vec<RgbValue>> {
        let (targets, cancel) = ([self.group], AtomicBool::new(false));
        let ctx = RenderCtx {
            video_cache: None,
            tree: &self.tree,
            targets: &targets,
            start_time: TimeSpan::from_ms_i(start),
            time_span: TimeSpan::from_ms_i(ms),
            frame_ms: 50,
            marks: &self.marks,
            audio: None,
            module_data_root: None,
            cancel: &cancel,
        };
        let out = (descriptor(name).render)(&ctx, p);
        let mut frames = vec![Vec::new(); (ms / 50) as usize];
        for e in self.tree.distinct_elements(self.group) {
            let nodes = out.nodes_for(&e);
            for (f, frame) in frames.iter_mut().enumerate() {
                let at = TimeSpan::from_ms_i(f as i64 * 50);
                frame.push(match nodes.map(|n| &n[0].intent.data) {
                    Some(IntentData::ArrayRgb(a)) => a.at(at),
                    _ => RgbValue::BLACK,
                });
            }
        }
        frames
    }
}

fn by_speed(p: &mut Params, curve: Curve) {
    p.set("MovementType", ParamValue::Enum("Speed".into()));
    p.set("SpeedCurve", ParamValue::Curve(curve));
}

fn choose(p: &mut Params, name: &str, value: &str) {
    p.set(name, ParamValue::Enum(value.into()));
}

/// One steady effect cut in two part-way through the pattern plays on across the cut, frame for frame.
#[test]
fn two_halves_with_the_joined_phase_play_as_the_whole_as_rendered() {
    let prop = Prop::new();
    let targets = [prop.group];
    let mut cases: Vec<(String, &str, Box<dyn Fn(&mut Params)>)> = Vec::new();
    for speed in [63.0, 37.0] {
        cases.push((format!("Spiral at {speed}"), "Spiral", Box::new(move |p| by_speed(p, Curve::flat(speed)))));
    }
    for direction in ["Up", "Down", "Left", "Right", "Expand", "Compress", "HExpand", "HCompress", "AlternateUp", "AlternateLeft"] {
        cases.push((format!("Bars {direction}"), "Bars", Box::new(move |p| {
            by_speed(p, Curve::flat(61.0));
            choose(p, "Direction", direction);
            p.set("Repeat", ParamValue::Int(2));
        })));
    }
    for name in ["Spiral", "Bars"] {
        for direction in if name == "Spiral" { ["Forward", "Backwards"] } else { ["Up", "Down"] } {
            for locations in [false, true] {
                let id = prop.marks[0].id;
                cases.push((format!("{name} {direction} steps, locations {locations}"), name, Box::new(move |p| {
                    choose(p, "Direction", direction);
                    choose(p, "TargetPositioning", if locations { "Locations" } else { "Strings" });
                    p.set("StepToMarks", ParamValue::Bool(true));
                    p.set("MarkCollectionId", ParamValue::Guid(id));
                    p.set("StepsPerCycle", ParamValue::Int(6));
                })));
            }
        }
    }
    cases.push(("Bars by location".into(), "Bars", Box::new(|p| {
        by_speed(p, Curve::flat(61.0));
        choose(p, "TargetPositioning", "Locations");
    })));
    // The cut at 1250 ms falls on a mark, which only the second half may count.
    let (cut, whole) = (1250, 4000);
    let mut wrong = Vec::new();
    for (what, name, edit) in &cases {
        let p = prop.params(name, edit.as_ref());
        let one = prop.pictures(name, &p, 0, whole);
        assert!(one[0].iter().any(|c| *c != RgbValue::BLACK), "{what} is lit");
        let first = motion(name, &p, &prop.info(&targets, 0, cut), 50.0).unwrap();
        let second = motion(name, &p, &prop.info(&targets, cut, whole - cut), 50.0).unwrap();
        let phase = joined(&first, 0.0, &second);
        assert!(phase > 0.0 && phase < 100.0, "{what}: {phase}");
        let mut q = p.clone();
        q.set("StartPhase", ParamValue::Double(phase));
        let rest = prop.pictures(name, &q, cut, whole - cut);
        let jumped = prop.pictures(name, &p, cut, whole - cut);
        let at = (cut / 50) as usize;
        // Bars that go below zero round towards it, so only the Spiral running backwards by speed may be a column early.
        if what == "Spiral at 37" {
            let same = (0..rest.len()).filter(|f| rest[*f] == one[at + f] || rest[*f] == one[(at + f + 1).min(one.len() - 1)] || rest[*f] == one[(at + f + 2).min(one.len() - 1)]).count();
            assert!(same >= rest.len() - 2, "{what}: {same} of {}", rest.len());
        } else {
            let off: Vec<usize> = (0..rest.len()).filter(|f| rest[*f] != one[at + f]).collect();
            if !off.is_empty() {
                wrong.push(format!("{what}: frames {off:?} after the cut differ"));
            }
        }
        assert!(jumped[0] != one[at], "{what} jumps without it");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_new_color_set_takes_over_where_the_last_one_stood() {
    // 24 strings: three stripes of 8, then six of 4. Seven columns in, both patterns are at the same column.
    let prop = Prop::new();
    let targets = [prop.group];
    let m = |repeat: i32, curve: Curve| {
        let p = prop.params("Spiral", &|p| {
            by_speed(p, curve.clone());
            p.set("Repeat", ParamValue::Int(repeat));
        });
        motion("Spiral", &p, &prop.info(&targets, 0, 1000), 50.0).unwrap()
    };
    // (value - 50) x 0.032 turns a second.
    let first = m(1, Curve::flat(50.0 + 7.0 / 24.0 / 0.032));
    assert!((first.travel - 7.0).abs() < 1e-9, "{}", first.travel);
    let next = m(2, Curve::flat(50.0));
    assert_eq!((first.pattern, next.pattern), (24.0, 12.0));
    assert!((joined(&first, 0.0, &next) - 7.0 / 12.0 * 100.0).abs() < 1e-6);
    assert!((joined(&first, 50.0, &next) - 7.0 / 12.0 * 100.0).abs() < 1e-6, "half the first pattern is one whole second pattern");
}

#[test]
fn strings_that_leave_a_gap_are_flagged() {
    let prop = Prop::new();
    let targets = [prop.group];
    // Five stripes on 24 strings are 4 wide and leave 4 dark; three share all 24.
    for (colors, uneven) in [(5, true), (3, false)] {
        let p = prop.params("Spiral", &|p| {
            p.set("Colors", ParamValue::GradientList(vec![vixen_core::ColorGradient::solid(vixen_core::Color::RED); colors]));
        });
        assert_eq!(motion("Spiral", &p, &prop.info(&targets, 0, 1000), 50.0).unwrap().uneven, uneven);
    }
}

#[test]
fn the_tool_chains_effects_in_one_undo_step() {
    let base = std::env::temp_dir().join(format!("studio-start-phase-{}", uuid::Uuid::new_v4()));
    let core = AppCore::open(base.clone(), true).unwrap();
    let try_run = |name: &str, args: Value| crate::studio_sequence::execute(&core, name, &args, true);
    let run = |name: &str, args: Value| try_run(name, args).unwrap();
    let display = |tool: &str, args: Value| core.studio_display.execute(&core, tool, &args, false).unwrap()["result"].clone();
    let tree = display("element_create", json!({"name":"Tree"}))["ids"][0].clone();
    for n in 1..=12 {
        let string = display("element_create", json!({"name":format!("String {n}"),"parentId":tree}))["ids"][0].clone();
        display("element_create", json!({"name":format!("Pixel {n}"),"parentId":string}));
    }
    let id = run("sequence_create", json!({"lengthMs":60000}))["sequenceId"].clone();
    let add = |effect: &str, start: f64, params: Value| {
        run("effect_add", json!({"sequenceId":id,"typeId":descriptor(effect).type_id.to_string(),"targetId":tree,"startMs":start,"durationMs":1000,"params":params}))["effectId"].clone()
    };
    let phase = |effect: &Value| {
        let all = run("effect_parameters", json!({"sequenceId":id,"effectId":effect}));
        all["parameters"].as_array().unwrap().iter().find(|p| p["name"] == "StartPhase").unwrap()["value"].as_f64().unwrap()
    };
    let undo = || run("sequence_status", json!({"sequenceId":id}))["undo"].as_array().unwrap().len();
    // A quarter of a pattern each: 2 steps of 8.
    let stepping = |more: Value| {
        let mut p = json!({"StepToMarks":true,"StepEveryMs":500,"StepsPerCycle":8,"StringOrientation":"Vertical"});
        p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        p
    };
    let a = add("Spiral", 0.0, stepping(json!({"StartPhase":10})));
    let b = add("Spiral", 1000.0, stepping(json!({})));
    let c = add("Spiral", 5000.0, stepping(json!({"Direction":"Backwards"})));
    let d = add("Spiral", 6000.0, stepping(json!({})));
    let (e, f) = (add("Bars", 0.0, stepping(json!({}))), add("Bars", 1000.0, stepping(json!({}))));
    let before = undo();
    let args = json!({"sequenceId":id,"effectIds":[d,b,a,c,f,e]});
    let mut dry = args.clone();
    dry["dryRun"] = json!(true);
    assert_eq!(run("effect_continue_phase", dry)["dryRun"], true);
    assert_eq!((phase(&b), undo()), (0.0, before), "a dry run changes nothing");
    let done = run("effect_continue_phase", args);
    let near = |effect: &Value, wanted: f64| assert!((phase(effect) - wanted).abs() < 1e-6, "{} is not {wanted}: {done}", phase(effect));
    for (effect, wanted) in [(&a, 10.0), (&b, 35.0), (&c, 60.0), (&d, 35.0), (&e, 0.0), (&f, 25.0)] {
        near(effect, wanted);
    }
    assert_eq!(done["first"].as_array().unwrap().len(), 2);
    assert_eq!(undo(), before + 1);
    run("sequence_undo", json!({"sequenceId":id}));
    assert_eq!((phase(&b), phase(&f), undo()), (0.0, 0.0, before), "one Undo puts them all back");

    let overlapping = add("Spiral", 500.0, json!({}));
    let sideways = add("Bars", 2000.0, json!({"Direction":"Left"}));
    let zig_zag = add("Bars", 3000.0, json!({"BarType":"ZigZag"}));
    let wipe = add("Wipe", 0.0, json!({}));
    let now = undo();
    for (effects, words) in [
        (json!([a, overlapping]), "starts before"),
        (json!([e, sideways]), "Direction differs"),
        (json!([e, zig_zag]), "Zig Zag"),
        (json!([wipe, a]), "works on Bars and Spiral"),
        (json!([a, e]), "at least two"),
        (json!([a, 999999]), "not found"),
    ] {
        let refused = try_run("effect_continue_phase", json!({"sequenceId":id,"effectIds":effects})).unwrap_err();
        assert!(refused.contains(words), "{effects}: {refused}");
    }
    assert_eq!(undo(), now);
    core.studio_display.stop();
    drop(core);
    let _ = std::fs::remove_dir_all(&base);
}
