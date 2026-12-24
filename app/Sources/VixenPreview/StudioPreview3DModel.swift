import AppKit
import Observation
import StudioAgent
import UniformTypeIdentifiers
import VixenBridge
import VixenKit

/// One row of `studio3dList`.
struct Studio3DSceneRow: Decodable, Identifiable, Equatable, Sendable {
    let id: String
    let name: String
}

private struct Studio3DList: Decodable, Sendable {
    let items: [Studio3DSceneRow]
    let problem: String?
    let readOnly: Bool
}

/// What the window shows of a scene; the rest stays in Rust.
struct Studio3DScene: Decodable, Equatable, Sendable {
    /// Lengths in metres; `position` is the middle of its base.
    struct Object: Decodable, Identifiable, Equatable, Sendable {
        let id: String
        let name: String
        let kind: String?
        let group: String?
        let position: [Double]?
        let size: [Double]?
        let rotation: [Double]?
        let color: String?
        let floorColor: String?
        let ceilingColor: String?
        let without: [String]?
        /// A panel's: how strongly it shines, and the 2D prop it shows, or nil once that's gone.
        let brightness: Double?
        let shows: Shows?
        /// A room scan's triangles, which are in a file of their own.
        let model: Scan?
    }
    struct Scan: Decodable, Equatable, Sendable {
        let triangles: Int?
    }
    struct Shows: Decodable, Equatable, Sendable {
        let title: String
        let kind: String
        let preview: String?
        let lights: Int
    }
    struct Light: Decodable, Identifiable, Equatable, Sendable {
        let id: String
        let name: String
        let group: String?
        let position: [Double]?
        let radius: Double?
        let brightness: Double?
        let elementId: String?
        let elementName: String?
        /// A spotlight's whole width, and which way it points, in degrees. No beam shines all round.
        let beam: Double?
        let turn: Double?
        let tilt: Double?
    }
    struct SavedView: Decodable, Identifiable, Equatable, Sendable {
        let id: String
        let name: String
    }
    struct Problem: Decodable, Equatable, Sendable {
        let id: String?
        let problem: String
    }
    let id: String
    let name: String
    let ambient: Double?
    let sky: String?
    let units: String?
    let objects: [Object]?
    let lights: [Light]?
    let cameras: [SavedView]?
    let problems: [Problem]
}

/// The scene from above, from Rust (`Studio3dView.plan`). Points are x and z in metres.
struct Studio3DPlan: Decodable, Equatable, Sendable {
    struct Item: Decodable, Identifiable, Equatable, Sendable {
        let id: String
        let name: String
        let kind: String
        let group: String?
        let at: [Double]
        let yaw: Double
        let outline: [[Double]]
        let inside: [[Double]]?
        /// Where a spotlight shines, and which way when that isn't straight up or down.
        let beam: [[Double]]?
        let points: [Double]?
        /// A room scan's walls and furniture, as lines `[x, z, x, z]`.
        let section: [[Double]]?
        let round: Bool
        let text: String
        let label: String
    }
    let items: [Item]
    let bounds: [Double]?
    let grid: Double
    let units: String
}

/// What a drag would do, as it goes.
private struct Studio3DArranging: Decodable {
    let guides: [[Double]]
    let text: String
}

/// What the pointer is on.
struct Studio3DPick: Decodable {
    let id: String
    let ids: [String]
    let point: [Double]?
}

/// Something the Add list puts in.
struct Studio3DPiece: Decodable, Identifiable {
    let id: String
    let title: String
    let symbol: String
    let section: String
    let help: String
}

/// An element or group a light can show.
struct Studio3DElement: Decodable, Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let parent: String?
    let lights: Int
}

struct Studio3DElements: Decodable, Sendable {
    let items: [Studio3DElement]
    let total: Int
}

/// The 2D previews' props a scene can show. Their numbers only hold at this revision of the display.
struct Studio3DProps: Decodable, Sendable {
    struct Preview: Decodable, Identifiable, Sendable {
        let id: String
        let title: String
        let total: Int
        let props: [Prop]
    }
    struct Prop: Decodable, Identifiable, Sendable {
        let propId: Int
        let title: String
        let kind: String
        let lights: Int
        var id: Int { propId }
    }
    let revision: Int
    let previews: [Preview]
}

/// A 2D prop someone chose, or with no `prop` the whole preview.
struct Studio3DPropChoice {
    let preview: String
    let prop: Int?
    let revision: Int
}

private struct Studio3DHistory: Decodable, Sendable {
    let undo: String?
    let redo: String?
}

struct Studio3DLightItem: Decodable, Equatable {
    let id: String
    let label: String
    let x: Double
    let y: Double
    let size: Double
}

/// Told on whichever thread changed the scenes or the display, inside the change.
private final class Studio3DChangeListener: Studio3dListener, @unchecked Sendable {
    private weak var model: StudioPreview3DModel?
    init(_ model: StudioPreview3DModel) { self.model = model }
    func changed() {
        Task { @MainActor [weak model] in model?.changed() }
    }
}

private struct Studio3DFailure: Error, Sendable {
    let text: String
    nonisolated init(_ error: Error) {
        if case FfiError.Failed(let message) = error { text = message } else { text = "\(error)" }
    }
}

/// What came of importing a scanned room.
private struct Studio3DImport: Decodable {
    let kind: String
    let sceneId: String
    let ids: [String]
    let walls: Int
    let openings: Int
    let furniture: Int
    let notes: [String]

    /// What's there now, and what's next.
    var summary: String {
        func many(_ n: Int, _ one: String, _ more: String) -> String { n == 1 ? "1 \(one)" : "\(n) \(more)" }
        let what = kind == "scan" ? "The scan is in the scene as one piece."
            : "Imported \(many(walls, "wall", "walls")), \(many(openings, "door or window", "doors and windows")) and \(many(furniture, "piece of furniture", "pieces of furniture"))."
        return ([what] + notes + ["Next, add your lights and link them."]).joined(separator: " ")
    }
}

/// Asks for a scan. A UI test puts its answer in `queued` instead.
@MainActor
enum StudioRoomScanPanel {
    static var queued: [String] = []

    static func choose(for window: NSWindow?) async -> String? {
        if UITestHarness.isActive { return queued.isEmpty ? nil : queued.removeFirst() }
        let panel = NSOpenPanel()
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.message = "Choose a room you scanned with an iPhone or iPad. In the scanning app, export it as USDZ."
        panel.prompt = "Import"
        panel.allowedContentTypes = ["usdz", "usd", "usda", "usdc"].compactMap { UTType(filenameExtension: $0) }
        let response = if let window { await panel.beginSheetModal(for: window) } else { panel.runModal() }
        return response == .OK ? panel.url?.path : nil
    }
}

/// The 3D Preview window's state. Every edit is a `preview3d_*` command, the one agents use, so an agent's changes show here at
/// once and both are on the profile's shared undo history.
@MainActor @Observable
final class StudioPreview3DModel {
    /// The scenes a new one can start from, in plain words.
    static let starters: [(id: String, title: String, symbol: String)] = [
        ("two_rooms", "Two Rooms", "square.split.2x1"),
        ("one_room", "One Room", "square"),
        ("house", "House and Yard", "house"),
        ("empty", "Empty", "cube.transparent"),
    ]
    private static let lastSceneKey = "studio.preview3d.scene"

    private(set) var loaded = false
    private(set) var scenes: [Studio3DSceneRow] = []
    private(set) var scene: Studio3DScene?
    private(set) var readOnly = false
    /// Why the scenes file couldn't be used, or what went wrong last.
    private(set) var fileProblem: String?
    private(set) var notice: String?
    /// How an import went, until the next edit.
    private(set) var news: String?
    /// A scan is being read.
    private(set) var importing = false
    private(set) var undoLabel: String?
    private(set) var redoLabel: String?
    private(set) var working = false
    /// The objects and lights chosen in the plan, the picture or the list.
    var selection: Set<String> = [] {
        didSet { if selection != oldValue { selectionChanged() } }
    }
    /// The scene from above, a drag included.
    private(set) var plan: Studio3DPlan?
    /// Where a drag has lined something up, `[x, z, x, z]`, and what it says about itself.
    private(set) var guides: [[Double]] = []
    private(set) var dragText = ""
    /// The Add list and the plan are showing.
    var editing = UserDefaults.standard.bool(forKey: StudioPreview3DModel.editingKey) {
        didSet {
            UserDefaults.standard.set(editing, forKey: Self.editingKey)
            if !editing { aiming = nil }
            canvas?.overlayChanged()
        }
    }
    /// Every light on, whatever the show does, to see where they shine. A new scene, with nothing linked yet, starts so.
    var allOn = false {
        didSet { view?.setAllOn(on: allOn) }
    }
    private static let editingKey = "studio.preview3d.editing"
    static let pieces: [Studio3DPiece] = (try? JSONDecoder().decode([Studio3DPiece].self, from: Data(studio3dPieces().utf8))) ?? []

    /// The inspector's own appearance, for the test hook.
    @ObservationIgnored var inspectorScheme = "-"
    /// Where the Add list's rows are, for the test hook.
    @ObservationIgnored var addRows: [String: CGRect] = [:]
    /// A row of the Add list the test hook wants in sight before it clicks it.
    var addRow: String?
    /// The next click in the picture is where these lights point.
    var aiming: [String]? {
        didSet { canvas?.aimingChanged() }
    }
    /// The picker of 2D props is open.
    var pickingProp = false
    /// Counts what the listener heard, so an open picker reads the 2D props again.
    private(set) var changes = 0
    @ObservationIgnored private(set) var core: VixenCore?
    @ObservationIgnored private(set) var view: Studio3dView?
    @ObservationIgnored weak var canvas: StudioPreview3DCanvas?
    @ObservationIgnored weak var planView: StudioPreview3DPlan?
    @ObservationIgnored private var waiting: [CheckedContinuation<Void, Never>] = []
    @ObservationIgnored private var shown: String?
    @ObservationIgnored private var reloading = false
    @ObservationIgnored private var reloadAgain = false

    var canUndo: Bool { undoLabel != nil && !working }
    var canRedo: Bool { redoLabel != nil && !working }

    // MARK: The view

    /// Once the canvas is in a window and the profile is open.
    func open(core: VixenCore) {
        guard view == nil, let canvas else { return }
        self.core = core
        StudioChatOpenDocuments.shared.scene = { [weak self] in
            guard let self, self.view != nil, let scene = self.scene else { return nil }
            return (scene.id, self.selection.sorted())
        }
        let metal = canvas.metal
        metal.metalLayer?.contentsScale = canvas.window?.backingScaleFactor ?? 2
        let size = metal.pixelSize
        do {
            let opened = try core.studioOpen3dView(metalLayer: metal.layerAddress, widthPx: size.width, heightPx: size.height, listener: Studio3DChangeListener(self))
            view = opened
            opened.setAllOn(on: allOn)
            opened.resize(widthPx: size.width, heightPx: size.height, heightPt: Float(canvas.bounds.height))
            metal.onResize = { [weak self, weak canvas] width, height, _ in
                self?.view?.resize(widthPx: width, heightPx: height, heightPt: Float(canvas?.bounds.height ?? 1))
            }
        } catch {
            notice = "The 3D view couldn't start: \(Studio3DFailure(error).text)"
        }
        scheduleReload()
    }

    /// The window closed: nothing of the view stays behind.
    func close() {
        canvas?.metal.onResize = nil
        let closing = view
        view = nil
        shown = nil
        // The renderer's thread can take a moment to wind down, and this is the main thread.
        Task.detached { _ = closing }
    }

    // MARK: Reading

    fileprivate func changed() {
        changes += 1
        scheduleReload()
    }

    func scheduleReload() {
        guard !reloading else {
            reloadAgain = true
            return
        }
        reloading = true
        Task {
            repeat {
                reloadAgain = false
                await reload()
            } while reloadAgain
            reloading = false
        }
    }

    private func reload() async {
        guard let core else { return }
        let wanted = shown ?? UserDefaults.standard.string(forKey: Self.lastSceneKey)
        let read: (Studio3DList?, Studio3DScene?, Studio3DHistory?) = await Task.detached {
            func decode<T: Decodable>(_ text: String?) -> T? { text.flatMap { try? JSONDecoder().decode(T.self, from: Data($0.utf8)) } }
            let list: Studio3DList? = decode(core.studio3dList())
            let id = list?.items.first { $0.id == wanted }?.id ?? list?.items.first?.id
            return (list, decode(id.flatMap { try? core.studio3dScene(id: $0) }), decode(core.studio3dHistory()))
        }.value
        // A scene chosen while this was reading is read again.
        if let shown, shown != wanted {
            reloadAgain = true
            return
        }
        scenes = read.0?.items ?? []
        fileProblem = read.0?.problem
        readOnly = read.0?.readOnly ?? false
        if scene != read.1 { scene = read.1 }
        undoLabel = read.2?.undo
        redoLabel = read.2?.redo
        loaded = true
        if let id = scene?.id {
            if id != shown { display(id) }
        } else {
            shown = nil
        }
        // An undo or an agent can take away what was chosen.
        let there = Set((scene?.objects ?? []).map(\.id) + (scene?.lights ?? []).map(\.id))
        if !selection.isSubset(of: there) { selection.formIntersection(there) }
        if !dragging { readPlan() }
        canvas?.contentsChanged()
    }

    private func display(_ id: String) {
        guard let view else { return }
        do {
            try view.show(scene: id)
            shown = id
            UserDefaults.standard.set(id, forKey: Self.lastSceneKey)
        } catch {
            notice = Studio3DFailure(error).text
        }
    }

    func choose(scene id: String) {
        guard id != shown else { return }
        selection = []
        display(id)
        scheduleReload()
    }

    func goTo(view id: String?) {
        do {
            try view?.goTo(camera: id)
            notice = nil
        } catch {
            notice = Studio3DFailure(error).text
        }
        canvas?.contentsChanged()
    }

    func elements(matching search: String) async -> Studio3DElements? {
        guard let core else { return nil }
        let text = await Task.detached { core.studio3dElements(search: search, limit: 100) }.value
        return try? JSONDecoder().decode(Studio3DElements.self, from: Data(text.utf8))
    }

    func props(matching search: String) async -> Studio3DProps? {
        guard let core else { return nil }
        let text = await Task.detached { core.studio3dProps(search: search, limit: 200) }.value
        return try? JSONDecoder().decode(Studio3DProps.self, from: Data(text.utf8))
    }

    // MARK: Edits

    /// Edits wait for each other, in order, so a quick second one isn't lost.
    private func begin() async {
        if working {
            await withCheckedContinuation { waiting.append($0) }
        } else {
            working = true
        }
    }

    private func end() {
        if waiting.isEmpty { working = false } else { waiting.removeFirst().resume() }
    }

    private static func json(_ arguments: [String: Any]) -> String? {
        (try? JSONSerialization.data(withJSONObject: arguments)).flatMap { String(data: $0, encoding: .utf8) }
    }

    /// One command. Its result, or nil when it was refused, with the reason in `notice`.
    @discardableResult
    func run(_ command: String, _ arguments: [String: Any]) async -> [String: Any]? {
        guard let core, let json = Self.json(arguments) else { return nil }
        news = nil
        await begin()
        let outcome: Result<String, Studio3DFailure> = await Task.detached {
            do { return .success(try core.studioDisplayCommand(command: command, argumentsJson: json)) } catch { return .failure(Studio3DFailure(error)) }
        }.value
        end()
        // The change reached the listener before its step was on the history.
        defer { scheduleReload() }
        switch outcome {
        case .success(let reply):
            notice = nil
            let object = (try? JSONSerialization.jsonObject(with: Data(reply.utf8))) as? [String: Any]
            return object?["result"] as? [String: Any] ?? [:]
        case .failure(let failure):
            notice = failure.text
            return nil
        }
    }

    func add(starter: String) async {
        if let id = await run("preview3d_create", ["starter": starter])?["sceneId"] as? String {
            choose(scene: id)
            editing = true
            allOn = true
        }
    }

    /// A room scanned with a phone, from a file: in a scene of its own, or beside what's in this one.
    func importRoom(here: Bool) async {
        guard !importing, let path = await StudioRoomScanPanel.choose(for: canvas?.window) else { return }
        var arguments: [String: Any] = ["path": path]
        if here, let id = scene?.id { arguments["sceneId"] = id }
        importing = true
        defer { importing = false }
        guard let result = await run("preview3d_import", arguments), let data = try? JSONSerialization.data(withJSONObject: result),
              let made = try? JSONDecoder().decode(Studio3DImport.self, from: data) else { return }
        choose(scene: made.sceneId)
        editing = true
        // Lights that aren't linked yet are seen this way.
        if arguments["sceneId"] == nil { allOn = true }
        await reloaded()
        news = made.summary
        planView?.reveal(made.ids)
        if arguments["sceneId"] != nil {
            selection = Set(made.ids)
            show(made.ids)
        } else {
            goTo(view: nil)
        }
    }

    func rename(_ name: String) async {
        guard let id = scene?.id else { return }
        await run("preview3d_settings", ["sceneId": id, "name": name])
    }

    func deleteScene() async {
        guard let id = scene?.id, await run("preview3d_delete", ["sceneId": id, "confirm": true]) != nil else { return }
        shown = nil
        selection = []
    }

    func set(ambient: Double) async {
        guard let id = scene?.id else { return }
        await run("preview3d_settings", ["sceneId": id, "ambient": (ambient * 100).rounded() / 100])
    }

    func set(nightSky: Bool) async {
        guard let id = scene?.id else { return }
        await run("preview3d_settings", ["sceneId": id, "sky": nightSky ? "night" : "none"])
    }

    func set(units: String) async {
        guard let id = scene?.id else { return }
        await run("preview3d_settings", ["sceneId": id, "units": units])
    }

    /// Nil unlinks. Several lights take a group's elements one each, in order.
    func link(lights: [String], to element: String?) async {
        // From here on it's the show's colours that matter.
        if await arrange("link", lights, ["elementId": element ?? ""]) != nil, element != nil { allOn = false }
    }

    // MARK: Building

    var units: String { scene?.units ?? "feet" }
    var selectedObjects: [Studio3DScene.Object] { (scene?.objects ?? []).filter { selection.contains($0.id) } }
    var selectedLights: [Studio3DScene.Light] { (scene?.lights ?? []).filter { selection.contains($0.id) } }
    @ObservationIgnored private(set) var dragging = false

    private func selectionChanged() {
        if let aiming, Set(aiming) != Set(selectedLights.map(\.id)) { self.aiming = nil }
        canvas?.overlayChanged()
        planView?.needsDisplay = true
    }

    private func readPlan() {
        plan = scene == nil ? nil : view.flatMap { try? JSONDecoder().decode(Studio3DPlan.self, from: Data($0.plan().utf8)) }
        planView?.planChanged()
        canvas?.overlayChanged()
    }

    static func pick(_ text: String?) -> Studio3DPick? {
        text.flatMap { try? JSONDecoder().decode(Studio3DPick.self, from: Data($0.utf8)) }
    }

    /// A click on something: it and its group, or with ⇧ or ⌘ added to or taken from what's chosen.
    func select(_ pick: Studio3DPick?, adding: Bool) {
        guard let pick else {
            if !adding { selection = [] }
            return
        }
        if !adding { selection = Set(pick.ids) } else if selection.contains(pick.id) { selection.subtract(pick.ids) } else { selection.formUnion(pick.ids) }
    }

    /// Adds a piece: where it was dropped, or where it makes sense beside what's chosen. What's new is chosen.
    func add(piece: String, at point: [Double]? = nil, showing choice: Studio3DPropChoice? = nil) async {
        guard let id = scene?.id else { return }
        var arguments: [String: Any] = ["sceneId": id, "piece": piece]
        if let choice {
            arguments["previewId"] = choice.preview
            arguments["propId"] = choice.prop
            arguments["expectedRevision"] = choice.revision
        }
        if let point { arguments["at"] = point }
        let chosen = selectedObjects
        if let near = chosen.first(where: { $0.kind == "room" || $0.kind == "roof" }) ?? chosen.first { arguments["near"] = near.id } else if let near = selectedLights.first { arguments["near"] = near.id }
        let first = plan?.items.isEmpty != false
        guard let made = await run("preview3d_add", arguments)?["ids"] as? [String] else { return }
        // Outdoors is under the sky, and the first thing in an empty scene brings the camera to it.
        if piece == "ground", first, scene?.sky != "night" { await set(nightSky: true) }
        await reloaded()
        selection = Set(made)
        show(made)
    }

    /// Something new is in sight, in the plan and the picture.
    private func show(_ ids: [String]) {
        planView?.reveal(ids)
        guard let view, let canvas else { return }
        let ground = Set(selectedObjects.filter { $0.kind == "ground" }.map(\.id))
        let there = ids.filter { !ground.contains($0) }
        if there.isEmpty || !view.inSight(ids: there, widthPt: Float(canvas.bounds.width)) { goTo(view: nil) }
    }

    /// Waits for the window to have what the last edit left.
    private func reloaded() async {
        scheduleReload()
        while reloading { try? await Task.sleep(for: .milliseconds(10)) }
    }

    /// One `preview3d_arrange` step.
    @discardableResult
    func arrange(_ action: String, _ ids: [String], _ more: [String: Any] = [:]) async -> [String]? {
        guard let id = scene?.id, !ids.isEmpty else { return nil }
        var arguments = more
        arguments["sceneId"] = id
        arguments["ids"] = ids
        arguments["action"] = action
        return await run("preview3d_arrange", arguments)?["ids"] as? [String]
    }

    /// Shows a drag as it goes, in the plan and the picture.
    func drag(_ action: String, _ ids: [String], _ more: [String: Any]) {
        var arguments = more
        arguments["ids"] = ids
        arguments["action"] = action
        guard let view, let json = Self.json(arguments) else { return }
        dragging = true
        // Too far to go: it stays at the last place it could.
        guard let told = try? view.arranging(argumentsJson: json), let now = try? JSONDecoder().decode(Studio3DArranging.self, from: Data(told.utf8)) else { return }
        guides = now.guides
        dragText = now.text
        readPlan()
    }

    /// Lets go: with arguments the drag becomes an edit, without it's as if it never was.
    func drop(_ action: String? = nil, _ ids: [String] = [], _ more: [String: Any] = [:]) {
        guard dragging else { return }
        guides = []
        dragText = ""
        view?.arranged(keep: action != nil)
        guard let action else {
            dragging = false
            readPlan()
            return
        }
        Task {
            let done = await arrange(action, ids, more)
            dragging = false
            // Refused, the picture goes back to the scene as it is.
            if done == nil { view?.arranged(keep: false) }
            scheduleReload()
        }
    }

    /// Points the lights being aimed at what was clicked in the picture. A click on nothing leaves them waiting.
    func aim(at pick: Studio3DPick?) async {
        guard let lights = aiming, let point = pick?.point else { return NSSound.beep() }
        aiming = nil
        await arrange("aim", lights, ["at": point])
    }

    func duplicateSelection() async {
        guard let made = await arrange("duplicate", Array(selection)) else { return }
        await reloaded()
        // The whole of any group that was copied.
        selection = Set(made)
        show(made)
    }

    func removeSelection() async {
        let gone = Array(selection)
        if await arrange("remove", gone) != nil { selection.subtract(gone) }
    }

    func turnSelection(by degrees: Double) async {
        await arrange("turn", Array(selection), ["degrees": degrees])
    }

    /// Fields of one object or of lights, exactly as given.
    func change(objects: [[String: Any]] = [], lights: [[String: Any]] = []) async {
        guard let id = scene?.id else { return }
        var arguments: [String: Any] = ["sceneId": id]
        if !objects.isEmpty { arguments["objects"] = objects }
        if !lights.isEmpty { arguments["lights"] = lights }
        await run("preview3d_edit", arguments)
    }

    /// A panel shows another 2D prop, at the height and place it has.
    func show(_ choice: Studio3DPropChoice, in panel: String) async {
        guard let id = scene?.id, let prop = choice.prop else { return }
        await run("preview3d_edit", ["sceneId": id, "objects": [["id": panel, "prop": ["previewId": choice.preview, "propId": prop]]], "expectedRevision": choice.revision])
    }

    func saveView(name: String) async {
        guard let id = scene?.id, let text = view?.camera(),
              var camera = (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any] else { return }
        camera["name"] = name
        await run("preview3d_edit", ["sceneId": id, "cameras": [camera]])
    }

    func deleteView(_ view: String) async {
        guard let id = scene?.id else { return }
        await run("preview3d_edit", ["sceneId": id, "remove": [view]])
    }

    func step(redo: Bool) {
        guard redo ? canRedo : canUndo, let core else { return }
        Task {
            await begin()
            let failure: String? = await Task.detached {
                do { try core.studio3dStep(redo: redo); return nil } catch { return Studio3DFailure(error).text }
            }.value
            end()
            notice = failure
            scheduleReload()
        }
    }
}
