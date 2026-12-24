//! JSON parameter codec using native effect descriptors; unsupported raw XML is never accepted.
use serde_json::{json, Value};
use vixen_core::{Color, ColorGradient, ColorPoint, Curve, GradientLevelPair, TimeSpan};
use crate::tools::polygon::studio_json as morph_shapes;
use vixen_effects::framework::{Display, Editor, FontDesc, ParamDesc, ParamKind, ParamValue, Params, RecordDesc};

/// Text's `TextLines`, the only `List<string>`: stored as raw XML, written here as a list of strings.
fn is_string_list(kind: ParamKind) -> bool {
    matches!(kind, ParamKind::Other("List<string>"))
}
/// Custom Value's 64-bit value, the only `ulong`: stored as its decimal text.
fn is_ulong(kind: ParamKind) -> bool {
    matches!(kind, ParamKind::Other("ulong"))
}
/// The largest integer every JSON client reads exactly (JavaScript numbers are doubles).
const MAX_EXACT_INTEGER: u64 = (1 << 53) - 1;
/// Morph's shapes: computed from `MorphPolygonData`, so reading them takes the whole effect.
fn is_morph_shapes(kind: ParamKind) -> bool {
    matches!(kind, ParamKind::Other("PolygonContainer"))
}
const MAX_LINES: usize = 64;
const MAX_LINE_BYTES: usize = 1024;
/// Point sizes a font write accepts; a larger one would draw bitmaps of hundreds of megabytes.
const FONT_SIZE: (f64, f64) = (1.0, 500.0);

/// Largest magnitude accepted for a number whose native editor gives no range.
pub const NUMERIC_SAFETY_LIMIT: f64 = 100000.0;

/// The stored-value range a numeric parameter accepts: its native editor's range taken through the property's
/// getter/setter conversion, the 0..1 of level and percentage editors, or the safety limit when the editor has none.
pub fn range(p: &ParamDesc) -> Option<(f64, f64)> {
    match p.kind {
        ParamKind::Percentage => return Some((0.0, 1.0)),
        ParamKind::Time => return Some((0.0, 3600000.0)),
        ParamKind::Int | ParamKind::Long | ParamKind::Double => {}
        _ => return None,
    }
    Some(match p.editor {
        Editor::Number { min, max, .. } | Editor::Slider { min, max, .. } | Editor::SliderDouble { min, max, .. } => {
            match p.display {
                Display::Stored => (min, max),
                Display::Times(k) => (min / k as f64, max / k as f64),
                Display::Minus(k) => (k as f64 - max, k as f64 - min),
            }
        }
        Editor::Level | Editor::Percent => (0.0, 1.0),
        _ => (-NUMERIC_SAFETY_LIMIT, NUMERIC_SAFETY_LIMIT),
    })
}

/// The writable schema of one native parameter: its type's shape with the real range, unit and default.
pub fn param_schema(p: &ParamDesc) -> Value {
    let mut s = match p.kind {
        ParamKind::Record(desc) => record_schema(desc),
        ParamKind::RecordList(desc) => {
            json!({"type":"array","items":record_schema(desc),"maxItems":128})
        }
        kind => schema(kind),
    };
    if let Some((min, max)) = range(p) {
        let integer = matches!(p.kind, ParamKind::Int | ParamKind::Long);
        let bound = |n: f64| if integer { json!(n.round() as i64) } else { json!(n) };
        s["minimum"] = bound(min);
        s["maximum"] = bound(max);
    }
    let unit = match (p.kind, p.editor) {
        (ParamKind::Time, _) => Some("milliseconds"),
        (ParamKind::Percentage, _) | (_, Editor::Level | Editor::Percent) => Some("fraction"),
        _ => None,
    };
    if let Some(unit) = unit {
        s["unit"] = json!(unit);
    }
    let shown = match (p.editor, p.display) {
        (Editor::Level | Editor::Percent, _) => Some("0..1; the native editor shows it as 0..100%".to_string()),
        (Editor::Number { min, max, .. } | Editor::Slider { min, max, .. }, Display::Times(k)) => {
            Some(format!("Stored value; the native editor shows it multiplied by {k} ({min}..{max})"))
        }
        (Editor::Number { .. } | Editor::Slider { .. }, Display::Minus(k)) => {
            Some(format!("Stored value; the native editor shows {k} minus it"))
        }
        _ => None,
    };
    if let Some(text) = shown {
        s["description"] = json!(text);
    }
    let default = (p.default)();
    let default = if is_string_list(p.kind) || is_ulong(p.kind) { Some(encode_param(p, &default)) } else { writable(&default) };
    if let Some(default) = default {
        s["default"] = default;
    }
    s
}

/// Fields that read as null when they hold nothing: a Morph row's label and the two of its three shapes it isn't.
fn nullable(record: &RecordDesc, p: &ParamDesc) -> bool {
    matches!((p.default)(), ParamValue::None) || (record.xml_type == "MorphPolygonData" && p.name == "Polygon")
}

fn record_schema(record: &RecordDesc) -> Value {
    let field = |p: &ParamDesc| if nullable(record, p) { json!({"anyOf":[param_schema(p),{"type":"null"}]}) } else { param_schema(p) };
    json!({"type":"object","properties":record.params.iter().map(|p|(p.name.to_string(),field(p))).collect::<serde_json::Map<_,_>>(),"additionalProperties":false})
}

/// A gradient through the given colours at evenly spaced stops, as the writable JSON describes it.
fn even_gradient(colors: &[Color]) -> ColorGradient {
    let mut gradient = ColorGradient::solid(colors[0]);
    if colors.len() > 1 {
        let last = (colors.len() - 1) as f64;
        gradient.set_colors(colors.iter().enumerate().map(|(i, &c)| ColorPoint::new(c, i as f64 / last)).collect());
    }
    gradient
}

/// A gradient in the shape encode reports it, {colors:[{color,position,focus?}], note?}, so a value read from
/// effect_parameters writes back unchanged, native stop positions included.
fn native_gradient(v: &Value) -> Result<ColorGradient, String> {
    let shape = "a gradient object is {colors:[{color:\"#RRGGBB\",position:0..1,focus?:0..1}]}";
    let o = v.as_object().ok_or("Expected gradient")?;
    if let Some(key) = o.keys().find(|k| *k != "colors" && *k != "note") {
        return Err(format!("Unknown gradient field {key}: {shape}"));
    }
    let stops = array(o.get("colors").ok_or(format!("colors is required: {shape}"))?, 64)?;
    if stops.is_empty() {
        return Err("At least one color required".into());
    }
    let fraction = |stop: &serde_json::Map<String, Value>, key: &str, default: Option<f64>| match stop.get(key) {
        None => default.ok_or(format!("{key} is required: {shape}")),
        Some(n) => n.as_f64().filter(|n| (0.0..=1.0).contains(n)).ok_or(format!("{key} must be 0..1")),
    };
    let mut points = Vec::new();
    for stop in stops {
        let stop = stop.as_object().ok_or(format!("Expected a color stop: {shape}"))?;
        if let Some(key) = stop.keys().find(|k| !["color", "position", "focus"].contains(&k.as_str())) {
            return Err(format!("Unknown color stop field {key}: {shape}"));
        }
        let mut point = ColorPoint::new(color(stop.get("color").ok_or(format!("color is required: {shape}"))?)?, fraction(stop, "position", None)?);
        point.focus = fraction(stop, "focus", Some(0.5))?;
        points.push(point);
    }
    let mut gradient = ColorGradient::solid(points[0].rgb_color());
    gradient.set_colors(points);
    Ok(gradient)
}

/// The value in the form decode accepts, when that form can express it exactly.
fn writable(value: &ParamValue) -> Option<Value> {
    let hex = |c: Color| json!(format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b));
    let gradient = |g: &ColorGradient| {
        let colors = g.colors().iter().map(|p| p.rgb_color()).collect::<Vec<_>>();
        (!colors.is_empty() && *g == even_gradient(&colors)).then(|| json!(colors.iter().map(|&c| hex(c)).collect::<Vec<_>>()))
    };
    Some(match value {
        ParamValue::Gradient(g) => gradient(g)?,
        ParamValue::GradientList(v) => json!(v.iter().map(gradient).collect::<Option<Vec<_>>>()?),
        ParamValue::GradientLevels(v) => json!(v
            .iter()
            .map(|g| Some(json!({"gradient":gradient(&g.color_gradient)?,"curve":g.curve.points})))
            .collect::<Option<Vec<_>>>()?),
        ParamValue::Record(p) => json!(p
            .desc
            .iter()
            .map(|d| Some((d.name.to_string(), writable(p.get(d.name))?)))
            .collect::<Option<serde_json::Map<_, _>>>()?),
        ParamValue::RecordList(v) => json!(v
            .iter()
            .map(|p| writable(&ParamValue::Record(Box::new(p.clone()))))
            .collect::<Option<Vec<_>>>()?),
        ParamValue::None => return None,
        other => match encode(other) {
            Value::Object(o) if o.contains_key("supported") => return None,
            v => v,
        },
    })
}

pub fn schema(kind: ParamKind) -> Value {
    let color = json!({"type":"string","pattern":"^#[0-9a-fA-F]{6}$","description":"#RRGGBB"});
    match kind {
        ParamKind::Bool => json!({"type":"boolean"}),
        ParamKind::Int => json!({"type":"integer","minimum":i32::MIN,"maximum":i32::MAX}),
        ParamKind::Long => json!({"type":"integer"}),
        ParamKind::Double => json!({"type":"number"}),
        ParamKind::Percentage => json!({"type":"number","minimum":0,"maximum":1}),
        ParamKind::Time => {
            json!({"type":"number","minimum":0,"maximum":3600000,"description":"milliseconds"})
        }
        ParamKind::Str => json!({"type":"string","maxLength":4096}),
        ParamKind::Guid => json!({"type":"string","format":"uuid"}),
        ParamKind::Enum(desc) => {
            json!({"type":"string","enum":desc.members.iter().map(|m|m.name).collect::<Vec<_>>()})
        }
        ParamKind::Color | ParamKind::Rgb => color,
        ParamKind::ColorList => {
            json!({"title":"colorList","type":"array","items":color,"minItems":1,"maxItems":64,"description":"A flat list of #RRGGBB colors, each used on its own, e.g. [\"#ff0000\",\"#00ff00\"]"})
        }
        ParamKind::Gradient => {
            json!({"title":"gradient","type":"array","items":color,"minItems":1,"maxItems":64,"description":"One gradient: a flat list of #RRGGBB colors at evenly spaced stops, blended by Vixen; one color is solid. E.g. [\"#ffffff\",\"#00b4ff\"]. The object effect_parameters reads, {colors:[{color,position,focus?}]}, is also accepted and keeps those stop positions"})
        }
        ParamKind::GradientList => {
            json!({"title":"gradientList","type":"array","items":schema(ParamKind::Gradient),"maxItems":64,"description":"A list of gradients, each a flat list of #RRGGBB colors, e.g. [[\"#ff0000\"],[\"#ffffff\",\"#00b4ff\"]]"})
        }
        ParamKind::GradientLevels => {
            json!({"type":"array","items":{"type":"object","properties":{"gradient":schema(ParamKind::Gradient),"curve":schema(ParamKind::Curve)},"required":["gradient"],"additionalProperties":false},"minItems":1,"maxItems":64,"description":"Gradient and brightness curve pairs, used in order (Alternating cycles through them). curve defaults to flat 100%"})
        }
        ParamKind::Curve => {
            json!({"type":"array","items":{"type":"array","items":{"type":"number","minimum":0,"maximum":100},"minItems":2,"maxItems":2},"minItems":2,"maxItems":128,"description":"[x,y] curve control points, both 0..100"})
        }
        ParamKind::Font => {
            json!({"title":"font","anyOf":[
                {"type":"string","minLength":1,"maxLength":128},
                {"type":"object","properties":{
                    "name":{"type":"string","minLength":1,"maxLength":128},
                    "size":{"type":"number","minimum":FONT_SIZE.0,"maximum":FONT_SIZE.1,"unit":"points"},
                    "bold":{"type":"boolean"},
                    "italic":{"type":"boolean"}
                },"required":["name"],"additionalProperties":false}
            ],"description":"A font family name, e.g. \"Arial\", or {name,size?,bold?,italic?}, e.g. {\"name\":\"Arial\",\"size\":20,\"bold\":true}. Each write replaces the whole font: a size left out is the default's, bold and italic are off. A family this Mac doesn't have draws in a substitute font"})
        }
        ParamKind::Other("List<string>") => {
            json!({"title":"stringList","type":"array","items":{"type":"string","maxLength":MAX_LINE_BYTES},"minItems":1,"maxItems":MAX_LINES,"description":"Lines of text, one string per line, e.g. [\"Happy\",\"New Year\"]"})
        }
        ParamKind::Other("ulong") => {
            json!({"title":"uint64","anyOf":[{"type":"integer","minimum":0,"maximum":u64::MAX},{"type":"string","pattern":"^[0-9]{1,20}$"}],"description":"A whole number 0..18446744073709551615. Above 9007199254740991 write it as a string of digits, as it reads, since many JSON clients round larger numbers"})
        }
        ParamKind::Other("PolygonContainer") => morph_shapes::schema(),
        ParamKind::Record(desc) => record_schema(desc),
        ParamKind::RecordList(desc) => {
            json!({"type":"array","items":record_schema(desc),"maxItems":128})
        }
        _ => {
            json!({"not":{},"description":"Not yet supported by Studio JSON; use the native editor"})
        }
    }
}
fn color(value: &Value) -> Result<Color, String> {
    let s = value.as_str().ok_or("Expected #RRGGBB")?;
    if s.len() != 7 || !s.starts_with('#') {
        return Err("Expected #RRGGBB".into());
    }
    let n = u32::from_str_radix(&s[1..], 16).map_err(|_| "Invalid hex color")?;
    Ok(Color::from_argb_u32(n | 0xff000000))
}
fn array(value: &Value, max: usize) -> Result<&Vec<Value>, String> {
    value
        .as_array()
        .filter(|a| a.len() <= max)
        .ok_or(format!("Expected array with at most {max} entries"))
}

/// A font from its family name or {name, size?, bold?, italic?}. Commas and semicolons separate the parts of the
/// string Vixen saves a font as, so a name can't hold them.
fn font(v: &Value, default_size: f32) -> Result<FontDesc, String> {
    let shape = "a font is a family name or {name, size?, bold?, italic?}";
    let empty = serde_json::Map::new();
    let (name, o) = match v {
        Value::String(name) => (name.as_str(), &empty),
        Value::Object(o) => (o.get("name").and_then(Value::as_str).ok_or(format!("name is required: {shape}"))?, o),
        _ => return Err(format!("Expected a font: {shape}")),
    };
    if let Some(key) = o.keys().find(|k| !["name", "size", "bold", "italic"].contains(&k.as_str())) {
        return Err(format!("Unknown font field {key}: {shape}"));
    }
    let name = name.trim();
    if name.is_empty() || name.len() > 128 || name.contains([',', ';']) || name.contains(char::is_control) {
        return Err("The font name must be a family name of 1..128 bytes without commas or semicolons".into());
    }
    let size = match o.get("size") {
        None => default_size,
        Some(n) => n
            .as_f64()
            .filter(|n| (FONT_SIZE.0..=FONT_SIZE.1).contains(n))
            .ok_or(format!("size must be {}..{} points", FONT_SIZE.0, FONT_SIZE.1))? as f32,
    };
    let style = |key: &str| match o.get(key) {
        None => Ok(false),
        Some(b) => b.as_bool().ok_or(format!("{key} must be true or false")),
    };
    Ok(FontDesc { name: name.into(), size, bold: style("bold")?, italic: style("italic")? })
}

/// The stored form of a list of lines.
fn string_list(v: &Value) -> Result<ParamValue, String> {
    let shape = "one string per line, e.g. [\"Happy\",\"New Year\"]";
    let items = array(v, MAX_LINES).map_err(|e| format!("{e}: {shape}"))?;
    if items.is_empty() {
        return Err("At least one line required; [\"\"] is blank".into());
    }
    let mut lines = Vec::new();
    for item in items {
        let line = item.as_str().ok_or(format!("Expected strings: {shape}"))?;
        if line.len() > MAX_LINE_BYTES {
            return Err(format!("Each line is at most {MAX_LINE_BYTES} bytes"));
        }
        if line.contains(char::is_control) {
            return Err(format!("A line can't hold line breaks, tabs or control characters: {shape}"));
        }
        lines.push(line);
    }
    let value = fx_pixel_graphics::text::text_lines_value(&lines);
    // It is stored as XML, so what XML can't carry (such as "]]>") must not reach the sequence.
    if fx_pixel_graphics::text::text_lines_of(&value) != lines {
        return Err("The text has characters a sequence file can't store".into());
    }
    Ok(value)
}

/// Decodes a write to one parameter; a font without a size takes the parameter's default size.
pub fn decode_param(p: &ParamDesc, v: &Value) -> Result<ParamValue, String> {
    match (p.kind, (p.default)()) {
        (ParamKind::Font, ParamValue::Font(default)) => Ok(ParamValue::Font(font(v, default.size)?)),
        _ => decode(p.kind, v),
    }
}

pub fn decode(kind: ParamKind, v: &Value) -> Result<ParamValue, String> {
    Ok(match kind {
        ParamKind::Bool => ParamValue::Bool(v.as_bool().ok_or("Expected boolean")?),
        ParamKind::Int => ParamValue::Int(
            v.as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or("Expected 32-bit integer")?,
        ),
        ParamKind::Long => ParamValue::Long(v.as_i64().ok_or("Expected 64-bit integer")?),
        ParamKind::Double => ParamValue::Double(
            v.as_f64()
                .filter(|n| n.is_finite())
                .ok_or("Expected finite number")?,
        ),
        ParamKind::Percentage => ParamValue::Percentage(
            v.as_f64()
                .filter(|n| n.is_finite() && (0.0..=1.0).contains(n))
                .ok_or("Expected percentage fraction 0..1")?,
        ),
        ParamKind::Time => ParamValue::Time(TimeSpan::from_ms(
            v.as_f64()
                .filter(|n| n.is_finite() && (0.0..=3600000.0).contains(n))
                .ok_or("Expected milliseconds 0..3600000")?,
        )),
        ParamKind::Str => ParamValue::Str(
            v.as_str()
                .filter(|s| s.len() <= 4096)
                .ok_or("Expected string <=4096 bytes")?
                .into(),
        ),
        ParamKind::Guid => ParamValue::Guid(
            v.as_str()
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
                .ok_or("Expected UUID")?,
        ),
        ParamKind::Enum(desc) => {
            let value = v.as_str().ok_or("Expected enum member name")?;
            if !desc.members.iter().any(|m| m.name == value) {
                return Err("Unknown enum member".into());
            }
            ParamValue::Enum(value.into())
        }
        ParamKind::Color => ParamValue::Color(color(v)?),
        ParamKind::Rgb => ParamValue::Rgb(vixen_core::color::Rgb::from_color(color(v)?)),
        ParamKind::Gradient if v.is_object() => ParamValue::Gradient(native_gradient(v)?),
        ParamKind::ColorList | ParamKind::Gradient => {
            let shape = if matches!(kind, ParamKind::ColorList) { "colorList" } else { "gradient" };
            let values = array(v, 64).map_err(|e| format!("{e}: a {shape} is a flat list of #RRGGBB colors"))?;
            if values.is_empty() {
                return Err("At least one color required".into());
            }
            if values.iter().any(Value::is_array) {
                return Err(format!(
                    "Expected a {shape}: a flat list of #RRGGBB colors, not a list of lists (that is a gradientList)"
                ));
            }
            let colors = values.iter().map(color).collect::<Result<Vec<_>, _>>()?;
            if matches!(kind, ParamKind::ColorList) {
                ParamValue::ColorList(colors)
            } else {
                ParamValue::Gradient(even_gradient(&colors))
            }
        }
        ParamKind::GradientList => {
            let items = array(v, 64)?;
            if items.iter().any(|item| !item.is_array() && !item.is_object()) {
                return Err(
                    "Expected a gradientList: a list of gradients, each a list of #RRGGBB colors, e.g. [[\"#ff0000\"]]"
                        .into(),
                );
            }
            ParamValue::GradientList(
                items
                    .iter()
                    .map(|item| match decode(ParamKind::Gradient, item)? {
                        ParamValue::Gradient(g) => Ok(g),
                        _ => unreachable!(),
                    })
                    .collect::<Result<Vec<_>, String>>()?,
            )
        }
        ParamKind::GradientLevels => {
            let items = array(v, 64)?;
            if items.is_empty() {
                return Err("At least one gradient required".into());
            }
            let mut pairs = Vec::new();
            for item in items {
                let item = item
                    .as_object()
                    .ok_or("Expected {gradient, curve} object")?;
                if let Some(key) = item.keys().find(|k| *k != "gradient" && *k != "curve") {
                    return Err(format!("Unknown gradient level field {key}"));
                }
                let ParamValue::Gradient(gradient) = decode(
                    ParamKind::Gradient,
                    item.get("gradient").ok_or("gradient is required")?,
                )?
                else {
                    unreachable!()
                };
                let curve = match item.get("curve") {
                    Some(c) => match decode(ParamKind::Curve, c)? {
                        ParamValue::Curve(c) => c,
                        _ => unreachable!(),
                    },
                    None => Curve::flat100(),
                };
                pairs.push(GradientLevelPair::new(gradient, curve));
            }
            ParamValue::GradientLevels(pairs)
        }
        ParamKind::Curve => {
            let items = array(v, 128)?;
            if items.len() < 2 {
                return Err("At least two curve points required".into());
            }
            let mut points = Vec::new();
            for pair in items {
                let pair = array(pair, 2)?;
                if pair.len() != 2 {
                    return Err("Curve points are [x,y]".into());
                }
                let x = pair[0]
                    .as_f64()
                    .filter(|n| n.is_finite() && (0.0..=100.0).contains(n))
                    .ok_or("Curve x must be 0..100")?;
                let y = pair[1]
                    .as_f64()
                    .filter(|n| n.is_finite() && (0.0..=100.0).contains(n))
                    .ok_or("Curve y must be 0..100")?;
                points.push((x, y));
            }
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
            if points.windows(2).any(|p| p[0].0 == p[1].0) {
                return Err("Curve x positions must be distinct".into());
            }
            ParamValue::Curve(Curve::from_points(points))
        }
        ParamKind::Record(desc) => {
            let values = v.as_object().ok_or("Expected record object")?;
            let mut p = Params::defaults(desc.params);
            for (key, value) in values {
                let field = desc
                    .params
                    .iter()
                    .find(|f| f.name == key)
                    .ok_or("Unknown record field")?;
                let value = if value.is_null() && nullable(desc, field) { ParamValue::None } else { decode(field.kind, value)? };
                p.set(key, value);
            }
            if desc.xml_type == "MorphPolygonData" {
                let given = |k: &&str| values.get(*k).is_some_and(|v| !v.is_null());
                match ["Polygon", "Line", "Ellipse"].iter().filter(|k| given(k)).collect::<Vec<_>>()[..] {
                    [] | [&"Polygon"] => {}
                    [_] => {
                        p.set("Polygon", ParamValue::None); // the default shape
                    }
                    _ => return Err("A row holds one shape: Polygon, Line or Ellipse".into()),
                }
            }
            ParamValue::Record(Box::new(p))
        }
        ParamKind::RecordList(desc) => ParamValue::RecordList(
            array(v, 128)?
                .iter()
                .map(|value| match decode(ParamKind::Record(desc), value)? {
                    ParamValue::Record(p) => Ok(*p),
                    _ => unreachable!(),
                })
                .collect::<Result<Vec<_>, String>>()?,
        ),
        ParamKind::Font => ParamValue::Font(font(v, 8.0)?),
        ParamKind::Other("List<string>") => string_list(v)?,
        ParamKind::Other("ulong") => {
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            let n = v.as_u64().or_else(|| v.as_str().filter(|s| digits(s)).and_then(|s| s.parse().ok()));
            ParamValue::Raw(n.ok_or("Expected a whole number 0..18446744073709551615, or a string of its digits")?.to_string())
        }
        ParamKind::Other("PolygonContainer") => morph_shapes::decode(v)?,
        _ => return Err("This parameter type is not supported by Studio JSON yet".into()),
    })
}

/// One parameter of an effect as JSON, in the form a write takes.
pub fn encode_of(p: &ParamDesc, params: &Params) -> Value {
    if is_morph_shapes(p.kind) {
        return morph_shapes::encode(params);
    }
    encode_param(p, params.get(p.name))
}

/// One parameter's value as JSON. A string list and a ulong are stored as raw XML that only their kind tells apart, and
/// Morph's shapes aren't in their parameter's own value at all (`encode_of` reads them).
pub fn encode_param(p: &ParamDesc, value: &ParamValue) -> Value {
    if is_morph_shapes(p.kind) {
        return Value::Null;
    }
    if is_ulong(p.kind) {
        // As the effect reads it: text that isn't a number counts as 0.
        let n = match value {
            ParamValue::Raw(s) | ParamValue::Str(s) => s.trim().parse().unwrap_or(0),
            ParamValue::Long(n) => *n as u64,
            ParamValue::Int(n) => *n as u64,
            _ => 0,
        };
        return if n > MAX_EXACT_INTEGER { json!(n.to_string()) } else { json!(n) };
    }
    if is_string_list(p.kind) {
        return json!(fx_pixel_graphics::text::text_lines_of(value));
    }
    encode(value)
}

pub fn encode(value: &ParamValue) -> Value {
    let hex = |c: Color| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
    match value {
        ParamValue::None => Value::Null,
        ParamValue::Bool(v) => json!(v),
        ParamValue::Int(v) => json!(v),
        ParamValue::Long(v) => json!(v),
        ParamValue::Double(v) | ParamValue::Percentage(v) => json!(v),
        ParamValue::Str(v) | ParamValue::Enum(v) => json!(v),
        ParamValue::Guid(v) => json!(v.to_string()),
        ParamValue::Time(v) => json!(v.total_ms()),
        ParamValue::Color(v) => json!(hex(*v)),
        ParamValue::Rgb(v) => json!(hex(v.to_color())),
        ParamValue::ColorList(v) => json!(v.iter().map(|c| hex(*c)).collect::<Vec<_>>()),
        ParamValue::Curve(v) => json!(v.points),
        ParamValue::Gradient(v) => {
            let stop = |c: &ColorPoint| {
                let mut o = json!({"color":hex(c.rgb_color()),"position":c.position});
                if c.focus != 0.5 {
                    o["focus"] = json!(c.focus);
                }
                o
            };
            json!({"colors":v.colors().iter().map(stop).collect::<Vec<_>>(),"note":"Native stop positions (0..1). Write this object back as-is to keep them, or give a flat #RRGGBB list for evenly spaced stops"})
        }
        ParamValue::GradientList(v) => json!(v
            .iter()
            .map(|g| encode(&ParamValue::Gradient(g.clone())))
            .collect::<Vec<_>>()),
        ParamValue::GradientLevels(v) => json!(v
            .iter()
            .map(|g| json!({"gradient":encode(&ParamValue::Gradient(g.color_gradient.clone())),"curve":g.curve.points}))
            .collect::<Vec<_>>()),
        ParamValue::Record(v) => json!(v
            .desc
            .iter()
            .map(|p| (p.name.to_string(), encode(v.get(p.name))))
            .collect::<serde_json::Map<_, _>>()),
        ParamValue::Font(f) => {
            // Through text, so an f32 such as 8.1 doesn't read as 8.100000381.
            let size = f.size.to_string().parse::<f64>().unwrap_or(f.size.into());
            json!({"name":f.name,"size":size,"bold":f.bold,"italic":f.italic})
        }
        ParamValue::RecordList(v) => json!(v
            .iter()
            .map(|p| encode(&ParamValue::Record(Box::new(p.clone()))))
            .collect::<Vec<_>>()),
        _ => json!({"supported":false,"note":"Native value requires the native editor"}),
    }
}

/// What a parameter does where the native label doesn't say: how the grouping parameters pick the nodes an
/// effect works on, and the motion parameters whose zero isn't "still" or that a mode ignores.
pub fn note(effect: &str, param: &str) -> Option<&'static str> {
    if let Some(n) = motion_note(effect, param) {
        return Some(n);
    }
    let depth_zero = match effect {
        "Alternating" => "0 = the targets themselves",
        "Dissolve" => "0 = leaf pixels (same as EnableDepth false)",
        _ => return None,
    };
    Some(match (param, depth_zero) {
        ("EnableDepth", _) => "false: the effect works on leaf pixels, so GroupLevel counts pixels. true: it works on the nodes DepthOfEffect levels below each target, e.g. a megatree group -> strings -> pixels with DepthOfEffect 1 works on whole strings.",
        ("DepthOfEffect", "0 = the targets themselves") => "Used only when EnableDepth is true. Levels to descend from each target: 0 = the targets themselves, 1 = their children (a megatree group's strings), 2 = grandchildren. If that level is empty, leaf pixels are used.",
        ("DepthOfEffect", _) => "Used only when EnableDepth is true. Levels to descend from each target: 0 = leaf pixels (same as EnableDepth false), 1 = their children (a megatree group's strings), 2 = grandchildren. Values deeper than the targets' tree reset to 0. If that level is empty, leaf pixels are used.",
        ("GroupLevel", _) => "How many consecutive nodes (chosen by EnableDepth/DepthOfEffect) share one state. With EnableDepth false these are pixels: to alternate whole strings, set EnableDepth true, DepthOfEffect 1 and GroupLevel 1.",
        ("Colors", _) if effect == "Alternating" => "Each group takes the next entry in turn, cycling through the list.",
        _ => return None,
    })
}

/// Bars, Wipe and Curtain motion, matching upstream Vixen (Bars.CalculateSpeed, Wipe.RenderMovement and
/// GetRenderedLRUD, Curtain.DrawCurtainLocation).
fn motion_note(effect: &str, param: &str) -> Option<&'static str> {
    Some(match (effect, param) {
        ("Bars", "MovementType") => "Iterations: Speed (labelled Iterations) sets how many times the bars cycle over the effect; Speed 0 is static. Speed: SpeedCurve sets the speed over time. Zig Zag bars always use Speed.",
        ("Bars", "Speed") => "Used when MovementType is Iterations: how many times the bars cycle over the effect. 0 keeps the bars still.",
        ("Bars", "SpeedCurve") => "Used when MovementType is Speed (and by Zig Zag bars). Flat bars: curve 0..100 maps to speed -15..+15, so 50 is still, values below and above 50 move in opposite directions, and 0 and 100 are the fastest. Travel per second is (value - 50) x 0.06 of the prop's height (width for sideways bars) at the usual 50 ms frames, whatever Repeat is, so 60 moves 0.6 of it and 100 moves 3. With TargetPositioning Strings a value below 50 stalls after a few seconds: to run the other way, change Direction. effect_curve_from_hits writes the curve from a distance per hit. Zig Zag bars: 0 is still.",
        ("Spiral", "MovementType") => "Iterations: Speed (labelled Iterations) sets how many whole turns the spiral makes over the effect, in Direction's direction. Speed: SpeedCurve sets the speed and the direction over time.",
        ("Spiral", "SpeedCurve") => "Used when MovementType is Speed. Curve 0..100 maps to speed -80..+80, so 50 is still, values below and above 50 turn in opposite directions (above 50 is Direction Forward), and 0 and 100 are the fastest. Travel per second is (value - 50) x 0.032 turns, so 60 makes 0.32 of a turn and 100 makes 1.6. effect_curve_from_hits writes the curve from a distance per hit.",
        ("Spiral", "Colors") => "One stripe per color, Repeat times round. The strings are divided evenly among the stripes, rounded down, so use a number of Colors x Repeat that divides the number of strings: 18 colors on 24 strings gives each stripe 1 string and leaves 6 dark, thin and dim; 12 or 8 share all 24 evenly.",
        ("Bars", "StepToMarks") => "Studio only (flat bars): true holds the bars still and moves them one step, in Direction's direction, at each mark of MarkCollectionId inside the effect, e.g. one notch per beat; MovementType, Speed and SpeedCurve are then ignored. Turning it on picks the first collection if none is set. Windows Vixen and the vanilla port ignore it and play the bars as MovementType says.",
        ("Bars", "MarkCollectionId") => "Used when StepToMarks is true and StepEveryMs is 0: the id of the mark collection whose marks step the bars (sequence_overview lists the collections). Marks before the effect starts don't count.",
        ("Bars", "StepEveryMs") => "Used when StepToMarks is true: above 0, the bars step every this many milliseconds from the effect's start instead of on MarkCollectionId's marks, for sequences without a beat track (e.g. 500 for 120 BPM). 0 (the default) steps on the marks.",
        ("Bars", "StepsPerCycle") => "Used when StepToMarks is true: how many marks move the bars one whole color pattern. 4 moves a quarter of the pattern per mark; with as many steps as Colors, each mark moves the bars one color band.",
        ("Spiral", "StepToMarks") => "Studio only: true holds the spiral still and turns it one step, in Direction's direction (None keeps it still), at each mark of MarkCollectionId inside the effect, e.g. one stripe per beat; MovementType, Speed and SpeedCurve are then ignored, and Grow/Shrink follow the turned position. Turning it on picks the first collection if none is set. Windows Vixen and the vanilla port ignore it and play the spiral as MovementType says.",
        ("Spiral", "MarkCollectionId") => "Used when StepToMarks is true and StepEveryMs is 0: the id of the mark collection whose marks step the spiral (sequence_overview lists the collections). Marks before the effect starts don't count.",
        ("Spiral", "StepEveryMs") => "Used when StepToMarks is true: above 0, the spiral turns one step every this many milliseconds from the effect's start instead of on MarkCollectionId's marks, for sequences without a beat track (e.g. 500 for 120 BPM). 0 (the default) steps on the marks.",
        ("Spiral", "StepsPerCycle") => "Used when StepToMarks is true: how many marks turn the spiral one whole color pattern (one stripe per colour). The default 3 with the default three Colors turns it one stripe per mark; the steps keep adding up, so the spiral goes all the way round.",
        ("Spiral", "StartPhase") => "Studio only: how far the spiral starts turned, in the Forward direction, as a percentage of one color pattern (one stripe per color; a full turn is Repeat of them), whatever Direction it then turns and however it moves. 0 (the default) and 100 are the usual start. Use it where one Spiral takes over from another; effect_continue_phase works out the value. Grow and Shrink still run from the effect's start. Windows Vixen and the vanilla port ignore it and start at 0.",
        ("Bars", "StartPhase") => "Studio only: how far the bars start moved along, in Direction's direction, as a percentage of one color pattern (one bar per color; the prop shows Repeat of them). 0 (the default) and 100 are the usual start. Alternate directions move by whole bars, so it counts in whole bars there. Use it where one Bars takes over from another; effect_continue_phase works out the value for flat bars. Windows Vixen and the vanilla port ignore it and start at 0.",
        ("Wipe", "LevelCurve") => "Studio only: brightness over the whole effect, in every WipeMovement, like the other effects' LevelCurve; it multiplies Curve. 100 (the default) changes nothing. Windows Vixen and the vanilla port ignore it and play the wipe at full brightness, so for one constant level that shows everywhere, lower Curve instead.",
        ("Wipe", "Curve") => "The brightness across each pulse, from one edge of the band to the other, not over the effect's time: that is LevelCurve.",
        ("Wipe", "WipeMovement") => "Count and PulseLength sweep across the targets on their own. Movement places the pulse band by MovementCurve instead, counted from the opposite side for Horizontal and Vertical (see MovementCurve); it ignores ReverseDirection, WipeOn, WipeOff, PassCount and ColorHandling.",
        ("Wipe", "MovementCurve") => "Used when WipeMovement is Movement: the leading edge of the pulse band over time. A rising curve runs Horizontal right to left and Vertical bottom to top (the other way round from Count), DiagonalUp from the bottom right to the top left, DiagonalDown from the top right to the bottom left, and Burst, Circle and Diamond from the centre outward. 0 = just before the first row in that order (nothing lit), 100 = the band has fully passed the last row (nothing lit); the range covers the targets plus one band width. To run the other way, make the curve fall: Horizontal left to right is [[0,100],[100,0]]. Only the band is lit; passed rows go dark.",
        ("Wipe", "ReverseDirection") => "Count and PulseLength only. In Movement mode the direction comes from MovementCurve: a falling curve moves backwards.",
        ("Wipe", "WipeOn") => "Count only: on the last pass, rows stay lit once the wipe reaches them. Movement mode has no equivalent; only the pulse band is lit.",
        ("Wipe", "ReverseColorDirection") => "Movement only: flips the gradient across the band whenever MovementCurve falls, so the band's leading colour follows its travel.",
        ("Morph", "PolygonContainer") => "The shapes, as the native Polygon Editor edits them. PolygonType decides how they are used. Pattern: one shape, repeated by RepeatCount; only the first given is kept, and its fill sets FillType. FreeForm: every shape on its own; its colors, head and timing are in the MorphPolygonData row with the same shape. TimeBased: the effect morphs from shape to shape in order of time, so give two or more of one type with equal numbers of points, normally from time 0 to 1. Set PolygonType before or together with the shapes: switching to Pattern or TimeBased keeps only the first shape already there.",
        ("Morph", "MorphPolygonData") => "One row per shape with its settings; used in FreeForm. Each row holds one of Polygon, Line or Ellipse, the others null. A write replaces every row, so write back all the rows read, changed as needed. To move or add shapes, PolygonContainer is simpler and keeps these settings.",
        ("Curtain", "Edge") => "The side that goes dark first as the curtain opens; the light stays on the opposite side. Half open, Left lights the right half, Right the left half, Top the bottom half, Bottom the top half, Center both outer sides and Middle the top and bottom. Sides are the viewer's with TargetPositioning Locations; with Strings, left is the first string and right the last, wherever they hang.",
        ("Curtain", "PositionCurve") => "Used when MovementType is Position: how much of the picture the curtain covers over time, 100 = all of it, 0 = none, measured from the side opposite Edge. Direction still applies although the native editor hides it: with CurtainClose or CurtainCloseOpen saved, the curve is reversed (100 = none), so keep CurtainOpen. effect_curve_from_melody writes a tune's note heights into it, and effect_curve_from_points a path through your own timed values.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effect(name: &str) -> &'static vixen_effects::framework::EffectDescriptor {
        vixen_effect_registry::all()
            .iter()
            .copied()
            .find(|d| d.name == name)
            .unwrap()
    }

    #[test]
    fn colors_are_writable_on_gradient_level_effects() {
        for name in ["Alternating", "Pinwheel", "Dissolve"] {
            let colors = effect(name)
                .params
                .iter()
                .find(|p| p.name == "Colors")
                .unwrap();
            assert!(
                schema(colors.kind).get("not").is_none(),
                "{name} Colors schema rejects everything"
            );
            let value = json!([
                {"gradient":["#0000ff"]},
                {"gradient":["#ffff00","#ff8000"],"curve":[[0,0],[100,50]]}
            ]);
            let ParamValue::GradientLevels(pairs) = decode(colors.kind, &value).unwrap() else {
                panic!()
            };
            assert_eq!(pairs.len(), 2);
            assert_eq!(
                pairs[0].color_gradient,
                ColorGradient::from_colors(&[Color::from_argb_u32(0xff0000ff)])
            );
            assert_eq!(pairs[0].curve, Curve::flat100());
            assert_eq!(pairs[1].curve.points, vec![(0.0, 0.0), (100.0, 50.0)]);
            let encoded = encode(&ParamValue::GradientLevels(pairs));
            assert_eq!(encoded[1]["curve"], json!([[0.0, 0.0], [100.0, 50.0]]));
            assert_eq!(encoded[0]["gradient"]["colors"][0]["color"], "#0000ff");
        }
    }

    fn param(effect_name: &str, name: &str) -> &'static ParamDesc {
        effect(effect_name).params.iter().find(|p| p.name == name).unwrap()
    }

    #[test]
    fn schemas_carry_native_ranges_units_and_defaults() {
        let speed = param_schema(param("Bars", "Speed"));
        assert_eq!((speed["minimum"].clone(), speed["maximum"].clone()), (json!(0), json!(20)));
        assert_eq!(speed["default"], json!(1));
        let level = param_schema(param("Twinkle", "MaximumLevel"));
        assert_eq!((level["minimum"].clone(), level["maximum"].clone()), (json!(0.0), json!(1.0)));
        assert_eq!(level["unit"], "fraction");
        assert_eq!(level["default"], json!(1.0));
        // Editors without a range report the limit validation enforces, not the full int32 range.
        let pulse = param_schema(param("Wipe", "PulseTime"));
        assert_eq!(pulse["maximum"], json!(NUMERIC_SAFETY_LIMIT as i64));
        // Gain is stored as a tenth of what its 0..200 slider shows.
        let gain = param("Fireworks", "Gain");
        assert_eq!(range(gain), Some((0.0, 20.0)));
        assert!(param_schema(gain)["description"].as_str().unwrap().contains("multiplied by 10"));
        for descriptor in vixen_effect_registry::all() {
            for p in descriptor.params {
                let s = param_schema(p);
                assert_ne!(s["maximum"], json!(i32::MAX), "{}.{}", descriptor.name, p.name);
                if let (Some(default), Some(_)) = (s.get("default"), s.get("not")) {
                    panic!("{}.{} has default {default} but no writable form", descriptor.name, p.name);
                }
            }
        }
    }

    #[test]
    fn color_shapes_are_named_and_mismatches_explained() {
        assert_eq!(param_schema(param("Spiral", "Colors"))["title"], "gradientList");
        assert_eq!(param_schema(param("Spiral", "Colors"))["items"]["title"], "gradient");
        assert_eq!(param_schema(param("Spiral", "Colors"))["default"], json!([["#ff0000"], ["#00ff00"], ["#0000ff"]]));
        let gradient_err = decode(ParamKind::Gradient, &json!([["#ff0000"]])).unwrap_err();
        assert!(gradient_err.contains("gradientList"), "{gradient_err}");
        let list_err = decode(ParamKind::GradientList, &json!(["#ff0000"])).unwrap_err();
        assert!(list_err.contains("list of gradients"), "{list_err}");
    }

    #[test]
    fn multi_color_gradients_get_evenly_spaced_stops() {
        let ParamValue::Gradient(g) = decode(ParamKind::Gradient, &json!(["#ffffff", "#808080", "#00b4ff"])).unwrap() else {
            panic!()
        };
        let positions = g.colors().iter().map(|c| c.position).collect::<Vec<_>>();
        assert_eq!(positions, vec![0.0, 0.5, 1.0]);
        assert_eq!(g.get_color_at(0.0), Color::from_argb_u32(0xffffffff));
        assert_eq!(g.get_color_at(1.0), Color::from_argb_u32(0xff00b4ff));
        let ParamValue::Gradient(two) = decode(ParamKind::Gradient, &json!(["#ff0000", "#00ff00"])).unwrap() else {
            panic!()
        };
        let middle = two.get_color_at(0.5);
        assert!(middle.r > 0 && middle.g > 0 && middle.b == 0, "red to green blends, got {middle:?}");
        let encoded = encode(&ParamValue::Gradient(g.clone()));
        assert_eq!(encoded["colors"][2]["position"], json!(1.0));
        assert_eq!(writable(&ParamValue::Gradient(g)), Some(json!(["#ffffff", "#808080", "#00b4ff"])));
    }

    #[test]
    fn read_gradients_write_back_with_native_stops() {
        let mut stops = vec![
            ColorPoint::new(Color::from_argb_u32(0xffff0000), 0.0),
            ColorPoint::new(Color::from_argb_u32(0xff00ff00), 0.2),
            ColorPoint::new(Color::from_argb_u32(0xff0000ff), 1.0),
        ];
        stops[1].focus = 0.25;
        let mut native = ColorGradient::solid(Color::from_argb_u32(0xffff0000));
        native.set_colors(stops);
        let read = encode(&ParamValue::Gradient(native.clone()));
        assert_eq!(read["colors"][1]["focus"], json!(0.25));
        assert!(read["colors"][0].get("focus").is_none());
        let ParamValue::Gradient(back) = decode(ParamKind::Gradient, &read).unwrap() else { panic!() };
        assert_eq!(back, native);
        // Nested gradients take the read shape too.
        let levels = encode(&ParamValue::GradientLevels(vec![GradientLevelPair::new(native.clone(), Curve::flat100())]));
        let ParamValue::GradientLevels(pairs) = decode(ParamKind::GradientLevels, &levels).unwrap() else { panic!() };
        assert_eq!(pairs[0].color_gradient, native);
        let kind = ParamKind::Gradient;
        assert!(decode(kind, &json!({"colors":[]})).is_err());
        assert!(decode(kind, &json!({"colors":[{"color":"#ff0000"}]})).unwrap_err().contains("position"));
        assert!(decode(kind, &json!({"colors":[{"color":"#ff0000","position":1.5}]})).is_err());
        assert!(decode(kind, &json!({"colors":[{"color":"#ff0000","position":0,"alpha":1}]})).is_err());
        assert!(decode(kind, &json!({"stops":[]})).is_err());
    }

    #[test]
    fn every_read_value_writes_back() {
        for descriptor in vixen_effect_registry::all() {
            for p in descriptor.params {
                let read = encode_param(p, &(p.default)());
                if read.is_null() || schema(p.kind).get("not").is_some() {
                    continue;
                }
                let written = decode_param(p, &read)
                    .unwrap_or_else(|e| panic!("{}.{} read {read} does not write back: {e}", descriptor.name, p.name));
                if let (ParamValue::Curve(native), ParamValue::Curve(back)) = (&(p.default)(), &written) {
                    // Writes sort curve points by x, as the native editor does; the curve itself is the same.
                    for x in (0..=100).step_by(5).map(f64::from) {
                        assert!((native.get_value(x) - back.get_value(x)).abs() < 1e-9, "{}.{} at {x}", descriptor.name, p.name);
                    }
                    continue;
                }
                assert_eq!(encode_param(p, &written), read, "{}.{}", descriptor.name, p.name);
            }
        }
    }

    #[test]
    fn fonts_and_text_lines_are_writable() {
        for (name, size) in [("Text", 8.0), ("Count Down", 20.0)] {
            let p = param(name, "Font");
            let s = param_schema(p);
            assert!(s.get("not").is_none(), "{name}");
            assert_eq!(s["default"], json!({"name":"Arial","size":size,"bold":false,"italic":false}));
            assert_eq!(decode_param(p, &json!("Georgia")).unwrap(), ParamValue::Font(FontDesc::new("Georgia", size as f32)));
            let full = json!({"name":"Georgia","size":8.1,"bold":true,"italic":true});
            let ParamValue::Font(f) = decode_param(p, &full).unwrap() else { panic!() };
            assert_eq!(f, FontDesc { name: "Georgia".into(), size: 8.1, bold: true, italic: true });
            assert_eq!(encode_param(p, &ParamValue::Font(f)), full);
            for bad in [
                json!(12), json!(""), json!("Arial, 8pt"), json!("A;B"), json!({"size":12}), json!({"name":"Arial","size":0}),
                json!({"name":"Arial","size":501}), json!({"name":"Arial","size":"12"}), json!({"name":"Arial","bold":1}),
                json!({"name":"Arial","weight":700}),
            ] {
                assert!(decode_param(p, &bad).is_err(), "{bad}");
            }
        }
        let p = param("Text", "TextLines");
        assert_eq!(param_schema(p)["default"], json!([""]));
        let lines = json!(["Happy <New> & \"Year\"", "", " 2027 ü 🎄"]);
        let value = decode_param(p, &lines).unwrap();
        assert!(matches!(value, ParamValue::Raw(_)), "stored as the native editor stores it");
        assert_eq!(encode_param(p, &value), lines);
        for bad in [json!("2027"), json!([]), json!([2027]), json!(["a\nb"]), json!(["]]>"]), json!(["\u{ffff}"]), json!(vec!["x"; 65]), json!(["x".repeat(1025)])] {
            assert!(decode_param(p, &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn custom_value_takes_64_bit_numbers() {
        let p = param("Custom Value", "Value64Bit");
        assert_eq!(param_schema(p)["default"], json!(0));
        assert!(param_schema(p).get("not").is_none());
        for (given, stored, read) in [
            (json!(42), "42", json!(42)),
            (json!("0042"), "42", json!(42)),
            (json!(9007199254740991u64), "9007199254740991", json!(9007199254740991u64)),
            (json!(u64::MAX), "18446744073709551615", json!("18446744073709551615")),
            (json!("18446744073709551615"), "18446744073709551615", json!("18446744073709551615")),
        ] {
            let value = decode_param(p, &given).unwrap();
            assert_eq!(value, ParamValue::Raw(stored.into()), "stored as the native editor stores it");
            assert_eq!(encode_param(p, &value), read);
            assert_eq!(decode_param(p, &read).unwrap(), value);
        }
        for bad in [json!(-1), json!(1.5), json!("18446744073709551616"), json!(""), json!("+1"), json!("1e3"), json!(true), json!(null)] {
            assert!(decode_param(p, &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn morph_rows_write_back_with_their_empty_shapes() {
        let p = param("Morph", "MorphPolygonData");
        let row = |v: Value| match decode_param(p, &json!([v])) {
            Ok(ParamValue::RecordList(mut rows)) => Ok(rows.remove(0)),
            Ok(_) => panic!(),
            Err(e) => Err(e),
        };
        let line = row(json!({"Line":{"Points":[{"X":0,"Y":0},{"X":9,"Y":0}]},"HeadLength":7})).unwrap();
        assert!(line.record("Polygon").is_none() && line.record("Line").is_some(), "a Line replaces the default polygon");
        for native in [line, row(json!({})).unwrap()] {
            let value = ParamValue::RecordList(vec![native]);
            let read = encode_param(p, &value);
            assert_eq!(decode_param(p, &read).unwrap(), value, "{read}");
        }
        assert!(row(json!({"Line":{},"Ellipse":{}})).is_err());
        assert!(row(json!({"HeadLength":null})).is_err());
    }

    #[test]
    fn gradient_levels_reject_bad_input() {
        let kind = ParamKind::GradientLevels;
        assert!(decode(kind, &json!([])).is_err());
        assert!(decode(kind, &json!(["#ff0000"])).is_err());
        assert!(decode(kind, &json!([{"curve":[[0,100],[100,100]]}])).is_err());
        assert!(decode(kind, &json!([{"gradient":["#ff0000"],"extra":1}])).is_err());
        assert!(decode(kind, &json!([{"gradient":["#ff0000"],"curve":[[0,100]]}])).is_err());
    }

    #[test]
    fn grouping_parameters_are_explained() {
        for name in ["Alternating", "Dissolve"] {
            for param in ["GroupLevel", "DepthOfEffect", "EnableDepth"] {
                assert!(effect(name).params.iter().any(|p| p.name == param));
                assert!(note(name, param).is_some(), "{name}.{param}");
            }
        }
        assert!(note("Chase", "DepthOfEffect").is_none());
    }

    #[test]
    fn motion_parameters_are_explained() {
        for (name, params) in [
            ("Bars", &["MovementType", "Speed", "SpeedCurve"][..]),
            ("Spiral", &["MovementType", "SpeedCurve", "Colors"][..]),
            ("Wipe", &["LevelCurve", "Curve", "WipeMovement", "MovementCurve", "ReverseDirection", "WipeOn", "ReverseColorDirection"][..]),
        ] {
            for param in params {
                assert!(effect(name).params.iter().any(|p| p.name == *param), "{name}.{param} missing");
                assert!(note(name, param).is_some(), "{name}.{param}");
            }
        }
        for name in ["Bars", "Spiral"] {
            assert!(note(name, "SpeedCurve").unwrap().contains("50 is still"), "{name}");
        }
    }
}
