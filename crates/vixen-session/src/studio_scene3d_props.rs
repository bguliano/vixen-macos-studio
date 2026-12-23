//! 2D props in 3D scenes: a `panel` shows a prop of a 2D preview as a flat picture made of its lights, and follows what's done
//! to the prop there.
//!
//! Nothing of the prop is copied. Its number (`propId`) only lasts until the preview is next read, and Vixen's files aren't
//! ours to mark, so a panel keeps what the prop was last like, its `prop`: its preview, name, kind, place and some of its
//! elements. [`sync`] finds the prop that's most like that after each change to the display and brings `prop` and the
//! panel's size up to date. One edit changes some of these and leaves the rest, so it stays found. One that isn't is marked
//! `gone`, and from then on only its own return brings it back.
use super::Library;
use crate::app::AppCore;
use crate::preview::{load_preview_data, preview_entries};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;
use vixen_core::ElementTree;
use vixen_preview::{scene::NO_NODE, Scene};

/// Elements a panel remembers its prop by, spread over it.
const REMEMBERED: usize = 8;
/// The light one lit light of a prop gives off, where 1 is an ordinary room bulb.
pub const LIGHT_EACH: f32 = 0.02;
/// How likely a prop has to be the one that's meant, and how much so once that was gone.
const ALIKE: f64 = 2.0;
const CERTAIN: f64 = 5.0;

/// One light of a prop.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Dot {
    /// From the prop's bottom left, in the preview's own units, y up.
    pub at: [f32; 2],
    pub radius: f32,
    pub node: Option<Uuid>,
    /// Which of its element's colours it shows, when it shows only one.
    pub slot: Option<u16>,
}

/// A prop of a 2D preview.
#[derive(Debug)]
pub struct Prop {
    pub id: u32,
    pub title: String,
    pub size: [f32; 2],
    /// Its bottom left in the preview, y down as there.
    pub corner: [f32; 2],
    pub dots: Vec<Dot>,
    elements: HashSet<Uuid>,
    /// What a panel remembers it by.
    pub sign: Value,
}

#[derive(Debug)]
pub struct Sheet {
    pub title: String,
    /// Those with lights, in the preview's order.
    pub props: Vec<Arc<Prop>>,
}

/// Whether two signs are one prop's that nothing was done to, but perhaps to those before it.
fn untouched(a: &Value, b: &Value) -> bool {
    ["previewId", "name", "kind", "at", "elements", "elementCount"].iter().all(|k| a[k] == b[k])
}

/// The 2D previews as last read, for as long as the display stays as it is.
#[derive(Default)]
pub struct Cache {
    revision: u64,
    sheets: HashMap<Uuid, Option<Arc<Sheet>>>,
}

fn title(name: Option<&str>, kind: &str, elements: &[Uuid], tree: &ElementTree) -> String {
    if let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) {
        return name.into();
    }
    // Unnamed, as most are in older shows: what it's linked to says more than its shape.
    let nodes: Vec<_> = elements.iter().filter_map(|id| tree.find(id)).collect();
    let linked = match nodes[..] {
        [] => None,
        [one] => Some(one),
        _ => tree.node(nodes[0]).parents.iter().find(|p| nodes.iter().all(|n| tree.node(*n).parents.contains(p))).copied(),
    };
    linked.map_or(kind.into(), |node| tree.node(node).name.clone())
}

impl Sheet {
    fn read(core: &AppCore, id: Uuid) -> Option<Sheet> {
        let system = core.system.read();
        let entry = preview_entries(&system).into_iter().find(|p| p.id == id)?;
        let data = load_preview_data(&system.module_store, &entry).ok()?;
        let scene = Scene::build(&data, Some(&system.tree));
        let mut props = Vec::new();
        for (index, item) in data.display_items.iter().enumerate() {
            let range = scene.range_of(item.id).unwrap_or(0..0);
            let lights = &scene.lights[range.clone()];
            let mut edges = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
            for l in lights {
                let r = l.size.max(1.0) / 2.0;
                edges = [edges[0].min(l.x - r), edges[1].min(l.y - r), edges[2].max(l.x + r), edges[3].max(l.y + r)];
            }
            if lights.is_empty() || edges.iter().any(|e| !e.is_finite()) {
                continue;
            }
            let [left, top, right, bottom] = edges;
            let (mut elements, mut order) = (HashSet::new(), Vec::new());
            let dots = lights
                .iter()
                .zip(&scene.links[range])
                .map(|(l, link)| {
                    let node = (link.node != NO_NODE).then(|| scene.nodes()[link.node as usize]);
                    if let Some(node) = node.filter(|n| elements.insert(*n)) {
                        order.push(node);
                    }
                    let one = node.and_then(|n| system.tree.find(&n)).is_some_and(|n| link.color_count > 1 || system.tree.is_discrete(n));
                    Dot { at: [l.x - left, bottom - l.y], radius: l.size.max(1.0) / 2.0, node, slot: one.then_some(link.color_slot) }
                })
                .collect();
            let kind = item.shape.type_name();
            let some: Vec<String> = (0..order.len().min(REMEMBERED)).map(|i| order[i * order.len() / order.len().min(REMEMBERED)].to_string()).collect();
            let size = [right - left, bottom - top];
            let at = [left, bottom, size[0], size[1]].map(|v| super::builder::tidy(f64::from(v)));
            let sign = json!({
                "previewId": id.to_string(), "name": item.shape.name().unwrap_or(""), "kind": kind, "index": index,
                "at": at, "elements": some, "elementCount": order.len(),
            });
            props.push(Arc::new(Prop { id: item.id.0, title: title(item.shape.name(), kind, &order, &system.tree), size, corner: [left, bottom], dots, elements, sign }));
        }
        Some(Sheet { title: crate::studio_previews::title(&entry.name), props })
    }

    /// The prop a panel remembers, or the one it has become. `before` is the preview as it was: what's in both is some other prop.
    fn find(&self, sign: &Value, before: Option<&Sheet>) -> Option<&Arc<Prop>> {
        // Of two that are the same, the one in the same place in the order.
        let same = || self.props.iter().filter(|p| untouched(&p.sign, sign));
        if let Some(same) = same().find(|p| p.sign["index"] == sign["index"]).or_else(|| same().next()) {
            return Some(same);
        }
        let before = before.filter(|b| b.props.iter().any(|p| untouched(&p.sign, sign)));
        let other = |p: &Prop| before.is_some_and(|b| b.props.iter().any(|o| untouched(&o.sign, &p.sign)));
        let least = if sign["gone"] == true { CERTAIN } else { ALIKE };
        let elements: Vec<Uuid> = sign["elements"].as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(|e| Uuid::parse_str(e.as_str()?).ok()).collect();
        let count = sign["elementCount"].as_f64().unwrap_or(0.0);
        let name = sign["name"].as_str().unwrap_or("");
        let only = self.props.iter().filter(|p| p.sign["name"] == name).count() == 1;
        let alike = |p: &Prop| {
            let mut score = 0.0;
            if !elements.is_empty() && !p.elements.is_empty() {
                let shared = elements.iter().filter(|e| p.elements.contains(e)).count() as f64 / elements.len() as f64;
                // One that has these among many others is something else, such as an outline of the whole house.
                let other = p.elements.len() as f64;
                score += 4.0 * shared * count.min(other) / count.max(other).max(1.0);
            }
            if !name.is_empty() && p.sign["name"] == name {
                score += if only { 3.0 } else { 0.5 };
            }
            if p.sign["kind"] == sign["kind"] {
                score += 1.0;
            }
            if (0..4).all(|i| (p.sign["at"][i].as_f64().unwrap_or(0.0) - sign["at"][i].as_f64().unwrap_or(f64::MAX)).abs() <= 1.0) {
                score += 1.0;
            }
            // Only decides between two that are otherwise the same.
            if p.sign["index"] == sign["index"] {
                score += 0.1;
            }
            score
        };
        self.props.iter().filter(|p| !other(p)).map(|p| (alike(p), p)).filter(|(score, _)| *score >= least).max_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, p)| p)
    }
}

/// Reads 2D previews for one look at the scenes.
pub struct Props<'a> {
    pub core: &'a AppCore,
}

impl Props<'_> {
    pub fn sheet(&self, preview: Uuid) -> Option<Arc<Sheet>> {
        let store = &self.core.studio_display.scene3d;
        // Before the preview is read, so one changed meanwhile is read again next time.
        let revision = self.core.display.revision();
        {
            let mut cache = store.props.lock();
            if cache.revision != revision {
                *cache = Cache { revision, sheets: HashMap::new() };
            }
            if let Some(sheet) = cache.sheets.get(&preview) {
                return sheet.clone();
            }
        }
        let sheet = Sheet::read(self.core, preview).map(Arc::new);
        let mut cache = store.props.lock();
        if cache.revision == revision {
            cache.sheets.insert(preview, sheet.clone());
        }
        sheet
    }

    /// The prop a panel shows. [`sync`] has already found it, or not.
    pub fn of(&self, sign: &Value) -> Option<Arc<Prop>> {
        let sheet = self.sheet(preview(sign)?)?;
        // Nearly always the one at its own place in the order.
        let guess = sign["index"].as_u64().and_then(|i| sheet.props.get(i as usize)).filter(|p| p.sign == *sign);
        guess.or_else(|| sheet.props.iter().find(|p| p.sign == *sign)).cloned()
    }

    /// The props `{previewId, propId}` names: one, or all of the preview's without a propId.
    pub fn named(&self, args: &Value) -> Result<Vec<Arc<Prop>>, String> {
        let preview = args["previewId"].as_str().and_then(|p| Uuid::parse_str(p).ok()).ok_or("previewId must be a preview's UUID; preview_list gives them")?;
        let sheet = self.sheet(preview).ok_or("That 2D preview isn't in this show")?;
        let found: Vec<Arc<Prop>> = match args.get("propId") {
            Some(id) => sheet.props.iter().filter(|p| json!(p.id) == *id).cloned().collect(),
            None => sheet.props.clone(),
        };
        if found.is_empty() {
            return Err(if args.get("propId").is_some() { "No prop with lights has that propId in the preview; preview_props gives them" } else { "That 2D preview has no props with lights" }.into());
        }
        Ok(found)
    }
}

fn preview(sign: &Value) -> Option<Uuid> {
    Uuid::parse_str(sign["previewId"].as_str()?).ok()
}

fn panels(scene: &mut Value) -> impl Iterator<Item = &mut Value> {
    scene["objects"].as_array_mut().into_iter().flatten().filter(|o| o["kind"] == "panel" && o["prop"].is_object())
}

/// The scenes with every panel caught up with its prop, or None when they all were. A prop made wider in 2D is as much wider
/// here; one that's gone keeps its panel, in case it comes back.
/// `before` is the previews as they were before what just changed them, when that's known.
pub(super) fn sync(core: &AppCore, library: &Library, before: &Cache) -> Option<Library> {
    if !library.scenes().iter().any(|s| s["objects"].as_array().is_some_and(|a| a.iter().any(|o| o["kind"] == "panel"))) {
        return None;
    }
    let props = Props { core };
    let mut next = library.clone();
    let mut changed = false;
    for panel in next.scenes_mut().iter_mut().flat_map(panels) {
        let Some(id) = preview(&panel["prop"]) else { continue };
        let sheet = props.sheet(id);
        let before = before.sheets.get(&id).and_then(Option::as_deref);
        let Some(prop) = sheet.as_ref().and_then(|s| s.find(&panel["prop"], before)) else {
            if panel["prop"]["gone"] != true {
                panel["prop"]["gone"] = json!(true);
                changed = true;
            }
            continue;
        };
        if prop.sign == panel["prop"] {
            continue;
        }
        for axis in 0..2 {
            let (was, now) = (panel["prop"]["at"][axis + 2].as_f64().unwrap_or(0.0), f64::from(prop.size[axis]));
            if let Some(size) = panel["size"][axis].as_f64().filter(|_| was > 0.0 && was != now) {
                panel["size"][axis] = json!(super::builder::tidy((size * now / was).clamp(0.005, 1000.0)));
            }
        }
        panel["prop"] = prop.sign.clone();
        changed = true;
    }
    changed.then_some(next)
}

/// The 2D props there are to put in a scene, for the 3D window's picker: those whose title or kind has every word of `search`.
/// `{revision, previews: [{id, title, total, props: [{propId, title, kind, lights}]}]}`, at most `limit` props of each.
pub fn list(core: &AppCore, search: &str, limit: usize) -> Value {
    let words: Vec<String> = search.to_lowercase().split_whitespace().map(str::to_string).collect();
    let revision = core.display.revision();
    let ids: Vec<Uuid> = preview_entries(&core.system.read()).iter().map(|p| p.id).collect();
    let props = Props { core };
    let previews: Vec<Value> = ids
        .into_iter()
        .filter_map(|id| Some((id, props.sheet(id)?)))
        .filter(|(_, sheet)| !sheet.props.is_empty())
        .map(|(id, sheet)| {
            let kind = |p: &Prop| p.sign["kind"].as_str().unwrap_or("").to_string();
            let found: Vec<&Arc<Prop>> = sheet
                .props
                .iter()
                .filter(|p| {
                    let text = format!("{} {}", p.title, kind(p)).to_lowercase();
                    words.iter().all(|w| text.contains(w.as_str()))
                })
                .collect();
            let shown: Vec<Value> = found.iter().take(limit).map(|p| json!({"propId": p.id, "title": p.title, "kind": kind(p), "lights": p.dots.len()})).collect();
            json!({"id": id.to_string(), "title": sheet.title, "total": found.len(), "props": shown})
        })
        .collect();
    json!({"revision": revision, "previews": previews})
}
