# Agent Chat: design

Chat with an AI agent inside Vixen Studio, over ACP (Agent Client Protocol). Studio-only; vanilla never gets it. Requested by
Braden on 2026-12-23. Stage S1 (backlog B176) is in; S2 is next. This file is the living design: keep it current.

Only "Braden asked for" is his. The rest is a proposal that changes, with the reason recorded, where the code or the protocol
shows a better way.

## Braden asked for

- Chat with an agent inside Vixen Studio, over ACP (Agent Client Protocol).
- The agent makes its changes through Studio's existing MCP tools.

## Proposed requirements

- Studio is the ACP client. It starts a locally installed agent as a child process and talks to it over stdio.
- Agent-neutral: at least Claude and Codex through their ACP adapters, plus a custom command. No agent is bundled.
- `session/new` passes `vixen-studio-mcp` for the open profile in `mcpServers` (stdio, absolute path), so the agent
  attaches to the running app's session and shares its documents and undo. Don't write a second set of tools.
- The panel streams replies, shows tool calls and their results in plain words, and has Stop (`session/cancel`), New Chat
  and a clear state when the agent is missing, signed out or has crashed. Setup should need no documentation.
- Permission requests from the agent (`session/request_permission`) are shown to the user and never auto-approved.
- Existing safety stays as it is: tool confirmations, undo, and the local-only Live Output permission, which stays off
  each launch. Chat must not add a way around any of them.
- Don't advertise ACP file-system or terminal capabilities unless a feature needs them. An agent may still have its own
  file and shell tools, so say so plainly in the setup UI rather than implying it is sandboxed.
- Sign-in belongs to the agent. Studio never reads, stores or logs its credentials. Say in the setup UI that messages and
  show details go to the chosen agent's provider and that its usage may cost money.
- Nothing starts until the user opens the chat and picks an agent. No cost when unused, and no slowing of live output,
  audio or playback while used. The child process ends with the app.
- Follow `docs/UI_GUIDE.md`, including VoiceOver and keyboard access.

## Technical design (S1)

| Part | Where |
|---|---|
| Finding, installing and starting agents | `crates/studio-chat/src/agents.rs` |
| The ACP client and the chat's state | `crates/studio-chat/src/chat.rs` |
| Tool calls and results in plain words | `crates/studio-chat/src/words.rs` |
| Swift boundary | `crates/vixen-ffi/src/studio_chat.rs` |
| The window's model | `app/Sources/StudioAgent/StudioAgentChat.swift` |
| The window | `app/Sources/VixenAdmin/StudioAgentChatWindow.swift` |
| Scripted agent for tests | `crates/studio-chat/src/bin/studio-chat-fixture.rs` (never bundled) |

### Decisions

- **No SDK.** The official Rust SDK (`agent-client-protocol` 5.10.0, Apache-2.0) needs no Tokio, but it brings 40 new crates and
  an async runtime into an app that has neither, and its major version moves every few months. S1 uses six methods of stable
  protocol v1, and Studio already has bounded JSON-RPC line framing for plugins (`studio_plugins::rpc`), so the client is under
  900 lines on that and adds no dependency. Every kind of message the client and the scripted agent exchange was checked against
  the official v1 types (`agent-client-protocol-schema` 1.26.1), outside the repo. Look again if S2 needs much more of the
  protocol.
- **A window, not a pane.** What an agent changes shows in a sequence window, the show window or the 3D Preview. One Agent Chat
  window (Window ▸ Agent Chat, ⌃⌘A, or the show window's toolbar) stays beside whichever that is.
- **One chat, one process.** New Chat starts the agent afresh, so nothing leaks from one chat into the next and there is one way
  out of any trouble. Try Again starts it afresh under the same messages and says it doesn't remember them.
- **Threads, not polling.** A reader, a writer and a watch thread live as long as the process; with no agent there are none.
  Calls from the app never wait for the agent. The window reads changes at most 30 times a second, and only the changed items.
- **A folder of its own.** The session's `cwd` is `Agent Chat/Workspace` in Studio's Application Support folder, never the show
  folder, so an agent's file tools don't start among show files, where an edit would bypass Undo. Its `AGENTS.md` and `CLAUDE.md`
  tell the agent where it is and to use the MCP tools. That is guidance, not a sandbox.
- **Installing.** Claude and Codex are found on the user's PATH (asked of their login shell, since an app opened from Finder
  has a bare one) or installed on a click: `npm install` of a pinned version with install scripts off, into
  `Agent Chat/Agents/<id>`, swapped in only when whole. Both are 350 to 400 MB, which the button's row says. Raise the versions in
  `KNOWN` deliberately; people with an older copy are offered Update.

### Safety

- The agent gets Studio's tools through `vixen-studio-mcp`, exactly as any MCP client does: the same confirmations, undo history
  and local-only Live Output switch. Chat adds no other way in, and offers no ACP file-system or terminal capability.
- `session/request_permission` always goes to the user. No button is the default, so Return in the message field allows
  nothing; Stop answers open questions "cancelled". Which calls an agent asks about is up to the agent and the user's own
  settings for it.
- A call is shown as Studio's only when its whole name is a Studio tool's. Anything else is marked as the agent's own tool, which
  Undo can't reverse.
- Sign-in belongs to the agent: it opens the browser itself, or Studio opens the agent's own sign-in command in Terminal. A method
  that would have Studio handle an API key is left out.
- Vixen's logs get a line when an agent starts, stops or fails: never messages, tool details or what the agent wrote to stderr.
  The last stderr lines are shown in the window when it fails, and are not kept.
- Links in messages open only if they are web pages.
- **No MCP tools for the chat itself**, an exception to the interface guide's parity rule: an agent must not start agents, spend
  the user's money or answer a permission question meant for them.

### Checks

- `cargo test -p studio-chat`: streaming, permission, Stop, a stuck agent, crashes, sign-in, installs and leftovers, against
  the scripted agent. No account, network or cost.
- `scripts/check_studio_agent_chat.py`: the same in the app on a copy of a show. The scripted agent adds an effect to the open
  sequence and a 3D scene through the real MCP helper, and Undo takes both back; Live Output stays refused.
- `VIXEN_STUDIO_CHAT=<folder>` keeps a test's settings and agents apart from the user's.
- **Not tested:** a real agent. None with an ACP adapter was installed and signed in on the build Mac, and S1 didn't install one.
  The Claude (0.119.2) and Codex (2.17.0) adapters' source was read for how they name tools, sign in, ask permission and cancel.
  The real npm downloads weren't run either; the tests use a stand-in for npm.

## Stages

- **S1, working chat (done, B176):** technical design, ACP client, agent choice and setup, chat panel, streaming, tool calls,
  permission prompts, Stop, error states. Proof on a copy of a show: ask for a 3D scene or an effect, see it appear in the
  app, and undo it. Automated tests use a fake ACP agent, so they need no account and cost nothing. Test with a real agent
  only if one is already installed and signed in; otherwise report that as untested.
- **S2, polish:** context from what's open (current sequence, selection, 3D scene) that the user can see and remove before
  sending; pictures such as `preview3d_frame` and `preview_frame` shown in the chat; past chats reopened where the agent
  supports it; a changed-items summary with undo.

Each stage ships working on its own, with tests and screenshots checked by eye. Use copies of show data, never Braden's
originals. If a stage is too big for one session, ship a coherent part and add a backlog item for the rest, keeping the
next stage waiting on it. Ask Braden (`backlog-ask`) only for real product decisions. When S1 is fully shipped, run
`python3 ops/vixen-queue.py backlog-resume <S2 id>`, then trigger the dispatcher.
