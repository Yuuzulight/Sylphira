use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;
use std::time::Instant;

use serde::Serialize;
use sylphira::{AvatarState, LipSync};
use sylphira_live2d::gpu::{GpuAvatar, GpuOptions};
use sylphira_live2d::{Live2dPlayer, MotionPriority, TrackingController, TrackingFrame};
use sylphira_vrm::VrmFraming;
use sylphira_vrm::gpu::{GpuOptions as VrmGpuOptions, GpuVrmAvatar};
use wgpu::*;

use crate::cli::HostOptions;

type BoxResult<T> = Result<T, Box<dyn std::error::Error>>;

const WARMUP_FRAMES: usize = 10;
const FRAME_BUDGET_MS: f64 = 16.7;

#[derive(Serialize)]
struct BenchmarkReport {
    adapter: String,
    backend: String,
    width: u32,
    height: u32,
    frames: usize,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
    mean_ms: f64,
    over_16_7ms: usize,
    over_16_7ms_pct: f64,
    rss_bytes: Option<usize>,
    private_bytes: Option<usize>,
}

pub fn run_headless_benchmark(
    opts: &HostOptions,
    frames: usize,
    out_json: Option<&Path>,
) -> BoxResult<()> {
    let (adapter_info, device, queue) = init_headless_gpu()?;
    let dt = 1.0 / 60.0;
    let mut durations_ms = Vec::with_capacity(frames);

    if opts.is_vrm() {
        let (model, mut rig, mut player) = crate::load_vrm_scene(opts)?;
        let mut avatar = GpuVrmAvatar::new_with_options(
            model,
            &device,
            &queue,
            opts.width,
            opts.height,
            VrmGpuOptions {
                msaa_samples: opts.msaa_samples,
                ..VrmGpuOptions::default()
            },
        )?;
        for i in 0..WARMUP_FRAMES {
            let t = (i as f32) * dt;
            player.set_lip_sync(LipSync::new(
                0.35 + 0.35 * (t * 5.0).sin().abs(),
                0.3 * (t * 2.0).sin(),
            ));
            player.set_look_at(0.4 * (t * 1.6).sin(), 0.2 * (t * 1.3).cos());
            player.step(avatar.model(), &mut rig, dt);
            device.poll(PollType::wait_for(avatar.render(&rig, VrmFraming::Full)?))?;
        }
        for i in 0..frames {
            let start = Instant::now();
            let t = ((WARMUP_FRAMES + i) as f32) * dt;
            player.set_lip_sync(LipSync::new(
                0.35 + 0.35 * (t * 5.0).sin().abs(),
                0.3 * (t * 2.0).sin(),
            ));
            player.set_look_at(0.4 * (t * 1.6).sin(), 0.2 * (t * 1.3).cos());
            player.step(avatar.model(), &mut rig, dt);
            device.poll(PollType::wait_for(avatar.render(&rig, VrmFraming::Full)?))?;
            durations_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    } else {
        let mut player_and_avatar = load_headless_scene(opts, &device, &queue)?;
        let (avatar, player) = (&mut player_and_avatar.0, &mut player_and_avatar.1);

        let mut tracking = TrackingController::new();
        if let Some(vtube) = avatar.vtube_config() {
            tracking.set_vtube_mappings(vtube.parameter_settings.clone());
        }

        for i in 0..WARMUP_FRAMES {
            drive_simulated_frame(player, &mut tracking, i, dt);
            player.apply_to_gpu(avatar, dt)?;
            device.poll(PollType::wait_for(avatar.render()?))?;
        }

        for i in 0..frames {
            let start = Instant::now();
            drive_simulated_frame(player, &mut tracking, WARMUP_FRAMES + i, dt);
            player.apply_to_gpu(avatar, dt)?;
            device.poll(PollType::wait_for(avatar.render()?))?;
            durations_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }

    let sum_ms: f64 = durations_ms.iter().sum();
    let mean_ms = sum_ms / (frames as f64);
    let over_16_7ms = durations_ms
        .iter()
        .filter(|&&ms| ms > FRAME_BUDGET_MS)
        .count();
    let over_16_7ms_pct = (over_16_7ms as f64) * 100.0 / (frames as f64);

    durations_ms.sort_by(f64::total_cmp);
    let p50_ms = percentile(&durations_ms, 50);
    let p95_ms = percentile(&durations_ms, 95);
    let p99_ms = percentile(&durations_ms, 99);
    let max_ms = durations_ms.last().copied().unwrap_or(0.0);
    let mem = process_memory();

    println!(
        "adapter={} backend={:?} size={}x{} frames={}",
        adapter_info.name, adapter_info.backend, opts.width, opts.height, frames
    );
    println!(
        "p50_ms={p50_ms:.3} p95_ms={p95_ms:.3} p99_ms={p99_ms:.3} max_ms={max_ms:.3} mean_ms={mean_ms:.3} over_16_7ms={over_16_7ms} over_16_7ms_pct={over_16_7ms_pct:.2}%"
    );
    match mem {
        Some((rss, priv_bytes)) => {
            const MIB: f64 = 1024.0 * 1024.0;
            println!(
                "rss_mib={:.2} private_mib={:.2}",
                rss as f64 / MIB,
                priv_bytes as f64 / MIB
            );
        }
        None => println!("rss_mib=unavailable private_mib=unavailable"),
    }

    if let Some(path) = out_json {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let report = BenchmarkReport {
            adapter: adapter_info.name,
            backend: format!("{:?}", adapter_info.backend),
            width: opts.width,
            height: opts.height,
            frames,
            p50_ms,
            p95_ms,
            p99_ms,
            max_ms,
            mean_ms,
            over_16_7ms,
            over_16_7ms_pct,
            rss_bytes: mem.map(|(rss, _)| rss),
            private_bytes: mem.map(|(_, p)| p),
        };
        let file = BufWriter::new(File::create(path)?);
        serde_json::to_writer_pretty(file, &report)?;
    }

    Ok(())
}

pub fn run_dump_sequence(opts: &HostOptions, dir: &Path) -> BoxResult<()> {
    fs::create_dir_all(dir)?;
    let (adapter_info, device, queue) = init_headless_gpu()?;
    println!(
        "Dumping sequence via {} ({:?}) at {}x{} to {}",
        adapter_info.name,
        adapter_info.backend,
        opts.width,
        opts.height,
        dir.display()
    );

    if opts.is_vrm() {
        return run_vrm_dump_sequence(opts, &device, &queue, dir);
    }

    let (mut avatar, mut player) = load_headless_scene(opts, &device, &queue)?;
    let dt = 1.0 / 60.0;

    // 01_neutral.png: authored default pose.
    let defaults = player.defaults().clone();
    avatar.apply_model_pose(&defaults)?;
    device.poll(PollType::wait_for(avatar.render()?))?;
    save_texture_png(
        &device,
        &queue,
        avatar.texture(),
        &dir.join("01_neutral.png"),
    )?;

    // 02_idle.png: mid-idle motion + breath.
    player.reset();
    player.breath.set_enabled(true);
    player.eye_blink.set_enabled(false);
    for _ in 0..90 {
        player.apply_to_gpu(&mut avatar, dt)?;
    }
    device.poll(PollType::wait_for(avatar.render()?))?;
    save_texture_png(&device, &queue, avatar.texture(), &dir.join("02_idle.png"))?;

    // 03_motion.png: first non-idle group motion (or trigger-motion if set).
    player.reset();
    player.eye_blink.set_enabled(false);
    let non_idle_group = opts.trigger_motion.clone().or_else(|| {
        player
            .motion
            .motion_groups()
            .into_iter()
            .find(|g| !g.eq_ignore_ascii_case("idle"))
            .map(str::to_owned)
    });
    if let Some(group) = non_idle_group {
        let _ = player.start_motion(&group, 0, MotionPriority::Force);
    }
    for _ in 0..30 {
        player.apply_to_gpu(&mut avatar, dt)?;
    }
    device.poll(PollType::wait_for(avatar.render()?))?;
    save_texture_png(
        &device,
        &queue,
        avatar.texture(),
        &dir.join("03_motion.png"),
    )?;

    // 04_expression.png: first expression active if present, else secondary pose.
    player.reset();
    player.eye_blink.set_enabled(false);
    let exp_name = opts.expression.clone().or_else(|| {
        player
            .expression
            .expression_names()
            .first()
            .map(|s| (*s).to_owned())
    });
    if let Some(name) = exp_name {
        let _ = player.set_expression(&name);
        for _ in 0..45 {
            player.apply_to_gpu(&mut avatar, dt)?;
        }
    } else {
        player.set_look_at(-0.6, 0.3);
        for _ in 0..30 {
            player.apply_to_gpu(&mut avatar, dt)?;
        }
    }
    device.poll(PollType::wait_for(avatar.render()?))?;
    save_texture_png(
        &device,
        &queue,
        avatar.texture(),
        &dir.join("04_expression.png"),
    )?;

    // 05_blink.png: eye blink closed.
    player.reset();
    player.eye_blink.set_enabled(false);
    let mut blink_pose = player.step(dt).0;
    for id in ["ParamEyeLOpen", "ParamEyeROpen"] {
        if let Some(val) = blink_pose.parameters.get_mut(id) {
            *val = 0.0;
        }
    }
    for id in player.eye_blink_parameters().to_vec() {
        if let Some(val) = blink_pose.parameters.get_mut(&id) {
            *val = 0.0;
        }
    }
    avatar.apply_model_pose(&blink_pose)?;
    device.poll(PollType::wait_for(avatar.render()?))?;
    save_texture_png(&device, &queue, avatar.texture(), &dir.join("05_blink.png"))?;

    // 06_lipsync.png: open mouth lip-sync + smile.
    player.reset();
    player.eye_blink.set_enabled(false);
    player.set_lip_sync(LipSync::new(0.95, 0.6));
    for _ in 0..20 {
        player.apply_to_gpu(&mut avatar, dt)?;
    }
    device.poll(PollType::wait_for(avatar.render()?))?;
    save_texture_png(
        &device,
        &queue,
        avatar.texture(),
        &dir.join("06_lipsync.png"),
    )?;

    // 07_head_turn_physics.png: simulated tracking head-turn + physics sway response.
    player.reset();
    player.eye_blink.set_enabled(false);
    let mut tracking = TrackingController::new();
    if let Some(vtube) = avatar.vtube_config() {
        tracking.set_vtube_mappings(vtube.parameter_settings.clone());
    }
    let turn = TrackingFrame {
        head_yaw: 26.0,
        head_pitch: 10.0,
        head_roll: -12.0,
        body_angle: 8.0,
        gaze_x: 0.5,
        gaze_y: 0.2,
        mouth_open: 0.15,
        mouth_form: 0.4,
        ..TrackingFrame::neutral()
    };
    for _ in 0..24 {
        tracking.push_frame(turn);
        tracking.step(dt);
        player.set_tracking(Some(tracking.to_tracking_inputs()));
        player.apply_to_gpu(&mut avatar, dt)?;
    }
    device.poll(PollType::wait_for(avatar.render()?))?;
    save_texture_png(
        &device,
        &queue,
        avatar.texture(),
        &dir.join("07_head_turn_physics.png"),
    )?;

    println!("Saved 7 sequence PNGs to {}", dir.display());
    Ok(())
}

fn save_vrm_pose(
    device: &Device,
    queue: &Queue,
    avatar: &mut GpuVrmAvatar,
    rig: &sylphira_vrm::RigState,
    framing: VrmFraming,
    path: &Path,
) -> BoxResult<()> {
    device.poll(PollType::wait_for(avatar.render(rig, framing)?))?;
    save_texture_png(device, queue, avatar.texture(), path)
}

fn run_vrm_dump_sequence(
    opts: &HostOptions,
    device: &Device,
    queue: &Queue,
    dir: &Path,
) -> BoxResult<()> {
    let (model, mut rig, mut player) = crate::load_vrm_scene(opts)?;
    let mut avatar = GpuVrmAvatar::new_with_options(
        model,
        device,
        queue,
        opts.width,
        opts.height,
        VrmGpuOptions {
            msaa_samples: opts.msaa_samples,
            ..VrmGpuOptions::default()
        },
    )?;
    let dt = 1.0 / 60.0;

    // 01_neutral.png: relaxed standing neutral pose.
    player.reset();
    player.blink_enabled = false;
    player.step(avatar.model(), &mut rig, 0.0);
    save_vrm_pose(
        device,
        queue,
        &mut avatar,
        &rig,
        VrmFraming::Full,
        &dir.join("01_neutral.png"),
    )?;

    // 02_idle.png: mid-idle breathing & SpringBone settle.
    for _ in 0..60 {
        player.step(avatar.model(), &mut rig, dt);
    }
    save_vrm_pose(
        device,
        queue,
        &mut avatar,
        &rig,
        VrmFraming::Full,
        &dir.join("02_idle.png"),
    )?;

    // 03_excited.png: Excited / Happy state.
    player.set_state(AvatarState::Excited);
    for _ in 0..20 {
        player.step(avatar.model(), &mut rig, dt);
    }
    save_vrm_pose(
        device,
        queue,
        &mut avatar,
        &rig,
        VrmFraming::Waist,
        &dir.join("03_excited.png"),
    )?;

    // 04_expression.png: Surprised or custom expression / Sad state.
    if let Some(exp) = opts.expression.clone().or_else(|| {
        player
            .expression_names(avatar.model())
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case("surprised"))
            .map(str::to_owned)
    }) {
        let _ = player.set_expression(&exp);
    } else {
        player.set_state(AvatarState::Sad);
    }
    for _ in 0..20 {
        player.step(avatar.model(), &mut rig, dt);
    }
    save_vrm_pose(
        device,
        queue,
        &mut avatar,
        &rig,
        VrmFraming::Bust,
        &dir.join("04_expression.png"),
    )?;

    // 05_blink.png: eye blink closed via Dreaming/Blink.
    player.reset();
    player.set_state(AvatarState::Dreaming);
    for _ in 0..20 {
        player.step(avatar.model(), &mut rig, dt);
    }
    save_vrm_pose(
        device,
        queue,
        &mut avatar,
        &rig,
        VrmFraming::Bust,
        &dir.join("05_blink.png"),
    )?;

    // 06_lipsync.png: open mouth lip-sync + smile.
    player.reset();
    player.blink_enabled = false;
    player.set_state(AvatarState::Talking);
    player.set_lip_sync(LipSync::new(0.85, 0.2));
    for _ in 0..20 {
        player.step(avatar.model(), &mut rig, dt);
    }
    save_vrm_pose(
        device,
        queue,
        &mut avatar,
        &rig,
        VrmFraming::Bust,
        &dir.join("06_lipsync.png"),
    )?;

    // 07_head_turn_physics.png: head turn + SpringBone sway.
    player.reset();
    player.blink_enabled = false;
    player.set_look_at(0.85, 0.35);
    for _ in 0..30 {
        player.step(avatar.model(), &mut rig, dt);
    }
    save_vrm_pose(
        device,
        queue,
        &mut avatar,
        &rig,
        VrmFraming::Waist,
        &dir.join("07_head_turn_physics.png"),
    )?;

    println!("Saved 7 VRM sequence PNGs to {}", dir.display());
    Ok(())
}

fn init_headless_gpu() -> BoxResult<(AdapterInfo, Device, Queue)> {
    let instance = Instance::new(&InstanceDescriptor::from_env_or_default());
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions::default()))?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor::default()))?;
    Ok((info, device, queue))
}

fn load_headless_scene(
    opts: &HostOptions,
    device: &Device,
    queue: &Queue,
) -> BoxResult<(GpuAvatar, Live2dPlayer)> {
    let (model, player) = crate::load_model_and_player(opts)?;
    let avatar = GpuAvatar::new_with_options(
        model,
        device,
        queue,
        opts.width,
        opts.height,
        GpuOptions {
            msaa_samples: opts.msaa_samples,
            ..GpuOptions::default()
        },
    )?;
    Ok((avatar, player))
}

fn drive_simulated_frame(
    player: &mut Live2dPlayer,
    tracking: &mut TrackingController,
    frame_index: usize,
    dt: f32,
) {
    let t = (frame_index as f32) * dt;
    let frame = TrackingFrame {
        head_yaw: 18.0 * (t * 1.4).sin(),
        head_pitch: 8.0 * (t * 1.1).cos(),
        head_roll: 6.0 * (t * 0.9).sin(),
        body_angle: 6.0 * (t * 0.7).sin(),
        gaze_x: 0.4 * (t * 1.6).sin(),
        gaze_y: 0.2 * (t * 1.3).cos(),
        mouth_open: 0.35 + 0.35 * (t * 5.0).sin().abs(),
        mouth_form: 0.3 * (t * 2.0).sin(),
        ..TrackingFrame::neutral()
    };
    tracking.push_frame(frame);
    tracking.step(dt);
    player.set_tracking(Some(tracking.to_tracking_inputs()));
}

fn percentile(sorted: &[f64], pct: usize) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (sorted.len() * pct).div_ceil(100).saturating_sub(1);
    sorted[idx.min(sorted.len() - 1)]
}

fn save_texture_png(
    device: &Device,
    queue: &Queue,
    texture: &Texture,
    path: &Path,
) -> BoxResult<()> {
    let size = texture.size();
    let row = size.width * 4;
    let stride = row.div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT) * COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("Sylphira host PNG readback"),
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
    device.poll(PollType::wait_for(submission))?;
    recv.recv()??;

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

    let mut encoder =
        png::Encoder::new(BufWriter::new(File::create(path)?), size.width, size.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}

/// Returns `(working_set_bytes, private_bytes)` of the current process.
#[cfg(windows)]
pub fn process_memory() -> Option<(usize, usize)> {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        page_fault_count: u32,
        peak_working_set: usize,
        working_set: usize,
        quotas: [usize; 6],
        private_usage: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(process: isize, counters: *mut Counters, size: u32) -> i32;
    }
    let size = size_of::<Counters>() as u32;
    let mut counters = Counters {
        size,
        ..Counters::default()
    };
    // SAFETY: GetCurrentProcess returns a pseudo-handle; `counters` matches
    // PROCESS_MEMORY_COUNTERS_EX layout and `size` is its exact byte size.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    (ok != 0).then_some((counters.working_set, counters.private_usage))
}

#[cfg(target_os = "linux")]
pub fn process_memory() -> Option<(usize, usize)> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let kib = |key: &str| -> Option<usize> {
        let line = status.lines().find_map(|l| l.strip_prefix(key))?;
        Some(
            line.trim()
                .strip_suffix("kB")?
                .trim()
                .parse::<usize>()
                .ok()?
                * 1024,
        )
    };
    Some((kib("VmRSS:")?, kib("RssAnon:")?))
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn process_memory() -> Option<(usize, usize)> {
    None
}
