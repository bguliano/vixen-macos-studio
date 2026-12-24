# Vixen Studio 3D preview: design brief

Build order approved by the owner 2026-12-22. Studio only; the vanilla port never gets it. Built in stages,
S1 to S5. This file holds the brief and the technical design, and each stage keeps it current.

## Why

The owner's show is indoors: ceiling bulbs and a lamp that create ambience. A flat preview can't show that: what matters is the glow on walls, ceiling and floor,
not dots floating in 3D space.

## Decisions

- 3D is a SECONDARY view. The 2D preview and its designer stay, unchanged in behaviour.
- Order: rooms with live lighting, then existing 2D props in 3D, then realism.
- It must be very user-friendly and able to build ANY scene, outdoors included. The owner's show is indoor only, so indoor
  is the first proof, but nothing in the data model or tools may assume rooms, a ceiling or a house.

## Requirements

- Someone who has never used 3D software can build a two-room scene and place bulbs without documentation. Use real
  units (feet/inches and metres), snapping, sensible defaults, plain words, drag to place and resize, a top-down plan
  view as well as the 3D view, undo for every edit, and starter scenes: one room, two connected rooms, a house
  exterior with yard, empty.
- General building blocks: box/room, wall, floor/ground, ceiling, opening (door/window/archway), simple solids, and
  light sources. Rooms are a convenience made from these, not a special case. Outdoors has ground and night sky.
- Lights link to existing Vixen elements and show the same live colours as the 2D preview, during playback and while
  editing. No change to sequences, effects, patching or element setup.
- A light illuminates nearby surfaces with believable falloff and colour mixing. Ambient level is adjustable so a dark
  room looks dark. Say in the UI/docs that this is an approximation, not photometric.
- Orbit, pan, zoom, reset, and named saved cameras (for example "From the couch").
- The 3D layout is saved separately from Vixen's own data. The show must still open in regular Vixen, with its XML
  files unaffected by 3D edits. Missing or damaged 3D data must never stop a show opening.
- 3D costs nothing when not open, and must never slow live output or audio. Measure frame time with a large show.
- Follow `docs/UI_GUIDE.md`, including VoiceOver and keyboard access. Expose scene reading and editing through
  Studio's MCP tools as other Studio features do.
- Preflight: compare extending `vixen-render` with SceneKit/RealityKit and maintained libraries before choosing a
  renderer. Record the choice and why.

## Stages

- **S1, scene and lighting engine (done):** technical design, file format, renderer, cameras, element links, live colours, MCP
  tools, and a view that opens a starter scene. Proof: a two-room scene with four ceiling bulbs in one and a lamp in the
  other, lit live by a playing sequence, light passing through the opening.
- **S2, scene builder (done):** the friendly editor described above, starter scenes included, outdoors as well as indoors.
  Proof: build both a two-room and an outdoor scene using only the UI, save, reopen. S1 + S2 are the first step.
- **S3, 2D props in 3D (done):** place existing 2D props as flat panels that can be moved, rotated and scaled, staying in step
  with later 2D edits. Nothing is rebuilt by hand.
- **S4, realism (done):** furniture, soft shadows, beam angles.
- **S5, room models (done):** import a room scanned with a phone, from the USDZ file that LiDAR scanning apps export. Split from S4.

Each stage ships working on its own, with tests and screenshots checked by eye.

# Technical design

## Pieces

| Piece | Where |
|---|---|
| Renderer: solids and lights in, pixels out | `crates/vixen-render/src/studio_scene3d.rs`, `studio_scene3d_build.rs`, `studio_scene3d.wgsl` |
| Scenes, their file, commands and queries | `crates/vixen-session/src/studio_scene3d.rs`, `studio_scene3d_starters.rs` |
| Building: ready-made pieces, snapping, moving, the plan, picking, lengths in words | `studio_scene3d_builder.rs` |
| Stored scene to solids (rooms, openings) | `studio_scene3d_geometry.rs` |
| What each piece of furniture is made of | `studio_scene3d_furniture.rs` |
| 2D props: reading them, finding a panel's again, the picker's list | `studio_scene3d_props.rs` |
| Room models: their triangles, what's in the way of what, the light at each corner | `crates/vixen-render/src/studio_scene3d_mesh.rs` |
| Importing: reading USDZ, making it items or a model, the models' files | `studio_scene3d_usd.rs`, `studio_scene3d_import.rs`, `studio_scene3d_models.rs` |
| Element colours, camera movement, open views | `studio_scene3d_live.rs` |
| `preview3d_frame`, one picture for agents | `studio_scene3d_frame.rs` |
| `preview3d_video`, a span with its audio, and a second view beside it | `studio_scene3d_video.rs` |
| The window's boundary | `crates/vixen-ffi/src/studio_scene3d.rs` |
| The window | `app/Sources/VixenPreview/StudioPreview3D{Window,Canvas,Plan,Inspector,Model}.swift` |

## Renderer choice

Chosen: a second renderer inside `vixen-render`, on the wgpu device setup, `CAMetalLayer` handling and latest-frame mailbox
the 2D preview already uses.

- **SceneKit:** deprecated by Apple, so no base for new work. Its lights are also per node, so a frame's colours would be
  copied into Swift objects on the main thread.
- **RealityKit:** made for a few dynamic lights, not hundreds of string lights changing every frame, and its shadowed lights are
  costlier still. It would move light colours across to Swift, which the 2D preview's design avoids, and agents couldn't
  render a frame headlessly from the MCP bridge with the same code.
- **Rust engines (Bevy, three-d and the like):** each brings its own device, window or scene ownership and a large
  dependency tree, for a scene of boxes and point lights.
- **Extending `vixen-render`:** no new dependency, headless pictures and tests for free, colours stay in Rust. The cost is writing
  the lighting ourselves, about 200 lines of shader.

Room models don't change this: Apple's Model I/O reads the file once, and the renderer draws its triangles.

## Light

Each surface is split into patches. When the layout changes, and only then, each patch gets the lights that can reach it
and, for each, the solids that could stand between. The pixel shader adds up those lights with inverse-square falloff and tests
each against its few solids, so shadows are exact and light goes through an opening and stops at a wall. Light mixes in linear
space, then is tone mapped. A small wrap past the horizon stands in for light bouncing around a room. A bulb itself is drawn in
exactly its 2D preview colour.

**Soft shadows.** A bulb is as wide as it's drawn, so the edge of its shadow is soft, more so further from what casts it. One test of
the ray to its middle against each solid grown by its width, and one shrunk, settle most pixels as wholly lit or wholly in
shadow. Only those between take ten rays to points over the bulb, past only the solids whose edge it is, turned at each pixel so the
steps don't show. A thin wall is judged by its middle plane, since shrunk there'd be none of it left. A bulb close to a ceiling or its stand
counts as narrower, at most half the distance, or that would be in the way of its own edge everywhere. The eight strongest lights of a patch
have soft edges, the rest sharp ones; so do the glows of 2D props.

**Beams.** A light with a `beam` shines only within that many degrees, brightest within the inner part and fading to nothing at the
edge. Patches outside it don't list it. It's as bright along its middle as a bulb of the same brightness.

This is an approximation for looking right, not a photometric calculation; the window and the tools say so. Not modelled: real
bounced light, lampshades, reflections.

A playing show changes light colours only: one small upload and at most five draw calls a frame, however many lights there are.
A patch keeps its 96 strongest lights; a scene draws at most 4,096.

A prop's lights are drawn as dots, in exactly their 2D colours, and light nothing one by one: hundreds of them would cost far more
than they'd show. Instead each panel has up to nine glows, about one a metre, in the average light of the dots round them, just in
front of the panel so that a wall it hangs on is lit evenly. The dots are one more draw call. A scene draws at most 60,000.

## Scene file

`Studio 3D Scenes.json` in the profile folder, beside and never inside Vixen's own files. Written whole and atomically at
every edit. Read when something first asks for a scene, never while a show opens.

```json
{ "format": "vixen-studio-3d", "version": 1, "scenes": [ {
  "id": "…", "name": "Two Rooms", "units": "feet", "ambient": 0.16, "sky": "none",
  "objects": [ { "id": "…", "name": "Kitchen", "kind": "room", "position": [0,0,0], "rotation": [0,0,0], "size": [4.2,2.5,4.4], "color": "#D5DAD6" } ],
  "lights":  [ { "id": "…", "name": "Kitchen Bulb 1", "position": [0,2.4,0], "radius": 0.06, "brightness": 0.55, "elementId": "…" } ],
  "cameras": [ { "id": "…", "name": "From the couch", "position": [0,1.2,2], "target": [0,1,0], "fieldOfView": 72 } ] } ] }
```

- Metres and degrees, y up. `units` is only what the window shows. An object's position is the middle of its base (the walking
  surface, for a floor or ground).
- Kinds: `room`, `wall`, `floor`, `ceiling`, `ground`, `opening`, `box`, `cylinder`, `sphere`, `roof` (a gable, its ridge along x), `tree`, `panel` (a 2D prop, below), and furniture: `couch`, `armchair`, `chair`, `table`, `round_table`, `bed`, `shelves`, `cabinet`, `tv`. Each piece of furniture is one item, its front toward z, drawn as a few solids; resized, its legs and arms keep their thickness. Items with the same `group` are chosen and moved together. A room is only a shorthand for six
  slabs (`without` leaves some out). An `opening` cuts every room, wall, floor and ceiling it overlaps, so one doorway goes
  through both rooms' walls. Nothing requires a room, a ceiling or a house: the House and Yard starter has none.
- `model` is a scanned room, which only an import makes: `"model": { "file": "…", "triangles": 148832 }`. See Room models.
- A light with `beam` (5 to 170 degrees, the whole width) is a spotlight. `turn` is which way it points, as an object turns, and `tilt` how
  high: -90 straight down, 0 level, 90 straight up. Without `beam` it shines all round.
- An item this version can't draw is left out of the picture and listed under `problems`; it and every unknown field are
  written back unchanged. A damaged file reads as no scenes and is kept as `Studio 3D Scenes (damaged N).json` at the next
  edit. A newer version's file is shown but never written.

## 2D props

A `panel` is a flat picture of a prop of a 2D preview, made of the prop's lights. It copies nothing: the lights, their places, sizes
and links are read from the 2D preview, again after every change to the display (a preview edit, the designer closing, Undo). What's
the scene's own is where the panel is, how it's turned and leant, how big it is and how strongly it shines (`brightness`). Moving a
prop in the 2D layout doesn't move its panel; making it wider there makes the panel as much wider.

A prop has no lasting id in Vixen's files, and those aren't ours to mark. So a panel keeps what its prop was last like:

```json
{ "kind": "panel", "size": [1.2, 1.15, 0.04], "brightness": 1, "prop": { "previewId": "…", "name": "", "kind": "Star", "index": 26,
  "at": [410.5, 300, 96, 92], "elements": ["…", "…"], "elementCount": 40 } }
```

`at` is its left, bottom, width and height there, `elements` up to eight of its elements. After a change the prop that's most like
that is the one, and `prop` and `size` are brought up to date. Renaming, moving, resizing, relinking or reordering changes some of it
and leaves enough. A prop that was there before and hasn't changed is some other prop, however alike. When none will do the panel stays
where it is, marked `gone` and reported under `problems`, until Undo brings its prop back or another is chosen. What's brought up to date
is written to the scenes file with the next 3D edit or when the show is saved, so the file doesn't get ahead of 2D edits that are
never saved.

Intelligent fixtures have no lights in the 2D preview and aren't offered.

## Live colours

A light holds an element's or group's id. Each engine frame reaches the open 3D views beside the 2D previews, and goes through
the 2D preview's own colour conversion: one element passes through exactly, a group shows its lights' average. With no 3D
view open a frame costs one atomic read. The view's thread runs below the 2D preview, the interface and audio, and only
the newest frame waits for it, so a slow GPU drops 3D frames and nothing else.

## Editing

`preview3d_create`, `preview3d_settings`, `preview3d_edit` and `preview3d_delete` are commands on the shared undo history, used by
the window and by agents. They never publish the display, so they work with Live Output on. `preview3d_edit` checks everything
first and changes nothing if one item is wrong. Reading: `preview3d_list`, `preview3d_get`, `preview3d_frame`, `preview3d_video`. The window's
Edit ▸ Undo takes back only 3D steps, and only while one is the newest.

`preview3d_import` reads a scanned room into a scene of its own or beside what's in one, as one step.

`preview3d_add` puts in a ready-made piece where it makes sense, and `preview3d_arrange` moves, resizes, turns, copies, removes,
groups and links. All of what makes building easy is in Rust, in functions of the scene: during a drag the view shows a copy of the
stored scene arranged so far (`Studio3dView.arranging`), and letting go runs the same arrangement as the one edit, so what was
shown is what's kept. The rules:

- **Lining up:** an edge or middle within a few points of another's goes to it (a pink line shows which); otherwise things go to
  3 inches or 5 cm. Rooms line up by the outside of their walls, so they stand wall to wall, and only with rooms, walls and floors; furniture by the inside; only bulbs line up with bulbs. ⌘ turns it off.
- **Doors, windows and archways** go to the nearest wall within 1.5 m, turned with it and between its ends, and stay in it when it
  moves. On a building, which is a solid box, they're panels on its face.
- **A room, or a scan of one, takes along** everything in it, and a wall its doors, when moved, turned or copied. ⌥ leaves it behind. Deleting a room
  deletes the doors that are then in no wall.
- **Panels** go flat against a wall or a building's side within 40 cm, turned to face out from it, go with it, and come off when
  pulled away. They keep their proportions when resized. Props of one preview come in at one scale.
- **Ceiling lights** follow a room's height, and spotlights turn with their room.
- **Furniture** that belongs against a wall is added with its back to a free stretch of the room's, clear of doors; dropped near a wall it turns
  its back to it. A chair goes up to the chosen table, or the one the chosen chair is at, on the next free side. A TV goes on the chosen table or
  cabinet, and lamps stand on either.
- **Spotlights** go in the ceiling pointing down, or on the ground pointing up at the chosen building. Aimed at a place, a bulb becomes one.
- **Added without a place:** beside what's chosen, or in the middle, clear of its own kind; a 2D prop on the first free stretch of the room's walls, on the front of the chosen building, or standing in front of everything; a whole preview laid out as it is in 2D, grouped; a room beside the last one; an archway
  between two rooms; a roof on a bare building; a row of lights along the chosen roof's eaves.

## The window

Opened from the Previews section (3D Preview) or the Window menu. Drag turns, ⇧-drag or a right drag slides, scrolling zooms;
arrow keys, ⇧-arrows, + and − do the same and 0 shows the whole scene. Tab steps through the lights for VoiceOver. Views
holds the saved cameras. The inspector links each light to an element.

2D Prop… at the top of the Add list finds a prop of any 2D preview, or takes a whole one. A panel's inspector says which prop it shows and
changes it; Leans back lays it on a floor (90°) or hangs it under a ceiling (−90°).

Import Scanned Room… in the Scene menu, or in the window while there are no scenes, makes a scene of a scan; Scanned Room… in the Add list puts it in this
one. A line at the bottom says what came in and what was left out. On the plan a scan shows its walls and furniture as lines, cut at the height of a seat
and of a window.

Edit Scene shows the Add list and the plan from above, over the picture. In the plan a press chooses and drags; a click again on
the same spot chooses what's under it, a double click one of a group, ⇧-click adds. White handles resize, the round one turns, an
empty part (or ground that isn't chosen) slides the plan, scrolling zooms and 0 shows all. Arrow keys move what's chosen by one grid
step, ⇧-arrows by four, ⌘D copies, ⌫ deletes, Tab steps, Esc lets go. In the picture a click chooses, dragging what's chosen moves it
over the floor, and its knob raises it. All Lights On shows every light in warm white whatever the show does, so there's something to
see before anything is linked; a new scene starts with it, and linking a light turns it off. A spotlight's beam shows on the plan, as far as the room's walls, and in the picture while it's chosen. Its round handle turns it, and Point At… in the inspector aims it at
the next thing clicked in the picture. The inspector takes typed lengths (5' 6", 66 in, 1.7 m), whatever units the scene shows.

## Measured

On the development Mac mini, release build, 2560 × 1600 with 4× antialiasing, every light changing every frame
(`cargo test --release -p vixen-session --lib measure_large_scenes -- --ignored --nocapture`):

| Scene | Layout change | Frame, GPU included | Render thread CPU |
|---|---|---|---|
| Two Rooms starter, 5 lights | 0.3 ms | 7.0 ms | 0.05 ms |
| House and Yard starter, 17 lights | 0.3 ms | 3.9 ms | 0.05 ms |
| 10 rooms, 40 bulbs | 2.1 ms | 2.9 ms | 0.05 ms |
| 10 rooms, 1,000 lights | 8.8 ms | 7.4 ms | 0.06 ms |
| 10 rooms, 40 2D props of 500 lights | 11.7 ms | 9.9 ms | 0.27 ms |

Before soft shadows and furniture the frames took 2.8, 1.9, 1.3, 3.7 and 6.0 ms.

With 1,000 lights most patches are past their 96-light limit, so their faintest lights are left out. The 20,000 lights of the 40 props take
0.10 ms of the engine's time a frame, only while a 3D view shows them, and finding them all again after a display change 5 ms.

A scan of one room (149,000 triangles, 3 bulbs), in a development build: importing it 0.12 s, its light 75 ms on a thread of its own, a step of a drag
1.8 ms, a frame 0.9 ms (`look_at_scans` in `studio_scene3d_import_tests.rs`, given a folder of files).

# Room models

**Reading.** Model I/O reads the file, from Rust (`studio_scene3d_usd.rs`), so the window and the tools share one importer. It's loaded at the first
import, never at launch or when a show opens. Reading happens before the display's lock is taken. The file isn't needed again.

**RoomPlan files** are known by their parts' names. Checked against three real exports:

- Names are a word and a number (`Wall0`, `Television0`), often in a group of the same name, under `Mesh_grp`, `Parametric_grp` or `Model_grp`. One file
  can have the same room under all three, so a thing of the same sort in the same place is taken once.
- Metres, y up, turned any way, the floor off zero. A wall's inside face is at its z 0 and it goes back from there. +z is the front of furniture, as ours is.
- Doors and windows are boxes in their wall. Each becomes an `opening`, so light goes through it.

Everything is turned square to the plan by the walls and put on the floor. Four walls that shut in a rectangle become a `room`, which has a
ceiling and is seen into from outside; any others stay walls, with floors cut to the shape that was scanned, and no ceiling, as RoomPlan has none. Storage becomes a
cabinet or shelves, and what there's no furniture for (a refrigerator, a bathtub) a box of that name. Stairs are left out. A curved wall is made straight.

**Any other file** is a scan, and becomes one `model`:

- Long sides are cut to between 3 and 10 cm, whichever makes about 110,000 triangles, so paint and light have corners to be at. A scan with more than
  200,000 has near points joined until it's under that, and the import says so.
- Paint at each corner comes from the scan's pictures, looked up inside each triangle so nothing runs in from past its edge. Where two colours meet at a crease the
  point is kept twice.
- It's squared by its upright faces, and stands on its lowest big level surface. Bumps under 15 cm past the floor and ceiling are flattened.
- Model I/O doesn't pass on the file's unit. A room over 100 across is taken to be in centimetres, over 10,000 in millimetres, and the import says so.

**Files.** Triangles go in `Studio 3D Models/<name>.model` beside the scenes file, about 1 MB each, named by content and never changed, so copies and undone
steps share one. Nothing deletes them: Undo, or a scenes file put back from a backup, may want them. One that's missing or damaged is a problem of its item;
importing the scan again mends it.

**Light on a model** is worked out at its corners on the CPU, on threads that give way to everything else: up to 16 lights a corner, each tested against the
solids and a tree of the triangles. The GPU adds them up in the vertex shader, so playing costs no rays. What's within 18 cm of a light doesn't block it, since
a bulb usually goes in the middle of the scanned lamp it stands for.

**A model's shadow** on everything else is found at the corners of patches, 25 cm or a little more, and spread between them.

**While something is dragged** a model keeps the light it had, and what it shades is worked out more coarsely. After any change the view does the same at once, and
the full light follows from a thread of its own. A display change that leaves the layout alone works nothing out.

**Not done:** a scan's surface isn't something doors, panels or furniture go to, as they do to a room's walls.
