#!/usr/bin/env python3
"""A plugin controller moving to a newer version of its plugin (#72), on a copy of target/show-copy with every other
controller deleted and a throwaway plugin folder.

Usage: check_studio_plugin_update_ui.py [Vixen.app]   (default build/Vixen.app; needs target/debug/studio-plugin-fixture,
built by `cargo build -p studio-plugins --bin studio-plugin-fixture`)
Harness scripts: scripts/ui/studio-plugin-update-*.json. Harness snapshots and Studio Capture shots land in
target/ui-plugin-update/out; look at them.

The show's controller is set up with 0.2.0, so the show needs ^0.2.0; then the plugin becomes 0.3.0. 00-needs-update:
the banner says a newer version is installed and the controller's inspector offers Update to 0.3.0 (look at it: the
inspector's buttons aren't in the accessibility tree). 01-updated: after the button (`studio.pluginForm update`, the
same code), the controller is on 0.3.0 with no problem, and the saved show needs ^0.3.0.
The run never touches ~/Library/Application Support/Vixen Studio/Plugins (VIXEN_STUDIO_PLUGINS points elsewhere).
"""
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORK = ROOT / "target/ui-plugin-update"
FIXTURE = ROOT / "target/debug/studio-plugin-fixture"
CAPTURE = Path.home() / "Applications/Studio Capture.app/Contents/MacOS/studio-capture"
TYPE_ID = "0a6c1f2e-3b4d-4c5e-8f90-123456789abc"


def agent(app: Path, requests):
    """One headless MCP connection on the show copy (the app isn't running): each (tool, arguments)."""
    lines = [{"jsonrpc": "2.0", "id": 0, "method": "initialize",
              "params": {"protocolVersion": "2024-11-05", "clientInfo": {"name": "update-check"}, "capabilities": {}}}]
    lines += [{"jsonrpc": "2.0", "id": i + 1, "method": "tools/call", "params": {"name": n, "arguments": a}} for i, (n, a) in enumerate(requests)]
    reply = subprocess.run([str(app / "Contents/Helpers/vixen-studio-mcp"), "--profile", str(WORK / "show")],
                           input="".join(json.dumps(r) + "\n" for r in lines), text=True, capture_output=True,
                           env=dict(os.environ, VIXEN_MUTE="1", VIXEN_STUDIO_PLUGINS=str(WORK / "Plugins")), timeout=60)
    assert reply.returncode == 0, reply.stderr
    answers = []
    for response in [json.loads(line) for line in reply.stdout.splitlines()][1:]:
        assert response.get("result", {}).get("isError") is False, response
        answers.append(json.loads(response["result"]["content"][0]["text"]))
    return answers


def prepare(app: Path) -> None:
    """The show copy and the fixture plugin's folder (version 0.2.0)."""
    shutil.rmtree(WORK, ignore_errors=True)
    for folder in ("out", "Plugins", "dev/lamp"):
        (WORK / folder).mkdir(parents=True)
    shutil.copytree(ROOT / "target/show-copy", WORK / "show", symlinks=True)
    media = WORK / "show/Media"
    if media.is_symlink() and not media.exists():  # the link back to the original show leads nowhere: nothing to read
        media.unlink()
        media.mkdir()
    schema = {"type": "object", "additionalProperties": False,
              "properties": {"host": {"type": "string", "format": "ipv4", "title": "Address", "default": "10.0.0.30", "x-order": 1},
                             "bad": {"type": "boolean", "title": "Refuse This", "x-order": 2}}}
    lamp = {"id": "com.example.lamp", "name": "Lamp Output", "version": "0.2.0", "apiVersion": "^1.0",
            "entry": {"command": str(FIXTURE), "args": []}, "permissions": {"network": ["udp:lan"]},
            "contributes": {"controllers": [{"typeId": TYPE_ID, "name": "Lamp", "configSchema": schema, "defaultOutputs": 3}]}}
    (WORK / "dev/lamp/vixen-plugin.json").write_text(json.dumps(lamp, indent=1))
    # Only the fixture's controller: nothing else in the list.
    [listed] = agent(app, [("controller_list", {})])
    controllers = listed["items"]
    agent(app, [("controller_delete", {"id": c["id"], "confirm": True}) for c in controllers] + [
        ("profile_save", {"confirm": True})])


def script(name: str) -> Path:
    path = WORK / f"{name}.json"
    path.write_text((ROOT / f"scripts/ui/studio-plugin-update-{name}.json").read_text().replace("@WORK@", str(WORK)))
    return path


def run(app: Path, name: str, shots) -> None:
    out = WORK / "out"
    env = dict(os.environ, VIXEN_STUDIO_PLUGINS=str(WORK / "Plugins"), VIXEN_UI_TEST=str(script(name)), VIXEN_UI_TEST_OUT=str(out),
               VIXEN_DATA=str(WORK / "show"), VIXEN_UI_TEST_ONSCREEN="1", VIXEN_MUTE="1")
    (out / "result.json").unlink(missing_ok=True)
    process = subprocess.Popen([str(app / "Contents/MacOS/Vixen")], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    shots = list(shots)
    deadline = time.monotonic() + 300
    try:
        while process.poll() is None and time.monotonic() < deadline:
            if shots and (out / f"{shots[0]}.png").is_file():
                time.sleep(1)
                if CAPTURE.is_file():
                    subprocess.run([str(CAPTURE), "--owner", "Vixen", "--title", "Vixen Studio", "--out", str(out / f"capture-{shots[0]}.png")],
                                   timeout=20, check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                shots.pop(0)
            time.sleep(0.2)
        if process.poll() is None:
            raise AssertionError(f"the {name} run didn't finish")
    finally:
        if process.poll() is None:
            process.kill()
    steps = json.loads((out / "result.json").read_text())
    failed = [s for s in steps if not s.get("ok")]
    assert not failed, failed
    (out / f"result-{name}.json").write_text(json.dumps(steps, indent=1))


def states(name: str):
    steps = json.loads((WORK / "out" / f"result-{name}.json").read_text())
    return [s.get("detail", "") for s in steps if s["action"] == "studioControllersState"]


if __name__ == "__main__":
    app = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "build/Vixen.app"
    assert FIXTURE.is_file(), "build the fixture first: cargo build -p studio-plugins --bin studio-plugin-fixture"
    prepare(app)
    # 1. Link the plugin (0.2.0) and add its controller; the save makes the show need ^0.2.0.
    run(app, "add", [])
    [needs] = agent(app, [("plugin_required", {})])
    assert [(p["versionRange"], p["satisfied"]) for p in needs["plugins"]] == [("^0.2.0", True)], needs
    # 2. The plugin becomes 0.3.0: the banner and the inspector say so, and Update to 0.3.0 moves the controller.
    manifest = WORK / "dev/lamp/vixen-plugin.json"
    manifest.write_text(manifest.read_text().replace('"version": "0.2.0"', '"version": "0.3.0"'))
    [needs] = agent(app, [("plugin_required", {})])
    assert needs["plugins"][0]["newerInstalled"] is True, needs
    run(app, "upgrade", ["00-needs-update", "01-updated"])
    before, after = states("upgrade")
    print(before, after, sep="\n")
    steps = json.loads((WORK / "out" / "result-upgrade.json").read_text())
    [updated] = [s.get("detail", "") for s in steps if s.get("detail", "").startswith("version=")] or [""]
    print(updated)
    assert updated.startswith("version=0.3.0 updateTo= problem="), updated
    [needs] = agent(app, [("plugin_required", {})])
    assert [(p["versionRange"], p["satisfied"]) for p in needs["plugins"]] == [("^0.3.0", True)], needs
    leftover = subprocess.run(["pgrep", "-f", str(FIXTURE)], capture_output=True, text=True).stdout.strip()
    assert not leftover, f"plugin processes left running: {leftover}"
    print("plugin update UI checks passed; screenshots in", WORK / "out")
