import SwiftUI
import VixenBridge
import VixenKit

/// The app's main window, the menus it owns, and the small windows that open from them.
public struct AdministrationScene: Scene {
    private let model: AppModel
    @State private var admin: AdminModel

    public init(model: AppModel) {
        self.model = model
        model.startsElsewhere = true
        let admin = AdminModel(app: model)
        StudioUpdater.shared.start(app: model) // STUDIO: automatic updates (Sparkle), once per launch (B49)
        // Finder can ask to open a file before the window has appeared. The first wins, because `init` can run again and only the first model stays.
        if AppHooks.openFiles == nil {
            AppHooks.openFiles = { [weak admin] urls in admin?.openFiles(urls) }
        }
        _admin = State(initialValue: admin)
    }

    public var body: some Scene {
        // STUDIO-BEGIN show-window: Studio's show window replaces the administration window
        Window("Vixen Studio", id: WindowID.administration) {
            StudioShowWindow()
                .environment(admin)
                .environment(model)
                .studioAppearance() // STUDIO: follow the chosen appearance
        }
        .defaultSize(width: 1320, height: 780)
        .windowResizability(.contentMinSize)
        // STUDIO-END show-window
        // Always, even when the app starts by being asked to open a file, since the rest of the launch happens in this window.
        .defaultLaunchBehavior(.presented)
        .restorationBehavior(.disabled)
        .commands {
            AdministrationCommands(admin: admin, state: MenuState(admin: admin))
        }

        // STUDIO-BEGIN agent-chat-window: chat with an AI agent that changes the open show (studio/AGENT-CHAT-DESIGN.md)
        Window("Agent Chat", id: WindowID.studioAgentChat) {
            StudioAgentChatWindow()
                .environment(admin)
                .studioAppearance()
        }
        .defaultSize(width: 460, height: 720)
        .defaultPosition(.trailing)
        .windowResizability(.contentMinSize)
        .defaultLaunchBehavior(.suppressed)
        .restorationBehavior(.disabled)
        .keyboardShortcut("a", modifiers: [.command, .control])
        // STUDIO-END agent-chat-window

        Settings {
            StudioSettingsView() // STUDIO: Studio's tabbed Settings, with Vixen's options as the Engine tab
                .environment(admin)
                .studioAppearance() // STUDIO: follow the chosen appearance
        }

        Window("About Vixen Studio", id: WindowID.about) { // STUDIO: Studio's name
            AboutView()
                .environment(admin)
                .studioAppearance() // STUDIO: follow the chosen appearance
        }
        .defaultLaunchBehavior(.suppressed)
        .restorationBehavior(.disabled)
        .commandsRemoved() // STUDIO: no Window menu opener; the app menu's About Vixen Studio opens it (B83)
        .windowResizability(.contentSize)

        Window("Installed Modules", id: WindowID.installedModules) {
            InstalledModulesView()
                .studioAppearance() // STUDIO: follow the chosen appearance
        }
        .defaultLaunchBehavior(.suppressed)
        .restorationBehavior(.disabled)
        .commandsRemoved() // STUDIO: no Window menu opener; Tools ▸ View Installed Modules opens it (B83)
        .windowResizability(.contentSize)

        Window("Vixen Release Notes", id: WindowID.releaseNotes) {
            ReleaseNotesView()
                .environment(admin)
                .studioAppearance() // STUDIO: follow the chosen appearance
        }
        .defaultSize(width: 774, height: 571)
        .defaultLaunchBehavior(.suppressed)
        .restorationBehavior(.disabled)
        .commandsRemoved() // STUDIO: no Window menu opener; Help ▸ Release Notes opens it (B83)

        Window("Instrumentation", id: WindowID.instrumentation) {
            InstrumentationView()
                .environment(admin)
                .studioAppearance() // STUDIO: follow the chosen appearance
        }
        .defaultSize(width: 807, height: 437)
        .defaultLaunchBehavior(.suppressed)
        .restorationBehavior(.disabled)
        .commandsRemoved() // STUDIO: no Window menu opener; Tools ▸ Instrumentation... opens it (B83)
    }
}
