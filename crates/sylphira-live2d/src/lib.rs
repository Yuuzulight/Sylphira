//! Local Live2D rendering with a caller-supplied Cubism Core.
pub mod animation;
mod core;
#[cfg(feature = "gpu")]
pub mod gpu;
pub mod physics;
pub mod pose;
mod raster;
mod scene;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use sylphira::Frame;

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Invalid(&'static str),
    UnsupportedMoc(u32),
    Io(std::io::Error),
    Library(libloading::Error),
    Manifest(serde_json::Error),
    Texture(png::DecodingError),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message) => formatter.write_str(message),
            Self::UnsupportedMoc(version) => {
                write!(formatter, "unsupported MOC3 format revision {version}")
            }
            Self::Io(error) => write!(formatter, "model file: {error}"),
            Self::Library(error) => write!(formatter, "Cubism Core: {error}"),
            Self::Manifest(error) => write!(formatter, "Cubism JSON: {error}"),
            Self::Texture(error) => write!(formatter, "model texture: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<libloading::Error> for Error {
    fn from(error: libloading::Error) -> Self {
        Self::Library(error)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Manifest {
    version: u32,
    file_references: References,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct References {
    moc: String,
    textures: Vec<String>,
    #[serde(default)]
    motions: BTreeMap<String, Vec<MotionReference>>,
    #[serde(default)]
    expressions: Vec<ExpressionReference>,
    pose: Option<String>,
    physics: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MotionReference {
    file: String,
    fade_in_time: Option<f32>,
    fade_out_time: Option<f32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ExpressionReference {
    name: String,
    file: String,
}

/// A Live2D model and its decoded atlases. The host drives parameters and rendering.
pub struct Live2dModel {
    model: core::Model,
    textures: Vec<raster::Texture>,
    folder: PathBuf,
    motions: BTreeMap<String, Vec<MotionReference>>,
    expressions: Vec<ExpressionReference>,
    pose: Option<String>,
    physics: Option<String>,
}

impl Live2dModel {
    /// Opens a model3.json (Cubism 3 through 5.3+, including extended
    /// blending and offscreen composition when supported by the supplied Core).
    ///
    /// # Safety
    /// Use a trusted Cubism Core binary and trusted model assets. Core executes
    /// native code and parses the MOC3 in-process, even for consistency checks.
    pub unsafe fn open(core_path: &Path, manifest_path: &Path) -> Result<Self> {
        let manifest_path = manifest_path.canonicalize()?;
        let root = manifest_path
            .parent()
            .ok_or(Error::Invalid("missing model directory"))?;
        let bytes = read_bounded(&manifest_path, 2 * 1024 * 1024)?;
        let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
        let manifest: Manifest = serde_json::from_slice(bytes).map_err(Error::Manifest)?;
        if manifest.version != 3 || !(1..=16).contains(&manifest.file_references.textures.len()) {
            return Err(Error::Invalid(
                "expected a version 3 model with 1 to 16 textures",
            ));
        }
        let path = model_asset(root, &manifest.file_references.moc)?;
        let moc = read_bounded(&path, 64 * 1024 * 1024)?;
        // SAFETY: the caller supplied a trusted Core and model.
        let model = unsafe { core::Model::open(core_path, &moc)? };
        let mut remaining = 384 * 1024 * 1024;
        let mut textures = Vec::new();
        for relative in &manifest.file_references.textures {
            let path = model_asset(root, relative)?;
            let texture = raster::Texture::open(BufReader::new(File::open(path)?), remaining)?;
            remaining -= texture.byte_len();
            textures.push(texture);
        }
        Ok(Self {
            model,
            textures,
            folder: root.to_owned(),
            motions: manifest.file_references.motions,
            expressions: manifest.file_references.expressions,
            pose: manifest.file_references.pose,
            physics: manifest.file_references.physics,
        })
    }

    /// Loads a motion from the model's manifest by group and zero-based index.
    pub fn motion(&self, group: &str, index: usize) -> Result<Option<animation::Motion>> {
        let Some(motion) = self
            .motions
            .get(group)
            .and_then(|motions| motions.get(index))
        else {
            return Ok(None);
        };
        let path = model_asset(&self.folder, &motion.file)?;
        animation::Motion::open_with_fades(&path, motion.fade_in_time, motion.fade_out_time)
            .map(Some)
    }

    /// Loads the first motion in the authored Idle group, if one is present.
    pub fn idle_motion(&self) -> Result<Option<animation::Motion>> {
        let Some(group) = self
            .motions
            .keys()
            .find(|name| name.eq_ignore_ascii_case("idle"))
        else {
            return Ok(None);
        };
        self.motion(group, 0)
    }

    /// Loads an expression exposed by name in the model's manifest.
    pub fn expression(&self, name: &str) -> Result<Option<animation::Expression>> {
        let Some(expression) = self
            .expressions
            .iter()
            .find(|expression| expression.name == name)
        else {
            return Ok(None);
        };
        let path = model_asset(&self.folder, &expression.file)?;
        animation::Expression::open(&path).map(Some)
    }

    /// Loads the authored physics rig using this model's parameter ranges.
    pub fn physics(&self) -> Result<Option<physics::Physics>> {
        self.physics
            .as_deref()
            .map(|path| {
                physics::Physics::open(
                    &model_asset(&self.folder, path)?,
                    &self.model.parameter_ranges(),
                )
            })
            .transpose()
    }

    /// Returns the valid range and default for each authored parameter.
    pub fn parameter_ranges(&self) -> BTreeMap<String, physics::ParameterRange> {
        self.model.parameter_ranges()
    }

    /// Loads the optional part transition table declared by the model.
    pub fn pose_controller(&self) -> Result<Option<pose::PoseController>> {
        self.pose
            .as_deref()
            .map(|path| pose::PoseController::open(&model_asset(&self.folder, path)?))
            .transpose()
    }

    /// Returns the authored defaults for all parameters and part opacities.
    pub fn default_model_pose(&self) -> animation::ModelPose {
        self.model.default_model_pose()
    }

    /// Applies model parameters and part opacities in one Core update.
    pub fn apply_model_pose(&mut self, pose: &animation::ModelPose) -> Result<bool> {
        self.model.apply_model_pose(pose)
    }

    /// Updates a named Cubism parameter, clamped to the model's range.
    /// Returns true when a parameter changed.
    pub fn set_parameter(&mut self, name: &str, value: f32) -> Result<bool> {
        self.model.set_parameter(name, value)
    }

    /// Returns the authored default for each model parameter.
    pub fn default_pose(&self) -> animation::ParameterPose {
        self.model.default_pose()
    }

    /// Applies a complete parameter pose and updates the model once.
    pub fn apply_pose(&mut self, pose: &animation::ParameterPose) -> Result<bool> {
        self.model
            .set_parameters(pose.iter().map(|(name, &value)| (name.as_str(), value)))
    }

    /// Renders the current pose to a transparent premultiplied BGRA frame.
    pub fn render(&self, width: u32, height: u32) -> Result<Frame> {
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Err(Error::Invalid("output dimensions must be in 1..=4096"));
        }
        raster::render(&self.model, &self.textures, width, height)
    }
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::Invalid("model file exceeds its size limit"));
    }
    Ok(bytes)
}

fn model_asset(root: &Path, relative: &str) -> Result<std::path::PathBuf> {
    let path = Path::new(relative);
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err(Error::Invalid(
            "model asset must be relative to the model directory",
        ));
    }
    let path = fs::canonicalize(root.join(path))?;
    if !path.starts_with(root) {
        return Err(Error::Invalid(
            "model asset points outside the model directory",
        ));
    }
    Ok(path)
}
