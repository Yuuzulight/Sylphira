use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::time::Instant;

use sylphira_live2d::{
    Live2dModel,
    animation::{Expression, Motion},
    gpu::GpuAvatar,
};
use wgpu::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [core, model, output, width, height, samples, rest @ ..] = args.as_slice() else {
        return Err("usage: render_gpu CORE MODEL.model3.json OUTPUT.png WIDTH HEIGHT SAMPLES [PARAMETER VALUE | --motion FILE | --expression FILE] [--physics]".into());
    };
    let width: u32 = width.to_string_lossy().parse()?;
    let height: u32 = height.to_string_lossy().parse()?;
    let samples: usize = samples.to_string_lossy().parse()?;
    if !(1..=60_000).contains(&samples) {
        return Err("sample count must be in 1..=60000".into());
    }
    let instance = Instance::new(&InstanceDescriptor::from_env_or_default());
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions::default()))?;
    let info = adapter.get_info();
    println!("{} ({:?})", info.name, info.backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor::default()))?;
    // SAFETY: This local example takes model and native SDK paths from its operator.
    let model = unsafe { Live2dModel::open(Path::new(core), Path::new(model))? };
    let (use_physics, rest) = match rest.split_last() {
        Some((flag, rest)) if flag == "--physics" => (true, rest),
        _ => (false, rest),
    };
    let mut physics = if use_physics { model.physics()? } else { None };
    if use_physics && physics.is_none() {
        return Err("the model has no physics rig".into());
    }
    let mut controller = model.pose_controller()?;
    let idle = if controller.is_some() {
        model.idle_motion()?
    } else {
        None
    };
    let mut avatar = GpuAvatar::new(model, &device, &queue, width, height)?;
    let mut motion = None;
    let mut defaults = avatar.default_model_pose();
    match rest {
        [flag, path] if flag == "--motion" => {
            let loaded = Motion::open(Path::new(path))?;
            println!(
                "Motion {:.3}s, {} unsupported model-level curves",
                loaded.duration(),
                loaded.unsupported_curves()
            );
            motion = Some(loaded);
        }
        [flag, path] if flag == "--expression" => {
            Expression::open(Path::new(path))?.apply(&mut defaults.parameters, 1.0);
            if !avatar.apply_model_pose(&defaults)? {
                return Err("expression did not change a model parameter".into());
            }
        }
        [name, value] => {
            let name = name.to_string_lossy();
            let value = value.to_string_lossy().parse()?;
            if !avatar.set_parameter(&name, value)? {
                return Err("parameter was absent or already at the requested value".into());
            }
            defaults.parameters.insert(name.into_owned(), value);
        }
        [] => {}
        _ => return Err("expected an optional parameter, motion or expression".into()),
    }

    let mut pose = defaults.clone();
    if let Some(controller) = &mut controller {
        if let Some(idle) = &idle {
            idle.apply_model(&mut pose, 0.0, 1.0);
            pose.parameters.clone_from(&defaults.parameters);
        }
        controller.apply(&mut pose, 0.0);
        avatar.apply_model_pose(&pose)?;
    }
    device.poll(PollType::wait_for(avatar.render()?))?;
    let mut times = Vec::with_capacity(samples);
    for index in 0..samples {
        let start = Instant::now();
        if motion.is_some() || physics.is_some() {
            pose.clone_from(&defaults);
            if let Some(motion) = &motion {
                motion.apply_model(&mut pose, index as f32 / 60.0, 1.0);
            }
            if let Some(physics) = &mut physics {
                physics.apply(&mut pose.parameters, 1.0 / 60.0);
            }
            if let Some(controller) = &mut controller {
                controller.apply(&mut pose, 1.0 / 60.0);
            }
            avatar.apply_model_pose(&pose)?;
        }
        device.poll(PollType::wait_for(avatar.render()?))?;
        times.push(start.elapsed());
    }
    let missed = times
        .iter()
        .filter(|time| time.as_secs_f64() > 1.0 / 60.0)
        .count();
    times.sort_unstable();
    println!(
        "{width}x{height}, {samples} GPU renders, p50 {:.2?}, p95 {:.2?}, {missed} exceeded 16.7 ms",
        times[(samples * 50).div_ceil(100) - 1],
        times[(samples * 95).div_ceil(100) - 1]
    );
    save(&device, &queue, avatar.texture(), Path::new(output))?;
    Ok(())
}

fn save(
    device: &Device,
    queue: &Queue,
    texture: &Texture,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let size = texture.size();
    let row = size.width * 4;
    let stride = row.div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("Live2D PNG readback"),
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
    let (send, received) = std::sync::mpsc::sync_channel(1);
    let submission = queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(MapMode::Read, move |result| {
        let _ = send.send(result);
    });
    device.poll(PollType::wait_for(submission))?;
    received.recv()??;
    let mut pixels = Vec::with_capacity(row as usize * size.height as usize);
    {
        let mapped = slice.get_mapped_range();
        for padded_row in mapped.chunks_exact(stride as usize) {
            for &[b, g, r, a] in padded_row[..row as usize].as_chunks::<4>().0 {
                let alpha = u16::from(a);
                let straighten = |value| {
                    (u16::from(value) * 255 + alpha / 2)
                        .checked_div(alpha)
                        .unwrap_or(0)
                        .min(255) as u8
                };
                pixels.extend_from_slice(&[straighten(r), straighten(g), straighten(b), a]);
            }
        }
    }
    buffer.unmap();
    if pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0) {
        return Err("GPU render is fully transparent".into());
    }
    let mut encoder =
        png::Encoder::new(BufWriter::new(File::create(path)?), size.width, size.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}
