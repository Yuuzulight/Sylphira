//! VRM animation player: expression crossfading, viseme lip-sync, natural blinking,
//! breathing, idle sway/gaze, SpringBone stepping, and `sylphira::Avatar` integration.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::time::Duration;

use sylphira::{Avatar, AvatarState, Capabilities, Frame, LipSync};

use crate::loader::{ExpressionPreset, HumanoidBone, OverrideType, VrmModel};
use crate::math::Quat;
use crate::raster;
use crate::rig::{RigState, VrmFraming};

const STEP_INTERVAL: Duration = Duration::from_millis(33);

#[derive(Clone, Debug)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) * (1.0 / ((1u64 << 24) as f32))
    }

    fn range(&mut self, min: f32, max: f32) -> f32 {
        min + (max - min) * self.next_f32()
    }
}

#[inline]
fn damp(current: f32, target: f32, tau: f32, dt: f32) -> f32 {
    if dt <= 0.0 || !dt.is_finite() {
        return current;
    }
    if tau <= 0.0 || dt >= 12.0 * tau {
        return target;
    }
    let alpha = 1.0 - (-dt / tau).exp();
    current + (target - current) * alpha
}

/// High-level procedural VRM character controller.
pub struct VrmPlayer {
    state: AvatarState,
    lip_sync: LipSync,
    smoothed_open: f32,
    smoothed_form: f32,
    manual_expression: Option<String>,
    preset_indices: HashMap<ExpressionPreset, Vec<usize>>,
    name_indices: HashMap<String, usize>,
    expression_weights: Vec<f32>,
    target_weights: Vec<f32>,
    mesh_morph_weights: Vec<Vec<f32>>,
    bone_deltas: Vec<(HumanoidBone, Quat)>,
    time: f32,
    blink_timer: f32,
    blink_phase: f32,
    blinking: bool,
    rng: Rng,
    look_target: [f32; 2],
    smoothed_look: [f32; 2],
    pub breath_enabled: bool,
    pub blink_enabled: bool,
}

impl VrmPlayer {
    pub fn from_model(model: &VrmModel) -> Self {
        let mut preset_indices: HashMap<ExpressionPreset, Vec<usize>> = HashMap::new();
        let mut name_indices: HashMap<String, usize> = HashMap::new();
        for (idx, exp) in model.expressions.iter().enumerate() {
            if let Some(preset) = exp.preset {
                preset_indices.entry(preset).or_default().push(idx);
            }
            name_indices
                .entry(exp.name.to_ascii_lowercase())
                .or_insert(idx);
        }
        let mesh_morph_weights: Vec<Vec<f32>> = model
            .meshes
            .iter()
            .map(|m| {
                let count = m
                    .primitives
                    .iter()
                    .map(|p| p.morph_targets.len())
                    .max()
                    .unwrap_or(0);
                vec![0.0; count]
            })
            .collect();

        let mut rng = Rng::new(0x517C_C1B7_2722_0A95);
        let blink_timer = rng.range(2.2, 4.8);

        Self {
            state: AvatarState::Idle,
            lip_sync: LipSync::default(),
            smoothed_open: 0.0,
            smoothed_form: 0.0,
            manual_expression: None,
            preset_indices,
            name_indices,
            expression_weights: vec![0.0; model.expressions.len()],
            target_weights: vec![0.0; model.expressions.len()],
            mesh_morph_weights,
            bone_deltas: Vec::with_capacity(16),
            time: 0.0,
            blink_timer,
            blink_phase: 0.0,
            blinking: false,
            rng,
            look_target: [0.0, 0.0],
            smoothed_look: [0.0, 0.0],
            breath_enabled: true,
            blink_enabled: true,
        }
    }

    pub fn state(&self) -> AvatarState {
        self.state
    }

    pub fn set_state(&mut self, state: AvatarState) {
        self.state = state;
    }

    pub fn set_lip_sync(&mut self, lip: LipSync) {
        self.lip_sync = LipSync::new(lip.open, lip.form);
    }

    pub fn set_look_at(&mut self, nx: f32, ny: f32) {
        let cx = if nx.is_finite() {
            nx.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let cy = if ny.is_finite() {
            ny.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        self.look_target = [cx, cy];
    }

    pub fn clear_look_at(&mut self) {
        self.look_target = [0.0, 0.0];
    }

    pub fn expression_names<'a>(&self, model: &'a VrmModel) -> Vec<&'a str> {
        model.expressions.iter().map(|e| e.name.as_str()).collect()
    }

    pub fn set_expression(&mut self, name: &str) -> bool {
        let key = name.to_ascii_lowercase();
        if self.name_indices.contains_key(&key) {
            self.manual_expression = Some(key);
            true
        } else {
            false
        }
    }

    pub fn clear_expression(&mut self) {
        self.manual_expression = None;
    }

    pub fn reset(&mut self) {
        self.state = AvatarState::Idle;
        self.lip_sync = LipSync::default();
        self.smoothed_open = 0.0;
        self.smoothed_form = 0.0;
        self.manual_expression = None;
        self.expression_weights.fill(0.0);
        self.look_target = [0.0, 0.0];
        self.smoothed_look = [0.0, 0.0];
        self.time = 0.0;
        self.blinking = false;
        self.blink_phase = 0.0;
        self.blink_timer = self.rng.range(2.2, 4.8);
    }

    /// Advances procedural timers, crossfades expressions, blends lip-sync visemes,
    /// updates rig pose + SpringBones + morph/skinning buffers.
    pub fn step(&mut self, model: &VrmModel, rig: &mut RigState, dt: f32) {
        let dt = if dt.is_finite() && dt > 0.0 {
            dt.min(0.25)
        } else {
            0.0
        };
        self.time += dt;

        // 1. Target expression weights from manual override or AvatarState.
        self.target_weights.resize(model.expressions.len(), 0.0);
        self.target_weights.fill(0.0);
        for (idx, exp) in model.expressions.iter().enumerate() {
            let weight = if let Some(name_key) = &self.manual_expression {
                if self.name_indices.get(name_key).copied() == Some(idx) {
                    1.0
                } else {
                    0.0
                }
            } else if let Some(preset) = exp.preset {
                match (self.state, preset) {
                    (
                        AvatarState::Idle
                        | AvatarState::Talking
                        | AvatarState::Listening
                        | AvatarState::Waiting
                        | AvatarState::Working,
                        ExpressionPreset::Neutral,
                    ) => 1.0,
                    (AvatarState::Thinking, ExpressionPreset::Neutral) => 0.85,
                    (AvatarState::Excited, ExpressionPreset::Happy) => 1.0,
                    (AvatarState::Sad, ExpressionPreset::Sad) => 1.0,
                    (AvatarState::Angry, ExpressionPreset::Angry) => 1.0,
                    (AvatarState::Disgusted, ExpressionPreset::Angry) => 0.6,
                    (AvatarState::Disgusted, ExpressionPreset::Sad) => 0.35,
                    (AvatarState::Done, ExpressionPreset::Relaxed) => 0.85,
                    (AvatarState::Done, ExpressionPreset::Happy) => 0.25,
                    (AvatarState::Dreaming, ExpressionPreset::Relaxed) => 0.9,
                    _ => 0.0,
                }
            } else {
                0.0
            };
            self.target_weights[idx] = weight;
        }

        // Smooth expression crossfading.
        let exp_tau = 0.08;
        for (cur, &tgt) in self
            .expression_weights
            .iter_mut()
            .zip(self.target_weights.iter())
        {
            *cur = damp(*cur, tgt, exp_tau, dt);
        }

        // Check override rules from active expressions.
        let mut block_blink = false;
        let mut blend_blink_scale = 1.0_f32;
        let mut block_mouth = false;
        let mut blend_mouth_scale = 1.0_f32;
        let mut block_look = false;
        let mut blend_look_scale = 1.0_f32;

        let happy_weight = self
            .preset_indices
            .get(&ExpressionPreset::Happy)
            .map_or(0.0, |v| {
                v.iter()
                    .map(|&i| self.expression_weights[i])
                    .fold(0.0, f32::max)
            });
        if happy_weight > 0.35 {
            // Happy preset typically closes/curves eyes cleanly; yield blinking to avoid artifacts.
            block_blink = true;
        }

        for (exp, &w) in model.expressions.iter().zip(self.expression_weights.iter()) {
            let eff = if exp.is_binary {
                if w > 0.5 { 1.0 } else { 0.0 }
            } else {
                w
            };
            if eff <= 0.1 {
                continue;
            }
            match exp.override_blink {
                OverrideType::Block => block_blink = true,
                OverrideType::Blend => blend_blink_scale *= (1.0 - eff).clamp(0.0, 1.0),
                OverrideType::None => {}
            }
            match exp.override_mouth {
                OverrideType::Block => block_mouth = true,
                OverrideType::Blend => blend_mouth_scale *= (1.0 - eff).clamp(0.0, 1.0),
                OverrideType::None => {}
            }
            match exp.override_look_at {
                OverrideType::Block => block_look = true,
                OverrideType::Blend => blend_look_scale *= (1.0 - eff).clamp(0.0, 1.0),
                OverrideType::None => {}
            }
        }

        // 2. Natural blinking.
        let blink_val = if self.blink_enabled && !block_blink {
            if !self.blinking {
                self.blink_timer -= dt;
                if self.blink_timer <= 0.0 {
                    self.blinking = true;
                    self.blink_phase = 0.0;
                }
                0.0
            } else {
                self.blink_phase += dt;
                let dur = 0.16_f32;
                if self.blink_phase >= dur {
                    self.blinking = false;
                    self.blink_timer = self.rng.range(2.4, 5.4);
                    0.0
                } else {
                    let u = self.blink_phase / dur;
                    if u < 0.38 {
                        u / 0.38
                    } else if u < 0.52 {
                        1.0
                    } else {
                        ((1.0 - u) / 0.48).clamp(0.0, 1.0)
                    }
                }
            }
        } else {
            0.0
        } * blend_blink_scale;

        let dream_eyelid =
            if self.state == AvatarState::Dreaming && self.manual_expression.is_none() {
                0.38
            } else {
                0.0
            };
        let total_blink = blink_val.max(dream_eyelid);

        // 3. Lip-sync viseme blending.
        self.smoothed_open = damp(self.smoothed_open, self.lip_sync.open, 0.032, dt);
        self.smoothed_form = damp(self.smoothed_form, self.lip_sync.form, 0.045, dt);
        let mouth_open = if block_mouth {
            0.0
        } else {
            self.smoothed_open * blend_mouth_scale
        };
        let form = self.smoothed_form;

        let (aa_w, ih_w, ou_w, ee_w, oh_w) = if mouth_open > 0.01 {
            if form > 0.2 {
                let t = ((form - 0.2) / 0.8).clamp(0.0, 1.0);
                (
                    mouth_open * (1.0 - t * 0.65),
                    mouth_open * (0.2 * t),
                    0.0,
                    mouth_open * (0.65 * t),
                    0.0,
                )
            } else if form < -0.2 {
                let t = ((-form - 0.2) / 0.8).clamp(0.0, 1.0);
                (
                    mouth_open * (1.0 - t * 0.7),
                    0.0,
                    mouth_open * (0.55 * t),
                    0.0,
                    mouth_open * (0.45 * t),
                )
            } else {
                (
                    mouth_open * 0.85,
                    mouth_open * 0.1,
                    0.0,
                    0.0,
                    mouth_open * 0.15,
                )
            }
        } else {
            (0.0, 0.0, 0.0, 0.0, 0.0)
        };

        // Accumulate morph target weights across all expressions.
        for weights in &mut self.mesh_morph_weights {
            weights.fill(0.0);
        }

        let mut apply_exp = |idx: usize, strength: f32| {
            if strength <= 1e-4 {
                return;
            }
            for bind in &model.expressions[idx].binds {
                if let Some(dst) = self
                    .mesh_morph_weights
                    .get_mut(bind.mesh)
                    .and_then(|w| w.get_mut(bind.target_index))
                {
                    *dst = (*dst + bind.weight * strength).clamp(0.0, 1.0);
                }
            }
        };

        for (idx, &w) in self.expression_weights.iter().enumerate() {
            let eff = if model.expressions[idx].is_binary {
                if w > 0.5 { 1.0 } else { 0.0 }
            } else {
                w
            };
            apply_exp(idx, eff);
        }

        if total_blink > 1e-4 {
            if let Some(blink_list) = self.preset_indices.get(&ExpressionPreset::Blink) {
                for &idx in blink_list {
                    apply_exp(idx, total_blink);
                }
            } else {
                for preset in [ExpressionPreset::BlinkLeft, ExpressionPreset::BlinkRight] {
                    if let Some(list) = self.preset_indices.get(&preset) {
                        for &idx in list {
                            apply_exp(idx, total_blink);
                        }
                    }
                }
            }
        }

        for (preset, w) in [
            (ExpressionPreset::Aa, aa_w),
            (ExpressionPreset::Ih, ih_w),
            (ExpressionPreset::Ou, ou_w),
            (ExpressionPreset::Ee, ee_w),
            (ExpressionPreset::Oh, oh_w),
        ] {
            if w > 1e-4
                && let Some(list) = self.preset_indices.get(&preset)
            {
                for &idx in list {
                    apply_exp(idx, w);
                }
            }
        }

        // 4. Procedural breathing, head sway, and gaze.
        self.bone_deltas.clear();
        let breath = if self.breath_enabled {
            (self.time * TAU * 0.24).sin()
        } else {
            0.0
        };
        let idle_yaw = (self.time * 0.65).sin() * 0.025 + (self.time * 0.27).cos() * 0.015;
        let idle_pitch = (self.time * 0.48).cos() * 0.015 + breath * 0.012;
        let idle_roll = (self.time * 0.37).sin() * 0.018;

        let (state_yaw, state_pitch, state_roll, body_pitch) = match self.state {
            AvatarState::Thinking => (0.10, -0.05, 0.09, 0.0),
            AvatarState::Listening => (0.04, -0.02, 0.05, 0.01),
            AvatarState::Working => (0.0, 0.06, 0.0, 0.03),
            AvatarState::Sad => (0.0, 0.08, -0.03, 0.03),
            AvatarState::Excited => (
                (self.time * 2.1).sin() * 0.04,
                -0.02,
                (self.time * 1.8).cos() * 0.03,
                -0.01,
            ),
            AvatarState::Dreaming => (
                (self.time * 0.35).sin() * 0.05,
                0.03,
                (self.time * 0.28).cos() * 0.06,
                0.0,
            ),
            AvatarState::Angry => (0.0, 0.03, 0.0, 0.02),
            _ => (0.0, 0.0, 0.0, 0.0),
        };

        self.smoothed_look[0] = damp(self.smoothed_look[0], self.look_target[0], 0.09, dt);
        self.smoothed_look[1] = damp(self.smoothed_look[1], self.look_target[1], 0.09, dt);
        let (look_x, look_y) = if block_look {
            (0.0, 0.0)
        } else {
            (
                self.smoothed_look[0] * blend_look_scale,
                self.smoothed_look[1] * blend_look_scale,
            )
        };

        let head_yaw = idle_yaw + state_yaw + look_x * 0.18;
        let head_pitch = idle_pitch + state_pitch - look_y * 0.12;
        let head_roll = idle_roll + state_roll;

        self.bone_deltas.push((
            HumanoidBone::Spine,
            Quat::from_euler_xyz(body_pitch + breath * 0.008, idle_yaw * 0.25, 0.0),
        ));
        self.bone_deltas.push((
            HumanoidBone::Chest,
            Quat::from_euler_xyz(breath * 0.014, 0.0, 0.0),
        ));
        if self.breath_enabled {
            self.bone_deltas.push((
                HumanoidBone::LeftShoulder,
                Quat::from_euler_xyz(0.0, 0.0, breath * 0.015),
            ));
            self.bone_deltas.push((
                HumanoidBone::RightShoulder,
                Quat::from_euler_xyz(0.0, 0.0, -breath * 0.015),
            ));
        }
        self.bone_deltas.push((
            HumanoidBone::Neck,
            Quat::from_euler_xyz(head_pitch * 0.4, head_yaw * 0.4, head_roll * 0.4),
        ));
        self.bone_deltas.push((
            HumanoidBone::Head,
            Quat::from_euler_xyz(head_pitch * 0.6, head_yaw * 0.6, head_roll * 0.6),
        ));

        let eye_yaw = look_x * 0.11 + (self.time * 0.42).sin() * 0.015;
        let eye_pitch = -look_y * 0.08;
        let eye_q = Quat::from_euler_xyz(eye_pitch, eye_yaw, 0.0);
        self.bone_deltas.push((HumanoidBone::LeftEye, eye_q));
        self.bone_deltas.push((HumanoidBone::RightEye, eye_q));

        rig.update(model, dt, &self.bone_deltas, &self.mesh_morph_weights);
    }
}

/// CPU software `sylphira::Avatar` implementation backed by `VrmModel`, `VrmPlayer`, and `raster`.
pub struct VrmAvatar {
    model: VrmModel,
    rig: RigState,
    player: VrmPlayer,
    framing: VrmFraming,
    frame: Frame,
}

impl VrmAvatar {
    pub fn open(model: VrmModel, width: u32, height: u32, framing: VrmFraming) -> Self {
        let rig = RigState::new(&model);
        let player = VrmPlayer::from_model(&model);
        let mut avatar = Self {
            model,
            rig,
            player,
            framing,
            frame: Frame {
                width,
                height,
                pixels: vec![0; (width as usize) * (height as usize) * 4],
            },
        };
        avatar.player.step(&avatar.model, &mut avatar.rig, 0.0);
        raster::render_to_frame(
            &avatar.model,
            &avatar.rig,
            avatar.framing,
            &mut avatar.frame,
        );
        avatar
    }

    pub fn model(&self) -> &VrmModel {
        &self.model
    }

    pub fn rig(&self) -> &RigState {
        &self.rig
    }

    pub fn player_mut(&mut self) -> &mut VrmPlayer {
        &mut self.player
    }
}

impl Avatar for VrmAvatar {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            states: true,
            lip_sync: true,
        }
    }

    fn set_state(&mut self, state: AvatarState) -> bool {
        if self.player.state() == state {
            return false;
        }
        self.player.set_state(state);
        self.player.step(&self.model, &mut self.rig, 0.0);
        raster::render_to_frame(&self.model, &self.rig, self.framing, &mut self.frame);
        true
    }

    fn set_lip_sync(&mut self, lip: LipSync) -> bool {
        let clean = LipSync::new(lip.open, lip.form);
        if self.player.lip_sync == clean {
            return false;
        }
        self.player.set_lip_sync(clean);
        self.player.step(&self.model, &mut self.rig, 0.0);
        raster::render_to_frame(&self.model, &self.rig, self.framing, &mut self.frame);
        true
    }

    fn frame(&self) -> &Frame {
        &self.frame
    }

    fn next_frame_due(&self) -> Option<Duration> {
        Some(STEP_INTERVAL)
    }

    fn advance(&mut self, elapsed: Duration) -> bool {
        self.player
            .step(&self.model, &mut self.rig, elapsed.as_secs_f32());
        raster::render_to_frame(&self.model, &self.rig, self.framing, &mut self.frame);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::{
        MorphDelta, MorphTarget, VrmExpression, VrmMesh, VrmNode, VrmPrimitive, VrmVersion,
    };
    use crate::math::Vec3;
    use std::collections::BTreeMap;

    #[test]
    fn binary_expression_snaps_weight_and_blend_look_at_scales_gaze() {
        let model = VrmModel {
            version: VrmVersion::Vrm1,
            nodes: vec![
                VrmNode {
                    name: "hips".into(),
                    parent: None,
                    children: vec![1, 2],
                    rest_translation: Vec3::new(0.0, 0.9, 0.0),
                    rest_rotation: Quat::IDENTITY,
                    rest_scale: Vec3::ONE,
                    mesh: None,
                    skin: None,
                },
                VrmNode {
                    name: "head".into(),
                    parent: Some(0),
                    children: vec![],
                    rest_translation: Vec3::new(0.0, 0.5, 0.0),
                    rest_rotation: Quat::IDENTITY,
                    rest_scale: Vec3::ONE,
                    mesh: Some(0),
                    skin: None,
                },
                VrmNode {
                    name: "leftEye".into(),
                    parent: Some(0),
                    children: vec![],
                    rest_translation: Vec3::new(0.05, 0.55, 0.05),
                    rest_rotation: Quat::IDENTITY,
                    rest_scale: Vec3::ONE,
                    mesh: None,
                    skin: None,
                },
            ],
            scene_roots: vec![0],
            meshes: vec![VrmMesh {
                name: "face".into(),
                primitives: vec![VrmPrimitive {
                    material: None,
                    positions: vec![[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]],
                    normals: vec![[0.0, 0.0, 1.0]; 3],
                    uvs: vec![[0.0, 0.0]; 3],
                    joints: Vec::new(),
                    weights: Vec::new(),
                    indices: vec![0, 1, 2],
                    morph_targets: vec![MorphTarget {
                        deltas: vec![MorphDelta {
                            vertex: 0,
                            position: [0.0, 0.2, 0.0],
                            normal: [0.0, 0.0, 0.0],
                        }],
                    }],
                    has_skinning: false,
                }],
            }],
            skins: Vec::new(),
            materials: Vec::new(),
            textures: Vec::new(),
            images: Vec::new(),
            humanoid_bones: BTreeMap::from([
                (HumanoidBone::Hips, 0),
                (HumanoidBone::Head, 1),
                (HumanoidBone::LeftEye, 2),
            ]),
            expressions: vec![VrmExpression {
                name: "happy".into(),
                preset: Some(ExpressionPreset::Happy),
                binds: vec![crate::loader::MorphTargetBind {
                    mesh: 0,
                    target_index: 0,
                    weight: 1.0,
                }],
                is_binary: true,
                override_blink: OverrideType::None,
                override_look_at: OverrideType::Blend,
                override_mouth: OverrideType::None,
            }],
            spring_bones: Default::default(),
        };

        let mut rig = RigState::new(&model);
        let mut player = VrmPlayer::from_model(&model);
        player.set_look_at(1.0, 0.0);
        // Step in Idle: full look-at weight on LeftEye, morph weight stays 0.0.
        for _ in 0..20 {
            player.step(&model, &mut rig, 0.02);
        }
        assert_eq!(rig.mesh_morph_weight(0, 0), 0.0);
        let look_idle = player
            .bone_deltas
            .iter()
            .find(|(b, _)| *b == HumanoidBone::LeftEye)
            .unwrap()
            .1;
        assert!(
            look_idle.y.abs() > 0.03,
            "expected active look_at yaw in Idle, got {look_idle:?}"
        );

        // Activate Excited -> Happy (is_binary = true, override_look_at = Blend).
        player.set_state(AvatarState::Excited);
        // Very small step -> crossfade <= 0.5 -> binary morph stays 0.0.
        player.step(&model, &mut rig, 0.01);
        assert!(
            rig.mesh_morph_weight(0, 0) == 0.0,
            "is_binary should stay 0 below 0.5, got {}",
            rig.mesh_morph_weight(0, 0)
        );
        // Step until > 0.5 -> snaps to 1.0 and look-at is attenuated to 0.
        for _ in 0..20 {
            player.step(&model, &mut rig, 0.02);
        }
        assert_eq!(rig.mesh_morph_weight(0, 0), 1.0);
        let look_after = player
            .bone_deltas
            .iter()
            .find(|(b, _)| *b == HumanoidBone::LeftEye)
            .unwrap()
            .1;
        // Blend with Happy eff=1.0 zeros out user look_x, leaving only idle sway.
        assert!(
            look_after.y.abs() < 0.02,
            "expected look_at blended down, got {look_after:?}"
        );
    }
}
