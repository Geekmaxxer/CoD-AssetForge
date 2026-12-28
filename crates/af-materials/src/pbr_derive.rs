use std::path::Path;

use af_core::{AfError, AfPixelFormat, AfResult};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::dxt::{
    decode_bc5, decode_bgra8, decode_dxt1, decode_dxt3, decode_dxt5, encode_format,
    generate_mipchain,
};
use crate::pbr_baker::{checked_rgba_len, validate_dimensions, RgbaImageBuf};

/// Gradient operator kernel for deriving tangent-space normal maps from a diffuse heightfield.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NormalDeriveKernel {
    Scharr,
    Sobel,
}

/// Configuration for deriving normal, specular, and roughness maps from a diffuse texture.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PbrDeriveOptions {
    pub normal_strength: f32,
    pub opengl_y: bool,
    pub tileable: bool,
    pub base_roughness: f32,
    pub kernel: NormalDeriveKernel,
}

impl Default for PbrDeriveOptions {
    fn default() -> Self {
        Self {
            normal_strength: 2.0,
            opengl_y: false,
            tileable: true,
            base_roughness: 0.55,
            kernel: NormalDeriveKernel::Scharr,
        }
    }
}

#[inline]
fn sample_index(coord: i32, limit: u32, tileable: bool) -> usize {
    let lim = limit as i32;
    if tileable {
        coord.rem_euclid(lim) as usize
    } else {
        coord.clamp(0, lim - 1) as usize
    }
}

fn compute_luminance_field(diffuse: &RgbaImageBuf) -> Vec<f32> {
    let pixel_count = (diffuse.width as usize).saturating_mul(diffuse.height as usize);
    let mut luma = vec![0.0f32; pixel_count];
    for (idx, px) in diffuse
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .take(pixel_count)
        .enumerate()
    {
        let r = px[0] as f32 / 255.0;
        let g = px[1] as f32 / 255.0;
        let b = px[2] as f32 / 255.0;
        luma[idx] = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    }
    luma
}

/// Derive a normalized tangent-space RGB normal map from a diffuse texture using a 3x3
/// Scharr (weights 3, 10, 3) or Sobel (weights 1, 2, 1) gradient filter over luminance.
/// Outputs DirectX `-Y` when `!opts.opengl_y` and OpenGL `+Y` when `opts.opengl_y`, with alpha 255.
pub fn derive_normal_from_diffuse(diffuse: &RgbaImageBuf, opts: &PbrDeriveOptions) -> RgbaImageBuf {
    let w = diffuse.width;
    let h = diffuse.height;
    if w == 0 || h == 0 || diffuse.data.len() < (w as usize) * (h as usize) * 4 {
        return RgbaImageBuf {
            width: w,
            height: h,
            data: diffuse.data.clone(),
        };
    }

    let luma = compute_luminance_field(diffuse);
    let strength = if opts.normal_strength.is_finite() {
        opts.normal_strength.max(0.0)
    } else {
        2.0
    };
    let (w_corner, w_side, norm_div) = match opts.kernel {
        NormalDeriveKernel::Scharr => (3.0f32, 10.0f32, 32.0f32),
        NormalDeriveKernel::Sobel => (1.0f32, 2.0f32, 8.0f32),
    };
    let tileable = opts.tileable;
    let opengl_y = opts.opengl_y;
    let w_usize = w as usize;
    let row_bytes = w_usize * 4;
    let mut out = vec![0u8; row_bytes * h as usize];

    let process_row = |(y, row): (usize, &mut [u8])| {
        let yi = y as i32;
        let y_prev = sample_index(yi - 1, h, tileable) * w_usize;
        let y_curr = y * w_usize;
        let y_next = sample_index(yi + 1, h, tileable) * w_usize;

        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let xi = x as i32;
            let x_prev = sample_index(xi - 1, w, tileable);
            let x_curr = x;
            let x_next = sample_index(xi + 1, w, tileable);

            let tl = luma[y_prev + x_prev];
            let t = luma[y_prev + x_curr];
            let tr = luma[y_prev + x_next];
            let l = luma[y_curr + x_prev];
            let r = luma[y_curr + x_next];
            let bl = luma[y_next + x_prev];
            let b = luma[y_next + x_curr];
            let br = luma[y_next + x_next];

            let gx = (w_corner * tr + w_side * r + w_corner * br
                - w_corner * tl
                - w_side * l
                - w_corner * bl)
                / norm_div;
            let gy = (w_corner * bl + w_side * b + w_corner * br
                - w_corner * tl
                - w_side * t
                - w_corner * tr)
                / norm_div;

            let nx = -gx * strength;
            let ny = if opengl_y {
                gy * strength
            } else {
                -gy * strength
            };
            let nz = 1.0f32;
            let inv_len = (nx * nx + ny * ny + nz * nz).sqrt().recip();

            px[0] = ((nx * inv_len * 0.5 + 0.5) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            px[1] = ((ny * inv_len * 0.5 + 0.5) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            px[2] = ((nz * inv_len * 0.5 + 0.5) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            px[3] = 255;
        }
    };

    if h >= 64 {
        out.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(process_row);
    } else {
        out.chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(process_row);
    }

    RgbaImageBuf {
        width: w,
        height: h,
        data: out,
    }
}

/// Derive physically plausible dielectric specular RGB and grayscale roughness RGBA maps
/// from diffuse luminance, saturation, and local contrast/cavity.
pub fn derive_specular_and_roughness_from_diffuse(
    diffuse: &RgbaImageBuf,
    opts: &PbrDeriveOptions,
) -> (RgbaImageBuf, RgbaImageBuf) {
    let w = diffuse.width;
    let h = diffuse.height;
    if w == 0 || h == 0 || diffuse.data.len() < (w as usize) * (h as usize) * 4 {
        let empty = RgbaImageBuf {
            width: w,
            height: h,
            data: diffuse.data.clone(),
        };
        return (empty.clone(), empty);
    }

    let luma = compute_luminance_field(diffuse);
    let base_roughness = if opts.base_roughness.is_finite() {
        opts.base_roughness.clamp(0.04, 0.98)
    } else {
        0.55
    };
    let tileable = opts.tileable;
    let w_usize = w as usize;
    let row_bytes = w_usize * 4;
    let src_data = &diffuse.data;

    let mut spec_data = vec![0u8; row_bytes * h as usize];
    let mut rough_data = vec![0u8; row_bytes * h as usize];

    let process_row = |y: usize, spec_row: &mut [u8], rough_row: &mut [u8]| {
        let yi = y as i32;
        let y_prev = sample_index(yi - 1, h, tileable) * w_usize;
        let y_curr = y * w_usize;
        let y_next = sample_index(yi + 1, h, tileable) * w_usize;
        let src_row = &src_data[y * row_bytes..(y + 1) * row_bytes];

        for x in 0..w_usize {
            let xi = x as i32;
            let x_prev = sample_index(xi - 1, w, tileable);
            let x_curr = x;
            let x_next = sample_index(xi + 1, w, tileable);

            let samples = [
                luma[y_prev + x_prev],
                luma[y_prev + x_curr],
                luma[y_prev + x_next],
                luma[y_curr + x_prev],
                luma[y_curr + x_curr],
                luma[y_curr + x_next],
                luma[y_next + x_prev],
                luma[y_next + x_curr],
                luma[y_next + x_next],
            ];
            let center_luma = samples[4];
            let mean = samples.iter().sum::<f32>() / 9.0;
            let var = samples
                .iter()
                .map(|&v| {
                    let d = v - mean;
                    d * d
                })
                .sum::<f32>()
                / 9.0;
            let local_contrast = var.sqrt();
            let cavity = center_luma - mean;

            let off = x * 4;
            let r = src_row[off] as f32 / 255.0;
            let g = src_row[off + 1] as f32 / 255.0;
            let b = src_row[off + 2] as f32 / 255.0;
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let sat = if max_c > 1e-5 {
                (max_c - min_c) / max_c
            } else {
                0.0
            };

            let roughness = (base_roughness - cavity * 0.45
                + local_contrast * 0.35
                + (0.5 - center_luma) * 0.12
                + sat * 0.05)
                .clamp(0.04, 0.98);
            let rough_u8 = (roughness * 255.0).round().clamp(0.0, 255.0) as u8;
            rough_row[off] = rough_u8;
            rough_row[off + 1] = rough_u8;
            rough_row[off + 2] = rough_u8;
            rough_row[off + 3] = 255;

            let cavity_occl = (1.0 + cavity * 1.5).clamp(0.45, 1.25);
            let spec_scalar =
                (0.22 * cavity_occl + (1.0 - roughness) * 0.14 - local_contrast * 0.08)
                    .clamp(0.06, 0.55);
            spec_row[off] = (spec_scalar * (0.85 + 0.15 * r) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            spec_row[off + 1] = (spec_scalar * (0.85 + 0.15 * g) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            spec_row[off + 2] = (spec_scalar * (0.85 + 0.15 * b) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8;
            spec_row[off + 3] = 255;
        }
    };

    if h >= 64 {
        spec_data
            .par_chunks_exact_mut(row_bytes)
            .zip(rough_data.par_chunks_exact_mut(row_bytes))
            .enumerate()
            .for_each(|(y, (sr, rr))| process_row(y, sr, rr));
    } else {
        spec_data
            .chunks_exact_mut(row_bytes)
            .zip(rough_data.chunks_exact_mut(row_bytes))
            .enumerate()
            .for_each(|(y, (sr, rr))| process_row(y, sr, rr));
    }

    (
        RgbaImageBuf {
            width: w,
            height: h,
            data: spec_data,
        },
        RgbaImageBuf {
            width: w,
            height: h,
            data: rough_data,
        },
    )
}

const DDS_MAGIC: &[u8; 4] = b"DDS ";
const DDS_HEADER_SIZE: u32 = 124;
const DDS_PIXELFORMAT_SIZE: u32 = 32;
const DDS_TOTAL_HEADER_BYTES: usize = 4 + 124;

const DDSD_CAPS: u32 = 0x0000_0001;
const DDSD_HEIGHT: u32 = 0x0000_0002;
const DDSD_WIDTH: u32 = 0x0000_0004;
const DDSD_PITCH: u32 = 0x0000_0008;
const DDSD_PIXELFORMAT: u32 = 0x0000_1000;
const DDSD_MIPMAPCOUNT: u32 = 0x0002_0000;
const DDSD_LINEARSIZE: u32 = 0x0008_0000;

const DDPF_ALPHAPIXELS: u32 = 0x0000_0001;
const DDPF_FOURCC: u32 = 0x0000_0004;
const DDPF_RGB: u32 = 0x0000_0040;

const DDSCAPS_COMPLEX: u32 = 0x0000_0008;
const DDSCAPS_TEXTURE: u32 = 0x0000_1000;
const DDSCAPS_MIPMAP: u32 = 0x0040_0000;

/// Encode an `RgbaImageBuf` into standard DirectX DDS bytes (4-byte `DDS ` magic + 124-byte
/// `DDS_HEADER` + largest-first mipchain). Supports `Dxt1`, `Dxt3`, `Dxt5`, `Bc5`, and `Bgra8`.
pub fn write_dds_bytes(
    img: &RgbaImageBuf,
    format: AfPixelFormat,
    generate_mips: bool,
    is_normal: bool,
) -> AfResult<Vec<u8>> {
    validate_dimensions(img.width, img.height)?;
    let expected_len = checked_rgba_len(img.width, img.height)?;
    if img.data.len() != expected_len {
        return Err(AfError::validation(
            "RGBA image buffer length does not match dimensions",
        ));
    }

    let (is_compressed, pf_flags, fourcc, rgb_bit_count, r_mask, g_mask, b_mask, a_mask) =
        match format {
            AfPixelFormat::Dxt1 => (true, DDPF_FOURCC, *b"DXT1", 0u32, 0u32, 0u32, 0u32, 0u32),
            AfPixelFormat::Dxt3 => (true, DDPF_FOURCC, *b"DXT3", 0, 0, 0, 0, 0),
            AfPixelFormat::Dxt5 => (true, DDPF_FOURCC, *b"DXT5", 0, 0, 0, 0, 0),
            AfPixelFormat::Bc5 => (true, DDPF_FOURCC, *b"ATI2", 0, 0, 0, 0, 0),
            AfPixelFormat::Bgra8 => (
                false,
                DDPF_RGB | DDPF_ALPHAPIXELS,
                [0u8; 4],
                32,
                0x00FF_0000,
                0x0000_FF00,
                0x0000_00FF,
                0xFF00_0000,
            ),
            other => {
                return Err(AfError::validation(format!(
                    "unsupported DDS output pixel format: {other:?}"
                )));
            }
        };

    let mips = generate_mipchain(img, is_normal, !generate_mips);
    let mip_count = mips.len() as u32;

    let mut header_flags = DDSD_CAPS | DDSD_HEIGHT | DDSD_WIDTH | DDSD_PIXELFORMAT;
    header_flags |= if is_compressed {
        DDSD_LINEARSIZE
    } else {
        DDSD_PITCH
    };
    if mip_count > 1 {
        header_flags |= DDSD_MIPMAPCOUNT;
    }

    let pitch_or_linear_size = if is_compressed {
        format.mip_byte_size(img.width, img.height) as u32
    } else {
        img.width
            .checked_mul(4)
            .ok_or_else(|| AfError::validation("DDS row pitch overflow"))?
    };

    let mut caps = DDSCAPS_TEXTURE;
    if mip_count > 1 {
        caps |= DDSCAPS_COMPLEX | DDSCAPS_MIPMAP;
    }

    let mut encoded_mips = Vec::with_capacity(mips.len());
    let mut payload_len = 0usize;
    for mip in &mips {
        let bytes = encode_format(mip, format)?;
        payload_len = payload_len
            .checked_add(bytes.len())
            .ok_or_else(|| AfError::validation("DDS payload size overflow"))?;
        encoded_mips.push(bytes);
    }

    let mut out = Vec::with_capacity(DDS_TOTAL_HEADER_BYTES + payload_len);
    out.extend_from_slice(DDS_MAGIC);
    out.extend_from_slice(&DDS_HEADER_SIZE.to_le_bytes());
    out.extend_from_slice(&header_flags.to_le_bytes());
    out.extend_from_slice(&img.height.to_le_bytes());
    out.extend_from_slice(&img.width.to_le_bytes());
    out.extend_from_slice(&pitch_or_linear_size.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // dwDepth
    out.extend_from_slice(&mip_count.to_le_bytes());
    out.extend_from_slice(&[0u8; 44]); // dwReserved1[11]
    out.extend_from_slice(&DDS_PIXELFORMAT_SIZE.to_le_bytes());
    out.extend_from_slice(&pf_flags.to_le_bytes());
    out.extend_from_slice(&fourcc);
    out.extend_from_slice(&rgb_bit_count.to_le_bytes());
    out.extend_from_slice(&r_mask.to_le_bytes());
    out.extend_from_slice(&g_mask.to_le_bytes());
    out.extend_from_slice(&b_mask.to_le_bytes());
    out.extend_from_slice(&a_mask.to_le_bytes());
    out.extend_from_slice(&caps.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // dwCaps2
    out.extend_from_slice(&0u32.to_le_bytes()); // dwCaps3
    out.extend_from_slice(&0u32.to_le_bytes()); // dwCaps4
    out.extend_from_slice(&0u32.to_le_bytes()); // dwReserved2

    debug_assert_eq!(out.len(), DDS_TOTAL_HEADER_BYTES);
    for mip_bytes in encoded_mips {
        out.extend_from_slice(&mip_bytes);
    }
    Ok(out)
}

/// Write an `RgbaImageBuf` to disk as a standard DirectX DDS file and return the written byte count.
pub fn write_dds_file(
    path: impl AsRef<Path>,
    img: &RgbaImageBuf,
    format: AfPixelFormat,
    generate_mips: bool,
    is_normal: bool,
) -> AfResult<usize> {
    let bytes = write_dds_bytes(img, format, generate_mips, is_normal)?;
    let path_ref = path.as_ref();
    if let Some(parent) = path_ref.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(path_ref, &bytes)?;
    Ok(bytes.len())
}

#[inline]
fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[inline]
fn extract_masked_channel(word: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    if max_val == 0 {
        return 0;
    }
    let raw = (word & mask) >> shift;
    if max_val == 255 {
        raw as u8
    } else {
        ((raw as u64 * 255 + (max_val as u64 / 2)) / max_val as u64).min(255) as u8
    }
}

/// Decode mip 0 of a DirectX DDS file into an `RgbaImageBuf`, returning `(image, has_alpha_channel)`.
/// `has_alpha_channel` is `true` for DXT3, DXT5, and uncompressed RGB formats with an alpha mask,
/// and `false` for DXT1, BC5, and RGB-only uncompressed formats.
pub fn decode_dds_mip0_to_rgba(bytes: &[u8]) -> AfResult<(RgbaImageBuf, bool)> {
    if bytes.len() < DDS_TOTAL_HEADER_BYTES {
        return Err(AfError::parse(format!(
            "DDS buffer too short: {} bytes (need at least {DDS_TOTAL_HEADER_BYTES})",
            bytes.len()
        )));
    }
    if &bytes[0..4] != DDS_MAGIC {
        return Err(AfError::parse("invalid DDS magic (expected 'DDS ')"));
    }
    let header_size = read_u32_le(bytes, 4);
    if header_size != DDS_HEADER_SIZE {
        return Err(AfError::parse(format!(
            "invalid DDS_HEADER dwSize: {header_size} (expected {DDS_HEADER_SIZE})"
        )));
    }

    let height = read_u32_le(bytes, 12);
    let width = read_u32_le(bytes, 16);
    validate_dimensions(width, height)?;

    let pf_size = read_u32_le(bytes, 76);
    if pf_size != DDS_PIXELFORMAT_SIZE {
        return Err(AfError::parse(format!(
            "invalid DDS_PIXELFORMAT dwSize: {pf_size} (expected {DDS_PIXELFORMAT_SIZE})"
        )));
    }
    let pf_flags = read_u32_le(bytes, 80);
    let fourcc = &bytes[84..88];
    let rgb_bit_count = read_u32_le(bytes, 88);
    let r_mask = read_u32_le(bytes, 92);
    let g_mask = read_u32_le(bytes, 96);
    let b_mask = read_u32_le(bytes, 100);
    let a_mask = read_u32_le(bytes, 104);

    if (pf_flags & DDPF_FOURCC) != 0 {
        if fourcc == b"DX10" {
            let dx10_end = DDS_TOTAL_HEADER_BYTES + 20;
            if bytes.len() < dx10_end {
                return Err(AfError::parse("truncated DDS DX10 extended header"));
            }
            let dxgi_format = read_u32_le(bytes, DDS_TOTAL_HEADER_BYTES);
            let payload = &bytes[dx10_end..];
            return decode_dxgi_mip0(payload, width, height, dxgi_format);
        }

        let payload = &bytes[DDS_TOTAL_HEADER_BYTES..];
        let (fmt, has_alpha) = match fourcc {
            b"DXT1" => (AfPixelFormat::Dxt1, false),
            b"DXT3" => (AfPixelFormat::Dxt3, true),
            b"DXT5" => (AfPixelFormat::Dxt5, true),
            b"ATI2" | b"BC5U" | b"BC5S" => (AfPixelFormat::Bc5, false),
            _ => {
                return Err(AfError::parse(format!(
                    "unsupported DDS FourCC: {:?}",
                    String::from_utf8_lossy(fourcc)
                )));
            }
        };
        let mip0_size = fmt.mip_byte_size(width, height);
        if payload.len() < mip0_size {
            return Err(AfError::parse(format!(
                "truncated DDS {fmt:?} mip0 payload: got {} bytes, need {mip0_size}",
                payload.len()
            )));
        }
        let mip0 = &payload[..mip0_size];
        let img = match fmt {
            AfPixelFormat::Dxt1 => decode_dxt1(mip0, width, height)?,
            AfPixelFormat::Dxt3 => decode_dxt3(mip0, width, height)?,
            AfPixelFormat::Dxt5 => decode_dxt5(mip0, width, height)?,
            AfPixelFormat::Bc5 => decode_bc5(mip0, width, height)?,
            _ => unreachable!(),
        };
        return Ok((img, has_alpha));
    }

    if (pf_flags & DDPF_RGB) != 0 {
        let payload = &bytes[DDS_TOTAL_HEADER_BYTES..];
        let has_alpha = (pf_flags & DDPF_ALPHAPIXELS) != 0 && a_mask != 0;
        let pixel_count = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| AfError::parse("DDS pixel count overflow"))?;

        match rgb_bit_count {
            32 => {
                let mip0_size = pixel_count
                    .checked_mul(4)
                    .ok_or_else(|| AfError::parse("DDS mip0 size overflow"))?;
                if payload.len() < mip0_size {
                    return Err(AfError::parse(format!(
                        "truncated DDS 32-bit mip0 payload: got {} bytes, need {mip0_size}",
                        payload.len()
                    )));
                }
                let mip0 = &payload[..mip0_size];
                if r_mask == 0x00FF_0000
                    && g_mask == 0x0000_FF00
                    && b_mask == 0x0000_00FF
                    && a_mask == 0xFF00_0000
                    && has_alpha
                {
                    return Ok((decode_bgra8(mip0, width, height)?, true));
                }
                let mut out = vec![0u8; checked_rgba_len(width, height)?];
                for (i, chunk) in mip0.as_chunks::<4>().0.iter().enumerate() {
                    let word = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    let off = i * 4;
                    out[off] = extract_masked_channel(word, r_mask);
                    out[off + 1] = extract_masked_channel(word, g_mask);
                    out[off + 2] = extract_masked_channel(word, b_mask);
                    out[off + 3] = if has_alpha {
                        extract_masked_channel(word, a_mask)
                    } else {
                        255
                    };
                }
                return Ok((RgbaImageBuf::new(width, height, out)?, has_alpha));
            }
            24 => {
                let mip0_size = pixel_count
                    .checked_mul(3)
                    .ok_or_else(|| AfError::parse("DDS mip0 size overflow"))?;
                if payload.len() < mip0_size {
                    return Err(AfError::parse(format!(
                        "truncated DDS 24-bit mip0 payload: got {} bytes, need {mip0_size}",
                        payload.len()
                    )));
                }
                let mip0 = &payload[..mip0_size];
                let mut out = vec![0u8; checked_rgba_len(width, height)?];
                for (i, chunk) in mip0.as_chunks::<3>().0.iter().enumerate() {
                    let word =
                        (chunk[0] as u32) | ((chunk[1] as u32) << 8) | ((chunk[2] as u32) << 16);
                    let off = i * 4;
                    out[off] = extract_masked_channel(word, r_mask);
                    out[off + 1] = extract_masked_channel(word, g_mask);
                    out[off + 2] = extract_masked_channel(word, b_mask);
                    out[off + 3] = 255;
                }
                return Ok((RgbaImageBuf::new(width, height, out)?, false));
            }
            other => {
                return Err(AfError::parse(format!(
                    "unsupported uncompressed DDS bit depth: {other}"
                )));
            }
        }
    }

    Err(AfError::parse(format!(
        "unsupported DDS pixel format flags: 0x{pf_flags:08X}"
    )))
}

fn decode_dxgi_mip0(
    payload: &[u8],
    width: u32,
    height: u32,
    dxgi_format: u32,
) -> AfResult<(RgbaImageBuf, bool)> {
    match dxgi_format {
        // DXGI_FORMAT_R8G8B8A8_UNORM / SRGB
        28 | 29 => {
            let len = checked_rgba_len(width, height)?;
            if payload.len() < len {
                return Err(AfError::parse("truncated DX10 RGBA8 mip0 payload"));
            }
            Ok((RgbaImageBuf::new(width, height, payload[..len].to_vec())?, true))
        }
        // DXGI_FORMAT_B8G8R8A8_UNORM / SRGB
        87 | 91 => {
            let len = checked_rgba_len(width, height)?;
            if payload.len() < len {
                return Err(AfError::parse("truncated DX10 BGRA8 mip0 payload"));
            }
            Ok((decode_bgra8(&payload[..len], width, height)?, true))
        }
        // DXGI_FORMAT_BC1_UNORM / SRGB
        71 | 72 => {
            let len = AfPixelFormat::Dxt1.mip_byte_size(width, height);
            if payload.len() < len {
                return Err(AfError::parse("truncated DX10 BC1 mip0 payload"));
            }
            Ok((decode_dxt1(&payload[..len], width, height)?, false))
        }
        // DXGI_FORMAT_BC2_UNORM / SRGB
        74 | 75 => {
            let len = AfPixelFormat::Dxt3.mip_byte_size(width, height);
            if payload.len() < len {
                return Err(AfError::parse("truncated DX10 BC2 mip0 payload"));
            }
            Ok((decode_dxt3(&payload[..len], width, height)?, true))
        }
        // DXGI_FORMAT_BC3_UNORM / SRGB
        77 | 78 => {
            let len = AfPixelFormat::Dxt5.mip_byte_size(width, height);
            if payload.len() < len {
                return Err(AfError::parse("truncated DX10 BC3 mip0 payload"));
            }
            Ok((decode_dxt5(&payload[..len], width, height)?, true))
        }
        // DXGI_FORMAT_BC5_UNORM / SNORM
        83 | 84 => {
            let len = AfPixelFormat::Bc5.mip_byte_size(width, height);
            if payload.len() < len {
                return Err(AfError::parse("truncated DX10 BC5 mip0 payload"));
            }
            Ok((decode_bc5(&payload[..len], width, height)?, false))
        }
        other => Err(AfError::parse(format!(
            "unsupported DDS DX10 DXGI_FORMAT: {other}"
        ))),
    }
}
