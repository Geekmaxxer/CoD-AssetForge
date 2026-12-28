use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use af_core::{hash_file, AfError, AfResult, TargetGame};
use serde::{Deserialize, Serialize};

use crate::ff_patcher::read_fastfile_header;
use crate::iwd::list_iwd_entries;
use crate::oat_driver::{run_oat_unlinker_verify, UnlinkVerifyResult};

/// Diagnostic issue reported by `af_zone_verify.exe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZoneVerifyIssue {
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
}

/// Structured report parsed from `af_zone_verify.exe` JSON stdout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZoneVerifyReport {
    pub ok: bool,
    pub exit_code: i32,
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub ff_path: String,
    #[serde(default)]
    pub total_assets: usize,
    #[serde(default)]
    pub asset_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub issues: Vec<ZoneVerifyIssue>,
    #[serde(default)]
    pub elapsed_ms: u64,
    #[serde(default)]
    pub raw_json: serde_json::Value,
}

/// End-to-end verification receipt combining FastFile header validation, SHA-256 digests,
/// optional `.iwd` integrity listing, optional OAT `Unlinker.exe` round-trip check, and optional
/// native `af_zone_verify.exe` deep XAsset inspection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackVerificationReceipt {
    pub ok: bool,
    pub target: TargetGame,
    pub ff_version: u32,
    pub ff_path: PathBuf,
    pub ff_bytes: u64,
    pub ff_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iwd_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iwd_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iwd_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iwd_entry_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlink_result: Option<UnlinkVerifyResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone_verify_report: Option<ZoneVerifyReport>,
    #[serde(default)]
    pub diagnostics: Vec<String>,
}

/// Parse JSON stdout emitted by `af_zone_verify.exe` into a structured `ZoneVerifyReport`.
pub fn parse_zone_verify_json(
    stdout: &str,
    exit_code: i32,
    elapsed_ms: u64,
) -> AfResult<ZoneVerifyReport> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err(AfError::verify(format!(
            "af_zone_verify produced empty stdout (exit_code={exit_code})"
        )));
    }
    let raw_json: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
        AfError::verify(format!(
            "failed to parse af_zone_verify JSON output (exit_code={exit_code}): {e}"
        ))
    })?;

    let ok_flag = raw_json
        .get("ok")
        .and_then(serde_json::Value::as_bool)
        .or_else(|| raw_json.get("passed").and_then(serde_json::Value::as_bool))
        .unwrap_or(exit_code == 0);

    let game = raw_json
        .get("game")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();

    let ff_path = raw_json
        .get("ff_path")
        .or_else(|| raw_json.get("fastfile"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();

    let mut asset_counts = BTreeMap::new();
    if let Some(obj) = raw_json
        .get("asset_counts")
        .or_else(|| raw_json.get("counts"))
        .and_then(serde_json::Value::as_object)
    {
        for (k, v) in obj {
            if let Some(n) = v.as_u64() {
                asset_counts.insert(k.clone(), n as usize);
            }
        }
    }

    let total_assets = raw_json
        .get("total_assets")
        .and_then(serde_json::Value::as_u64)
        .map(|v| v as usize)
        .unwrap_or_else(|| asset_counts.values().sum());

    let errors = extract_string_array(&raw_json, "errors");
    let warnings = extract_string_array(&raw_json, "warnings");

    let mut issues: Vec<ZoneVerifyIssue> = raw_json
        .get("issues")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    if issues.is_empty() {
        for (key, sev) in [("errors", "error"), ("warnings", "warning")] {
            if let Some(arr) = raw_json.get(key).and_then(serde_json::Value::as_array) {
                for item in arr {
                    if let Some(obj) = item.as_object() {
                        let code = obj
                            .get("code")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let message = obj
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let asset = obj
                            .get("asset_name")
                            .or_else(|| obj.get("asset"))
                            .and_then(serde_json::Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(String::from);
                        if !message.is_empty() || !code.is_empty() {
                            issues.push(ZoneVerifyIssue {
                                severity: sev.to_string(),
                                code,
                                message,
                                asset,
                            });
                        }
                    }
                }
            }
        }
    }

    let ok = ok_flag && exit_code == 0 && errors.is_empty();

    Ok(ZoneVerifyReport {
        ok,
        exit_code,
        game,
        ff_path,
        total_assets,
        asset_counts,
        errors,
        warnings,
        issues,
        elapsed_ms,
        raw_json,
    })
}

fn extract_string_array(val: &serde_json::Value, key: &str) -> Vec<String> {
    val.get(key)
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    item.as_str()
                        .map(String::from)
                        .or_else(|| item.get("message").and_then(serde_json::Value::as_str).map(String::from))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Invoke native x64 `af_zone_verify.exe` on a compiled T4 or T5 FastFile and parse its JSON report.
pub fn run_zone_verify(
    verifier_exe: &Path,
    ff_path: &Path,
    iwd_path: Option<&Path>,
    images_dir: Option<&Path>,
) -> AfResult<ZoneVerifyReport> {
    if !verifier_exe.is_file() {
        return Err(AfError::external_tool(
            "af_zone_verify",
            format!(
                "af_zone_verify executable not found at '{}'",
                verifier_exe.display()
            ),
        ));
    }
    if !ff_path.is_file() {
        return Err(AfError::invalid_input(format!(
            "FastFile '{}' does not exist",
            ff_path.display()
        )));
    }

    // Exact CLI contract of native/af_zone_verify: `<zone.ff> --json [--iwd <path>] [--images-dir <dir>]`.
    let mut args: Vec<String> = vec![
        ff_path.to_string_lossy().into_owned(),
        String::from("--json"),
    ];
    if let Some(iwd) = iwd_path {
        args.push(String::from("--iwd"));
        args.push(iwd.to_string_lossy().into_owned());
    }
    if let Some(dir) = images_dir {
        args.push(String::from("--images-dir"));
        args.push(dir.to_string_lossy().into_owned());
    }

    let start = Instant::now();
    let output = Command::new(verifier_exe)
        .args(&args)
        .output()
        .map_err(|e| {
            AfError::external_tool(
                "af_zone_verify",
                format!("failed to execute '{}': {e}", verifier_exe.display()),
            )
        })?;
    let elapsed_ms = start.elapsed().as_millis() as u64;
    let exit_code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    parse_zone_verify_json(&stdout, exit_code, elapsed_ms).map_err(|err| {
        if stderr.trim().is_empty() {
            err
        } else {
            AfError::verify(format!("{err}; stderr: {}", stderr.trim()))
        }
    })
}

/// Run end-to-end verification on a compiled FastFile and optional `.iwd` archive:
/// 1. Validates FastFile 12-byte header (`IWffu100` + version 387 or 473) and computes SHA-256.
/// 2. If `iwd_path` is provided, verifies ZIP integrity, entry count, and computes SHA-256.
/// 3. If `unlinker_exe` is provided, runs OAT `Unlinker.exe --skip-obj` and `--list`.
/// 4. If `verifier_exe` is provided, runs native `af_zone_verify.exe --json`.
#[allow(clippy::too_many_arguments)]
pub fn verify_pack_end_to_end(
    ff_path: &Path,
    iwd_path: Option<&Path>,
    images_dir: Option<&Path>,
    unlinker_exe: Option<&Path>,
    verifier_exe: Option<&Path>,
    load_zones: &[PathBuf],
    scratch_dir: &Path,
) -> AfResult<PackVerificationReceipt> {
    if !ff_path.is_file() {
        return Err(AfError::invalid_input(format!(
            "FastFile '{}' does not exist",
            ff_path.display()
        )));
    }

    let hdr = read_fastfile_header(ff_path)?;
    let ff_bytes = fs::metadata(ff_path)?.len();
    let ff_sha256 = hash_file(ff_path)?;

    let mut diagnostics = Vec::new();
    let mut ok = true;

    let (iwd_path_buf, iwd_bytes, iwd_sha256, iwd_entry_count) = if let Some(iwd) = iwd_path {
        if !iwd.is_file() {
            return Err(AfError::invalid_input(format!(
                "IWD archive '{}' does not exist",
                iwd.display()
            )));
        }
        let entries = list_iwd_entries(iwd)?;
        let bytes = fs::metadata(iwd)?.len();
        let digest = hash_file(iwd)?;
        (
            Some(iwd.to_path_buf()),
            Some(bytes),
            Some(digest),
            Some(entries.len()),
        )
    } else {
        (None, None, None, None)
    };

    let unlink_result = if let Some(unlinker) = unlinker_exe {
        let out_dir = scratch_dir.join("unlink_verify");
        let res = run_oat_unlinker_verify(unlinker, ff_path, &out_dir, load_zones)?;
        if !res.succeeded {
            ok = false;
            diagnostics.push(format!(
                "Unlinker verification failed (skip_exit={}, list_exit={})",
                res.exit_code, res.list_exit_code
            ));
        }
        Some(res)
    } else {
        diagnostics.push(String::from(
            "Unlinker.exe not provided; skipped OAT round-trip deserialization check",
        ));
        None
    };

    let zone_verify_report = if let Some(verifier) = verifier_exe {
        let rep = run_zone_verify(verifier, ff_path, iwd_path, images_dir)?;
        if !rep.ok {
            ok = false;
            diagnostics.push(format!(
                "af_zone_verify reported failure (exit_code={}, errors={})",
                rep.exit_code,
                rep.errors.len()
            ));
        }
        Some(rep)
    } else {
        diagnostics.push(String::from(
            "af_zone_verify.exe not provided; skipped deep native XAsset inspection",
        ));
        None
    };

    Ok(PackVerificationReceipt {
        ok,
        target: hdr.target,
        ff_version: hdr.version,
        ff_path: ff_path.to_path_buf(),
        ff_bytes,
        ff_sha256,
        iwd_path: iwd_path_buf,
        iwd_bytes,
        iwd_sha256,
        iwd_entry_count,
        unlink_result,
        zone_verify_report,
        diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ff_patcher::{compress_fastfile, FASTFILE_MAGIC, T5_FASTFILE_VERSION, XFILE_HEADER_SIZE};
    use crate::iwd::{build_iwd_archive, IwdEntry};
    use tempfile::tempdir;

    #[test]
    fn test_parse_zone_verify_json() {
        let json = r#"{
            "ok": true,
            "game": "T5",
            "ff_path": "mod.ff",
            "asset_counts": { "xmodel": 3, "material": 5, "image": 9 },
            "errors": [],
            "warnings": [{"code": "HIGH_POLY", "asset_type": "xmodel", "asset_name": "af_crate", "message": "high poly surface"}]
        }"#;
        let rep = parse_zone_verify_json(json, 0, 42).expect("parse");
        assert!(rep.ok);
        assert_eq!(rep.game, "T5");
        assert_eq!(rep.total_assets, 17);
        assert_eq!(rep.asset_counts.get("xmodel"), Some(&3));
        assert_eq!(rep.warnings, vec!["high poly surface"]);
        assert_eq!(rep.issues.len(), 1);
        assert_eq!(rep.issues[0].code, "HIGH_POLY");
        assert_eq!(rep.issues[0].asset.as_deref(), Some("af_crate"));
    }

    #[test]
    fn test_verify_pack_end_to_end_offline_header_and_iwd() {
        let dir = tempdir().expect("tempdir");
        let mut hdr = [0u8; 12];
        hdr[0..8].copy_from_slice(FASTFILE_MAGIC);
        hdr[8..12].copy_from_slice(&T5_FASTFILE_VERSION.to_le_bytes());
        let ff_bytes = compress_fastfile(&hdr, &[0u8; XFILE_HEADER_SIZE]).expect("compress");
        let ff_path = dir.path().join("mod.ff");
        fs::write(&ff_path, &ff_bytes).expect("write ff");

        let iwd_path = dir.path().join("iw_mod.iwd");
        build_iwd_archive(
            &iwd_path,
            &[IwdEntry::from_bytes("images/test_c.iwi", b"IWi\x0d1234".to_vec())],
            true,
        )
        .expect("build iwd");

        let receipt = verify_pack_end_to_end(
            &ff_path,
            Some(&iwd_path),
            None,
            None,
            None,
            &[],
            &dir.path().join("scratch"),
        )
        .expect("verify");

        assert!(receipt.ok);
        assert_eq!(receipt.target, TargetGame::T5);
        assert_eq!(receipt.ff_version, T5_FASTFILE_VERSION);
        assert_eq!(receipt.ff_sha256.len(), 64);
        assert_eq!(receipt.iwd_entry_count, Some(1));
        assert_eq!(receipt.iwd_sha256.as_ref().map(String::len), Some(64));
    }
}
