//! Pure-Rust PCM audio lip-sync analyzer producing [`sylphira::LipSync`].

use sylphira::LipSync;

/// Configuration for [`AudioLipSyncAnalyzer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioLipSyncConfig {
    /// Input audio sample rate in Hz (default `48_000`).
    pub sample_rate_hz: u32,
    /// RMS noise gate threshold below which mouth openness is `0.0` (default `0.015`).
    pub noise_floor: f32,
    /// RMS level mapped to full mouth openness `1.0` (default `0.25`).
    pub full_scale_rms: f32,
    /// Exponential attack time constant in seconds (default `0.04`).
    pub attack_seconds: f32,
    /// Exponential release time constant in seconds (default `0.14`).
    pub release_seconds: f32,
    /// Exponential smoothing time constant for vowel form in seconds (default `0.08`).
    pub form_smoothing_seconds: f32,
}

impl Default for AudioLipSyncConfig {
    fn default() -> Self {
        Self {
            sample_rate_hz: 48_000,
            noise_floor: 0.015,
            full_scale_rms: 0.25,
            attack_seconds: 0.04,
            release_seconds: 0.14,
            form_smoothing_seconds: 0.08,
        }
    }
}

/// Real-time pure-Rust audio analyzer converting PCM `f32` or `i16` buffers
/// into smoothed [`LipSync`] `{ open, form }` values.
#[derive(Clone, Debug)]
pub struct AudioLipSyncAnalyzer {
    config: AudioLipSyncConfig,
    current: LipSync,
}

impl Default for AudioLipSyncAnalyzer {
    fn default() -> Self {
        Self::new(48_000)
    }
}

impl AudioLipSyncAnalyzer {
    pub fn new(sample_rate_hz: u32) -> Self {
        Self::with_config(AudioLipSyncConfig {
            sample_rate_hz: sample_rate_hz.max(1_000),
            ..AudioLipSyncConfig::default()
        })
    }

    pub fn with_config(mut config: AudioLipSyncConfig) -> Self {
        config.sample_rate_hz = config.sample_rate_hz.max(1_000);
        if !config.noise_floor.is_finite() || config.noise_floor < 0.0 {
            config.noise_floor = 0.015;
        }
        if !config.full_scale_rms.is_finite() || config.full_scale_rms <= config.noise_floor {
            config.full_scale_rms = config.noise_floor + 0.1;
        }
        Self {
            config,
            current: LipSync::default(),
        }
    }

    pub fn config(&self) -> AudioLipSyncConfig {
        self.config
    }

    pub fn current(&self) -> LipSync {
        self.current
    }

    pub fn reset(&mut self) {
        self.current = LipSync::default();
    }

    /// Analyzes normalized mono PCM `f32` samples (safely clamping clipping
    /// and ignoring non-finite samples) and returns the smoothed [`LipSync`].
    pub fn analyze_f32(&mut self, samples: &[f32]) -> LipSync {
        if samples.is_empty() {
            return self.current;
        }
        let mut sum_sq = 0.0_f64;
        let mut valid_count = 0usize;
        let mut zero_crossings = 0usize;
        let mut prev_sample = 0.0_f32;
        let mut has_prev = false;

        let mut prev_raw = 0.0_f32;
        let mut prev_hp = 0.0_f32;
        let mut low_energy = 0.0_f64;
        let mut high_energy = 0.0_f64;

        for &raw in samples {
            if !raw.is_finite() {
                continue;
            }
            let s = raw.clamp(-1.0, 1.0);
            sum_sq += f64::from(s) * f64::from(s);
            valid_count += 1;

            if has_prev {
                if (prev_sample >= 0.0 && s < 0.0) || (prev_sample < 0.0 && s >= 0.0) {
                    zero_crossings += 1;
                }
                let hp = 0.5 * (prev_hp + s - prev_raw);
                let lp = s - hp;
                high_energy += f64::from(hp) * f64::from(hp);
                low_energy += f64::from(lp) * f64::from(lp);
                prev_hp = hp;
            }
            prev_raw = s;
            prev_sample = s;
            has_prev = true;
        }

        let dt = (samples.len() as f32) / (self.config.sample_rate_hz as f32);
        if valid_count == 0 {
            return self.step_targets(0.0, 0.0, dt);
        }

        let rms = (sum_sq / valid_count as f64).sqrt() as f32;
        let (target_open, target_form) = if rms <= self.config.noise_floor {
            (0.0, 0.0)
        } else {
            let norm = (rms - self.config.noise_floor)
                / (self.config.full_scale_rms - self.config.noise_floor);
            let open = norm.clamp(0.0, 1.0).powf(0.8);

            // Estimate speech brightness from zero-crossing rate (Hz) + high/low band ratio.
            let zcr_hz = if valid_count > 1 {
                let dur = valid_count as f32 / self.config.sample_rate_hz as f32;
                (zero_crossings as f32) / (2.0 * dur)
            } else {
                0.0
            };
            // Typical voiced vowels span ~250 Hz (dark "oo") to ~2500+ Hz (bright "ee").
            let zcr_score = ((zcr_hz - 750.0) / 1000.0).clamp(-1.0, 1.0);
            let total_band = low_energy + high_energy;
            let tilt_score = if total_band > 1e-12 {
                (((high_energy - low_energy) / total_band) as f32 * 1.5).clamp(-1.0, 1.0)
            } else {
                0.0
            };
            let form = (0.65 * zcr_score + 0.35 * tilt_score).clamp(-1.0, 1.0);
            (open, form)
        };

        self.step_targets(target_open, target_form, dt)
    }

    /// Analyzes signed 16-bit PCM samples and returns the smoothed [`LipSync`].
    pub fn analyze_i16(&mut self, samples: &[i16]) -> LipSync {
        if samples.is_empty() {
            return self.current;
        }
        let converted: Vec<f32> = samples
            .iter()
            .map(|&s| (f32::from(s) / 32768.0).clamp(-1.0, 1.0))
            .collect();
        self.analyze_f32(&converted)
    }

    fn step_targets(&mut self, target_open: f32, target_form: f32, dt: f32) -> LipSync {
        let tau_open = if target_open >= self.current.open {
            self.config.attack_seconds
        } else {
            self.config.release_seconds
        };
        let next_open = damp(self.current.open, target_open, tau_open, dt);
        let next_form = damp(
            self.current.form,
            target_form,
            self.config.form_smoothing_seconds,
            dt,
        );
        self.current = LipSync::new(next_open, next_form);
        self.current
    }
}

fn damp(current: f32, target: f32, tau: f32, dt: f32) -> f32 {
    if !dt.is_finite() || dt <= 0.0 {
        return current;
    }
    if !tau.is_finite() || tau <= 0.0 || dt >= 12.0 * tau {
        return target;
    }
    let alpha = 1.0 - (-dt / tau).exp();
    current + (target - current) * alpha
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    fn sine_wave(freq_hz: f32, amp: f32, sample_rate: u32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| amp * (TAU * freq_hz * (i as f32 / sample_rate as f32)).sin())
            .collect()
    }

    #[test]
    fn silence_stays_closed_and_speech_opens_and_distinguishes_brightness() {
        let mut analyzer = AudioLipSyncAnalyzer::new(48_000);
        // Empty slice is a no-op.
        assert_eq!(analyzer.analyze_f32(&[]), LipSync::default());

        // Low-level noise below noise gate stays closed.
        let quiet = vec![0.002_f32; 960];
        let out_quiet = analyzer.analyze_f32(&quiet);
        assert_eq!(out_quiet.open, 0.0);

        // Loud low-frequency tone ("oo") opens mouth with negative/darker form.
        let low_tone = sine_wave(250.0, 0.5, 48_000, 2400);
        let mut out_low = LipSync::default();
        for _ in 0..4 {
            out_low = analyzer.analyze_f32(&low_tone);
        }
        assert!(out_low.open > 0.7);
        assert!(out_low.form < -0.2);

        // Loud high-frequency tone ("ee"/sibilant) opens mouth with positive/brighter form.
        analyzer.reset();
        let high_tone = sine_wave(2400.0, 0.5, 48_000, 2400);
        let mut out_high = LipSync::default();
        for _ in 0..4 {
            out_high = analyzer.analyze_f32(&high_tone);
        }
        assert!(out_high.open > 0.7);
        assert!(out_high.form > 0.2);

        // Silence afterwards smoothly decays toward 0.0.
        let silence = vec![0.0_f32; 960];
        let decay = analyzer.analyze_f32(&silence);
        assert!(decay.open < out_high.open && decay.open > 0.1);
    }

    #[test]
    fn handles_i16_clipping_and_nan_samples_safely() {
        let mut analyzer = AudioLipSyncAnalyzer::new(48_000);
        let samples_i16: Vec<i16> = (0..2400)
            .map(|i| if i % 2 == 0 { i16::MAX } else { i16::MIN })
            .collect();
        let res_i16 = analyzer.analyze_i16(&samples_i16);
        assert!(res_i16.open.is_finite() && res_i16.open > 0.5);
        assert!(res_i16.form.is_finite());

        // All-NaN buffer must not emit NaN and must decay cleanly.
        let nans = vec![f32::NAN; 2400];
        let res_nan = analyzer.analyze_f32(&nans);
        assert!(res_nan.open.is_finite());
        assert!(res_nan.form.is_finite());
        assert!(res_nan.open < res_i16.open);

        // Clipping floats (> 1.0) are clamped safely to [0, 1].
        let clipped = vec![5.0_f32; 2400];
        let res_clip = analyzer.analyze_f32(&clipped);
        assert!((0.0..=1.0).contains(&res_clip.open));
    }
}
