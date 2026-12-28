use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use af_core::{AfError, AfResult};

use crate::audio::probe_audio_file;
use crate::music_stems::read_ogg_total_samples;

const LMSE_SOUND_OVERRIDE_SAMPLE_RATE: u32 = 48_000;

fn default_one() -> f32 {
    1.0
}

fn default_pitch_min() -> f32 {
    1.0
}

fn default_pitch_max() -> f32 {
    1.0
}

fn default_true() -> bool {
    true
}

fn default_min_dist() -> f32 {
    100.0
}

fn default_max_dist() -> f32 {
    2400.0
}

fn default_sfx_lufs() -> Option<f32> {
    Some(-14.0)
}

fn default_true_peak() -> f32 {
    -1.0
}

fn default_ogg_quality() -> f32 {
    6.0
}

/// Input specification for a LinkerMod-SE v2.1.1 `SE_OverrideSoundAlias` entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundOverrideSpec {
    pub alias: String,
    pub source_audio: PathBuf,
    #[serde(default)]
    pub output_rel_path: Option<String>,
    #[serde(default = "default_one")]
    pub volume: f32,
    #[serde(default = "default_pitch_min")]
    pub pitch_min: f32,
    #[serde(default = "default_pitch_max")]
    pub pitch_max: f32,
    #[serde(default = "default_true")]
    pub is_3d: bool,
    #[serde(default = "default_min_dist")]
    pub min_dist: f32,
    #[serde(default = "default_max_dist")]
    pub max_dist: f32,
    #[serde(default = "default_sfx_lufs")]
    pub target_lufs: Option<f32>,
    #[serde(default = "default_true_peak")]
    pub true_peak_db: f32,
    #[serde(default = "default_ogg_quality")]
    pub ogg_quality: f32,
}

impl Default for SoundOverrideSpec {
    fn default() -> Self {
        Self {
            alias: String::new(),
            source_audio: PathBuf::new(),
            output_rel_path: None,
            volume: default_one(),
            pitch_min: default_pitch_min(),
            pitch_max: default_pitch_max(),
            is_3d: default_true(),
            min_dist: default_min_dist(),
            max_dist: default_max_dist(),
            target_lufs: default_sfx_lufs(),
            true_peak_db: default_true_peak(),
            ogg_quality: default_ogg_quality(),
        }
    }
}

/// Emitted sound override metadata entry written into `se_sound_overrides.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundOverrideEntry {
    pub alias: String,
    pub rel_path: String,
    pub output_file: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub volume: f32,
    pub pitch_min: f32,
    pub pitch_max: f32,
    pub is_3d: bool,
    pub min_dist: f32,
    pub max_dist: f32,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_sec: Option<f64>,
    pub gsc_call: String,
}

/// Complete receipt and manifest emitted by `build_sound_overrides`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundOverridesReceipt {
    pub out_root: String,
    pub manifest_path: String,
    pub sample_rate: u32,
    pub count: usize,
    pub entries: Vec<SoundOverrideEntry>,
    pub gsc_snippet: String,
    pub gscpp_snippet: String,
}

fn validate_alias_name(alias: &str) -> AfResult<String> {
    let trimmed = alias.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(AfError::validation(format!(
            "sound override alias must be 1..=128 characters (got '{}')",
            alias
        )));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(AfError::validation(format!(
            "sound override alias '{}' contains invalid characters",
            trimmed
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_safe_rel_ogg_path(rel_path: &str) -> AfResult<String> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() || trimmed.len() > 240 {
        return Err(AfError::validation(format!(
            "sound override relative path '{}' must be 1..=240 characters",
            rel_path
        )));
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(AfError::validation(format!(
            "sound override path '{}' must be relative (leading slash rejected)",
            rel_path
        )));
    }
    if trimmed.ends_with('/') || trimmed.ends_with('\\') {
        return Err(AfError::validation(format!(
            "sound override path '{}' must not end with a directory separator",
            rel_path
        )));
    }
    for b in trimmed.bytes() {
        if b < 0x20 || b == 0x7F {
            return Err(AfError::validation(format!(
                "sound override path '{}' contains a control character",
                rel_path
            )));
        }
        if matches!(b, b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|') {
            return Err(AfError::validation(format!(
                "sound override path '{}' contains a forbidden path character",
                rel_path
            )));
        }
    }

    let mut segments = Vec::new();
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(AfError::validation(format!(
                "sound override path '{}' contains traversal or empty segment",
                rel_path
            )));
        }
        if seg.ends_with(' ') || seg.ends_with('.') {
            return Err(AfError::validation(format!(
                "sound override path '{}' contains trailing space or dot in segment '{}'",
                rel_path, seg
            )));
        }
        segments.push(seg);
    }

    let normalized = segments.join("/");
    if !normalized.to_ascii_lowercase().ends_with(".ogg") {
        return Err(AfError::validation(format!(
            "sound override path '{}' must end with '.ogg'",
            normalized
        )));
    }
    Ok(normalized)
}

fn build_override_filter_chain(target_lufs: Option<f32>, true_peak_db: f32) -> String {
    let limit = 10f64.powf(true_peak_db as f64 / 20.0).clamp(0.0625, 1.0);
    if let Some(lufs) = target_lufs {
        format!(
            "loudnorm=I={lufs:.1}:TP={true_peak_db:.1}:LRA=11,alimiter=limit={limit:.5}:level=disabled"
        )
    } else {
        format!("alimiter=limit={limit:.5}:level=disabled")
    }
}

fn format_override_gsc_call(alias: &str, rel_path: &str, spec: &SoundOverrideSpec) -> String {
    let is_3d_str = if spec.is_3d { "true" } else { "false" };
    format!(
        "SE_OverrideSoundAlias(\"{alias}\", \"{rel_path}\", {:.3}, {:.3}, {:.3}, {is_3d_str}, {:.1}, {:.1});",
        spec.volume, spec.pitch_min, spec.pitch_max, spec.min_dist, spec.max_dist
    )
}

/// Transcode sound override assets to 48 kHz Ogg Vorbis with strict true-peak limiting,
/// write `<out_root>/se_sound_overrides.json`, and generate LinkerMod-SE v2.1.1 snippets.
pub fn build_sound_overrides(
    ffmpeg_exe: &Path,
    ffprobe_exe: &Path,
    out_root: &Path,
    specs: &[SoundOverrideSpec],
) -> AfResult<SoundOverridesReceipt> {
    if specs.is_empty() {
        return Err(AfError::validation(
            "build_sound_overrides requires at least one SoundOverrideSpec",
        ));
    }

    let mut seen_aliases = HashSet::new();
    let mut validated = Vec::with_capacity(specs.len());

    for spec in specs {
        let alias = validate_alias_name(&spec.alias)?;
        if !seen_aliases.insert(alias.to_ascii_lowercase()) {
            return Err(AfError::validation(format!(
                "duplicate sound override alias '{}'",
                alias
            )));
        }
        if !spec.source_audio.is_file() {
            return Err(AfError::invalid_input(format!(
                "sound override '{}' source file does not exist: {}",
                alias,
                spec.source_audio.display()
            )));
        }
        let raw_rel = spec
            .output_rel_path
            .clone()
            .unwrap_or_else(|| format!("audio/{alias}.ogg"));
        let rel_path = validate_safe_rel_ogg_path(&raw_rel)?;

        if !spec.volume.is_finite() || !(0.0..=4.0).contains(&spec.volume) {
            return Err(AfError::validation(format!(
                "sound override '{}' volume {} out of range (0.0..=4.0)",
                alias, spec.volume
            )));
        }
        if !spec.pitch_min.is_finite()
            || !spec.pitch_max.is_finite()
            || !(0.1..=4.0).contains(&spec.pitch_min)
            || !(0.1..=4.0).contains(&spec.pitch_max)
            || spec.pitch_min > spec.pitch_max
        {
            return Err(AfError::validation(format!(
                "sound override '{}' invalid pitch range ({}..{})",
                alias, spec.pitch_min, spec.pitch_max
            )));
        }
        if !spec.min_dist.is_finite()
            || !spec.max_dist.is_finite()
            || spec.min_dist < 0.0
            || spec.max_dist < spec.min_dist
        {
            return Err(AfError::validation(format!(
                "sound override '{}' invalid distance range ({}..{})",
                alias, spec.min_dist, spec.max_dist
            )));
        }
        if let Some(lufs) = spec.target_lufs {
            if !lufs.is_finite() || !(-70.0..=-5.0).contains(&lufs) {
                return Err(AfError::validation(format!(
                    "sound override '{}' target_lufs {} out of range (-70.0..=-5.0)",
                    alias, lufs
                )));
            }
        }
        if !spec.true_peak_db.is_finite() || !(-12.0..=0.0).contains(&spec.true_peak_db) {
            return Err(AfError::validation(format!(
                "sound override '{}' true_peak_db {} out of range (-12.0..=0.0)",
                alias, spec.true_peak_db
            )));
        }
        if !spec.ogg_quality.is_finite() || !(-1.0..=10.0).contains(&spec.ogg_quality) {
            return Err(AfError::validation(format!(
                "sound override '{}' ogg_quality {} out of range (-1.0..=10.0)",
                alias, spec.ogg_quality
            )));
        }

        validated.push((alias, rel_path, spec));
    }

    fs::create_dir_all(out_root)?;

    let entries: AfResult<Vec<SoundOverrideEntry>> = validated
        .par_iter()
        .map(|(alias, rel_path, spec)| {
            let out_path = out_root.join(rel_path);
            if let Some(parent) = out_path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)?;
                }
            }

            let channels: u16 = if spec.is_3d { 1 } else { 2 };
            let filter_chain = build_override_filter_chain(spec.target_lufs, spec.true_peak_db);
            let q_str = format!("{:.2}", spec.ogg_quality);

            let output = Command::new(ffmpeg_exe)
                .args([
                    "-y",
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-i",
                ])
                .arg(&spec.source_audio)
                .args([
                    "-vn",
                    "-sn",
                    "-dn",
                    "-af",
                    &filter_chain,
                    "-ar",
                    &LMSE_SOUND_OVERRIDE_SAMPLE_RATE.to_string(),
                    "-ac",
                    &channels.to_string(),
                    "-c:a",
                    "libvorbis",
                    "-q:a",
                    &q_str,
                ])
                .arg(&out_path)
                .output()
                .map_err(|err| {
                    AfError::external_tool(
                        "ffmpeg",
                        format!("failed to launch '{}': {err}", ffmpeg_exe.display()),
                    )
                })?;

            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(AfError::external_tool(
                    "ffmpeg",
                    format!(
                        "failed to transcode sound override '{}' -> '{}': {}",
                        spec.source_audio.display(),
                        out_path.display(),
                        stderr.trim()
                    ),
                ));
            }

            let bytes = fs::metadata(&out_path)?.len();
            let duration_sec = read_ogg_total_samples(&out_path)
                .ok()
                .map(|samples| (samples as f64) / (LMSE_SOUND_OVERRIDE_SAMPLE_RATE as f64))
                .or_else(|| {
                    if !ffprobe_exe.as_os_str().is_empty() && ffprobe_exe.is_file() {
                        probe_audio_file(ffprobe_exe, &out_path)
                            .ok()
                            .map(|p| p.duration_secs)
                    } else {
                        None
                    }
                });

            let gsc_call = format_override_gsc_call(alias, rel_path, spec);

            Ok(SoundOverrideEntry {
                alias: alias.clone(),
                rel_path: rel_path.clone(),
                output_file: out_path.to_string_lossy().replace('\\', "/"),
                sample_rate: LMSE_SOUND_OVERRIDE_SAMPLE_RATE,
                channels,
                volume: spec.volume,
                pitch_min: spec.pitch_min,
                pitch_max: spec.pitch_max,
                is_3d: spec.is_3d,
                min_dist: spec.min_dist,
                max_dist: spec.max_dist,
                bytes,
                duration_sec,
                gsc_call,
            })
        })
        .collect();
    let entries = entries?;

    let mut gsc_lines = Vec::with_capacity(entries.len() + 3);
    gsc_lines.push("init_se_sound_overrides()".to_string());
    gsc_lines.push("{".to_string());
    for entry in &entries {
        gsc_lines.push(format!("\t{}", entry.gsc_call));
    }
    gsc_lines.push("}".to_string());
    let gsc_snippet = gsc_lines.join("\n");

    let mut gscpp_lines = Vec::with_capacity(entries.len() + 5);
    gscpp_lines.push("namespace af_sound_overrides {".to_string());
    gscpp_lines.push("\tvoid register_all() {".to_string());
    for entry in &entries {
        gscpp_lines.push(format!("\t\t{}", entry.gsc_call));
    }
    gscpp_lines.push("\t}".to_string());
    gscpp_lines.push("}".to_string());
    let gscpp_snippet = gscpp_lines.join("\n");

    let manifest_path = out_root.join("se_sound_overrides.json");
    let receipt = SoundOverridesReceipt {
        out_root: out_root.to_string_lossy().replace('\\', "/"),
        manifest_path: manifest_path.to_string_lossy().replace('\\', "/"),
        sample_rate: LMSE_SOUND_OVERRIDE_SAMPLE_RATE,
        count: entries.len(),
        entries,
        gsc_snippet,
        gscpp_snippet,
    };

    let json = serde_json::to_string_pretty(&receipt)?;
    fs::write(&manifest_path, json)?;

    Ok(receipt)
}
