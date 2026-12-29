//! 320x180 cover-derived mesh-gradient backdrop generator & cache for Liquid Glass.

use std::collections::HashMap;
use std::num::NonZeroUsize;

pub const MESH_WIDTH: u32 = 320;
pub const MESH_HEIGHT: u32 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MeshPalette {
    pub primary: [u8; 3],
    pub secondary: [u8; 3],
    pub tertiary: [u8; 3],
}

impl Default for MeshPalette {
    fn default() -> Self {
        Self {
            primary: [92, 22, 36],
            secondary: [38, 14, 24],
            tertiary: [18, 10, 14],
        }
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn relative_luminance(rgb: [u8; 3]) -> f32 {
    let r = srgb_to_linear(rgb[0] as f32 / 255.0);
    let g = srgb_to_linear(rgb[1] as f32 / 255.0);
    let b = srgb_to_linear(rgb[2] as f32 / 255.0);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub fn wcag_contrast(fg: [u8; 3], bg: [u8; 3]) -> f32 {
    let l1 = relative_luminance(fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// Clamp luminance to <= max_lum (e.g. 0.22), tame excess saturation, and blend with #4C0909 base.
fn clamp_and_harmonize_color(
    rgb: [u8; 3],
    max_lum: f32,
    base_mix: [u8; 3],
    mix_ratio: f32,
) -> [u8; 3] {
    let mut r = rgb[0] as f32;
    let mut g = rgb[1] as f32;
    let mut b = rgb[2] as f32;

    // Reduce extreme saturation slightly (12% toward channel mean)
    let mean = (r + g + b) / 3.0;
    r = r * 0.88 + mean * 0.12;
    g = g * 0.88 + mean * 0.12;
    b = b * 0.88 + mean * 0.12;

    // Blend with dark burgundy base (#000000 -> #4C0909)
    r = r * (1.0 - mix_ratio) + base_mix[0] as f32 * mix_ratio;
    g = g * (1.0 - mix_ratio) + base_mix[1] as f32 * mix_ratio;
    b = b * (1.0 - mix_ratio) + base_mix[2] as f32 * mix_ratio;

    // Scale down uniformly if relative luminance exceeds max_lum (0.22)
    let mut out = [
        r.clamp(0.0, 255.0) as u8,
        g.clamp(0.0, 255.0) as u8,
        b.clamp(0.0, 255.0) as u8,
    ];
    let lum = relative_luminance(out);
    if lum > max_lum && lum > 0.0001 {
        let scale = (max_lum / lum).powf(1.0 / 2.2);
        out = [
            (out[0] as f32 * scale).round().clamp(0.0, 255.0) as u8,
            (out[1] as f32 * scale).round().clamp(0.0, 255.0) as u8,
            (out[2] as f32 * scale).round().clamp(0.0, 255.0) as u8,
        ];
    }
    out
}

impl MeshPalette {
    /// Extract a subdued, harmonious 3-color palette from RGBA cover artwork,
    /// clamped to L <= 0.22 and harmonized with #000000 -> #4C0909.
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Self {
        let total = (width as usize).saturating_mul(height as usize);
        if total == 0 || rgba.len() < 4 {
            return Self::default();
        }
        let stride = (total / 256).max(1);
        let mut r_sum = 0.0_f32;
        let mut g_sum = 0.0_f32;
        let mut b_sum = 0.0_f32;
        let mut w_sum = 0.0_f32;
        let mut r_hi = 0.0_f32;
        let mut g_hi = 0.0_f32;
        let mut b_hi = 0.0_f32;
        let mut hi_w = 0.0_f32;

        for idx in (0..total).step_by(stride) {
            let off = idx * 4;
            if off + 3 >= rgba.len() {
                break;
            }
            let r = rgba[off] as f32;
            let g = rgba[off + 1] as f32;
            let b = rgba[off + 2] as f32;
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let sat = if max_c > 1.0 {
                (max_c - min_c) / max_c
            } else {
                0.0
            };
            let lum = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
            let weight = 0.25 + sat * 1.5;

            r_sum += r * weight;
            g_sum += g * weight;
            b_sum += b * weight;
            w_sum += weight;

            if sat > 0.20 && lum > 0.10 {
                let hw = sat * (1.0 - (lum - 0.5).abs());
                r_hi += r * hw;
                g_hi += g * hw;
                b_hi += b * hw;
                hi_w += hw;
            }
        }

        let avg = if w_sum > 0.0 {
            [
                (r_sum / w_sum).clamp(0.0, 255.0) as u8,
                (g_sum / w_sum).clamp(0.0, 255.0) as u8,
                (b_sum / w_sum).clamp(0.0, 255.0) as u8,
            ]
        } else {
            [76, 9, 9]
        };

        let hi = if hi_w > 0.0 {
            [
                (r_hi / hi_w).clamp(0.0, 255.0) as u8,
                (g_hi / hi_w).clamp(0.0, 255.0) as u8,
                (b_hi / hi_w).clamp(0.0, 255.0) as u8,
            ]
        } else {
            avg
        };

        // Harmonize lightly with #4C0909 / #000000 and clamp relative luminance <= 0.12
        let primary = clamp_and_harmonize_color(hi, 0.12, [76, 9, 9], 0.08);
        let secondary = clamp_and_harmonize_color(avg, 0.085, [42, 6, 8], 0.14);
        let tertiary = [14, 5, 8];

        Self {
            primary,
            secondary,
            tertiary,
        }
    }
}

/// Generate a smooth, banding-free 320x180 RGBA mesh-gradient buffer.
pub fn generate_mesh_rgba(palette: MeshPalette) -> Vec<u8> {
    let w = MESH_WIDTH as usize;
    let h = MESH_HEIGHT as usize;
    let mut out = vec![0u8; w * h * 4];

    let c0 = [
        palette.primary[0] as f32,
        palette.primary[1] as f32,
        palette.primary[2] as f32,
    ];
    let c1 = [
        palette.secondary[0] as f32,
        palette.secondary[1] as f32,
        palette.secondary[2] as f32,
    ];
    let c2 = [
        palette.tertiary[0] as f32,
        palette.tertiary[1] as f32,
        palette.tertiary[2] as f32,
    ];
    let base = [8.0_f32, 6.0_f32, 9.0_f32];

    for y in 0..h {
        let ny = y as f32 / (h - 1) as f32;
        for x in 0..w {
            let nx = x as f32 / (w - 1) as f32;

            // Three smooth radial mesh lobes (no sharp edges, no blotches)
            let d0 = ((nx - 0.22).powi(2) * 1.1 + (ny - 0.24).powi(2) * 1.4).sqrt();
            let d1 = ((nx - 0.80).powi(2) * 1.2 + (ny - 0.36).powi(2) * 1.3).sqrt();
            let d2 = ((nx - 0.48).powi(2) * 1.0 + (ny - 0.88).powi(2) * 1.4).sqrt();

            let w0 = (-d0 * d0 * 2.8).exp();
            let w1 = (-d1 * d1 * 2.6).exp();
            let w2 = (-d2 * d2 * 2.4).exp();
            let w_base = (1.0 - (w0 + w1 + w2).min(1.0)).max(0.15);
            let norm = w0 + w1 + w2 + w_base;

            // Deterministic subtle triangular dither (+/- 0.75 LSB) to prevent 8-bit banding
            let hash =
                ((x as u32).wrapping_mul(73856093) ^ (y as u32).wrapping_mul(19349663)) & 0xFF;
            let dither = (hash as f32 / 255.0 - 0.5) * 1.2;

            let r = ((c0[0] * w0 + c1[0] * w1 + c2[0] * w2 + base[0] * w_base) / norm + dither)
                .clamp(0.0, 255.0) as u8;
            let g = ((c0[1] * w0 + c1[1] * w1 + c2[1] * w2 + base[1] * w_base) / norm + dither)
                .clamp(0.0, 255.0) as u8;
            let b = ((c0[2] * w0 + c1[2] * w1 + c2[2] * w2 + base[2] * w_base) / norm + dither)
                .clamp(0.0, 255.0) as u8;

            let off = (y * w + x) * 4;
            out[off] = r;
            out[off + 1] = g;
            out[off + 2] = b;
            out[off + 3] = 255;
        }
    }
    out
}

pub fn mesh_to_slint_image(rgba: &[u8]) -> slint::Image {
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
        rgba,
        MESH_WIDTH,
        MESH_HEIGHT,
    );
    slint::Image::from_rgba8(buf)
}

/// Bounded per-track cache for 320x180 mesh backdrops.
pub struct MeshBackdropCache {
    entries: HashMap<String, Vec<u8>>,
    order: Vec<String>,
    cap: NonZeroUsize,
}

impl MeshBackdropCache {
    pub fn new(cap: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: Vec::new(),
            cap: NonZeroUsize::new(cap.max(1)).unwrap(),
        }
    }

    pub fn get_or_generate(&mut self, key: &str, palette: MeshPalette) -> slint::Image {
        if let Some(rgba) = self.entries.get(key) {
            return mesh_to_slint_image(rgba);
        }
        let rgba = generate_mesh_rgba(palette);
        if self.entries.len() >= self.cap.get()
            && let Some(oldest) = self.order.first().cloned()
        {
            self.order.remove(0);
            self.entries.remove(&oldest);
        }
        self.order.push(key.to_string());
        let img = mesh_to_slint_image(&rgba);
        self.entries.insert(key.to_string(), rgba);
        img
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blend_over(fg: [u8; 3], alpha: f32, bg: [u8; 3]) -> [u8; 3] {
        [
            (fg[0] as f32 * alpha + bg[0] as f32 * (1.0 - alpha)).round() as u8,
            (fg[1] as f32 * alpha + bg[1] as f32 * (1.0 - alpha)).round() as u8,
            (fg[2] as f32 * alpha + bg[2] as f32 * (1.0 - alpha)).round() as u8,
        ]
    }

    #[test]
    fn extreme_covers_maintain_wcag_aa_contrast_on_all_panels() {
        let covers: [(&str, [u8; 3]); 5] = [
            ("Putih (#FFFFFF)", [255, 255, 255]),
            ("Kuning (#FFE600)", [255, 230, 0]),
            ("Merah (#FF1A1A)", [255, 26, 26]),
            ("Biru Terang (#22AAFF)", [34, 170, 255]),
            ("Hitam Pekat (#000000)", [0, 0, 0]),
        ];

        let mut avg_colors: Vec<(&str, [f32; 3])> = Vec::new();
        for (name, rgb) in covers {
            let mut rgba = vec![0u8; 16 * 16 * 4];
            for px in rgba.chunks_exact_mut(4) {
                px[0] = rgb[0];
                px[1] = rgb[1];
                px[2] = rgb[2];
                px[3] = 255;
            }
            let pal = MeshPalette::from_rgba(16, 16, &rgba);
            assert!(
                relative_luminance(pal.primary) <= 0.22,
                "{name} primary luminance exceeded 0.22"
            );

            let mesh = generate_mesh_rgba(pal);
            let mut brightest = [0u8; 3];
            let mut max_lum = 0.0_f32;
            let (mut sr, mut sg, mut sb, mut cnt) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
            for px in mesh.chunks_exact(4) {
                let c = [px[0], px[1], px[2]];
                sr += c[0] as f32;
                sg += c[1] as f32;
                sb += c[2] as f32;
                cnt += 1.0;
                let l = relative_luminance(c);
                if l > max_lum {
                    max_lum = l;
                    brightest = c;
                }
            }
            avg_colors.push((name, [sr / cnt, sg / cnt, sb / cnt]));
            assert!(
                max_lum <= 0.12,
                "{name} brightest mesh pixel luminance {max_lum} > 0.12"
            );

            // Composite GlassPanel dark tint (rgba(12, 10, 14, 0.45)) over brightest mesh pixel
            let panel_bg = blend_over([12, 10, 14], 0.45, brightest);
            let primary_fg = [255, 255, 255];
            let secondary_fg = blend_over([255, 255, 255], 0.68, panel_bg);

            let c_root = wcag_contrast(primary_fg, brightest);
            let c_prim = wcag_contrast(primary_fg, panel_bg);
            let c_sec = wcag_contrast(secondary_fg, panel_bg);
            println!(
                "{name}: max_L={max_lum:.4}, root_primary={c_root:.2}:1, panel_primary={c_prim:.2}:1, panel_secondary={c_sec:.2}:1"
            );
            assert!(c_root >= 4.5, "{name} root contrast {c_root:.2} < 4.5");
            assert!(
                c_prim >= 7.0,
                "{name} panel primary contrast {c_prim:.2} < 7.0"
            );
            assert!(
                c_sec >= 4.5,
                "{name} panel secondary contrast {c_sec:.2} < 4.5"
            );
        }
        for i in 0..avg_colors.len() {
            for j in (i + 1)..avg_colors.len() {
                let (n1, a) = avg_colors[i];
                let (n2, b) = avg_colors[j];
                let drgb =
                    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
                println!("ΔRGB({n1} vs {n2}) = {drgb:.1}");
            }
        }

        // Export static 320x180 preview backdrops for slint-viewer ComponentDemoPage
        let assets_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("ui/ui/next/assets");
        let _ = std::fs::create_dir_all(&assets_dir);
        let variants: [(&str, [u8; 3]); 5] = [
            ("mesh_burgundy.png", [110, 22, 38]),
            ("mesh_red.png", [255, 26, 26]),
            ("mesh_blue.png", [34, 170, 255]),
            ("mesh_yellow.png", [255, 230, 0]),
            ("mesh_white.png", [255, 255, 255]),
        ];
        for (fname, rgb) in variants {
            let mut rgba = vec![0u8; 16 * 16 * 4];
            for px in rgba.chunks_exact_mut(4) {
                px[0] = rgb[0];
                px[1] = rgb[1];
                px[2] = rgb[2];
                px[3] = 255;
            }
            let pal = if fname == "mesh_burgundy.png" {
                MeshPalette::default()
            } else {
                MeshPalette::from_rgba(16, 16, &rgba)
            };
            let mesh = generate_mesh_rgba(pal);
            let img_buf: image::RgbaImage =
                image::ImageBuffer::from_raw(MESH_WIDTH, MESH_HEIGHT, mesh).unwrap();
            let _ = img_buf.save(assets_dir.join(fname));
        }
    }
}
