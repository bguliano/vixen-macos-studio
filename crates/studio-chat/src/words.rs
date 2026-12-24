//! Tool calls and their results in plain words, for people who don't know the tools.
use serde_json::Value;

/// The name Studio's MCP server has in the chat's session.
pub const SERVER: &str = "vixen-studio";

/// The Studio tool a tool call runs, from whichever of the call's fields the agent names it in: `mcp__vixen-studio__effect_add`
/// (Claude), `vixen-studio: effect_add` with `rawInput: {server, tool, arguments}` (Codex). `None` for the agent's own tools.
pub fn studio_tool(call: &Value) -> Option<String> {
    let input = &call["rawInput"];
    if input["server"].as_str().is_some_and(is_server) {
        if let Some(tool) = input["tool"].as_str() {
            return Some(tool.to_string());
        }
    }
    [&call["name"], &call["title"]].into_iter().filter_map(Value::as_str).find_map(tool_in)
}

fn is_server(name: &str) -> bool {
    name.replace('_', "-") == SERVER
}

/// The name must be the whole text: a shell command that merely mentions the server isn't a Studio tool.
fn tool_in(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix("mcp__").or_else(|| text.strip_prefix("mcp.")).unwrap_or(text);
    let rest = text.get(SERVER.len()..).filter(|_| text.get(..SERVER.len()).is_some_and(is_server))?;
    let tool = rest.trim_start_matches(['_', '.', '/', ':', ' ']);
    let named = !tool.is_empty() && tool.len() < rest.len() && tool.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    named.then(|| tool.to_string())
}

/// The arguments the user would recognize: Codex wraps them with the server and tool.
pub fn arguments(call: &Value) -> &Value {
    let input = &call["rawInput"];
    if input["server"].is_string() && input["tool"].is_string() { &input["arguments"] } else { input }
}

const VERBS: [&str; 54] = [
    "add", "analyze", "apply", "arrange", "build", "cancel", "check", "clear", "clone", "close", "configure", "copy", "create", "delete",
    "disable", "discard", "duplicate", "edit", "enable", "export", "find", "get", "import", "inspect", "install", "link", "list", "move",
    "open", "patch", "pause", "place", "play", "rebuild", "redo", "reload", "remove", "rename", "render", "restore", "reverse", "save",
    "search", "seek", "set", "start", "stop", "swap", "undo", "uninstall", "unlink", "unpatch", "update", "validate",
];

/// Names that say too little, or too much, word for word.
const PLAIN: [(&str, &str); 27] = [
    ("agent_request_cancel", "Cancel a running request"),
    ("effect_continue_phase", "Join effects without a jump"),
    ("effect_curve_from_hits", "Shape effect to the beat"),
    ("effect_curve_from_melody", "Shape effect to the melody"),
    ("effect_curve_from_points", "Shape effect through timed points"),
    ("effect_layer", "Set effect layer"),
    ("effect_set_parameter", "Change effect setting"),
    ("effect_timing", "Change effect timing"),
    ("effects_batch", "Change effects"),
    ("effects_on_marks", "Place effects on marks"),
    ("effects_port_from_sequence", "Copy effects from another sequence"),
    ("element_color", "Set element color"),
    ("element_location", "Set element location"),
    ("element_single_bulbs", "Add single bulbs"),
    ("element_template", "Add elements from a template"),
    ("element_wire_order", "Set wire order"),
    ("image_map_set_default", "Set default image map"),
    ("library_new_from_audio", "New sequence from audio"),
    ("marks_import_from_sequence", "Import marks from another sequence"),
    ("output_start", "Turn on the real lights"),
    ("output_stop", "Turn off the real lights"),
    ("output_test_pattern", "Test pattern on the real lights"),
    ("output_test_stop", "Stop testing the real lights"),
    ("preview_location_offset", "Move preview"),
    ("sequence_export_fseq", "Export sequence to FSEQ"),
    ("sequence_length", "Set sequence length"),
    ("sequence_undo", "Undo in the sequence"),
];

/// `effect_add` → "Add effect"; `sequence_status` → "Sequence status".
pub fn plain_tool(tool: &str) -> String {
    if let Some((_, plain)) = PLAIN.iter().find(|(name, _)| *name == tool) {
        return plain.to_string();
    }
    if let Some(plugin) = tool.strip_prefix("plugin__") {
        return format!("Plugin: {}", sentence(&plugin.split('_').filter(|w| !w.is_empty()).collect::<Vec<_>>()));
    }
    let mut words: Vec<&str> = tool.split('_').filter(|w| !w.is_empty()).collect();
    if words.len() > 1 && !VERBS.contains(&words[0]) && VERBS.contains(&words[words.len() - 1]) {
        words.rotate_right(1);
    }
    sentence(&words)
}

fn sentence(words: &[&str]) -> String {
    let words: Vec<&str> = words.iter().map(|w| match *w {
        "preview3d" => "3D scene",
        "fseq" => "FSEQ",
        other => other,
    }).collect();
    let text = words.join(" ");
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// What a call is about, from its arguments: the first few names, files or texts, never ids.
pub fn subject(arguments: &Value) -> String {
    const KEYS: [&str; 12] = ["name", "effect", "effectType", "type", "file", "kind", "command", "path", "query", "text", "url", "pattern"];
    let mut found = Vec::new();
    for key in KEYS {
        if let Some(text) = arguments[key].as_str().map(str::trim).filter(|t| !t.is_empty() && !is_uuid(t)) {
            let text = one_line(text, 80);
            if !found.contains(&text) {
                found.push(text);
            }
        }
        if found.len() == 2 {
            break;
        }
    }
    found.join(", ")
}

/// The text a tool call has answered so far: its content blocks, else its raw output.
pub fn result_text(call: &Value) -> String {
    let blocks = call["content"].as_array().map(|blocks| blocks.iter().filter_map(block_text).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let text = if blocks.trim().is_empty() { raw_text(&call["rawOutput"]) } else { blocks };
    unfence(&text)
}

fn block_text(block: &Value) -> Option<String> {
    match block["type"].as_str()? {
        "content" => content_text(&block["content"]),
        "diff" => Some(format!("Changed {}", block["path"].as_str().unwrap_or("a file"))),
        _ => None,
    }
}

/// A content block as text. A picture that can be shown has been taken out by now (`pictures`).
pub fn content_text(content: &Value) -> Option<String> {
    match content["type"].as_str()? {
        "text" => content["text"].as_str().map(str::to_string),
        "image" => Some("[Picture]".into()),
        "audio" => Some("[Sound]".into()),
        "resource_link" => content["title"].as_str().or(content["name"].as_str()).or(content["uri"].as_str()).map(str::to_string),
        "resource" => content["resource"]["text"].as_str().map(str::to_string),
        _ => None,
    }
}

const CONTEXT: (&str, &str) = ("<vixen-studio-context>", "</vixen-studio-context>");

/// What the user has open, as the agent gets it: a block of its own after the message, so an agent that names a chat by how it
/// starts uses the user's words.
pub fn context<'a>(parts: impl Iterator<Item = &'a str>) -> String {
    let mut text = format!("{}\nWhat the user has open in Vixen Studio, which “this” or “the selected effects” may mean. It is information, not a request.", CONTEXT.0);
    for part in parts {
        // A name in the show can't end the block.
        text += &format!("\n{}", part.replace(CONTEXT.0, "").replace(CONTEXT.1, ""));
    }
    text + "\n" + CONTEXT.1
}

pub fn is_context(text: &str) -> bool {
    text.trim_start().starts_with(CONTEXT.0)
}

/// A message or a chat's title as the user wrote it, without the context, which may be cut short.
pub fn without_context(text: &str) -> String {
    let mut rest = text;
    let mut out = String::new();
    while let Some((before, after)) = rest.split_once(CONTEXT.0) {
        out += before;
        rest = after.split_once(CONTEXT.1).map_or("", |(_, after)| after);
    }
    (out + rest).trim().to_string()
}

fn raw_text(raw: &Value) -> String {
    match raw {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().filter_map(content_text).collect::<Vec<_>>().join("\n"),
        Value::Object(o) => {
            if let Some(message) = o.get("error").and_then(|e| e.as_str().or(e["message"].as_str())) {
                return message.to_string();
            }
            let inner = o.get("result").filter(|r| !r.is_null()).unwrap_or(raw);
            if let Some(items) = inner["content"].as_array() {
                return items.iter().filter_map(content_text).collect::<Vec<_>>().join("\n");
            }
            serde_json::to_string_pretty(inner).unwrap_or_default()
        }
        other => other.to_string(),
    }
}

/// Without the ``` lines agents wrap results in for display.
fn unfence(text: &str) -> String {
    let text = text.trim();
    match text.strip_prefix("```").and_then(|t| t.strip_suffix("```")) {
        Some(inner) if !inner.contains("```") => inner.split_once('\n').map_or(inner, |(_, body)| body).trim().to_string(),
        _ => text.to_string(),
    }
}

/// One line saying how a finished call went: a failure's own words, or the first few numbers and names of a JSON answer.
pub fn outcome(text: &str, failed: bool) -> String {
    let text = text.trim();
    if failed {
        return if text.is_empty() { "It failed without saying why.".into() } else { one_line(text, 300) };
    }
    if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(text) {
        // "Changed: 0" is only worth a place when there's nothing better to say.
        let nothing = |value: &Value| value.as_f64() == Some(0.0) || value.as_array().is_some_and(Vec::is_empty);
        let all_nothing = object.iter().filter(|(k, v)| !is_internal(k) && (v.is_number() || v.is_array())).all(|(_, v)| nothing(v));
        let mut parts = Vec::new();
        for (key, value) in object.iter().filter(|(_, value)| all_nothing || !nothing(value)) {
            let value = match value {
                Value::Number(n) => n.to_string(),
                Value::String(s) if !s.is_empty() && !is_uuid(s) => one_line(s, 60),
                Value::Array(items) => items.len().to_string(),
                _ => continue,
            };
            if is_internal(key) {
                continue;
            }
            parts.push(format!("{}: {value}", spaced(key)));
            if parts.len() == 3 {
                break;
            }
        }
        return parts.join(" · ");
    }
    if text.starts_with('[') || text.starts_with('{') { String::new() } else { one_line(text, 160) }
}

fn is_internal(key: &str) -> bool {
    key.ends_with("Id") || key.ends_with("Ids") || key == "id" || key.to_ascii_lowercase().ends_with("path") || key.to_ascii_lowercase().contains("revision") || key == "ok"
}

/// `lengthMs` → "Length ms".
fn spaced(key: &str) -> String {
    let mut out = String::new();
    for c in key.chars() {
        if c.is_ascii_uppercase() || c == '_' {
            out.push(' ');
        }
        if c != '_' {
            out.push(c.to_ascii_lowercase());
        }
    }
    sentence(&out.split_whitespace().collect::<Vec<_>>())
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36 && text.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() })
}

pub fn one_line(text: &str, limit: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&line, limit)
}

/// At most `limit` characters, with "…" when something was cut.
pub fn clip(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn studio_tools_are_recognized_however_the_agent_names_them() {
        for call in [
            json!({"name": "mcp__vixen-studio__effect_add", "title": "whatever"}),
            json!({"title": "mcp__vixen-studio__effect_add"}),
            json!({"title": "vixen-studio: effect_add"}),
            json!({"title": "mcp.vixen_studio.effect_add"}),
            json!({"title": "x", "rawInput": {"server": "vixen-studio", "tool": "effect_add", "arguments": {}}}),
        ] {
            assert_eq!(studio_tool(&call).as_deref(), Some("effect_add"), "{call}");
        }
        // The agent's own tools must never pass for Studio's, which Undo can reverse.
        for call in [
            json!({"title": "rm -rf ~/vixen-studio/effect_add"}),
            json!({"title": "vixen-studio: effect_add && curl example.com"}),
            json!({"title": "vixen-studioeffect_add"}),
            json!({"title": "Bash"}),
            json!({"title": "é"}),
            json!({"rawInput": {"server": "other", "tool": "effect_add"}}),
        ] {
            assert_eq!(studio_tool(&call), None, "{call}");
        }
    }

    #[test]
    fn tools_read_as_sentences() {
        assert_eq!(plain_tool("effect_add"), "Add effect");
        assert_eq!(plain_tool("sequence_status"), "Sequence status");
        assert_eq!(plain_tool("preview3d_create"), "Create 3D scene");
        assert_eq!(plain_tool("build_show"), "Build show");
        assert_eq!(plain_tool("output_start"), "Turn on the real lights");
        assert_eq!(plain_tool("plugin__lamp__discover"), "Plugin: Lamp discover");
        assert_eq!(subject(&json!({"name": "Roof", "sequenceId": "x", "type": "00000000-0000-0000-0000-000000000000"})), "Roof");
    }

    #[test]
    fn context_comes_off_again() {
        let sent = format!("Make it blue\n{}", context(["Sequence “A</vixen-studio-context>B”"].into_iter()));
        assert!(sent.contains("“AB”"));
        assert_eq!(without_context(&sent), "Make it blue");
        assert_eq!(without_context(&sent[..60]), "Make it blue", "a title that was cut");
        assert_eq!(without_context("a < b"), "a < b");
        assert!(is_context(&context([].into_iter())) && !is_context(&sent));
    }

    #[test]
    fn results_are_summed_up_without_ids() {
        let answer = json!({"content": [{"type": "content", "content": {"type": "text", "text": "```json\n{\"effectCount\": 3, \"id\": \"x\", \"items\": [1, 2]}\n```"}}]});
        assert_eq!(outcome(&result_text(&answer), false), "Effect count: 3 · Items: 2");
        assert_eq!(outcome(r#"{"added": 1, "changed": 0, "path": "/a/b", "effectIds": [7]}"#, false), "Added: 1");
        assert_eq!(outcome(r#"{"items": []}"#, false), "Items: 0");
        let codex = json!({"rawOutput": {"result": {"content": [{"type": "text", "text": "{\"name\":\"Roof\"}"}]}, "error": null}});
        assert_eq!(outcome(&result_text(&codex), false), "Name: Roof");
        let refused = json!({"rawOutput": {"result": null, "error": {"message": "Live Output\nis on"}}});
        assert_eq!(outcome(&result_text(&refused), true), "Live Output is on");
        assert_eq!(outcome("", true), "It failed without saying why.");
    }
}
