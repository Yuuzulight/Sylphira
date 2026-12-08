//! Sampling of Cubism motion and expression assets. Start each frame from a
//! fresh default or tracked pose before applying animation layers.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::{Error, Result, read_bounded};

pub type ParameterPose = BTreeMap<String, f32>;

pub const DEFAULT_FADE_TIME: f32 = 1.0;

/// A model's parameter values, part opacities, and model-level animation channels.
#[derive(Clone, Debug)]
pub struct ModelPose {
    pub parameters: ParameterPose,
    pub parts: BTreeMap<String, f32>,
    pub model_opacity: f32,
    pub eye_blink: Option<f32>,
    pub lip_sync: Option<f32>,
}

impl Default for ModelPose {
    fn default() -> Self {
        Self {
            parameters: ParameterPose::new(),
            parts: BTreeMap::new(),
            model_opacity: 1.0,
            eye_blink: None,
            lip_sync: None,
        }
    }
}

/// An authored event marker along a motion timeline.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct UserDataEvent {
    pub time: f32,
    pub value: String,
}

const MAX_ANIMATION_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MotionFile {
    version: u32,
    meta: MotionMetaFile,
    #[serde(default)]
    curves: Vec<CurveFile>,
    #[serde(default)]
    user_data: Vec<UserDataEvent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MotionMetaFile {
    duration: f32,
    #[serde(default, rename = "Loop")]
    repeating: bool,
    #[serde(default = "default_true")]
    are_beziers_restricted: bool,
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CurveFile {
    target: String,
    id: String,
    segments: Vec<f32>,
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
}

pub(crate) enum ChannelTarget<'a> {
    Parameter(&'a str),
    Part(&'a str),
    ModelOpacity,
    EyeBlink,
    LipSync,
}

#[derive(Clone)]
enum ModelChannel {
    Opacity,
    EyeBlink,
    LipSync,
}

#[derive(Clone)]
pub struct Motion {
    duration: f32,
    repeating: bool,
    fade_in_time: f32,
    fade_out_time: f32,
    parameters: Vec<Curve>,
    parts: Vec<Curve>,
    model_curves: Vec<(ModelChannel, Curve)>,
    user_data: Vec<UserDataEvent>,
    unsupported_curves: usize,
}

#[derive(Clone)]
struct Curve {
    id: String,
    first: Key,
    segments: Vec<Segment>,
    fade_in: f32,
    fade_out: f32,
}

#[derive(Clone, Copy)]
struct Key {
    time: f32,
    value: f32,
}

#[derive(Clone)]
struct Segment {
    end: Key,
    kind: Interpolation,
}

#[derive(Clone)]
enum Interpolation {
    Linear,
    Cubic(Key, Key),
    Stepped,
    InverseStepped,
}

impl Motion {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_fades(path, None, None)
    }

    pub(crate) fn open_with_fades(
        path: &Path,
        fade_in: Option<f32>,
        fade_out: Option<f32>,
    ) -> Result<Self> {
        Self::open_with_fades_and_limit(path, fade_in, fade_out, MAX_ANIMATION_BYTES)
    }

    pub(crate) fn open_with_fades_and_limit(
        path: &Path,
        fade_in: Option<f32>,
        fade_out: Option<f32>,
        limit: u64,
    ) -> Result<Self> {
        let bytes = read_bounded(path, limit)?;
        Self::parse_with_fades(&bytes, fade_in, fade_out)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Self::parse_with_fades(bytes, None, None)
    }

    fn parse_with_fades(bytes: &[u8], fade_in: Option<f32>, fade_out: Option<f32>) -> Result<Self> {
        let file: MotionFile = parse_json(bytes)?;
        if file.version != 3 || !file.meta.duration.is_finite() || file.meta.duration <= 0.0 {
            return Err(Error::Invalid("invalid motion version or duration"));
        }
        let meta_fade_in = resolve_fade_time(file.meta.fade_in_time, DEFAULT_FADE_TIME)?;
        let meta_fade_out = resolve_fade_time(file.meta.fade_out_time, DEFAULT_FADE_TIME)?;
        let fade_in_time = resolve_fade_time(fade_in, meta_fade_in)?;
        let fade_out_time = resolve_fade_time(fade_out, meta_fade_out)?;
        let restricted = file.meta.are_beziers_restricted;

        let mut parameters = Vec::new();
        let mut parts = Vec::new();
        let mut model_curves = Vec::new();
        let mut unsupported_curves = 0;
        for curve in file.curves {
            match curve.target.as_str() {
                "Parameter" => parameters.push(Curve::parse(
                    curve,
                    fade_in_time,
                    fade_out_time,
                    restricted,
                )?),
                "PartOpacity" => parts.push(Curve::parse(
                    curve,
                    fade_in_time,
                    fade_out_time,
                    restricted,
                )?),
                "Model" => match curve.id.as_str() {
                    "Opacity" => model_curves.push((
                        ModelChannel::Opacity,
                        Curve::parse(curve, fade_in_time, fade_out_time, restricted)?,
                    )),
                    "EyeBlink" => model_curves.push((
                        ModelChannel::EyeBlink,
                        Curve::parse(curve, fade_in_time, fade_out_time, restricted)?,
                    )),
                    "LipSync" => model_curves.push((
                        ModelChannel::LipSync,
                        Curve::parse(curve, fade_in_time, fade_out_time, restricted)?,
                    )),
                    _ => unsupported_curves += 1,
                },
                _ => unsupported_curves += 1,
            }
        }
        if parameters.is_empty() && parts.is_empty() && model_curves.is_empty() {
            return Err(Error::Invalid("motion has no supported curves"));
        }
        let mut user_data = file.user_data;
        for event in &user_data {
            if !event.time.is_finite() || event.time < 0.0 {
                return Err(Error::Invalid("invalid motion UserData timestamp"));
            }
        }
        user_data.sort_by(|a, b| a.time.total_cmp(&b.time));
        Ok(Self {
            duration: file.meta.duration,
            repeating: file.meta.repeating,
            fade_in_time,
            fade_out_time,
            parameters,
            parts,
            model_curves,
            user_data,
            unsupported_curves,
        })
    }

    pub fn duration(&self) -> f32 {
        self.duration
    }

    pub fn is_looping(&self) -> bool {
        self.repeating
    }

    pub fn fade_in_time(&self) -> f32 {
        self.fade_in_time
    }

    pub fn fade_out_time(&self) -> f32 {
        self.fade_out_time
    }

    pub fn user_data(&self) -> &[UserDataEvent] {
        &self.user_data
    }

    /// Returns user-data events falling within `[prev_time, curr_time]`,
    /// handling looping wrap-around intervals without dropping `t == 0` or `t == duration`.
    pub fn events_between(&self, prev_time: f32, curr_time: f32) -> Vec<&UserDataEvent> {
        if self.user_data.is_empty() || !prev_time.is_finite() || !curr_time.is_finite() {
            return Vec::new();
        }
        let duration = self.duration;
        let mut out = Vec::new();
        if !self.is_looping() {
            if curr_time < prev_time || curr_time < 0.0 || prev_time > duration {
                return out;
            }
            self.push_events_in_range(prev_time.max(0.0), curr_time.min(duration), &mut out);
            return out;
        }

        if curr_time < prev_time {
            if prev_time < 0.0 || curr_time < 0.0 || prev_time > duration || curr_time > duration {
                return out;
            }
            self.push_events_in_range(prev_time, duration, &mut out);
            self.push_events_in_range(0.0, curr_time, &mut out);
            return out;
        }

        if curr_time < 0.0 {
            return out;
        }
        let prev_clamped = prev_time.max(0.0);
        if curr_time <= duration {
            self.push_events_in_range(prev_clamped, curr_time, &mut out);
            return out;
        }

        let span = curr_time - prev_clamped;
        let p = prev_clamped.rem_euclid(duration);
        if span >= duration {
            self.push_events_in_range(p, duration, &mut out);
            let before_p = self.user_data.partition_point(|event| event.time < p);
            out.extend(self.user_data[..before_p].iter());
            return out;
        }
        let raw_c = curr_time.rem_euclid(duration);
        let c = if curr_time > 0.0 && raw_c == 0.0 {
            duration
        } else {
            raw_c
        };
        if c < p {
            self.push_events_in_range(p, duration, &mut out);
            self.push_events_in_range(0.0, c, &mut out);
        } else {
            self.push_events_in_range(p, c, &mut out);
        }
        out
    }

    fn push_events_in_range<'a>(&'a self, start: f32, end: f32, out: &mut Vec<&'a UserDataEvent>) {
        let start_idx = self.user_data.partition_point(|event| event.time < start);
        for event in &self.user_data[start_idx..] {
            if event.time > end {
                break;
            }
            out.push(event);
        }
    }

    /// Counts curves that the evaluator skips, such as unrecognized target types.
    pub fn unsupported_curves(&self) -> usize {
        self.unsupported_curves
    }

    /// Samples parameter channels for hosts that manage part opacity separately.
    pub fn apply(&self, pose: &mut ParameterPose, elapsed: f32, weight: f32) {
        if let Some(time) = self.sample_time(elapsed, weight) {
            for curve in &self.parameters {
                if let Some(value) = pose.get_mut(&curve.id) {
                    self.apply_curve(curve, value, elapsed, time, weight);
                }
            }
        }
    }

    /// Samples parameter, part-opacity, and model-level channels. Resolve pose
    /// groups after applying all motion layers and before submitting the frame to Core.
    pub fn apply_model(&self, pose: &mut ModelPose, elapsed: f32, weight: f32) {
        let Some(time) = self.sample_time(elapsed, weight) else {
            return;
        };
        for curve in &self.parameters {
            if let Some(value) = pose.parameters.get_mut(&curve.id) {
                self.apply_curve(curve, value, elapsed, time, weight);
            } else if let Some(value) = pose.parts.get_mut(&curve.id) {
                // An authored pose may use a virtual parameter named for its part.
                *value = mix(*value, curve.at(time), weight.clamp(0.0, 1.0));
            }
        }
        for curve in &self.parts {
            if let Some(value) = pose.parts.get_mut(&curve.id) {
                // Pose transitions own the fade of the switch signal.
                *value = mix(*value, curve.at(time), weight.clamp(0.0, 1.0));
            }
        }
        for (channel, curve) in &self.model_curves {
            match channel {
                ModelChannel::Opacity => {
                    self.apply_curve(curve, &mut pose.model_opacity, elapsed, time, weight);
                    pose.model_opacity = pose.model_opacity.clamp(0.0, 1.0);
                }
                ModelChannel::EyeBlink => {
                    if weight > 0.0 {
                        let alpha = self.curve_alpha(curve, elapsed, time, weight);
                        let value = mix(pose.eye_blink.unwrap_or(1.0), curve.at(time), alpha);
                        pose.eye_blink = Some(value);
                    }
                }
                ModelChannel::LipSync => {
                    if weight > 0.0 {
                        let alpha = self.curve_alpha(curve, elapsed, time, weight);
                        let value = mix(pose.lip_sync.unwrap_or(0.0), curve.at(time), alpha);
                        pose.lip_sync = Some(value);
                    }
                }
            }
        }
    }

    fn sample_time(&self, elapsed: f32, weight: f32) -> Option<f32> {
        if !elapsed.is_finite() || !weight.is_finite() || elapsed < 0.0 {
            return None;
        }
        if self.is_looping() {
            Some(elapsed.rem_euclid(self.duration()))
        } else {
            (elapsed <= self.duration()).then_some(elapsed)
        }
    }

    fn curve_alpha(&self, curve: &Curve, elapsed: f32, time: f32, weight: f32) -> f32 {
        let exit = if self.is_looping() {
            1.0
        } else {
            fade(self.duration() - time, curve.fade_out)
        };
        weight.clamp(0.0, 1.0) * fade(elapsed, curve.fade_in) * exit
    }

    fn apply_curve(&self, curve: &Curve, value: &mut f32, elapsed: f32, time: f32, weight: f32) {
        let alpha = self.curve_alpha(curve, elapsed, time, weight);
        *value = mix(*value, curve.at(time), alpha);
    }

    /// Evaluates each curve in the motion at `elapsed` without mutating a pose,
    /// returning `false` if `elapsed` is outside a non-looping clip or invalid.
    pub(crate) fn sample_channels(
        &self,
        elapsed: f32,
        weight: f32,
        mut emit: impl FnMut(ChannelTarget<'_>, f32, f32, f32),
    ) -> bool {
        let Some(time) = self.sample_time(elapsed, weight) else {
            return false;
        };
        let part_weight = weight.clamp(0.0, 1.0);
        for curve in &self.parameters {
            let alpha = self.curve_alpha(curve, elapsed, time, weight);
            emit(
                ChannelTarget::Parameter(&curve.id),
                curve.at(time),
                alpha,
                part_weight,
            );
        }
        for curve in &self.parts {
            emit(
                ChannelTarget::Part(&curve.id),
                curve.at(time),
                part_weight,
                part_weight,
            );
        }
        for (channel, curve) in &self.model_curves {
            if weight <= 0.0 {
                continue;
            }
            let alpha = self.curve_alpha(curve, elapsed, time, weight);
            let value = curve.at(time);
            let target = match channel {
                ModelChannel::Opacity => ChannelTarget::ModelOpacity,
                ModelChannel::EyeBlink => ChannelTarget::EyeBlink,
                ModelChannel::LipSync => ChannelTarget::LipSync,
            };
            emit(target, value, alpha, part_weight);
        }
        true
    }
}

impl Curve {
    fn parse(
        file: CurveFile,
        global_fade_in: f32,
        global_fade_out: f32,
        restricted: bool,
    ) -> Result<Self> {
        let mut data = file.segments.as_slice();
        let first = key(&mut data, false)?;
        let mut previous = first;
        let mut segments = Vec::new();
        while let Some((&tag, points)) = data.split_first() {
            data = points;
            let kind = match tag {
                0.0 => Interpolation::Linear,
                1.0 => Interpolation::Cubic(key(&mut data, true)?, key(&mut data, true)?),
                2.0 => Interpolation::Stepped,
                3.0 => Interpolation::InverseStepped,
                _ => return Err(Error::Invalid("unknown motion segment")),
            };
            let end = key(&mut data, false)?;
            if end.time <= previous.time {
                return Err(Error::Invalid("motion segment times must increase"));
            }
            if restricted
                && let Interpolation::Cubic(a, b) = kind
                && (!(previous.time..=end.time).contains(&a.time)
                    || !(previous.time..=end.time).contains(&b.time))
            {
                return Err(Error::Invalid(
                    "motion Bezier handle lies outside its time interval",
                ));
            }
            segments.push(Segment { end, kind });
            previous = end;
        }
        Ok(Self {
            id: file.id,
            first,
            segments,
            fade_in: resolve_fade_time(file.fade_in_time, global_fade_in)?,
            fade_out: resolve_fade_time(file.fade_out_time, global_fade_out)?,
        })
    }

    fn at(&self, time: f32) -> f32 {
        if time <= self.first.time {
            return self.first.value;
        }
        let index = self
            .segments
            .partition_point(|segment| segment.end.time <= time);
        let start = if index == 0 {
            self.first
        } else {
            self.segments[index - 1].end
        };
        let Some(segment) = self.segments.get(index) else {
            return start.value;
        };
        match segment.kind {
            Interpolation::Linear => mix(
                start.value,
                segment.end.value,
                (time - start.time) / (segment.end.time - start.time),
            ),
            Interpolation::Cubic(a, b) => {
                // Solve the time component before sampling the value. Some
                // authored curves use nonuniform spacing in their handles.
                let mut low = 0.0;
                let mut high = 1.0;
                for _ in 0..20 {
                    let mid = (low + high) * 0.5;
                    if cubic(start.time, a.time, b.time, segment.end.time, mid) < time {
                        low = mid;
                    } else {
                        high = mid;
                    }
                }
                cubic(
                    start.value,
                    a.value,
                    b.value,
                    segment.end.value,
                    (low + high) * 0.5,
                )
            }
            Interpolation::Stepped => start.value,
            Interpolation::InverseStepped => segment.end.value,
        }
    }
}

fn resolve_fade_time(value: Option<f32>, default: f32) -> Result<f32> {
    match value {
        Some(time) if !time.is_finite() => Err(Error::Invalid("fade time must be finite")),
        Some(time) if time >= 0.0 => Ok(time),
        _ => Ok(default),
    }
}

fn key(data: &mut &[f32], allow_negative_time: bool) -> Result<Key> {
    let Some((&[time, value], rest)) = data.split_first_chunk::<2>() else {
        return Err(Error::Invalid("incomplete motion key"));
    };
    if !time.is_finite() || !value.is_finite() || (!allow_negative_time && time < 0.0) {
        return Err(Error::Invalid("invalid motion key"));
    }
    *data = rest;
    Ok(Key { time, value })
}

fn mix(a: f32, b: f32, alpha: f32) -> f32 {
    a * (1.0 - alpha) + b * alpha
}

fn cubic(a: f32, b: f32, c: f32, d: f32, t: f32) -> f32 {
    let (ab, bc, cd) = (mix(a, b, t), mix(b, c, t), mix(c, d, t));
    mix(mix(ab, bc, t), mix(bc, cd, t), t)
}

fn fade(elapsed: f32, duration: f32) -> f32 {
    if duration <= 0.0 || elapsed >= duration {
        return 1.0;
    }
    0.5 - 0.5 * (std::f32::consts::PI * (elapsed / duration).max(0.0)).cos()
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ExpressionFile {
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
    #[serde(default)]
    parameters: Vec<ExpressionParameter>,
}

#[derive(Clone)]
pub struct Expression {
    fade_in_time: f32,
    fade_out_time: f32,
    parameters: Vec<ExpressionParameter>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ExpressionParameter {
    id: String,
    value: f32,
    #[serde(default)]
    blend: Blend,
}

#[derive(Clone, Default, Deserialize)]
enum Blend {
    #[default]
    Add,
    Multiply,
    Overwrite,
}

impl Expression {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_fades_and_limit(path, None, None, MAX_ANIMATION_BYTES)
    }

    pub(crate) fn open_with_limit(path: &Path, limit: u64) -> Result<Self> {
        Self::open_with_fades_and_limit(path, None, None, limit)
    }

    pub(crate) fn open_with_fades_and_limit(
        path: &Path,
        fade_in: Option<f32>,
        fade_out: Option<f32>,
        limit: u64,
    ) -> Result<Self> {
        let bytes = read_bounded(path, limit)?;
        Self::parse_with_fades(&bytes, fade_in, fade_out)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Self::parse_with_fades(bytes, None, None)
    }

    fn parse_with_fades(bytes: &[u8], fade_in: Option<f32>, fade_out: Option<f32>) -> Result<Self> {
        let file: ExpressionFile = parse_json(bytes)?;
        let meta_fade_in = resolve_fade_time(file.fade_in_time, DEFAULT_FADE_TIME)?;
        let meta_fade_out = resolve_fade_time(file.fade_out_time, DEFAULT_FADE_TIME)?;
        Ok(Self {
            fade_in_time: resolve_fade_time(fade_in, meta_fade_in)?,
            fade_out_time: resolve_fade_time(fade_out, meta_fade_out)?,
            parameters: file.parameters,
        })
    }

    pub fn fade_in_time(&self) -> f32 {
        self.fade_in_time
    }

    pub fn fade_out_time(&self) -> f32 {
        self.fade_out_time
    }

    pub fn fade_in_weight(&self, elapsed: f32) -> f32 {
        fade(elapsed, self.fade_in_time)
    }

    pub fn fade_out_weight(&self, elapsed: f32) -> f32 {
        1.0 - fade(elapsed, self.fade_out_time)
    }

    /// Layers the expression onto a fresh model or tracked pose.
    pub fn apply(&self, pose: &mut ParameterPose, weight: f32) {
        if !weight.is_finite() {
            return;
        }
        let weight = weight.clamp(0.0, 1.0);
        for parameter in &self.parameters {
            if let Some(value) = pose.get_mut(&parameter.id) {
                match parameter.blend {
                    Blend::Add => *value += parameter.value * weight,
                    Blend::Multiply => *value *= mix(1.0, parameter.value, weight),
                    Blend::Overwrite => *value = mix(*value, parameter.value, weight),
                }
            }
        }
    }
}

pub(crate) fn parse_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    serde_json::from_slice(bytes).map_err(Error::Manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_segment_types_and_restores_base_after_motion() {
        let motion = Motion::parse(
            br#"{
            "Version":3,"Meta":{"Duration":4,"FadeInTime":0,"FadeOutTime":0},"Curves":[
                {"Target":"Parameter","Id":"Head","Segments":[0,0,0,1,2,1,1,2,1,4,2,4,2,3,6,3,4,8]}
            ]
        }"#,
        )
        .unwrap();
        for (time, expected) in [(0.5, 1.0), (1.125, 3.0), (2.5, 4.0), (3.5, 8.0), (4.1, 0.0)] {
            let mut pose = ParameterPose::from([("Head".into(), 0.0)]);
            motion.apply(&mut pose, time, 1.0);
            assert!((pose["Head"] - expected).abs() < 0.0001);
        }
    }

    #[test]
    fn rejects_truncated_curves() {
        let bytes = br#"{"Version":3,"Meta":{"Duration":1},"Curves":[{"Target":"Parameter","Id":"P","Segments":[0,0,1,0.5,0.5]}]}"#;
        assert!(Motion::parse(bytes).is_err());
    }

    #[test]
    fn blends_expression_using_each_operation() {
        let expression = Expression::parse(
            br#"{"Parameters":[
            {"Id":"A","Value":2,"Blend":"Add"},
            {"Id":"B","Value":3,"Blend":"Multiply"},
            {"Id":"C","Value":0,"Blend":"Overwrite"}
        ]}"#,
        )
        .unwrap();
        let mut pose =
            ParameterPose::from([("A".into(), 1.0), ("B".into(), 1.0), ("C".into(), 1.0)]);
        expression.apply(&mut pose, 0.5);
        assert_eq!((pose["A"], pose["B"], pose["C"]), (2.0, 2.0, 0.5));
    }

    #[test]
    fn parses_and_samples_model_only_curves() {
        let motion = Motion::parse(
            br#"{
            "Version":3,
            "Meta":{"Duration":2,"FadeInTime":0,"FadeOutTime":0},
            "Curves":[
                {"Target":"Model","Id":"Opacity","Segments":[0,1,0,2,0]},
                {"Target":"Model","Id":"EyeBlink","Segments":[0,1,0,1,0,0,2,1]},
                {"Target":"Model","Id":"LipSync","Segments":[0,0,0,2,0.8]}
            ]
        }"#,
        )
        .unwrap();
        let mut pose = ModelPose::default();
        motion.apply_model(&mut pose, 1.0, 1.0);
        assert!((pose.model_opacity - 0.5).abs() < 1e-5);
        assert!((pose.eye_blink.unwrap() - 0.0).abs() < 1e-5);
        assert!((pose.lip_sync.unwrap() - 0.4).abs() < 1e-5);
    }

    #[test]
    fn parses_motion_user_data_and_queries_loop_and_non_loop_intervals() {
        let bytes = br#"{
            "Version":3,
            "Meta":{"Duration":4,"Loop":true,"FadeInTime":0,"FadeOutTime":0},
            "Curves":[{"Target":"Parameter","Id":"P","Segments":[0,0,0,4,1]}],
            "UserData":[
                {"Time":4.0,"Value":"end"},
                {"Time":0.0,"Value":"start"},
                {"Time":1.5,"Value":"mid"}
            ]
        }"#;
        let looping = Motion::parse(bytes).unwrap();
        assert_eq!(
            looping
                .user_data()
                .iter()
                .map(|e| (e.time, e.value.as_str()))
                .collect::<Vec<_>>(),
            vec![(0.0, "start"), (1.5, "mid"), (4.0, "end")]
        );
        let values = |prev, curr| {
            looping
                .events_between(prev, curr)
                .into_iter()
                .map(|e| e.value.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(values(0.0, 0.0), vec!["start"]);
        assert_eq!(values(0.0, 4.0), vec!["start", "mid", "end"]);
        assert_eq!(values(3.5, 4.0), vec!["end"]);
        assert_eq!(values(3.5, 0.5), vec!["end", "start"]);
        assert_eq!(values(3.5, 4.5), vec!["end", "start"]);
        assert_eq!(values(4.0, 4.5), vec!["start"]);

        let non_looping = Motion::parse(
            br#"{
            "Version":3,
            "Meta":{"Duration":4,"Loop":false},
            "Curves":[{"Target":"Parameter","Id":"P","Segments":[0,0,0,4,1]}],
            "UserData":[
                {"Time":0.0,"Value":"start"},
                {"Time":1.5,"Value":"mid"},
                {"Time":4.0,"Value":"end"}
            ]
        }"#,
        )
        .unwrap();
        let nl_values = |prev, curr| {
            non_looping
                .events_between(prev, curr)
                .into_iter()
                .map(|e| e.value.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(nl_values(0.0, 0.0), vec!["start"]);
        assert_eq!(nl_values(0.0, 1.5), vec!["start", "mid"]);
        assert_eq!(nl_values(3.5, 4.0), vec!["end"]);
        assert!(nl_values(3.5, 0.5).is_empty());
    }

    #[test]
    fn resolves_cubism_fade_defaults_and_zero_cuts() {
        let omitted = Motion::parse(
            br#"{"Version":3,"Meta":{"Duration":4},"Curves":[{"Target":"Parameter","Id":"P","Segments":[0,0,0,4,4]}]}"#,
        )
        .unwrap();
        assert_eq!(omitted.fade_in_time(), 1.0);
        assert_eq!(omitted.fade_out_time(), 1.0);

        let negative = Motion::parse(
            br#"{"Version":3,"Meta":{"Duration":4,"FadeInTime":-1,"FadeOutTime":-1},"Curves":[{"Target":"Parameter","Id":"P","FadeInTime":-1,"FadeOutTime":-1,"Segments":[0,0,0,4,4]}]}"#,
        )
        .unwrap();
        assert_eq!(negative.fade_in_time(), 1.0);
        assert_eq!(negative.fade_out_time(), 1.0);
        let mut pose = ParameterPose::from([("P".into(), 0.0)]);
        negative.apply(&mut pose, 0.5, 1.0);
        // Halfway through a 1.0s smooth cosine fade, fade weight = 0.5, curve value = 0.5 -> 0.25.
        assert!((pose["P"] - 0.25).abs() < 1e-5);

        let zero_cut = Motion::parse_with_fades(
            br#"{"Version":3,"Meta":{"Duration":4,"FadeInTime":0.5,"FadeOutTime":0.5},"Curves":[{"Target":"Parameter","Id":"P","Segments":[0,0,0,4,4]}]}"#,
            Some(0.0),
            Some(-1.0),
        )
        .unwrap();
        assert_eq!(zero_cut.fade_in_time(), 0.0);
        assert_eq!(zero_cut.fade_out_time(), 0.5);
        let mut pose = ParameterPose::from([("P".into(), 0.0)]);
        zero_cut.apply(&mut pose, 0.5, 1.0);
        assert!((pose["P"] - 0.5).abs() < 1e-5);

        let exp_default = Expression::parse(br#"{"Parameters":[]}"#).unwrap();
        assert_eq!(exp_default.fade_in_time(), 1.0);
        assert_eq!(exp_default.fade_out_time(), 1.0);
        let exp_neg =
            Expression::parse(br#"{"FadeInTime":-1,"FadeOutTime":0,"Parameters":[]}"#).unwrap();
        assert_eq!(exp_neg.fade_in_time(), 1.0);
        assert_eq!(exp_neg.fade_out_time(), 0.0);
    }

    #[test]
    fn respects_are_beziers_restricted_flag() {
        let unrestricted_bytes = br#"{
            "Version":3,
            "Meta":{"Duration":2,"Loop":false,"AreBeziersRestricted":false,"FadeInTime":0,"FadeOutTime":0},
            "Curves":[
                {"Target":"Parameter","Id":"P","Segments":[0,0,1,-0.25,0.2,2.25,0.8,2,1]}
            ]
        }"#;
        let motion = Motion::parse(unrestricted_bytes).unwrap();
        let mut pose = ParameterPose::from([("P".into(), 0.0)]);
        motion.apply(&mut pose, 1.0, 1.0);
        assert!((pose["P"] - 0.5).abs() < 1e-4);

        let restricted_bytes = br#"{
            "Version":3,
            "Meta":{"Duration":2,"AreBeziersRestricted":true},
            "Curves":[
                {"Target":"Parameter","Id":"P","Segments":[0,0,1,-0.25,0.2,2.25,0.8,2,1]}
            ]
        }"#;
        assert!(Motion::parse(restricted_bytes).is_err());
    }
}
