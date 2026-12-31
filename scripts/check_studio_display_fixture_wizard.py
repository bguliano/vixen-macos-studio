#!/usr/bin/env python3
"""Verify that the Intelligent Fixture wizard works from the show window's Display section.

Usage: check_studio_display_fixture_wizard.py <UI output directory>
Harness script: scripts/ui/studio-display-fixture-wizard.json, run on a copy of target/show-copy.

The Add menu's Intelligent Fixture must open the wizard. Cancel, the close box and leaving the section must each ask, and
Keep Editing must keep the answers; Undo must wait. Confirming must close the window and leave Add working, and Finish
must add the fixture as one step that Undo takes back. Command-W isn't pressed: a test window is never key, so its menu
item is disabled there. It sends the close box's own `performClose:`.
"""
import json
import re
import sys
from pathlib import Path

WIZARD = "Intelligent Fixture Wizard"


def check(out: Path) -> None:
    steps = json.loads((out / "result.json").read_text())
    failed = [s for s in steps if not s.get("ok")]
    assert not failed, failed

    def details(action: str) -> list[str]:
        return [s.get("detail") or "" for s in steps if s["action"] == action]

    # Opened, cancelled, opened, closed, opened, finished.
    shown = [any(WIZARD in w and "(hidden)" not in w for w in text.split(" | ")) for text in details("windows")]
    assert shown == [True, False, True, False, True, False], details("windows")

    states = [json.loads(d) for d in details("hook") if d.startswith("{")]
    asked = [s for s in states if s["confirmCancel"]]
    assert len(asked) == 5, f"asked {len(asked)} times, wanted 5"
    # After the name and manufacturer are typed, three questions and Undo leave them alone.
    kept = states[1:9]
    assert all((s["name"], s["manufacturer"]) == ("Pane Wizard", "Studio") for s in kept), kept
    assert states[-1]["page"] == "summary" and states[-1]["canFinish"], states[-1]
    assert details("studioSectionNow") == ["display", "previews"], details("studioSectionNow")

    elements = [int(re.search(r"elements=(\d+)", d).group(1)) for d in details("displayTreesState")]
    before, cancelled_rows, added_rows, undone_rows = elements
    assert before == cancelled_rows == undone_rows < added_rows, elements

    waiting, cancelled, added, undone = details("displayPaneState")
    assert "notice=Finish or cancel" in waiting, waiting
    assert "undo=- " in cancelled and "notice=- " in cancelled, cancelled
    assert "undo=- " not in added and "redo=- " in added, added
    assert "undo=- " in undone and "redo=- " not in undone, undone
    print("PASS: the wizard opens from the Display section, asks before it closes, and Finish adds one undoable step")


if __name__ == "__main__":
    check(Path(sys.argv[1]))
