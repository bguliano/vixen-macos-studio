//! What each effect looks like on common props, in plain words (B81), so an agent picks the right effect the first time
//! instead of rendering a gallery to find out. effect_catalog and effects_library return it as `looks`.
//!
//! Two facts explain most surprises, and the texts below repeat them where they matter:
//! - Basic effects that step through "consecutive elements" (Chase, Spin, and Alternating/Dissolve by default) step
//!   through a group's lights in element order: on a megatree, string 1 pixel by pixel, then string 2. Their
//!   DepthOfEffect 1 steps whole strings instead, which is what goes around a tree.
//! - Pixel effects draw a picture with one column per string (S1 on the left) and one row per light, row 1 being each
//!   string's Px1, at the bottom of the picture. On a megatree the picture is wrapped around the trunk: columns go
//!   around the tree, rows go up it. A tree wired from the top (display_geometry's px1 "top") shows it upside down,
//!   unless TargetPositioning is Locations, which draws by where the lights sit.

/// The look of `effect` (its registered name), or None for effects with nothing to see (commands, data) we haven't described.
pub fn looks(effect: &str) -> Option<&'static str> {
    Some(match effect {
        "Set Level" => "Every target light at one steady colour and level for the whole effect. On a megatree, the whole tree at once. The simplest base layer.",
        "Pulse" => "Every target light together, following LevelCurve over the effect's length (a fade in, out or a swell) in ColorGradient's colours over time. On a megatree the whole tree breathes as one; no movement.",
        "Strobe" => "Every target light flashing on and off together at a steady rate. Whole-prop; use sparingly on hits.",
        "Twinkle" => "Each light flickers on and off at random times, independently, like sparkles. On a megatree, scattered points all over the tree; MinimumLevel/MaximumLevel and coverage set how busy it is. Calm and safe for long passages.",
        "Candle Flicker" => "Each light wavers in brightness at random like a candle flame. Subtle, warm; best on single bulbs, mini-tree lines and window props.",
        "Chase" => "A pulse moves through the targets' lights one after another in element order. On a megatree group that means up string 1 pixel by pixel, then string 2 and so on: at any moment only a short sliver of one string is lit, so it does NOT read as movement around the tree. To chase around the tree, set DepthOfEffect 1 (whole strings step in turn); for movement up the tree use Bars, Wipe or Garlands. Good as-is on a single string, arch or roofline: a run of light along it.",
        "Spin" => "Pulses step through the targets' lights in element order, repeating RevolutionCount times. On a megatree group with the default DepthOfEffect 0 that is pixel by pixel along one string after another, so only a one-string sliver is lit at a time and it looks like a flicker on one side, not a spin. Set DepthOfEffect 1 so whole strings step in turn: that is the classic spin around the trunk. On an arch or line it runs along it.",
        "Alternating" => "Lights alternate between two colours/levels, swapping over time or on marks. By default it alternates pixel by pixel; to alternate whole strings of a tree (stripes around it) set EnableDepth true, DepthOfEffect 1, GroupLevel 1.",
        "Dissolve" => "Lights switch on (or off) one at a time in random order until the whole target is lit (or dark): a sparkly fill. On a megatree, random pixels all over; with EnableDepth and DepthOfEffect 1, whole strings appear at random.",
        "Wipe" => "A band of light sweeps across the targets by their Location (lights without Vixen's Location stay dark; element_location gives them one). In the Count and PulseLength modes Direction Horizontal goes left to right and plain Vertical moves DOWNWARD (top to bottom): set ReverseDirection for the opposite. WipeMovement Movement counts from the OTHER side, as in Vixen on Windows: a rising MovementCurve runs Horizontal right to left and Vertical bottom to top, so a low flat curve parks a Horizontal band on the viewer's right. Burst, Circle and Diamond spread from the centre outward. On a megatree the sweep follows the preview picture: Vertical rises or falls through the tree, Horizontal crosses it from side to side as seen from the front (both sides at once, not around). WipeMovement Movement with a flat MovementCurve parks the band, which is how effect_band draws still rings.",
        "Colorwash" => "The whole target in one colour that changes through ColorGradient over time; optional fades across the picture. On a megatree, the whole tree changes colour together. A smooth background wash.",
        "Bars" => "Stripes of the palette's colours moving across the picture. Direction Up/Down: horizontal rings that climb or fall on a megatree (with Px1 at the bottom). Left/Right: vertical stripes that travel around the tree. Expand/Compress: rings from the middle outward or inward. Good beat-driven movement on trees and matrices.",
        "Garlands" => "Rows of light (drooping garland shapes) stacking up or falling down the picture. On a megatree, horizontal swags that build up the tree; Direction picks up or down.",
        "Spiral" => "Diagonal stripes that twist across the picture. On a megatree they wrap around the trunk like a barber pole or candy cane, turning as its movement settings say. One of the best whole-tree movements.",
        "Curtain" => "A curtain of light opening or closing from the edges or the centre of the picture. Edge names the side that goes dark first, not the lit side, as in Vixen on Windows: Edge Left half open lights the RIGHT half, Right the left half, Top the bottom, Bottom the top, and Center both outer sides. To light the viewer's left, use Edge Right with TargetPositioning Locations. With TargetPositioning Strings, on a megatree the picture's edges are S1 and the last string and its centre the middle strings, so it opens around the tree from wherever those strings hang (display_geometry gives S1's angle). On a matrix or window, a real curtain.",
        "Meteors" => "Streaks with fading tails falling (or rising, or exploding outward) through the picture. On a megatree, meteors run down the strings: shooting stars on the tree. Count and length set density.",
        "Snowstorm" => "Dots with short trails drifting down the picture at random. On a megatree, snow falling down the tree; calm.",
        "Snowflakes" => "Snowflake-shaped sprites falling down the picture. Reads on a matrix; on a megatree they become falling blobs.",
        "Fire" => "Flames rising from the bottom of the picture (Location Bottom; Top, Left, Right flip it). On a megatree, the tree burns from its base up; on a matrix, a fire.",
        "Wave" => "A sine wave travelling across the picture. On a megatree it rolls around the tree as a wavy band; on a matrix or roofline a moving wave.",
        "Pinwheel" => "Arms rotating about a centre point of the picture. Shaped for a matrix or star; on a megatree the unrolled picture makes it diagonal sweeps rather than a clean pinwheel.",
        "Shockwave" => "A ring expanding from a centre point of the picture. On a matrix, a ripple; on a megatree, a band spreading from the middle of the tree's height outward.",
        "Circles" => "Circles or bouncing balls moving around the picture. Reads on matrices; on a megatree, blobs drifting over the tree.",
        "Balls" => "Balls moving and bouncing around the picture. Best on a matrix; on a megatree, dots roaming over it.",
        "Butterfly" => "A flowing, symmetrical colour pattern that moves continuously. Fills a matrix or megatree with busy colour; good for energetic sections.",
        "Plasma" => "Smooth moving blobs of colour blending into each other. A soft, continuous fill on a matrix or megatree.",
        "Life" => "Conway's Game of Life: cells being born and dying on the picture's grid. Reads on a matrix; random sparkle on a tree.",
        "Spirograph" => "Spirograph curves drawn and turning on the picture. Matrix-shaped; on a megatree, looping lines over it.",
        "Tree" => "A tree-shaped pattern of branches drawn on the picture, made for megatrees: layered branch rows from the base up.",
        "Whirlpool" => "A swirling vortex pattern. Best on a matrix; on a megatree, twisting colour.",
        "Pattern" => "A repeating pattern (dots, stripes, chevrons) moving across the picture.",
        "Liquid" => "Particles flowing like liquid, poured from emitters and pooling under gravity. Matrix effect.",
        "Morph" => "A line or band moving from one position to another across the picture (a sweeping bar between two points).",
        "Shapes" => "Shapes (hearts, stars, circles and more) appearing, growing or moving on the picture. Matrix effect.",
        "Border" => "A frame around the edge of the picture. On a matrix, its outline; on a megatree, the first and last strings plus the bottom and top rows.",
        "Text" => "Text scrolling or standing on the picture. Needs a matrix tall enough for the font; on a megatree it wraps around the tree.",
        "Count Down" => "A number counting down, drawn as text on the picture. Matrix effect.",
        "Picture" => "An image shown, moved or zoomed on the picture. Matrix effect; a file parameter, so agents can't set it.",
        "Video" => "A video played on the picture. Matrix effect; a file parameter, so agents can't set it.",
        "Glediator" => "Plays a Glediator recording on the picture. Matrix effect; a file parameter, so agents can't set it.",
        "VU Meter" => "Brightness follows the music's volume: every target light together, louder is brighter.",
        "Vertical Meter" => "A bar that rises with the music's volume, from the bottom of the picture. On a megatree the lit height follows the volume.",
        "Waveform" => "The audio waveform drawn across the picture as it plays. Matrix or long-line effect.",
        "LipSync" => "Lights a face prop's mouth shapes from phoneme marks (needs Face mapping on the elements).",
        "State" => "Lights a prop's named states (shapes on a state-based prop) from marks or values.",
        "Custom Value" => "Sends one raw value to the targets' channels (for DMX and special channels). Nothing visible on pixels unless the channel is a colour.",
        "Fixture" | "Fixture Strobe" | "Set Position" | "Set Zoom" | "Gobo" | "Prism" | "Frost" | "Spin Color Wheel" | "Line Dance" => "For intelligent (moving-head) fixtures only; nothing visible on pixel props.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_registered_effect_with_a_look_is_named_exactly() {
        let names: Vec<&str> = vixen_effect_registry::all().iter().map(|d| d.name).collect();
        for key in ["Wipe", "Spin", "Chase", "Bars", "Spiral", "Pulse", "Twinkle", "Meteors", "Fire", "Colorwash"] {
            assert!(names.contains(&key), "{key} isn't a registered effect name");
            assert!(super::looks(key).is_some(), "{key} has no look");
        }
        let described = names.iter().filter(|n| super::looks(n).is_some()).count();
        assert!(described + 3 >= names.len(), "only {described} of {} effects described", names.len());
        assert!(super::looks("Wipe").unwrap().contains("DOWNWARD"));
        assert!(super::looks("Spin").unwrap().contains("sliver"));
    }

    use vixen_core::element::{property_ids, PropertyData, PropertyInstance};
    use vixen_core::{ElementTree, StateValue, TimeSpan, Uuid};
    use vixen_effects::framework::{ParamValue, Params};
    use vixen_effects::prelude::Curve;

    fn bright(v: &StateValue) -> bool {
        match v {
            StateValue::Lighting(l) => l.intensity > 0.05,
            StateValue::Rgb(c) => c.r.max(c.g).max(c.b) > 12,
            _ => false,
        }
    }

    /// The mean (x, y) of the lights lit at `pct` of a 2 s render over a 20 x 20 grid whose string s, pixel p
    /// sits at x = s + 1, y = 20 - p: x grows to the viewer's right, y downward, and pixel 0 is at the bottom.
    fn lit(effect: &str, pct: i64, edit: impl FnOnce(&mut Params)) -> Option<(f64, f64)> {
        let mut tree = ElementTree::new();
        let root = vixen_effects::testing::grid(&mut tree, "G", 20, 20);
        let mut at = Vec::new();
        for (i, leaf) in tree.distinct_leaves(root).into_iter().enumerate() {
            let (x, y) = (i as i32 / 20 + 1, 20 - i as i32 % 20);
            tree.node_mut(leaf).properties.push(PropertyInstance { type_id: property_ids::LOCATION, instance_id: Uuid::new_v4(), data: PropertyData::Location { x, y, z: 0 } });
            at.push((tree.node(leaf).element_id.unwrap(), f64::from(x), f64::from(y)));
        }
        let d = vixen_effect_registry::all().iter().find(|d| d.name == effect).unwrap();
        let out = vixen_effects::testing::render_with(d, &tree, &[root], 2000, edit);
        let t = 20.0 * pct as f64 + 1.0;
        let on: Vec<_> = at.iter().filter(|(id, _, _)| out.nodes_for(id).is_some_and(|nodes| nodes.iter().any(|n| {
            let start = n.start.total_ms();
            let span = n.intent.span.total_ms();
            t >= start && t < start + span && bright(&n.intent.state_at(TimeSpan::from_ms_i((t - start) as i64)))
        }))).collect();
        let n = on.len() as f64;
        (n > 0.0).then(|| (on.iter().map(|l| l.1).sum::<f64>() / n, on.iter().map(|l| l.2).sum::<f64>() / n))
    }

    fn named(v: &str) -> ParamValue {
        ParamValue::Enum(v.into())
    }

    fn curve(from: f64, to: f64) -> ParamValue {
        ParamValue::Curve(Curve::from_points(vec![(0.0, from), (100.0, to)]))
    }

    /// Issue #73: Movement mode orders the rows from the other side than Count does (`GetRenderedLRUD`).
    #[test]
    fn wipe_runs_the_way_its_look_and_notes_say() {
        let wipe = |direction: &str, movement: &str, pct| {
            lit("Wipe", pct, |p| {
                p.set("Direction", named(direction));
                p.set("WipeMovement", named(movement));
                p.set("MovementCurve", curve(0.0, 100.0));
            })
            .unwrap()
        };
        assert!(wipe("Horizontal", "Count", 15).0 < 6.0 && wipe("Horizontal", "Count", 85).0 > 15.0, "Count goes left to right");
        assert!(wipe("Horizontal", "Movement", 15).0 > 15.0 && wipe("Horizontal", "Movement", 85).0 < 6.0, "Movement goes right to left");
        assert!(wipe("Vertical", "Count", 15).1 < 6.0 && wipe("Vertical", "Count", 85).1 > 15.0, "Count goes down");
        assert!(wipe("Vertical", "Movement", 15).1 > 15.0 && wipe("Vertical", "Movement", 85).1 < 6.0, "Movement goes up");
        // The parked band in the report.
        let parked = lit("Wipe", 50, |p| {
            p.set("Direction", named("Horizontal"));
            p.set("WipeMovement", named("Movement"));
            p.set("MovementCurve", curve(34.6, 34.6));
            p.set("PulsePercent", ParamValue::Double(62.0));
        });
        assert!(parked.unwrap().0 > 11.0, "{parked:?}");
        assert!(super::looks("Wipe").unwrap().contains("Horizontal right to left"));
        assert!(crate::studio_params::note("Wipe", "MovementCurve").unwrap().contains("right to left"));
    }

    /// Issue #73: Edge is the side that uncovers first, so the light is on the other one (`DrawCurtainLocation`).
    #[test]
    fn curtain_lights_the_side_opposite_its_edge() {
        let curtain = |positioning: &str, edge: &str, direction: &str, position: f64| {
            lit("Curtain", 50, |p| {
                p.set("TargetPositioning", named(positioning));
                p.set("Edge", named(edge));
                p.set("Direction", named(direction));
                p.set("PositionCurve", curve(position, position));
                p.set("Swag", ParamValue::Int(0));
            })
            .unwrap()
        };
        for positioning in ["Strings", "Locations"] {
            for direction in ["CurtainOpen", "CurtainClose"] {
                assert!(curtain(positioning, "Left", direction, 50.0).0 > 15.0, "{positioning} {direction}: Left lights the right");
                assert!(curtain(positioning, "Right", direction, 50.0).0 < 6.5, "{positioning} {direction}: Right lights the left");
                assert!(curtain(positioning, "Top", direction, 50.0).1 > 15.0, "{positioning} {direction}: Top lights the bottom");
                assert!(curtain(positioning, "Bottom", direction, 50.0).1 < 6.5, "{positioning} {direction}: Bottom lights the top");
            }
            // PositionCurve is the covered share, or the uncovered one when the hidden Direction is Close.
            assert!(curtain(positioning, "Left", "CurtainOpen", 25.0).0 > curtain(positioning, "Left", "CurtainOpen", 75.0).0);
            assert!(curtain(positioning, "Left", "CurtainClose", 25.0).0 < curtain(positioning, "Left", "CurtainClose", 75.0).0);
        }
        assert!(super::looks("Curtain").unwrap().contains("Edge Left half open lights the RIGHT half"));
        assert!(crate::studio_params::note("Curtain", "Edge").unwrap().contains("opposite side"));
    }
}
