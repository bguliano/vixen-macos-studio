//! Pictures in the chat: image blocks the agent sends, and the files Studio's own tools draw (`preview_frame`,
//! `preview3d_frame`, the sheets). They're kept as they were when they arrived, since the next frame often has the same
//! file name, and only while the chat is open.
use base64::Engine;
use serde_json::Value;
use std::collections::VecDeque;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAX_PICTURE: usize = 24 * 1024 * 1024;
/// Kept for one chat; the oldest go first.
const MAX_KEPT: usize = 128 * 1024 * 1024;

#[derive(Default)]
pub struct Pictures {
    next: u64,
    total: usize,
    kept: VecDeque<(u64, Arc<Vec<u8>>)>,
}

impl Pictures {
    pub fn add(&mut self, bytes: Vec<u8>) -> u64 {
        self.next += 1;
        self.total += bytes.len();
        self.kept.push_back((self.next, Arc::new(bytes)));
        while self.total > MAX_KEPT {
            let Some((_, oldest)) = self.kept.pop_front() else { break };
            self.total -= oldest.len();
        }
        self.next
    }

    pub fn get(&self, id: u64) -> Option<Arc<Vec<u8>>> {
        self.kept.iter().find(|(kept, _)| *kept == id).map(|(_, bytes)| bytes.clone())
    }

    /// New Chat. Ids are never used again, so a view can't show another chat's picture.
    pub fn clear(&mut self) {
        self.kept.clear();
        self.total = 0;
    }
}

/// The picture in an ACP `image` block, when it is one the window can show.
pub fn in_block(content: &Value) -> Option<Vec<u8>> {
    let data = content["data"].as_str().filter(|_| content["type"] == "image").filter(|d| d.len() <= MAX_PICTURE / 3 * 4 + 4)?;
    base64::engine::general_purpose::STANDARD.decode(data).ok().filter(|bytes| is_picture(bytes))
}

/// The picture file a Studio tool says it wrote, from its JSON answer.
pub fn named_in(answer: &str) -> Option<PathBuf> {
    let answer: Value = serde_json::from_str(answer).ok()?;
    let path = PathBuf::from(answer["path"].as_str()?);
    let kind = path.extension()?.to_str()?.to_ascii_lowercase();
    matches!(kind.as_str(), "png" | "jpg" | "jpeg").then_some(path)
}

/// Reads that file, only from the show's own Export folder, where the tools write: the path comes by way of the agent.
pub fn read(path: &Path, profile: &Path) -> Option<Vec<u8>> {
    let export = profile.join("Export").canonicalize().ok()?;
    let path = path.canonicalize().ok().filter(|p| p.starts_with(&export))?;
    // Not a pipe or a device, which would never end, nor a link put there since.
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).ok()?;
    file.metadata().ok().filter(|m| m.is_file() && m.len() <= MAX_PICTURE as u64)?;
    let mut bytes = Vec::new();
    file.take(MAX_PICTURE as u64).read_to_end(&mut bytes).ok()?;
    is_picture(&bytes).then_some(bytes)
}

/// PNG, JPEG, GIF or WebP, by what it starts with.
fn is_picture(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(b"\xff\xd8\xff") || bytes.starts_with(b"GIF8") || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    #[test]
    fn only_pictures_from_the_shows_export_folder_are_read() {
        let root = std::env::temp_dir().join(format!("studio-chat-pictures-{}", std::process::id()));
        let show = root.join("show");
        std::fs::create_dir_all(show.join("Export")).unwrap();
        let write = |path: &str, bytes: &[u8]| {
            std::fs::write(root.join(path), bytes).unwrap();
            root.join(path)
        };
        let good = write("show/Export/frame.png", PNG);
        assert_eq!(read(&good, &show).as_deref(), Some(PNG));
        let secret = write("secret.png", PNG);
        assert!(read(&secret, &show).is_none());
        assert!(read(&show.join("Export/../../secret.png"), &show).is_none());
        std::os::unix::fs::symlink(&secret, show.join("Export/link.png")).unwrap();
        assert!(read(&show.join("Export/link.png"), &show).is_none());
        assert!(read(&write("show/Export/not.png", b"text"), &show).is_none());
        assert!(read(&show.join("Export"), &show).is_none());
        std::fs::remove_dir_all(root).unwrap();

        assert_eq!(named_in(r#"{"path": "/x/Export/a.PNG", "lit": 3}"#), Some("/x/Export/a.PNG".into()));
        assert_eq!(named_in(r#"{"path": "/x/Export/a.mp4"}"#), None);
        assert_eq!(named_in("/x/Export/a.png"), None);
    }

    #[test]
    fn blocks_hold_pictures_and_old_ones_make_room() {
        let data = base64::engine::general_purpose::STANDARD.encode(PNG);
        assert_eq!(in_block(&json!({"type": "image", "data": data, "mimeType": "image/png"})).as_deref(), Some(PNG));
        assert!(in_block(&json!({"type": "image", "data": "bm90IG9uZQ==", "mimeType": "image/png"})).is_none());
        assert!(in_block(&json!({"type": "text", "data": data})).is_none());
        let mut pictures = Pictures::default();
        let first = pictures.add(vec![0; MAX_KEPT / 2]);
        let second = pictures.add(vec![0; MAX_KEPT / 2]);
        assert!(pictures.get(first).is_some());
        let third = pictures.add(vec![0; 1]);
        assert!(pictures.get(first).is_none() && pictures.get(second).is_some());
        pictures.clear();
        assert!(pictures.get(third).is_none() && pictures.add(vec![1]) > third);
    }
}
