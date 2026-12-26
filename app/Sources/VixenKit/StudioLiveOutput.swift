import Observation
import SwiftUI
import VixenBridge

/// Live Output for windows outside the Administration area, which owns its state and can't be imported here. The show window
/// registers where to read and change it, so every window shows the one state and nothing keeps a copy.
@MainActor
@Observable
public final class StudioLiveOutput {
    public static let shared = StudioLiveOutput()

    /// The status now. Reading it in a view's body follows the Administration model's own observed value, so the view updates
    /// however Live Output changed: this window, another one, or an agent. Nil until the show window registers.
    public var status: (() -> ExecutionStatusRecord)?
    @ObservationIgnored public var setOn: ((Bool) -> Void)?

    public var isOn: Bool { status?().stopEnabled ?? false }

    public var canChange: Bool {
        guard let status = status?() else { return false }
        return status.startEnabled || status.stopEnabled
    }
}

/// Live output: whether Vixen is driving controllers (Vixen calls this "execution"). One toggle, always in the show window's
/// toolbar, and in the sequence editor's (B181).
public struct StudioLiveOutputToggle: View {
    private let iconOnly: Bool

    /// `iconOnly` is for a toolbar that already shows each item's label under its icon, as the sequence editor's does.
    public init(iconOnly: Bool = false) {
        self.iconOnly = iconOnly
    }

    public var body: some View {
        if iconOnly {
            toggle.labelStyle(.iconOnly)
        } else {
            toggle.labelStyle(.titleAndIcon)
        }
    }

    private var toggle: some View {
        let live = StudioLiveOutput.shared
        let isOn = live.isOn
        return Toggle(isOn: Binding(get: { isOn }, set: { live.setOn?($0) })) {
            Label(isOn ? "Live Output On" : "Live Output Off", systemImage: isOn ? "dot.radiowaves.left.and.right" : "wifi.slash")
        }
        .toggleStyle(.button)
        .tint(isOn ? .green : nil)
        .disabled(!live.canChange)
        .help(isOn
            ? "Controllers are receiving lighting data. Turn off to sequence without driving the real lights, which also speeds up editing."
            : "Controllers are idle. Turn on to send lighting data to your controllers.")
    }
}
