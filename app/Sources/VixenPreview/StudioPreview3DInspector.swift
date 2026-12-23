import AppKit
import SwiftUI
import VixenBridge
import VixenKit

/// The scene's light and what's in it, or, with something chosen, that thing's sizes, colours and links.
struct StudioPreview3DInspector: View {
    let model: StudioPreview3DModel
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        Group {
            if model.editing, !model.selection.isEmpty {
                StudioPreview3DItemForm(model: model)
            } else {
                StudioPreview3DSceneForm(model: model)
            }
        }
        .formStyle(.grouped)
        .onChange(of: colorScheme, initial: true) { model.inspectorScheme = colorScheme == .dark ? "dark" : "light" }
    }
}

private struct StudioPreview3DSceneForm: View {
    let model: StudioPreview3DModel
    @State private var ambient = 0.0
    @State private var adjusting = false
    /// More rows than this are slow to lay out, and nobody reads them.
    private static let most = 200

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
                    if model.editing {
                        Picker("Lengths in", selection: Binding(get: { model.units }, set: { units in Task { await model.set(units: units) } })) {
                            Text("Feet and Inches").tag("feet")
                            Text("Metres").tag("metres")
                        }
                    }
                }
                .disabled(model.readOnly)
                Section {
                    ForEach((scene.lights ?? []).prefix(Self.most)) { light in
                        StudioPreview3DLightRow(title: light.name, lights: [light], model: model)
                    }
                    more(scene.lights?.count ?? 0)
                    if scene.lights?.isEmpty != false {
                        Text("This scene has no lights yet.").foregroundStyle(.secondary)
                    }
                } header: {
                    Text("Lights")
                } footer: {
                    Text("Each light shows the live colour of the element you link it to, in every sequence, whenever Live Output is on. The glow is an approximation, not a measurement of real brightness.")
                }
                if model.editing, let objects = scene.objects, !objects.isEmpty {
                    Section("Objects") {
                        ForEach(objects.prefix(Self.most)) { object in
                            Button { model.selection = [object.id] } label: {
                                Text(object.name)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .help("Choose \(object.name)")
                        }
                        more(objects.count)
                    }
                }
                if !scene.problems.isEmpty {
                    Section("Needs Attention") {
                        ForEach(Array(scene.problems.enumerated()), id: \.offset) { _, item in
                            Label(name(of: item.id).map { "\($0): \(item.problem)" } ?? item.problem, systemImage: "exclamationmark.triangle.fill").symbolRenderingMode(.multicolor)
                        }
                    }
                }
            }
        }
        .onAppear { ambient = model.scene?.ambient ?? 0 }
        .onChange(of: model.scene) { if !adjusting { ambient = model.scene?.ambient ?? 0 } }
    }

    private func name(of id: String?) -> String? {
        model.scene?.objects?.first { $0.id == id }?.name ?? model.scene?.lights?.first { $0.id == id }?.name
    }

    @ViewBuilder
    private func more(_ count: Int) -> some View {
        if count > Self.most {
            Text("And \(count - Self.most) more. Choose them in the plan.").font(.caption).foregroundStyle(.secondary)
        }
    }
}

/// What's chosen: one object, one light, or several things.
private struct StudioPreview3DItemForm: View {
    let model: StudioPreview3DModel

    var body: some View {
        let (objects, lights) = (model.selectedObjects, model.selectedLights)
        Form {
            if objects.count == 1, lights.isEmpty {
                StudioPreview3DObjectSections(object: objects[0], model: model).id(objects[0].id)
            } else if lights.count == 1, objects.isEmpty {
                StudioPreview3DNameSection(name: lights[0].name) { name in await model.change(lights: [["id": lights[0].id, "name": name]]) }
                    .id(lights[0].id)
            } else {
                Section { Text(summary(objects.count, lights.count)).font(.headline) }
            }
            if !lights.isEmpty {
                Section {
                    StudioPreview3DLightRow(title: "Shows", lights: lights, model: model)
                    StudioPreview3DBrightness(stored: lights[0].brightness ?? 1, help: "How brightly it lights what's around it. A string light is near the left, a room bulb in the middle") { brightness in
                        await model.change(lights: lights.map { ["id": $0.id, "brightness": brightness] })
                    }
                    .id(lights.map(\.id))
                    StudioPreview3DLength(title: "Bulb size", metres: (lights[0].radius ?? 0.05) * 2, units: model.units, least: 0.01, most: 4) { size in
                        await model.change(lights: lights.map { ["id": $0.id, "radius": size / 2] })
                    }
                    StudioPreview3DBeam(lights: lights, model: model)
                    if lights.count == 1, objects.isEmpty, let at = lights[0].position {
                        StudioPreview3DPosition(position: at, units: model.units, height: "Height") { at in await model.change(lights: [["id": lights[0].id, "position": at]]) }
                    }
                } header: {
                    Text(lights.count == 1 ? "Light" : "\(lights.count) Lights")
                } footer: {
                    Text((lights.count > 1 ? "Linked to a group, these lights take its elements one each, in order. " : "") + "A bigger bulb gives softer shadows.")
                }
            }
            Section {
                HStack {
                    Button("Turn Left", systemImage: "rotate.left") { Task { await model.turnSelection(by: 90) } }
                    Button("Turn Right", systemImage: "rotate.right") { Task { await model.turnSelection(by: -90) } }
                    Spacer()
                    if model.selection.count > 1 {
                        if grouped(objects, lights) {
                            Button("Ungroup") { Task { await model.arrange("ungroup", Array(model.selection)) } }
                                .help("Choose and move each on its own")
                        } else {
                            Button("Group") { Task { await model.arrange("group", Array(model.selection)) } }
                                .help("Choose and move them together")
                        }
                    }
                }
                .labelStyle(.iconOnly)
                HStack {
                    Button("Duplicate") { Task { await model.duplicateSelection() } }
                        .help("Make a copy beside it (⌘D)")
                    Spacer()
                    Button("Delete", role: .destructive) { Task { await model.removeSelection() } }
                        .help("Take it out of the scene (⌫)")
                }
            }
        }
        .disabled(model.readOnly)
    }

    private func summary(_ objects: Int, _ lights: Int) -> String {
        [objects > 0 ? (objects == 1 ? "1 object" : "\(objects) objects") : nil, lights > 0 ? (lights == 1 ? "1 light" : "\(lights) lights") : nil].compactMap { $0 }.joined(separator: " and ")
    }

    private func grouped(_ objects: [Studio3DScene.Object], _ lights: [Studio3DScene.Light]) -> Bool {
        let groups = Set(objects.map(\.group) + lights.map(\.group))
        return groups.count == 1 && groups.first != .some(nil)
    }
}

private struct StudioPreview3DNameSection: View {
    let name: String
    let rename: (String) async -> Void
    @State private var draft = ""
    @FocusState private var typing: Bool

    var body: some View {
        Section {
            TextField("Name", text: $draft)
                .focused($typing)
                .onSubmit(commit)
                .onChange(of: typing) { if !typing { commit() } }
                .onChange(of: name, initial: true) { draft = name }
        }
    }

    private func commit() {
        let wanted = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !wanted.isEmpty, wanted != name else {
            draft = name
            return
        }
        Task { await rename(wanted) }
    }
}

private struct StudioPreview3DObjectSections: View {
    let object: Studio3DScene.Object
    let model: StudioPreview3DModel

    private static let parts = [("front", "Front Wall"), ("back", "Back Wall"), ("left", "Left Wall"), ("right", "Right Wall"), ("floor", "Floor"), ("ceiling", "Ceiling")]

    var body: some View {
        StudioPreview3DNameSection(name: object.name) { name in await change(["name": name]) }
        if object.kind == "panel" {
            Section {
                StudioPreview3DPanelRow(panel: object, model: model)
                StudioPreview3DBrightness(stored: object.brightness ?? 1, help: "How strongly its lights shine on what's around it. The middle is usual") { await change(["brightness": $0]) }
            } header: {
                Text("2D Prop")
            } footer: {
                Text("Its lights, shape and links are the 2D preview's, and follow what you change there. Where it is in this scene is up to you.")
            }
        }
        if object.kind == "model" {
            Section {
                LabeledContent("Triangles", value: object.model?.triangles.map { $0.formatted() } ?? "Unknown")
            } header: {
                Text("Room Scan")
            } footer: {
                Text("One piece, as it was scanned. Your lights shine on it and it casts shadows. It keeps its proportions when it's resized, and takes along what's in it when it's moved.")
            }
        }
        if let size = object.size, size.count == 3 {
            Section(object.kind == "room" ? "Size Inside" : "Size") {
                length("Width", size, 0)
                if object.kind != "panel" { length(object.kind == "opening" ? "Goes through" : "Depth", size, 2) }
                length(["floor", "ceiling", "ground"].contains(object.kind) ? "Thickness" : "Height", size, 1)
            }
        }
        if let at = object.position, at.count == 3 {
            Section("Position") {
                StudioPreview3DPosition(position: at, units: model.units, height: "Off the floor") { to in
                    let by = zip(to, at).map { $0 - $1 }
                    await model.arrange("move", [object.id], ["by": by])
                }
                StudioPreview3DDegrees(degrees: object.rotation?[1] ?? 0) { to in
                    await model.arrange("turn", [object.id], ["degrees": to - (object.rotation?[1] ?? 0)])
                }
                if object.kind == "panel" {
                    // Back is away from the way it faces: 90 lies on the floor, -90 hangs under a ceiling.
                    StudioPreview3DDegrees(title: "Leans back", degrees: -(object.rotation?[0] ?? 0)) { to in
                        await change(["rotation": [-to, object.rotation?[1] ?? 0, object.rotation?[2] ?? 0]])
                    }
                }
            }
        }
        if object.kind != "opening", object.kind != "panel", object.kind != "model" {
            Section("Colour") {
                StudioPreview3DPaint(title: object.kind == "room" ? "Walls" : object.kind == "tree" ? "Leaves" : "Colour", hex: object.color ?? "#A8A29A") { await change(["color": $0]) }
                if object.kind == "room" {
                    StudioPreview3DPaint(title: "Floor", hex: object.floorColor ?? "#8A6B4A") { await change(["floorColor": $0]) }
                    StudioPreview3DPaint(title: "Ceiling", hex: object.ceilingColor ?? "#E8E6E0") { await change(["ceilingColor": $0]) }
                }
            }
        }
        if object.kind == "room" {
            Section("Parts") {
                ForEach(Self.parts, id: \.0) { id, title in
                    Toggle(title, isOn: Binding(get: { object.without?.contains(id) != true }, set: { on in
                        let without = (object.without ?? []).filter { $0 != id } + (on ? [] : [id])
                        Task { await change(["without": without]) }
                    }))
                }
            }
        }
    }

    private func change(_ fields: [String: Any]) async {
        await model.change(objects: [fields.merging(["id": object.id]) { a, _ in a }])
    }

    private func length(_ title: String, _ size: [Double], _ axis: Int) -> some View {
        StudioPreview3DLength(title: title, metres: size[axis], units: model.units, least: 0.01, most: 1000) { metres in
            var next = size
            next[axis] = metres
            await model.arrange("resize", [object.id], ["size": next])
        }
    }
}

/// A length someone can type as they'd say it: 5' 6", 66 in, 1.7 m.
private struct StudioPreview3DLength: View {
    let title: String
    let metres: Double
    let units: String
    var least = -1000.0
    var most = 1000.0
    let change: (Double) async -> Void
    @State private var draft = ""
    @FocusState private var typing: Bool

    private var text: String { studio3dLengthText(metres: metres, units: units) }

    var body: some View {
        TextField(title, text: $draft)
            .multilineTextAlignment(.trailing)
            .focused($typing)
            .onSubmit(commit)
            .onChange(of: typing) { if !typing { commit() } }
            .onChange(of: text, initial: true) { draft = text }
            .help(units == "metres" ? "Such as 1.7, 170 cm or 5' 6\"" : "Such as 5' 6\", 66 in or 1.7 m")
    }

    private func commit() {
        guard draft != text else { return }
        guard let typed = studio3dParseLength(text: draft, units: units), typed >= least, typed <= most else {
            NSSound.beep()
            draft = text
            return
        }
        // The same length typed another way still reads as the window writes it.
        draft = studio3dLengthText(metres: typed, units: units)
        Task { await change(typed) }
    }
}

private struct StudioPreview3DPosition: View {
    let position: [Double]
    let units: String
    let height: String
    let change: ([Double]) async -> Void

    var body: some View {
        axis(height, 1)
        axis("Left to right", 0)
        axis("Back to front", 2)
    }

    private func axis(_ title: String, _ axis: Int) -> some View {
        StudioPreview3DLength(title: title, metres: position[axis], units: units) { metres in
            var next = position
            next[axis] = metres
            await change(next)
        }
    }
}

private struct StudioPreview3DDegrees: View {
    var title = "Turned"
    let degrees: Double
    var range = -720.0...720.0
    let change: (Double) async -> Void
    @State private var draft = 0.0
    @FocusState private var typing: Bool

    var body: some View {
        LabeledContent(title) {
            HStack(spacing: 2) {
                TextField(title, value: $draft, format: .number.precision(.fractionLength(0...1)))
                    .labelsHidden()
                    .multilineTextAlignment(.trailing)
                    .focused($typing)
                    .onSubmit(commit)
                    .onChange(of: typing) { if !typing { commit() } }
                    .accessibilityLabel("\(title), in degrees")
                Text("°").accessibilityHidden(true)
            }
        }
        // Never "-0".
        .onChange(of: degrees, initial: true) { draft = degrees == 0 ? 0 : degrees }
    }

    private func commit() {
        guard draft != degrees else { return }
        guard abs(draft - degrees) <= 360, range.contains(draft) else {
            NSSound.beep()
            draft = degrees
            return
        }
        Task { await change(draft) }
    }
}

/// A colour, kept once the picker has been still for a moment, so one choice is one Undo step.
private struct StudioPreview3DPaint: View {
    let title: String
    let hex: String
    let change: (String) async -> Void
    @State private var color = Color.gray
    @State private var settling: Task<Void, Never>?

    var body: some View {
        ColorPicker(title, selection: Binding(get: { color }, set: { picked in
            color = picked
            settling?.cancel()
            settling = Task {
                try? await Task.sleep(for: .milliseconds(350))
                guard !Task.isCancelled, let wanted = Self.hex(picked), wanted != hex.uppercased() else { return }
                await change(wanted)
            }
        }), supportsOpacity: false)
        .onChange(of: hex, initial: true) { color = Self.color(hex) }
    }

    private static func color(_ hex: String) -> Color {
        let n = Int(hex.dropFirst(), radix: 16) ?? 0xA8A29A
        return Color(.sRGB, red: Double(n >> 16 & 255) / 255, green: Double(n >> 8 & 255) / 255, blue: Double(n & 255) / 255)
    }

    private static func hex(_ color: Color) -> String? {
        guard let c = NSColor(color).usingColorSpace(.sRGB) else { return nil }
        let parts = [c.redComponent, c.greenComponent, c.blueComponent].map { Int((min(max($0, 0), 1) * 255).rounded()) }
        return String(format: "#%02X%02X%02X", parts[0], parts[1], parts[2])
    }
}

/// From a string light to a floodlight. The scale is square, as brightness looks.
private struct StudioPreview3DBrightness: View {
    let stored: Double
    let help: String
    let change: (Double) async -> Void
    @State private var level = 0.0

    var body: some View {
        Slider(value: $level, in: 0...2) {
            Text("Brightness")
        } onEditingChanged: { editing in
            guard !editing, abs(level - stored.squareRoot()) > 0.001 else { return }
            let brightness = (level * level * 1000).rounded() / 1000
            Task { await change(brightness) }
        }
        .help(help)
        .onChange(of: stored, initial: true) { level = stored.squareRoot() }
    }
}

/// Whether lights shine all round or one way, how wide, and where to. Several take the same.
private struct StudioPreview3DBeam: View {
    let lights: [Studio3DScene.Light]
    let model: StudioPreview3DModel

    var body: some View {
        let light = lights[0]
        Picker("Shines", selection: Binding(get: { light.beam != nil }, set: { on in Task { await change(["beam": on ? 45 : 0]) } })) {
            Text("All Round").tag(false)
            Text("In a Beam").tag(true)
        }
        .help("A bulb shines all round; a spotlight, downlight or floodlight in a beam")
        if let beam = light.beam {
            StudioPreview3DDegrees(title: "Beam width", degrees: beam, range: 5...170) { await change(["beam": $0]) }
                .help("From 5°, a narrow spot, to 170°, a wide flood")
            // Its own identity: with the lights' alone it would be the brightness slider's too, and one is drawn as the other.
            StudioPreview3DTilt(stored: light.tilt ?? -90) { await change(["tilt": $0]) }
                .id(["tilt"] + lights.map(\.id))
            // Straight up or down, a turn changes nothing.
            if abs(light.tilt ?? -90) < 89.5 {
                StudioPreview3DDegrees(degrees: light.turn ?? 0) { await change(["turn": $0]) }
            }
            Button(model.aiming == nil ? "Point At…" : "Click in the Picture…") { model.aiming = model.aiming == nil ? lights.map(\.id) : nil }
                .help("Then click in the picture where the light should shine")
        }
    }

    private func change(_ fields: [String: Any]) async {
        await model.change(lights: lights.map { fields.merging(["id": $0.id]) { a, _ in a } })
    }
}

/// From straight down to straight up.
private struct StudioPreview3DTilt: View {
    let stored: Double
    let change: (Double) async -> Void
    @State private var tilt = -90.0

    var body: some View {
        Slider(value: $tilt, in: -90...90) {
            Text("Points")
        } minimumValueLabel: {
            Image(systemName: "arrow.down").accessibilityLabel("Down")
        } maximumValueLabel: {
            Image(systemName: "arrow.up").accessibilityLabel("Up")
        } onEditingChanged: { editing in
            guard !editing, abs(tilt - stored) > 0.4 else { return }
            Task { await change(tilt.rounded()) }
        }
        .accessibilityValue("\(Int(tilt.rounded())) degrees")
        .help("Left points down, the middle level, right up")
        .onChange(of: stored, initial: true) { tilt = stored }
    }
}

/// The 2D prop a panel shows, and the button that changes it.
private struct StudioPreview3DPanelRow: View {
    let panel: Studio3DScene.Object
    let model: StudioPreview3DModel
    @State private var picking = false

    var body: some View {
        let title = panel.shows?.title ?? "Prop is gone"
        LabeledContent("Shows") {
            Button { picking = true } label: { Text(title).lineLimit(1).truncationMode(.middle) }
                .help(panel.shows.map { "\($0.title), \($0.lights.formatted()) lights, from \($0.preview ?? "a 2D preview"). Click to change." } ?? "It's no longer in the 2D preview. Click to choose another.")
                .accessibilityLabel("Shows \(title)")
                .popover(isPresented: $picking, arrowEdge: .leading) {
                    StudioPreview3DPropPicker(title: "Show Another 2D Prop", whole: false, model: model) { choice in
                        picking = false
                        Task { await model.show(choice, in: panel.id) }
                    }
                }
        }
    }
}

/// Finds a prop of the 2D previews. Rust searches and says how many there are.
struct StudioPreview3DPropPicker: View {
    let title: String
    /// Whether all of a preview can be chosen at once.
    let whole: Bool
    let model: StudioPreview3DModel
    let choose: (Studio3DPropChoice) -> Void
    @State private var search = ""
    @State private var found: Studio3DProps?
    @FocusState private var searching: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: StudioMetrics.spacingS) {
            Text(title).font(.headline)
            TextField("Search props", text: $search)
                .textFieldStyle(.roundedBorder)
                .focused($searching)
                .onSubmit { if let preview = found?.previews.first(where: { !$0.props.isEmpty }) { pick(preview, preview.props[0]) } }
            List {
                ForEach((found?.previews ?? []).filter { $0.total > 0 }) { preview in
                    Section(preview.title) {
                        if whole, search.isEmpty {
                            row("Whole Preview", "\(preview.total == 1 ? "1 prop" : "\(preview.total.formatted()) props"), laid out as in 2D") { pick(preview, nil) }
                        }
                        ForEach(preview.props) { prop in
                            row(prop.title, [prop.kind == prop.title ? nil : prop.kind, prop.lights == 1 ? "1 light" : "\(prop.lights.formatted()) lights"].compactMap { $0 }.joined(separator: " · ")) { pick(preview, prop) }
                        }
                        if preview.total > preview.props.count {
                            Text("Showing \(preview.props.count) of \(preview.total.formatted()). Search to narrow it down.").font(.caption).foregroundStyle(.secondary)
                        }
                    }
                }
            }
            .overlay {
                if let found, found.previews.allSatisfy({ $0.total == 0 }) {
                    Text(search.isEmpty ? "Your 2D previews have no props with lights yet." : "Nothing matches")
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .padding()
                }
            }
        }
        .padding(StudioMetrics.spacingM)
        .frame(width: 320, height: 380)
        // The scene changes with the display, whose props these are.
        .task(id: [search, "\(model.changes)"]) { found = await model.props(matching: search) }
        .onAppear { searching = true }
    }

    private func pick(_ preview: Studio3DProps.Preview, _ prop: Studio3DProps.Prop?) {
        choose(Studio3DPropChoice(preview: preview.id, prop: prop?.propId, revision: found?.revision ?? 0))
    }

    private func row(_ title: String, _ detail: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            VStack(alignment: .leading) {
                Text(title).lineLimit(1)
                Text(detail).font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// The element some lights show, and the button that changes it.
private struct StudioPreview3DLightRow: View {
    let title: String
    let lights: [Studio3DScene.Light]
    let model: StudioPreview3DModel
    @State private var picking = false

    private var link: String {
        let names = Set(lights.map(\.elementName))
        if lights.count > 1, names.count > 1 { return "\(lights.filter { $0.elementId != nil }.count) of \(lights.count) linked" }
        return lights[0].elementName ?? (lights[0].elementId == nil ? "Not linked" : "Element is gone")
    }

    private var chosen: Bool { lights.count == 1 && model.selection.contains(lights[0].id) && title == lights[0].name }

    var body: some View {
        LabeledContent {
            Button { picking = true } label: {
                Text(link)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            .help(lights[0].elementName.map { "Shows the colour of \($0). Click to change." } ?? "Choose the element or group whose colour it shows")
            .accessibilityLabel("Link \(lights.count == 1 ? lights[0].name : "\(lights.count) lights"): \(link)")
            .disabled(model.readOnly)
            .popover(isPresented: $picking, arrowEdge: .leading) {
                StudioPreview3DElementPicker(lights: lights, model: model) { picking = false }
            }
        } label: {
            Text(title)
                .fontWeight(chosen ? .semibold : .regular)
                .foregroundStyle(chosen ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
        }
    }
}

/// Finds an element or group by name. Rust searches; at most 100 rows come back.
private struct StudioPreview3DElementPicker: View {
    let lights: [Studio3DScene.Light]
    let model: StudioPreview3DModel
    let done: () -> Void
    @State private var search = ""
    @State private var found: Studio3DElements?
    @FocusState private var searching: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: StudioMetrics.spacingS) {
            Text("Link \(lights.count == 1 ? lights[0].name : "\(lights.count) lights")").font(.headline)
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
                        if lights.count == 1, element.id == lights[0].elementId { Image(systemName: "checkmark").accessibilityLabel("Linked") }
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
                if lights.contains(where: { $0.elementId != nil }) { Button("Unlink") { choose(nil) } }
            }
        }
        .padding(StudioMetrics.spacingM)
        .frame(width: 320, height: 360)
        .task(id: search) { found = await model.elements(matching: search) }
        .onAppear { searching = true }
    }

    private func choose(_ element: String?) {
        done()
        Task { await model.link(lights: lights.map(\.id), to: element) }
    }
}
