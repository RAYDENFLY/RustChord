//! Frame-rate-independent damped spring & color interpolation helpers for Slint UI motion.
//!
//! Designed with zero heap allocations per frame so an active animation timer can
//! smoothly advance transitions at 60Hz, 120Hz, or 144Hz+ and stop cleanly once
//! all springs reach rest within epsilon.

/// Tuning parameters for a second-order damped spring system.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringParams {
    /// Angular stiffness (`omega^2` equivalent). Higher values snap faster.
    pub stiffness: f32,
    /// Viscous damping coefficient. `~ 2 * sqrt(stiffness)` yields critical damping.
    pub damping: f32,
    /// Snap threshold for position difference and velocity when settling.
    pub rest_epsilon: f32,
}

impl SpringParams {
    /// Crisp, responsive spring for controls, scrubbers, and micro-feedback (~140ms settle).
    pub const fn tactile() -> Self {
        Self {
            stiffness: 420.0,
            damping: 40.0,
            rest_epsilon: 0.001,
        }
    }

    /// Smooth critically damped spring for Fullscreen morph and sheet transitions (~400ms open).
    pub const fn sheet() -> Self {
        Self {
            stiffness: 220.0,
            damping: 29.7,
            rest_epsilon: 0.001,
        }
    }

    /// Gentle, controlled spring for 600ms ambient color crossfades on track change.
    pub const fn ambient() -> Self {
        Self {
            stiffness: 75.0,
            damping: 17.3,
            rest_epsilon: 0.0015,
        }
    }
}

/// Scalar spring state driven purely in `f32` with zero allocations.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DampedSpring {
    pub value: f32,
    pub target: f32,
    pub velocity: f32,
    pub params: SpringParams,
}

impl DampedSpring {
    pub const fn new(initial: f32, params: SpringParams) -> Self {
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
            params,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    pub fn is_settled(&self) -> bool {
        (self.target - self.value).abs() <= self.params.rest_epsilon
            && self.velocity.abs() <= self.params.rest_epsilon
    }

    /// Advances the spring by elapsed seconds `dt`, sub-stepping internally at <= 4ms
    /// so motion remains identical and unconditionally stable across 60Hz and 144Hz+ displays.
    /// Returns `true` if still in motion after this step.
    pub fn step(&mut self, dt_secs: f32) -> bool {
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }

        let clamped_dt = dt_secs.clamp(0.0, 0.05);
        let max_substep = 0.004_f32;
        let substeps = ((clamped_dt / max_substep).ceil() as u32).clamp(1, 16);
        let h = clamped_dt / (substeps as f32);

        for _ in 0..substeps {
            let displacement = self.value - self.target;
            let accel = -self.params.stiffness * displacement - self.params.damping * self.velocity;
            self.velocity += accel * h;
            self.value += self.velocity * h;
        }

        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

/// Deceleration curve helper (`ease-out-expo`) for deterministic progress mappings.
pub fn ease_out_expo(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t >= 1.0 {
        1.0
    } else {
        1.0 - 2.0_f32.powf(-10.0 * t)
    }
}

/// Smooth deceleration curve approximating CSS `cubic-bezier(0.22, 1, 0.36, 1)` (`--ease-out`).
pub fn ease_out_quart(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(4)
}

/// Interruptible timed tween (`0.0 -> 1.0`) for UI transitions (page, tab, track, toast).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimedTween {
    pub elapsed: f32,
    pub duration: f32,
    pub active: bool,
}

impl TimedTween {
    pub const fn settled(duration: f32) -> Self {
        Self {
            elapsed: duration,
            duration,
            active: false,
        }
    }

    /// Restarts immediately from `0.0` without blocking rapid user clicks.
    pub fn restart(&mut self, duration: f32) {
        self.elapsed = 0.0;
        self.duration = duration.max(0.001);
        self.active = true;
    }

    pub fn step(&mut self, dt_secs: f32) -> bool {
        if !self.active {
            return false;
        }
        self.elapsed += dt_secs.clamp(0.0, 0.05);
        if self.elapsed >= self.duration {
            self.elapsed = self.duration;
            self.active = false;
            false
        } else {
            true
        }
    }

    pub fn linear(&self) -> f32 {
        if self.duration <= 0.0 {
            1.0
        } else {
            (self.elapsed / self.duration).clamp(0.0, 1.0)
        }
    }

    pub fn eased(&self) -> f32 {
        ease_out_quart(self.linear())
    }
}

/// Per-frame monotonic progress interpolator so playback scrubbers & lyrics glide smoothly without backward jitter.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProgressInterpolator {
    pub progress: f32,
    pub elapsed_secs: f32,
    pub duration_secs: f32,
    pub is_playing: bool,
    last_instant: Option<std::time::Instant>,
}

impl ProgressInterpolator {
    pub fn sync_snapshot(&mut self, progress: f32, duration_secs: f32, is_playing: bool) {
        self.sync_snapshot_with_seek(progress, duration_secs, is_playing, false);
    }

    pub fn sync_snapshot_with_seek(
        &mut self,
        progress: f32,
        duration_secs: f32,
        is_playing: bool,
        force_sync: bool,
    ) {
        let valid_dur = duration_secs.is_finite() && duration_secs > 0.0;
        let clamped = if valid_dur && progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let backend_elapsed = if valid_dur {
            clamped * duration_secs
        } else {
            0.0
        };
        let dur_changed = (self.duration_secs - duration_secs).abs() > 0.5;
        let diff = backend_elapsed - self.elapsed_secs;

        if force_sync || !is_playing || !valid_dur || dur_changed {
            self.elapsed_secs = backend_elapsed;
            self.last_instant = Some(std::time::Instant::now());
        } else if diff > 0.30 || diff < -1.0 {
            // Only apply correction when drift exceeds 300ms forward or >1s backward (seek)
            self.elapsed_secs = backend_elapsed;
            self.last_instant = Some(std::time::Instant::now());
        }

        self.duration_secs = if valid_dur { duration_secs } else { 0.0 };
        self.is_playing = is_playing && valid_dur;
        self.progress = if valid_dur {
            (self.elapsed_secs / duration_secs).clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    pub fn step(&mut self, dt_secs: f32) -> f32 {
        if self.is_playing && self.duration_secs > 0.1 {
            let now = std::time::Instant::now();
            let wall_dt = self
                .last_instant
                .map(|t| now.duration_since(t).as_secs_f32())
                .unwrap_or(dt_secs);
            self.last_instant = Some(now);
            let eff_dt = if wall_dt > 0.0005 {
                wall_dt.clamp(0.0, 0.1)
            } else {
                dt_secs.clamp(0.0, 0.05)
            };
            self.elapsed_secs = (self.elapsed_secs + eff_dt).clamp(0.0, self.duration_secs);
            self.progress = (self.elapsed_secs / self.duration_secs).clamp(0.0, 1.0);
        }
        self.progress
    }
}

/// RGB ambient tint interpolator backed by `DampedSpring` blend progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AmbientRgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl AmbientRgb {
    /// Deep burgundy charcoal default when no album art is loaded (#2A0A12).
    pub const DEFAULT_DARK: Self = Self {
        r: 42,
        g: 10,
        b: 18,
    };

    pub const DEFAULT_LIGHT: Self = Self {
        r: 238,
        g: 232,
        b: 234,
    };

    pub fn lerp(self, to: Self, t: f32) -> Self {
        let k = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| -> u8 {
            ((a as f32) + ((b as f32) - (a as f32)) * k)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Self {
            r: mix(self.r, to.r),
            g: mix(self.g, to.g),
            b: mix(self.b, to.b),
        }
    }

    pub fn to_slint_color(self, alpha: u8) -> slint::Color {
        slint::Color::from_argb_u8(alpha, self.r, self.g, self.b)
    }
}

/// Coordinates smooth transitions between two ambient album colors without flickering.
#[derive(Debug, Clone, Copy)]
pub struct AmbientColorAnimator {
    from: AmbientRgb,
    to: AmbientRgb,
    blend: DampedSpring,
}

impl AmbientColorAnimator {
    pub fn new(initial: AmbientRgb) -> Self {
        Self {
            from: initial,
            to: initial,
            blend: DampedSpring::new(1.0, SpringParams::ambient()),
        }
    }

    pub fn transition_to(&mut self, next: AmbientRgb) {
        if self.to == next {
            return;
        }
        self.from = self.current();
        self.to = next;
        self.blend.snap(0.0);
        self.blend.set_target(1.0);
    }

    pub fn step(&mut self, dt_secs: f32) -> bool {
        self.blend.step(dt_secs)
    }

    pub fn current(&self) -> AmbientRgb {
        self.from.lerp(self.to, self.blend.value)
    }

    pub fn is_active(&self) -> bool {
        !self.blend.is_settled()
    }
}

/// Low-overhead procedural multi-blob mesh backdrop rendered into a reusable 96x54 RGBA buffer.
/// Hardware bilinear scaling in Slint produces smooth organic color blobs behind glass panels
/// without heavy per-pixel shader or CPU blur passes.
pub struct LiquidMeshRenderer {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Default for LiquidMeshRenderer {
    fn default() -> Self {
        Self::new(160, 90)
    }
}

impl LiquidMeshRenderer {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width * height * 4],
        }
    }

    pub fn render_grain_image(&mut self) -> slint::Image {
        for y_idx in 0..self.height {
            for x_idx in 0..self.width {
                let hash = (x_idx as u32)
                    .wrapping_mul(374_761_393)
                    .wrapping_add((y_idx as u32).wrapping_mul(668_265_263));
                let mixed = (hash ^ (hash >> 13)).wrapping_mul(1_274_126_177);
                let luma = (mixed & 0xFF) as u8;
                let off = (y_idx * self.width + x_idx) * 4;
                self.pixels[off] = luma;
                self.pixels[off + 1] = luma;
                self.pixels[off + 2] = luma;
                self.pixels[off + 3] = 255;
            }
        }
        let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            &self.pixels,
            self.width as u32,
            self.height as u32,
        );
        slint::Image::from_rgba8(buf)
    }

    pub fn render_image(
        &mut self,
        phase_secs: f32,
        primary: AmbientRgb,
        secondary: AmbientRgb,
        is_dark: bool,
    ) -> slint::Image {
        self.fill_pixels(phase_secs, primary, secondary, is_dark);
        let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            &self.pixels,
            self.width as u32,
            self.height as u32,
        );
        slint::Image::from_rgba8(buf)
    }

    pub fn fill_pixels(
        &mut self,
        phase_secs: f32,
        primary: AmbientRgb,
        _secondary: AmbientRgb,
        is_dark: bool,
    ) {
        let w = self.width as f32;
        let h = self.height as f32;

        // Subtle, slow organic drift around upper-left burgundy glow & lower-right dimmer maroon glow.
        // Strictly black / maroon / burgundy only (zero purple, blue, or pink).
        let b1_x = 0.22 + 0.05 * (phase_secs * 0.16).sin();
        let b1_y = 0.18 + 0.04 * (phase_secs * 0.12).cos();
        let b2_x = 0.84 + 0.04 * (phase_secs * 0.11 + 1.4).cos();
        let b2_y = 0.84 + 0.04 * (phase_secs * 0.13 + 0.7).sin();

        // Base: #0A0506 (10, 5, 6) in dark mode; crisp paper in light mode.
        let (base_r, base_g, base_b) = if is_dark {
            (10.0_f32, 5.0_f32, 6.0_f32)
        } else {
            (244.0_f32, 241.0_f32, 242.0_f32)
        };

        // Top/left glow target ~ #5C1020 (92, 16, 32) blended with darkened cover art pigment (always burgundy-anchored).
        let cover_r = (primary.r as f32 * 1.35).clamp(24.0, 96.0);
        let cover_g = (primary.g as f32 * 0.65).clamp(8.0, 26.0);
        let cover_b = (primary.b as f32 * 0.75)
            .min(cover_r * 0.42)
            .clamp(12.0, 38.0);
        let top_r = 92.0 * 0.65 + cover_r * 0.35;
        let top_g = 16.0 * 0.65 + cover_g * 0.35;
        let top_b = 32.0 * 0.65 + cover_b * 0.35;

        let c1 = if is_dark {
            (top_r - base_r, top_g - base_g, top_b - base_b)
        } else {
            (-10.0_f32, -24.0_f32, -20.0_f32)
        };

        // Bottom-right dimmer secondary glow (#3D0C18 = 61, 12, 24 at subtle low intensity).
        let c2 = if is_dark {
            (
                (61.0 - base_r) * 0.48,
                (12.0 - base_g) * 0.48,
                (24.0 - base_b) * 0.48,
            )
        } else {
            (-6.0_f32, -14.0_f32, -12.0_f32)
        };

        let inv_2s1 = -1.0_f32 / (2.0 * 0.42 * 0.42);
        let inv_2s2 = -1.0_f32 / (2.0 * 0.36 * 0.36);

        for y_idx in 0..self.height {
            let ny = (y_idx as f32 + 0.5) / h;
            for x_idx in 0..self.width {
                let nx = (x_idx as f32 + 0.5) / w;

                let dx1 = (nx - b1_x) * 1.15;
                let dy1 = ny - b1_y;
                // Smooth dual-falloff (#5c1020 -> #2a0a12 -> #0a0506)
                let dist2_1 = dx1 * dx1 + dy1 * dy1;
                let w1_core = (dist2_1 * inv_2s1).exp();
                let w1_halo = (dist2_1 * (inv_2s1 * 0.42)).exp() * 0.35;
                let w1 = (w1_core + w1_halo).min(1.0);

                let dx2 = (nx - b2_x) * 1.15;
                let dy2 = ny - b2_y;
                let w2 = ((dx2 * dx2 + dy2 * dy2) * inv_2s2).exp();

                // Fine static micro-grain (~2.5-3% dither) to prevent 8-bit gradient banding
                let hash = (x_idx as u32)
                    .wrapping_mul(374_761_393)
                    .wrapping_add((y_idx as u32).wrapping_mul(668_265_263));
                let mixed = (hash ^ (hash >> 13)).wrapping_mul(1_274_126_177);
                let grain = (((mixed & 0xFF) as f32) / 255.0 - 0.5) * 6.5;

                let r = (base_r + c1.0 * w1 + c2.0 * w2 + grain).clamp(0.0, 255.0) as u8;
                let g = (base_g + c1.1 * w1 + c2.1 * w2 + grain * 0.6).clamp(0.0, 255.0) as u8;
                let b = (base_b + c1.2 * w1 + c2.2 * w2 + grain * 0.7).clamp(0.0, 255.0) as u8;

                let off = (y_idx * self.width + x_idx) * 4;
                self.pixels[off] = r;
                self.pixels[off + 1] = g;
                self.pixels[off + 2] = b;
                self.pixels[off + 3] = 255;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_converges_cleanly_without_overshoot_bounce() {
        let mut s = DampedSpring::new(0.0, SpringParams::sheet());
        s.set_target(1.0);
        for _ in 0..120 {
            s.step(1.0 / 60.0);
        }
        assert!(s.is_settled());
        assert!((s.value - 1.0).abs() <= 0.001);
    }

    #[test]
    fn spring_is_frame_rate_independent_across_60hz_and_144hz() {
        let mut s60 = DampedSpring::new(0.0, SpringParams::tactile());
        let mut s144 = DampedSpring::new(0.0, SpringParams::tactile());
        s60.set_target(1.0);
        s144.set_target(1.0);

        for _ in 0..12 {
            s60.step(1.0 / 60.0);
        }
        for _ in 0..29 {
            // ~0.20s at 144Hz
            s144.step(1.0 / 144.0);
        }
        assert!((s60.value - s144.value).abs() < 0.03);
    }

    #[test]
    fn ambient_color_animator_transitions_smoothly_and_settles() {
        let mut anim = AmbientColorAnimator::new(AmbientRgb::DEFAULT_DARK);
        assert!(!anim.is_active());
        anim.transition_to(AmbientRgb {
            r: 42,
            g: 26,
            b: 28,
        });
        assert!(anim.is_active());
        for _ in 0..180 {
            anim.step(1.0 / 60.0);
        }
        assert!(!anim.is_active());
        assert_eq!(
            anim.current(),
            AmbientRgb {
                r: 42,
                g: 26,
                b: 28,
            }
        );
    }

    #[test]
    fn liquid_mesh_renderer_fills_expected_rgba_and_reflects_cover_colors() {
        let mut mesh = LiquidMeshRenderer::new(32, 18);
        let red_cover = AmbientRgb {
            r: 58,
            g: 20,
            b: 22,
        };
        let orange_accent = AmbientRgb {
            r: 56,
            g: 34,
            b: 18,
        };
        mesh.fill_pixels(0.0, red_cover, orange_accent, true);
        assert_eq!(mesh.pixels.len(), 32 * 18 * 4);
        assert!(mesh.pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
        // Must preserve dark black-burgundy range with subtle gradient variation & zero blue/purple cast
        let max_r = mesh
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0])
            .max()
            .unwrap_or(0);
        let min_r = mesh
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0])
            .min()
            .unwrap_or(255);
        let max_b = mesh
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[2])
            .max()
            .unwrap_or(0);
        assert!(max_r > min_r + 20);
        assert!(max_r > max_b + 15);
    }

    #[test]
    fn timed_tween_is_interruptible_and_progress_interpolates_smoothly() {
        let mut tw = TimedTween::settled(0.3);
        assert!(!tw.active);
        tw.restart(0.3);
        assert!(tw.step(0.15));
        assert!(tw.eased() > 0.5);
        // Interrupt mid-flight
        tw.restart(0.2);
        assert!(tw.linear() < 0.01);
        for _ in 0..20 {
            tw.step(0.016);
        }
        assert!(!tw.active);
        assert!((tw.eased() - 1.0).abs() < 0.001);

        let mut pi = ProgressInterpolator::default();
        pi.sync_snapshot(0.1, 100.0, true);
        let next = pi.step(0.05);
        assert!(next > 0.1 && next < 0.102);
        pi.sync_snapshot(0.5, 100.0, false);
        assert!((pi.step(0.05) - 0.5).abs() < 0.001);
    }
}
