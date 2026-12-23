import AppKit
import SwiftUI
import VixenBridge
import VixenKit

/// The 3D Preview window: a second way to watch the show, where its lights shine on walls, floors and yards. The 2D previews
/// stay the main ones. Scenes, linking and the light itself are in Rust (`studio_scene3d.rs`; `studio/PREVIEW-3D-DESIGN.md`).
struct StudioPreview3DWindow: View {
    @Environment(AppModel.self) private var app
    @State private var model = StudioPreview3DModel()
    @State private var showInspector = true
    @State private var naming: Naming?
    @State private var draft = ""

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

    private var picture: some View {
        ZStack {
            StudioPreview3DCanvasView(model: model) { openView() }
            if model.loaded, model.scene == nil {
                empty
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(.background)
            }
        }
        .frame(minWidth: 420, minHeight: 360)
        .safeAreaInset(edge: .bottom, spacing: 0) { notices }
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
            Button { showInspector.toggle() } label: { Label("Lights", systemImage: "sidebar.trailing") }
                .help(showInspector ? "Hide the light list" : "Show the light list")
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
            Text("A 3D scene shows how your lights fill a room or a yard while a sequence plays. Start from one of these, then link its lights to your elements. Your previews and sequences don't change.")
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
        }
    }

    // MARK: Test hook

    /// `{ "action": "hook", "name": "studio.preview3d", "path": [...] }`: `state`; `create <starter>`; `link <light> <element>`;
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
                await model.link(light: light.id, to: element.id)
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
}

/// The scene's room light and its lights, each with the element it shows.
private struct StudioPreview3DInspector: View {
    let model: StudioPreview3DModel
    @State private var ambient = 0.0
    @State private var adjusting = false
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        Form {
            if let scene = model.scene {
                Section("Room Light") {
                    Slider(value: $ambient, in: 0...1) {
                        Text("With every light off")
                    } minimumValueLabel: {
                        Image(systemName: "moon").accessibilityLabel("Dark")
                    } maximumValueLabel: {
                        Image(systemName: "sun.max").accessibilityLabel("Bright")
                    } onEditingChanged: { editing in
                        adjusting = editing
                        if !editing { Task { await model.set(ambient: ambient) } }
                    }
                    .labelsHidden()
                    .accessibilityLabel("Room light with every light off")
                    .help("How bright the scene is with every light off")
                    .onChange(of: ambient) { if adjusting { model.view?.previewAmbient(ambient: Float(ambient)) } }
                    Toggle("Night sky", isOn: Binding(get: { scene.sky == "night" }, set: { on in Task { await model.set(nightSky: on) } }))
                }
                .disabled(model.readOnly)
                Section {
                    ForEach(scene.lights ?? []) { light in
                        StudioPreview3DLightRow(light: light, model: model)
                    }
                    if scene.lights?.isEmpty != false {
                        Text("This scene has no lights yet.").foregroundStyle(.secondary)
                    }
                } header: {
                    Text("Lights")
                } footer: {
                    Text("Each light shows the live colour of the element you link it to, in every sequence, whenever Live Output is on. The glow is an approximation, not a measurement of real brightness.")
                }
                if !scene.problems.isEmpty {
                    Section("Needs Attention") {
                        ForEach(Array(scene.problems.enumerated()), id: \.offset) { _, item in
                            Label(item.problem, systemImage: "exclamationmark.triangle.fill").symbolRenderingMode(.multicolor)
                        }
                    }
                }
            }
        }
        .formStyle(.grouped)
        .onAppear { ambient = model.scene?.ambient ?? 0 }
        .onChange(of: colorScheme, initial: true) { model.inspectorScheme = colorScheme == .dark ? "dark" : "light" }
        .onChange(of: model.scene) { if !adjusting { ambient = model.scene?.ambient ?? 0 } }
    }
}

private struct StudioPreview3DLightRow: View {
    let light: Studio3DScene.Light
    let model: StudioPreview3DModel
    @State private var picking = false

    private var link: String {
        light.elementName ?? (light.elementId == nil ? "Not linked" : "Element is gone")
    }

    var body: some View {
        LabeledContent {
            Button { picking = true } label: {
                Text(link)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            .help(light.elementName.map { "Shows the colour of \($0). Click to change." } ?? "Choose the element or group whose colour it shows")
            .accessibilityLabel("Link \(light.name): \(link)")
            .disabled(model.readOnly)
            .popover(isPresented: $picking, arrowEdge: .leading) {
                StudioPreview3DElementPicker(light: light, model: model) { picking = false }
            }
        } label: {
            Text(light.name)
                .fontWeight(model.selectedLight == light.id ? .semibold : .regular)
                .foregroundStyle(model.selectedLight == light.id ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
        }
    }
}

/// Finds an element or group by name. Rust searches; at most 100 rows come back.
private struct StudioPreview3DElementPicker: View {
    let light: Studio3DScene.Light
    let model: StudioPreview3DModel
    let done: () -> Void
    @State private var search = ""
    @State private var found: Studio3DElements?
    @FocusState private var searching: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: StudioMetrics.spacingS) {
            Text("Link \(light.name)").font(.headline)
            TextField("Search elements and groups", text: $search)
                .textFieldStyle(.roundedBorder)
                .focused($searching)
                .onSubmit { if let first = found?.items.first { choose(first.id) } }
            List(found?.items ?? []) { element in
                Button { choose(element.id) } label: {
                    HStack {
                        VStack(alignment: .leading) {
                            Text(element.name).lineLimit(1)
                            Text([element.parent, element.lights == 1 ? "1 light" : "\(element.lights.formatted()) lights"].compactMap { $0 }.joined(separator: " · "))
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                        Spacer()
                        if element.id == light.elementId { Image(systemName: "checkmark").accessibilityLabel("Linked") }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            .overlay {
                if let found, found.items.isEmpty { Text("Nothing matches").foregroundStyle(.secondary) }
            }
            HStack {
                if let found, found.total > found.items.count {
                    Text("Showing \(found.items.count) of \(found.total.formatted()). Search to narrow it down.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                if light.elementId != nil { Button("Unlink") { choose(nil) } }
            }
        }
        .padding(StudioMetrics.spacingM)
        .frame(width: 320, height: 360)
        .task(id: search) { found = await model.elements(matching: search) }
        .onAppear { searching = true }
    }

    private func choose(_ element: String?) {
        done()
        Task { await model.link(light: light.id, to: element) }
    }
}
