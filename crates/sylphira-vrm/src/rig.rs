//! Hierarchical FK rigging, relaxed standing pose, SpringBone Verlet physics,
//! CPU morph/LBS skinning, and humanoid camera framing.

use crate::loader::{ColliderShape, HumanoidBone, VrmModel};
use crate::math::{Mat4, Quat, Vec3};

/// Camera framing preset matching `sylphira-embed` framing options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VrmFraming {
    Bust,
    Waist,
    #[default]
    Full,
}

/// Deformed world-space mesh buffer ready for GPU upload or CPU rasterization.
#[derive(Clone, Debug)]
pub struct DeformedPrimitive {
    pub material: Option<usize>,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

/// Computed perspective camera for the current pose and viewport.
#[derive(Clone, Copy, Debug)]
pub struct CameraMatrices {
    pub eye: Vec3,
    pub view: Mat4,
    pub proj: Mat4,
    pub view_proj: Mat4,
}

struct JointState {
    node: usize,
    hit_radius: f32,
    stiffness: f32,
    gravity_power: f32,
    gravity_dir: Vec3,
    drag_force: f32,
    bone_length: f32,
    rest_local_dir: Vec3,
    initial_local_rot: Quat,
    prev_tail: Vec3,
    curr_tail: Vec3,
}

struct ChainState {
    joints: Vec<JointState>,
    collider_groups: Vec<usize>,
    center: Option<usize>,
}

enum WorldCollider {
    Sphere { center: Vec3, radius: f32 },
    Capsule { a: Vec3, b: Vec3, radius: f32 },
}

/// Verlet SpringBone physics solver supporting VRM 0.x and VRM 1.0 chains and colliders.
pub struct SpringBoneSolver {
    chains: Vec<ChainState>,
    world_colliders: Vec<WorldCollider>,
    fk_stack: Vec<(usize, Mat4)>,
}

impl SpringBoneSolver {
    pub fn new(model: &VrmModel, rest_world_matrices: &[Mat4]) -> Self {
        let root_rot = model.root_transform().extract_rotation();
        let mut chains = Vec::with_capacity(model.spring_bones.chains.len());
        for chain in &model.spring_bones.chains {
            let center_inv = chain
                .center
                .and_then(|c| rest_world_matrices.get(c))
                .map(|m| m.inverse())
                .unwrap_or(Mat4::IDENTITY);
            let mut joints = Vec::with_capacity(chain.joints.len());
            for (idx, j) in chain.joints.iter().enumerate() {
                if j.node >= model.nodes.len() {
                    continue;
                }
                let head_w = rest_world_matrices[j.node].translation();
                let node_world_rot = rest_world_matrices[j.node].extract_rotation();
                let (tail_w, bone_length, rest_local_dir) = if let Some(next_j) =
                    chain.joints.get(idx + 1)
                    && next_j.node < model.nodes.len()
                {
                    let next_w = rest_world_matrices[next_j.node].translation();
                    let delta = next_w - head_w;
                    let len = delta.length().max(1e-4);
                    let dir_local =
                        node_world_rot.inverse() * delta.normalize_or(Vec3::new(0.0, -1.0, 0.0));
                    (
                        next_w,
                        len,
                        dir_local.normalize_or(Vec3::new(0.0, -1.0, 0.0)),
                    )
                } else {
                    let local_dir = model.nodes[j.node]
                        .rest_translation
                        .normalize_or(Vec3::new(0.0, -1.0, 0.0));
                    let len = 0.07;
                    let tail = head_w + (node_world_rot * local_dir) * len;
                    (tail, len, local_dir)
                };
                let tail_space = center_inv.transform_point3(tail_w);
                joints.push(JointState {
                    node: j.node,
                    hit_radius: j.hit_radius,
                    stiffness: j.stiffness,
                    gravity_power: j.gravity_power,
                    gravity_dir: (root_rot * j.gravity_dir).normalize_or(j.gravity_dir),
                    drag_force: j.drag_force,
                    bone_length,
                    rest_local_dir,
                    initial_local_rot: model.nodes[j.node].rest_rotation,
                    prev_tail: tail_space,
                    curr_tail: tail_space,
                });
            }
            if !joints.is_empty() {
                chains.push(ChainState {
                    joints,
                    collider_groups: chain.collider_groups.clone(),
                    center: chain.center,
                });
            }
        }
        Self {
            chains,
            world_colliders: Vec::with_capacity(model.spring_bones.colliders.len()),
            fk_stack: Vec::with_capacity(model.nodes.len()),
        }
    }

    pub fn reset(&mut self, model: &VrmModel, world_matrices: &[Mat4]) {
        *self = Self::new(model, world_matrices);
    }

    pub fn step(
        &mut self,
        model: &VrmModel,
        dt: f32,
        local_rotations: &mut [Quat],
        local_translations: &[Vec3],
        local_scales: &[Vec3],
        world_matrices: &mut [Mat4],
    ) {
        if dt <= 0.0 || !dt.is_finite() || self.chains.is_empty() {
            return;
        }
        let max_substep = 1.0 / 60.0;
        let steps = ((dt / max_substep).ceil() as usize).clamp(1, 4);
        let sub_dt = dt / (steps as f32);

        for _ in 0..steps {
            self.world_colliders.clear();
            self.world_colliders
                .extend(model.spring_bones.colliders.iter().map(|c| {
                    let mat = world_matrices
                        .get(c.node)
                        .copied()
                        .unwrap_or(Mat4::IDENTITY);
                    match c.shape {
                        ColliderShape::Sphere { offset, radius } => WorldCollider::Sphere {
                            center: mat.transform_point3(offset),
                            radius,
                        },
                        ColliderShape::Capsule {
                            offset,
                            tail,
                            radius,
                        } => WorldCollider::Capsule {
                            a: mat.transform_point3(offset),
                            b: mat.transform_point3(tail),
                            radius,
                        },
                    }
                }));

            for chain in &mut self.chains {
                let (center_mat, center_inv) = chain
                    .center
                    .and_then(|c| world_matrices.get(c).copied())
                    .map(|m| (m, m.inverse()))
                    .unwrap_or((Mat4::IDENTITY, Mat4::IDENTITY));

                for joint in &mut chain.joints {
                    let parent_mat = model.nodes[joint.node]
                        .parent
                        .map(|p| world_matrices[p])
                        .unwrap_or_else(|| model.root_transform());
                    let parent_world_rot = parent_mat.extract_rotation();
                    let head_w = parent_mat.transform_point3(local_translations[joint.node]);
                    let initial_world_rot = parent_world_rot * joint.initial_local_rot;
                    let rest_dir = (initial_world_rot * joint.rest_local_dir)
                        .normalize_or(Vec3::new(0.0, -1.0, 0.0));

                    let curr_w = center_mat.transform_point3(joint.curr_tail);
                    let prev_w = center_mat.transform_point3(joint.prev_tail);

                    let inertia = (curr_w - prev_w) * (1.0 - joint.drag_force);
                    let stiffness_force = rest_dir * (joint.stiffness * sub_dt);
                    let external = joint.gravity_dir * (joint.gravity_power * sub_dt);
                    let mut next_w = curr_w + inertia + stiffness_force + external;

                    // Preserve bone length.
                    next_w = head_w + (next_w - head_w).normalize_or(rest_dir) * joint.bone_length;

                    // Resolve sphere/capsule collisions.
                    for &cg_idx in &chain.collider_groups {
                        let Some(cg) = model.spring_bones.collider_groups.get(cg_idx) else {
                            continue;
                        };
                        for &c_idx in &cg.colliders {
                            let Some(col) = self.world_colliders.get(c_idx) else {
                                continue;
                            };
                            match *col {
                                WorldCollider::Sphere { center, radius } => {
                                    let min_dist = radius + joint.hit_radius;
                                    let diff = next_w - center;
                                    let dist_sq = diff.length_sq();
                                    if dist_sq < min_dist * min_dist {
                                        let dir = diff.normalize_or(rest_dir);
                                        next_w = center + dir * min_dist;
                                        next_w = head_w
                                            + (next_w - head_w).normalize_or(rest_dir)
                                                * joint.bone_length;
                                    }
                                }
                                WorldCollider::Capsule { a, b, radius } => {
                                    let ab = b - a;
                                    let ab_len_sq = ab.length_sq();
                                    let t = if ab_len_sq > 1e-8 {
                                        ((next_w - a).dot(ab) / ab_len_sq).clamp(0.0, 1.0)
                                    } else {
                                        0.0
                                    };
                                    let closest = a + ab * t;
                                    let min_dist = radius + joint.hit_radius;
                                    let diff = next_w - closest;
                                    let dist_sq = diff.length_sq();
                                    if dist_sq < min_dist * min_dist {
                                        let dir = diff.normalize_or(rest_dir);
                                        next_w = closest + dir * min_dist;
                                        next_w = head_w
                                            + (next_w - head_w).normalize_or(rest_dir)
                                                * joint.bone_length;
                                    }
                                }
                            }
                        }
                    }

                    joint.prev_tail = joint.curr_tail;
                    joint.curr_tail = center_inv.transform_point3(next_w);

                    let target_dir = (next_w - head_w).normalize_or(rest_dir);
                    let delta_w = Quat::from_to_rotation(rest_dir, target_dir);
                    let new_world_rot = delta_w * initial_world_rot;
                    let new_local_rot = (parent_world_rot.inverse() * new_world_rot).normalize();
                    local_rotations[joint.node] = new_local_rot;
                    world_matrices[joint.node] = parent_mat
                        * Mat4::from_trs(
                            local_translations[joint.node],
                            new_local_rot,
                            local_scales[joint.node],
                        );
                }
            }
            compute_world_matrices_with_stack(
                model,
                local_translations,
                local_rotations,
                local_scales,
                world_matrices,
                &mut self.fk_stack,
            );
        }
    }
}

/// Complete posed skeleton + deformed mesh buffers for a `VrmModel`.
pub struct RigState {
    rest_world_matrices: Vec<Mat4>,
    rest_world_rotations: Vec<Quat>,
    local_translations: Vec<Vec3>,
    local_rotations: Vec<Quat>,
    local_scales: Vec<Vec3>,
    world_matrices: Vec<Mat4>,
    fk_stack: Vec<(usize, Mat4)>,
    skin_mats: Vec<Mat4>,
    morph_weights: Vec<Vec<f32>>,
    spring_solver: SpringBoneSolver,
    pub deformed_primitives: Vec<DeformedPrimitive>,
    pub aabb_min: Vec3,
    pub aabb_max: Vec3,
    pub physics_enabled: bool,
}

impl RigState {
    pub fn new(model: &VrmModel) -> Self {
        let num_nodes = model.nodes.len();
        let local_translations: Vec<Vec3> =
            model.nodes.iter().map(|n| n.rest_translation).collect();
        let local_rotations: Vec<Quat> = model.nodes.iter().map(|n| n.rest_rotation).collect();
        let local_scales: Vec<Vec3> = model.nodes.iter().map(|n| n.rest_scale).collect();
        let mut rest_world_matrices = vec![Mat4::IDENTITY; num_nodes];
        let mut fk_stack = Vec::with_capacity(num_nodes);
        compute_world_matrices_with_stack(
            model,
            &local_translations,
            &local_rotations,
            &local_scales,
            &mut rest_world_matrices,
            &mut fk_stack,
        );
        let rest_world_rotations: Vec<Quat> = rest_world_matrices
            .iter()
            .map(|m| m.extract_rotation())
            .collect();

        let morph_weights: Vec<Vec<f32>> = model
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

        let max_skin_joints = model
            .skins
            .iter()
            .map(|s| s.joints.len())
            .max()
            .unwrap_or(0);
        let spring_solver = SpringBoneSolver::new(model, &rest_world_matrices);

        let mut deformed_primitives = Vec::new();
        for node in &model.nodes {
            let Some(mesh_idx) = node.mesh else {
                continue;
            };
            for prim in &model.meshes[mesh_idx].primitives {
                deformed_primitives.push(DeformedPrimitive {
                    material: prim.material,
                    positions: prim.positions.clone(),
                    normals: prim.normals.clone(),
                    uvs: prim.uvs.clone(),
                    indices: prim.indices.clone(),
                });
            }
        }

        let mut rig = Self {
            rest_world_matrices,
            rest_world_rotations,
            local_translations,
            local_rotations,
            local_scales,
            world_matrices: vec![Mat4::IDENTITY; num_nodes],
            fk_stack,
            skin_mats: Vec::with_capacity(max_skin_joints),
            morph_weights,
            spring_solver,
            deformed_primitives,
            aabb_min: Vec3::ZERO,
            aabb_max: Vec3::ONE,
            physics_enabled: true,
        };
        rig.update(model, 0.0, &[], &[]);
        rig
    }

    pub fn reset_physics(&mut self, model: &VrmModel) {
        self.reset_pose_to_rest(model);
        compute_world_matrices_with_stack(
            model,
            &self.local_translations,
            &self.local_rotations,
            &self.local_scales,
            &mut self.world_matrices,
            &mut self.fk_stack,
        );
        self.spring_solver.reset(model, &self.world_matrices);
    }

    pub fn reset_pose_to_rest(&mut self, model: &VrmModel) {
        for (i, n) in model.nodes.iter().enumerate() {
            self.local_translations[i] = n.rest_translation;
            self.local_rotations[i] = n.rest_rotation;
            self.local_scales[i] = n.rest_scale;
        }
    }

    /// Applies world-space bone deltas + relaxed natural arm posture, steps SpringBones,
    /// and updates CPU morph targets and LBS skinning.
    pub fn update(
        &mut self,
        model: &VrmModel,
        dt: f32,
        bone_world_deltas: &[(HumanoidBone, Quat)],
        mesh_morph_weights: &[Vec<f32>],
    ) {
        self.reset_pose_to_rest(model);
        self.apply_relaxed_standing_arms(model);

        for &(bone, world_delta) in bone_world_deltas {
            if let Some(node_idx) = model.bone_node(bone) {
                let w_rest = self.rest_world_rotations[node_idx];
                let local_delta = w_rest.inverse() * world_delta * w_rest;
                self.local_rotations[node_idx] =
                    (self.local_rotations[node_idx] * local_delta).normalize();
            }
        }

        compute_world_matrices_with_stack(
            model,
            &self.local_translations,
            &self.local_rotations,
            &self.local_scales,
            &mut self.world_matrices,
            &mut self.fk_stack,
        );

        if self.physics_enabled && dt > 0.0 {
            self.spring_solver.step(
                model,
                dt,
                &mut self.local_rotations,
                &self.local_translations,
                &self.local_scales,
                &mut self.world_matrices,
            );
        }

        for (dst, src) in self.morph_weights.iter_mut().zip(mesh_morph_weights.iter()) {
            let n = dst.len().min(src.len());
            dst[..n].copy_from_slice(&src[..n]);
            for v in &mut dst[n..] {
                *v = 0.0;
            }
        }

        self.deform_meshes(model);
    }

    /// Drops upper arms ~68 deg from T-pose toward `-Y` with a natural ~10 deg elbow bend.
    fn apply_relaxed_standing_arms(&mut self, model: &VrmModel) {
        let arms = [
            (
                HumanoidBone::LeftUpperArm,
                HumanoidBone::LeftLowerArm,
                HumanoidBone::LeftHand,
            ),
            (
                HumanoidBone::RightUpperArm,
                HumanoidBone::RightLowerArm,
                HumanoidBone::RightHand,
            ),
        ];

        for (upper_bone, lower_bone, hand_bone) in arms {
            let (Some(upper_node), Some(lower_node)) =
                (model.bone_node(upper_bone), model.bone_node(lower_bone))
            else {
                continue;
            };
            let upper_pos = self.rest_world_matrices[upper_node].translation();
            let lower_pos = self.rest_world_matrices[lower_node].translation();
            let upper_dir = (lower_pos - upper_pos).normalize_or_zero();
            if upper_dir.length_sq() <= 1e-8 {
                continue;
            }

            // Pull upper arm ~62 deg downward toward -Y (with slight +Z forward tilt).
            let down_ref = Vec3::new(0.0, -1.0, 0.06).normalize();
            let dot = upper_dir.dot(down_ref).clamp(-1.0, 1.0);
            let current_angle = dot.acos();
            let drop_angle = 62.0_f32.to_radians().min(current_angle);
            let q_upper_world = if current_angle > 0.15 {
                let ortho = (down_ref - upper_dir * dot).normalize_or_zero();
                if ortho.length_sq() > 1e-8 {
                    let target_dir =
                        (upper_dir * drop_angle.cos() + ortho * drop_angle.sin()).normalize();
                    Quat::from_to_rotation(upper_dir, target_dir)
                } else {
                    Quat::IDENTITY
                }
            } else {
                Quat::IDENTITY
            };

            let w_rest_upper = self.rest_world_rotations[upper_node];
            let upper_local_delta = w_rest_upper.inverse() * q_upper_world * w_rest_upper;
            self.local_rotations[upper_node] =
                (model.nodes[upper_node].rest_rotation * upper_local_delta).normalize();

            // Subtle ~10 deg forward elbow bend.
            let forearm_rest_dir = if let Some(hand_node) = model.bone_node(hand_bone) {
                (self.rest_world_matrices[hand_node].translation() - lower_pos)
                    .normalize_or(upper_dir)
            } else {
                upper_dir
            };
            let forearm_posed_dir = (q_upper_world * forearm_rest_dir).normalize();
            let forward = Vec3::new(0.0, 0.0, 1.0);
            let fwd_dot = forearm_posed_dir.dot(forward).clamp(-1.0, 1.0);
            let fwd_ortho = (forward - forearm_posed_dir * fwd_dot).normalize_or_zero();
            if fwd_ortho.length_sq() > 1e-8 {
                let bend = 10.0_f32.to_radians();
                let target_forearm =
                    (forearm_posed_dir * bend.cos() + fwd_ortho * bend.sin()).normalize();
                let q_elbow_after = Quat::from_to_rotation(forearm_posed_dir, target_forearm);
                let q_elbow_in_rest = q_upper_world.inverse() * q_elbow_after * q_upper_world;
                let w_rest_lower = self.rest_world_rotations[lower_node];
                let lower_local_delta = w_rest_lower.inverse() * q_elbow_in_rest * w_rest_lower;
                self.local_rotations[lower_node] =
                    (model.nodes[lower_node].rest_rotation * lower_local_delta).normalize();
            }
        }
    }

    fn deform_meshes(&mut self, model: &VrmModel) {
        let mut prim_cursor = 0usize;
        let mut min_pt = Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY);
        let mut max_pt = Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);

        for (node_idx, node) in model.nodes.iter().enumerate() {
            let Some(mesh_idx) = node.mesh else {
                continue;
            };
            let mesh = &model.meshes[mesh_idx];
            let weights = &self.morph_weights[mesh_idx];

            self.skin_mats.clear();
            if let Some(skin_idx) = node.skin
                && let Some(skin) = model.skins.get(skin_idx)
            {
                self.skin_mats.extend(
                    skin.joints
                        .iter()
                        .zip(skin.inverse_bind_matrices.iter())
                        .map(|(&joint_node, &ibm)| self.world_matrices[joint_node] * ibm),
                );
            }
            let node_world = self.world_matrices[node_idx];

            for prim in &mesh.primitives {
                let dst = &mut self.deformed_primitives[prim_cursor];
                prim_cursor += 1;

                dst.positions.copy_from_slice(&prim.positions);
                dst.normals.copy_from_slice(&prim.normals);

                for (target_idx, &w) in weights.iter().enumerate() {
                    if w.abs() <= 1e-5 {
                        continue;
                    }
                    let Some(target) = prim.morph_targets.get(target_idx) else {
                        continue;
                    };
                    for d in &target.deltas {
                        let vi = d.vertex as usize;
                        dst.positions[vi][0] += d.position[0] * w;
                        dst.positions[vi][1] += d.position[1] * w;
                        dst.positions[vi][2] += d.position[2] * w;
                        dst.normals[vi][0] += d.normal[0] * w;
                        dst.normals[vi][1] += d.normal[1] * w;
                        dst.normals[vi][2] += d.normal[2] * w;
                    }
                }

                if prim.has_skinning
                    && !self.skin_mats.is_empty()
                    && prim.joints.len() == dst.positions.len()
                    && prim.weights.len() == dst.positions.len()
                {
                    let num_joints = self.skin_mats.len();
                    for v_idx in 0..dst.positions.len() {
                        let p = Vec3::from_array(dst.positions[v_idx]);
                        let n = Vec3::from_array(dst.normals[v_idx]);
                        let j = prim.joints[v_idx];
                        let w = prim.weights[v_idx];

                        let mut out_p = Vec3::ZERO;
                        let mut out_n = Vec3::ZERO;
                        for k in 0..4 {
                            let wk = w[k];
                            if wk <= 1e-6 {
                                continue;
                            }
                            let ji = usize::from(j[k]);
                            if ji < num_joints {
                                let m = self.skin_mats[ji];
                                out_p += m.transform_point3(p) * wk;
                                out_n += m.transform_vector3(n) * wk;
                            }
                        }
                        if out_n.length_sq() <= 1e-12 {
                            out_p = node_world.transform_point3(p);
                            out_n = node_world.transform_vector3(n);
                        }
                        let norm = out_n.normalize_or(Vec3::Y);
                        dst.positions[v_idx] = out_p.to_array();
                        dst.normals[v_idx] = norm.to_array();
                        min_pt = min_pt.min(out_p);
                        max_pt = max_pt.max(out_p);
                    }
                } else {
                    for v_idx in 0..dst.positions.len() {
                        let p = node_world.transform_point3(Vec3::from_array(dst.positions[v_idx]));
                        let n = node_world
                            .transform_vector3(Vec3::from_array(dst.normals[v_idx]))
                            .normalize_or(Vec3::Y);
                        dst.positions[v_idx] = p.to_array();
                        dst.normals[v_idx] = n.to_array();
                        min_pt = min_pt.min(p);
                        max_pt = max_pt.max(p);
                    }
                }
            }
        }

        if min_pt.x.is_finite() {
            self.aabb_min = min_pt;
            self.aabb_max = max_pt;
        } else {
            self.aabb_min = Vec3::new(-0.3, 0.0, -0.3);
            self.aabb_max = Vec3::new(0.3, 1.5, 0.3);
        }
    }

    pub fn bone_world_position(&self, model: &VrmModel, bone: HumanoidBone) -> Option<Vec3> {
        model
            .bone_node(bone)
            .map(|n| self.world_matrices[n].translation())
    }

    pub fn node_world_position(&self, node: usize) -> Option<Vec3> {
        self.world_matrices.get(node).map(|m| m.translation())
    }

    pub fn mesh_morph_weight(&self, mesh_idx: usize, target_idx: usize) -> f32 {
        self.morph_weights
            .get(mesh_idx)
            .and_then(|w| w.get(target_idx))
            .copied()
            .unwrap_or(0.0)
    }

    /// Computes a perspective camera framing the posed character cleanly (`Full`, `Waist`, or `Bust`).
    pub fn compute_camera(
        &self,
        model: &VrmModel,
        framing: VrmFraming,
        width: u32,
        height: u32,
    ) -> CameraMatrices {
        let aspect = (width.max(1) as f32) / (height.max(1) as f32);
        let fov_y = 28.0_f32.to_radians();
        let half_tan_y = (fov_y * 0.5).tan();
        let half_tan_x = (half_tan_y * aspect).max(1e-4);

        let total_h = (self.aabb_max.y - self.aabb_min.y).max(0.2);
        let total_w = (self.aabb_max.x - self.aabb_min.x).max(0.1);
        let total_d = (self.aabb_max.z - self.aabb_min.z).max(0.1);

        let head_pos = self.bone_world_position(model, HumanoidBone::Head);
        let hips_pos = self.bone_world_position(model, HumanoidBone::Hips);
        let chest_pos = self
            .bone_world_position(model, HumanoidBone::UpperChest)
            .or_else(|| self.bone_world_position(model, HumanoidBone::Chest));

        let center_x = match (head_pos, hips_pos) {
            (Some(h), Some(p)) => (h.x + p.x) * 0.5,
            (Some(h), None) => h.x,
            (None, Some(p)) => p.x,
            (None, None) => (self.aabb_min.x + self.aabb_max.x) * 0.5,
        };
        let center_z = head_pos
            .map(|h| h.z)
            .unwrap_or_else(|| (self.aabb_min.z + self.aabb_max.z) * 0.5);

        let (y_bot, y_top, fit_width) = match framing {
            VrmFraming::Full => (
                self.aabb_min.y - total_h * 0.03,
                self.aabb_max.y + total_h * 0.05,
                total_w * 1.12,
            ),
            VrmFraming::Waist => {
                let waist_y = hips_pos
                    .map(|p| p.y - total_h * 0.04)
                    .unwrap_or(self.aabb_min.y + total_h * 0.45);
                let top = self.aabb_max.y + total_h * 0.04;
                let span = (top - waist_y).max(0.2);
                (waist_y, top, (total_w * 0.85).min(span * 0.9))
            }
            VrmFraming::Bust => {
                let chest_y = chest_pos
                    .map(|c| c.y - total_h * 0.03)
                    .or_else(|| head_pos.map(|h| h.y - total_h * 0.18))
                    .unwrap_or(self.aabb_min.y + total_h * 0.66);
                let top = self.aabb_max.y + total_h * 0.04;
                let span = (top - chest_y).max(0.18);
                (chest_y, top, (total_w * 0.48).min(span * 0.95))
            }
        };

        let span_y = (y_top - y_bot).max(0.15);
        let target_y = (y_top + y_bot) * 0.5;
        let dist_y = (span_y * 0.5) / half_tan_y;
        let dist_x = (fit_width * 0.5) / half_tan_x;
        let dist = dist_y.max(dist_x).max(0.25);

        let eye = Vec3::new(center_x, target_y, center_z + dist + total_d * 0.35);
        let target = Vec3::new(center_x, target_y, center_z);
        let z_near = (dist * 0.08).clamp(0.02, 0.5);
        let z_far = dist + total_d + 20.0;

        let view = Mat4::look_at_rh(eye, target, Vec3::Y);
        let proj = Mat4::perspective_rh(fov_y, aspect, z_near, z_far);
        let view_proj = proj * view;
        CameraMatrices {
            eye,
            view,
            proj,
            view_proj,
        }
    }
}

fn compute_world_matrices_with_stack(
    model: &VrmModel,
    local_translations: &[Vec3],
    local_rotations: &[Quat],
    local_scales: &[Vec3],
    world_matrices: &mut [Mat4],
    stack: &mut Vec<(usize, Mat4)>,
) {
    let root_mat = model.root_transform();
    stack.clear();
    for &root in &model.scene_roots {
        stack.push((root, root_mat));
    }
    while let Some((node_idx, parent_mat)) = stack.pop() {
        let local = Mat4::from_trs(
            local_translations[node_idx],
            local_rotations[node_idx],
            local_scales[node_idx],
        );
        let world = parent_mat * local;
        world_matrices[node_idx] = world;
        for &child in &model.nodes[node_idx].children {
            stack.push((child, world));
        }
    }
}

/// Helper to build a rotation around a world axis.
#[inline]
pub fn world_euler_xyz(rx: f32, ry: f32, rz: f32) -> Quat {
    Quat::from_euler_xyz(rx, ry, rz)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::VrmModel;

    #[test]
    fn vrm0_root_transform_flips_negative_z_to_positive_z() {
        // Minimal VRM0 GLB with head at (0, 1.4, -0.05) in authored space -> +0.05 Z after normalization.
        let mut bin = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]] {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let json = format!(
            r#"{{
                "asset": {{"version": "2.0"}},
                "buffers": [{{"byteLength": {}}}],
                "bufferViews": [{{"buffer": 0, "byteOffset": 0, "byteLength": 36}}],
                "accessors": [{{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}}],
                "meshes": [{{"primitives": [{{"attributes": {{"POSITION": 0}}}}]}}],
                "nodes": [
                    {{"name": "hips", "translation": [0, 0.8, 0], "children": [1], "mesh": 0}},
                    {{"name": "head", "translation": [0, 0.6, -0.05]}}
                ],
                "scenes": [{{"nodes": [0]}}],
                "extensions": {{"VRM": {{
                    "specVersion": "0.0",
                    "humanoid": {{"humanBones": [{{"bone": "hips", "node": 0}}, {{"bone": "head", "node": 1}}]}}
                }}}}
            }}"#,
            bin.len()
        );
        let glb = pack_test_glb(&json, &bin);
        let model = VrmModel::from_glb_bytes(&glb).unwrap();
        let rig = RigState::new(&model);
        let head = rig.bone_world_position(&model, HumanoidBone::Head).unwrap();
        assert!(
            head.z > 0.04,
            "expected VRM0 -Z to rotate to +Z, got {head:?}"
        );
    }

    fn pack_test_glb(json_str: &str, bin: &[u8]) -> Vec<u8> {
        let mut json_bytes = json_str.as_bytes().to_vec();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let mut bin_bytes = bin.to_vec();
        while !bin_bytes.len().is_multiple_of(4) {
            bin_bytes.push(0);
        }
        let total = 12 + 8 + json_bytes.len() + 8 + bin_bytes.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        out.extend_from_slice(&json_bytes);
        out.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        out.extend_from_slice(&bin_bytes);
        out
    }

    #[test]
    fn relaxed_arms_drop_downward_from_t_pose() {
        let mut bin = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]] {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        let json = format!(
            r#"{{
                "asset": {{"version": "2.0"}},
                "buffers": [{{"byteLength": {}}}],
                "bufferViews": [{{"buffer": 0, "byteOffset": 0, "byteLength": 36}}],
                "accessors": [{{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}}],
                "meshes": [{{"primitives": [{{"attributes": {{"POSITION": 0}}}}]}}],
                "nodes": [
                    {{"name": "hips", "translation": [0, 0.9, 0], "children": [1, 3], "mesh": 0}},
                    {{"name": "leftUpperArm", "translation": [0.15, 0.4, 0], "children": [2]}},
                    {{"name": "leftLowerArm", "translation": [0.25, 0.0, 0]}},
                    {{"name": "rightUpperArm", "translation": [-0.15, 0.4, 0], "children": [4]}},
                    {{"name": "rightLowerArm", "translation": [-0.25, 0.0, 0]}}
                ],
                "scenes": [{{"nodes": [0]}}],
                "extensions": {{"VRMC_vrm": {{
                    "specVersion": "1.0",
                    "humanoid": {{"humanBones": {{
                        "hips": {{"node": 0}},
                        "leftUpperArm": {{"node": 1}},
                        "leftLowerArm": {{"node": 2}},
                        "rightUpperArm": {{"node": 3}},
                        "rightLowerArm": {{"node": 4}}
                    }}}}
                }}}}
            }}"#,
            bin.len()
        );
        let glb = pack_test_glb(&json, &bin);
        let model = VrmModel::from_glb_bytes(&glb).unwrap();
        let rig = RigState::new(&model);
        let lu = rig
            .bone_world_position(&model, HumanoidBone::LeftUpperArm)
            .unwrap();
        let ll = rig
            .bone_world_position(&model, HumanoidBone::LeftLowerArm)
            .unwrap();
        let ru = rig
            .bone_world_position(&model, HumanoidBone::RightUpperArm)
            .unwrap();
        let rl = rig
            .bone_world_position(&model, HumanoidBone::RightLowerArm)
            .unwrap();
        assert!(
            ll.y < lu.y - 0.15,
            "left arm did not drop: {lu:?} -> {ll:?}"
        );
        assert!(
            rl.y < ru.y - 0.15,
            "right arm did not drop: {ru:?} -> {rl:?}"
        );
    }

    #[test]
    fn vrm0_spring_gravity_aligns_with_root_transform_and_updates_descendants() {
        let mut bin = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]] {
            for f in p {
                bin.extend_from_slice(&f.to_le_bytes());
            }
        }
        // Node 0: root mesh/hips
        // Node 1: spring joint along -Y (children: [2])
        // Node 2: non-spring accessory child hanging down another 0.2m
        let json = format!(
            r#"{{
                "asset": {{"version": "2.0"}},
                "buffers": [{{"byteLength": {}}}],
                "bufferViews": [{{"buffer": 0, "byteOffset": 0, "byteLength": 36}}],
                "accessors": [{{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}}],
                "meshes": [{{"primitives": [{{"attributes": {{"POSITION": 0}}}}]}}],
                "nodes": [
                    {{"name": "hips", "translation": [0, 1.0, 0], "children": [1], "mesh": 0}},
                    {{"name": "hair", "translation": [0, 0.3, 0], "children": [2]}},
                    {{"name": "ribbon_tip", "translation": [0, -0.2, 0]}}
                ],
                "scenes": [{{"nodes": [0]}}],
                "extensions": {{"VRM": {{
                    "specVersion": "0.0",
                    "humanoid": {{"humanBones": [{{"bone": "hips", "node": 0}}]}},
                    "secondaryAnimation": {{"boneGroups": [{{
                        "bones": [1],
                        "stiffiness": 0.1,
                        "gravityPower": 2.0,
                        "gravityDir": {{"x": 0.0, "y": 0.0, "z": 1.0}},
                        "dragForce": 0.1,
                        "hitRadius": 0.02
                    }}]}}
                }}}}
            }}"#,
            bin.len()
        );
        let glb = pack_test_glb(&json, &bin);
        let model = VrmModel::from_glb_bytes(&glb).unwrap();
        let mut rig = RigState::new(&model);
        let tip_before = rig.node_world_position(2).unwrap();
        for _ in 0..10 {
            rig.update(&model, 1.0 / 60.0, &[], &[]);
        }
        let tip_after = rig.node_world_position(2).unwrap();
        // VRM0 rotates authored +Z gravity into world -Z (180 deg Y root transform).
        assert!(
            tip_after.z < tip_before.z - 0.005,
            "expected VRM0 spring descendant to swing toward -Z: before={tip_before:?} after={tip_after:?}"
        );
    }
}
