//! Registry of local files that may be served, addressed by opaque alias.

use std::{
    collections::HashMap,
    fs::File,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::{Arc, Mutex},
};

use crate::error::ServerError;

/// Extensions of audio and video containers a receiver can play. Anything else is refused, so a
/// crafted path cannot make the server hand out documents, keys or databases.
const MEDIA_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "m4a", "mp3", "aac", "wav", "flac", "ogg", "oga", "opus", "webm", "mkv",
    "mka", "mpg", "mpeg", "ts", "m2ts", "3gp", "avi", "wma", "wmv", "aif", "aiff", "caf",
];

#[derive(Debug, Clone)]
pub(crate) struct FileEntry {
    /// Opened once at registration; requests read it with positioned reads, so replacing the
    /// path afterwards (symlink swap, FIFO) changes nothing.
    pub file: Arc<File>,
    pub content_type: String,
}

/// Aliases a registry will hand out; more registrations are refused.
const MAX_ENTRIES: usize = 64;

/// Maps `f<N>` aliases to files. Only registered files can be requested; no path from a request
/// ever reaches the file system.
#[derive(Debug, Default)]
pub struct FileRegistry {
    entries: Mutex<HashMap<String, FileEntry>>,
}

fn refuse(path: &Path, why: &str) -> ServerError {
    ServerError::BadFile(format!("{}: {why}", path.display()))
}

fn open_regular(path: &Path) -> Result<File, ServerError> {
    let before = std::fs::symlink_metadata(path).map_err(|_| refuse(path, "not readable"))?;
    if !before.file_type().is_file() {
        return Err(refuse(path, "not a regular file (symlinks are refused)"));
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| refuse(path, "not readable"))?;
    let after = file.metadata().map_err(|_| refuse(path, "not readable"))?;
    if !after.is_file() || after.dev() != before.dev() || after.ino() != before.ino() {
        return Err(refuse(path, "changed while opening"));
    }
    Ok(file)
}

impl FileRegistry {
    /// Registers a regular audio or video file and returns its alias. Symlinks, special files and
    /// other extensions are refused, and the file is opened here, once.
    #[allow(clippy::needless_pass_by_value)]
    pub fn register(
        &self,
        path: std::path::PathBuf,
        content_type: &str,
    ) -> Result<String, ServerError> {
        if content_type.len() > 128 || content_type.bytes().any(|b| b.is_ascii_control()) {
            return Err(ServerError::BadFile("content type".into()));
        }
        let lower = content_type.to_ascii_lowercase();
        if !(lower.starts_with("video/") || lower.starts_with("audio/")) {
            return Err(refuse(
                &path,
                "only audio and video content types are served",
            ));
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !MEDIA_EXTENSIONS.contains(&ext.as_str()) {
            return Err(refuse(&path, "not an audio or video file"));
        }
        let file = open_regular(&path)?;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if entries.len() >= MAX_ENTRIES {
            return Err(ServerError::BadFile("too many registered files".into()));
        }
        let alias = format!("f{}", entries.len() + 1);
        entries.insert(
            alias.clone(),
            FileEntry {
                file: Arc::new(file),
                content_type: content_type.to_owned(),
            },
        );
        Ok(alias)
    }

    pub(crate) fn get(&self, alias: &str) -> Option<FileEntry> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(alias)
            .cloned()
    }
}

/// Parses a single `bytes=a-b` range against a file of `len` bytes. `None` means unsatisfiable or
/// unsupported (multi-range), which the caller answers with 416.
pub(crate) fn parse_range(header: &str, len: u64) -> Option<(u64, u64)> {
    let spec = header.strip_prefix("bytes=")?;
    if spec.contains(',') || len == 0 {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    let (start, end) = match (start.is_empty(), end.is_empty()) {
        (true, false) => {
            let suffix: u64 = end.parse().ok()?;
            (len.saturating_sub(suffix), len - 1)
        }
        (false, true) => (start.parse().ok()?, len - 1),
        (false, false) => (start.parse().ok()?, end.parse::<u64>().ok()?.min(len - 1)),
        (true, true) => return None,
    };
    (start <= end && start < len).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn parses_common_ranges() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=900-", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=500-5000", 1000), Some((500, 999)));
    }

    fn temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("cast-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn registry_is_bounded_and_rejects_bad_content_types() {
        let registry = super::FileRegistry::default();
        let file = temp("bounded.mp4", b"x");
        assert!(
            registry
                .register(file.clone(), "video/mp4\r\nX: y")
                .is_err()
        );
        for _ in 0..64 {
            registry.register(file.clone(), "video/mp4").unwrap();
        }
        assert!(registry.register(file, "video/mp4").is_err());
    }

    #[test]
    fn symlinks_special_files_and_documents_are_refused() {
        let registry = super::FileRegistry::default();
        let real = temp("real.mp4", b"x");
        let link = real.with_file_name("link.mp4");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(registry.register(link, "video/mp4").is_err(), "symlink");
        assert!(
            registry.register("/etc/hosts".into(), "video/mp4").is_err(),
            "no media extension"
        );
        assert!(
            registry
                .register(temp("notes.txt", b"x"), "video/mp4")
                .is_err()
        );
        assert!(
            registry
                .register(temp("a.mp4", b"x"), "text/plain")
                .is_err(),
            "content type"
        );
        assert!(registry.register("/dev/null".into(), "video/mp4").is_err());
        assert!(
            registry
                .register(std::env::temp_dir(), "video/mp4")
                .is_err()
        );
        assert!(registry.register(real, "audio/mp4").is_ok());
    }

    #[test]
    fn a_fifo_with_a_media_name_is_refused_without_blocking() {
        let registry = super::FileRegistry::default();
        let fifo = std::env::temp_dir().join(format!("cast-fifo-{}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&fifo);
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        assert!(registry.register(fifo.clone(), "video/mp4").is_err());
        std::fs::remove_file(fifo).unwrap();
    }

    #[test]
    fn the_file_is_held_open_so_a_swapped_path_changes_nothing() {
        let registry = super::FileRegistry::default();
        let path = temp("swap.mp4", b"original");
        let alias = registry.register(path.clone(), "video/mp4").unwrap();
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", &path).unwrap();
        let entry = registry.get(&alias).unwrap();
        let mut buf = [0u8; 8];
        std::os::unix::fs::FileExt::read_at(&*entry.file, &mut buf, 0).unwrap();
        assert_eq!(&buf, b"original");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn rejects_bad_ranges() {
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("bytes=5-1", 1000), None);
        assert_eq!(parse_range("bytes=0-1,5-6", 1000), None);
        assert_eq!(parse_range("bytes=-", 1000), None);
        assert_eq!(parse_range("bytes=-0", 1000), None);
        assert_eq!(parse_range("bytes=99999999999999999999-", 1000), None);
        assert_eq!(parse_range("bytes=0-1", 0), None);
        assert_eq!(parse_range("items=0-1", 1000), None);
    }
}
