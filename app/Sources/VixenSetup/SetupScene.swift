import AppKit
import SwiftUI
import VixenBridge
import VixenKit
#if canImport(VixenDialogs)
import VixenDialogs
#endif

/// Display Setup: one window, opened from the main window's Setup Display button and the System menu, plus the Intelligent Fixture wizard's window.
public struct SetupScene: Scene {
    private let model: AppModel
    @State private var setup: SetupModel

    public init(model: AppModel) {
        self.model = model
        // STUDIO-BEGIN setup-pane: one model, shared by the show window's Display pane and the window scripts still open
        let shared = SetupModel.studioShared(app: model)
        _setup = State(initialValue: shared)
        SetupModel.registerStudioPane(model: shared, app: model)
        // STUDIO-END setup-pane
        TemplateRunner.register()
        TreeEditRunner.register()
        ElementTagManagerPresenter.register(app: model)
    }

    public var body: some Scene {
        Window("Display Setup", id: WindowID.displaySetup) {
            SetupRootView(model: setup)
                .environment(model)
                .studioAppearance() // STUDIO: follow the chosen appearance
                .background(SetupWindowOpeners(model: setup))
        }
        .defaultSize(width: 1281, height: 737)
        .defaultLaunchBehavior(.suppressed)
        .restorationBehavior(.disabled)
        .commandsRemoved() // STUDIO: no Window menu opener; Display Setup is the show window's Display section (B83)

        Window("Intelligent Fixture Wizard", id: SetupWindows.fixtureWizard) {
            FixtureWizardWindowContent(setup: setup)
                .studioAppearance() // STUDIO: follow the chosen appearance
        }
        .windowResizability(.contentSize)
        .defaultLaunchBehavior(.suppressed)
        .restorationBehavior(.disabled)
        .commandsRemoved() // STUDIO: no Window menu opener; Display Setup opens it (B83)

        #if DEBUG
        Window("Display Setup Sheets", id: "setup-sheets-test") {
            SetupSheetsTestView()
                .studioAppearance() // STUDIO: follow the chosen appearance
        }
        .defaultLaunchBehavior(.suppressed)
        .restorationBehavior(.disabled)
        .commandsRemoved() // STUDIO: no Window menu opener; a harness test window (B83)
        #endif

        #if canImport(VixenDialogs)
        ControllerMonitorScene(model: model)
        #endif
    }
}

enum SetupWindows {
    static let fixtureWizard = "setup-fixture-wizard"
    // STUDIO-BEGIN setup-wizard-leave: leaving the Display section would take the wizard's working copy, so it asks as the close box does
    /// False while the wizard is still open: its window comes forward, asking whether to cancel it.
    @MainActor
    static func fixtureWizardMayClose(_ setup: SetupModel) -> Bool {
        guard setup.fixtureWizard != nil, let window = FixtureWizardCloseGuard.window,
              window.delegate?.windowShouldClose?(window) == false else { return true }
        window.makeKeyAndOrderFront(nil)
        return false
    }
    // STUDIO-END setup-wizard-leave
}

/// Gives the model what it needs to open and close the wizard's window, and registers the test hooks when a script is running.
struct SetupWindowOpeners: View { // STUDIO: not private, the show window's Display pane uses it too
    let model: SetupModel
    var installsHooks = true // STUDIO: the pane installs its own when it registers
    @Environment(\.openWindow) private var openWindow
    @Environment(\.dismissWindow) private var dismissWindow

    var body: some View {
        Color.clear
            .frame(width: 0, height: 0)
            .onAppear {
                model.openWizardWindow = { openWindow(id: SetupWindows.fixtureWizard) }
                model.openSetupWindow = { openWindow(id: WindowID.displaySetup) }
                model.dismissWizardWindow = { [weak model] in
                    Task {
                        // SwiftUI ignores a dismissal while the alert that confirmed it is still on the window.
                        for _ in 0..<100 where FixtureWizardCloseGuard.window?.attachedSheet != nil {
                            try? await Task.sleep(for: .milliseconds(20))
                        }
                        if model?.fixtureWizard == nil {
                            dismissWindow(id: SetupWindows.fixtureWizard)
                        }
                    }
                }
                if installsHooks, UITestHarness.isActive { // STUDIO: not twice
                    SetupTestHooks.install(model: model)
                }
            }
    }
}

/// The wizard while it's running. The close box counts as Cancel, so it asks first.
private struct FixtureWizardWindowContent: View {
    let setup: SetupModel

    var body: some View {
        Group {
            if let wizard = setup.fixtureWizard {
                FixtureWizardView(model: wizard)
                    .onDisappear { wizard.windowClosed() }
            } else {
                Color.clear
                    .frame(width: 1, height: 1)
            }
        }
        .background(FixtureWizardCloseGuard(setup: setup))
    }
}

/// Sits in the wizard window's delegate's way for one question: may it close? It hands the window back when its content goes.
private struct FixtureWizardCloseGuard: NSViewRepresentable {
    let setup: SetupModel

    static var window: NSWindow? {
        NSApp.windows.first { $0.delegate is CloseDelegate }
    }

    final class Marker: NSView {
        var onWindow: ((NSWindow) -> Void)?

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if let window {
                onWindow?(window)
            }
        }
    }

    final class CloseDelegate: NSObject, NSWindowDelegate {
        nonisolated(unsafe) private(set) weak var original: NSWindowDelegate?
        let setup: SetupModel

        init(original: NSWindowDelegate?, setup: SetupModel) {
            self.original = original
            self.setup = setup
        }

        func windowShouldClose(_ sender: NSWindow) -> Bool {
            guard let wizard = setup.fixtureWizard else { return true }
            // A sheet, such as the curve editor, has to be answered first.
            return sender.attachedSheet == nil && wizard.windowShouldClose()
        }

        nonisolated override func responds(to selector: Selector!) -> Bool {
            super.responds(to: selector) || original?.responds(to: selector) == true
        }

        nonisolated override func forwardingTarget(for selector: Selector!) -> Any? {
            original
        }
    }

    final class Coordinator {
        weak var window: NSWindow?
        var delegate: CloseDelegate?
    }

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeNSView(context: Context) -> Marker {
        let marker = Marker()
        let coordinator = context.coordinator
        marker.onWindow = { [setup] window in
            guard !(window.delegate is CloseDelegate) else { return }
            let delegate = CloseDelegate(original: window.delegate, setup: setup)
            coordinator.window = window
            coordinator.delegate = delegate
            window.delegate = delegate
        }
        return marker
    }

    func updateNSView(_ marker: Marker, context: Context) {}

    static func dismantleNSView(_ marker: Marker, coordinator: Coordinator) {
        if let delegate = coordinator.delegate, coordinator.window?.delegate === delegate {
            coordinator.window?.delegate = delegate.original
        }
    }
}
