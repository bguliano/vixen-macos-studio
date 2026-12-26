import SwiftUI
import VixenBridge
import VixenKit

extension ShellPanel {
    /// Each panel's symbol, used beside its name.
    var studioSymbol: String {
        switch self {
        case .effects: "sparkles"
        case .effectEditor: "slider.horizontal.3"
        case .colorLibrary: "paintpalette"
        case .curveLibrary: "point.topleft.down.to.point.bottomright.curvepath"
        case .gradientLibrary: "swatchpalette"
        case .marks: "flag"
        case .layers: "square.3.layers.3d"
        case .findEffects: "magnifyingglass"
        }
    }
}

/// A side panel's header: the panels docked on that side as one scrolling row of labelled tabs along the top. Right-click a tab to float
/// it in its own window or close it; panels are shown again from the toolbar or the View menu.
struct StudioPanelTabs: View {
    let tabs: [ShellPanelTab]
    let selected: ShellPanel?
    let choose: (ShellPanel) -> Void
    let detach: (ShellPanel) -> Void
    let close: (ShellPanel) -> Void

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: StudioMetrics.spacingXS) {
                    ForEach(tabs, id: \.panel) { tab in
                        tabButton(tab)
                            .id(tab.panel)
                    }
                }
                .padding(.horizontal, StudioMetrics.spacingS)
            }
            .mask(LinearGradient(stops: [.init(color: .black, location: 0.88), .init(color: .clear, location: 1)], startPoint: .leading, endPoint: .trailing))
            .onAppear { if let selected { proxy.scrollTo(selected) } }
            .onChange(of: selected) { _, new in
                if let new { withAnimation { proxy.scrollTo(new) } }
            }
        }
        .padding(.vertical, StudioMetrics.spacingS - 2)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func tabButton(_ tab: ShellPanelTab) -> some View {
        let isSelected = tab.panel == selected
        return Button {
            choose(tab.panel)
        } label: {
            Label(tab.title, systemImage: tab.panel.studioSymbol)
                .labelStyle(.titleAndIcon)
                .font(.callout.weight(isSelected ? .semibold : .regular))
                .lineLimit(1)
                .padding(.horizontal, 9)
                .padding(.vertical, 4)
                .foregroundStyle(isSelected ? Color.primary : Color.secondary)
                .background {
                    if isSelected {
                        Capsule().fill(.quaternary)
                    }
                }
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .help(tab.title)
        .contextMenu {
            Button("Float in Window") { detach(tab.panel) }
            Button("Close Panel") { close(tab.panel) }
        }
    }
}

/// The sequencer's toolbar shows labels under its icons by default, so no control is icon-only. Applied once; after
/// that the user's own choice (View ▸ Customize Toolbar…) is kept.
enum StudioToolbarDefaults {
    private static let key = "studio.sequencerToolbarDefaulted"

    static func applyOnce(to window: NSWindow) {
        registerHook()
        guard !UserDefaults.standard.bool(forKey: key) else { return }
        DispatchQueue.main.async {
            guard let toolbar = window.toolbar else { return }
            toolbar.displayMode = .iconAndLabel
            UserDefaults.standard.set(true, forKey: key)
        }
    }

    /// `sequencer.liveOutput`: the shared Live Output state, and per editor window the toolbar's items and which of them fit. With path
    /// ["on"] or ["off"] it does what the button does.
    private static func registerHook() {
        guard UITestHarness.isActive else { return }
        UITestHarness.hooks["sequencer.liveOutput"] = { path in
            let live = StudioLiveOutput.shared
            // "add" or "remove" with an item's id customizes the toolbar as the Customize Toolbar sheet does, saved by AppKit.
            if path.count == 2, let bar = NSApp.windows.compactMap(\.toolbar).first(where: { $0.identifier == "studio.sequencer" }) {
                if path[0] == "press" {
                    // A real click on the button in the window with that title: its caption, all a script can find by text, takes none.
                    guard let window = NSApp.windows.first(where: { $0.isVisible && $0.title == path[1] && $0.toolbar?.identifier == bar.identifier }),
                          let view = window.toolbar?.items.first(where: { $0.itemIdentifier.rawValue == "live-output" })?.view, view.window != nil
                    else { return "FAIL no Live Output button" }
                    let center = view.convert(NSPoint(x: view.bounds.midX, y: view.bounds.midY), to: nil)
                    window.makeKey()
                    for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                        guard let event = NSEvent.mouseEvent(
                            with: type, location: center, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                            windowNumber: view.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1
                        ) else { continue }
                        NSApp.postEvent(event, atStart: false)
                    }
                    try? await Task.sleep(for: .milliseconds(700))
                } else if path[0] == "add" {
                    bar.insertItem(withItemIdentifier: .init(path[1]), at: bar.items.count)
                } else if let index = bar.items.firstIndex(where: { $0.itemIdentifier.rawValue == path[1] }) {
                    bar.removeItem(at: index)
                }
            } else if let wanted = path.first {
                live.setOn?(wanted == "on")
            }
            let bars = NSApp.windows.compactMap { window -> String? in
                guard window.isVisible, let bar = window.toolbar, bar.items.contains(where: { $0.itemIdentifier.rawValue == "transport" }) else { return nil }
                let shown = Set((bar.visibleItems ?? []).map(\.itemIdentifier.rawValue))
                let items = bar.items.map { $0.itemIdentifier.rawValue + (shown.contains($0.itemIdentifier.rawValue) ? "" : "(overflow)") }
                return "\(window.title) [\(bar.identifier)]: " + items.joined(separator: ",")
            }
            try? await Task.sleep(for: .milliseconds(300))
            return "on=\(live.isOn) enabled=\(live.canChange) | " + bars.joined(separator: " | ")
        }
    }
}
