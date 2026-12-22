//! Studio: Morph's shapes as JSON for the tools, under the name of the parameter that opens the native Polygon Editor
//! (`PolygonContainer`). A write goes through the editor's own ID-preserving update of `MorphPolygonData`.
use super::{apply_shapes, geometry, morph_defaults, read_shapes, record_desc, shape_id};
use crate::tools::polygon::{Kind, Point, Shape};
use serde_json::{json, Map, Value};
use uuid::Uuid;
use vixen_effects::framework::{ParamDesc, ParamValue, Params};

const MAX_SHAPES: usize = 64;
const MAX_POINTS: usize = 256;
/// The renderer draws nothing at all once a coordinate reaches a million; this stays well inside that.
const MAX_COORDINATE: f64 = 100000.0;
const FILLS: [&str; 3] = ["Wipe", "Solid", "Outline"];
const FIELDS: [&str; 8] = ["id", "type", "points", "fill", "label", "time", "angle", "startSide"];
const SHAPE: &str = "a shape is {type:\"Polygon\"|\"Line\"|\"Ellipse\", points:[[x,y],...], fill?, label?, time?, id?}, and angle? and startSide? on an Ellipse";

pub fn schema() -> Value {
    let coordinate = json!({"type":"number","minimum":-MAX_COORDINATE,"maximum":MAX_COORDINATE});
    json!({"title":"morphShapes","type":"array","maxItems":MAX_SHAPES,"items":{"type":"object","properties":{
        "id":{"type":"string","format":"uuid","description":"The shape to change, as read; it keeps its colors and other settings. Left out: a new shape"},
        "type":{"type":"string","enum":["Polygon","Line","Ellipse"]},
        "points":{"type":"array","items":{"type":"array","items":coordinate,"minItems":2,"maxItems":2},"minItems":2,"maxItems":MAX_POINTS,"description":"Polygon: 3 or more corners in order (3 or 4 for a Wipe). Line: 2 ends. Ellipse: the 4 corners of the box around it in order, already turned by angle"},
        "fill":{"type":"string","enum":FILLS},
        "label":{"type":"string","maxLength":128},
        "time":{"type":"number","minimum":0,"maximum":1,"description":"TimeBased only: when the morph reaches this shape, as a fraction of the effect"},
        "angle":{"type":"number","description":"Ellipse only: degrees"},
        "startSide":{"type":"integer","description":"Ellipse only: which side of the box a wipe starts from, in quarter turns"}
    },"required":["type","points"],"additionalProperties":false},
    "description":"Every shape of the Morph; shapes left out are removed. x counts pixels from the left and y from the top, both from 0, margin included. E.g. [{\"type\":\"Polygon\",\"points\":[[0,0],[9,0],[9,9],[0,9]]}]"})
}

fn number(v: &Value, what: &str) -> Result<f64, String> {
    v.as_f64()
        .filter(|n| n.abs() <= MAX_COORDINATE)
        .ok_or(format!("{what} must be a number within -{MAX_COORDINATE}..{MAX_COORDINATE}"))
}

/// The shapes as `MorphPolygonData` rows. What the JSON leaves out stays `None`, for `apply` to fill in from the effect.
pub fn decode(v: &Value) -> Result<ParamValue, String> {
    let items = v
        .as_array()
        .filter(|a| a.len() <= MAX_SHAPES)
        .ok_or(format!("Expected at most {MAX_SHAPES} shapes: {SHAPE}"))?;
    let defaults = morph_defaults();
    let row_desc = record_desc(&defaults, "MorphPolygonData").expect("Morph shapes descriptor");
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let o = item.as_object().ok_or(format!("[{i}]: {SHAPE}"))?;
        rows.push(decode_shape(o, row_desc.params, &mut seen).map_err(|e| format!("[{i}]: {e}"))?);
    }
    Ok(ParamValue::RecordList(rows))
}

fn decode_shape(
    o: &Map<String, Value>,
    row_params: &'static [ParamDesc],
    seen: &mut std::collections::HashSet<Uuid>,
) -> Result<Params, String> {
    if let Some(key) = o.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!("Unknown shape field {key}: {SHAPE}"));
    }
    let kind = match o.get("type").and_then(Value::as_str) {
        Some("Polygon") => Kind::Polygon,
        Some("Line") => Kind::Line,
        Some("Ellipse") => Kind::Ellipse,
        _ => return Err(format!("type must be Polygon, Line or Ellipse: {SHAPE}")),
    };
    let points = o
        .get("points")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= MAX_POINTS)
        .ok_or(format!("points must list at most {MAX_POINTS} [x,y] pairs"))?
        .iter()
        .map(|p| match p.as_array().map(Vec::as_slice) {
            Some([x, y]) => Ok((number(x, "x")?, number(y, "y")?)),
            _ => Err("Each point is [x,y]".to_string()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    match (kind, points.len()) {
        (Kind::Polygon, 0..=2) => return Err("A Polygon needs at least 3 points".into()),
        (Kind::Line, n) if n != 2 => return Err("A Line has exactly 2 points".into()),
        (Kind::Ellipse, n) if n != 4 => return Err("An Ellipse has exactly 4 points, the corners of the box around it".into()),
        _ => {}
    }
    let fill = match o.get("fill") {
        None => ParamValue::None,
        Some(f) => {
            let f = f.as_str().filter(|f| FILLS.contains(f)).ok_or("fill must be Wipe, Solid or Outline")?;
            if f == "Wipe" && kind == Kind::Polygon && points.len() > 4 {
                return Err("Only a Polygon of 3 or 4 points can Wipe; use Solid or Outline".into());
            }
            ParamValue::Enum(f.into())
        }
    };
    let label = match o.get("label") {
        None => ParamValue::None,
        Some(l) => ParamValue::Str(
            l.as_str()
                .filter(|l| l.len() <= 128 && !l.contains(char::is_control))
                .ok_or("label must be at most 128 bytes of text on one line")?
                .into(),
        ),
    };
    let time = match o.get("time") {
        None => ParamValue::None,
        Some(t) => ParamValue::Double(t.as_f64().filter(|t| (0.0..=1.0).contains(t)).ok_or("time must be 0..1, a fraction of the effect")?),
    };
    let id = match o.get("id") {
        None => ParamValue::None,
        Some(id) => {
            let id = id.as_str().and_then(|s| Uuid::parse_str(s).ok()).ok_or("id must be a UUID")?;
            if !seen.insert(id) {
                return Err(format!("id {id} is listed twice"));
            }
            ParamValue::Guid(id)
        }
    };
    if kind != Kind::Ellipse {
        if let Some(key) = ["angle", "startSide"].into_iter().find(|k| o.contains_key(*k)) {
            return Err(format!("{key} applies only to an Ellipse"));
        }
    }

    let mut row = Params::defaults(row_params);
    let mut g = Params::defaults(record_desc(&row, kind.name()).expect("Morph shape descriptor").params);
    let point_desc = record_desc(&g, "Points").expect("Morph points descriptor");
    let point = |(x, y): (f64, f64)| {
        let mut r = Params::defaults(point_desc.params);
        r.set("X", ParamValue::Double(x));
        r.set("Y", ParamValue::Double(y));
        r
    };
    g.set("Points", ParamValue::RecordList(points.into_iter().map(point).collect()));
    g.set("ID", id);
    g.set("Label", label);
    g.set("FillType", fill);
    if let Some(angle) = o.get("angle") {
        g.set("Angle", ParamValue::Double(number(angle, "angle")?));
    }
    if let Some(side) = o.get("startSide") {
        let side = side.as_i64().and_then(|n| i32::try_from(n).ok()).ok_or("startSide must be an integer")?;
        g.set("StartSideRotation", ParamValue::Int(side));
    }
    row.set("Polygon", ParamValue::None);
    row.set(kind.name(), ParamValue::Record(Box::new(g)));
    row.set("Time", time);
    Ok(row)
}

/// The effect's parameters with these decoded shapes in place of its own. A shape whose id it already has keeps its
/// other settings; a Pattern has one shape, so the first one given takes that shape's place whatever its id.
pub fn apply(p: &Params, rows: &[Params]) -> Params {
    let existing = read_shapes(p);
    let pattern = p.enum_name("PolygonType") == "Pattern";
    let mut shapes = Vec::new();
    for row in rows.iter().take(if pattern { 1 } else { rows.len() }) {
        let Some((kind, g)) = geometry(row) else { continue };
        let given = shape_id(row);
        let old = if pattern { existing.first() } else { given.and_then(|id| existing.iter().find(|s| s.id == id)) };
        let points = g.records("Points").iter().map(|p| Point::new(p.double("X"), p.double("Y"))).collect();
        let time = match row.get("Time") {
            ParamValue::Double(t) => *t,
            _ => old.map_or(0., |o| o.time),
        };
        let mut s = Shape::new(kind, points, time, false);
        s.start_lime = false;
        s.id = old.map(|o| o.id).or(given).unwrap_or(s.id);
        s.label = match g.get("Label") {
            ParamValue::Str(l) => l.clone(),
            _ => old.map(|o| o.label.clone()).unwrap_or_default(),
        };
        s.fill = match (g.get("FillType"), old) {
            (ParamValue::Enum(f), _) => f.clone(),
            _ if pattern => p.enum_name("FillType").into(),
            (_, Some(o)) => o.fill.clone(),
            _ => s.fill,
        };
        if s.fill == "Wipe" && kind == Kind::Polygon && s.points.len() > 4 {
            s.fill = "Solid".into(); // as the native editor does
        }
        if kind == Kind::Ellipse {
            s.angle = g.double("Angle");
            s.start_side = g.int("StartSideRotation");
            s.recalculate();
        }
        s.original = old.filter(|o| o.kind == kind).and_then(|o| o.original.clone());
        shapes.push(s);
    }
    let mut result = apply_shapes(p, &shapes);
    if p.enum_name("PolygonType") != "TimeBased" {
        // The list's order is the order shapes are drawn in.
        let mut rows = result.records("MorphPolygonData").to_vec();
        rows.sort_by_key(|row| shapes.iter().position(|s| Some(s.id) == shape_id(row)));
        result.set("MorphPolygonData", ParamValue::RecordList(rows));
    }
    result
}

/// The effect's shapes in the form `decode` takes.
pub fn encode(p: &Params) -> Value {
    let timed = p.enum_name("PolygonType") == "TimeBased";
    let shape = |s: Shape| {
        let mut o = json!({"id":s.id.to_string(),"type":s.kind.name(),"points":s.points.iter().map(|p| [p.x, p.y]).collect::<Vec<_>>(),"fill":s.fill});
        if !s.label.is_empty() {
            o["label"] = json!(s.label);
        }
        if timed {
            o["time"] = json!(s.time);
        }
        if s.kind == Kind::Ellipse {
            o["angle"] = json!(s.angle);
            o["startSide"] = json!(s.start_side);
        }
        o
    };
    json!(read_shapes(p).into_iter().map(shape).collect::<Vec<_>>())
}
