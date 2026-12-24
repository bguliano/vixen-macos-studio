#!/usr/bin/env python3
"""Verify what Agent Chat adds around the conversation, in the app with the scripted agent (studio/AGENT-CHAT-DESIGN.md, S2).

Usage: check_studio_agent_chat_context.py [Vixen.app] [show folder]
Defaults and safety as check_studio_agent_chat.py, which this shares its setup with. Checks:
- the open sequence, its selected effects and the 3D scene are offered above the message field, sent with a message, and stay out of
  one once taken out;
- preview_frame's and preview3d_frame's pictures show in the chat, as they were even after another is drawn over them;
- each reply lists what it changed; its Undo takes back exactly that, not an edit the user made since;
- signing in again in the middle goes on with the same chat, its messages and their Undo as they were;
- past chats are listed and open again with their messages, and the chat goes on from there;
- the window at its minimum size, light and dark, has nothing cut off or overlapping.
Look at the PNGs too.
"""
import json
import shutil

from check_studio_agent_chat import CHROME, SONG, click, details_of, discover, focus, hook, launch, layout, shot, wait


def key(name, *modifiers):
    return {"action": "hook", "name": "sequencer.keyEvent", "path": [name, *modifiers]}


def tool(name, /, **arguments):
    return f"call {name} " + json.dumps(arguments)


def send(*lines):
    """Sends the lines and allows each tool call."""
    allow = [step for line in lines if line.startswith("call") for step in (wait(0.8), hook("answer", "allow"))]
    return [hook("send", "\\n".join(lines)), *allow, wait(2.5)]


def script(app, profile, env):
    type_id, target, _, drawn, count = discover(app, profile, env)
    add = tool("effects_batch", sequenceId="$sequenceId", ops=[{"op": "add", "typeId": type_id, "targetId": target, "startMs": 1000, "durationMs": 1500}])
    frame = lambda ms: tool("preview_frame", sequenceId="$sequenceId", previewId=drawn, timeMs=ms, file="chat-frame.png", confirm=True)
    return [
        wait(4), focus("Vixen Studio"), {"action": "studioSection", "name": "sequences"}, wait(1),
        {"action": "studioDropFiles", "text": f"Sequence/{SONG}.tim"}, wait(1.5), focus(SONG), wait(0.5), key("a", "cmd"), wait(0.5), CHROME,
        {"action": "window", "id": "studio-agent-chat"}, wait(3), focus("Agent Chat"), layout("size", "520", "820", "Agent Chat"), wait(0.5),
        hook("start", "custom"), wait(1.5), hook("state"), hook("context"), shot("open-parts"),
        # A click shows exactly what goes. A popover is a window without a title.
        click(f"{count} selected effects"), wait(1), focus(""), shot("part"), focus("Agent Chat"), {"action": "key", "key": "escape", "modifiers": []}, wait(0.5),
        # What's open goes along, and stays out once taken out.
        *send("context"), hook("items", "2"),
        hook("leaveOut", "selection"), hook("context"), *send("context"), hook("items", "2"), shot("left-out"),
        hook("leaveOut", "sequence"), hook("context"), *send("context"), hook("items", "2"), hook("includeAll"), hook("context"),
        # Pictures, the first one kept though the second has its name.
        *send(tool("sequence_open", file=SONG + ".tim"), frame(20000)), hook("items", "1"),
        *send(frame(45000)), hook("items", "1"), shot("frames"),
        # A sequence and a 3D scene changed in one reply, each with its own Undo.
        *send(add, add, tool("preview3d_create", name="Chat Garden", starter="house"), tool("preview3d_frame", sceneId="$sceneId", file="chat-scene.png", width=800, height=500, confirm=True)),
        hook("items", "1"), hook("changes"), CHROME, shot("changed"),
        hook("undo", "3D scenes"), wait(0.7), hook("changes"),
        # The user's own edit is on top: not taken back along the way.
        focus(SONG), key("a", "cmd"), key("delete"), wait(1), CHROME, focus("Agent Chat"), wait(0.7), hook("changes"), hook("undo", SONG), shot("blocked"),
        focus(SONG), key("z", "cmd"), wait(1), CHROME, focus("Agent Chat"), wait(0.7), hook("changes"),
        hook("undo", SONG), wait(0.7), hook("changes"), CHROME, shot("undone"),
        # The 3D scene is offered while its window shows one.
        *send(tool("preview3d_create", name="Porch", starter="house")),
        {"action": "window", "id": "studio-preview-3d"}, wait(2), focus("Agent Chat"), wait(0.7), hook("context"),
        layout("appearance", "dark"), layout("min", "Agent Chat"), wait(0.6), shot("min-dark"), layout("check", "Agent Chat"),
        layout("appearance", "light"), wait(0.6), shot("min-light"), layout("check", "Agent Chat"), layout("restore"),
        # The first "Undo" is in "Undone".
        {"action": "click", "label": "Undo", "index": 1}, wait(1.2), hook("changes"),
        layout("size", "520", "820", "Agent Chat"),
        # Signed out in the middle: the agent loads this chat again.
        hook("send", "signout\\nrecall"), wait(1), click("Glitter Account"), wait(1.5), hook("changes"), hook("items", "2"), shot("signed-in"),
        # Past chats.
        hook("pastChats"), wait(1), hook("past"), focus(""), shot("past"), click("Blue roof"), wait(1.5), focus("Agent Chat"), hook("state"), hook("items"), shot("reopened"),
        *send("and on we go"), hook("items", "1"), {"action": "quit"},
    ]


def main():
    steps, results, work, profile = launch(script, "--past", "studio-agent-chat-context")
    details = details_of(steps, results)
    items, context, changes = (details("studio.chat", name) for name in ("items", "context", "changes"))
    effects = [json.loads(d)["effects"] for d in details("sequencer.chrome")]

    chosen = f"{effects[0]} selected effects"
    assert context[0] == f"sequence: {SONG}\nselection: {chosen}", context[0]
    assert f"Sequence “{SONG}” (sequenceId" in items[0] and "- effect " in items[0] and f"with: {SONG}, {chosen}" in items[0], items[0]
    assert context[1] == f"sequence: {SONG}\n(some left out)" and "- effect " not in items[1] and "sequenceId" in items[1], (context[1], items[1])
    assert context[2] == "\n(some left out)" and "agent: nothing" in items[2] and "with:" not in items[2], (context[2], items[2])
    assert context[3] == context[0], context[3]
    assert "pictures: chat-frame.png" in items[3] and "pictures: chat-frame.png" in items[4], items[3:5]
    assert "pictures: chat-scene.png" in items[5], items[5]
    lines = changes[0].splitlines()
    assert len(lines) == 2 and " 3D scenes: Add 3D Scene" in lines[0] + lines[1] and any(l.endswith("(2 times)") and SONG in l for l in lines), changes[0]
    assert "3D scenes" in changes[1] and changes[1].count("[undone]") == 1, changes[1]
    assert "[blocked]" in changes[2] and "[blocked]" not in changes[3], changes[2:4]
    refused = details("studio.chat", "undo", SONG)
    assert "Edit ▸ Undo" in refused[0] and refused[1] == "ok", refused
    assert effects == [effects[0], effects[0] + 2, 0, effects[0] + 2, effects[0]], ("the reply's effects, the user's delete, and both undone", effects)
    assert changes[4].count("[undone]") == 2, changes[4]
    assert "3D scenes: Add 3D Scene [undone]" in changes[5], ("the Undo button", changes[5])
    assert "scene: Porch" in context[4], context[4]
    checks = details("studio.layout", "check")
    assert len(checks) == 2 and all(c.startswith("ok") for c in checks), checks
    assert details("studio.chat", "past")[0] == "supported=true Blue roof, Older chat", details("studio.chat", "past")
    assert "status=ready" in details("studio.chat", "state")[1]
    assert items[6].startswith("user: signout\nrecall") and items[6].endswith("s1 loaded") and "note:" not in items[6], items[6]
    assert changes[6] == changes[5], ("signing in again changed what can be undone", changes[5:7])
    assert items[7].splitlines() == ["user: Make the roof blue", "tool[done] Add effect | ", "agent: The roof is blue.", "user: Thanks", "agent: Any time."], items[7]
    assert items[8] == "agent: and on we go", items[8]
    print("PASS: Agent Chat tells what's open, shows pictures, undoes a reply's changes and reopens past chats")
    shutil.rmtree(profile)


if __name__ == "__main__":
    main()
