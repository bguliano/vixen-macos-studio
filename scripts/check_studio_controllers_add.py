#!/usr/bin/env python3
"""Verify that adding a controller in the Controllers section selects only the new one, as Display and official Vixen do.

Usage: check_studio_controllers_add.py <UI output directory>
Harness script: scripts/ui/studio-controllers-add.json, run on a copy of target/show-copy.

With both of the show's controllers selected, six of the same type and size are added in turn. After each, the list's
selection and Display's controller tree must both hold the new controller alone. Same type and size matters: the
inspector's state is then the same before and after, so nothing but the selection itself says it changed. The tree's
selection then moves between those controllers, and the list must follow each time. Last, a seventh is added with two
outputs selected in the tree, which must not stay selected.
"""
import json
import re
import sys
from pathlib import Path


def check(out: Path) -> None:
    steps = json.loads((out / "result.json").read_text())
    failed = [s for s in steps if not s.get("ok")]
    assert not failed, failed
    states = [s["detail"] for s in steps if s["action"] == "studioControllersState"]
    assert len(states) == 12, states
    found = [re.search(r"selected=(.*?) tree=(\S*)", state).groups() for state in states]
    assert set(found[0][0].split(",")) == {"Arduino", "Light Strip Controller"}, states[0]
    expected = [(f"New {n}", f"c{n + 1}") for n in range(1, 7)]
    expected += [("New 1", "c2"), ("New 4", "c5"), ("New 2", "c3"), ("Light Strip Controller", "o1:0,o1:1"), ("New 7", "c8")]
    wrong = [f"wanted {want}, got {got}" for want, got in zip(expected, found[1:], strict=True) if want != got]
    assert not wrong, "; ".join(wrong)
    print("PASS: each controller added is the only one selected, in the list and in Display's tree, and the list follows the tree between identical controllers")


if __name__ == "__main__":
    check(Path(sys.argv[1]))
