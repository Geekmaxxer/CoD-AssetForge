use std::collections::HashSet;
use std::f32::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use af_core::{AfError, AfResult};

use crate::audio::probe_audio_file;

const MIN_MUSIC_STEMS: usize = 2;
const MAX_MUSIC_STEMS: usize = 8;
const SILENCE_DB_FLOOR: f64 = -120.0;

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Alignment policy when input music stems have differing durations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StemAlignMode {
    PadToLongest,
    TrimToShortest,
}

/// Single input stem track for a multi-stem music group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MusicStemInput {
    pub name: String,
    pub input_path: PathBuf,
    #[serde(default)]
    pub gain_db: f32,
}

fn default_rel_audio_prefix() -> String {
    "audio/music".to_string()
}

fn default_sample_rate() -> u32 {
    48_000
}

fn default_target_lufs() -> Option<f32> {
    Some(-16.0)
}

fn default_true_peak_db() -> f32 {
    -1.0
}

fn default_loop_fade_ms() -> u32 {
    30
}

fn default_align_mode() -> StemAlignMode {
    StemAlignMode::PadToLongest
}

fn default_ogg_quality() -> f32 {
    6.0
}

fn default_loop_enabled() -> bool {
    true
}

/// Configuration for building a sample-aligned LinkerMod-SE v2.1.1 music stem group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MusicStemsOptions {
    pub group_id: String,
    pub stems: Vec<MusicStemInput>,
    pub out_dir: PathBuf,
    #[serde(default = "default_rel_audio_prefix")]
    pub rel_audio_prefix: String,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_target_lufs")]
    pub target_lufs: Option<f32>,
    #[serde(default = "default_true_peak_db")]
    pub true_peak_db: f32,
    #[serde(default = "default_loop_fade_ms")]
    pub loop_fade_ms: u32,
    #[serde(default = "default_align_mode")]
    pub align_mode: StemAlignMode,
    #[serde(default = "default_ogg_quality")]
    pub ogg_quality: f32,
    #[serde(default = "default_loop_enabled")]
    pub loop_enabled: bool,
}

impl Default for MusicStemsOptions {
    fn default() -> Self {
        Self {
            group_id: "music_group".to_string(),
            stems: Vec::new(),
            out_dir: PathBuf::from("music"),
            rel_audio_prefix: default_rel_audio_prefix(),
            sample_rate: default_sample_rate(),
            target_lufs: default_target_lufs(),
            true_peak_db: default_true_peak_db(),
            loop_fade_ms: default_loop_fade_ms(),
            align_mode: default_align_mode(),
            ogg_quality: default_ogg_quality(),
            loop_enabled: default_loop_enabled(),
        }
    }
}

/// Output receipt for a single aligned and encoded music stem.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicStemReceipt {
    pub name: String,
    pub file: String,
    pub rel_path: String,
    pub frame_count: u64,
    pub peak_db: f64,
    pub lufs: f64,
    pub bytes: u64,
}

/// Ready-to-use LinkerMod-SE v2.1.1 GSC and GSC++ snippets for a music stem group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicGroupSnippets {
    pub gsc_create_group: String,
    pub gsc_crossfade_example: String,
    pub gscpp_create_group: String,
}

/// Complete receipt and manifest emitted by `build_music_stems`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicGroupReceipt {
    pub group_id: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub frame_count: u64,
    pub duration_sec: f64,
    pub max_drift_samples: u64,
    pub zero_sample_drift: bool,
    pub loop_fade_ms: u32,
    pub loop_enabled: bool,
    pub target_lufs: Option<f32>,
    pub true_peak_limit_db: f32,
    pub manifest_path: String,
    pub stems: Vec<MusicStemReceipt>,
    pub snippets: MusicGroupSnippets,
}

struct ScopedTempDir {
    path: PathBuf,
}

impl ScopedTempDir {
    fn new(prefix: &str) -> AfResult<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "{prefix}_{}_{}_{}",
            std::process::id(),
            nanos,
            seq
        ));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScopedTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Scan every `OggS` page in an Ogg file and return the maximum valid `granulepos`
/// (exact integer sample count per channel for Vorbis `.ogg` streams).
pub fn read_ogg_total_samples(path: &Path) -> AfResult<u64> {
    let bytes = fs::read(path)?;
    parse_ogg_total_samples_bytes(&bytes)
}

/// Pure-Rust OggS page header scanner over raw bytes.
pub fn parse_ogg_total_samples_bytes(bytes: &[u8]) -> AfResult<u64> {
    if bytes.len() < 27 {
        return Err(AfError::parse(
            "Ogg file is shorter than 27-byte OggS page header",
        ));
    }

    let mut offset: usize = 0;
    let mut page_count: u64 = 0;
    let mut max_granule: Option<u64> = None;

    while offset < bytes.len() {
        let header_end = offset
            .checked_add(27)
            .ok_or_else(|| AfError::parse("Ogg page offset overflow"))?;
        if header_end > bytes.len() {
            return Err(AfError::parse(format!(
                "truncated OggS page header at byte offset {offset}"
            )));
        }
        if &bytes[offset..offset + 4] != b"OggS" {
            return Err(AfError::parse(format!(
                "invalid OggS page capture pattern at byte offset {offset}"
            )));
        }

        let granule_raw = u64::from_le_bytes([
            bytes[offset + 6],
            bytes[offset + 7],
            bytes[offset + 8],
            bytes[offset + 9],
            bytes[offset + 10],
            bytes[offset + 11],
            bytes[offset + 12],
            bytes[offset + 13],
        ]);
        if granule_raw != u64::MAX {
            let signed = granule_raw as i64;
            if signed >= 0 {
                let g = signed as u64;
                max_granule = Some(max_granule.map_or(g, |cur| cur.max(g)));
            }
        }

        let num_segments = bytes[offset + 26] as usize;
        let seg_table_end = header_end
            .checked_add(num_segments)
            .ok_or_else(|| AfError::parse("Ogg segment table overflow"))?;
        if seg_table_end > bytes.len() {
            return Err(AfError::parse(format!(
                "truncated OggS segment table at byte offset {offset}"
            )));
        }

        let mut payload_len: usize = 0;
        for &seg_len in &bytes[header_end..seg_table_end] {
            payload_len = payload_len
                .checked_add(seg_len as usize)
                .ok_or_else(|| AfError::parse("Ogg page payload size overflow"))?;
        }

        let next_offset = seg_table_end
            .checked_add(payload_len)
            .ok_or_else(|| AfError::parse("Ogg next page offset overflow"))?;
        if next_offset > bytes.len() {
            return Err(AfError::parse(format!(
                "truncated OggS page payload at byte offset {offset}"
            )));
        }

        page_count += 1;
        offset = next_offset;
    }

    if page_count == 0 {
        return Err(AfError::parse("Ogg file contains zero pages"));
    }

    max_granule.ok_or_else(|| AfError::parse("Ogg file contains no valid granulepos values"))
}

fn validate_safe_ident(label: &str, value: &str) -> AfResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(AfError::validation(format!(
            "{label} must be 1..=64 characters (got '{}')",
            value
        )));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(AfError::validation(format!(
            "{label} '{}' contains invalid characters (allowed: ASCII letters, digits, '_', '-')",
            trimmed
        )));
    }
    Ok(trimmed.to_string())
}

fn normalize_optional_rel_prefix(raw: &str) -> AfResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(AfError::validation(format!(
            "rel_audio_prefix '{}' must be a relative path",
            raw
        )));
    }
    let mut segments = Vec::new();
    for seg in trimmed.split(['/', '\\']) {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." {
            return Err(AfError::validation(format!(
                "rel_audio_prefix '{}' must not contain path traversal segments",
                raw
            )));
        }
        if seg.bytes().any(|b| {
            b < 0x20
                || b == 0x7F
                || matches!(b, b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|')
        }) {
            return Err(AfError::validation(format!(
                "rel_audio_prefix '{}' contains forbidden characters",
                raw
            )));
        }
        segments.push(seg);
    }
    Ok(segments.join("/"))
}

fn decode_to_f32_stereo_wav(
    ffmpeg_exe: &Path,
    input: &Path,
    tmp_wav: &Path,
    sample_rate: u32,
) -> AfResult<Vec<[f32; 2]>> {
    let out = Command::new(ffmpeg_exe)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
        ])
        .arg(input)
        .args([
            "-vn",
            "-sn",
            "-dn",
            "-ar",
            &sample_rate.to_string(),
            "-ac",
            "2",
            "-c:a",
            "pcm_f32le",
        ])
        .arg(tmp_wav)
        .output()
        .map_err(|err| {
            AfError::external_tool(
                "ffmpeg",
                format!("failed to launch '{}': {err}", ffmpeg_exe.display()),
            )
        })?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(AfError::external_tool(
            "ffmpeg",
            format!(
                "failed to decode stem '{}' to {} Hz stereo pcm_f32le: {}",
                input.display(),
                sample_rate,
                stderr.trim()
            ),
        ));
    }

    let wav_bytes = fs::read(tmp_wav)?;
    let (decoded_sr, frames) = parse_stereo_f32_wav_bytes(&wav_bytes)?;
    if decoded_sr != sample_rate {
        return Err(AfError::verify(format!(
            "decoded WAV sample rate mismatch for '{}': expected {} Hz, got {} Hz",
            input.display(),
            sample_rate,
            decoded_sr
        )));
    }
    Ok(frames)
}

fn parse_stereo_f32_wav_bytes(bytes: &[u8]) -> AfResult<(u32, Vec<[f32; 2]>)> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AfError::parse("decoded temp file is not a valid RIFF/WAVE"));
    }

    let mut offset: usize = 12;
    let mut fmt_tag: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while offset.saturating_add(8) <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let payload_start = offset + 8;
        let payload_end = payload_start.saturating_add(chunk_size).min(bytes.len());

        if chunk_id == b"fmt " {
            if chunk_size < 16 || payload_start.saturating_add(16) > bytes.len() {
                return Err(AfError::parse("truncated fmt chunk in decoded f32 WAV"));
            }
            let fmt = &bytes[payload_start..payload_end];
            let mut tag = u16::from_le_bytes([fmt[0], fmt[1]]);
            let ch = u16::from_le_bytes([fmt[2], fmt[3]]);
            let sr = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            let bps = u16::from_le_bytes([fmt[14], fmt[15]]);
            if tag == 0xFFFE && fmt.len() >= 26 {
                tag = u16::from_le_bytes([fmt[24], fmt[25]]);
            }
            fmt_tag = Some(tag);
            channels = Some(ch);
            sample_rate = Some(sr);
            bits_per_sample = Some(bps);
        } else if chunk_id == b"data" {
            data_slice = Some(&bytes[payload_start..payload_end]);
        }

        let padded = chunk_size.saturating_add(chunk_size & 1);
        match payload_start.checked_add(padded) {
            Some(next) if next > offset => offset = next,
            _ => break,
        }
    }

    if fmt_tag != Some(3) || channels != Some(2) || bits_per_sample != Some(32) {
        return Err(AfError::parse(format!(
            "expected stereo 32-bit IEEE float WAV (tag=3, ch=2, bps=32), got tag={:?} ch={:?} bps={:?}",
            fmt_tag, channels, bits_per_sample
        )));
    }
    let sr = sample_rate
        .filter(|&r| r > 0)
        .ok_or_else(|| AfError::parse("decoded f32 WAV has zero sample rate"))?;
    let data = data_slice.ok_or_else(|| AfError::parse("decoded f32 WAV missing data chunk"))?;

    let (chunks, _) = data.as_chunks::<8>();
    let mut frames = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let mut l = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let mut r = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        if !l.is_finite() {
            l = 0.0;
        }
        if !r.is_finite() {
            r = 0.0;
        }
        frames.push([l, r]);
    }

    Ok((sr, frames))
}

fn write_stereo_f32_wav(path: &Path, sample_rate: u32, frames: &[[f32; 2]]) -> AfResult<()> {
    let data_bytes = frames
        .len()
        .checked_mul(8)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| AfError::validation("aligned stem audio exceeds 4 GiB RIFF WAV limit"))?;
    let riff_size = data_bytes
        .checked_add(36)
        .ok_or_else(|| AfError::validation("aligned stem RIFF size overflow"))?;

    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");

    // fmt chunk: IEEE float (3), 2 channels, 32-bit
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&3u16.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate.saturating_mul(8)).to_le_bytes());
    buf.extend_from_slice(&8u16.to_le_bytes());
    buf.extend_from_slice(&32u16.to_le_bytes());

    // data chunk
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &[l, r] in frames {
        buf.extend_from_slice(&l.to_le_bytes());
        buf.extend_from_slice(&r.to_le_bytes());
    }

    fs::write(path, &buf)?;
    Ok(())
}

fn apply_loop_crossfade(frames: &mut [[f32; 2]], sample_rate: u32, loop_fade_ms: u32) {
    if loop_fade_ms == 0 || frames.len() < 4 {
        return;
    }
    let frame_count = frames.len() as u64;
    let fade_frames = ((sample_rate as u64).saturating_mul(loop_fade_ms as u64) / 1000)
        .min(frame_count / 4) as usize;
    if fade_frames == 0 {
        return;
    }

    let denom = fade_frames as f32;
    let tail_start = frames.len() - fade_frames;

    // Raised-cosine fade-in at the head and mirrored fade-out at the tail:
    // keeps frame_count completely unchanged, preserves exact inter-stem phase
    // alignment, and guarantees zero boundary jump when wrapping frame_count - 1 -> 0.
    for i in 0..fade_frames {
        let w_in = 0.5 * (1.0 - (PI * (i as f32) / denom).cos());
        frames[i][0] *= w_in;
        frames[i][1] *= w_in;

        let w_out = 0.5 * (1.0 + (PI * ((i + 1) as f32) / denom).cos());
        let tail_idx = tail_start + i;
        frames[tail_idx][0] *= w_out;
        frames[tail_idx][1] *= w_out;
    }
}

fn measure_lufs_and_peak_db(frames: &[[f32; 2]]) -> (f64, f64) {
    if frames.is_empty() {
        return (SILENCE_DB_FLOOR, SILENCE_DB_FLOOR);
    }

    let mut sum_sq: f64 = 0.0;
    let mut peak: f64 = 0.0;
    for &[l, r] in frames {
        let lf = l as f64;
        let rf = r as f64;
        sum_sq += lf * lf + rf * rf;
        peak = peak.max(lf.abs()).max(rf.abs());
    }

    let mean_sq_sum = sum_sq / (frames.len() as f64);
    let lufs = if mean_sq_sum > 1e-12 {
        (-0.691 + 10.0 * mean_sq_sum.log10()).max(SILENCE_DB_FLOOR)
    } else {
        SILENCE_DB_FLOOR
    };
    let peak_db = if peak > 1e-12 {
        (20.0 * peak.log10()).max(SILENCE_DB_FLOOR)
    } else {
        SILENCE_DB_FLOOR
    };
    (lufs, peak_db)
}

fn apply_soft_true_peak_limiter(frames: &mut [[f32; 2]], ceiling: f32) {
    let knee = ceiling * 0.85;
    let margin = (ceiling - knee).max(1e-6);

    for frame in frames.iter_mut() {
        for sample in frame.iter_mut() {
            let x = *sample;
            let mag = x.abs();
            if mag > knee {
                let excess = (mag - knee) / margin;
                let shaped = (knee + margin * excess.tanh()).min(ceiling);
                *sample = x.signum() * shaped;
            }
        }
    }
}

fn encode_wav_to_vorbis(
    ffmpeg_exe: &Path,
    aligned_wav: &Path,
    out_ogg: &Path,
    sample_rate: u32,
    ogg_quality: f32,
) -> AfResult<()> {
    let q_str = format!("{ogg_quality:.2}");
    let out = Command::new(ffmpeg_exe)
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
        ])
        .arg(aligned_wav)
        .args([
            "-vn",
            "-sn",
            "-dn",
            "-ar",
            &sample_rate.to_string(),
            "-ac",
            "2",
            "-c:a",
            "libvorbis",
            "-q:a",
            &q_str,
        ])
        .arg(out_ogg)
        .output()
        .map_err(|err| {
            AfError::external_tool(
                "ffmpeg",
                format!("failed to launch '{}': {err}", ffmpeg_exe.display()),
            )
        })?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(AfError::external_tool(
            "ffmpeg",
            format!(
                "failed to encode aligned stem '{}': {}",
                out_ogg.display(),
                stderr.trim()
            ),
        ));
    }
    Ok(())
}

fn build_music_snippets(
    group_id: &str,
    stems: &[MusicStemReceipt],
    loop_enabled: bool,
) -> MusicGroupSnippets {
    let loop_str = if loop_enabled { "true" } else { "false" };
    let stem_args = stems
        .iter()
        .map(|s| format!("\"{}\"", s.rel_path))
        .collect::<Vec<_>>()
        .join(", ");

    let gsc_create_group = format!(
        "SE_AudioMusicCreateGroup(\"{group_id}\", array({stem_args}), {loop_str});"
    );
    let gsc_crossfade_example = format!("SE_AudioMusicCrossfade(\"{group_id}\", 0, 1, 1500);");

    let gscpp_create_group = format!(
        "namespace af_music {{\n\
         \tvoid init_{group_id}() {{\n\
         \t\tSE_AudioMusicCreateGroup(\"{group_id}\", array({stem_args}), {loop_str});\n\
         \t}}\n\
         \n\
         \tvoid crossfade_{group_id}(int from_stem, int to_stem, int fade_ms) {{\n\
         \t\tSE_AudioMusicCrossfade(\"{group_id}\", from_stem, to_stem, fade_ms);\n\
         \t}}\n\
         }}\n"
    );

    MusicGroupSnippets {
        gsc_create_group,
        gsc_crossfade_example,
        gscpp_create_group,
    }
}

/// Build a zero-sample-drift multi-stem Ogg Vorbis music group targeting
/// LinkerMod-SE v2.1.1 (`SE_AudioMusicCreateGroup` / `SE_AudioMusicCrossfade`).
pub fn build_music_stems(
    ffmpeg_exe: &Path,
    ffprobe_exe: &Path,
    opts: &MusicStemsOptions,
) -> AfResult<MusicGroupReceipt> {
    let group_id = validate_safe_ident("group_id", &opts.group_id)?;

    if !(MIN_MUSIC_STEMS..=MAX_MUSIC_STEMS).contains(&opts.stems.len()) {
        return Err(AfError::validation(format!(
            "music stem group requires {MIN_MUSIC_STEMS}..={MAX_MUSIC_STEMS} stems (got {})",
            opts.stems.len()
        )));
    }

    let sample_rate = if opts.sample_rate == 0 {
        48_000
    } else {
        opts.sample_rate
    };
    if !(8_000..=192_000).contains(&sample_rate) {
        return Err(AfError::invalid_input(format!(
            "unsupported music sample_rate {sample_rate} Hz (expected 8000..=192000)"
        )));
    }

    if let Some(lufs) = opts.target_lufs {
        if !lufs.is_finite() || !(-70.0..=-5.0).contains(&lufs) {
            return Err(AfError::invalid_input(format!(
                "invalid target_lufs {lufs} (expected finite value in -70.0..=-5.0)"
            )));
        }
    }
    if !opts.true_peak_db.is_finite() || !(-12.0..=0.0).contains(&opts.true_peak_db) {
        return Err(AfError::invalid_input(format!(
            "invalid true_peak_db {} (expected finite value in -12.0..=0.0)",
            opts.true_peak_db
        )));
    }
    if !opts.ogg_quality.is_finite() || !(-1.0..=10.0).contains(&opts.ogg_quality) {
        return Err(AfError::invalid_input(format!(
            "invalid ogg_quality {} (expected finite value in -1.0..=10.0)",
            opts.ogg_quality
        )));
    }

    let rel_prefix = normalize_optional_rel_prefix(&opts.rel_audio_prefix)?;

    let mut seen_names = HashSet::new();
    let mut validated_stems = Vec::with_capacity(opts.stems.len());
    for stem in &opts.stems {
        let name = validate_safe_ident("stem name", &stem.name)?;
        if !seen_names.insert(name.to_ascii_lowercase()) {
            return Err(AfError::validation(format!(
                "duplicate music stem name '{}'",
                name
            )));
        }
        if !stem.input_path.is_file() {
            return Err(AfError::invalid_input(format!(
                "music stem '{}' input file does not exist: {}",
                name,
                stem.input_path.display()
            )));
        }
        if !stem.gain_db.is_finite() || !(-60.0..=24.0).contains(&stem.gain_db) {
            return Err(AfError::invalid_input(format!(
                "music stem '{}' gain_db {} out of range (-60.0..=24.0)",
                name, stem.gain_db
            )));
        }
        validated_stems.push((name, stem.input_path.clone(), stem.gain_db));
    }

    fs::create_dir_all(&opts.out_dir)?;
    let scratch = ScopedTempDir::new("af_music_stems")?;

    struct DecodedStem {
        name: String,
        gain_db: f32,
        frames: Vec<[f32; 2]>,
    }

    // 1. Decode every stem in parallel to target sample_rate stereo pcm_f32le WAV.
    let decoded: AfResult<Vec<DecodedStem>> = validated_stems
        .par_iter()
        .enumerate()
        .map(|(idx, (name, input_path, gain_db))| {
            let tmp_wav = scratch.path().join(format!("decode_{idx}_{name}.wav"));
            let frames = decode_to_f32_stereo_wav(ffmpeg_exe, input_path, &tmp_wav, sample_rate)?;
            Ok(DecodedStem {
                name: name.clone(),
                gain_db: *gain_db,
                frames,
            })
        })
        .collect();
    let mut decoded = decoded?;

    // 2. Determine target exact frame count.
    let target_frames: usize = match opts.align_mode {
        StemAlignMode::PadToLongest => decoded.iter().map(|s| s.frames.len()).max().unwrap_or(0),
        StemAlignMode::TrimToShortest => decoded.iter().map(|s| s.frames.len()).min().unwrap_or(0),
    };
    if target_frames == 0 {
        return Err(AfError::validation(
            "aligned music stem group has 0 frames (one or more input stems are empty)",
        ));
    }

    // 3. Pad/trim to exact target_frames, apply per-stem gain, and apply loop crossfade.
    for stem in &mut decoded {
        stem.frames.resize(target_frames, [0.0, 0.0]);
        if stem.gain_db.abs() > 1e-6 {
            let lin = 10f32.powf(stem.gain_db / 20.0);
            for frame in stem.frames.iter_mut() {
                frame[0] *= lin;
                frame[1] *= lin;
            }
        }
        apply_loop_crossfade(&mut stem.frames, sample_rate, opts.loop_fade_ms);
    }

    // 4. Compute reference loudness across loudest stem to preserve relative inter-stem balance.
    let max_lufs = decoded
        .iter()
        .map(|stem| measure_lufs_and_peak_db(&stem.frames).0)
        .fold(SILENCE_DB_FLOOR, f64::max);

    let group_gain_lin: f32 = if let Some(target_lufs) = opts.target_lufs {
        if max_lufs > -90.0 {
            let delta_db = (target_lufs as f64 - max_lufs).clamp(-24.0, 24.0);
            10f64.powf(delta_db / 20.0) as f32
        } else {
            1.0
        }
    } else {
        1.0
    };

    // Strict true-peak ceiling slightly below target (e.g. -1.05 dBTP for -1.0 dBTP limit).
    let peak_ceiling = 10f64.powf((opts.true_peak_db as f64 - 0.05) / 20.0) as f32;

    // 5. Apply group loudness gain + true-peak limiter, write aligned WAV, encode Ogg Vorbis,
    //    and verify exact OggS granule sample counts.
    let encoded_results: AfResult<Vec<MusicStemReceipt>> = decoded
        .into_par_iter()
        .enumerate()
        .map(|(idx, stem)| {
            let name = stem.name;
            let mut frames = stem.frames;
            if (group_gain_lin - 1.0).abs() > 1e-6 {
                for frame in &mut frames {
                    frame[0] *= group_gain_lin;
                    frame[1] *= group_gain_lin;
                }
            }
            apply_soft_true_peak_limiter(&mut frames, peak_ceiling);
            let (final_lufs, final_peak_db) = measure_lufs_and_peak_db(&frames);

            let aligned_wav = scratch.path().join(format!("aligned_{idx}_{name}.wav"));
            write_stereo_f32_wav(&aligned_wav, sample_rate, &frames)?;

            let file_name = format!("{name}.ogg");
            let out_ogg = opts.out_dir.join(&file_name);
            encode_wav_to_vorbis(
                ffmpeg_exe,
                &aligned_wav,
                &out_ogg,
                sample_rate,
                opts.ogg_quality,
            )?;

            let ogg_samples = read_ogg_total_samples(&out_ogg)?;
            if !ffprobe_exe.as_os_str().is_empty() && ffprobe_exe.is_file() {
                if let Ok(probed) = probe_audio_file(ffprobe_exe, &out_ogg) {
                    if probed.sample_rate != sample_rate || probed.channels != 2 {
                        return Err(AfError::verify(format!(
                            "encoded stem '{}' probe mismatch: expected {} Hz stereo, got {} Hz {}ch",
                            out_ogg.display(),
                            sample_rate,
                            probed.sample_rate,
                            probed.channels
                        )));
                    }
                }
            }

            let bytes = fs::metadata(&out_ogg)?.len();
            let rel_path = if rel_prefix.is_empty() {
                file_name.clone()
            } else {
                format!("{rel_prefix}/{file_name}")
            };

            Ok(MusicStemReceipt {
                name,
                file: out_ogg.to_string_lossy().replace('\\', "/"),
                rel_path,
                frame_count: ogg_samples,
                peak_db: final_peak_db,
                lufs: final_lufs,
                bytes,
            })
        })
        .collect();
    let stem_receipts = encoded_results?;

    let min_samples = stem_receipts
        .iter()
        .map(|s| s.frame_count)
        .min()
        .unwrap_or(0);
    let max_samples = stem_receipts
        .iter()
        .map(|s| s.frame_count)
        .max()
        .unwrap_or(0);
    let max_drift_samples = max_samples.saturating_sub(min_samples);
    let zero_sample_drift = max_drift_samples == 0;

    if max_drift_samples > 0 {
        return Err(AfError::verify(format!(
            "music stem group '{}' sample drift detected: min={} samples, max={} samples (drift={} samples)",
            group_id, min_samples, max_samples, max_drift_samples
        )));
    }

    let snippets = build_music_snippets(&group_id, &stem_receipts, opts.loop_enabled);
    let manifest_path = opts.out_dir.join("music_group.json");
    let receipt = MusicGroupReceipt {
        group_id,
        sample_rate,
        channels: 2,
        frame_count: min_samples,
        duration_sec: (min_samples as f64) / (sample_rate as f64),
        max_drift_samples,
        zero_sample_drift,
        loop_fade_ms: opts.loop_fade_ms,
        loop_enabled: opts.loop_enabled,
        target_lufs: opts.target_lufs,
        true_peak_limit_db: opts.true_peak_db,
        manifest_path: manifest_path.to_string_lossy().replace('\\', "/"),
        stems: stem_receipts,
        snippets,
    };

    let json = serde_json::to_string_pretty(&receipt)?;
    fs::write(&manifest_path, json)?;

    Ok(receipt)
}
