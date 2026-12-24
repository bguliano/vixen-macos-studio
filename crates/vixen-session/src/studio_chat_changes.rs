//! What each Agent Chat reply changed, and taking it back (`studio/AGENT-CHAT-DESIGN.md`).
//!
//! There is no second record of the changes: every step on an Undo list remembers the reply that made it, so what is listed
//! here is what Undo would really take back. The steps are the ones Edit ▸ Undo shows. A step is a reply's when it was
//! recorded while the chat's own MCP connection was being served; the user's edits, and other agents', never are.
use crate::app::AppCore;
use serde_json::{json, Value};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

static REPLY: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static SERVING: Cell<u64> = const { Cell::new(0) };
}

/// The profile-wide history's place; a sequence's is its session ID.
const SHOW: &str = "show";

/// The chat sends a message: what its agent changes from now on belongs to `reply`. Replies count up from 1.
pub fn begin_reply(reply: u64) {
    REPLY.store(reply, Ordering::Release);
}

/// This thread serves a request of the chat's agent until the guard is dropped.
pub fn serve() -> Serving {
    SERVING.set(REPLY.load(Ordering::Acquire));
    Serving(std::marker::PhantomData)
}

/// Belongs to the thread that made it.
pub struct Serving(std::marker::PhantomData<*const ()>);
impl Drop for Serving {
    fn drop(&mut self) {
        SERVING.set(0);
    }
}

/// The reply a step recorded on this thread now belongs to; 0 for none.
pub(crate) fn current() -> u64 {
    SERVING.get()
}

struct Step {
    reply: u64,
    label: String,
    area: &'static str,
}

/// One Undo list: the next step to undo, or redo, is the last.
struct Place {
    key: String,
    /// A sequence's name; the show's history is named by what the steps changed.
    name: Option<String>,
    undo: Vec<Step>,
    redo: Vec<Step>,
}

fn places(core: &AppCore) -> Vec<Place> {
    let [undo, redo] = core.studio_display.chat_steps().map(|steps| steps.into_iter().map(|(reply, label, area)| Step { reply, label, area }).collect());
    let mut places = vec![Place { key: SHOW.into(), name: None, undo, redo }];
    for session in core.open_sequence_sessions() {
        places.push(sequence(&session.lock()));
    }
    places
}

fn sequence(s: &crate::sequence::SequenceSession) -> Place {
    let [undo, redo] = s.undo_stack().studio_steps().map(|steps| steps.into_iter().map(|(reply, label)| Step { reply, label: label.to_string(), area: "" }).collect());
    Place { key: s.playback_id().to_string(), name: Some(s.name()), undo, redo }
}

impl Place {
    /// How many steps Undo takes back for `reply`: all of them, or why it can't.
    fn undoable(&self, reply: u64) -> Result<usize, &'static str> {
        let all = self.undo.iter().filter(|s| s.reply == reply).count();
        let next = self.undo.iter().rev().take_while(|s| s.reply == reply).count();
        if next == all {
            return Ok(all);
        }
        let later = self.undo.iter().rev().find(|s| s.reply != reply).is_some_and(|s| s.reply > reply);
        Err(if later {
            "A later reply changed this too. Undo that one first."
        } else {
            "This has other changes since. Edit ▸ Undo takes them back one at a time."
        })
    }

    fn json(&self, reply: u64) -> Option<Value> {
        let steps: Vec<&Step> = self.undo.iter().filter(|s| s.reply == reply).collect();
        let undone: Vec<&Step> = self.redo.iter().rev().filter(|s| s.reply == reply).collect();
        let shown = if steps.is_empty() { &undone } else { &steps };
        let first = shown.first()?;
        let title = self.name.clone().unwrap_or_else(|| if shown.iter().all(|s| s.area == first.area) { first.area.into() } else { "Show setup".into() });
        // Each wording once, with how often: ten "Change effects" are one line.
        let mut labels: Vec<(String, usize)> = Vec::new();
        for step in shown {
            let label = step.label.strip_suffix(" (Agent)").unwrap_or(&step.label);
            match labels.iter_mut().find(|(l, _)| l == label) {
                Some((_, count)) => *count += 1,
                None => labels.push((label.to_string(), 1)),
            }
        }
        let blocked = self.undoable(reply).err();
        Some(json!({
            "place": self.key, "title": title, "steps": steps.len(), "undone": steps.is_empty(), "blocked": blocked,
            "labels": labels.iter().map(|(label, count)| json!({"label": label, "count": count})).collect::<Vec<_>>(),
        }))
    }
}

/// `[{reply, places: [{place, title, labels: [{label, count}], steps, undone, blocked?}]}]`: every reply with a step still on an
/// Undo or Redo list. A sequence that has been closed took its steps along.
pub fn changes(core: &AppCore) -> Value {
    let places = places(core);
    let mut replies: Vec<u64> = places.iter().flat_map(|p| p.undo.iter().chain(&p.redo)).map(|s| s.reply).filter(|r| *r != 0).collect();
    replies.sort_unstable();
    replies.dedup();
    replies.into_iter().map(|reply| json!({"reply": reply, "places": places.iter().filter_map(|p| p.json(reply)).collect::<Vec<_>>()})).collect()
}

/// Takes back what `reply` changed in one place, all of it or nothing, as that many Edit ▸ Undo would. Redo brings it back.
pub fn undo(core: &AppCore, reply: u64, place: &str) -> Result<usize, String> {
    const GONE: &str = "There’s nothing left to undo here.";
    if place == SHOW {
        let count = places(core).swap_remove(0).undoable(reply)?;
        if count == 0 {
            return Err(GONE.into());
        }
        for done in 0..count {
            // Looked at again each time: someone else's step may have come on top since.
            if places(core).swap_remove(0).undo.last().is_none_or(|s| s.reply != reply) {
                return Err(format!("Something else changed the show meanwhile, so only {done} of {count} changes were undone."));
            }
            core.studio_display.execute(core, "display_undo", &json!({}), false)?;
        }
        return Ok(count);
    }
    let session = core.open_sequence_sessions().into_iter().find(|s| s.lock().playback_id().to_string() == place).ok_or("That sequence is closed.")?;
    // An agent's edit holds this from start to finish.
    let _gate = core.studio_display.sequence_gate.lock();
    let mut session = session.lock();
    match sequence(&session).undoable(reply)? {
        0 => Err(GONE.into()),
        count => Ok(session.undo(count)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio_sequence::execute;

    #[test]
    fn a_replys_changes_are_its_own_and_undone_together() {
        let root = std::env::temp_dir().join(format!("studio-chat-changes-{}", uuid::Uuid::new_v4()));
        let core = AppCore::open(root.clone(), true).unwrap();
        // Replies no other test uses: the number is the process's.
        let (first, second) = (7001, 7002);
        let display = |command: &str, args: Value, agent: bool| core.studio_display.execute(&core, command, &args, agent).unwrap();
        let light = display("element_create", json!({"name": "Light"}), false)["result"]["ids"][0].clone();
        let id = execute(&core, "sequence_create", &json!({"lengthMs": 10000}), false).unwrap()["sequenceId"].clone();
        let pulse = vixen_effect_registry::all().iter().find(|d| d.name == "Pulse").unwrap().type_id.to_string();
        let add = |agent: bool| execute(&core, "effect_add", &json!({"sequenceId": id, "typeId": pulse, "targetId": light, "startMs": 0, "durationMs": 400}), agent).unwrap();
        let effects = || execute(&core, "sequence_status", &json!({"sequenceId": id}), false).unwrap()["undo"].as_array().unwrap().len();
        let of = |reply: u64| changes(&core).as_array().unwrap().iter().find(|c| c["reply"] == reply).map(|c| c["places"].clone()).unwrap_or(json!([]));

        add(false);
        add(true); // Another agent: not the chat's.
        let before = effects();
        begin_reply(first);
        {
            let _chat = serve();
            add(true);
            add(true);
            display("preview3d_create", json!({"name": "Garden"}), true);
        }
        add(false);
        let places = of(first);
        assert_eq!(places.as_array().unwrap().len(), 2, "{places}");
        assert_eq!((&places[0]["title"], &places[0]["steps"], &places[0]["blocked"]), (&json!("3D scenes"), &json!(1), &Value::Null), "{places}");
        assert_eq!((&places[1]["steps"], &places[1]["labels"][0]["count"]), (&json!(2), &json!(2)), "{places}");
        assert!(!places[1]["labels"][0]["label"].as_str().unwrap().contains("(Agent)"));

        // The user's own effect is on top: it's never taken back along the way.
        let sequence = places[1]["place"].as_str().unwrap().to_string();
        assert!(undo(&core, first, &sequence).unwrap_err().contains("Edit ▸ Undo"));
        assert_eq!(effects(), before + 3);
        execute(&core, "sequence_undo", &json!({"sequenceId": id}), false).unwrap();

        // A later reply's go first.
        begin_reply(second);
        {
            let _chat = serve();
            add(true);
        }
        assert!(undo(&core, first, &sequence).unwrap_err().contains("later reply"));
        assert_eq!(undo(&core, second, &sequence), Ok(1));
        assert_eq!(undo(&core, first, &sequence), Ok(2));
        assert_eq!(effects(), before, "and nothing before the reply");
        assert!(undo(&core, first, &sequence).is_err());
        assert_eq!((&of(first)[1]["undone"], &of(first)[1]["steps"]), (&json!(true), &json!(0)));
        // The show's history is apart.
        assert_eq!(undo(&core, first, SHOW), Ok(1));
        assert_eq!(crate::studio_scene3d::list(&core)["items"], json!([]));
        // Redo brings back a step that is still the reply's.
        execute(&core, "sequence_redo", &json!({"sequenceId": id}), false).unwrap();
        assert_eq!(of(first)[1]["steps"], 1);
        assert!(undo(&core, first, "nowhere").is_err());
        core.studio_display.stop();
        drop(core);
        let _ = std::fs::remove_dir_all(root);
    }
}
