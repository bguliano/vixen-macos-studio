#!/usr/bin/env python3
"""Build two 3D scenes by hand in the app, indoors and outdoors, on a disposable copy of a show (studio/PREVIEW-3D-DESIGN.md, S2).

Usage: check_studio_preview3d_builder.py [Vixen.app] [show folder]
Defaults: build/Vixen.app and target/show-copy (APFS-cloned to target/studio-builder3d-<id>, never written).
Everything but the empty scene goes through the window: the Add list's buttons, real clicks, drags and keys on the plan and the
picture. Checks:
- from Empty: two rooms wall to wall, an archway through both walls, four bulbs under the kitchen's ceiling, a lamp on a table
  in the other room; the light shines in the picture;
- a drag moves a thing and shows in the picture as it goes, a room takes along what's in it, a handle resizes and lines up,
  the round one turns, a door keeps to its wall, the knob in the picture raises, and each is one Undo step;
- keys choose, move, copy and delete; VoiceOver hears what's chosen;
- from Empty again: ground, house, trees and a row of lights along the roof, with no room in it;
- closing the window, quitting and starting again shows the same scenes;
- Vixen's own configuration files are byte for byte what they were.
Look at the PNGs too: <name>.png is the picture, <name>-window.png the window round it, whose snapshot can't draw the picture.
"""
import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys
import uuid

ROOT = Path(__file__).resolve().parents[1]
# SwiftUI toolbar buttons act on the harness's press but report that they didn't. Any other failed click is a real one.
REFUSED = "element would not accept a press"
CONFIG = ["SystemData/SystemConfig.xml", "SystemData/ModuleStore.xml"]


def hook(*path):
    return {"action": "hook", "name": "studio.preview3d", "path": list(path)}


def access(*path):
    return {"action": "hook", "name": "studio.access", "path": list(path)}


def wait(seconds):
    return {"action": "wait", "seconds": seconds}


def add(piece):
    return [hook("add", piece), wait(0.5)]


def key(name, *modifiers):
    return [{"action": "key", "key": name, "modifiers": list(modifiers)}, wait(0.4)]


def look(name):
    """What's in the scene, the window and the picture."""
    return [hook("items"), hook("picture", name), {"action": "snapshot", "name": f"{name}-window"}]


OPEN = [
    {"action": "window", "id": "administration"}, wait(3),
    {"action": "studioSection", "name": "previews"}, wait(1.5),
    {"action": "click", "label": "3D Preview"}, wait(1.5),
    {"action": "focus", "window": "3D Preview"},
    hook("onscreen"),
]

INDOORS = [
    hook("create", "empty"), wait(1),
    {"action": "hook", "name": "studio.layout", "path": ["size", "1280", "860", "3D Preview: 3D Scene"]}, wait(0.6),
    hook("state"), *look("nothing"),
    *add("room"), *add("room"), *add("archway"),
    *look("rooms"),
    hook("press", "Room"), *add("ceiling_bulb"), *add("ceiling_bulb"), *add("ceiling_bulb"), *add("ceiling_bulb"),
    hook("press", "Room 2"), *add("box"), *add("lamp"),
    *look("furnished"),
    # The lamp and its stand are one thing to move.
    hook("press", "Lamp"), hook("items"),
    # A room takes along what's in it, and Undo brings it all back.
    hook("press", "Room 2"), hook("drag", "Room 2", "0", "0.9"), hook("items"), hook("undo"), wait(0.6), hook("items"),
    # Wider by its right side, taller by nothing: the left side holds.
    hook("choose", "Room 2"), hook("handle", "right", "1.0", "0"), hook("items"),
    hook("choose", "Box"), hook("handle", "turn", "0.7", "0.4"), hook("items"),
    # The door is pulled off the wall, and slides along it.
    hook("press", "Archway"), hook("drag", "Archway", "0.5", "0.8"), hook("items"), hook("undo"), wait(0.6),
    # In the picture: choose the table, move it, then raise and undo.
    hook("choose"), hook("press3d", "Box"), hook("items"), hook("drag3d", "Box", "40", "10"), hook("items"),
    hook("raise", "40"), {"action": "wait", "seconds": 0.3}, hook("state"), hook("undo"), wait(0.6),
    # Keys.
    access("focus", "plan3d"), hook("choose"), *key("tab"), access("report", "plan3d"),
    hook("choose", "Box"), *key("right"), hook("items"), *key("d", "cmd"), hook("items"), *key("delete"), hook("items"),
    hook("link", "Ceiling Bulb", "White Bottom"), hook("link", "Lamp", "Star"), wait(0.6),
    hook("press", "Room"),
    *look("indoors"), {"action": "dump", "name": "indoors"},
]

OUTDOORS = [
    hook("create", "empty"), wait(1),
    *add("ground"), *add("house"), hook("state"), *add("tree"), *add("tree"),
    hook("drag", "Tree", "-4", "1.5"), hook("drag", "Tree 2", "4.5", "2.5"),
    hook("choose", "Roof"), *add("light_row"), hook("items"),
    hook("drop", "bulb", "2", "7"), wait(0.8),
    *look("outdoors"),
]

AGAIN = [
    {"action": "focus", "window": "3D Preview"}, {"action": "closeWindow"}, wait(1),
    {"action": "focus", "window": "Vixen Studio"}, {"action": "click", "label": "3D Preview"}, wait(2),
    {"action": "focus", "window": "3D Preview"}, hook("onscreen"), hook("state"), hook("items"),
]


def run(app: Path, work: Path, name: str, steps: list) -> list:
    """The hooks' answers, in order, as (path, answer)."""
    out = work / name
    out.mkdir(parents=True)
    script = work / f"{name}.json"
    script.write_text(json.dumps({"steps": steps + [{"action": "quit"}]}))
    env = dict(os.environ, VIXEN_MUTE="1", VIXEN_DATA=str(work / "show"), VIXEN_UI_TEST=str(script), VIXEN_UI_TEST_OUT=str(out), VIXEN_PREVIEW_READ_PIXELS="1")
    with (work / f"{name}.log").open("w") as log:
        process = subprocess.Popen([str(app / "Contents/MacOS/Vixen")], env=env, stdout=log, stderr=log)
        try:
            process.wait(timeout=400)
        finally:
            if process.poll() is None:
                process.kill()
    results = json.loads((out / "result.json").read_text())
    failed = [r for r in results if not r["ok"] and r.get("detail") != REFUSED]
    assert not failed, failed
    assert len(results) == len(steps), (len(results), len(steps))
    answers = []
    for step, result in zip(steps, results):
        detail = result.get("detail") or ""
        assert not detail.startswith("FAIL"), (step, detail)
        if step["action"] == "hook":
            answers.append((step["path"], detail))
    return answers


def items(text: str) -> dict:
    """`Name@x,z[size]*` of each, as {name: (x, z, size, chosen)}."""
    found = re.findall(r"(?:^| \| )(.+?)@(-?[\d.]+),(-?[\d.]+)\[(.*?)\](\*?)(?= \| |$)", text)
    return {n: (float(x), float(z), size, star == "*") for n, x, z, size, star in found}


def near(a: tuple, b: tuple, slack=0.02) -> bool:
    return math.hypot(a[0] - b[0], a[1] - b[1]) <= slack


def check(app: Path, show: Path, work: Path) -> None:
    subprocess.run(["cp", "-cR", str(show), str(work / "show")], check=True)
    answers = run(app, work, "build", OPEN + INDOORS + OUTDOORS + AGAIN)
    listed = [items(d) for p, d in answers if p == ["items"]]
    states = [d for p, d in answers if p == ["state"]]
    light = {p[1]: sum(float(v) for v in d.removeprefix("mean=").split(",")) for p, d in answers if p[0] == "picture"}
    (nothing, rooms, furnished, lamp, moved, back, wider, turned, door, chosen3d, moved3d, nudged, copied, deleted, indoors, row, outdoors, reopened) = listed

    assert nothing == {}, nothing
    assert set(rooms) == {"Room", "Room 2", "Archway"} and rooms["Archway"][3], rooms
    assert near(rooms["Room 2"], (rooms["Room"][0] + 4.24, rooms["Room"][1])), rooms
    assert abs(rooms["Archway"][0] - 2.12) < 0.13, rooms
    bulbs = [furnished[n] for n in ["Ceiling Bulb"] + [f"Ceiling Bulb {i}" for i in (2, 3, 4)]]
    assert all(b[0] < 2 for b in bulbs) and len({b[:2] for b in bulbs}) == 4, furnished
    assert near(furnished["Lamp"], furnished["Box"]) and light["furnished"] != light["rooms"], (furnished, light)
    assert lamp["Lamp"][3] and lamp["Lamp Stand"][3] and not lamp["Box"][3], lamp

    for name in ["Room 2", "Box", "Lamp", "Lamp Stand"]:
        assert near((moved[name][0], moved[name][1]), (furnished[name][0], furnished[name][1] + 0.9), 0.08), (name, furnished[name], moved[name])
    assert near(moved["Ceiling Bulb"], furnished["Ceiling Bulb"]) and all(near(back[n], furnished[n]) for n in furnished), (moved, back)
    assert 0.42 < wider["Room 2"][0] - back["Room 2"][0] < 0.58 and near(wider["Box"], back["Box"]), (back, wider)
    assert near(turned["Box"], wider["Box"]), turned
    assert abs(door["Archway"][0] - turned["Archway"][0]) < 0.13 and door["Archway"][1] - turned["Archway"][1] > 0.5, (turned, door)
    assert [n for n, i in chosen3d.items() if i[3]] == ["Box"] and not near(moved3d["Box"], chosen3d["Box"], 0.05), (chosen3d, moved3d)
    assert "undo=Move 3D Item" in states[1], states
    assert abs(nudged["Box"][0] - moved3d["Box"][0]) > 0.05 and "Box 2" in copied and copied["Box 2"][3] and "Box 2" not in deleted, (nudged, copied)
    report = next(d for p, d in answers if p[0] == "report")
    assert "focused=1" in report and "Room, " in report.split("said=")[1], report

    assert "scene=3D Scene 2" in states[2] and all("error=none" in s and "notice=-" in s for s in states), states
    assert not any(n.startswith("Room") for n in outdoors) and {"Ground", "House", "Roof", "Front Door", "Tree", "Tree 2", "Bulb", "String Light 10"} <= set(outdoors), outdoors
    assert row["String Light 1"][1] > row["Roof"][1] + 3 and row["String Light 1"][3], row
    assert light["outdoors"] > 1, light
    assert {n: i[:3] for n, i in reopened.items()} == {n: i[:3] for n, i in outdoors.items()}, (outdoors, reopened)

    # A fresh start of the app has the same two scenes.
    file = work / "show/Studio 3D Scenes.json"
    saved = file.read_bytes()
    answers = run(app, work, "again", OPEN + [hook("state"), hook("items"), hook("picture", "again"), {"action": "dump", "name": "again"}])
    fresh = next(items(d) for p, d in answers if p == ["items"])
    assert {n: i[:3] for n, i in fresh.items()} == {n: i[:3] for n, i in outdoors.items()}, fresh
    assert file.read_bytes() == saved
    scenes = json.loads(saved)["scenes"]
    assert [s["name"] for s in scenes] == ["3D Scene", "3D Scene 2"], scenes
    assert sum("elementId" in l for l in scenes[0]["lights"]) == 2 and scenes[1]["sky"] == "night", scenes
    for name in CONFIG:
        assert (work / "show" / name).read_bytes() == (show / name).read_bytes(), f"{name} changed"
    print("PASS: an indoor and an outdoor scene built by hand, saved, and there again after closing and restarting")
    print({name: round(value, 1) for name, value in light.items()})


if __name__ == "__main__":
    app = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "build/Vixen.app"
    show = Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "target/show-copy"
    work = ROOT / "target" / ("studio-builder3d-" + uuid.uuid4().hex[:8])
    work.mkdir(parents=True)
    print(work)
    check(app, show, work)
