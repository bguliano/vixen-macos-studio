#!/usr/bin/env python3
"""Verify that Agent Activity's Cancel stops an agent's running request (B155).

Usage: check_studio_agent_cancel.py [Vixen.app] [show folder]
Defaults: build/Vixen.app and target/show-copy (APFS-cloned to a disposable folder under target/, never written).

Runs scripts/ui/studio-agent-cancel.json on screen and plays the agent itself, through the app's MCP helper: it starts a
preview_video of a whole song, and the script opens Agent Activity and clicks Cancel. Studio Capture photographs the list while
the video is written and after the cancel. Checks that the agent is told the user cancelled, that no video or partial file is left,
that the same connection still answers, and that the request is listed as cancelled.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
import uuid

root = Path(__file__).resolve().parents[1]
app = Path(sys.argv[1]) if len(sys.argv) > 1 else root / "build/Vixen.app"
show = Path(sys.argv[2]) if len(sys.argv) > 2 else root / "target/show-copy"
work = root / "target" / ("studio-agent-cancel-" + uuid.uuid4().hex[:8])
out = work / "out"
profile = work / "show"
out.mkdir(parents=True)
subprocess.run(["cp", "-cR", str(show), str(profile)], check=True)
capture = Path.home() / "Applications/Studio Capture.app/Contents/MacOS/studio-capture"
env = dict(os.environ, VIXEN_MUTE="1", VIXEN_DATA=str(profile), VIXEN_UI_TEST=str(root / "scripts/ui/studio-agent-cancel.json"),
           VIXEN_UI_TEST_OUT=str(out), VIXEN_UI_TEST_ONSCREEN="1")


class Agent:
    """One MCP connection through the app's helper."""

    def __init__(self):
        self.bridge = subprocess.Popen([str(app / "Contents/Helpers/vixen-studio-mcp"), "--profile", str(profile)],
                                       stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env)
        self.next = 0
        self.request("initialize", {"protocolVersion": "2024-11-05", "clientInfo": {"name": "cancel-check"}, "capabilities": {}})

    def request(self, method, params):
        self.next += 1
        self.bridge.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params}) + "\n")
        self.bridge.stdin.flush()
        reply = json.loads(self.bridge.stdout.readline())
        assert reply["id"] == self.next and "result" in reply, reply
        return reply["result"]

    def tool(self, name, arguments):
        """(refused, text)"""
        result = self.request("tools/call", {"name": name, "arguments": arguments})
        return result["isError"], result["content"][0]["text"]


agent = shots = None
with (work / "app.log").open("w") as log:
    process = subprocess.Popen([str(app / "Contents/MacOS/Vixen")], env=env, stdout=log, stderr=log)
    try:
        time.sleep(14)
        agent = Agent()
        refused, text = agent.tool("sequence_open", {"file": "Christmas Can-Can.tim"})
        assert not refused, text
        opened = json.loads(text)
        refused, text = agent.tool("sequence_overview", {"sequenceId": opened["sequenceId"]})
        assert not refused, text
        length = json.loads(text)["lengthMs"]
        refused, text = agent.tool("preview_list", {})
        assert not refused, text
        preview = json.loads(text)["items"][0]["id"]
        shots = subprocess.Popen([sys.executable, "-c", "import time,subprocess\n"
                                  "for wait, name in ((14, 'running.png'), (4, 'cancelled.png')):\n"
                                  "    time.sleep(wait)\n"
                                  f"    subprocess.run([{str(capture)!r}, '--owner', 'Vixen', '--title', 'Vixen Studio', '--out', {str(out)!r} + '/' + name], timeout=20)"])
        started = time.time()
        refused, text = agent.tool("preview_video", {"sequenceId": opened["sequenceId"], "previewId": preview, "startMs": 0,
                                                     "endMs": length, "fps": 60, "file": "cancel.mp4", "confirm": True})
        took = time.time() - started
        assert refused and "Cancelled by the user" in text, (took, text)
        refused, status = agent.tool("sequence_status", {"sequenceId": opened["sequenceId"]})
        assert not refused, status
        left = [p.name for p in (profile / "Export").glob("*cancel.mp4*")] if (profile / "Export").exists() else []
        assert not left, left
        shots.wait(timeout=60)
        process.wait(timeout=60)
    finally:
        if agent and agent.bridge.poll() is None:
            agent.bridge.kill()
        if shots and shots.poll() is None:
            shots.kill()
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()

steps = json.loads((out / "result.json").read_text())
failed = [s for s in steps if not s.get("ok")]
assert not failed, failed
lists = [s["detail"] for s in steps if s["action"] == "studioAgentActivity"]
assert "running: preview_video cancellable |" in lists[1], lists
assert "preview_video cancelled" in lists[2] and "preview_video" not in lists[2].split("|")[0], lists
print(f"Agent Activity cancels a running preview after {took:.1f} s: PASS")
print("Evidence: " + str(out))
shutil.rmtree(profile)
