use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::wire::{Format, Framing};
use crate::{MAX_DIMENSION, STEP_INTERVAL};
use sylphira::{Avatar, AvatarState, Frame, LipSync, SpriteAvatar, StaticAvatar};
use sylphira_live2d::{
    CanvasRect, Live2dModel, Live2dPlayer, LoadLimits,
    gpu::{GpuAvatar, GpuOptions as Live2dGpuOptions},
};
use sylphira_vrm::{
    RigState, VrmFraming, VrmLoadLimits, VrmModel, VrmPlayer,
    gpu::{GpuOptions as VrmGpuOptions, GpuVrmAvatar},
    raster,
};

#[derive(Clone, Copy)]
pub struct OutputSize {
    pub width: u32,
    pub height: u32,
}

impl OutputSize {
    pub fn new(width: u32, height: u32) -> Result<Self, &'static str> {
        if ![width, height]
            .into_iter()
            .all(|dimension| (1..=MAX_DIMENSION).contains(&dimension))
        {
            return Err("invalid_dimensions");
        }
        Ok(Self { width, height })
    }
}

pub struct RenderModel {
    backend: RenderBackend,
    size: OutputSize,
}

enum RenderBackend {
    Sprite {
        avatar: Box<dyn Avatar>,
        frame: Frame,
        framing: Framing,
    },
    Live2d(Box<Live2dSession>),
    Vrm(Box<VrmSession>),
}

impl RenderModel {
    pub fn open(
        format: Format,
        requested_model: &Path,
        requested_core: Option<&Path>,
        size: OutputSize,
        framing: Framing,
        extreme_limits: bool,
    ) -> Result<Self, &'static str> {
        let model = canonical_local_path(requested_model).ok_or("invalid_model_path")?;
        let backend = match format {
            Format::Sprite => {
                if requested_core.is_some() {
                    return Err("unexpected_cubism_core");
                }
                let avatar: Box<dyn Avatar> = if model.is_dir() {
                    check_sprite_directory(&model)?;
                    Box::new(SpriteAvatar::open(model).map_err(|_| "sprite_open_failed")?)
                } else if model.is_file() && has_suffix(&model, ".png") {
                    sprite_pixels(&model)?;
                    Box::new(StaticAvatar::open(model).map_err(|_| "sprite_open_failed")?)
                } else {
                    return Err("invalid_sprite_path");
                };
                let frame = Frame {
                    width: size.width,
                    height: size.height,
                    pixels: vec![0; (size.width * size.height * 4) as usize],
                };
                RenderBackend::Sprite {
                    avatar,
                    frame,
                    framing,
                }
            }
            Format::Live2d => {
                if !model.is_file() || !has_suffix(&model, ".model3.json") {
                    return Err("invalid_live2d_path");
                }
                let core = trusted_core(requested_core)?;
                RenderBackend::Live2d(Box::new(Live2dSession::open(
                    &core,
                    &model,
                    size,
                    framing,
                    extreme_limits,
                )?))
            }
            Format::Vrm => {
                if requested_core.is_some() {
                    return Err("unexpected_cubism_core");
                }
                if !model.is_file() || !has_suffix(&model, ".vrm") {
                    return Err("invalid_vrm_path");
                }
                RenderBackend::Vrm(Box::new(VrmSession::open(
                    &model,
                    size,
                    framing,
                    extreme_limits,
                )?))
            }
        };
        Ok(Self { backend, size })
    }

    pub fn set_state(&mut self, state: AvatarState) -> bool {
        match &mut self.backend {
            RenderBackend::Sprite { avatar, .. } => avatar.set_state(state),
            RenderBackend::Live2d(session) => session.set_state(state),
            RenderBackend::Vrm(session) => session.set_state(state),
        }
    }

    pub fn set_lip_sync(&mut self, lip: LipSync) -> bool {
        match &mut self.backend {
            RenderBackend::Sprite { avatar, .. } => avatar.set_lip_sync(lip),
            RenderBackend::Live2d(session) => session.set_lip_sync(lip),
            RenderBackend::Vrm(session) => session.set_lip_sync(lip),
        }
    }

    pub fn advance(&mut self, elapsed: Duration) -> bool {
        match &mut self.backend {
            RenderBackend::Sprite { avatar, .. } => avatar.advance(elapsed),
            RenderBackend::Live2d(session) => session.advance(elapsed),
            RenderBackend::Vrm(session) => session.advance(elapsed),
        }
    }

    pub fn next_frame_due(&self) -> Option<Duration> {
        match &self.backend {
            RenderBackend::Sprite { avatar, .. } => avatar.next_frame_due(),
            RenderBackend::Live2d(session) => session.next_frame_due(),
            RenderBackend::Vrm(session) => session.next_frame_due(),
        }
    }

    pub fn prepare_frame(&mut self) -> Option<&Frame> {
        let frame = match &mut self.backend {
            RenderBackend::Sprite {
                avatar,
                frame,
                framing,
            } => {
                draw_sprite(avatar.frame(), frame, *framing);
                frame
            }
            RenderBackend::Live2d(session) => session.prepare_frame()?,
            RenderBackend::Vrm(session) => session.prepare_frame()?,
        };
        let valid = frame.width == self.size.width
            && frame.height == self.size.height
            && frame.pixels.len() == (self.size.width * self.size.height * 4) as usize;
        valid.then_some(frame)
    }
}

enum Live2dBackend {
    Gpu(Box<GpuBackend>),
    Cpu(Box<Live2dModel>),
}

struct GpuReadback {
    device: wgpu::Device,
    queue: wgpu::Queue,
    staging_buffer: wgpu::Buffer,
    row_bytes: u32,
    padded_row_bytes: u32,
}

impl GpuReadback {
    fn new(device: wgpu::Device, queue: wgpu::Queue, size: OutputSize, label: &str) -> Self {
        let row_bytes = size.width * 4;
        let padded_row_bytes = row_bytes.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let staging_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: u64::from(padded_row_bytes) * u64::from(size.height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            device,
            queue,
            staging_buffer,
            row_bytes,
            padded_row_bytes,
        }
    }

    fn read_texture(&self, texture: &wgpu::Texture, output: &mut Frame) -> bool {
        let size = texture.size();
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Embed texture readback"),
            });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_row_bytes),
                    rows_per_image: None,
                },
            },
            size,
        );
        let (send, recv) = std::sync::mpsc::sync_channel(1);
        let submission = self.queue.submit([encoder.finish()]);
        let slice = self.staging_buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result);
        });
        if self
            .device
            .poll(wgpu::PollType::wait_for(submission))
            .is_err()
        {
            return false;
        }
        if !matches!(recv.recv(), Ok(Ok(()))) {
            return false;
        }
        {
            let mapped = slice.get_mapped_range();
            let row_bytes = self.row_bytes as usize;
            let padded = self.padded_row_bytes as usize;
            let height = size.height as usize;
            if padded == row_bytes {
                output.pixels.copy_from_slice(&mapped[..row_bytes * height]);
            } else {
                for (dst_row, src_row) in output
                    .pixels
                    .chunks_exact_mut(row_bytes)
                    .zip(mapped.chunks_exact(padded))
                {
                    dst_row.copy_from_slice(&src_row[..row_bytes]);
                }
            }
        }
        self.staging_buffer.unmap();
        true
    }
}

fn init_headless_wgpu() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        compatible_surface: None,
        ..Default::default()
    }))
    .ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

struct GpuBackend {
    avatar: GpuAvatar,
    readback: GpuReadback,
}

fn embed_max_texture_dimension(size: OutputSize) -> Option<u32> {
    let target = size
        .width
        .max(size.height)
        .saturating_mul(2)
        .clamp(1024, 4096);
    Some(target.next_power_of_two())
}

impl GpuBackend {
    fn try_init(
        model: Live2dModel,
        size: OutputSize,
    ) -> std::result::Result<Self, Option<Box<Live2dModel>>> {
        let Some((device, queue)) = init_headless_wgpu() else {
            return Err(Some(Box::new(model)));
        };
        let options = Live2dGpuOptions {
            msaa_samples: 1,
            max_texture_dimension: embed_max_texture_dimension(size),
        };
        let Ok(avatar) =
            GpuAvatar::new_with_options(model, &device, &queue, size.width, size.height, options)
        else {
            return Err(None);
        };
        let readback = GpuReadback::new(device, queue, size, "Live2D embed readback");
        Ok(Self { avatar, readback })
    }

    fn render_into(&mut self, region: Option<CanvasRect>, output: &mut Frame) -> bool {
        let render_result = match region {
            Some(region) => self.avatar.render_region(region),
            None => self.avatar.render(),
        };
        if render_result.is_err() {
            return false;
        }
        self.readback.read_texture(self.avatar.texture(), output)
    }
}

enum VrmBackend {
    Gpu {
        avatar: Box<GpuVrmAvatar>,
        readback: GpuReadback,
    },
    Cpu(Box<VrmModel>),
}

impl VrmBackend {
    fn model(&self) -> &VrmModel {
        match self {
            Self::Gpu { avatar, .. } => avatar.model(),
            Self::Cpu(model) => model,
        }
    }
}

struct VrmSession {
    backend: VrmBackend,
    rig: RigState,
    player: VrmPlayer,
    state: AvatarState,
    lip_sync: LipSync,
    framing: VrmFraming,
    frame: Frame,
    dirty: bool,
}

impl VrmSession {
    fn open(
        model_path: &Path,
        size: OutputSize,
        framing: Framing,
        extreme_limits: bool,
    ) -> Result<Self, &'static str> {
        let limits = if extreme_limits {
            VrmLoadLimits::extreme()
        } else {
            VrmLoadLimits::default()
        };
        let open_model = || VrmModel::open_with_limits(model_path, limits);
        let model = open_model().map_err(|_| "vrm_open_failed")?;
        let mut rig = RigState::new(&model);
        let mut player = VrmPlayer::from_model(&model);
        player.step(&model, &mut rig, 0.0);

        let vrm_framing = match framing {
            Framing::Full => VrmFraming::Full,
            Framing::Waist => VrmFraming::Waist,
            Framing::Bust => VrmFraming::Bust,
        };

        let use_cpu = std::env::var_os("SYLPHIRA_EMBED_BACKEND")
            .is_some_and(|value| value.eq_ignore_ascii_case("cpu"));
        let backend = if use_cpu {
            VrmBackend::Cpu(Box::new(model))
        } else if let Some((device, queue)) = init_headless_wgpu() {
            let options = VrmGpuOptions {
                msaa_samples: 1,
                max_texture_dimension: embed_max_texture_dimension(size),
            };
            match GpuVrmAvatar::new_with_options(
                model,
                &device,
                &queue,
                size.width,
                size.height,
                options,
            ) {
                Ok(avatar) => VrmBackend::Gpu {
                    avatar: Box::new(avatar),
                    readback: GpuReadback::new(device, queue, size, "VRM embed readback"),
                },
                Err(_) => {
                    let model = open_model().map_err(|_| "vrm_open_failed")?;
                    VrmBackend::Cpu(Box::new(model))
                }
            }
        } else {
            VrmBackend::Cpu(Box::new(model))
        };

        Ok(Self {
            backend,
            rig,
            player,
            state: AvatarState::Idle,
            lip_sync: LipSync::default(),
            framing: vrm_framing,
            frame: Frame {
                width: size.width,
                height: size.height,
                pixels: vec![0; (size.width * size.height * 4) as usize],
            },
            dirty: true,
        })
    }

    fn set_state(&mut self, state: AvatarState) -> bool {
        if self.state == state {
            return false;
        }
        self.state = state;
        self.player.set_state(state);
        false
    }

    fn set_lip_sync(&mut self, lip: LipSync) -> bool {
        let clean = LipSync::new(lip.open, lip.form);
        if self.lip_sync == clean {
            return false;
        }
        self.lip_sync = clean;
        self.player.set_lip_sync(clean);
        false
    }

    fn advance(&mut self, elapsed: Duration) -> bool {
        let model = self.backend.model();
        self.player
            .step(model, &mut self.rig, elapsed.as_secs_f32());
        self.dirty = true;
        true
    }

    fn next_frame_due(&self) -> Option<Duration> {
        Some(STEP_INTERVAL)
    }

    fn prepare_frame(&mut self) -> Option<&Frame> {
        if self.dirty {
            match &mut self.backend {
                VrmBackend::Gpu { avatar, readback } => {
                    if avatar.render(&self.rig, self.framing).is_err() {
                        return None;
                    }
                    if !readback.read_texture(avatar.texture(), &mut self.frame) {
                        return None;
                    }
                }
                VrmBackend::Cpu(model) => {
                    raster::render_to_frame(model, &self.rig, self.framing, &mut self.frame);
                }
            }
            self.dirty = false;
        }
        Some(&self.frame)
    }
}

struct Live2dSession {
    backend: Live2dBackend,
    player: Live2dPlayer,
    state: AvatarState,
    lip_sync: LipSync,
    framing_region: Option<CanvasRect>,
    frame: Frame,
    dirty: bool,
}

impl Live2dSession {
    fn open(
        core: &Path,
        model_path: &Path,
        size: OutputSize,
        framing: Framing,
        extreme_limits: bool,
    ) -> Result<Self, &'static str> {
        let limits = if extreme_limits {
            LoadLimits::extreme()
        } else {
            LoadLimits::standard()
        };
        // The native host supplies the trusted Core path and a user-approved
        // model. Core and the model parser execute in this disposable child.
        let open_model = || unsafe { Live2dModel::open_with_limits(core, model_path, limits) };
        let mut model = open_model().map_err(|_| "live2d_open_failed")?;
        let mut player = Live2dPlayer::from_model(&model).map_err(|_| "live2d_open_failed")?;
        let (pose, _) = player.step(0.0);
        model
            .apply_model_pose(&pose)
            .map_err(|_| "live2d_render_failed")?;
        let framing_region = compute_live2d_framing(&model, framing, size)?;

        let use_cpu = std::env::var_os("SYLPHIRA_EMBED_BACKEND")
            .is_some_and(|value| value.eq_ignore_ascii_case("cpu"));
        let backend = if use_cpu {
            Live2dBackend::Cpu(Box::new(model))
        } else {
            match GpuBackend::try_init(model, size) {
                Ok(gpu) => Live2dBackend::Gpu(Box::new(gpu)),
                Err(Some(model)) => Live2dBackend::Cpu(model),
                Err(None) => {
                    let mut model = open_model().map_err(|_| "live2d_open_failed")?;
                    model
                        .apply_model_pose(&pose)
                        .map_err(|_| "live2d_render_failed")?;
                    Live2dBackend::Cpu(Box::new(model))
                }
            }
        };

        Ok(Self {
            backend,
            player,
            state: AvatarState::Idle,
            lip_sync: LipSync::default(),
            framing_region,
            frame: Frame {
                width: size.width,
                height: size.height,
                pixels: vec![0; (size.width * size.height * 4) as usize],
            },
            dirty: true,
        })
    }

    fn set_state(&mut self, state: AvatarState) -> bool {
        if self.state == state {
            return false;
        }
        self.state = state;
        self.player.apply_state_preset(state);
        false
    }

    fn set_lip_sync(&mut self, lip: LipSync) -> bool {
        let clean = LipSync::new(lip.open, lip.form);
        if self.lip_sync == clean {
            return false;
        }
        self.lip_sync = clean;
        self.player.set_lip_sync(clean);
        false
    }

    fn advance(&mut self, elapsed: Duration) -> bool {
        let (pose, _) = self.player.step(elapsed.as_secs_f32());
        let changed = match &mut self.backend {
            Live2dBackend::Gpu(gpu) => gpu.avatar.apply_model_pose(&pose).unwrap_or(false),
            Live2dBackend::Cpu(cpu) => cpu.apply_model_pose(&pose).unwrap_or(false),
        };
        if changed {
            self.dirty = true;
        }
        changed
    }

    fn next_frame_due(&self) -> Option<Duration> {
        self.player.is_animating().then_some(STEP_INTERVAL)
    }

    fn prepare_frame(&mut self) -> Option<&Frame> {
        if self.dirty {
            match &mut self.backend {
                Live2dBackend::Gpu(gpu) => {
                    if !gpu.render_into(self.framing_region, &mut self.frame) {
                        return None;
                    }
                }
                Live2dBackend::Cpu(cpu) => {
                    let rendered = match self.framing_region {
                        Some(region) => {
                            cpu.render_region(self.frame.width, self.frame.height, region)
                        }
                        None => cpu.render(self.frame.width, self.frame.height),
                    }
                    .ok()?;
                    self.frame = rendered;
                }
            }
            self.dirty = false;
        }
        Some(&self.frame)
    }
}

fn compute_live2d_framing(
    model: &Live2dModel,
    framing: Framing,
    size: OutputSize,
) -> Result<Option<CanvasRect>, &'static str> {
    let (vertical_fraction, headroom_fraction) = match framing {
        Framing::Full => return Ok(None),
        Framing::Waist => (0.58_f32, 0.06_f32),
        Framing::Bust => (0.36_f32, 0.08_f32),
    };
    let Some(bounds) = model.mesh_bounds().map_err(|_| "live2d_render_failed")? else {
        return Ok(None);
    };
    let span_height = bounds.height * vertical_fraction;
    let headroom = span_height * headroom_fraction;
    let region_height = (span_height + headroom).max(1.0);
    let target_aspect = size.width as f32 / size.height as f32;
    let region_width = (region_height * target_aspect).max(1.0);
    let center_x = bounds.x + bounds.width * 0.5;
    Ok(Some(CanvasRect {
        x: center_x - region_width * 0.5,
        y: bounds.y - headroom,
        width: region_width,
        height: region_height,
    }))
}

const MAX_SPRITE_PIXELS: u64 = 24 * 1024 * 1024;

fn check_sprite_directory(root: &Path) -> Result<(), &'static str> {
    let mut total_pixels = 0;
    for state in AvatarState::ALL {
        let names = [
            format!("{}.png", state.name()),
            format!("{}-talking.png", state.name()),
        ];
        let count = if matches!(state, AvatarState::Idle | AvatarState::Talking) {
            1
        } else {
            2
        };
        for name in &names[..count] {
            let path = root.join(name);
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() => {
                    total_pixels += sprite_pixels(&path)?;
                    if total_pixels > MAX_SPRITE_PIXELS {
                        return Err("sprite_pixel_budget_exceeded");
                    }
                }
                Ok(_) => return Err("invalid_sprite_path"),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err("sprite_open_failed"),
            }
        }
    }
    Ok(())
}

fn sprite_pixels(path: &Path) -> Result<u64, &'static str> {
    let mut initial_header = [0; 24];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut initial_header))
        .map_err(|_| "sprite_open_failed")?;
    if &initial_header[..16] != b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR" {
        return Err("sprite_open_failed");
    }
    let width = u32::from_be_bytes(initial_header[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(initial_header[20..24].try_into().unwrap());
    if ![width, height]
        .into_iter()
        .all(|dimension| (1..=sylphira::MAX_SIDE).contains(&dimension))
    {
        return Err("sprite_pixel_budget_exceeded");
    }
    Ok(u64::from(width) * u64::from(height))
}

fn draw_sprite(source: &Frame, output: &mut Frame, framing: Framing) {
    output.pixels.fill(0);
    if source.width == 0 || source.height == 0 || output.width == 0 || output.height == 0 {
        return;
    }
    let (crop_x, crop_y, crop_w, crop_h) = match framing {
        Framing::Full => (0, 0, source.width, source.height),
        Framing::Waist | Framing::Bust => {
            let vertical_fraction = if framing == Framing::Bust { 0.36 } else { 0.58 };
            let crop_h = ((f64::from(source.height) * vertical_fraction).round() as u32)
                .clamp(1, source.height);
            let target_w =
                ((f64::from(crop_h) * f64::from(output.width) / f64::from(output.height)).round()
                    as u32)
                    .clamp(1, source.width);
            let crop_x = (source.width - target_w) / 2;
            (crop_x, 0, target_w, crop_h)
        }
    };
    let scale = (output.width as f64 / crop_w as f64).min(output.height as f64 / crop_h as f64);
    let width = ((crop_w as f64 * scale).round() as u32).clamp(1, output.width);
    let height = ((crop_h as f64 * scale).round() as u32).clamp(1, output.height);
    let left = (output.width - width) / 2;
    let top = (output.height - height) / 2;
    for y in 0..height {
        let source_y = crop_y + y * crop_h / height;
        for x in 0..width {
            let source_x = crop_x + x * crop_w / width;
            let from = ((source_y * source.width + source_x) * 4) as usize;
            let to = (((y + top) * output.width + x + left) * 4) as usize;
            output.pixels[to..to + 4].copy_from_slice(&source.pixels[from..from + 4]);
        }
    }
}

fn has_suffix(path: &Path, suffix: &str) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(suffix))
}

fn canonical_local_path(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || !is_local_path(path) {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    is_local_path(&canonical).then_some(canonical)
}

#[cfg(windows)]
fn is_local_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};

    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    )
}

#[cfg(not(windows))]
fn is_local_path(_path: &Path) -> bool {
    true
}

fn trusted_core(requested: Option<&Path>) -> Result<PathBuf, &'static str> {
    let configured = std::env::var_os("SYLPHIRA_CUBISM_CORE_PATH")
        .map(PathBuf::from)
        .ok_or("cubism_core_unconfigured")?;
    let configured =
        canonical_local_path(&configured).ok_or("invalid_cubism_core_configuration")?;
    let expected_name = if cfg!(target_os = "windows") {
        "live2dcubismcore.dll"
    } else if cfg!(target_os = "macos") {
        "liblive2dcubismcore.dylib"
    } else {
        "liblive2dcubismcore.so"
    };
    let correctly_named = configured
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(expected_name));
    if !configured.is_file() || !correctly_named {
        return Err("invalid_cubism_core_configuration");
    }
    if let Some(requested) = requested
        && canonical_local_path(requested).as_deref() != Some(configured.as_path())
    {
        return Err("cubism_core_mismatch");
    }
    Ok(configured)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_banded_sprite(width: u32, height: u32) -> Frame {
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            let row_px = if y < height / 3 {
                [0, 0, 255, 255] // top third: red (BGRA)
            } else if y < (height * 2) / 3 {
                [0, 255, 0, 255] // middle third: green
            } else {
                [255, 0, 0, 255] // bottom third: blue
            };
            for _ in 0..width {
                pixels.extend_from_slice(&row_px);
            }
        }
        Frame {
            width,
            height,
            pixels,
        }
    }

    #[test]
    fn draw_sprite_applies_full_waist_and_bust_framing() {
        let src = make_banded_sprite(100, 100);
        let mut full = Frame {
            width: 40,
            height: 40,
            pixels: vec![0; 40 * 40 * 4],
        };
        draw_sprite(&src, &mut full, Framing::Full);
        assert_eq!(&full.pixels[0..4], &[0, 0, 255, 255]);
        assert_eq!(
            &full.pixels[(39 * 40) * 4..(39 * 40) * 4 + 4],
            &[255, 0, 0, 255]
        );

        let mut waist = Frame {
            width: 40,
            height: 40,
            pixels: vec![0; 40 * 40 * 4],
        };
        draw_sprite(&src, &mut waist, Framing::Waist);
        assert_eq!(&waist.pixels[0..4], &[0, 0, 255, 255]);
        // Bottom of Waist (58% of 100 = row 58) is in the middle green band, never blue.
        assert_eq!(
            &waist.pixels[(39 * 40) * 4..(39 * 40) * 4 + 4],
            &[0, 255, 0, 255]
        );

        let mut bust = Frame {
            width: 40,
            height: 40,
            pixels: vec![0; 40 * 40 * 4],
        };
        draw_sprite(&src, &mut bust, Framing::Bust);
        assert_eq!(&bust.pixels[0..4], &[0, 0, 255, 255]);
        // Bust crops 36% (rows 0..36); row 35 is in the middle green band or top red band (never blue).
        assert!(
            bust.pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|px| *px != [255, 0, 0, 255])
        );
    }

    #[test]
    fn draw_sprite_centers_horizontally_when_bust_crops_square_sprite() {
        // 100x100 sprite: center column (x in 40..60) is white, outer margins are black.
        let mut pixels = vec![0; 100 * 100 * 4];
        for y in 0..100 {
            for x in 0..100 {
                let idx = (y * 100 + x) * 4;
                if (40..60).contains(&x) {
                    pixels[idx..idx + 4].copy_from_slice(&[255, 255, 255, 255]);
                } else {
                    pixels[idx..idx + 4].copy_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
        let src = Frame {
            width: 100,
            height: 100,
            pixels,
        };
        let mut bust = Frame {
            width: 32,
            height: 40,
            pixels: vec![0; 32 * 40 * 4],
        };
        draw_sprite(&src, &mut bust, Framing::Bust);
        // Center pixel must be white, outer edge pixel must be black.
        let center_idx = (20 * 32 + 16) * 4;
        assert_eq!(
            &bust.pixels[center_idx..center_idx + 4],
            &[255, 255, 255, 255]
        );
        assert_eq!(&bust.pixels[0..4], &[0, 0, 0, 255]);
    }
}
