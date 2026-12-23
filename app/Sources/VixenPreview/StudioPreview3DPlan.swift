import AppKit
import SwiftUI
import VixenKit

/// The 3D scene from above, where it's built: drag a thing to move it, a handle to resize it, the round one to turn it. An empty
/// part of the plan slides it, and scrolling or pinching zooms, as in the picture. Rust says where things are, what the pointer is
/// on and what a drag does (`studio_scene3d_builder.rs`); this draws and forwards.
final class StudioPreview3DPlan: NSView {
    weak var model: StudioPreview3DModel?
    /// Points for a metre, and where x 0, z 0 is.
    private var scale: CGFloat = 40
    private var origin = NSPoint(x: 200, y: 200)
    private var fitted: String?
    /// Slid or zoomed by hand: from then on it only moves when something new is out of sight.
    private var placed = false
    private var press: Press?
    private var start = NSPoint.zero
    private var last = NSPoint.zero
    private var moved = false
    private var arguments: (action: String, ids: [String], more: [String: Any])?
    private var dropping = false

    private enum Press {
        /// Moves what's chosen; let go without moving it chooses what's under, if it was chosen already.
        case item(chosen: Bool, pick: Studio3DPick)
        case edge([String], id: String)
        case turn(from: Double)
        /// Slides the plan; let go without moving it chooses this, or nothing.
        case slide(Studio3DPick?)
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        studioUseCanvasAppearance()
        clipsToBounds = true
        registerForDraggedTypes([.string])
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

    override func setFrameSize(_ size: NSSize) {
        // What's in the middle stays there.
        let (dx, dy) = ((size.width - frame.width) / 2, (size.height - frame.height) / 2)
        super.setFrameSize(size)
        origin.x += dx
        origin.y += dy
        if fitted == nil { planChanged() } else if !placed, press == nil { showAll() }
        needsDisplay = true
    }

    // MARK: Where things are

    private func point(_ p: [Double]) -> NSPoint { NSPoint(x: origin.x + p[0] * scale, y: origin.y + p[1] * scale) }
    func place(_ p: [Double]) -> NSPoint { point(p) }
    private func metres(_ p: NSPoint) -> [Double] { [(p.x - origin.x) / scale, (p.y - origin.y) / scale] }

    /// Shows a scene whole the first time it's seen.
    func planChanged() {
        needsDisplay = true
        guard let model, let scene = model.scene?.id, scene != fitted, bounds.width > 40, bounds.height > 40, model.plan != nil else { return }
        fitted = scene
        showAll()
    }

    func showAll() {
        let b = model?.plan?.bounds ?? [-3, -3, 3, 3]
        let (w, h) = (max(b[2] - b[0], 2), max(b[3] - b[1], 2))
        scale = min(max(min((bounds.width - 80) / w, (bounds.height - 90) / h), 4), 160)
        origin = NSPoint(x: bounds.midX - (b[0] + b[2]) / 2 * scale, y: bounds.midY - (b[1] + b[3]) / 2 * scale)
        placed = false
        needsDisplay = true
    }

    /// Zooms out to all of it when something new isn't in sight.
    func reveal(_ ids: [String]) {
        let seen = bounds.insetBy(dx: 16, dy: 16)
        let points = (model?.plan?.items ?? []).filter { ids.contains($0.id) && $0.kind != "ground" }.flatMap(\.outline).map(point)
        if !placed || !points.allSatisfy(seen.contains) { showAll() }
    }

    private func zoom(_ factor: CGFloat, about p: NSPoint) {
        let next = min(max(scale * factor, 2), 600)
        origin = NSPoint(x: p.x - (p.x - origin.x) * next / scale, y: p.y - (p.y - origin.y) * next / scale)
        scale = next
        placed = true
        needsDisplay = true
    }

    // MARK: Handles

    struct Handle {
        let point: NSPoint
        /// Nil turns.
        let edges: [String]?
    }

    /// The one thing chosen, which has handles. A spotlight can be turned; other lights are only moved.
    private var single: Studio3DPlan.Item? {
        guard let model, model.selection.count == 1, !model.readOnly else { return nil }
        return model.plan?.items.first { model.selection.contains($0.id) && ($0.kind != "light" || $0.points != nil) }
    }

    func handles() -> [Handle] {
        guard let item = single else { return [] }
        if item.kind == "light" {
            guard let way = item.points else { return [] }
            let at = point(item.at)
            return [Handle(point: NSPoint(x: at.x + way[0] * 34, y: at.y + way[1] * 34), edges: nil)]
        }
        let c = item.outline.map(point)
        func middle(_ a: Int, _ b: Int) -> NSPoint { NSPoint(x: (c[a].x + c[b].x) / 2, y: (c[a].y + c[b].y) / 2) }
        let wide = hypot(c[1].x - c[0].x, c[1].y - c[0].y)
        let deep = hypot(c[3].x - c[0].x, c[3].y - c[0].y)
        var out: [Handle] = []
        // A door and a wall have ends; how thick they are is in the inspector.
        let thin = ["opening", "wall", "panel"].contains(item.kind)
        if !thin || wide >= deep || item.kind == "panel" { out += [Handle(point: middle(0, 3), edges: ["left"]), Handle(point: middle(1, 2), edges: ["right"])] }
        if !thin || (deep > wide && item.kind != "panel") { out += [Handle(point: middle(0, 1), edges: ["back"]), Handle(point: middle(2, 3), edges: ["front"])] }
        if !thin, wide > 40, deep > 40 {
            out += zip([["left", "back"], ["right", "back"], ["right", "front"], ["left", "front"]], c).map { Handle(point: $1, edges: $0) }
        }
        if item.kind != "opening" {
            let top = middle(0, 1), center = middle(0, 2)
            // Straight out from the back, whichever way that faces.
            var out2 = NSPoint(x: c[0].x - c[3].x, y: c[0].y - c[3].y)
            let long = max(hypot(out2.x, out2.y), 0.001)
            out2 = NSPoint(x: out2.x / long, y: out2.y / long)
            let from = deep > 1 ? top : center
            out.append(Handle(point: NSPoint(x: from.x + out2.x * 26, y: from.y + out2.y * 26), edges: nil))
        }
        return out
    }

    // MARK: Pointer

    private func pick(_ p: NSPoint, under: String? = nil) -> Studio3DPick? {
        let at = metres(p)
        return StudioPreview3DModel.pick(model?.view?.pickPlan(x: at[0], z: at[1], slack: 6 / scale, under: under))
    }

    private func angle(_ p: NSPoint) -> Double {
        guard let item = single else { return 0 }
        let c = point(item.at)
        return atan2(p.x - c.x, p.y - c.y) * 180 / .pi
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        StudioCanvasAccess.noteClick(self)
        start = convert(event.locationInWindow, from: nil)
        (last, moved, arguments, press) = (start, false, nil, nil)
        guard let model, model.view != nil else { return }
        let adding = !event.modifierFlags.isDisjoint(with: [.shift, .command])
        if let handle = handles().filter({ hypot($0.point.x - start.x, $0.point.y - start.y) < 9 }).min(by: { hypot($0.point.x - start.x, $0.point.y - start.y) < hypot($1.point.x - start.x, $1.point.y - start.y) }), let item = single {
            press = handle.edges.map { .edge($0, id: item.id) } ?? .turn(from: angle(start))
            return
        }
        guard let hit = pick(start) else {
            press = .slide(nil)
            return
        }
        if adding {
            model.select(hit, adding: true)
            announceSelection()
            return
        }
        // A double click goes into a group.
        if event.clickCount == 2, hit.ids.count > 1 {
            model.selection = [hit.id]
            announceSelection()
            press = .item(chosen: false, pick: hit)
            return
        }
        let chosen = model.selection.contains(hit.id)
        if !chosen, model.plan?.items.first(where: { $0.id == hit.id })?.kind == "ground" {
            press = .slide(hit)
            return
        }
        if !chosen {
            model.select(hit, adding: false)
            announceSelection()
        }
        press = .item(chosen: chosen, pick: hit)
    }

    override func mouseDragged(with event: NSEvent) {
        let p = convert(event.locationInWindow, from: nil)
        defer { last = p }
        if !moved, hypot(p.x - start.x, p.y - start.y) < 3 { return }
        moved = true
        guard let model, let press else { return }
        let (a, b) = (metres(start), metres(p))
        var more: [String: Any] = ["by": [b[0] - a[0], 0, b[1] - a[1]]]
        // ⌘ goes exactly where the pointer does.
        if !event.modifierFlags.contains(.command) { more["snap"] = min(8 / scale, 0.25) }
        switch press {
        case .slide:
            placed = true
            origin.x += p.x - last.x
            origin.y += p.y - last.y
            needsDisplay = true
            return
        case _ where model.readOnly:
            return
        case .item:
            if event.modifierFlags.contains(.option) { more["alone"] = true }
            arguments = ("move", Array(model.selection), more)
        case .edge(let edges, let id):
            more["edges"] = edges
            arguments = ("resize", [id], more)
        case .turn(let from):
            more["by"] = nil
            more["degrees"] = (angle(p) - from).remainder(dividingBy: 360)
            arguments = ("turn", Array(model.selection), more)
        }
        if let arguments { model.drag(arguments.action, arguments.ids, arguments.more) }
    }

    override func mouseUp(with event: NSEvent) {
        defer { (press, arguments) = (nil, nil) }
        guard let model else { return }
        if let arguments {
            model.drop(arguments.action, arguments.ids, arguments.more)
        } else if !moved, let press {
            switch press {
            case .slide(let hit): model.select(hit, adding: false)
            // Again on the same spot: what's under it.
            case .item(true, let hit) where event.clickCount == 1: model.select(pick(start, under: hit.id), adding: false)
            default: return
            }
            announceSelection()
        }
    }

    override func scrollWheel(with event: NSEvent) {
        let sign: CGFloat = event.isDirectionInvertedFromDevice ? -1 : 1
        zoom(exp(event.scrollingDeltaY * sign * (event.hasPreciseScrollingDeltas ? 0.004 : 0.1)), about: convert(event.locationInWindow, from: nil))
    }

    override func magnify(with event: NSEvent) {
        zoom(max(0.2, 1 + event.magnification), about: convert(event.locationInWindow, from: nil))
    }

    override func menu(for event: NSEvent) -> NSMenu? {
        if let hit = pick(convert(event.locationInWindow, from: nil)), model?.selection.contains(hit.id) == false { model?.select(hit, adding: false) }
        return studioAccessMenu()
    }

    // MARK: Dropping from the Add list

    static let dragPrefix = "studio-3d-piece:"

    private func piece(_ info: NSDraggingInfo) -> String? {
        guard model?.scene != nil, model?.readOnly == false, let text = info.draggingPasteboard.string(forType: .string), text.hasPrefix(Self.dragPrefix) else { return nil }
        return String(text.dropFirst(Self.dragPrefix.count))
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        dropping = piece(sender) != nil
        needsDisplay = true
        return dropping ? .copy : []
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation { dropping ? .copy : [] }

    override func draggingExited(_ sender: NSDraggingInfo?) {
        dropping = false
        needsDisplay = true
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        draggingExited(sender)
        guard let piece = piece(sender) else { return false }
        drop(piece: piece, at: convert(sender.draggingLocation, from: nil))
        return true
    }

    func drop(piece: String, at p: NSPoint) {
        let at = metres(p)
        window?.makeFirstResponder(self)
        Task { await model?.add(piece: piece, at: at) }
    }

    // MARK: Keys

    override func keyDown(with event: NSEvent) {
        guard let model else { return }
        if let move = StudioCanvasAccess.tabMove(event) {
            switch move {
            case .step(let direction): step(direction)
            case .leave(let forward): StudioCanvasAccess.leave(self, forward: forward)
            }
            return
        }
        let far: CGFloat = event.modifierFlags.contains(.shift) ? 4 : 1
        switch event.specialKey {
        case .leftArrow?: return nudge(-far, 0)
        case .rightArrow?: return nudge(far, 0)
        case .upArrow?: return nudge(0, -far)
        case .downArrow?: return nudge(0, far)
        case .delete?, .deleteForward?: return delete(nil)
        default: break
        }
        switch event.charactersIgnoringModifiers {
        case "+", "=": zoom(1.15, about: NSPoint(x: bounds.midX, y: bounds.midY))
        case "-", "_": zoom(1 / 1.15, about: NSPoint(x: bounds.midX, y: bounds.midY))
        case "0": showAll()
        case "d" where event.modifierFlags.contains(.command): duplicate(nil)
        case "\u{1b}":
            if arguments != nil {
                (arguments, press) = (nil, nil)
                model.drop()
            } else {
                model.selection = []
            }
        default:
            // Everything else belongs to the active sequencer, as from the 2D previews: Space plays.
            NotificationCenter.default.post(name: .previewForwardedKey, object: event)
        }
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if window?.firstResponder === self, event.modifierFlags.intersection(.deviceIndependentFlagsMask) == .command, event.charactersIgnoringModifiers == "d" {
            duplicate(nil)
            return true
        }
        return super.performKeyEquivalent(with: event)
    }

    /// One grid step at a time; with nothing chosen the plan slides.
    private func nudge(_ dx: CGFloat, _ dz: CGFloat) {
        guard let model, let plan = model.plan, !model.selection.isEmpty else {
            placed = true
            origin.x -= dx * 24
            origin.y -= dz * 24
            needsDisplay = true
            return
        }
        guard !model.readOnly else { return }
        // Next to no snapping, but some: a door still keeps to its wall.
        Task { await model.arrange("move", Array(model.selection), ["by": [Double(dx) * plan.grid, 0, Double(dz) * plan.grid], "snap": 0.0005]) }
    }

    private func step(_ direction: Int) {
        guard let model, let items = model.plan?.items, !items.isEmpty else { return }
        let now = items.firstIndex { model.selection.contains($0.id) }
        let next = now.map { ($0 + direction + items.count) % items.count } ?? (direction > 0 ? 0 : items.count - 1)
        model.selection = [items[next].id]
        announceSelection()
    }

    private func announceSelection() {
        guard let model else { return }
        let chosen = (model.plan?.items ?? []).filter { model.selection.contains($0.id) }
        StudioCanvasAccess.announce(chosen.count == 1 ? chosen[0].label : chosen.isEmpty ? nil : "\(chosen.count) items", from: self)
    }

    // MARK: Edit menu

    @objc func undo(_ sender: Any?) { model?.step(redo: false) }
    @objc func redo(_ sender: Any?) { model?.step(redo: true) }
    @objc func delete(_ sender: Any?) {
        guard canEdit, let model else { return }
        Task { await model.removeSelection() }
    }
    @objc func duplicate(_ sender: Any?) {
        guard canEdit, let model else { return }
        Task { await model.duplicateSelection() }
    }
    override func selectAll(_ sender: Any?) {
        model?.selection = Set((model?.plan?.items ?? []).map(\.id))
        announceSelection()
    }
    @objc private func turnLeft(_ sender: Any?) { Task { await model?.turnSelection(by: 90) } }
    @objc private func turnRight(_ sender: Any?) { Task { await model?.turnSelection(by: -90) } }
    @objc private func group(_ sender: Any?) { Task { if let model { await model.arrange("group", Array(model.selection)) } } }
    @objc private func ungroup(_ sender: Any?) { Task { if let model { await model.arrange("ungroup", Array(model.selection)) } } }

    private var canEdit: Bool { model.map { !$0.readOnly && !$0.selection.isEmpty } ?? false }

    // MARK: Drawing

    private static let paper = NSColor(white: 0.13, alpha: 1)
    private static let prop = NSColor(red: 0.62, green: 0.85, blue: 0.72, alpha: 1)
    private static let bulb = NSColor(red: 1, green: 0.82, blue: 0.45, alpha: 1)

    private func path(_ corners: [[Double]], round: Bool, yaw: Double) -> NSBezierPath {
        let c = corners.map(point)
        guard round else {
            let path = NSBezierPath()
            path.move(to: c[0])
            c.dropFirst().forEach { path.line(to: $0) }
            path.close()
            return path
        }
        let (w, h) = (hypot(c[1].x - c[0].x, c[1].y - c[0].y), hypot(c[3].x - c[0].x, c[3].y - c[0].y))
        let path = NSBezierPath(ovalIn: NSRect(x: -w / 2, y: -h / 2, width: w, height: h))
        var place = AffineTransform(translationByX: (c[0].x + c[2].x) / 2, byY: (c[0].y + c[2].y) / 2)
        place.rotate(byDegrees: -yaw)
        path.transform(using: place)
        return path
    }

    private func grid() {
        guard let model else { return }
        // A line a metre or a foot, or as many as leaves room between them.
        let unit = model.units == "metres" ? 1.0 : 0.3048
        let step = [1.0, 5, 10, 50, 100].map { $0 * unit }.first { $0 * scale >= 14 } ?? 500 * unit
        let (low, high) = (metres(.zero), metres(NSPoint(x: bounds.maxX, y: bounds.maxY)))
        let lines = NSBezierPath()
        for x in stride(from: (low[0] / step).rounded(.down) * step, through: high[0], by: step) {
            lines.move(to: NSPoint(x: point([x, 0]).x, y: 0))
            lines.line(to: NSPoint(x: point([x, 0]).x, y: bounds.maxY))
        }
        for z in stride(from: (low[1] / step).rounded(.down) * step, through: high[1], by: step) {
            lines.move(to: NSPoint(x: 0, y: point([0, z]).y))
            lines.line(to: NSPoint(x: bounds.maxX, y: point([0, z]).y))
        }
        NSColor(white: 1, alpha: 0.05).setStroke()
        lines.lineWidth = 1
        lines.stroke()
    }

    private func label(_ text: String, at p: NSPoint, size: CGFloat = 11, color: NSColor = NSColor(white: 1, alpha: 0.8), backed: Bool = false) {
        let words = NSAttributedString(string: text, attributes: [.font: NSFont.systemFont(ofSize: size, weight: backed ? .semibold : .regular), .foregroundColor: color])
        let s = words.size()
        let r = NSRect(x: p.x - s.width / 2, y: p.y - s.height / 2, width: s.width, height: s.height)
        if backed {
            NSColor.controlAccentColor.setFill()
            NSBezierPath(roundedRect: r.insetBy(dx: -6, dy: -3), xRadius: 5, yRadius: 5).fill()
        }
        words.draw(in: r)
    }

    override func draw(_ dirty: NSRect) {
        Self.paper.setFill()
        bounds.fill()
        grid()
        guard let model, let plan = model.plan else { return }
        var rooms: [(String, NSPoint)] = []
        var names: [(String, NSPoint)] = []
        for item in plan.items {
            let chosen = model.selection.contains(item.id)
            let outline = path(item.outline, round: item.round, yaw: item.yaw)
            let wide = outline.bounds
            guard wide.insetBy(dx: -12, dy: -12).intersects(bounds) || item.beam != nil else { continue }
            var words: String?
            switch item.kind {
            case "ground":
                NSColor(red: 0.2, green: 0.29, blue: 0.17, alpha: 0.55).setFill()
                outline.fill()
            case "room":
                NSColor(white: 0.62, alpha: 1).setFill()
                outline.fill()
                if let inside = item.inside {
                    NSColor(white: 0.24, alpha: 1).setFill()
                    path(inside, round: false, yaw: 0).fill()
                }
                words = item.name
            case "model":
                // What the scan has at the height of a seat and of a window, or its outline when its file is gone.
                NSColor(white: 1, alpha: 0.07).setFill()
                outline.fill()
                let lines = NSBezierPath()
                for line in item.section ?? [] where line.count == 4 {
                    lines.move(to: point([line[0], line[1]]))
                    lines.line(to: point([line[2], line[3]]))
                }
                NSColor(white: 0.78, alpha: 1).setStroke()
                lines.lineWidth = 1.5
                lines.stroke()
                words = item.name
            case "opening":
                Self.paper.setFill()
                outline.fill()
                NSColor(red: 0.5, green: 0.78, blue: 1, alpha: 0.9).setStroke()
                outline.lineWidth = 1.5
                outline.stroke()
            case "panel":
                // A line with the prop's name by it, or its outline when it lies flat.
                Self.prop.withAlphaComponent(0.25).setFill()
                outline.fill()
                Self.prop.setStroke()
                outline.lineWidth = 2
                outline.stroke()
                if !chosen, CGFloat(item.name.count) * 6 < max(wide.width, wide.height) { names.append((item.name, NSPoint(x: wide.midX, y: wide.midY + (wide.height < 16 ? 11 : 0)))) }
            case "light":
                let c = point(item.at)
                if let beam = item.beam, beam.count > 2 {
                    let shine = path(beam, round: false, yaw: 0)
                    Self.bulb.withAlphaComponent(chosen ? 0.2 : 0.09).setFill()
                    shine.fill()
                }
                Self.bulb.withAlphaComponent(0.22).setFill()
                NSBezierPath(ovalIn: NSRect(x: c.x - 9, y: c.y - 9, width: 18, height: 18)).fill()
                Self.bulb.setFill()
                NSBezierPath(ovalIn: NSRect(x: c.x - 4, y: c.y - 4, width: 8, height: 8)).fill()
            case "roof", "ceiling":
                NSColor(white: 1, alpha: 0.05).setFill()
                outline.fill()
                NSColor(white: 1, alpha: 0.45).setStroke()
                outline.setLineDash([5, 4], count: 2, phase: 0)
                outline.lineWidth = 1
                outline.stroke()
                outline.setLineDash(nil, count: 0, phase: 0)
            default:
                (item.kind == "wall" ? NSColor(white: 0.62, alpha: 1) : item.kind == "tree" ? NSColor(red: 0.3, green: 0.45, blue: 0.26, alpha: 1) : NSColor(white: item.kind == "floor" ? 0.3 : 0.4, alpha: 1)).setFill()
                outline.fill()
                NSColor(white: 0, alpha: 0.45).setStroke()
                outline.lineWidth = 1
                outline.stroke()
                words = item.name
            }
            if chosen {
                NSColor.controlAccentColor.setStroke()
                let ring = item.kind == "light" ? NSBezierPath(ovalIn: NSRect(x: point(item.at).x - 10, y: point(item.at).y - 10, width: 20, height: 20)) : outline
                ring.lineWidth = 2
                ring.stroke()
            }
            if let words, CGFloat(words.count) * 6.4 < wide.width - 6, wide.height > 16 {
                // Near the front of a room, over whatever's there.
                if item.kind == "room" || item.kind == "model" {
                    rooms.append((words, NSPoint(x: wide.midX, y: max(wide.maxY - 18, wide.midY))))
                } else {
                    label(words, at: NSPoint(x: wide.midX, y: wide.midY), color: NSColor(white: 1, alpha: 0.85))
                }
            }
        }
        for (name, at) in rooms { label(name, at: at, color: NSColor(white: 1, alpha: 0.6)) }
        // A whole preview's props stand one before another: the first name there is the one that's read.
        var taken: [NSRect] = []
        for (name, at) in names {
            let wide = CGFloat(name.count) * 6
            let space = NSRect(x: at.x - wide / 2, y: at.y - 6, width: wide, height: 12)
            guard !taken.contains(where: space.intersects) else { continue }
            taken.append(space)
            label(name, at: at, size: 10, color: Self.prop)
        }
        drawChosen(model, plan)
        if dropping {
            NSColor.controlAccentColor.setStroke()
            let frame = NSBezierPath(rect: bounds.insetBy(dx: 2, dy: 2))
            frame.lineWidth = 3
            frame.stroke()
        }
    }

    /// What a drag lines up with, the handles, and how big it is.
    private func drawChosen(_ model: StudioPreview3DModel, _ plan: Studio3DPlan) {
        NSColor.systemPink.setStroke()
        for g in model.guides {
            let line = NSBezierPath()
            line.move(to: point([g[0], g[1]]))
            line.line(to: point([g[2], g[3]]))
            line.lineWidth = 1
            line.stroke()
        }
        guard let item = single else { return }
        for handle in handles() {
            let size: CGFloat = handle.edges == nil ? 12 : 9
            let square = NSRect(x: handle.point.x - size / 2, y: handle.point.y - size / 2, width: size, height: size)
            let shape = handle.edges == nil ? NSBezierPath(ovalIn: square) : NSBezierPath(roundedRect: square, xRadius: 2, yRadius: 2)
            (handle.edges == nil ? NSColor.controlAccentColor : .white).setFill()
            shape.fill()
            (handle.edges == nil ? NSColor.white : .controlAccentColor).setStroke()
            shape.lineWidth = 1.5
            shape.stroke()
        }
        let low = item.outline.map(point).map(\.y).max() ?? 0
        let text = model.dragText.isEmpty ? item.text : model.dragText
        label(text, at: NSPoint(x: min(max(point(item.at).x, 60), bounds.maxX - 60), y: min(low + 20, bounds.maxY - 14)), color: .white, backed: true)
    }

    // MARK: VoiceOver

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .layoutArea }
    override func accessibilityLabel() -> String? { "Plan from above" }
    override func accessibilityHelp() -> String? {
        "Arrow keys move what's chosen, Shift-arrows move it further, Delete removes it, Command-D copies it. Sizes are in the inspector. " + StudioCanvasAccess.keysHelp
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

extension StudioPreview3DPlan: NSMenuItemValidation {
    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        switch item.action {
        case #selector(undo(_:)):
            item.title = model?.undoLabel.map { "Undo \($0)" } ?? "Undo"
            return model?.canUndo ?? false
        case #selector(redo(_:)):
            item.title = model?.redoLabel.map { "Redo \($0)" } ?? "Redo"
            return model?.canRedo ?? false
        case #selector(selectAll(_:)):
            return model?.plan?.items.isEmpty == false
        case #selector(group(_:)):
            return canEdit && (model?.selection.count ?? 0) > 1
        case #selector(ungroup(_:)):
            return canEdit && model?.plan?.items.contains { $0.group != nil && model?.selection.contains($0.id) == true } == true
        default:
            return canEdit
        }
    }
}

extension StudioPreview3DPlan: StudioAccessCanvas {
    var studioAccessName: String { "plan3d" }

    func studioAccessItems() -> [StudioCanvasItem] {
        (model?.plan?.items ?? []).map { item in
            let c = item.outline.map(point)
            let (x, y) = (c.map(\.x), c.map(\.y))
            let frame = NSRect(x: x.min() ?? 0, y: y.min() ?? 0, width: (x.max() ?? 0) - (x.min() ?? 0), height: (y.max() ?? 0) - (y.min() ?? 0))
            return StudioCanvasItem.make(
                label: item.label, selected: model?.selection.contains(item.id) == true,
                frame: item.kind == "light" ? NSRect(x: frame.midX - 9, y: frame.midY - 9, width: 18, height: 18) : frame, in: self,
                press: { [weak self] in
                    self?.model?.selection = [item.id]
                    self?.announceSelection()
                })
        }
    }

    func studioAccessMenu() -> NSMenu? {
        guard model?.selection.isEmpty == false else { return nil }
        let menu = NSMenu()
        func add(_ title: String, _ action: Selector, _ key: String = "") {
            let item = menu.addItem(withTitle: title, action: action, keyEquivalent: key)
            item.target = self
        }
        add("Duplicate", #selector(duplicate(_:)), "d")
        add("Turn Left", #selector(turnLeft(_:)))
        add("Turn Right", #selector(turnRight(_:)))
        menu.addItem(.separator())
        add("Group", #selector(group(_:)))
        add("Ungroup", #selector(ungroup(_:)))
        menu.addItem(.separator())
        add("Delete", #selector(delete(_:)))
        return menu
    }
}

struct StudioPreview3DPlanView: NSViewRepresentable {
    let model: StudioPreview3DModel

    func makeNSView(context: Context) -> StudioPreview3DPlan {
        let plan = StudioPreview3DPlan(frame: NSRect(x: 0, y: 0, width: 640, height: 320))
        plan.model = model
        model.planView = plan
        return plan
    }

    func updateNSView(_ plan: StudioPreview3DPlan, context: Context) {}
}
