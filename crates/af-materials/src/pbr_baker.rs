use std::io::Cursor;
use std::path::Path;

use af_core::{AfError, AfPbrInputs, AfResult, TargetGame};
use image::{DynamicImage, GenericImageView, ImageFormat, RgbaImage};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// Maximum supported image dimension in pixels to guard against malformed inputs.
pub const MAX_IMAGE_DIM: u32 = 16_384;

/// Owned 8-bit RGBA image buffer in row-major top-left order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RgbaImageBuf {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbaImageBuf {
    /// Construct a validated RGBA image buffer without panicking on overflow or size mismatch.
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> AfResult<Self> {
        validate_dimensions(width, height)?;
        let expected = checked_rgba_len(width, height)?;
        if data.len() != expected {
            return Err(AfError::validation(format!(
                "RGBA buffer length mismatch: got {} bytes, expected {} for {}x{}",
                data.len(),
                expected,
                width,
                height
            )));
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// Create a solid-color RGBA image buffer.
    pub fn filled(width: u32, height: u32, rgba: [u8; 4]) -> AfResult<Self> {
        validate_dimensions(width, height)?;
        let pixel_count = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| AfError::validation("image dimensions overflow"))?;
        let mut data = Vec::with_capacity(
            pixel_count
                .checked_mul(4)
                .ok_or_else(|| AfError::validation("image buffer size overflow"))?,
        );
        for _ in 0..pixel_count {
            data.extend_from_slice(&rgba);
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// Load an image from disk (PNG, TGA, JPEG, BMP, TIFF) and convert to RGBA8.
    pub fn from_file(path: impl AsRef<Path>) -> AfResult<Self> {
        let path_ref = path.as_ref();
        let bytes = std::fs::read(path_ref)?;
        Self::from_bytes(&bytes).map_err(|err| {
            AfError::parse(format!(
                "failed to decode image '{}': {err}",
                path_ref.display()
            ))
        })
    }

    /// Decode an image from in-memory bytes (PNG, TGA, JPEG, BMP, TIFF).
    pub fn from_bytes(bytes: &[u8]) -> AfResult<Self> {
        if bytes.is_empty() {
            return Err(AfError::parse("empty image byte buffer"));
        }
        let dyn_img = image::load_from_memory(bytes)
            .map_err(|err| AfError::parse(format!("image decode failed: {err}")))?;
        let (w, h) = dyn_img.dimensions();
        validate_dimensions(w, h)?;
        let rgba = dyn_img.to_rgba8();
        Self::new(w, h, rgba.into_raw())
    }

    /// Encode this buffer as PNG bytes in memory.
    pub fn encode_png(&self) -> AfResult<Vec<u8>> {
        validate_dimensions(self.width, self.height)?;
        let expected = checked_rgba_len(self.width, self.height)?;
        if self.data.len() != expected {
            return Err(AfError::validation("corrupt internal RGBA buffer length"));
        }
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(Cursor::new(&mut out), self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|err| AfError::format(format!("PNG header encode failed: {err}")))?;
            writer
                .write_image_data(&self.data)
                .map_err(|err| AfError::format(format!("PNG payload encode failed: {err}")))?;
        }
        Ok(out)
    }

    /// Save this buffer as a PNG file, creating parent directories if necessary.
    pub fn save_png(&self, path: impl AsRef<Path>) -> AfResult<()> {
        let path_ref = path.as_ref();
        if let Some(parent) = path_ref.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let bytes = self.encode_png()?;
        std::fs::write(path_ref, bytes)?;
        Ok(())
    }

    /// Save this buffer using the file extension format (PNG, TGA, JPG, BMP).
    pub fn save(&self, path: impl AsRef<Path>) -> AfResult<()> {
        let path_ref = path.as_ref();
        if let Some(parent) = path_ref.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        validate_dimensions(self.width, self.height)?;
        let rgba_img = RgbaImage::from_raw(self.width, self.height, self.data.clone())
            .ok_or_else(|| AfError::validation("invalid RGBA buffer length"))?;

        let ext = path_ref
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("png")
            .to_ascii_lowercase();

        match ext.as_str() {
            "jpg" | "jpeg" => {
                let rgb = DynamicImage::ImageRgba8(rgba_img).to_rgb8();
                rgb.save_with_format(path_ref, ImageFormat::Jpeg)
                    .map_err(|err| AfError::format(format!("JPEG save failed: {err}")))?;
            }
            "tga" => {
                rgba_img
                    .save_with_format(path_ref, ImageFormat::Tga)
                    .map_err(|err| AfError::format(format!("TGA save failed: {err}")))?;
            }
            "bmp" => {
                rgba_img
                    .save_with_format(path_ref, ImageFormat::Bmp)
                    .map_err(|err| AfError::format(format!("BMP save failed: {err}")))?;
            }
            _ => {
                self.save_png(path_ref)?;
            }
        }
        Ok(())
    }

    /// Read pixel at `(x, y)` with coordinate clamping (never panics).
    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if self.width == 0 || self.height == 0 || self.data.len() < 4 {
            return [0, 0, 0, 255];
        }
        let cx = x.min(self.width - 1) as usize;
        let cy = y.min(self.height - 1) as usize;
        let idx = (cy * self.width as usize + cx) * 4;
        if idx + 3 >= self.data.len() {
            return [0, 0, 0, 255];
        }
        [
            self.data[idx],
            self.data[idx + 1],
            self.data[idx + 2],
            self.data[idx + 3],
        ]
    }

    /// Set pixel at `(x, y)` if inside bounds.
    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        if x >= self.width || y >= self.height {
            return;
        }
        let idx = (y as usize * self.width as usize + x as usize) * 4;
        if idx + 3 < self.data.len() {
            self.data[idx] = rgba[0];
            self.data[idx + 1] = rgba[1];
            self.data[idx + 2] = rgba[2];
            self.data[idx + 3] = rgba[3];
        }
    }

    /// Resize with Rayon-parallel area-box downsampling (when shrinking >= 2x)
    /// or bilinear interpolation (otherwise).
    pub fn resize_bilinear(&self, target_w: u32, target_h: u32) -> AfResult<Self> {
        validate_dimensions(self.width, self.height)?;
        validate_dimensions(target_w, target_h)?;
        if self.width == target_w && self.height == target_h {
            return Ok(self.clone());
        }

        let use_box = target_w * 2 <= self.width || target_h * 2 <= self.height;
        let out_len = checked_rgba_len(target_w, target_h)?;
        let mut out = vec![0u8; out_len];
        let row_bytes = target_w as usize * 4;

        let src_w = self.width;
        let src_h = self.height;
        let src_data = &self.data;

        out.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(|(dy, row)| {
                if use_box {
                    let y0_f = (dy as f32) * (src_h as f32) / (target_h as f32);
                    let y1_f = ((dy + 1) as f32) * (src_h as f32) / (target_h as f32);
                    let sy0 = (y0_f.floor() as u32).min(src_h - 1);
                    let sy1 = (y1_f.ceil() as u32).clamp(sy0 + 1, src_h);

                    for dx in 0..target_w as usize {
                        let x0_f = (dx as f32) * (src_w as f32) / (target_w as f32);
                        let x1_f = ((dx + 1) as f32) * (src_w as f32) / (target_w as f32);
                        let sx0 = (x0_f.floor() as u32).min(src_w - 1);
                        let sx1 = (x1_f.ceil() as u32).clamp(sx0 + 1, src_w);

                        let mut acc = [0.0f32; 4];
                        let mut weight_sum = 0.0f32;

                        for sy in sy0..sy1 {
                            let wy = ((sy as f32 + 1.0).min(y1_f) - (sy as f32).max(y0_f))
                                .clamp(0.0, 1.0);
                            if wy <= 0.0 {
                                continue;
                            }
                            let row_off = sy as usize * src_w as usize * 4;
                            for sx in sx0..sx1 {
                                let wx = ((sx as f32 + 1.0).min(x1_f) - (sx as f32).max(x0_f))
                                    .clamp(0.0, 1.0);
                                let w = wx * wy;
                                if w <= 0.0 {
                                    continue;
                                }
                                let idx = row_off + sx as usize * 4;
                                acc[0] += src_data[idx] as f32 * w;
                                acc[1] += src_data[idx + 1] as f32 * w;
                                acc[2] += src_data[idx + 2] as f32 * w;
                                acc[3] += src_data[idx + 3] as f32 * w;
                                weight_sum += w;
                            }
                        }

                        let inv = if weight_sum > 1e-8 {
                            1.0 / weight_sum
                        } else {
                            0.0
                        };
                        let dst = dx * 4;
                        row[dst] = (acc[0] * inv).round().clamp(0.0, 255.0) as u8;
                        row[dst + 1] = (acc[1] * inv).round().clamp(0.0, 255.0) as u8;
                        row[dst + 2] = (acc[2] * inv).round().clamp(0.0, 255.0) as u8;
                        row[dst + 3] = (acc[3] * inv).round().clamp(0.0, 255.0) as u8;
                    }
                } else {
                    let fy = ((dy as f32 + 0.5) * (src_h as f32) / (target_h as f32) - 0.5)
                        .clamp(0.0, (src_h - 1) as f32);
                    let y0 = fy.floor() as u32;
                    let y1 = (y0 + 1).min(src_h - 1);
                    let ty = fy - y0 as f32;

                    for dx in 0..target_w as usize {
                        let fx = ((dx as f32 + 0.5) * (src_w as f32) / (target_w as f32) - 0.5)
                            .clamp(0.0, (src_w - 1) as f32);
                        let x0 = fx.floor() as u32;
                        let x1 = (x0 + 1).min(src_w - 1);
                        let tx = fx - x0 as f32;

                        let p00 = sample_unchecked(src_data, src_w, x0, y0);
                        let p10 = sample_unchecked(src_data, src_w, x1, y0);
                        let p01 = sample_unchecked(src_data, src_w, x0, y1);
                        let p11 = sample_unchecked(src_data, src_w, x1, y1);

                        let dst = dx * 4;
                        for c in 0..4 {
                            let top = p00[c] as f32 * (1.0 - tx) + p10[c] as f32 * tx;
                            let bot = p01[c] as f32 * (1.0 - tx) + p11[c] as f32 * tx;
                            let val = top * (1.0 - ty) + bot * ty;
                            row[dst + c] = val.round().clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            });

        Ok(Self {
            width: target_w,
            height: target_h,
            data: out,
        })
    }

    /// Resize a tangent-space normal map and re-normalize every texel to unit length.
    pub fn resize_normal_map(&self, target_w: u32, target_h: u32) -> AfResult<Self> {
        let mut resized = self.resize_bilinear(target_w, target_h)?;
        resized.renormalize_tangent_normals();
        Ok(resized)
    }

    /// Re-normalize tangent-space XYZ vectors stored in RGB channels to unit length.
    pub fn renormalize_tangent_normals(&mut self) {
        self.data.par_chunks_exact_mut(4).for_each(|px| {
            let nx = px[0] as f32 / 255.0 * 2.0 - 1.0;
            let ny = px[1] as f32 / 255.0 * 2.0 - 1.0;
            let nz = px[2] as f32 / 255.0 * 2.0 - 1.0;
            let len = (nx * nx + ny * ny + nz * nz).sqrt();
            let (ux, uy, uz) = if len > 1e-6 && len.is_finite() {
                (nx / len, ny / len, nz / len)
            } else {
                (0.0, 0.0, 1.0)
            };
            px[0] = ((ux * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            px[1] = ((uy * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
            px[2] = ((uz * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
        });
    }

    /// Resize to power-of-two dimensions clamped to `max_size`.
    pub fn resize_to_pow2(&self, max_size: u32, is_normal: bool) -> AfResult<Self> {
        let clamped_max = max_size.clamp(1, MAX_IMAGE_DIM);
        let tw = nearest_pow2_clamped(self.width, clamped_max);
        let th = nearest_pow2_clamped(self.height, clamped_max);
        if is_normal {
            self.resize_normal_map(tw, th)
        } else {
            self.resize_bilinear(tw, th)
        }
    }
}

#[inline]
fn sample_unchecked(data: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let idx = (y as usize * width as usize + x as usize) * 4;
    [data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]
}

pub(crate) fn validate_dimensions(width: u32, height: u32) -> AfResult<()> {
    if width == 0 || height == 0 {
        return Err(AfError::validation(format!(
            "image dimensions must be non-zero, got {width}x{height}"
        )));
    }
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(AfError::validation(format!(
            "image dimensions {width}x{height} exceed maximum {MAX_IMAGE_DIM}x{MAX_IMAGE_DIM}"
        )));
    }
    Ok(())
}

pub(crate) fn checked_rgba_len(width: u32, height: u32) -> AfResult<usize> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| AfError::validation("image buffer byte length overflow"))
}

pub fn nearest_pow2_clamped(dim: u32, max_size: u32) -> u32 {
    let clamped = dim.clamp(1, max_size.max(1));
    if clamped.is_power_of_two() {
        return clamped;
    }
    let upper = clamped.checked_next_power_of_two().unwrap_or(max_size);
    let lower = (upper >> 1).max(1);
    let chosen = if clamped - lower < upper - clamped {
        lower
    } else {
        upper
    };
    let max_pow2 = if max_size.is_power_of_two() {
        max_size
    } else {
        1u32 << (31 - max_size.max(1).leading_zeros())
    };
    chosen.min(max_pow2.max(1))
}

/// Loaded Metallic-Roughness PBR source texture maps.
#[derive(Debug, Clone, Default)]
pub struct LoadedPbrMaps {
    pub albedo: Option<RgbaImageBuf>,
    pub normal: Option<RgbaImageBuf>,
    pub roughness: Option<RgbaImageBuf>,
    pub metallic: Option<RgbaImageBuf>,
    pub ao: Option<RgbaImageBuf>,
    pub emissive: Option<RgbaImageBuf>,
    pub opacity: Option<RgbaImageBuf>,
}

impl LoadedPbrMaps {
    /// Load all present PBR input paths from an `AfPbrInputs` descriptor.
    pub fn load_from_inputs(inputs: &AfPbrInputs, base_dir: Option<&Path>) -> AfResult<Self> {
        let load_opt = |opt: &Option<String>| -> AfResult<Option<RgbaImageBuf>> {
            match opt {
                Some(rel) if !rel.trim().is_empty() => {
                    let p = Path::new(rel);
                    let full = if p.is_absolute() {
                        p.to_path_buf()
                    } else if let Some(base) = base_dir {
                        base.join(p)
                    } else {
                        p.to_path_buf()
                    };
                    Ok(Some(RgbaImageBuf::from_file(full)?))
                }
                _ => Ok(None),
            }
        };

        Ok(Self {
            albedo: load_opt(&inputs.albedo)?,
            normal: load_opt(&inputs.normal)?,
            roughness: load_opt(&inputs.roughness)?,
            metallic: load_opt(&inputs.metallic)?,
            ao: load_opt(&inputs.ao)?,
            emissive: load_opt(&inputs.emissive)?,
            opacity: load_opt(&inputs.opacity)?,
        })
    }
}

/// Configuration for Metallic-Roughness PBR to T4/T5 legacy specular-gloss baking.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PbrBakeConfig {
    pub ao_strength: f32,
    pub metallic_diffuse_darken: f32,
    pub dielectric_f0: f32,
    pub gloss_curve_gamma: f32,
    pub normal_is_opengl: bool,
    pub pack_dxt5nm: bool,
    pub pack_bc5: bool,
    pub target_game: TargetGame,
    pub max_size: u32,
}

impl Default for PbrBakeConfig {
    fn default() -> Self {
        Self {
            ao_strength: 0.65,
            metallic_diffuse_darken: 0.85,
            dielectric_f0: 0.04,
            gloss_curve_gamma: 1.5,
            normal_is_opengl: false,
            pack_dxt5nm: false,
            pack_bc5: false,
            target_game: TargetGame::T5,
            max_size: 2048,
        }
    }
}

/// Output T4/T5 baked material maps ready for compression and IWI serialization.
#[derive(Debug, Clone)]
pub struct BakedMaterialMaps {
    pub color: RgbaImageBuf,
    pub normal: RgbaImageBuf,
    pub specular_gloss: RgbaImageBuf,
    pub emissive: Option<RgbaImageBuf>,
    pub has_alpha: bool,
    pub normal_packed_dxt5nm: bool,
    pub normal_packed_bc5: bool,
}

#[inline]
fn srgb_u8_to_linear(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb_u8(lin: f32) -> u8 {
    let c = lin.clamp(0.0, 1.0);
    let s = if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Bake Metallic-Roughness PBR textures into legacy CoD T4/T5 Color, Normal, Specular+Gloss,
/// and optional Emissive maps using Rayon parallelism.
pub fn bake_pbr_to_legacy(
    inputs: &LoadedPbrMaps,
    cfg: &PbrBakeConfig,
) -> AfResult<BakedMaterialMaps> {
    let primary = inputs
        .albedo
        .as_ref()
        .or(inputs.normal.as_ref())
        .or(inputs.roughness.as_ref())
        .or(inputs.metallic.as_ref())
        .or(inputs.ao.as_ref())
        .or(inputs.emissive.as_ref())
        .or(inputs.opacity.as_ref())
        .ok_or_else(|| {
            AfError::invalid_input("at least one PBR texture map must be provided to bake")
        })?;

    validate_dimensions(primary.width, primary.height)?;

    let max_dim = cfg.max_size.clamp(1, MAX_IMAGE_DIM);
    let (target_w, target_h) = clamp_preserving_aspect(primary.width, primary.height, max_dim);

    let fit_map = |opt: &Option<RgbaImageBuf>, is_normal: bool| -> AfResult<Option<RgbaImageBuf>> {
        match opt {
            Some(img) => {
                if img.width == target_w && img.height == target_h {
                    Ok(Some(img.clone()))
                } else if is_normal {
                    Ok(Some(img.resize_normal_map(target_w, target_h)?))
                } else {
                    Ok(Some(img.resize_bilinear(target_w, target_h)?))
                }
            }
            None => Ok(None),
        }
    };

    let albedo_opt = fit_map(&inputs.albedo, false)?;
    let normal_opt = fit_map(&inputs.normal, false)?;
    let rough_opt = fit_map(&inputs.roughness, false)?;
    let metal_opt = fit_map(&inputs.metallic, false)?;
    let ao_opt = fit_map(&inputs.ao, false)?;
    let emissive_opt = fit_map(&inputs.emissive, false)?;
    let opacity_opt = fit_map(&inputs.opacity, false)?;

    let pixel_count = (target_w as usize)
        .checked_mul(target_h as usize)
        .ok_or_else(|| AfError::validation("baked image pixel count overflow"))?;
    let byte_len = pixel_count
        .checked_mul(4)
        .ok_or_else(|| AfError::validation("baked image byte length overflow"))?;

    let mut color_data = vec![0u8; byte_len];
    let mut normal_data = vec![0u8; byte_len];
    let mut spec_data = vec![0u8; byte_len];

    let ao_strength = cfg.ao_strength.clamp(0.0, 1.0);
    let metal_darken = cfg.metallic_diffuse_darken.clamp(0.0, 1.0);
    let dielectric_f0 = cfg.dielectric_f0.clamp(0.0, 1.0);
    let gloss_gamma = if cfg.gloss_curve_gamma.is_finite() && cfg.gloss_curve_gamma > 0.01 {
        cfg.gloss_curve_gamma
    } else {
        1.5
    };
    let normal_is_opengl = cfg.normal_is_opengl;
    let pack_dxt5nm = cfg.pack_dxt5nm;
    let pack_bc5 = cfg.pack_bc5 && !cfg.pack_dxt5nm;

    let albedo_slice = albedo_opt.as_ref().map(|b| b.data.as_slice());
    let normal_slice = normal_opt.as_ref().map(|b| b.data.as_slice());
    let rough_slice = rough_opt.as_ref().map(|b| b.data.as_slice());
    let metal_slice = metal_opt.as_ref().map(|b| b.data.as_slice());
    let ao_slice = ao_opt.as_ref().map(|b| b.data.as_slice());
    let opacity_slice = opacity_opt.as_ref().map(|b| b.data.as_slice());

    let row_bytes = target_w as usize * 4;
    let has_alpha_flags: Vec<bool> = color_data
        .par_chunks_exact_mut(row_bytes)
        .zip(normal_data.par_chunks_exact_mut(row_bytes))
        .zip(spec_data.par_chunks_exact_mut(row_bytes))
        .enumerate()
        .map(|(y, ((c_row, n_row), s_row))| {
            let row_off = y * row_bytes;
            let mut row_has_alpha = false;

            for x in 0..target_w as usize {
                let px_off = x * 4;
                let g_off = row_off + px_off;

                let (ar, ag, ab, aa) = match albedo_slice {
                    Some(s) => (s[g_off], s[g_off + 1], s[g_off + 2], s[g_off + 3]),
                    None => (204, 204, 204, 255),
                };

                let metallic = match metal_slice {
                    Some(s) => s[g_off] as f32 / 255.0,
                    None => 0.0,
                };

                let roughness = match rough_slice {
                    Some(s) => s[g_off] as f32 / 255.0,
                    None => 0.5,
                };

                let ao = match ao_slice {
                    Some(s) => s[g_off] as f32 / 255.0,
                    None => 1.0,
                };

                let alpha = match opacity_slice {
                    Some(s) => {
                        let op = s[g_off] as f32 / 255.0;
                        ((aa as f32) * op).round().clamp(0.0, 255.0) as u8
                    }
                    None => aa,
                };
                if alpha < 255 {
                    row_has_alpha = true;
                }

                // 1. Color map: linear albedo * AO * metallic diffuse attenuation.
                let lin_r = srgb_u8_to_linear(ar);
                let lin_g = srgb_u8_to_linear(ag);
                let lin_b = srgb_u8_to_linear(ab);

                let ao_factor = 1.0 - ao_strength + ao_strength * ao;
                let diffuse_scale = (1.0 - metallic * metal_darken) * ao_factor;

                c_row[px_off] = linear_to_srgb_u8(lin_r * diffuse_scale);
                c_row[px_off + 1] = linear_to_srgb_u8(lin_g * diffuse_scale);
                c_row[px_off + 2] = linear_to_srgb_u8(lin_b * diffuse_scale);
                c_row[px_off + 3] = alpha;

                // 2. Normal map: OpenGL -> DirectX green flip, 2-channel Z reconstruction,
                // unit normalization, and optional DXT5nm / BC5 packing.
                let (ux, uy, uz) = match normal_slice {
                    Some(s) => {
                        let nx = s[g_off] as f32 / 255.0 * 2.0 - 1.0;
                        let mut ny = s[g_off + 1] as f32 / 255.0 * 2.0 - 1.0;
                        if normal_is_opengl {
                            ny = -ny;
                        }
                        let raw_b = s[g_off + 2];
                        let nz = if raw_b <= 2 {
                            let xy2 = (nx * nx + ny * ny).min(1.0);
                            (1.0 - xy2).sqrt()
                        } else {
                            raw_b as f32 / 255.0 * 2.0 - 1.0
                        };
                        let len = (nx * nx + ny * ny + nz * nz).sqrt();
                        if len > 1e-6 && len.is_finite() {
                            (nx / len, ny / len, nz / len)
                        } else {
                            (0.0, 0.0, 1.0)
                        }
                    }
                    None => (0.0, 0.0, 1.0),
                };

                let rx = ((ux * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
                let gy = ((uy * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
                let bz = ((uz * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;

                if pack_dxt5nm {
                    // DXT5nm swizzle: R=0, G=ny, B=0, A=nx
                    n_row[px_off] = 0;
                    n_row[px_off + 1] = gy;
                    n_row[px_off + 2] = 0;
                    n_row[px_off + 3] = rx;
                } else if pack_bc5 {
                    // BC5 RG normal layout: R=nx, G=ny, B=unit-Z, A=255
                    n_row[px_off] = rx;
                    n_row[px_off + 1] = gy;
                    n_row[px_off + 2] = bz;
                    n_row[px_off + 3] = 255;
                } else {
                    n_row[px_off] = rx;
                    n_row[px_off + 1] = gy;
                    n_row[px_off + 2] = bz;
                    n_row[px_off + 3] = 255;
                }

                // 3. Specular + Gloss map:
                // RGB = lerp(F0, albedo_linear, metallic) encoded to sRGB.
                // Alpha = CoD cosine-power gloss from roughness, clamped [1, 255].
                let spec_r = dielectric_f0 + (lin_r - dielectric_f0) * metallic;
                let spec_g = dielectric_f0 + (lin_g - dielectric_f0) * metallic;
                let spec_b = dielectric_f0 + (lin_b - dielectric_f0) * metallic;
                let spec_ao = 1.0 - (ao_strength * 0.35) + (ao_strength * 0.35) * ao;

                let smoothness = (1.0 - roughness).clamp(0.0, 1.0);
                let gloss = (smoothness.powf(gloss_gamma) * 255.0)
                    .round()
                    .clamp(1.0, 255.0) as u8;

                s_row[px_off] = linear_to_srgb_u8(spec_r * spec_ao);
                s_row[px_off + 1] = linear_to_srgb_u8(spec_g * spec_ao);
                s_row[px_off + 2] = linear_to_srgb_u8(spec_b * spec_ao);
                s_row[px_off + 3] = gloss;
            }

            row_has_alpha
        })
        .collect();

    let has_alpha = has_alpha_flags.into_iter().any(|f| f);

    Ok(BakedMaterialMaps {
        color: RgbaImageBuf {
            width: target_w,
            height: target_h,
            data: color_data,
        },
        normal: RgbaImageBuf {
            width: target_w,
            height: target_h,
            data: normal_data,
        },
        specular_gloss: RgbaImageBuf {
            width: target_w,
            height: target_h,
            data: spec_data,
        },
        emissive: emissive_opt,
        has_alpha,
        normal_packed_dxt5nm: pack_dxt5nm,
        normal_packed_bc5: pack_bc5,
    })
}

fn clamp_preserving_aspect(w: u32, h: u32, max_size: u32) -> (u32, u32) {
    if w <= max_size && h <= max_size {
        return (w, h);
    }
    let scale = (max_size as f64 / w.max(h) as f64).min(1.0);
    let nw = ((w as f64 * scale).round() as u32).clamp(1, max_size);
    let nh = ((h as f64 * scale).round() as u32).clamp(1, max_size);
    (nw, nh)
}
