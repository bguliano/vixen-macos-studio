//! Wipe's LevelCurve (#74): brightness over the whole effect, as Spiral, Bars, Curtain and Pulse have. Wipe's own Curve
//! only shapes each pulse, so it can't follow the music. The curve scales the finished intents, so every movement
//! mode, Wipe On and Wipe Off follow it alike, and a flat 100% leaves them exactly as upstream renders them.

use vixen_core::intent::IntentData;
use vixen_core::{Curve, EffectIntents, Intent, IntentNode, StateValue, TimeSpan};

/// The largest brightness error (0..1) allowed where a fading pulse meets a sloping level, whose product isn't linear.
const TOLERANCE: f64 = 0.005;

/// A straight run of the level curve in effect time (ticks), levels 0..1.
struct Run {
    from: i64,
    to: i64,
    start: f64,
    end: f64,
}

impl Run {
    fn at(&self, t: i64) -> f64 {
        if self.to == i64::MAX || self.to == self.from {
            return self.start;
        }
        self.start + (self.end - self.start) * ((t - self.from) as f64 / (self.to - self.from) as f64)
    }
}

/// The curve as straight runs. Two points at one position are a step, and pulses that outlast the effect keep its end.
fn runs(curve: &Curve, span: TimeSpan) -> Vec<Run> {
    let mut sorted = curve.clone();
    sorted.sort_points();
    let level = |y: f64| (y / 100.0).clamp(0.0, 1.0);
    let mut points = vec![(0.0, level(sorted.get_value(0.0)))];
    points.extend(sorted.points.iter().filter(|p| (0.0..=100.0).contains(&p.0)).map(|p| (p.0, level(p.1))));
    let last = level(sorted.get_value(100.0));
    points.push((100.0, points.last().filter(|p| p.0 == 100.0).map_or(last, |p| p.1)));
    let ticks = |x: f64| (span.ticks() as f64 * x / 100.0).round() as i64;
    let mut runs: Vec<Run> = points
        .windows(2)
        .map(|w| Run { from: ticks(w[0].0), to: ticks(w[1].0), start: w[0].1, end: w[1].1 })
        .filter(|r| r.to > r.from)
        .collect();
    let end = points[points.len() - 1].1;
    runs.push(Run { from: span.ticks(), to: i64::MAX, start: end, end });
    runs
}

/// Scales what a Wipe rendered by `curve` over the effect's `span`.
pub(crate) fn apply(out: EffectIntents, curve: &Curve, span: TimeSpan) -> EffectIntents {
    let runs = runs(curve, span);
    if runs.iter().all(|r| r.start == 1.0 && r.end == 1.0) {
        return out;
    }
    let mut scaled = EffectIntents::with_capacity(out.map.len());
    for (element, nodes) in out.map {
        let nodes: Vec<IntentNode> = nodes.iter().flat_map(|n| scale(n, &runs)).collect();
        if !nodes.is_empty() {
            scaled.map.insert(element, nodes);
        }
    }
    scaled
}

fn scale(node: &IntentNode, runs: &[Run]) -> Vec<IntentNode> {
    if !matches!(node.intent.data, IntentData::Lighting { .. } | IntentData::Discrete { .. }) {
        return vec![node.clone()];
    }
    let state = |t: i64| node.intent.state_at(TimeSpan::from_ticks(t - node.start.ticks()));
    let intensity = |t: i64| match state(t) {
        StateValue::Lighting(v) => v.intensity,
        StateValue::Discrete(v) => v.intensity,
        _ => 0.0,
    };
    let mut out = Vec::new();
    for run in runs {
        let (from, to) = (run.from.max(node.start.ticks()), run.to.min(node.end.ticks()));
        if to <= from {
            continue;
        }
        // A line through the product of two slopes is off by at most a quarter of their product, less when cut up.
        let bend = ((intensity(to) - intensity(from)) * (run.at(to) - run.at(from))).abs() / 4.0;
        let pieces = ((bend / TOLERANCE).sqrt().ceil() as i64).max(1);
        for i in 0..pieces {
            let (a, b) = (from + (to - from) * i / pieces, from + (to - from) * (i + 1) / pieces);
            if b <= a {
                continue;
            }
            let (la, lb) = (run.at(a), run.at(b));
            let length = TimeSpan::from_ticks(b - a);
            let (lit, intent) = match (state(a), state(b)) {
                (StateValue::Lighting(s), StateValue::Lighting(e)) => {
                    let (si, ei) = (s.intensity * la, e.intensity * lb);
                    (si > 0.0 || ei > 0.0, Intent::lighting(s.color, e.color, si, ei, length))
                }
                (StateValue::Discrete(s), StateValue::Discrete(e)) => {
                    let (si, ei) = (s.intensity * la, e.intensity * lb);
                    (si > 0.0 || ei > 0.0, Intent::discrete(s.color, si, ei, length))
                }
                _ => continue,
            };
            if lit {
                out.push(IntentNode::new(intent, TimeSpan::from_ticks(a)));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::wipe::DESCRIPTOR;
    use vixen_core::element::{property_ids, PropertyData, PropertyInstance};
    use vixen_core::{Curve, EffectIntents, ElementTree, NodeId, StateValue, TimeSpan, Uuid};
    use vixen_effects::framework::{ParamValue, Params};
    use vixen_effects::testing;

    const MS: i64 = 2000;

    /// Six lights in a row under one group.
    fn row() -> (ElementTree, NodeId, Vec<Uuid>) {
        let mut tree = ElementTree::new();
        let group = tree.add_node(Uuid::new_v4(), "G", None);
        let mut ids = Vec::new();
        for i in 0..6 {
            let e = tree.add_element(&format!("E{i}"));
            tree.node_mut(e).properties.push(PropertyInstance {
                type_id: property_ids::LOCATION,
                instance_id: Uuid::new_v4(),
                data: PropertyData::Location { x: (i + 1) * 10, y: 5 + i * 7, z: 0 },
            });
            tree.add_child(group, e);
            ids.push(tree.node(e).element_id.unwrap());
        }
        (tree, group, ids)
    }

    fn render(tree: &ElementTree, group: NodeId, set: impl Fn(&mut Params)) -> EffectIntents {
        testing::render_with(&DESCRIPTOR, tree, &[group], MS as _, |p| set(p))
    }

    /// The brightest intent on `id` at `ms`, as playback combines them.
    fn level(out: &EffectIntents, id: &Uuid, ms: f64) -> f64 {
        let t = TimeSpan::from_ms(ms);
        out.nodes_for(id).into_iter().flatten().filter(|n| n.contains(t)).fold(0.0, |best, n| match n.intent.state_at(t - n.start) {
            StateValue::Lighting(v) => v.intensity.max(best),
            StateValue::Discrete(v) => v.intensity.max(best),
            _ => best,
        })
    }

    fn movement(p: &mut Params, name: &str) {
        p.set("WipeMovement", ParamValue::Enum(name.into()));
        p.set("PulseTime", ParamValue::Int(600));
        p.set("WipeOn", ParamValue::Bool(true));
        p.set("WipeOff", ParamValue::Bool(true));
        p.set("Curve", ParamValue::Curve(Curve::from_points(vec![(0.0, 40.0), (50.0, 100.0), (100.0, 60.0)])));
    }

    #[test]
    fn every_movement_follows_the_level_curve_over_the_effect() {
        let (tree, group, ids) = row();
        let shape = Curve::from_points(vec![(0.0, 100.0), (30.0, 20.0), (70.0, 20.0), (100.0, 90.0)]);
        for mode in ["Count", "PulseLength", "Movement"] {
            for handling in ["GradientThroughWholeEffect", "ColorAcrossItems"] {
                let set = |p: &mut Params| {
                    movement(p, mode);
                    p.set("ColorHandling", ParamValue::Enum(handling.into()));
                };
                let plain = render(&tree, group, set);
                let shaped = render(&tree, group, |p| {
                    set(p);
                    p.set("LevelCurve", ParamValue::Curve(shape.clone()));
                });
                let mut lit = 0;
                // Off the 50 ms grid, where neighbouring intents meet and playback takes the brighter.
                for ms in (7..MS).step_by(20) {
                    for id in &ids {
                        let full = level(&plain, id, ms as f64);
                        let want = full * shape.get_value(ms as f64 * 100.0 / MS as f64) / 100.0;
                        let got = level(&shaped, id, ms as f64);
                        assert!((got - want).abs() < 0.01, "{mode} {handling} at {ms} ms: {got} for {want}");
                        lit += usize::from(full > 0.1);
                    }
                }
                assert!(lit > 50, "{mode} {handling} lit only {lit} samples");
            }
        }
    }

    #[test]
    fn full_brightness_changes_nothing_and_zero_is_dark() {
        let (tree, group, _) = row();
        for mode in ["Count", "PulseLength", "Movement"] {
            let plain = render(&tree, group, |p| movement(p, mode));
            let sorted = |out: &EffectIntents| {
                let mut all: Vec<String> = out.map.values().map(|n| format!("{n:?}")).collect();
                all.sort();
                all
            };
            let three = Curve::from_points(vec![(0.0, 100.0), (40.0, 100.0), (100.0, 100.0)]);
            let flat = render(&tree, group, |p| {
                movement(p, mode);
                p.set("LevelCurve", ParamValue::Curve(three.clone()));
            });
            assert_eq!(sorted(&plain), sorted(&flat), "{mode}");
            let dark = render(&tree, group, |p| {
                movement(p, mode);
                p.set("LevelCurve", ParamValue::Curve(Curve::flat(0.0)));
            });
            assert!(dark.is_empty(), "{mode}");
        }
    }

    #[test]
    fn a_step_in_the_curve_stays_a_step() {
        let (tree, group, ids) = row();
        let steady = |p: &mut Params| {
            p.set("Curve", ParamValue::Curve(Curve::flat100()));
            p.set("WipeOn", ParamValue::Bool(true));
            p.set("WipeOff", ParamValue::Bool(true));
            p.set("LevelCurve", ParamValue::Curve(Curve::from_points(vec![(0.0, 20.0), (50.0, 20.0), (50.0, 80.0), (100.0, 80.0)])));
        };
        let out = render(&tree, group, steady);
        for id in &ids {
            assert!((level(&out, id, 990.0) - 0.2).abs() < 1e-6, "{}", level(&out, id, 990.0));
            assert!((level(&out, id, 1010.0) - 0.8).abs() < 1e-6, "{}", level(&out, id, 1010.0));
        }
    }
}
