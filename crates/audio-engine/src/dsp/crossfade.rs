use std::f32::consts::FRAC_PI_2;

/// Equal-power crossfade configuration (disabled by default; bypassed in BitPerfect mode).
#[derive(Debug, Clone, PartialEq)]
pub struct CrossfadeConfig {
    pub enabled: bool,
    /// Crossfade duration in seconds (`1.0..=12.0`).
    pub duration_secs: f32,
}

impl Default for CrossfadeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            duration_secs: 4.0,
        }
    }
}

/// Equal-power `(fade_out_gain, fade_in_gain)` at normalized progress `t in 0.0..=1.0`.
///
/// Uses `cos(t * pi/2)` / `sin(t * pi/2)` so perceived loudness stays constant (`cos^2 + sin^2 == 1`).
pub fn equal_power_gains(t: f32) -> (f32, f32) {
    let clamped = t.clamp(0.0, 1.0);
    let angle = clamped * FRAC_PI_2;
    (angle.cos(), angle.sin())
}

/// Mix `outgoing` and `incoming` interleaved `f32` slices into `out` over an equal-power crossfade.
pub fn mix_crossfade_f32(
    outgoing: &[f32],
    incoming: &[f32],
    out: &mut [f32],
    channels: usize,
    start_t: f32,
    end_t: f32,
) {
    let ch = channels.max(1);
    let frames = out.len() / ch;
    for f in 0..frames {
        let frac = if frames <= 1 {
            1.0
        } else {
            f as f32 / (frames - 1) as f32
        };
        let t = start_t + frac * (end_t - start_t);
        let (g_out, g_in) = equal_power_gains(t);
        let base = f * ch;
        for c in 0..ch {
            let o = outgoing.get(base + c).copied().unwrap_or(0.0);
            let i = incoming.get(base + c).copied().unwrap_or(0.0);
            out[base + c] = (o * g_out + i * g_in).clamp(-1.0, 1.0);
        }
    }
}
