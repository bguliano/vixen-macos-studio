#!/usr/bin/env python3
"""Verify the Live Output button in the sequence editor's toolbar (B181).

Usage: check_studio_live_output.py [Vixen.app] [show folder]
Defaults: build/Vixen.app and target/show-copy (APFS-cloned to a disposable folder under target/, never written).
Output hardware and sound stay off. The saved toolbar layout is swapped for the runs and put back afterwards.

- scripts/ui/studio-live-output.json: real clicks on the editor's button and the show window's, with a sequence open, while
  it plays and with two editors open. The state follows each click, the show window's button shows it, the choice is saved
  for the next launch (B122), and in a 1100-point window the button is still out of the overflow menu.
- scripts/ui/studio-live-output-saved-layout.json, twice: a layout customized before the button existed gains it and keeps
  its own changes; a layout the user removed the button from stays without it.
"""
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
import tempfile
import uuid

DOMAIN = "io.github.bguliano.vixen-macos-studio"
KEY = "NSToolbar Configuration studio.sequencer"
BEFORE = "transport NSToolbarFlexibleSpaceItem effects-panel mode snap zoom rows speed audio save editor-panel".split()
NOW = "transport NSToolbarFlexibleSpaceItem effects-panel mode snap live-output zoom rows speed audio save editor-panel".split()
# Snap taken out and Export added.
CUSTOM = "transport NSToolbarFlexibleSpaceItem effects-panel mode zoom rows speed audio save editor-panel export".split()


def saved_layout():
    with tempfile.NamedTemporaryFile(suffix=".plist") as file:
        if subprocess.run(["defaults", "export", DOMAIN, file.name], capture_output=True).returncode:
            return None
        return plistlib.loads(Path(file.name).read_bytes()).get(KEY)


def set_layout(layout) -> None:
    if layout is None:
        subprocess.run(["defaults", "delete", DOMAIN, KEY], capture_output=True)
    else:
        subprocess.run(["defaults", "write", DOMAIN, KEY, plistlib.dumps(layout).decode()], check=True)


def layout(default: list, items: list) -> dict:
    return {"TB Default Item Identifiers": default, "TB Item Identifiers": items, "TB Display Mode": 1,
            "TB Icon Size Mode": 1, "TB Is Shown": 1, "TB Size Mode": 1}


def run(app: Path, show: Path, name: str) -> tuple:
    """Runs a script on a fresh copy of the show; returns its (step, detail) pairs and its output folder."""
    root = Path(__file__).resolve().parents[1]
    script = root / "scripts/ui" / f"{name}.json"
    work = root / "target" / (f"{name}-" + uuid.uuid4().hex[:8])
    out = work / "out"
    out.mkdir(parents=True)
    subprocess.run(["cp", "-cR", str(show), str(work / "show")], check=True)
    env = dict(os.environ, VIXEN_MUTE="1", VIXEN_DATA=str(work / "show"), VIXEN_STUDIO_CHAT=str(work / "chat"),
               VIXEN_UI_TEST=str(script), VIXEN_UI_TEST_OUT=str(out))
    with (work / "app.log").open("w") as log:
        process = subprocess.Popen([str(app / "Contents/MacOS/Vixen")], env=env, stdout=log, stderr=log)
        try:
            process.wait(timeout=300)
        finally:
            if process.poll() is None:
                process.kill()
    steps = json.loads(script.read_text())["steps"][:-1]  # `quit` leaves no result
    results = json.loads((out / "result.json").read_text())
    failed = [r for r in results if not r.get("ok")]
    assert not failed and len(steps) == len(results), (failed, len(steps), len(results))
    return [(s, r.get("detail") or "") for s, r in zip(steps, results)], out


def items(detail: str, title: str = "Christmas Can-Can") -> list:
    return re.search(re.escape(title) + r" \[[^\]]*\]: (\S+)", detail).group(1).split(",")


def check_toggle(steps: list, out: Path) -> None:
    on, clicks, playing = None, 0, None
    width = 0
    for step, detail in steps:
        path = step.get("path") or []
        if step.get("name") == "sequencer.resize":
            width = int(path[0])
        elif step["action"] == "studioLiveOutput":
            on = step["name"] == "on"
        elif step["action"] == "click":
            # The show window's button is found by the state it shows.
            assert step["label"] == f"Live Output {'On' if on else 'Off'}", (step, on)
            on, clicks = not on, clicks + 1
        elif step.get("name") == "sequencer.liveOutput":
            if path[:1] == ["press"]:
                on, clicks = not on, clicks + 1
            elif path:
                on = path == ["on"]
            assert detail.startswith(f"on={str(on).lower()} enabled=true"), (step, on, detail)
            title = "Carey Grinch" if "Carey Grinch [" in detail else "Christmas Can-Can"
            if width >= 1100:
                assert "live-output" in items(detail, title), (width, detail)
            if width >= 1500:
                assert "overflow" not in detail, detail
    assert clicks == 5, clicks
    assert json.loads((out / "Studio Live Output.json").read_text()) == {"liveOutput": on}, "the choice wasn't saved"


def main() -> None:
    root = Path(__file__).resolve().parents[1]
    app = Path(sys.argv[1]) if len(sys.argv) > 1 else root / "build/Vixen.app"
    show = Path(sys.argv[2]) if len(sys.argv) > 2 else root / "target/show-copy"
    users = saved_layout()
    try:
        set_layout(None)
        check_toggle(*run(app, show, "studio-live-output"))

        set_layout(layout(BEFORE, CUSTOM))
        steps, _ = run(app, show, "studio-live-output-saved-layout")
        shown = [i.removesuffix("(overflow)") for i in items(steps[8][1])]
        assert "live-output" in shown and [i for i in shown if i != "live-output"] == CUSTOM, shown

        set_layout(layout(NOW, CUSTOM))
        steps, _ = run(app, show, "studio-live-output-saved-layout")
        shown = [i.removesuffix("(overflow)") for i in items(steps[8][1])]
        assert sorted(shown) == sorted(CUSTOM), shown  # SwiftUI may draw Export before Inspector here
    finally:
        set_layout(users)


if __name__ == "__main__":
    main()
    print("ok")
