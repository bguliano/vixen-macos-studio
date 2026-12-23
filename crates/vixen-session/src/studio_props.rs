//! Preview props through native DesignSession, committed by the shared profile transaction.
use crate::setup::SetupSession;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;
use vixen_preview::{DesignSession, PropertyValue, ShapeId, Tool};
fn text<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a[k].as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .ok_or(format!("Invalid {k}"))
}
/// The prop kinds a new element can be shown as, linked: the template kinds whose shape the native designer builds from the element,
/// and single bulbs (one per light).
pub const LINKED_KINDS: [&str; 4] = ["megatree", "matrix", "arch", "single"];

/// Single bulbs for elements of the working copy, as the designer's Single Light tool draws them with the elements selected
/// (`studio_single_lights`): one bulb per light under `nodes`, linked to it and named after it (`name` names a lone bulb), in a row
/// right of the preview's other props, or under them when the row wouldn't fit. One write-back.
pub fn add_single_bulbs(s: &mut SetupSession, preview: Uuid, nodes: &[Uuid], name: Option<&str>) -> Result<Value, String> {
    use vixen_preview::session::studio_single_lights::{single_light_targets, MAX_SINGLE_LIGHTS, SINGLE_LIGHT_SPACING};
    let entry = crate::preview::preview_entries(&s.system)
        .into_iter()
        .find(|p| p.id == preview)
        .ok_or("Preview not found")?;
    let data = crate::preview::load_preview_data(&s.system.module_store, &entry).map_err(|e| e.to_string())?;
    let tree = Arc::new(s.tree.to_element_tree(s.system.tree.color_sets.clone()));
    if let Some(missing) = nodes.iter().find(|n| tree.find(n).is_none()) {
        return Err(format!("Element not found: {missing}"));
    }
    let lights = single_light_targets(&tree, nodes);
    if lights.is_empty() {
        return Err("Those elements have no lights to show".into());
    }
    if lights.len() > MAX_SINGLE_LIGHTS {
        return Err(format!("At most {MAX_SINGLE_LIGHTS} single bulbs at once"));
    }
    let width_limit = if data.width > 0 { data.width } else { 1920 };
    let (x, y) = vixen_preview::session::studio_single_lights::free_row_origin(&data, lights.len(), width_limit);
    let mut design = DesignSession::new(data, Some(tree.clone()));
    let mut change = vixen_preview::session::Change::default();
    let ids = design.studio_add_single_lights(vixen_preview::point::PreviewPoint::new(x, y), &lights, width_limit, &mut change);
    if let (Some(name), [only]) = (name, ids.as_slice()) {
        design.set_shape_property(*only, "Name", PropertyValue::Text(name.chars().take(256).collect())).map_err(|e| format!("{e:?}"))?;
    }
    crate::preview_design::save_preview_data(&mut s.system, &entry, design.data());
    s.dirty.studio_module = true;
    Ok(json!({"previewId":preview.to_string(),"shape":"Single Light","propIds":ids.iter().map(|i| i.0).collect::<Vec<_>>(),"linkedLights":ids.len(),"x":x,"y":y,"spacing":SINGLE_LIGHT_SPACING}))
}

/// Adds a preview shape for an element of the working copy, as the native designer does when a prop is drawn with that element
/// selected: the strings, lights per string and every light's link come from the element, in its order (a megatree's S1 Px1 at
/// the bottom of the first string, a matrix's Row1 at the bottom, an arch from the left). The shape is sized for its lights and
/// placed to the right of the preview's other props. Refuses an element the shape can't take light for light.
pub fn add_linked(s: &mut SetupSession, preview: Uuid, node: Uuid, kind: &str, name: Option<&str>) -> Result<Value, String> {
    let entry = crate::preview::preview_entries(&s.system)
        .into_iter()
        .find(|p| p.id == preview)
        .ok_or("Preview not found")?;
    let data = crate::preview::load_preview_data(&s.system.module_store, &entry).map_err(|e| e.to_string())?;
    // The working tree: a template's new elements are there before the working copy is published.
    let tree = Arc::new(s.tree.to_element_tree(s.system.tree.color_sets.clone()));
    let element = tree.find(&node).ok_or("Element not found")?;
    let (tool, label) = match kind {
        "megatree" => (Tool::MegaTree, "Mega Tree"),
        "matrix" => (Tool::PixelGrid, "Pixel Grid"),
        "arch" => (Tool::Arch, "Arch"),
        "single" => return add_single_bulbs(s, preview, &[node], name),
        _ => return Err("A linked preview shape can be a megatree, matrix, arch or single".into()),
    };
    let mut lights = Vec::new();
    let mut stack = vec![element];
    while let Some(n) = stack.pop() {
        if tree.is_leaf(n) {
            lights.push(tree.node(n).id);
        } else {
            stack.extend(tree.node(n).children.iter().rev());
        }
    }
    // Where the preview's props end, before this one is added.
    let right = data
        .display_items
        .iter()
        .flat_map(|i| i.shape.pixels_vec())
        .map(|p| p.x)
        .max();
    let width_limit = if data.width > 0 { data.width } else { 1920 };
    let mut design = DesignSession::new(data, Some(tree.clone()));
    design.set_selected_nodes(&[node]);
    let prop = *design.add_shape(tool).shapes_added.first().ok_or("Prop could not be created")?;
    let shape = &design.data().item(prop).ok_or("Prop could not be created")?.shape;
    let strings = shape.strings().map_or(1, |l| l.len());
    let mut linked = Vec::new();
    shape.for_each_pixel(&mut |p| linked.push(p.node_id));
    // Every preview light shows one of the element's lights and every one of them is shown. A string of standard lights shows its
    // one element on all of its preview lights.
    let wanted: std::collections::HashSet<_> = lights.iter().collect();
    let shown: std::collections::HashSet<_> = linked.iter().collect();
    if linked.iter().any(|id| !wanted.contains(id)) || shown.len() != wanted.len() {
        return Err(match kind {
            "megatree" => "A linked Mega Tree needs at least 4 strings of 5 or more lights each, all the same length",
            "matrix" => "A linked Pixel Grid needs at least 2 rows of 5 or more lights each, all the same length",
            _ => "A linked Arch needs at least 4 lights",
        }
        .into());
    }
    let per_string = (linked.len() / strings.max(1)) as i32;
    let (w, h) = match kind {
        "megatree" => (200, 300),
        "matrix" => ((per_string * 8).clamp(80, 480), (strings as i32 * 8).clamp(80, 480)),
        _ => ((lights.len() as i32 * 6).clamp(160, 480), 120),
    };
    let mut x = right.map_or(40, |r| r + 40);
    if x + w > width_limit {
        x = 40;
    }
    let y = 40;
    for (property, value) in [
        ("TopLeft", PropertyValue::Point { x, y }),
        ("BottomRight", PropertyValue::Point { x: x + w, y: y + h }),
        ("Name", PropertyValue::Text(name.unwrap_or(&tree.node(element).name).chars().take(256).collect())),
    ] {
        design.set_shape_property(prop, property, value).map_err(|e| format!("{e:?}"))?;
    }
    crate::preview_design::save_preview_data(&mut s.system, &entry, design.data());
    s.dirty.studio_module = true;
    Ok(json!({"previewId":preview.to_string(),"propId":prop.0,"shape":label,"strings":strings,"lightsPerString":per_string,"linkedLights":lights.len(),"x":x,"y":y,"width":w,"height":h}))
}

/// The most property edits one preview_prop_set takes.
const MAX_EDITS: usize = 1024;

/// The prop `a` names in `design`.
fn existing_prop(design: &DesignSession, a: &Value) -> Result<ShapeId, String> {
    let prop = ShapeId(a["propId"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("Invalid propId")?);
    design.data().item(prop).map(|_| prop).ok_or("Prop not found".into())
}

/// A property value as preview_prop_set takes it. Points reach `limit` from the origin.
fn property_value(a: &Value, limit: i32) -> Result<PropertyValue, String> {
    let v = &a["value"];
    Ok(match text(a, "valueType")? {
        "int" => PropertyValue::Int(v.as_i64().filter(|n| (-4096..=4096).contains(n)).ok_or("Integer must be -4096..4096")? as i32),
        "bool" => PropertyValue::Bool(v.as_bool().ok_or("Expected boolean")?),
        "text" => PropertyValue::Text(v.as_str().filter(|v| v.len() <= 256).ok_or("Expected text <=256 bytes")?.into()),
        "enum" => PropertyValue::Enum(v.as_str().filter(|v| v.len() <= 256).ok_or("Expected enum string")?.into()),
        "double" => PropertyValue::Double(v.as_f64().filter(|v| v.is_finite() && v.abs() <= 4096.0).ok_or("Number must be finite and bounded by 4096")?),
        "point" => {
            let at = |k: &str| v[k].as_i64().filter(|n| n.abs() <= i64::from(limit)).map(|n| n as i32);
            match (v.as_object().map(|o| o.len()), at("x"), at("y")) {
                (Some(2), Some(x), Some(y)) => PropertyValue::Point { x, y },
                _ => return Err(format!("Expected a point {{\"x\":int,\"y\":int}}, each -{limit}..{limit}")),
            }
        }
        _ => return Err("Unsupported valueType".into()),
    })
}

fn set_property(design: &mut DesignSession, a: &Value, limit: i32) -> Result<ShapeId, String> {
    let prop = existing_prop(design, a)?;
    let property = text(a, "property")?;
    design.set_shape_property(prop, property, property_value(a, limit)?).map_err(|e| format!("{property}: {e}"))?;
    Ok(prop)
}

/// preview_prop_set: one property, or `edits`, applied in order. Any that fails refuses them all.
fn set_properties(design: &mut DesignSession, a: &Value) -> Result<Value, String> {
    // Points reach 4096 as the other numbers do, or the edge of a larger preview.
    let limit = design.data().width.max(design.data().height).max(4096);
    let Some(edits) = a.get("edits") else {
        return Ok(json!({"propId":set_property(design, a, limit)?.0}));
    };
    if ["propId", "property", "valueType", "value"].iter().any(|k| a.get(*k).is_some()) {
        return Err("Give either edits or one propId, property, valueType and value".into());
    }
    let edits = edits.as_array().filter(|v| !v.is_empty() && v.len() <= MAX_EDITS).ok_or(format!("edits needs 1..{MAX_EDITS} property edits"))?;
    let mut props = Vec::new();
    for (i, edit) in edits.iter().enumerate() {
        let prop = set_property(design, edit, limit).map_err(|e| format!("edits[{i}]: {e}"))?.0;
        if !props.contains(&prop) {
            props.push(prop);
        }
    }
    Ok(json!({"propIds":props,"edits":edits.len()}))
}

pub fn edit(s: &mut SetupSession, name: &str, a: &Value) -> Result<Value, String> {
    let id = Uuid::parse_str(text(a, "previewId")?).map_err(|_| "Invalid previewId")?;
    if name == "preview_prop_create" && a.get("elementIds").is_some() {
        if a["kind"] != "single" {
            return Err("elementIds applies to kind single; give a megatree, matrix or arch one elementId".into());
        }
        let nodes = a["elementIds"]
            .as_array()
            .filter(|v| !v.is_empty() && v.len() <= 4096)
            .ok_or("elementIds needs 1..4096 element UUIDs")?
            .iter()
            .map(|v| v.as_str().and_then(|t| Uuid::parse_str(t).ok()).ok_or("elementIds must be element UUIDs"))
            .collect::<Result<Vec<_>, _>>()?;
        return add_single_bulbs(s, id, &nodes, None);
    }
    if name == "preview_prop_create" && a.get("elementId").is_some() {
        let node = Uuid::parse_str(text(a, "elementId")?).map_err(|_| "Invalid elementId")?;
        let label = a.get("name").map(|_| text(a, "name")).transpose()?;
        return add_linked(s, id, node, text(a, "kind")?, label);
    }
    let entry = crate::preview::preview_entries(&s.system)
        .into_iter()
        .find(|p| p.id == id)
        .ok_or("Preview not found")?;
    let data = crate::preview::load_preview_data(&s.system.module_store, &entry)
        .map_err(|e| e.to_string())?;
    let tree = Arc::new(s.system.tree.clone());
    let mut design = DesignSession::new(data, Some(tree.clone()));
    let prop = if name == "preview_prop_create" {
        let tool = match text(a, "kind")? {
            "string" => Tool::String,
            "arch" => Tool::Arch,
            "rectangle" => Tool::Rectangle,
            "ellipse" => Tool::Ellipse,
            "megatree" => Tool::MegaTree,
            "matrix" => Tool::PixelGrid,
            "star" => Tool::Star,
            _ => return Err("Unsupported prop kind".into()),
        };
        let change = design.add_shape(tool);
        let prop = *change
            .shapes_added
            .first()
            .ok_or("Prop could not be created")?;
        design
            .set_shape_property(prop, "Name", PropertyValue::Text(text(a, "name")?.into()))
            .map_err(|e| format!("{e:?}"))?;
        prop
    } else {
        if a.get("expectedRevision").is_none() {
            return Err("expectedRevision is required for existing preview prop edits".into());
        }
        if name == "preview_prop_set" {
            let mut result = set_properties(&mut design, a)?;
            crate::preview_design::save_preview_data(&mut s.system, &entry, design.data());
            s.dirty.studio_module = true;
            result["previewId"] = json!(id.to_string());
            return Ok(result);
        }
        existing_prop(&design, a)?
    };
    match name {
        "preview_prop_create" => {}
        "preview_prop_link" => {
            let ids = a["nodeIds"]
                .as_array()
                .filter(|v| !v.is_empty() && v.len() <= 4096)
                .ok_or("nodeIds needs 1..4096 UUIDs")?;
            let nodes = ids
                .iter()
                .map(|v| {
                    v.as_str()
                        .and_then(|v| Uuid::parse_str(v).ok())
                        .and_then(|id| tree.find(&id))
                        .ok_or("Element node not found")
                })
                .collect::<Result<Vec<_>, _>>()?;
            design.link_elements(prop, &nodes);
        }
        _ => return Err("Unknown preview prop command".into()),
    }
    crate::preview_design::save_preview_data(&mut s.system, &entry, design.data());
    s.dirty.studio_module = true;
    Ok(json!({"propId":prop.0,"previewId":id.to_string()}))
}
pub fn tools() -> Vec<Value> {
    let string = json!({"type":"string","minLength":1,"maxLength":256});
    vec![
        ("preview_prop_create","Add a native preview prop at the default location; change geometry with preview_prop_set. With elementId (kind megatree, matrix or arch) the shape is built from that element and already linked light for light, as the designer does when a prop is drawn with the element selected: strings, lights per string and order come from the element, it is sized for its lights and placed right of the preview's other props, and name defaults to the element's. Kind single with elementId or elementIds (several at once) adds one Single Light bulb per light under those elements, each linked to its light and named after it, in a row right of the other props (or under them when it wouldn't fit), as the designer's Single Light tool does with those elements selected; the result lists propIds. element_template's previewId does the same for a new prop.",json!({"previewId":string,"name":string,"elementId":string,"elementIds":{"type":"array","items":string,"minItems":1,"maxItems":4096},"kind":{"type":"string","enum":["string","arch","rectangle","ellipse","megatree","matrix","star","single"]}}),vec!["previewId","kind"]),
        ("preview_prop_link","Link a preview prop to element node UUIDs using native linking rules. Requires snapshot expectedRevision.",json!({"previewId":string,"propId":{"type":"integer","minimum":0},"nodeIds":{"type":"array","items":string,"minItems":1,"maxItems":4096}}),vec!["previewId","propId","nodeIds","expectedRevision"]),
        ("preview_prop_set","Set native preview properties: size, position, light counts and the rest. Use the property IDs from preview_props and the valueType matching each one's kind; a Point (Point1, TopLeft, BottomRight) takes valueType point and value {\"x\":int,\"y\":int} in preview coordinates. Give one propId, property, valueType and value, or edits, a list of them for one or several props of the preview, applied in order as one undo step (if any is refused, none is applied). Moving a Single Light sets its Point1; to move a prop with several points, set each of them in one call. Requires snapshot expectedRevision.",{
            let kind = json!({"type":"string","enum":["int","bool","text","enum","double","point"]});
            let prop = json!({"type":"integer","minimum":0});
            json!({"previewId":string,"propId":prop,"property":string,"valueType":kind,"value":{},"edits":{"type":"array","minItems":1,"maxItems":MAX_EDITS,"items":{"type":"object","properties":{"propId":prop,"property":string,"valueType":kind,"value":{}},"required":["propId","property","valueType","value"],"additionalProperties":false}}})
        },vec!["previewId","expectedRevision"]),
    ].into_iter().map(|(name,description,mut properties,required)|{properties["expectedRevision"]=json!({"type":"integer","minimum":0});json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":false,"openWorldHint":false}})}).collect()
}

#[cfg(test)]
mod tests {
    use crate::app::AppCore;
    use serde_json::{json, Value};
    use uuid::Uuid;

    /// Each prop's Point rows, as (x, y).
    fn points(core: &AppCore, preview: &Value, prop: &Value) -> Vec<(&'static str, i32, i32)> {
        let system = core.system.read();
        let entry = crate::preview::preview_entries(&system).into_iter().find(|p| p.id.to_string() == preview.as_str().unwrap()).unwrap();
        let data = crate::preview::load_preview_data(&system.module_store, &entry).unwrap();
        let item = data.display_items.iter().find(|i| json!(i.id.0) == *prop).unwrap();
        item.shape
            .properties()
            .into_iter()
            .filter_map(|p| match p.value {
                super::PropertyValue::Point { x, y } => Some((p.id, x, y)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn props_move_by_point_several_in_one_undo_step() {
        let root = std::env::temp_dir().join(format!("studio-props-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let run = |name: &str, mut args: Value| {
            if name == "preview_prop_set" {
                args["expectedRevision"] = json!(core.display.revision());
            }
            core.studio_display.execute(&core, name, &args, true)
        };
        let preview = run("preview_create", json!({})).unwrap()["result"]["previewId"].clone();
        let group = run("element_template", json!({"kind":"group","name":"Lamps","count":5})).unwrap()["result"]["id"].clone();
        let bulbs = run("preview_prop_create", json!({"previewId":preview,"kind":"single","elementIds":[group]})).unwrap()["result"]["propIds"].as_array().unwrap().clone();
        assert_eq!(bulbs.len(), 5);
        let before: Vec<_> = bulbs.iter().map(|b| points(&core, &preview, b)).collect();

        // One light, by one property.
        run("preview_prop_set", json!({"previewId":preview,"propId":bulbs[0],"property":"Point1","valueType":"point","value":{"x":300,"y":200}})).unwrap();
        assert_eq!(points(&core, &preview, &bulbs[0]), [("Point1", 300, 200)]);
        run("display_undo", json!({})).unwrap();
        assert_eq!(points(&core, &preview, &bulbs[0]), before[0]);

        // Five at once, one undo step.
        let edits: Vec<_> = bulbs.iter().enumerate().map(|(i, b)| json!({"propId":b,"property":"Point1","valueType":"point","value":{"x":100 * i,"y":50 + i}})).collect();
        let moved = run("preview_prop_set", json!({"previewId":preview,"edits":edits})).unwrap()["result"].clone();
        assert_eq!((&moved["propIds"], &moved["edits"]), (&json!(bulbs), &json!(5)));
        for (i, b) in bulbs.iter().enumerate() {
            assert_eq!(points(&core, &preview, b), [("Point1", 100 * i as i32, 50 + i as i32)]);
        }
        run("display_undo", json!({})).unwrap();
        assert_eq!(bulbs.iter().map(|b| points(&core, &preview, b)).collect::<Vec<_>>(), before);

        // A refused edit refuses the call: the good one before it isn't applied.
        let good = json!({"propId":bulbs[0],"property":"Point1","valueType":"point","value":{"x":1,"y":2}});
        for (bad, why) in [
            (json!({"propId":bulbs[1],"property":"Point1","valueType":"point","value":{"x":1}}), "edits[1]: Expected a point"),
            (json!({"propId":bulbs[1],"property":"Point1","valueType":"point","value":{"x":1.5,"y":2}}), "edits[1]: Expected a point"),
            (json!({"propId":bulbs[1],"property":"Point1","valueType":"point","value":{"x":1,"y":2_000_000}}), "edits[1]: Expected a point"),
            (json!({"propId":bulbs[1],"property":"Point1","valueType":"int","value":1}), "edits[1]: Point1: the value is not of the property's type"),
            (json!({"propId":9999,"property":"Point1","valueType":"point","value":{"x":1,"y":2}}), "edits[1]: Prop not found"),
        ] {
            let error = run("preview_prop_set", json!({"previewId":preview,"edits":[good, bad]})).unwrap_err();
            assert!(error.starts_with(why), "{error}");
            assert_eq!(points(&core, &preview, &bulbs[0]), before[0]);
        }
        assert!(run("preview_prop_set", json!({"previewId":preview,"edits":[]})).is_err());
        assert!(run("preview_prop_set", json!({"previewId":preview,"propId":bulbs[0],"edits":[good]})).is_err());
        drop(core);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Shifting every point of a prop moves its lights by the same amount and keeps its size.
    #[test]
    fn setting_every_corner_moves_a_prop() {
        let root = std::env::temp_dir().join(format!("studio-props-{}", Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let run = |name: &str, args: Value| core.studio_display.execute(&core, name, &args, true).unwrap();
        let preview = run("preview_create", json!({}))["result"]["previewId"].clone();
        let lights = |prop: &Value| {
            let system = core.system.read();
            let entry = crate::preview::preview_entries(&system).into_iter().find(|p| p.id.to_string() == preview.as_str().unwrap()).unwrap();
            let data = crate::preview::load_preview_data(&system.module_store, &entry).unwrap();
            let item = data.display_items.iter().find(|i| json!(i.id.0) == *prop).unwrap();
            item.shape.pixels_vec().iter().map(|p| (p.x, p.y)).collect::<Vec<_>>()
        };
        for kind in ["string", "arch", "rectangle", "ellipse", "megatree", "matrix", "star"] {
            let prop = run("preview_prop_create", json!({"previewId":preview,"name":kind,"kind":kind}))["result"]["propId"].clone();
            let (was, drawn) = (points(&core, &preview, &prop), lights(&prop));
            assert!(!was.is_empty() && !drawn.is_empty(), "{kind}");
            let edits: Vec<_> = was.iter().map(|(id, x, y)| json!({"propId":prop,"property":id,"valueType":"point","value":{"x":x + 60,"y":y + 25}})).collect();
            run("preview_prop_set", json!({"previewId":preview,"edits":edits,"expectedRevision":core.display.revision()}));
            assert_eq!(points(&core, &preview, &prop), was.iter().map(|(id, x, y)| (*id, x + 60, y + 25)).collect::<Vec<_>>(), "{kind}");
            let now = lights(&prop);
            assert_eq!(now.len(), drawn.len(), "{kind}");
            // Within a pixel: the layout rounds.
            assert!(now.iter().zip(&drawn).all(|(n, d)| (n.0 - d.0 - 60).abs() <= 1 && (n.1 - d.1 - 25).abs() <= 1), "{kind}: {drawn:?} -> {now:?}");
        }
        drop(core);
        std::fs::remove_dir_all(root).unwrap();
    }
}
