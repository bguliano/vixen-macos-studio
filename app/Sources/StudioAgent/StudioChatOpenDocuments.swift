#if canImport(VixenBridge)
import VixenBridge

/// What Agent Chat asks the other windows for: what the user has open and selected. The windows only answer when asked, so
/// with the chat closed this costs nothing. The words for the agent come from Rust (`studio_chat_context`).
@MainActor
public final class StudioChatOpenDocuments {
    public static let shared = StudioChatOpenDocuments()

    /// The sequence window used last, and the effects selected in it.
    public var sequence: (() -> (session: SequencerSession, selected: [UInt64])?)?
    /// The scene the 3D Preview shows, and what's chosen in it.
    public var scene: (() -> (id: String, selected: [String])?)?

    private init() {}
}
#endif
