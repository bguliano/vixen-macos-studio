#!/usr/bin/env python3
"""Verify that a frozen main thread leaves its stack in the logs (B156).

Usage: check_studio_watchdog.py [Vixen.app] [show folder]
Defaults: build/Vixen.app and target/show-copy (APFS-cloned to a disposable folder under target/, never written).

Runs scripts/ui/studio-watchdog.json: an alert held open for 6 seconds (not a freeze, so nothing is logged), the main thread
blocked for 6 seconds (one stack naming the function that blocks it, then how long it lasted), and a 2-second block (under
the limit, so nothing).
"""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import uuid

root = Path(__file__).resolve().parents[1]
app = Path(sys.argv[1]) if len(sys.argv) > 1 else root / "build/Vixen.app"
show = Path(sys.argv[2]) if len(sys.argv) > 2 else root / "target/show-copy"
work = root / "target" / ("studio-watchdog-" + uuid.uuid4().hex[:8])
out = work / "out"
profile = work / "show"
out.mkdir(parents=True)
subprocess.run(["cp", "-cR", str(show), str(profile)], check=True)
shutil.rmtree(profile / "logs", ignore_errors=True)
env = dict(os.environ, VIXEN_MUTE="1", VIXEN_DATA=str(profile), VIXEN_UI_TEST=str(root / "scripts/ui/studio-watchdog.json"),
           VIXEN_UI_TEST_OUT=str(out))

with (work / "app.log").open("w") as log:
    process = subprocess.Popen([str(app / "Contents/MacOS/Vixen")], env=env, stdout=log, stderr=log)
    try:
        process.wait(timeout=120)
    finally:
        if process.poll() is None:
            process.kill()

result = json.loads((out / "result.json").read_text())
failed = [s for s in result if not s.get("ok")]
assert not failed, failed
logs = {p.name: p.read_text(errors="replace") for p in (profile / "logs").rglob("*") if p.is_file()}
text = max(logs.values(), key=lambda t: t.count("The main thread"))
frozen = text.count("The main thread hasn't responded")
lasted = re.findall(r"It was frozen for about ([\d.]+) seconds", text)
assert frozen == 1 and len(lasted) == 1, f"one report for the one freeze: {frozen} stacks, lengths {lasted}; see {work}"
assert 5 <= float(lasted[0]) <= 7, lasted
stack = text[text.index("The main thread hasn't responded"):text.index("The main thread is responding again")]
assert "studioFreezeForTest" in stack, "the stack names the function that froze it:\n" + stack
print("\n".join(line[:180] for line in stack.splitlines()[:16]))
print(f"passed: one stack, frozen for about {lasted[0]} seconds; the alert and the short block logged nothing")
shutil.rmtree(work)
