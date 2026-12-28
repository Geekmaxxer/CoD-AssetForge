use af_core::{AfError, AfResult};
use rayon::prelude::*;

use crate::pbr_baker::{validate_dimensions, RgbaImageBuf};

/// Compute an amplified RGB difference heatmap between two equal-sized images.
/// `gain` (e.g. `8.0`) amplifies subtle compression differences so visual inspection
/// immediately highlights block boundaries or channel drift.
pub fn compute_diff_heatmap(
    a: &RgbaImageBuf,
    b: &RgbaImageBuf,
    gain: f32,
) -> AfResult<RgbaImageBuf> {
    validate_dimensions(a.width, a.height)?;
    if a.width != b.width || a.height != b.height {
        return Err(AfError::validation(format!(
            "diff heatmap requires identical image sizes: {}x{} vs {}x{}",
            a.width, a.height, b.width, b.height
        )));
    }
    let scale = if gain.is_finite() && gain > 0.0 {
        gain
    } else {
        8.0
    };
    let mut out = vec![0u8; a.data.len()];
    out.par_chunks_exact_mut(4)
        .zip(a.data.par_chunks_exact(4).zip(b.data.par_chunks_exact(4)))
        .for_each(|(dst, (pa, pb))| {
            let dr = (pa[0] as f32 - pb[0] as f32).abs();
            let dg = (pa[1] as f32 - pb[1] as f32).abs();
            let db = (pa[2] as f32 - pb[2] as f32).abs();
            let mag = ((dr + dg + db) / 3.0) * scale / 255.0;
            let t = mag.clamp(0.0, 1.0);
            let rgb = heat_ramp(t);
            dst[0] = rgb[0];
            dst[1] = rgb[1];
            dst[2] = rgb[2];
            dst[3] = 255;
        });

    Ok(RgbaImageBuf {
        width: a.width,
        height: a.height,
        data: out,
    })
}

fn heat_ramp(t: f32) -> [u8; 3] {
    // 5-stop perceptual heat gradient: black -> blue -> cyan -> yellow -> red -> white
    let stops: &[(f32, [f32; 3])] = &[
        (0.0, [10.0, 14.0, 22.0]),
        (0.25, [25.0, 90.0, 210.0]),
        (0.5, [20.0, 220.0, 220.0]),
        (0.75, [250.0, 220.0, 30.0]),
        (0.92, [245.0, 45.0, 25.0]),
        (1.0, [255.0, 255.0, 255.0]),
    ];
    for pair in stops.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if t <= t1 {
            let f = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
            return [
                (c0[0] + (c1[0] - c0[0]) * f).round() as u8,
                (c0[1] + (c1[1] - c0[1]) * f).round() as u8,
                (c0[2] + (c1[2] - c0[2]) * f).round() as u8,
            ];
        }
    }
    [255, 255, 255]
}

/// Extract a single RGBA channel (`0=R, 1=G, 2=B, 3=A`) into a grayscale RGBA preview image.
pub fn extract_channel_preview(img: &RgbaImageBuf, channel: usize) -> RgbaImageBuf {
    let ch = channel.min(3);
    let mut out = vec![0u8; img.data.len()];
    out.par_chunks_exact_mut(4)
        .zip(img.data.par_chunks_exact(4))
        .for_each(|(dst, src)| {
            let v = src[ch];
            dst[0] = v;
            dst[1] = v;
            dst[2] = v;
            dst[3] = 255;
        });
    RgbaImageBuf {
        width: img.width,
        height: img.height,
        data: out,
    }
}

/// Render a clean labeled multi-panel QA contact sheet with a dark title bar,
/// panel headers, crisp built-in 5x7 bitmap labels, and uniform framed cells.
pub fn render_pbr_contact_sheet(
    title: &str,
    panels: &[(&str, &RgbaImageBuf)],
) -> AfResult<RgbaImageBuf> {
    if panels.is_empty() {
        return Err(AfError::invalid_input(
            "render_pbr_contact_sheet requires at least one panel",
        ));
    }

    for &(_, img) in panels {
        validate_dimensions(img.width, img.height)?;
    }

    let cols = panels.len().min(4) as u32;
    let rows = (panels.len() as u32).div_ceil(cols);

    let max_panel_dim = panels
        .iter()
        .map(|(_, img)| img.width.max(img.height))
        .max()
        .unwrap_or(256);
    let cell_size = max_panel_dim.clamp(128, 384);

    let pad = 16u32;
    let title_bar_h = 44u32;
    let label_bar_h = 26u32;
    let border = 1u32;
    let cell_total_w = cell_size + border * 2;
    let cell_total_h = label_bar_h + cell_size + border * 2;

    let sheet_w = pad + cols * (cell_total_w + pad);
    let sheet_h = title_bar_h + pad + rows * (cell_total_h + pad);

    let bg = [18u8, 22, 30, 255];
    let title_bg = [28u8, 36, 50, 255];
    let label_bg = [34u8, 43, 60, 255];
    let border_col = [68u8, 84, 112, 255];
    let text_col = [238u8, 244, 252, 255];
    let subtext_col = [168u8, 186, 212, 255];
    let checker_a = [26u8, 30, 38, 255];
    let checker_b = [36u8, 42, 54, 255];

    let mut canvas = RgbaImageBuf::filled(sheet_w, sheet_h, bg)?;

    // Top title banner.
    fill_rect(&mut canvas, 0, 0, sheet_w, title_bar_h, title_bg);
    fill_rect(&mut canvas, 0, title_bar_h - 1, sheet_w, 1, border_col);
    draw_text_5x7(&mut canvas, pad, 14, title, 2, text_col);

    for (idx, &(label, img)) in panels.iter().enumerate() {
        let col = (idx as u32) % cols;
        let row = (idx as u32) / cols;
        let cx = pad + col * (cell_total_w + pad);
        let cy = title_bar_h + pad + row * (cell_total_h + pad);

        // Outer border + header bar.
        fill_rect(&mut canvas, cx, cy, cell_total_w, cell_total_h, border_col);
        fill_rect(
            &mut canvas,
            cx + border,
            cy + border,
            cell_size,
            label_bar_h - border,
            label_bg,
        );

        let full_label = format!("{label} ({}x{})", img.width, img.height);
        draw_text_5x7(&mut canvas, cx + border + 6, cy + 9, &full_label, 1, text_col);

        // Checkerboard backing behind panel image to make alpha cutouts visible.
        let img_x0 = cx + border;
        let img_y0 = cy + label_bar_h;
        for py in 0..cell_size {
            for px in 0..cell_size {
                let c = if ((px / 8) + (py / 8)) % 2 == 0 {
                    checker_a
                } else {
                    checker_b
                };
                canvas.set_pixel(img_x0 + px, img_y0 + py, c);
            }
        }

        // Fit panel inside cell preserving aspect ratio.
        let scale = (cell_size as f32 / img.width.max(img.height) as f32).min(1.0);
        let draw_w = ((img.width as f32 * scale).round() as u32).clamp(1, cell_size);
        let draw_h = ((img.height as f32 * scale).round() as u32).clamp(1, cell_size);
        let scaled = if draw_w == img.width && draw_h == img.height {
            img.clone()
        } else {
            img.resize_bilinear(draw_w, draw_h)?
        };

        let off_x = img_x0 + (cell_size - draw_w) / 2;
        let off_y = img_y0 + (cell_size - draw_h) / 2;
        for py in 0..draw_h {
            for px in 0..draw_w {
                let fg = scaled.pixel(px, py);
                let bg_px = canvas.pixel(off_x + px, off_y + py);
                let a = fg[3] as u32;
                let inv_a = 255 - a;
                let blended = [
                    ((fg[0] as u32 * a + bg_px[0] as u32 * inv_a + 127) / 255) as u8,
                    ((fg[1] as u32 * a + bg_px[1] as u32 * inv_a + 127) / 255) as u8,
                    ((fg[2] as u32 * a + bg_px[2] as u32 * inv_a + 127) / 255) as u8,
                    255,
                ];
                canvas.set_pixel(off_x + px, off_y + py, blended);
            }
        }

        // Small footer tag if aspect ratio left bottom padding.
        if draw_h + 12 <= cell_size {
            draw_text_5x7(
                &mut canvas,
                img_x0 + 4,
                img_y0 + cell_size - 10,
                "QA",
                1,
                subtext_col,
            );
        }
    }

    Ok(canvas)
}

fn fill_rect(canvas: &mut RgbaImageBuf, x0: u32, y0: u32, w: u32, h: u32, rgba: [u8; 4]) {
    let x1 = x0.saturating_add(w).min(canvas.width);
    let y1 = y0.saturating_add(h).min(canvas.height);
    for y in y0..y1 {
        for x in x0..x1 {
            canvas.set_pixel(x, y, rgba);
        }
    }
}

/// Render crisp ASCII text using a built-in 5x7 monochrome bitmap font.
fn draw_text_5x7(
    canvas: &mut RgbaImageBuf,
    x0: u32,
    y0: u32,
    text: &str,
    scale: u32,
    rgba: [u8; 4],
) {
    let s = scale.max(1);
    let mut cx = x0;
    for ch in text.chars() {
        let glyph = glyph_5x7(ch.to_ascii_uppercase());
        for (row, &bits) in glyph.iter().enumerate() {
            for col in 0..5u32 {
                if (bits & (1 << (4 - col))) != 0 {
                    fill_rect(
                        canvas,
                        cx + col * s,
                        y0 + row as u32 * s,
                        s,
                        s,
                        rgba,
                    );
                }
            }
        }
        cx = cx.saturating_add(6 * s);
        if cx >= canvas.width {
            break;
        }
    }
}

const fn glyph_5x7(c: char) -> [u8; 7] {
    match c {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x02, 0x04, 0x04, 0x00, 0x04],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x0E, 0x11, 0x02, 0x04, 0x04, 0x00, 0x04],
    }
}
