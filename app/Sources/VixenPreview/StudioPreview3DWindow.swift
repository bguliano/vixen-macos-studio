import AppKit
import SwiftUI
import VixenBridge
import VixenKit

/// The 3D Preview window: a second way to watch the show, where its lights shine on walls, floors and yards. The 2D previews
/// stay the main ones. Edit Scene adds the Add list and the plan, where a scene is built. Scenes, linking and the light itself are in Rust (`studio_scene3d.rs`; `studio/PREVIEW-3D-DESIGN.md`).
struct StudioPreview3DWindow: View {
    @Environment(AppModel.self) private var app
    @State private var model = StudioPreview3DModel()
    @State private var showInspector = true
    @State private var naming: Naming?
    @State private var draft = ""
    /// The plan's share of the height it has with the picture, as last left.
    @AppStorage("studio.preview3d.planShare") private var planShare = 0.5
    @State private var height: CGFloat = 560
    @State private var dividerFrom: CGFloat?
    private static let (leastPlan, leastPicture): (CGFloat, CGFloat) = (190, 170)

    /// What the name alert names.
    private enum Naming: Identifiable {
        case scene, view
        var id: Self { self }
    }

    var body: some View {
        // Snapshots can't draw the inspector's glass, so there it's a plain column, as in `StudioSplitView`.
        if UITestHarness.isActive, ProcessInfo.processInfo.environment["VIXEN_UI_TEST_ONSCREEN"] == nil {
            chrome(HStack(spacing: 0) {
                picture
                if inspecting.wrappedValue {
                    Divider()
                    StudioPreview3DInspector(model: model)
                        .frame(width: 280)
                        .background(Color(nsColor: .underPageBackgroundColor))
                }
            })
        } else {
            chrome(picture.inspector(isPresented: inspecting) {
                StudioPreview3DInspector(model: model)
                    .inspectorColumnWidth(min: 240, ideal: 280, max: 420)
            })
        }
    }

    private var inspecting: Binding<Bool> {
        Binding(get: { showInspector && model.scene != nil }, set: { if model.scene != nil { showInspector = $0 } })
    }

    private var building: Bool { model.editing && model.scene != nil }

    /// The picture stays the same view whether or not the plan is showing, so its renderer carries on.
    private var picture: some View {
        ZStack {
            HStack(spacing: 0) {
                if building {
                    StudioPreview3DAddList(model: model)
                        .frame(width: 168)
                    Divider()
                }
                VStack(spacing: 0) {
                    if building {
                        planPane
                            .frame(minWidth: 320)
                            .frame(height: planHeight)
                        divider
                    }
                    StudioPreview3DCanvasView(model: model) { openView() }
                        .frame(minWidth: 320, maxWidth: .infinity, minHeight: Self.leastPicture, maxHeight: .infinity)
                }
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
            }
            if model.loaded, model.scene == nil {
                empty
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(.background)
            }
            if model.importing {
                ProgressView("Reading the scan…")
                    .padding(StudioMetrics.spacingL)
                    .background(.regularMaterial, in: .rect(cornerRadius: 10))
            }
        }
        .frame(minWidth: building ? 490 : 420, minHeight: 400)
        .safeAreaInset(edge: .bottom, spacing: 0) { notices }
    }

    private var planHeight: CGFloat { min(max(height * planShare, Self.leastPlan), max(height - Self.leastPicture - 1, Self.leastPlan)) }

    /// Between the plan and the picture. A split view would open the plan as small as it goes.
    private var divider: some View {
        Divider()
            .overlay {
                Color.clear
                    .frame(height: 9)
                    .contentShape(Rectangle())
                    .pointerStyle(.rowResize)
                    .gesture(DragGesture(coordinateSpace: .global).onChanged { drag in
                        let from = dividerFrom ?? planHeight
                        dividerFrom = from
                        planShare = min(max((from + drag.translation.height) / max(height, 1), 0.1), 0.9)
                    }.onEnded { _ in dividerFrom = nil })
            }
            .zIndex(1)
            .accessibilityElement()
            .accessibilityLabel("Plan height")
            .accessibilityValue("\(Int(planShare * 100)) percent")
            .accessibilityAdjustableAction { direction in planShare = min(max(planShare + (direction == .increment ? 0.1 : -0.1), 0.1), 0.9) }
    }

    private var planPane: some View {
        StudioPreview3DPlanView(model: model)
            .overlay {
                if model.plan?.items.isEmpty == true {
                    Text("Click Room to start indoors, or Ground to start outside.")
                        .foregroundStyle(.secondary)
                        .padding()
                        .allowsHitTesting(false)
                        .environment(\.colorScheme, .dark)
                }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) {
                HStack(spacing: StudioMetrics.spacingS) {
                    Text(hint)
                        .lineLimit(1)
                        .foregroundStyle(.secondary)
                    Spacer(minLength: 0)
                    Button("Show All") { model.planView?.showAll() }
                        .buttonStyle(.borderless)
                        .help("Show the whole plan (0)")
                }
                .font(.caption)
                .padding(.horizontal, StudioMetrics.spacingS)
                .padding(.vertical, StudioMetrics.spacingXS)
                .background(.bar)
            }
    }

    /// What can be done with what's chosen, in a line.
    private var hint: String {
        if model.aiming != nil { return "Click in the picture below where the light should point. Esc stops." }
        return switch (model.selection.isEmpty, model.selectedObjects.count == 1 && model.selection.count == 1) {
        case (true, _): "From above. Click something to choose it, or drag it."
        case (_, true): "Drag to move, a white handle to resize, the round one to turn."
        case _ where model.selectedLights.count == 1 && model.selectedLights[0].beam != nil: "Drag to move. Point At… in the inspector aims it; aimed to a side, its round handle turns it."
        default: "Drag to move. Double-click one of a group for just that one."
        }
    }

    /// The title, toolbar and what the window listens to.
    private func chrome(_ content: some View) -> some View {
        content
        .navigationTitle(model.scene.map { "3D Preview: \($0.name)" } ?? "3D Preview")
        .toolbar { toolbar }
        .onChange(of: app.core == nil) { openView() }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didBecomeKeyNotification)) { _ in model.scheduleReload() }
        .alert(naming == .view ? "Save This View" : "Rename Scene", isPresented: Binding(get: { naming != nil }, set: { if !$0 { naming = nil } }), presenting: naming) { what in
            TextField("Name", text: $draft)
            Button(what == .view ? "Save" : "Rename") {
                let name = draft.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !name.isEmpty else { return }
                Task { if what == .view { await model.saveView(name: name) } else { await model.rename(name) } }
            }
            Button("Cancel", role: .cancel) {}
        } message: { what in
            Text(what == .view ? "Name where you're looking from, such as “From the couch”. It joins the Views menu." : "The scene's name in the Scene menu.")
        }
        .onAppear { if UITestHarness.isActive { installTestHook() } }
    }

    private func openView() {
        if let core = app.core { model.open(core: core) }
    }

    // MARK: Toolbar

    @ToolbarContentBuilder
    private var toolbar: some ToolbarContent {
        ToolbarItemGroup(placement: .primaryAction) {
            Menu {
                Section("Scenes") {
                    ForEach(model.scenes) { row in
                        Toggle(row.name, isOn: Binding(get: { row.id == model.scene?.id }, set: { _ in model.choose(scene: row.id) }))
                    }
                }
                Menu("New Scene") { starterButtons }
                    .disabled(model.readOnly)
                Button("Import Scanned Room…") { Task { await model.importRoom(here: false) } }
                    .disabled(model.readOnly || model.importing)
                Divider()
                Button("Rename…") {
                    draft = model.scene?.name ?? ""
                    naming = .scene
                }
                .disabled(model.scene == nil || model.readOnly)
                Button("Delete Scene", role: .destructive) { Task { await model.deleteScene() } }
                    .disabled(model.scene == nil || model.readOnly)
            } label: {
                Label("Scene", systemImage: "cube.transparent")
            }
            .help("Choose, add, rename or delete a 3D scene")
            Menu {
                Button("Whole Scene") { model.goTo(view: nil) }
                if let views = model.scene?.cameras, !views.isEmpty {
                    Section("Saved Views") {
                        ForEach(views) { view in
                            Button(view.name) { model.goTo(view: view.id) }
                        }
                    }
                    Menu("Delete View") {
                        ForEach(views) { view in
                            Button(view.name) { Task { await model.deleteView(view.id) } }
                        }
                    }
                    .disabled(model.readOnly)
                }
                Divider()
                Button("Save This View…") {
                    draft = ""
                    naming = .view
                }
                .disabled(model.readOnly)
            } label: {
                Label("Views", systemImage: "eye")
            }
            .help("Look at the whole scene, or from a place you saved")
            .disabled(model.scene == nil)
            Button { model.view?.zoom(factor: 1 / 1.25) } label: { Label("Zoom Out", systemImage: "minus.magnifyingglass") }
                .help("Zoom out (−)")
                .disabled(model.scene == nil)
            Button { model.view?.zoom(factor: 1.25) } label: { Label("Zoom In", systemImage: "plus.magnifyingglass") }
                .help("Zoom in (+)")
                .disabled(model.scene == nil)
            Toggle(isOn: Binding(get: { model.allOn }, set: { model.allOn = $0 })) { Label("All Lights On", systemImage: "lightbulb.max") }
                .help(model.allOn ? "Go back to the show's own colours" : "Turn every light on in warm white, to see where they shine")
                .disabled(model.scene == nil)
            Toggle(isOn: Binding(get: { model.editing }, set: { model.editing = $0 })) { Label("Edit Scene", systemImage: "pencil.and.ruler") }
                .help(model.editing ? "Show only the picture" : "Add, move and resize what's in the scene")
                .disabled(model.scene == nil)
            Button { showInspector.toggle() } label: { Label("Inspector", systemImage: "sidebar.trailing") }
                .help(showInspector ? "Hide the inspector" : "Show the inspector")
                .disabled(model.scene == nil)
        }
    }

    private func starterButton(_ index: Int) -> some View {
        let starter = StudioPreview3DModel.starters[index]
        return Button { Task { await model.add(starter: starter.id) } } label: {
            Label(starter.title, systemImage: starter.symbol)
                .fixedSize()
                .frame(minWidth: 130)
        }
    }

    private var starterButtons: some View {
        ForEach(StudioPreview3DModel.starters, id: \.id) { starter in
            Button { Task { await model.add(starter: starter.id) } } label: { Label(starter.title, systemImage: starter.symbol) }
        }
    }

    // MARK: Content

    private var empty: some View {
        ContentUnavailableView {
            Label("No 3D Scenes", systemImage: "cube.transparent")
        } description: {
            Text("A 3D scene shows how your lights fill a room or a yard while a sequence plays. Start from one of these, change it to match yours, then link its lights to your elements. Your previews and sequences don't change.")
        } actions: {
            Grid {
                GridRow {
                    starterButton(0)
                    starterButton(1)
                }
                GridRow {
                    starterButton(2)
                    starterButton(3)
                }
                GridRow {
                    Button { Task { await model.importRoom(here: false) } } label: {
                        Label("Import Scanned Room…", systemImage: "viewfinder")
                    }
                    .help("Start from a room you scanned with an iPhone or iPad, exported as USDZ")
                    .gridCellColumns(2)
                }
            }
            .disabled(model.readOnly)
        }
    }

    @ViewBuilder
    private var notices: some View {
        if let text = model.notice ?? model.fileProblem {
            Label(text, systemImage: "exclamationmark.triangle.fill")
                .symbolRenderingMode(.multicolor)
                .font(.callout)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(StudioMetrics.spacingS)
                .background(.bar)
        } else if let news = model.news {
            Label(news, systemImage: "checkmark.circle.fill")
                .symbolRenderingMode(.multicolor)
                .font(.callout)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(StudioMetrics.spacingS)
                .background(.bar)
        }
    }

    // MARK: Test hook

    /// `{ "action": "hook", "name": "studio.preview3d", "path": [...] }`: `state`; `create <starter>`; `link <light> <element>`; `edit on|off`; `allon on|off`; `choose <name>...`; `items`; `add <piece>` clicks its row of the Add list; `prop <title>|whole` picks from the first 2D preview, once `add prop` has opened the picker, which `picker <name>` writes as a PNG; `import <file>` imports a scan into a new scene, `import scene <file>` readies it for `add scan`; `news` is what the window says of it, and `refused <file>` why it wasn't imported; `shows` says what each panel shows; `beams` says how each spotlight points; `aim <item>` clicks it in the picture as where the chosen lights point; `command <name> <json>` runs a display command;
    /// `press <item>`, `drag <item> <dx> <dz>` and `handle left|right|back|front|turn <dx> <dz>` post real clicks and drags on the plan, in metres;
    /// `press3d <item>`, `drag3d <item> <dx> <dy>` and `raise <dy>` do in the picture, in points; `drop <piece> <x> <z>`;
    /// `view <name>|whole`; `ambient <0-1>`; `save <name>`; `undo`; `redo`; `onscreen` keeps the window visible; `appearance`; `picture <name>` writes the
    /// last frame, read back from the layer, as a PNG (needs `VIXEN_PREVIEW_READ_PIXELS`) and answers its mean colour.
    private func installTestHook() {
        UITestHarness.hooks["studio.preview3d"] = { args in
            let rest = args.dropFirst().joined(separator: " ")
            switch args.first {
            case "state":
                let s = model.view?.stats()
                let linked = model.scene?.lights?.filter { $0.elementName != nil }.count ?? 0
                return "scenes=\(model.scenes.map(\.name).joined(separator: ",")) scene=\(model.scene?.name ?? "-") lights=\(model.scene?.lights?.count ?? 0) linked=\(linked) views=\(model.scene?.cameras?.map(\.name).joined(separator: ",") ?? "-") undo=\(model.undoLabel ?? "-") redo=\(model.redoLabel ?? "-") frames=\(s?.framesRendered ?? 0) cpuMs=\(String(format: "%.2f", s?.lastFrameCpuMs ?? 0)) error=\(s?.lastError ?? "none") notice=\(model.notice ?? model.fileProblem ?? "-")"
            case "create":
                await model.add(starter: rest)
                return model.notice.map { "FAIL \($0)" } ?? "created"
            case "link":
                guard args.count >= 3, let light = model.scene?.lights?.first(where: { $0.name == args[1] }) else { return "FAIL no light" }
                let wanted = args.dropFirst(2).joined(separator: " ")
                guard let element = await model.elements(matching: wanted)?.items.first(where: { $0.name == wanted }) else { return "FAIL no element \(wanted)" }
                await model.link(lights: [light.id], to: element.id)
                return model.notice.map { "FAIL \($0)" } ?? "linked"
            case "view":
                if rest == "whole" { model.goTo(view: nil); return "whole" }
                guard let view = model.scene?.cameras?.first(where: { $0.name == rest }) else { return "FAIL no view \(rest)" }
                model.goTo(view: view.id)
                return rest
            case "ambient":
                await model.set(ambient: Double(rest) ?? 0)
                return model.notice.map { "FAIL \($0)" } ?? rest
            case "save":
                await model.saveView(name: rest)
                return model.notice.map { "FAIL \($0)" } ?? "saved"
            case "edit":
                model.editing = rest != "off"
                return rest
            case "choose":
                let ids = (model.plan?.items ?? []).filter { args.dropFirst().contains($0.name) }.map(\.id)
                model.selection = Set(ids)
                return ids.count == args.count - 1 ? "\(ids.count)" : "FAIL found \(ids.count)"
            case "items":
                return (model.plan?.items ?? []).map { "\($0.name)@\(String(format: "%.2f,%.2f", $0.at[0], $0.at[1]))[\($0.text)]\(model.selection.contains($0.id) ? "*" : "")" }.joined(separator: " | ")
            case "add":
                // A real click on that row of the Add list. SwiftUI's rows aren't in the in-process accessibility tree.
                model.addRow = rest
                try? await Task.sleep(for: .milliseconds(150))
                guard let row = model.addRows[rest], let window = model.canvas?.window, let content = window.contentView else { return "FAIL no row \(rest)" }
                let at = content.convert(NSPoint(x: row.midX, y: content.isFlipped ? row.midY : content.bounds.height - row.midY), to: nil)
                for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                    guard let event = NSEvent.mouseEvent(with: type, location: at, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                                                         context: nil, eventNumber: 0, clickCount: 1, pressure: 1) else { continue }
                    NSApp.postEvent(event, atStart: false)
                }
                if rest == "prop" {
                    for _ in 0..<40 {
                        try? await Task.sleep(for: .milliseconds(50))
                        if model.pickingProp { return "open" }
                    }
                    return "FAIL the picker didn't open"
                }
                let before = model.plan?.items.count
                for _ in 0..<40 {
                    try? await Task.sleep(for: .milliseconds(50))
                    if model.plan?.items.count != before { return "added" }
                }
                return "FAIL nothing was added: \(model.notice ?? "no notice")"
            case "import":
                // The file the next import chooses, then the empty window's button or, with `scene`, a click on the Add list's row.
                StudioRoomScanPanel.queued = [args.count > 2 && args[1] == "scene" ? args.dropFirst(2).joined(separator: " ") : rest]
                guard args.count > 2, args[1] == "scene" else {
                    await model.importRoom(here: false)
                    return model.notice.map { "FAIL \($0)" } ?? model.news ?? "FAIL nothing said"
                }
                return "ready"
            case "refused":
                StudioRoomScanPanel.queued = [rest]
                await model.importRoom(here: false)
                return model.notice ?? "FAIL it was taken"
            case "news":
                return model.news ?? "-"
            case "picker":
                // The open picker as a PNG: it's a window of its own, which `snapshot` doesn't see.
                guard let view = NSApp.windows.first(where: { $0.isVisible && $0.className.contains("Popover") })?.contentView, let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds),
                      let out = ProcessInfo.processInfo.environment["VIXEN_UI_TEST_OUT"] else { return "FAIL no picker" }
                view.cacheDisplay(in: view.bounds, to: rep)
                try? rep.representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: out).appending(path: "\(rest).png"))
                return "\(Int(view.bounds.width))x\(Int(view.bounds.height))"
            case "prop":
                guard model.pickingProp else { return "FAIL the picker isn't open" }
                guard let found = await model.props(matching: ""), let preview = found.previews.first else { return "FAIL no 2D props" }
                let prop = preview.props.first { $0.title == rest }
                guard rest == "whole" || prop != nil else { return "FAIL no prop \(rest) in \(preview.props.map(\.title))" }
                model.pickingProp = false
                await model.add(piece: "prop", showing: Studio3DPropChoice(preview: preview.id, prop: prop?.propId, revision: found.revision))
                return model.notice.map { "FAIL \($0)" } ?? "added"
            case "command":
                // A display command as an agent gives it, here for editing the first 2D preview: `prop` in the arguments is a title.
                guard args.count == 3, var given = (try? JSONSerialization.jsonObject(with: Data(args[2].utf8))) as? [String: Any],
                      let found = await model.props(matching: ""), let preview = found.previews.first else { return "FAIL command <name> <arguments>" }
                if args[1].hasPrefix("preview_prop_") {
                    given["previewId"] = preview.id
                    given["expectedRevision"] = found.revision
                    if let title = given.removeValue(forKey: "prop") as? String { given["propId"] = preview.props.first { $0.title == title }?.propId }
                }
                return await model.run(args[1], given) == nil ? "FAIL \(model.notice ?? "refused")" : "done"
            case "shows":
                return (model.scene?.objects ?? []).filter { $0.kind == "panel" }.map { "\($0.name)=\($0.shows.map { "\($0.title):\($0.lights)" } ?? "gone")" }.joined(separator: " | ")
            case "beams":
                return (model.scene?.lights ?? []).filter { $0.beam != nil }.map { "\($0.name)=\(Int($0.beam ?? 0)),\(Int(($0.turn ?? 0).rounded())),\(Int(($0.tilt ?? -90).rounded()))" }.joined(separator: " | ")
            case "aim":
                model.aiming = model.selectedLights.map(\.id)
                let said = await pointer(["press3d"] + args.dropFirst())
                return model.aiming == nil ? said : "FAIL still aiming"
            case "drag", "handle", "drag3d", "raise", "press", "press3d":
                return await pointer(args)
            case "drop":
                // A piece from the Add list let go at a place on the plan. The drag itself belongs to the window server.
                guard args.count == 4, let x = Double(args[2]), let z = Double(args[3]), let plan = model.planView else { return "FAIL drop <piece> <x> <z>" }
                plan.drop(piece: args[1], at: plan.place([x, z]))
                return "dropped"
            case "allon":
                model.allOn = rest != "off"
                return rest
            case "undo", "redo":
                guard let canvas = model.canvas else { return "FAIL no canvas" }
                let redo = args.first == "redo"
                guard redo ? model.canRedo : model.canUndo else { return "FAIL off" }
                return canvas.window?.firstResponder?.tryToPerform(Selector((redo ? "redo:" : "undo:")), with: nil) == true ? "done" : "FAIL nothing took it"
            case "onscreen":
                guard let window = model.canvas?.window else { return "FAIL no window" }
                window.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
                window.level = .floating
                window.setFrameOrigin(NSPoint(x: 40, y: 40))
                window.orderFrontRegardless()
                try? await Task.sleep(for: .milliseconds(400))
                return window.occlusionState.contains(.visible) ? "visible" : "FAIL hidden"
            case "appearance":
                // What the window and everything in it but the canvas resolves to, for snapshots that draw materials wrong.
                guard let window = model.canvas?.window, let root = window.contentView else { return "FAIL no window" }
                var names = Set<String>()
                @MainActor func walk(_ view: NSView) {
                    if view === model.canvas { return }
                    names.insert(view.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? "dark" : "light")
                    for sub in view.subviews { walk(sub) }
                }
                walk(root)
                return names.sorted().joined(separator: ",") + " inspector=\(model.inspectorScheme)"
            case "picture":
                guard let view = model.view, let metal = model.canvas?.metal, let out = ProcessInfo.processInfo.environment["VIXEN_UI_TEST_OUT"] else { return "FAIL no view" }
                let size = metal.pixelSize
                let pixels = await Task.detached { view.readPixels() }.value
                guard pixels.count == Int(size.width) * Int(size.height) * 4, let provider = CGDataProvider(data: Data(pixels) as CFData),
                      let image = CGImage(width: Int(size.width), height: Int(size.height), bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: Int(size.width) * 4,
                                          space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
                                          provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent),
                      let png = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:]) else { return "FAIL no picture (\(pixels.count) bytes)" }
                try? png.write(to: URL(fileURLWithPath: out).appending(path: "\(rest).png"))
                var sums = [0, 0, 0]
                for i in stride(from: 0, to: pixels.count, by: 4) { for c in 0..<3 { sums[c] += Int(pixels[i + c]) } }
                return "mean=" + sums.map { String(format: "%.2f", Double($0) / Double(pixels.count / 4)) }.joined(separator: ",")
            default:
                return "FAIL unknown step"
            }
        }
    }

    /// Posts the mouse events of a click or drag to the canvas, through the window, so hit testing and all are real.
    private func pointer(_ args: [String]) async -> String {
        let numbers = args.compactMap(Double.init)
        let (dx, dy) = numbers.count == 2 ? (numbers[0], numbers[1]) : (0, numbers.last ?? 0)
        let item = model.plan?.items.first { args.count > 1 && $0.name == args[1] }
        let canvas: NSView
        var from: NSPoint
        var to: NSPoint
        switch args[0] {
        case "drag", "press":
            guard let plan = model.planView, let item else { return "FAIL no item" }
            canvas = plan
            // A room by its back left corner, clear of what's in it.
            let at = item.kind == "room" || item.kind == "model" ? [item.outline[0][0] + 0.35, item.outline[0][1] + 0.35] : item.at
            from = plan.place(at)
            to = plan.place([at[0] + dx, at[1] + dy])
        case "handle":
            guard let plan = model.planView, args.count > 1, let handle = plan.handles().first(where: { args[1] == "turn" ? $0.edges == nil : $0.edges == [args[1]] }) else { return "FAIL no handle" }
            canvas = plan
            let (a, b) = (plan.place([0, 0]), plan.place([dx, dy]))
            from = handle.point
            to = NSPoint(x: from.x + b.x - a.x, y: from.y + b.y - a.y)
        case "raise":
            guard let picture = model.canvas, let knob = picture.overlay.knob else { return "FAIL no knob" }
            canvas = picture
            from = knob
            to = NSPoint(x: knob.x, y: knob.y - dy)
        default:
            guard let picture = model.canvas, let item, let text = model.view?.outlines(ids: [item.id], widthPt: Float(picture.bounds.width)),
                  let lines = try? JSONDecoder().decode(StudioPreview3DOverlay.Outlines.self, from: Data(text.utf8)).lines, !lines.isEmpty else { return "FAIL no item" }
            canvas = picture
            let n = CGFloat(lines.count * 2)
            from = lines.reduce(NSPoint.zero) { NSPoint(x: $0.x + ($1[0] + $1[2]) / n, y: $0.y + ($1[1] + $1[3]) / n) }
            to = NSPoint(x: from.x + dx, y: from.y + dy)
        }
        guard let window = canvas.window else { return "FAIL no window" }
        guard canvas.bounds.contains(from) else { return "FAIL \(from) is out of sight" }
        (from, to) = (canvas.convert(from, to: nil), canvas.convert(to, to: nil))
        var events: [(NSEvent.EventType, NSPoint)] = [(.leftMouseDown, from)]
        if from != to { events += (1...6).map { (.leftMouseDragged, NSPoint(x: from.x + (to.x - from.x) * CGFloat($0) / 6, y: from.y + (to.y - from.y) * CGFloat($0) / 6)) } }
        events.append((.leftMouseUp, to))
        for (type, p) in events {
            guard let event = NSEvent.mouseEvent(with: type, location: p, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                                                 context: nil, eventNumber: 0, clickCount: 1, pressure: 1) else { continue }
            NSApp.postEvent(event, atStart: false)
            try? await Task.sleep(for: .milliseconds(25))
        }
        try? await Task.sleep(for: .milliseconds(500))
        return (model.notice.map { "FAIL \($0)" }) ?? "done"
    }
}

/// Everything that can go in a scene. A click puts it where it makes sense; dragging it onto the plan puts it there.
private struct StudioPreview3DAddList: View {
    let model: StudioPreview3DModel

    var body: some View {
        ScrollViewReader { list in
            ScrollView {
                VStack(alignment: .leading, spacing: 1) {
                    header("Your 2D Previews")
                    Button { model.pickingProp = true } label: { row("2D Prop…", "rectangle.on.rectangle.angled") }
                        .buttonStyle(.accessoryBar)
                        .help("Put a prop from your 2D preview, or all of them, in the scene as flat pictures with their live lights")
                        .accessibilityLabel("Add a 2D prop")
                        .popover(isPresented: Bindable(model).pickingProp, arrowEdge: .trailing) {
                            StudioPreview3DPropPicker(title: "Add a 2D Prop", whole: true, model: model) { choice in
                                model.pickingProp = false
                                Task { await model.add(piece: "prop", showing: choice) }
                            }
                        }
                        .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { if UITestHarness.isActive { model.addRows["prop"] = $0 } }
                        .id("prop")
                    header("Your Room")
                    Button { Task { await model.importRoom(here: true) } } label: { row("Scanned Room…", "viewfinder") }
                        .buttonStyle(.accessoryBar)
                        .help("Put in a room you scanned with an iPhone or iPad, exported as USDZ")
                        .accessibilityLabel("Add a scanned room")
                        .disabled(model.importing)
                        .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { if UITestHarness.isActive { model.addRows["scan"] = $0 } }
                        .id("scan")
                    ForEach(sections, id: \.0) { title, pieces in
                        header(title)
                        ForEach(pieces) { piece in
                            Button { Task { await model.add(piece: piece.id) } } label: { row(piece.title, piece.symbol) }
                            .buttonStyle(.accessoryBar)
                            .help(piece.help)
                            .accessibilityLabel("Add \(piece.title)")
                            .draggable(StudioPreview3DPlan.dragPrefix + piece.id)
                            .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { if UITestHarness.isActive { model.addRows[piece.id] = $0 } }
                            .id(piece.id)
                        }
                    }
                }
                .padding(.horizontal, StudioMetrics.spacingXS)
                .padding(.bottom, StudioMetrics.spacingS)
            }
            .onChange(of: model.addRow) { if let row = model.addRow { list.scrollTo(row, anchor: .center) } }
        }
        // The system draws a scroll view a little past its own edges, which at the window's smallest is past the window's.
        .padding(.vertical, 6)
        .disabled(model.readOnly)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Add to the scene")
    }

    private func header(_ title: String) -> some View {
        Text(title)
            .font(.caption.weight(.semibold))
            .foregroundStyle(.secondary)
            .padding(.top, StudioMetrics.spacingS)
            .padding(.leading, StudioMetrics.spacingS)
            .accessibilityAddTraits(.isHeader)
    }

    private func row(_ title: String, _ symbol: String) -> some View {
        HStack(spacing: 6) {
            Image(systemName: symbol).frame(width: 20)
            Text(title).lineLimit(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, StudioMetrics.spacingS)
        .padding(.vertical, 3)
        .contentShape(Rectangle())
    }

    private var sections: [(String, [Studio3DPiece])] {
        var out: [(String, [Studio3DPiece])] = []
        for piece in StudioPreview3DModel.pieces {
            if out.last?.0 == piece.section { out[out.count - 1].1.append(piece) } else { out.append((piece.section, [piece])) }
        }
        return out
    }
}
