//! Pure-Rust GLB / glTF 2.0 / VRM 0.x & VRM 1.0 parser and asset validator.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::Deserialize;

use crate::math::{Mat4, Quat, Vec3};

const GLB_MAGIC: &[u8; 4] = b"glTF";
const GLB_VERSION: u32 = 2;
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;

/// VRM specification family detected in the glTF extensions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VrmVersion {
    /// VRM 0.x (`extensions.VRM`), authored facing `-Z` in glTF space.
    Vrm0,
    /// VRM 1.0 (`extensions.VRMC_vrm`), authored facing `+Z` in glTF space.
    Vrm1,
}

/// Configurable resource caps enforced when loading `.vrm` binaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VrmLoadLimits {
    pub max_file_bytes: u64,
    pub max_json_bytes: usize,
    pub max_textures: usize,
    pub max_texture_bytes: usize,
    pub max_vertices: usize,
    pub max_indices: usize,
    pub max_nodes: usize,
}

impl VrmLoadLimits {
    pub const fn standard() -> Self {
        Self {
            max_file_bytes: 128 * 1024 * 1024,
            max_json_bytes: 16 * 1024 * 1024,
            max_textures: 64,
            max_texture_bytes: 512 * 1024 * 1024,
            max_vertices: 500_000,
            max_indices: 1_500_000,
            max_nodes: 4096,
        }
    }

    pub const fn extreme() -> Self {
        Self {
            max_file_bytes: 256 * 1024 * 1024,
            max_json_bytes: 32 * 1024 * 1024,
            max_textures: 128,
            max_texture_bytes: 1024 * 1024 * 1024,
            max_vertices: 2_000_000,
            max_indices: 6_000_000,
            max_nodes: 16_384,
        }
    }
}

impl Default for VrmLoadLimits {
    fn default() -> Self {
        Self::standard()
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Invalid(&'static str),
    LimitExceeded(&'static str),
    Io(std::io::Error),
    Json(serde_json::Error),
    Texture(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(msg) => f.write_str(msg),
            Self::LimitExceeded(msg) => f.write_str(msg),
            Self::Io(err) => write!(f, "VRM I/O error: {err}"),
            Self::Json(err) => write!(f, "VRM glTF JSON error: {err}"),
            Self::Texture(err) => write!(f, "VRM texture decode error: {err}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        Self::Json(err)
    }
}

/// Canonical VRM humanoid bone identifiers across VRM 0.x and VRM 1.0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HumanoidBone {
    Hips,
    Spine,
    Chest,
    UpperChest,
    Neck,
    Head,
    LeftEye,
    RightEye,
    Jaw,
    LeftShoulder,
    LeftUpperArm,
    LeftLowerArm,
    LeftHand,
    RightShoulder,
    RightUpperArm,
    RightLowerArm,
    RightHand,
    LeftUpperLeg,
    LeftLowerLeg,
    LeftFoot,
    LeftToes,
    RightUpperLeg,
    RightLowerLeg,
    RightFoot,
    RightToes,
}

impl HumanoidBone {
    pub fn from_vrm_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "hips" => Some(Self::Hips),
            "spine" => Some(Self::Spine),
            "chest" => Some(Self::Chest),
            "upperchest" | "upper_chest" => Some(Self::UpperChest),
            "neck" => Some(Self::Neck),
            "head" => Some(Self::Head),
            "lefteye" | "left_eye" => Some(Self::LeftEye),
            "righteye" | "right_eye" => Some(Self::RightEye),
            "jaw" => Some(Self::Jaw),
            "leftshoulder" | "left_shoulder" => Some(Self::LeftShoulder),
            "leftupperarm" | "left_upper_arm" => Some(Self::LeftUpperArm),
            "leftlowerarm" | "left_lower_arm" => Some(Self::LeftLowerArm),
            "lefthand" | "left_hand" => Some(Self::LeftHand),
            "rightshoulder" | "right_shoulder" => Some(Self::RightShoulder),
            "rightupperarm" | "right_upper_arm" => Some(Self::RightUpperArm),
            "rightlowerarm" | "right_lower_arm" => Some(Self::RightLowerArm),
            "righthand" | "right_hand" => Some(Self::RightHand),
            "leftupperleg" | "left_upper_leg" => Some(Self::LeftUpperLeg),
            "leftlowerleg" | "left_lower_leg" => Some(Self::LeftLowerLeg),
            "leftfoot" | "left_foot" => Some(Self::LeftFoot),
            "lefttoes" | "left_toes" => Some(Self::LeftToes),
            "rightupperleg" | "right_upper_leg" => Some(Self::RightUpperLeg),
            "rightlowerleg" | "right_lower_leg" => Some(Self::RightLowerLeg),
            "rightfoot" | "right_foot" => Some(Self::RightFoot),
            "righttoes" | "right_toes" => Some(Self::RightToes),
            _ => None,
        }
    }
}

/// Canonical VRM expression / blendshape presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExpressionPreset {
    Neutral,
    Happy,
    Angry,
    Sad,
    Relaxed,
    Surprised,
    Aa,
    Ih,
    Ou,
    Ee,
    Oh,
    Blink,
    BlinkLeft,
    BlinkRight,
    LookUp,
    LookDown,
    LookLeft,
    LookRight,
}

impl ExpressionPreset {
    pub fn from_vrm0(preset: &str, name: &str) -> Option<Self> {
        let by_preset = match preset.to_ascii_lowercase().as_str() {
            "neutral" => Some(Self::Neutral),
            "joy" | "happy" => Some(Self::Happy),
            "angry" => Some(Self::Angry),
            "sorrow" | "sad" => Some(Self::Sad),
            "fun" | "relaxed" => Some(Self::Relaxed),
            "surprised" => Some(Self::Surprised),
            "a" | "aa" => Some(Self::Aa),
            "i" | "ih" => Some(Self::Ih),
            "u" | "ou" => Some(Self::Ou),
            "e" | "ee" => Some(Self::Ee),
            "o" | "oh" => Some(Self::Oh),
            "blink" => Some(Self::Blink),
            "blink_l" | "blinkleft" => Some(Self::BlinkLeft),
            "blink_r" | "blinkright" => Some(Self::BlinkRight),
            "lookup" => Some(Self::LookUp),
            "lookdown" => Some(Self::LookDown),
            "lookleft" => Some(Self::LookLeft),
            "lookright" => Some(Self::LookRight),
            _ => None,
        };
        by_preset.or_else(|| Self::from_name(name))
    }

    pub fn from_vrm1(preset: &str) -> Option<Self> {
        match preset.to_ascii_lowercase().as_str() {
            "neutral" => Some(Self::Neutral),
            "happy" => Some(Self::Happy),
            "angry" => Some(Self::Angry),
            "sad" => Some(Self::Sad),
            "relaxed" => Some(Self::Relaxed),
            "surprised" => Some(Self::Surprised),
            "aa" => Some(Self::Aa),
            "ih" => Some(Self::Ih),
            "ou" => Some(Self::Ou),
            "ee" => Some(Self::Ee),
            "oh" => Some(Self::Oh),
            "blink" => Some(Self::Blink),
            "blinkleft" => Some(Self::BlinkLeft),
            "blinkright" => Some(Self::BlinkRight),
            "lookup" => Some(Self::LookUp),
            "lookdown" => Some(Self::LookDown),
            "lookleft" => Some(Self::LookLeft),
            "lookright" => Some(Self::LookRight),
            _ => None,
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        let lower = name.trim().to_ascii_lowercase();
        match lower.as_str() {
            "neutral" => Some(Self::Neutral),
            "happy" | "joy" | "smile" => Some(Self::Happy),
            "angry" => Some(Self::Angry),
            "sad" | "sorrow" => Some(Self::Sad),
            "relaxed" | "fun" => Some(Self::Relaxed),
            "surprised" | "surprise" => Some(Self::Surprised),
            "a" | "aa" => Some(Self::Aa),
            "i" | "ih" => Some(Self::Ih),
            "u" | "ou" => Some(Self::Ou),
            "e" | "ee" => Some(Self::Ee),
            "o" | "oh" => Some(Self::Oh),
            "blink" => Some(Self::Blink),
            "blink_l" | "blinkleft" => Some(Self::BlinkLeft),
            "blink_r" | "blinkright" => Some(Self::BlinkRight),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverrideType {
    #[default]
    None,
    Block,
    Blend,
}

impl OverrideType {
    fn from_str(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "block" => Self::Block,
            "blend" => Self::Blend,
            _ => Self::None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MorphTargetBind {
    pub mesh: usize,
    pub target_index: usize,
    pub weight: f32,
}

#[derive(Clone, Debug, Default)]
pub struct VrmExpression {
    pub name: String,
    pub preset: Option<ExpressionPreset>,
    pub binds: Vec<MorphTargetBind>,
    pub is_binary: bool,
    pub override_blink: OverrideType,
    pub override_look_at: OverrideType,
    pub override_mouth: OverrideType,
}

/// Decoded RGBA8 texture image.
#[derive(Clone, Debug)]
pub struct VrmImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WrapMode {
    #[default]
    Repeat,
    ClampToEdge,
    MirroredRepeat,
}

impl WrapMode {
    fn from_gltf(code: Option<u32>) -> Self {
        match code {
            Some(33071) => Self::ClampToEdge,
            Some(33648) => Self::MirroredRepeat,
            _ => Self::Repeat,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VrmTexture {
    pub image_index: usize,
    pub wrap_s: WrapMode,
    pub wrap_t: WrapMode,
}

#[derive(Clone, Copy, Debug)]
pub struct TextureRef {
    pub texture_index: usize,
    pub uv_offset: [f32; 2],
    pub uv_scale: [f32; 2],
    pub uv_rotation: f32,
}

impl Default for TextureRef {
    fn default() -> Self {
        Self {
            texture_index: 0,
            uv_offset: [0.0, 0.0],
            uv_scale: [1.0, 1.0],
            uv_rotation: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AlphaMode {
    #[default]
    Opaque,
    Mask,
    Blend,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutlineWidthMode {
    #[default]
    None,
    World,
    Screen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutlineColorMode {
    #[default]
    Fixed,
    MixedLighting,
}

#[derive(Clone, Debug)]
pub struct VrmMaterial {
    pub name: String,
    pub base_color_factor: [f32; 4],
    pub base_color_texture: Option<TextureRef>,
    pub shade_color: [f32; 3],
    pub shade_texture: Option<TextureRef>,
    pub shade_shift: f32,
    pub shade_toony: f32,
    pub rim_color: [f32; 3],
    pub rim_fresnel_power: f32,
    pub rim_lift: f32,
    pub rim_lighting_mix: f32,
    pub matcap_texture: Option<TextureRef>,
    pub matcap_factor: [f32; 3],
    pub emissive_factor: [f32; 3],
    pub emissive_texture: Option<TextureRef>,
    pub alpha_mode: AlphaMode,
    pub alpha_cutoff: f32,
    pub double_sided: bool,
    pub cull_front: bool,
    pub z_write: bool,
    pub render_queue: i32,
    pub unlit: bool,
    pub outline_width_mode: OutlineWidthMode,
    /// Normalized world meters (when `World`) or screen fraction (when `Screen`).
    pub outline_width: f32,
    pub outline_color: [f32; 3],
    pub outline_color_mode: OutlineColorMode,
    pub outline_lighting_mix: f32,
    pub outline_width_texture: Option<TextureRef>,
}

impl Default for VrmMaterial {
    fn default() -> Self {
        Self {
            name: String::new(),
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            base_color_texture: None,
            shade_color: [1.0, 1.0, 1.0],
            shade_texture: None,
            shade_shift: 0.0,
            shade_toony: 0.9,
            rim_color: [0.0, 0.0, 0.0],
            rim_fresnel_power: 1.0,
            rim_lift: 0.0,
            rim_lighting_mix: 0.0,
            matcap_texture: None,
            matcap_factor: [0.0, 0.0, 0.0],
            emissive_factor: [0.0, 0.0, 0.0],
            emissive_texture: None,
            alpha_mode: AlphaMode::Opaque,
            alpha_cutoff: 0.5,
            double_sided: false,
            cull_front: false,
            z_write: true,
            render_queue: 2000,
            unlit: false,
            outline_width_mode: OutlineWidthMode::None,
            outline_width: 0.0,
            outline_color: [0.0, 0.0, 0.0],
            outline_color_mode: OutlineColorMode::Fixed,
            outline_lighting_mix: 1.0,
            outline_width_texture: None,
        }
    }
}

/// Sparse non-zero vertex delta for a morph target.
#[derive(Clone, Copy, Debug)]
pub struct MorphDelta {
    pub vertex: u32,
    pub position: [f32; 3],
    pub normal: [f32; 3],
}

#[derive(Clone, Debug, Default)]
pub struct MorphTarget {
    pub deltas: Vec<MorphDelta>,
}

#[derive(Clone, Debug)]
pub struct VrmPrimitive {
    pub material: Option<usize>,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    pub morph_targets: Vec<MorphTarget>,
    pub has_skinning: bool,
}

#[derive(Clone, Debug)]
pub struct VrmMesh {
    pub name: String,
    pub primitives: Vec<VrmPrimitive>,
}

#[derive(Clone, Debug)]
pub struct VrmSkin {
    pub joints: Vec<usize>,
    pub inverse_bind_matrices: Vec<Mat4>,
}

#[derive(Clone, Debug)]
pub struct VrmNode {
    pub name: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub rest_translation: Vec3,
    pub rest_rotation: Quat,
    pub rest_scale: Vec3,
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
pub enum ColliderShape {
    Sphere {
        offset: Vec3,
        radius: f32,
    },
    Capsule {
        offset: Vec3,
        tail: Vec3,
        radius: f32,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct SpringCollider {
    pub node: usize,
    pub shape: ColliderShape,
}

#[derive(Clone, Debug)]
pub struct SpringColliderGroup {
    pub colliders: Vec<usize>,
}

#[derive(Clone, Copy, Debug)]
pub struct SpringJoint {
    pub node: usize,
    pub hit_radius: f32,
    pub stiffness: f32,
    pub gravity_power: f32,
    pub gravity_dir: Vec3,
    pub drag_force: f32,
}

#[derive(Clone, Debug)]
pub struct SpringChain {
    pub joints: Vec<SpringJoint>,
    pub collider_groups: Vec<usize>,
    pub center: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct SpringBoneSystem {
    pub colliders: Vec<SpringCollider>,
    pub collider_groups: Vec<SpringColliderGroup>,
    pub chains: Vec<SpringChain>,
}

/// Loaded VRM 0.x or VRM 1.0 character asset ready for rigging, skinning, and rendering.
#[derive(Clone, Debug)]
pub struct VrmModel {
    pub version: VrmVersion,
    pub nodes: Vec<VrmNode>,
    pub scene_roots: Vec<usize>,
    pub meshes: Vec<VrmMesh>,
    pub skins: Vec<VrmSkin>,
    pub materials: Vec<VrmMaterial>,
    pub textures: Vec<VrmTexture>,
    pub images: Vec<VrmImage>,
    pub humanoid_bones: BTreeMap<HumanoidBone, usize>,
    pub expressions: Vec<VrmExpression>,
    pub spring_bones: SpringBoneSystem,
}

impl VrmModel {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_limits(path, VrmLoadLimits::default())
    }

    pub fn open_with_limits(path: &Path, limits: VrmLoadLimits) -> Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        if len > limits.max_file_bytes {
            return Err(Error::LimitExceeded("VRM file exceeds size limit"));
        }
        let capacity = usize::try_from(len).map_err(|_| Error::LimitExceeded("VRM too large"))?;
        let mut bytes = Vec::with_capacity(capacity);
        file.take(limits.max_file_bytes + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limits.max_file_bytes {
            return Err(Error::LimitExceeded("VRM file exceeds size limit"));
        }
        Self::from_glb_bytes_with_limits(&bytes, limits)
    }

    pub fn from_glb_bytes(bytes: &[u8]) -> Result<Self> {
        Self::from_glb_bytes_with_limits(bytes, VrmLoadLimits::default())
    }

    pub fn from_glb_bytes_with_limits(bytes: &[u8], limits: VrmLoadLimits) -> Result<Self> {
        if bytes.len() as u64 > limits.max_file_bytes {
            return Err(Error::LimitExceeded("VRM file exceeds size limit"));
        }
        let (json_bytes, bin_bytes) = parse_glb_chunks(bytes, limits.max_json_bytes)?;
        let gltf: GltfRoot = serde_json::from_slice(json_bytes)?;
        build_vrm_model(&gltf, bin_bytes, limits)
    }

    /// Root world transform normalizing VRM 0.x (`-Z` forward) to `+Z` forward.
    #[inline]
    pub fn root_transform(&self) -> Mat4 {
        match self.version {
            VrmVersion::Vrm0 => Mat4::from_trs(
                Vec3::ZERO,
                Quat::from_axis_angle(Vec3::Y, std::f32::consts::PI),
                Vec3::ONE,
            ),
            VrmVersion::Vrm1 => Mat4::IDENTITY,
        }
    }

    pub fn bone_node(&self, bone: HumanoidBone) -> Option<usize> {
        self.humanoid_bones.get(&bone).copied()
    }

    /// Returns a mask marking each image index referenced by at least one material.
    pub fn referenced_image_indices(&self) -> Vec<bool> {
        let mut used = vec![false; self.images.len()];
        let mut mark_tex = |tr: Option<TextureRef>| {
            if let Some(tr) = tr
                && let Some(tex) = self.textures.get(tr.texture_index)
                && let Some(slot) = used.get_mut(tex.image_index)
            {
                *slot = true;
            }
        };
        for mat in &self.materials {
            mark_tex(mat.base_color_texture);
            mark_tex(mat.shade_texture);
            mark_tex(mat.matcap_texture);
            mark_tex(mat.emissive_texture);
            mark_tex(mat.outline_width_texture);
        }
        used
    }

    /// Releases CPU-side decoded RGBA image buffers after GPU texture upload.
    pub fn release_cpu_images(&mut self) {
        for img in &mut self.images {
            img.rgba = Vec::new();
        }
    }
}

fn parse_glb_chunks(bytes: &[u8], max_json_bytes: usize) -> Result<(&[u8], &[u8])> {
    if bytes.len() < 12 {
        return Err(Error::Invalid("GLB header truncated"));
    }
    if &bytes[0..4] != GLB_MAGIC {
        return Err(Error::Invalid("invalid GLB magic"));
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if version != GLB_VERSION {
        return Err(Error::Invalid("unsupported GLB version"));
    }
    let declared_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    if declared_len < 12 || declared_len > bytes.len() {
        return Err(Error::Invalid("invalid GLB length"));
    }

    let mut offset = 12usize;
    let mut json_chunk: Option<&[u8]> = None;
    let mut bin_chunk: &[u8] = &[];

    while offset < declared_len {
        let header_end = offset
            .checked_add(8)
            .ok_or(Error::Invalid("GLB chunk offset overflow"))?;
        if header_end > declared_len {
            return Err(Error::Invalid("GLB chunk header truncated"));
        }
        let chunk_len = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        let chunk_type = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap());
        let data_end = header_end
            .checked_add(chunk_len)
            .ok_or(Error::Invalid("GLB chunk length overflow"))?;
        if data_end > declared_len {
            return Err(Error::Invalid("GLB chunk exceeds file length"));
        }
        let chunk_data = &bytes[header_end..data_end];
        match chunk_type {
            CHUNK_JSON => {
                if json_chunk.is_some() {
                    return Err(Error::Invalid("duplicate GLB JSON chunk"));
                }
                if chunk_data.len() > max_json_bytes {
                    return Err(Error::LimitExceeded("GLB JSON chunk exceeds limit"));
                }
                json_chunk = Some(chunk_data);
            }
            CHUNK_BIN if bin_chunk.is_empty() => {
                bin_chunk = chunk_data;
            }
            _ => {}
        }
        offset = data_end;
    }

    let json = json_chunk.ok_or(Error::Invalid("GLB missing JSON chunk"))?;
    Ok((json, bin_chunk))
}

fn build_vrm_model(gltf: &GltfRoot, bin_chunk: &[u8], limits: VrmLoadLimits) -> Result<VrmModel> {
    if gltf.nodes.len() > limits.max_nodes {
        return Err(Error::LimitExceeded("node count exceeds limit"));
    }
    if gltf.images.len() > limits.max_textures {
        return Err(Error::LimitExceeded("texture count exceeds limit"));
    }

    let version = if gltf.extensions.vrmc_vrm.is_some() {
        VrmVersion::Vrm1
    } else if gltf.extensions.vrm.is_some() {
        VrmVersion::Vrm0
    } else {
        return Err(Error::Invalid(
            "glTF asset does not contain VRM or VRMC_vrm extension",
        ));
    };

    // Validate bufferViews and decode images.
    let buffer_len = gltf
        .buffers
        .first()
        .map_or(bin_chunk.len(), |b| b.byte_length);
    if gltf
        .buffers
        .first()
        .and_then(|b| b.uri.as_deref())
        .is_some()
    {
        return Err(Error::Invalid(
            "external glTF buffer URIs are not supported",
        ));
    }
    if buffer_len > bin_chunk.len() && !bin_chunk.is_empty() {
        return Err(Error::Invalid("glTF buffer byteLength exceeds BIN chunk"));
    }

    let mut images = Vec::with_capacity(gltf.images.len());
    let mut remaining_tex_bytes = limits.max_texture_bytes;
    for image in &gltf.images {
        let bv_idx = image
            .buffer_view
            .ok_or(Error::Invalid("VRM image must use embedded bufferView"))?;
        let data = slice_buffer_view(&gltf.buffer_views, bv_idx, bin_chunk)?;
        let decoded = decode_image(data, image.mime_type.as_deref(), remaining_tex_bytes)?;
        let byte_len = decoded.rgba.len();
        remaining_tex_bytes = remaining_tex_bytes.saturating_sub(byte_len);
        images.push(decoded);
    }

    let mut textures = Vec::with_capacity(gltf.textures.len());
    for tex in &gltf.textures {
        let img_idx = tex
            .source
            .ok_or(Error::Invalid("glTF texture missing image source"))?;
        if img_idx >= images.len() {
            return Err(Error::Invalid("glTF texture source out of bounds"));
        }
        let sampler = tex.sampler.and_then(|idx| gltf.samplers.get(idx));
        textures.push(VrmTexture {
            image_index: img_idx,
            wrap_s: WrapMode::from_gltf(sampler.and_then(|s| s.wrap_s)),
            wrap_t: WrapMode::from_gltf(sampler.and_then(|s| s.wrap_t)),
        });
    }

    // Parse meshes & primitives with vertex/index caps.
    let mut total_vertices = 0usize;
    let mut total_indices = 0usize;
    let mut meshes = Vec::with_capacity(gltf.meshes.len());
    for mesh in &gltf.meshes {
        let mut primitives = Vec::with_capacity(mesh.primitives.len());
        for prim in &mesh.primitives {
            let mode = prim.mode.unwrap_or(4);
            if mode != 4 {
                continue;
            }
            let parsed = parse_primitive(
                prim,
                &gltf.accessors,
                &gltf.buffer_views,
                bin_chunk,
                gltf.materials.len(),
            )?;
            total_vertices = total_vertices
                .checked_add(parsed.positions.len())
                .ok_or(Error::LimitExceeded("vertex count overflow"))?;
            total_indices = total_indices
                .checked_add(parsed.indices.len())
                .ok_or(Error::LimitExceeded("index count overflow"))?;
            if total_vertices > limits.max_vertices {
                return Err(Error::LimitExceeded("vertex count exceeds limit"));
            }
            if total_indices > limits.max_indices {
                return Err(Error::LimitExceeded("index count exceeds limit"));
            }
            primitives.push(parsed);
        }
        meshes.push(VrmMesh {
            name: mesh.name.clone().unwrap_or_default(),
            primitives,
        });
    }

    // Parse skins.
    let mut skins = Vec::with_capacity(gltf.skins.len());
    for skin in &gltf.skins {
        for &joint in &skin.joints {
            if joint >= gltf.nodes.len() {
                return Err(Error::Invalid("skin joint index out of bounds"));
            }
        }
        let ibms = if let Some(acc_idx) = skin.inverse_bind_matrices {
            let matrices =
                read_accessor_mat4(&gltf.accessors, &gltf.buffer_views, bin_chunk, acc_idx)?;
            if matrices.len() < skin.joints.len() {
                return Err(Error::Invalid("inverseBindMatrices shorter than joints"));
            }
            matrices
        } else {
            vec![Mat4::IDENTITY; skin.joints.len()]
        };
        skins.push(VrmSkin {
            joints: skin.joints.clone(),
            inverse_bind_matrices: ibms,
        });
    }

    // Parse nodes and verify DAG (no cycles, single parent).
    let mut nodes = Vec::with_capacity(gltf.nodes.len());
    let mut parents = vec![None; gltf.nodes.len()];
    for (idx, node) in gltf.nodes.iter().enumerate() {
        for &child in &node.children {
            if child >= gltf.nodes.len() {
                return Err(Error::Invalid("node child index out of bounds"));
            }
            if parents[child].is_some() {
                return Err(Error::Invalid("node has multiple parents"));
            }
            parents[child] = Some(idx);
        }
        if let Some(m) = node.mesh
            && m >= meshes.len()
        {
            return Err(Error::Invalid("node mesh index out of bounds"));
        }
        if let Some(s) = node.skin
            && s >= skins.len()
        {
            return Err(Error::Invalid("node skin index out of bounds"));
        }
        let (t, r, s) = node_trs(node);
        nodes.push(VrmNode {
            name: node.name.clone().unwrap_or_default(),
            parent: None,
            children: node.children.clone(),
            rest_translation: t,
            rest_rotation: r,
            rest_scale: s,
            mesh: node.mesh,
            skin: node.skin,
        });
    }
    for (idx, parent) in parents.into_iter().enumerate() {
        nodes[idx].parent = parent;
    }

    let scene_roots = if !gltf.scenes.is_empty() {
        let scene_idx = gltf.scene.unwrap_or(0);
        let scene = gltf
            .scenes
            .get(scene_idx)
            .ok_or(Error::Invalid("default scene index out of bounds"))?;
        for &root in &scene.nodes {
            if root >= nodes.len() {
                return Err(Error::Invalid("scene root node index out of bounds"));
            }
        }
        scene.nodes.clone()
    } else {
        nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| n.parent.is_none().then_some(i))
            .collect()
    };

    verify_acyclic_graph(&nodes, &scene_roots)?;

    // Parse materials (glTF + VRM 0.x MToon / VRM 1.0 MToon).
    let materials = parse_materials(gltf, version, textures.len())?;

    // Humanoid bones, expressions, and spring bones.
    let (humanoid_bones, expressions, spring_bones) = match version {
        VrmVersion::Vrm0 => {
            let vrm0 = gltf
                .extensions
                .vrm
                .as_ref()
                .ok_or(Error::Invalid("missing VRM extension"))?;
            let bones = parse_vrm0_humanoid(vrm0, nodes.len())?;
            let exps = parse_vrm0_expressions(vrm0, &meshes);
            let springs = parse_vrm0_spring_bones(vrm0, &nodes);
            (bones, exps, springs)
        }
        VrmVersion::Vrm1 => {
            let vrm1 = gltf
                .extensions
                .vrmc_vrm
                .as_ref()
                .ok_or(Error::Invalid("missing VRMC_vrm extension"))?;
            let bones = parse_vrm1_humanoid(vrm1, nodes.len())?;
            let exps = parse_vrm1_expressions(vrm1, &nodes, &meshes);
            let springs = gltf
                .extensions
                .vrmc_spring_bone
                .as_ref()
                .map(|sb| parse_vrm1_spring_bones(sb, nodes.len()))
                .unwrap_or_default();
            (bones, exps, springs)
        }
    };

    Ok(VrmModel {
        version,
        nodes,
        scene_roots,
        meshes,
        skins,
        materials,
        textures,
        images,
        humanoid_bones,
        expressions,
        spring_bones,
    })
}

fn verify_acyclic_graph(nodes: &[VrmNode], roots: &[usize]) -> Result<()> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mark {
        Unvisited,
        Visiting,
        Visited,
    }
    let mut marks = vec![Mark::Unvisited; nodes.len()];
    let mut stack: Vec<(usize, bool)> = Vec::new();
    for &root in roots {
        if marks[root] == Mark::Visited {
            continue;
        }
        stack.push((root, false));
        while let Some((idx, exiting)) = stack.pop() {
            if exiting {
                marks[idx] = Mark::Visited;
                continue;
            }
            match marks[idx] {
                Mark::Visited => continue,
                Mark::Visiting => return Err(Error::Invalid("cyclic node hierarchy")),
                Mark::Unvisited => {
                    marks[idx] = Mark::Visiting;
                    stack.push((idx, true));
                    for &child in &nodes[idx].children {
                        if marks[child] == Mark::Visiting {
                            return Err(Error::Invalid("cyclic node hierarchy"));
                        }
                        if marks[child] == Mark::Unvisited {
                            stack.push((child, false));
                        }
                    }
                }
            }
        }
    }
    // Also check any detached nodes not in the default scene.
    for start in 0..nodes.len() {
        if marks[start] != Mark::Unvisited {
            continue;
        }
        stack.push((start, false));
        while let Some((idx, exiting)) = stack.pop() {
            if exiting {
                marks[idx] = Mark::Visited;
                continue;
            }
            match marks[idx] {
                Mark::Visited => continue,
                Mark::Visiting => return Err(Error::Invalid("cyclic node hierarchy")),
                Mark::Unvisited => {
                    marks[idx] = Mark::Visiting;
                    stack.push((idx, true));
                    for &child in &nodes[idx].children {
                        if marks[child] == Mark::Visiting {
                            return Err(Error::Invalid("cyclic node hierarchy"));
                        }
                        if marks[child] == Mark::Unvisited {
                            stack.push((child, false));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

#[inline]
fn sanitize_f32(value: f32, default: f32) -> f32 {
    if value.is_finite() { value } else { default }
}

#[inline]
fn sanitize_vec3(values: [f32; 3], default: [f32; 3]) -> [f32; 3] {
    [
        sanitize_f32(values[0], default[0]),
        sanitize_f32(values[1], default[1]),
        sanitize_f32(values[2], default[2]),
    ]
}

#[inline]
fn sanitize_vec4(values: [f32; 4], default: [f32; 4]) -> [f32; 4] {
    [
        sanitize_f32(values[0], default[0]),
        sanitize_f32(values[1], default[1]),
        sanitize_f32(values[2], default[2]),
        sanitize_f32(values[3], default[3]),
    ]
}

fn node_trs(node: &GltfNode) -> (Vec3, Quat, Vec3) {
    if let Some(m) = node.matrix {
        let mut clean = [0.0_f32; 16];
        for (i, &v) in m.iter().enumerate() {
            let identity = if i % 5 == 0 { 1.0 } else { 0.0 };
            clean[i] = sanitize_f32(v, identity);
        }
        let mat = Mat4::from_cols_array(&clean);
        let t = mat.translation();
        let sx = Vec3::new(mat.cols[0][0], mat.cols[0][1], mat.cols[0][2]).length();
        let sy = Vec3::new(mat.cols[1][0], mat.cols[1][1], mat.cols[1][2]).length();
        let sz = Vec3::new(mat.cols[2][0], mat.cols[2][1], mat.cols[2][2]).length();
        let s = Vec3::new(
            if sx > 1e-6 { sx } else { 1.0 },
            if sy > 1e-6 { sy } else { 1.0 },
            if sz > 1e-6 { sz } else { 1.0 },
        );
        let r = mat.extract_rotation();
        return (t, r, s);
    }
    let t = Vec3::from_array(sanitize_vec3(
        node.translation.unwrap_or([0.0, 0.0, 0.0]),
        [0.0, 0.0, 0.0],
    ));
    let r = Quat::from_array(sanitize_vec4(
        node.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]),
        [0.0, 0.0, 0.0, 1.0],
    ));
    let s = Vec3::from_array(sanitize_vec3(
        node.scale.unwrap_or([1.0, 1.0, 1.0]),
        [1.0, 1.0, 1.0],
    ));
    (t, r, s)
}

fn parse_materials(
    gltf: &GltfRoot,
    version: VrmVersion,
    num_textures: usize,
) -> Result<Vec<VrmMaterial>> {
    let mut out = Vec::with_capacity(gltf.materials.len());
    for (idx, gmat) in gltf.materials.iter().enumerate() {
        let mut mat = VrmMaterial {
            name: gmat.name.clone().unwrap_or_default(),
            double_sided: gmat.double_sided.unwrap_or(false),
            alpha_cutoff: sanitize_f32(gmat.alpha_cutoff.unwrap_or(0.5), 0.5).clamp(0.0, 1.0),
            unlit: gmat.extensions.khr_materials_unlit.is_some(),
            ..VrmMaterial::default()
        };
        mat.alpha_mode = match gmat.alpha_mode.as_deref() {
            Some("MASK") => {
                mat.render_queue = 2450;
                AlphaMode::Mask
            }
            Some("BLEND") => {
                mat.render_queue = 3000;
                mat.z_write = false;
                AlphaMode::Blend
            }
            _ => {
                mat.render_queue = 2000;
                AlphaMode::Opaque
            }
        };
        if let Some(pbr) = &gmat.pbr_metallic_roughness {
            if let Some(f) = pbr.base_color_factor {
                mat.base_color_factor = sanitize_vec4(f, [1.0, 1.0, 1.0, 1.0]);
            }
            if let Some(tex) = &pbr.base_color_texture {
                mat.base_color_texture = Some(parse_tex_ref(tex, num_textures)?);
            }
        }
        if let Some(ef) = gmat.emissive_factor {
            mat.emissive_factor = sanitize_vec3(ef, [0.0, 0.0, 0.0]);
        }
        if let Some(et) = &gmat.emissive_texture {
            mat.emissive_texture = Some(parse_tex_ref(et, num_textures)?);
        }

        // VRM 1.0 VRMC_materials_mtoon
        if version == VrmVersion::Vrm1
            && let Some(mtoon) = &gmat.extensions.vrmc_materials_mtoon
        {
            if let Some(sc) = mtoon.shade_color_factor {
                mat.shade_color = sanitize_vec3(sc, [1.0, 1.0, 1.0]);
            }
            if let Some(st) = &mtoon.shade_multiply_texture {
                mat.shade_texture = Some(parse_tex_ref(st, num_textures)?);
            }
            if let Some(ss) = mtoon.shading_shift_factor {
                mat.shade_shift = sanitize_f32(ss, 0.0);
            }
            if let Some(st) = mtoon.shading_toony_factor {
                mat.shade_toony = sanitize_f32(st, 0.9);
            }
            if let Some(rc) = mtoon.parametric_rim_color_factor {
                mat.rim_color = sanitize_vec3(rc, [0.0, 0.0, 0.0]);
            }
            if let Some(rp) = mtoon.parametric_rim_fresnel_power_factor {
                mat.rim_fresnel_power = sanitize_f32(rp, 1.0).max(0.01);
            }
            if let Some(rl) = mtoon.parametric_rim_lift_factor {
                mat.rim_lift = sanitize_f32(rl, 0.0);
            }
            if let Some(rlm) = mtoon.rim_lighting_mix_factor {
                mat.rim_lighting_mix = sanitize_f32(rlm, 0.0);
            }
            if let Some(mc) = &mtoon.matcap_texture {
                mat.matcap_texture = Some(parse_tex_ref(mc, num_textures)?);
                mat.matcap_factor = sanitize_vec3(
                    mtoon.matcap_factor.unwrap_or([1.0, 1.0, 1.0]),
                    [1.0, 1.0, 1.0],
                );
            }
            if let Some(tzw) = mtoon.transparent_with_z_write {
                mat.z_write = bzw_or(tzw, mat.z_write);
            }
            if let Some(rq_offset) = mtoon.render_queue_offset_number {
                let base: i32 = match mat.alpha_mode {
                    AlphaMode::Opaque => 2000,
                    AlphaMode::Mask => 2450,
                    AlphaMode::Blend if mat.z_write => 2500,
                    AlphaMode::Blend => 3000,
                };
                mat.render_queue = base.saturating_add(rq_offset);
            }
            if let Some(mode) = mtoon.outline_width_mode.as_deref() {
                mat.outline_width_mode = match mode {
                    "worldCoordinates" => OutlineWidthMode::World,
                    "screenCoordinates" => OutlineWidthMode::Screen,
                    _ => OutlineWidthMode::None,
                };
            }
            if let Some(ow) = mtoon.outline_width_factor {
                mat.outline_width = sanitize_f32(ow, 0.0).max(0.0);
            }
            if let Some(owt) = &mtoon.outline_width_multiply_texture {
                mat.outline_width_texture = Some(parse_tex_ref(owt, num_textures)?);
            }
            if let Some(oc) = mtoon.outline_color_factor {
                mat.outline_color = sanitize_vec3(oc, [0.0, 0.0, 0.0]);
            }
            if let Some(olm) = mtoon.outline_lighting_mix_factor {
                let olm = sanitize_f32(olm, 0.0);
                mat.outline_lighting_mix = olm;
                mat.outline_color_mode = if olm > 1e-4 {
                    OutlineColorMode::MixedLighting
                } else {
                    OutlineColorMode::Fixed
                };
            }
        }

        // VRM 0.x extensions.VRM.materialProperties
        if version == VrmVersion::Vrm0
            && let Some(vrm0) = &gltf.extensions.vrm
            && let Some(mp) = vrm0.material_properties.get(idx)
        {
            apply_vrm0_material_property(&mut mat, mp, num_textures);
        }

        out.push(mat);
    }
    Ok(out)
}

fn bzw_or(tzw: bool, current: bool) -> bool {
    if bzw_is_override(tzw) { true } else { current }
}

fn bzw_is_override(tzw: bool) -> bool {
    tzw
}

fn srgb_to_linear_ch(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb_to_linear_rgb(rgb: [f32; 3]) -> [f32; 3] {
    [
        srgb_to_linear_ch(rgb[0]),
        srgb_to_linear_ch(rgb[1]),
        srgb_to_linear_ch(rgb[2]),
    ]
}

fn apply_vrm0_material_property(
    mat: &mut VrmMaterial,
    mp: &Vrm0MaterialProperty,
    num_textures: usize,
) {
    let is_mtoon = mp.shader.as_deref().is_some_and(|s| s.contains("MToon"));
    if let Some(rq) = mp.render_queue {
        mat.render_queue = rq;
    }
    if let Some(c) = mp.vector_properties.get("_Color")
        && c.len() >= 4
    {
        let rgb = srgb_to_linear_rgb(sanitize_vec3([c[0], c[1], c[2]], [1.0, 1.0, 1.0]));
        mat.base_color_factor = [
            rgb[0],
            rgb[1],
            rgb[2],
            sanitize_f32(c[3], 1.0).clamp(0.0, 1.0),
        ];
    }
    if let Some(sc) = mp.vector_properties.get("_ShadeColor")
        && sc.len() >= 3
    {
        mat.shade_color = srgb_to_linear_rgb(sanitize_vec3([sc[0], sc[1], sc[2]], [1.0, 1.0, 1.0]));
    } else if is_mtoon {
        mat.shade_color = srgb_to_linear_rgb([0.97, 0.81, 0.86]);
    }
    if let Some(rc) = mp.vector_properties.get("_RimColor")
        && rc.len() >= 3
    {
        mat.rim_color = srgb_to_linear_rgb(sanitize_vec3([rc[0], rc[1], rc[2]], [0.0, 0.0, 0.0]));
    }
    if let Some(ec) = mp.vector_properties.get("_EmissionColor")
        && ec.len() >= 3
    {
        mat.emissive_factor =
            srgb_to_linear_rgb(sanitize_vec3([ec[0], ec[1], ec[2]], [0.0, 0.0, 0.0]));
    }
    if let Some(oc) = mp.vector_properties.get("_OutlineColor")
        && oc.len() >= 3
    {
        mat.outline_color =
            srgb_to_linear_rgb(sanitize_vec3([oc[0], oc[1], oc[2]], [0.0, 0.0, 0.0]));
    }

    let fp = &mp.float_properties;
    if let Some(&ss) = fp.get("_ShadeShift") {
        mat.shade_shift = sanitize_f32(ss, mat.shade_shift);
    }
    if let Some(&st) = fp.get("_ShadeToony") {
        mat.shade_toony = sanitize_f32(st, mat.shade_toony);
    }
    if let Some(&rp) = fp.get("_RimFresnelPower") {
        mat.rim_fresnel_power = sanitize_f32(rp, mat.rim_fresnel_power).max(0.01);
    }
    if let Some(&rl) = fp.get("_RimLift") {
        mat.rim_lift = sanitize_f32(rl, mat.rim_lift);
    }
    if let Some(&rlm) = fp.get("_RimLightingMix") {
        mat.rim_lighting_mix = sanitize_f32(rlm, mat.rim_lighting_mix);
    }
    if let Some(&cutoff) = fp.get("_Cutoff") {
        mat.alpha_cutoff = sanitize_f32(cutoff, mat.alpha_cutoff).clamp(0.0, 1.0);
    }
    if let Some(&blend) = fp.get("_BlendMode")
        && blend.is_finite()
    {
        match blend.round() as i32 {
            0 => {
                mat.alpha_mode = AlphaMode::Opaque;
                mat.z_write = true;
            }
            1 => {
                mat.alpha_mode = AlphaMode::Mask;
                mat.z_write = true;
            }
            2 => {
                mat.alpha_mode = AlphaMode::Blend;
                mat.z_write = false;
            }
            3 => {
                mat.alpha_mode = AlphaMode::Blend;
                mat.z_write = true;
            }
            _ => {}
        }
    }
    if let Some(&zw) = fp.get("_ZWrite")
        && zw.is_finite()
    {
        mat.z_write = zw >= 0.5;
    }
    if let Some(&cull) = fp.get("_CullMode")
        && cull.is_finite()
    {
        match cull.round() as i32 {
            0 => {
                mat.double_sided = true;
                mat.cull_front = false;
            }
            1 => {
                mat.double_sided = false;
                mat.cull_front = true;
            }
            _ => {
                mat.double_sided = false;
                mat.cull_front = false;
            }
        }
    }
    if let Some(&owm) = fp.get("_OutlineWidthMode")
        && owm.is_finite()
    {
        mat.outline_width_mode = match owm.round() as i32 {
            1 => OutlineWidthMode::World,
            2 => OutlineWidthMode::Screen,
            _ => OutlineWidthMode::None,
        };
    }
    if let Some(&ow) = fp.get("_OutlineWidth") {
        // VRM 0.x MToon expresses world outline width in cm (0..1 -> 0..0.01 m).
        let ow = sanitize_f32(ow, 0.0).max(0.0);
        mat.outline_width = match mat.outline_width_mode {
            OutlineWidthMode::World => ow * 0.01,
            OutlineWidthMode::Screen => ow * 0.01,
            OutlineWidthMode::None => 0.0,
        };
    }
    if let Some(&ocm) = fp.get("_OutlineColorMode")
        && ocm.is_finite()
    {
        mat.outline_color_mode = if ocm.round() as i32 == 1 {
            OutlineColorMode::MixedLighting
        } else {
            OutlineColorMode::Fixed
        };
    }
    if let Some(&olm) = fp.get("_OutlineLightingMix") {
        mat.outline_lighting_mix = sanitize_f32(olm, mat.outline_lighting_mix);
    }

    let tex_transform = |key: &str| -> ([f32; 2], [f32; 2]) {
        if let Some(v) = mp.vector_properties.get(key)
            && v.len() >= 4
        {
            (
                [sanitize_f32(v[0], 0.0), sanitize_f32(v[1], 0.0)],
                [sanitize_f32(v[2], 1.0), sanitize_f32(v[3], 1.0)],
            )
        } else {
            ([0.0, 0.0], [1.0, 1.0])
        }
    };
    let resolve_vrm0_tex = |key: &str| -> Option<TextureRef> {
        let &tex_idx = mp.texture_properties.get(key)?;
        if tex_idx < num_textures {
            let (uv_offset, uv_scale) = tex_transform(key);
            Some(TextureRef {
                texture_index: tex_idx,
                uv_offset,
                uv_scale,
                uv_rotation: 0.0,
            })
        } else {
            None
        }
    };

    if mat.base_color_texture.is_none()
        && let Some(t) = resolve_vrm0_tex("_MainTex")
    {
        mat.base_color_texture = Some(t);
    }
    if let Some(t) = resolve_vrm0_tex("_ShadeTexture") {
        mat.shade_texture = Some(t);
    }
    if mat.emissive_texture.is_none()
        && let Some(t) = resolve_vrm0_tex("_EmissionMap")
    {
        mat.emissive_texture = Some(t);
    }
    if let Some(t) = resolve_vrm0_tex("_SphereAdd") {
        mat.matcap_texture = Some(t);
        mat.matcap_factor = [1.0, 1.0, 1.0];
    }
    if let Some(t) = resolve_vrm0_tex("_OutlineWidthTexture") {
        mat.outline_width_texture = Some(t);
    }
}

fn parse_tex_ref(tex: &GltfTextureInfo, num_textures: usize) -> Result<TextureRef> {
    if tex.index >= num_textures {
        return Err(Error::Invalid("material texture index out of bounds"));
    }
    let mut r = TextureRef {
        texture_index: tex.index,
        ..TextureRef::default()
    };
    if let Some(ext) = &tex.extensions
        && let Some(xform) = &ext.khr_texture_transform
    {
        if let Some(offset) = xform.offset {
            r.uv_offset = [sanitize_f32(offset[0], 0.0), sanitize_f32(offset[1], 0.0)];
        }
        if let Some(scale) = xform.scale {
            r.uv_scale = [sanitize_f32(scale[0], 1.0), sanitize_f32(scale[1], 1.0)];
        }
        if let Some(rot) = xform.rotation {
            r.uv_rotation = sanitize_f32(rot, 0.0);
        }
    }
    Ok(r)
}

fn parse_vrm0_humanoid(
    vrm0: &Vrm0Extension,
    num_nodes: usize,
) -> Result<BTreeMap<HumanoidBone, usize>> {
    let mut map = BTreeMap::new();
    for entry in &vrm0.humanoid.human_bones {
        if entry.node >= num_nodes {
            return Err(Error::Invalid("VRM0 humanoid bone node out of bounds"));
        }
        if let Some(bone) = HumanoidBone::from_vrm_name(&entry.bone) {
            map.insert(bone, entry.node);
        }
    }
    Ok(map)
}

fn parse_vrm1_humanoid(
    vrm1: &Vrm1Extension,
    num_nodes: usize,
) -> Result<BTreeMap<HumanoidBone, usize>> {
    let mut map = BTreeMap::new();
    for (bone_name, entry) in &vrm1.humanoid.human_bones {
        if entry.node >= num_nodes {
            return Err(Error::Invalid("VRM1 humanoid bone node out of bounds"));
        }
        if let Some(bone) = HumanoidBone::from_vrm_name(bone_name) {
            map.insert(bone, entry.node);
        }
    }
    Ok(map)
}

fn parse_vrm0_expressions(vrm0: &Vrm0Extension, meshes: &[VrmMesh]) -> Vec<VrmExpression> {
    let mut out = Vec::new();
    for group in &vrm0.blend_shape_master.blend_shape_groups {
        let preset_str = group.preset_name.as_deref().unwrap_or("unknown");
        let name = group.name.clone().unwrap_or_else(|| preset_str.to_owned());
        let preset = ExpressionPreset::from_vrm0(preset_str, &name);
        let mut binds = Vec::new();
        for b in &group.binds {
            if b.mesh < meshes.len() {
                let target_count = meshes[b.mesh]
                    .primitives
                    .iter()
                    .map(|p| p.morph_targets.len())
                    .max()
                    .unwrap_or(0);
                if b.index < target_count {
                    let w = if b.weight.is_finite() {
                        (b.weight / 100.0).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    if w > 0.0 {
                        binds.push(MorphTargetBind {
                            mesh: b.mesh,
                            target_index: b.index,
                            weight: w,
                        });
                    }
                }
            }
        }
        out.push(VrmExpression {
            name,
            preset,
            binds,
            is_binary: group.is_binary.unwrap_or(false),
            override_blink: OverrideType::None,
            override_look_at: OverrideType::None,
            override_mouth: OverrideType::None,
        });
    }
    out
}

fn parse_vrm1_expressions(
    vrm1: &Vrm1Extension,
    nodes: &[VrmNode],
    meshes: &[VrmMesh],
) -> Vec<VrmExpression> {
    let mut out = Vec::new();
    let convert_binds = |raw: &[Vrm1MorphBind]| -> Vec<MorphTargetBind> {
        let mut binds = Vec::new();
        for b in raw {
            let Some(node) = nodes.get(b.node) else {
                continue;
            };
            let Some(mesh_idx) = node.mesh else {
                continue;
            };
            let target_count = meshes
                .get(mesh_idx)
                .map(|m| {
                    m.primitives
                        .iter()
                        .map(|p| p.morph_targets.len())
                        .max()
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            if b.index < target_count {
                let w = if b.weight.is_finite() {
                    b.weight.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if w > 0.0 {
                    binds.push(MorphTargetBind {
                        mesh: mesh_idx,
                        target_index: b.index,
                        weight: w,
                    });
                }
            }
        }
        binds
    };

    for (preset_name, exp) in &vrm1.expressions.preset {
        out.push(VrmExpression {
            name: preset_name.clone(),
            preset: ExpressionPreset::from_vrm1(preset_name),
            binds: convert_binds(&exp.morph_target_binds),
            is_binary: exp.is_binary.unwrap_or(false),
            override_blink: exp
                .override_blink
                .as_deref()
                .map_or(OverrideType::None, OverrideType::from_str),
            override_look_at: exp
                .override_look_at
                .as_deref()
                .map_or(OverrideType::None, OverrideType::from_str),
            override_mouth: exp
                .override_mouth
                .as_deref()
                .map_or(OverrideType::None, OverrideType::from_str),
        });
    }

    for (custom_name, exp) in &vrm1.expressions.custom {
        out.push(VrmExpression {
            name: custom_name.clone(),
            preset: ExpressionPreset::from_name(custom_name),
            binds: convert_binds(&exp.morph_target_binds),
            is_binary: exp.is_binary.unwrap_or(false),
            override_blink: exp
                .override_blink
                .as_deref()
                .map_or(OverrideType::None, OverrideType::from_str),
            override_look_at: exp
                .override_look_at
                .as_deref()
                .map_or(OverrideType::None, OverrideType::from_str),
            override_mouth: exp
                .override_mouth
                .as_deref()
                .map_or(OverrideType::None, OverrideType::from_str),
        });
    }
    out
}

fn parse_vrm0_spring_bones(vrm0: &Vrm0Extension, nodes: &[VrmNode]) -> SpringBoneSystem {
    let mut sys = SpringBoneSystem::default();
    let Some(sa) = &vrm0.secondary_animation else {
        return sys;
    };

    for cg in &sa.collider_groups {
        let mut group_colliders = Vec::new();
        if cg.node < nodes.len() {
            for c in &cg.colliders {
                let idx = sys.colliders.len();
                sys.colliders.push(SpringCollider {
                    node: cg.node,
                    shape: ColliderShape::Sphere {
                        offset: Vec3::new(
                            sanitize_f32(c.offset.x, 0.0),
                            sanitize_f32(c.offset.y, 0.0),
                            sanitize_f32(c.offset.z, 0.0),
                        ),
                        radius: sanitize_f32(c.radius, 0.0).max(0.0),
                    },
                });
                group_colliders.push(idx);
            }
        }
        sys.collider_groups.push(SpringColliderGroup {
            colliders: group_colliders,
        });
    }

    for bg in &sa.bone_groups {
        let stiffness = sanitize_f32(bg.stiffiness.or(bg.stiffness).unwrap_or(1.0), 1.0).max(0.0);
        let gravity_power = sanitize_f32(bg.gravity_power.unwrap_or(0.0), 0.0);
        let gravity_dir = bg
            .gravity_dir
            .as_ref()
            .map_or(Vec3::new(0.0, -1.0, 0.0), |d| {
                Vec3::new(
                    sanitize_f32(d.x, 0.0),
                    sanitize_f32(d.y, -1.0),
                    sanitize_f32(d.z, 0.0),
                )
            })
            .normalize_or(Vec3::new(0.0, -1.0, 0.0));
        let drag_force = sanitize_f32(bg.drag_force.unwrap_or(0.4), 0.4).clamp(0.0, 1.0);
        let hit_radius = sanitize_f32(bg.hit_radius.unwrap_or(0.02), 0.02).max(0.0);
        let center = bg
            .center
            .and_then(|c| usize::try_from(c).ok())
            .filter(|&c| c < nodes.len());
        let collider_groups: Vec<usize> = bg
            .collider_groups
            .iter()
            .copied()
            .filter(|&cg| cg < sys.collider_groups.len())
            .collect();

        for &root_bone in &bg.bones {
            if root_bone >= nodes.len() {
                continue;
            }
            let mut chains = Vec::new();
            collect_vrm0_chains(nodes, root_bone, &mut Vec::new(), &mut chains);
            for chain_nodes in chains {
                if chain_nodes.is_empty() {
                    continue;
                }
                let joints = chain_nodes
                    .into_iter()
                    .map(|node| SpringJoint {
                        node,
                        hit_radius,
                        stiffness,
                        gravity_power,
                        gravity_dir,
                        drag_force,
                    })
                    .collect();
                sys.chains.push(SpringChain {
                    joints,
                    collider_groups: collider_groups.clone(),
                    center,
                });
            }
        }
    }

    sys
}

fn collect_vrm0_chains(
    nodes: &[VrmNode],
    node: usize,
    current: &mut Vec<usize>,
    out: &mut Vec<Vec<usize>>,
) {
    current.push(node);
    let children = &nodes[node].children;
    if children.is_empty() {
        out.push(current.clone());
    } else {
        for &child in children {
            if !current.contains(&child) {
                collect_vrm0_chains(nodes, child, current, out);
            }
        }
    }
    current.pop();
}

fn parse_vrm1_spring_bones(sb: &Vrm1SpringBone, num_nodes: usize) -> SpringBoneSystem {
    let mut sys = SpringBoneSystem::default();
    for c in &sb.colliders {
        if c.node >= num_nodes {
            continue;
        }
        let shape = if let Some(s) = &c.shape.sphere {
            ColliderShape::Sphere {
                offset: s.offset.map_or(Vec3::ZERO, |v| {
                    Vec3::from_array(sanitize_vec3(v, [0.0, 0.0, 0.0]))
                }),
                radius: sanitize_f32(s.radius.unwrap_or(0.0), 0.0).max(0.0),
            }
        } else if let Some(cap) = &c.shape.capsule {
            ColliderShape::Capsule {
                offset: cap.offset.map_or(Vec3::ZERO, |v| {
                    Vec3::from_array(sanitize_vec3(v, [0.0, 0.0, 0.0]))
                }),
                tail: cap.tail.map_or(Vec3::ZERO, |v| {
                    Vec3::from_array(sanitize_vec3(v, [0.0, 0.0, 0.0]))
                }),
                radius: sanitize_f32(cap.radius.unwrap_or(0.0), 0.0).max(0.0),
            }
        } else {
            continue;
        };
        sys.colliders.push(SpringCollider {
            node: c.node,
            shape,
        });
    }

    for cg in &sb.collider_groups {
        let colliders = cg
            .colliders
            .iter()
            .copied()
            .filter(|&idx| idx < sys.colliders.len())
            .collect();
        sys.collider_groups.push(SpringColliderGroup { colliders });
    }

    for spring in &sb.springs {
        let mut joints = Vec::new();
        for j in &spring.joints {
            if j.node >= num_nodes {
                continue;
            }
            joints.push(SpringJoint {
                node: j.node,
                hit_radius: sanitize_f32(j.hit_radius.unwrap_or(0.0), 0.0).max(0.0),
                stiffness: sanitize_f32(j.stiffness.unwrap_or(1.0), 1.0).max(0.0),
                gravity_power: sanitize_f32(j.gravity_power.unwrap_or(0.0), 0.0),
                gravity_dir: j
                    .gravity_dir
                    .map_or(Vec3::new(0.0, -1.0, 0.0), |v| {
                        Vec3::from_array(sanitize_vec3(v, [0.0, -1.0, 0.0]))
                    })
                    .normalize_or(Vec3::new(0.0, -1.0, 0.0)),
                drag_force: sanitize_f32(j.drag_force.unwrap_or(0.5), 0.5).clamp(0.0, 1.0),
            });
        }
        if joints.len() >= 2 {
            let collider_groups = spring
                .collider_groups
                .iter()
                .copied()
                .filter(|&cg| cg < sys.collider_groups.len())
                .collect();
            let center = spring.center.filter(|&c| c < num_nodes);
            sys.chains.push(SpringChain {
                joints,
                collider_groups,
                center,
            });
        }
    }

    sys
}

fn decode_image(bytes: &[u8], mime: Option<&str>, max_bytes: usize) -> Result<VrmImage> {
    let is_png = mime == Some("image/png") || bytes.starts_with(b"\x89PNG\r\n\x1a\n");
    let is_webp = mime == Some("image/webp")
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP");
    let is_jpeg = mime == Some("image/jpeg")
        || mime == Some("image/jpg")
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF]);

    if is_png {
        return decode_png_rgba(bytes, max_bytes);
    }
    if is_webp {
        return decode_webp_rgba(bytes, max_bytes);
    }
    if is_jpeg {
        return decode_jpeg_rgba(bytes, max_bytes);
    }
    Err(Error::Texture(
        "unsupported embedded VRM texture format".to_owned(),
    ))
}

fn check_image_budget(width: u32, height: u32, max_bytes: usize) -> Result<usize> {
    if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
        return Err(Error::LimitExceeded("VRM texture dimensions exceed 8192"));
    }
    let rgba_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(Error::LimitExceeded("VRM texture dimensions overflow"))?;
    if rgba_bytes > max_bytes {
        return Err(Error::LimitExceeded("VRM decoded texture memory exceeded"));
    }
    Ok(rgba_bytes)
}

fn decode_png_rgba(bytes: &[u8], max_bytes: usize) -> Result<VrmImage> {
    let mut decoder = png::Decoder::new_with_limits(
        std::io::Cursor::new(bytes),
        png::Limits {
            bytes: max_bytes.max(1024 * 1024),
        },
    );
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|e| Error::Texture(e.to_string()))?;
    let (width, height, interlaced, out_color_type) = {
        let info = reader.info();
        (
            info.width,
            info.height,
            info.interlaced,
            reader.output_color_type().0,
        )
    };
    let rgba_len = check_image_budget(width, height, max_bytes)?;
    let mut rgba = Vec::with_capacity(rgba_len);
    if !interlaced {
        let channels = out_color_type.samples();
        let row_bytes = (width as usize) * channels;
        while let Some(row) = reader
            .next_row()
            .map_err(|e| Error::Texture(e.to_string()))?
        {
            let data = row.data();
            if data.len() < row_bytes {
                return Err(Error::Texture("truncated PNG scanline".to_owned()));
            }
            for x in 0..width as usize {
                let off = x * channels;
                let pixel = match &data[off..off + channels] {
                    [r, g, b, a] => [*r, *g, *b, *a],
                    [r, g, b] => [*r, *g, *b, 255],
                    [gray, a] => [*gray, *gray, *gray, *a],
                    [gray] => [*gray, *gray, *gray, 255],
                    _ => return Err(Error::Texture("unexpected PNG channel count".to_owned())),
                };
                rgba.extend_from_slice(&pixel);
            }
        }
        if rgba.len() != rgba_len {
            return Err(Error::Texture("incomplete PNG scanlines".to_owned()));
        }
    } else {
        let buf_size = reader
            .output_buffer_size()
            .ok_or_else(|| Error::Texture("invalid PNG output size".to_owned()))?;
        let mut raw = vec![0u8; buf_size];
        let frame_info = reader
            .next_frame(&mut raw)
            .map_err(|e| Error::Texture(e.to_string()))?;
        let channels = frame_info.color_type.samples();
        for y in 0..height as usize {
            let row = &raw[y * frame_info.line_size..];
            for x in 0..width as usize {
                let off = x * channels;
                let pixel = match row.get(off..off + channels) {
                    Some([r, g, b, a]) => [*r, *g, *b, *a],
                    Some([r, g, b]) => [*r, *g, *b, 255],
                    Some([gray, a]) => [*gray, *gray, *gray, *a],
                    Some([gray]) => [*gray, *gray, *gray, 255],
                    _ => return Err(Error::Texture("unexpected PNG channel count".to_owned())),
                };
                rgba.extend_from_slice(&pixel);
            }
        }
    }
    Ok(VrmImage {
        width,
        height,
        rgba,
    })
}

fn decode_webp_rgba(bytes: &[u8], max_bytes: usize) -> Result<VrmImage> {
    let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes))
        .map_err(|e| Error::Texture(e.to_string()))?;
    let (width, height) = decoder.dimensions();
    let rgba_len = check_image_budget(width, height, max_bytes)?;
    let has_alpha = decoder.has_alpha();
    let channels = if has_alpha { 4 } else { 3 };
    let mut raw = vec![0u8; width as usize * height as usize * channels];
    decoder
        .read_image(&mut raw)
        .map_err(|e| Error::Texture(e.to_string()))?;
    let rgba = if has_alpha {
        raw
    } else {
        let mut out = Vec::with_capacity(rgba_len);
        for rgb in raw.as_chunks::<3>().0 {
            out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        out
    };
    Ok(VrmImage {
        width,
        height,
        rgba,
    })
}

#[cfg(feature = "jpeg")]
fn decode_jpeg_rgba(bytes: &[u8], max_bytes: usize) -> Result<VrmImage> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder
        .decode_headers()
        .map_err(|e| Error::Texture(format!("{e:?}")))?;
    let info = decoder
        .info()
        .ok_or_else(|| Error::Texture("JPEG missing image info".to_owned()))?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    let expected = check_image_budget(width, height, max_bytes)?;
    let rgba = decoder
        .decode()
        .map_err(|e| Error::Texture(format!("{e:?}")))?;
    if rgba.len() != expected {
        return Err(Error::Texture(
            "JPEG decoded buffer length mismatch".to_owned(),
        ));
    }
    Ok(VrmImage {
        width,
        height,
        rgba,
    })
}

#[cfg(not(feature = "jpeg"))]
fn decode_jpeg_rgba(_bytes: &[u8], _max_bytes: usize) -> Result<VrmImage> {
    Err(Error::Texture(
        "JPEG textures require the `jpeg` feature".to_owned(),
    ))
}

fn parse_primitive(
    prim: &GltfPrimitive,
    accessors: &[GltfAccessor],
    buffer_views: &[GltfBufferView],
    bin: &[u8],
    material_count: usize,
) -> Result<VrmPrimitive> {
    if let Some(mat) = prim.material
        && mat >= material_count
    {
        return Err(Error::Invalid("primitive material index out of bounds"));
    }

    let pos_acc = *prim
        .attributes
        .get("POSITION")
        .ok_or(Error::Invalid("primitive missing POSITION attribute"))?;
    let positions = read_accessor_vec3(accessors, buffer_views, bin, pos_acc)?;
    let vertex_count = positions.len();
    if vertex_count == 0 {
        return Err(Error::Invalid("primitive has zero vertices"));
    }

    let mut normals = if let Some(&norm_acc) = prim.attributes.get("NORMAL") {
        let n = read_accessor_vec3(accessors, buffer_views, bin, norm_acc)?;
        if n.len() != vertex_count {
            return Err(Error::Invalid("NORMAL count does not match POSITION"));
        }
        n
    } else {
        vec![[0.0, 0.0, 0.0]; vertex_count]
    };

    let uvs = if let Some(&uv_acc) = prim.attributes.get("TEXCOORD_0") {
        let u = read_accessor_vec2(accessors, buffer_views, bin, uv_acc)?;
        if u.len() != vertex_count {
            return Err(Error::Invalid("TEXCOORD_0 count does not match POSITION"));
        }
        u
    } else {
        vec![[0.0, 0.0]; vertex_count]
    };

    let has_skinning =
        prim.attributes.contains_key("JOINTS_0") && prim.attributes.contains_key("WEIGHTS_0");
    let (joints, weights) = if has_skinning {
        let j_acc = prim.attributes["JOINTS_0"];
        let j = read_accessor_joints(accessors, buffer_views, bin, j_acc)?;
        if j.len() != vertex_count {
            return Err(Error::Invalid("JOINTS_0 count does not match POSITION"));
        }
        let w_acc = prim.attributes["WEIGHTS_0"];
        let mut w = read_accessor_weights(accessors, buffer_views, bin, w_acc)?;
        if w.len() != vertex_count {
            return Err(Error::Invalid("WEIGHTS_0 count does not match POSITION"));
        }
        for v in &mut w {
            let sum = v[0] + v[1] + v[2] + v[3];
            if sum > 1e-6 && sum.is_finite() {
                let inv = 1.0 / sum;
                v[0] *= inv;
                v[1] *= inv;
                v[2] *= inv;
                v[3] *= inv;
            } else {
                *v = [1.0, 0.0, 0.0, 0.0];
            }
        }
        (j, w)
    } else {
        (Vec::new(), Vec::new())
    };

    let mut indices = if let Some(idx_acc) = prim.indices {
        let idx = read_accessor_indices(accessors, buffer_views, bin, idx_acc)?;
        for &i in &idx {
            if (i as usize) >= vertex_count {
                return Err(Error::Invalid("primitive index out of bounds"));
            }
        }
        idx
    } else {
        (0..vertex_count as u32).collect()
    };
    indices.truncate((indices.len() / 3) * 3);

    if !prim.attributes.contains_key("NORMAL") {
        compute_smooth_normals(&positions, &indices, &mut normals);
    }

    let mut morph_targets = Vec::with_capacity(prim.targets.len());
    for target in &prim.targets {
        let pos_deltas = if let Some(&acc) = target.get("POSITION") {
            let d = read_accessor_vec3(accessors, buffer_views, bin, acc)?;
            if d.len() != vertex_count {
                return Err(Error::Invalid("morph target POSITION count mismatch"));
            }
            Some(d)
        } else {
            None
        };
        let norm_deltas = if let Some(&acc) = target.get("NORMAL") {
            let d = read_accessor_vec3(accessors, buffer_views, bin, acc)?;
            if d.len() != vertex_count {
                return Err(Error::Invalid("morph target NORMAL count mismatch"));
            }
            Some(d)
        } else {
            None
        };
        let mut deltas = Vec::new();
        for i in 0..vertex_count {
            let p = pos_deltas.as_ref().map_or([0.0, 0.0, 0.0], |d| d[i]);
            let n = norm_deltas.as_ref().map_or([0.0, 0.0, 0.0], |d| d[i]);
            let p_sq = p[0] * p[0] + p[1] * p[1] + p[2] * p[2];
            let n_sq = n[0] * n[0] + n[1] * n[1] + n[2] * n[2];
            if p_sq > 1e-12 || n_sq > 1e-12 {
                deltas.push(MorphDelta {
                    vertex: i as u32,
                    position: p,
                    normal: n,
                });
            }
        }
        deltas.shrink_to_fit();
        morph_targets.push(MorphTarget { deltas });
    }

    Ok(VrmPrimitive {
        material: prim.material,
        positions,
        normals,
        uvs,
        joints,
        weights,
        indices,
        morph_targets,
        has_skinning,
    })
}

fn compute_smooth_normals(positions: &[[f32; 3]], indices: &[u32], normals: &mut [[f32; 3]]) {
    for tri in indices.as_chunks::<3>().0 {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        let p0 = Vec3::from_array(positions[i0]);
        let p1 = Vec3::from_array(positions[i1]);
        let p2 = Vec3::from_array(positions[i2]);
        let n = (p1 - p0).cross(p2 - p0);
        for idx in [i0, i1, i2] {
            normals[idx][0] += n.x;
            normals[idx][1] += n.y;
            normals[idx][2] += n.z;
        }
    }
    for n in normals.iter_mut() {
        let v = Vec3::from_array(*n).normalize_or(Vec3::Y);
        *n = v.to_array();
    }
}

fn slice_buffer_view<'a>(
    buffer_views: &[GltfBufferView],
    idx: usize,
    bin: &'a [u8],
) -> Result<&'a [u8]> {
    let bv = buffer_views
        .get(idx)
        .ok_or(Error::Invalid("bufferView index out of bounds"))?;
    if bv.buffer != 0 {
        return Err(Error::Invalid("only GLB buffer 0 is supported"));
    }
    let start = bv.byte_offset;
    let end = start
        .checked_add(bv.byte_length)
        .ok_or(Error::Invalid("bufferView byte range overflow"))?;
    bin.get(start..end)
        .ok_or(Error::Invalid("bufferView out of bounds"))
}

fn accessor_element_stride(
    acc: &GltfAccessor,
    buffer_views: &[GltfBufferView],
    default_size: usize,
) -> Result<usize> {
    if let Some(bv_idx) = acc.buffer_view {
        let bv = buffer_views
            .get(bv_idx)
            .ok_or(Error::Invalid("accessor bufferView out of bounds"))?;
        let stride = bv.byte_stride.unwrap_or(default_size);
        if stride < default_size {
            return Err(Error::Invalid("bufferView byteStride smaller than element"));
        }
        Ok(stride)
    } else {
        Ok(default_size)
    }
}

fn accessor_base_slice<'a>(
    acc: &GltfAccessor,
    buffer_views: &[GltfBufferView],
    bin: &'a [u8],
    elem_size: usize,
    stride: usize,
) -> Result<Option<&'a [u8]>> {
    let Some(bv_idx) = acc.buffer_view else {
        return Ok(None);
    };
    let view = slice_buffer_view(buffer_views, bv_idx, bin)?;
    if acc.count == 0 {
        return Ok(Some(&[]));
    }
    let needed = (acc.count - 1)
        .checked_mul(stride)
        .and_then(|s| s.checked_add(elem_size))
        .and_then(|s| s.checked_add(acc.byte_offset))
        .ok_or(Error::Invalid("accessor byte range overflow"))?;
    if needed > view.len() {
        return Err(Error::Invalid("accessor exceeds bufferView bounds"));
    }
    Ok(Some(&view[acc.byte_offset..]))
}

fn read_sparse_indices(
    sparse: &GltfSparse,
    buffer_views: &[GltfBufferView],
    bin: &[u8],
    max_count: usize,
) -> Result<Vec<usize>> {
    let view = slice_buffer_view(buffer_views, sparse.indices.buffer_view, bin)?;
    let elem_size = match sparse.indices.component_type {
        5121 => 1usize,
        5123 => 2usize,
        5125 => 4usize,
        _ => return Err(Error::Invalid("invalid sparse index componentType")),
    };
    let needed = sparse
        .indices
        .byte_offset
        .checked_add(
            sparse
                .count
                .checked_mul(elem_size)
                .ok_or(Error::Invalid("sparse index range overflow"))?,
        )
        .ok_or(Error::Invalid("sparse index offset overflow"))?;
    if needed > view.len() {
        return Err(Error::Invalid("sparse indices exceed bufferView"));
    }
    let bytes = &view[sparse.indices.byte_offset..needed];
    let mut out = Vec::with_capacity(sparse.count);
    for i in 0..sparse.count {
        let idx = match sparse.indices.component_type {
            5121 => usize::from(bytes[i]),
            5123 => usize::from(u16::from_le_bytes([bytes[i * 2], bytes[i * 2 + 1]])),
            5125 => {
                let off = i * 4;
                u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                    as usize
            }
            _ => unreachable!(),
        };
        if idx >= max_count {
            return Err(Error::Invalid("sparse index exceeds accessor count"));
        }
        out.push(idx);
    }
    Ok(out)
}

fn read_accessor_vec3(
    accessors: &[GltfAccessor],
    buffer_views: &[GltfBufferView],
    bin: &[u8],
    acc_idx: usize,
) -> Result<Vec<[f32; 3]>> {
    let acc = accessors
        .get(acc_idx)
        .ok_or(Error::Invalid("accessor index out of bounds"))?;
    if acc.kind != "VEC3" || acc.component_type != 5126 {
        return Err(Error::Invalid("expected VEC3 f32 accessor"));
    }
    let stride = accessor_element_stride(acc, buffer_views, 12)?;
    let mut out = vec![[0.0_f32; 3]; acc.count];
    if let Some(bytes) = accessor_base_slice(acc, buffer_views, bin, 12, stride)? {
        for (i, dst) in out.iter_mut().enumerate() {
            let off = i * stride;
            *dst = [
                read_f32_clean(&bytes[off..off + 4]),
                read_f32_clean(&bytes[off + 4..off + 8]),
                read_f32_clean(&bytes[off + 8..off + 12]),
            ];
        }
    }
    if let Some(sparse) = &acc.sparse {
        let indices = read_sparse_indices(sparse, buffer_views, bin, acc.count)?;
        let val_view = slice_buffer_view(buffer_views, sparse.values.buffer_view, bin)?;
        let needed = sparse
            .values
            .byte_offset
            .checked_add(
                sparse
                    .count
                    .checked_mul(12)
                    .ok_or(Error::Invalid("sparse values overflow"))?,
            )
            .ok_or(Error::Invalid("sparse values offset overflow"))?;
        if needed > val_view.len() {
            return Err(Error::Invalid("sparse values exceed bufferView"));
        }
        let val_bytes = &val_view[sparse.values.byte_offset..needed];
        for (k, &dst_idx) in indices.iter().enumerate() {
            let off = k * 12;
            out[dst_idx] = [
                read_f32_clean(&val_bytes[off..off + 4]),
                read_f32_clean(&val_bytes[off + 4..off + 8]),
                read_f32_clean(&val_bytes[off + 8..off + 12]),
            ];
        }
    }
    Ok(out)
}

fn read_accessor_vec2(
    accessors: &[GltfAccessor],
    buffer_views: &[GltfBufferView],
    bin: &[u8],
    acc_idx: usize,
) -> Result<Vec<[f32; 2]>> {
    let acc = accessors
        .get(acc_idx)
        .ok_or(Error::Invalid("accessor index out of bounds"))?;
    if acc.kind != "VEC2" {
        return Err(Error::Invalid("expected VEC2 accessor"));
    }
    let elem_size = match acc.component_type {
        5126 => 8,
        5123 => 4,
        5121 => 2,
        _ => return Err(Error::Invalid("TEXCOORD_0 must be f32, u16, or u8")),
    };
    let stride = accessor_element_stride(acc, buffer_views, elem_size)?;
    let mut out = vec![[0.0_f32; 2]; acc.count];
    if let Some(bytes) = accessor_base_slice(acc, buffer_views, bin, elem_size, stride)? {
        for (i, dst) in out.iter_mut().enumerate() {
            let off = i * stride;
            *dst = match acc.component_type {
                5126 => [
                    read_f32_clean(&bytes[off..off + 4]),
                    read_f32_clean(&bytes[off + 4..off + 8]),
                ],
                5123 => [
                    f32::from(u16::from_le_bytes([bytes[off], bytes[off + 1]])) / 65535.0,
                    f32::from(u16::from_le_bytes([bytes[off + 2], bytes[off + 3]])) / 65535.0,
                ],
                5121 => [
                    f32::from(bytes[off]) / 255.0,
                    f32::from(bytes[off + 1]) / 255.0,
                ],
                _ => unreachable!(),
            };
        }
    }
    Ok(out)
}

fn read_accessor_joints(
    accessors: &[GltfAccessor],
    buffer_views: &[GltfBufferView],
    bin: &[u8],
    acc_idx: usize,
) -> Result<Vec<[u16; 4]>> {
    let acc = accessors
        .get(acc_idx)
        .ok_or(Error::Invalid("accessor index out of bounds"))?;
    if acc.kind != "VEC4" {
        return Err(Error::Invalid("expected VEC4 accessor for JOINTS_0"));
    }
    let elem_size = match acc.component_type {
        5121 => 4,
        5123 => 8,
        _ => return Err(Error::Invalid("JOINTS_0 must be u8 or u16")),
    };
    let stride = accessor_element_stride(acc, buffer_views, elem_size)?;
    let mut out = vec![[0_u16; 4]; acc.count];
    if let Some(bytes) = accessor_base_slice(acc, buffer_views, bin, elem_size, stride)? {
        for (i, dst) in out.iter_mut().enumerate() {
            let off = i * stride;
            *dst = match acc.component_type {
                5121 => [
                    u16::from(bytes[off]),
                    u16::from(bytes[off + 1]),
                    u16::from(bytes[off + 2]),
                    u16::from(bytes[off + 3]),
                ],
                5123 => [
                    u16::from_le_bytes([bytes[off], bytes[off + 1]]),
                    u16::from_le_bytes([bytes[off + 2], bytes[off + 3]]),
                    u16::from_le_bytes([bytes[off + 4], bytes[off + 5]]),
                    u16::from_le_bytes([bytes[off + 6], bytes[off + 7]]),
                ],
                _ => unreachable!(),
            };
        }
    }
    Ok(out)
}

fn read_accessor_weights(
    accessors: &[GltfAccessor],
    buffer_views: &[GltfBufferView],
    bin: &[u8],
    acc_idx: usize,
) -> Result<Vec<[f32; 4]>> {
    let acc = accessors
        .get(acc_idx)
        .ok_or(Error::Invalid("accessor index out of bounds"))?;
    if acc.kind != "VEC4" {
        return Err(Error::Invalid("expected VEC4 accessor for WEIGHTS_0"));
    }
    let elem_size = match acc.component_type {
        5126 => 16,
        5123 => 8,
        5121 => 4,
        _ => return Err(Error::Invalid("WEIGHTS_0 must be f32, u16, or u8")),
    };
    let stride = accessor_element_stride(acc, buffer_views, elem_size)?;
    let mut out = vec![[0.0_f32; 4]; acc.count];
    if let Some(bytes) = accessor_base_slice(acc, buffer_views, bin, elem_size, stride)? {
        for (i, dst) in out.iter_mut().enumerate() {
            let off = i * stride;
            *dst = match acc.component_type {
                5126 => [
                    read_f32_clean(&bytes[off..off + 4]),
                    read_f32_clean(&bytes[off + 4..off + 8]),
                    read_f32_clean(&bytes[off + 8..off + 12]),
                    read_f32_clean(&bytes[off + 12..off + 16]),
                ],
                5123 => [
                    f32::from(u16::from_le_bytes([bytes[off], bytes[off + 1]])) / 65535.0,
                    f32::from(u16::from_le_bytes([bytes[off + 2], bytes[off + 3]])) / 65535.0,
                    f32::from(u16::from_le_bytes([bytes[off + 4], bytes[off + 5]])) / 65535.0,
                    f32::from(u16::from_le_bytes([bytes[off + 6], bytes[off + 7]])) / 65535.0,
                ],
                5121 => [
                    f32::from(bytes[off]) / 255.0,
                    f32::from(bytes[off + 1]) / 255.0,
                    f32::from(bytes[off + 2]) / 255.0,
                    f32::from(bytes[off + 3]) / 255.0,
                ],
                _ => unreachable!(),
            };
        }
    }
    Ok(out)
}

fn read_accessor_indices(
    accessors: &[GltfAccessor],
    buffer_views: &[GltfBufferView],
    bin: &[u8],
    acc_idx: usize,
) -> Result<Vec<u32>> {
    let acc = accessors
        .get(acc_idx)
        .ok_or(Error::Invalid("accessor index out of bounds"))?;
    if acc.kind != "SCALAR" {
        return Err(Error::Invalid("expected SCALAR accessor for indices"));
    }
    let elem_size = match acc.component_type {
        5121 => 1,
        5123 => 2,
        5125 => 4,
        _ => return Err(Error::Invalid("indices must be u8, u16, or u32")),
    };
    let stride = accessor_element_stride(acc, buffer_views, elem_size)?;
    let mut out = vec![0_u32; acc.count];
    if let Some(bytes) = accessor_base_slice(acc, buffer_views, bin, elem_size, stride)? {
        for (i, dst) in out.iter_mut().enumerate() {
            let off = i * stride;
            *dst = match acc.component_type {
                5121 => u32::from(bytes[off]),
                5123 => u32::from(u16::from_le_bytes([bytes[off], bytes[off + 1]])),
                5125 => {
                    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                }
                _ => unreachable!(),
            };
        }
    }
    Ok(out)
}

fn read_accessor_mat4(
    accessors: &[GltfAccessor],
    buffer_views: &[GltfBufferView],
    bin: &[u8],
    acc_idx: usize,
) -> Result<Vec<Mat4>> {
    let acc = accessors
        .get(acc_idx)
        .ok_or(Error::Invalid("accessor index out of bounds"))?;
    if acc.kind != "MAT4" || acc.component_type != 5126 {
        return Err(Error::Invalid("expected MAT4 f32 accessor"));
    }
    let stride = accessor_element_stride(acc, buffer_views, 64)?;
    let mut out = vec![Mat4::IDENTITY; acc.count];
    if let Some(bytes) = accessor_base_slice(acc, buffer_views, bin, 64, stride)? {
        for (i, dst) in out.iter_mut().enumerate() {
            let off = i * stride;
            let mut arr = [0.0_f32; 16];
            for (k, val) in arr.iter_mut().enumerate() {
                *val = read_f32_clean(&bytes[off + k * 4..off + k * 4 + 4]);
            }
            *dst = Mat4::from_cols_array(&arr);
        }
    }
    Ok(out)
}

#[inline]
fn read_f32_clean(slice: &[u8]) -> f32 {
    let val = f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]);
    if val.is_finite() { val } else { 0.0 }
}

// ---------------- Raw glTF / VRM serde schemas ----------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GltfRoot {
    #[serde(default)]
    scene: Option<usize>,
    #[serde(default)]
    scenes: Vec<GltfScene>,
    #[serde(default)]
    nodes: Vec<GltfNode>,
    #[serde(default)]
    meshes: Vec<GltfMesh>,
    #[serde(default)]
    skins: Vec<GltfSkin>,
    #[serde(default)]
    materials: Vec<GltfMaterial>,
    #[serde(default)]
    textures: Vec<GltfTexture>,
    #[serde(default)]
    samplers: Vec<GltfSampler>,
    #[serde(default)]
    images: Vec<GltfImage>,
    #[serde(default)]
    accessors: Vec<GltfAccessor>,
    #[serde(default)]
    buffer_views: Vec<GltfBufferView>,
    #[serde(default)]
    buffers: Vec<GltfBuffer>,
    #[serde(default)]
    extensions: GltfRootExtensions,
}

#[derive(Default, Deserialize)]
struct GltfRootExtensions {
    #[serde(rename = "VRM")]
    vrm: Option<Vrm0Extension>,
    #[serde(rename = "VRMC_vrm")]
    vrmc_vrm: Option<Vrm1Extension>,
    #[serde(rename = "VRMC_springBone")]
    vrmc_spring_bone: Option<Vrm1SpringBone>,
}

#[derive(Deserialize)]
struct GltfScene {
    #[serde(default)]
    nodes: Vec<usize>,
}

#[derive(Deserialize)]
struct GltfNode {
    name: Option<String>,
    #[serde(default)]
    children: Vec<usize>,
    translation: Option<[f32; 3]>,
    rotation: Option<[f32; 4]>,
    scale: Option<[f32; 3]>,
    matrix: Option<[f32; 16]>,
    mesh: Option<usize>,
    skin: Option<usize>,
}

#[derive(Deserialize)]
struct GltfMesh {
    name: Option<String>,
    #[serde(default)]
    primitives: Vec<GltfPrimitive>,
}

#[derive(Deserialize)]
struct GltfPrimitive {
    #[serde(default)]
    attributes: HashMap<String, usize>,
    indices: Option<usize>,
    material: Option<usize>,
    mode: Option<u32>,
    #[serde(default)]
    targets: Vec<HashMap<String, usize>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GltfSkin {
    #[serde(default)]
    joints: Vec<usize>,
    inverse_bind_matrices: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GltfMaterial {
    name: Option<String>,
    pbr_metallic_roughness: Option<GltfPbr>,
    emissive_factor: Option<[f32; 3]>,
    emissive_texture: Option<GltfTextureInfo>,
    alpha_mode: Option<String>,
    alpha_cutoff: Option<f32>,
    double_sided: Option<bool>,
    #[serde(default)]
    extensions: GltfMaterialExtensions,
}

#[derive(Default, Deserialize)]
struct GltfMaterialExtensions {
    #[serde(rename = "KHR_materials_unlit")]
    khr_materials_unlit: Option<serde_json::Value>,
    #[serde(rename = "VRMC_materials_mtoon")]
    vrmc_materials_mtoon: Option<Vrm1Mtoon>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GltfPbr {
    base_color_factor: Option<[f32; 4]>,
    base_color_texture: Option<GltfTextureInfo>,
}

#[derive(Deserialize)]
struct GltfTextureInfo {
    index: usize,
    extensions: Option<GltfTextureExtensions>,
}

#[derive(Deserialize)]
struct GltfTextureExtensions {
    #[serde(rename = "KHR_texture_transform")]
    khr_texture_transform: Option<KhrTextureTransform>,
}

#[derive(Deserialize)]
struct KhrTextureTransform {
    offset: Option<[f32; 2]>,
    scale: Option<[f32; 2]>,
    rotation: Option<f32>,
}

#[derive(Deserialize)]
struct GltfTexture {
    source: Option<usize>,
    sampler: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GltfSampler {
    wrap_s: Option<u32>,
    wrap_t: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GltfImage {
    buffer_view: Option<usize>,
    mime_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GltfAccessor {
    buffer_view: Option<usize>,
    #[serde(default)]
    byte_offset: usize,
    component_type: u32,
    count: usize,
    #[serde(rename = "type")]
    kind: String,
    sparse: Option<GltfSparse>,
}

#[derive(Deserialize)]
struct GltfSparse {
    count: usize,
    indices: GltfSparseIndices,
    values: GltfSparseValues,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GltfSparseIndices {
    buffer_view: usize,
    #[serde(default)]
    byte_offset: usize,
    component_type: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GltfSparseValues {
    buffer_view: usize,
    #[serde(default)]
    byte_offset: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GltfBufferView {
    #[serde(default)]
    buffer: usize,
    #[serde(default)]
    byte_offset: usize,
    byte_length: usize,
    byte_stride: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GltfBuffer {
    byte_length: usize,
    uri: Option<String>,
}

// --- VRM 0.x ---

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm0Extension {
    #[serde(default)]
    humanoid: Vrm0Humanoid,
    #[serde(default)]
    blend_shape_master: Vrm0BlendShapeMaster,
    #[serde(default)]
    material_properties: Vec<Vrm0MaterialProperty>,
    secondary_animation: Option<Vrm0SecondaryAnimation>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm0Humanoid {
    #[serde(default)]
    human_bones: Vec<Vrm0HumanBone>,
}

#[derive(Deserialize)]
struct Vrm0HumanBone {
    bone: String,
    node: usize,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm0BlendShapeMaster {
    #[serde(default)]
    blend_shape_groups: Vec<Vrm0BlendShapeGroup>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm0BlendShapeGroup {
    name: Option<String>,
    preset_name: Option<String>,
    #[serde(default)]
    binds: Vec<Vrm0BlendShapeBind>,
    is_binary: Option<bool>,
}

#[derive(Deserialize)]
struct Vrm0BlendShapeBind {
    mesh: usize,
    index: usize,
    weight: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm0MaterialProperty {
    shader: Option<String>,
    render_queue: Option<i32>,
    #[serde(default)]
    float_properties: HashMap<String, f32>,
    #[serde(default)]
    vector_properties: HashMap<String, Vec<f32>>,
    #[serde(default)]
    texture_properties: HashMap<String, usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm0SecondaryAnimation {
    #[serde(default)]
    bone_groups: Vec<Vrm0BoneGroup>,
    #[serde(default)]
    collider_groups: Vec<Vrm0ColliderGroup>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm0BoneGroup {
    #[serde(default)]
    bones: Vec<usize>,
    center: Option<isize>,
    #[serde(default)]
    collider_groups: Vec<usize>,
    drag_force: Option<f32>,
    gravity_dir: Option<Vrm0Vec3>,
    gravity_power: Option<f32>,
    hit_radius: Option<f32>,
    stiffiness: Option<f32>,
    stiffness: Option<f32>,
}

#[derive(Deserialize)]
struct Vrm0Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

#[derive(Deserialize)]
struct Vrm0ColliderGroup {
    node: usize,
    #[serde(default)]
    colliders: Vec<Vrm0Collider>,
}

#[derive(Deserialize)]
struct Vrm0Collider {
    offset: Vrm0Vec3,
    radius: f32,
}

// --- VRM 1.0 ---

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm1Extension {
    humanoid: Vrm1Humanoid,
    #[serde(default)]
    expressions: Vrm1Expressions,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm1Humanoid {
    human_bones: HashMap<String, Vrm1HumanBone>,
}

#[derive(Deserialize)]
struct Vrm1HumanBone {
    node: usize,
}

#[derive(Default, Deserialize)]
struct Vrm1Expressions {
    #[serde(default)]
    preset: HashMap<String, Vrm1Expression>,
    #[serde(default)]
    custom: HashMap<String, Vrm1Expression>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm1Expression {
    #[serde(default)]
    morph_target_binds: Vec<Vrm1MorphBind>,
    is_binary: Option<bool>,
    override_blink: Option<String>,
    override_look_at: Option<String>,
    override_mouth: Option<String>,
}

#[derive(Deserialize)]
struct Vrm1MorphBind {
    node: usize,
    index: usize,
    weight: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm1Mtoon {
    shade_color_factor: Option<[f32; 3]>,
    shade_multiply_texture: Option<GltfTextureInfo>,
    shading_shift_factor: Option<f32>,
    shading_toony_factor: Option<f32>,
    parametric_rim_color_factor: Option<[f32; 3]>,
    parametric_rim_fresnel_power_factor: Option<f32>,
    parametric_rim_lift_factor: Option<f32>,
    rim_lighting_mix_factor: Option<f32>,
    matcap_factor: Option<[f32; 3]>,
    matcap_texture: Option<GltfTextureInfo>,
    transparent_with_z_write: Option<bool>,
    render_queue_offset_number: Option<i32>,
    outline_width_mode: Option<String>,
    outline_width_factor: Option<f32>,
    outline_width_multiply_texture: Option<GltfTextureInfo>,
    outline_color_factor: Option<[f32; 3]>,
    outline_lighting_mix_factor: Option<f32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm1SpringBone {
    #[serde(default)]
    colliders: Vec<Vrm1Collider>,
    #[serde(default)]
    collider_groups: Vec<Vrm1ColliderGroup>,
    #[serde(default)]
    springs: Vec<Vrm1Spring>,
}

#[derive(Deserialize)]
struct Vrm1Collider {
    node: usize,
    shape: Vrm1ColliderShape,
}

#[derive(Deserialize)]
struct Vrm1ColliderShape {
    sphere: Option<Vrm1Sphere>,
    capsule: Option<Vrm1Capsule>,
}

#[derive(Deserialize)]
struct Vrm1Sphere {
    offset: Option<[f32; 3]>,
    radius: Option<f32>,
}

#[derive(Deserialize)]
struct Vrm1Capsule {
    offset: Option<[f32; 3]>,
    tail: Option<[f32; 3]>,
    radius: Option<f32>,
}

#[derive(Deserialize)]
struct Vrm1ColliderGroup {
    #[serde(default)]
    colliders: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm1Spring {
    #[serde(default)]
    joints: Vec<Vrm1SpringJoint>,
    #[serde(default)]
    collider_groups: Vec<usize>,
    center: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Vrm1SpringJoint {
    node: usize,
    hit_radius: Option<f32>,
    stiffness: Option<f32>,
    gravity_power: Option<f32>,
    gravity_dir: Option<[f32; 3]>,
    drag_force: Option<f32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn pack_glb(json_str: &str, bin: &[u8]) -> Vec<u8> {
        let mut json_bytes = json_str.as_bytes().to_vec();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let mut bin_bytes = bin.to_vec();
        while !bin_bytes.len().is_multiple_of(4) {
            bin_bytes.push(0);
        }
        let total_len = 12
            + 8
            + json_bytes.len()
            + if bin_bytes.is_empty() {
                0
            } else {
                8 + bin_bytes.len()
            };
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total_len as u32).to_le_bytes());
        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&CHUNK_JSON.to_le_bytes());
        out.extend_from_slice(&json_bytes);
        if !bin_bytes.is_empty() {
            out.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(&CHUNK_BIN.to_le_bytes());
            out.extend_from_slice(&bin_bytes);
        }
        out
    }

    #[test]
    fn rejects_malformed_glb_and_cyclic_nodes() {
        assert!(VrmModel::from_glb_bytes(b"bad").is_err());
        assert!(VrmModel::from_glb_bytes(b"glTF\x01\0\0\0\x0c\0\0\0").is_err());

        let cyclic_json = r#"{
            "asset": {"version": "2.0"},
            "scenes": [{"nodes": [0]}],
            "nodes": [{"children": [1]}, {"children": [0]}],
            "extensions": {"VRMC_vrm": {"specVersion": "1.0", "humanoid": {"humanBones": {}}}}
        }"#;
        let glb = pack_glb(cyclic_json, &[]);
        assert!(VrmModel::from_glb_bytes(&glb).is_err());
    }

    #[test]
    fn parses_sparse_morph_target_and_vrm1_expressions() {
        let mut bin = Vec::new();
        // 3 positions (36 bytes)
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        // sparse index: vertex 2 (u16 = 2, padded to 4 bytes)
        let sparse_idx_off = bin.len();
        bin.extend_from_slice(&2u16.to_le_bytes());
        bin.extend_from_slice(&0u16.to_le_bytes());
        // sparse value: [0.0, 0.5, 0.0] (12 bytes)
        let sparse_val_off = bin.len();
        for f in [0.0f32, 0.5, 0.0] {
            bin.extend_from_slice(&f.to_le_bytes());
        }

        let json = format!(
            r#"{{
                "asset": {{"version": "2.0"}},
                "buffers": [{{"byteLength": {}}}],
                "bufferViews": [
                    {{"buffer": 0, "byteOffset": 0, "byteLength": 36}},
                    {{"buffer": 0, "byteOffset": {sparse_idx_off}, "byteLength": 2}},
                    {{"buffer": 0, "byteOffset": {sparse_val_off}, "byteLength": 12}}
                ],
                "accessors": [
                    {{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}},
                    {{"componentType": 5126, "count": 3, "type": "VEC3", "sparse": {{
                        "count": 1,
                        "indices": {{"bufferView": 1, "componentType": 5123}},
                        "values": {{"bufferView": 2}}
                    }}}}
                ],
                "meshes": [{{"primitives": [{{"attributes": {{"POSITION": 0}}, "targets": [{{"POSITION": 1}}]}}]}}],
                "nodes": [{{"mesh": 0}}],
                "scenes": [{{"nodes": [0]}}],
                "extensions": {{"VRMC_vrm": {{
                    "specVersion": "1.0",
                    "humanoid": {{"humanBones": {{"hips": {{"node": 0}}, "head": {{"node": 0}}}}}},
                    "expressions": {{"preset": {{"aa": {{"morphTargetBinds": [{{"node": 0, "index": 0, "weight": 0.8}}]}}}}}}
                }}}}
            }}"#,
            bin.len()
        );
        let glb = pack_glb(&json, &bin);
        let model = VrmModel::from_glb_bytes(&glb).unwrap();
        assert_eq!(model.version, VrmVersion::Vrm1);
        assert_eq!(
            model.meshes[0].primitives[0].morph_targets[0].deltas.len(),
            1
        );
        let d = model.meshes[0].primitives[0].morph_targets[0].deltas[0];
        assert_eq!(d.vertex, 2);
        assert_eq!(d.position, [0.0, 0.5, 0.0]);
        assert_eq!(model.expressions[0].preset, Some(ExpressionPreset::Aa));
    }

    fn minimal_1x1_png() -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, 1, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[200, 100, 50, 255]).unwrap();
        drop(writer);
        out
    }

    #[test]
    fn referenced_image_indices_release_cpu_images_and_normalized_uvs() {
        let png_bytes = minimal_1x1_png();
        let mut bin = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        // UVs as normalized u8 (componentType 5121) and normalized u16 (componentType 5123).
        let uv_u8_off = bin.len();
        bin.extend_from_slice(&[0u8, 255, 128, 0, 255, 255, 0, 0]); // padded to 8
        let uv_u16_off = bin.len();
        for u in [0u16, 65535, 32768, 0, 65535, 65535] {
            bin.extend_from_slice(&u.to_le_bytes());
        }
        let img0_off = bin.len();
        bin.extend_from_slice(&png_bytes);
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let img1_off = bin.len();
        bin.extend_from_slice(&png_bytes);

        let json = format!(
            r#"{{
                "asset": {{"version": "2.0"}},
                "buffers": [{{"byteLength": {}}}],
                "bufferViews": [
                    {{"buffer": 0, "byteOffset": 0, "byteLength": 36}},
                    {{"buffer": 0, "byteOffset": {uv_u8_off}, "byteLength": 6}},
                    {{"buffer": 0, "byteOffset": {uv_u16_off}, "byteLength": 12}},
                    {{"buffer": 0, "byteOffset": {img0_off}, "byteLength": {}}},
                    {{"buffer": 0, "byteOffset": {img1_off}, "byteLength": {}}}
                ],
                "accessors": [
                    {{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}},
                    {{"bufferView": 1, "componentType": 5121, "count": 3, "type": "VEC2"}},
                    {{"bufferView": 2, "componentType": 5123, "count": 3, "type": "VEC2"}}
                ],
                "images": [
                    {{"bufferView": 3, "mimeType": "image/png"}},
                    {{"bufferView": 4, "mimeType": "image/png"}}
                ],
                "textures": [{{"source": 0}}, {{"source": 1}}],
                "materials": [{{"pbrMetallicRoughness": {{"baseColorTexture": {{"index": 0}}}}}}],
                "meshes": [{{"primitives": [
                    {{"attributes": {{"POSITION": 0, "TEXCOORD_0": 1}}, "material": 0}},
                    {{"attributes": {{"POSITION": 0, "TEXCOORD_0": 2}}, "material": 0}}
                ]}}],
                "nodes": [{{"mesh": 0}}],
                "scenes": [{{"nodes": [0]}}],
                "extensions": {{"VRMC_vrm": {{
                    "specVersion": "1.0",
                    "humanoid": {{"humanBones": {{"hips": {{"node": 0}}, "head": {{"node": 0}}}}}}
                }}}}
            }}"#,
            bin.len(),
            png_bytes.len(),
            png_bytes.len()
        );
        let glb = pack_glb(&json, &bin);
        let mut model = VrmModel::from_glb_bytes(&glb).unwrap();
        assert_eq!(model.referenced_image_indices(), vec![true, false]);

        let uv8 = &model.meshes[0].primitives[0].uvs;
        assert!((uv8[0][0] - 0.0).abs() < 1e-5 && (uv8[0][1] - 1.0).abs() < 1e-5);
        assert!((uv8[1][0] - 128.0 / 255.0).abs() < 1e-4 && (uv8[1][1] - 0.0).abs() < 1e-5);

        let uv16 = &model.meshes[0].primitives[1].uvs;
        assert!((uv16[0][0] - 0.0).abs() < 1e-5 && (uv16[0][1] - 1.0).abs() < 1e-5);
        assert!((uv16[1][0] - 32768.0 / 65535.0).abs() < 1e-4);

        model.release_cpu_images();
        assert!(model.images.iter().all(|img| img.rgba.is_empty()));
        assert_eq!(model.images[0].width, 1);

        let rig = crate::rig::RigState::new(&model);
        let mut frame = sylphira::Frame {
            width: 32,
            height: 32,
            pixels: vec![0; 32 * 32 * 4],
        };
        crate::raster::render_to_frame(&model, &rig, crate::rig::VrmFraming::Full, &mut frame);
    }
}
