#!/usr/bin/env python3
"""Verify the 3D Preview window (studio/PREVIEW-3D-DESIGN.md) in the app, on a disposable copy of a show.

Usage: check_studio_preview3d.py [Vixen.app] [show folder]
Defaults: build/Vixen.app and target/show-copy (APFS-cloned to target/studio-preview3d-<id>, never written).
Runs scripts/ui/studio-preview3d.json and checks:
- the Previews section's 3D Preview button opens the window, which offers starter scenes when there are none;
- the two-room starter's four kitchen bulbs and lamp link to elements, and a playing sequence lights the scene, changes it,
  and leaves it dark again when it stops;
- room light 0 is darker, and Edit > Undo and Redo walk it;
- Tab steps through the lights with their links in words; keys, a drag and the wheel move the camera;
- a view can be saved, the outdoor starter draws, and closing and reopening the window shows the scene last looked at;
- Vixen's own configuration files are byte for byte what they were, and the scenes are in their own file.
Look at the PNGs too. The window comes on screen while it runs, since a hidden one doesn't draw.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import uuid

ROOT = Path(__file__).resolve().parents[1]
CONFIG = ["SystemData/SystemConfig.xml", "SystemData/ModuleStore.xml"]
# Pictures taken 1.5 s apart while the song plays. What the bulbs and the lamp follow is dark for much of it, so one moment proves nothing.
MOMENTS = {"playing": 13, "living-room": 13}


def spread(steps: list) -> list:
    """The steps, with each picture in MOMENTS taken that many times, as <name>-0, <name>-1 and so on."""
    spread = []
    for step in steps:
        path = step.get("path") or []
        if path[:1] == ["picture"] and path[1] in MOMENTS:
            for i in range(MOMENTS[path[1]]):
                spread += [dict(step, path=["picture", f"{path[1]}-{i}"]), {"action": "wait", "seconds": 1.5}]
        else:
            spread.append(step)
    return spread


def run(app: Path, show: Path) -> Path:
    work = ROOT / "target" / ("studio-preview3d-" + uuid.uuid4().hex[:8])
    out, profile = work / "out", work / "show"
    out.mkdir(parents=True)
    subprocess.run(["cp", "-cR", str(show), str(profile)], check=True)
    script = work / "script.json"
    steps = json.loads((ROOT / "scripts/ui/studio-preview3d.json").read_text().replace("@PROFILE@", str(profile)))["steps"]
    script.write_text(json.dumps({"steps": spread(steps)}))
    env = dict(os.environ, VIXEN_MUTE="1", VIXEN_DATA=str(profile), VIXEN_UI_TEST=str(script), VIXEN_UI_TEST_OUT=str(out),
               VIXEN_PREVIEW_READ_PIXELS="1")
    with (work / "app.log").open("w") as log:
        process = subprocess.Popen([str(app / "Contents/MacOS/Vixen")], env=env, stdout=log, stderr=log)
        try:
            process.wait(timeout=300)
        finally:
            if process.poll() is None:
                process.kill()
    return work


def check(work: Path, show: Path) -> None:
    out = work / "out"
    results = json.loads((out / "result.json").read_text())
    script = json.loads((work / "script.json").read_text())["steps"]
    # `quit` exits before it's recorded. SwiftUI toolbar buttons act on the harness's press but report that they didn't.
    failed = [r for r in results if not r["ok"] and r["action"] != "click"]
    assert not failed, failed
    assert len(results) == len(script) - 1, (len(results), len(script))
    states, light, reports, windows = [], {}, [], []
    for spec, result in zip(script, results):
        path, detail = spec.get("path") or [], result.get("detail") or ""
        assert not detail.startswith("FAIL"), (spec, detail)
        if spec["action"] == "windows":
            windows.append(detail)
        elif path[:1] == ["state"]:
            states.append(detail)
        elif path[:1] == ["picture"]:
            light[path[1]] = [float(v) for v in detail.removeprefix("mean=").split(",")]
        elif path[:1] == ["report"]:
            reports.append(detail)

    first, made, linked, playing, saved, house, reopened = states
    assert "scenes= " in first and "3D Preview" in windows[0], (first, windows[0])
    assert "scene=Two Rooms lights=5 linked=0" in made and "undo=Add 3D Scene" in made, made
    assert "linked=5" in linked and "undo=Link 3D Light" in linked, linked
    assert all("error=none" in s and "notice=-" in s for s in states), states
    total = {name: sum(mean) for name, mean in light.items()}
    playing, living = ([f"{name}-{i}" for i in range(count)] for name, count in MOMENTS.items())
    assert max(total[p] for p in playing) > total["dark"] + 3, total
    assert len({tuple(light[p]) for p in playing}) > 1, light
    assert max(total[p] for p in living) > total["stopped"] + 0.5, total
    assert abs(total["stopped"] - total["living-room-dark"]) < 0.1, total
    assert total["ambient-0"] < total["ambient-undone"] - 3, total
    assert light["ambient-redone"] == light["ambient-0"], light
    assert " linked to " in reports[0] and reports[0] != reports[1], reports
    for before, after in [("before-turn", "turned"), ("turned", "whole"), ("whole", "dragged"), ("dragged", "zoomed")]:
        assert light[before] != light[after], (before, after, light)
    assert "My corner" in saved and "undo=Save 3D View" in saved, saved
    assert "scene=House and Yard lights=17" in house and total["house-scene"] > 1, house
    assert "(hidden)" in windows[1].split("3D Preview")[-1] or "3D Preview" not in windows[1], windows[1]
    assert "scene=House and Yard" in reopened and total["reopened"] > 1, reopened

    for file in CONFIG:
        assert (work / "show" / file).read_bytes() == (show / file).read_bytes(), f"{file} changed"
    scenes = json.loads((work / "show/Studio 3D Scenes.json").read_text())["scenes"]
    assert [s["name"] for s in scenes] == ["Two Rooms", "House and Yard"], scenes
    print("PASS: 3D Preview opens, links, lights up with a playing sequence, undoes, moves, saves views and reopens")
    print({name: round(value, 1) for name, value in total.items()})


if __name__ == "__main__":
    app = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "build/Vixen.app"
    show = Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "target/show-copy"
    work = run(app, show)
    print(work)
    check(work, show)
