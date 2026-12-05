//! Validating and storing uploaded chart images.
//!
//! The file type is decided by the file's first bytes ("magic numbers"),
//! not by its name or the browser's `Content-Type`, both of which the
//! uploader controls. Files are saved under a random name, so nothing the
//! user sends ever becomes part of a path on disk.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use tokio::io::AsyncWriteExt;

use crate::auth::new_token;

/// Image formats ChartMind accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageKind {
    Png,
    Jpeg,
    Webp,
}

impl ImageKind {
    /// Identifies an image from its first bytes.
    pub fn detect(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(ImageKind::Png)
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(ImageKind::Jpeg)
        } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(ImageKind::Webp)
        } else {
            None
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            ImageKind::Png => "image/png",
            ImageKind::Jpeg => "image/jpeg",
            ImageKind::Webp => "image/webp",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            ImageKind::Png => "png",
            ImageKind::Jpeg => "jpg",
            ImageKind::Webp => "webp",
        }
    }
}

/// Why an upload was rejected. The messages are shown to the user.
#[derive(Debug, PartialEq, Eq)]
pub enum UploadError {
    Empty,
    TooLarge { max_mb: u64 },
    UnsupportedExtension,
    NotAnImage,
}

impl UploadError {
    pub fn message(&self) -> String {
        match self {
            UploadError::Empty => "Choose a chart image to upload.".into(),
            UploadError::TooLarge { max_mb } => {
                format!("The image is too large. The maximum size is {max_mb} MB.")
            }
            UploadError::UnsupportedExtension | UploadError::NotAnImage => {
                "Only PNG, JPEG and WebP images can be uploaded.".into()
            }
        }
    }
}

/// Checks an uploaded file and returns its type.
///
/// The name's extension, if it has one, must be an image extension; the
/// content must also be a real PNG, JPEG or WebP image. When the two
/// disagree (a JPEG named `.png`), the content wins.
pub fn validate(
    original_name: &str,
    bytes: &[u8],
    max_bytes: usize,
    max_mb: u64,
) -> Result<ImageKind, UploadError> {
    if bytes.is_empty() {
        return Err(UploadError::Empty);
    }
    if bytes.len() > max_bytes {
        return Err(UploadError::TooLarge { max_mb });
    }
    if let Some((_, ext)) = original_name.rsplit_once('.') {
        let ext = ext.to_ascii_lowercase();
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
            return Err(UploadError::UnsupportedExtension);
        }
    }
    ImageKind::detect(bytes).ok_or(UploadError::NotAnImage)
}

/// Cleans the uploaded file name for display: drops any directory part,
/// control characters and excess length. It is never used as a path.
pub fn display_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = base.chars().filter(|c| !c.is_control()).take(120).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "chart".into()
    } else {
        cleaned.to_owned()
    }
}

/// True for names produced by [`store`]: 64 hex digits and an image
/// extension. Checked again before reading, as defence in depth.
pub fn is_stored_name(name: &str) -> bool {
    match name.split_once('.') {
        Some((stem, ext)) => {
            stem.len() == 64
                && stem.bytes().all(|b| b.is_ascii_hexdigit())
                && matches!(ext, "png" | "jpg" | "webp")
        }
        None => false,
    }
}

fn path_for(dir: &Path, stored_name: &str) -> std::io::Result<PathBuf> {
    if is_stored_name(stored_name) {
        Ok(dir.join(stored_name))
    } else {
        Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "invalid stored file name",
        ))
    }
}

/// Saves an image under a new random name in `dir` and returns that name.
pub async fn store(dir: &Path, bytes: &[u8], kind: ImageKind) -> std::io::Result<String> {
    tokio::fs::create_dir_all(dir).await?;
    let name = format!("{}.{}", new_token(), kind.extension());
    let path = path_for(dir, &name)?;
    // `create_new` fails instead of overwriting if the name somehow exists.
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .await?;
    if let Err(err) = async {
        file.write_all(bytes).await?;
        file.flush().await
    }
    .await
    {
        drop(file);
        let _ = tokio::fs::remove_file(&path).await;
        return Err(err);
    }
    Ok(name)
}

/// Reads a stored image.
pub async fn read(dir: &Path, stored_name: &str) -> std::io::Result<Vec<u8>> {
    tokio::fs::read(path_for(dir, stored_name)?).await
}

/// Deletes a stored image; a missing file is not an error.
pub async fn remove(dir: &Path, stored_name: &str) -> std::io::Result<()> {
    match tokio::fs::remove_file(path_for(dir, stored_name)?).await {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10, b'J', b'F', b'I', b'F'];
    const WEBP: &[u8] = b"RIFF\x24\0\0\0WEBPVP8 ";

    #[test]
    fn detects_supported_formats_by_content() {
        assert_eq!(ImageKind::detect(PNG), Some(ImageKind::Png));
        assert_eq!(ImageKind::detect(JPEG), Some(ImageKind::Jpeg));
        assert_eq!(ImageKind::detect(WEBP), Some(ImageKind::Webp));
        assert_eq!(ImageKind::detect(b"GIF89a......"), None);
        assert_eq!(ImageKind::detect(b"<svg xmlns="), None);
        assert_eq!(ImageKind::detect(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(ImageKind::detect(b""), None);
    }

    #[test]
    fn validates_uploads() {
        assert_eq!(validate("c.png", PNG, 100, 1), Ok(ImageKind::Png));
        assert_eq!(validate("C.JPEG", JPEG, 100, 1), Ok(ImageKind::Jpeg));
        assert_eq!(validate("no-extension", WEBP, 100, 1), Ok(ImageKind::Webp));
        // Content wins over a misleading image extension.
        assert_eq!(validate("c.png", JPEG, 100, 1), Ok(ImageKind::Jpeg));
        assert_eq!(validate("c.png", b"", 100, 1), Err(UploadError::Empty));
        assert_eq!(
            validate("c.png", PNG, 4, 1),
            Err(UploadError::TooLarge { max_mb: 1 })
        );
        assert_eq!(
            validate("c.html", PNG, 100, 1),
            Err(UploadError::UnsupportedExtension)
        );
        assert_eq!(
            validate("c.png", b"<html>hi</html>", 100, 1),
            Err(UploadError::NotAnImage)
        );
    }

    #[test]
    fn cleans_display_names() {
        assert_eq!(display_name("../../etc/passwd"), "passwd");
        assert_eq!(display_name(r"C:\Users\me\btc.png"), "btc.png");
        assert_eq!(display_name("a\u{0}b\nc.png"), "abc.png");
        assert_eq!(display_name("   "), "chart");
        assert_eq!(display_name(&"x".repeat(500)).len(), 120);
    }

    #[test]
    fn recognises_stored_names() {
        let good = format!("{}.png", "a".repeat(64));
        assert!(is_stored_name(&good));
        assert!(!is_stored_name("../secret.png"));
        assert!(!is_stored_name(&format!("{}.exe", "a".repeat(64))));
        assert!(!is_stored_name(&format!("{}.png", "g".repeat(64))));
    }

    #[tokio::test]
    async fn stores_reads_and_removes_files() {
        let dir = std::env::temp_dir().join(format!("chartmind-upload-{}", std::process::id()));
        let name = store(&dir, PNG, ImageKind::Png).await.unwrap();
        assert!(is_stored_name(&name));
        assert_eq!(read(&dir, &name).await.unwrap(), PNG);
        remove(&dir, &name).await.unwrap();
        assert!(read(&dir, &name).await.is_err());
        remove(&dir, &name).await.unwrap(); // already gone: fine
        assert!(read(&dir, "../Cargo.toml").await.is_err());
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
