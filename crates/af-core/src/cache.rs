use std::fmt;
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{AfError, AfResult};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Compute lowercase hex SHA-256 digest of a byte slice.
pub fn hash_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// Compute lowercase hex SHA-256 digest of a file using streaming 64 KiB reads.
pub fn hash_file(path: &Path) -> AfResult<String> {
    let file = File::open(path).map_err(|e| {
        AfError::cache(format!(
            "failed to open '{}' for hashing: {e}",
            path.display()
        ))
    })?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Deterministic SHA-256 cache key built from a namespace and ordered input parts.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CacheKey {
    pub namespace: String,
    pub digest: String,
}

impl CacheKey {
    pub fn builder(namespace: impl Into<String>) -> CacheKeyBuilder {
        CacheKeyBuilder::new(namespace)
    }

    #[allow(clippy::new_ret_no_self)]
    pub fn new(namespace: impl Into<String>) -> CacheKeyBuilder {
        CacheKeyBuilder::new(namespace)
    }

    pub fn from_parts(namespace: impl Into<String>, parts: &[&str]) -> Self {
        let mut builder = CacheKeyBuilder::new(namespace);
        for part in parts {
            builder = builder.with_str(part);
        }
        builder.finish()
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }
}

impl fmt::Display for CacheKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.namespace, self.digest)
    }
}

pub struct CacheKeyBuilder {
    namespace: String,
    hasher: Sha256,
}

impl CacheKeyBuilder {
    pub fn new(namespace: impl Into<String>) -> Self {
        let ns = namespace.into();
        let mut hasher = Sha256::new();
        hasher.update(b"af-cache-v1\0");
        hasher.update(ns.as_bytes());
        hasher.update([0u8]);
        Self {
            namespace: ns,
            hasher,
        }
    }

    pub fn with_str(mut self, value: &str) -> Self {
        self.hasher.update((value.len() as u64).to_le_bytes());
        self.hasher.update(value.as_bytes());
        self
    }

    pub fn with_bytes(mut self, data: &[u8]) -> Self {
        self.hasher.update((data.len() as u64).to_le_bytes());
        self.hasher.update(data);
        self
    }

    pub fn with_file(self, path: &Path) -> AfResult<Self> {
        let file_hash = hash_file(path)?;
        Ok(self.with_str(&file_hash))
    }

    pub fn finish(self) -> CacheKey {
        CacheKey {
            namespace: self.namespace,
            digest: hex::encode(self.hasher.finalize()),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub writes: u64,
}

/// Content-addressed on-disk SHA-256 pipeline cache with atomic writes and thread-safe stats.
pub struct AfCache {
    root: PathBuf,
    hits: AtomicU64,
    misses: AtomicU64,
    writes: AtomicU64,
}

impl AfCache {
    pub fn new(root: impl Into<PathBuf>) -> AfResult<Self> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(|e| {
            AfError::cache(format!(
                "failed to create cache directory '{}': {e}",
                root.display()
            ))
        })?;
        Ok(Self {
            root,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            writes: AtomicU64::new(0),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn entry_path(&self, key: &CacheKey, ext: &str) -> PathBuf {
        let shard = key.digest.get(0..2).unwrap_or("00");
        let safe_ns: String = key
            .namespace
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.root
            .join(safe_ns)
            .join(shard)
            .join(format!("{}.{}", key.digest, ext))
    }

    pub fn contains_bytes(&self, key: &CacheKey) -> bool {
        self.entry_path(key, "bin").is_file()
    }

    pub fn contains_json(&self, key: &CacheKey) -> bool {
        self.entry_path(key, "json").is_file()
    }

    pub fn get_bytes(&self, key: &CacheKey) -> AfResult<Option<Vec<u8>>> {
        let path = self.entry_path(key, "bin");
        match fs::read(&path) {
            Ok(bytes) => {
                self.hits.fetch_add(1, Ordering::Relaxed);
                Ok(Some(bytes))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                Ok(None)
            }
            Err(err) => Err(AfError::cache(format!(
                "failed to read cache entry '{}': {err}",
                path.display()
            ))),
        }
    }

    pub fn put_bytes(&self, key: &CacheKey, data: &[u8]) -> AfResult<PathBuf> {
        let path = self.entry_path(key, "bin");
        atomic_write(&path, data)?;
        self.writes.fetch_add(1, Ordering::Relaxed);
        Ok(path)
    }

    pub fn get_json<T: DeserializeOwned>(&self, key: &CacheKey) -> AfResult<Option<T>> {
        let path = self.entry_path(key, "json");
        match fs::read(&path) {
            Ok(bytes) => {
                let parsed: T = serde_json::from_slice(&bytes).map_err(|e| {
                    AfError::cache(format!(
                        "corrupt JSON cache entry '{}': {e}",
                        path.display()
                    ))
                })?;
                self.hits.fetch_add(1, Ordering::Relaxed);
                Ok(Some(parsed))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                Ok(None)
            }
            Err(err) => Err(AfError::cache(format!(
                "failed to read JSON cache entry '{}': {err}",
                path.display()
            ))),
        }
    }

    pub fn put_json<T: Serialize>(&self, key: &CacheKey, value: &T) -> AfResult<PathBuf> {
        let bytes = serde_json::to_vec(value)?;
        let path = self.entry_path(key, "json");
        atomic_write(&path, &bytes)?;
        self.writes.fetch_add(1, Ordering::Relaxed);
        Ok(path)
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            writes: self.writes.load(Ordering::Relaxed),
        }
    }

    pub fn reset_stats(&self) {
        self.hits.store(0, Ordering::Relaxed);
        self.misses.store(0, Ordering::Relaxed);
        self.writes.store(0, Ordering::Relaxed);
    }

    pub fn clear(&self) -> AfResult<()> {
        if self.root.exists() {
            for entry in fs::read_dir(&self.root)? {
                let entry = entry?;
                let p = entry.path();
                if p.is_dir() {
                    fs::remove_dir_all(&p)?;
                } else {
                    fs::remove_file(&p)?;
                }
            }
        }
        self.reset_stats();
        Ok(())
    }
}

fn atomic_write(dest: &Path, data: &[u8]) -> AfResult<()> {
    let parent = dest.parent().ok_or_else(|| {
        AfError::cache(format!(
            "cache destination '{}' has no parent directory",
            dest.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|e| {
        AfError::cache(format!(
            "failed to create cache shard directory '{}': {e}",
            parent.display()
        ))
    })?;

    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("entry");
    let tmp_path = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp_path)?;
        f.write_all(data)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(AfError::cache(format!(
            "failed writing temp cache file '{}': {err}",
            tmp_path.display()
        )));
    }

    if let Err(first_err) = fs::rename(&tmp_path, dest) {
        // On Windows, renaming over an existing destination can fail; remove and retry cleanly.
        if dest.exists() {
            let _ = fs::remove_file(dest);
            if let Err(second_err) = fs::rename(&tmp_path, dest) {
                let _ = fs::remove_file(&tmp_path);
                return Err(AfError::cache(format!(
                    "failed committing cache entry '{}' (first: {first_err}, retry: {second_err})",
                    dest.display()
                )));
            }
        } else {
            let _ = fs::remove_file(&tmp_path);
            return Err(AfError::cache(format!(
                "failed committing cache entry '{}': {first_err}",
                dest.display()
            )));
        }
    }

    Ok(())
}
