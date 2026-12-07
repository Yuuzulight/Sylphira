//! Sampling of Cubism motion and expression assets. Start each frame from a
//! fresh default or tracked pose before applying animation layers.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::{Error, Result, read_bounded};

pub type ParameterPose = BTreeMap<String, f32>;

/// A model's parameter values plus its part-opacity inputs.
#[derive(Clone, Debug, Default)]
pub struct ModelPose {
    pub parameters: ParameterPose,
    pub parts: BTreeMap<String, f32>,
}

const MAX_ANIMATION_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MotionFile {
    version: u32,
    meta: MotionMeta,
    curves: Vec<CurveFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MotionMeta {
    duration: f32,
    #[serde(default, rename = "Loop")]
    repeating: bool,
    #[serde(default)]
    fade_in_time: f32,
    #[serde(default)]
    fade_out_time: f32,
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

pub struct Motion {
    meta: MotionMeta,
    parameters: Vec<Curve>,
    parts: Vec<Curve>,
    unsupported_curves: usize,
}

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

struct Segment {
    end: Key,
    kind: Interpolation,
}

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
        let bytes = read_bounded(path, MAX_ANIMATION_BYTES)?;
        Self::parse_with_fades(&bytes, fade_in, fade_out)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Self::parse_with_fades(bytes, None, None)
    }

    fn parse_with_fades(bytes: &[u8], fade_in: Option<f32>, fade_out: Option<f32>) -> Result<Self> {
        let file: MotionFile = parse_json(bytes)?;
        let mut meta = file.meta;
        if let Some(fade) = fade_in.filter(|value| *value >= 0.0) {
            meta.fade_in_time = fade;
        }
        if let Some(fade) = fade_out.filter(|value| *value >= 0.0) {
            meta.fade_out_time = fade;
        }
        if file.version != 3 || !meta.duration.is_finite() || meta.duration <= 0.0 {
            return Err(Error::Invalid("invalid motion version or duration"));
        }
        let mut parameters = Vec::new();
        let mut parts = Vec::new();
        let mut unsupported_curves = 0;
        for file in file.curves {
            match file.target.as_str() {
                "Parameter" => parameters.push(Curve::parse(file, &meta)?),
                "PartOpacity" => parts.push(Curve::parse(file, &meta)?),
                _ => unsupported_curves += 1,
            }
        }
        if parameters.is_empty() && parts.is_empty() {
            return Err(Error::Invalid("motion has no supported curves"));
        }
        Ok(Self {
            meta,
            parameters,
            parts,
            unsupported_curves,
        })
    }

    pub fn duration(&self) -> f32 {
        self.meta.duration
    }

    pub fn is_looping(&self) -> bool {
        self.meta.repeating
    }

    /// Counts curves that the evaluator skips, such as model-level effects.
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

    /// Samples parameter and part-opacity channels. Resolve pose groups after
    /// applying all motion layers and before submitting the frame to Core.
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

    fn apply_curve(&self, curve: &Curve, value: &mut f32, elapsed: f32, time: f32, weight: f32) {
        let exit = if self.is_looping() {
            1.0
        } else {
            fade(self.duration() - time, curve.fade_out)
        };
        let alpha = weight.clamp(0.0, 1.0) * fade(elapsed, curve.fade_in) * exit;
        *value = mix(*value, curve.at(time), alpha);
    }
}

impl Curve {
    fn parse(file: CurveFile, meta: &MotionMeta) -> Result<Self> {
        let mut data = file.segments.as_slice();
        let first = key(&mut data)?;
        let mut previous = first;
        let mut segments = Vec::new();
        while let Some((&tag, points)) = data.split_first() {
            data = points;
            let kind = match tag {
                0.0 => Interpolation::Linear,
                1.0 => Interpolation::Cubic(key(&mut data)?, key(&mut data)?),
                2.0 => Interpolation::Stepped,
                3.0 => Interpolation::InverseStepped,
                _ => return Err(Error::Invalid("unknown motion segment")),
            };
            let end = key(&mut data)?;
            if end.time <= previous.time {
                return Err(Error::Invalid("motion segment times must increase"));
            }
            if let Interpolation::Cubic(a, b) = kind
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
        let duration = |local: Option<f32>, global: f32| {
            local.filter(|time| *time >= 0.0).unwrap_or(global).max(0.0)
        };
        Ok(Self {
            id: file.id,
            first,
            segments,
            fade_in: duration(file.fade_in_time, meta.fade_in_time),
            fade_out: duration(file.fade_out_time, meta.fade_out_time),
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

fn key(data: &mut &[f32]) -> Result<Key> {
    let Some((&[time, value], rest)) = data.split_first_chunk::<2>() else {
        return Err(Error::Invalid("incomplete motion key"));
    };
    if !time.is_finite() || !value.is_finite() || time < 0.0 {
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
pub struct Expression {
    #[serde(default)]
    fade_in_time: f32,
    #[serde(default)]
    fade_out_time: f32,
    parameters: Vec<ExpressionParameter>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ExpressionParameter {
    id: String,
    value: f32,
    #[serde(default)]
    blend: Blend,
}

#[derive(Default, Deserialize)]
enum Blend {
    #[default]
    Add,
    Multiply,
    Overwrite,
}

impl Expression {
    pub fn open(path: &Path) -> Result<Self> {
        let bytes = read_bounded(path, MAX_ANIMATION_BYTES)?;
        Self::parse(&bytes)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        parse_json(bytes)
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
            "Version":3,"Meta":{"Duration":4},"Curves":[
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
}
