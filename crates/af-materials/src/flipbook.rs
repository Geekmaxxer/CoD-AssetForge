use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use af_core::{AfError, AfResult};
use serde::{Deserialize, Serialize};

use crate::pbr_baker::RgbaImageBuf;

static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Loop synthesis mode when selecting frames for a flipbook spritesheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlipbookLoopMode {
    Trim,
    PingPong,
    Crossfade { blend_frames: u32 },
}

/// Options for converting a video file or frame directory into a LinkerMod-SE flipbook spritesheet.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoToFlipbookOptions {
    pub input: PathBuf,
    pub output_sheet: PathBuf,
    pub output_meta_json: Option<PathBuf>,
    pub target_gfx_image: Option<String>,
    pub overlay_id: Option<String>,
    pub rel_sheet_path: Option<String>,
    pub cols: u32,
    pub rows: u32,
    pub fps: f32,
    pub tile_size: u32,
    pub loop_mode: FlipbookLoopMode,
    pub max_sheet_dim: u32,
}

impl Default for VideoToFlipbookOptions {
    fn default() -> Self {
        Self {
            input: PathBuf::new(),
            output_sheet: PathBuf::new(),
            output_meta_json: None,
            target_gfx_image: None,
            overlay_id: None,
            rel_sheet_path: None,
            cols: 4,
            rows: 4,
            fps: 12.0,
            tile_size: 256,
            loop_mode: FlipbookLoopMode::Trim,
            max_sheet_dim: 2048,
        }
    }
}

/// Ready-to-paste LinkerMod-SE v2.1.1 GSC and C++ integration snippets.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlipbookSnippets {
    pub gsc_animated_image: String,
    pub gsc_overlay_sprite: String,
    pub cpp_animated_image: String,
}

/// Receipt and metadata JSON written alongside every generated flipbook spritesheet.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlipbookReceipt {
    pub sheet_path: String,
    pub meta_json_path: Option<String>,
    pub rel_sheet_path: String,
    pub cols: u32,
    pub rows: u32,
    pub fps: f32,
    pub frame_count: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    pub sheet_width: u32,
    pub sheet_height: u32,
    pub loop_mode: String,
    pub loop_seam_rms: f64,
    pub source_frames_extracted: usize,
    pub snippets: FlipbookSnippets,
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(prefix: &str) -> AfResult<Self> {
        let seq = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("{prefix}_{pid}_{nanos}_{seq}"));
        std::fs::create_dir_all(&dir)?;
        Ok(Self { path: dir })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn is_frame_image_ext(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "bmp" | "tga")
    )
}

fn load_frames_from_dir(dir: &Path) -> AfResult<Vec<RgbaImageBuf>> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let p = entry?.path();
        if p.is_file() && is_frame_image_ext(&p) {
            paths.push(p);
        }
    }
    paths.sort();
    if paths.is_empty() {
        return Err(AfError::invalid_input(format!(
            "no image frames found in directory '{}'",
            dir.display()
        )));
    }
    let mut frames = Vec::with_capacity(paths.len());
    for p in paths {
        frames.push(RgbaImageBuf::from_file(&p)?);
    }
    Ok(frames)
}

fn extract_frames_with_ffmpeg(
    ffmpeg_exe: &Path,
    video_path: &Path,
    tile_size: u32,
) -> AfResult<Vec<RgbaImageBuf>> {
    if ffmpeg_exe.as_os_str().is_empty() {
        return Err(AfError::external_tool(
            "ffmpeg",
            "ffmpeg executable path is empty",
        ));
    }
    let tmp = TempDirGuard::create("af_flipbook_frames")?;
    let out_pattern = tmp.path.join("frame_%05d.png");
    let vf = format!("scale={tile_size}:{tile_size}:flags=lanczos");

    let output = Command::new(ffmpeg_exe)
        .arg("-y")
        .arg("-i")
        .arg(video_path)
        .arg("-vf")
        .arg(&vf)
        .arg(&out_pattern)
        .output()
        .map_err(|err| {
            AfError::external_tool(
                "ffmpeg",
                format!(
                    "failed to invoke ffmpeg at '{}': {err}",
                    ffmpeg_exe.display()
                ),
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: String = stderr
            .lines()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        return Err(AfError::external_tool(
            "ffmpeg",
            format!("ffmpeg exited with status {}: {tail}", output.status),
        ));
    }

    let frames = load_frames_from_dir(&tmp.path).map_err(|_| {
        AfError::external_tool(
            "ffmpeg",
            format!(
                "ffmpeg extracted zero frames from '{}'",
                video_path.display()
            ),
        )
    })?;
    Ok(frames)
}

fn sample_indices(src_len: usize, count: usize) -> Vec<usize> {
    if count == 0 || src_len == 0 {
        return Vec::new();
    }
    if count == 1 || src_len == 1 {
        return vec![0; count];
    }
    (0..count)
        .map(|i| (i * (src_len - 1) + (count - 1) / 2) / (count - 1))
        .collect()
}

fn blend_frames_rgba(a: &RgbaImageBuf, b: &RgbaImageBuf, weight_b: f32) -> AfResult<RgbaImageBuf> {
    let wb = weight_b.clamp(0.0, 1.0);
    let wa = 1.0 - wb;
    let mut out = vec![0u8; a.data.len()];
    for ((dst, pa), pb) in out
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(a.data.as_chunks::<4>().0.iter())
        .zip(b.data.as_chunks::<4>().0.iter())
    {
        for c in 0..4 {
            dst[c] = (pa[c] as f32 * wa + pb[c] as f32 * wb)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
    }
    RgbaImageBuf::new(a.width, a.height, out)
}

fn synthesize_loop_frames(
    source_frames: &[RgbaImageBuf],
    frame_count: usize,
    loop_mode: FlipbookLoopMode,
) -> AfResult<Vec<RgbaImageBuf>> {
    if source_frames.is_empty() || frame_count == 0 {
        return Err(AfError::validation("cannot build flipbook from zero frames"));
    }

    match loop_mode {
        FlipbookLoopMode::Trim => {
            let indices = sample_indices(source_frames.len(), frame_count);
            Ok(indices
                .into_iter()
                .map(|i| source_frames[i].clone())
                .collect())
        }
        FlipbookLoopMode::PingPong => {
            if frame_count == 1 {
                return Ok(vec![source_frames[0].clone()]);
            }
            if frame_count == 2 {
                return Ok(vec![
                    source_frames[0].clone(),
                    source_frames[source_frames.len() - 1].clone(),
                ]);
            }
            let forward_len = (frame_count / 2) + 1;
            let fwd_indices = sample_indices(source_frames.len(), forward_len);
            let mut out = Vec::with_capacity(frame_count);
            for &idx in &fwd_indices {
                out.push(source_frames[idx].clone());
            }
            let needed_back = frame_count - forward_len;
            for step in 0..needed_back {
                let mirror_pos = forward_len.saturating_sub(2).saturating_sub(step);
                let idx = fwd_indices[mirror_pos];
                out.push(source_frames[idx].clone());
            }
            Ok(out)
        }
        FlipbookLoopMode::Crossfade { blend_frames } => {
            if frame_count <= 2 || blend_frames == 0 || source_frames.len() == 1 {
                let indices = sample_indices(source_frames.len(), frame_count);
                return Ok(indices
                    .into_iter()
                    .map(|i| source_frames[i].clone())
                    .collect());
            }
            let b = (blend_frames as usize).min(frame_count / 2).max(1);
            let sampled_indices = sample_indices(source_frames.len(), frame_count + b);
            let mut out = Vec::with_capacity(frame_count);
            for i in 0..frame_count {
                if i < b {
                    let head = &source_frames[sampled_indices[i]];
                    let tail = &source_frames[sampled_indices[frame_count + i]];
                    let alpha_head = (i as f32) / (b as f32);
                    out.push(blend_frames_rgba(tail, head, alpha_head)?);
                } else {
                    out.push(source_frames[sampled_indices[i]].clone());
                }
            }
            Ok(out)
        }
    }
}

fn compute_frame_rms(a: &RgbaImageBuf, b: &RgbaImageBuf) -> f64 {
    let n = (a.width as usize).saturating_mul(a.height as usize);
    if n == 0 || a.data.len() != b.data.len() {
        return 0.0;
    }
    let mut sum_sq = 0.0f64;
    for (pa, pb) in a
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.data.as_chunks::<4>().0.iter())
    {
        for c in 0..3 {
            let d = pa[c] as f64 - pb[c] as f64;
            sum_sq += d * d;
        }
    }
    (sum_sq / (3.0 * n as f64)).sqrt() / 255.0
}

fn default_meta_json_path(sheet_path: &Path) -> PathBuf {
    let stem = sheet_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("flipbook");
    let file_name = format!("{stem}.flipbook.json");
    match sheet_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

/// Convert a video file (via `ffmpeg_exe`) or an existing directory of image frames into a
/// power-of-two RGBA PNG flipbook spritesheet plus sibling metadata JSON and LinkerMod-SE
/// v2.1.1 GSC/C++ integration snippets.
pub fn build_video_flipbook(
    ffmpeg_exe: &Path,
    opts: &VideoToFlipbookOptions,
) -> AfResult<FlipbookReceipt> {
    if opts.cols < 1 || opts.rows < 1 {
        return Err(AfError::validation(format!(
            "flipbook grid must be at least 1x1, got {}x{}",
            opts.cols, opts.rows
        )));
    }
    if opts.tile_size < 16 {
        return Err(AfError::validation(format!(
            "flipbook tile_size must be >= 16, got {}",
            opts.tile_size
        )));
    }
    if !opts.fps.is_finite() || opts.fps <= 0.0 {
        return Err(AfError::validation(format!(
            "flipbook fps must be positive and finite, got {}",
            opts.fps
        )));
    }

    let max_sheet_dim = if opts.max_sheet_dim == 0 {
        2048
    } else {
        opts.max_sheet_dim
    };
    let sheet_width = opts
        .cols
        .checked_mul(opts.tile_size)
        .ok_or_else(|| AfError::validation("flipbook sheet width overflow"))?;
    let sheet_height = opts
        .rows
        .checked_mul(opts.tile_size)
        .ok_or_else(|| AfError::validation("flipbook sheet height overflow"))?;

    if !sheet_width.is_power_of_two() || !sheet_height.is_power_of_two() {
        return Err(AfError::validation(format!(
            "flipbook sheet dimensions {sheet_width}x{sheet_height} must be powers of two"
        )));
    }
    if sheet_width > max_sheet_dim || sheet_height > max_sheet_dim {
        return Err(AfError::validation(format!(
            "flipbook sheet dimensions {sheet_width}x{sheet_height} exceed max_sheet_dim {max_sheet_dim}"
        )));
    }
    if !opts.input.exists() {
        return Err(AfError::invalid_input(format!(
            "flipbook input does not exist: '{}'",
            opts.input.display()
        )));
    }

    let raw_frames = if opts.input.is_dir() {
        load_frames_from_dir(&opts.input)?
    } else {
        extract_frames_with_ffmpeg(ffmpeg_exe, &opts.input, opts.tile_size)?
    };
    let source_frames_extracted = raw_frames.len();

    let mut resized_frames = Vec::with_capacity(raw_frames.len());
    for frame in &raw_frames {
        if frame.width == opts.tile_size && frame.height == opts.tile_size {
            resized_frames.push(frame.clone());
        } else {
            resized_frames.push(frame.resize_bilinear(opts.tile_size, opts.tile_size)?);
        }
    }

    let frame_count = opts
        .cols
        .checked_mul(opts.rows)
        .ok_or_else(|| AfError::validation("flipbook frame_count overflow"))?;
    let selected = synthesize_loop_frames(&resized_frames, frame_count as usize, opts.loop_mode)?;

    let mut sheet = RgbaImageBuf::filled(sheet_width, sheet_height, [0, 0, 0, 255])?;
    let tile = opts.tile_size as usize;
    let sheet_stride = sheet_width as usize * 4;
    let tile_stride = tile * 4;

    for (idx, tile_img) in selected.iter().enumerate() {
        let col = idx % opts.cols as usize;
        let row = idx / opts.cols as usize;
        let dst_x_off = col * tile_stride;
        let dst_y_start = row * tile;
        for ty in 0..tile {
            let src_start = ty * tile_stride;
            let dst_start = (dst_y_start + ty) * sheet_stride + dst_x_off;
            sheet.data[dst_start..dst_start + tile_stride]
                .copy_from_slice(&tile_img.data[src_start..src_start + tile_stride]);
        }
    }

    sheet.save_png(&opts.output_sheet)?;

    let loop_seam_rms = compute_frame_rms(&selected[selected.len() - 1], &selected[0]);

    let rel_sheet_path = match opts.rel_sheet_path.as_deref() {
        Some(rel) if !rel.trim().is_empty() => rel.replace('\\', "/"),
        _ => {
            let fname = opts
                .output_sheet
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("flipbook.png");
            format!("textures/{fname}")
        }
    };
    let target_img = opts
        .target_gfx_image
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("custom_flipbook_c");
    let overlay_id = opts
        .overlay_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("custom_flipbook_overlay");

    let snippets = FlipbookSnippets {
        gsc_animated_image: format!(
            "SE_LoadAnimatedImage(\"{target_img}\", \"{rel_sheet_path}\", {}, {}, {}, true);",
            opts.cols, opts.rows, opts.fps
        ),
        gsc_overlay_sprite: format!(
            "SE_OverlaySprite(\"{overlay_id}\", \"{rel_sheet_path}\", 64, 64, 256, 256, {}, {}, {}, 1.0, 10);",
            opts.cols, opts.rows, opts.fps
        ),
        cpp_animated_image: format!(
            "lmse::RenderApi::SE_LoadAnimatedImage(\"{target_img}\", \"{rel_sheet_path}\", {}, {}, {}f, true);",
            opts.cols, opts.rows, opts.fps
        ),
    };

    let meta_path = opts
        .output_meta_json
        .clone()
        .unwrap_or_else(|| default_meta_json_path(&opts.output_sheet));
    let meta_path_str = meta_path.to_string_lossy().replace('\\', "/");

    let loop_mode_str = match opts.loop_mode {
        FlipbookLoopMode::Trim => "trim".to_string(),
        FlipbookLoopMode::PingPong => "ping_pong".to_string(),
        FlipbookLoopMode::Crossfade { .. } => "crossfade".to_string(),
    };

    let receipt = FlipbookReceipt {
        sheet_path: opts.output_sheet.to_string_lossy().replace('\\', "/"),
        meta_json_path: Some(meta_path_str),
        rel_sheet_path,
        cols: opts.cols,
        rows: opts.rows,
        fps: opts.fps,
        frame_count,
        tile_width: opts.tile_size,
        tile_height: opts.tile_size,
        sheet_width,
        sheet_height,
        loop_mode: loop_mode_str,
        loop_seam_rms,
        source_frames_extracted,
        snippets,
    };

    if let Some(parent) = meta_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let json = serde_json::to_string_pretty(&receipt)?;
    std::fs::write(&meta_path, json)?;

    Ok(receipt)
}
