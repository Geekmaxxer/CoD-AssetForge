use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Cursor, Write};
use std::path::{Path, PathBuf};

use af_core::{hash_bytes, AfError, AfResult};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// Data source for a single entry packed into an `.iwd` archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IwdSource {
    File(PathBuf),
    Bytes(Vec<u8>),
}

/// Entry to pack into a Call of Duty `.iwd` ZIP archive (e.g. `images/foo.iwi`, `sound/bar.wav`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IwdEntry {
    pub archive_path: String,
    pub source: IwdSource,
}

impl IwdEntry {
    pub fn from_file(archive_path: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self {
            archive_path: archive_path.into(),
            source: IwdSource::File(path.into()),
        }
    }

    pub fn from_bytes(archive_path: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            archive_path: archive_path.into(),
            source: IwdSource::Bytes(bytes.into()),
        }
    }
}

/// Deterministic build receipt for a generated `.iwd` archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IwdReceipt {
    pub output_path: PathBuf,
    pub entry_count: usize,
    pub total_uncompressed_bytes: u64,
    pub archive_bytes: u64,
    pub sha256: String,
    pub entries: Vec<String>,
}

/// Normalize and validate an internal `.iwd` archive path (forward slashes only, no traversal).
pub fn normalize_iwd_path(raw: &str) -> AfResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AfError::validation("IWD entry path must not be empty"));
    }
    if trimmed.contains(':') || trimmed.bytes().any(|b| b == 0 || b < 0x20) {
        return Err(AfError::validation(format!(
            "IWD entry path '{raw}' contains forbidden characters"
        )));
    }
    let replaced = trimmed.replace('\\', "/");
    if replaced.starts_with('/') {
        return Err(AfError::validation(format!(
            "IWD entry path '{raw}' must be relative (no leading slash)"
        )));
    }
    let mut clean_segments = Vec::new();
    for seg in replaced.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(AfError::validation(format!(
                "IWD entry path '{raw}' must not contain parent traversal ('..')"
            )));
        }
        clean_segments.push(seg);
    }
    if clean_segments.is_empty() {
        return Err(AfError::validation(format!(
            "IWD entry path '{raw}' resolved to an empty path"
        )));
    }
    Ok(clean_segments.join("/"))
}

/// Build a deterministic, sorted `.iwd` ZIP archive with forward-slash internal paths and fixed
/// DOS timestamps so identical inputs produce byte-identical archives and SHA-256 digests.
pub fn build_iwd_archive(
    out_iwd: &Path,
    entries: &[IwdEntry],
    compress: bool,
) -> AfResult<IwdReceipt> {
    if let Some(parent) = out_iwd.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    // Normalize paths and sort deterministically; reject case-insensitive duplicates cleanly.
    let mut sorted: BTreeMap<String, (String, &IwdSource)> = BTreeMap::new();
    for entry in entries {
        let norm = normalize_iwd_path(&entry.archive_path)?;
        let key = norm.to_ascii_lowercase();
        if let Some((existing, _)) = sorted.get(&key) {
            return Err(AfError::validation(format!(
                "duplicate IWD entry path '{norm}' (conflicts with '{existing}')"
            )));
        }
        sorted.insert(key, (norm, &entry.source));
    }

    // Build the deterministic ZIP archive into an in-memory buffer so ZipWriter seeks
    // never flush disk buffers, then hash and stream to disk once without re-reading.
    let estimated_bytes: usize = sorted
        .values()
        .map(|(_, src)| match src {
            IwdSource::Bytes(b) => b.len(),
            IwdSource::File(_) => 16 * 1024,
        })
        .sum::<usize>()
        .clamp(64 * 1024, 64 * 1024 * 1024);

    let mut zip = ZipWriter::new(Cursor::new(Vec::with_capacity(estimated_bytes)));
    let mut options = SimpleFileOptions::default()
        .compression_method(if compress {
            CompressionMethod::Deflated
        } else {
            CompressionMethod::Stored
        })
        .last_modified_time(DateTime::default())
        .unix_permissions(0o644);
    if compress {
        // Level 1 fast RFC 1951 deflate: 100% compatible with T4/T5 & standard ZIP, 2x-4x faster.
        options = options.compression_level(Some(1));
    }

    let mut total_uncompressed_bytes: u64 = 0;
    let mut written_paths = Vec::with_capacity(sorted.len());

    for (_, (archive_path, source)) in sorted {
        let owned_data;
        let data: &[u8] = match source {
            IwdSource::File(path) => {
                owned_data = fs::read(path).map_err(|e| {
                    AfError::invalid_input(format!(
                        "failed to read IWD source file '{}' for '{}': {e}",
                        path.display(),
                        archive_path
                    ))
                })?;
                &owned_data
            }
            IwdSource::Bytes(bytes) => bytes.as_slice(),
        };

        zip.start_file(&archive_path, options)
            .map_err(|e| AfError::format(format!("zip start_file '{archive_path}' failed: {e}")))?;
        zip.write_all(data)?;
        total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(data.len() as u64);
        written_paths.push(archive_path);
    }

    let archive_buf = zip
        .finish()
        .map_err(|e| AfError::format(format!("zip finish failed for '{}': {e}", out_iwd.display())))?
        .into_inner();

    let archive_bytes = archive_buf.len() as u64;
    let sha256 = hash_bytes(&archive_buf);

    let file = File::create(out_iwd)?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    writer.write_all(&archive_buf)?;
    writer.flush()?;

    Ok(IwdReceipt {
        output_path: out_iwd.to_path_buf(),
        entry_count: written_paths.len(),
        total_uncompressed_bytes,
        archive_bytes,
        sha256,
        entries: written_paths,
    })
}

/// List internal archive entries of an `.iwd` ZIP file cleanly.
pub fn list_iwd_entries(iwd_path: &Path) -> AfResult<Vec<String>> {
    let file = File::open(iwd_path)?;
    let mut archive = ZipArchive::new(file).map_err(|e| {
        AfError::format(format!(
            "failed to open IWD archive '{}': {e}",
            iwd_path.display()
        ))
    })?;
    let mut out = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| {
            AfError::format(format!(
                "failed reading ZIP entry {i} in '{}': {e}",
                iwd_path.display()
            ))
        })?;
        out.push(entry.name().to_string());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_iwd_deterministic_build_and_sorting() {
        let dir = tempdir().expect("tempdir");
        let src_iwi = dir.path().join("crate_c.iwi");
        fs::write(&src_iwi, b"IWi\x0dFAKE_TEXTURE_DATA_12345").expect("write");

        let entries_a = vec![
            IwdEntry::from_bytes("sound\\wpn\\fire.wav", b"RIFFDATA".to_vec()),
            IwdEntry::from_file("images\\crate_c.iwi", &src_iwi),
        ];
        let entries_b = vec![
            IwdEntry::from_file("images/crate_c.iwi", &src_iwi),
            IwdEntry::from_bytes("sound/wpn/fire.wav", b"RIFFDATA".to_vec()),
        ];

        let out_a = dir.path().join("a.iwd");
        let out_b = dir.path().join("b.iwd");
        let rec_a = build_iwd_archive(&out_a, &entries_a, true).expect("build a");
        let rec_b = build_iwd_archive(&out_b, &entries_b, true).expect("build b");

        assert_eq!(rec_a.entries, vec!["images/crate_c.iwi", "sound/wpn/fire.wav"]);
        assert_eq!(rec_a.sha256, rec_b.sha256);
        assert_eq!(
            rec_a.sha256,
            af_core::hash_file(&out_a).expect("hash_file matches in-memory digest")
        );
        assert_eq!(rec_a.archive_bytes, fs::metadata(&out_a).expect("meta").len());
        assert_eq!(fs::read(&out_a).expect("a"), fs::read(&out_b).expect("b"));
        assert_eq!(list_iwd_entries(&out_a).expect("list"), rec_a.entries);

        // Also verify Stored (uncompressed) path hash matches disk cleanly.
        let out_stored = dir.path().join("stored.iwd");
        let rec_s = build_iwd_archive(&out_stored, &entries_a, false).expect("build stored");
        assert_eq!(
            rec_s.sha256,
            af_core::hash_file(&out_stored).expect("hash_file stored")
        );
        assert_eq!(list_iwd_entries(&out_stored).expect("list stored"), rec_s.entries);
    }

    #[test]
    fn test_iwd_rejects_traversal_and_duplicates() {
        let dir = tempdir().expect("tempdir");
        let out = dir.path().join("bad.iwd");

        let traversal = vec![IwdEntry::from_bytes("../evil.iwi", vec![1, 2, 3])];
        assert!(build_iwd_archive(&out, &traversal, false).is_err());

        let absolute = vec![IwdEntry::from_bytes("/images/a.iwi", vec![1])];
        assert!(build_iwd_archive(&out, &absolute, false).is_err());

        let dup = vec![
            IwdEntry::from_bytes("images/Foo.iwi", vec![1]),
            IwdEntry::from_bytes("images/foo.iwi", vec![2]),
        ];
        assert!(build_iwd_archive(&out, &dup, false).is_err());
    }
}
