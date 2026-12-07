//! Host-owned, transparent GPU rendering. The host supplies a wgpu device
//! and receives a GPU texture that can be sampled without a CPU readback.

use std::borrow::Cow;
use std::ops::Range;

use bytemuck::{Pod, Zeroable, cast_slice};
use wgpu::*;

use crate::core::{Mesh, Model};
use crate::raster::Texture as Atlas;
use crate::{Error, Live2dModel, Result};

pub const OUTPUT_FORMAT: TextureFormat = TextureFormat::Bgra8Unorm;
const MASK_FORMAT: TextureFormat = TextureFormat::R8Unorm;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Vertex {
    position: [f32; 2],
    uv: [f32; 2],
    multiply: [f32; 4],
    screen: [f32; 4],
}

struct Draw {
    range: Range<u32>,
    base_vertex: i32,
    texture: usize,
    blend: usize,
}

struct Target {
    texture: Texture,
    view: TextureView,
    working: TextureView,
    finish_source: BindGroup,
    mask: TextureView,
    clipping: BindGroup,
    size: Extent3d,
}

/// A Live2D model with uploaded mipmapped textures and reusable frame surfaces.
pub struct GpuAvatar {
    model: Model,
    device: Device,
    queue: Queue,
    atlases: Vec<BindGroup>,
    target: Target,
    mask_layout: BindGroupLayout,
    mask_pipeline: RenderPipeline,
    finish_pipeline: RenderPipeline,
    plain: [RenderPipeline; 3],
    clipped: [RenderPipeline; 3],
    vertices: Vec<Vertex>,
    indices: Vec<u16>,
    draws: Vec<Draw>,
    order: Vec<usize>,
    vertex_buffer: Buffer,
    index_buffer: Buffer,
}

impl GpuAvatar {
    /// Moves a loaded model to the supplied GPU device. The device and queue
    /// must be from the same adapter request.
    pub fn new(
        model: Live2dModel,
        device: &Device,
        queue: &Queue,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let Live2dModel {
            model, textures, ..
        } = model;
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("Live2D atlas"),
            entries: &[
                texture_binding(0, true),
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let mask_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("Live2D clipping"),
            entries: &[texture_binding(0, false)],
        });
        let target = Target::new(device, &mask_layout, width, height)?;
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("Live2D atlas sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            ..Default::default()
        });
        let atlases = textures
            .iter()
            .map(|texture| upload_atlas(device, queue, &layout, &sampler, texture))
            .collect::<Result<_>>()?;
        let shader = device.create_shader_module(include_wgsl!("live2d.wgsl"));
        let plain_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("Live2D atlas pipeline layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let clipped_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("Live2D clipped pipeline layout"),
            bind_group_layouts: &[&layout, &mask_layout],
            push_constant_ranges: &[],
        });
        let mask_pipeline = pipeline(
            device,
            &plain_layout,
            &shader,
            "mask",
            MASK_FORMAT,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
        );
        let finish_pipeline = finish_pipeline(device, &mask_layout, &shader);
        let plain = std::array::from_fn(|mode| {
            pipeline(
                device,
                &plain_layout,
                &shader,
                "plain",
                OUTPUT_FORMAT,
                blend(mode),
            )
        });
        let clipped = std::array::from_fn(|mode| {
            pipeline(
                device,
                &clipped_layout,
                &shader,
                "clipped",
                OUTPUT_FORMAT,
                blend(mode),
            )
        });
        Ok(Self {
            model,
            device: device.clone(),
            queue: queue.clone(),
            atlases,
            target,
            mask_layout,
            mask_pipeline,
            finish_pipeline,
            plain,
            clipped,
            vertices: Vec::new(),
            indices: Vec::new(),
            draws: Vec::new(),
            order: Vec::new(),
            vertex_buffer: mesh_buffer(device, 4096, BufferUsages::VERTEX),
            index_buffer: mesh_buffer(device, 4096, BufferUsages::INDEX),
        })
    }

    pub fn set_parameter(&mut self, name: &str, value: f32) -> Result<bool> {
        self.model.set_parameter(name, value)
    }

    /// Returns the authored default for each model parameter.
    pub fn default_pose(&self) -> crate::animation::ParameterPose {
        self.model.default_pose()
    }

    /// Applies a complete parameter pose and updates the model once.
    pub fn apply_pose(&mut self, pose: &crate::animation::ParameterPose) -> Result<bool> {
        self.model
            .set_parameters(pose.iter().map(|(name, &value)| (name.as_str(), value)))
    }

    /// Returns the authored defaults for every parameter and part.
    pub fn default_model_pose(&self) -> crate::animation::ModelPose {
        self.model.default_model_pose()
    }

    /// Applies parameters and part opacities in one Core update.
    pub fn apply_model_pose(&mut self, pose: &crate::animation::ModelPose) -> Result<bool> {
        self.model.apply_model_pose(pose)
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        if self.target.size.width != width || self.target.size.height != height {
            self.target = Target::new(&self.device, &self.mask_layout, width, height)?;
        }
        Ok(())
    }

    /// The premultiplied transparent frame on the GPU. Subsequent renders use
    /// the same texture until a resize replaces it.
    pub fn texture(&self) -> &Texture {
        &self.target.texture
    }

    pub fn texture_view(&self) -> &TextureView {
        &self.target.view
    }

    /// Submits the current pose. Work using its texture can be submitted to
    /// the same queue immediately, in order, without waiting on the CPU.
    pub fn render(&mut self) -> Result<SubmissionIndex> {
        let canvas = self.model.canvas()?;
        let meshes = self.model.meshes()?;
        let width = self.target.size.width as f32;
        let height = self.target.size.height as f32;
        let scale = (width / canvas.size.x).min(height / canvas.size.y);
        let unit = canvas.pixels_per_unit * scale;
        let origin_x = (canvas.origin.x - canvas.size.x * 0.5) * scale;
        let origin_y = (canvas.size.y * 0.5 - canvas.origin.y) * scale;

        self.vertices.clear();
        self.indices.clear();
        self.draws.clear();
        self.order.clear();
        for (index, mesh) in meshes.iter().enumerate() {
            let draw = draw_info(
                mesh,
                self.vertices.len(),
                self.indices.len(),
                self.atlases.len(),
                meshes.len(),
            )?;
            self.vertices
                .extend(mesh.positions.iter().zip(mesh.uvs).map(|(p, uv)| Vertex {
                    position: [
                        (origin_x + p.x * unit) * 2.0 / width,
                        (origin_y + p.y * unit) * 2.0 / height,
                    ],
                    uv: [uv.x, 1.0 - uv.y],
                    multiply: [
                        mesh.multiply[0],
                        mesh.multiply[1],
                        mesh.multiply[2],
                        mesh.opacity.clamp(0.0, 1.0),
                    ],
                    screen: [
                        mesh.screen[0],
                        mesh.screen[1],
                        mesh.screen[2],
                        f32::from(mesh.flags & 8 != 0),
                    ],
                }));
            self.indices.extend_from_slice(mesh.indices);
            self.draws.push(draw);
            if mesh.visible && mesh.opacity > 0.0 && !mesh.indices.is_empty() {
                self.order.push(index);
            }
        }
        self.order
            .sort_unstable_by_key(|&index| (meshes[index].order, index));
        upload_mesh(
            &self.device,
            &self.queue,
            &mut self.vertex_buffer,
            BufferUsages::VERTEX,
            cast_slice(&self.vertices),
        )?;
        // Queue writes need four-byte alignment; draw ranges exclude padding.
        if !self.indices.len().is_multiple_of(2) {
            self.indices.push(0);
        }
        upload_mesh(
            &self.device,
            &self.queue,
            &mut self.index_buffer,
            BufferUsages::INDEX,
            cast_slice(&self.indices),
        )?;
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("Live2D render"),
            });

        let mut clear = true;
        let mut last_mask = &[][..];
        let mut visible = self.order.as_slice();
        while let Some((&head, _)) = visible.split_first() {
            let masks = meshes[head].masks;
            if !masks.is_empty() && masks != last_mask {
                let mut pass = begin_pass(&mut encoder, &self.target.mask, true);
                self.bind_geometry(&mut pass);
                pass.set_pipeline(&self.mask_pipeline);
                for &index in masks {
                    self.draw(&mut pass, index as usize);
                }
                last_mask = masks;
            }

            let run = visible
                .iter()
                .take_while(|&&index| {
                    let candidate = meshes[index].masks;
                    candidate.is_empty() || candidate == last_mask
                })
                .count();
            let (batch, tail) = visible.split_at(run);
            let mut pass = begin_pass(&mut encoder, &self.target.working, clear);
            self.bind_geometry(&mut pass);
            for &index in batch {
                let draw = &self.draws[index];
                if meshes[index].masks.is_empty() {
                    pass.set_pipeline(&self.plain[draw.blend]);
                } else {
                    pass.set_pipeline(&self.clipped[draw.blend]);
                    pass.set_bind_group(1, &self.target.clipping, &[]);
                }
                self.draw(&mut pass, index);
            }
            clear = false;
            visible = tail;
        }
        if clear {
            drop(begin_pass(&mut encoder, &self.target.working, true));
        }
        {
            let mut pass = begin_pass(&mut encoder, &self.target.view, true);
            pass.set_pipeline(&self.finish_pipeline);
            pass.set_bind_group(0, &self.target.finish_source, &[]);
            pass.draw(0..3, 0..1);
        }
        Ok(self.queue.submit([encoder.finish()]))
    }

    fn bind_geometry(&self, pass: &mut RenderPass<'_>) {
        pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
        pass.set_index_buffer(self.index_buffer.slice(..), IndexFormat::Uint16);
    }

    fn draw(&self, pass: &mut RenderPass<'_>, index: usize) {
        let draw = &self.draws[index];
        if !draw.range.is_empty() {
            pass.set_bind_group(0, &self.atlases[draw.texture], &[]);
            pass.draw_indexed(draw.range.clone(), draw.base_vertex, 0..1);
        }
    }
}

fn draw_info(
    mesh: &Mesh<'_>,
    vertices: usize,
    indices: usize,
    textures: usize,
    meshes: usize,
) -> Result<Draw> {
    if mesh.texture >= textures
        || mesh.flags & 3 > 2
        || !mesh.indices.len().is_multiple_of(3)
        || mesh
            .indices
            .iter()
            .any(|&index| usize::from(index) >= mesh.positions.len())
        || mesh
            .masks
            .iter()
            .any(|&index| index < 0 || index as usize >= meshes)
    {
        return Err(Error::Invalid("invalid Live2D drawable geometry"));
    }
    let base_vertex =
        i32::try_from(vertices).map_err(|_| Error::Invalid("Live2D vertex limit exceeded"))?;
    let end = u32::try_from(indices + mesh.indices.len())
        .map_err(|_| Error::Invalid("Live2D index limit exceeded"))?;
    Ok(Draw {
        range: indices as u32..end,
        base_vertex,
        texture: mesh.texture,
        blend: usize::from(mesh.flags & 3),
    })
}

impl Target {
    fn new(device: &Device, layout: &BindGroupLayout, width: u32, height: u32) -> Result<Self> {
        let limit = device.limits().max_texture_dimension_2d.min(4096);
        if !(1..=limit).contains(&width) || !(1..=limit).contains(&height) {
            return Err(Error::Invalid("unsupported GPU surface dimensions"));
        }
        let size = Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let usages = TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING;
        let texture = texture(
            device,
            size,
            OUTPUT_FORMAT,
            usages | TextureUsages::COPY_SRC,
            1,
        );
        let mask = texture_view(device, size, MASK_FORMAT, usages);
        let clipping = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Live2D clipping"),
            layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&mask),
            }],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        let working = texture_view(device, size, OUTPUT_FORMAT, usages);
        let finish_source = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Live2D composite source"),
            layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&working),
            }],
        });
        Ok(Self {
            texture,
            view,
            working,
            finish_source,
            mask,
            clipping,
            size,
        })
    }
}

fn texture(
    device: &Device,
    size: Extent3d,
    format: TextureFormat,
    usage: TextureUsages,
    mip_level_count: u32,
) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("Live2D texture"),
        size,
        mip_level_count,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn texture_view(
    device: &Device,
    size: Extent3d,
    format: TextureFormat,
    usage: TextureUsages,
) -> TextureView {
    texture(device, size, format, usage, 1).create_view(&TextureViewDescriptor::default())
}

fn texture_binding(binding: u32, filterable: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable },
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn upload_atlas(
    device: &Device,
    queue: &Queue,
    layout: &BindGroupLayout,
    sampler: &Sampler,
    atlas: &Atlas,
) -> Result<BindGroup> {
    let (mut width, mut height, pixels) = atlas.image();
    let limit = device.limits().max_texture_dimension_2d as usize;
    if width.max(height) > limit {
        return Err(Error::Invalid("atlas exceeds the device texture limit"));
    }
    let mut pixels = Cow::Borrowed(pixels);
    let levels = width.max(height).ilog2() + 1;
    let usage = TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING;
    let extent = |width: usize, height: usize| Extent3d {
        width: width as u32,
        height: height as u32,
        depth_or_array_layers: 1,
    };
    let texture = texture(device, extent(width, height), OUTPUT_FORMAT, usage, levels);
    for level in 0..levels {
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            cast_slice(&pixels),
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width as u32 * 4),
                rows_per_image: None,
            },
            extent(width, height),
        );
        if level + 1 < levels {
            let next_width = (width / 2).max(1);
            let next_height = (height / 2).max(1);
            pixels = Cow::Owned(downsample(&pixels, width, height, next_width, next_height));
            width = next_width;
            height = next_height;
        }
    }
    let view = texture.create_view(&TextureViewDescriptor::default());
    Ok(device.create_bind_group(&BindGroupDescriptor {
        label: Some("Live2D atlas"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&view),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Sampler(sampler),
            },
        ],
    }))
}

fn downsample(
    pixels: &[[u8; 4]],
    width: usize,
    height: usize,
    next_width: usize,
    next_height: usize,
) -> Vec<[u8; 4]> {
    let mut output = Vec::with_capacity(next_width * next_height);
    for y in 0..next_height {
        for x in 0..next_width {
            let left = x * width / next_width;
            let right = (x + 1) * width / next_width;
            let top = y * height / next_height;
            let bottom = (y + 1) * height / next_height;
            let mut sums = [0_u32; 4];
            for row in top..bottom {
                for pixel in &pixels[row * width + left..row * width + right] {
                    for (sum, &channel) in sums.iter_mut().zip(pixel) {
                        *sum += u32::from(channel);
                    }
                }
            }
            let samples = ((right - left) * (bottom - top)) as u32;
            output.push(sums.map(|sum| ((sum + samples / 2) / samples) as u8));
        }
    }
    output
}

fn pipeline(
    device: &Device,
    layout: &PipelineLayout,
    shader: &ShaderModule,
    entry: &str,
    format: TextureFormat,
    blend: BlendState,
) -> RenderPipeline {
    const ATTRIBUTES: [VertexAttribute; 4] = vertex_attr_array![
        0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4
    ];
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(entry),
        layout: Some(layout),
        vertex: VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[VertexBufferLayout {
                array_stride: std::mem::size_of::<Vertex>() as BufferAddress,
                step_mode: VertexStepMode::Vertex,
                attributes: &ATTRIBUTES,
            }],
        },
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: MultisampleState::default(),
        fragment: Some(FragmentState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend: Some(blend),
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview: None,
        cache: None,
    })
}

fn finish_pipeline(
    device: &Device,
    source: &BindGroupLayout,
    shader: &ShaderModule,
) -> RenderPipeline {
    let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("Live2D output layout"),
        bind_group_layouts: &[source],
        push_constant_ranges: &[],
    });
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("Live2D premultiplied output"),
        layout: Some(&layout),
        vertex: VertexState {
            module: shader,
            entry_point: Some("fullscreen"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: MultisampleState::default(),
        fragment: Some(FragmentState {
            module: shader,
            entry_point: Some("finish_frame"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format: OUTPUT_FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview: None,
        cache: None,
    })
}

fn blend(mode: usize) -> BlendState {
    let color = match mode {
        1 => BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        },
        2 => BlendComponent {
            src_factor: BlendFactor::Dst,
            dst_factor: BlendFactor::OneMinusSrcAlpha,
            operation: BlendOperation::Add,
        },
        _ => return BlendState::PREMULTIPLIED_ALPHA_BLENDING,
    };
    BlendState {
        color,
        alpha: BlendComponent {
            src_factor: BlendFactor::Zero,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        },
    }
}

fn begin_pass<'a>(
    encoder: &'a mut CommandEncoder,
    view: &'a TextureView,
    clear: bool,
) -> RenderPass<'a> {
    encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("Live2D draw"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: if clear {
                    LoadOp::Clear(Color::TRANSPARENT)
                } else {
                    LoadOp::Load
                },
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
    })
}

fn mesh_buffer(device: &Device, size: BufferAddress, usage: BufferUsages) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some("Live2D geometry"),
        size,
        usage: usage | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn upload_mesh(
    device: &Device,
    queue: &Queue,
    buffer: &mut Buffer,
    usage: BufferUsages,
    data: &[u8],
) -> Result<()> {
    let size = data.len() as BufferAddress;
    if size > device.limits().max_buffer_size {
        return Err(Error::Invalid(
            "model geometry exceeds the GPU buffer limit",
        ));
    }
    if size > buffer.size() {
        let capacity = size
            .next_power_of_two()
            .min(device.limits().max_buffer_size);
        *buffer = mesh_buffer(device, capacity, usage);
    }
    if !data.is_empty() {
        queue.write_buffer(buffer, 0, data);
    }
    Ok(())
}
