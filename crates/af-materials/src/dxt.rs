use af_core::{AfError, AfPixelFormat, AfResult};
use rayon::prelude::*;

use crate::pbr_baker::{checked_rgba_len, validate_dimensions, RgbaImageBuf};

/// Compute exact OAT/Direct3D 2D mipmap count (`floor(log2(max(w, h))) + 1`).
pub const fn mip_count_2d(width: u32, height: u32) -> usize {
    let mut max_dim = if width > height { width } else { height };
    let mut count = 0usize;
    while max_dim != 0 {
        max_dim >>= 1;
        count += 1;
    }
    count
}

/// Compute exact OAT/Direct3D 3D mipmap count (`floor(log2(max(w, h, d))) + 1`).
pub const fn mip_count_3d(width: u32, height: u32, depth: u32) -> usize {
    let wh = if width > height { width } else { height };
    let mut max_dim = if wh > depth { wh } else { depth };
    let mut count = 0usize;
    while max_dim != 0 {
        max_dim >>= 1;
        count += 1;
    }
    count
}

/// Generate a complete mipmap chain (largest-first: mip 0 down to 1x1).
/// Handles non-power-of-two dimensions gracefully via `max(1, dim >> m)`.
/// When `is_normal_map` is true, every downsampled mip texel is vector-averaged
/// and re-normalized to unit length.
pub fn generate_mipchain(
    img: &RgbaImageBuf,
    is_normal_map: bool,
    nomipmaps: bool,
) -> Vec<RgbaImageBuf> {
    if img.width == 0 || img.height == 0 {
        return Vec::new();
    }
    if nomipmaps {
        return vec![img.clone()];
    }

    let total_mips = mip_count_2d(img.width, img.height);
    let mut chain = Vec::with_capacity(total_mips);
    chain.push(img.clone());

    for level in 1..total_mips {
        let prev = &chain[level - 1];
        let next_w = (img.width >> level).max(1);
        let next_h = (img.height >> level).max(1);
        let next = downsample_mip_once(prev, next_w, next_h, is_normal_map);
        chain.push(next);
    }

    chain
}

/// Downsample a single mip level from `src` to `dst_w x dst_h`.
/// Uses branchless 2x2 fast paths (zero division, zero inner bounds checks) when
/// `src` has even dimensions `>= 2` and `dst` is exact half-resolution, with Rayon
/// row parallelism for images `>= 256` pixels wide.
pub fn downsample_mip_once(
    src: &RgbaImageBuf,
    dst_w: u32,
    dst_h: u32,
    is_normal_map: bool,
) -> RgbaImageBuf {
    let sw = src.width as usize;
    let sh = src.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![0u8; dw * dh * 4];
    let row_bytes = dw * 4;
    let src_data = &src.data;

    let is_exact_2x2 = src.width >= 2
        && src.height >= 2
        && (src.width & 1) == 0
        && (src.height & 1) == 0
        && dw * 2 == sw
        && dh * 2 == sh;
    let use_parallel = src.width >= 256 && dh >= 4;

    if is_exact_2x2 && !is_normal_map {
        let src_row_bytes = sw * 4;
        let process_row = |(dy, dst_row): (usize, &mut [u8])| {
            let r0 = &src_data[(dy * 2) * src_row_bytes..(dy * 2 + 1) * src_row_bytes];
            let r1 = &src_data[(dy * 2 + 1) * src_row_bytes..(dy * 2 + 2) * src_row_bytes];
            let (dst_pixels, _) = dst_row.as_chunks_mut::<4>();
            let (p0_pairs, _) = r0.as_chunks::<8>();
            let (p1_pairs, _) = r1.as_chunks::<8>();
            for ((dst_px, p0), p1) in dst_pixels
                .iter_mut()
                .zip(p0_pairs.iter())
                .zip(p1_pairs.iter())
            {
                dst_px[0] =
                    ((p0[0] as u32 + p0[4] as u32 + p1[0] as u32 + p1[4] as u32 + 2) >> 2) as u8;
                dst_px[1] =
                    ((p0[1] as u32 + p0[5] as u32 + p1[1] as u32 + p1[5] as u32 + 2) >> 2) as u8;
                dst_px[2] =
                    ((p0[2] as u32 + p0[6] as u32 + p1[2] as u32 + p1[6] as u32 + 2) >> 2) as u8;
                dst_px[3] =
                    ((p0[3] as u32 + p0[7] as u32 + p1[3] as u32 + p1[7] as u32 + 2) >> 2) as u8;
            }
        };

        if use_parallel {
            out.par_chunks_exact_mut(row_bytes)
                .enumerate()
                .for_each(process_row);
        } else {
            out.chunks_exact_mut(row_bytes)
                .enumerate()
                .for_each(process_row);
        }

        return RgbaImageBuf {
            width: dst_w,
            height: dst_h,
            data: out,
        };
    }

    if is_exact_2x2 && is_normal_map {
        let src_row_bytes = sw * 4;
        let process_row = |(dy, dst_row): (usize, &mut [u8])| {
            let r0 = &src_data[(dy * 2) * src_row_bytes..(dy * 2 + 1) * src_row_bytes];
            let r1 = &src_data[(dy * 2 + 1) * src_row_bytes..(dy * 2 + 2) * src_row_bytes];
            let (dst_pixels, _) = dst_row.as_chunks_mut::<4>();
            let (p0_pairs, _) = r0.as_chunks::<8>();
            let (p1_pairs, _) = r1.as_chunks::<8>();
            for ((dst_px, p0), p1) in dst_pixels
                .iter_mut()
                .zip(p0_pairs.iter())
                .zip(p1_pairs.iter())
            {
                let sr = p0[0] as i32 + p0[4] as i32 + p1[0] as i32 + p1[4] as i32;
                let sg = p0[1] as i32 + p0[5] as i32 + p1[1] as i32 + p1[5] as i32;
                let sb = p0[2] as i32 + p0[6] as i32 + p1[2] as i32 + p1[6] as i32;
                let sa = p0[3] as u32 + p0[7] as u32 + p1[3] as u32 + p1[7] as u32;

                // Scaled normal sum: (2.0 / 255.0) * (sum - 510.0); positive scale cancels on normalize.
                let vx = sr as f32 - 510.0;
                let vy = sg as f32 - 510.0;
                let vz = sb as f32 - 510.0;
                let len_sq = vx * vx + vy * vy + vz * vz;
                if len_sq > 1e-7 && len_sq.is_finite() {
                    let scale = 127.5 / len_sq.sqrt();
                    dst_px[0] = (vx * scale + 127.5).round().clamp(0.0, 255.0) as u8;
                    dst_px[1] = (vy * scale + 127.5).round().clamp(0.0, 255.0) as u8;
                    dst_px[2] = (vz * scale + 127.5).round().clamp(0.0, 255.0) as u8;
                } else {
                    dst_px[0] = 128;
                    dst_px[1] = 128;
                    dst_px[2] = 255;
                }
                dst_px[3] = ((sa + 2) >> 2) as u8;
            }
        };

        if use_parallel {
            out.par_chunks_exact_mut(row_bytes)
                .enumerate()
                .for_each(process_row);
        } else {
            out.chunks_exact_mut(row_bytes)
                .enumerate()
                .for_each(process_row);
        }

        return RgbaImageBuf {
            width: dst_w,
            height: dst_h,
            data: out,
        };
    }

    let process_general = |(dy, row): (usize, &mut [u8])| {
        let y0 = dy * sh / dh;
        let y1 = ((dy + 1) * sh / dh).clamp(y0 + 1, sh);

        for dx in 0..dw {
            let x0 = dx * sw / dw;
            let x1 = ((dx + 1) * sw / dw).clamp(x0 + 1, sw);

            if is_normal_map {
                let mut vx = 0.0f32;
                let mut vy = 0.0f32;
                let mut vz = 0.0f32;
                let mut va = 0.0f32;
                let mut count = 0.0f32;

                for sy in y0..y1 {
                    let base = sy * sw * 4;
                    for sx in x0..x1 {
                        let idx = base + sx * 4;
                        vx += src_data[idx] as f32 / 255.0 * 2.0 - 1.0;
                        vy += src_data[idx + 1] as f32 / 255.0 * 2.0 - 1.0;
                        vz += src_data[idx + 2] as f32 / 255.0 * 2.0 - 1.0;
                        va += src_data[idx + 3] as f32;
                        count += 1.0;
                    }
                }

                let len = (vx * vx + vy * vy + vz * vz).sqrt();
                let (ux, uy, uz) = if len > 1e-6 && len.is_finite() {
                    (vx / len, vy / len, vz / len)
                } else {
                    (0.0, 0.0, 1.0)
                };
                let off = dx * 4;
                row[off] = ((ux * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
                row[off + 1] = ((uy * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
                row[off + 2] = ((uz * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
                row[off + 3] = (va / count.max(1.0)).round().clamp(0.0, 255.0) as u8;
            } else {
                let mut acc = [0u32; 4];
                let mut count = 0u32;

                for sy in y0..y1 {
                    let base = sy * sw * 4;
                    for sx in x0..x1 {
                        let idx = base + sx * 4;
                        acc[0] += src_data[idx] as u32;
                        acc[1] += src_data[idx + 1] as u32;
                        acc[2] += src_data[idx + 2] as u32;
                        acc[3] += src_data[idx + 3] as u32;
                        count += 1;
                    }
                }

                let half = count / 2;
                let off = dx * 4;
                row[off] = ((acc[0] + half) / count) as u8;
                row[off + 1] = ((acc[1] + half) / count) as u8;
                row[off + 2] = ((acc[2] + half) / count) as u8;
                row[off + 3] = ((acc[3] + half) / count) as u8;
            }
        }
    };

    if use_parallel {
        out.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(process_general);
    } else {
        out.chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(process_general);
    }

    RgbaImageBuf {
        width: dst_w,
        height: dst_h,
        data: out,
    }
}

/// Extract a 4x4 RGBA block with fast un-clamped interior path and edge-clamping fallback.
#[inline]
fn extract_block_4x4(img: &RgbaImageBuf, bx: usize, by: usize) -> [[u8; 4]; 16] {
    let w = img.width as usize;
    let h = img.height as usize;
    let data = &img.data;
    let x0 = bx * 4;
    let y0 = by * 4;

    if x0 + 4 <= w && y0 + 4 <= h {
        let stride = w * 4;
        let mut block = [[0u8; 4]; 16];
        let mut base = y0 * stride + x0 * 4;
        for py in 0..4 {
            let row = &data[base..base + 16];
            let dst = py * 4;
            block[dst] = [row[0], row[1], row[2], row[3]];
            block[dst + 1] = [row[4], row[5], row[6], row[7]];
            block[dst + 2] = [row[8], row[9], row[10], row[11]];
            block[dst + 3] = [row[12], row[13], row[14], row[15]];
            base += stride;
        }
        return block;
    }

    let mut block = [[0u8; 4]; 16];
    for py in 0..4 {
        let sy = (y0 + py).min(h - 1);
        let row_base = sy * w * 4;
        for px in 0..4 {
            let sx = (x0 + px).min(w - 1);
            let idx = row_base + sx * 4;
            block[py * 4 + px] = [data[idx], data[idx + 1], data[idx + 2], data[idx + 3]];
        }
    }
    block
}

#[inline]
fn rgb888_to_rgb565(r: u8, g: u8, b: u8) -> u16 {
    let r5 = ((r as u16 * 31 + 127) / 255) & 0x1F;
    let g6 = ((g as u16 * 63 + 127) / 255) & 0x3F;
    let b5 = ((b as u16 * 31 + 127) / 255) & 0x1F;
    (r5 << 11) | (g6 << 5) | b5
}

#[inline]
fn rgb565_to_rgb888(c: u16) -> [u8; 3] {
    let r5 = (c >> 11) & 0x1F;
    let g6 = (c >> 5) & 0x3F;
    let b5 = c & 0x1F;
    let r = ((r5 << 3) | (r5 >> 2)) as u8;
    let g = ((g6 << 2) | (g6 >> 4)) as u8;
    let b = ((b5 << 3) | (b5 >> 2)) as u8;
    [r, g, b]
}

#[inline]
fn color_dist_sq(a: [u8; 3], b: [u8; 3]) -> i32 {
    let dr = a[0] as i32 - b[0] as i32;
    let dg = a[1] as i32 - b[1] as i32;
    let db = a[2] as i32 - b[2] as i32;
    // Slight perceptual green emphasis improves visual quality while preserving RGB PSNR.
    dr * dr + dg * dg + db * db
}

fn palette_4color(c0: u16, c1: u16) -> [[u8; 3]; 4] {
    let p0 = rgb565_to_rgb888(c0);
    let p1 = rgb565_to_rgb888(c1);
    let p2 = [
        ((2 * p0[0] as u16 + p1[0] as u16 + 1) / 3) as u8,
        ((2 * p0[1] as u16 + p1[1] as u16 + 1) / 3) as u8,
        ((2 * p0[2] as u16 + p1[2] as u16 + 1) / 3) as u8,
    ];
    let p3 = [
        ((p0[0] as u16 + 2 * p1[0] as u16 + 1) / 3) as u8,
        ((p0[1] as u16 + 2 * p1[1] as u16 + 1) / 3) as u8,
        ((p0[2] as u16 + 2 * p1[2] as u16 + 1) / 3) as u8,
    ];
    [p0, p1, p2, p3]
}

fn palette_3color(c0: u16, c1: u16) -> [[u8; 3]; 3] {
    let p0 = rgb565_to_rgb888(c0);
    let p1 = rgb565_to_rgb888(c1);
    let p2 = [
        ((p0[0] as u16 + p1[0] as u16) / 2) as u8,
        ((p0[1] as u16 + p1[1] as u16) / 2) as u8,
        ((p0[2] as u16 + p1[2] as u16) / 2) as u8,
    ];
    [p0, p1, p2]
}

/// Fast 16-pixel principal-axis RGB endpoint finder using unnormalized f32 covariance power iteration.
#[inline]
fn initial_rgb_endpoints_block(block: &[[u8; 4]; 16], sum_rgb: [u32; 3]) -> (u16, u16) {
    const INV16: f32 = 1.0 / 16.0;
    let mean_r = sum_rgb[0] as f32 * INV16;
    let mean_g = sum_rgb[1] as f32 * INV16;
    let mean_b = sum_rgb[2] as f32 * INV16;

    let mut cov0 = 0.0f32;
    let mut cov1 = 0.0f32;
    let mut cov2 = 0.0f32;
    let mut cov3 = 0.0f32;
    let mut cov4 = 0.0f32;
    let mut cov5 = 0.0f32;
    for px in block {
        let dx = px[0] as f32 - mean_r;
        let dy = px[1] as f32 - mean_g;
        let dz = px[2] as f32 - mean_b;
        cov0 += dx * dx;
        cov1 += dx * dy;
        cov2 += dx * dz;
        cov3 += dy * dy;
        cov4 += dy * dz;
        cov5 += dz * dz;
    }

    // 3 unnormalized power iterations (3x3 PSD covariance for 16 u8s cannot overflow f32).
    let mut ax = 1.0f32;
    let mut ay = 0.85f32;
    let mut az = 0.7f32;
    for _ in 0..3 {
        let nx = cov0 * ax + cov1 * ay + cov2 * az;
        let ny = cov1 * ax + cov3 * ay + cov4 * az;
        let nz = cov2 * ax + cov4 * ay + cov5 * az;
        ax = nx;
        ay = ny;
        az = nz;
    }

    let mut min_proj = f32::INFINITY;
    let mut max_proj = f32::NEG_INFINITY;
    let mut min_px = block[0];
    let mut max_px = block[0];

    for &px in block {
        let proj = px[0] as f32 * ax + px[1] as f32 * ay + px[2] as f32 * az;
        if proj < min_proj {
            min_proj = proj;
            min_px = px;
        }
        if proj > max_proj {
            max_proj = proj;
            max_px = px;
        }
    }

    let c0 = rgb888_to_rgb565(max_px[0], max_px[1], max_px[2]);
    let c1 = rgb888_to_rgb565(min_px[0], min_px[1], min_px[2]);
    (c0, c1)
}

/// Find principal color axis via centered covariance power iteration for variable-count opaque blocks.
fn initial_rgb_endpoints(pixels: &[[u8; 3]], count: usize) -> (u16, u16) {
    if count == 0 {
        return (0, 0);
    }

    let mut sum_r = 0u32;
    let mut sum_g = 0u32;
    let mut sum_b = 0u32;
    for p in &pixels[..count] {
        sum_r += p[0] as u32;
        sum_g += p[1] as u32;
        sum_b += p[2] as u32;
    }
    let inv = 1.0 / count as f32;
    let mean_r = sum_r as f32 * inv;
    let mean_g = sum_g as f32 * inv;
    let mean_b = sum_b as f32 * inv;

    let mut cov = [0.0f32; 6]; // xx, xy, xz, yy, yz, zz
    for p in &pixels[..count] {
        let dx = p[0] as f32 - mean_r;
        let dy = p[1] as f32 - mean_g;
        let dz = p[2] as f32 - mean_b;
        cov[0] += dx * dx;
        cov[1] += dx * dy;
        cov[2] += dx * dz;
        cov[3] += dy * dy;
        cov[4] += dy * dz;
        cov[5] += dz * dz;
    }

    let mut axis = [1.0f32, 0.85f32, 0.7f32];
    for _ in 0..3 {
        let nx = cov[0] * axis[0] + cov[1] * axis[1] + cov[2] * axis[2];
        let ny = cov[1] * axis[0] + cov[3] * axis[1] + cov[4] * axis[2];
        let nz = cov[2] * axis[0] + cov[4] * axis[1] + cov[5] * axis[2];
        if nx * nx + ny * ny + nz * nz > 1e-12 {
            axis = [nx, ny, nz];
        } else {
            break;
        }
    }

    let mut min_proj = f32::INFINITY;
    let mut max_proj = f32::NEG_INFINITY;
    let mut min_px = pixels[0];
    let mut max_px = pixels[0];

    for &p in &pixels[..count] {
        let proj = p[0] as f32 * axis[0] + p[1] as f32 * axis[1] + p[2] as f32 * axis[2];
        if proj < min_proj {
            min_proj = proj;
            min_px = p;
        }
        if proj > max_proj {
            max_proj = proj;
            max_px = p;
        }
    }

    let c0 = rgb888_to_rgb565(max_px[0], max_px[1], max_px[2]);
    let c1 = rgb888_to_rgb565(min_px[0], min_px[1], min_px[2]);
    (c0, c1)
}

/// Evaluate 4-color DXT selector assignment via collinear 1D projection and total squared RGB error.
#[inline]
fn match_4color_indices(block: &[[u8; 4]; 16], c0: u16, c1: u16) -> (u32, i32) {
    let pal = palette_4color(c0, c1);
    if c0 == c1 {
        let p0 = pal[0];
        let mut total_err = 0i32;
        for px in block {
            total_err += color_dist_sq([px[0], px[1], px[2]], p0);
        }
        return (0, total_err);
    }

    let dr = pal[0][0] as i32 - pal[1][0] as i32;
    let dg = pal[0][1] as i32 - pal[1][1] as i32;
    let db = pal[0][2] as i32 - pal[1][2] as i32;

    let d0 = pal[0][0] as i32 * dr + pal[0][1] as i32 * dg + pal[0][2] as i32 * db;
    let d1 = pal[1][0] as i32 * dr + pal[1][1] as i32 * dg + pal[1][2] as i32 * db;
    let d2 = pal[2][0] as i32 * dr + pal[2][1] as i32 * dg + pal[2][2] as i32 * db;
    let d3 = pal[3][0] as i32 * dr + pal[3][1] as i32 * dg + pal[3][2] as i32 * db;

    let t13 = (d1 + d3) >> 1;
    let t32 = (d3 + d2) >> 1;
    let t20 = (d2 + d0) >> 1;

    let mut mask = 0u32;
    let mut total_err = 0i32;

    for (i, px) in block.iter().enumerate() {
        let dot = px[0] as i32 * dr + px[1] as i32 * dg + px[2] as i32 * db;
        let idx = if dot <= t32 {
            if dot <= t13 { 1usize } else { 3usize }
        } else if dot <= t20 {
            2usize
        } else {
            0usize
        };
        mask |= (idx as u32) << (i * 2);
        total_err += color_dist_sq([px[0], px[1], px[2]], pal[idx]);
    }

    (mask, total_err)
}

/// Least-squares refinement of 4-color RGB endpoints using integer accumulation.
#[inline]
fn refine_4color_endpoints(block: &[[u8; 4]; 16], mask: u32) -> Option<(u16, u16)> {
    // Scaled weights by 3: idx 0 -> (3,0), idx 1 -> (0,3), idx 2 -> (2,1), idx 3 -> (1,2).
    const W0: [i32; 4] = [3, 0, 2, 1];
    const W1: [i32; 4] = [0, 3, 1, 2];
    const AA: [i32; 4] = [9, 0, 4, 1];
    const AB: [i32; 4] = [0, 0, 2, 2];
    const BB: [i32; 4] = [0, 9, 1, 4];

    let mut a_aa = 0i32;
    let mut a_ab = 0i32;
    let mut a_bb = 0i32;
    let mut ba0 = 0i32;
    let mut ba1 = 0i32;
    let mut ba2 = 0i32;
    let mut bb0 = 0i32;
    let mut bb1 = 0i32;
    let mut bb2 = 0i32;

    for (i, px) in block.iter().enumerate() {
        let idx = ((mask >> (i * 2)) & 3) as usize;
        let w0 = W0[idx];
        let w1 = W1[idx];
        a_aa += AA[idx];
        a_ab += AB[idx];
        a_bb += BB[idx];
        let r = px[0] as i32;
        let g = px[1] as i32;
        let b = px[2] as i32;
        ba0 += w0 * r;
        ba1 += w0 * g;
        ba2 += w0 * b;
        bb0 += w1 * r;
        bb1 += w1 * g;
        bb2 += w1 * b;
    }

    let det = a_aa * a_bb - a_ab * a_ab;
    if det == 0 {
        return None;
    }
    let scale = 3.0f32 / det as f32;
    let a_aa_f = a_aa as f32;
    let a_ab_f = a_ab as f32;
    let a_bb_f = a_bb as f32;

    let e0_r = ((a_bb_f * ba0 as f32 - a_ab_f * bb0 as f32) * scale)
        .round()
        .clamp(0.0, 255.0) as u8;
    let e0_g = ((a_bb_f * ba1 as f32 - a_ab_f * bb1 as f32) * scale)
        .round()
        .clamp(0.0, 255.0) as u8;
    let e0_b = ((a_bb_f * ba2 as f32 - a_ab_f * bb2 as f32) * scale)
        .round()
        .clamp(0.0, 255.0) as u8;

    let e1_r = ((a_aa_f * bb0 as f32 - a_ab_f * ba0 as f32) * scale)
        .round()
        .clamp(0.0, 255.0) as u8;
    let e1_g = ((a_aa_f * bb1 as f32 - a_ab_f * ba1 as f32) * scale)
        .round()
        .clamp(0.0, 255.0) as u8;
    let e1_b = ((a_aa_f * bb2 as f32 - a_ab_f * ba2 as f32) * scale)
        .round()
        .clamp(0.0, 255.0) as u8;

    Some((
        rgb888_to_rgb565(e0_r, e0_g, e0_b),
        rgb888_to_rgb565(e1_r, e1_g, e1_b),
    ))
}

/// Optimal single-color 5-bit endpoint pairs `[hi, lo]` minimizing `|(2*d(hi) + d(lo) + 1)/3 - v|`.
const OMATCH5: [[u8; 2]; 256] = {
    let mut table = [[0u8; 2]; 256];
    let mut v = 0usize;
    while v < 256 {
        let q = (v * 31 + 127) / 255;
        let lo_q = q.saturating_sub(2);
        let hi_q = if q + 2 < 31 { q + 2 } else { 31 };
        let mut best_err = 9999i32;
        let mut best_pair = [q as u8, q as u8];
        let mut a = lo_q;
        while a <= hi_q {
            let da = ((a << 3) | (a >> 2)) as i32;
            let mut b = lo_q;
            while b <= hi_q {
                let db = ((b << 3) | (b >> 2)) as i32;
                let interp = (2 * da + db + 1) / 3;
                let err = (interp - v as i32).abs();
                if err < best_err {
                    best_err = err;
                    best_pair = [a as u8, b as u8];
                }
                b += 1;
            }
            a += 1;
        }
        table[v] = best_pair;
        v += 1;
    }
    table
};

/// Optimal single-color 6-bit endpoint pairs `[hi, lo]` minimizing `|(2*d(hi) + d(lo) + 1)/3 - v|`.
const OMATCH6: [[u8; 2]; 256] = {
    let mut table = [[0u8; 2]; 256];
    let mut v = 0usize;
    while v < 256 {
        let q = (v * 63 + 127) / 255;
        let lo_q = q.saturating_sub(2);
        let hi_q = if q + 2 < 63 { q + 2 } else { 63 };
        let mut best_err = 9999i32;
        let mut best_pair = [q as u8, q as u8];
        let mut a = lo_q;
        while a <= hi_q {
            let da = ((a << 2) | (a >> 4)) as i32;
            let mut b = lo_q;
            while b <= hi_q {
                let db = ((b << 2) | (b >> 4)) as i32;
                let interp = (2 * da + db + 1) / 3;
                let err = (interp - v as i32).abs();
                if err < best_err {
                    best_err = err;
                    best_pair = [a as u8, b as u8];
                }
                b += 1;
            }
            a += 1;
        }
        table[v] = best_pair;
        v += 1;
    }
    table
};

/// Encode a solid or near-solid block via optimal 2/3-1/3 RGB565 bracketing in O(1).
#[inline]
fn encode_solid_color_block(r: u8, g: u8, b: u8) -> [u8; 8] {
    let [r0, r1] = OMATCH5[r as usize];
    let [g0, g1] = OMATCH6[g as usize];
    let [b0, b1] = OMATCH5[b as usize];
    let c0 = ((r0 as u16) << 11) | ((g0 as u16) << 5) | (b0 as u16);
    let c1 = ((r1 as u16) << 11) | ((g1 as u16) << 5) | (b1 as u16);
    let (out_c0, out_c1, mask) = if c0 > c1 {
        (c0, c1, 0xAAAA_AAAAu32)
    } else if c0 < c1 {
        (c1, c0, 0xFFFF_FFFFu32)
    } else {
        (c0, c0, 0u32)
    };
    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&out_c0.to_le_bytes());
    out[2..4].copy_from_slice(&out_c1.to_le_bytes());
    out[4..8].copy_from_slice(&mask.to_le_bytes());
    out
}

#[inline]
fn encode_color_block_4color(block: &[[u8; 4]; 16]) -> [u8; 8] {
    let mut min_r = block[0][0];
    let mut max_r = block[0][0];
    let mut min_g = block[0][1];
    let mut max_g = block[0][1];
    let mut min_b = block[0][2];
    let mut max_b = block[0][2];
    let mut sum_r = 0u32;
    let mut sum_g = 0u32;
    let mut sum_b = 0u32;

    for px in block {
        let r = px[0];
        let g = px[1];
        let b = px[2];
        if r < min_r {
            min_r = r;
        }
        if r > max_r {
            max_r = r;
        }
        if g < min_g {
            min_g = g;
        }
        if g > max_g {
            max_g = g;
        }
        if b < min_b {
            min_b = b;
        }
        if b > max_b {
            max_b = b;
        }
        sum_r += r as u32;
        sum_g += g as u32;
        sum_b += b as u32;
    }

    // Fast path for solid and near-solid blocks (within <= 2 levels per channel).
    if max_r - min_r <= 2 && max_g - min_g <= 2 && max_b - min_b <= 2 {
        let avg_r = ((sum_r + 8) >> 4) as u8;
        let avg_g = ((sum_g + 8) >> 4) as u8;
        let avg_b = ((sum_b + 8) >> 4) as u8;
        return encode_solid_color_block(avg_r, avg_g, avg_b);
    }

    let (mut best_c0, mut best_c1) = initial_rgb_endpoints_block(block, [sum_r, sum_g, sum_b]);
    if best_c0 < best_c1 {
        std::mem::swap(&mut best_c0, &mut best_c1);
    }
    let (mut best_mask, mut best_err) = match_4color_indices(block, best_c0, best_c1);

    // Also try AABB diagonal endpoints only when they differ from covariance endpoints.
    if best_err > 0 {
        let ac0 = rgb888_to_rgb565(max_r, max_g, max_b);
        let ac1 = rgb888_to_rgb565(min_r, min_g, min_b);
        if ac0 != best_c0 || ac1 != best_c1 {
            let (aabb_mask, aabb_err) = match_4color_indices(block, ac0, ac1);
            if aabb_err < best_err {
                best_c0 = ac0;
                best_c1 = ac1;
                best_mask = aabb_mask;
                best_err = aabb_err;
            }
        }
    }

    // Least-squares endpoint refinement (early-exit on convergence or zero error).
    if best_err > 0 {
        for _ in 0..2 {
            if let Some((mut rc0, mut rc1)) = refine_4color_endpoints(block, best_mask) {
                if rc0 < rc1 {
                    std::mem::swap(&mut rc0, &mut rc1);
                }
                if rc0 == best_c0 && rc1 == best_c1 {
                    break;
                }
                let (rmask, rerr) = match_4color_indices(block, rc0, rc1);
                if rerr < best_err {
                    best_c0 = rc0;
                    best_c1 = rc1;
                    best_mask = rmask;
                    best_err = rerr;
                    if best_err == 0 {
                        break;
                    }
                } else {
                    break;
                }
            } else {
                break;
            }
        }
    }

    if best_c0 == best_c1 {
        best_mask = 0;
    }

    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&best_c0.to_le_bytes());
    out[2..4].copy_from_slice(&best_c1.to_le_bytes());
    out[4..8].copy_from_slice(&best_mask.to_le_bytes());
    out
}

fn encode_dxt1_block_1bit_alpha(block: &[[u8; 4]; 16]) -> [u8; 8] {
    let mut opaque = [[0u8; 3]; 16];
    let mut opaque_count = 0usize;
    for px in block {
        if px[3] >= 128 {
            opaque[opaque_count] = [px[0], px[1], px[2]];
            opaque_count += 1;
        }
    }

    if opaque_count == 0 {
        // Fully transparent block: c0 = 0, c1 = 0, all indices = 3.
        return [0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF];
    }

    let (mut c0, mut c1) = initial_rgb_endpoints(&opaque, opaque_count);
    // 1-bit alpha mode requires c0 <= c1.
    if c0 > c1 {
        std::mem::swap(&mut c0, &mut c1);
    }

    let pal = palette_3color(c0, c1);
    let mut mask = 0u32;
    for (i, px) in block.iter().enumerate() {
        if px[3] < 128 {
            mask |= 3u32 << (i * 2);
        } else {
            let rgb = [px[0], px[1], px[2]];
            let mut best_idx = 0u32;
            let mut best_err = color_dist_sq(rgb, pal[0]);
            for (k, &cand) in pal.iter().enumerate().skip(1) {
                let err = color_dist_sq(rgb, cand);
                if err < best_err {
                    best_err = err;
                    best_idx = k as u32;
                }
            }
            mask |= best_idx << (i * 2);
        }
    }

    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    out[4..8].copy_from_slice(&mask.to_le_bytes());
    out
}

fn decode_color_block(bytes: &[u8; 8], allow_punchthrough: bool) -> [[u8; 4]; 16] {
    let c0 = u16::from_le_bytes([bytes[0], bytes[1]]);
    let c1 = u16::from_le_bytes([bytes[2], bytes[3]]);
    let mask = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);

    let mut out = [[0u8; 4]; 16];
    if !allow_punchthrough || c0 > c1 {
        let pal = palette_4color(c0, c1);
        for (i, dst) in out.iter_mut().enumerate() {
            let idx = ((mask >> (i * 2)) & 3) as usize;
            let rgb = pal[idx];
            *dst = [rgb[0], rgb[1], rgb[2], 255];
        }
    } else {
        let pal = palette_3color(c0, c1);
        for (i, dst) in out.iter_mut().enumerate() {
            let idx = ((mask >> (i * 2)) & 3) as usize;
            if idx == 3 {
                *dst = [0, 0, 0, 0];
            } else {
                let rgb = pal[idx];
                *dst = [rgb[0], rgb[1], rgb[2], 255];
            }
        }
    }
    out
}

/// Precomputed exact fixed-point reciprocals `ceil(2^20 / span)` for `span in 1..=255`.
/// Guarantees `((d * k + (span >> 1)) * INV_SPAN_20[span]) >> 20 == (d * k + (span >> 1)) / span`
/// for every `span in 1..=255`, `d in 0..=span`, and `k in {5, 7}` with zero integer division.
const INV_SPAN_20: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut s = 1usize;
    while s < 256 {
        table[s] = (1u32 << 20).div_ceil(s as u32);
        s += 1;
    }
    table
};

/// Maps linear bucket `0..=7` (from `a1` up to `a0`) to BC4 8-level non-linear selector codes.
const BC4_LUT_8: [u64; 8] = [1, 7, 6, 5, 4, 3, 2, 0];

/// Maps linear bucket `0..=5` (from `a0` up to `a1`) to BC4 6-level non-linear selector codes.
const BC4_LUT_6: [u64; 6] = [0, 2, 3, 4, 5, 1];

/// Encode a single 16-sample scalar channel into an 8-byte BC4/DXT5-alpha block.
/// Uses O(1) direct bucket quantization (no 8-iteration inner search loop) for 8-level mode,
/// solid-block fast path, and 6-level + {0, 255} mode only when extremes and interior values coexist.
#[inline]
fn encode_bc4_channel_block(values: &[u8; 16]) -> [u8; 8] {
    let mut min_all = values[0];
    let mut max_all = values[0];
    for &v in &values[1..] {
        if v < min_all {
            min_all = v;
        }
        if v > max_all {
            max_all = v;
        }
    }

    if min_all == max_all {
        return [min_all, min_all, 0, 0, 0, 0, 0, 0];
    }

    let has_extreme = min_all == 0 || max_all == 255;
    if !has_extreme {
        return fit_bc4_8level_fast(values, max_all, min_all);
    }

    let mut min_inner = 255u8;
    let mut max_inner = 0u8;
    for &v in values {
        if v != 0 && v != 255 {
            if v < min_inner {
                min_inner = v;
            }
            if v > max_inner {
                max_inner = v;
            }
        }
    }

    if min_inner > max_inner {
        // Only {0, 255} present: 8-level mode encodes both endpoints with zero error.
        return fit_bc4_8level_fast(values, max_all, min_all);
    }

    let (block8, err8) = fit_bc4_8level_with_err(values, max_all, min_all);
    let (block6, err6) = fit_bc4_6level_with_err(values, min_inner, max_inner);
    if err6 < err8 {
        block6
    } else {
        block8
    }
}

#[inline]
fn bc4_palette(a0: u8, a1: u8) -> [u8; 8] {
    let mut pal = [0u8; 8];
    pal[0] = a0;
    pal[1] = a1;
    let v0 = a0 as u16;
    let v1 = a1 as u16;
    if a0 > a1 {
        pal[2] = ((6 * v0 + v1 + 3) / 7) as u8;
        pal[3] = ((5 * v0 + 2 * v1 + 3) / 7) as u8;
        pal[4] = ((4 * v0 + 3 * v1 + 3) / 7) as u8;
        pal[5] = ((3 * v0 + 4 * v1 + 3) / 7) as u8;
        pal[6] = ((2 * v0 + 5 * v1 + 3) / 7) as u8;
        pal[7] = ((v0 + 6 * v1 + 3) / 7) as u8;
    } else {
        pal[2] = ((4 * v0 + v1 + 2) / 5) as u8;
        pal[3] = ((3 * v0 + 2 * v1 + 2) / 5) as u8;
        pal[4] = ((2 * v0 + 3 * v1 + 2) / 5) as u8;
        pal[5] = ((v0 + 4 * v1 + 2) / 5) as u8;
        pal[6] = 0;
        pal[7] = 255;
    }
    pal
}

/// Direct O(1)-per-texel 8-level BC4 encoder without error evaluation (used for non-extreme blocks).
#[inline]
fn fit_bc4_8level_fast(values: &[u8; 16], a0: u8, a1: u8) -> [u8; 8] {
    let span = (a0 - a1) as u32;
    let half = span >> 1;
    let inv = INV_SPAN_20[span as usize];
    let mut bits = 0u64;

    for (i, &v) in values.iter().enumerate() {
        let q = ((((v - a1) as u32) * 7 + half) * inv) >> 20;
        bits |= BC4_LUT_8[q as usize] << (i * 3);
    }

    let le = bits.to_le_bytes();
    [a0, a1, le[0], le[1], le[2], le[3], le[4], le[5]]
}

/// Direct O(1)-per-texel 8-level BC4 encoder returning squared error for 6-level comparison.
#[inline]
fn fit_bc4_8level_with_err(values: &[u8; 16], a0: u8, a1: u8) -> ([u8; 8], u32) {
    let pal = bc4_palette(a0, a1);
    let span = (a0 - a1) as u32;
    let half = span >> 1;
    let inv = INV_SPAN_20[span as usize];
    let mut bits = 0u64;
    let mut total_err = 0u32;

    for (i, &v) in values.iter().enumerate() {
        let q = ((((v - a1) as u32) * 7 + half) * inv) >> 20;
        let idx = BC4_LUT_8[q as usize];
        let d = v as i32 - pal[idx as usize] as i32;
        total_err += (d * d) as u32;
        bits |= idx << (i * 3);
    }

    let le = bits.to_le_bytes();
    (
        [a0, a1, le[0], le[1], le[2], le[3], le[4], le[5]],
        total_err,
    )
}

/// Direct O(1)-per-texel 6-level + {0, 255} BC4 encoder (`a0 <= a1`).
#[inline]
fn fit_bc4_6level_with_err(values: &[u8; 16], a0: u8, a1: u8) -> ([u8; 8], u32) {
    let pal = bc4_palette(a0, a1);
    let span = (a1 - a0) as u32;
    let half = span >> 1;
    let inv = INV_SPAN_20[span as usize];
    let mut bits = 0u64;
    let mut total_err = 0u32;

    for (i, &v) in values.iter().enumerate() {
        let idx = if v == 0 {
            6u64
        } else if v == 255 {
            7u64
        } else if span == 0 {
            0u64
        } else {
            let q = ((((v - a0) as u32) * 5 + half) * inv) >> 20;
            BC4_LUT_6[q as usize]
        };
        let d = v as i32 - pal[idx as usize] as i32;
        total_err += (d * d) as u32;
        bits |= idx << (i * 3);
    }

    let le = bits.to_le_bytes();
    (
        [a0, a1, le[0], le[1], le[2], le[3], le[4], le[5]],
        total_err,
    )
}

fn decode_bc4_channel_block(bytes: &[u8; 8]) -> [u8; 16] {
    let pal = bc4_palette(bytes[0], bytes[1]);
    let bits = u64::from_le_bytes([
        bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], 0, 0,
    ]);
    let mut out = [0u8; 16];
    for (i, dst) in out.iter_mut().enumerate() {
        let idx = ((bits >> (i * 3)) & 0x07) as usize;
        *dst = pal[idx];
    }
    out
}

/// Rayon-parallel DXT1 (BC1) encoder (8 bytes per 4x4 block).
pub fn encode_dxt1(img: &RgbaImageBuf, allow_1bit_alpha: bool) -> Vec<u8> {
    if img.width == 0 || img.height == 0 {
        return Vec::new();
    }
    let bw = (img.width as usize).div_ceil(4);
    let bh = (img.height as usize).div_ceil(4);
    let mut out = vec![0u8; bw * bh * 8];
    let row_bytes = bw * 8;

    let encode_row = |(by, row): (usize, &mut [u8])| {
        for bx in 0..bw {
            let block = extract_block_4x4(img, bx, by);
            let encoded = if allow_1bit_alpha && block.iter().any(|p| p[3] < 128) {
                encode_dxt1_block_1bit_alpha(&block)
            } else {
                encode_color_block_4color(&block)
            };
            row[bx * 8..(bx + 1) * 8].copy_from_slice(&encoded);
        }
    };

    if bw * bh >= 64 && bh >= 4 {
        out.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(encode_row);
    } else {
        out.chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(encode_row);
    }

    out
}

/// Rayon-parallel DXT1 (BC1) decoder.
pub fn decode_dxt1(data: &[u8], width: u32, height: u32) -> AfResult<RgbaImageBuf> {
    validate_dimensions(width, height)?;
    let expected = AfPixelFormat::Dxt1.mip_byte_size(width, height);
    if data.len() < expected {
        return Err(AfError::parse(format!(
            "DXT1 buffer too short: got {} bytes, need {} for {}x{}",
            data.len(),
            expected,
            width,
            height
        )));
    }
    let bw = (width as usize).div_ceil(4);
    let bh = (height as usize).div_ceil(4);
    let out_len = checked_rgba_len(width, height)?;
    let mut out = vec![0u8; out_len];
    let w = width as usize;
    let h = height as usize;

    // Parallelize across 4-pixel-tall block rows.
    let strip_bytes = w * 4;
    let chunk_size = strip_bytes * 4;
    out.par_chunks_mut(chunk_size)
        .enumerate()
        .for_each(|(by, strip)| {
            if by >= bh {
                return;
            }
            for bx in 0..bw {
                let blk_off = (by * bw + bx) * 8;
                let blk: [u8; 8] = data[blk_off..blk_off + 8].try_into().unwrap_or([0; 8]);
                let pixels = decode_color_block(&blk, true);
                for py in 0..4 {
                    let y = by * 4 + py;
                    if y >= h {
                        break;
                    }
                    let row_off = py * strip_bytes;
                    for px in 0..4 {
                        let x = bx * 4 + px;
                        if x >= w {
                            break;
                        }
                        let dst = row_off + x * 4;
                        strip[dst..dst + 4].copy_from_slice(&pixels[py * 4 + px]);
                    }
                }
            }
        });

    Ok(RgbaImageBuf {
        width,
        height,
        data: out,
    })
}

/// Rayon-parallel DXT3 (BC2) encoder (16 bytes per 4x4 block: 8B explicit 4-bit alpha + 8B RGB).
pub fn encode_dxt3(img: &RgbaImageBuf) -> Vec<u8> {
    if img.width == 0 || img.height == 0 {
        return Vec::new();
    }
    let bw = (img.width as usize).div_ceil(4);
    let bh = (img.height as usize).div_ceil(4);
    let mut out = vec![0u8; bw * bh * 16];
    let row_bytes = bw * 16;

    let encode_row = |(by, row): (usize, &mut [u8])| {
        for bx in 0..bw {
            let block = extract_block_4x4(img, bx, by);
            let mut alpha_bytes = [0u8; 8];
            for pair in 0..8 {
                let a0 = ((block[pair * 2][3] as u16 * 15 + 127) / 255) as u8;
                let a1 = ((block[pair * 2 + 1][3] as u16 * 15 + 127) / 255) as u8;
                alpha_bytes[pair] = (a0 & 0x0F) | ((a1 & 0x0F) << 4);
            }
            let color_bytes = encode_color_block_4color(&block);
            let off = bx * 16;
            row[off..off + 8].copy_from_slice(&alpha_bytes);
            row[off + 8..off + 16].copy_from_slice(&color_bytes);
        }
    };

    if bw * bh >= 64 && bh >= 4 {
        out.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(encode_row);
    } else {
        out.chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(encode_row);
    }

    out
}

/// Rayon-parallel DXT3 (BC2) decoder.
pub fn decode_dxt3(data: &[u8], width: u32, height: u32) -> AfResult<RgbaImageBuf> {
    validate_dimensions(width, height)?;
    let expected = AfPixelFormat::Dxt3.mip_byte_size(width, height);
    if data.len() < expected {
        return Err(AfError::parse(format!(
            "DXT3 buffer too short: got {} bytes, need {} for {}x{}",
            data.len(),
            expected,
            width,
            height
        )));
    }
    let bw = (width as usize).div_ceil(4);
    let bh = (height as usize).div_ceil(4);
    let out_len = checked_rgba_len(width, height)?;
    let mut out = vec![0u8; out_len];
    let w = width as usize;
    let h = height as usize;

    let strip_bytes = w * 4;
    let chunk_size = strip_bytes * 4;
    out.par_chunks_mut(chunk_size)
        .enumerate()
        .for_each(|(by, strip)| {
            if by >= bh {
                return;
            }
            for bx in 0..bw {
                let blk_off = (by * bw + bx) * 16;
                let a_blk = &data[blk_off..blk_off + 8];
                let c_blk: [u8; 8] = data[blk_off + 8..blk_off + 16].try_into().unwrap_or([0; 8]);
                let mut pixels = decode_color_block(&c_blk, false);
                for (i, px) in pixels.iter_mut().enumerate() {
                    let byte = a_blk[i / 2];
                    let nib = if i % 2 == 0 { byte & 0x0F } else { byte >> 4 };
                    px[3] = (nib << 4) | nib;
                }
                for py in 0..4 {
                    let y = by * 4 + py;
                    if y >= h {
                        break;
                    }
                    let row_off = py * strip_bytes;
                    for px in 0..4 {
                        let x = bx * 4 + px;
                        if x >= w {
                            break;
                        }
                        let dst = row_off + x * 4;
                        strip[dst..dst + 4].copy_from_slice(&pixels[py * 4 + px]);
                    }
                }
            }
        });

    Ok(RgbaImageBuf {
        width,
        height,
        data: out,
    })
}

/// Rayon-parallel DXT5 (BC3) encoder (16 bytes per 4x4 block: 8B interpolated alpha + 8B RGB).
pub fn encode_dxt5(img: &RgbaImageBuf) -> Vec<u8> {
    if img.width == 0 || img.height == 0 {
        return Vec::new();
    }
    let bw = (img.width as usize).div_ceil(4);
    let bh = (img.height as usize).div_ceil(4);
    let mut out = vec![0u8; bw * bh * 16];
    let row_bytes = bw * 16;

    let encode_row = |(by, row): (usize, &mut [u8])| {
        for bx in 0..bw {
            let block = extract_block_4x4(img, bx, by);
            let mut alphas = [0u8; 16];
            for (i, px) in block.iter().enumerate() {
                alphas[i] = px[3];
            }
            let alpha_bytes = encode_bc4_channel_block(&alphas);
            let color_bytes = encode_color_block_4color(&block);
            let off = bx * 16;
            row[off..off + 8].copy_from_slice(&alpha_bytes);
            row[off + 8..off + 16].copy_from_slice(&color_bytes);
        }
    };

    if bw * bh >= 64 && bh >= 4 {
        out.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(encode_row);
    } else {
        out.chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(encode_row);
    }

    out
}

/// Rayon-parallel DXT5 (BC3) decoder.
pub fn decode_dxt5(data: &[u8], width: u32, height: u32) -> AfResult<RgbaImageBuf> {
    validate_dimensions(width, height)?;
    let expected = AfPixelFormat::Dxt5.mip_byte_size(width, height);
    if data.len() < expected {
        return Err(AfError::parse(format!(
            "DXT5 buffer too short: got {} bytes, need {} for {}x{}",
            data.len(),
            expected,
            width,
            height
        )));
    }
    let bw = (width as usize).div_ceil(4);
    let bh = (height as usize).div_ceil(4);
    let out_len = checked_rgba_len(width, height)?;
    let mut out = vec![0u8; out_len];
    let w = width as usize;
    let h = height as usize;

    let strip_bytes = w * 4;
    let chunk_size = strip_bytes * 4;
    out.par_chunks_mut(chunk_size)
        .enumerate()
        .for_each(|(by, strip)| {
            if by >= bh {
                return;
            }
            for bx in 0..bw {
                let blk_off = (by * bw + bx) * 16;
                let a_blk: [u8; 8] = data[blk_off..blk_off + 8].try_into().unwrap_or([0; 8]);
                let c_blk: [u8; 8] = data[blk_off + 8..blk_off + 16].try_into().unwrap_or([0; 8]);
                let alphas = decode_bc4_channel_block(&a_blk);
                let mut pixels = decode_color_block(&c_blk, false);
                for i in 0..16 {
                    pixels[i][3] = alphas[i];
                }
                for py in 0..4 {
                    let y = by * 4 + py;
                    if y >= h {
                        break;
                    }
                    let row_off = py * strip_bytes;
                    for px in 0..4 {
                        let x = bx * 4 + px;
                        if x >= w {
                            break;
                        }
                        let dst = row_off + x * 4;
                        strip[dst..dst + 4].copy_from_slice(&pixels[py * 4 + px]);
                    }
                }
            }
        });

    Ok(RgbaImageBuf {
        width,
        height,
        data: out,
    })
}

/// Rayon-parallel BC5 (DXN / ATI2) encoder (16 bytes per 4x4 block: 8B Red + 8B Green).
pub fn encode_bc5(img: &RgbaImageBuf) -> Vec<u8> {
    if img.width == 0 || img.height == 0 {
        return Vec::new();
    }
    let bw = (img.width as usize).div_ceil(4);
    let bh = (img.height as usize).div_ceil(4);
    let mut out = vec![0u8; bw * bh * 16];
    let row_bytes = bw * 16;

    let encode_row = |(by, row): (usize, &mut [u8])| {
        for bx in 0..bw {
            let block = extract_block_4x4(img, bx, by);
            let mut reds = [0u8; 16];
            let mut greens = [0u8; 16];
            for (i, px) in block.iter().enumerate() {
                reds[i] = px[0];
                greens[i] = px[1];
            }
            let r_bytes = encode_bc4_channel_block(&reds);
            let g_bytes = encode_bc4_channel_block(&greens);
            let off = bx * 16;
            row[off..off + 8].copy_from_slice(&r_bytes);
            row[off + 8..off + 16].copy_from_slice(&g_bytes);
        }
    };

    if bw * bh >= 64 && bh >= 4 {
        out.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(encode_row);
    } else {
        out.chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(encode_row);
    }

    out
}

/// Rayon-parallel BC5 (DXN / ATI2) decoder.
/// Decodes R and G channels directly and reconstructs tangent-space unit-length Z in B (`A = 255`).
pub fn decode_bc5(data: &[u8], width: u32, height: u32) -> AfResult<RgbaImageBuf> {
    validate_dimensions(width, height)?;
    let expected = AfPixelFormat::Bc5.mip_byte_size(width, height);
    if data.len() < expected {
        return Err(AfError::parse(format!(
            "BC5 buffer too short: got {} bytes, need {} for {}x{}",
            data.len(),
            expected,
            width,
            height
        )));
    }
    let bw = (width as usize).div_ceil(4);
    let bh = (height as usize).div_ceil(4);
    let out_len = checked_rgba_len(width, height)?;
    let mut out = vec![0u8; out_len];
    let w = width as usize;
    let h = height as usize;

    let strip_bytes = w * 4;
    let chunk_size = strip_bytes * 4;
    out.par_chunks_mut(chunk_size)
        .enumerate()
        .for_each(|(by, strip)| {
            if by >= bh {
                return;
            }
            for bx in 0..bw {
                let blk_off = (by * bw + bx) * 16;
                let r_blk: [u8; 8] = data[blk_off..blk_off + 8].try_into().unwrap_or([0; 8]);
                let g_blk: [u8; 8] = data[blk_off + 8..blk_off + 16].try_into().unwrap_or([0; 8]);
                let reds = decode_bc4_channel_block(&r_blk);
                let greens = decode_bc4_channel_block(&g_blk);
                for py in 0..4 {
                    let y = by * 4 + py;
                    if y >= h {
                        break;
                    }
                    let row_off = py * strip_bytes;
                    for px in 0..4 {
                        let x = bx * 4 + px;
                        if x >= w {
                            break;
                        }
                        let i = py * 4 + px;
                        let r = reds[i];
                        let g = greens[i];
                        let nx = r as f32 / 255.0 * 2.0 - 1.0;
                        let ny = g as f32 / 255.0 * 2.0 - 1.0;
                        let nz = (1.0 - (nx * nx + ny * ny).min(1.0)).sqrt();
                        let b = ((nz * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
                        let dst = row_off + x * 4;
                        strip[dst] = r;
                        strip[dst + 1] = g;
                        strip[dst + 2] = b;
                        strip[dst + 3] = 255;
                    }
                }
            }
        });

    Ok(RgbaImageBuf {
        width,
        height,
        data: out,
    })
}

/// Encode RGBA8 to uncompressed BGRA8 (`IWI 0x01`).
pub fn encode_bgra8(img: &RgbaImageBuf) -> Vec<u8> {
    let mut out = vec![0u8; img.data.len()];
    out.par_chunks_exact_mut(4)
        .zip(img.data.par_chunks_exact(4))
        .for_each(|(dst, src)| {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        });
    out
}

/// Decode uncompressed BGRA8 (`IWI 0x01`) to RGBA8.
pub fn decode_bgra8(data: &[u8], width: u32, height: u32) -> AfResult<RgbaImageBuf> {
    validate_dimensions(width, height)?;
    let expected = AfPixelFormat::Bgra8.mip_byte_size(width, height);
    if data.len() < expected {
        return Err(AfError::parse("BGRA8 buffer too short"));
    }
    let mut out = vec![0u8; expected];
    out.par_chunks_exact_mut(4)
        .zip(data[..expected].par_chunks_exact(4))
        .for_each(|(dst, src)| {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        });
    Ok(RgbaImageBuf {
        width,
        height,
        data: out,
    })
}

/// Encode RGBA8 to uncompressed BGR8 (`IWI 0x02`).
pub fn encode_bgr8(img: &RgbaImageBuf) -> Vec<u8> {
    let px_count = (img.width as usize) * (img.height as usize);
    let mut out = vec![0u8; px_count * 3];
    out.par_chunks_exact_mut(3)
        .zip(img.data.par_chunks_exact(4))
        .for_each(|(dst, src)| {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
        });
    out
}

/// Decode uncompressed BGR8 (`IWI 0x02`) to RGBA8.
pub fn decode_bgr8(data: &[u8], width: u32, height: u32) -> AfResult<RgbaImageBuf> {
    validate_dimensions(width, height)?;
    let expected = AfPixelFormat::Bgr8.mip_byte_size(width, height);
    if data.len() < expected {
        return Err(AfError::parse("BGR8 buffer too short"));
    }
    let out_len = checked_rgba_len(width, height)?;
    let mut out = vec![0u8; out_len];
    out.par_chunks_exact_mut(4)
        .zip(data[..expected].par_chunks_exact(3))
        .for_each(|(dst, src)| {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        });
    Ok(RgbaImageBuf {
        width,
        height,
        data: out,
    })
}

/// Encode RGBA8 to uncompressed Luminance+Alpha LA8 (`IWI 0x03`).
pub fn encode_la8(img: &RgbaImageBuf) -> Vec<u8> {
    let px_count = (img.width as usize) * (img.height as usize);
    let mut out = vec![0u8; px_count * 2];
    out.par_chunks_exact_mut(2)
        .zip(img.data.par_chunks_exact(4))
        .for_each(|(dst, src)| {
            let luma = ((77 * src[0] as u32 + 150 * src[1] as u32 + 29 * src[2] as u32 + 128) >> 8)
                as u8;
            dst[0] = luma;
            dst[1] = src[3];
        });
    out
}

/// Decode uncompressed Luminance+Alpha LA8 (`IWI 0x03`) to RGBA8.
pub fn decode_la8(data: &[u8], width: u32, height: u32) -> AfResult<RgbaImageBuf> {
    validate_dimensions(width, height)?;
    let expected = AfPixelFormat::La8.mip_byte_size(width, height);
    if data.len() < expected {
        return Err(AfError::parse("LA8 buffer too short"));
    }
    let out_len = checked_rgba_len(width, height)?;
    let mut out = vec![0u8; out_len];
    out.par_chunks_exact_mut(4)
        .zip(data[..expected].par_chunks_exact(2))
        .for_each(|(dst, src)| {
            dst[0] = src[0];
            dst[1] = src[0];
            dst[2] = src[0];
            dst[3] = src[1];
        });
    Ok(RgbaImageBuf {
        width,
        height,
        data: out,
    })
}

/// Encode RGBA8 to uncompressed Luminance L8 (`IWI 0x04`).
pub fn encode_l8(img: &RgbaImageBuf) -> Vec<u8> {
    img.data
        .par_chunks_exact(4)
        .map(|src| {
            ((77 * src[0] as u32 + 150 * src[1] as u32 + 29 * src[2] as u32 + 128) >> 8) as u8
        })
        .collect()
}

/// Decode uncompressed Luminance L8 (`IWI 0x04`) to RGBA8.
pub fn decode_l8(data: &[u8], width: u32, height: u32) -> AfResult<RgbaImageBuf> {
    validate_dimensions(width, height)?;
    let expected = AfPixelFormat::L8.mip_byte_size(width, height);
    if data.len() < expected {
        return Err(AfError::parse("L8 buffer too short"));
    }
    let out_len = checked_rgba_len(width, height)?;
    let mut out = vec![0u8; out_len];
    out.par_chunks_exact_mut(4)
        .zip(data[..expected].par_iter())
        .for_each(|(dst, &l)| {
            dst[0] = l;
            dst[1] = l;
            dst[2] = l;
            dst[3] = 255;
        });
    Ok(RgbaImageBuf {
        width,
        height,
        data: out,
    })
}

/// Encode RGBA8 to uncompressed Alpha A8 (`IWI 0x05`).
pub fn encode_a8(img: &RgbaImageBuf) -> Vec<u8> {
    img.data.par_chunks_exact(4).map(|src| src[3]).collect()
}

/// Decode uncompressed Alpha A8 (`IWI 0x05`) to RGBA8.
pub fn decode_a8(data: &[u8], width: u32, height: u32) -> AfResult<RgbaImageBuf> {
    validate_dimensions(width, height)?;
    let expected = AfPixelFormat::A8.mip_byte_size(width, height);
    if data.len() < expected {
        return Err(AfError::parse("A8 buffer too short"));
    }
    let out_len = checked_rgba_len(width, height)?;
    let mut out = vec![0u8; out_len];
    out.par_chunks_exact_mut(4)
        .zip(data[..expected].par_iter())
        .for_each(|(dst, &a)| {
            dst[0] = 255;
            dst[1] = 255;
            dst[2] = 255;
            dst[3] = a;
        });
    Ok(RgbaImageBuf {
        width,
        height,
        data: out,
    })
}

/// Encode an RGBA image buffer into any supported `AfPixelFormat`.
pub fn encode_format(img: &RgbaImageBuf, format: AfPixelFormat) -> AfResult<Vec<u8>> {
    validate_dimensions(img.width, img.height)?;
    match format {
        AfPixelFormat::Bgra8 => Ok(encode_bgra8(img)),
        AfPixelFormat::Bgr8 => Ok(encode_bgr8(img)),
        AfPixelFormat::La8 => Ok(encode_la8(img)),
        AfPixelFormat::L8 => Ok(encode_l8(img)),
        AfPixelFormat::A8 => Ok(encode_a8(img)),
        AfPixelFormat::Dxt1 => Ok(encode_dxt1(img, true)),
        AfPixelFormat::Dxt3 => Ok(encode_dxt3(img)),
        AfPixelFormat::Dxt5 => Ok(encode_dxt5(img)),
        AfPixelFormat::Bc5 => Ok(encode_bc5(img)),
        AfPixelFormat::Rgba16F => Err(AfError::format(
            "Rgba16F encoding from 8-bit RgbaImageBuf is not supported",
        )),
    }
}

/// Decode a raw encoded mip level from any supported `AfPixelFormat` back to RGBA8.
pub fn decode_format(
    data: &[u8],
    width: u32,
    height: u32,
    format: AfPixelFormat,
) -> AfResult<RgbaImageBuf> {
    match format {
        AfPixelFormat::Bgra8 => decode_bgra8(data, width, height),
        AfPixelFormat::Bgr8 => decode_bgr8(data, width, height),
        AfPixelFormat::La8 => decode_la8(data, width, height),
        AfPixelFormat::L8 => decode_l8(data, width, height),
        AfPixelFormat::A8 => decode_a8(data, width, height),
        AfPixelFormat::Dxt1 => decode_dxt1(data, width, height),
        AfPixelFormat::Dxt3 => decode_dxt3(data, width, height),
        AfPixelFormat::Dxt5 => decode_dxt5(data, width, height),
        AfPixelFormat::Bc5 => decode_bc5(data, width, height),
        AfPixelFormat::Rgba16F => Err(AfError::format(
            "Rgba16F decoding to 8-bit RgbaImageBuf is not supported",
        )),
    }
}

/// Compute Peak Signal-to-Noise Ratio (PSNR in dB) across all RGBA channels.
/// Returns `f64::INFINITY` for exact bit-identical buffers and `0.0` on mismatched dimensions.
pub fn compute_psnr(orig: &RgbaImageBuf, recon: &RgbaImageBuf) -> f64 {
    if orig.width != recon.width
        || orig.height != recon.height
        || orig.data.len() != recon.data.len()
        || orig.data.is_empty()
    {
        return 0.0;
    }

    let chunk_sse = |(a_chunk, b_chunk): (&[u8], &[u8])| -> u64 {
        let mut acc = 0u32;
        for (&a, &b) in a_chunk.iter().zip(b_chunk.iter()) {
            let d = a as i32 - b as i32;
            acc += (d * d) as u32;
        }
        acc as u64
    };

    const CHUNK_LEN: usize = 4096;
    let sse: u64 = if orig.data.len() >= 262_144 {
        orig.data
            .par_chunks(CHUNK_LEN)
            .zip(recon.data.par_chunks(CHUNK_LEN))
            .map(chunk_sse)
            .sum()
    } else {
        orig.data
            .chunks(CHUNK_LEN)
            .zip(recon.data.chunks(CHUNK_LEN))
            .map(chunk_sse)
            .sum()
    };

    if sse == 0 {
        return f64::INFINITY;
    }

    let mse = sse as f64 / orig.data.len() as f64;
    10.0 * ((255.0 * 255.0) / mse).log10()
}

#[cfg(test)]
mod tests {
    use super::INV_SPAN_20;

    #[test]
    fn test_bc4_inv_span_20_exact_for_all_spans_and_samples() {
        for s in 1u32..=255 {
            let half = s >> 1;
            let inv = INV_SPAN_20[s as usize];
            for k in [5u32, 7u32] {
                for d in 0u32..=s {
                    let num = d * k + half;
                    let fast = (num * inv) >> 20;
                    let exact = num / s;
                    assert_eq!(
                        fast, exact,
                        "INV_SPAN_20 mismatch for span={s}, k={k}, d={d}"
                    );
                }
            }
        }
    }
}
