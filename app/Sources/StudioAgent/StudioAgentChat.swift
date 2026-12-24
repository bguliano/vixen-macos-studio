#if canImport(VixenBridge)
import Foundation
import Observation
import VixenBridge

/// Agent Chat's state for the window, read from the chat in Rust (`crates/studio-chat`, `studio/AGENT-CHAT-DESIGN.md`).
/// Nothing is decided here: every action is a call, and what it changes comes back in the next snapshot.
@MainActor @Observable
public final class StudioAgentChatModel {
    public static let shared = StudioAgentChatModel()

    public private(set) var status = StudioChatStatus.idle
    /// The running agent's name, or the last one's.
    public private(set) var agentName = ""
    public private(set) var problem: StudioChatProblem?
    /// A message is waiting for the agent to be ready.
    public private(set) var queued = false
    public private(set) var cost: String?
    public private(set) var auth: [StudioChatSignIn] = []
    public private(set) var permission: StudioChatPermission?
    public private(set) var items: [StudioChatItem] = []
    /// What the setup screen lists; nil until it has been read.
    public private(set) var setup: StudioChatSetup?
    /// The user is choosing an agent.
    public var choosing = false
    /// The last action's error, shown until the next action.
    public var error: String?

    private var chat: UInt64 = 0
    private var revision: UInt64 = 0
    private var observing = false
    private var refreshing = false

    private init() {}

    /// The agent the user picked last, now or in an earlier launch.
    public var chosen: String? { setup?.chosen }
    public var isBusy: Bool { status == .working || status == .stopping }

    /// Called when the window opens. Starts no agent.
    public func open() async {
        if !observing {
            observing = true
            try? studioChatObserve(observer: StudioChatForwarder())
        }
        refresh()
        await loadSetup()
        if setup?.chosen == nil { choosing = true }
    }

    public func loadSetup() async {
        let text = await Task.detached { try? studioChatAgents() }.value
        if let text, let next = try? JSONDecoder().decode(StudioChatSetup.self, from: Data(text.utf8)), next != setup { setup = next }
    }

    /// Something changed in Rust. Text can stream far faster than anyone reads, so the window follows at 30 a second.
    fileprivate func changed() {
        guard !refreshing else { return }
        refreshing = true
        Task {
            try? await Task.sleep(for: .milliseconds(33))
            refreshing = false
            refresh()
            if setup?.install.running == true { await loadSetup() }
        }
    }

    private func refresh() {
        guard let text = try? studioChatSnapshot(chat: chat, after: revision),
              let next = try? JSONDecoder().decode(Snapshot.self, from: Data(text.utf8)) else { return }
        if next.chat != chat {
            chat = next.chat
            items = []
        }
        revision = next.revision
        for item in next.items {
            // Changes are nearly always to the newest messages.
            if let at = items.lastIndex(where: { $0.id == item.id }) { items[at] = item } else { items.append(item) }
        }
        if status != next.status { status = next.status }
        if agentName != next.agent { agentName = next.agent }
        if problem != next.problem { problem = next.problem }
        if queued != next.queued { queued = next.queued }
        if cost != next.cost { cost = next.cost }
        if auth != next.auth { auth = next.auth }
        if permission != next.permission { permission = next.permission }
    }

    // MARK: Actions

    /// Starts `agent` in a new chat, or under the messages already there with `keep`.
    public func start(_ agent: String, keep: Bool = false, core: VixenCore) async {
        if await perform({ try core.studioChatStart(agent: agent, keep: keep) }) { choosing = false }
        await loadSetup()
    }

    /// Sends a message, starting the chosen agent first when none is running. True when it's on its way.
    public func send(_ text: String, core: VixenCore) async -> Bool {
        if status == .idle, let agent = chosen {
            await start(agent, core: core)
            guard error == nil else { return false }
        }
        return await perform { try studioChatSend(text: text) }
    }

    public func stop() { try? studioChatStop() }

    public func answer(_ permission: StudioChatPermission, with option: StudioChatOption) {
        error = nil
        do { try studioChatAnswer(id: permission.id, option: option.id) } catch { self.error = Self.message(error) }
    }

    /// Returns a file to open in Terminal when the agent's sign-in runs there.
    public func signIn(_ method: StudioChatSignIn) -> URL? {
        error = nil
        do {
            return try studioChatSignIn(method: method.id).map { URL(fileURLWithPath: $0) }
        } catch {
            self.error = Self.message(error)
            return nil
        }
    }

    public func install(_ agent: String) async {
        await perform { try studioChatInstall(agent: agent) }
        await loadSetup()
    }

    public func cancelInstall() { try? studioChatCancelInstall() }

    public func remove(_ agent: String) async {
        await perform { try studioChatRemove(agent: agent) }
        await loadSetup()
    }

    public func startCustom(_ command: String, core: VixenCore) async {
        guard await perform({ try studioChatSetCustom(command: command) }) else { return }
        await start("custom", core: core)
    }

    @discardableResult
    private func perform(_ work: @escaping @Sendable () throws -> Void) async -> Bool {
        error = nil
        let result = await Task.detached { Result { try work() } }.value
        if case .failure(let failure) = result { error = Self.message(failure) }
        refresh()
        return error == nil
    }

    private static func message(_ error: any Error) -> String {
        if case FfiError.Failed(let text) = error { return text }
        return error.localizedDescription
    }

    private struct Snapshot: Decodable {
        let revision: UInt64
        let chat: UInt64
        let status: StudioChatStatus
        let agent: String
        let problem: StudioChatProblem?
        let queued: Bool
        let cost: String?
        let auth: [StudioChatSignIn]
        let permission: StudioChatPermission?
        let items: [StudioChatItem]
    }
}

private final class StudioChatForwarder: StudioChatObserver, @unchecked Sendable {
    nonisolated init() {}
    nonisolated func changed() {
        Task { @MainActor in StudioAgentChatModel.shared.changed() }
    }
}

// MARK: Rust's JSON

nonisolated public enum StudioChatStatus: String, Decodable, Sendable {
    case idle, starting, signIn, ready, working, stopping, failed
}

nonisolated public struct StudioChatProblem: Decodable, Equatable, Sendable {
    public let title: String
    public let detail: String
}

nonisolated public struct StudioChatSignIn: Decodable, Equatable, Identifiable, Sendable {
    public let id: String
    public let name: String
    public let description: String?
    public let terminal: Bool
}

nonisolated public struct StudioChatOption: Decodable, Equatable, Identifiable, Sendable {
    public let id: String
    public let name: String
    public let kind: String?
    public var allows: Bool { kind?.hasPrefix("allow") ?? false }
}

nonisolated public struct StudioChatPermission: Decodable, Equatable, Identifiable, Sendable {
    public let id: UInt64
    public let title: String
    /// One of Studio's own tools, so Undo reverses what it does.
    public let studio: Bool
    public let subject: String
    public let input: String
    public let options: [StudioChatOption]
    /// More questions behind this one.
    public let waiting: Int
}

/// One entry of the chat: `user`, `agent`, `thought`, `plan` and `note` have text; `tool` has the rest.
nonisolated public struct StudioChatItem: Decodable, Equatable, Identifiable, Sendable {
    public let id: UInt64
    public let kind: String
    public let text: String?
    public let title: String?
    public let studio: Bool?
    public let subject: String?
    /// running, done, failed or stopped.
    public let status: String?
    public let outcome: String?
    public let input: String?
    public let output: String?
}

nonisolated public struct StudioChatSetup: Decodable, Equatable, Sendable {
    public struct Agent: Decodable, Equatable, Identifiable, Sendable {
        public let id: String
        public let name: String
        public let provider: String
        /// ready, installable or needsNode.
        public let state: String
        public let detail: String
        public let download: String
        public let installed: Bool
        public let update: Bool
    }
    public struct Install: Decodable, Equatable, Sendable {
        public let agent: String
        public let running: Bool
        public let line: String
        public let error: String?
    }
    public let chosen: String?
    public let custom: String
    public let agents: [Agent]
    public let install: Install
}
#endif
