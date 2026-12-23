import AppKit
import SwiftUI
import VixenBridge
import VixenKit

/// The 3D picture: a Metal layer Rust draws into, with Swift only forwarding what the pointer and keyboard do. Drag turns,
/// ⇧-drag or a right drag slides, scrolling or pinching zooms; the arrow keys, ⇧-arrows, + and − do the same. While the scene is
/// being edited a click chooses what it lands on, and dragging what's chosen moves it over the floor, or up and down by its knob.
final class StudioPreview3DCanvas: NSView {
    let metal = MetalLayerNSView(frame: .zero)
    weak var model: StudioPreview3DModel?
    var ready: (() -> Void)?
    private var previous = NSPoint.zero
    let overlay = StudioPreview3DOverlay(frame: .zero)
    private var start = NSPoint.zero
    /// Where the item being dragged was taken hold of, and whether it goes up and down.
    private var held: (point: [Double], upright: Bool)?
    private var arguments: [String: Any]?
    private var moved = false

    override init(frame: NSRect) {
        super.init(frame: frame)
        studioUseCanvasAppearance()
        addSubview(metal)
        metal.frame = bounds
        metal.autoresizingMask = [.width, .height]
        addSubview(overlay)
        overlay.frame = bounds
        overlay.autoresizingMask = [.width, .height]
        StudioCanvasAccess.installHarnessHook()
    }

    /// What's chosen, the scene or the camera moved: the outlines follow.
    func overlayChanged() {
        guard let model, model.editing, !model.selection.isEmpty, let text = model.view?.outlines(ids: Array(model.selection), widthPt: Float(bounds.width)) else {
            overlay.show(nil)
            return
        }
        overlay.show(try? JSONDecoder().decode(StudioPreview3DOverlay.Outlines.self, from: Data(text.utf8)))
    }

    override func setFrameSize(_ size: NSSize) {
        super.setFrameSize(size)
        // Once Rust has the new size.
        DispatchQueue.main.async { [weak self] in self?.overlayChanged() }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override var mouseDownCanMoveWindow: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    /// The pointer is this view's, not the layer view's, which would turn away the click that brings the window forward.
    override func hitTest(_ point: NSPoint) -> NSView? { super.hitTest(point) == nil ? nil : self }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        NotificationCenter.default.removeObserver(self)
        guard let window else { return }
        NotificationCenter.default.addObserver(self, selector: #selector(shownAgain), name: NSWindow.didChangeOcclusionStateNotification, object: window)
        // Once the layer has its final size and scale.
        DispatchQueue.main.async { [weak self] in
            guard let self, self.window != nil else { return }
            self.window?.makeFirstResponder(self)
            self.ready?()
        }
    }

    func aimingChanged() {
        window?.invalidateCursorRects(for: self)
        if model?.aiming != nil {
            window?.makeFirstResponder(self)
            StudioCanvasAccess.announce("Click where the light should point, or press Escape", from: self)
        }
    }

    override func resetCursorRects() {
        if model?.aiming != nil { addCursorRect(bounds, cursor: .crosshair) }
    }

    @objc private func shownAgain() {
        if window?.occlusionState.contains(.visible) == true { model?.view?.redraw() }
    }

    /// The lights or the camera moved, for VoiceOver.
    func contentsChanged() {
        overlayChanged()
        NSAccessibility.post(element: self, notification: .layoutChanged)
    }

    // MARK: Pointer

    private func press(_ event: NSEvent) {
        window?.makeFirstResponder(self)
        StudioCanvasAccess.noteClick(self)
        previous = convert(event.locationInWindow, from: nil)
    }

    private func drag(_ event: NSEvent, sliding: Bool) {
        let point = convert(event.locationInWindow, from: nil)
        let (dx, dy) = (Float(point.x - previous.x), Float(point.y - previous.y))
        previous = point
        if sliding { model?.view?.pan(dx: dx, dy: dy) } else { model?.view?.turn(dx: dx, dy: dy) }
        overlayChanged()
    }

    private func pick(_ point: NSPoint) -> Studio3DPick? {
        StudioPreview3DModel.pick(model?.view?.pick(x: Float(point.x), y: Float(point.y), widthPt: Float(bounds.width)))
    }

    override func mouseDown(with event: NSEvent) {
        press(event)
        (start, moved, held, arguments) = (previous, false, nil, nil)
        guard let model, model.aiming == nil, model.editing, !model.readOnly, event.modifierFlags.isDisjoint(with: [.shift, .command]) else { return }
        if let knob = overlay.knob, hypot(knob.x - start.x, knob.y - start.y) < 13 {
            let first = model.plan?.items.first { model.selection.contains($0.id) }
            held = (first.map { [$0.at[0], 0, $0.at[1]] } ?? [0, 0, 0], true)
        } else if let hit = pick(start), model.selection.contains(hit.id), let point = hit.point {
            held = (point, false)
        }
    }

    override func mouseDragged(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        if !moved, hypot(point.x - start.x, point.y - start.y) < 3 { return }
        moved = true
        guard let held, let model, let view = model.view else { return drag(event, sliding: event.modifierFlags.contains(.shift)) }
        let by = view.dragged(held: held.point, fromX: Float(start.x), fromY: Float(start.y), toX: Float(point.x), toY: Float(point.y), widthPt: Float(bounds.width), upright: held.upright)
        var more: [String: Any] = ["by": by]
        if !event.modifierFlags.contains(.command) { more["snap"] = 0.12 }
        if event.modifierFlags.contains(.option) { more["alone"] = true }
        arguments = more
        model.drag("move", Array(model.selection), more)
    }

    override func mouseUp(with event: NSEvent) {
        if let arguments, let model {
            model.drop("move", Array(model.selection), arguments)
        } else if !moved, let model, model.aiming != nil {
            let hit = pick(start)
            Task { await model.aim(at: hit) }
        } else if !moved, let model, model.editing {
            model.select(pick(start), adding: !event.modifierFlags.isDisjoint(with: [.shift, .command]))
        }
        (held, arguments) = (nil, nil)
        contentsChanged()
    }
    override func rightMouseDown(with event: NSEvent) { press(event) }
    override func rightMouseDragged(with event: NSEvent) { drag(event, sliding: true) }
    override func rightMouseUp(with event: NSEvent) { contentsChanged() }

    override func scrollWheel(with event: NSEvent) {
        // Away from the user comes closer, whichever way the system scrolls content, as in the 2D camera view.
        let sign: CGFloat = event.isDirectionInvertedFromDevice ? -1 : 1
        let amount = event.scrollingDeltaY * sign * (event.hasPreciseScrollingDeltas ? 0.004 : 0.1)
        model?.view?.zoom(factor: Float(exp(amount)))
        overlayChanged()
    }

    override func magnify(with event: NSEvent) {
        model?.view?.zoom(factor: Float(max(0.2, 1 + event.magnification)))
        overlayChanged()
    }

    // MARK: Keys

    override func keyDown(with event: NSEvent) {
        guard let model else { return }
        if let move = StudioCanvasAccess.tabMove(event) {
            switch move {
            case .step(let direction): selectNext(direction)
            case .leave(let forward): StudioCanvasAccess.leave(self, forward: forward)
            }
            return
        }
        let step: Float = 24
        let sliding = event.modifierFlags.contains(.shift)
        func move(_ dx: Float, _ dy: Float) {
            if sliding { model.view?.pan(dx: dx, dy: dy) } else { model.view?.turn(dx: dx, dy: dy) }
            contentsChanged()
        }
        switch event.specialKey {
        case .leftArrow?: return move(step, 0)
        case .rightArrow?: return move(-step, 0)
        case .upArrow?: return move(0, step)
        case .downArrow?: return move(0, -step)
        case .delete?, .deleteForward?:
            if model.editing, !model.readOnly { Task { await model.removeSelection() } }
            return
        default: break
        }
        switch event.charactersIgnoringModifiers {
        case "+", "=":
            model.view?.zoom(factor: 1.15)
            overlayChanged()
        case "-", "_":
            model.view?.zoom(factor: 1 / 1.15)
            overlayChanged()
        case "0": model.goTo(view: nil)
        case "\u{1b}" where arguments != nil:
            (held, arguments) = (nil, nil)
            model.drop()
        case "\u{1b}" where model.aiming != nil: model.aiming = nil
        case "\u{1b}" where !model.selection.isEmpty: model.selection = []
        default:
            // Everything else belongs to the active sequencer, as from the 2D previews: Space plays.
            NotificationCenter.default.post(name: .previewForwardedKey, object: event)
        }
    }

    // MARK: Edit menu

    @objc func undo(_ sender: Any?) { model?.step(redo: false) }
    @objc func redo(_ sender: Any?) { model?.step(redo: true) }

    // MARK: VoiceOver

    private func lightItems() -> [Studio3DLightItem] {
        guard let text = model?.view?.lightItems(widthPt: Float(bounds.width)) else { return [] }
        return (try? JSONDecoder().decode([Studio3DLightItem].self, from: Data(text.utf8))) ?? []
    }

    private func selectNext(_ direction: Int) {
        let items = lightItems()
        guard !items.isEmpty else { return }
        let now = items.firstIndex { model?.selection.contains($0.id) == true }
        let next = now.map { ($0 + direction + items.count) % items.count } ?? (direction > 0 ? 0 : items.count - 1)
        select(items[next])
    }

    private func select(_ item: Studio3DLightItem) {
        model?.selection = [item.id]
        StudioCanvasAccess.announce(item.label, from: self)
    }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .layoutArea }
    override func accessibilityLabel() -> String? { "3D preview" }
    override func accessibilityHelp() -> String? {
        "Arrow keys turn the view, Shift-arrows slide it, plus and minus zoom, zero shows the whole scene. " + StudioCanvasAccess.keysHelp
    }
    override func accessibilityChildren() -> [Any]? { studioAccessItems() }
    override func accessibilitySelectedChildren() -> [Any]? { studioAccessItems().filter { $0.isAccessibilitySelected() } }

    override var focusRingMaskBounds: NSRect { StudioCanvasAccess.showsFocusRing(self) ? bounds : .zero }
    override func drawFocusRingMask() {
        if StudioCanvasAccess.showsFocusRing(self) { bounds.insetBy(dx: 1, dy: 1).fill() }
    }

    override func becomeFirstResponder() -> Bool {
        guard super.becomeFirstResponder() else { return false }
        StudioCanvasAccess.noteFocus(self)
        return true
    }
}

/// Outlines round what's chosen, over the picture, and the knob that raises it.
final class StudioPreview3DOverlay: NSView {
    struct Outlines: Decodable {
        let lines: [[Double]]
        let knob: [Double]?
        let stem: [Double]?
    }

    private let lines = CAShapeLayer()
    private let handle = CAShapeLayer()
    private(set) var knob: NSPoint?

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        for shape in [lines, handle] {
            shape.lineWidth = 1.5
            shape.fillColor = nil
            shape.actions = ["path": NSNull()]
            layer?.addSublayer(shape)
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override var isFlipped: Bool { true }

    func show(_ outlines: Outlines?) {
        let accent = NSColor.controlAccentColor.cgColor
        let (edges, grip) = (CGMutablePath(), CGMutablePath())
        for line in outlines?.lines ?? [] {
            edges.move(to: CGPoint(x: line[0], y: line[1]))
            edges.addLine(to: CGPoint(x: line[2], y: line[3]))
        }
        knob = outlines?.knob.map { NSPoint(x: $0[0], y: $0[1]) }
        if let knob, let stem = outlines?.stem {
            edges.move(to: CGPoint(x: stem[0], y: stem[1]))
            edges.addLine(to: CGPoint(x: knob.x, y: knob.y + 9))
            grip.addEllipse(in: CGRect(x: knob.x - 9, y: knob.y - 9, width: 18, height: 18))
            // An arrow up and an arrow down.
            for sign in [-1.0, 1.0] {
                grip.move(to: CGPoint(x: knob.x - 3.5, y: knob.y + 2 * sign))
                grip.addLine(to: CGPoint(x: knob.x, y: knob.y + 5.5 * sign))
                grip.addLine(to: CGPoint(x: knob.x + 3.5, y: knob.y + 2 * sign))
            }
        }
        lines.strokeColor = accent
        handle.strokeColor = NSColor.white.cgColor
        handle.fillColor = accent
        lines.path = edges
        handle.path = grip
    }
}

extension StudioPreview3DCanvas: NSMenuItemValidation {
    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        guard let model else { return false }
        switch item.action {
        case #selector(undo(_:)):
            item.title = model.undoLabel.map { "Undo \($0)" } ?? "Undo"
            return model.canUndo
        case #selector(redo(_:)):
            item.title = model.redoLabel.map { "Redo \($0)" } ?? "Redo"
            return model.canRedo
        default:
            return true
        }
    }
}

extension StudioPreview3DCanvas: StudioAccessCanvas {
    var studioAccessName: String { "preview3d" }

    func studioAccessItems() -> [StudioCanvasItem] {
        lightItems().map { item in
            StudioCanvasItem.make(
                label: item.label, selected: model?.selection.contains(item.id) == true,
                frame: NSRect(x: item.x - item.size / 2, y: item.y - item.size / 2, width: item.size, height: item.size), in: self,
                press: { [weak self] in self?.select(item) })
        }
    }
}

struct StudioPreview3DCanvasView: NSViewRepresentable {
    let model: StudioPreview3DModel
    let ready: () -> Void

    func makeNSView(context: Context) -> StudioPreview3DCanvas {
        let canvas = StudioPreview3DCanvas(frame: NSRect(x: 0, y: 0, width: 800, height: 600))
        canvas.model = model
        canvas.ready = ready
        model.canvas = canvas
        return canvas
    }

    func updateNSView(_ canvas: StudioPreview3DCanvas, context: Context) {}

    static func dismantleNSView(_ canvas: StudioPreview3DCanvas, coordinator: ()) {
        canvas.model?.close()
    }
}
