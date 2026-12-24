import StudioAgent
import VixenBridge

// Studio: Agent Chat offers to tell its agent about the active sequence and its selected effects (`StudioChatOpenDocuments`).
extension SequencerRegistry {
    func offerToStudioChat() {
        StudioChatOpenDocuments.shared.sequence = { [weak self] in
            guard let model = self?.active, let session = model.session else { return nil }
            return (session, model.editorSelection)
        }
    }
}
