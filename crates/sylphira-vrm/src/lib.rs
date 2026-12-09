//! Pure-Rust VRM 0.x and VRM 1.0 loader, rig/SpringBone solver, animation player,
//! CPU rasterizer, and `wgpu` MToon GPU renderer.

#[cfg(feature = "gpu")]
pub mod gpu;
pub mod loader;
pub mod math;
pub mod player;
pub mod raster;
pub mod rig;

pub use loader::{
    AlphaMode, ColliderShape, Error, ExpressionPreset, HumanoidBone, MorphDelta, MorphTarget,
    MorphTargetBind, OutlineColorMode, OutlineWidthMode, OverrideType, Result, SpringBoneSystem,
    SpringChain, SpringCollider, SpringColliderGroup, SpringJoint, TextureRef, VrmExpression,
    VrmImage, VrmLoadLimits, VrmMaterial, VrmMesh, VrmModel, VrmNode, VrmPrimitive, VrmSkin,
    VrmTexture, VrmVersion, WrapMode,
};
pub use math::{Mat4, Quat, Vec2, Vec3, Vec4};
pub use player::{VrmAvatar, VrmPlayer};
pub use rig::{CameraMatrices, DeformedPrimitive, RigState, SpringBoneSolver, VrmFraming};
