//! `cargo bench`: real timings for the sprite path, printed as plain text.
//!
//! The pictures are generated here so the numbers never depend on avatar
//! files we can't ship: a gradient with soft alpha, like a cut-out character,
//! filling the middle 60% x 80% of the frame with transparency all around.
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
            let in_character = (width / 5..width * 4 / 5).contains(&x)
                && (height / 10..height * 9 / 10).contains(&y);
            let a = if !in_character || (x + y) % 7 == 0 {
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

/// (working set, private bytes) of this whole process, from the OS.
/// Working set is RSS; private is memory only this process holds (on Windows
/// the private commit charge, on Linux anonymous RSS).
#[cfg(windows)]
fn process_memory() -> Option<(usize, usize)> {
    /// PROCESS_MEMORY_COUNTERS_EX.
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        page_fault_count: u32,
        peak_working_set: usize,
        working_set: usize,
        /// Paged and non-paged pool and pagefile usage, peak and current.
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
    // SAFETY: GetCurrentProcess takes no arguments and returns a pseudo-handle
    // that needs no closing. `counters` is a live, writable struct with the
    // layout of PROCESS_MEMORY_COUNTERS_EX, and `size` is exactly its size.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    (ok != 0).then_some((counters.working_set, counters.private_usage))
}

#[cfg(target_os = "linux")]
fn process_memory() -> Option<(usize, usize)> {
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
fn process_memory() -> Option<(usize, usize)> {
    None
}

fn print_memory(label: &str) {
    const MIB: f64 = 1024.0 * 1024.0;
    match process_memory() {
        Some((rss, private)) => println!(
            "process memory, {label}: working set {:.1} MiB, private {:.1} MiB",
            rss as f64 / MIB,
            private as f64 / MIB
        ),
        None => println!("process memory, {label}: not measured on this OS"),
    }
}

fn median(mut f: impl FnMut() -> Duration) -> Duration {
    let mut times: Vec<Duration> = (0..RUNS).map(|_| f()).collect();
    times.sort();
    times[RUNS / 2]
}

fn per_call(total: Duration, calls: u32) -> String {
    format!("{:.1} ns/call", total.as_nanos() as f64 / f64::from(calls))
}

fn bench_calls(label: &str, calls: u32, mut call: impl FnMut(u32)) {
    let t = median(|| {
        let start = Instant::now();
        (0..calls).for_each(&mut call);
        start.elapsed()
    });
    println!("{label:<35}{}", per_call(t, calls));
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

    // Whole-process memory, taken before the repeated timing runs below so
    // the allocator holds only what the avatar itself needs.
    print_memory("baseline");
    let static_avatar = StaticAvatar::open(dir.join("idle.png")).unwrap();
    print_memory("static avatar loaded");
    drop(static_avatar);
    let mut avatar = SpriteAvatar::open(&dir).unwrap();
    print_memory("sprite avatar loaded");
    println!();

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
    println!("sprite avatar load (10 PNGs):      {t:.2?}");
    println!(
        "sprite pixel memory:               {:.1} MiB ({} bytes)",
        avatar.pixel_bytes() as f64 / (1024.0 * 1024.0),
        avatar.pixel_bytes()
    );

    // A swap may copy a whole picture, so swaps are timed over fewer calls.
    const SWAPS: u32 = 2_000;
    const CALLS: u32 = 1_000_000;
    let mouth = [LipSync::new(0.9, 0.0), LipSync::new(0.0, 0.0)];
    let states = [AvatarState::Sad, AvatarState::Working, AvatarState::Idle];
    bench_calls("set_lip_sync, picture swaps:", SWAPS, |i| {
        black_box(avatar.set_lip_sync(black_box(mouth[i as usize % mouth.len()])));
    });
    bench_calls("set_lip_sync, same picture:", CALLS, |_| {
        black_box(avatar.set_lip_sync(black_box(mouth[0])));
    });
    bench_calls("set_state, picture swaps:", SWAPS, |i| {
        black_box(avatar.set_state(black_box(states[i as usize % states.len()])));
    });
    bench_calls("set_state, same picture:", CALLS, |_| {
        black_box(avatar.set_state(black_box(AvatarState::Sad)));
    });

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
