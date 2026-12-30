//! Tiny software rasterizer for menu-bar sparklines: a filled area chart
//! rendered into an RGBA buffer, handed to NSImage. The buffers are tiny
//! (menu bar height, a few hundred px wide), so a per-pixel span fill is
//! more than fast enough at the 1–2 s sample cadence.

/// Render a filled area sparkline.
///
/// * `values` — the series; the last entry sits at the right edge.
/// * `color` — (r, g, b, a), 0..1.
/// * `y_min`/`y_max` — vertical range the series is mapped to.
pub fn render_area(
    values: &[f32],
    width: u32,
    height: u32,
    color: [f32; 4],
    y_min: f32,
    y_max: f32,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut buf = vec![0u8; w * h * 4];
    if values.len() < 2 || w < 2 || h < 2 {
        return buf;
    }
    let range = (y_max - y_min).max(1e-6);

    let n = values.len();
    let xs: Vec<f32> = (0..n)
        .map(|i| i as f32 / (n - 1) as f32 * (w as f32 - 1.0))
        .collect();
    let ys: Vec<f32> = values
        .iter()
        .map(|v| {
            let clamped = v.clamp(y_min, y_max);
            (y_max - clamped) / range * (h as f32 - 1.0)
        })
        .collect();

    for px in 0..w {
        let curve = curve_y_at(px as f32, &xs, &ys).clamp(0.0, h as f32);
        let start_row = curve.floor() as usize;
        for py in start_row..h {
            let cov = if py == start_row {
                1.0 - (curve - py as f32)
            } else {
                1.0
            }
            .clamp(0.0, 1.0);
            if cov <= 0.0 {
                break;
            }
            // Vertical alpha fade toward the bottom — the iStat look.
            let fade = 1.0 - (py as f32 / h as f32) * 0.55;
            blend_px(&mut buf, w, px, py, color, cov * fade);
        }
    }
    buf
}

/// Render a vertical-bars mini chart (iStat's CPU status icon).
pub fn render_bars(
    values: &[f32],
    width: u32,
    height: u32,
    color: [f32; 4],
    y_max: f32,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut buf = vec![0u8; w * h * 4];
    if values.is_empty() || w < 2 || h < 2 {
        return buf;
    }
    let n = values.len().min(w);
    let gap = 1usize;
    let bar_w = (w - gap * (n - 1)) / n.max(1);
    if bar_w == 0 {
        return buf;
    }
    for i in 0..n {
        // Average the source series into this bucket.
        let start = i * values.len() / n;
        let end = (i + 1) * values.len() / n;
        let slice = &values[start..end.max(start + 1)];
        let v = slice.iter().sum::<f32>() / slice.len() as f32;
        let filled = ((v / y_max.max(1e-6)).clamp(0.0, 1.0) * h as f32).round().max(1.0) as usize;
        let x0 = i * (bar_w + gap);
        for x in x0..x0 + bar_w {
            for y in (h - filled)..h {
                blend_px(&mut buf, w, x, y, color, 1.0);
            }
        }
    }
    buf
}

/// Render a rounded horizontal fill bar (memory/disk status icons).
pub fn render_hbar(
    ratio: f32,
    width: u32,
    height: u32,
    color: [f32; 4],
    track: [f32; 4],
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut buf = vec![0u8; w * h * 4];
    if w < 2 || h < 2 {
        return buf;
    }
    let radius = h / 2;
    let inside = |x: usize, y: usize| -> bool {
        // Rounded ends: circle caps on left/right.
        let cy = (h - 1) as f32 / 2.0;
        if x < radius {
            let dx = radius as f32 - x as f32;
            let dy = cy - y as f32;
            dx * dx + dy * dy <= (radius * radius) as f32
        } else if x >= w - radius {
            let dx = x as f32 - (w - 1 - radius) as f32;
            let dy = cy - y as f32;
            dx * dx + dy * dy <= (radius * radius) as f32
        } else {
            true
        }
    };
    let filled_w = ((ratio.clamp(0.0, 1.0)) * w as f32).round() as usize;
    for y in 0..h {
        for x in 0..w {
            if !inside(x, y) {
                continue;
            }
            if x < filled_w {
                blend_px(&mut buf, w, x, y, color, 1.0);
            } else {
                blend_px(&mut buf, w, x, y, track, 0.9);
            }
        }
    }
    buf
}

/// Curve y (rows, downward) at fractional column `x`, interpolating segments.
fn curve_y_at(x: f32, xs: &[f32], ys: &[f32]) -> f32 {
    if x <= xs[0] {
        return ys[0];
    }
    let last = xs.len() - 1;
    if x >= xs[last] {
        return ys[last];
    }
    for i in 1..=last {
        if x < xs[i] {
            let t = (x - xs[i - 1]) / (xs[i] - xs[i - 1]).max(1e-6);
            return ys[i - 1] + (ys[i] - ys[i - 1]) * t;
        }
    }
    ys[last]
}

#[allow(clippy::too_many_arguments)]
fn blend_px(buf: &mut [u8], w: usize, x: usize, y: usize, color: [f32; 4], cov: f32) {
    let idx = (y * w + x) * 4;
    if idx + 3 >= buf.len() {
        return;
    }
    let alpha = (color[3] * cov).clamp(0.0, 1.0);
    let dst_a = buf[idx + 3] as f32 / 255.0;
    let out_a = alpha + dst_a * (1.0 - alpha);
    if out_a <= 0.0 {
        return;
    }
    for c in 0..3 {
        let src = color[c] * alpha * 255.0;
        let dst = buf[idx + c] as f32 * dst_a * (1.0 - alpha);
        buf[idx + c] = ((src + dst) / out_a).round().clamp(0.0, 255.0) as u8;
    }
    buf[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}
