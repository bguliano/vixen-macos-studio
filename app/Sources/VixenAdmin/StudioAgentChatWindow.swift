import AppKit
import ImageIO
import QuickLook
import StudioAgent
import SwiftUI
import UniformTypeIdentifiers
import VixenBridge
import VixenKit

/// Agent Chat: ask an AI agent for changes to the show and watch them happen (`studio/AGENT-CHAT-DESIGN.md`). A window of its
/// own, so it stays beside whichever window the change shows in: a sequence, the show window or the 3D Preview.
struct StudioAgentChatWindow: View {
    @Environment(AdminModel.self) private var admin
    @State private var showingPast = false
    private var model: StudioAgentChatModel { .shared }

    var body: some View {
        Group {
            if admin.app.core == nil || model.setup == nil {
                ProgressView("Looking for agents…")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if model.choosing {
                StudioAgentChatSetup()
            } else {
                StudioAgentChatConversation()
            }
        }
        .frame(minWidth: 400, minHeight: 440)
        .navigationSubtitle(model.choosing ? "" : subtitle)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button { showingPast.toggle() } label: {
                    Label("Past Chats", systemImage: "clock.arrow.circlepath")
                }
                .help(model.status == .failed ? "Start the agent again to see its past chats" : "Open an earlier chat again")
                .disabled(model.choosing || model.chosen == nil || model.status == .failed)
                .popover(isPresented: $showingPast, arrowEdge: .bottom) {
                    StudioAgentChatPast { showingPast = false }
                }
            }
            ToolbarItem(placement: .primaryAction) {
                Button { newChat() } label: {
                    Label("New Chat", systemImage: "square.and.pencil")
                }
                .help("Clear this chat and start over with \(model.agentName.isEmpty ? "the agent" : model.agentName)")
                .disabled(model.choosing || model.chosen == nil || (model.items.isEmpty && model.status != .failed))
            }
            ToolbarItem(placement: .primaryAction) {
                Button { change() } label: {
                    Label(model.choosing ? "Back to Chat" : "Change Agent", systemImage: model.choosing ? "chevron.backward" : "gearshape")
                }
                .help(model.choosing ? "Go back to the chat" : "Choose, install or remove an agent")
                .disabled(model.choosing && model.chosen == nil)
            }
        }
        .task(id: admin.startupFinished) {
            guard admin.startupFinished else { return }
            await model.open()
        }
        .environment(\.openURL, OpenURLAction { url in
            // Links come from the agent: only web pages open, never files or other apps.
            guard ["http", "https"].contains(url.scheme?.lowercased() ?? "") else { return .discarded }
            admin.openExternally(url)
            return .handled
        })
        .onAppear(perform: installHarnessHook)
    }

    private var subtitle: String {
        let name = model.agentName.isEmpty ? (model.setup?.agents.first { $0.id == model.chosen }?.name ?? "") : model.agentName
        guard let cost = model.cost else { return name }
        return "\(name) · \(cost) this chat"
    }

    private func newChat() {
        guard let core = admin.app.core, let agent = model.chosen else { return }
        Task { await model.start(agent, core: core) }
    }

    private func change() {
        model.error = nil
        model.choosing.toggle()
        if model.chosen == nil { model.choosing = true }
        if model.choosing { Task { await model.loadSetup() } }
    }

    /// `{ "action": "hook", "name": "studio.chat", "path": ["state"] }`: `state`, `items <last n>`, `context`, `changes` and `past`
    /// report; `send`, `answer <option>`, `stop`, `new`, `setup`, `start <agent>`, `signIn <method>`, `leaveOut <kind>`, `includeAll`,
    /// `undo <title>`, `pastChats` and `reopen <title>` do what the matching button does.
    private func installHarnessHook() {
        guard UITestHarness.isActive else { return }
        UITestHarness.hooks["studio.chat"] = { args in
            guard let core = admin.app.core else { return "FAIL no show" }
            let argument = args.dropFirst().joined(separator: " ")
            switch args.first {
            case "state":
                break
            case "items":
                return model.items.suffix(Int(argument) ?? .max).map { item in
                    (item.kind == "tool"
                        ? "tool[\(item.status ?? "")] \(item.title ?? "") | \(item.outcome ?? "")"
                        : "\(item.kind): \(item.text ?? "")")
                        + ((item.pictures ?? []).isEmpty ? "" : " | pictures: \(item.pictures!.map(\.name).joined(separator: ", "))")
                        + ((item.context ?? []).isEmpty ? "" : " | with: \(item.context!.joined(separator: ", "))")
                }.joined(separator: "\n")
            case "context":
                return model.context.map { "\($0.kind): \($0.label)" }.joined(separator: "\n") + (model.leavesOut ? "\n(some left out)" : "")
            case "leaveOut":
                guard let part = model.context.first(where: { $0.kind == argument }) else { return "FAIL not there" }
                model.leaveOut(part)
            case "includeAll": model.includeAll()
            case "changes":
                return model.changes.sorted { $0.key < $1.key }.flatMap { reply, places in
                    places.map { "\(reply) \($0.title): \(StudioAgentChatChanges.words($0))\($0.undone ? " [undone]" : "")\($0.blocked == nil ? "" : " [blocked]")" }
                }.joined(separator: "\n")
            case "undo":
                for (reply, places) in model.changes.sorted(by: { $0.key > $1.key }) {
                    if let change = places.first(where: { $0.title == argument && !$0.undone }) {
                        await model.undo(change, of: reply, core: core)
                        return model.error ?? "ok"
                    }
                }
                return "FAIL nothing to undo"
            case "pastChats": showingPast.toggle()
            case "past": return "supported=\(model.past.supported.map(String.init) ?? "-") " + model.past.chats.map(\.title).joined(separator: ", ")
            case "reopen":
                guard let chat = model.past.chats.first(where: { $0.title == argument }) else { return "FAIL no such chat" }
                showingPast = false
                await model.reopen(chat, core: core)
            case "send":
                guard await model.send(argument.replacingOccurrences(of: "\\n", with: "\n"), core: core) else { return "FAIL \(model.error ?? "")" }
            case "answer":
                guard let question = model.permission, let option = question.options.first(where: { $0.id == argument }) else { return "FAIL nothing asked" }
                model.answer(question, with: option)
            case "stop": model.stop()
            case "new": newChat()
            case "setup": change()
            case "start": await model.start(argument, core: core)
            case "signIn":
                guard let method = model.auth.first(where: { $0.id == argument }) else { return "FAIL no method" }
                if let file = model.signIn(method) { admin.openExternally(file) }
            default: return "FAIL unknown"
            }
            try? await Task.sleep(for: .milliseconds(300))
            return "status=\(model.status.rawValue) choosing=\(model.choosing) items=\(model.items.count) permission=\(model.permission?.title ?? "none") "
                + "problem=\(model.problem?.title ?? "none") error=\(model.error ?? "none")"
        }
    }
}

// MARK: - Setup

private struct StudioAgentChatSetup: View {
    @Environment(AdminModel.self) private var admin
    @State private var custom = ""
    private var model: StudioAgentChatModel { .shared }

    var body: some View {
        Form {
            if let error = model.error ?? model.setup?.install.error {
                Section {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .foregroundStyle(.orange)
                        .textSelection(.enabled)
                }
            }
            Section {
                ForEach(model.setup?.agents ?? []) { agent in
                    StudioAgentChatAgentRow(agent: agent)
                }
            } header: {
                Text("Choose an Agent")
                Text("Ask for changes to your show in your own words. The agent makes them while you watch.")
            }
            Section {
                HStack {
                    TextField("Command", text: $custom, prompt: Text("gemini --acp"))
                        .labelsHidden()
                        .font(.system(.body, design: .monospaced))
                        .onSubmit(startCustom)
                        .accessibilityLabel("Command that starts your agent")
                    Button("Start Chat", action: startCustom)
                        .disabled(custom.trimmingCharacters(in: .whitespaces).isEmpty)
                        .accessibilityLabel("Start chat with this command")
                }
            } header: {
                Text("Another Agent")
            } footer: {
                Text("The command for any agent that speaks ACP (Agent Client Protocol).")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            Section("Good to Know") {
                note("Your messages, and what the agent reads from your show, go to the agent’s provider. Using it may cost money on your account there.",
                     image: "network")
                note("The agent is its own program, with its own access to files and commands on this Mac. Vixen Studio doesn’t limit that. When the agent asks for permission, you decide here.",
                     image: "hand.raised")
                note("Changes to your show appear as they’re made, and Edit ▸ Undo takes them back. Agents can’t control real lights unless you allow it in Settings ▸ Agents.",
                     image: "arrow.uturn.backward")
            }
        }
        .formStyle(.grouped)
        .onAppear { custom = model.setup?.custom ?? "" }
    }

    private func note(_ text: String, image: String) -> some View {
        Label {
            Text(text)
                .fixedSize(horizontal: false, vertical: true)
        } icon: {
            Image(systemName: image)
                .foregroundStyle(.secondary)
        }
        .font(.callout)
        .accessibilityElement(children: .combine)
    }

    private func startCustom() {
        guard let core = admin.app.core else { return }
        Task { await model.startCustom(custom, core: core) }
    }
}

private struct StudioAgentChatAgentRow: View {
    @Environment(AdminModel.self) private var admin
    let agent: StudioChatSetup.Agent
    private var model: StudioAgentChatModel { .shared }

    var body: some View {
        let install = model.setup?.install
        let installing = install?.running == true && install?.agent == agent.id
        HStack(alignment: .center, spacing: StudioMetrics.spacingM) {
            VStack(alignment: .leading, spacing: 2) {
                Text(agent.name)
                    .font(.headline)
                Text(installing ? install?.line ?? "" : "\(agent.provider). \(agent.detail)")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 0)
            if installing {
                ProgressView()
                    .controlSize(.small)
                Button("Cancel") { model.cancelInstall() }
            } else {
                if agent.installed {
                    Menu {
                        if agent.update { Button("Update (\(agent.download))") { Task { await model.install(agent.id) } } }
                        Button("Remove \(agent.name)", role: .destructive) { Task { await model.remove(agent.id) } }
                    } label: {
                        Label("More for \(agent.name)", systemImage: "ellipsis")
                    }
                    .labelStyle(.iconOnly)
                    .menuIndicator(.hidden)
                    .fixedSize()
                    .help("Update or remove the copy Vixen Studio installed")
                }
                switch agent.state {
                case "ready":
                    Button("Start Chat") {
                        guard let core = admin.app.core else { return }
                        Task { await model.start(agent.id, core: core) }
                    }
                    .buttonStyle(.borderedProminent)
                    .accessibilityLabel("Start chat with \(agent.name)")
                case "installable":
                    Button("Install") { Task { await model.install(agent.id) } }
                        .help("Download \(agent.name) from npm (\(agent.download)) into Vixen Studio’s own folder")
                        .accessibilityLabel("Install \(agent.name), \(agent.download)")
                        .disabled(install?.running == true)
                default:
                    Button("Get Node.js") { if let url = URL(string: "https://nodejs.org/en/download") { admin.openExternally(url) } }
                        .accessibilityLabel("Get Node.js for \(agent.name)")
                }
            }
        }
        .padding(.vertical, 2)
    }
}

// MARK: - Conversation

private struct StudioAgentChatConversation: View {
    @Environment(AdminModel.self) private var admin
    @State private var draft = ""
    /// How many of the latest messages show. All of them are laid out: a lazy stack guesses the heights of what it hasn't drawn, and
    /// after one very long answer it can guess so wrong that the window looks empty.
    @State private var latest = 200
    @State private var position = ScrollPosition(edge: .bottom)
    /// The newest message is in sight, so the chat stays with it. Scrolling up lets go.
    @State private var following = true
    @FocusState private var composing: Bool
    private var model: StudioAgentChatModel { .shared }

    private static let examples = [
        "What’s in my show?",
        "Add a slow blue fade to the roofline",
        "Build a 3D scene of my front yard from my previews",
    ]

    var body: some View {
        VStack(spacing: 0) {
            if model.items.isEmpty, model.opening {
                ProgressView("Opening the chat…")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if model.items.isEmpty {
                empty
            } else {
                Divider() // Keeps the messages from scrolling behind the title.
                transcript
            }
            VStack(spacing: StudioMetrics.spacingS) {
                if let permission = model.permission {
                    StudioAgentChatPermissionCard(permission: permission, agent: model.agentName)
                        .id(permission.id)
                }
                banner
                StudioAgentChatOpenParts()
                composer
            }
            .padding(StudioMetrics.spacingM)
        }
        .onAppear { composing = true }
        .task(id: admin.app.core == nil) {
            if let core = admin.app.core { await model.follow(core: core) }
        }
        .onChange(of: model.permission) { _, permission in
            guard let permission else { return }
            AccessibilityNotification.Announcement("\(model.agentName) asks to \(permission.title)").post()
            if !UITestHarness.isActive { NSApp.requestUserAttention(.informationalRequest) }
        }
        .onChange(of: model.status) { old, status in
            if status == .ready, old == .working || old == .stopping {
                AccessibilityNotification.Announcement("\(model.agentName) has finished").post()
            }
        }
    }

    private var empty: some View {
        ContentUnavailableView {
            Label("Ask for a Change to Your Show", systemImage: "sparkles")
        } description: {
            Text("The agent works on the show you have open. You see each change as it’s made, and Edit ▸ Undo takes it back.")
        } actions: {
            VStack(spacing: StudioMetrics.spacingS) {
                ForEach(Self.examples, id: \.self) { example in
                    Button {
                        draft = example
                        composing = true
                    } label: {
                        Text(example)
                            .multilineTextAlignment(.center)
                    }
                    .buttonStyle(.link)
                    .accessibilityHint("Puts this in the message field")
                }
            }
        }
        .frame(maxHeight: .infinity)
    }

    private var transcript: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: StudioMetrics.spacingM) {
                if model.items.count > latest {
                    Button("Show Earlier Messages") { latest += 200 }
                        .buttonStyle(.link)
                        .frame(maxWidth: .infinity)
                }
                ForEach(model.items.suffix(latest)) { item in
                    StudioAgentChatItemView(item: item, agent: model.agentName)
                    if let reply = model.replyEnds[item.id], reply != model.currentReply, let changes = model.changes[reply] {
                        StudioAgentChatChanges(reply: reply, changes: changes)
                    }
                }
                if model.isBusy, model.permission == nil {
                    HStack(spacing: StudioMetrics.spacingS) {
                        ProgressView()
                            .controlSize(.small)
                        Text(model.status == .stopping ? "Stopping…" : "Working…")
                            .foregroundStyle(.secondary)
                    }
                    .accessibilityElement(children: .combine)
                }
            }
            .padding(StudioMetrics.spacingL)
        }
        .defaultScrollAnchor(.bottom)
        .scrollPosition($position)
        .onScrollGeometryChange(for: Extent.self) { Extent(content: $0.contentSize.height, visible: $0.containerSize.height, below: $0.contentSize.height - $0.visibleRect.maxY) } action: { old, now in
            // The anchor alone loses the end when the window shrinks or something is added below, such as what a reply changed.
            if old.content != now.content || old.visible != now.visible {
                if following { position.scrollTo(edge: .bottom) }
            } else {
                following = now.below < 40
            }
        }
        .clipped()
        .accessibilityLabel("Chat")
    }

    private struct Extent: Equatable {
        let content: CGFloat
        let visible: CGFloat
        /// How much is out of sight below.
        let below: CGFloat
    }

    /// What stands between the user and an answer, with the way past it.
    @ViewBuilder
    private var banner: some View {
        if model.status == .starting, !(model.opening && model.items.isEmpty) {
            HStack(spacing: StudioMetrics.spacingS) {
                ProgressView()
                    .controlSize(.small)
                Text(model.opening ? "Opening the chat…"
                    : model.queued ? "Starting \(model.agentName). Your message goes as soon as it’s ready." : "Starting \(model.agentName)…")
                    .foregroundStyle(.secondary)
                Spacer(minLength: 0)
            }
            .font(.callout)
        } else if model.status == .signIn {
            StudioAgentChatBanner(title: "Sign in to use \(model.agentName)", image: "person.crop.circle.badge.questionmark",
                                  detail: signInDetail) {
                ForEach(model.auth) { method in
                    Button(method.name) {
                        if let file = model.signIn(method) { admin.openExternally(file) }
                    }
                    .help(method.description ?? "Sign in with \(method.name)")
                }
                Button("Try Again", action: tryAgain)
                    .help("Check again after signing in")
            }
        } else if model.status == .failed {
            StudioAgentChatBanner(title: model.problem?.title ?? "The agent stopped", image: "exclamationmark.triangle",
                                  detail: model.problem?.detail ?? "") {
                Button("Try Again", action: tryAgain)
                Button("Change Agent") { model.choosing = true }
            }
        }
        if let error = model.error {
            Label(error, systemImage: "exclamationmark.triangle")
                .font(.callout)
                .foregroundStyle(.orange)
                .frame(maxWidth: .infinity, alignment: .leading)
                .textSelection(.enabled)
        }
    }

    private var signInDetail: String {
        if let problem = model.problem { return "\(problem.title): \(problem.detail)" }
        return model.auth.contains { $0.terminal }
            ? "Signing in opens Terminal. Come back and click Try Again when it’s done. Vixen Studio never sees your password."
            : "The agent signs in with its provider itself. Vixen Studio never sees your password."
    }

    private var composer: some View {
        HStack(alignment: .bottom, spacing: StudioMetrics.spacingS) {
            TextField("Message", text: $draft, prompt: Text("Ask for a change to your show"), axis: .vertical)
                .textFieldStyle(.plain)
                .lineLimit(1...8)
                .focused($composing)
                .onSubmit(send)
                .padding(.vertical, 7)
                .padding(.horizontal, StudioMetrics.spacingM)
                .background(.background.secondary, in: RoundedRectangle(cornerRadius: StudioMetrics.cornerRadius, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: StudioMetrics.cornerRadius, style: .continuous).strokeBorder(.separator))
                .help("Return sends. Option-Return starts a new line.")
                .accessibilityLabel("Message to \(model.agentName.isEmpty ? "the agent" : model.agentName)")
            if model.isBusy {
                Button(role: .cancel) { model.stop() } label: {
                    Label(model.status == .stopping ? "Stop Now" : "Stop", systemImage: "stop.fill")
                }
                .keyboardShortcut(".", modifiers: .command)
                .controlSize(.large)
                .help(model.status == .stopping ? "End the agent without waiting for it" : "Stop the agent (⌘.). Changes it has made stay, and Edit ▸ Undo takes them back.")
            } else {
                Button(action: send) {
                    Label("Send", systemImage: "arrow.up")
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .disabled(!canSend)
                .help("Send (Return)")
            }
        }
    }

    private var canSend: Bool {
        !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !model.queued && !model.opening && !model.isBusy && model.status != .failed
    }

    private func send() {
        guard canSend, let core = admin.app.core else { return }
        let text = draft
        draft = ""
        following = true
        position.scrollTo(edge: .bottom)
        Task {
            // A message that couldn't go comes back to the field.
            if await !model.send(text, core: core), draft.isEmpty { draft = text }
        }
    }

    private func tryAgain() {
        guard let core = admin.app.core, let agent = model.chosen else { return }
        Task { await model.start(agent, keep: true, core: core) }
    }
}

private struct StudioAgentChatBanner<Actions: View>: View {
    let title: String
    let image: String
    let detail: String
    @ViewBuilder let actions: Actions

    var body: some View {
        VStack(alignment: .leading, spacing: StudioMetrics.spacingS) {
            Label(title, systemImage: image)
                .font(.headline)
            if !detail.isEmpty {
                ScrollView {
                    Text(detail)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 110)
                .fixedSize(horizontal: false, vertical: true)
            }
            ViewThatFits(in: .horizontal) {
                HStack { actions }
                VStack(alignment: .leading) { actions }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .studioCard()
    }
}

/// The agent's question before it runs something. No button is the default: Return in the message field must never allow
/// anything.
private struct StudioAgentChatPermissionCard: View {
    let permission: StudioChatPermission
    let agent: String

    var body: some View {
        VStack(alignment: .leading, spacing: StudioMetrics.spacingS) {
            Label("Allow \(agent) to do this?", systemImage: "hand.raised")
                .font(.headline)
            Text(permission.title)
                .fontWeight(.medium)
                .textSelection(.enabled)
                .lineLimit(6)
            if permission.studio {
                if !permission.subject.isEmpty {
                    Text(permission.subject)
                        .foregroundStyle(.secondary)
                }
                if !permission.input.isEmpty {
                    DisclosureGroup("Details") { StudioAgentChatCode(text: permission.input) }
                        .font(.callout)
                }
            } else {
                Text("This is the agent’s own tool, not one of Vixen Studio’s. Edit ▸ Undo can’t take it back.")
                    .font(.callout)
                    .foregroundStyle(.orange)
                    .fixedSize(horizontal: false, vertical: true)
                if !permission.input.isEmpty { StudioAgentChatCode(text: permission.input) }
            }
            ViewThatFits(in: .horizontal) {
                HStack { buttons }
                VStack(alignment: .leading) { buttons }
            }
            if permission.waiting > 0 {
                Text("\(permission.waiting) more to answer after this")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .studioCard()
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Permission question")
    }

    private var buttons: some View {
        ForEach(permission.options) { option in
            Button(option.name) { StudioAgentChatModel.shared.answer(permission, with: option) }
        }
    }
}

private struct StudioAgentChatItemView: View {
    let item: StudioChatItem
    let agent: String

    var body: some View {
        switch item.kind {
        case "user":
            VStack(alignment: .trailing, spacing: StudioMetrics.spacingXS) {
                Text(item.text ?? "")
                    .textSelection(.enabled)
                    .padding(.vertical, StudioMetrics.spacingS)
                    .padding(.horizontal, StudioMetrics.spacingM)
                    .background(Color.accentColor.opacity(0.18), in: RoundedRectangle(cornerRadius: StudioMetrics.cornerRadius, style: .continuous))
                    .accessibilityLabel("You: \(item.text ?? "")")
                if let context = item.context, !context.isEmpty {
                    Text("With \(context.formatted(.list(type: .and)))")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.trailing)
                }
            }
            .frame(maxWidth: .infinity, alignment: .trailing)
            .padding(.leading, 40)
        case "picture":
            StudioAgentChatPictures(pictures: item.pictures ?? [])
        case "agent":
            StudioAgentChatMarkdown(text: item.text ?? "")
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityElement(children: .combine)
                .accessibilityLabel("\(agent): \(item.text ?? "")")
        case "thought":
            DisclosureGroup("Thinking") {
                Text(item.text ?? "")
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .font(.callout)
            .foregroundStyle(.secondary)
        case "plan":
            VStack(alignment: .leading, spacing: StudioMetrics.spacingXS) {
                Text("Plan")
                    .font(.headline)
                Text(item.text ?? "")
            }
            .font(.callout)
            .frame(maxWidth: .infinity, alignment: .leading)
            .studioCard(padding: StudioMetrics.spacingS)
            .accessibilityElement(children: .combine)
        case "tool":
            StudioAgentChatToolView(item: item)
        default:
            Text(item.text ?? "")
                .font(.callout)
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity)
                .multilineTextAlignment(.center)
        }
    }
}

private struct StudioAgentChatToolView: View {
    let item: StudioChatItem

    var body: some View {
        let hasDetails = !(item.input ?? "").isEmpty || !(item.output ?? "").isEmpty
        VStack(alignment: .leading, spacing: StudioMetrics.spacingXS) {
            HStack(alignment: .firstTextBaseline, spacing: StudioMetrics.spacingS) {
                icon
                VStack(alignment: .leading, spacing: 2) {
                    Text(heading)
                        .lineLimit(3)
                    if let outcome = item.outcome, !outcome.isEmpty {
                        Text(outcome)
                            .foregroundStyle(item.status == "failed" ? Color.orange : .secondary)
                            .textSelection(.enabled)
                    }
                    if item.studio == false {
                        Text("The agent’s own tool")
                            .foregroundStyle(.secondary)
                    }
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel("\(heading), \(statusWords). \(item.outcome ?? "")")
            if let pictures = item.pictures, !pictures.isEmpty { StudioAgentChatPictures(pictures: pictures) }
            if hasDetails {
                DisclosureGroup("Details") {
                    VStack(alignment: .leading, spacing: StudioMetrics.spacingS) {
                        if let input = item.input, !input.isEmpty { StudioAgentChatCode(text: input) }
                        if let output = item.output, !output.isEmpty { StudioAgentChatCode(text: output) }
                    }
                }
                .foregroundStyle(.secondary)
                .accessibilityLabel("Details of \(heading)")
            }
        }
        .font(.callout)
        .frame(maxWidth: .infinity, alignment: .leading)
        .studioCard(padding: StudioMetrics.spacingS)
    }

    private var heading: String {
        let subject = item.subject ?? ""
        return subject.isEmpty || item.studio == false ? item.title ?? "" : "\(item.title ?? ""): \(subject)"
    }

    private var statusWords: String {
        switch item.status {
        case "done": "done"
        case "failed": "failed"
        case "stopped": "stopped"
        default: "running"
        }
    }

    @ViewBuilder
    private var icon: some View {
        switch item.status {
        case "done": Image(systemName: "checkmark.circle").foregroundStyle(.green)
        case "failed": Image(systemName: "exclamationmark.triangle").foregroundStyle(.orange)
        case "stopped": Image(systemName: "stop.circle").foregroundStyle(.secondary)
        default: ProgressView().controlSize(.mini)
        }
    }
}

/// What goes along with the next message: what's open and selected. Each part shows exactly what the agent gets, and can be left
/// out.
private struct StudioAgentChatOpenParts: View {
    @State private var reading: StudioChatOpenPart?
    private var model: StudioAgentChatModel { .shared }

    var body: some View {
        if !model.context.isEmpty || model.leavesOut {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: StudioMetrics.spacingS) { parts }
                VStack(alignment: .leading, spacing: StudioMetrics.spacingXS) { parts }
            }
            .font(.callout)
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Sent with your message")
        }
    }

    @ViewBuilder
    private var parts: some View {
        ForEach(model.context) { part in
            HStack(spacing: StudioMetrics.spacingXS) {
                Button { reading = part } label: {
                    Label(part.label, systemImage: image(part.kind))
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .frame(maxWidth: 220, alignment: .leading)
                        .fixedSize()
                }
                .help("Sent with your message. Click to see what the agent gets.")
                .accessibilityLabel("\(part.label), sent with your message")
                .popover(isPresented: Binding(get: { reading?.id == part.id }, set: { if !$0 { reading = nil } })) {
                    VStack(alignment: .leading, spacing: StudioMetrics.spacingS) {
                        Text("The agent gets this with your message:")
                            .font(.headline)
                        ScrollView {
                            Text(part.text)
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .frame(maxHeight: 220)
                        .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding()
                    .frame(width: 340)
                }
                Button { model.leaveOut(part) } label: {
                    Label("Leave Out \(part.label)", systemImage: "xmark")
                }
                .labelStyle(.iconOnly)
                .foregroundStyle(.secondary)
                .help("Leave this out of your messages")
            }
            .buttonStyle(.plain)
            .padding(.vertical, 3)
            .padding(.horizontal, StudioMetrics.spacingS)
            .background(.background.secondary, in: Capsule())
            .overlay(Capsule().strokeBorder(.separator))
        }
        if model.leavesOut {
            Button { model.includeAll() } label: {
                Label("Add What’s Open", systemImage: "plus")
            }
            .buttonStyle(.link)
            .fixedSize()
            .help("Tell the agent what you have open and selected")
        }
    }

    private func image(_ kind: String) -> String {
        switch kind {
        case "sequence": "waveform"
        case "selection": "selection.pin.in.out"
        default: "cube.transparent"
        }
    }
}

/// What a reply changed, place by place, each with an Undo for all of it.
private struct StudioAgentChatChanges: View {
    @Environment(AdminModel.self) private var admin
    let reply: UInt64
    let changes: [StudioChatChange]
    private var model: StudioAgentChatModel { .shared }

    var body: some View {
        VStack(alignment: .leading, spacing: StudioMetrics.spacingS) {
            Label("Changed", systemImage: "pencil.line")
                .font(.headline)
            ForEach(changes) { change in
                HStack(alignment: .firstTextBaseline, spacing: StudioMetrics.spacingM) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(change.title)
                            .fontWeight(.medium)
                        Text(Self.words(change))
                            .foregroundStyle(.secondary)
                            .strikethrough(change.undone)
                        if let blocked = change.blocked {
                            Text(blocked)
                                .foregroundStyle(.secondary)
                                .font(.caption)
                        }
                    }
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityElement(children: .combine)
                    Spacer(minLength: 0)
                    if change.undone {
                        Text("Undone")
                            .foregroundStyle(.secondary)
                    } else {
                        Button("Undo") {
                            guard let core = admin.app.core else { return }
                            Task { await model.undo(change, of: reply, core: core) }
                        }
                        .disabled(change.blocked != nil || model.isBusy)
                        .help(change.blocked ?? (model.isBusy ? "Wait until the agent has finished" : "Take back everything this reply changed here"))
                        .accessibilityLabel("Undo changes to \(change.title)")
                    }
                }
            }
        }
        .font(.callout)
        .frame(maxWidth: .infinity, alignment: .leading)
        .studioCard(padding: StudioMetrics.spacingS)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("What this reply changed")
    }

    /// “Add effects, Change effects (3 times)”.
    static func words(_ change: StudioChatChange) -> String {
        let shown = change.labels.prefix(4).map { $0.count == 1 ? $0.label : "\($0.label) (\($0.count) times)" }
        let more = change.labels.count - shown.count
        return (shown + (more > 0 ? ["\(more) more"] : [])).joined(separator: ", ")
    }
}

/// The agent's past chats, newest first.
private struct StudioAgentChatPast: View {
    @Environment(AdminModel.self) private var admin
    let done: () -> Void
    private var model: StudioAgentChatModel { .shared }

    var body: some View {
        VStack(alignment: .leading, spacing: StudioMetrics.spacingS) {
            Text("Past Chats")
                .font(.headline)
            if model.past.supported == false {
                note("\(model.agentName) can’t open earlier chats again.")
            } else if let problem = model.error ?? model.past.problem {
                note(problem)
            } else if model.status == .signIn {
                note("Sign in to see your past chats.")
            } else if !model.past.chats.isEmpty {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(model.past.chats) { chat in
                            Button {
                                guard let core = admin.app.core else { return }
                                done()
                                Task { await model.reopen(chat, core: core) }
                            } label: {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(chat.title)
                                        .lineLimit(2)
                                    if let date = Self.date(chat.updated) {
                                        Text(date.formatted(.relative(presentation: .named)))
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                    }
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.vertical, StudioMetrics.spacingXS)
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .help("Open this chat again")
                            Divider()
                        }
                    }
                }
                .frame(maxHeight: 320)
                .fixedSize(horizontal: false, vertical: true)
                note("Kept by \(model.agentName), not by Vixen Studio. Your show stays as it is now.")
            } else if model.past.loading || model.past.supported == nil {
                ProgressView()
                    .controlSize(.small)
                    .frame(maxWidth: .infinity)
            } else {
                note("No past chats yet.")
            }
        }
        .padding()
        .frame(width: 300)
        .task {
            if let core = admin.app.core { await model.loadPast(core: core) }
        }
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .font(.callout)
            .foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
    }

    private static func date(_ text: String?) -> Date? {
        guard let text else { return nil }
        return (try? Date(text, strategy: .iso8601)) ?? (try? Date(text, strategy: Date.ISO8601FormatStyle(includingFractionalSeconds: true)))
    }
}

/// Pictures the agent looked at or sent. A click opens one full size in Quick Look.
private struct StudioAgentChatPictures: View {
    let pictures: [StudioChatPicture]

    var body: some View {
        ForEach(pictures) { StudioAgentChatPictureView(picture: $0) }
    }
}

private struct StudioAgentChatPictureView: View {
    let picture: StudioChatPicture
    @State private var image: CGImage?
    @State private var gone = false
    @State private var file: URL?

    var body: some View {
        Group {
            if let image {
                Button(action: open) {
                    Image(decorative: image, scale: 1)
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .clipShape(RoundedRectangle(cornerRadius: StudioMetrics.smallCornerRadius, style: .continuous))
                        .frame(maxWidth: min(CGFloat(image.width), 460), maxHeight: 260, alignment: .leading)
                }
                .buttonStyle(.plain)
                .help("Click to see it full size")
                .accessibilityLabel("Picture \(picture.name)")
                .contextMenu { Button("Copy Picture", action: copy) }
            } else {
                Text(gone ? "This picture is no longer kept." : "Loading the picture…")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
        }
        .quickLookPreview($file)
        .onChange(of: file) { old, now in
            if now == nil, let old { try? FileManager.default.removeItem(at: old.deletingLastPathComponent()) }
        }
        .task(id: picture.id) {
            let id = picture.id
            image = await Task.detached { Self.shown(id) }.value
            gone = image == nil
        }
    }

    /// Scaled down: a contact sheet can be far larger than the window.
    nonisolated private static func shown(_ id: UInt64) -> CGImage? {
        guard let data = studioChatPicture(id: id), let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true, kCGImageSourceThumbnailMaxPixelSize: 1200,
        ] as CFDictionary)
    }

    /// Quick Look takes a file, so it gets a copy that goes when it closes.
    private func open() {
        guard let data = studioChatPicture(id: picture.id) else { return gone = true }
        let folder = FileManager.default.temporaryDirectory.appending(path: "Vixen Studio Agent Chat/\(UUID().uuidString)")
        let type = CGImageSourceCreateWithData(data as CFData, nil).flatMap(CGImageSourceGetType).flatMap { UTType($0 as String) } ?? .png
        let name = (picture.name as NSString).deletingPathExtension
        let url = folder.appending(path: name).appendingPathExtension(for: type)
        do {
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try data.write(to: url)
            file = url
        } catch {
            StudioAgentChatModel.shared.error = "The picture couldn’t be opened: \(error.localizedDescription)"
        }
    }

    private func copy() {
        guard let data = studioChatPicture(id: picture.id), let image = NSImage(data: data) else { return gone = true }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.writeObjects([image])
    }
}

private struct StudioAgentChatCode: View {
    let text: String

    var body: some View {
        ScrollView([.vertical, .horizontal]) {
            Text(text)
                .font(.system(.caption, design: .monospaced))
                .textSelection(.enabled)
                .fixedSize()
                .padding(StudioMetrics.spacingS)
        }
        .defaultScrollAnchor(.topLeading)
        .frame(maxWidth: .infinity, maxHeight: 140, alignment: .topLeading)
        .fixedSize(horizontal: false, vertical: true)
        .background(.background.tertiary, in: RoundedRectangle(cornerRadius: StudioMetrics.smallCornerRadius, style: .continuous))
    }
}

/// An agent's message: paragraphs, lists and headings with inline Markdown, and code blocks.
private struct StudioAgentChatMarkdown: View {
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: StudioMetrics.spacingS) {
            // Every second part is inside ``` fences; the last may still be streaming.
            ForEach(Array(text.components(separatedBy: "```").enumerated()), id: \.offset) { index, part in
                if index.isMultiple(of: 2) {
                    let prose = part.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !prose.isEmpty {
                        Text(Self.styled(prose))
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                } else {
                    StudioAgentChatCode(text: Self.code(part))
                }
            }
        }
    }

    private static func code(_ part: String) -> String {
        guard let end = part.firstIndex(of: "\n") else { return part }
        return part[part.index(after: end)...].trimmingCharacters(in: .newlines)
    }

    private static func styled(_ prose: String) -> AttributedString {
        var result = AttributedString()
        for (index, line) in prose.components(separatedBy: "\n").enumerated() {
            if index > 0 { result += AttributedString("\n") }
            var line = line
            let hashes = line.prefix { $0 == "#" }.count
            let heading = (1...6).contains(hashes) && line.dropFirst(hashes).first == " "
            if heading { line = String(line.dropFirst(hashes + 1)) }
            let indent = line.prefix { $0 == " " }
            for bullet in ["- ", "* "] where line.dropFirst(indent.count).hasPrefix(bullet) {
                line = indent + "• " + line.dropFirst(indent.count + 2)
            }
            var styled = (try? AttributedString(markdown: line, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(line)
            if heading { styled.font = .headline }
            result += styled
        }
        return result
    }
}
