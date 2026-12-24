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
    /// A past chat is being opened.
    public private(set) var opening = false
    public private(set) var past = StudioChatPast()
    /// What the user has open, as the agent would be told.
    public private(set) var open: [StudioChatOpenPart] = []
    /// What each reply changed that Undo still knows of, by reply number.
    public private(set) var changes: [UInt64: [StudioChatChange]] = [:]
    /// The last item of each reply, with the reply's number: what it changed is shown after it.
    public private(set) var replyEnds: [UInt64: UInt64] = [:]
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
    /// Parts of `open` the user took out. One about something else, such as another selection, is a new part.
    private var removed: Set<String> = []

    private init() {}

    /// What goes along with the next message.
    public var context: [StudioChatOpenPart] {
        let sequenceOut = open.contains { $0.kind == "sequence" && removed.contains($0.id) }
        return open.filter { !removed.contains($0.id) && !($0.kind == "selection" && sequenceOut) }
    }
    /// Something open was taken out.
    public var leavesOut: Bool { context.count < open.count }
    /// The reply being given now.
    public var currentReply: UInt64? { isBusy ? items.last { $0.kind == "user" }?.reply : nil }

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

    /// Keeps what's open and what replies changed up to date for as long as the window shows the chat. Both can change in any
    /// window, so this looks twice a second, as the sequencer does.
    public func follow(core: VixenCore) async {
        while !Task.isCancelled {
            await look(core: core)
            try? await Task.sleep(for: .milliseconds(500))
        }
    }

    private func look(core: VixenCore) async {
        let sequence = StudioChatOpenDocuments.shared.sequence?()
        let scene = StudioChatOpenDocuments.shared.scene?()
        let replied = items.contains { ($0.reply ?? 0) > 0 }
        // Off the main thread: an agent's edit can hold a sequence for a moment.
        let (texts, changed) = await Task.detached {
            ([sequence.map { $0.session.studioChatContext(selected: $0.selected) },
              scene.map { core.studioChatSceneContext(scene: $0.id, selected: $0.selected) }],
             replied ? core.studioChatChanges() : "[]")
        }.value
        let parts = texts.compactMap { $0 }.flatMap { (try? JSONDecoder().decode([StudioChatOpenPart].self, from: Data($0.utf8))) ?? [] }
        if parts != open {
            open = parts
            removed.formIntersection(parts.map(\.id))
        }
        let replies = (try? JSONDecoder().decode([StudioChatReplyChanges].self, from: Data(changed.utf8))) ?? []
        let next = Dictionary(replies.map { ($0.reply, $0.places) }, uniquingKeysWith: { first, _ in first })
        if next != changes { changes = next }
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
        if !next.items.isEmpty || items.isEmpty {
            var ends: [UInt64: UInt64] = [:]
            var reply: UInt64 = 0
            for (index, item) in items.enumerated() {
                if item.kind == "user" { reply = item.reply ?? 0 }
                if reply > 0, index + 1 == items.count || items[index + 1].kind == "user" { ends[item.id] = reply }
            }
            if ends != replyEnds { replyEnds = ends }
        }
        if opening != next.opening { opening = next.opening }
        if past != next.past { past = next.past }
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
        // Exactly what the window shows, not what may have been opened since.
        let parts = context.map { StudioChatPart(label: $0.label, text: $0.text) }
        return await perform { try studioChatSend(text: text, context: parts) }
    }

    /// Leaves a part out of the messages, until it's about something else.
    public func leaveOut(_ part: StudioChatOpenPart) { removed.insert(part.id) }
    public func includeAll() { removed = [] }

    /// Asks for the agent's past chats, starting the chosen agent first when none is running.
    public func loadPast(core: VixenCore) async {
        if status == .idle, items.isEmpty, let agent = chosen {
            await start(agent, core: core)
            guard error == nil else { return }
        }
        await perform { try studioChatListPast() }
    }

    public func reopen(_ chat: StudioChatPast.Chat, core: VixenCore) async {
        guard let agent = chosen else { return }
        await perform { try core.studioChatReopen(agent: agent, chat: chat.id) }
    }

    public func undo(_ change: StudioChatChange, of reply: UInt64, core: VixenCore) async {
        await perform { _ = try core.studioChatUndo(reply: reply, place: change.place) }
        await look(core: core)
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
        let opening: Bool
        let past: StudioChatPast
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
    public let pictures: [StudioChatPicture]?
    /// The user's messages: what went along, and the number of the reply, or 0 in a chat that was reopened.
    public let context: [String]?
    public let reply: UInt64?
}

/// `studioChatPicture` gives the file.
nonisolated public struct StudioChatPicture: Decodable, Equatable, Identifiable, Sendable {
    public let id: UInt64
    public let name: String
}

nonisolated public struct StudioChatPast: Decodable, Equatable, Sendable {
    public struct Chat: Decodable, Equatable, Identifiable, Sendable {
        public let id: String
        public let title: String
        /// ISO 8601.
        public let updated: String?
    }
    /// Whether the agent can reopen chats; nil until it has said.
    public var supported: Bool?
    public var loading = false
    public var problem: String?
    public var chats: [Chat] = []
}

/// Something open: `sequence`, `selection` or `scene`.
nonisolated public struct StudioChatOpenPart: Decodable, Equatable, Identifiable, Sendable {
    public let kind: String
    public let id: String
    public let label: String
    /// What the agent is told.
    public let text: String
}

/// What one reply changed in one place: a sequence, or the show.
nonisolated public struct StudioChatChange: Decodable, Equatable, Identifiable, Sendable {
    public struct Label: Decodable, Equatable, Sendable {
        public let label: String
        public let count: Int
    }
    public let place: String
    public let title: String
    public let labels: [Label]
    public let undone: Bool
    /// Why Undo can't take it back now.
    public let blocked: String?
    public var id: String { place }
}

nonisolated private struct StudioChatReplyChanges: Decodable, Sendable {
    let reply: UInt64
    let places: [StudioChatChange]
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
