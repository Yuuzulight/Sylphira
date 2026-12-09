use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::wire::Format;
use crate::{MAX_DIMENSION, STEP_INTERVAL};
use sylphira::{Avatar, AvatarState, Frame, LipSync, SpriteAvatar, StaticAvatar};
use sylphira_live2d::{Live2dAvatar, Live2dModel};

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
    avatar: Box<dyn Avatar>,
    sprite_frame: Option<Frame>,
    size: OutputSize,
}

impl RenderModel {
    pub fn open(
        format: Format,
        requested_model: &Path,
        requested_core: Option<&Path>,
        size: OutputSize,
    ) -> Result<Self, &'static str> {
        let model = canonical_local_path(requested_model).ok_or("invalid_model_path")?;
        let avatar: Box<dyn Avatar> = match format {
            Format::Sprite => {
                if requested_core.is_some() {
                    return Err("unexpected_cubism_core");
                }
                if model.is_dir() {
                    check_sprite_directory(&model)?;
                    Box::new(SpriteAvatar::open(model).map_err(|_| "sprite_open_failed")?)
                } else if model.is_file() && has_suffix(&model, ".png") {
                    sprite_pixels(&model)?;
                    Box::new(StaticAvatar::open(model).map_err(|_| "sprite_open_failed")?)
                } else {
                    return Err("invalid_sprite_path");
                }
            }
            Format::Live2d => {
                if !model.is_file() || !has_suffix(&model, ".model3.json") {
                    return Err("invalid_live2d_path");
                }
                let core = trusted_core(requested_core)?;
                // The native host supplies the trusted Core path and a user-approved
                // model. Core and the model parser execute in this disposable child.
                let model = unsafe { Live2dModel::open(&core, &model) }
                    .map_err(|_| "live2d_open_failed")?;
                let mut avatar = Live2dAvatar::new(model, size.width, size.height)
                    .map_err(|_| "live2d_render_failed")?;
                avatar.set_frame_interval(STEP_INTERVAL);
                Box::new(avatar)
            }
        };
        let sprite_frame = matches!(format, Format::Sprite).then(|| Frame {
            width: size.width,
            height: size.height,
            pixels: vec![0; (size.width * size.height * 4) as usize],
        });
        Ok(Self {
            avatar,
            sprite_frame,
            size,
        })
    }

    fn frame(&self) -> &Frame {
        self.sprite_frame
            .as_ref()
            .unwrap_or_else(|| self.avatar.frame())
    }

    pub fn set_state(&mut self, state: AvatarState) -> bool {
        self.avatar.set_state(state)
    }

    pub fn set_lip_sync(&mut self, lip: LipSync) -> bool {
        self.avatar.set_lip_sync(lip)
    }

    pub fn advance(&mut self, elapsed: Duration) -> bool {
        self.avatar.advance(elapsed)
    }

    pub fn next_frame_due(&self) -> Option<Duration> {
        self.avatar.next_frame_due()
    }

    pub fn prepare_frame(&mut self) -> Option<&Frame> {
        if let Some(sprite) = &mut self.sprite_frame {
            draw_sprite(self.avatar.frame(), sprite);
        }
        let frame = self.frame();
        let valid = frame.width == self.size.width
            && frame.height == self.size.height
            && frame.pixels.len() == (self.size.width * self.size.height * 4) as usize;
        valid.then_some(frame)
    }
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

fn draw_sprite(source: &Frame, output: &mut Frame) {
    output.pixels.fill(0);
    let scale = (output.width as f64 / source.width as f64)
        .min(output.height as f64 / source.height as f64);
    let width = ((source.width as f64 * scale).round() as u32).clamp(1, output.width);
    let height = ((source.height as f64 * scale).round() as u32).clamp(1, output.height);
    let left = (output.width - width) / 2;
    let top = (output.height - height) / 2;
    for y in 0..height {
        let source_y = y * source.height / height;
        for x in 0..width {
            let source_x = x * source.width / width;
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
