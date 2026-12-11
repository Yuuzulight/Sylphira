//! Transparent `wgpu` 3D MToon renderer for VRM 0.x and VRM 1.0 avatars.

use std::borrow::Cow;
use std::ops::Range;

use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use wgpu::*;

use crate::loader::{
    AlphaMode, Error, OutlineColorMode, OutlineWidthMode, Result, VrmImage, VrmMaterial, VrmModel,
    WrapMode,
};
use crate::math::Vec3;
use crate::rig::{RigState, VrmFraming};

pub const OUTPUT_FORMAT: TextureFormat = TextureFormat::Bgra8Unorm;
const DEPTH_FORMAT: TextureFormat = TextureFormat::Depth32Float;

/// Configuration options for the `wgpu` VRM renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuOptions {
    /// MSAA sample count (`1` or `4`).
    pub msaa_samples: u32,
    /// Optional cap for uploaded GPU texture dimensions (`64..=8192`).
    pub max_texture_dimension: Option<u32>,
}

impl Default for GpuOptions {
    fn default() -> Self {
        Self {
            msaa_samples: 1,
            max_texture_dimension: None,
        }
    }
}

impl GpuOptions {
    /// Sets the optional GPU texture dimension cap (`64..=8192`).
    pub fn with_max_texture_dimension(mut self, max_texture_dimension: Option<u32>) -> Self {
        self.max_texture_dimension = max_texture_dimension;
        self
    }

    fn validate(self) -> Result<()> {
        if !matches!(self.msaa_samples, 1 | 4) {
            return Err(Error::Invalid("GPU MSAA sample count must be 1 or 4"));
        }
        if let Some(dim) = self.max_texture_dimension
            && !(64..=8192).contains(&dim)
        {
            return Err(Error::Invalid(
                "GPU max texture dimension must be in 64..=8192",
            ));
        }
        Ok(())
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CameraUniform {
    view_proj: [f32; 16],
    view: [f32; 16],
    camera_pos: [f32; 4],
    light_dir: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialUniform {
    base_color_factor: [f32; 4],
    shade_color_and_shift: [f32; 4],
    rim_color_and_power: [f32; 4],
    emissive_and_rim_lift: [f32; 4],
    matcap_and_rim_mix: [f32; 4],
    outline_color_and_width: [f32; 4],
    base_uv_xform: [f32; 4],
    shade_uv_xform: [f32; 4],
    emissive_uv_xform: [f32; 4],
    outline_uv_xform: [f32; 4],
    uv_rotations: [f32; 4],
    params: [f32; 4],
    flags: [u32; 4],
}

struct MaterialBindGroups {
    main: BindGroup,
    outline: Option<BindGroup>,
}

struct Target {
    color_texture: Texture,
    color_view: TextureView,
    msaa_color_view: Option<TextureView>,
    depth_view: TextureView,
    size: Extent3d,
    msaa_samples: u32,
}

impl Target {
    fn new(device: &Device, width: u32, height: u32, msaa_samples: u32) -> Result<Self> {
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return Err(Error::Invalid("GPU render dimensions must be in 1..=4096"));
        }
        let size = Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let color_texture = device.create_texture(&TextureDescriptor {
            label: Some("VRM color output"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: OUTPUT_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color_texture.create_view(&TextureViewDescriptor::default());
        let msaa_color_view = if msaa_samples > 1 {
            let tex = device.create_texture(&TextureDescriptor {
                label: Some("VRM MSAA color"),
                size,
                mip_level_count: 1,
                sample_count: msaa_samples,
                dimension: TextureDimension::D2,
                format: OUTPUT_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            Some(tex.create_view(&TextureViewDescriptor::default()))
        } else {
            None
        };
        let depth_texture = device.create_texture(&TextureDescriptor {
            label: Some("VRM depth"),
            size,
            mip_level_count: 1,
            sample_count: msaa_samples,
            dimension: TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_texture.create_view(&TextureViewDescriptor::default());
        Ok(Self {
            color_texture,
            color_view,
            msaa_color_view,
            depth_view,
            size,
            msaa_samples,
        })
    }
}

struct CullPipelines {
    cull_back: RenderPipeline,
    cull_front: RenderPipeline,
    cull_none: RenderPipeline,
}

impl CullPipelines {
    fn new(mut make: impl FnMut(Option<Face>) -> RenderPipeline) -> Self {
        Self {
            cull_back: make(Some(Face::Back)),
            cull_front: make(Some(Face::Front)),
            cull_none: make(None),
        }
    }

    fn get(&self, double_sided: bool, cull_front: bool) -> &RenderPipeline {
        if double_sided {
            &self.cull_none
        } else if cull_front {
            &self.cull_front
        } else {
            &self.cull_back
        }
    }
}

struct DrawCall {
    index_range: Range<u32>,
    base_vertex: i32,
    material_idx: usize,
    double_sided: bool,
    cull_front: bool,
    z_write: bool,
    render_queue: i32,
    has_outline: bool,
}

/// GPU-accelerated MToon renderer for a loaded [`VrmModel`].
pub struct GpuVrmAvatar {
    model: VrmModel,
    device: Device,
    queue: Queue,
    target: Target,
    camera_buffer: Buffer,
    camera_bind_group: BindGroup,
    materials: Vec<MaterialBindGroups>,
    default_material: MaterialBindGroups,
    opaque_pipelines: CullPipelines,
    blend_zwrite_pipelines: CullPipelines,
    blend_nozwrite_pipelines: CullPipelines,
    outline_pipeline: RenderPipeline,
    vertex_buffer: Buffer,
    index_buffer: Buffer,
    vertex_capacity: usize,
    index_capacity: usize,
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    draws: Vec<DrawCall>,
    opaque_order: Vec<usize>,
    blend_order: Vec<usize>,
    max_texture_dimension: Option<u32>,
}

impl GpuVrmAvatar {
    pub fn new(
        model: VrmModel,
        device: &Device,
        queue: &Queue,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        Self::new_with_options(model, device, queue, width, height, GpuOptions::default())
    }

    /// Creates a headless GPU device/queue and initializes [`GpuVrmAvatar`].
    pub fn new_headless(
        model: VrmModel,
        width: u32,
        height: u32,
        options: GpuOptions,
    ) -> Result<(Self, Device, Queue)> {
        let instance = Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            compatible_surface: None,
            ..Default::default()
        }))
        .map_err(|_| Error::Invalid("no compatible GPU adapter"))?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default()))
                .map_err(|_| Error::Invalid("failed to create GPU device"))?;
        let avatar = Self::new_with_options(model, &device, &queue, width, height, options)?;
        Ok((avatar, device, queue))
    }

    pub fn new_with_options(
        mut model: VrmModel,
        device: &Device,
        queue: &Queue,
        width: u32,
        height: u32,
        options: GpuOptions,
    ) -> Result<Self> {
        options.validate()?;
        let target = Target::new(device, width, height, options.msaa_samples)?;

        let camera_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("VRM camera layout"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX_FRAGMENT,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let material_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("VRM material layout"),
            entries: &[
                tex_entry(0, ShaderStages::FRAGMENT),
                samp_entry(1, ShaderStages::FRAGMENT),
                tex_entry(2, ShaderStages::FRAGMENT),
                samp_entry(3, ShaderStages::FRAGMENT),
                tex_entry(4, ShaderStages::FRAGMENT),
                samp_entry(5, ShaderStages::FRAGMENT),
                tex_entry(6, ShaderStages::FRAGMENT),
                samp_entry(7, ShaderStages::FRAGMENT),
                BindGroupLayoutEntry {
                    binding: 8,
                    visibility: ShaderStages::VERTEX_FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                tex_entry(9, ShaderStages::VERTEX),
                samp_entry(10, ShaderStages::VERTEX),
            ],
        });

        let camera_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("VRM camera uniform"),
            size: std::mem::size_of::<CameraUniform>() as BufferAddress,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_bind_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("VRM camera bind group"),
            layout: &camera_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: camera_buffer.as_entire_binding(),
            }],
        });

        let white_view = upload_solid_texture(device, queue, [255, 255, 255, 255], "VRM white");
        let black_view = upload_solid_texture(device, queue, [0, 0, 0, 255], "VRM black");

        let samplers = [
            create_sampler(device, WrapMode::Repeat, WrapMode::Repeat),
            create_sampler(device, WrapMode::Repeat, WrapMode::ClampToEdge),
            create_sampler(device, WrapMode::Repeat, WrapMode::MirroredRepeat),
            create_sampler(device, WrapMode::ClampToEdge, WrapMode::Repeat),
            create_sampler(device, WrapMode::ClampToEdge, WrapMode::ClampToEdge),
            create_sampler(device, WrapMode::ClampToEdge, WrapMode::MirroredRepeat),
            create_sampler(device, WrapMode::MirroredRepeat, WrapMode::Repeat),
            create_sampler(device, WrapMode::MirroredRepeat, WrapMode::ClampToEdge),
            create_sampler(device, WrapMode::MirroredRepeat, WrapMode::MirroredRepeat),
        ];
        let wrap_idx = |w: WrapMode| match w {
            WrapMode::Repeat => 0,
            WrapMode::ClampToEdge => 1,
            WrapMode::MirroredRepeat => 2,
        };
        let pick_sampler =
            |ws: WrapMode, wt: WrapMode| -> &Sampler { &samplers[wrap_idx(ws) * 3 + wrap_idx(wt)] };

        let referenced = model.referenced_image_indices();
        let uploaded_images: Vec<Option<TextureView>> = model
            .images
            .iter()
            .enumerate()
            .map(|(i, img)| {
                if !referenced.get(i).copied().unwrap_or(false) || img.rgba.is_empty() {
                    return None;
                }
                let view = upload_srgb_texture_with_mips(
                    device,
                    queue,
                    img,
                    i,
                    options.max_texture_dimension,
                );
                // Flush staging memory per texture so peak commit does not scale with atlas count.
                let sub = queue.submit([]);
                let _ = device.poll(PollType::wait_for(sub));
                Some(view)
            })
            .collect();

        let create_mat_bind = |mat: &VrmMaterial| -> MaterialBindGroups {
            let (base_view, base_samp) = resolve_mat_tex(
                &model,
                &uploaded_images,
                pick_sampler,
                &samplers[0],
                mat.base_color_texture,
                &white_view,
            );
            let (shade_view, shade_samp) = resolve_mat_tex(
                &model,
                &uploaded_images,
                pick_sampler,
                &samplers[0],
                mat.shade_texture.or(mat.base_color_texture),
                &white_view,
            );
            let (matcap_view, matcap_samp) = resolve_mat_tex(
                &model,
                &uploaded_images,
                pick_sampler,
                &samplers[0],
                mat.matcap_texture,
                &black_view,
            );
            let (emissive_view, emissive_samp) = resolve_mat_tex(
                &model,
                &uploaded_images,
                pick_sampler,
                &samplers[0],
                mat.emissive_texture,
                &black_view,
            );
            let (outline_view, outline_samp) = resolve_mat_tex(
                &model,
                &uploaded_images,
                pick_sampler,
                &samplers[0],
                mat.outline_width_texture,
                &white_view,
            );

            let mut uniform = build_material_uniform(mat, false);
            let main_buf = device.create_buffer(&BufferDescriptor {
                label: Some("VRM material uniform"),
                size: std::mem::size_of::<MaterialUniform>() as BufferAddress,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&main_buf, 0, bytes_of(&uniform));
            let main = create_mat_bg(
                device,
                &material_layout,
                base_view,
                base_samp,
                shade_view,
                shade_samp,
                matcap_view,
                matcap_samp,
                emissive_view,
                emissive_samp,
                outline_view,
                outline_samp,
                &main_buf,
            );

            let outline = if mat.outline_width_mode != OutlineWidthMode::None
                && mat.outline_width > 1e-6
                && mat.alpha_mode != AlphaMode::Blend
            {
                uniform.flags[3] = 1;
                let out_buf = device.create_buffer(&BufferDescriptor {
                    label: Some("VRM outline uniform"),
                    size: std::mem::size_of::<MaterialUniform>() as BufferAddress,
                    usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                queue.write_buffer(&out_buf, 0, bytes_of(&uniform));
                Some(create_mat_bg(
                    device,
                    &material_layout,
                    base_view,
                    base_samp,
                    shade_view,
                    shade_samp,
                    matcap_view,
                    matcap_samp,
                    emissive_view,
                    emissive_samp,
                    outline_view,
                    outline_samp,
                    &out_buf,
                ))
            } else {
                None
            };

            MaterialBindGroups { main, outline }
        };

        let materials: Vec<MaterialBindGroups> =
            model.materials.iter().map(create_mat_bind).collect();
        let default_material = create_mat_bind(&VrmMaterial::default());
        model.release_cpu_images();

        let shader = device.create_shader_module(include_wgsl!("vrm_mtoon.wgsl"));
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("VRM MToon pipeline layout"),
            bind_group_layouts: &[&camera_layout, &material_layout],
            push_constant_ranges: &[],
        });

        let samples = options.msaa_samples;
        let opaque_pipelines = CullPipelines::new(|cull| {
            make_pipeline(
                device,
                &pipeline_layout,
                &shader,
                cull,
                false,
                true,
                samples,
            )
        });
        let blend_zwrite_pipelines = CullPipelines::new(|cull| {
            make_pipeline(device, &pipeline_layout, &shader, cull, true, true, samples)
        });
        let blend_nozwrite_pipelines = CullPipelines::new(|cull| {
            make_pipeline(
                device,
                &pipeline_layout,
                &shader,
                cull,
                true,
                false,
                samples,
            )
        });
        let outline_pipeline = make_pipeline(
            device,
            &pipeline_layout,
            &shader,
            Some(Face::Front),
            false,
            true,
            samples,
        );

        let initial_verts = 4096usize;
        let initial_inds = 8192usize;
        let vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("VRM vertices"),
            size: (initial_verts * std::mem::size_of::<Vertex>()) as BufferAddress,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let index_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("VRM indices"),
            size: (initial_inds * std::mem::size_of::<u32>()) as BufferAddress,
            usage: BufferUsages::INDEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Ok(Self {
            model,
            device: device.clone(),
            queue: queue.clone(),
            target,
            camera_buffer,
            camera_bind_group,
            materials,
            default_material,
            opaque_pipelines,
            blend_zwrite_pipelines,
            blend_nozwrite_pipelines,
            outline_pipeline,
            vertex_buffer,
            index_buffer,
            vertex_capacity: initial_verts,
            index_capacity: initial_inds,
            vertices: Vec::new(),
            indices: Vec::new(),
            draws: Vec::new(),
            opaque_order: Vec::new(),
            blend_order: Vec::new(),
            max_texture_dimension: options.max_texture_dimension,
        })
    }

    pub fn model(&self) -> &VrmModel {
        &self.model
    }

    pub fn options(&self) -> GpuOptions {
        GpuOptions {
            msaa_samples: self.target.msaa_samples,
            max_texture_dimension: self.max_texture_dimension,
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        if self.target.size.width != width || self.target.size.height != height {
            self.target = Target::new(&self.device, width, height, self.target.msaa_samples)?;
        }
        Ok(())
    }

    pub fn texture(&self) -> &Texture {
        &self.target.color_texture
    }

    pub fn texture_view(&self) -> &TextureView {
        &self.target.color_view
    }

    pub fn render(&mut self, rig: &RigState, framing: VrmFraming) -> Result<SubmissionIndex> {
        let width = self.target.size.width;
        let height = self.target.size.height;
        let aspect = (width.max(1) as f32) / (height.max(1) as f32);
        let cam = rig.compute_camera(&self.model, framing, width, height);
        let light_dir = Vec3::new(0.32, 0.55, 0.77).normalize_or(Vec3::Z);
        let cam_uniform = CameraUniform {
            view_proj: cam.view_proj.to_cols_array(),
            view: cam.view.to_cols_array(),
            camera_pos: [cam.eye.x, cam.eye.y, cam.eye.z, 1.0],
            light_dir: [light_dir.x, light_dir.y, light_dir.z, aspect],
        };
        self.queue
            .write_buffer(&self.camera_buffer, 0, bytes_of(&cam_uniform));

        self.vertices.clear();
        self.indices.clear();
        self.draws.clear();
        self.opaque_order.clear();
        self.blend_order.clear();

        let default_mat = VrmMaterial::default();
        for prim in &rig.deformed_primitives {
            if prim.indices.len() < 3 || prim.positions.is_empty() {
                continue;
            }
            let base_vertex = i32::try_from(self.vertices.len())
                .map_err(|_| Error::LimitExceeded("GPU vertex offset overflow"))?;
            let index_start = self.indices.len() as u32;

            self.vertices.extend(
                prim.positions
                    .iter()
                    .zip(prim.normals.iter())
                    .zip(prim.uvs.iter())
                    .map(|((&p, &n), &uv)| Vertex {
                        position: p,
                        normal: n,
                        uv,
                    }),
            );
            self.indices.extend_from_slice(&prim.indices);
            let index_end = self.indices.len() as u32;

            let mat_idx = prim.material.unwrap_or(usize::MAX);
            let mat = self.model.materials.get(mat_idx).unwrap_or(&default_mat);
            let has_outline = self
                .materials
                .get(mat_idx)
                .is_some_and(|m| m.outline.is_some());

            let draw_idx = self.draws.len();
            self.draws.push(DrawCall {
                index_range: index_start..index_end,
                base_vertex,
                material_idx: mat_idx,
                double_sided: mat.double_sided,
                cull_front: mat.cull_front,
                z_write: mat.z_write,
                render_queue: mat.render_queue,
                has_outline,
            });
            if mat.alpha_mode == AlphaMode::Blend {
                self.blend_order.push(draw_idx);
            } else {
                self.opaque_order.push(draw_idx);
            }
        }

        self.blend_order
            .sort_by_key(|&i| (self.draws[i].render_queue, i));

        if self.vertices.len() > self.vertex_capacity {
            self.vertex_capacity = self.vertices.len().next_power_of_two();
            self.vertex_buffer = self.device.create_buffer(&BufferDescriptor {
                label: Some("VRM vertices"),
                size: (self.vertex_capacity * std::mem::size_of::<Vertex>()) as BufferAddress,
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        if self.indices.len() > self.index_capacity {
            self.index_capacity = self.indices.len().next_power_of_two();
            self.index_buffer = self.device.create_buffer(&BufferDescriptor {
                label: Some("VRM indices"),
                size: (self.index_capacity * std::mem::size_of::<u32>()) as BufferAddress,
                usage: BufferUsages::INDEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }

        if !self.vertices.is_empty() {
            self.queue
                .write_buffer(&self.vertex_buffer, 0, cast_slice(&self.vertices));
        }
        if !self.indices.is_empty() {
            self.queue
                .write_buffer(&self.index_buffer, 0, cast_slice(&self.indices));
        }

        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("VRM MToon render"),
            });
        {
            let (color_view, resolve_target) = match &self.target.msaa_color_view {
                Some(msaa) => (msaa, Some(&self.target.color_view)),
                None => (&self.target.color_view, None),
            };
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("VRM MToon pass"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &self.target.depth_view,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.0),
                        store: StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });

            if !self.draws.is_empty() {
                pass.set_bind_group(0, &self.camera_bind_group, &[]);
                pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
                pass.set_index_buffer(self.index_buffer.slice(..), IndexFormat::Uint32);

                // 1. Opaque and Mask primitives
                for &idx in &self.opaque_order {
                    let draw = &self.draws[idx];
                    let mat_bg = self
                        .materials
                        .get(draw.material_idx)
                        .unwrap_or(&self.default_material);
                    let pipe = self
                        .opaque_pipelines
                        .get(draw.double_sided, draw.cull_front);
                    pass.set_pipeline(pipe);
                    pass.set_bind_group(1, &mat_bg.main, &[]);
                    pass.draw_indexed(draw.index_range.clone(), draw.base_vertex, 0..1);
                }

                // 2. Outlines for Opaque/Mask primitives
                pass.set_pipeline(&self.outline_pipeline);
                for &idx in &self.opaque_order {
                    let draw = &self.draws[idx];
                    if !draw.has_outline {
                        continue;
                    }
                    if let Some(mat_bg) = self.materials.get(draw.material_idx)
                        && let Some(out_bg) = &mat_bg.outline
                    {
                        pass.set_bind_group(1, out_bg, &[]);
                        pass.draw_indexed(draw.index_range.clone(), draw.base_vertex, 0..1);
                    }
                }

                // 3. Alpha-blended primitives sorted by renderQueue ascending
                for &idx in &self.blend_order {
                    let draw = &self.draws[idx];
                    let mat_bg = self
                        .materials
                        .get(draw.material_idx)
                        .unwrap_or(&self.default_material);
                    let pipes = if draw.z_write {
                        &self.blend_zwrite_pipelines
                    } else {
                        &self.blend_nozwrite_pipelines
                    };
                    let pipe = pipes.get(draw.double_sided, draw.cull_front);
                    pass.set_pipeline(pipe);
                    pass.set_bind_group(1, &mat_bg.main, &[]);
                    pass.draw_indexed(draw.index_range.clone(), draw.base_vertex, 0..1);
                }
            }
        }

        Ok(self.queue.submit([encoder.finish()]))
    }
}

fn resolve_mat_tex<'a>(
    model: &VrmModel,
    uploaded_images: &'a [Option<TextureView>],
    pick_sampler: impl Fn(WrapMode, WrapMode) -> &'a Sampler,
    default_sampler: &'a Sampler,
    tex_ref: Option<crate::loader::TextureRef>,
    fallback: &'a TextureView,
) -> (&'a TextureView, &'a Sampler) {
    if let Some(tr) = tex_ref
        && let Some(t) = model.textures.get(tr.texture_index)
        && let Some(Some(view)) = uploaded_images.get(t.image_index)
    {
        return (view, pick_sampler(t.wrap_s, t.wrap_t));
    }
    (fallback, default_sampler)
}

fn tex_entry(binding: u32, visibility: ShaderStages) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn samp_entry(binding: u32, visibility: ShaderStages) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Sampler(SamplerBindingType::Filtering),
        count: None,
    }
}

fn build_material_uniform(mat: &VrmMaterial, is_outline: bool) -> MaterialUniform {
    let base_tr = mat.base_color_texture.unwrap_or_default();
    let shade_tr = mat
        .shade_texture
        .or(mat.base_color_texture)
        .unwrap_or_default();
    let emissive_tr = mat
        .emissive_texture
        .or(mat.base_color_texture)
        .unwrap_or_default();
    let outline_tr = mat
        .outline_width_texture
        .or(mat.base_color_texture)
        .unwrap_or_default();
    let alpha_mode = match mat.alpha_mode {
        AlphaMode::Opaque => 0,
        AlphaMode::Mask => 1,
        AlphaMode::Blend => 2,
    };
    let outline_mode = match mat.outline_width_mode {
        OutlineWidthMode::None => 0,
        OutlineWidthMode::World => 1,
        OutlineWidthMode::Screen => 2,
    };
    let out_mix = match mat.outline_color_mode {
        OutlineColorMode::Fixed => 0.0,
        OutlineColorMode::MixedLighting => mat.outline_lighting_mix,
    };

    MaterialUniform {
        base_color_factor: mat.base_color_factor,
        shade_color_and_shift: [
            mat.shade_color[0],
            mat.shade_color[1],
            mat.shade_color[2],
            mat.shade_shift,
        ],
        rim_color_and_power: [
            mat.rim_color[0],
            mat.rim_color[1],
            mat.rim_color[2],
            mat.rim_fresnel_power,
        ],
        emissive_and_rim_lift: [
            mat.emissive_factor[0],
            mat.emissive_factor[1],
            mat.emissive_factor[2],
            mat.rim_lift,
        ],
        matcap_and_rim_mix: [
            mat.matcap_factor[0],
            mat.matcap_factor[1],
            mat.matcap_factor[2],
            mat.rim_lighting_mix,
        ],
        outline_color_and_width: [
            mat.outline_color[0],
            mat.outline_color[1],
            mat.outline_color[2],
            mat.outline_width,
        ],
        base_uv_xform: [
            base_tr.uv_offset[0],
            base_tr.uv_offset[1],
            base_tr.uv_scale[0],
            base_tr.uv_scale[1],
        ],
        shade_uv_xform: [
            shade_tr.uv_offset[0],
            shade_tr.uv_offset[1],
            shade_tr.uv_scale[0],
            shade_tr.uv_scale[1],
        ],
        emissive_uv_xform: [
            emissive_tr.uv_offset[0],
            emissive_tr.uv_offset[1],
            emissive_tr.uv_scale[0],
            emissive_tr.uv_scale[1],
        ],
        outline_uv_xform: [
            outline_tr.uv_offset[0],
            outline_tr.uv_offset[1],
            outline_tr.uv_scale[0],
            outline_tr.uv_scale[1],
        ],
        uv_rotations: [
            base_tr.uv_rotation,
            shade_tr.uv_rotation,
            emissive_tr.uv_rotation,
            outline_tr.uv_rotation,
        ],
        params: [mat.shade_toony, mat.alpha_cutoff, out_mix, 0.0],
        flags: [
            alpha_mode,
            u32::from(mat.unlit),
            outline_mode,
            u32::from(is_outline),
        ],
    }
}

#[allow(clippy::too_many_arguments)]
fn create_mat_bg(
    device: &Device,
    layout: &BindGroupLayout,
    base_view: &TextureView,
    base_samp: &Sampler,
    shade_view: &TextureView,
    shade_samp: &Sampler,
    matcap_view: &TextureView,
    matcap_samp: &Sampler,
    emissive_view: &TextureView,
    emissive_samp: &Sampler,
    outline_view: &TextureView,
    outline_samp: &Sampler,
    uniform_buf: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("VRM material bind group"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(base_view),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Sampler(base_samp),
            },
            BindGroupEntry {
                binding: 2,
                resource: BindingResource::TextureView(shade_view),
            },
            BindGroupEntry {
                binding: 3,
                resource: BindingResource::Sampler(shade_samp),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::TextureView(matcap_view),
            },
            BindGroupEntry {
                binding: 5,
                resource: BindingResource::Sampler(matcap_samp),
            },
            BindGroupEntry {
                binding: 6,
                resource: BindingResource::TextureView(emissive_view),
            },
            BindGroupEntry {
                binding: 7,
                resource: BindingResource::Sampler(emissive_samp),
            },
            BindGroupEntry {
                binding: 8,
                resource: uniform_buf.as_entire_binding(),
            },
            BindGroupEntry {
                binding: 9,
                resource: BindingResource::TextureView(outline_view),
            },
            BindGroupEntry {
                binding: 10,
                resource: BindingResource::Sampler(outline_samp),
            },
        ],
    })
}

fn create_sampler(device: &Device, wrap_s: WrapMode, wrap_t: WrapMode) -> Sampler {
    let to_addr = |w: WrapMode| match w {
        WrapMode::Repeat => AddressMode::Repeat,
        WrapMode::ClampToEdge => AddressMode::ClampToEdge,
        WrapMode::MirroredRepeat => AddressMode::MirrorRepeat,
    };
    device.create_sampler(&SamplerDescriptor {
        label: Some("VRM texture sampler"),
        address_mode_u: to_addr(wrap_s),
        address_mode_v: to_addr(wrap_t),
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: FilterMode::Linear,
        ..Default::default()
    })
}

fn upload_solid_texture(device: &Device, queue: &Queue, rgba: [u8; 4], label: &str) -> TextureView {
    let tex = device.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8UnormSrgb,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        &rgba,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    tex.create_view(&TextureViewDescriptor::default())
}

fn upload_srgb_texture_with_mips(
    device: &Device,
    queue: &Queue,
    img: &VrmImage,
    index: usize,
    max_dimension: Option<u32>,
) -> TextureView {
    let mut cur_w = img.width;
    let mut cur_h = img.height;
    let mut cur_data: Cow<'_, [u8]> = Cow::Borrowed(img.rgba.as_slice());

    if let Some(cap) = max_dimension {
        while cur_w.max(cur_h) > cap && (cur_w > 1 || cur_h > 1) {
            let next_w = (cur_w / 2).max(1);
            let next_h = (cur_h / 2).max(1);
            cur_data = Cow::Owned(downsample_rgba(&cur_data, cur_w, cur_h, next_w, next_h));
            cur_w = next_w;
            cur_h = next_h;
        }
    }

    let mip_levels = (cur_w.max(cur_h).ilog2() + 1).max(1);
    let tex = device.create_texture(&TextureDescriptor {
        label: Some(&format!("VRM image {index}")),
        size: Extent3d {
            width: cur_w,
            height: cur_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: mip_levels,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8UnormSrgb,
        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        view_formats: &[],
    });

    for level in 0..mip_levels {
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &tex,
                mip_level: level,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &cur_data,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(cur_w * 4),
                rows_per_image: Some(cur_h),
            },
            Extent3d {
                width: cur_w,
                height: cur_h,
                depth_or_array_layers: 1,
            },
        );
        if level + 1 < mip_levels {
            let next_w = (cur_w / 2).max(1);
            let next_h = (cur_h / 2).max(1);
            cur_data = Cow::Owned(downsample_rgba(&cur_data, cur_w, cur_h, next_w, next_h));
            cur_w = next_w;
            cur_h = next_h;
        }
    }

    tex.create_view(&TextureViewDescriptor::default())
}

fn downsample_rgba(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((dst_w * dst_h * 4) as usize);
    for y in 0..dst_h {
        let sy0 = (y * 2).min(src_h - 1);
        let sy1 = (sy0 + 1).min(src_h - 1);
        for x in 0..dst_w {
            let sx0 = (x * 2).min(src_w - 1);
            let sx1 = (sx0 + 1).min(src_w - 1);
            let offsets = [
                ((sy0 * src_w + sx0) * 4) as usize,
                ((sy0 * src_w + sx1) * 4) as usize,
                ((sy1 * src_w + sx0) * 4) as usize,
                ((sy1 * src_w + sx1) * 4) as usize,
            ];
            for ch in 0..4 {
                let sum: u16 = offsets.iter().map(|&o| u16::from(src[o + ch])).sum();
                out.push(((sum + 2) / 4) as u8);
            }
        }
    }
    out
}

fn make_pipeline(
    device: &Device,
    layout: &PipelineLayout,
    shader: &ShaderModule,
    cull_mode: Option<Face>,
    blended: bool,
    depth_write_enabled: bool,
    sample_count: u32,
) -> RenderPipeline {
    let blend = if blended {
        Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING)
    } else {
        None
    };
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("VRM MToon pipeline"),
        layout: Some(layout),
        vertex: VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[VertexBufferLayout {
                array_stride: std::mem::size_of::<Vertex>() as BufferAddress,
                step_mode: VertexStepMode::Vertex,
                attributes: &[
                    VertexAttribute {
                        offset: 0,
                        shader_location: 0,
                        format: VertexFormat::Float32x3,
                    },
                    VertexAttribute {
                        offset: 12,
                        shader_location: 1,
                        format: VertexFormat::Float32x3,
                    },
                    VertexAttribute {
                        offset: 24,
                        shader_location: 2,
                        format: VertexFormat::Float32x2,
                    },
                ],
            }],
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: FrontFace::Ccw,
            cull_mode,
            unclipped_depth: false,
            polygon_mode: PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: Some(DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled,
            depth_compare: CompareFunction::LessEqual,
            stencil: StencilState::default(),
            bias: DepthBiasState::default(),
        }),
        multisample: MultisampleState {
            count: sample_count,
            mask: !0,
            alpha_to_coverage_enabled: false,
        },
        fragment: Some(FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format: OUTPUT_FORMAT,
                blend,
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::GpuOptions;

    #[test]
    fn validates_gpu_options_max_texture_dimension() {
        assert!(GpuOptions::default().validate().is_ok());
        assert!(
            GpuOptions::default()
                .with_max_texture_dimension(Some(2048))
                .validate()
                .is_ok()
        );
        assert!(
            GpuOptions::default()
                .with_max_texture_dimension(Some(32))
                .validate()
                .is_err()
        );
        assert!(
            GpuOptions::default()
                .with_max_texture_dimension(Some(16384))
                .validate()
                .is_err()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn metal_backend_is_compiled_on_macos() {
        assert!(wgpu::Instance::enabled_backend_features().contains(wgpu::Backends::METAL));
    }
}
