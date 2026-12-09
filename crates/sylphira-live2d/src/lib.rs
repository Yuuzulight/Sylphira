//! Local Live2D rendering with a caller-supplied Cubism Core.
pub mod animation;
pub mod audio;
mod core;
#[cfg(feature = "gpu")]
pub mod gpu;
pub mod physics;
pub mod playback;
pub mod pose;
mod raster;
mod scene;
pub mod tracking;
pub mod vtube;

pub use audio::{AudioLipSyncAnalyzer, AudioLipSyncConfig};
pub use playback::{
    BreathController, ExpressionPlayer, EyeBlinkController, IdleOrder, LipSyncController,
    Live2dAvatar, Live2dPlayer, LookAtController, MotionEvent, MotionPlayer, MotionPriority,
    TrackingInputs,
};
pub use tracking::{
    ChannelConfig, TrackingConfig, TrackingController, TrackingError, TrackingFrame,
    parse_ifacialmocap_packet, parse_json_packet, parse_vmc_packet,
};
pub use vtube::{
    VtubeConfig, VtubeFileReferences, VtubeHotkey, VtubeHotkeyAction, VtubeParameterMapping,
    VtubePhysicsSettings, resolve_vtube_asset,
};

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use sylphira::Frame;

const MAX_METADATA_BYTES: u64 = 8 * 1024 * 1024;

/// A rectangle in model canvas pixel space (top-left origin, matching `Canvas::size`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct RegionTransform {
    unit: f32,
    pixel_origin: scene::Point,
    #[cfg(feature = "gpu")]
    ndc_origin: scene::Point,
    #[cfg(feature = "gpu")]
    inv_half_width: f32,
    #[cfg(feature = "gpu")]
    inv_half_height: f32,
}

impl RegionTransform {
    pub(crate) fn new(
        canvas: &core::Canvas,
        region: CanvasRect,
        target_width: u32,
        target_height: u32,
    ) -> Result<Self> {
        if !(1..=4096).contains(&target_width) || !(1..=4096).contains(&target_height) {
            return Err(Error::Invalid("output dimensions must be in 1..=4096"));
        }
        if !region.x.is_finite()
            || !region.y.is_finite()
            || !region.width.is_finite()
            || region.width <= 0.0
            || !region.height.is_finite()
            || region.height <= 0.0
        {
            return Err(Error::Invalid(
                "canvas region must be finite with positive dimensions",
            ));
        }
        let width = target_width as f32;
        let height = target_height as f32;
        let scale = (width / region.width).min(height / region.height);
        let unit = canvas.pixels_per_unit * scale;
        let pixel_origin = scene::Point {
            x: (width - region.width * scale) * 0.5 + (canvas.origin.x - region.x) * scale,
            y: (height - region.height * scale) * 0.5 + (canvas.origin.y - region.y) * scale,
        };
        #[cfg(feature = "gpu")]
        let ndc_origin = scene::Point {
            x: (canvas.origin.x - (region.x + region.width * 0.5)) * scale,
            y: (region.y + region.height * 0.5 - canvas.origin.y) * scale,
        };
        Ok(Self {
            unit,
            pixel_origin,
            #[cfg(feature = "gpu")]
            ndc_origin,
            #[cfg(feature = "gpu")]
            inv_half_width: 2.0 / width,
            #[cfg(feature = "gpu")]
            inv_half_height: 2.0 / height,
        })
    }

    pub(crate) fn to_pixel(self, point: scene::Point) -> scene::Point {
        scene::Point {
            x: self.pixel_origin.x + point.x * self.unit,
            y: self.pixel_origin.y - point.y * self.unit,
        }
    }

    #[cfg(feature = "gpu")]
    pub(crate) fn to_ndc(self, point: scene::Point) -> [f32; 2] {
        [
            (self.ndc_origin.x + point.x * self.unit) * self.inv_half_width,
            (self.ndc_origin.y + point.y * self.unit) * self.inv_half_height,
        ]
    }
}

/// Configurable resource limits when loading a Live2D model and its assets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadLimits {
    pub max_manifest_bytes: u64,
    pub max_moc_bytes: u64,
    pub max_textures: usize,
    pub max_texture_bytes: usize,
    pub max_animation_bytes: u64,
}

impl LoadLimits {
    /// Standard limits supporting up to 32 textures and 1024 MiB decoded atlases.
    pub const fn standard() -> Self {
        Self {
            max_manifest_bytes: 4 * 1024 * 1024,
            max_moc_bytes: 128 * 1024 * 1024,
            max_textures: 32,
            max_texture_bytes: 1024 * 1024 * 1024,
            max_animation_bytes: 16 * 1024 * 1024,
        }
    }

    /// Elevated limits for extreme rigs with up to 64 textures and 2048 MiB decoded atlases.
    pub const fn extreme() -> Self {
        Self {
            max_manifest_bytes: 8 * 1024 * 1024,
            max_moc_bytes: 256 * 1024 * 1024,
            max_textures: 64,
            max_texture_bytes: 2048 * 1024 * 1024,
            max_animation_bytes: 32 * 1024 * 1024,
        }
    }
}

impl Default for LoadLimits {
    fn default() -> Self {
        Self::standard()
    }
}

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
    #[serde(default)]
    groups: Vec<ModelGroup>,
    #[serde(default)]
    hit_areas: Vec<HitArea>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct References {
    moc: String,
    textures: Vec<String>,
    #[serde(default)]
    motions: BTreeMap<String, Vec<MotionInfo>>,
    #[serde(default)]
    expressions: Vec<ExpressionReference>,
    pose: Option<String>,
    physics: Option<String>,
    display_info: Option<String>,
    user_data: Option<String>,
}

/// Metadata for a motion entry declared in `.model3.json`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MotionInfo {
    pub file: String,
    pub fade_in_time: Option<f32>,
    pub fade_out_time: Option<f32>,
}

/// A named parameter/part group declared in `.model3.json` (e.g. `EyeBlink`, `LipSync`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ModelGroup {
    pub target: String,
    pub name: String,
    #[serde(default)]
    pub ids: Vec<String>,
}

/// A hit-testable drawable region declared in `.model3.json`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct HitArea {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ExpressionReference {
    name: String,
    file: String,
}

/// Display metadata from a `.cdi3.json` file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayInfo {
    pub parameters: Vec<DisplayParameter>,
    pub parameter_groups: Vec<DisplayParameterGroup>,
    pub parts: Vec<DisplayPart>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DisplayParameter {
    pub id: String,
    #[serde(default)]
    pub group_id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DisplayParameterGroup {
    pub id: String,
    #[serde(default)]
    pub group_id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DisplayPart {
    pub id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DisplayInfoFile {
    version: Option<u32>,
    #[serde(default)]
    parameters: Vec<DisplayParameter>,
    #[serde(default)]
    parameter_groups: Vec<DisplayParameterGroup>,
    #[serde(default)]
    parts: Vec<DisplayPart>,
}

impl DisplayInfo {
    pub fn open(path: &Path) -> Result<Self> {
        Self::parse(&read_bounded(path, MAX_METADATA_BYTES)?)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let file: DisplayInfoFile = animation::parse_json(bytes)?;
        if file.version.unwrap_or(3) != 3 {
            return Err(Error::Invalid("expected a version 3 display info file"));
        }
        Ok(Self {
            parameters: file.parameters,
            parameter_groups: file.parameter_groups,
            parts: file.parts,
        })
    }

    pub fn parameter_name(&self, id: &str) -> Option<&str> {
        self.parameters
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.name.as_str())
    }

    pub fn parameter_group_name(&self, id: &str) -> Option<&str> {
        self.parameter_groups
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.name.as_str())
    }

    pub fn part_name(&self, id: &str) -> Option<&str> {
        self.parts
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.name.as_str())
    }
}

/// Node/drawable user data loaded from a `.userdata3.json` file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelUserData {
    pub entries: Vec<UserDataEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct UserDataEntry {
    pub target: String,
    pub id: String,
    #[serde(default)]
    pub value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ModelUserDataFile {
    version: Option<u32>,
    #[serde(default)]
    user_data: Vec<UserDataEntry>,
}

impl ModelUserData {
    pub fn open(path: &Path) -> Result<Self> {
        Self::parse(&read_bounded(path, MAX_METADATA_BYTES)?)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let file: ModelUserDataFile = animation::parse_json(bytes)?;
        if file.version.unwrap_or(3) != 3 {
            return Err(Error::Invalid("expected a version 3 user data file"));
        }
        Ok(Self {
            entries: file.user_data,
        })
    }

    pub fn get(&self, target: &str, id: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| entry.target == target && entry.id == id)
            .map(|entry| entry.value.as_str())
    }

    pub fn for_drawable(&self, id: &str) -> Option<&str> {
        self.get("ArtMesh", id)
    }
}

#[derive(Clone)]
pub(crate) struct ModelMetadata {
    folder: PathBuf,
    limits: LoadLimits,
    motions: BTreeMap<String, Vec<MotionInfo>>,
    expressions: Vec<ExpressionReference>,
    pose: Option<String>,
    physics: Option<String>,
    display_info: Option<String>,
    user_data: Option<String>,
    groups: Vec<ModelGroup>,
    hit_areas: Vec<HitArea>,
}

impl ModelMetadata {
    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(crate) fn limits(&self) -> LoadLimits {
        self.limits
    }

    fn motion(&self, group: &str, index: usize) -> Result<Option<animation::Motion>> {
        let Some(motion) = self
            .motions
            .get(group)
            .and_then(|motions| motions.get(index))
        else {
            return Ok(None);
        };
        let path = model_asset(&self.folder, &motion.file)?;
        animation::Motion::open_with_fades_and_limit(
            &path,
            motion.fade_in_time,
            motion.fade_out_time,
            self.limits.max_animation_bytes,
        )
        .map(Some)
    }

    fn idle_motion(&self) -> Result<Option<animation::Motion>> {
        let Some(group) = self
            .motions
            .keys()
            .find(|name| name.eq_ignore_ascii_case("idle"))
        else {
            return Ok(None);
        };
        self.motion(group, 0)
    }

    fn motion_groups(&self) -> Vec<&str> {
        self.motions.keys().map(String::as_str).collect()
    }

    fn motion_count(&self, group: &str) -> usize {
        self.motions.get(group).map_or(0, Vec::len)
    }

    fn motions_in_group(&self, group: &str) -> &[MotionInfo] {
        self.motions.get(group).map_or(&[], Vec::as_slice)
    }

    fn expression(&self, name: &str) -> Result<Option<animation::Expression>> {
        let Some(expression) = self
            .expressions
            .iter()
            .find(|expression| expression.name == name)
        else {
            return Ok(None);
        };
        let path = model_asset(&self.folder, &expression.file)?;
        animation::Expression::open_with_limit(&path, self.limits.max_animation_bytes).map(Some)
    }

    fn expression_names(&self) -> Vec<&str> {
        self.expressions
            .iter()
            .map(|expression| expression.name.as_str())
            .collect()
    }

    fn physics(&self, core_model: &core::Model) -> Result<Option<physics::Physics>> {
        self.physics
            .as_deref()
            .map(|path| {
                physics::Physics::open_with_limit(
                    &model_asset(&self.folder, path)?,
                    &core_model.parameter_ranges(),
                    self.limits.max_animation_bytes,
                )
            })
            .transpose()
    }

    fn pose_controller(&self) -> Result<Option<pose::PoseController>> {
        self.pose
            .as_deref()
            .map(|path| {
                pose::PoseController::open_with_limit(
                    &model_asset(&self.folder, path)?,
                    self.limits.max_manifest_bytes,
                )
            })
            .transpose()
    }

    fn display_info(&self) -> Result<Option<DisplayInfo>> {
        self.display_info
            .as_deref()
            .map(|path| {
                DisplayInfo::parse(&read_bounded(
                    &model_asset(&self.folder, path)?,
                    self.limits.max_manifest_bytes,
                )?)
            })
            .transpose()
    }

    fn user_data(&self) -> Result<Option<ModelUserData>> {
        self.user_data
            .as_deref()
            .map(|path| {
                ModelUserData::parse(&read_bounded(
                    &model_asset(&self.folder, path)?,
                    self.limits.max_manifest_bytes,
                )?)
            })
            .transpose()
    }

    fn groups(&self) -> &[ModelGroup] {
        &self.groups
    }

    fn parameter_group_ids(&self, name: &str) -> Vec<&str> {
        self.groups
            .iter()
            .filter(|group| group.target == "Parameter" && group.name == name)
            .flat_map(|group| group.ids.iter().map(String::as_str))
            .collect()
    }

    fn hit_areas(&self) -> &[HitArea] {
        &self.hit_areas
    }

    fn hit_test<'a>(
        &'a self,
        core_model: &core::Model,
        canvas_x: f32,
        canvas_y: f32,
    ) -> Vec<&'a str> {
        self.hit_areas
            .iter()
            .filter(|area| core_model.hit_test_drawable(&area.id, canvas_x, canvas_y))
            .map(|area| area.name.as_str())
            .collect()
    }

    fn hit_test_frame<'a>(
        &'a self,
        core_model: &core::Model,
        frame_x: f32,
        frame_y: f32,
        width: u32,
        height: u32,
    ) -> Result<Vec<&'a str>> {
        let canvas = core_model.canvas()?;
        let Some((canvas_x, canvas_y)) = frame_to_canvas(&canvas, frame_x, frame_y, width, height)
        else {
            return Ok(Vec::new());
        };
        Ok(self.hit_test(core_model, canvas_x, canvas_y))
    }
}

fn frame_to_canvas(
    canvas: &core::Canvas,
    frame_x: f32,
    frame_y: f32,
    width: u32,
    height: u32,
) -> Option<(f32, f32)> {
    if width == 0 || height == 0 || !frame_x.is_finite() || !frame_y.is_finite() {
        return None;
    }
    let scale = (width as f32 / canvas.size.x).min(height as f32 / canvas.size.y);
    let pad_x = (width as f32 - canvas.size.x * scale) * 0.5;
    let pad_y = (height as f32 - canvas.size.y * scale) * 0.5;
    Some(((frame_x - pad_x) / scale, (frame_y - pad_y) / scale))
}

/// A Live2D model and its decoded atlases. The host drives parameters and rendering.
pub struct Live2dModel {
    model: core::Model,
    textures: Vec<raster::Texture>,
    metadata: ModelMetadata,
    vtube_config: Option<VtubeConfig>,
}

impl Live2dModel {
    /// Opens a model3.json (Cubism 3 through 5.3+, including extended
    /// blending and offscreen composition when supported by the supplied Core)
    /// using [`LoadLimits::default()`].
    ///
    /// # Safety
    /// Use a trusted Cubism Core binary and trusted model assets. Core executes
    /// native code and parses the MOC3 in-process, even for consistency checks.
    pub unsafe fn open(core_path: &Path, manifest_path: &Path) -> Result<Self> {
        // SAFETY: forwarded directly to open_with_limits under the same contract.
        unsafe { Self::open_with_limits(core_path, manifest_path, LoadLimits::default()) }
    }

    /// Opens a model3.json using caller-supplied [`LoadLimits`].
    ///
    /// # Safety
    /// Use a trusted Cubism Core binary and trusted model assets. Core executes
    /// native code and parses the MOC3 in-process, even for consistency checks.
    pub unsafe fn open_with_limits(
        core_path: &Path,
        manifest_path: &Path,
        limits: LoadLimits,
    ) -> Result<Self> {
        if limits.max_textures < 1 {
            return Err(Error::Invalid(
                "LoadLimits::max_textures must be at least 1",
            ));
        }
        let manifest_path = manifest_path.canonicalize()?;
        let root = manifest_path
            .parent()
            .ok_or(Error::Invalid("missing model directory"))?;
        let bytes = read_bounded(&manifest_path, limits.max_manifest_bytes)?;
        let manifest: Manifest = animation::parse_json(&bytes)?;
        if manifest.version != 3
            || !(1..=limits.max_textures).contains(&manifest.file_references.textures.len())
        {
            return Err(Error::Invalid(
                "expected a version 3 model within configured texture count limits",
            ));
        }
        let path = model_asset(root, &manifest.file_references.moc)?;
        let moc = read_bounded(&path, limits.max_moc_bytes)?;
        // SAFETY: the caller supplied a trusted Core and model.
        let model = unsafe { core::Model::open(core_path, &moc)? };
        let mut remaining = limits.max_texture_bytes;
        let mut textures = Vec::new();
        for relative in &manifest.file_references.textures {
            let path = model_asset(root, relative)?;
            let texture = raster::Texture::open(BufReader::new(File::open(path)?), remaining)?;
            remaining -= texture.byte_len();
            textures.push(texture);
        }
        let model_filename = manifest_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let vtube_config = VtubeConfig::discover_for_model(root, model_filename)
            .ok()
            .flatten();
        Ok(Self {
            model,
            textures,
            metadata: ModelMetadata {
                folder: root.to_owned(),
                limits,
                motions: manifest.file_references.motions,
                expressions: manifest.file_references.expressions,
                pose: manifest.file_references.pose,
                physics: manifest.file_references.physics,
                display_info: manifest.file_references.display_info,
                user_data: manifest.file_references.user_data,
                groups: manifest.groups,
                hit_areas: manifest.hit_areas,
            },
            vtube_config,
        })
    }

    /// Returns the discovered or explicitly loaded VTube Studio config, if any.
    pub fn vtube_config(&self) -> Option<&VtubeConfig> {
        self.vtube_config.as_ref()
    }

    /// Sets or clears the VTube Studio configuration associated with this model.
    pub fn set_vtube_config(&mut self, config: impl Into<Option<VtubeConfig>>) {
        self.vtube_config = config.into();
    }

    /// Reads and parses a `.vtube.json` file from `path` and stores it on this model.
    pub fn load_vtube_config(&mut self, path: &Path) -> Result<&VtubeConfig> {
        let bytes = read_bounded(path, self.metadata.limits.max_manifest_bytes)?;
        let config = VtubeConfig::parse(&bytes)?;
        self.vtube_config = Some(config);
        Ok(self
            .vtube_config
            .as_ref()
            .expect("vtube_config was just set"))
    }

    /// Loads a motion from the model's manifest by group and zero-based index.
    pub fn motion(&self, group: &str, index: usize) -> Result<Option<animation::Motion>> {
        self.metadata.motion(group, index)
    }

    /// Loads the first motion in the authored Idle group, if one is present.
    pub fn idle_motion(&self) -> Result<Option<animation::Motion>> {
        self.metadata.idle_motion()
    }

    /// Returns the sorted motion group names declared in the manifest.
    pub fn motion_groups(&self) -> Vec<&str> {
        self.metadata.motion_groups()
    }

    /// Returns the number of motions declared in `group`.
    pub fn motion_count(&self, group: &str) -> usize {
        self.metadata.motion_count(group)
    }

    /// Returns the motion metadata entries declared in `group`.
    pub fn motions_in_group(&self, group: &str) -> &[MotionInfo] {
        self.metadata.motions_in_group(group)
    }

    /// Loads an expression exposed by name in the model's manifest.
    pub fn expression(&self, name: &str) -> Result<Option<animation::Expression>> {
        self.metadata.expression(name)
    }

    /// Returns the expression names declared in the manifest.
    pub fn expression_names(&self) -> Vec<&str> {
        self.metadata.expression_names()
    }

    /// Loads the authored physics rig using this model's parameter ranges.
    pub fn physics(&self) -> Result<Option<physics::Physics>> {
        self.metadata.physics(&self.model)
    }

    /// Returns the valid range and default for each authored parameter.
    pub fn parameter_ranges(&self) -> BTreeMap<String, physics::ParameterRange> {
        self.model.parameter_ranges()
    }

    /// Returns the authored part IDs in Cubism Core order.
    pub fn part_ids(&self) -> &[String] {
        self.model.part_ids()
    }

    /// Returns the authored drawable IDs in Cubism Core order.
    pub fn drawable_ids(&self) -> &[String] {
        self.model.drawable_ids()
    }

    /// Loads the optional part transition table declared by the model.
    pub fn pose_controller(&self) -> Result<Option<pose::PoseController>> {
        self.metadata.pose_controller()
    }

    /// Loads the optional `.cdi3.json` display info declared by the model.
    pub fn display_info(&self) -> Result<Option<DisplayInfo>> {
        self.metadata.display_info()
    }

    /// Loads the optional `.userdata3.json` metadata declared by the model.
    pub fn user_data(&self) -> Result<Option<ModelUserData>> {
        self.metadata.user_data()
    }

    /// Returns all named groups declared in `.model3.json`.
    pub fn groups(&self) -> &[ModelGroup] {
        self.metadata.groups()
    }

    /// Returns parameter IDs listed under the `EyeBlink` group.
    pub fn eye_blink_parameters(&self) -> Vec<&str> {
        self.metadata.parameter_group_ids("EyeBlink")
    }

    /// Returns parameter IDs listed under the `LipSync` group.
    pub fn lip_sync_parameters(&self) -> Vec<&str> {
        self.metadata.parameter_group_ids("LipSync")
    }

    /// Returns all hit areas declared in `.model3.json`.
    pub fn hit_areas(&self) -> &[HitArea] {
        self.metadata.hit_areas()
    }

    /// Hit-tests all declared hit areas at `(canvas_x, canvas_y)` in the model's
    /// native canvas pixel space (`[0, canvas_width] x [0, canvas_height]`, top-left origin)
    /// and returns the matched hit-area `Name`s.
    pub fn hit_test(&self, canvas_x: f32, canvas_y: f32) -> Vec<&str> {
        self.metadata.hit_test(&self.model, canvas_x, canvas_y)
    }

    /// Hit-tests all declared hit areas at `(frame_x, frame_y)` on a rendered
    /// `(width, height)` frame (matching `render(width, height)`).
    pub fn hit_test_frame(
        &self,
        frame_x: f32,
        frame_y: f32,
        width: u32,
        height: u32,
    ) -> Result<Vec<&str>> {
        self.metadata
            .hit_test_frame(&self.model, frame_x, frame_y, width, height)
    }

    /// Hit-tests a specific drawable ID at `(canvas_x, canvas_y)` in the model's
    /// native canvas pixel space.
    pub fn hit_test_drawable(&self, drawable_id: &str, canvas_x: f32, canvas_y: f32) -> bool {
        self.model
            .hit_test_drawable(drawable_id, canvas_x, canvas_y)
    }

    /// Returns the current model-level opacity multiplier in `[0.0, 1.0]`.
    pub fn model_opacity(&self) -> f32 {
        self.model.model_opacity()
    }

    /// Updates the model-level opacity multiplier, clamped to `[0.0, 1.0]`.
    pub fn set_model_opacity(&mut self, opacity: f32) -> Result<bool> {
        self.model.set_model_opacity(opacity)
    }

    /// Returns the authored defaults for all parameters and part opacities.
    pub fn default_model_pose(&self) -> animation::ModelPose {
        self.model.default_model_pose()
    }

    /// Applies model parameters, part opacities, and model opacity in one Core update.
    pub fn apply_model_pose(&mut self, pose: &animation::ModelPose) -> Result<bool> {
        self.model.apply_model_pose(pose)
    }

    /// Updates a named Cubism parameter (wrapping repeat parameters or clamping others).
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

    /// Returns the model's canvas dimensions `(width, height)` in canvas pixel units.
    pub fn canvas_size(&self) -> Result<(f32, f32)> {
        let canvas = self.model.canvas()?;
        Ok((canvas.size.x, canvas.size.y))
    }

    /// Computes the tight bounding box of all currently visible meshes in canvas
    /// pixel space (`[0..canvas_width] x [0..canvas_height]`, top-left origin).
    pub fn mesh_bounds(&self) -> Result<Option<CanvasRect>> {
        let canvas = self.model.canvas()?;
        let scene = self.model.scene()?;
        let plan = scene.render_plan()?;
        Ok(mesh_bounds_for_plan(&canvas, &scene, &plan))
    }

    /// Renders the current pose to a transparent premultiplied BGRA frame.
    pub fn render(&self, width: u32, height: u32) -> Result<Frame> {
        let canvas = self.model.canvas()?;
        self.render_region(
            width,
            height,
            CanvasRect {
                x: 0.0,
                y: 0.0,
                width: canvas.size.x,
                height: canvas.size.y,
            },
        )
    }

    /// Renders `region` (in model canvas pixel space, top-left origin), fitted
    /// aspect-preserving into `width x height` as a transparent premultiplied BGRA frame.
    pub fn render_region(&self, width: u32, height: u32, region: CanvasRect) -> Result<Frame> {
        let canvas = self.model.canvas()?;
        let transform = RegionTransform::new(&canvas, region, width, height)?;
        let scene = self.model.scene()?;
        raster::render_with_transform(&scene, &self.textures, width, height, transform)
    }
}

fn mesh_bounds_for_plan(
    canvas: &core::Canvas,
    scene: &scene::Scene<'_>,
    plan: &scene::RenderPlan,
) -> Option<CanvasRect> {
    fn visit_items(
        items: &[scene::RenderItem],
        canvas: &core::Canvas,
        scene: &scene::Scene<'_>,
        plan: &scene::RenderPlan,
        bounds: &mut (f32, f32, f32, f32),
    ) {
        for &item in items {
            match item {
                scene::RenderItem::Drawable(index) => {
                    let mesh = &scene.meshes[index];
                    for &vertex_idx in mesh.indices {
                        let Some(point) = mesh.positions.get(usize::from(vertex_idx)) else {
                            continue;
                        };
                        if !point.x.is_finite() || !point.y.is_finite() {
                            continue;
                        }
                        let cx = canvas.origin.x + point.x * canvas.pixels_per_unit;
                        let cy = canvas.origin.y - point.y * canvas.pixels_per_unit;
                        bounds.0 = bounds.0.min(cx);
                        bounds.1 = bounds.1.min(cy);
                        bounds.2 = bounds.2.max(cx);
                        bounds.3 = bounds.3.max(cy);
                    }
                }
                scene::RenderItem::Offscreen(offscreen_index) => {
                    visit_items(
                        &plan.offscreens[offscreen_index],
                        canvas,
                        scene,
                        plan,
                        bounds,
                    );
                }
            }
        }
    }

    let mut bounds = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    visit_items(&plan.root, canvas, scene, plan, &mut bounds);
    let (min_x, min_y, max_x, max_y) = bounds;
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return None;
    }
    let min_x = min_x.clamp(0.0, canvas.size.x);
    let min_y = min_y.clamp(0.0, canvas.size.y);
    let max_x = max_x.clamp(0.0, canvas.size.x);
    let max_y = max_y.clamp(0.0, canvas.size.y);
    let width = max_x - min_x;
    let height = max_y - min_y;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(CanvasRect {
        x: min_x,
        y: min_y,
        width,
        height,
    })
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::Invalid("model file exceeds its size limit"));
    }
    Ok(bytes)
}

fn normalize_relative_path(relative: &str) -> Result<PathBuf> {
    if relative.is_empty() || relative.contains('\0') {
        return Err(Error::Invalid(
            "model asset must be relative to the model directory",
        ));
    }
    let normalized = relative.replace('\\', "/");
    if normalized.starts_with('/') || normalized.contains(':') {
        return Err(Error::Invalid(
            "model asset must be relative to the model directory",
        ));
    }
    let path = Path::new(&normalized);
    let mut has_normal = false;
    for part in path.components() {
        match part {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Error::Invalid(
                    "model asset must be relative to the model directory",
                ));
            }
        }
    }
    if !has_normal {
        return Err(Error::Invalid(
            "model asset must be relative to the model directory",
        ));
    }
    Ok(path.to_path_buf())
}

fn model_asset(root: &Path, relative: &str) -> Result<PathBuf> {
    let path = normalize_relative_path(relative)?;
    let path = fs::canonicalize(root.join(path))?;
    if !path.starts_with(root) {
        return Err(Error::Invalid(
            "model asset points outside the model directory",
        ));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_manifest_groups_hit_areas_and_bom() {
        let mut json = Vec::from([0xef, 0xbb, 0xbf]);
        json.extend_from_slice(
            br#"{
            "Version": 3,
            "FileReferences": {
                "Moc": "model\\avatar.moc3",
                "Textures": ["tex\\t0.png"],
                "Physics": "model\\avatar.physics3.json",
                "Pose": "model\\avatar.pose3.json",
                "DisplayInfo": "model\\avatar.cdi3.json",
                "UserData": "model\\avatar.userdata3.json",
                "Motions": {
                    "Idle": [
                        {"File": "motions\\idle.motion3.json", "FadeInTime": -1, "FadeOutTime": 0}
                    ]
                },
                "Expressions": [
                    {"Name": "happy", "File": "exp\\happy.exp3.json"}
                ]
            },
            "Groups": [
                {"Target": "Parameter", "Name": "EyeBlink", "Ids": ["ParamEyeLOpen", "ParamEyeROpen"]},
                {"Target": "Parameter", "Name": "LipSync", "Ids": ["ParamMouthOpenY"]},
                {"Target": "PartOpacity", "Name": "Custom", "Ids": ["PartHair"]}
            ],
            "HitAreas": [
                {"Id": "HitAreaHead", "Name": "Head"},
                {"Id": "HitAreaBody", "Name": "Body"}
            ]
        }"#,
        );
        let manifest: Manifest = animation::parse_json(&json).unwrap();
        assert_eq!(manifest.version, 3);
        assert_eq!(
            manifest.file_references.display_info.as_deref(),
            Some("model\\avatar.cdi3.json")
        );
        assert_eq!(
            manifest.file_references.user_data.as_deref(),
            Some("model\\avatar.userdata3.json")
        );
        assert_eq!(manifest.groups.len(), 3);
        assert_eq!(manifest.groups[0].name, "EyeBlink");
        assert_eq!(
            manifest.groups[0].ids,
            vec!["ParamEyeLOpen", "ParamEyeROpen"]
        );
        assert_eq!(manifest.hit_areas.len(), 2);
        assert_eq!(manifest.hit_areas[0].name, "Head");
        assert_eq!(
            manifest.file_references.motions["Idle"][0].fade_in_time,
            Some(-1.0)
        );
        assert_eq!(
            manifest.file_references.motions["Idle"][0].fade_out_time,
            Some(0.0)
        );
    }

    #[test]
    fn parses_cdi3_display_info_and_userdata3_with_bom() {
        let mut cdi_bytes = Vec::from([0xef, 0xbb, 0xbf]);
        cdi_bytes.extend_from_slice(
            br#"{
            "Version": 3,
            "Parameters": [{"Id": "ParamAngleX", "GroupId": "ParamGroupFace", "Name": "Angle X"}],
            "ParameterGroups": [{"Id": "ParamGroupFace", "GroupId": "", "Name": "Face"}],
            "Parts": [{"Id": "PartHead", "Name": "Head"}]
        }"#,
        );
        let info = DisplayInfo::parse(&cdi_bytes).unwrap();
        assert_eq!(info.parameter_name("ParamAngleX"), Some("Angle X"));
        assert_eq!(info.parameter_group_name("ParamGroupFace"), Some("Face"));
        assert_eq!(info.part_name("PartHead"), Some("Head"));
        assert_eq!(info.part_name("Missing"), None);

        let mut ud_bytes = Vec::from([0xef, 0xbb, 0xbf]);
        ud_bytes.extend_from_slice(
            br#"{
            "Version": 3,
            "Meta": {"UserDataCount": 2, "TotalUserDataSize": 10},
            "UserData": [
                {"Target": "ArtMesh", "Id": "ArtMeshBody", "Value": "cloth"},
                {"Target": "Part", "Id": "PartArm", "Value": "limb"}
            ]
        }"#,
        );
        let ud = ModelUserData::parse(&ud_bytes).unwrap();
        assert_eq!(ud.for_drawable("ArtMeshBody"), Some("cloth"));
        assert_eq!(ud.get("Part", "PartArm"), Some("limb"));
        assert_eq!(ud.for_drawable("Missing"), None);
    }

    #[test]
    fn normalizes_windows_paths_and_rejects_traversal() {
        assert_eq!(
            normalize_relative_path("motion\\hiyori_m01.motion3.json").unwrap(),
            PathBuf::from("motion/hiyori_m01.motion3.json")
        );
        assert_eq!(
            normalize_relative_path("./tex/00.png").unwrap(),
            PathBuf::from("./tex/00.png")
        );
        for bad in [
            "",
            ".",
            "../secret.moc3",
            "a\\..\\secret.moc3",
            "/etc/passwd",
            "\\Windows\\System32",
            "C:foo.moc3",
            "C:/foo.moc3",
            "foo\0bar",
        ] {
            assert!(
                normalize_relative_path(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn frame_to_canvas_maps_aspect_preserving_letterbox() {
        let canvas = core::Canvas {
            size: scene::Point {
                x: 2000.0,
                y: 1000.0,
            },
            origin: scene::Point {
                x: 1000.0,
                y: 500.0,
            },
            pixels_per_unit: 500.0,
        };
        // Into 1000x1000 square frame: scale = 0.5, pad_x = 0, pad_y = 250.
        let (cx, cy) = frame_to_canvas(&canvas, 500.0, 500.0, 1000, 1000).unwrap();
        assert!((cx - 1000.0).abs() < 1e-4);
        assert!((cy - 500.0).abs() < 1e-4);
    }

    #[test]
    fn load_limits_presets_and_validation() {
        let std_limits = LoadLimits::default();
        assert_eq!(std_limits.max_manifest_bytes, 4 * 1024 * 1024);
        assert_eq!(std_limits.max_moc_bytes, 128 * 1024 * 1024);
        assert_eq!(std_limits.max_textures, 32);
        assert_eq!(std_limits.max_texture_bytes, 1024 * 1024 * 1024);
        assert_eq!(std_limits.max_animation_bytes, 16 * 1024 * 1024);

        let extreme = LoadLimits::extreme();
        assert_eq!(extreme.max_manifest_bytes, 8 * 1024 * 1024);
        assert_eq!(extreme.max_moc_bytes, 256 * 1024 * 1024);
        assert_eq!(extreme.max_textures, 64);
        assert_eq!(extreme.max_texture_bytes, 2048 * 1024 * 1024);
        assert_eq!(extreme.max_animation_bytes, 32 * 1024 * 1024);

        let mut bad = std_limits;
        bad.max_textures = 0;
        let res = unsafe {
            Live2dModel::open_with_limits(
                Path::new("nonexistent.dll"),
                Path::new("nonexistent.model3.json"),
                bad,
            )
        };
        assert!(matches!(res, Err(Error::Invalid(_))));

        // Verify LoadLimits manifest/texture-count enforcement against a synthetic manifest.
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "sylphira-limits-test-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let manifest_path = dir.join("test.model3.json");
        let manifest_json = br#"{"Version":3,"FileReferences":{"Moc":"missing.moc3","Textures":["a.png","b.png","c.png"]}}"#;
        fs::write(&manifest_path, manifest_json).unwrap();

        let tight_manifest = LoadLimits {
            max_manifest_bytes: 16,
            ..LoadLimits::default()
        };
        let err_manifest = unsafe {
            Live2dModel::open_with_limits(
                Path::new("nonexistent.dll"),
                &manifest_path,
                tight_manifest,
            )
        };
        assert!(matches!(err_manifest, Err(Error::Invalid(_))));

        let tight_tex = LoadLimits {
            max_textures: 2,
            ..LoadLimits::default()
        };
        let err_tex = unsafe {
            Live2dModel::open_with_limits(Path::new("nonexistent.dll"), &manifest_path, tight_tex)
        };
        assert!(matches!(err_tex, Err(Error::Invalid(_))));

        let loose_tex = LoadLimits {
            max_textures: 3,
            ..LoadLimits::default()
        };
        let past_tex_check = unsafe {
            Live2dModel::open_with_limits(Path::new("nonexistent.dll"), &manifest_path, loose_tex)
        };
        // With 3 textures allowed, validation advances to resolving missing.moc3 (Io NotFound).
        assert!(matches!(past_tex_check, Err(Error::Io(_))));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn region_transform_maps_full_canvas_and_zoomed_subregion_consistently() {
        let canvas = core::Canvas {
            size: scene::Point { x: 200.0, y: 100.0 },
            origin: scene::Point { x: 100.0, y: 50.0 },
            pixels_per_unit: 50.0,
        };
        let full = CanvasRect {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 100.0,
        };
        // Reject invalid target sizes and invalid regions.
        assert!(RegionTransform::new(&canvas, full, 0, 100).is_err());
        assert!(RegionTransform::new(&canvas, full, 4097, 100).is_err());
        assert!(
            RegionTransform::new(
                &canvas,
                CanvasRect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 10.0,
                },
                100,
                100,
            )
            .is_err()
        );
        assert!(
            RegionTransform::new(
                &canvas,
                CanvasRect {
                    x: f32::NAN,
                    y: 0.0,
                    width: 10.0,
                    height: 10.0,
                },
                100,
                100,
            )
            .is_err()
        );

        // Full canvas fitted into 100x100: scale=0.5, pad_x=0, pad_y=25.
        let t_full = RegionTransform::new(&canvas, full, 100, 100).unwrap();
        // Top-left of canvas (model (-2, +1)) -> pixel (0, 25).
        let top_left = t_full.to_pixel(scene::Point { x: -2.0, y: 1.0 });
        assert!((top_left.x - 0.0).abs() < 1e-4);
        assert!((top_left.y - 25.0).abs() < 1e-4);
        // Bottom-right of canvas (model (+2, -1)) -> pixel (100, 75).
        let bottom_right = t_full.to_pixel(scene::Point { x: 2.0, y: -1.0 });
        assert!((bottom_right.x - 100.0).abs() < 1e-4);
        assert!((bottom_right.y - 75.0).abs() < 1e-4);

        // Zoom into upper-right quadrant [100..200] x [0..50] into 100x50: scale=1.0.
        let sub = CanvasRect {
            x: 100.0,
            y: 0.0,
            width: 100.0,
            height: 50.0,
        };
        let t_sub = RegionTransform::new(&canvas, sub, 100, 50).unwrap();
        let center_canvas = t_sub.to_pixel(scene::Point { x: 0.0, y: 1.0 });
        assert!((center_canvas.x - 0.0).abs() < 1e-4);
        assert!((center_canvas.y - 0.0).abs() < 1e-4);
        let right_mid = t_sub.to_pixel(scene::Point { x: 2.0, y: 0.0 });
        assert!((right_mid.x - 100.0).abs() < 1e-4);
        assert!((right_mid.y - 50.0).abs() < 1e-4);
    }

    #[test]
    fn mesh_bounds_computes_visible_canvas_aabb_and_skips_hidden_meshes() {
        let canvas = core::Canvas {
            size: scene::Point { x: 200.0, y: 200.0 },
            origin: scene::Point { x: 100.0, y: 100.0 },
            pixels_per_unit: 100.0,
        };
        // Visible triangle: x in [-0.5, 0.5] -> canvas [50, 150]; y in [0.2, 0.8] -> canvas [20, 80].
        let vis_pos = [
            scene::Point { x: -0.5, y: 0.8 },
            scene::Point { x: 0.5, y: 0.2 },
            scene::Point { x: 0.0, y: 0.5 },
        ];
        // Hidden mesh covering full canvas: must be ignored.
        let hid_pos = [
            scene::Point { x: -1.0, y: 1.0 },
            scene::Point { x: 1.0, y: -1.0 },
            scene::Point { x: 1.0, y: 1.0 },
        ];
        let idx = [0u16, 1, 2];
        let scene = scene::Scene {
            meshes: vec![
                scene::Mesh {
                    order: 0,
                    flags: 0,
                    visible: true,
                    texture: 0,
                    opacity: 1.0,
                    positions: &vis_pos,
                    uvs: &vis_pos,
                    indices: &idx,
                    masks: &[],
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    blend: scene::ColorBlendMode::Normal,
                    parent_part: None,
                },
                scene::Mesh {
                    order: 1,
                    flags: 0,
                    visible: false,
                    texture: 0,
                    opacity: 1.0,
                    positions: &hid_pos,
                    uvs: &hid_pos,
                    indices: &idx,
                    masks: &[],
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    blend: scene::ColorBlendMode::Normal,
                    parent_part: None,
                },
            ],
            offscreens: Vec::new(),
            part_parents: Vec::new(),
            part_offscreens: Vec::new(),
        };
        let plan = scene.render_plan().unwrap();
        let bounds = mesh_bounds_for_plan(&canvas, &scene, &plan).unwrap();
        assert!((bounds.x - 50.0).abs() < 1e-4);
        assert!((bounds.y - 20.0).abs() < 1e-4);
        assert!((bounds.width - 100.0).abs() < 1e-4);
        assert!((bounds.height - 60.0).abs() < 1e-4);
    }
}
