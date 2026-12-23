#!/usr/bin/env python3
"""Put a show's 2D props in a 3D scene in the app, on a disposable copy of a show (studio/PREVIEW-3D-DESIGN.md, S3).

Usage: check_studio_preview3d_props.py [Vixen.app] [show folder]
Defaults: build/Vixen.app and target/show-copy (APFS-cloned to target/studio-props3d-<id>, never written).
Checks:
- 2D Prop… in the Add list opens the picker; a prop hangs on the room's wall, another beside it, and a whole preview comes at once;
- a drag puts a panel on the next wall, its handle resizes it in proportion, keys and Undo work, VoiceOver hears what it is;
- a playing sequence lights the props and the room, and stopping it turns them off;
- a prop made wider in 2D is wider in 3D at once, one step to undo; one that's gone from its 2D preview says so;
- a restart shows the same, and Vixen's own configuration files are byte for byte what they were.
Look at the PNGs too.
"""
import json
from pathlib import Path
import re
import subprocess
import sys
import uuid

from check_studio_preview3d_builder import CONFIG, OPEN, ROOT, access, add, hook, items, key, look, near, run, wait

SEQUENCE = "Sequence/Christmas Can-Can.tim"
PICTURES = 13


def prop(title):
    return [hook("add", "prop"), wait(0.5), hook("prop", title), wait(0.6)]


def command(name, arguments):
    return [hook("command", name, json.dumps(arguments)), wait(0.8)]


STEPS = [
    {"action": "click", "label": "Empty"}, wait(1),
    {"action": "hook", "name": "studio.layout", "path": ["size", "1280", "900", "3D Preview: 3D Scene"]}, wait(0.6),
    *add("room"),
    hook("add", "prop"), wait(1), hook("picker", "picker"), hook("prop", "Star"), wait(0.6),
    hook("shows"), *look("star"), {"action": "dump", "name": "star"},
    *prop("Star"), hook("items"),
    # Off the back wall, onto the left one.
    hook("press", "Star"), hook("drag", "Star", "-1.85", "2.2"), *look("left-wall"),
    hook("handle", "right", "0", "-0.4"), hook("items"), hook("undo"), wait(0.6), hook("items"),
    access("focus", "plan3d"), hook("choose"), *key("tab"), *key("tab"), access("report", "plan3d"),
    # The show's colours, and the light they throw.
    *prop("White Bottom"), hook("allon", "off"), wait(0.4), hook("choose"), hook("picture", "dark"),
    {"action": "playSequence", "text": SEQUENCE, "x": 20}, wait(2), {"action": "focus", "window": "3D Preview"},
    # The song is some ten seconds old before it lights these.
    *[step for i in range(PICTURES) for step in (hook("picture", f"playing-{i}"), wait(1.5))], hook("state"),
    {"action": "stopSequence"}, wait(1), hook("picture", "stopped"),
    # Changed in 2D.
    hook("items"), *command("preview_prop_set", {"prop": "Star", "property": "BottomRight", "valueType": "point", "value": {"x": 900, "y": 420}}),
    hook("items"), hook("allon", "on"), wait(0.4), hook("picture", "wider"),
    *command("display_undo", {}), hook("items"),
    # All of it, in the open.
    hook("create", "empty"), wait(1), *prop("whole"), hook("shows"), *look("whole"),
]


def check(app: Path, show: Path, work: Path) -> None:
    subprocess.run(["cp", "-cR", str(show), str(work / "show")], check=True)
    steps = [dict(s, text=str(work / "show" / SEQUENCE)) if s["action"] == "playSequence" else s for s in STEPS]
    answers = run(app, work, "props", OPEN + steps)
    listed = [items(d) for p, d in answers if p == ["items"]]
    light = {p[1]: sum(float(v) for v in d.removeprefix("mean=").split(",")) for p, d in answers if p[0] == "picture"}
    shows = [d for p, d in answers if p == ["shows"]]
    first, two, left, bigger, back, before, wider, undone, whole = listed

    assert re.fullmatch(r"Star=Star:\d+", shows[0]) and first["Star"][3], (shows, first)
    room = first["Room"]
    assert near(first["Star"], (room[0], room[1] - 1.978)), first
    assert "Star 2" in two and not near(two["Star 2"], two["Star"], 0.3), two
    assert abs(left["Star"][0] - (room[0] - 1.978)) < 0.02, left
    assert bigger["Star"][2] != left["Star"][2] and back["Star"][:3] == left["Star"][:3], (left, bigger, back)
    report = next(d for p, d in answers if p[0] == "report")
    assert "2D prop" in report.split("said=")[1], report
    assert max(light[f"playing-{i}"] for i in range(PICTURES)) > light["dark"] + 0.3 and abs(light["stopped"] - light["dark"]) < 0.1, light
    assert wider["Star"][2] != before["Star"][2] and near(wider["Star"], before["Star"]) and undone == before, (before, wider, undone)
    assert len(whole) == len(shows[1].split(" | ")) > 10 and "gone" not in shows[1], shows[1]
    assert all("error=none" in d and "notice=-" in d for p, d in answers if p == ["state"]), answers

    # A fresh start: the same. Then without the 2D preview's props, each panel says so and the show still opens.
    answers = run(app, work, "again", OPEN + [hook("items"), hook("shows"), hook("picture", "again")])
    assert {n: i[:3] for n, i in items(answers[1][1]).items()} == {n: i[:3] for n, i in whole.items()}, answers
    for name in CONFIG:
        assert (work / "show" / name).read_bytes() == (show / name).read_bytes(), f"{name} changed"
    store = work / "show" / CONFIG[1]
    store.write_text(re.sub(r"(<(?:\w+:)?DisplayItems\b[^>]*>).*?(</(?:\w+:)?DisplayItems>)", r"\1\2", store.read_text(), flags=re.S))
    answers = run(app, work, "gone", OPEN + [hook("shows"), hook("items"), {"action": "snapshot", "name": "gone-window"}])
    assert answers[1][1].count("=gone") == len(whole) and len(items(answers[2][1])) == len(whole), answers
    print("PASS: 2D props hang, move, light the room as the show plays, and follow the 2D preview")
    print({name: round(value, 1) for name, value in light.items()})


if __name__ == "__main__":
    app = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "build/Vixen.app"
    show = Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "target/show-copy"
    work = ROOT / "target" / ("studio-props3d-" + uuid.uuid4().hex[:8])
    work.mkdir(parents=True)
    print(work)
    check(app, show, work)
