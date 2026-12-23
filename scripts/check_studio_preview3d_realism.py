#!/usr/bin/env python3
"""Furnish a 3D scene and aim a spotlight in the app, on a disposable copy of a show (studio/PREVIEW-3D-DESIGN.md, S4).

Usage: check_studio_preview3d_realism.py [Vixen.app] [show folder]
Defaults: build/Vixen.app and target/show-copy (APFS-cloned to target/studio-realism3d-<id>, never written).
Checks:
- furniture from the Add list stands where it would: a couch with its back to the wall, chairs up to the table, a TV on the cabinet;
- a spotlight points down, a click in the picture aims it, its round handle on the plan turns it, each one Undo step;
- aimed at something else the picture changes, and VoiceOver hears which way it points;
- a restart shows the same, and Vixen's own configuration files are byte for byte what they were.
Look at the PNGs too: soft shadows, and the beam on the plan and in the picture.
"""
from pathlib import Path
import subprocess
import sys
import uuid

from check_studio_preview3d_builder import CONFIG, OPEN, ROOT, access, add, hook, items, key, look, near, run, wait

STEPS = [
    {"action": "click", "label": "Empty"}, wait(1),
    {"action": "hook", "name": "studio.layout", "path": ["size", "1280", "900", "3D Preview: 3D Scene"]}, wait(0.6),
    *add("room"), *add("couch"),
    hook("drop", "table", "0.6", "0.9"), wait(0.8), *add("chair"), *add("chair"), hook("items"),
    hook("press", "Room"), *add("cabinet"), *add("tv"), hook("items"),
    hook("drop", "spotlight", "-0.6", "0.2"), wait(0.8), hook("beams"), *look("down"), {"action": "dump", "name": "down"},
    hook("aim", "Couch"), wait(0.4), hook("beams"), hook("state"), *look("couch"),
    hook("handle", "turn", "1.2", "0.8"), wait(0.4), hook("beams"), *look("turned"),
    hook("undo"), wait(0.6), hook("beams"), hook("undo"), wait(0.6), hook("beams"),
    hook("aim", "Couch"), wait(0.4),
    access("focus", "plan3d"), hook("choose"), *key("tab", "shift"), access("report", "plan3d"), hook("state"), hook("beams"), hook("items"),
]


def check(app: Path, show: Path, work: Path) -> None:
    subprocess.run(["cp", "-cR", str(show), str(work / "show")], check=True)
    answers = run(app, work, "realism", OPEN + STEPS)
    listed = [items(d) for p, d in answers if p == ["items"]]
    beams = [d for p, d in answers if p == ["beams"]]
    light = {p[1]: sum(float(v) for v in d.removeprefix("mean=").split(",")) for p, d in answers if p[0] == "picture"}
    states = [d for p, d in answers if p == ["state"]]
    dining, tv = listed[0], listed[1]

    room = dining["Room"]
    assert near(dining["Couch"], (room[0], room[1] - 2 + 0.475), 0.03), dining
    table = dining["Table"]
    for chair in ["Chair", "Chair 2"]:
        assert near(dining[chair], table, 0.85) and not near(dining[chair], table, 0.4), dining
    assert not near(dining["Chair"], dining["Chair 2"], 0.4), dining
    assert near(tv["TV"], tv["Cabinet"]) and not near(tv["Cabinet"], tv["Couch"], 1), tv

    down, aimed, turned, back, first, last = beams
    assert down == first == "Spotlight=45,0,-90", beams
    width, turn, tilt = map(int, aimed.split("=")[1].split(","))
    assert width == 45 and abs(turn) > 90 and -80 < tilt < -10, beams
    assert turned != aimed and turned.split(",")[2] == aimed.split(",")[2] and back == aimed == last, beams
    assert "undo=Aim 3D Light" in states[0] and all("error=none" in s and "notice=-" in s for s in states), states
    assert light["down"] != light["couch"] != light["turned"], light
    report = next(d for p, d in answers if p[0] == "report")
    assert "degree beam pointing" in report.split("said=")[1], report

    answers = run(app, work, "again", OPEN + [hook("items"), hook("beams"), hook("picture", "again")])
    assert {n: i[:3] for n, i in items(answers[1][1]).items()} == {n: i[:3] for n, i in listed[-1].items()} and answers[2][1] == last, answers
    for name in CONFIG:
        assert (work / "show" / name).read_bytes() == (show / name).read_bytes(), f"{name} changed"
    print("PASS: furniture stands where it would, and a spotlight is aimed by a click and turned by its handle")
    print({name: round(value, 1) for name, value in light.items()}, beams)


if __name__ == "__main__":
    app = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "build/Vixen.app"
    show = Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "target/show-copy"
    work = ROOT / "target" / ("studio-realism3d-" + uuid.uuid4().hex[:8])
    work.mkdir(parents=True)
    print(work)
    check(app, show, work)
