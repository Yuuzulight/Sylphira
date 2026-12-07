//! Fixed-step pendulum evaluation for authored Cubism physics groups.

use std::collections::BTreeMap;
use std::ops::{Add, Mul, Neg, Sub};
use std::path::Path;

use serde::Deserialize;

use crate::animation::{ParameterPose, parse_json};
use crate::{Error, Result, read_bounded};

#[derive(Clone, Copy, Debug)]
pub struct ParameterRange {
    pub minimum: f32,
    pub default: f32,
    pub maximum: f32,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Point {
    x: f32,
    y: f32,
}

impl Point {
    const UP: Self = Self { x: 0.0, y: 1.0 };

    fn unit(self, otherwise: Self) -> Self {
        let length = self.x.hypot(self.y);
        if length > f32::EPSILON && length.is_finite() {
            self * length.recip()
        } else {
            otherwise
        }
    }

    fn rotate(self, radians: f32) -> Self {
        let (sin, cos) = radians.sin_cos();
        Self {
            x: self.x * cos - self.y * sin,
            y: self.x * sin + self.y * cos,
        }
    }

    fn angle_to(self, other: Self) -> f32 {
        (self.x * other.y - self.y * other.x).atan2(self.x * other.x + self.y * other.y)
    }
}

impl Add for Point {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
        }
    }
}
impl Sub for Point {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self {
            x: self.x - other.x,
            y: self.y - other.y,
        }
    }
}
impl Mul<f32> for Point {
    type Output = Self;
    fn mul(self, scale: f32) -> Self {
        Self {
            x: self.x * scale,
            y: self.y * scale,
        }
    }
}
impl Neg for Point {
    type Output = Self;
    fn neg(self) -> Self {
        self * -1.0
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PhysicsFile {
    version: u32,
    meta: Metadata,
    physics_settings: Vec<GroupFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Metadata {
    fps: Option<f32>,
    effective_forces: Forces,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Forces {
    gravity: Point,
    wind: Point,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GroupFile {
    input: Vec<Source>,
    output: Vec<Destination>,
    vertices: Vec<Vertex>,
    normalization: Normalization,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Normalization {
    position: RangeFile,
    angle: RangeFile,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RangeFile {
    minimum: f32,
    default: f32,
    maximum: f32,
}

impl RangeFile {
    fn is_valid(&self) -> bool {
        self.minimum.is_finite()
            && self.maximum.is_finite()
            && (self.minimum..=self.maximum).contains(&self.default)
    }

    fn value(&self, input: f32, range: ParameterRange) -> f32 {
        let input = input.clamp(range.minimum, range.maximum);
        // Live2D normalizes around the midpoint of the authored limits.
        let center = range.minimum.midpoint(range.maximum);
        let (source, target) = if input >= center {
            (range.maximum, self.maximum)
        } else {
            (range.minimum, self.minimum)
        };
        let width = source - center;
        if width.abs() <= f32::EPSILON {
            self.default
        } else {
            self.default + (input - center) / width * (target - self.default)
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Channel {
    id: String,
    target: String,
}

#[derive(Clone, Copy, Deserialize)]
enum Component {
    X,
    Y,
    Angle,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Source {
    source: Channel,
    weight: f32,
    #[serde(rename = "Type")]
    component: Component,
    reflect: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Destination {
    destination: Channel,
    vertex_index: usize,
    scale: f32,
    weight: f32,
    #[serde(rename = "Type")]
    component: Component,
    reflect: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Vertex {
    position: Point,
    mobility: f32,
    delay: f32,
    acceleration: f32,
    radius: f32,
}

struct Particle {
    position: Point,
    velocity: Point,
}

struct Output {
    channel: Destination,
    range: ParameterRange,
    previous: f32,
    current: f32,
}

struct Group {
    input: Vec<(Source, ParameterRange)>,
    output: Vec<Output>,
    vertices: Vec<Vertex>,
    particles: Vec<Particle>,
    normalization: Normalization,
    previous_up: Point,
}

pub struct Physics {
    groups: Vec<Group>,
    gravity_up: Point,
    wind: Point,
    step_seconds: f64,
    available: f64,
    previous_inputs: ParameterPose,
    working_pose: ParameterPose,
    initialized: bool,
}

impl Physics {
    pub fn open(path: &Path, ranges: &BTreeMap<String, ParameterRange>) -> Result<Self> {
        Self::parse(&read_bounded(path, 8 * 1024 * 1024)?, ranges)
    }

    pub fn parse(bytes: &[u8], ranges: &BTreeMap<String, ParameterRange>) -> Result<Self> {
        let file: PhysicsFile = parse_json(bytes)?;
        let fps = file.meta.fps.filter(|fps| *fps > 0.0).unwrap_or(60.0);
        if file.version != 3 || !fps.is_finite() || !(1.0..=240.0).contains(&fps) {
            return Err(Error::Invalid(
                "unsupported Cubism physics version or frame rate",
            ));
        }
        if ranges.values().any(|range| {
            !range.minimum.is_finite()
                || !range.maximum.is_finite()
                || !(range.minimum..=range.maximum).contains(&range.default)
        }) {
            return Err(Error::Invalid("invalid model parameter ranges for physics"));
        }
        let Forces { gravity, wind } = file.meta.effective_forces;
        if [gravity.x, gravity.y, wind.x, wind.y]
            .iter()
            .any(|value| !value.is_finite())
        {
            return Err(Error::Invalid("invalid physics forces"));
        }
        let gravity_up = (-gravity).unit(Point::UP);
        let groups = file
            .physics_settings
            .into_iter()
            .map(|group| Group::new(group, ranges, gravity_up))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            groups,
            gravity_up,
            wind,
            step_seconds: 1.0 / f64::from(fps),
            available: 0.0,
            previous_inputs: ParameterPose::new(),
            working_pose: ParameterPose::new(),
            initialized: false,
        })
    }

    pub fn reset(&mut self) {
        self.available = 0.0;
        self.initialized = false;
        for group in &mut self.groups {
            group.previous_up = self.gravity_up;
            for (particle, vertex) in group.particles.iter_mut().zip(&group.vertices) {
                particle.position = vertex.position;
                particle.velocity = Point::default();
            }
            for output in &mut group.output {
                output.previous = output.range.default;
                output.current = output.range.default;
            }
        }
    }

    /// Applies physics to a fresh animated or tracked pose. The authored
    /// cadence is independent of presentation, with catch-up after a stall
    /// bounded to a quarter of a second.
    pub fn apply(&mut self, pose: &mut ParameterPose, elapsed_seconds: f32) {
        let elapsed = if elapsed_seconds.is_finite() {
            f64::from(elapsed_seconds.clamp(0.0, 0.25))
        } else {
            0.0
        };
        if !self.initialized {
            self.previous_inputs.clone_from(pose);
            self.initialized = true;
        }
        let mut into_frame = self.step_seconds - self.available;
        self.available += elapsed;
        while self.available + 1.0e-8 >= self.step_seconds {
            let t = if elapsed > 0.0 {
                (into_frame / elapsed).clamp(0.0, 1.0) as f32
            } else {
                1.0
            };
            self.working_pose.clone_from(pose);
            for (id, value) in &mut self.working_pose {
                if let Some(previous) = self.previous_inputs.get(id) {
                    *value = blend(*previous, *value, t);
                }
            }
            for group in &mut self.groups {
                group.step(
                    &mut self.working_pose,
                    self.gravity_up,
                    self.wind,
                    self.step_seconds as f32,
                );
            }
            self.available = (self.available - self.step_seconds).max(0.0);
            into_frame += self.step_seconds;
        }
        self.previous_inputs.clone_from(pose);
        let t = (self.available / self.step_seconds).clamp(0.0, 1.0) as f32;
        for group in &self.groups {
            for output in &group.output {
                output.apply(pose, blend(output.previous, output.current, t));
            }
        }
    }
}

impl Group {
    fn new(file: GroupFile, ranges: &BTreeMap<String, ParameterRange>, up: Point) -> Result<Self> {
        if file.vertices.len() < 2
            || file.output.iter().any(|output| {
                output.vertex_index == 0 || output.vertex_index >= file.vertices.len()
            })
        {
            return Err(Error::Invalid("invalid physics vertex indices"));
        }
        if !file.normalization.position.is_valid()
            || !file.normalization.angle.is_valid()
            || file.input.iter().any(|input| !input.weight.is_finite())
            || file
                .output
                .iter()
                .any(|output| !output.weight.is_finite() || !output.scale.is_finite())
            || file.vertices.iter().any(|vertex| {
                [
                    vertex.position.x,
                    vertex.position.y,
                    vertex.mobility,
                    vertex.delay,
                    vertex.acceleration,
                    vertex.radius,
                ]
                .iter()
                .any(|value| !value.is_finite())
                    || vertex.radius < 0.0
            })
        {
            return Err(Error::Invalid("invalid physics group settings"));
        }
        let particles = file
            .vertices
            .iter()
            .map(|vertex| Particle {
                position: vertex.position,
                velocity: Point::default(),
            })
            .collect();
        let input = file
            .input
            .into_iter()
            .filter_map(|input| {
                let range = ranges.get(&input.source.id)?;
                (input.source.target == "Parameter").then_some((input, *range))
            })
            .collect();
        let output = file
            .output
            .into_iter()
            .filter_map(|channel| {
                let range = *ranges.get(&channel.destination.id)?;
                (channel.destination.target == "Parameter").then_some(Output {
                    channel,
                    range,
                    previous: range.default,
                    current: range.default,
                })
            })
            .collect();
        Ok(Self {
            input,
            output,
            vertices: file.vertices,
            particles,
            normalization: file.normalization,
            previous_up: up,
        })
    }

    fn step(&mut self, pose: &mut ParameterPose, up: Point, wind: Point, seconds: f32) {
        let mut anchor = Point::default();
        let mut tilt = 0.0;
        for (input, range) in &self.input {
            let Some(&value) = pose.get(&input.source.id).filter(|value| value.is_finite()) else {
                continue;
            };
            let limits = match input.component {
                Component::Angle => &self.normalization.angle,
                _ => &self.normalization.position,
            };
            let sign = if input.reflect { -1.0 } else { 1.0 };
            let signal =
                limits.value(value, *range) * input.weight.clamp(0.0, 100.0) / 100.0 * sign;
            match input.component {
                Component::X => anchor.x += signal,
                Component::Y => anchor.y += signal,
                Component::Angle => tilt += signal,
            }
        }
        let tilt = tilt.to_radians();
        let direction = up.rotate(tilt);
        let follow = self.previous_up.angle_to(direction) * 0.2;
        // The chain is expressed in the model frame, opposite motion of the anchor.
        self.particles[0].position = (-anchor).rotate(-tilt);
        let mut parent = self.particles[0].position;
        for (particle, vertex) in self.particles.iter_mut().zip(&self.vertices).skip(1) {
            let old = particle.position;
            let response = vertex.delay * seconds * 30.0;
            let force = direction * vertex.acceleration + wind;
            let offset = (old - parent).rotate(follow)
                + particle.velocity * response
                + force * (response * response);
            particle.position = parent + offset.unit(direction) * vertex.radius;
            particle.velocity = if response > f32::EPSILON {
                (particle.position - old) * (vertex.mobility / response)
            } else {
                Point::default()
            };
            parent = particle.position;
        }
        self.previous_up = direction;

        for output in &mut self.output {
            let index = output.channel.vertex_index;
            let link = self.particles[index].position - self.particles[index - 1].position;
            let value = match output.channel.component {
                Component::X => link.x,
                Component::Y => link.y,
                Component::Angle => {
                    let basis = if index > 1 {
                        self.particles[index - 1].position - self.particles[index - 2].position
                    } else {
                        up
                    };
                    basis.angle_to(link)
                }
            };
            let sign = if output.channel.reflect { -1.0 } else { 1.0 };
            output.previous = output.current;
            output.current = (value * output.channel.scale * sign)
                .clamp(output.range.minimum, output.range.maximum);
            output.apply(pose, output.current);
        }
    }
}

impl Output {
    fn apply(&self, pose: &mut ParameterPose, value: f32) {
        if let Some(current) = pose.get_mut(&self.channel.destination.id) {
            *current = blend(
                *current,
                value,
                self.channel.weight.clamp(0.0, 100.0) / 100.0,
            );
        }
    }
}

fn blend(from: f32, to: f32, weight: f32) -> f32 {
    from * (1.0 - weight) + to * weight
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authored_cadence_is_independent_of_presentation() {
        let rig = br#"{
            "Version":3,"Meta":{"Fps":60,"EffectiveForces":{"Gravity":{"X":0,"Y":-1},"Wind":{"X":0,"Y":0}}},
            "PhysicsSettings":[{
                "Input":[{"Source":{"Target":"Parameter","Id":"head"},"Weight":100,"Type":"Angle","Reflect":false}],
                "Output":[{"Destination":{"Target":"Parameter","Id":"hair"},"VertexIndex":1,
                           "Scale":2,"Weight":100,"Type":"Angle","Reflect":false}],
                "Vertices":[
                  {"Position":{"X":0,"Y":0},"Mobility":0,"Delay":0,"Acceleration":0,"Radius":0},
                  {"Position":{"X":0,"Y":2},"Mobility":0.7,"Delay":0.8,"Acceleration":1,"Radius":2}
                ],
                "Normalization":{
                    "Position":{"Minimum":-1,"Default":0,"Maximum":1},
                    "Angle":{"Minimum":-30,"Default":0,"Maximum":30}
                }
            }]
        }"#;
        let ranges = ["head", "hair"]
            .map(|id| {
                (
                    id.into(),
                    ParameterRange {
                        minimum: -1.0,
                        default: 0.0,
                        maximum: 1.0,
                    },
                )
            })
            .into();
        let evaluate = |presentation: usize| {
            let mut engine = Physics::parse(rig, &ranges).unwrap();
            let mut result = 0.0;
            for _ in 0..presentation {
                let mut pose = ParameterPose::from([("head".into(), 0.8), ("hair".into(), 0.0)]);
                engine.apply(&mut pose, 1.0 / presentation as f32);
                result = pose["hair"];
            }
            result
        };
        let normal = evaluate(60);
        assert!(normal > 0.5);
        assert!((normal - evaluate(30)).abs() < 1e-5);
        assert!((normal - evaluate(120)).abs() < 1e-5);
    }
}
