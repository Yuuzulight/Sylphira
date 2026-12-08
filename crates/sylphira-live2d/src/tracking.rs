//! Live face/head tracking state, filtering, calibration, loss recovery,
//! and pure-Rust packet decoders (OSC/VMC, iFacialMocap UDP, JSON UDP).

use std::f32::consts::PI;
use std::fmt;

use serde::Deserialize;

use crate::animation::ParameterPose;
use crate::playback::TrackingInputs;
use crate::vtube::VtubeParameterMapping;

/// Maximum accepted UDP tracking payload size (64 KiB).
pub const MAX_TRACKING_PACKET_BYTES: usize = 65_536;
const MAX_OSC_BUNDLE_DEPTH: usize = 8;

/// Errors returned by tracking packet decoders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrackingError {
    EmptyPacket,
    OversizedPacket,
    InvalidUtf8,
    MalformedOsc(&'static str),
    MalformedIfacialMocap(&'static str),
    MalformedJson,
}

impl fmt::Display for TrackingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPacket => f.write_str("tracking packet is empty"),
            Self::OversizedPacket => f.write_str("tracking packet exceeds size limit"),
            Self::InvalidUtf8 => f.write_str("tracking packet is not valid UTF-8"),
            Self::MalformedOsc(msg) => write!(f, "malformed OSC/VMC packet: {msg}"),
            Self::MalformedIfacialMocap(msg) => {
                write!(f, "malformed iFacialMocap packet: {msg}")
            }
            Self::MalformedJson => f.write_str("malformed JSON tracking packet"),
        }
    }
}

impl std::error::Error for TrackingError {}

/// Normalized live tracking snapshot before Cubism parameter mapping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackingFrame {
    /// Head yaw in degrees (`ParamAngleX`).
    pub head_yaw: f32,
    /// Head pitch in degrees (`ParamAngleY`).
    pub head_pitch: f32,
    /// Head roll in degrees (`ParamAngleZ`).
    pub head_roll: f32,
    /// Body yaw/tilt in degrees (`ParamBodyAngleX`).
    pub body_angle: f32,
    /// Horizontal gaze in `[-1.0, 1.0]` (`ParamEyeBallX`).
    pub gaze_x: f32,
    /// Vertical gaze in `[-1.0, 1.0]` (`ParamEyeBallY`).
    pub gaze_y: f32,
    /// Left eye openness in `[0.0, 1.0]` (`ParamEyeLOpen`).
    pub eye_left_open: f32,
    /// Right eye openness in `[0.0, 1.0]` (`ParamEyeROpen`).
    pub eye_right_open: f32,
    /// Left eyebrow vertical position in `[-1.0, 1.0]` (`ParamBrowLY`).
    pub brow_left_y: f32,
    /// Right eyebrow vertical position in `[-1.0, 1.0]` (`ParamBrowRY`).
    pub brow_right_y: f32,
    /// Left eyebrow form in `[-1.0, 1.0]` (`ParamBrowLForm`).
    pub brow_left_form: f32,
    /// Right eyebrow form in `[-1.0, 1.0]` (`ParamBrowRForm`).
    pub brow_right_form: f32,
    /// Mouth openness in `[0.0, 1.0]` (`ParamMouthOpenY`).
    pub mouth_open: f32,
    /// Mouth form in `[-1.0, 1.0]` (`ParamMouthForm`).
    pub mouth_form: f32,
    /// Cheek / smile intensity in `[0.0, 1.0]` (`ParamCheek`).
    pub cheek: f32,
}

impl Default for TrackingFrame {
    fn default() -> Self {
        Self::neutral()
    }
}

impl TrackingFrame {
    /// Neutral resting face with eyes open (`1.0`) and all offsets zeroed.
    pub const fn neutral() -> Self {
        Self {
            head_yaw: 0.0,
            head_pitch: 0.0,
            head_roll: 0.0,
            body_angle: 0.0,
            gaze_x: 0.0,
            gaze_y: 0.0,
            eye_left_open: 1.0,
            eye_right_open: 1.0,
            brow_left_y: 0.0,
            brow_right_y: 0.0,
            brow_left_form: 0.0,
            brow_right_form: 0.0,
            mouth_open: 0.0,
            mouth_form: 0.0,
            cheek: 0.0,
        }
    }

    /// Replaces any non-finite (`NaN`/`Inf`) fields with neutral defaults and
    /// clamps each channel to safe bounds.
    pub fn sanitized(self) -> Self {
        let clean = |v: f32, default: f32, lo: f32, hi: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                default
            }
        };
        Self {
            head_yaw: clean(self.head_yaw, 0.0, -90.0, 90.0),
            head_pitch: clean(self.head_pitch, 0.0, -90.0, 90.0),
            head_roll: clean(self.head_roll, 0.0, -90.0, 90.0),
            body_angle: clean(self.body_angle, 0.0, -45.0, 45.0),
            gaze_x: clean(self.gaze_x, 0.0, -1.0, 1.0),
            gaze_y: clean(self.gaze_y, 0.0, -1.0, 1.0),
            eye_left_open: clean(self.eye_left_open, 1.0, 0.0, 1.0),
            eye_right_open: clean(self.eye_right_open, 1.0, 0.0, 1.0),
            brow_left_y: clean(self.brow_left_y, 0.0, -1.0, 1.0),
            brow_right_y: clean(self.brow_right_y, 0.0, -1.0, 1.0),
            brow_left_form: clean(self.brow_left_form, 0.0, -1.0, 1.0),
            brow_right_form: clean(self.brow_right_form, 0.0, -1.0, 1.0),
            mouth_open: clean(self.mouth_open, 0.0, 0.0, 1.0),
            mouth_form: clean(self.mouth_form, 0.0, -1.0, 1.0),
            cheek: clean(self.cheek, 0.0, 0.0, 1.0),
        }
    }
}

/// Per-channel scale and clamping range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelConfig {
    pub scale: f32,
    pub min: f32,
    pub max: f32,
}

impl ChannelConfig {
    pub const fn new(scale: f32, min: f32, max: f32) -> Self {
        Self { scale, min, max }
    }

    fn apply(self, value: f32) -> f32 {
        let scale = if self.scale.is_finite() {
            self.scale
        } else {
            1.0
        };
        let lo = if self.min.is_finite() {
            self.min
        } else {
            -f32::MAX
        };
        let hi = if self.max.is_finite() {
            self.max.max(lo)
        } else {
            f32::MAX
        };
        let scaled = value * scale;
        if scaled.is_finite() {
            scaled.clamp(lo, hi)
        } else {
            0.0_f32.clamp(lo, hi)
        }
    }
}

/// Configuration for [`TrackingController`].
#[derive(Clone, Debug, PartialEq)]
pub struct TrackingConfig {
    /// Minimum One-Euro cutoff frequency in Hz (lower = smoother when still).
    pub min_cutoff: f32,
    /// One-Euro speed coefficient (higher = less lag during fast motion).
    pub beta: f32,
    /// Derivative cutoff frequency in Hz for One-Euro speed estimation.
    pub d_cutoff: f32,
    /// Seconds without a new tracking packet before weight begins decaying.
    pub loss_timeout_seconds: f32,
    /// Seconds to smoothly decay tracking weight to `0.0` after loss.
    pub loss_fade_seconds: f32,
    /// Seconds to smoothly ramp tracking weight back up to `1.0` on reconnect.
    pub reconnect_fade_seconds: f32,
    pub head_yaw: ChannelConfig,
    pub head_pitch: ChannelConfig,
    pub head_roll: ChannelConfig,
    pub body_angle: ChannelConfig,
    pub gaze_x: ChannelConfig,
    pub gaze_y: ChannelConfig,
    pub eye_left_open: ChannelConfig,
    pub eye_right_open: ChannelConfig,
    pub brow_left_y: ChannelConfig,
    pub brow_right_y: ChannelConfig,
    pub brow_left_form: ChannelConfig,
    pub brow_right_form: ChannelConfig,
    pub mouth_open: ChannelConfig,
    pub mouth_form: ChannelConfig,
    pub cheek: ChannelConfig,
}

impl Default for TrackingConfig {
    fn default() -> Self {
        Self {
            min_cutoff: 1.5,
            beta: 0.08,
            d_cutoff: 1.0,
            loss_timeout_seconds: 0.6,
            loss_fade_seconds: 0.5,
            reconnect_fade_seconds: 0.25,
            head_yaw: ChannelConfig::new(1.0, -30.0, 30.0),
            head_pitch: ChannelConfig::new(1.0, -30.0, 30.0),
            head_roll: ChannelConfig::new(1.0, -30.0, 30.0),
            body_angle: ChannelConfig::new(1.0, -10.0, 10.0),
            gaze_x: ChannelConfig::new(1.0, -1.0, 1.0),
            gaze_y: ChannelConfig::new(1.0, -1.0, 1.0),
            eye_left_open: ChannelConfig::new(1.0, 0.0, 1.0),
            eye_right_open: ChannelConfig::new(1.0, 0.0, 1.0),
            brow_left_y: ChannelConfig::new(1.0, -1.0, 1.0),
            brow_right_y: ChannelConfig::new(1.0, -1.0, 1.0),
            brow_left_form: ChannelConfig::new(1.0, -1.0, 1.0),
            brow_right_form: ChannelConfig::new(1.0, -1.0, 1.0),
            mouth_open: ChannelConfig::new(1.0, 0.0, 1.0),
            mouth_form: ChannelConfig::new(1.0, -1.0, 1.0),
            cheek: ChannelConfig::new(1.0, 0.0, 1.0),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct OneEuroFilter {
    initialized: bool,
    x_prev: f32,
    dx_prev: f32,
}

impl OneEuroFilter {
    fn alpha(cutoff_hz: f32, dt: f32) -> f32 {
        let cutoff = cutoff_hz.max(1e-4);
        let tau = 1.0 / (2.0 * PI * cutoff);
        1.0 / (1.0 + tau / dt)
    }

    fn reset(&mut self, value: f32) {
        self.initialized = true;
        self.x_prev = value;
        self.dx_prev = 0.0;
    }

    fn clear(&mut self) {
        self.initialized = false;
        self.x_prev = 0.0;
        self.dx_prev = 0.0;
    }

    fn filter(&mut self, value: f32, dt: f32, min_cutoff: f32, beta: f32, d_cutoff: f32) -> f32 {
        if !value.is_finite() {
            return self.x_prev;
        }
        if !self.initialized {
            self.reset(value);
            return value;
        }
        if !dt.is_finite() || dt <= 0.0 {
            return self.x_prev;
        }
        let dx = (value - self.x_prev) / dt;
        let a_d = Self::alpha(d_cutoff, dt);
        let edx = self.dx_prev + a_d * (dx - self.dx_prev);
        let cutoff = min_cutoff.max(1e-4) + beta.max(0.0) * edx.abs();
        let a = Self::alpha(cutoff, dt);
        let filtered = self.x_prev + a * (value - self.x_prev);
        self.x_prev = filtered;
        self.dx_prev = edx;
        filtered
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct CalibrationBaseline {
    head_yaw: f32,
    head_pitch: f32,
    head_roll: f32,
    body_angle: f32,
    gaze_x: f32,
    gaze_y: f32,
}

impl CalibrationBaseline {
    fn from_frame(frame: &TrackingFrame) -> Self {
        let clean = frame.sanitized();
        Self {
            head_yaw: clean.head_yaw,
            head_pitch: clean.head_pitch,
            head_roll: clean.head_roll,
            body_angle: clean.body_angle,
            gaze_x: clean.gaze_x,
            gaze_y: clean.gaze_y,
        }
    }

    fn apply(self, frame: TrackingFrame) -> TrackingFrame {
        let mut out = frame.sanitized();
        out.head_yaw -= self.head_yaw;
        out.head_pitch -= self.head_pitch;
        out.head_roll -= self.head_roll;
        out.body_angle -= self.body_angle;
        out.gaze_x = (out.gaze_x - self.gaze_x).clamp(-1.0, 1.0);
        out.gaze_y = (out.gaze_y - self.gaze_y).clamp(-1.0, 1.0);
        out
    }
}

/// Stateful face/head tracking controller with baseline calibration, One-Euro
/// smoothing, per-channel scaling/clamping, and smooth loss/reconnect recovery.
#[derive(Clone, Debug)]
pub struct TrackingController {
    config: TrackingConfig,
    baseline: CalibrationBaseline,
    latest_raw: Option<TrackingFrame>,
    filtered: TrackingFrame,
    filters: [OneEuroFilter; 15],
    vtube_mappings: Vec<VtubeParameterMapping>,
    has_received_frame: bool,
    time_since_last_frame: f32,
    weight: f32,
    needs_filter_prime: bool,
}

impl Default for TrackingController {
    fn default() -> Self {
        Self::new()
    }
}

impl TrackingController {
    pub fn new() -> Self {
        Self::with_config(TrackingConfig::default())
    }

    pub fn with_config(config: TrackingConfig) -> Self {
        Self {
            config,
            baseline: CalibrationBaseline::default(),
            latest_raw: None,
            filtered: TrackingFrame::neutral(),
            filters: [OneEuroFilter::default(); 15],
            vtube_mappings: Vec::new(),
            has_received_frame: false,
            time_since_last_frame: 0.0,
            weight: 0.0,
            needs_filter_prime: true,
        }
    }

    pub fn config(&self) -> &TrackingConfig {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut TrackingConfig {
        &mut self.config
    }

    /// Configures VTube Studio parameter mappings used by [`to_tracking_inputs`](Self::to_tracking_inputs).
    pub fn set_vtube_mappings(&mut self, mappings: Vec<VtubeParameterMapping>) {
        self.vtube_mappings = mappings;
    }

    /// Returns the active VTube Studio parameter mappings, if any.
    pub fn vtube_mappings(&self) -> &[VtubeParameterMapping] {
        &self.vtube_mappings
    }

    /// Updates One-Euro smoothing parameters (`min_cutoff` in Hz, `beta` speed factor).
    pub fn set_smoothing(&mut self, min_cutoff: f32, beta: f32) {
        if min_cutoff.is_finite() && min_cutoff > 0.0 {
            self.config.min_cutoff = min_cutoff;
        }
        if beta.is_finite() && beta >= 0.0 {
            self.config.beta = beta;
        }
    }

    /// Stores `baseline` as the neutral reference offset for head pose and gaze.
    pub fn calibrate(&mut self, baseline: &TrackingFrame) {
        self.baseline = CalibrationBaseline::from_frame(baseline);
        self.needs_filter_prime = true;
    }

    /// Calibrates using the most recently received raw tracking frame, if any.
    pub fn calibrate_current(&mut self) -> bool {
        let Some(frame) = self.latest_raw else {
            return false;
        };
        self.calibrate(&frame);
        true
    }

    /// Clears stored calibration offsets.
    pub fn clear_calibration(&mut self) {
        self.baseline = CalibrationBaseline::default();
        self.needs_filter_prime = true;
    }

    /// Feeds a new tracking frame into the controller, resetting the loss timer.
    pub fn push_frame(&mut self, frame: TrackingFrame) {
        self.latest_raw = Some(frame.sanitized());
        self.has_received_frame = true;
        self.time_since_last_frame = 0.0;
        if self.weight <= 1e-4 {
            self.needs_filter_prime = true;
        }
    }

    /// Advances smoothing filters and loss/reconnect weight transitions by `dt_seconds`.
    pub fn step(&mut self, dt_seconds: f32) {
        let dt = if dt_seconds.is_finite() && dt_seconds > 0.0 {
            dt_seconds
        } else {
            0.0
        };

        if !self.has_received_frame {
            self.weight = 0.0;
            return;
        }

        self.time_since_last_frame += dt;
        let active = self.time_since_last_frame <= self.config.loss_timeout_seconds.max(0.0);

        if active {
            if self.config.reconnect_fade_seconds <= 0.0 {
                self.weight = 1.0;
            } else {
                self.weight = (self.weight + dt / self.config.reconnect_fade_seconds).min(1.0);
            }
        } else if self.config.loss_fade_seconds <= 0.0 {
            self.weight = 0.0;
        } else {
            self.weight = (self.weight - dt / self.config.loss_fade_seconds).max(0.0);
        }

        if let Some(raw) = self.latest_raw {
            let calibrated = self.baseline.apply(raw);
            let values = frame_to_array(calibrated);
            let mut out = [0.0_f32; 15];
            if self.needs_filter_prime {
                for (i, &v) in values.iter().enumerate() {
                    self.filters[i].reset(v);
                    out[i] = v;
                }
                self.needs_filter_prime = false;
            } else {
                for (i, &v) in values.iter().enumerate() {
                    out[i] = self.filters[i].filter(
                        v,
                        dt,
                        self.config.min_cutoff,
                        self.config.beta,
                        self.config.d_cutoff,
                    );
                }
            }
            self.filtered = self.apply_channel_configs(array_to_frame(out));
        }

        if !active && self.weight <= 1e-6 {
            self.weight = 0.0;
            self.needs_filter_prime = true;
        }
    }

    /// Returns whether tracking is currently within `loss_timeout_seconds`.
    pub fn is_tracking_active(&self) -> bool {
        self.has_received_frame
            && self.time_since_last_frame <= self.config.loss_timeout_seconds.max(0.0)
    }

    /// Current blend weight in `[0.0, 1.0]` (`0.0` when lost, ramping to `1.0` when active).
    pub fn weight(&self) -> f32 {
        self.weight
    }

    /// Seconds elapsed since the last [`push_frame`](Self::push_frame).
    pub fn time_since_last_frame(&self) -> f32 {
        self.time_since_last_frame
    }

    /// Current smoothed, calibrated, scaled, and clamped tracking frame.
    pub fn current_frame(&self) -> TrackingFrame {
        self.filtered
    }

    /// Resets dynamic state while keeping configuration and calibration.
    pub fn reset(&mut self) {
        self.latest_raw = None;
        self.filtered = TrackingFrame::neutral();
        for f in &mut self.filters {
            f.clear();
        }
        self.has_received_frame = false;
        self.time_since_last_frame = 0.0;
        self.weight = 0.0;
        self.needs_filter_prime = true;
    }

    /// Converts current controller state into [`TrackingInputs`] for `Live2dPlayer::set_tracking`.
    pub fn to_tracking_inputs(&self) -> TrackingInputs {
        let mut params = ParameterPose::new();
        let f = self.filtered;
        if !self.vtube_mappings.is_empty() {
            for mapping in &self.vtube_mappings {
                if mapping.output_live2d.is_empty() {
                    continue;
                }
                if let Some(raw) = vtube_input_value(&f, &mapping.input) {
                    params.insert(mapping.output_live2d.clone(), mapping.map_value(raw));
                }
            }
            return TrackingInputs::new(params).with_weight(self.weight);
        }
        params.insert("ParamAngleX".into(), f.head_yaw);
        params.insert("ParamAngleY".into(), f.head_pitch);
        params.insert("ParamAngleZ".into(), f.head_roll);
        params.insert("ParamBodyAngleX".into(), f.body_angle);
        params.insert("ParamEyeBallX".into(), f.gaze_x);
        params.insert("ParamEyeBallY".into(), f.gaze_y);
        params.insert("ParamEyeLOpen".into(), f.eye_left_open);
        params.insert("ParamEyeROpen".into(), f.eye_right_open);
        params.insert("ParamBrowLY".into(), f.brow_left_y);
        params.insert("ParamBrowRY".into(), f.brow_right_y);
        params.insert("ParamBrowLForm".into(), f.brow_left_form);
        params.insert("ParamBrowRForm".into(), f.brow_right_form);
        params.insert("ParamMouthOpenY".into(), f.mouth_open);
        params.insert("ParamMouthForm".into(), f.mouth_form);
        params.insert("ParamCheek".into(), f.cheek);
        TrackingInputs::new(params).with_weight(self.weight)
    }

    fn apply_channel_configs(&self, f: TrackingFrame) -> TrackingFrame {
        TrackingFrame {
            head_yaw: self.config.head_yaw.apply(f.head_yaw),
            head_pitch: self.config.head_pitch.apply(f.head_pitch),
            head_roll: self.config.head_roll.apply(f.head_roll),
            body_angle: self.config.body_angle.apply(f.body_angle),
            gaze_x: self.config.gaze_x.apply(f.gaze_x),
            gaze_y: self.config.gaze_y.apply(f.gaze_y),
            eye_left_open: self.config.eye_left_open.apply(f.eye_left_open),
            eye_right_open: self.config.eye_right_open.apply(f.eye_right_open),
            brow_left_y: self.config.brow_left_y.apply(f.brow_left_y),
            brow_right_y: self.config.brow_right_y.apply(f.brow_right_y),
            brow_left_form: self.config.brow_left_form.apply(f.brow_left_form),
            brow_right_form: self.config.brow_right_form.apply(f.brow_right_form),
            mouth_open: self.config.mouth_open.apply(f.mouth_open),
            mouth_form: self.config.mouth_form.apply(f.mouth_form),
            cheek: self.config.cheek.apply(f.cheek),
        }
    }
}

fn vtube_input_value(f: &TrackingFrame, input: &str) -> Option<f32> {
    match input {
        "FaceAngleX" => Some(f.head_yaw),
        "FaceAngleY" => Some(f.head_pitch),
        "FaceAngleZ" => Some(f.head_roll),
        "FacePositionX" => Some(f.body_angle),
        "FacePositionY" | "FacePositionZ" => Some(0.0),
        "EyeOpenLeft" => Some(f.eye_left_open),
        "EyeOpenRight" => Some(f.eye_right_open),
        "EyeLeftX" | "EyeRightX" => Some(f.gaze_x),
        "EyeLeftY" | "EyeRightY" => Some(f.gaze_y),
        "MouthOpen" | "JawOpen" => Some(f.mouth_open),
        "MouthSmile" => Some((f.mouth_form + 1.0) * 0.5),
        "Brows" => Some(((f.brow_left_y + f.brow_right_y) * 0.5 + 1.0) * 0.5),
        "BrowLeftY" => Some(f.brow_left_y),
        "BrowRightY" => Some(f.brow_right_y),
        "CheekPuff" => Some(f.cheek),
        _ => None,
    }
}

fn frame_to_array(f: TrackingFrame) -> [f32; 15] {
    [
        f.head_yaw,
        f.head_pitch,
        f.head_roll,
        f.body_angle,
        f.gaze_x,
        f.gaze_y,
        f.eye_left_open,
        f.eye_right_open,
        f.brow_left_y,
        f.brow_right_y,
        f.brow_left_form,
        f.brow_right_form,
        f.mouth_open,
        f.mouth_form,
        f.cheek,
    ]
}

fn array_to_frame(a: [f32; 15]) -> TrackingFrame {
    TrackingFrame {
        head_yaw: a[0],
        head_pitch: a[1],
        head_roll: a[2],
        body_angle: a[3],
        gaze_x: a[4],
        gaze_y: a[5],
        eye_left_open: a[6],
        eye_right_open: a[7],
        brow_left_y: a[8],
        brow_right_y: a[9],
        brow_left_form: a[10],
        brow_right_form: a[11],
        mouth_open: a[12],
        mouth_form: a[13],
        cheek: a[14],
    }
}

// ---------------------------------------------------------------------------
// OSC / VMC parser
// ---------------------------------------------------------------------------

struct OscReader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> OscReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, offset: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.offset)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], TrackingError> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or(TrackingError::MalformedOsc("length overflow"))?;
        if end > self.data.len() {
            return Err(TrackingError::MalformedOsc("unexpected end of packet"));
        }
        let slice = &self.data[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    fn read_osc_string(&mut self) -> Result<&'a str, TrackingError> {
        let rest = &self.data[self.offset..];
        let nul = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or(TrackingError::MalformedOsc("unterminated OSC string"))?;
        let text = std::str::from_utf8(&rest[..nul])
            .map_err(|_| TrackingError::MalformedOsc("non-UTF8 OSC string"))?;
        let padded = (nul + 1).div_ceil(4) * 4;
        if self.offset + padded > self.data.len() {
            return Err(TrackingError::MalformedOsc("truncated OSC string padding"));
        }
        self.offset += padded;
        Ok(text)
    }

    fn read_i32(&mut self) -> Result<i32, TrackingError> {
        let bytes = self.read_bytes(4)?;
        Ok(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_f32(&mut self) -> Result<f32, TrackingError> {
        let bytes = self.read_bytes(4)?;
        Ok(f32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn skip_blob(&mut self) -> Result<(), TrackingError> {
        let size = self.read_i32()?;
        if size < 0 {
            return Err(TrackingError::MalformedOsc("negative blob size"));
        }
        let padded = (size as usize)
            .checked_add(3)
            .map(|n| (n / 4) * 4)
            .ok_or(TrackingError::MalformedOsc("blob size overflow"))?;
        let _ = self.read_bytes(padded)?;
        Ok(())
    }

    fn skip_arg(&mut self, tag: char) -> Result<(), TrackingError> {
        match tag {
            'i' | 'f' | 'r' | 'c' => {
                let _ = self.read_bytes(4)?;
            }
            'h' | 't' | 'd' => {
                let _ = self.read_bytes(8)?;
            }
            's' | 'S' => {
                let _ = self.read_osc_string()?;
            }
            'b' => self.skip_blob()?,
            'T' | 'F' | 'N' | 'I' => {}
            _ => {
                return Err(TrackingError::MalformedOsc("unsupported OSC type tag"));
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct VmcAccumulator {
    seen_tracking: bool,
    head_quat: Option<[f32; 4]>,
    neck_quat: Option<[f32; 4]>,
    left_eye_quat: Option<[f32; 4]>,
    right_eye_quat: Option<[f32; 4]>,
    blink: Option<f32>,
    blink_l: Option<f32>,
    blink_r: Option<f32>,
    eye_look_left: f32,
    eye_look_right: f32,
    eye_look_up: f32,
    eye_look_down: f32,
    has_eye_look_blend: bool,
    vowel_a: f32,
    vowel_i: f32,
    vowel_u: f32,
    vowel_e: f32,
    vowel_o: f32,
    jaw_open: Option<f32>,
    mouth_smile: f32,
    mouth_smile_l: f32,
    mouth_smile_r: f32,
    joy: f32,
    fun: f32,
    angry: f32,
    sorrow: f32,
    brow_inner_up: f32,
    brow_outer_up_l: f32,
    brow_outer_up_r: f32,
    brow_down_l: f32,
    brow_down_r: f32,
}

impl VmcAccumulator {
    fn record_bone(&mut self, name: &str, quat: [f32; 4]) {
        let Some(q) = normalize_quat(quat) else {
            return;
        };
        if name.eq_ignore_ascii_case("Head") {
            self.head_quat = Some(q);
            self.seen_tracking = true;
        } else if name.eq_ignore_ascii_case("Neck") {
            self.neck_quat = Some(q);
            self.seen_tracking = true;
        } else if name.eq_ignore_ascii_case("LeftEye") {
            self.left_eye_quat = Some(q);
            self.seen_tracking = true;
        } else if name.eq_ignore_ascii_case("RightEye") {
            self.right_eye_quat = Some(q);
            self.seen_tracking = true;
        }
    }

    fn record_blend(&mut self, name: &str, value: f32) {
        if !value.is_finite() {
            return;
        }
        let v = value.clamp(0.0, 1.0);
        let key = normalize_blend_key(name);
        match key.as_str() {
            "blink" => {
                self.blink = Some(v);
                self.seen_tracking = true;
            }
            "blinkl" | "eyeblinkleft" => {
                self.blink_l = Some(v);
                self.seen_tracking = true;
            }
            "blinkr" | "eyeblinkright" => {
                self.blink_r = Some(v);
                self.seen_tracking = true;
            }
            "eyelookinleft" | "eyelookoutright" | "lookright" => {
                self.eye_look_right = self.eye_look_right.max(v);
                self.has_eye_look_blend = true;
                self.seen_tracking = true;
            }
            "eyelookoutleft" | "eyelookinright" | "lookleft" => {
                self.eye_look_left = self.eye_look_left.max(v);
                self.has_eye_look_blend = true;
                self.seen_tracking = true;
            }
            "eyelookupleft" | "eyelookupright" | "lookup" => {
                self.eye_look_up = self.eye_look_up.max(v);
                self.has_eye_look_blend = true;
                self.seen_tracking = true;
            }
            "eyelookdownleft" | "eyelookdownright" | "lookdown" => {
                self.eye_look_down = self.eye_look_down.max(v);
                self.has_eye_look_blend = true;
                self.seen_tracking = true;
            }
            "a" | "aa" => {
                self.vowel_a = self.vowel_a.max(v);
                self.seen_tracking = true;
            }
            "i" | "ih" => {
                self.vowel_i = self.vowel_i.max(v);
                self.seen_tracking = true;
            }
            "u" | "ou" => {
                self.vowel_u = self.vowel_u.max(v);
                self.seen_tracking = true;
            }
            "e" | "ee" => {
                self.vowel_e = self.vowel_e.max(v);
                self.seen_tracking = true;
            }
            "o" | "oh" => {
                self.vowel_o = self.vowel_o.max(v);
                self.seen_tracking = true;
            }
            "jawopen" => {
                self.jaw_open = Some(self.jaw_open.map_or(v, |prev| prev.max(v)));
                self.seen_tracking = true;
            }
            "mouthsmile" => {
                self.mouth_smile = self.mouth_smile.max(v);
                self.seen_tracking = true;
            }
            "mouthsmileleft" | "mouthsmilel" => {
                self.mouth_smile_l = self.mouth_smile_l.max(v);
                self.seen_tracking = true;
            }
            "mouthsmileright" | "mouthsmiler" => {
                self.mouth_smile_r = self.mouth_smile_r.max(v);
                self.seen_tracking = true;
            }
            "joy" | "happy" => {
                self.joy = self.joy.max(v);
                self.seen_tracking = true;
            }
            "fun" => {
                self.fun = self.fun.max(v);
                self.seen_tracking = true;
            }
            "angry" => {
                self.angry = self.angry.max(v);
                self.seen_tracking = true;
            }
            "sorrow" | "sad" => {
                self.sorrow = self.sorrow.max(v);
                self.seen_tracking = true;
            }
            "browinnerup" | "browsup" => {
                self.brow_inner_up = self.brow_inner_up.max(v);
                self.seen_tracking = true;
            }
            "browouterupleft" | "browouterupl" => {
                self.brow_outer_up_l = self.brow_outer_up_l.max(v);
                self.seen_tracking = true;
            }
            "browouterupright" | "browouterupr" => {
                self.brow_outer_up_r = self.brow_outer_up_r.max(v);
                self.seen_tracking = true;
            }
            "browdownleft" | "browdownl" | "browsdown" => {
                self.brow_down_l = self.brow_down_l.max(v);
                if key == "browsdown" {
                    self.brow_down_r = self.brow_down_r.max(v);
                }
                self.seen_tracking = true;
            }
            "browdownright" | "browdownr" => {
                self.brow_down_r = self.brow_down_r.max(v);
                self.seen_tracking = true;
            }
            _ => {}
        }
    }

    fn into_frame(self) -> Option<TrackingFrame> {
        if !self.seen_tracking {
            return None;
        }
        let mut frame = TrackingFrame::neutral();
        let combined_head = match (self.neck_quat, self.head_quat) {
            (Some(neck), Some(head)) => Some(quat_mul(neck, head)),
            (None, Some(head)) => Some(head),
            (Some(neck), None) => Some(neck),
            (None, None) => None,
        };
        if let Some(q) = combined_head {
            let (yaw, pitch, roll) = quat_to_euler_deg(q);
            frame.head_yaw = yaw;
            frame.head_pitch = -pitch;
            frame.head_roll = -roll;
        }
        if let Some(neck) = self.neck_quat {
            let (neck_yaw, _, _) = quat_to_euler_deg(neck);
            frame.body_angle = (neck_yaw * 0.5).clamp(-45.0, 45.0);
        }

        match (self.left_eye_quat, self.right_eye_quat) {
            (Some(l), Some(r)) => {
                let (ly, lp, _) = quat_to_euler_deg(l);
                let (ry, rp, _) = quat_to_euler_deg(r);
                frame.gaze_x = (((ly + ry) * 0.5) / 25.0).clamp(-1.0, 1.0);
                frame.gaze_y = (-((lp + rp) * 0.5) / 25.0).clamp(-1.0, 1.0);
            }
            (Some(q), None) | (None, Some(q)) => {
                let (ey, ep, _) = quat_to_euler_deg(q);
                frame.gaze_x = (ey / 25.0).clamp(-1.0, 1.0);
                frame.gaze_y = (-ep / 25.0).clamp(-1.0, 1.0);
            }
            (None, None) if self.has_eye_look_blend => {
                frame.gaze_x = (self.eye_look_right - self.eye_look_left).clamp(-1.0, 1.0);
                frame.gaze_y = (self.eye_look_up - self.eye_look_down).clamp(-1.0, 1.0);
            }
            _ => {}
        }

        let left_blink = self.blink_l.or(self.blink).unwrap_or(0.0);
        let right_blink = self.blink_r.or(self.blink).unwrap_or(0.0);
        frame.eye_left_open = (1.0 - left_blink).clamp(0.0, 1.0);
        frame.eye_right_open = (1.0 - right_blink).clamp(0.0, 1.0);

        let vowel_open = self
            .vowel_a
            .max(0.75 * self.vowel_o)
            .max(0.55 * self.vowel_e)
            .max(0.45 * self.vowel_i)
            .max(0.45 * self.vowel_u);
        frame.mouth_open = self.jaw_open.unwrap_or(0.0).max(vowel_open).clamp(0.0, 1.0);

        let smile = self
            .mouth_smile
            .max(0.5 * (self.mouth_smile_l + self.mouth_smile_r))
            .max(self.joy)
            .max(0.7 * self.fun);
        frame.mouth_form =
            (smile + 0.5 * self.vowel_i - 0.5 * self.vowel_u - 0.3 * self.vowel_o - self.sorrow)
                .clamp(-1.0, 1.0);
        frame.cheek = smile.clamp(0.0, 1.0);

        frame.brow_left_y = (self.brow_inner_up + self.brow_outer_up_l - self.brow_down_l
            + 0.4 * self.fun
            - 0.6 * self.angry
            - 0.3 * self.sorrow)
            .clamp(-1.0, 1.0);
        frame.brow_right_y = (self.brow_inner_up + self.brow_outer_up_r - self.brow_down_r
            + 0.4 * self.fun
            - 0.6 * self.angry
            - 0.3 * self.sorrow)
            .clamp(-1.0, 1.0);
        frame.brow_left_form =
            (0.4 * self.fun + 0.3 * self.joy - self.brow_down_l - self.angry - 0.6 * self.sorrow)
                .clamp(-1.0, 1.0);
        frame.brow_right_form =
            (0.4 * self.fun + 0.3 * self.joy - self.brow_down_r - self.angry - 0.6 * self.sorrow)
                .clamp(-1.0, 1.0);

        Some(frame.sanitized())
    }
}

/// Decodes a single OSC/VMC message or OSC `#bundle` packet into a [`TrackingFrame`].
///
/// Returns `Ok(None)` when the packet is valid OSC/VMC (such as `/VMC/Ext/OK` or
/// `/VMC/Ext/Blend/Apply`) but contains no bone or blendshape tracking updates.
pub fn parse_vmc_packet(bytes: &[u8]) -> Result<Option<TrackingFrame>, TrackingError> {
    if bytes.is_empty() {
        return Err(TrackingError::EmptyPacket);
    }
    if bytes.len() > MAX_TRACKING_PACKET_BYTES {
        return Err(TrackingError::OversizedPacket);
    }
    let mut acc = VmcAccumulator::default();
    decode_osc_packet(bytes, 0, &mut acc)?;
    Ok(acc.into_frame())
}

fn decode_osc_packet(
    bytes: &[u8],
    depth: usize,
    acc: &mut VmcAccumulator,
) -> Result<(), TrackingError> {
    if depth > MAX_OSC_BUNDLE_DEPTH {
        return Err(TrackingError::MalformedOsc("OSC bundle nesting too deep"));
    }
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return Err(TrackingError::MalformedOsc(
            "OSC packet length must be a non-zero multiple of 4",
        ));
    }
    if bytes.starts_with(b"#bundle\0") {
        let mut reader = OscReader::new(bytes);
        let _ = reader.read_bytes(8)?;
        let _timetag = reader.read_bytes(8)?;
        while reader.remaining() > 0 {
            let elem_len = reader.read_i32()?;
            if elem_len <= 0 || (elem_len as usize) > reader.remaining() {
                return Err(TrackingError::MalformedOsc(
                    "invalid OSC bundle element size",
                ));
            }
            let elem = reader.read_bytes(elem_len as usize)?;
            decode_osc_packet(elem, depth + 1, acc)?;
        }
        return Ok(());
    }
    if !bytes.starts_with(b"/") {
        return Err(TrackingError::MalformedOsc(
            "expected OSC address starting with '/' or '#bundle'",
        ));
    }
    decode_osc_message(bytes, acc)
}

fn decode_osc_message(bytes: &[u8], acc: &mut VmcAccumulator) -> Result<(), TrackingError> {
    let mut reader = OscReader::new(bytes);
    let address = reader.read_osc_string()?;
    if reader.remaining() == 0 {
        return Ok(());
    }
    let type_tags = reader.read_osc_string()?;
    let Some(tags) = type_tags.strip_prefix(',') else {
        return Err(TrackingError::MalformedOsc(
            "OSC type tags must start with ','",
        ));
    };

    match (address, tags) {
        ("/VMC/Ext/Bone/Pos", "sfffffff") => {
            let name = reader.read_osc_string()?;
            let _px = reader.read_f32()?;
            let _py = reader.read_f32()?;
            let _pz = reader.read_f32()?;
            let qx = reader.read_f32()?;
            let qy = reader.read_f32()?;
            let qz = reader.read_f32()?;
            let qw = reader.read_f32()?;
            acc.record_bone(name, [qx, qy, qz, qw]);
            return Ok(());
        }
        ("/VMC/Ext/Blend/Val", "sf") => {
            let name = reader.read_osc_string()?;
            let val = reader.read_f32()?;
            acc.record_blend(name, val);
            return Ok(());
        }
        _ => {}
    }

    for tag in tags.chars() {
        reader.skip_arg(tag)?;
    }
    Ok(())
}

fn normalize_quat(q: [f32; 4]) -> Option<[f32; 4]> {
    if !q.iter().all(|v| v.is_finite()) {
        return None;
    }
    let len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if len_sq <= 1e-12 || !len_sq.is_finite() {
        return None;
    }
    let inv = len_sq.sqrt().recip();
    Some([q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv])
}

fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

/// Converts unit quaternion `(x, y, z, w)` to `(yaw, pitch, roll)` in degrees (YXZ).
fn quat_to_euler_deg(q: [f32; 4]) -> (f32, f32, f32) {
    let [x, y, z, w] = q;
    let sin_pitch = (2.0 * (w * x - y * z)).clamp(-1.0, 1.0);
    let pitch = sin_pitch.asin();
    let yaw = (2.0 * (w * y + x * z)).atan2(1.0 - 2.0 * (x * x + y * y));
    let roll = (2.0 * (w * z + x * y)).atan2(1.0 - 2.0 * (x * x + z * z));
    (yaw.to_degrees(), pitch.to_degrees(), roll.to_degrees())
}

fn normalize_blend_key(name: &str) -> String {
    name.bytes()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(|b| b.to_ascii_lowercase() as char)
        .collect()
}

// ---------------------------------------------------------------------------
// iFacialMocap UDP text parser
// ---------------------------------------------------------------------------

/// Decodes an iFacialMocap UDP text payload (`key-val|...&head#rx,ry,rz,tx,ty,tz`)
/// into a [`TrackingFrame`].
pub fn parse_ifacialmocap_packet(packet: &str) -> Result<TrackingFrame, TrackingError> {
    if packet.is_empty() {
        return Err(TrackingError::EmptyPacket);
    }
    if packet.len() > MAX_TRACKING_PACKET_BYTES {
        return Err(TrackingError::OversizedPacket);
    }

    let mut frame = TrackingFrame::neutral();
    let mut parsed_any = false;
    let mut mouth_smile_l = 0.0_f32;
    let mut mouth_smile_r = 0.0_f32;
    let mut mouth_frown_l = 0.0_f32;
    let mut mouth_frown_r = 0.0_f32;
    let mut mouth_pucker = 0.0_f32;
    let mut brow_inner_up = 0.0_f32;
    let mut brow_outer_up_l = 0.0_f32;
    let mut brow_outer_up_r = 0.0_f32;
    let mut brow_down_l = 0.0_f32;
    let mut brow_down_r = 0.0_f32;
    let mut eye_look_in_l = 0.0_f32;
    let mut eye_look_out_l = 0.0_f32;
    let mut eye_look_in_r = 0.0_f32;
    let mut eye_look_out_r = 0.0_f32;
    let mut eye_look_up = 0.0_f32;
    let mut eye_look_down = 0.0_f32;
    let mut has_eye_look = false;
    let mut cheek_squint = 0.0_f32;
    let mut eye_bone_gaze: Option<(f32, f32)> = None;

    for raw_token in packet.split(['|', '&', '=']) {
        let token = raw_token.trim();
        if token.is_empty() {
            continue;
        }
        if let Some((name, coords)) = token.split_once('#') {
            let nums: Vec<f32> = coords
                .split(',')
                .filter_map(|part| part.trim().parse::<f32>().ok())
                .filter(|v| v.is_finite())
                .collect();
            if nums.len() >= 3 {
                if name.eq_ignore_ascii_case("head") {
                    frame.head_pitch = -nums[0];
                    frame.head_yaw = nums[1];
                    frame.head_roll = -nums[2];
                    parsed_any = true;
                } else if name.eq_ignore_ascii_case("leftEye")
                    || name.eq_ignore_ascii_case("rightEye")
                {
                    let gx = (nums[1] / 25.0).clamp(-1.0, 1.0);
                    let gy = (-nums[0] / 25.0).clamp(-1.0, 1.0);
                    eye_bone_gaze = Some(match eye_bone_gaze {
                        Some((px, py)) => ((px + gx) * 0.5, (py + gy) * 0.5),
                        None => (gx, gy),
                    });
                    parsed_any = true;
                }
            }
            continue;
        }

        if let Some((key, val_str)) = token.rsplit_once('-') {
            let Ok(raw_val) = val_str.trim().parse::<f32>() else {
                continue;
            };
            if !raw_val.is_finite() {
                continue;
            }
            let v = (raw_val / 100.0).clamp(0.0, 1.0);
            let norm = normalize_blend_key(key);
            if norm.is_empty() {
                continue;
            }
            parsed_any = true;
            match norm.as_str() {
                "eyeblinkl" | "eyeblinkleft" => frame.eye_left_open = (1.0 - v).clamp(0.0, 1.0),
                "eyeblinkr" | "eyeblinkright" => frame.eye_right_open = (1.0 - v).clamp(0.0, 1.0),
                "jawopen" => frame.mouth_open = frame.mouth_open.max(v),
                "mouthsmilel" | "mouthsmileleft" => mouth_smile_l = v,
                "mouthsmiler" | "mouthsmileright" => mouth_smile_r = v,
                "mouthfrownl" | "mouthfrownleft" => mouth_frown_l = v,
                "mouthfrownr" | "mouthfrownright" => mouth_frown_r = v,
                "mouthpucker" | "mouthfunnel" => mouth_pucker = mouth_pucker.max(v),
                "browinnerup" => brow_inner_up = v,
                "browouterupl" | "browouterupleft" => brow_outer_up_l = v,
                "browouterupr" | "browouterupright" => brow_outer_up_r = v,
                "browdownl" | "browdownleft" => brow_down_l = v,
                "browdownr" | "browdownright" => brow_down_r = v,
                "eyelookinl" | "eyelookinleft" => {
                    eye_look_in_l = v;
                    has_eye_look = true;
                }
                "eyelookoutl" | "eyelookoutleft" => {
                    eye_look_out_l = v;
                    has_eye_look = true;
                }
                "eyelookinr" | "eyelookinright" => {
                    eye_look_in_r = v;
                    has_eye_look = true;
                }
                "eyelookoutr" | "eyelookoutright" => {
                    eye_look_out_r = v;
                    has_eye_look = true;
                }
                "eyelookupl" | "eyelookupleft" | "eyelookupr" | "eyelookupright" => {
                    eye_look_up = eye_look_up.max(v);
                    has_eye_look = true;
                }
                "eyelookdownl" | "eyelookdownleft" | "eyelookdownr" | "eyelookdownright" => {
                    eye_look_down = eye_look_down.max(v);
                    has_eye_look = true;
                }
                "cheeksquintl" | "cheeksquintleft" | "cheeksquintr" | "cheeksquintright"
                | "cheekpuff" => {
                    cheek_squint = cheek_squint.max(v);
                }
                _ => {}
            }
        }
    }

    if !parsed_any {
        return Err(TrackingError::MalformedIfacialMocap(
            "no valid blendshape or pose entries found",
        ));
    }

    if let Some((gx, gy)) = eye_bone_gaze {
        frame.gaze_x = gx;
        frame.gaze_y = gy;
    } else if has_eye_look {
        let right = eye_look_in_l.max(eye_look_out_r);
        let left = eye_look_out_l.max(eye_look_in_r);
        frame.gaze_x = (right - left).clamp(-1.0, 1.0);
        frame.gaze_y = (eye_look_up - eye_look_down).clamp(-1.0, 1.0);
    }

    let smile = 0.5 * (mouth_smile_l + mouth_smile_r);
    let frown = 0.5 * (mouth_frown_l + mouth_frown_r);
    frame.mouth_form = (smile - frown - 0.6 * mouth_pucker).clamp(-1.0, 1.0);
    frame.cheek = smile.max(cheek_squint).clamp(0.0, 1.0);

    frame.brow_left_y = (brow_inner_up + brow_outer_up_l - brow_down_l).clamp(-1.0, 1.0);
    frame.brow_right_y = (brow_inner_up + brow_outer_up_r - brow_down_r).clamp(-1.0, 1.0);
    frame.brow_left_form = (0.5 * brow_outer_up_l - brow_down_l).clamp(-1.0, 1.0);
    frame.brow_right_form = (0.5 * brow_outer_up_r - brow_down_r).clamp(-1.0, 1.0);

    Ok(frame.sanitized())
}

// ---------------------------------------------------------------------------
// JSON UDP parser
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct JsonTrackingPayload {
    #[serde(alias = "head_yaw")]
    yaw: Option<f32>,
    #[serde(alias = "head_pitch")]
    pitch: Option<f32>,
    #[serde(alias = "head_roll")]
    roll: Option<f32>,
    #[serde(alias = "body_angle_x")]
    body_angle: Option<f32>,
    gaze_x: Option<f32>,
    gaze_y: Option<f32>,
    #[serde(alias = "eye_left_open")]
    eye_l: Option<f32>,
    #[serde(alias = "eye_right_open")]
    eye_r: Option<f32>,
    #[serde(alias = "brow_left_y")]
    brow_l_y: Option<f32>,
    #[serde(alias = "brow_right_y")]
    brow_r_y: Option<f32>,
    #[serde(alias = "brow_left_form")]
    brow_l_form: Option<f32>,
    #[serde(alias = "brow_right_form")]
    brow_r_form: Option<f32>,
    mouth_open: Option<f32>,
    mouth_form: Option<f32>,
    #[serde(alias = "smile")]
    cheek: Option<f32>,
}

/// Decodes a JSON tracking packet (`yaw`/`pitch`/`roll`/`eye_l`/`eye_r`/`mouth_open`/...)
/// into a [`TrackingFrame`].
pub fn parse_json_packet(bytes: &[u8]) -> Result<TrackingFrame, TrackingError> {
    if bytes.is_empty() {
        return Err(TrackingError::EmptyPacket);
    }
    if bytes.len() > MAX_TRACKING_PACKET_BYTES {
        return Err(TrackingError::OversizedPacket);
    }
    let payload: JsonTrackingPayload =
        serde_json::from_slice(bytes).map_err(|_| TrackingError::MalformedJson)?;
    let neutral = TrackingFrame::neutral();
    Ok(TrackingFrame {
        head_yaw: payload.yaw.unwrap_or(neutral.head_yaw),
        head_pitch: payload.pitch.unwrap_or(neutral.head_pitch),
        head_roll: payload.roll.unwrap_or(neutral.head_roll),
        body_angle: payload.body_angle.unwrap_or(neutral.body_angle),
        gaze_x: payload.gaze_x.unwrap_or(neutral.gaze_x),
        gaze_y: payload.gaze_y.unwrap_or(neutral.gaze_y),
        eye_left_open: payload.eye_l.unwrap_or(neutral.eye_left_open),
        eye_right_open: payload.eye_r.unwrap_or(neutral.eye_right_open),
        brow_left_y: payload.brow_l_y.unwrap_or(neutral.brow_left_y),
        brow_right_y: payload.brow_r_y.unwrap_or(neutral.brow_right_y),
        brow_left_form: payload.brow_l_form.unwrap_or(neutral.brow_left_form),
        brow_right_form: payload.brow_r_form.unwrap_or(neutral.brow_right_form),
        mouth_open: payload.mouth_open.unwrap_or(neutral.mouth_open),
        mouth_form: payload.mouth_form.unwrap_or(neutral.mouth_form),
        cheek: payload.cheek.unwrap_or(neutral.cheek),
    }
    .sanitized())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn osc_pad(bytes: &mut Vec<u8>) {
        while !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
    }

    fn osc_string(bytes: &mut Vec<u8>, s: &str) {
        bytes.extend_from_slice(s.as_bytes());
        bytes.push(0);
        osc_pad(bytes);
    }

    fn osc_bone_msg(name: &str, pos: [f32; 3], quat: [f32; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        osc_string(&mut out, "/VMC/Ext/Bone/Pos");
        osc_string(&mut out, ",sfffffff");
        osc_string(&mut out, name);
        for v in pos.into_iter().chain(quat) {
            out.extend_from_slice(&v.to_be_bytes());
        }
        out
    }

    fn osc_blend_msg(name: &str, value: f32) -> Vec<u8> {
        let mut out = Vec::new();
        osc_string(&mut out, "/VMC/Ext/Blend/Val");
        osc_string(&mut out, ",sf");
        osc_string(&mut out, name);
        out.extend_from_slice(&value.to_be_bytes());
        out
    }

    fn osc_bundle(elements: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"#bundle\0");
        out.extend_from_slice(&[0_u8; 8]);
        for elem in elements {
            out.extend_from_slice(&(elem.len() as i32).to_be_bytes());
            out.extend_from_slice(elem);
        }
        out
    }

    #[test]
    fn parses_vmc_single_messages_and_bundles() {
        let yaw_rad = 24.0_f32.to_radians();
        let q_head = [0.0, (yaw_rad * 0.5).sin(), 0.0, (yaw_rad * 0.5).cos()];
        let msg = osc_bone_msg("Head", [0.0, 1.5, 0.0], q_head);
        let frame = parse_vmc_packet(&msg).unwrap().unwrap();
        assert!((frame.head_yaw - 24.0).abs() < 0.05);
        assert!(frame.head_pitch.abs() < 0.05);
        assert!(frame.head_roll.abs() < 0.05);

        let bundle = osc_bundle(&[
            osc_bone_msg("Head", [0.0; 3], q_head),
            osc_blend_msg("Blink_L", 0.9),
            osc_blend_msg("Blink_R", 0.2),
            osc_blend_msg("A", 0.8),
            osc_blend_msg("MouthSmileLeft", 0.6),
            osc_blend_msg("MouthSmileRight", 0.6),
            osc_blend_msg("BrowInnerUp", 0.5),
        ]);
        let bundled = parse_vmc_packet(&bundle).unwrap().unwrap();
        assert!((bundled.head_yaw - 24.0).abs() < 0.05);
        assert!((bundled.eye_left_open - 0.1).abs() < 1e-4);
        assert!((bundled.eye_right_open - 0.8).abs() < 1e-4);
        assert!((bundled.mouth_open - 0.8).abs() < 1e-4);
        assert!(bundled.mouth_form > 0.5);
        assert!(bundled.cheek > 0.5);
        assert!((bundled.brow_left_y - 0.5).abs() < 1e-4);

        // Valid non-tracking VMC message returns Ok(None) cleanly.
        let mut ok_msg = Vec::new();
        osc_string(&mut ok_msg, "/VMC/Ext/Blend/Apply");
        osc_string(&mut ok_msg, ",");
        assert_eq!(parse_vmc_packet(&ok_msg), Ok(None));
    }

    #[test]
    fn guards_against_malformed_oversized_and_nan_vmc_packets() {
        assert_eq!(parse_vmc_packet(&[]), Err(TrackingError::EmptyPacket));
        let oversized = vec![0_u8; MAX_TRACKING_PACKET_BYTES + 4];
        assert_eq!(
            parse_vmc_packet(&oversized),
            Err(TrackingError::OversizedPacket)
        );
        assert!(parse_vmc_packet(b"bad").is_err());
        assert!(parse_vmc_packet(b"/VMC\0\0\0\0").is_ok());

        // Truncated bundle element size must error safely without panicking.
        let mut bad_bundle = b"#bundle\0\0\0\0\0\0\0\0\0".to_vec();
        bad_bundle.extend_from_slice(&9999_i32.to_be_bytes());
        bad_bundle.extend_from_slice(&[1, 2, 3, 4]);
        assert!(parse_vmc_packet(&bad_bundle).is_err());

        // NaN values in OSC floats must not produce NaN in output.
        let nan_blend = osc_bundle(&[osc_blend_msg("A", f32::NAN), osc_blend_msg("Blink", 0.5)]);
        let frame = parse_vmc_packet(&nan_blend).unwrap().unwrap();
        assert!(frame.mouth_open.is_finite());
        assert!((frame.eye_left_open - 0.5).abs() < 1e-4);
    }

    #[test]
    fn parses_ifacialmocap_and_json_packets() {
        let packet = "eyeBlink_L-80|eyeBlink_R-20|jawOpen-65|mouthSmile_L-40|mouthSmile_R-60|browInnerUp-30&head#-12.5,18.0,6.0,0.0,0.0,0.0";
        let frame = parse_ifacialmocap_packet(packet).unwrap();
        assert!((frame.eye_left_open - 0.2).abs() < 1e-4);
        assert!((frame.eye_right_open - 0.8).abs() < 1e-4);
        assert!((frame.mouth_open - 0.65).abs() < 1e-4);
        assert!((frame.head_pitch - 12.5).abs() < 1e-4);
        assert!((frame.head_yaw - 18.0).abs() < 1e-4);
        assert!((frame.head_roll - (-6.0)).abs() < 1e-4);
        assert!(frame.cheek > 0.4);
        assert!(frame.brow_left_y > 0.25);

        assert_eq!(
            parse_ifacialmocap_packet(""),
            Err(TrackingError::EmptyPacket)
        );
        assert!(parse_ifacialmocap_packet("not a valid packet").is_err());
        assert!(parse_ifacialmocap_packet("jawOpen-NaN&head#NaN,10,0,0,0,0").is_ok());

        let json = br#"{"yaw":15.0,"pitch":-5.0,"roll":3.0,"eye_l":0.25,"eye_r":0.9,"mouth_open":0.7,"mouth_form":0.4,"gaze_x":-0.5,"gaze_y":0.3}"#;
        let jf = parse_json_packet(json).unwrap();
        assert_eq!(jf.head_yaw, 15.0);
        assert_eq!(jf.head_pitch, -5.0);
        assert_eq!(jf.head_roll, 3.0);
        assert_eq!(jf.eye_left_open, 0.25);
        assert_eq!(jf.eye_right_open, 0.9);
        assert_eq!(jf.mouth_open, 0.7);
        assert_eq!(jf.mouth_form, 0.4);
        assert_eq!(jf.gaze_x, -0.5);
        assert_eq!(jf.gaze_y, 0.3);

        assert!(parse_json_packet(b"{bad json").is_err());
        assert!(parse_json_packet(b"[1, 2, 3]").is_err());
    }

    #[test]
    fn controller_calibrates_recovers_from_loss_and_outputs_tracking_inputs() {
        let mut ctrl = TrackingController::new();
        ctrl.config_mut().loss_timeout_seconds = 0.2;
        ctrl.config_mut().loss_fade_seconds = 0.4;
        ctrl.config_mut().reconnect_fade_seconds = 0.2;

        // Before first frame, weight is 0.
        ctrl.step(1.0 / 60.0);
        assert_eq!(ctrl.weight(), 0.0);

        // Calibrate to resting head tilt of +10 yaw, +0.2 gaze_x.
        let baseline = TrackingFrame {
            head_yaw: 10.0,
            gaze_x: 0.2,
            ..TrackingFrame::neutral()
        };
        ctrl.calibrate(&baseline);

        // Push frame matching baseline -> calibrated output is ~0 yaw, ~0 gaze_x.
        for _ in 0..15 {
            ctrl.push_frame(baseline);
            ctrl.step(1.0 / 60.0);
        }
        assert!(ctrl.is_tracking_active());
        assert!((ctrl.weight() - 1.0).abs() < 1e-4);
        assert!(ctrl.current_frame().head_yaw.abs() < 1e-3);
        assert!(ctrl.current_frame().gaze_x.abs() < 1e-3);

        // Turn head 20 degrees further right -> calibrated yaw approaches +20.
        ctrl.push_frame(TrackingFrame {
            head_yaw: 30.0,
            mouth_open: 0.75,
            ..baseline
        });
        for _ in 0..30 {
            ctrl.push_frame(TrackingFrame {
                head_yaw: 30.0,
                mouth_open: 0.75,
                ..baseline
            });
            ctrl.step(1.0 / 60.0);
        }
        let inputs = ctrl.to_tracking_inputs();
        assert!((inputs.weight - 1.0).abs() < 1e-4);
        assert!(inputs.parameters["ParamAngleX"] > 15.0);
        assert!(inputs.parameters["ParamMouthOpenY"] > 0.6);

        // Advance beyond loss_timeout without frames -> weight smoothly decays to 0.
        for _ in 0..15 {
            ctrl.step(1.0 / 60.0);
        }
        assert!(!ctrl.is_tracking_active());
        assert!(ctrl.weight() < 1.0 && ctrl.weight() > 0.0);
        for _ in 0..30 {
            ctrl.step(1.0 / 60.0);
        }
        assert_eq!(ctrl.weight(), 0.0);

        // Reconnect -> weight smoothly ramps up instead of snapping immediately to 1.0.
        ctrl.push_frame(TrackingFrame {
            head_yaw: 20.0,
            ..baseline
        });
        ctrl.step(0.05);
        assert!(ctrl.is_tracking_active());
        assert!(ctrl.weight() > 0.1 && ctrl.weight() < 0.5);
        for _ in 0..20 {
            ctrl.push_frame(TrackingFrame {
                head_yaw: 20.0,
                ..baseline
            });
            ctrl.step(0.05);
        }
        assert!((ctrl.weight() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn controller_applies_vtube_parameter_mappings() {
        let mut ctrl = TrackingController::new();
        ctrl.set_vtube_mappings(vec![
            VtubeParameterMapping {
                input: "FaceAngleX".into(),
                input_range_lower: -30.0,
                input_range_upper: 30.0,
                output_range_lower: -30.0,
                output_range_upper: 30.0,
                output_live2d: "AngleX".into(),
                ..Default::default()
            },
            VtubeParameterMapping {
                input: "EyeRightX".into(),
                input_range_lower: -1.0,
                input_range_upper: 1.0,
                output_range_lower: 1.0,
                output_range_upper: -1.0,
                clamp_input: true,
                clamp_output: true,
                output_live2d: "ParamEyeBallX".into(),
                ..Default::default()
            },
            VtubeParameterMapping {
                input: "CheekPuff".into(),
                input_range_lower: 0.0,
                input_range_upper: 1.0,
                output_range_lower: 0.0,
                output_range_upper: 1.0,
                output_live2d: "CheeckPuff".into(),
                ..Default::default()
            },
        ]);
        ctrl.push_frame(TrackingFrame {
            head_yaw: 15.0,
            gaze_x: 0.5,
            cheek: 0.8,
            ..TrackingFrame::neutral()
        });
        ctrl.step(0.05);
        let inputs = ctrl.to_tracking_inputs();
        assert!((inputs.parameters["AngleX"] - 15.0).abs() < 1e-4);
        assert!((inputs.parameters["ParamEyeBallX"] - (-0.5)).abs() < 1e-4);
        assert!((inputs.parameters["CheeckPuff"] - 0.8).abs() < 1e-4);
        assert!(!inputs.parameters.contains_key("ParamAngleX"));
    }
}
