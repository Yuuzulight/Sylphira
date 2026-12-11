//! Host-owned, transparent GPU rendering. The host supplies a wgpu device
//! and receives a GPU texture that can be sampled without a CPU readback.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;

use bytemuck::{Pod, Zeroable, cast_slice};
use wgpu::*;

use crate::core::Model;
use crate::raster::Texture as Atlas;
use crate::scene::{INVERTED_MASK_FLAG, Mesh, Point, RenderItem, RenderPlan, Scene};
use crate::{
    CanvasRect, DisplayInfo, Error, HitArea, Live2dModel, ModelGroup, ModelMetadata, ModelUserData,
    MotionInfo, RegionTransform, Result, VtubeConfig, animation, physics, pose,
};

pub const OUTPUT_FORMAT: TextureFormat = TextureFormat::Bgra8Unorm;
const MASK_FORMAT: TextureFormat = TextureFormat::R8Unorm;

/// Configuration options for the `wgpu` Live2D renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuOptions {
    /// MSAA sample count for color rendering (`1` or `4`).
    pub msaa_samples: u32,
    /// Optional cap for uploaded GPU atlas dimensions (`64..=8192`).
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
    /// Sets the optional GPU atlas dimension cap (`64..=8192`).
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
    position: [f32; 2],
    uv: [f32; 2],
    multiply: [f32; 4],
    screen: [f32; 4],
    mode: u32,
}

struct Draw {
    range: Range<u32>,
    base_vertex: i32,
    texture: usize,
    blend: usize,
    is_double_sided: bool,
}

struct OffscreenTarget {
    texture: Texture,
    view: TextureView,
    msaa_view: Option<TextureView>,
    bind_group: BindGroup,
}

struct Target {
    texture: Texture,
    view: TextureView,
    working_texture: Texture,
    working: TextureView,
    working_msaa: Option<TextureView>,
    msaa_samples: u32,
    finish_source: BindGroup,
    mask: TextureView,
    backdrop_texture: Texture,
    backdrop: TextureView,
    backdrop_ready: bool,
    compositor_inputs: BindGroup,
    offscreens: Vec<OffscreenTarget>,
    size: Extent3d,
}

struct CullPipelines<T> {
    culled: T,
    double_sided: T,
}

impl<T> CullPipelines<T> {
    fn new(mut make: impl FnMut(Option<Face>) -> T) -> Self {
        Self {
            culled: make(Some(Face::Back)),
            double_sided: make(None),
        }
    }

    fn get(&self, double_sided: bool) -> &T {
        if double_sided {
            &self.double_sided
        } else {
            &self.culled
        }
    }
}

struct Pipelines {
    mask_layout: BindGroupLayout,
    compositor_layout: BindGroupLayout,
    mask: CullPipelines<RenderPipeline>,
    finish: RenderPipeline,
    plain: CullPipelines<[RenderPipeline; 3]>,
    clipped: CullPipelines<[RenderPipeline; 3]>,
    plain_ext: CullPipelines<RenderPipeline>,
    clipped_ext: CullPipelines<RenderPipeline>,
    offscreen_plain: [RenderPipeline; 3],
    offscreen_clipped: [RenderPipeline; 3],
    offscreen_plain_ext: RenderPipeline,
    offscreen_clipped_ext: RenderPipeline,
}

pub(crate) struct Renderer {
    device: Device,
    queue: Queue,
    atlases: Vec<BindGroup>,
    target: Target,
    pipelines: Pipelines,
    vertices: Vec<Vertex>,
    indices: Vec<u16>,
    draws: Vec<Draw>,
    offscreen_vertices: Vec<Option<u32>>,
    vertex_buffer: Buffer,
    index_buffer: Buffer,
    max_texture_dimension: Option<u32>,
}

/// A Live2D model with uploaded mipmapped textures and reusable frame surfaces.
pub struct GpuAvatar {
    model: Model,
    metadata: ModelMetadata,
    vtube_config: Option<VtubeConfig>,
    renderer: Renderer,
}

impl GpuAvatar {
    /// Moves a loaded model to the supplied GPU device using default [`GpuOptions`].
    /// The device and queue must be from the same adapter request.
    pub fn new(
        model: Live2dModel,
        device: &Device,
        queue: &Queue,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let Live2dModel {
            model,
            textures,
            metadata,
            vtube_config,
        } = model;
        let renderer = Renderer::new_owned(
            textures,
            device,
            queue,
            width,
            height,
            GpuOptions::default(),
        )?;
        Ok(Self {
            model,
            metadata,
            vtube_config,
            renderer,
        })
    }

    /// Moves a loaded model to the supplied GPU device with explicit [`GpuOptions`].
    pub fn new_with_options(
        model: Live2dModel,
        device: &Device,
        queue: &Queue,
        width: u32,
        height: u32,
        options: GpuOptions,
    ) -> Result<Self> {
        let Live2dModel {
            model,
            textures,
            metadata,
            vtube_config,
        } = model;
        let renderer = Renderer::new_owned(textures, device, queue, width, height, options)?;
        Ok(Self {
            model,
            metadata,
            vtube_config,
            renderer,
        })
    }

    pub fn options(&self) -> GpuOptions {
        self.renderer.options()
    }

    pub fn vtube_config(&self) -> Option<&VtubeConfig> {
        self.vtube_config.as_ref()
    }

    pub(crate) fn metadata(&self) -> &ModelMetadata {
        &self.metadata
    }

    pub fn motion(&self, group: &str, index: usize) -> Result<Option<animation::Motion>> {
        self.metadata.motion(group, index)
    }

    pub fn idle_motion(&self) -> Result<Option<animation::Motion>> {
        self.metadata.idle_motion()
    }

    pub fn motion_groups(&self) -> Vec<&str> {
        self.metadata.motion_groups()
    }

    pub fn motion_count(&self, group: &str) -> usize {
        self.metadata.motion_count(group)
    }

    pub fn motions_in_group(&self, group: &str) -> &[MotionInfo] {
        self.metadata.motions_in_group(group)
    }

    pub fn expression(&self, name: &str) -> Result<Option<animation::Expression>> {
        self.metadata.expression(name)
    }

    pub fn expression_names(&self) -> Vec<&str> {
        self.metadata.expression_names()
    }

    pub fn physics(&self) -> Result<Option<physics::Physics>> {
        self.metadata.physics(&self.model)
    }

    pub fn parameter_ranges(&self) -> BTreeMap<String, physics::ParameterRange> {
        self.model.parameter_ranges()
    }

    pub fn part_ids(&self) -> &[String] {
        self.model.part_ids()
    }

    pub fn drawable_ids(&self) -> &[String] {
        self.model.drawable_ids()
    }

    pub fn pose_controller(&self) -> Result<Option<pose::PoseController>> {
        self.metadata.pose_controller()
    }

    pub fn display_info(&self) -> Result<Option<DisplayInfo>> {
        self.metadata.display_info()
    }

    pub fn user_data(&self) -> Result<Option<ModelUserData>> {
        self.metadata.user_data()
    }

    pub fn groups(&self) -> &[ModelGroup] {
        self.metadata.groups()
    }

    pub fn eye_blink_parameters(&self) -> Vec<&str> {
        self.metadata.parameter_group_ids("EyeBlink")
    }

    pub fn lip_sync_parameters(&self) -> Vec<&str> {
        self.metadata.parameter_group_ids("LipSync")
    }

    pub fn hit_areas(&self) -> &[HitArea] {
        self.metadata.hit_areas()
    }

    pub fn hit_test(&self, canvas_x: f32, canvas_y: f32) -> Vec<&str> {
        self.metadata.hit_test(&self.model, canvas_x, canvas_y)
    }

    /// Hit-tests all declared hit areas at `(frame_x, frame_y)` in the current
    /// GPU render surface dimensions.
    pub fn hit_test_frame(&self, frame_x: f32, frame_y: f32) -> Result<Vec<&str>> {
        self.metadata.hit_test_frame(
            &self.model,
            frame_x,
            frame_y,
            self.renderer.target.size.width,
            self.renderer.target.size.height,
        )
    }

    pub fn hit_test_drawable(&self, drawable_id: &str, canvas_x: f32, canvas_y: f32) -> bool {
        self.model
            .hit_test_drawable(drawable_id, canvas_x, canvas_y)
    }

    pub fn model_opacity(&self) -> f32 {
        self.model.model_opacity()
    }

    pub fn set_model_opacity(&mut self, opacity: f32) -> Result<bool> {
        self.model.set_model_opacity(opacity)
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
        self.renderer.resize(width, height)
    }

    /// The premultiplied transparent frame on the GPU. Subsequent renders use
    /// the same texture until a resize replaces it.
    pub fn texture(&self) -> &Texture {
        self.renderer.texture()
    }

    pub fn texture_view(&self) -> &TextureView {
        self.renderer.texture_view()
    }

    /// Submits the current pose. Work using its texture can be submitted to
    /// the same queue immediately, in order, without waiting on the CPU.
    pub fn render(&mut self) -> Result<SubmissionIndex> {
        let canvas = self.model.canvas()?;
        self.render_region(CanvasRect {
            x: 0.0,
            y: 0.0,
            width: canvas.size.x,
            height: canvas.size.y,
        })
    }

    /// Submits the current pose cropped/zoomed to `region` (in model canvas
    /// pixel space, top-left origin), fitted aspect-preserving into the GPU target.
    pub fn render_region(&mut self, region: CanvasRect) -> Result<SubmissionIndex> {
        let canvas = self.model.canvas()?;
        let transform = RegionTransform::new(
            &canvas,
            region,
            self.renderer.target.size.width,
            self.renderer.target.size.height,
        )?;
        let scene = self.model.scene()?;
        self.renderer.render_scene(&scene, |p| transform.to_ndc(p))
    }
}

impl Renderer {
    #[cfg(test)]
    pub fn new(
        textures: &[Atlas],
        device: &Device,
        queue: &Queue,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        Self::new_with_options(
            textures,
            device,
            queue,
            width,
            height,
            GpuOptions::default(),
        )
    }

    #[cfg(test)]
    pub fn new_with_options(
        textures: &[Atlas],
        device: &Device,
        queue: &Queue,
        width: u32,
        height: u32,
        options: GpuOptions,
    ) -> Result<Self> {
        Self::new_from_iter(
            textures.iter().map(Atlas::image),
            device,
            queue,
            width,
            height,
            options,
        )
    }

    pub(crate) fn new_owned(
        textures: Vec<Atlas>,
        device: &Device,
        queue: &Queue,
        width: u32,
        height: u32,
        options: GpuOptions,
    ) -> Result<Self> {
        options.validate()?;
        let atlas_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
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
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("Live2D atlas sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            ..Default::default()
        });
        let mut atlases = Vec::with_capacity(textures.len());
        for atlas in textures {
            let (w, h, px) = atlas.image();
            let bg = upload_atlas(
                device,
                queue,
                &atlas_layout,
                &sampler,
                w,
                h,
                px,
                options.max_texture_dimension,
            )?;
            drop(atlas);
            let sub = queue.submit([]);
            let _ = device.poll(PollType::wait_for(sub));
            atlases.push(bg);
        }
        Self::finish_init(device, queue, atlas_layout, atlases, width, height, options)
    }

    #[cfg(test)]
    fn new_from_iter<'a>(
        textures: impl Iterator<Item = (usize, usize, &'a [[u8; 4]])>,
        device: &Device,
        queue: &Queue,
        width: u32,
        height: u32,
        options: GpuOptions,
    ) -> Result<Self> {
        options.validate()?;
        let atlas_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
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
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("Live2D atlas sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            mipmap_filter: FilterMode::Linear,
            ..Default::default()
        });
        let atlases = textures
            .map(|(w, h, px)| {
                upload_atlas(
                    device,
                    queue,
                    &atlas_layout,
                    &sampler,
                    w,
                    h,
                    px,
                    options.max_texture_dimension,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        Self::finish_init(device, queue, atlas_layout, atlases, width, height, options)
    }

    fn finish_init(
        device: &Device,
        queue: &Queue,
        _atlas_layout: BindGroupLayout,
        atlases: Vec<BindGroup>,
        width: u32,
        height: u32,
        options: GpuOptions,
    ) -> Result<Self> {
        let atlas_layout = &_atlas_layout;
        let mask_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("Live2D single texture"),
            entries: &[texture_binding(0, false)],
        });
        let compositor_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("Live2D compositor inputs"),
            entries: &[texture_binding(0, false), texture_binding(1, false)],
        });
        let target = Target::new(
            device,
            &mask_layout,
            &compositor_layout,
            width,
            height,
            options.msaa_samples,
        )?;
        let shader = device.create_shader_module(include_wgsl!("live2d.wgsl"));

        let plain_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("Live2D atlas pipeline layout"),
            bind_group_layouts: &[atlas_layout],
            push_constant_ranges: &[],
        });
        let clipped_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("Live2D clipped pipeline layout"),
            bind_group_layouts: &[atlas_layout, &compositor_layout],
            push_constant_ranges: &[],
        });
        let offscreen_plain_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("Live2D offscreen plain pipeline layout"),
            bind_group_layouts: &[&mask_layout],
            push_constant_ranges: &[],
        });
        let offscreen_compositor_layout =
            device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("Live2D offscreen compositor pipeline layout"),
                bind_group_layouts: &[&mask_layout, &compositor_layout],
                push_constant_ranges: &[],
            });

        let color_samples = options.msaa_samples;
        let mask = CullPipelines::new(|cull_mode| {
            pipeline(
                device,
                &plain_layout,
                &shader,
                "mask",
                MASK_FORMAT,
                Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                FrontFace::Ccw,
                cull_mode,
                1,
            )
        });
        let finish = finish_pipeline(device, &mask_layout, &shader);
        let plain = CullPipelines::new(|cull_mode| {
            std::array::from_fn(|mode| {
                pipeline(
                    device,
                    &plain_layout,
                    &shader,
                    "plain",
                    OUTPUT_FORMAT,
                    Some(blend(mode)),
                    FrontFace::Ccw,
                    cull_mode,
                    color_samples,
                )
            })
        });
        let clipped = CullPipelines::new(|cull_mode| {
            std::array::from_fn(|mode| {
                pipeline(
                    device,
                    &clipped_layout,
                    &shader,
                    "clipped",
                    OUTPUT_FORMAT,
                    Some(blend(mode)),
                    FrontFace::Ccw,
                    cull_mode,
                    color_samples,
                )
            })
        });
        let plain_ext = CullPipelines::new(|cull_mode| {
            pipeline(
                device,
                &clipped_layout,
                &shader,
                "plain_ext",
                OUTPUT_FORMAT,
                None,
                FrontFace::Ccw,
                cull_mode,
                color_samples,
            )
        });
        let clipped_ext = CullPipelines::new(|cull_mode| {
            pipeline(
                device,
                &clipped_layout,
                &shader,
                "clipped_ext",
                OUTPUT_FORMAT,
                None,
                FrontFace::Ccw,
                cull_mode,
                color_samples,
            )
        });
        let offscreen_plain = std::array::from_fn(|mode| {
            pipeline(
                device,
                &offscreen_plain_layout,
                &shader,
                "offscreen_plain",
                OUTPUT_FORMAT,
                Some(blend(mode)),
                FrontFace::Ccw,
                None,
                color_samples,
            )
        });
        let offscreen_clipped = std::array::from_fn(|mode| {
            pipeline(
                device,
                &offscreen_compositor_layout,
                &shader,
                "offscreen_clipped",
                OUTPUT_FORMAT,
                Some(blend(mode)),
                FrontFace::Ccw,
                None,
                color_samples,
            )
        });
        let offscreen_plain_ext = pipeline(
            device,
            &offscreen_compositor_layout,
            &shader,
            "offscreen_plain_ext",
            OUTPUT_FORMAT,
            None,
            FrontFace::Ccw,
            None,
            color_samples,
        );
        let offscreen_clipped_ext = pipeline(
            device,
            &offscreen_compositor_layout,
            &shader,
            "offscreen_clipped_ext",
            OUTPUT_FORMAT,
            None,
            FrontFace::Ccw,
            None,
            color_samples,
        );

        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            atlases,
            target,
            pipelines: Pipelines {
                mask_layout,
                compositor_layout,
                mask,
                finish,
                plain,
                clipped,
                plain_ext,
                clipped_ext,
                offscreen_plain,
                offscreen_clipped,
                offscreen_plain_ext,
                offscreen_clipped_ext,
            },
            vertices: Vec::new(),
            indices: Vec::new(),
            draws: Vec::new(),
            offscreen_vertices: Vec::new(),
            vertex_buffer: mesh_buffer(device, 4096, BufferUsages::VERTEX),
            index_buffer: mesh_buffer(device, 4096, BufferUsages::INDEX),
            max_texture_dimension: options.max_texture_dimension,
        })
    }

    pub fn options(&self) -> GpuOptions {
        GpuOptions {
            msaa_samples: self.target.msaa_samples,
            max_texture_dimension: self.max_texture_dimension,
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        if self.target.size.width != width || self.target.size.height != height {
            self.target = Target::new(
                &self.device,
                &self.pipelines.mask_layout,
                &self.pipelines.compositor_layout,
                width,
                height,
                self.target.msaa_samples,
            )?;
        }
        Ok(())
    }

    pub fn texture(&self) -> &Texture {
        &self.target.texture
    }

    pub fn texture_view(&self) -> &TextureView {
        &self.target.view
    }

    pub fn render_scene(
        &mut self,
        scene: &Scene<'_>,
        mut map_position: impl FnMut(Point) -> [f32; 2],
    ) -> Result<SubmissionIndex> {
        let plan = scene.render_plan()?;
        self.target
            .ensure_offscreens(&self.device, &self.pipelines.mask_layout, plan.max_depth);

        let needs_backdrop = plan_uses_extended_blend(scene, &plan);
        if needs_backdrop {
            self.target
                .ensure_backdrop(&self.device, &self.pipelines.compositor_layout);
        }

        self.vertices.clear();
        self.indices.clear();
        self.draws.clear();
        self.offscreen_vertices.clear();
        self.offscreen_vertices.resize(scene.offscreens.len(), None);

        for mesh in &scene.meshes {
            let draw = draw_info(
                mesh,
                self.vertices.len(),
                self.indices.len(),
                self.atlases.len(),
                scene.meshes.len(),
            )?;
            let mode = mesh.blend.as_u32();
            self.vertices
                .extend(mesh.positions.iter().zip(mesh.uvs).map(|(&p, &uv)| Vertex {
                    position: map_position(p),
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
                        f32::from(mesh.flags & INVERTED_MASK_FLAG != 0),
                    ],
                    mode,
                }));
            self.indices.extend_from_slice(mesh.indices);
            self.draws.push(draw);
        }

        for (index, offscreen) in scene.offscreens.iter().enumerate() {
            if offscreen
                .masks
                .iter()
                .any(|&mask_index| mask_index < 0 || mask_index as usize >= scene.meshes.len())
            {
                return Err(Error::Invalid("invalid Live2D offscreen mask index"));
            }
            if plan.offscreens[index].is_empty() {
                continue;
            }
            let base = u32::try_from(self.vertices.len())
                .map_err(|_| Error::Invalid("Live2D vertex limit exceeded"))?;
            self.offscreen_vertices[index] = Some(base);
            let multiply = [
                offscreen.multiply[0],
                offscreen.multiply[1],
                offscreen.multiply[2],
                offscreen.opacity.clamp(0.0, 1.0),
            ];
            let screen = [
                offscreen.screen[0],
                offscreen.screen[1],
                offscreen.screen[2],
                f32::from(offscreen.flags & INVERTED_MASK_FLAG != 0),
            ];
            let mode = offscreen.blend.as_u32();
            for position in [[-1.0, -1.0], [3.0, -1.0], [-1.0, 3.0]] {
                self.vertices.push(Vertex {
                    position,
                    uv: [0.0, 0.0],
                    multiply,
                    screen,
                    mode,
                });
            }
        }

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

        let state = PassState {
            scene,
            plan: &plan,
            atlases: &self.atlases,
            target: &self.target,
            pipelines: &self.pipelines,
            draws: &self.draws,
            offscreen_vertices: &self.offscreen_vertices,
            vertex_buffer: &self.vertex_buffer,
            index_buffer: &self.index_buffer,
        };
        let mut last_mask: &[i32] = &[];
        state.render_surface(&mut encoder, 0, &plan.root, &mut last_mask);

        {
            let mut pass = begin_pass(&mut encoder, &self.target.view, None, true);
            pass.set_pipeline(&self.pipelines.finish);
            pass.set_bind_group(0, &self.target.finish_source, &[]);
            pass.draw(0..3, 0..1);
        }
        Ok(self.queue.submit([encoder.finish()]))
    }
}

fn plan_uses_extended_blend(scene: &Scene<'_>, plan: &RenderPlan) -> bool {
    fn check_items(items: &[RenderItem], scene: &Scene<'_>, plan: &RenderPlan) -> bool {
        items.iter().any(|&item| match item {
            RenderItem::Drawable(index) => !scene.meshes[index].blend.is_classic(),
            RenderItem::Offscreen(index) => {
                !scene.offscreens[index].blend.is_classic()
                    || check_items(&plan.offscreens[index], scene, plan)
            }
        })
    }
    check_items(&plan.root, scene, plan)
}

struct PassState<'a> {
    scene: &'a Scene<'a>,
    plan: &'a RenderPlan,
    atlases: &'a [BindGroup],
    target: &'a Target,
    pipelines: &'a Pipelines,
    draws: &'a [Draw],
    offscreen_vertices: &'a [Option<u32>],
    vertex_buffer: &'a Buffer,
    index_buffer: &'a Buffer,
}

impl<'a> PassState<'a> {
    fn render_surface(
        &self,
        encoder: &mut CommandEncoder,
        depth: usize,
        items: &[RenderItem],
        last_mask: &mut &'a [i32],
    ) {
        let (surface_texture, surface_view, resolve_target) = self.target.surface(depth);
        let mut clear = true;
        let mut cursor = 0;

        while cursor < items.len() {
            match items[cursor] {
                RenderItem::Offscreen(offscreen_index) => {
                    self.render_surface(
                        encoder,
                        depth + 1,
                        &self.plan.offscreens[offscreen_index],
                        last_mask,
                    );
                    let offscreen = &self.scene.offscreens[offscreen_index];
                    self.update_mask(encoder, offscreen.masks, last_mask);
                    let is_ext = !offscreen.blend.is_classic();
                    if is_ext {
                        if clear {
                            drop(begin_pass(encoder, surface_view, resolve_target, true));
                            clear = false;
                        }
                        self.copy_to_backdrop(encoder, surface_texture);
                    }
                    let mut pass = begin_pass(encoder, surface_view, resolve_target, clear);
                    clear = false;
                    pass.set_vertex_buffer(0, self.vertex_buffer.slice(..));
                    let has_mask = !offscreen.masks.is_empty();
                    let pipeline = match (is_ext, has_mask) {
                        (false, false) => &self.pipelines.offscreen_plain[offscreen.blend as usize],
                        (false, true) => {
                            &self.pipelines.offscreen_clipped[offscreen.blend as usize]
                        }
                        (true, false) => &self.pipelines.offscreen_plain_ext,
                        (true, true) => &self.pipelines.offscreen_clipped_ext,
                    };
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &self.target.offscreens[depth].bind_group, &[]);
                    if is_ext || has_mask {
                        pass.set_bind_group(1, &self.target.compositor_inputs, &[]);
                    }
                    let base = self.offscreen_vertices[offscreen_index]
                        .expect("active offscreen has fullscreen triangle");
                    pass.draw(base..base + 3, 0..1);
                    cursor += 1;
                }
                RenderItem::Drawable(head) if !self.scene.meshes[head].blend.is_classic() => {
                    let mesh = &self.scene.meshes[head];
                    self.update_mask(encoder, mesh.masks, last_mask);
                    if clear {
                        drop(begin_pass(encoder, surface_view, resolve_target, true));
                        clear = false;
                    }
                    self.copy_to_backdrop(encoder, surface_texture);
                    let mut pass = begin_pass(encoder, surface_view, resolve_target, false);
                    self.bind_geometry(&mut pass);
                    let double_sided = self.draws[head].is_double_sided;
                    pass.set_pipeline(if mesh.masks.is_empty() {
                        self.pipelines.plain_ext.get(double_sided)
                    } else {
                        self.pipelines.clipped_ext.get(double_sided)
                    });
                    pass.set_bind_group(1, &self.target.compositor_inputs, &[]);
                    self.draw(&mut pass, head);
                    cursor += 1;
                }
                RenderItem::Drawable(head) => {
                    self.update_mask(encoder, self.scene.meshes[head].masks, last_mask);
                    let run = items[cursor..]
                        .iter()
                        .take_while(|&&item| {
                            let RenderItem::Drawable(index) = item else {
                                return false;
                            };
                            let candidate = &self.scene.meshes[index];
                            candidate.blend.is_classic()
                                && (candidate.masks.is_empty() || candidate.masks == *last_mask)
                        })
                        .count();
                    let batch = &items[cursor..cursor + run];
                    let mut pass = begin_pass(encoder, surface_view, resolve_target, clear);
                    clear = false;
                    self.bind_geometry(&mut pass);
                    for &item in batch {
                        let RenderItem::Drawable(index) = item else {
                            unreachable!("classic drawable batch");
                        };
                        let draw = &self.draws[index];
                        if self.scene.meshes[index].masks.is_empty() {
                            pass.set_pipeline(
                                &self.pipelines.plain.get(draw.is_double_sided)[draw.blend],
                            );
                        } else {
                            pass.set_pipeline(
                                &self.pipelines.clipped.get(draw.is_double_sided)[draw.blend],
                            );
                            pass.set_bind_group(1, &self.target.compositor_inputs, &[]);
                        }
                        self.draw(&mut pass, index);
                    }
                    cursor += run;
                }
            }
        }

        if clear {
            drop(begin_pass(encoder, surface_view, resolve_target, true));
        }
    }

    fn update_mask(
        &self,
        encoder: &mut CommandEncoder,
        masks: &'a [i32],
        last_mask: &mut &'a [i32],
    ) {
        if !masks.is_empty() && masks != *last_mask {
            let mut pass = begin_pass(encoder, &self.target.mask, None, true);
            self.bind_geometry(&mut pass);
            for &index in masks {
                let draw_idx = index as usize;
                pass.set_pipeline(
                    self.pipelines
                        .mask
                        .get(self.draws[draw_idx].is_double_sided),
                );
                self.draw(&mut pass, draw_idx);
            }
            *last_mask = masks;
        }
    }

    fn copy_to_backdrop(&self, encoder: &mut CommandEncoder, source: &Texture) {
        encoder.copy_texture_to_texture(
            source.as_image_copy(),
            self.target.backdrop_texture.as_image_copy(),
            self.target.size,
        );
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
        blend: mesh.blend.as_u32() as usize,
        is_double_sided: mesh.is_double_sided(),
    })
}

impl Target {
    fn new(
        device: &Device,
        mask_layout: &BindGroupLayout,
        compositor_layout: &BindGroupLayout,
        width: u32,
        height: u32,
        msaa_samples: u32,
    ) -> Result<Self> {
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
        let output_texture = texture(
            device,
            size,
            OUTPUT_FORMAT,
            usages | TextureUsages::COPY_SRC,
            1,
            1,
        );
        let mask = texture_view(device, size, MASK_FORMAT, usages, 1);
        let view = output_texture.create_view(&TextureViewDescriptor::default());
        let working_texture = texture(
            device,
            size,
            OUTPUT_FORMAT,
            usages | TextureUsages::COPY_SRC,
            1,
            1,
        );
        let working = working_texture.create_view(&TextureViewDescriptor::default());
        let working_msaa = (msaa_samples > 1).then(|| {
            texture_view(
                device,
                size,
                OUTPUT_FORMAT,
                TextureUsages::RENDER_ATTACHMENT,
                msaa_samples,
            )
        });
        let finish_source = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Live2D composite source"),
            layout: mask_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&working),
            }],
        });
        let dummy_size = Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let backdrop_texture = texture(
            device,
            dummy_size,
            OUTPUT_FORMAT,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            1,
            1,
        );
        let backdrop = backdrop_texture.create_view(&TextureViewDescriptor::default());
        let compositor_inputs =
            create_compositor_bind_group(device, compositor_layout, &mask, &backdrop);
        Ok(Self {
            texture: output_texture,
            view,
            working_texture,
            working,
            working_msaa,
            msaa_samples,
            finish_source,
            mask,
            backdrop_texture,
            backdrop,
            backdrop_ready: false,
            compositor_inputs,
            offscreens: Vec::new(),
            size,
        })
    }

    fn ensure_backdrop(&mut self, device: &Device, compositor_layout: &BindGroupLayout) {
        if self.backdrop_ready {
            return;
        }
        self.backdrop_texture = texture(
            device,
            self.size,
            OUTPUT_FORMAT,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            1,
            1,
        );
        self.backdrop = self
            .backdrop_texture
            .create_view(&TextureViewDescriptor::default());
        self.compositor_inputs =
            create_compositor_bind_group(device, compositor_layout, &self.mask, &self.backdrop);
        self.backdrop_ready = true;
    }

    fn ensure_offscreens(&mut self, device: &Device, mask_layout: &BindGroupLayout, depth: usize) {
        let usages = TextureUsages::RENDER_ATTACHMENT
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_SRC;
        while self.offscreens.len() < depth {
            let tex = texture(device, self.size, OUTPUT_FORMAT, usages, 1, 1);
            let view = tex.create_view(&TextureViewDescriptor::default());
            let msaa_view = (self.msaa_samples > 1).then(|| {
                texture_view(
                    device,
                    self.size,
                    OUTPUT_FORMAT,
                    TextureUsages::RENDER_ATTACHMENT,
                    self.msaa_samples,
                )
            });
            let bind_group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("Live2D offscreen source"),
                layout: mask_layout,
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&view),
                }],
            });
            self.offscreens.push(OffscreenTarget {
                texture: tex,
                view,
                msaa_view,
                bind_group,
            });
        }
    }

    fn surface(&self, depth: usize) -> (&Texture, &TextureView, Option<&TextureView>) {
        if depth == 0 {
            match &self.working_msaa {
                Some(msaa) => (&self.working_texture, msaa, Some(&self.working)),
                None => (&self.working_texture, &self.working, None),
            }
        } else {
            let offscreen = &self.offscreens[depth - 1];
            match &offscreen.msaa_view {
                Some(msaa) => (&offscreen.texture, msaa, Some(&offscreen.view)),
                None => (&offscreen.texture, &offscreen.view, None),
            }
        }
    }
}

fn create_compositor_bind_group(
    device: &Device,
    layout: &BindGroupLayout,
    mask: &TextureView,
    backdrop: &TextureView,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("Live2D compositor inputs"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(mask),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(backdrop),
            },
        ],
    })
}

fn texture(
    device: &Device,
    size: Extent3d,
    format: TextureFormat,
    usage: TextureUsages,
    mip_level_count: u32,
    sample_count: u32,
) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("Live2D texture"),
        size,
        mip_level_count,
        sample_count,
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
    sample_count: u32,
) -> TextureView {
    texture(device, size, format, usage, 1, sample_count)
        .create_view(&TextureViewDescriptor::default())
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

#[allow(clippy::too_many_arguments)]
fn upload_atlas(
    device: &Device,
    queue: &Queue,
    layout: &BindGroupLayout,
    sampler: &Sampler,
    mut width: usize,
    mut height: usize,
    pixels: &[[u8; 4]],
    max_dimension: Option<u32>,
) -> Result<BindGroup> {
    let mut pixels = Cow::Borrowed(pixels);
    if let Some(cap) = max_dimension {
        let cap = cap as usize;
        while width.max(height) > cap && (width > 1 || height > 1) {
            let next_width = (width / 2).max(1);
            let next_height = (height / 2).max(1);
            pixels = Cow::Owned(downsample(&pixels, width, height, next_width, next_height));
            width = next_width;
            height = next_height;
        }
    }
    let limit = device.limits().max_texture_dimension_2d as usize;
    if width.max(height) > limit {
        return Err(Error::Invalid("atlas exceeds the device texture limit"));
    }
    let levels = width.max(height).ilog2() + 1;
    let usage = TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING;
    let extent = |width: usize, height: usize| Extent3d {
        width: width as u32,
        height: height as u32,
        depth_or_array_layers: 1,
    };
    let texture = texture(
        device,
        extent(width, height),
        OUTPUT_FORMAT,
        usage,
        levels,
        1,
    );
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

#[allow(clippy::too_many_arguments)]
fn pipeline(
    device: &Device,
    layout: &PipelineLayout,
    shader: &ShaderModule,
    entry: &str,
    format: TextureFormat,
    blend: Option<BlendState>,
    front_face: FrontFace,
    cull_mode: Option<Face>,
    sample_count: u32,
) -> RenderPipeline {
    const ATTRIBUTES: [VertexAttribute; 5] = vertex_attr_array![
        0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4, 4 => Uint32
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
        primitive: PrimitiveState {
            front_face,
            cull_mode,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: MultisampleState {
            count: sample_count,
            mask: !0,
            alpha_to_coverage_enabled: false,
        },
        fragment: Some(FragmentState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend,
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
    resolve_target: Option<&'a TextureView>,
    clear: bool,
) -> RenderPass<'a> {
    encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("Live2D draw"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::render_scene;
    use crate::scene::{ColorBlendMode, Offscreen};

    #[cfg(target_os = "macos")]
    #[test]
    fn metal_backend_is_compiled_on_macos() {
        assert!(Instance::enabled_backend_features().contains(wgpu::Backends::METAL));
    }

    fn gpu_context() -> Option<(Device, Queue)> {
        let instance = Instance::new(&InstanceDescriptor::from_env_or_default());
        let adapter =
            pollster::block_on(instance.request_adapter(&RequestAdapterOptions::default())).ok()?;
        pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).ok()
    }

    fn readback_bgra(device: &Device, queue: &Queue, texture: &Texture) -> Vec<u8> {
        let size = texture.size();
        let row = size.width * 4;
        let stride = row.div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("Live2D test readback"),
            size: u64::from(stride) * u64::from(size.height),
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            size,
        );
        let (send, recv) = std::sync::mpsc::sync_channel(1);
        let submission = queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(MapMode::Read, move |res| {
            let _ = send.send(res);
        });
        device.poll(PollType::wait_for(submission)).unwrap();
        recv.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range();
        let mut out = Vec::with_capacity(row as usize * size.height as usize);
        for chunk in mapped.chunks_exact(stride as usize) {
            out.extend_from_slice(&chunk[..row as usize]);
        }
        drop(mapped);
        buffer.unmap();
        out
    }

    fn solid_atlas(r: u8, g: u8, b: u8, a: u8) -> Atlas {
        let p = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
        Atlas::from_premultiplied_bgra(1, 1, vec![[p(b), p(g), p(r), a]])
    }

    fn quad_geo() -> ([Point; 4], [Point; 4], [u16; 6]) {
        let pos = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 4.0, y: 0.0 },
            Point { x: 4.0, y: 4.0 },
            Point { x: 0.0, y: 4.0 },
        ];
        let uv = [
            Point { x: 0.0, y: 1.0 },
            Point { x: 1.0, y: 1.0 },
            Point { x: 1.0, y: 0.0 },
            Point { x: 0.0, y: 0.0 },
        ];
        (pos, uv, [0, 2, 1, 0, 3, 2])
    }

    #[test]
    fn gpu_matches_cpu_across_all_18_blend_modes() {
        let Some((device, queue)) = gpu_context() else {
            return;
        };
        let (pos, uv, idx) = quad_geo();
        let textures = [
            solid_atlas(200, 140, 80, 200),
            solid_atlas(90, 180, 230, 170),
        ];
        let mut renderer = Renderer::new(&textures, &device, &queue, 4, 4).unwrap();

        for mode in ColorBlendMode::ALL {
            let scene = Scene {
                meshes: vec![
                    Mesh {
                        order: 0,
                        flags: 0,
                        visible: true,
                        texture: 0,
                        opacity: 1.0,
                        positions: &pos,
                        uvs: &uv,
                        indices: &idx,
                        masks: &[],
                        multiply: [1.0; 4],
                        screen: [0.0; 4],
                        blend: ColorBlendMode::Normal,
                        parent_part: None,
                    },
                    Mesh {
                        order: 1,
                        flags: 0,
                        visible: true,
                        texture: 1,
                        opacity: 0.75,
                        positions: &pos,
                        uvs: &uv,
                        indices: &idx,
                        masks: &[],
                        multiply: [0.9, 0.8, 1.0, 1.0],
                        screen: [0.1, 0.05, 0.2, 0.0],
                        blend: mode,
                        parent_part: None,
                    },
                ],
                offscreens: Vec::new(),
                part_parents: Vec::new(),
                part_offscreens: Vec::new(),
            };
            let positions: Vec<Vec<Point>> =
                scene.meshes.iter().map(|m| m.positions.to_vec()).collect();
            let cpu = render_scene(&scene, &positions, &textures, 4, 4).unwrap();
            let submission = renderer
                .render_scene(&scene, |p| [p.x * 2.0 / 4.0 - 1.0, 1.0 - p.y * 2.0 / 4.0])
                .unwrap();
            device.poll(PollType::wait_for(submission)).unwrap();
            let gpu = readback_bgra(&device, &queue, renderer.texture());

            for (i, (&c, &g)) in cpu.pixels.iter().zip(gpu.iter()).enumerate() {
                assert!(
                    c.abs_diff(g) <= 2,
                    "mode {mode:?} byte {i}: cpu={c}, gpu={g}, cpu_px={:?}, gpu_px={:?}",
                    &cpu.pixels[0..4],
                    &gpu[0..4]
                );
            }
        }
    }

    #[test]
    fn gpu_matches_cpu_for_nested_offscreens_and_masks() {
        let Some((device, queue)) = gpu_context() else {
            return;
        };
        let (pos, uv, idx) = quad_geo();
        let half_pos = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 2.0, y: 0.0 },
            Point { x: 2.0, y: 4.0 },
            Point { x: 0.0, y: 4.0 },
        ];
        let textures = [
            solid_atlas(210, 120, 70, 255),
            solid_atlas(240, 220, 200, 230),
            solid_atlas(40, 190, 250, 200),
            solid_atlas(255, 255, 255, 255),
        ];
        let mut renderer = Renderer::new(&textures, &device, &queue, 4, 4).unwrap();

        let scene = Scene {
            meshes: vec![
                Mesh {
                    order: 0,
                    flags: 0,
                    visible: true,
                    texture: 0,
                    opacity: 1.0,
                    positions: &pos,
                    uvs: &uv,
                    indices: &idx,
                    masks: &[],
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    blend: ColorBlendMode::Normal,
                    parent_part: Some(0),
                },
                Mesh {
                    order: 1,
                    flags: 0,
                    visible: true,
                    texture: 1,
                    opacity: 0.8,
                    positions: &pos,
                    uvs: &uv,
                    indices: &idx,
                    masks: &[],
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    blend: ColorBlendMode::Normal,
                    parent_part: Some(1),
                },
                Mesh {
                    order: 2,
                    flags: 0,
                    visible: true,
                    texture: 2,
                    opacity: 0.65,
                    positions: &pos,
                    uvs: &uv,
                    indices: &idx,
                    masks: &[],
                    multiply: [0.9, 1.0, 0.85, 1.0],
                    screen: [0.05, 0.0, 0.1, 0.0],
                    blend: ColorBlendMode::AddGlow,
                    parent_part: Some(2),
                },
                Mesh {
                    order: 3,
                    flags: 0,
                    visible: false,
                    texture: 3,
                    opacity: 1.0,
                    positions: &half_pos,
                    uvs: &uv,
                    indices: &idx,
                    masks: &[],
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    blend: ColorBlendMode::Normal,
                    parent_part: Some(0),
                },
            ],
            offscreens: vec![
                Offscreen {
                    blend: ColorBlendMode::Overlay,
                    opacity: 0.7,
                    owner_part: 1,
                    multiply: [0.85, 0.9, 1.0, 1.0],
                    screen: [0.05, 0.02, 0.0, 0.0],
                    masks: &[3],
                    flags: INVERTED_MASK_FLAG,
                },
                Offscreen {
                    blend: ColorBlendMode::Color,
                    opacity: 0.9,
                    owner_part: 2,
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    masks: &[3],
                    flags: 0,
                },
            ],
            part_parents: vec![None, Some(0), Some(1)],
            part_offscreens: vec![None, Some(0), Some(1)],
        };

        let positions: Vec<Vec<Point>> =
            scene.meshes.iter().map(|m| m.positions.to_vec()).collect();
        let cpu = render_scene(&scene, &positions, &textures, 4, 4).unwrap();
        let submission = renderer
            .render_scene(&scene, |p| [p.x * 2.0 / 4.0 - 1.0, 1.0 - p.y * 2.0 / 4.0])
            .unwrap();
        device.poll(PollType::wait_for(submission)).unwrap();
        let gpu = readback_bgra(&device, &queue, renderer.texture());

        for (i, (&c, &g)) in cpu.pixels.iter().zip(gpu.iter()).enumerate() {
            assert!(
                c.abs_diff(g) <= 2,
                "nested offscreen byte {i}: cpu={c}, gpu={g}"
            );
        }
    }

    #[test]
    fn gpu_and_cpu_backface_culling_match_pixel_for_pixel() {
        use crate::scene::DOUBLE_SIDED_FLAG;
        let Some((device, queue)) = gpu_context() else {
            return;
        };
        let pos = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 4.0, y: 4.0 },
            Point { x: 4.0, y: 0.0 },
        ];
        let uv = [
            Point { x: 0.0, y: 1.0 },
            Point { x: 1.0, y: 0.0 },
            Point { x: 1.0, y: 1.0 },
        ];
        let textures = [solid_atlas(220, 130, 60, 255)];
        let mut renderer = Renderer::new(&textures, &device, &queue, 4, 4).unwrap();

        for (label, indices, flags, expect_non_zero) in [
            ("single_front", &[0, 1, 2][..], 0, true),
            ("single_back", &[0, 2, 1][..], 0, false),
            ("double_back", &[0, 2, 1][..], DOUBLE_SIDED_FLAG, true),
        ] {
            let scene = Scene {
                meshes: vec![Mesh {
                    order: 0,
                    flags,
                    visible: true,
                    texture: 0,
                    opacity: 1.0,
                    positions: &pos,
                    uvs: &uv,
                    indices,
                    masks: &[],
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    blend: ColorBlendMode::Normal,
                    parent_part: None,
                }],
                offscreens: Vec::new(),
                part_parents: Vec::new(),
                part_offscreens: Vec::new(),
            };
            let cpu = render_scene(&scene, &[pos.to_vec()], &textures, 4, 4).unwrap();
            let submission = renderer
                .render_scene(&scene, |p| [p.x * 2.0 / 4.0 - 1.0, 1.0 - p.y * 2.0 / 4.0])
                .unwrap();
            device.poll(PollType::wait_for(submission)).unwrap();
            let gpu = readback_bgra(&device, &queue, renderer.texture());

            assert_eq!(cpu.pixels, gpu, "{label}: CPU and GPU mismatch");
            let any_alpha = gpu.as_chunks::<4>().0.iter().any(|px| px[3] > 0);
            assert_eq!(any_alpha, expect_non_zero, "{label}: alpha expectation");
        }
    }

    #[test]
    fn gpu_msaa_4x_validates_options_and_matches_cpu_across_all_18_blends_and_offscreens() {
        let Some((device, queue)) = gpu_context() else {
            return;
        };
        let (pos, uv, idx) = quad_geo();
        let textures = [
            solid_atlas(0, 0, 0, 0),
            solid_atlas(210, 120, 70, 200),
            solid_atlas(40, 190, 250, 170),
            solid_atlas(255, 255, 255, 255),
        ];

        assert!(
            Renderer::new_with_options(
                &textures,
                &device,
                &queue,
                4,
                4,
                GpuOptions {
                    msaa_samples: 2,
                    ..GpuOptions::default()
                }
            )
            .is_err()
        );
        assert!(
            Renderer::new_with_options(
                &textures,
                &device,
                &queue,
                4,
                4,
                GpuOptions::default().with_max_texture_dimension(Some(32)),
            )
            .is_err()
        );

        for samples in [1_u32, 4_u32] {
            let mut renderer = Renderer::new_with_options(
                &textures,
                &device,
                &queue,
                4,
                4,
                GpuOptions {
                    msaa_samples: samples,
                    ..GpuOptions::default()
                },
            )
            .unwrap();
            assert_eq!(renderer.options().msaa_samples, samples);

            for (bg_idx, fg_idx) in [(0, 2), (1, 0), (1, 2)] {
                for mode in ColorBlendMode::ALL {
                    let scene = Scene {
                        meshes: vec![
                            Mesh {
                                order: 0,
                                flags: 0,
                                visible: true,
                                texture: bg_idx,
                                opacity: 1.0,
                                positions: &pos,
                                uvs: &uv,
                                indices: &idx,
                                masks: &[],
                                multiply: [1.0; 4],
                                screen: [0.0; 4],
                                blend: ColorBlendMode::Normal,
                                parent_part: None,
                            },
                            Mesh {
                                order: 1,
                                flags: 0,
                                visible: true,
                                texture: fg_idx,
                                opacity: 0.75,
                                positions: &pos,
                                uvs: &uv,
                                indices: &idx,
                                masks: &[],
                                multiply: [1.0; 4],
                                screen: [0.0; 4],
                                blend: mode,
                                parent_part: None,
                            },
                        ],
                        offscreens: Vec::new(),
                        part_parents: Vec::new(),
                        part_offscreens: Vec::new(),
                    };
                    let positions: Vec<Vec<Point>> =
                        scene.meshes.iter().map(|m| m.positions.to_vec()).collect();
                    let cpu = render_scene(&scene, &positions, &textures, 4, 4).unwrap();
                    let submission = renderer
                        .render_scene(&scene, |p| [p.x * 2.0 / 4.0 - 1.0, 1.0 - p.y * 2.0 / 4.0])
                        .unwrap();
                    device.poll(PollType::wait_for(submission)).unwrap();
                    let gpu = readback_bgra(&device, &queue, renderer.texture());

                    for (i, (&c, &g)) in cpu.pixels.iter().zip(gpu.iter()).enumerate() {
                        assert!(
                            c.abs_diff(g) <= 2,
                            "msaa={samples} bg={bg_idx} fg={fg_idx} mode={mode:?} byte {i}: cpu={c} gpu={g}"
                        );
                    }
                }
            }

            // Verify nested offscreen + mask under MSAA x1 and x4.
            let half_pos = [
                Point { x: 0.0, y: 0.0 },
                Point { x: 2.0, y: 0.0 },
                Point { x: 2.0, y: 4.0 },
                Point { x: 0.0, y: 4.0 },
            ];
            let off_scene = Scene {
                meshes: vec![
                    Mesh {
                        order: 0,
                        flags: 0,
                        visible: true,
                        texture: 1,
                        opacity: 1.0,
                        positions: &pos,
                        uvs: &uv,
                        indices: &idx,
                        masks: &[],
                        multiply: [1.0; 4],
                        screen: [0.0; 4],
                        blend: ColorBlendMode::Normal,
                        parent_part: Some(0),
                    },
                    Mesh {
                        order: 1,
                        flags: 0,
                        visible: true,
                        texture: 2,
                        opacity: 0.8,
                        positions: &pos,
                        uvs: &uv,
                        indices: &idx,
                        masks: &[],
                        multiply: [1.0; 4],
                        screen: [0.0; 4],
                        blend: ColorBlendMode::ColorDodge,
                        parent_part: Some(1),
                    },
                    Mesh {
                        order: 2,
                        flags: 0,
                        visible: false,
                        texture: 3,
                        opacity: 1.0,
                        positions: &half_pos,
                        uvs: &uv,
                        indices: &idx,
                        masks: &[],
                        multiply: [1.0; 4],
                        screen: [0.0; 4],
                        blend: ColorBlendMode::Normal,
                        parent_part: Some(0),
                    },
                ],
                offscreens: vec![Offscreen {
                    blend: ColorBlendMode::SoftLight,
                    opacity: 0.85,
                    owner_part: 1,
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    masks: &[2],
                    flags: INVERTED_MASK_FLAG,
                }],
                part_parents: vec![None, Some(0)],
                part_offscreens: vec![None, Some(0)],
            };
            let off_pos: Vec<Vec<Point>> = off_scene
                .meshes
                .iter()
                .map(|m| m.positions.to_vec())
                .collect();
            let cpu = render_scene(&off_scene, &off_pos, &textures, 4, 4).unwrap();
            let submission = renderer
                .render_scene(&off_scene, |p| {
                    [p.x * 2.0 / 4.0 - 1.0, 1.0 - p.y * 2.0 / 4.0]
                })
                .unwrap();
            device.poll(PollType::wait_for(submission)).unwrap();
            let gpu = readback_bgra(&device, &queue, renderer.texture());
            for (i, (&c, &g)) in cpu.pixels.iter().zip(gpu.iter()).enumerate() {
                assert!(
                    c.abs_diff(g) <= 2,
                    "msaa={samples} offscreen byte {i}: cpu={c} gpu={g}"
                );
            }
        }
    }

    #[test]
    fn cpu_and_gpu_render_region_match_full_and_zoomed_subregion() {
        let Some((device, queue)) = gpu_context() else {
            return;
        };
        let canvas = crate::core::Canvas {
            size: Point { x: 8.0, y: 8.0 },
            origin: Point { x: 4.0, y: 4.0 },
            pixels_per_unit: 4.0,
        };
        // Quad covering top-left quadrant of canvas: model [-1..0] x [0..1] -> canvas [0..4] x [0..4].
        let tl_pos = [
            Point { x: -1.0, y: 1.0 },
            Point { x: 0.0, y: 1.0 },
            Point { x: 0.0, y: 0.0 },
            Point { x: -1.0, y: 0.0 },
        ];
        // Quad covering bottom-right quadrant: model [0..1] x [-1..0] -> canvas [4..8] x [4..8].
        let br_pos = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 1.0, y: 0.0 },
            Point { x: 1.0, y: -1.0 },
            Point { x: 0.0, y: -1.0 },
        ];
        let uv = [
            Point { x: 0.0, y: 1.0 },
            Point { x: 1.0, y: 1.0 },
            Point { x: 1.0, y: 0.0 },
            Point { x: 0.0, y: 0.0 },
        ];
        let idx = [0u16, 2, 1, 0, 3, 2];
        let textures = [
            solid_atlas(220, 60, 40, 255),
            solid_atlas(40, 120, 230, 255),
        ];
        let scene = Scene {
            meshes: vec![
                Mesh {
                    order: 0,
                    flags: 0,
                    visible: true,
                    texture: 0,
                    opacity: 1.0,
                    positions: &tl_pos,
                    uvs: &uv,
                    indices: &idx,
                    masks: &[],
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    blend: ColorBlendMode::Normal,
                    parent_part: None,
                },
                Mesh {
                    order: 1,
                    flags: 0,
                    visible: true,
                    texture: 1,
                    opacity: 1.0,
                    positions: &br_pos,
                    uvs: &uv,
                    indices: &idx,
                    masks: &[],
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    blend: ColorBlendMode::Normal,
                    parent_part: None,
                },
            ],
            offscreens: Vec::new(),
            part_parents: Vec::new(),
            part_offscreens: Vec::new(),
        };
        let mut renderer = Renderer::new(&textures, &device, &queue, 8, 8).unwrap();

        // Full canvas: top-left is red (BGRA [40, 60, 220, 255]), bottom-right is blue ([230, 120, 40, 255]).
        let full = CanvasRect {
            x: 0.0,
            y: 0.0,
            width: 8.0,
            height: 8.0,
        };
        let full_tf = RegionTransform::new(&canvas, full, 8, 8).unwrap();
        let cpu_full =
            crate::raster::render_with_transform(&scene, &textures, 8, 8, full_tf).unwrap();
        let sub = renderer
            .render_scene(&scene, |p| full_tf.to_ndc(p))
            .unwrap();
        device.poll(PollType::wait_for(sub)).unwrap();
        let gpu_full = readback_bgra(&device, &queue, renderer.texture());
        assert_eq!(cpu_full.pixels, gpu_full);
        assert_eq!(&cpu_full.pixels[0..4], &[40, 60, 220, 255]);
        assert_eq!(
            &cpu_full.pixels[(7 * 8 + 7) * 4..(7 * 8 + 7) * 4 + 4],
            &[230, 120, 40, 255]
        );

        // Zoomed sub-region covering only top-left quadrant [0..4] x [0..4] rendered to 8x8.
        let zoom = CanvasRect {
            x: 0.0,
            y: 0.0,
            width: 4.0,
            height: 4.0,
        };
        let zoom_tf = RegionTransform::new(&canvas, zoom, 8, 8).unwrap();
        let cpu_zoom =
            crate::raster::render_with_transform(&scene, &textures, 8, 8, zoom_tf).unwrap();
        let sub = renderer
            .render_scene(&scene, |p| zoom_tf.to_ndc(p))
            .unwrap();
        device.poll(PollType::wait_for(sub)).unwrap();
        let gpu_zoom = readback_bgra(&device, &queue, renderer.texture());
        assert_eq!(cpu_zoom.pixels, gpu_zoom);
        // Every pixel of the zoomed frame must be solid red (no blue quadrant visible).
        for px in cpu_zoom.pixels.as_chunks::<4>().0 {
            assert_eq!(px, &[40, 60, 220, 255]);
        }
    }
}
