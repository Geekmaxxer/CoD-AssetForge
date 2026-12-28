use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use af_core::{AfError, AfResult};
use serde::{Deserialize, Serialize};

/// LinkerMod-SE (`lmse.json`) mod package manifest with strict relative-path validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LmseManifest {
    pub name: String,
    pub version: String,
    pub min_lmse_version: String,
    #[serde(default)]
    pub pool_requests: BTreeMap<String, u32>,
    #[serde(default)]
    pub autoload_scripts: Vec<String>,
    #[serde(default)]
    pub plugins: Vec<String>,
}

impl Default for LmseManifest {
    fn default() -> Self {
        Self {
            name: String::from("af_mod"),
            version: String::from("1.0.0"),
            min_lmse_version: String::from("2.0.0"),
            pool_requests: BTreeMap::new(),
            autoload_scripts: Vec::new(),
            plugins: Vec::new(),
        }
    }
}

/// Validate a strictly relative manifest path: rejects empty strings, `..`, `:`, leading `/` or `\`,
/// and control/NUL characters.
pub fn validate_lmse_relative_path(raw: &str, field: &str) -> AfResult<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AfError::validation(format!(
            "LMSE manifest field '{field}' contains an empty path"
        )));
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(AfError::validation(format!(
            "LMSE manifest field '{field}' path '{raw}' must be relative (leading slash forbidden)"
        )));
    }
    if trimmed.contains(':') {
        return Err(AfError::validation(format!(
            "LMSE manifest field '{field}' path '{raw}' must not contain ':'"
        )));
    }
    if trimmed.bytes().any(|b| b == 0 || b < 0x20) {
        return Err(AfError::validation(format!(
            "LMSE manifest field '{field}' path '{raw}' contains control characters"
        )));
    }
    let normalized = trimmed.replace('\\', "/");
    for seg in normalized.split('/') {
        if seg == ".." {
            return Err(AfError::validation(format!(
                "LMSE manifest field '{field}' path '{raw}' must not contain '..'"
            )));
        }
    }
    Ok(())
}

impl LmseManifest {
    /// Validate manifest metadata, pool names/counts, and relative paths.
    pub fn validate(&self) -> AfResult<()> {
        if self.name.trim().is_empty() {
            return Err(AfError::validation("LMSE manifest 'name' must not be empty"));
        }
        if self.version.trim().is_empty() {
            return Err(AfError::validation(
                "LMSE manifest 'version' must not be empty",
            ));
        }
        if self.min_lmse_version.trim().is_empty() {
            return Err(AfError::validation(
                "LMSE manifest 'min_lmse_version' must not be empty",
            ));
        }
        for (pool, &size) in &self.pool_requests {
            if pool.trim().is_empty() {
                return Err(AfError::validation(
                    "LMSE manifest pool_requests key must not be empty",
                ));
            }
            if size == 0 {
                return Err(AfError::validation(format!(
                    "LMSE manifest pool_requests['{pool}'] must be greater than 0"
                )));
            }
        }
        for script in &self.autoload_scripts {
            validate_lmse_relative_path(script, "autoload_scripts")?;
        }
        for plugin in &self.plugins {
            validate_lmse_relative_path(plugin, "plugins")?;
        }
        Ok(())
    }

    /// Serialize this manifest to pretty JSON after running full validation.
    pub fn to_json_pretty(&self) -> AfResult<String> {
        self.validate()?;
        Ok(serde_json::to_string_pretty(self)? + "\n")
    }

    /// Validate and write `lmse.json` to disk, creating parent directories if needed.
    pub fn write_to_file(&self, path: &Path) -> AfResult<()> {
        let rendered = self.to_json_pretty()?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        fs::write(path, rendered)?;
        Ok(())
    }

    /// Read and validate an `lmse.json` manifest from disk.
    pub fn read_from_file(path: &Path) -> AfResult<Self> {
        let raw = fs::read_to_string(path)?;
        let parsed: Self = serde_json::from_str(&raw)?;
        parsed.validate()?;
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_lmse_manifest_roundtrip() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("lmse.json");

        let mut pools = BTreeMap::new();
        pools.insert(String::from("xmodel"), 4096);
        pools.insert(String::from("material"), 4096);

        let manifest = LmseManifest {
            name: "af_demo_pack".into(),
            version: "1.0.0".into(),
            min_lmse_version: "2.0.0".into(),
            pool_requests: pools,
            autoload_scripts: vec!["scripts/af_demo.gsc".into()],
            plugins: vec!["plugins/af_helper.dll".into()],
        };

        manifest.write_to_file(&path).expect("write");
        let loaded = LmseManifest::read_from_file(&path).expect("read");
        assert_eq!(loaded, manifest);
    }

    #[test]
    fn test_lmse_manifest_rejects_unsafe_paths() {
        for bad in [
            "../outside.gsc",
            "scripts/../../evil.gsc",
            "/abs/script.gsc",
            "\\abs\\script.gsc",
            "C:\\Windows\\system32\\cmd.exe",
            "C:relative.gsc",
            "",
        ] {
            assert!(
                validate_lmse_relative_path(bad, "autoload_scripts").is_err(),
                "expected rejection for '{bad}'"
            );
        }
    }
}
