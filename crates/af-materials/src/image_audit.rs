use std::collections::HashMap;
use std::path::{Path, PathBuf};

use af_core::{AfError, AfPixelFormat, AfResult};
use image::GenericImageView;
use serde::{Deserialize, Serialize};

use crate::iwi::decode_iwi_mip0_to_rgba;
use crate::pbr_baker::{validate_dimensions, RgbaImageBuf};
use crate::pbr_derive::decode_dds_mip0_to_rgba;

/// Classification mode controlling default alpha and seamlessness checks during image auditing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageAuditMode {
    Auto,
    Icon,
    Tileable,
    Texture,
    Font,
}

/// Configuration options for `audit_image_file` and `audit_images_path`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageAuditOptions {
    pub mode: ImageAuditMode,
    pub expect_alpha: Option<bool>,
    pub check_seamless: Option<bool>,
    pub max_seam_rms: f64,
    pub min_pixel_std: f64,
    pub expected_width: Option<u32>,
    pub expected_height: Option<u32>,
    pub expected_aspect: Option<f64>,
    pub require_pow2: bool,
}

impl Default for ImageAuditOptions {
    fn default() -> Self {
        Self {
            mode: ImageAuditMode::Auto,
            expect_alpha: None,
            check_seamless: None,
            max_seam_rms: 0.12,
            min_pixel_std: 1.5,
            expected_width: None,
            expected_height: None,
            expected_aspect: None,
            require_pow2: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageAuditSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAuditIssue {
    pub code: String,
    pub severity: ImageAuditSeverity,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageFileAudit {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub is_pow2: bool,
    pub has_alpha_channel: bool,
    pub transparent_ratio: f64,
    pub white_halo_ratio: f64,
    pub fake_checkerboard_score: f64,
    pub pixel_std: f64,
    pub horizontal_seam_rms: f64,
    pub vertical_seam_rms: f64,
    pub edge_seam_rms: f64,
    pub seam_ratio: f64,
    pub passed: bool,
    pub issues: Vec<ImageAuditIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FontFileAudit {
    pub path: String,
    pub sfnt_flavor: String,
    pub num_tables: u16,
    pub num_glyphs: u16,
    pub units_per_em: u16,
    pub has_unicode_cmap: bool,
    pub passed: bool,
    pub issues: Vec<ImageAuditIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageAuditReport {
    pub passed: bool,
    pub total_files: usize,
    pub passed_count: usize,
    pub failed_count: usize,
    pub warning_count: usize,
    pub images: Vec<ImageFileAudit>,
    pub fonts: Vec<FontFileAudit>,
}

fn push_issue(
    issues: &mut Vec<ImageAuditIssue>,
    code: &str,
    severity: ImageAuditSeverity,
    message: impl Into<String>,
) {
    issues.push(ImageAuditIssue {
        code: code.to_string(),
        severity,
        message: message.into(),
    });
}

fn normalize_path_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn infer_mode_from_filename(path: &Path) -> (bool, bool) {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let icon_substrings = ["icon", "perk", "hud", "badge", "emblem", "reticle", "logo"];
    let has_ui_token = stem
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "ui");
    if has_ui_token || icon_substrings.iter().any(|kw| stem.contains(kw)) {
        return (true, false);
    }

    let tile_substrings = [
        "camo", "tile", "wall", "floor", "ground", "brick", "metal", "wood", "stone", "fabric",
        "seamless",
    ];
    if tile_substrings.iter().any(|kw| stem.contains(kw)) {
        return (false, true);
    }

    (false, false)
}

fn load_image_with_alpha_flag(path: &Path) -> AfResult<(RgbaImageBuf, bool)> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "dds" => {
            let bytes = std::fs::read(path)?;
            decode_dds_mip0_to_rgba(&bytes)
        }
        "iwi" => {
            let bytes = std::fs::read(path)?;
            let (rgba, _ver, fmt) = decode_iwi_mip0_to_rgba(&bytes)?;
            let has_alpha = matches!(
                fmt,
                AfPixelFormat::Dxt3
                    | AfPixelFormat::Dxt5
                    | AfPixelFormat::Bgra8
                    | AfPixelFormat::La8
                    | AfPixelFormat::A8
                    | AfPixelFormat::Rgba16F
            );
            Ok((rgba, has_alpha))
        }
        _ => {
            let bytes = std::fs::read(path)?;
            let dyn_img = image::load_from_memory(&bytes)
                .map_err(|err| AfError::parse(format!("image decode failed: {err}")))?;
            let has_alpha = dyn_img.color().has_alpha();
            let (w, h) = dyn_img.dimensions();
            validate_dimensions(w, h)?;
            let rgba = dyn_img.to_rgba8();
            Ok((RgbaImageBuf::new(w, h, rgba.into_raw())?, has_alpha))
        }
    }
}

#[inline]
fn pixel_luma(px: [u8; 4]) -> f64 {
    0.299 * px[0] as f64 + 0.587 * px[1] as f64 + 0.114 * px[2] as f64
}

#[inline]
fn pixel_chroma(px: [u8; 4]) -> u8 {
    let max_c = px[0].max(px[1]).max(px[2]);
    let min_c = px[0].min(px[1]).min(px[2]);
    max_c - min_c
}

#[derive(Default)]
struct AxisRunStats {
    transitions: usize,
    valid_runs: Vec<u32>,
}

fn scan_checkerboard_line<F>(len: u32, mut classify: F, stats: &mut AxisRunStats)
where
    F: FnMut(u32) -> Option<u8>,
{
    let mut prev_state: Option<u8> = None;
    let mut prev_was_opposite_start = false;
    let mut run_len = 0u32;

    for i in 0..len {
        let cur = classify(i);
        match (prev_state, cur) {
            (Some(p), Some(c)) if p == c => {
                run_len += 1;
            }
            (Some(p), Some(c)) if p != c => {
                stats.transitions += 1;
                if (4..=32).contains(&run_len) {
                    stats.valid_runs.push(run_len);
                }
                prev_state = Some(c);
                prev_was_opposite_start = true;
                run_len = 1;
            }
            (Some(_), None) => {
                if prev_was_opposite_start && (4..=32).contains(&run_len) {
                    stats.valid_runs.push(run_len);
                }
                prev_state = None;
                prev_was_opposite_start = false;
                run_len = 0;
            }
            (None, Some(c)) => {
                prev_state = Some(c);
                prev_was_opposite_start = false;
                run_len = 1;
            }
            _ => {}
        }
    }
    if prev_was_opposite_start && (4..=32).contains(&run_len) {
        stats.valid_runs.push(run_len);
    }
}

fn summarize_run_consistency(runs: &[u32]) -> Option<(u32, f64)> {
    if runs.len() < 2 {
        return None;
    }
    let mut counts = [0usize; 33];
    for &r in runs {
        if (4..=32).contains(&r) {
            counts[r as usize] += 1;
        }
    }
    let mut best_len = 0u32;
    let mut best_support = 0usize;
    for candidate in 4..=32usize {
        let lo = candidate.saturating_sub(1).max(4);
        let hi = (candidate + 1).min(32);
        let support: usize = counts[lo..=hi].iter().sum();
        if support > best_support {
            best_support = support;
            best_len = candidate as u32;
        }
    }
    if best_len == 0 {
        return None;
    }
    let consistent = runs
        .iter()
        .filter(|&&r| r.abs_diff(best_len) <= 2)
        .count();
    Some((best_len, consistent as f64 / runs.len() as f64))
}

fn compute_fake_checkerboard_score(img: &RgbaImageBuf, ring: u32) -> f64 {
    let w = img.width;
    let h = img.height;
    if w < 16 || h < 16 {
        return 0.0;
    }

    let mut border_total = 0usize;
    let mut border_opaque = 0usize;
    let mut luma_hist = [0usize; 256];

    for y in 0..h {
        let is_y_border = y < ring || y >= h - ring;
        for x in 0..w {
            if !is_y_border && x >= ring && x < w - ring {
                continue;
            }
            border_total += 1;
            let px = img.pixel(x, y);
            if px[3] >= 250 {
                border_opaque += 1;
                if pixel_chroma(px) <= 18 {
                    let l = pixel_luma(px).round().clamp(0.0, 255.0) as usize;
                    luma_hist[l] += 1;
                }
            }
        }
    }

    if border_total == 0 {
        return 0.0;
    }
    let border_opaque_ratio = border_opaque as f64 / border_total as f64;
    if border_opaque_ratio < 0.90 {
        return 0.0;
    }

    // Windowed peak search (radius 4) to tolerate slight JPEG/resampling blur while staying sharp.
    let mut window_sum = [0usize; 256];
    for (center, slot) in window_sum.iter_mut().enumerate() {
        let lo = center.saturating_sub(4);
        let hi = (center + 4).min(255);
        *slot = luma_hist[lo..=hi].iter().sum();
    }

    let mut p1 = 0usize;
    let mut p1_val = 0usize;
    for (idx, &v) in window_sum.iter().enumerate() {
        if v > p1_val {
            p1_val = v;
            p1 = idx;
        }
    }
    if p1_val == 0 {
        return 0.0;
    }

    let mut p2 = 0usize;
    let mut p2_val = 0usize;
    for (idx, &v) in window_sum.iter().enumerate() {
        if idx.abs_diff(p1) >= 20 && v > p2_val {
            p2_val = v;
            p2 = idx;
        }
    }
    if p2_val == 0 || p1.abs_diff(p2) < 20 {
        return 0.0;
    }

    let mut band1 = 0usize;
    let mut band2 = 0usize;
    for (l, &cnt) in luma_hist.iter().enumerate() {
        let d1 = l.abs_diff(p1);
        let d2 = l.abs_diff(p2);
        if d1 <= 10 && d1 <= d2 {
            band1 += cnt;
        } else if d2 <= 10 && d2 < d1 {
            band2 += cnt;
        }
    }

    let bimodal_coverage = (band1 + band2) as f64 / border_total as f64;
    let balance = (band1.min(band2) as f64) / (band1.max(band2).max(1) as f64);
    if bimodal_coverage < 0.50 || balance < 0.25 {
        return 0.0;
    }

    let classify_px = |px: [u8; 4]| -> Option<u8> {
        if px[3] < 250 || pixel_chroma(px) > 18 {
            return None;
        }
        let l = pixel_luma(px).round().clamp(0.0, 255.0) as usize;
        let d1 = l.abs_diff(p1);
        let d2 = l.abs_diff(p2);
        if d1 <= 12 && d1 <= d2 {
            Some(0)
        } else if d2 <= 12 && d2 < d1 {
            Some(1)
        } else {
            None
        }
    };

    let mut h_stats = AxisRunStats::default();
    let mut h_lines = 0usize;
    for y in 0..h {
        if y < ring || y >= h - ring {
            h_lines += 1;
            scan_checkerboard_line(w, |x| classify_px(img.pixel(x, y)), &mut h_stats);
        }
    }

    let mut v_stats = AxisRunStats::default();
    let mut v_lines = 0usize;
    for x in 0..w {
        if x < ring || x >= w - ring {
            v_lines += 1;
            scan_checkerboard_line(h, |y| classify_px(img.pixel(x, y)), &mut v_stats);
        }
    }

    if h_lines == 0 || v_lines == 0 || h_stats.transitions < h_lines || v_stats.transitions < v_lines
    {
        return 0.0;
    }

    let Some((s_h, h_consistency)) = summarize_run_consistency(&h_stats.valid_runs) else {
        return 0.0;
    };
    let Some((s_v, v_consistency)) = summarize_run_consistency(&v_stats.valid_runs) else {
        return 0.0;
    };

    let max_s = s_h.max(s_v);
    let max_diff = (max_s / 3).max(2);
    if s_h.abs_diff(s_v) > max_diff {
        return 0.0;
    }

    let bimodal_score = (bimodal_coverage / 0.85).clamp(0.0, 1.0);
    let balance_score = (balance / 0.60).clamp(0.0, 1.0);
    let pattern_score = 0.5 * (h_consistency + v_consistency);
    let squareness = (1.0 - (s_h.abs_diff(s_v) as f64 / max_s.max(1) as f64)).clamp(0.0, 1.0);

    (bimodal_score * (0.35 + 0.25 * balance_score + 0.25 * pattern_score + 0.15 * squareness))
        .clamp(0.0, 1.0)
}

fn compute_white_halo_metrics(img: &RgbaImageBuf) -> (f64, usize) {
    let w = img.width as i32;
    let h = img.height as i32;
    let mut fringe_count = 0usize;
    let mut halo_count = 0usize;

    for y in 0..h {
        for x in 0..w {
            let px = img.pixel(x as u32, y as u32);
            if px[3] >= 10 && px[3] <= 220 {
                fringe_count += 1;
                let luma = pixel_luma(px);
                let chroma = pixel_chroma(px);
                if luma > 230.0 && chroma < 20 {
                    let mut near_dark_fg = false;
                    'nbr: for dy in -2..=2 {
                        let ny = y + dy;
                        if ny < 0 || ny >= h {
                            continue;
                        }
                        for dx in -2..=2 {
                            if dx == 0 && dy == 0 {
                                continue;
                            }
                            let nx = x + dx;
                            if nx < 0 || nx >= w {
                                continue;
                            }
                            let np = img.pixel(nx as u32, ny as u32);
                            if np[3] >= 180 && pixel_luma(np) < 170.0 {
                                near_dark_fg = true;
                                break 'nbr;
                            }
                        }
                    }
                    if near_dark_fg {
                        halo_count += 1;
                    }
                }
            }
        }
    }

    if fringe_count == 0 {
        (0.0, 0)
    } else {
        (halo_count as f64 / fringe_count as f64, fringe_count)
    }
}

fn compute_pixel_std(img: &RgbaImageBuf) -> f64 {
    let n = (img.width as usize).saturating_mul(img.height as usize);
    if n == 0 {
        return 0.0;
    }
    let mut sum = [0.0f64; 3];
    let mut sum_sq = [0.0f64; 3];
    for px in img.data.as_chunks::<4>().0.iter().take(n) {
        for c in 0..3 {
            let v = px[c] as f64;
            sum[c] += v;
            sum_sq[c] += v * v;
        }
    }
    let nf = n as f64;
    let mut var_total = 0.0;
    for c in 0..3 {
        let mean = sum[c] / nf;
        let var = (sum_sq[c] / nf - mean * mean).max(0.0);
        var_total += var;
    }
    (var_total / 3.0).sqrt()
}

fn compute_seam_metrics(img: &RgbaImageBuf) -> (f64, f64, f64, f64) {
    let w = img.width;
    let h = img.height;
    if w < 2 || h < 2 {
        return (0.0, 0.0, 0.0, 0.0);
    }

    let mut h_sq = 0.0f64;
    for y in 0..h {
        let a = img.pixel(0, y);
        let b = img.pixel(w - 1, y);
        for c in 0..3 {
            let d = a[c] as f64 - b[c] as f64;
            h_sq += d * d;
        }
    }
    let horizontal_seam_rms = (h_sq / (3.0 * h as f64)).sqrt() / 255.0;

    let mut v_sq = 0.0f64;
    for x in 0..w {
        let a = img.pixel(x, 0);
        let b = img.pixel(x, h - 1);
        for c in 0..3 {
            let d = a[c] as f64 - b[c] as f64;
            v_sq += d * d;
        }
    }
    let vertical_seam_rms = (v_sq / (3.0 * w as f64)).sqrt() / 255.0;
    let edge_seam_rms = horizontal_seam_rms.max(vertical_seam_rms);

    let mut adj_sq = 0.0f64;
    let mut adj_pairs = 0u64;
    for y in 0..h {
        for x in 0..(w - 1) {
            let a = img.pixel(x, y);
            let b = img.pixel(x + 1, y);
            for c in 0..3 {
                let d = a[c] as f64 - b[c] as f64;
                adj_sq += d * d;
            }
            adj_pairs += 1;
        }
    }
    for y in 0..(h - 1) {
        for x in 0..w {
            let a = img.pixel(x, y);
            let b = img.pixel(x, y + 1);
            for c in 0..3 {
                let d = a[c] as f64 - b[c] as f64;
                adj_sq += d * d;
            }
            adj_pairs += 1;
        }
    }
    let interior_adj_rms = if adj_pairs > 0 {
        (adj_sq / (3.0 * adj_pairs as f64)).sqrt() / 255.0
    } else {
        0.0
    };
    let seam_ratio = edge_seam_rms / interior_adj_rms.max(0.015);
    (
        horizontal_seam_rms,
        vertical_seam_rms,
        edge_seam_rms,
        seam_ratio,
    )
}

/// Audit a single image file (PNG, JPG, TGA, BMP, TIFF, WebP, DDS, IWI) for alpha defects,
/// fake checkerboard backgrounds, white alpha halos, solid/blank frames, tiling seams, and
/// dimension/aspect constraints.
pub fn audit_image_file(path: &Path, opts: &ImageAuditOptions) -> AfResult<ImageFileAudit> {
    if !path.exists() {
        return Err(AfError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("image file not found: '{}'", path.display()),
        )));
    }

    let path_str = normalize_path_string(path);
    let (img, has_alpha_channel) = match load_image_with_alpha_flag(path) {
        Ok(pair) => pair,
        Err(err) => {
            let mut issues = Vec::new();
            push_issue(
                &mut issues,
                "IMAGE_DECODE_FAILED",
                ImageAuditSeverity::Error,
                format!("failed to decode image: {err}"),
            );
            return Ok(ImageFileAudit {
                path: path_str,
                width: 0,
                height: 0,
                is_pow2: false,
                has_alpha_channel: false,
                transparent_ratio: 0.0,
                white_halo_ratio: 0.0,
                fake_checkerboard_score: 0.0,
                pixel_std: 0.0,
                horizontal_seam_rms: 0.0,
                vertical_seam_rms: 0.0,
                edge_seam_rms: 0.0,
                seam_ratio: 0.0,
                passed: false,
                issues,
            });
        }
    };

    let (default_expect_alpha, default_check_seamless) = match opts.mode {
        ImageAuditMode::Auto => infer_mode_from_filename(path),
        ImageAuditMode::Icon => (true, false),
        ImageAuditMode::Tileable => (false, true),
        ImageAuditMode::Texture | ImageAuditMode::Font => (false, false),
    };
    let expect_alpha = opts.expect_alpha.unwrap_or(default_expect_alpha);
    let check_seamless = opts.check_seamless.unwrap_or(default_check_seamless);

    let w = img.width;
    let h = img.height;
    let is_pow2 = w.is_power_of_two() && h.is_power_of_two();
    let total_pixels = (w as usize).saturating_mul(h as usize).max(1);

    let transparent_pixels = img
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .take(total_pixels)
        .filter(|px| px[3] < 250)
        .count();
    let transparent_ratio = transparent_pixels as f64 / total_pixels as f64;

    let ring = ((w.min(h) as f64 * 0.08).round() as u32)
        .max(4)
        .min((w.min(h) / 2).max(1));
    let mut border_luma_sum = 0.0f64;
    let mut border_count = 0usize;
    for y in 0..h {
        let is_y_border = y < ring || y >= h - ring;
        for x in 0..w {
            if is_y_border || x < ring || x >= w - ring {
                border_luma_sum += pixel_luma(img.pixel(x, y));
                border_count += 1;
            }
        }
    }
    let border_mean_luma = if border_count > 0 {
        border_luma_sum / border_count as f64
    } else {
        0.0
    };

    let fake_checkerboard_score = compute_fake_checkerboard_score(&img, ring);
    let (white_halo_ratio, fringe_count) = if transparent_ratio >= 0.01 {
        compute_white_halo_metrics(&img)
    } else {
        (0.0, 0)
    };
    let pixel_std = compute_pixel_std(&img);
    let (horizontal_seam_rms, vertical_seam_rms, edge_seam_rms, seam_ratio) =
        compute_seam_metrics(&img);

    let mut issues = Vec::new();

    if expect_alpha {
        if !has_alpha_channel {
            push_issue(
                &mut issues,
                "MISSING_ALPHA_CHANNEL",
                ImageAuditSeverity::Error,
                "source image lacks an alpha channel for an alpha-expected asset",
            );
        }
        let is_fake_checkerboard = fake_checkerboard_score >= 0.55;
        if is_fake_checkerboard {
            push_issue(
                &mut issues,
                "FAKE_CHECKERBOARD_BG",
                ImageAuditSeverity::Error,
                format!(
                    "detected baked gray checkerboard transparency pattern in border (score={fake_checkerboard_score:.2})"
                ),
            );
        } else if transparent_ratio < 0.01 {
            let white_note = if border_mean_luma > 235.0 {
                format!(" with near-white opaque border (mean luma={border_mean_luma:.1})")
            } else {
                String::new()
            };
            push_issue(
                &mut issues,
                "SOLID_BACKGROUND_NO_ALPHA",
                ImageAuditSeverity::Error,
                format!(
                    "image has almost no transparent pixels (transparent_ratio={transparent_ratio:.4}){white_note}"
                ),
            );
        }

        if transparent_ratio >= 0.01 && white_halo_ratio >= 0.25 && fringe_count >= 12 {
            push_issue(
                &mut issues,
                "WHITE_ALPHA_HALO",
                ImageAuditSeverity::Error,
                format!(
                    "detected bright white matte halo on semi-transparent fringe (ratio={white_halo_ratio:.2}, fringe_pixels={fringe_count})"
                ),
            );
        }
    }

    if pixel_std < opts.min_pixel_std {
        push_issue(
            &mut issues,
            "BLANK_OR_SOLID_IMAGE",
            ImageAuditSeverity::Error,
            format!(
                "image appears blank or solid color (pixel_std={pixel_std:.2} < {:.2})",
                opts.min_pixel_std
            ),
        );
    }

    if check_seamless && edge_seam_rms > opts.max_seam_rms && seam_ratio > 2.0 {
        push_issue(
            &mut issues,
            "VISIBLE_TILING_SEAM",
            ImageAuditSeverity::Error,
            format!(
                "visible tiling seam detected (edge_seam_rms={edge_seam_rms:.3} > {:.3}, seam_ratio={seam_ratio:.2})",
                opts.max_seam_rms
            ),
        );
    }

    if opts.require_pow2 && !is_pow2 {
        push_issue(
            &mut issues,
            "NOT_POWER_OF_TWO",
            ImageAuditSeverity::Error,
            format!("dimensions {w}x{h} are not powers of two"),
        );
    }
    if let Some(ew) = opts.expected_width {
        if w != ew {
            push_issue(
                &mut issues,
                "UNEXPECTED_WIDTH",
                ImageAuditSeverity::Error,
                format!("width {w} does not match expected width {ew}"),
            );
        }
    }
    if let Some(eh) = opts.expected_height {
        if h != eh {
            push_issue(
                &mut issues,
                "UNEXPECTED_HEIGHT",
                ImageAuditSeverity::Error,
                format!("height {h} does not match expected height {eh}"),
            );
        }
    }
    if let Some(ea) = opts.expected_aspect {
        if ea.is_finite() && ea > 0.0 {
            let actual = w as f64 / h.max(1) as f64;
            if ((actual - ea).abs() / ea) > 0.01 {
                push_issue(
                    &mut issues,
                    "UNEXPECTED_ASPECT_RATIO",
                    ImageAuditSeverity::Error,
                    format!("aspect ratio {actual:.4} differs from expected {ea:.4} by > 1%"),
                );
            }
        }
    }

    let passed = issues
        .iter()
        .all(|issue| issue.severity != ImageAuditSeverity::Error);

    Ok(ImageFileAudit {
        path: path_str,
        width: w,
        height: h,
        is_pow2,
        has_alpha_channel,
        transparent_ratio,
        white_halo_ratio,
        fake_checkerboard_score,
        pixel_std,
        horizontal_seam_rms,
        vertical_seam_rms,
        edge_seam_rms,
        seam_ratio,
        passed,
        issues,
    })
}

#[inline]
fn read_u16_be(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

#[inline]
fn read_u32_be(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// Pure-Rust SFNT structural validator for `.ttf` and `.otf` font files.
/// Never panics on truncated or corrupted inputs; records structured audit issues instead.
pub fn audit_font_file(path: &Path) -> AfResult<FontFileAudit> {
    let bytes = std::fs::read(path)?;
    let path_str = normalize_path_string(path);
    let mut issues = Vec::new();

    if bytes.len() < 12 {
        push_issue(
            &mut issues,
            "TRUNCATED_SFNT_HEADER",
            ImageAuditSeverity::Error,
            format!(
                "font file too short for SFNT offset table: {} bytes (need >= 12)",
                bytes.len()
            ),
        );
        return Ok(FontFileAudit {
            path: path_str,
            sfnt_flavor: "unknown".to_string(),
            num_tables: 0,
            num_glyphs: 0,
            units_per_em: 0,
            has_unicode_cmap: false,
            passed: false,
            issues,
        });
    }

    let sfnt_flavor = match &bytes[0..4] {
        [0x00, 0x01, 0x00, 0x00] => "truetype",
        b"OTTO" => "opentype_cff",
        b"true" => "apple_truetype",
        b"typ1" => "type1",
        _ => {
            push_issue(
                &mut issues,
                "INVALID_SFNT_FLAVOR",
                ImageAuditSeverity::Error,
                format!(
                    "unrecognized SFNT version tag: {:02X} {:02X} {:02X} {:02X}",
                    bytes[0], bytes[1], bytes[2], bytes[3]
                ),
            );
            "unknown"
        }
    }
    .to_string();

    let num_tables = read_u16_be(&bytes, 4);
    if num_tables == 0 {
        push_issue(
            &mut issues,
            "NO_SFNT_TABLES",
            ImageAuditSeverity::Error,
            "SFNT table directory declares 0 tables",
        );
    }

    let dir_end = 12usize.saturating_add(num_tables as usize * 16);
    if bytes.len() < dir_end {
        push_issue(
            &mut issues,
            "TRUNCATED_TABLE_DIRECTORY",
            ImageAuditSeverity::Error,
            format!(
                "SFNT table directory requires {dir_end} bytes for {num_tables} tables, file is {} bytes",
                bytes.len()
            ),
        );
    }

    let mut tables: HashMap<[u8; 4], (usize, usize)> = HashMap::new();
    let max_records = bytes.len().saturating_sub(12) / 16;
    let parse_count = (num_tables as usize).min(max_records);

    for i in 0..parse_count {
        let rec_off = 12 + i * 16;
        let tag = [
            bytes[rec_off],
            bytes[rec_off + 1],
            bytes[rec_off + 2],
            bytes[rec_off + 3],
        ];
        let offset = read_u32_be(&bytes, rec_off + 8) as u64;
        let length = read_u32_be(&bytes, rec_off + 12) as u64;
        let end = offset.checked_add(length);
        if end.is_none_or(|e| e > bytes.len() as u64) {
            push_issue(
                &mut issues,
                "TABLE_OUT_OF_BOUNDS",
                ImageAuditSeverity::Error,
                format!(
                    "table '{}' range [{}..+{}] exceeds file length {}",
                    String::from_utf8_lossy(&tag),
                    offset,
                    length,
                    bytes.len()
                ),
            );
        } else {
            tables.insert(tag, (offset as usize, length as usize));
        }
    }

    for req in [b"head", b"hhea", b"maxp", b"cmap"] {
        if !tables.contains_key(req) {
            push_issue(
                &mut issues,
                "MISSING_REQUIRED_TABLE",
                ImageAuditSeverity::Error,
                format!("missing required SFNT table '{}'", String::from_utf8_lossy(req)),
            );
        }
    }

    match sfnt_flavor.as_str() {
        "truetype" | "apple_truetype" => {
            for req in [b"glyf", b"loca"] {
                if !tables.contains_key(req) {
                    push_issue(
                        &mut issues,
                        "MISSING_REQUIRED_TABLE",
                        ImageAuditSeverity::Error,
                        format!(
                            "TrueType font missing required outline table '{}'",
                            String::from_utf8_lossy(req)
                        ),
                    );
                }
            }
        }
        "opentype_cff" if !tables.contains_key(b"CFF ") && !tables.contains_key(b"CFF2") => {
            push_issue(
                &mut issues,
                "MISSING_REQUIRED_TABLE",
                ImageAuditSeverity::Error,
                "OpenType CFF font missing 'CFF ' or 'CFF2' table",
            );
        }
        _ => {}
    }

    let mut units_per_em = 0u16;
    if let Some(&(off, len)) = tables.get(b"head") {
        if len < 54 {
            push_issue(
                &mut issues,
                "INVALID_HEAD_TABLE",
                ImageAuditSeverity::Error,
                format!("'head' table too small: {len} bytes (expected >= 54)"),
            );
        } else {
            units_per_em = read_u16_be(&bytes, off + 18);
            if !(16..=16_384).contains(&units_per_em) {
                push_issue(
                    &mut issues,
                    "INVALID_UNITS_PER_EM",
                    ImageAuditSeverity::Error,
                    format!("head.unitsPerEm {units_per_em} outside valid range 16..=16384"),
                );
            }
        }
    }

    let mut num_glyphs = 0u16;
    if let Some(&(off, len)) = tables.get(b"maxp") {
        if len < 6 {
            push_issue(
                &mut issues,
                "INVALID_MAXP_TABLE",
                ImageAuditSeverity::Error,
                format!("'maxp' table too small: {len} bytes (expected >= 6)"),
            );
        } else {
            num_glyphs = read_u16_be(&bytes, off + 4);
            if num_glyphs == 0 {
                push_issue(
                    &mut issues,
                    "ZERO_GLYPHS",
                    ImageAuditSeverity::Error,
                    "maxp.numGlyphs is 0",
                );
            }
        }
    }

    let mut has_unicode_cmap = false;
    if let Some(&(off, len)) = tables.get(b"cmap") {
        if len < 4 {
            push_issue(
                &mut issues,
                "TRUNCATED_CMAP_TABLE",
                ImageAuditSeverity::Error,
                format!("'cmap' table too small: {len} bytes (expected >= 4)"),
            );
        } else {
            let num_subtables = read_u16_be(&bytes, off + 2) as usize;
            let needed = 4usize.saturating_add(num_subtables.saturating_mul(8));
            if needed > len {
                push_issue(
                    &mut issues,
                    "TRUNCATED_CMAP_TABLE",
                    ImageAuditSeverity::Error,
                    format!(
                        "'cmap' table needs {needed} bytes for {num_subtables} encoding records, table is {len} bytes"
                    ),
                );
            } else {
                for i in 0..num_subtables {
                    let rec = off + 4 + i * 8;
                    let platform_id = read_u16_be(&bytes, rec);
                    let encoding_id = read_u16_be(&bytes, rec + 2);
                    let subtable_off = read_u32_be(&bytes, rec + 4) as usize;
                    if subtable_off >= len {
                        push_issue(
                            &mut issues,
                            "CMAP_SUBTABLE_OUT_OF_BOUNDS",
                            ImageAuditSeverity::Error,
                            format!(
                                "cmap record {i} subtable offset {subtable_off} exceeds cmap length {len}"
                            ),
                        );
                        continue;
                    }
                    if platform_id == 0
                        || (platform_id == 3 && (encoding_id == 1 || encoding_id == 10))
                    {
                        has_unicode_cmap = true;
                    }
                }
                if !has_unicode_cmap {
                    push_issue(
                        &mut issues,
                        "MISSING_UNICODE_CMAP",
                        ImageAuditSeverity::Error,
                        "cmap table contains no Unicode encoding subtable (platform 0 or Windows 3/1 or 3/10)",
                    );
                }
            }
        }
    }

    let passed = issues
        .iter()
        .all(|issue| issue.severity != ImageAuditSeverity::Error);

    Ok(FontFileAudit {
        path: path_str,
        sfnt_flavor,
        num_tables,
        num_glyphs,
        units_per_em,
        has_unicode_cmap,
        passed,
        issues,
    })
}

fn is_supported_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "tga" | "bmp" | "tif" | "tiff" | "webp" | "dds" | "iwi"
    )
}

fn is_supported_font_ext(ext: &str) -> bool {
    matches!(ext, "ttf" | "otf")
}

fn collect_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> AfResult<()> {
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        entries.push(entry?.path());
    }
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_files_recursive(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// Audit a single image/font file or recursively audit all supported images and fonts in a directory.
pub fn audit_images_path(input: &Path, opts: &ImageAuditOptions) -> AfResult<ImageAuditReport> {
    if !input.exists() {
        return Err(AfError::invalid_input(format!(
            "audit input path does not exist: '{}'",
            input.display()
        )));
    }

    let mut images = Vec::new();
    let mut fonts = Vec::new();

    if input.is_file() {
        let ext = input
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if opts.mode == ImageAuditMode::Font || is_supported_font_ext(&ext) {
            fonts.push(audit_font_file(input)?);
        } else if is_supported_image_ext(&ext) {
            images.push(audit_image_file(input, opts)?);
        } else {
            return Err(AfError::invalid_input(format!(
                "unsupported file extension for audit: '{}'",
                input.display()
            )));
        }
    } else {
        let mut all_files = Vec::new();
        collect_files_recursive(input, &mut all_files)?;
        all_files.sort();
        for file in all_files {
            let ext = file
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if is_supported_font_ext(&ext) {
                fonts.push(audit_font_file(&file)?);
            } else if opts.mode != ImageAuditMode::Font && is_supported_image_ext(&ext) {
                images.push(audit_image_file(&file, opts)?);
            }
        }
    }

    let total_files = images.len() + fonts.len();
    let passed_count = images.iter().filter(|a| a.passed).count()
        + fonts.iter().filter(|a| a.passed).count();
    let failed_count = total_files - passed_count;
    let warning_count = images
        .iter()
        .flat_map(|a| a.issues.iter())
        .chain(fonts.iter().flat_map(|f| f.issues.iter()))
        .filter(|issue| issue.severity == ImageAuditSeverity::Warning)
        .count();

    Ok(ImageAuditReport {
        passed: failed_count == 0,
        total_files,
        passed_count,
        failed_count,
        warning_count,
        images,
        fonts,
    })
}
