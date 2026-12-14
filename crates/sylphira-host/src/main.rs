mod benchmark;
mod cli;
mod icon;
mod udp;

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytemuck::{Pod, Zeroable, bytes_of};
use sylphira::LipSync;
use sylphira_live2d::animation::Motion;
use sylphira_live2d::gpu::{GpuAvatar, GpuOptions, OUTPUT_FORMAT};
use sylphira_live2d::physics::Physics;
use sylphira_live2d::{Live2dModel, Live2dPlayer, LoadLimits, MotionPriority, TrackingController};
use sylphira_vrm::gpu::{GpuOptions as VrmGpuOptions, GpuVrmAvatar};
use sylphira_vrm::{RigState, VrmFraming, VrmLoadLimits, VrmModel, VrmPlayer};
use wgpu::*;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId, WindowLevel};

use cli::{HostOptions, ParseOutcome, RunMode, parse_args, select_alpha_mode, usage};
use udp::UdpTrackingReceiver;

type AppResult<T> = Result<T, Box<dyn std::error::Error>>;

const FRAME_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CompositeUniforms {
    bg_color: [f32; 4],
    unpremultiply: u32,
    is_srgb: u32,
    _pad0: u32,
    _pad1: u32,
}

fn main() -> AppResult<()> {
    let opts = match parse_args(std::env::args_os().skip(1)) {
        Ok(ParseOutcome::Help) => {
            println!("{}", usage());
            return Ok(());
        }
        Ok(ParseOutcome::Run(opts)) => *opts,
        Err(msg) => return Err(msg.into()),
    };

    match &opts.mode {
        RunMode::HeadlessBenchmark { frames, out_json } => {
            benchmark::run_headless_benchmark(&opts, *frames, out_json.as_deref())
        }
        RunMode::DumpSequence { dir } => benchmark::run_dump_sequence(&opts, dir),
        RunMode::Windowed => run_windowed(opts),
    }
}

pub(crate) fn resolve_load_limits(opts: &HostOptions) -> LoadLimits {
    let mut limits = if opts.extreme_limits {
        LoadLimits::extreme()
    } else {
        LoadLimits::default()
    };
    if let Some(max_textures) = opts.max_textures {
        limits.max_textures = max_textures;
    }
    if let Some(max_mb) = opts.max_texture_mb {
        limits.max_texture_bytes = max_mb.saturating_mul(1024 * 1024);
    }
    limits
}

pub(crate) fn load_model_and_player(opts: &HostOptions) -> AppResult<(Live2dModel, Live2dPlayer)> {
    let limits = resolve_load_limits(opts);
    // SAFETY: The operator passes a trusted local Cubism Core library and model manifest.
    let mut model =
        unsafe { Live2dModel::open_with_limits(&opts.core_path, &opts.model_path, limits)? };
    if let Some(vtube_path) = &opts.vtube_config {
        model.load_vtube_config(vtube_path)?;
    }
    let mut player = Live2dPlayer::from_model(&model)?;
    if !opts.use_physics {
        player.physics = None;
    }
    if !opts.use_breath {
        player.breath.set_enabled(false);
    }
    if let Some(motion_path) = &opts.motion_path {
        let clip = Motion::open(motion_path)?;
        player.motion.add_clip("Custom", clip);
        player.start_motion("Custom", 0, MotionPriority::Force);
    }
    if let Some(exp_name) = &opts.expression
        && !player.set_expression(exp_name)
    {
        return Err(format!("expression '{exp_name}' was not found in model").into());
    }
    Ok((model, player))
}

pub(crate) fn resolve_vrm_load_limits(opts: &HostOptions) -> VrmLoadLimits {
    let mut limits = if opts.extreme_limits {
        VrmLoadLimits::extreme()
    } else {
        VrmLoadLimits::default()
    };
    if let Some(max_textures) = opts.max_textures {
        limits.max_textures = max_textures;
    }
    if let Some(max_mb) = opts.max_texture_mb {
        limits.max_texture_bytes = max_mb.saturating_mul(1024 * 1024);
    }
    limits
}

pub(crate) fn load_vrm_scene(opts: &HostOptions) -> AppResult<(VrmModel, RigState, VrmPlayer)> {
    let limits = resolve_vrm_load_limits(opts);
    let model = VrmModel::open_with_limits(&opts.model_path, limits)?;
    let mut rig = RigState::new(&model);
    rig.physics_enabled = opts.use_physics;
    let mut player = VrmPlayer::from_model(&model);
    if !opts.use_breath {
        player.breath_enabled = false;
    }
    if let Some(exp_name) = &opts.expression
        && !player.set_expression(exp_name)
    {
        return Err(format!("expression '{exp_name}' was not found in VRM model").into());
    }
    player.step(&model, &mut rig, 0.0);
    Ok((model, rig, player))
}

enum LoadedScene {
    Live2d(Box<Live2dModel>, Box<Live2dPlayer>),
    Vrm(Box<VrmModel>, Box<RigState>, Box<VrmPlayer>),
}

fn run_windowed(opts: HostOptions) -> AppResult<()> {
    let loaded = if opts.is_vrm() {
        let (model, rig, player) = load_vrm_scene(&opts)?;
        LoadedScene::Vrm(Box::new(model), Box::new(rig), Box::new(player))
    } else {
        let (model, player) = load_model_and_player(&opts)?;
        LoadedScene::Live2d(Box::new(model), Box::new(player))
    };
    let udp = UdpTrackingReceiver::bind(
        opts.bind_addr,
        opts.vmc_udp,
        opts.ifacialmocap_udp,
        opts.json_udp,
    )?;

    let mut app = HostApp {
        opts,
        loaded: Some(loaded),
        udp: Some(udp),
        state: None,
        failed: None,
    };
    let events = EventLoop::new()?;
    events.run_app(&mut app)?;
    if let Some(err) = app.failed {
        return Err(err);
    }
    Ok(())
}

struct HostApp {
    opts: HostOptions,
    loaded: Option<LoadedScene>,
    udp: Option<UdpTrackingReceiver>,
    state: Option<WindowState>,
    failed: Option<Box<dyn std::error::Error>>,
}

struct Compositor {
    pipeline: RenderPipeline,
    bind_group_layout: BindGroupLayout,
    sampler: Sampler,
    uniform_buffer: Buffer,
    bind_group: BindGroup,
}

impl Compositor {
    fn new(
        device: &Device,
        queue: &Queue,
        target_format: TextureFormat,
        avatar_view: &TextureView,
        alpha_mode: CompositeAlphaMode,
        opts: &HostOptions,
    ) -> Self {
        let shader = device.create_shader_module(include_wgsl!("composite.wgsl"));
        let bind_group_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("Sylphira host composite layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("Sylphira host sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let uniforms = make_uniforms(target_format, alpha_mode, opts);
        let uniform_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("Sylphira host composite uniforms"),
            size: std::mem::size_of::<CompositeUniforms>() as BufferAddress,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&uniform_buffer, 0, bytes_of(&uniforms));

        let bind_group = create_composite_bind_group(
            device,
            &bind_group_layout,
            avatar_view,
            &sampler,
            &uniform_buffer,
        );
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("Sylphira host composite pipeline layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("Sylphira host composite pipeline"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: target_format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
            }),
            multiview: None,
            cache: None,
        });

        Self {
            pipeline,
            bind_group_layout,
            sampler,
            uniform_buffer,
            bind_group,
        }
    }

    fn update_avatar_view(&mut self, device: &Device, avatar_view: &TextureView) {
        self.bind_group = create_composite_bind_group(
            device,
            &self.bind_group_layout,
            avatar_view,
            &self.sampler,
            &self.uniform_buffer,
        );
    }
}

fn create_composite_bind_group(
    device: &Device,
    layout: &BindGroupLayout,
    avatar_view: &TextureView,
    sampler: &Sampler,
    uniform_buffer: &Buffer,
) -> BindGroup {
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("Sylphira host composite bind group"),
        layout,
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(avatar_view),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::Sampler(sampler),
            },
            BindGroupEntry {
                binding: 2,
                resource: uniform_buffer.as_entire_binding(),
            },
        ],
    })
}

fn make_uniforms(
    format: TextureFormat,
    alpha_mode: CompositeAlphaMode,
    opts: &HostOptions,
) -> CompositeUniforms {
    let bg_color = if let Some([r, g, b]) = opts.chroma_key {
        [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            1.0,
        ]
    } else if opts.transparent {
        [0.0, 0.0, 0.0, 0.0]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    CompositeUniforms {
        bg_color,
        unpremultiply: u32::from(
            opts.transparent && alpha_mode == CompositeAlphaMode::PostMultiplied,
        ),
        is_srgb: u32::from(format.is_srgb()),
        _pad0: 0,
        _pad1: 0,
    }
}

enum HostAvatar {
    Live2d {
        avatar: Box<GpuAvatar>,
        player: Box<Live2dPlayer>,
        saved_physics: Option<Physics>,
    },
    Vrm {
        avatar: Box<GpuVrmAvatar>,
        rig: Box<RigState>,
        player: Box<VrmPlayer>,
    },
}

impl HostAvatar {
    fn texture_view(&self) -> &TextureView {
        match self {
            Self::Live2d { avatar, .. } => avatar.texture_view(),
            Self::Vrm { avatar, .. } => avatar.texture_view(),
        }
    }

    fn resize(&mut self, width: u32, height: u32) -> AppResult<()> {
        match self {
            Self::Live2d { avatar, .. } => avatar.resize(width, height)?,
            Self::Vrm { avatar, .. } => avatar.resize(width, height)?,
        }
        Ok(())
    }

    fn render(&mut self) -> AppResult<()> {
        match self {
            Self::Live2d { avatar, .. } => {
                avatar.render()?;
            }
            Self::Vrm { avatar, rig, .. } => {
                avatar.render(rig, VrmFraming::Full)?;
            }
        }
        Ok(())
    }
}

struct WindowState {
    window: Arc<Window>,
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    device: Device,
    queue: Queue,
    host_avatar: HostAvatar,
    compositor: Compositor,
    tracking: TrackingController,
    udp: UdpTrackingReceiver,
    motion_slots: Vec<(String, usize)>,
    expression_names: Vec<String>,
    expression_cursor: Option<usize>,
    trigger_group: Option<String>,
    follow_cursor: bool,
    cursor_pos: Option<(f32, f32)>,
    paused: bool,
    last_tick: Instant,
    next_frame: Instant,
    drawable: bool,
    occluded: bool,
    hit_cursor: usize,
}

impl WindowState {
    async fn open(
        window: Arc<Window>,
        loaded: LoadedScene,
        udp: UdpTrackingReceiver,
        opts: &HostOptions,
    ) -> AppResult<Self> {
        let instance = Instance::new(&InstanceDescriptor::from_env_or_default());
        let surface = instance.create_surface(window.clone())?;
        let adapter = instance
            .request_adapter(&RequestAdapterOptions {
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await?;
        let info = adapter.get_info();
        println!("{} ({:?})", info.name, info.backend);
        let (device, queue) = adapter.request_device(&DeviceDescriptor::default()).await?;

        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or("adapter cannot present to the host window")?;
        let caps = surface.get_capabilities(&adapter);
        if caps.formats.contains(&OUTPUT_FORMAT) {
            config.format = OUTPUT_FORMAT;
        }
        config.alpha_mode = select_alpha_mode(&caps.alpha_modes, opts.transparent);
        config.present_mode = PresentMode::Fifo;

        let mut tracking = TrackingController::new();
        let (host_avatar, motion_slots, expression_names) = match loaded {
            LoadedScene::Live2d(model, player) => {
                let avatar = GpuAvatar::new_with_options(
                    *model,
                    &device,
                    &queue,
                    config.width,
                    config.height,
                    GpuOptions {
                        msaa_samples: opts.msaa_samples,
                        ..GpuOptions::default()
                    },
                )?;
                if let Some(vtube) = avatar.vtube_config() {
                    tracking.set_vtube_mappings(vtube.parameter_settings.clone());
                }
                let motion_slots = collect_motion_slots(&player);
                let expression_names: Vec<String> = player
                    .expression
                    .expression_names()
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                (
                    HostAvatar::Live2d {
                        avatar: Box::new(avatar),
                        player,
                        saved_physics: None,
                    },
                    motion_slots,
                    expression_names,
                )
            }
            LoadedScene::Vrm(model, rig, player) => {
                let expression_names: Vec<String> = player
                    .expression_names(&model)
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                let avatar = GpuVrmAvatar::new_with_options(
                    *model,
                    &device,
                    &queue,
                    config.width,
                    config.height,
                    VrmGpuOptions {
                        msaa_samples: opts.msaa_samples,
                        ..VrmGpuOptions::default()
                    },
                )?;
                (
                    HostAvatar::Vrm {
                        avatar: Box::new(avatar),
                        rig,
                        player,
                    },
                    Vec::new(),
                    expression_names,
                )
            }
        };

        surface.configure(&device, &config);
        let compositor = Compositor::new(
            &device,
            &queue,
            config.format,
            host_avatar.texture_view(),
            config.alpha_mode,
            opts,
        );

        let expression_cursor = opts
            .expression
            .as_deref()
            .and_then(|name| expression_names.iter().position(|n| n == name));

        let now = Instant::now();
        Ok(Self {
            window,
            surface,
            config,
            device,
            queue,
            host_avatar,
            compositor,
            tracking,
            udp,
            motion_slots,
            expression_names,
            expression_cursor,
            trigger_group: opts.trigger_motion.clone(),
            follow_cursor: opts.follow_cursor,
            cursor_pos: None,
            paused: false,
            last_tick: now,
            next_frame: now,
            drawable: true,
            occluded: false,
            hit_cursor: 0,
        })
    }

    fn resize(&mut self, size: PhysicalSize<u32>) -> AppResult<()> {
        self.drawable = size.width != 0 && size.height != 0;
        if self.drawable {
            self.host_avatar.resize(size.width, size.height)?;
            self.compositor
                .update_avatar_view(&self.device, self.host_avatar.texture_view());
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(&self.device, &self.config);
            self.window.request_redraw();
        }
        Ok(())
    }

    fn trigger_default_motion(&mut self) {
        let HostAvatar::Live2d { player, .. } = &mut self.host_avatar else {
            return;
        };
        if let Some(group) = &self.trigger_group {
            let count = player.motion.motion_count(group);
            if count > 0 {
                let idx = self.hit_cursor % count;
                self.hit_cursor = self.hit_cursor.wrapping_add(1);
                let _ = player.start_motion(group, idx, MotionPriority::Force);
                return;
            }
        }
        if let Some((group, idx)) = self.motion_slots.first().cloned() {
            let _ = player.start_motion(&group, idx, MotionPriority::Force);
        }
    }

    fn trigger_slot(&mut self, slot: usize) {
        let HostAvatar::Live2d { player, .. } = &mut self.host_avatar else {
            return;
        };
        if let Some((group, idx)) = self.motion_slots.get(slot).cloned() {
            let _ = player.start_motion(&group, idx, MotionPriority::Force);
        }
    }

    fn cycle_expression(&mut self) {
        if self.expression_names.is_empty() {
            return;
        }
        self.expression_cursor = match self.expression_cursor {
            None => Some(0),
            Some(i) if i + 1 < self.expression_names.len() => Some(i + 1),
            Some(_) => None,
        };
        match &mut self.host_avatar {
            HostAvatar::Live2d { player, .. } => match self.expression_cursor {
                Some(idx) => {
                    let name = self.expression_names[idx].clone();
                    let _ = player.set_expression(&name);
                }
                None => player.clear_expression(),
            },
            HostAvatar::Vrm { player, .. } => match self.expression_cursor {
                Some(idx) => {
                    let name = self.expression_names[idx].clone();
                    let _ = player.set_expression(&name);
                }
                None => player.clear_expression(),
            },
        }
    }

    fn toggle_physics(&mut self) {
        match &mut self.host_avatar {
            HostAvatar::Live2d {
                player,
                saved_physics,
                ..
            } => {
                if let Some(physics) = player.physics.take() {
                    *saved_physics = Some(physics);
                } else if let Some(mut physics) = saved_physics.take() {
                    physics.reset();
                    player.physics = Some(physics);
                }
            }
            HostAvatar::Vrm { avatar, rig, .. } => {
                rig.physics_enabled = !rig.physics_enabled;
                if rig.physics_enabled {
                    rig.reset_physics(avatar.model());
                }
            }
        }
    }

    fn handle_click(&mut self, borderless_or_transparent: bool) {
        let mut matched_motion = false;
        if let HostAvatar::Live2d { avatar, player, .. } = &mut self.host_avatar
            && let Some((x, y)) = self.cursor_pos
            && let Ok(hits) = avatar.hit_test_frame(x, y)
            && !hits.is_empty()
        {
            let mut target_group: Option<String> = None;
            for area in &hits {
                for candidate in [
                    format!("Tap@{area}"),
                    format!("Tap{area}"),
                    (*area).to_owned(),
                ] {
                    if let Some(found) = player
                        .motion
                        .motion_groups()
                        .into_iter()
                        .find(|g| g.eq_ignore_ascii_case(&candidate))
                    {
                        target_group = Some(found.to_owned());
                        break;
                    }
                }
                if target_group.is_some() {
                    break;
                }
            }
            let group = target_group
                .or_else(|| self.trigger_group.clone())
                .or_else(|| self.motion_slots.first().map(|(group, _)| group.clone()));
            if let Some(group) = group {
                let count = player.motion.motion_count(&group);
                if count > 0 {
                    let idx = self.hit_cursor % count;
                    self.hit_cursor = self.hit_cursor.wrapping_add(1);
                    matched_motion = player.start_motion(&group, idx, MotionPriority::Normal);
                }
            }
        }
        if !matched_motion && borderless_or_transparent {
            let _ = self.window.drag_window();
        }
    }

    fn redraw(&mut self) -> AppResult<bool> {
        if !self.drawable || self.occluded {
            return Ok(false);
        }
        let now = Instant::now();
        let dt = (now - self.last_tick).as_secs_f32().clamp(0.0, 0.1);
        self.last_tick = now;
        self.next_frame = now + FRAME_INTERVAL;

        if let Some(packet) = self.udp.poll_latest() {
            self.tracking.push_frame(packet);
        }

        if !self.paused {
            self.tracking.step(dt);
            let tracking_active =
                self.tracking.weight() > 0.0 || self.tracking.is_tracking_active();
            match &mut self.host_avatar {
                HostAvatar::Live2d { avatar, player, .. } => {
                    if tracking_active {
                        player.set_tracking(Some(self.tracking.to_tracking_inputs()));
                        if self.follow_cursor {
                            player.clear_look_at();
                        }
                    } else {
                        player.set_tracking(None);
                    }
                    player.apply_to_gpu(avatar, dt)?;
                }
                HostAvatar::Vrm {
                    avatar,
                    rig,
                    player,
                } => {
                    if tracking_active {
                        let inputs = self.tracking.to_tracking_inputs();
                        let mouth_open = inputs
                            .parameters
                            .get("ParamMouthOpenY")
                            .copied()
                            .unwrap_or(0.0);
                        let mouth_form = inputs
                            .parameters
                            .get("ParamMouthForm")
                            .copied()
                            .unwrap_or(0.0);
                        player.set_lip_sync(LipSync::new(mouth_open, mouth_form));
                        if !self.follow_cursor {
                            let gx = inputs
                                .parameters
                                .get("ParamEyeBallX")
                                .copied()
                                .unwrap_or(0.0);
                            let gy = inputs
                                .parameters
                                .get("ParamEyeBallY")
                                .copied()
                                .unwrap_or(0.0);
                            player.set_look_at(gx, gy);
                        }
                    }
                    player.step(avatar.model(), rig, dt);
                }
            }
        }

        let frame = match self.surface.get_current_texture() {
            Ok(frame) => frame,
            Err(SurfaceError::Outdated | SurfaceError::Lost) => {
                self.surface.configure(&self.device, &self.config);
                self.window.request_redraw();
                return Ok(false);
            }
            Err(SurfaceError::Timeout) => return Ok(false),
            Err(error) => return Err(error.into()),
        };

        self.host_avatar.render()?;
        let view = frame.texture.create_view(&TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&CommandEncoderDescriptor {
                label: Some("Sylphira host presentation"),
            });
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("Sylphira host composite"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.compositor.pipeline);
            pass.set_bind_group(0, &self.compositor.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.window.pre_present_notify();
        frame.present();
        Ok(true)
    }
}

fn collect_motion_slots(player: &Live2dPlayer) -> Vec<(String, usize)> {
    let mut slots = Vec::new();
    for group in player.motion.motion_groups() {
        if group.eq_ignore_ascii_case("idle") {
            continue;
        }
        let count = player.motion.motion_count(group);
        for index in 0..count {
            slots.push((group.to_owned(), index));
        }
    }
    if slots.is_empty() {
        for group in player.motion.motion_groups() {
            let count = player.motion.motion_count(group);
            for index in 0..count {
                slots.push((group.to_owned(), index));
            }
        }
    }
    slots
}

impl ApplicationHandler for HostApp {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let opened = (|| -> AppResult<WindowState> {
            let mut attrs = Window::default_attributes()
                .with_title(self.opts.caption.clone())
                .with_inner_size(PhysicalSize::new(self.opts.width, self.opts.height))
                .with_transparent(self.opts.transparent)
                .with_decorations(!self.opts.borderless);
            if self.opts.always_on_top {
                attrs = attrs.with_window_level(WindowLevel::AlwaysOnTop);
            }
            let window = events.create_window(icon::apply(attrs))?;
            let loaded = self.loaded.take().ok_or("host model already loaded")?;
            let udp = self.udp.take().ok_or("host UDP sockets already moved")?;
            pollster::block_on(WindowState::open(Arc::new(window), loaded, udp, &self.opts))
        })();
        match opened {
            Ok(state) => {
                state.window.request_redraw();
                self.state = Some(state);
            }
            Err(err) => {
                self.failed = Some(err);
                events.exit();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(state) = self.state.as_mut().filter(|s| s.window.id() == id) else {
            return;
        };
        let result = match event {
            WindowEvent::CloseRequested => {
                events.exit();
                Ok(())
            }
            WindowEvent::Resized(size) => state.resize(size),
            WindowEvent::Occluded(occluded) => {
                state.occluded = occluded;
                if !occluded {
                    state.window.request_redraw();
                }
                Ok(())
            }
            WindowEvent::CursorMoved { position, .. } => {
                let x = position.x as f32;
                let y = position.y as f32;
                state.cursor_pos = Some((x, y));
                if state.follow_cursor && !state.tracking.is_tracking_active() {
                    let w = state.config.width.max(1) as f32;
                    let h = state.config.height.max(1) as f32;
                    let nx = (x / w) * 2.0 - 1.0;
                    let ny = 1.0 - (y / h) * 2.0;
                    match &mut state.host_avatar {
                        HostAvatar::Live2d { player, .. } => player.set_look_at(nx, ny),
                        HostAvatar::Vrm { player, .. } => player.set_look_at(nx, ny),
                    }
                }
                Ok(())
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                state.handle_click(self.opts.borderless || self.opts.transparent);
                state.window.request_redraw();
                Ok(())
            }
            WindowEvent::KeyboardInput { event: key, .. }
                if key.state == ElementState::Pressed && !key.repeat =>
            {
                match key.logical_key.as_ref() {
                    Key::Named(NamedKey::Escape) => events.exit(),
                    Key::Named(NamedKey::Space) => {
                        state.paused = !state.paused;
                        state.last_tick = Instant::now();
                        state.window.request_redraw();
                    }
                    Key::Character("r" | "R") => {
                        match &mut state.host_avatar {
                            HostAvatar::Live2d { player, .. } => player.reset(),
                            HostAvatar::Vrm {
                                avatar,
                                rig,
                                player,
                            } => {
                                player.reset();
                                rig.reset_physics(avatar.model());
                            }
                        }
                        state.tracking.reset();
                        state.expression_cursor = None;
                        state.paused = false;
                        state.last_tick = Instant::now();
                        state.window.request_redraw();
                    }
                    Key::Named(NamedKey::Enter) => {
                        state.trigger_default_motion();
                        state.window.request_redraw();
                    }
                    Key::Character("e" | "E") => {
                        state.cycle_expression();
                        state.window.request_redraw();
                    }
                    Key::Character("c" | "C") => {
                        let _ = state.tracking.calibrate_current();
                    }
                    Key::Character("p" | "P") => {
                        state.toggle_physics();
                    }
                    Key::Character("b" | "B") => match &mut state.host_avatar {
                        HostAvatar::Live2d { player, .. } => {
                            let next = !player.breath.is_enabled();
                            player.breath.set_enabled(next);
                        }
                        HostAvatar::Vrm { player, .. } => {
                            player.breath_enabled = !player.breath_enabled;
                        }
                    },
                    Key::Character(digit) if digit.len() == 1 => {
                        if let Some(ch) = digit.chars().next()
                            && ('1'..='9').contains(&ch)
                        {
                            let slot = (ch as usize) - ('1' as usize);
                            state.trigger_slot(slot);
                            state.window.request_redraw();
                        }
                    }
                    _ => {}
                }
                Ok(())
            }
            WindowEvent::RedrawRequested => state.redraw().map(|_| ()),
            _ => Ok(()),
        };
        if let Err(err) = result {
            self.failed = Some(err);
            events.exit();
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let now = Instant::now();
        if let Some(state) = &self.state
            && state.drawable
            && !state.occluded
            && (!state.paused || !state.udp.is_empty())
        {
            if now >= state.next_frame {
                state.window.request_redraw();
            }
            events.set_control_flow(ControlFlow::WaitUntil(
                state.next_frame.max(now + Duration::from_millis(1)),
            ));
        } else {
            events.set_control_flow(ControlFlow::Wait);
        }
    }
}
