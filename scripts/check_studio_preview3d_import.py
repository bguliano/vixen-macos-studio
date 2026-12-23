#!/usr/bin/env python3
"""Import scanned rooms into the 3D Preview in the app, on a disposable copy of a show (studio/PREVIEW-3D-DESIGN.md, S5).

Usage: check_studio_preview3d_import.py [Vixen.app] [show folder]
Defaults: build/Vixen.app and target/show-copy (APFS-cloned to target/studio-import3d-<id>, never written).
Makes its own two files: a room as RoomPlan exports it, and a textured scan as scanning apps do, both turned and off the floor. Checks:
- the RoomPlan file makes a scene with a room, its door, window and furniture where they were, each to choose on its own, in one Undo step;
- the scan makes a scene with one item, whose walls show on the plan; a bulb in it lights it, goes with it when it's dragged, and
  the light settles again when it's let go;
- the Add list's row puts a scan beside what's there;
- with the files gone a restart shows the same; with the scan's own file gone too, the scene still opens and says what's missing;
- a file that isn't a room is refused in words, and Vixen's own configuration files are byte for byte what they were.
Look at the PNGs too: light and shadows on the scan, and its outline on the plan.
"""
import math
from pathlib import Path
import struct
import subprocess
import sys
import uuid
import zipfile
import zlib

from check_studio_preview3d_builder import CONFIG, OPEN, ROOT, add, hook, items, look, near, run, wait

YAW = math.radians(23)


def place(p):
    """From the room's own directions to the file's: turned, moved, and its floor 1.3 m under zero."""
    x, y, z = p
    return (x * math.cos(YAW) + z * math.sin(YAW) + 3, y - 1.3, -x * math.sin(YAW) + z * math.cos(YAW) - 2)


def package(path, files):
    """A USDZ: its files as they are, each starting at a multiple of 64 bytes."""
    with zipfile.ZipFile(path, "w", zipfile.ZIP_STORED) as out:
        for name, data in files:
            info = zipfile.ZipInfo(name)
            start = out.fp.tell() + 30 + len(name)
            pad = -start % 64
            if pad:
                pad += 64 if pad < 4 else 0
                info.extra = struct.pack("<HH", 0x1986, pad - 4) + bytes(pad - 4)
            out.writestr(info, data)


def numbers(points):
    return ", ".join("(" + ", ".join(f"{v:.5g}" for v in p) + ")" for p in points)


def room_plan(path):
    parts = []

    def part(name, size, at, yaw=0.0, back=False):
        """A box round `at`, or for a wall and what's in it from its inside face back."""
        w, h, d = (s / 2 for s in size)
        near_, far = (-2 * d, 0) if back else (-d, d)
        points = [((-w, w)[i & 1], (-h, h)[i >> 1 & 1], (near_, far)[i >> 2 & 1]) for i in range(8)]
        angle = YAW + math.radians(yaw)
        (s, c), (x, y, z) = (math.sin(angle), math.cos(angle)), place(at)
        parts.append(f"""def Xform "{name}_grp" {{
            def Mesh "{name}" {{
                int[] faceVertexCounts = [{", ".join(["4"] * 6)}]
                int[] faceVertexIndices = [0, 2, 3, 1, 4, 5, 7, 6, 0, 1, 5, 4, 2, 6, 7, 3, 0, 4, 6, 2, 1, 3, 7, 5]
                point3f[] points = [{numbers(points)}]
                uniform token subdivisionScheme = "none"
                matrix4d xformOp:transform = (({c}, 0, {-s}, 0), (0, 1, 0, 0), ({s}, 0, {c}, 0), ({x}, {y}, {z}, 1))
                uniform token[] xformOpOrder = ["xformOp:transform"]
            }}
        }}""")

    for n, (long, at, yaw) in enumerate([(5, (0, 1.2, -2), 0), (4, (-2.5, 1.2, 0), 90), (5, (0, 1.2, 2), 180), (4, (2.5, 1.2, 0), -90)]):
        part(f"Wall{n}", (long, 2.4, 0.16), at, yaw, True)
    part("Door0", (0.9, 2, 0.08), (1, 1, 2), 180, True)
    part("Window0", (1.2, 1, 0.08), (-2.5, 1.5, 0.3), 90, True)
    part("Sofa0", (2, 0.8, 0.9), (0.4, 0.4, -1.5))
    part("Table0", (1.2, 0.75, 0.7), (0.4, 0.375, 0.2))
    text = '#usda 1.0\n(\n defaultPrim = "Room"\n metersPerUnit = 1\n upAxis = "Y"\n)\ndef Xform "Room" {\n def Xform "Mesh_grp" {\n' + "\n".join(parts) + "\n }\n}\n"
    package(path, [("Room.usda", text.encode())])


def scan(path):
    """A room 4 by 3 by 2.5 facing in, a table in it, on one picture: wood floor, white ceiling, one red wall."""
    points, uv, faces = [], [], []

    def sheet(at, u, v, tile):
        base, cells = len(points), 12
        for j in range(cells + 1):
            for i in range(cells + 1):
                points.append(place([at[k] + u[k] * i / cells + v[k] * j / cells for k in range(3)]))
                uv.append(((tile + 0.02 + 0.96 * i / cells) / 5, j / cells))
        for j in range(cells):
            for i in range(cells):
                a = base + j * (cells + 1) + i
                faces.extend([a, a + 1, a + cells + 2, a, a + cells + 2, a + cells + 1])

    sheet((-2, 0, 1.5), (4, 0, 0), (0, 0, -3), 0)
    sheet((-2, 2.5, -1.5), (4, 0, 0), (0, 0, 3), 1)
    sheet((-2, 0, -1.5), (4, 0, 0), (0, 2.5, 0), 2)
    sheet((2, 0, 1.5), (-4, 0, 0), (0, 2.5, 0), 3)
    sheet((-2, 0, 1.5), (0, 0, -3), (0, 2.5, 0), 3)
    sheet((2, 0, -1.5), (0, 0, 3), (0, 2.5, 0), 3)
    sheet((-0.6, 0.8, 0.3), (1.2, 0, 0), (0, 0, -0.8), 4)
    sheet((-0.6, 0.75, -0.5), (1.2, 0, 0), (0, 0, 0.8), 4)
    colors = [(122, 84, 52), (236, 236, 230), (186, 56, 48), (206, 200, 184), (96, 120, 150)]
    size, rows = 40, bytearray()
    for y in range(size):
        rows.append(0)
        for x in range(size * 5):
            color = colors[x // size]
            rows += bytes(int(c * 0.8) for c in color) if x < size and x // 5 % 2 else bytes(color)
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size * 5, size, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(bytes(rows))) + chunk(b"IEND", b"")
    text = f"""#usda 1.0
(
    defaultPrim = "Scan"
    metersPerUnit = 1
    upAxis = "Y"
)
def Xform "Scan" {{
    def Mesh "mesh" {{
        int[] faceVertexCounts = [{", ".join(["3"] * (len(faces) // 3))}]
        int[] faceVertexIndices = [{", ".join(map(str, faces))}]
        point3f[] points = [{numbers(points)}]
        texCoord2f[] primvars:st = [{numbers(uv)}] ( interpolation = "vertex" )
        uniform token subdivisionScheme = "none"
        rel material:binding = </Scan/paint>
    }}
    def Material "paint" {{
        token outputs:surface.connect = </Scan/paint/surface.outputs:surface>
        def Shader "surface" {{
            uniform token info:id = "UsdPreviewSurface"
            color3f inputs:diffuseColor.connect = </Scan/paint/picture.outputs:rgb>
            token outputs:surface
        }}
        def Shader "picture" {{
            uniform token info:id = "UsdUVTexture"
            asset inputs:file = @paint.png@
            float2 inputs:st.connect = </Scan/paint/place.outputs:result>
            float3 outputs:rgb
        }}
        def Shader "place" {{
            uniform token info:id = "UsdPrimvarReader_float2"
            token inputs:varname = "st"
            float2 outputs:result
        }}
    }}
}}
"""
    package(path, [("Scan.usda", text.encode()), ("paint.png", png)])


def steps(work):
    return [
        {"action": "hook", "name": "studio.layout", "path": ["size", "1280", "900", "3D Preview"]}, wait(0.4),
        {"action": "snapshot", "name": "empty-window"},
        hook("import", str(work / "Living Room.usdz")), wait(1), {"action": "hook", "name": "studio.layout", "path": ["size", "1280", "900", "3D Preview: Living Room"]}, wait(0.6),
        hook("state"), *look("room"), hook("press", "Couch"), hook("items"), hook("undo"), wait(0.8), hook("state"), hook("redo"), wait(0.8),
        hook("import", str(work / "Scan.usdz")), wait(1.5), hook("state"), hook("picture", "unlit"),
        hook("choose", "Scan"), *add("ceiling_bulb"), wait(1), *look("scan"),
        hook("choose", "Scan"), {"action": "snapshot", "name": "inspector"}, hook("view", "Inside"), wait(0.3), hook("picture", "inside"), hook("view", "whole"), wait(0.3),
        hook("drag", "Scan", "1.0", "0.5"), wait(1), hook("items"), hook("picture", "moved"), hook("undo"), wait(1), hook("picture", "back"),
        hook("import", "scene", str(work / "Living Room.usdz")), hook("add", "scan"), wait(1.5), hook("items"), hook("news"), hook("undo"), wait(0.8),
        hook("state"),
    ]


def check(app: Path, show: Path, work: Path) -> None:
    subprocess.run(["cp", "-cR", str(show), str(work / "show")], check=True)
    room_plan(work / "Living Room.usdz")
    scan(work / "Scan.usdz")
    (work / "Notes.usdz").write_text("not a scan")
    answers = run(app, work, "import", OPEN + steps(work))
    listed = [items(d) for p, d in answers if p == ["items"]]
    states = [d for p, d in answers if p == ["state"]]
    said = [d for p, d in answers if p[0] in ("import", "news") and d != "ready"]
    light = {p[1]: sum(float(v) for v in d.removeprefix("mean=").split(",")) for p, d in answers if p[0] == "picture"}
    room, chosen, scanned, moved, both = listed

    assert said[0].startswith("Imported 4 walls, 2 doors and windows and 2 pieces of furniture."), said
    assert set(room) == {"Room", "Doorway", "Window", "Couch", "Table"}, room
    for name, at in {"Room": (0, 0), "Doorway": (1, 2.04), "Window": (-2.54, 0.3), "Couch": (0.4, -1.5), "Table": (0.4, 0.2)}.items():
        assert near(room[name], at, 0.03), (name, room[name], at)
    assert [n for n, i in chosen.items() if i[3]] == ["Couch"], chosen
    assert "undo=Import Scanned Room" in states[0] and "scene=Living Room" in states[0] and "scene=-" in states[1], states
    assert "scene=Scan" in states[2] and said[1].startswith("The scan is in the scene as one piece."), (states, said)
    bulb = scanned["Ceiling Bulb"]
    assert light["scan"] > light["unlit"] + 5 and near(scanned["Scan"], (0, 0)), (light, scanned)
    by = (moved["Scan"][0], moved["Scan"][1])
    assert 0.7 < by[0] < 1.3 and near(moved["Ceiling Bulb"], (bulb[0] + by[0], bulb[1] + by[1])), moved
    assert abs(light["back"] - light["scan"]) < 0.3, light
    assert {"Scan", "Room", "Couch"} <= set(both) and both["Room"][0] - 2.62 > 2 + 0.9 and both["Room"][3], both
    assert said[2].startswith("Imported 4 walls"), said
    assert all("error=none" in s and "notice=-" in s for s in states), states

    # The files were only read. Then the scan's own is lost as well.
    for name in ["Living Room.usdz", "Scan.usdz"]:
        (work / name).unlink()
    models = list((work / "show/Studio 3D Models").iterdir())
    assert len(models) == 1 and models[0].stat().st_size < 3_000_000, models
    answers = run(app, work, "again", OPEN + [wait(1), hook("state"), hook("picture", "again"), hook("items")])
    again = {p[0]: d for p, d in answers}
    assert "scene=Scan" in again["state"] and items(again["items"])["Scan"][:2] == scanned["Scan"][:2], again
    models[0].unlink()
    script = OPEN + [wait(1), hook("state"), hook("items"), {"action": "snapshot", "name": "missing"}, {"action": "dump", "name": "missing"},
                     {"action": "hook", "name": "studio.preview3d", "path": ["refused", str(work / "Notes.usdz")]}]
    answers = run(app, work, "missing", script)
    gone = {p[0]: d for p, d in answers}
    assert "scene=Scan" in gone["state"] and "Scan" in items(gone["items"]), gone
    assert "Notes" in gone["refused"] and "damaged" in gone["refused"], gone
    for name in CONFIG:
        assert (work / "show" / name).read_bytes() == (show / name).read_bytes(), f"{name} changed"
    print("PASS: a RoomPlan room and a textured scan come in, are lit, move and undo, and the show opens without their files")
    print({name: round(value, 1) for name, value in light.items()})


if __name__ == "__main__":
    app = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "build/Vixen.app"
    show = Path(sys.argv[2]) if len(sys.argv) > 2 else ROOT / "target/show-copy"
    work = ROOT / "target" / ("studio-import3d-" + uuid.uuid4().hex[:8])
    work.mkdir(parents=True)
    print(work)
    check(app, show, work)
