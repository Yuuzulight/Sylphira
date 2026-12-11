//! Pure-Rust CPU 3D software fallback rasterizer matching MToon shading and premultiplied BGRA output.

use std::sync::OnceLock;

use sylphira::Frame;

use crate::loader::{
    AlphaMode, OutlineColorMode, OutlineWidthMode, TextureRef, VrmImage, VrmMaterial, VrmModel,
    WrapMode,
};
use crate::math::{Vec2, Vec3, Vec4};
use crate::rig::{RigState, VrmFraming};

fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let c = (i as f32) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        })
    })
}

#[inline]
fn linear_to_srgb_ch(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn wrap_coord(v: f32, mode: WrapMode) -> f32 {
    match mode {
        WrapMode::Repeat => v.rem_euclid(1.0),
        WrapMode::ClampToEdge => v.clamp(0.0, 1.0),
        WrapMode::MirroredRepeat => {
            let t = v.rem_euclid(2.0);
            if t > 1.0 { 2.0 - t } else { t }
        }
    }
}

#[inline]
fn transform_uv(uv: Vec2, tr: TextureRef) -> Vec2 {
    let scaled = Vec2::new(uv.x * tr.uv_scale[0], uv.y * tr.uv_scale[1]);
    let (s, c) = tr.uv_rotation.sin_cos();
    Vec2::new(
        scaled.x * c - scaled.y * s + tr.uv_offset[0],
        scaled.x * s + scaled.y * c + tr.uv_offset[1],
    )
}

fn sample_texture(
    model: &VrmModel,
    tex_ref: Option<TextureRef>,
    uv: Vec2,
    fallback: [f32; 4],
    lut: &[f32; 256],
) -> [f32; 4] {
    let Some(tr) = tex_ref else {
        return fallback;
    };
    let Some(tex) = model.textures.get(tr.texture_index) else {
        return fallback;
    };
    let Some(img) = model.images.get(tex.image_index) else {
        return fallback;
    };
    let expected_len = (img.width as usize)
        .saturating_mul(img.height as usize)
        .saturating_mul(4);
    if img.width == 0 || img.height == 0 || img.rgba.len() < expected_len {
        return fallback;
    }
    let uv = transform_uv(uv, tr);
    let u = wrap_coord(uv.x, tex.wrap_s);
    let v = wrap_coord(uv.y, tex.wrap_t);
    sample_image_bilinear(img, u, v, lut)
}

fn sample_image_bilinear(img: &VrmImage, u: f32, v: f32, lut: &[f32; 256]) -> [f32; 4] {
    let w = img.width as usize;
    let h = img.height as usize;
    let fx = (u * (w as f32) - 0.5).clamp(0.0, (w - 1) as f32);
    let fy = (v * (h as f32) - 0.5).clamp(0.0, (h - 1) as f32);
    let x0 = fx as usize;
    let y0 = fy as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let tx = fx - (x0 as f32);
    let ty = fy - (y0 as f32);

    let px = |x: usize, y: usize| -> [f32; 4] {
        let off = (y * w + x) * 4;
        [
            lut[img.rgba[off] as usize],
            lut[img.rgba[off + 1] as usize],
            lut[img.rgba[off + 2] as usize],
            f32::from(img.rgba[off + 3]) / 255.0,
        ]
    };

    let c00 = px(x0, y0);
    let c10 = px(x1, y0);
    let c01 = px(x0, y1);
    let c11 = px(x1, y1);
    std::array::from_fn(|ch| {
        let top = c00[ch] * (1.0 - tx) + c10[ch] * tx;
        let bot = c01[ch] * (1.0 - tx) + c11[ch] * tx;
        top * (1.0 - ty) + bot * ty
    })
}

/// Renders the current [`RigState`] into a premultiplied BGRA [`Frame`].
pub fn render_to_frame(model: &VrmModel, rig: &RigState, framing: VrmFraming, frame: &mut Frame) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w == 0 || h == 0 || frame.pixels.len() != w * h * 4 {
        return;
    }

    frame.pixels.fill(0);
    let mut color_buf = vec![[0.0_f32; 4]; w * h];
    let mut depth_buf = vec![1.0_f32; w * h];

    let cam = rig.compute_camera(model, framing, frame.width, frame.height);
    let light_dir = Vec3::new(0.32, 0.55, 0.77).normalize_or(Vec3::Z);
    let default_mat = VrmMaterial::default();
    let lut = srgb_to_linear_lut();

    let mut opaque_indices = Vec::new();
    let mut blend_indices = Vec::new();
    for (idx, prim) in rig.deformed_primitives.iter().enumerate() {
        let mat = prim
            .material
            .and_then(|m| model.materials.get(m))
            .unwrap_or(&default_mat);
        if mat.alpha_mode == AlphaMode::Blend {
            blend_indices.push((mat.render_queue, idx));
        } else {
            opaque_indices.push(idx);
        }
    }
    blend_indices.sort_by_key(|&(rq, idx)| (rq, idx));

    // 1. Opaque & Mask main pass
    for &idx in &opaque_indices {
        let prim = &rig.deformed_primitives[idx];
        let mat = prim
            .material
            .and_then(|m| model.materials.get(m))
            .unwrap_or(&default_mat);
        rasterize_primitive(
            model,
            prim,
            mat,
            &cam,
            light_dir,
            false,
            w,
            h,
            lut,
            &mut color_buf,
            &mut depth_buf,
        );
    }

    // 2. Outlines for Opaque & Mask
    for &idx in &opaque_indices {
        let prim = &rig.deformed_primitives[idx];
        let mat = prim
            .material
            .and_then(|m| model.materials.get(m))
            .unwrap_or(&default_mat);
        if mat.outline_width_mode != OutlineWidthMode::None && mat.outline_width > 1e-6 {
            rasterize_primitive(
                model,
                prim,
                mat,
                &cam,
                light_dir,
                true,
                w,
                h,
                lut,
                &mut color_buf,
                &mut depth_buf,
            );
        }
    }

    // 3. Alpha-blended primitives sorted by renderQueue ascending
    for &(_, idx) in &blend_indices {
        let prim = &rig.deformed_primitives[idx];
        let mat = prim
            .material
            .and_then(|m| model.materials.get(m))
            .unwrap_or(&default_mat);
        rasterize_primitive(
            model,
            prim,
            mat,
            &cam,
            light_dir,
            false,
            w,
            h,
            lut,
            &mut color_buf,
            &mut depth_buf,
        );
    }

    for (dst, &[r, g, b, a]) in frame
        .pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(color_buf.iter())
    {
        let alpha = a.clamp(0.0, 1.0);
        let sr = linear_to_srgb_ch(r) * alpha;
        let sg = linear_to_srgb_ch(g) * alpha;
        let sb = linear_to_srgb_ch(b) * alpha;
        dst[0] = (sb.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        dst[1] = (sg.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        dst[2] = (sr.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        dst[3] = (alpha * 255.0 + 0.5) as u8;
    }
}

#[allow(clippy::too_many_arguments)]
fn rasterize_primitive(
    model: &VrmModel,
    prim: &crate::rig::DeformedPrimitive,
    mat: &VrmMaterial,
    cam: &crate::rig::CameraMatrices,
    light_dir: Vec3,
    is_outline: bool,
    width: usize,
    height: usize,
    lut: &[f32; 256],
    color_buf: &mut [[f32; 4]],
    depth_buf: &mut [f32],
) {
    let wf = width as f32;
    let hf = height as f32;
    let is_blend = !is_outline && mat.alpha_mode == AlphaMode::Blend;
    let z_write = if is_outline { true } else { mat.z_write };

    let mut projected = Vec::with_capacity(prim.positions.len());
    let has_outline_tex = is_outline && mat.outline_width_texture.is_some();
    for (v_idx, (p_arr, n_arr)) in prim.positions.iter().zip(prim.normals.iter()).enumerate() {
        let mut p = Vec3::from_array(*p_arr);
        let n = Vec3::from_array(*n_arr).normalize_or(Vec3::Y);
        let clip = if is_outline {
            let uv_v = prim.uvs.get(v_idx).copied().unwrap_or([0.0, 0.0]);
            let width_scale = if has_outline_tex {
                sample_texture(
                    model,
                    mat.outline_width_texture,
                    Vec2::new(uv_v[0], uv_v[1]),
                    [1.0, 1.0, 1.0, 1.0],
                    lut,
                )[1]
            } else {
                1.0
            };
            let width = mat.outline_width * width_scale;
            match mat.outline_width_mode {
                OutlineWidthMode::World => {
                    p += n * width;
                    cam.view_proj * Vec4::new(p.x, p.y, p.z, 1.0)
                }
                OutlineWidthMode::Screen => {
                    let c = cam.view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
                    let cn = cam.view_proj * Vec4::new(n.x, n.y, n.z, 0.0);
                    let aspect = (wf / hf.max(1.0)).max(1e-4);
                    let sx = cn.x * aspect;
                    let sy = cn.y;
                    let len = (sx * sx + sy * sy).sqrt().max(1e-5);
                    let off = width * 1.5 * c.w;
                    Vec4::new(
                        c.x + (sx / len / aspect) * off,
                        c.y + (sy / len) * off,
                        c.z,
                        c.w,
                    )
                }
                OutlineWidthMode::None => cam.view_proj * Vec4::new(p.x, p.y, p.z, 1.0),
            }
        } else {
            cam.view_proj * Vec4::new(p.x, p.y, p.z, 1.0)
        };
        if clip.w > 1e-4 {
            let inv_w = 1.0 / clip.w;
            let ndc_x = clip.x * inv_w;
            let ndc_y = clip.y * inv_w;
            let ndc_z = clip.z * inv_w;
            let sx = (ndc_x * 0.5 + 0.5) * wf;
            let sy = (0.5 - ndc_y * 0.5) * hf;
            projected.push((true, sx, sy, ndc_z, inv_w, p, n));
        } else {
            projected.push((false, 0.0, 0.0, 0.0, 0.0, p, n));
        }
    }

    for tri in prim.indices.as_chunks::<3>().0 {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        let v0 = projected[i0];
        let v1 = projected[i1];
        let v2 = projected[i2];
        if !(v0.0 && v1.0 && v2.0) {
            continue;
        }
        let area = (v1.1 - v0.1) * (v2.2 - v0.2) - (v1.2 - v0.2) * (v2.1 - v0.1);
        if area.abs() < 1e-6 {
            continue;
        }
        let front_facing = area < 0.0;
        if is_outline || mat.cull_front {
            if front_facing {
                continue;
            }
        } else if !mat.double_sided && !front_facing {
            continue;
        }

        if !v0.1.is_finite()
            || !v0.2.is_finite()
            || !v1.1.is_finite()
            || !v1.2.is_finite()
            || !v2.1.is_finite()
            || !v2.2.is_finite()
        {
            continue;
        }
        let min_x_i = v0.1.min(v1.1).min(v2.1).floor() as isize;
        let max_x_i = v0.1.max(v1.1).max(v2.1).ceil() as isize;
        let min_y_i = v0.2.min(v1.2).min(v2.2).floor() as isize;
        let max_y_i = v0.2.max(v1.2).max(v2.2).ceil() as isize;
        let w_i = width as isize;
        let h_i = height as isize;
        if max_x_i < 0
            || max_y_i < 0
            || min_x_i >= w_i
            || min_y_i >= h_i
            || min_x_i > max_x_i
            || min_y_i > max_y_i
        {
            continue;
        }
        let min_x = min_x_i.max(0) as usize;
        let max_x = max_x_i.min(w_i - 1) as usize;
        let min_y = min_y_i.max(0) as usize;
        let max_y = max_y_i.min(h_i - 1) as usize;

        let inv_area = 1.0 / area;
        let uv0 = Vec2::new(prim.uvs[i0][0], prim.uvs[i0][1]);
        let uv1 = Vec2::new(prim.uvs[i1][0], prim.uvs[i1][1]);
        let uv2 = Vec2::new(prim.uvs[i2][0], prim.uvs[i2][1]);

        for y in min_y..=max_y {
            let py = (y as f32) + 0.5;
            for x in min_x..=max_x {
                let px = (x as f32) + 0.5;
                let w0 = ((v2.1 - v1.1) * (py - v1.2) - (v2.2 - v1.2) * (px - v1.1)) * inv_area;
                let w1 = ((v0.1 - v2.1) * (py - v2.2) - (v0.2 - v2.2) * (px - v2.1)) * inv_area;
                let w2 = 1.0 - w0 - w1;
                if w0 < -1e-5 || w1 < -1e-5 || w2 < -1e-5 {
                    continue;
                }

                let z = w0 * v0.3 + w1 * v1.3 + w2 * v2.3;
                if !(0.0..=1.0).contains(&z) {
                    continue;
                }
                let pix_idx = y * width + x;
                if z > depth_buf[pix_idx] {
                    continue;
                }

                let iw0 = w0 * v0.4;
                let iw1 = w1 * v1.4;
                let iw2 = w2 * v2.4;
                let denom = iw0 + iw1 + iw2;
                if denom <= 1e-8 {
                    continue;
                }
                let inv_d = 1.0 / denom;

                let uv = (uv0 * iw0 + uv1 * iw1 + uv2 * iw2) * inv_d;
                let base_sample =
                    sample_texture(model, mat.base_color_texture, uv, [1.0, 1.0, 1.0, 1.0], lut);
                let raw_alpha = (base_sample[3] * mat.base_color_factor[3]).clamp(0.0, 1.0);
                if mat.alpha_mode == AlphaMode::Mask && raw_alpha < mat.alpha_cutoff {
                    continue;
                }

                let mut n = ((v0.6 * iw0 + v1.6 * iw1 + v2.6 * iw2) * inv_d).normalize_or(Vec3::Y);
                if !front_facing {
                    n = -n;
                }
                let world_p = (v0.5 * iw0 + v1.5 * iw1 + v2.5 * iw2) * inv_d;

                let shade_sample = sample_texture(
                    model,
                    mat.shade_texture.or(mat.base_color_texture),
                    uv,
                    [1.0, 1.0, 1.0, 1.0],
                    lut,
                );
                let lit_col = [
                    base_sample[0] * mat.base_color_factor[0],
                    base_sample[1] * mat.base_color_factor[1],
                    base_sample[2] * mat.base_color_factor[2],
                ];

                if is_outline {
                    let mix_f = match mat.outline_color_mode {
                        OutlineColorMode::Fixed => 0.0,
                        OutlineColorMode::MixedLighting => mat.outline_lighting_mix.clamp(0.0, 1.0),
                    };
                    let out_rgb = [
                        mat.outline_color[0] * (1.0 - mix_f + mix_f * lit_col[0]),
                        mat.outline_color[1] * (1.0 - mix_f + mix_f * lit_col[1]),
                        mat.outline_color[2] * (1.0 - mix_f + mix_f * lit_col[2]),
                    ];
                    if z_write {
                        depth_buf[pix_idx] = z;
                    }
                    color_buf[pix_idx] = [out_rgb[0], out_rgb[1], out_rgb[2], 1.0];
                    continue;
                }

                let ndotl = n.dot(light_dir);
                let min_val = mat.shade_shift;
                let max_val = 1.0 + (min_val - 1.0) * mat.shade_toony.clamp(0.0, 1.0);
                let light_intensity = if max_val <= min_val + 1e-4 {
                    if ndotl >= min_val { 1.0 } else { 0.0 }
                } else {
                    smoothstep(min_val, max_val, ndotl)
                };

                let mut col = if mat.unlit {
                    lit_col
                } else {
                    let shade_col = [
                        shade_sample[0] * mat.shade_color[0],
                        shade_sample[1] * mat.shade_color[1],
                        shade_sample[2] * mat.shade_color[2],
                    ];
                    let mut c = [
                        shade_col[0] + (lit_col[0] - shade_col[0]) * light_intensity,
                        shade_col[1] + (lit_col[1] - shade_col[1]) * light_intensity,
                        shade_col[2] + (lit_col[2] - shade_col[2]) * light_intensity,
                    ];

                    // Rim lighting
                    if mat.rim_color[0] > 1e-4 || mat.rim_color[1] > 1e-4 || mat.rim_color[2] > 1e-4
                    {
                        let v = (cam.eye - world_p).normalize_or(Vec3::Z);
                        let rim_raw = (1.0 - n.dot(v).max(0.0) + mat.rim_lift).clamp(0.0, 1.0);
                        let rim_f = rim_raw.powf(mat.rim_fresnel_power.max(0.01));
                        let rim_mix =
                            1.0 + (light_intensity - 1.0) * mat.rim_lighting_mix.clamp(0.0, 1.0);
                        for (ch, dst) in c.iter_mut().enumerate() {
                            *dst += mat.rim_color[ch] * (rim_f * rim_mix);
                        }
                    }

                    // Matcap
                    if mat.matcap_texture.is_some() {
                        let vn = cam.view.transform_vector3(n).normalize_or(Vec3::Z);
                        let mc_uv = Vec2::new(
                            (vn.x * 0.5 + 0.5).clamp(0.001, 0.999),
                            (0.5 - vn.y * 0.5).clamp(0.001, 0.999),
                        );
                        let mc = sample_texture(model, mat.matcap_texture, mc_uv, [0.0; 4], lut);
                        for ch in 0..3 {
                            c[ch] += mc[ch] * mat.matcap_factor[ch];
                        }
                    }
                    c
                };

                if mat.emissive_texture.is_some() || mat.emissive_factor.iter().any(|&v| v > 1e-4) {
                    let em =
                        sample_texture(model, mat.emissive_texture, uv, [1.0, 1.0, 1.0, 1.0], lut);
                    for ch in 0..3 {
                        col[ch] += em[ch] * mat.emissive_factor[ch];
                    }
                }

                let alpha = if is_blend { raw_alpha } else { 1.0 };
                if z_write {
                    depth_buf[pix_idx] = z;
                }

                if is_blend {
                    let dst = color_buf[pix_idx];
                    let inv_a = 1.0 - alpha;
                    // Store linear-premultiplied/straight? Accumulate in straight-ish linear over dst:
                    let out_a = alpha + dst[3] * inv_a;
                    if out_a > 1e-5 {
                        color_buf[pix_idx] = [
                            (col[0] * alpha + dst[0] * dst[3] * inv_a) / out_a,
                            (col[1] * alpha + dst[1] * dst[3] * inv_a) / out_a,
                            (col[2] * alpha + dst[2] * dst[3] * inv_a) / out_a,
                            out_a,
                        ];
                    }
                } else {
                    color_buf[pix_idx] = [col[0], col[1], col[2], 1.0];
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::VrmModel;
    use crate::rig::RigState;

    #[test]
    fn offscreen_negative_triangle_clips_without_hanging() {
        let mut bin = Vec::new();
        // Triangle far to the left/top (-100m), well off-screen under Bust framing.
        // Include a second in-bounds triangle so the camera AABB stays centered near origin.
        for p in [
            [-100.0f32, 100.0, 0.0],
            [-99.0, 100.0, 0.0],
            [-100.0, 101.0, 0.0],
        ] {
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
                    {{"mesh": 0}},
                    {{"translation": [0, 1.5, 0]}}
                ],
                "scenes": [{{"nodes": [0, 1]}}],
                "extensions": {{"VRMC_vrm": {{
                    "specVersion": "1.0",
                    "humanoid": {{"humanBones": {{"hips": {{"node": 1}}, "head": {{"node": 1}}}}}}
                }}}}
            }}"#,
            bin.len()
        );
        let mut json_bytes = json.into_bytes();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
        let mut glb = Vec::with_capacity(total);
        glb.extend_from_slice(b"glTF");
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        glb.extend_from_slice(&bin);

        let model = VrmModel::from_glb_bytes(&glb).unwrap();
        let rig = RigState::new(&model);
        // Directly rasterize with a camera centered at origin so the (-100, +100) triangle is at negative screen coords.
        let cam = crate::rig::CameraMatrices {
            eye: Vec3::new(0.0, 0.0, 2.0),
            view: crate::math::Mat4::look_at_rh(Vec3::new(0.0, 0.0, 2.0), Vec3::ZERO, Vec3::Y),
            proj: crate::math::Mat4::perspective_rh(0.5, 1.0, 0.1, 100.0),
            view_proj: crate::math::Mat4::perspective_rh(0.5, 1.0, 0.1, 100.0)
                * crate::math::Mat4::look_at_rh(Vec3::new(0.0, 0.0, 2.0), Vec3::ZERO, Vec3::Y),
        };
        let mut color_buf = vec![[0.0_f32; 4]; 64 * 64];
        let mut depth_buf = vec![1.0_f32; 64 * 64];
        rasterize_primitive(
            &model,
            &rig.deformed_primitives[0],
            &VrmMaterial::default(),
            &cam,
            Vec3::Z,
            false,
            64,
            64,
            srgb_to_linear_lut(),
            &mut color_buf,
            &mut depth_buf,
        );
        assert!(color_buf.iter().all(|px| px[3] == 0.0));
    }

    #[test]
    fn outline_width_texture_modulates_outline_green_channel() {
        // 2x1 texture: left pixel green=0 (masked out), right pixel green=255 (full outline).
        let img = VrmImage {
            width: 2,
            height: 1,
            rgba: vec![0, 0, 0, 255, 0, 255, 0, 255],
        };
        let mut model = VrmModel {
            version: crate::loader::VrmVersion::Vrm1,
            nodes: vec![],
            scene_roots: vec![],
            meshes: vec![],
            skins: vec![],
            materials: vec![],
            textures: vec![crate::loader::VrmTexture {
                image_index: 0,
                wrap_s: WrapMode::ClampToEdge,
                wrap_t: WrapMode::ClampToEdge,
            }],
            images: vec![img],
            humanoid_bones: std::collections::BTreeMap::new(),
            expressions: vec![],
            spring_bones: Default::default(),
        };
        let mat = VrmMaterial {
            outline_width_mode: OutlineWidthMode::World,
            outline_width: 0.2,
            outline_color: [1.0, 0.0, 0.0],
            outline_width_texture: Some(TextureRef {
                texture_index: 0,
                ..Default::default()
            }),
            ..Default::default()
        };
        model.materials.push(mat.clone());
        let cam = crate::rig::CameraMatrices {
            eye: Vec3::new(0.0, 0.0, 3.0),
            view: crate::math::Mat4::look_at_rh(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO, Vec3::Y),
            proj: crate::math::Mat4::perspective_rh(0.8, 1.0, 0.1, 100.0),
            view_proj: crate::math::Mat4::perspective_rh(0.8, 1.0, 0.1, 100.0)
                * crate::math::Mat4::look_at_rh(Vec3::new(0.0, 0.0, 3.0), Vec3::ZERO, Vec3::Y),
        };
        let render_at_u = |u: f32| -> usize {
            // Back-facing triangle (cw winding facing +Z) so outline pass keeps it and extrudes outward along X/Y.
            let prim = crate::rig::DeformedPrimitive {
                material: Some(0),
                positions: vec![[-0.3, -0.3, 0.0], [0.0, 0.3, 0.0], [0.3, -0.3, 0.0]],
                normals: vec![[-0.7, -0.7, 0.0], [0.0, 1.0, 0.0], [0.7, -0.7, 0.0]],
                uvs: vec![[u, 0.5]; 3],
                indices: vec![0, 1, 2],
            };
            let mut color_buf = vec![[0.0_f32; 4]; 64 * 64];
            let mut depth_buf = vec![1.0_f32; 64 * 64];
            rasterize_primitive(
                &model,
                &prim,
                &mat,
                &cam,
                Vec3::Z,
                true,
                64,
                64,
                srgb_to_linear_lut(),
                &mut color_buf,
                &mut depth_buf,
            );
            color_buf.iter().filter(|px| px[3] > 0.0).count()
        };
        let masked_px = render_at_u(0.05);
        let full_px = render_at_u(0.95);
        assert!(
            full_px > masked_px,
            "expected green=255 outline ({full_px}) > green=0 masked outline ({masked_px})"
        );
    }
}
