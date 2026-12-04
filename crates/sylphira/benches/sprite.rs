//! `cargo bench`: real timings for the sprite path, printed as plain text.
//!
//! The pictures are generated here (gradient + soft alpha, like a cut-out
//! character) so the numbers never depend on avatar files we can't ship.
//! Each figure is the median of several runs.

use std::fs::{self, File};
use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use sylphira::{Arbiter, Avatar, AvatarState, LipSync, SpriteAvatar, StaticAvatar};

const RUNS: usize = 15;

fn write_png(path: &Path, width: u32, height: u32, seed: u8) {
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let a = if (x + y) % 7 == 0 {
                0
            } else {
                (255 * y / height) as u8
            };
            data.extend_from_slice(&[(x % 256) as u8, (y % 256) as u8, seed, a]);
        }
    }
    let mut enc = png::Encoder::new(File::create(path).unwrap(), width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&data).unwrap();
}

fn median(mut f: impl FnMut() -> Duration) -> Duration {
    let mut times: Vec<Duration> = (0..RUNS).map(|_| f()).collect();
    times.sort();
    times[RUNS / 2]
}

fn per_call(total: Duration, calls: u32) -> String {
    format!("{:.1} ns/call", total.as_nanos() as f64 / f64::from(calls))
}

fn main() {
    let (width, height) = (1024, 1536);
    let dir = std::env::temp_dir().join(format!("sylphira-bench-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    write_png(&dir.join("idle.png"), width, height, 1);
    write_png(&dir.join("talking.png"), width, height, 2);
    for (i, s) in ["sad", "excited", "thinking", "working"].iter().enumerate() {
        write_png(&dir.join(format!("{s}.png")), width, height, 10 + i as u8);
        write_png(
            &dir.join(format!("{s}-talking.png")),
            width,
            height,
            20 + i as u8,
        );
    }

    println!("pictures: {width}x{height} RGBA, release build, median of {RUNS} runs\n");

    let t = median(|| {
        let start = Instant::now();
        black_box(StaticAvatar::open(dir.join("idle.png")).unwrap());
        start.elapsed()
    });
    println!("static avatar load (1 PNG):        {t:.2?}");

    let t = median(|| {
        let start = Instant::now();
        black_box(SpriteAvatar::open(&dir).unwrap());
        start.elapsed()
    });
    let mut avatar = SpriteAvatar::open(&dir).unwrap();
    println!("sprite avatar load (10 PNGs):      {t:.2?}");
    println!(
        "sprite pixel memory:               {:.1} MiB ({} bytes)",
        avatar.pixel_bytes() as f64 / (1024.0 * 1024.0),
        avatar.pixel_bytes()
    );

    const CALLS: u32 = 1_000_000;
    let levels = [0.0, 0.5, 0.2, 0.9, 0.1];
    let t = median(|| {
        let start = Instant::now();
        for i in 0..CALLS {
            let lip = LipSync::new(levels[i as usize % levels.len()], 0.0);
            black_box(avatar.set_lip_sync(black_box(lip)));
        }
        start.elapsed()
    });
    println!("set_lip_sync:                      {}", per_call(t, CALLS));

    let states = [AvatarState::Sad, AvatarState::Working, AvatarState::Idle];
    let t = median(|| {
        let start = Instant::now();
        for i in 0..CALLS {
            black_box(avatar.set_state(black_box(states[i as usize % states.len()])));
        }
        start.elapsed()
    });
    println!("set_state:                         {}", per_call(t, CALLS));

    let mut arbiter = Arbiter::new();
    let t = median(|| {
        let start = Instant::now();
        for i in 0..CALLS {
            arbiter.set(AvatarState::Working, i % 3 == 0);
            arbiter.set(AvatarState::Thinking, i % 5 == 0);
            black_box(arbiter.resolve(f64::from(i) * 0.01));
        }
        start.elapsed()
    });
    println!("arbiter set x2 + resolve:          {}", per_call(t, CALLS));

    let t = median(|| {
        let start = Instant::now();
        for _ in 0..1000 {
            black_box(avatar.frame());
        }
        start.elapsed()
    });
    println!("frame() borrow:                    {}", per_call(t, 1000));

    let _ = fs::remove_dir_all(&dir);
}
