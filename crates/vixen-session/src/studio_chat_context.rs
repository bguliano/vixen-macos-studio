//! What the user has open, told to Agent Chat's agent with a message, so "this sequence" and "the selected effects" mean
//! something (`studio/AGENT-CHAT-DESIGN.md`). Each part is shown above the message field, with exactly the text that goes, and
//! can be taken out. The ids are the ones the MCP tools take.
use crate::app::AppCore;
use crate::sequence::{EffectId, SequenceSession};
use serde_json::{json, Value};
use std::hash::{Hash, Hasher};

/// Effects and objects told about one by one; the rest are only counted.
const LISTED: usize = 40;

/// `key` changes when it's about something else, which brings back a part that was taken out.
fn part(kind: &str, key: impl Hash, label: String, text: String) -> Value {
    let mut hasher = std::hash::DefaultHasher::new();
    key.hash(&mut hasher);
    json!({"kind": kind, "id": format!("{kind}-{:x}", hasher.finish()), "label": label, "text": text})
}

/// The sequence, and the effects selected in its window: one or two parts.
pub fn sequence(s: &SequenceSession, selected: &[EffectId]) -> Value {
    let id = crate::studio_sequence::document_id(s).to_string();
    let name = s.name();
    let mut parts = vec![part("sequence", &id, name.clone(), format!("Sequence “{name}” (sequenceId {id}) is open in a window."))];
    let mut effects: Vec<_> = selected.iter().filter_map(|id| s.effect(*id)).collect();
    effects.sort_by_key(|e| (e.node.start, e.id));
    if let Some(first) = effects.first() {
        let type_name = |e: &crate::sequence::EffectEntry| vixen_effect_registry::by_type_id(&e.node.type_id).map_or("Effect", |d| d.name);
        let label = if effects.len() == 1 { format!("Selected: {}", type_name(first)) } else { format!("{} selected effects", effects.len()) };
        let mut text = format!("Selected in sequence “{name}” (sequenceId {id}), {}:", if effects.len() == 1 { "1 effect".into() } else { format!("{} effects", effects.len()) });
        for e in effects.iter().take(LISTED) {
            let targets: Vec<&str> = e.node.targets.iter().map(|(_, name)| name.as_str()).collect();
            text += &format!("\n- effect {}: {} on {}, startMs {}, durationMs {}", e.id.0, type_name(e), targets.join(", "), e.node.start.total_ms().round(), e.node.time_span.total_ms().round());
        }
        if effects.len() > LISTED {
            text += &format!("\n- and {} more", effects.len() - LISTED);
        }
        let mut ids: Vec<u64> = effects.iter().map(|e| e.id.0).collect();
        ids.sort_unstable();
        parts.push(part("selection", (&id, ids), label, text));
    }
    json!(parts)
}

/// The scene the 3D Preview shows, with what's chosen in it: one part, or none when the scene is gone.
pub fn scene(core: &AppCore, id: &str, selected: &[String]) -> Value {
    let library = core.studio_display.scene3d.library(core);
    let Some(scene) = library.scene(id) else { return json!([]) };
    let name = scene["name"].as_str().unwrap_or("3D scene");
    let mut text = format!("3D scene “{name}” (sceneId {id}) is open in the 3D Preview.");
    let chosen: Vec<String> = ["objects", "lights"].iter().flat_map(|list| scene[*list].as_array().into_iter().flatten())
        .filter(|o| o["id"].as_str().is_some_and(|id| selected.iter().any(|s| s == id)))
        .map(|o| format!("\n- “{}” (id {})", o["name"].as_str().unwrap_or(""), o["id"].as_str().unwrap_or(""))).collect();
    if !chosen.is_empty() {
        text += " Selected in it:";
        text.extend(chosen.iter().take(LISTED).map(String::as_str));
        if chosen.len() > LISTED {
            text += &format!("\n- and {} more", chosen.len() - LISTED);
        }
    }
    let label = if chosen.is_empty() { name.to_string() } else { format!("{name}, {} selected", chosen.len()) };
    json!([part("scene", (id, chosen), label, text)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio_sequence::execute;

    #[test]
    fn what_is_open_is_told_with_the_ids_tools_take() {
        let root = std::env::temp_dir().join(format!("studio-chat-context-{}", uuid::Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        let light = core.studio_display.execute(&core, "element_create", &json!({"name": "Roof"}), false).unwrap()["result"]["ids"][0].clone();
        let id = execute(&core, "sequence_create", &json!({"lengthMs": 10000}), false).unwrap()["sequenceId"].clone();
        let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().type_id.to_string();
        let effect = execute(&core, "effect_add", &json!({"sequenceId": id, "typeId": pulse, "targetId": light, "startMs": 500, "durationMs": 400}), false).unwrap()["effectId"].as_u64().unwrap();
        let shared = crate::studio_sequence::find(&core, id.as_str().unwrap().parse().unwrap()).unwrap();
        let alone = sequence(&shared.lock(), &[]);
        assert_eq!(alone.as_array().unwrap().len(), 1);
        assert!(alone[0]["text"].as_str().unwrap().contains(id.as_str().unwrap()));
        // An effect that is gone isn't told about.
        let with = sequence(&shared.lock(), &[EffectId(effect), EffectId(u64::MAX)]);
        assert_eq!((&with[0], &with[1]["label"]), (&alone[0], &json!("Selected: Pulse")));
        assert!(with[1]["text"].as_str().unwrap().ends_with(&format!("- effect {effect}: Pulse on Roof, startMs 500, durationMs 400")), "{with}");

        let made = core.studio_display.execute(&core, "preview3d_create", &json!({"name": "Garden", "starter": "one_room"}), false).unwrap();
        let made = made["result"]["sceneId"].as_str().unwrap();
        let object = crate::studio_scene3d::describe(&core, made).unwrap()["objects"][0]["id"].as_str().unwrap().to_string();
        let (plain, chosen) = (scene(&core, made, &[]), scene(&core, made, &[object.clone()]));
        assert_eq!((&plain[0]["label"], &chosen[0]["label"]), (&json!("Garden"), &json!("Garden, 1 selected")));
        assert!(chosen[0]["text"].as_str().unwrap().contains(&object) && plain[0]["id"] != chosen[0]["id"]);
        assert_eq!(scene(&core, "gone", &[]), json!([]));
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }
}
