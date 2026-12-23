import AppKit
import SwiftUI
import VixenBridge
import VixenKit

/// The 3D picture: a Metal layer Rust draws into, with Swift only forwarding what the pointer and keyboard do. Drag turns,
/// ⇧-drag or a right drag slides, scrolling or pinching zooms; the arrow keys, ⇧-arrows, + and − do the same.
final class StudioPreview3DCanvas: NSView {
    let metal = MetalLayerNSView(frame: .zero)
    weak var model: StudioPreview3DModel?
    var ready: (() -> Void)?
    private var previous = NSPoint.zero

    override init(frame: NSRect) {
        super.init(frame: frame)
        studioUseCanvasAppearance()
        addSubview(metal)
        metal.frame = bounds
        metal.autoresizingMask = [.width, .height]
        StudioCanvasAccess.installHarnessHook()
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

    @objc private func shownAgain() {
        if window?.occlusionState.contains(.visible) == true { model?.view?.redraw() }
    }

    /// The lights or the camera moved, for VoiceOver.
    func contentsChanged() {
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
    }

    override func mouseDown(with event: NSEvent) { press(event) }
    override func mouseDragged(with event: NSEvent) { drag(event, sliding: event.modifierFlags.contains(.shift)) }
    override func mouseUp(with event: NSEvent) { contentsChanged() }
    override func rightMouseDown(with event: NSEvent) { press(event) }
    override func rightMouseDragged(with event: NSEvent) { drag(event, sliding: true) }
    override func rightMouseUp(with event: NSEvent) { contentsChanged() }

    override func scrollWheel(with event: NSEvent) {
        // Away from the user comes closer, whichever way the system scrolls content, as in the 2D camera view.
        let sign: CGFloat = event.isDirectionInvertedFromDevice ? -1 : 1
        let amount = event.scrollingDeltaY * sign * (event.hasPreciseScrollingDeltas ? 0.004 : 0.1)
        model?.view?.zoom(factor: Float(exp(amount)))
    }

    override func magnify(with event: NSEvent) {
        model?.view?.zoom(factor: Float(max(0.2, 1 + event.magnification)))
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
        default: break
        }
        switch event.charactersIgnoringModifiers {
        case "+", "=": model.view?.zoom(factor: 1.15)
        case "-", "_": model.view?.zoom(factor: 1 / 1.15)
        case "0": model.goTo(view: nil)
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
        let now = items.firstIndex { $0.id == model?.selectedLight }
        let next = now.map { ($0 + direction + items.count) % items.count } ?? (direction > 0 ? 0 : items.count - 1)
        select(items[next])
    }

    private func select(_ item: Studio3DLightItem) {
        model?.selectedLight = item.id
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
                label: item.label, selected: item.id == model?.selectedLight,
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
