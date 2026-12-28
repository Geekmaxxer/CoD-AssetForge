use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use af_core::{AfError, AfResult};
use serde::{Deserialize, Serialize};

/// Result of running OpenAssetTools `Linker.exe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OatRunResult {
    pub zone_name: String,
    pub output_ff: PathBuf,
    pub exit_code: i32,
    pub succeeded: bool,
    pub ff_exists: bool,
    pub ff_size_bytes: u64,
    pub stdout: String,
    pub stderr: String,
    pub elapsed_ms: u64,
    pub command_line: Vec<String>,
}

impl OatRunResult {
    /// Convert a failed linker invocation into a structured `AfError::ExternalTool`.
    pub fn ensure_success(self) -> AfResult<Self> {
        if self.succeeded {
            Ok(self)
        } else {
            let combined = if self.stderr.trim().is_empty() {
                self.stdout.trim()
            } else {
                self.stderr.trim()
            };
            let snippet: String = combined.chars().take(600).collect();
            Err(AfError::external_tool(
                "Linker",
                format!(
                    "zone '{}' failed (exit_code={}, ff_exists={}, size={}): {}",
                    self.zone_name, self.exit_code, self.ff_exists, self.ff_size_bytes, snippet
                ),
            ))
        }
    }
}

/// Asset entry emitted by `Unlinker.exe --list <ff_path>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedAsset {
    pub kind: String,
    pub name: String,
}

/// Result of running OpenAssetTools `Unlinker.exe --skip-obj` and `--list` against a FastFile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlinkVerifyResult {
    pub ff_path: PathBuf,
    pub out_dir: PathBuf,
    pub exit_code: i32,
    pub list_exit_code: i32,
    pub succeeded: bool,
    pub assets: Vec<ListedAsset>,
    pub asset_counts_by_kind: BTreeMap<String, usize>,
    pub stdout: String,
    pub stderr: String,
    pub elapsed_ms: u64,
}

/// Invoke OpenAssetTools `Linker.exe` on a staged project directory.
///
/// The compiled FastFile is expected at `<job_dir>/zone_out/<zone_name>/<zone_name>.ff`.
pub fn run_oat_linker(
    linker_exe: &Path,
    job_dir: &Path,
    zone_name: &str,
    load_zones: &[PathBuf],
    extra_search_paths: &[PathBuf],
) -> AfResult<OatRunResult> {
    if !linker_exe.is_file() {
        return Err(AfError::external_tool(
            "Linker",
            format!("Linker executable not found at '{}'", linker_exe.display()),
        ));
    }
    if !job_dir.is_dir() {
        return Err(AfError::invalid_input(format!(
            "OAT job directory '{}' does not exist",
            job_dir.display()
        )));
    }
    if zone_name.trim().is_empty() {
        return Err(AfError::invalid_input("zone_name must not be empty"));
    }

    let mut args: Vec<String> = Vec::new();
    args.push(String::from("-b"));
    args.push(job_dir.to_string_lossy().into_owned());

    for lz in load_zones {
        if !lz.is_file() {
            return Err(AfError::invalid_input(format!(
                "load zone '{}' does not exist",
                lz.display()
            )));
        }
        args.push(String::from("-l"));
        args.push(lz.to_string_lossy().into_owned());
    }

    for sp in extra_search_paths {
        args.push(String::from("--add-asset-search-path"));
        args.push(sp.to_string_lossy().into_owned());
    }

    args.push(zone_name.to_string());

    let mut command_line = Vec::with_capacity(args.len() + 1);
    command_line.push(linker_exe.to_string_lossy().into_owned());
    command_line.extend(args.iter().cloned());

    let start = Instant::now();
    let output = Command::new(linker_exe)
        .args(&args)
        .output()
        .map_err(|e| {
            AfError::external_tool(
                "Linker",
                format!("failed to execute '{}': {e}", linker_exe.display()),
            )
        })?;
    let elapsed_ms = start.elapsed().as_millis() as u64;

    let exit_code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    let output_ff = job_dir
        .join("zone_out")
        .join(zone_name)
        .join(format!("{zone_name}.ff"));
    let (ff_exists, ff_size_bytes) = match fs::metadata(&output_ff) {
        Ok(meta) if meta.is_file() => (true, meta.len()),
        _ => (false, 0),
    };
    let succeeded = exit_code == 0 && ff_exists && ff_size_bytes > 0;

    Ok(OatRunResult {
        zone_name: zone_name.to_string(),
        output_ff,
        exit_code,
        succeeded,
        ff_exists,
        ff_size_bytes,
        stdout,
        stderr,
        elapsed_ms,
        command_line,
    })
}

/// Run OpenAssetTools `Unlinker.exe --skip-obj` (deserialization round-trip verification) and
/// `Unlinker.exe --list` (asset inventory extraction) on a compiled FastFile.
pub fn run_oat_unlinker_verify(
    unlinker_exe: &Path,
    ff_path: &Path,
    out_dir: &Path,
    load_zones: &[PathBuf],
) -> AfResult<UnlinkVerifyResult> {
    if !unlinker_exe.is_file() {
        return Err(AfError::external_tool(
            "Unlinker",
            format!(
                "Unlinker executable not found at '{}'",
                unlinker_exe.display()
            ),
        ));
    }
    if !ff_path.is_file() {
        return Err(AfError::invalid_input(format!(
            "FastFile '{}' does not exist",
            ff_path.display()
        )));
    }
    fs::create_dir_all(out_dir)?;

    let start = Instant::now();

    // Pass 1: --skip-obj structural deserialization check.
    let mut skip_args: Vec<String> = vec![String::from("--skip-obj")];
    for lz in load_zones {
        skip_args.push(String::from("-l"));
        skip_args.push(lz.to_string_lossy().into_owned());
    }
    skip_args.push(String::from("-o"));
    skip_args.push(out_dir.to_string_lossy().into_owned());
    skip_args.push(ff_path.to_string_lossy().into_owned());

    let skip_out = Command::new(unlinker_exe)
        .args(&skip_args)
        .output()
        .map_err(|e| {
            AfError::external_tool(
                "Unlinker",
                format!(
                    "failed to execute '{}' --skip-obj: {e}",
                    unlinker_exe.display()
                ),
            )
        })?;
    let exit_code = skip_out.status.code().unwrap_or(-1);

    // Pass 2: --list asset enumeration.
    let mut list_args: Vec<String> = vec![String::from("--list")];
    for lz in load_zones {
        list_args.push(String::from("-l"));
        list_args.push(lz.to_string_lossy().into_owned());
    }
    list_args.push(ff_path.to_string_lossy().into_owned());

    let list_out = Command::new(unlinker_exe)
        .args(&list_args)
        .output()
        .map_err(|e| {
            AfError::external_tool(
                "Unlinker",
                format!("failed to execute '{}' --list: {e}", unlinker_exe.display()),
            )
        })?;
    let list_exit_code = list_out.status.code().unwrap_or(-1);
    let elapsed_ms = start.elapsed().as_millis() as u64;

    let skip_stdout = String::from_utf8_lossy(&skip_out.stdout);
    let list_stdout = String::from_utf8_lossy(&list_out.stdout);
    let skip_stderr = String::from_utf8_lossy(&skip_out.stderr);
    let list_stderr = String::from_utf8_lossy(&list_out.stderr);

    let assets = parse_unlinker_list_output(&list_stdout);
    let mut asset_counts_by_kind = BTreeMap::new();
    for asset in &assets {
        *asset_counts_by_kind
            .entry(asset.kind.clone())
            .or_insert(0usize) += 1;
    }

    let mut stdout = String::new();
    if !skip_stdout.is_empty() {
        stdout.push_str(&skip_stdout);
        if !stdout.ends_with('\n') {
            stdout.push('\n');
        }
    }
    stdout.push_str(&list_stdout);

    let mut stderr = String::new();
    if !skip_stderr.is_empty() {
        stderr.push_str(&skip_stderr);
        if !stderr.ends_with('\n') {
            stderr.push('\n');
        }
    }
    stderr.push_str(&list_stderr);

    let succeeded = exit_code == 0 && list_exit_code == 0;

    Ok(UnlinkVerifyResult {
        ff_path: ff_path.to_path_buf(),
        out_dir: out_dir.to_path_buf(),
        exit_code,
        list_exit_code,
        succeeded,
        assets,
        asset_counts_by_kind,
        stdout,
        stderr,
        elapsed_ms,
    })
}

/// Parse `Unlinker.exe --list` stdout lines into structured `(kind, name)` pairs.
/// Ignores comment lines, zone directives (`>game,T5`), empty lines, and reference-only entries.
pub fn parse_unlinker_list_output(stdout: &str) -> Vec<ListedAsset> {
    let mut assets = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('>') || trimmed.starts_with("//") {
            continue;
        }
        if let Some((raw_kind, raw_name)) = trimmed.split_once(',') {
            let kind = raw_kind.trim().to_ascii_lowercase();
            let name = raw_name.trim();
            if kind.is_empty()
                || name.is_empty()
                || name.starts_with(',')
                || kind.contains(' ')
                || !kind
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                continue;
            }
            assets.push(ListedAsset {
                kind,
                name: name.to_string(),
            });
        }
    }
    assets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_unlinker_list_output() {
        let sample = "\
// Unlinker listing
>game,T5
Loading zone test.ff...
material,mc/af_crate_mat
image,af_crate_c
xmodel,af_crate
xanim,,ignored_empty_ref
weapon,af_rifle_zm
not a valid line,with spaces in kind
";
        let parsed = parse_unlinker_list_output(sample);
        assert_eq!(
            parsed,
            vec![
                ListedAsset {
                    kind: "material".into(),
                    name: "mc/af_crate_mat".into()
                },
                ListedAsset {
                    kind: "image".into(),
                    name: "af_crate_c".into()
                },
                ListedAsset {
                    kind: "xmodel".into(),
                    name: "af_crate".into()
                },
                ListedAsset {
                    kind: "weapon".into(),
                    name: "af_rifle_zm".into()
                },
            ]
        );
    }

    #[test]
    fn test_missing_linker_returns_error() {
        let res = run_oat_linker(
            Path::new("nonexistent_linker_12345.exe"),
            Path::new("."),
            "mod",
            &[],
            &[],
        );
        assert!(res.is_err());
    }
}
