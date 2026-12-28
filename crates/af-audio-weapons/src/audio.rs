use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use af_core::{AfAudioFormat, AfError, AfResult, TargetGame};

/// Probed metadata for an audio file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioProbeInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_secs: f64,
    pub codec: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u16>,
}

/// Configuration for audio transcoding to Call of Duty T4/T5 WAV or LinkerMod-SE OGG.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscodeOptions {
    pub target_game: TargetGame,
    pub sample_rate: u32,
    pub spatial_3d_mono: bool,
    pub output_ogg_for_lmse: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalize_lufs: Option<f32>,
    #[serde(default)]
    pub trim_silence: bool,
}

impl Default for TranscodeOptions {
    fn default() -> Self {
        Self {
            target_game: TargetGame::T5,
            sample_rate: 44_100,
            spatial_3d_mono: true,
            output_ogg_for_lmse: false,
            normalize_lufs: None,
            trim_silence: false,
        }
    }
}

impl TranscodeOptions {
    /// Preset for 3D spatialized weapon/character SFX (mono 16-bit PCM WAV).
    pub fn for_3d_sfx(target_game: TargetGame) -> Self {
        Self {
            target_game,
            sample_rate: 44_100,
            spatial_3d_mono: true,
            output_ogg_for_lmse: false,
            normalize_lufs: None,
            trim_silence: false,
        }
    }

    /// Preset for stereo LinkerMod-SE music/ambience (48 kHz OGG Vorbis).
    pub fn for_lmse_music() -> Self {
        Self {
            target_game: TargetGame::T5,
            sample_rate: 48_000,
            spatial_3d_mono: false,
            output_ogg_for_lmse: true,
            normalize_lufs: Some(-16.0),
            trim_silence: false,
        }
    }
}

/// Single job entry for parallel batch audio transcoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioTranscodeJob {
    pub input: PathBuf,
    pub output: PathBuf,
    pub options: TranscodeOptions,
}

/// Result receipt produced after successfully transcoding an audio file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscodeReceipt {
    pub input_path: PathBuf,
    pub output_path: PathBuf,
    pub format: AfAudioFormat,
    pub sample_rate: u32,
    pub channels: u16,
    pub output_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalized_lufs: Option<f32>,
    pub trimmed_silence: bool,
    pub ffmpeg_args: Vec<String>,
}

/// Probe an audio file using `ffprobe`, falling back to the built-in pure-Rust RIFF/WAV
/// parser when `ffprobe` is unavailable or fails on a WAV file.
pub fn probe_audio_file(ffprobe_exe: &Path, input: &Path) -> AfResult<AudioProbeInfo> {
    if !input.is_file() {
        return Err(AfError::invalid_input(format!(
            "audio input file does not exist: {}",
            input.display()
        )));
    }

    let ffprobe_result = if !ffprobe_exe.as_os_str().is_empty() {
        run_ffprobe(ffprobe_exe, input)
    } else {
        Err(AfError::external_tool(
            "ffprobe",
            "ffprobe executable path is empty",
        ))
    };

    match ffprobe_result {
        Ok(info) => Ok(info),
        Err(ffprobe_err) => {
            if let Ok(wav_info) = probe_wav_header(input) {
                Ok(wav_info)
            } else {
                Err(ffprobe_err)
            }
        }
    }
}

fn run_ffprobe(ffprobe_exe: &Path, input: &Path) -> AfResult<AudioProbeInfo> {
    let output = Command::new(ffprobe_exe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=sample_rate,channels,codec_name,bits_per_sample,bits_per_raw_sample,duration",
            "-show_entries",
            "format=duration",
            "-of",
            "json",
        ])
        .arg(input)
        .output()
        .map_err(|err| {
            AfError::external_tool(
                "ffprobe",
                format!("failed to launch '{}': {err}", ffprobe_exe.display()),
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AfError::external_tool(
            "ffprobe",
            format!(
                "exited with status {} for '{}': {}",
                output.status,
                input.display(),
                stderr.trim()
            ),
        ));
    }

    parse_ffprobe_json(&output.stdout)
}

/// Parse JSON stdout produced by `ffprobe` into `AudioProbeInfo`.
pub fn parse_ffprobe_json(bytes: &[u8]) -> AfResult<AudioProbeInfo> {
    let val: serde_json::Value = serde_json::from_slice(bytes)?;
    let stream = val
        .get("streams")
        .and_then(|s| s.as_array())
        .and_then(|arr| arr.first())
        .ok_or_else(|| AfError::parse("ffprobe JSON contains no audio streams"))?;

    let sample_rate = parse_json_u32(stream.get("sample_rate"))
        .filter(|&sr| sr > 0)
        .ok_or_else(|| AfError::parse("ffprobe JSON missing valid stream sample_rate"))?;

    let channels = parse_json_u32(stream.get("channels"))
        .and_then(|c| u16::try_from(c).ok())
        .filter(|&c| c > 0)
        .ok_or_else(|| AfError::parse("ffprobe JSON missing valid stream channels"))?;

    let codec = stream
        .get("codec_name")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();

    let duration_secs = parse_json_f64(stream.get("duration"))
        .or_else(|| parse_json_f64(val.get("format").and_then(|f| f.get("duration"))))
        .filter(|d| d.is_finite() && *d >= 0.0)
        .unwrap_or(0.0);

    let bit_depth = parse_json_u32(stream.get("bits_per_sample"))
        .filter(|&b| b > 0)
        .or_else(|| parse_json_u32(stream.get("bits_per_raw_sample")).filter(|&b| b > 0))
        .and_then(|b| u16::try_from(b).ok())
        .or_else(|| infer_bit_depth_from_codec(&codec));

    Ok(AudioProbeInfo {
        sample_rate,
        channels,
        duration_secs,
        codec,
        bit_depth,
    })
}

fn parse_json_u32(v: Option<&serde_json::Value>) -> Option<u32> {
    let val = v?;
    if let Some(n) = val.as_u64() {
        u32::try_from(n).ok()
    } else if let Some(s) = val.as_str() {
        s.trim().parse::<u32>().ok()
    } else {
        None
    }
}

fn parse_json_f64(v: Option<&serde_json::Value>) -> Option<f64> {
    let val = v?;
    if let Some(n) = val.as_f64() {
        Some(n)
    } else if let Some(s) = val.as_str() {
        s.trim().parse::<f64>().ok()
    } else {
        None
    }
}

fn infer_bit_depth_from_codec(codec: &str) -> Option<u16> {
    match codec {
        "pcm_u8" | "pcm_s8" => Some(8),
        "pcm_s16le" | "pcm_s16be" => Some(16),
        "pcm_s24le" | "pcm_s24be" => Some(24),
        "pcm_s32le" | "pcm_s32be" | "pcm_f32le" | "pcm_f32be" => Some(32),
        "pcm_f64le" | "pcm_f64be" => Some(64),
        _ => None,
    }
}

/// Pure-Rust RIFF/WAV header parser that requires no external binaries.
pub fn probe_wav_header(input: &Path) -> AfResult<AudioProbeInfo> {
    let bytes = fs::read(input)?;
    parse_wav_header_bytes(&bytes)
}

/// Parse RIFF/WAV metadata directly from raw file bytes without panicking on corrupt data.
pub fn parse_wav_header_bytes(bytes: &[u8]) -> AfResult<AudioProbeInfo> {
    if bytes.len() < 12 {
        return Err(AfError::parse("WAV file is shorter than 12-byte RIFF header"));
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AfError::parse(
            "not a valid RIFF/WAVE file (missing RIFF or WAVE signature)",
        ));
    }

    let mut offset: usize = 12;
    let mut audio_format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut byte_rate: u32 = 0;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_size: Option<u64> = None;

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
                return Err(AfError::parse("truncated WAV fmt chunk"));
            }
            let fmt = &bytes[payload_start..payload_end];
            let mut fmt_tag = u16::from_le_bytes([fmt[0], fmt[1]]);
            let ch = u16::from_le_bytes([fmt[2], fmt[3]]);
            let sr = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            let br = u32::from_le_bytes([fmt[8], fmt[9], fmt[10], fmt[11]]);
            let bps = u16::from_le_bytes([fmt[14], fmt[15]]);

            // WAVE_FORMAT_EXTENSIBLE carries the true format tag in the first 2 bytes of SubFormat GUID.
            if fmt_tag == 0xFFFE && fmt.len() >= 26 {
                fmt_tag = u16::from_le_bytes([fmt[24], fmt[25]]);
            }

            audio_format = Some(fmt_tag);
            channels = Some(ch);
            sample_rate = Some(sr);
            byte_rate = br;
            bits_per_sample = if bps > 0 { Some(bps) } else { None };
        } else if chunk_id == b"data" {
            let actual_data = (payload_end - payload_start) as u64;
            data_size = Some(actual_data.min(chunk_size as u64));
        }

        // RIFF chunks are padded to an even byte boundary.
        let padded = chunk_size.saturating_add(chunk_size & 1);
        match payload_start.checked_add(padded) {
            Some(next) if next > offset => offset = next,
            _ => break,
        }
    }

    let fmt_tag = audio_format.ok_or_else(|| AfError::parse("WAV file missing fmt chunk"))?;
    let ch = channels
        .filter(|&c| c > 0)
        .ok_or_else(|| AfError::parse("WAV file has zero channels"))?;
    let sr = sample_rate
        .filter(|&r| r > 0)
        .ok_or_else(|| AfError::parse("WAV file has zero sample rate"))?;
    let data_bytes = data_size.ok_or_else(|| AfError::parse("WAV file missing data chunk"))?;

    let codec = match (fmt_tag, bits_per_sample) {
        (1, Some(8)) => "pcm_u8".to_string(),
        (1, Some(16)) => "pcm_s16le".to_string(),
        (1, Some(24)) => "pcm_s24le".to_string(),
        (1, Some(32)) => "pcm_s32le".to_string(),
        (3, Some(32)) => "pcm_f32le".to_string(),
        (3, Some(64)) => "pcm_f64le".to_string(),
        (6, _) => "pcm_alaw".to_string(),
        (7, _) => "pcm_mulaw".to_string(),
        (tag, _) => format!("wav_fmt_0x{tag:04x}"),
    };

    let bytes_per_sec = if byte_rate > 0 {
        byte_rate as f64
    } else if let Some(bps) = bits_per_sample {
        (sr as f64) * (ch as f64) * (bps as f64 / 8.0)
    } else {
        0.0
    };

    let duration_secs = if bytes_per_sec > 0.0 {
        data_bytes as f64 / bytes_per_sec
    } else {
        0.0
    };

    Ok(AudioProbeInfo {
        sample_rate: sr,
        channels: ch,
        duration_secs,
        codec,
        bit_depth: bits_per_sample,
    })
}

/// Build the exact `ffmpeg` CLI argument list for a transcode operation.
pub fn build_ffmpeg_args(
    input: &Path,
    output: &Path,
    opts: &TranscodeOptions,
) -> AfResult<(Vec<String>, u32, u16, AfAudioFormat)> {
    let effective_sr = if opts.sample_rate == 0 {
        if opts.output_ogg_for_lmse {
            48_000
        } else {
            44_100
        }
    } else {
        opts.sample_rate
    };

    if !(8_000..=192_000).contains(&effective_sr) {
        return Err(AfError::invalid_input(format!(
            "unsupported audio sample rate {effective_sr} Hz (expected 8000..=192000)"
        )));
    }

    if let Some(lufs) = opts.normalize_lufs {
        if !lufs.is_finite() || !(-70.0..=-5.0).contains(&lufs) {
            return Err(AfError::invalid_input(format!(
                "invalid normalize_lufs value {lufs} (expected finite value in -70.0..=-5.0)"
            )));
        }
    }

    let channels: u16 = if opts.spatial_3d_mono { 1 } else { 2 };

    let mut args = vec![
        "-y".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-i".to_string(),
        input.to_string_lossy().into_owned(),
        "-vn".to_string(),
        "-sn".to_string(),
        "-dn".to_string(),
    ];

    let mut filters = Vec::new();
    if opts.trim_silence {
        filters.push(
            "silenceremove=start_periods=1:start_silence=0.02:start_threshold=-50dB".to_string(),
        );
    }
    if let Some(lufs) = opts.normalize_lufs {
        filters.push(format!("loudnorm=I={lufs:.1}:TP=-1.5:LRA=11"));
    }
    if !filters.is_empty() {
        args.push("-af".to_string());
        args.push(filters.join(","));
    }

    let format = if opts.output_ogg_for_lmse {
        args.extend([
            "-c:a".to_string(),
            "libvorbis".to_string(),
            "-ar".to_string(),
            effective_sr.to_string(),
            "-ac".to_string(),
            channels.to_string(),
            "-q:a".to_string(),
            "5".to_string(),
        ]);
        AfAudioFormat::OggVorbis
    } else {
        args.extend([
            "-acodec".to_string(),
            "pcm_s16le".to_string(),
            "-ar".to_string(),
            effective_sr.to_string(),
            "-ac".to_string(),
            channels.to_string(),
        ]);
        AfAudioFormat::Wav16Pcm
    };

    args.push(output.to_string_lossy().into_owned());

    Ok((args, effective_sr, channels, format))
}

/// Transcode a single audio file using `ffmpeg` to T4/T5 16-bit PCM WAV or LinkerMod-SE OGG.
pub fn transcode_audio_file(
    ffmpeg_exe: &Path,
    input: &Path,
    output: &Path,
    opts: &TranscodeOptions,
) -> AfResult<TranscodeReceipt> {
    if !input.is_file() {
        return Err(AfError::invalid_input(format!(
            "audio input file does not exist: {}",
            input.display()
        )));
    }
    if opts.output_ogg_for_lmse && opts.target_game == TargetGame::T4 {
        return Err(AfError::validation(
            "LinkerMod-SE OGG output is only supported for TargetGame::T5 (BO1)",
        ));
    }

    let (args, sample_rate, channels, format) = build_ffmpeg_args(input, output, opts)?;

    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let out = Command::new(ffmpeg_exe)
        .args(&args)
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
                "exited with status {} converting '{}' -> '{}': {}",
                out.status,
                input.display(),
                output.display(),
                stderr.trim()
            ),
        ));
    }

    let output_bytes = fs::metadata(output)?.len();
    let duration_secs = if format == AfAudioFormat::Wav16Pcm {
        probe_wav_header(output).ok().map(|p| p.duration_secs)
    } else {
        None
    };

    Ok(TranscodeReceipt {
        input_path: input.to_path_buf(),
        output_path: output.to_path_buf(),
        format,
        sample_rate,
        channels,
        output_bytes,
        duration_secs,
        normalized_lufs: opts.normalize_lufs,
        trimmed_silence: opts.trim_silence,
        ffmpeg_args: args,
    })
}

/// Transcode a batch of audio files in parallel using Rayon.
pub fn transcode_audio_batch(
    ffmpeg_exe: &Path,
    jobs: &[AudioTranscodeJob],
) -> AfResult<Vec<TranscodeReceipt>> {
    jobs.par_iter()
        .map(|job| transcode_audio_file(ffmpeg_exe, &job.input, &job.output, &job.options))
        .collect()
}
