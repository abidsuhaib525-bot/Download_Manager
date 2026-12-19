//! mydlm-classify: File-type classifier and extensible file-type database.
//!
//! Own JSON file-type DB (extensions, MIME types, magic signatures). Magic bytes
//! win over extension, extension over MIME, and anything unrecognised falls to
//! FileKind::Other without guessing.

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Video,
    Audio,
    Image,
    Archive,
    Document,
    Program,
    Font,
    Data,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MagicSig {
    /// Byte offset where the signature starts.
    pub offset: u32,
    /// Lowercase hex bytes, e.g. "66747970" for ftyp.
    pub hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileType {
    pub id: String,
    pub name: String,
    pub kind: FileKind,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub mime: Vec<String>,
    #[serde(default)]
    pub magic: Vec<MagicSig>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchedBy {
    Magic,
    Extension,
    Mime,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    pub type_id: String,
    pub name: String,
    pub kind: FileKind,
    pub matched_by: MatchedBy,
}

#[derive(Debug, thiserror::Error)]
pub enum ClassifyError {
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid magic hex {hex:?} in type {id}")]
    BadHex { id: String, hex: String },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FileTypeDb {
    types: Vec<FileType>,
}

fn sig(offset: u32, hex: &str) -> MagicSig {
    MagicSig { offset, hex: hex.to_string() }
}

impl FileType {
    fn matches_magic(&self, head: &[u8]) -> bool {
        self.magic.iter().any(|m| magic_matches(m, head))
    }
}

fn magic_matches(m: &MagicSig, head: &[u8]) -> bool {
    let hex = m.hex.as_bytes();
    if hex.is_empty() || hex.len() % 2 != 0 {
        return false;
    }
    let Some(start) = (m.offset as usize).checked_add(0) else {
        return false;
    };
    let need = hex.len() / 2;
    let Some(end) = start.checked_add(need) else {
        return false;
    };
    if end > head.len() {
        return false;
    }
    for i in 0..need {
        let hi = (hex[i * 2] as char).to_digit(16);
        let lo = (hex[i * 2 + 1] as char).to_digit(16);
        let (Some(hi), Some(lo)) = (hi, lo) else {
            return false;
        };
        if head[start + i] != ((hi << 4) | lo) as u8 {
            return false;
        }
    }
    true
}

fn ext(name: &str) -> Option<String> {
    let s = name.split(['?', '#']).next().unwrap_or(name);
    let s = s.rsplit(['/', '\\']).next().unwrap_or(s);
    let (_, e) = s.rsplit_once('.')?;
    if e.is_empty() || e.len() > 16 {
        return None;
    }
    Some(e.to_ascii_lowercase())
}

impl FileTypeDb {
    /// Built-in database covering the media types MyDLM touches plus common extras.
    pub fn builtin() -> Self {
        let ft = |id: &str, name: &str, kind: FileKind, exts: &[&str], mimes: &[&str], magic: Vec<MagicSig>| FileType {
            id: id.to_string(),
            name: name.to_string(),
            kind,
            extensions: exts.iter().map(|s| s.to_string()).collect(),
            mime: mimes.iter().map(|s| s.to_string()).collect(),
            magic,
        };
        let types = vec![
            ft("mp4", "MP4 Video", FileKind::Video, &["mp4", "m4v", "m4p"], &["video/mp4"], vec![sig(4, "66747970")]),
            ft("mkv", "Matroska Video", FileKind::Video, &["mkv", "mk3d"], &["video/x-matroska"], vec![sig(0, "1a45dfa3")]),
            ft("webm", "WebM Video", FileKind::Video, &["webm"], &["video/webm"], vec![sig(0, "1a45dfa3")]),
            ft("avi", "AVI Video", FileKind::Video, &["avi"], &["video/x-msvideo"], vec![sig(0, "52494646"), sig(8, "41564920")]),
            ft("mov", "QuickTime Movie", FileKind::Video, &["mov"], &["video/quicktime"], vec![sig(4, "66747970")]),
            ft("flv", "Flash Video", FileKind::Video, &["flv"], &["video/x-flv"], vec![sig(0, "464c56")]),
            ft("ts", "MPEG Transport Stream", FileKind::Video, &["ts", "m2ts", "mts"], &["video/mp2t"], vec![sig(0, "47"), sig(188, "47")]),
            ft("m3u8", "HLS Playlist", FileKind::Video, &["m3u8", "m3u"], &["application/vnd.apple.mpegurl", "application/x-mpegurl"], vec![sig(0, "234558544d3341")]),
            ft("wmv", "Windows Media Video", FileKind::Video, &["wmv"], &["video/x-ms-wmv"], vec![sig(0, "3026b2758e66cf11")]),
            ft("mp3", "MP3 Audio", FileKind::Audio, &["mp3"], &["audio/mpeg"], vec![sig(0, "494433"), sig(0, "fffb"), sig(0, "fff3"), sig(0, "fff2")]),
            ft("flac", "FLAC Audio", FileKind::Audio, &["flac"], &["audio/flac"], vec![sig(0, "664c6143")]),
            ft("wav", "WAV Audio", FileKind::Audio, &["wav"], &["audio/wav", "audio/x-wav"], vec![sig(0, "52494646"), sig(8, "57415645")]),
            ft("ogg", "Ogg Audio", FileKind::Audio, &["ogg", "oga", "opus"], &["audio/ogg"], vec![sig(0, "4f676753")]),
            ft("m4a", "M4A Audio", FileKind::Audio, &["m4a"], &["audio/mp4", "audio/x-m4a"], vec![sig(4, "66747970")]),
            ft("aac", "AAC Audio", FileKind::Audio, &["aac"], &["audio/aac"], vec![sig(0, "fff1"), sig(0, "fff9")]),
            ft("wma", "Windows Media Audio", FileKind::Audio, &["wma"], &["audio/x-ms-wma"], vec![sig(0, "3026b2758e66cf11")]),
            ft("jpg", "JPEG Image", FileKind::Image, &["jpg", "jpeg", "jpe"], &["image/jpeg"], vec![sig(0, "ffd8ff")]),
            ft("png", "PNG Image", FileKind::Image, &["png"], &["image/png"], vec![sig(0, "89504e470d0a1a0a")]),
            ft("gif", "GIF Image", FileKind::Image, &["gif"], &["image/gif"], vec![sig(0, "47494638")]),
            ft("webp", "WebP Image", FileKind::Image, &["webp"], &["image/webp"], vec![sig(0, "52494646"), sig(8, "57454250")]),
            ft("bmp", "Bitmap Image", FileKind::Image, &["bmp"], &["image/bmp"], vec![sig(0, "424d")]),
            ft("svg", "SVG Image", FileKind::Image, &["svg"], &["image/svg+xml"], vec![]),
            ft("zip", "ZIP Archive", FileKind::Archive, &["zip", "apk", "jar", "docx", "xlsx", "pptx", "epub"], &["application/zip"], vec![sig(0, "504b0304"), sig(0, "504b0506")]),
            ft("rar", "RAR Archive", FileKind::Archive, &["rar"], &["application/vnd.rar", "application/x-rar-compressed"], vec![sig(0, "526172211a0700"), sig(0, "526172211a070100")]),
            ft("7z", "7-Zip Archive", FileKind::Archive, &["7z"], &["application/x-7z-compressed"], vec![sig(0, "377abcaf271c")]),
            ft("gz", "GZip Archive", FileKind::Archive, &["gz", "tgz"], &["application/gzip"], vec![sig(0, "1f8b08")]),
            ft("xz", "XZ Archive", FileKind::Archive, &["xz", "txz"], &["application/x-xz"], vec![sig(0, "fd377a585a00")]),
            ft("iso", "Disk Image", FileKind::Archive, &["iso", "img", "dmg"], &["application/x-iso9660-image"], vec![sig(32769, "4344303031")]),
            ft("pdf", "PDF Document", FileKind::Document, &["pdf"], &["application/pdf"], vec![sig(0, "25504446")]),
            ft("txt", "Text Document", FileKind::Document, &["txt", "log", "json", "xml", "csv"], &["text/plain", "text/html", "application/json"], vec![]),
            ft("exe", "Windows Executable", FileKind::Program, &["exe", "dll", "sys", "scr", "com", "ocx"], &["application/vnd.microsoft.portable-executable"], vec![sig(0, "4d5a")]),
            ft("msi", "Windows Installer", FileKind::Program, &["msi", "msp"], &["application/x-msi"], vec![sig(0, "d0cf11e0a1b11ae1")]),
            ft("elf", "ELF Executable", FileKind::Program, &["elf", "so", "bin"], &["application/x-executable"], vec![sig(0, "7f454c46")]),
            ft("ttf", "TrueType Font", FileKind::Font, &["ttf"], &["font/ttf"], vec![sig(0, "0001000000")]),
            ft("otf", "OpenType Font", FileKind::Font, &["otf"], &["font/otf"], vec![sig(0, "4f54544f")]),
            ft("sqlite", "SQLite Database", FileKind::Data, &["db", "sqlite", "sqlite3"], &["application/x-sqlite3"], vec![sig(0, "53514c69746520666f726d61742033")]),
            ft("bin", "Binary Data", FileKind::Data, &["bin", "dat"], &["application/octet-stream"], vec![]),
        ];
        Self { types }
    }

    pub fn from_json(json: &str) -> Result<Self, ClassifyError> {
        let db: Self = serde_json::from_str(json)?;
        db.validate()?;
        Ok(db)
    }

    pub fn from_json_file(path: &Path) -> Result<Self, ClassifyError> {
        let text = std::fs::read_to_string(path)?;
        Self::from_json(&text)
    }

    /// Extend the built-in DB with custom entries from JSON. Custom types win on
    /// magic collision because they are checked first.
    pub fn builtin_with_custom(json: &str) -> Result<Self, ClassifyError> {
        let custom: Self = Self::from_json(json)?;
        let mut db = Self::builtin();
        db.merge(custom);
        Ok(db)
    }

    pub fn merge(&mut self, other: Self) {
        for t in other.types {
            if let Some(pos) = self.types.iter().position(|x| x.id == t.id) {
                self.types[pos] = t;
            } else {
                self.types.insert(0, t);
            }
        }
    }

    pub fn validate(&self) -> Result<(), ClassifyError> {
        for t in &self.types {
            for m in &t.magic {
                if m.hex.is_empty() || m.hex.len() % 2 != 0 || !m.hex.bytes().all(|b| (b as char).is_ascii_hexdigit()) {
                    return Err(ClassifyError::BadHex { id: t.id.clone(), hex: m.hex.clone() });
                }
            }
        }
        Ok(())
    }

    pub fn to_json(&self) -> Result<String, ClassifyError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn types(&self) -> &[FileType] {
        &self.types
    }

    pub fn get(&self, id: &str) -> Option<&FileType> {
        self.types.iter().find(|t| t.id == id)
    }

    pub fn extension_for(&self, id: &str) -> Option<&str> {
        self.get(id)?.extensions.first().map(|s| s.as_str())
    }

    /// Classify raw bytes with optional filename/URL and MIME hint.
    pub fn classify(&self, bytes: &[u8], name: Option<&str>, mime: Option<&str>) -> Classification {
        // Some formats need checking beyond the first bytes (ISO at 32 KiB).
        let head_len = bytes.len().min(40_000);
        let head = &bytes[..head_len];
        for t in &self.types {
            if !t.magic.is_empty() && t.matches_magic(head) {
                // Disambiguate RIFF containers: AVI vs WAV vs WebP by the form type.
                if t.id == "avi" && !(head.len() >= 12 && &head[8..12] == b"AVI ") {
                    continue;
                }
                if t.id == "wav" && !(head.len() >= 12 && &head[8..12] == b"WAVE") {
                    continue;
                }
                if t.id == "webp" && !(head.len() >= 12 && &head[8..12] == b"WEBP") {
                    continue;
                }
                if t.id == "mkv" && head.get(0..4) == Some(&[0x1a, 0x45, 0xdf, 0xa3]) {
                    // Matroska and WebM share EBML magic; let extension decide if webm.
                    if let Some(ext) = name.and_then(ext) {
                        if ext == "webm" {
                            if let Some(w) = self.get("webm") {
                                return Classification { type_id: w.id.clone(), name: w.name.clone(), kind: w.kind, matched_by: MatchedBy::Magic };
                            }
                        }
                    }
                }
                return Classification { type_id: t.id.clone(), name: t.name.clone(), kind: t.kind, matched_by: MatchedBy::Magic };
            }
        }
        if let Some(ext_name) = name.and_then(ext) {
            if let Some(t) = self.types.iter().find(|t| t.extensions.iter().any(|e| e == &ext_name)) {
                return Classification { type_id: t.id.clone(), name: t.name.clone(), kind: t.kind, matched_by: MatchedBy::Extension };
            }
        }
        if let Some(m) = mime {
            let base = m.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            if !base.is_empty() {
                if let Some(t) = self.types.iter().find(|t| t.mime.iter().any(|x| x.eq_ignore_ascii_case(&base))) {
                    return Classification { type_id: t.id.clone(), name: t.name.clone(), kind: t.kind, matched_by: MatchedBy::Mime };
                }
            }
        }
        Classification { type_id: "unknown".into(), name: "Unknown File".into(), kind: FileKind::Other, matched_by: MatchedBy::None }
    }

    pub fn classify_file(&self, path: &Path) -> Result<Classification, ClassifyError> {
        use std::io::Read;
        let mut f = std::fs::File::open(path)?;
        let mut buf = vec![0u8; 40_000];
        let n = f.read(&mut buf)?;
        buf.truncate(n);
        let name = path.file_name().and_then(|s| s.to_str());
        Ok(self.classify(&buf, name, None))
    }
}

/// True when the kind is something a download manager grabs as media/content.
pub fn is_downloadable_kind(kind: FileKind) -> bool {
    !matches!(kind, FileKind::Other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_beats_extension_and_mime() {
        let db = FileTypeDb::builtin();
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0];
        let c = db.classify(&png, Some("lies.mp3"), Some("audio/mpeg"));
        assert_eq!(c.type_id, "png");
        assert_eq!(c.kind, FileKind::Image);
        assert_eq!(c.matched_by, MatchedBy::Magic);

        let mut mp4 = vec![0u8; 16];
        mp4[4..8].copy_from_slice(b"ftyp");
        let c2 = db.classify(&mp4, None, None);
        assert_eq!(c2.type_id, "mp4");
        assert_eq!(c2.kind, FileKind::Video);
    }

    #[test]
    fn riff_disambiguation_avi_wav_webp() {
        let db = FileTypeDb::builtin();
        let riff = |form: &[u8; 4]| {
            let mut v = b"RIFF".to_vec();
            v.extend_from_slice(&[0, 0, 0, 0]);
            v.extend_from_slice(form);
            v
        };
        assert_eq!(db.classify(&riff(b"AVI "), None, None).type_id, "avi");
        assert_eq!(db.classify(&riff(b"WAVE"), None, None).type_id, "wav");
        assert_eq!(db.classify(&riff(b"WEBP"), None, None).type_id, "webp");
    }

    #[test]
    fn extension_and_mime_fallbacks() {
        let db = FileTypeDb::builtin();
        let c = db.classify(b"", Some("https://x.test/movie.MKV?token=1"), None);
        assert_eq!(c.type_id, "mkv");
        assert_eq!(c.matched_by, MatchedBy::Extension);
        let c2 = db.classify(b"", None, Some("audio/mpeg; charset=binary"));
        assert_eq!(c2.type_id, "mp3");
        assert_eq!(c2.matched_by, MatchedBy::Mime);
        let c3 = db.classify(b"plain", Some("notes.weirdext"), Some("application/x-nope"));
        assert_eq!(c3.type_id, "unknown");
        assert_eq!(c3.kind, FileKind::Other);
        assert_eq!(c3.matched_by, MatchedBy::None);
    }

    #[test]
    fn custom_db_json_extends_builtin() {
        let custom = r#"{"types":[{"id":"myfmt","name":"My Format","kind":"video","extensions":["myv"],"mime":["video/x-myv"],"magic":[{"offset":0,"hex":"4d59464d"}]}]}"#;
        let db = FileTypeDb::builtin_with_custom(custom).unwrap();
        let c = db.classify(b"MYFM....", Some("x.bin"), None);
        assert_eq!(c.type_id, "myfmt");
        let c2 = db.classify(b"", Some("clip.myv"), None);
        assert_eq!(c2.type_id, "myfmt");
        // Builtin entries still work.
        assert_eq!(db.classify(b"%PDF-1.7", None, None).type_id, "pdf");
        // Round-trip own JSON.
        let json = db.to_json().unwrap();
        let again = FileTypeDb::from_json(&json).unwrap();
        assert_eq!(again.types().len(), db.types().len());
        // Invalid magic hex is rejected at load.
        let bad = r#"{"types":[{"id":"x","name":"X","kind":"data","magic":[{"offset":0,"hex":"zz"}]}]}"#;
        assert!(FileTypeDb::builtin_with_custom(bad).is_err());
    }

    #[test]
    fn classify_file_reads_disk() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sample.pdf");
        std::fs::write(&p, b"%PDF-1.4 rest").unwrap();
        let db = FileTypeDb::builtin();
        let c = db.classify_file(&p).unwrap();
        assert_eq!(c.type_id, "pdf");
        assert_eq!(db.extension_for("mp4"), Some("mp4"));
        assert!(is_downloadable_kind(c.kind));
    }
}
