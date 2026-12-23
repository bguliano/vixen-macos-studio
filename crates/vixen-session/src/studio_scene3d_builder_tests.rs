use super::super::starters;
use super::*;

fn scene(starter: &str) -> Value {
    starters::scene(starter).unwrap()
}
fn put(scene: &mut Value, piece: &str, more: Value) -> Vec<String> {
    let mut args = json!({"piece": piece});
    args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    add(scene, &args).unwrap()["ids"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
}
fn act(scene: &mut Value, ids: &[String], action: &str, more: Value) -> Value {
    let mut args = json!({"ids": ids, "action": action});
    args.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    arrange(scene, &args).unwrap()
}
fn get(scene: &Value, id: &str) -> Item {
    items(scene).into_iter().find(|i| i.id == id).unwrap()
}
fn named(scene: &Value, name: &str) -> Item {
    items(scene).into_iter().find(|i| i.name == name).unwrap_or_else(|| panic!("no {name}"))
}
fn problems(scene: &Value) -> Vec<Value> {
    geometry::Compiled::new(scene).problems
}
fn close(a: [f64; 3], b: [f64; 3]) {
    assert!((0..3).all(|i| (a[i] - b[i]).abs() < 1e-3), "{a:?} is not {b:?}");
}

#[test]
fn lengths_read_and_write_as_people_do() {
    for (typed, units, metres) in [
        ("5' 6\"", "feet", 1.6764),
        ("5’6”", "feet", 1.6764),
        ("5 ft 6", "feet", 1.6764),
        ("5 6", "metres", f64::NAN),
        ("66 in", "metres", 1.6764),
        ("5.5", "feet", 1.6764),
        ("1.7", "metres", 1.7),
        ("1,7 m", "feet", 1.7),
        ("170cm", "feet", 1.7),
        ("-2'", "feet", -0.6096),
        ("", "feet", f64::NAN),
        ("tall", "feet", f64::NAN),
        ("6\" 5'", "feet", f64::NAN),
        ("1..2", "feet", f64::NAN),
    ] {
        match parse_length(typed, units) {
            Some(v) => assert!((v - metres).abs() < 1e-9, "{typed}: {v}"),
            None => assert!(metres.is_nan(), "{typed}"),
        }
    }
    for (metres, text) in [(1.6764, "5' 6\""), (0.3048, "1'"), (0.0762, "3\""), (0.0, "0\""), (-0.6096, "-2'"), (1.6891, "5' 6.5\""), (3.6575, "12'")] {
        assert_eq!(length_text(metres, "feet"), text);
        assert!((parse_length(text, "feet").unwrap() - metres).abs() < 0.0064);
    }
    assert_eq!((length_text(1.6764, "metres").as_str(), length_text(-0.001, "metres").as_str()), ("1.68 m", "0.00 m"));
}

/// The brief's first proof without the window: every piece in an empty scene, and two rooms joined by one click each.
#[test]
fn pieces_go_where_they_make_sense() {
    let mut s = scene("empty");
    for piece in &PIECES {
        let mut args = json!({"piece": piece.id});
        if matches!(piece.id, "doorway" | "window" | "archway") {
            assert!(add(&mut s, &args).unwrap_err().contains("Add a room"));
            args["at"] = json!([0, 0]);
            assert!(add(&mut s, &args).is_err());
        } else {
            let mut alone = s.clone();
            let ids = put(&mut alone, piece.id, json!({}));
            assert!(problems(&alone).is_empty(), "{}", piece.id);
            assert!(ids.iter().all(|id| get(&alone, id).heights()[1] > -0.01), "{}", piece.id);
        }
    }

    let first = put(&mut s, "room", json!({})).remove(0);
    let second = put(&mut s, "room", json!({"near": first})).remove(0);
    // Wall to wall.
    assert!((get(&s, &first).reach(true)[0][1] - get(&s, &second).reach(true)[0][0]).abs() < 1e-6);
    let arch = put(&mut s, "archway", json!({"near": first})).remove(0);
    let compiled = geometry::Compiled::new(&s);
    assert!(compiled.problems.is_empty(), "{:?}", compiled.problems);
    let [x, z] = get(&s, &arch).plan();
    assert!([&first, &second].iter().all(|r| get(&s, r).covers([x, z], true, 0.1)), "through both rooms' walls: {x} {z}");
    // Four bulbs, each in a place of its own under the ceiling.
    let bulbs: Vec<Item> = (0..4).map(|_| put(&mut s, "ceiling_bulb", json!({"near": first})).remove(0)).collect::<Vec<_>>().iter().map(|id| get(&s, id)).collect();
    for (i, b) in bulbs.iter().enumerate() {
        assert!(get(&s, &first).covers(b.plan(), false, 0.0) && (b.at[1] - 2.4).abs() < 1e-6);
        assert!(bulbs[..i].iter().all(|o| (o.at[0] - b.at[0]).hypot(o.at[2] - b.at[2]) > 0.3));
    }
    assert_eq!(bulbs[1].name, "Ceiling Bulb 2");
    // Dropped on a table, a lamp stands on it.
    let table = put(&mut s, "box", json!({"near": second})).remove(0);
    let table = get(&s, &table);
    let lamp = put(&mut s, "lamp", json!({"at": table.plan()}));
    assert!((get(&s, &lamp[0]).at[1] - table.heights()[1]).abs() < 1e-6);
    // Doors never pile up in one wall.
    let doors: Vec<[f64; 2]> = (0..4).map(|_| { let id = put(&mut s, "doorway", json!({"near": first})).remove(0); get(&s, &id).plan() }).collect();
    assert!((0..4).all(|i| (0..i).all(|j| (doors[i][0] - doors[j][0]).hypot(doors[i][1] - doors[j][1]) > 0.9)), "{doors:?}");
    assert!(problems(&s).is_empty());
}

#[test]
fn outdoors_needs_no_room() {
    let mut s = scene("empty");
    put(&mut s, "ground", json!({}));
    let house = put(&mut s, "house", json!({}));
    let roof = house.iter().map(|id| get(&s, id)).find(|i| i.kind == "roof").unwrap();
    let row = put(&mut s, "light_row", json!({"near": roof.id}));
    assert_eq!(row.len(), 10);
    let eave = roof.reach(true)[1][1];
    for id in &row {
        let light = get(&s, id);
        assert!((light.at[2] - eave).abs() < 0.1 && light.at[2] > eave && (light.at[1] - roof.at[1]).abs() < 0.1);
    }
    // A window for a building is a pane on its face, and a tree stands in front of the house, not in it.
    let body = named(&s, "House").id;
    let pane = put(&mut s, "window", json!({"near": body})).remove(0);
    assert_eq!(get(&s, &pane).kind, "box");
    let tree = put(&mut s, "tree", json!({"near": body})).remove(0);
    assert!(!named(&s, "House").covers(get(&s, &tree).plan(), true, 0.0));
    assert!(problems(&s).is_empty() && items(&s).iter().all(|i| i.kind != "room"));
    // Picking any part takes the lot.
    assert_eq!(pick_plan(&s, [0.0, 0.0], 0.1, None)["ids"].as_array().unwrap().len(), house.len());
    // A new roof fits a bare building.
    let mut bare = scene("empty");
    let shed = put(&mut bare, "box", json!({})).remove(0);
    act(&mut bare, &[shed.clone()], "resize", json!({"size": [4, 2.5, 3]}));
    let roof = put(&mut bare, "roof", json!({})).remove(0);
    let roof = get(&bare, &roof);
    assert!((roof.at[1] - 2.5).abs() < 1e-6 && roof.size[0] > 4.0 && roof.size[2] > 3.0);
}

#[test]
fn furniture_goes_where_it_would_stand() {
    let mut s = scene("empty");
    let room = put(&mut s, "room", json!({})).remove(0);
    put(&mut s, "doorway", json!({"near": room}));
    let mut placed = Vec::new();
    for piece in ["couch", "bed", "shelves", "cabinet"] {
        let id = put(&mut s, piece, json!({"near": room})).remove(0);
        let item = get(&s, &id);
        // Its back is to the wall it's nearest, and it stands in nothing.
        let out = across(item.yaw)[1];
        let back = [item.at[0] - out[0] * item.size[2] / 2.0, item.at[2] - out[1] * item.size[2] / 2.0];
        let all = items(&s);
        assert!(faces(&all).iter().any(|f| f.nearest(back).1 < 0.01 && angle(f.yaw - item.yaw).abs() < 0.1), "{piece}: {item:?}");
        assert!(all.iter().filter(|i| i.id != id && i.kind != "room").all(|i| !collide(&item, i)), "{piece}: {item:?}");
        assert_eq!(item.at[1], 0.0);
        placed.push(id);
    }
    // A TV goes on the cabinet, and what's on it goes along in the room.
    let tv = put(&mut s, "tv", json!({"near": placed[3]})).remove(0);
    let (on, tv) = (get(&s, &placed[3]), get(&s, &tv));
    assert!((tv.at[1] - 0.9).abs() < 1e-9 && tv.plan() == on.plan() && tv.yaw == on.yaw);

    // Six chairs round a turned table, each facing it, one after the other though the last chair is what's chosen.
    let mut s = scene("empty");
    let mut near = put(&mut s, "table", json!({})).remove(0);
    act(&mut s, &[near.clone()], "turn", json!({"degrees": 30}));
    let table = get(&s, &near);
    let mut chairs = Vec::new();
    for _ in 0..6 {
        near = put(&mut s, "chair", json!({"near": near})).remove(0);
        let chair = get(&s, &near);
        let front = across(chair.yaw)[1];
        assert!((table.at[0] - chair.at[0]) * front[0] + (table.at[2] - chair.at[2]) * front[1] > 0.3, "{chair:?}");
        assert!(chairs.iter().all(|c: &Item| (c.at[0] - chair.at[0]).hypot(c.at[2] - chair.at[2]) > 0.4), "{chair:?}");
        chairs.push(chair);
    }
    // A lamp stands on the table, and a couch dropped by a wall turns its back to it.
    let lamp = put(&mut s, "lamp", json!({"near": table.id}));
    assert!((get(&s, &lamp[0]).at[1] - table.heights()[1]).abs() < 1e-9);
    let mut s = scene("empty");
    put(&mut s, "room", json!({"at": [0, 0]}));
    let couch = put(&mut s, "couch", json!({"at": [1.3, 0.2]})).remove(0);
    assert_eq!(get(&s, &couch).yaw, -90.0);
    let middle = put(&mut s, "couch", json!({"at": [0, 0]})).remove(0);
    assert_eq!((get(&s, &middle).yaw, get(&s, &middle).plan()), (0.0, [0.0, 0.0]));
}

#[test]
fn spotlights_aim_turn_with_their_room_and_show_where_they_shine() {
    let mut s = scene("empty");
    let room = put(&mut s, "room", json!({"at": [0, 0]})).remove(0);
    let spot = put(&mut s, "spotlight", json!({"at": [0, 0]})).remove(0);
    let shown = |s: &Value, id: &str| plan(s)["items"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap().clone();
    let light = |s: &Value, id: &str| s["lights"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap().clone();
    // Straight down from 2.4 m a 45 degree beam is a metre across each way, and points nowhere on the plan.
    let down = shown(&s, &spot);
    let wide = down["beam"].as_array().unwrap().iter().map(|p| p[0].as_f64().unwrap().hypot(p[1].as_f64().unwrap())).fold(0.0, f64::max);
    assert!((wide - 2.42 * 22.5f64.to_radians().tan()).abs() < 0.02 && down["points"].is_null(), "{down}");
    assert!(down["label"].as_str().unwrap().ends_with("a 45 degree beam pointing straight down"), "{down}");

    act(&mut s, &[spot.clone()], "aim", json!({"at": [1.5, 1.42, 0]}));
    let aimed = light(&s, &spot);
    assert_eq!((aimed["turn"].as_f64().unwrap(), aimed["beam"].as_f64().unwrap()), (90.0, 45.0));
    let direction = get(&s, &spot).beam.unwrap().0;
    assert!(direction[0] > 0.8 && direction[1] < -0.4 && direction[2].abs() < 1e-6, "{direction:?}");
    // It stops at the wall.
    let furthest = |s: &Value, a: usize| shown(s, &spot)["beam"].as_array().unwrap().iter().map(|p| p[a].as_f64().unwrap().abs()).fold(0.0, f64::max);
    assert!((furthest(&s, 0) - 2.0).abs() < 1e-6, "{}", furthest(&s, 0));
    act(&mut s, &[room.clone()], "turn", json!({"degrees": 90}));
    assert_eq!(light(&s, &spot)["turn"], 180.0);
    assert!((furthest(&s, 1) - 2.0).abs() < 1e-6);
    assert!((shown(&s, &spot)["points"][1].as_f64().unwrap() + 1.0).abs() < 1e-6);
    let lines = beams(&s, &[spot.clone(), room.clone()]);
    assert_eq!(lines.len(), 28);
    // A plain bulb gets a beam by being aimed; a table can't be.
    let bulb = put(&mut s, "bulb", json!({"at": [1, 1]})).remove(0);
    assert!(shown(&s, &bulb)["beam"].is_null() && beams(&s, &[bulb.clone()]).is_empty());
    let [x, _, z] = get(&s, &bulb).at;
    act(&mut s, &[bulb.clone()], "aim", json!({"at": [x, 9, z]}));
    assert_eq!((light(&s, &bulb)["beam"].clone(), light(&s, &bulb)["tilt"].clone()), (json!(45.0), json!(90.0)));
    for (id, at, why) in [(&room, json!([0, 0, 0]), "Only a light"), (&bulb, light(&s, &bulb)["position"].clone(), "already there")] {
        assert!(arrange(&mut s, &json!({"ids": [id], "action": "aim", "at": at})).unwrap_err().contains(why));
    }
    // Outdoors it lights the front of the house from the ground.
    let mut s = scene("house");
    let house = named(&s, "House");
    let up = put(&mut s, "spotlight", json!({"near": house.id})).remove(0);
    let up = get(&s, &up);
    assert!(up.at[2] > house.reach(true)[1][1] + 1.0 && up.beam.unwrap().0[2] < -0.5 && up.beam.unwrap().0[1] > 0.3, "{up:?}");
}

#[test]
fn a_room_takes_along_what_is_in_it() {
    let mut s = scene("two_rooms");
    let (kitchen, bulb, lamp, arch) = (named(&s, "Kitchen"), named(&s, "Kitchen Bulb 1"), named(&s, "Living Room Lamp"), named(&s, "Archway"));
    act(&mut s, &[kitchen.id.clone()], "move", json!({"by": [-1, 0, 0.5]}));
    close(named(&s, "Kitchen").at, [kitchen.at[0] - 1.0, 0.0, 0.5]);
    close(named(&s, "Kitchen Bulb 1").at, [bulb.at[0] - 1.0, bulb.at[1], bulb.at[2] + 0.5]);
    close(named(&s, "Archway").at, [arch.at[0] - 1.0, 0.0, arch.at[2] + 0.5]);
    close(named(&s, "Living Room Lamp").at, lamp.at);
    act(&mut s, &[kitchen.id.clone()], "move", json!({"by": [1, 0, -0.5], "alone": true}));
    close(named(&s, "Kitchen Bulb 1").at, [bulb.at[0] - 1.0, bulb.at[1], bulb.at[2] + 0.5]);

    // Turned a quarter, what's in it stays in it.
    let mut s = scene("two_rooms");
    let kitchen = named(&s, "Kitchen");
    act(&mut s, &[kitchen.id.clone()], "turn", json!({"degrees": 90}));
    let turned = named(&s, "Kitchen");
    assert_eq!(turned.yaw, 90.0);
    assert!((1..5).all(|n| turned.covers(named(&s, &format!("Kitchen Bulb {n}")).plan(), false, 0.0)));
    // A copy has its own of everything, grouped or not, and stands beside it.
    let before = items(&s);
    let with_it = along(&before, &[kitchen.id.clone()].into()).len();
    let made = act(&mut s, &[kitchen.id.clone()], "duplicate", json!({}))["ids"].clone();
    assert_eq!(items(&s).len(), before.len() + with_it, "the kitchen and what's in it");
    let copy = get(&s, made[0].as_str().unwrap());
    assert_eq!((copy.name.as_str(), made.as_array().unwrap().len()), ("Kitchen 2", 1));
    let ids: BTreeSet<String> = items(&s).into_iter().map(|i| i.id).collect();
    assert_eq!(ids.len(), items(&s).len());
}

#[test]
fn edges_line_up_and_doors_keep_to_walls() {
    let mut s = scene("empty");
    let a = put(&mut s, "room", json!({})).remove(0);
    let b = put(&mut s, "room", json!({"at": [9, 0.6]})).remove(0);
    let gap = get(&s, &b).reach(true)[0][0] - get(&s, &a).reach(true)[0][1];
    // Nearly there is there; the same drag without snapping isn't.
    let mut exact = s.clone();
    act(&mut exact, &[b.clone()], "move", json!({"by": [-gap + 0.07, 0, -0.55]}));
    assert!((get(&exact, &b).reach(true)[0][0] - get(&exact, &a).reach(true)[0][1] - 0.07).abs() < 1e-3);
    let told = act(&mut s, &[b.clone()], "move", json!({"by": [-gap + 0.07, 0, -0.55], "snap": 0.15}));
    assert!((get(&s, &b).reach(true)[0][0] - get(&s, &a).reach(true)[0][1]).abs() < 1e-3);
    assert!(get(&s, &b).at[2].abs() < 1e-3);
    assert_eq!(told["guides"].as_array().unwrap().len(), 2);

    // A bulb next door is nothing to line a room up with; another bulb is, for a bulb.
    let bulb = put(&mut s, "bulb", json!({"at": [0, 0.9]})).remove(0);
    let mut other = s.clone();
    act(&mut other, &[b.clone()], "move", json!({"by": [0, 0, 1.0], "snap": 0.2}));
    assert!((get(&other, &b).at[2] - get(&other, &bulb).at[2]).abs() > 0.05);
    let second = put(&mut other, "bulb", json!({"at": [1, 0]})).remove(0);
    act(&mut other, &[second.clone()], "move", json!({"by": [0, 0, 0.93], "snap": 0.2}));
    let (moved, still) = (get(&other, &second), get(&other, &bulb));
    assert!((moved.at[2] - still.at[2]).abs() < 1e-3, "{moved:?} {still:?}");

    // A door dragged about stays in a wall, whole, turned with it.
    let door = put(&mut s, "doorway", json!({"near": a})).remove(0);
    for by in [[0.4, 0.0, -1.2], [-3.0, 0.0, 0.3], [2.0, 0.0, 2.6], [0.0, 0.0, -9.0]] {
        act(&mut s, &[door.clone()], "move", json!({"by": by, "snap": 0.1}));
        assert!(problems(&s).is_empty() || by[2] == -9.0, "{by:?} {:?}", get(&s, &door));
    }
    // Far from any wall it goes where it's put, and says it does nothing.
    assert_eq!(problems(&s).len(), 1);

    // On nothing in particular, things go to the grid.
    let mut s = scene("empty");
    let ball = put(&mut s, "ball", json!({})).remove(0);
    act(&mut s, &[ball.clone()], "move", json!({"by": [1.01, 0, 0], "snap": 0.1}));
    let steps = get(&s, &ball).at[0] / grid("feet");
    assert!((steps - steps.round()).abs() < 1e-2);
}

#[test]
fn resizing_holds_the_far_side_and_keeps_doors_and_ceiling_lights() {
    let mut s = scene("two_rooms");
    let (living, arch, lamp) = (named(&s, "Living Room"), named(&s, "Archway"), named(&s, "Living Room Lamp"));
    act(&mut s, &[living.id.clone()], "resize", json!({"edges": ["right", "front"], "by": [1, 0, 0.5]}));
    let bigger = named(&s, "Living Room");
    close(bigger.size, [living.size[0] + 1.0, living.size[1], living.size[2] + 0.5]);
    close(bigger.at, [living.at[0] + 0.5, 0.0, living.at[2] + 0.25]);
    close(named(&s, "Archway").at, arch.at);
    close(named(&s, "Living Room Lamp").at, lamp.at);

    // The wall with the archway moves, and takes it along.
    let kitchen = named(&s, "Kitchen");
    act(&mut s, &[kitchen.id.clone()], "resize", json!({"edges": ["right"], "by": [-0.6, 0, 0]}));
    assert!((named(&s, "Archway").at[0] - (arch.at[0] - 0.6)).abs() < 1e-3);
    assert!((named(&s, "Archway").at[2] - arch.at[2]).abs() < 1e-3);
    // A higher ceiling takes its bulbs up, and leaves what stands on the floor.
    let counter = named(&s, "Counter").at;
    act(&mut s, &[kitchen.id.clone()], "resize", json!({"edges": ["top"], "by": [0, 0.5, 0]}));
    assert!((named(&s, "Kitchen Bulb 1").at[1] - 2.9).abs() < 1e-3);
    close(named(&s, "Counter").at, counter);

    // Turned, an edge still follows the pointer, and nothing shrinks away.
    let mut s = scene("empty");
    let wall = put(&mut s, "wall", json!({"at": [0, 0]})).remove(0);
    act(&mut s, &[wall.clone()], "turn", json!({"degrees": 90}));
    let end = get(&s, &wall).reach(true)[1];
    act(&mut s, &[wall.clone()], "resize", json!({"edges": ["right"], "by": [0.3, 0, -1]}));
    let now = get(&s, &wall);
    assert!((now.size[0] - 5.0).abs() < 1e-3 && (now.reach(true)[1][0] - (end[0] - 1.0)).abs() < 1e-3 && (now.reach(true)[1][1] - end[1]).abs() < 1e-3, "{now:?}");
    act(&mut s, &[wall.clone()], "resize", json!({"edges": ["left"], "by": [0, 0, -50]}));
    assert!(get(&s, &wall).size[0] > 0.0);
}

#[test]
fn deleting_a_room_takes_its_doors_but_not_a_shared_one() {
    let mut s = scene("two_rooms");
    let (kitchen, living) = (named(&s, "Kitchen").id, named(&s, "Living Room").id);
    act(&mut s, &[kitchen], "remove", json!({}));
    assert!(items(&s).iter().any(|i| i.name == "Archway"), "the living room still has it");
    act(&mut s, &[living], "remove", json!({}));
    assert!(items(&s).iter().all(|i| i.name != "Archway"));
    assert!(items(&s).iter().any(|i| i.name == "Counter"));
}

#[test]
fn a_bad_arrangement_is_refused() {
    let mut s = scene("one_room");
    let room = named(&s, "Room").id;
    let light = named(&s, "Ceiling Light").id;
    for (args, why) in [
        (json!({"ids": [], "action": "move"}), "at least one"),
        (json!({"ids": ["nope"], "action": "remove"}), "no"),
        (json!({"ids": [room], "action": "move"}), "needs by"),
        (json!({"ids": [room], "action": "fly"}), "action"),
        (json!({"ids": [room, light], "action": "resize", "size": [1, 1, 1]}), "one object"),
        (json!({"ids": [light], "action": "resize", "size": [1, 1, 1]}), "radius"),
        (json!({"ids": [room], "action": "resize"}), "size, or edges"),
        (json!({"ids": [room], "action": "move", "by": [5000, 0, 0]}), "position"),
    ] {
        let error = arrange(&mut s, &args).unwrap_err();
        assert!(error.contains(why), "{error}");
    }
}

#[test]
fn picking_finds_what_is_seen() {
    let s = scene("two_rooms");
    let name = |v: &Value| items(&s).into_iter().find(|i| i.id == v["id"].as_str().unwrap_or("")).map(|i| i.name).unwrap_or_default();
    let bulb = named(&s, "Kitchen Bulb 1");
    assert_eq!(name(&pick_plan(&s, bulb.plan(), 0.1, None)), "Kitchen Bulb 1");
    let island = named(&s, "Island");
    assert_eq!(name(&pick_plan(&s, island.plan(), 0.05, None)), "Island");
    // Again on the same spot: what's under it, then round again.
    assert_eq!(name(&pick_plan(&s, island.plan(), 0.05, Some(&island.id))), "Kitchen");
    assert_eq!(name(&pick_plan(&s, island.plan(), 0.05, Some(&named(&s, "Kitchen").id))), "Island");
    assert!(pick_plan(&s, [40.0, 40.0], 0.05, None).is_null());

    let aim = |eye: [f64; 3], to: [f64; 3]| {
        let d: [f64; 3] = std::array::from_fn(|i| to[i] - eye[i]);
        let long = d.iter().map(|v| v * v).sum::<f64>().sqrt();
        pick_ray(&s, eye, d.map(|v| v / long), |_| 0.05, |_| None)
    };
    // From outside and above, through the ceiling and near walls that aren't drawn.
    let eye = [-2.0, 7.0, 8.0];
    let top = [island.at[0], island.heights()[1], island.at[2]];
    let hit = aim(eye, top);
    assert_eq!(name(&hit), "Island");
    close(numbers(&hit["point"]), top);
    assert_eq!(name(&aim(eye, [-3.9, 0.0, -0.2])), "Kitchen");
    assert_eq!(name(&aim(eye, bulb.at)), "Kitchen Bulb 1");
    // Across the kitchen at the archway.
    assert_eq!(name(&aim([-3.5, 1.4, 0.4], [0.0, 1.2, 0.5])), "Archway");
    assert!(aim(eye, [-2.0, 20.0, 8.0]).is_null());
}

/// What the window draws and reads out.
#[test]
fn the_plan_says_what_is_there() {
    let s = scene("two_rooms");
    let plan = plan(&s);
    let shown = plan["items"].as_array().unwrap();
    assert_eq!(shown.len(), items(&s).len());
    assert_eq!((&shown[shown.len() - 1]["kind"], shown[0]["kind"].as_str().unwrap()), (&json!("light"), "room"));
    let kitchen = shown.iter().find(|i| i["name"] == "Kitchen").unwrap();
    assert_eq!(kitchen["text"], "13' 9.5\" × 14' 5\"");
    assert_eq!(kitchen["label"], "Kitchen, room, 13 feet 9.5 inches wide, 14 feet 5 inches deep, 8 feet 2.5 inches high");
    assert!(plan["bounds"][0].as_f64().unwrap() < -4.4);
    let (lines, top) = edges(&s, &[named(&s, "Kitchen").id]);
    assert_eq!(lines.len(), 12);
    close(top.unwrap(), [-2.22, 2.5, 0.0]);
    assert!(edges(&s, &[]).1.is_none());
}
