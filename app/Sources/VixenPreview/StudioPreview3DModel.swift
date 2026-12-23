import AppKit
import Observation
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
    struct Light: Decodable, Identifiable, Equatable, Sendable {
        let id: String
        let name: String
        let elementId: String?
        let elementName: String?
    }
    struct SavedView: Decodable, Identifiable, Equatable, Sendable {
        let id: String
        let name: String
    }
    struct Problem: Decodable, Equatable, Sendable {
        let problem: String
    }
    let id: String
    let name: String
    let ambient: Double?
    let sky: String?
    let lights: [Light]?
    let cameras: [SavedView]?
    let problems: [Problem]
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
        Task { @MainActor [weak model] in model?.scheduleReload() }
    }
}

private struct Studio3DFailure: Error, Sendable {
    let text: String
    nonisolated init(_ error: Error) {
        if case FfiError.Failed(let message) = error { text = message } else { text = "\(error)" }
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
    private(set) var undoLabel: String?
    private(set) var redoLabel: String?
    private(set) var working = false
    /// The light the keyboard or VoiceOver is on, also marked in the list.
    var selectedLight: String?

    /// The inspector's own appearance, for the test hook.
    @ObservationIgnored var inspectorScheme = "-"
    @ObservationIgnored private(set) var core: VixenCore?
    @ObservationIgnored private(set) var view: Studio3dView?
    @ObservationIgnored weak var canvas: StudioPreview3DCanvas?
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
        let metal = canvas.metal
        metal.metalLayer?.contentsScale = canvas.window?.backingScaleFactor ?? 2
        let size = metal.pixelSize
        do {
            let opened = try core.studioOpen3dView(metalLayer: metal.layerAddress, widthPx: size.width, heightPx: size.height, listener: Studio3DChangeListener(self))
            view = opened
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
        selectedLight = nil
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

    // MARK: Edits

    /// One command. Its result, or nil when it was refused, with the reason in `notice`.
    @discardableResult
    func run(_ command: String, _ arguments: [String: Any]) async -> [String: Any]? {
        guard let core, !working, let data = try? JSONSerialization.data(withJSONObject: arguments), let json = String(data: data, encoding: .utf8) else { return nil }
        working = true
        let outcome: Result<String, Studio3DFailure> = await Task.detached {
            do { return .success(try core.studioDisplayCommand(command: command, argumentsJson: json)) } catch { return .failure(Studio3DFailure(error)) }
        }.value
        working = false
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
        if let id = await run("preview3d_create", ["starter": starter])?["sceneId"] as? String { choose(scene: id) }
    }

    func rename(_ name: String) async {
        guard let id = scene?.id else { return }
        await run("preview3d_settings", ["sceneId": id, "name": name])
    }

    func deleteScene() async {
        guard let id = scene?.id, await run("preview3d_delete", ["sceneId": id, "confirm": true]) != nil else { return }
        shown = nil
        selectedLight = nil
    }

    func set(ambient: Double) async {
        guard let id = scene?.id else { return }
        await run("preview3d_settings", ["sceneId": id, "ambient": (ambient * 100).rounded() / 100])
    }

    func set(nightSky: Bool) async {
        guard let id = scene?.id else { return }
        await run("preview3d_settings", ["sceneId": id, "sky": nightSky ? "night" : "none"])
    }

    /// Nil unlinks.
    func link(light: String, to element: String?) async {
        guard let id = scene?.id else { return }
        await run("preview3d_edit", ["sceneId": id, "lights": [["id": light, "elementId": element ?? ""]]])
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
        working = true
        Task {
            let failure: String? = await Task.detached {
                do { try core.studio3dStep(redo: redo); return nil } catch { return Studio3DFailure(error).text }
            }.value
            working = false
            notice = failure
            scheduleReload()
        }
    }
}
