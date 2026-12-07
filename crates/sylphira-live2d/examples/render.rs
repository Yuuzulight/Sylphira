use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::time::Instant;

use sylphira_live2d::Live2dModel;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [core, model, output, width, height, rest @ ..] = arguments.as_slice() else {
        return Err(
            "usage: render CORE MODEL.model3.json OUTPUT.png WIDTH HEIGHT [PARAMETER VALUE] [SAMPLES]".into(),
        );
    };
    let width = width.to_string_lossy().parse()?;
    let height = height.to_string_lossy().parse()?;
    // SAFETY: this is a local tool. The operator supplies a trusted SDK and model.
    let mut model = unsafe { Live2dModel::open(Path::new(core), Path::new(model))? };
    let (parameter, samples) = match rest {
        [] => (None, 1),
        [samples] => (None, samples.to_string_lossy().parse::<usize>()?),
        [name, value] => (Some((name, value)), 1),
        [name, value, samples] => (Some((name, value)), samples.to_string_lossy().parse()?),
        _ => return Err("expected an optional parameter name/value pair and sample count".into()),
    };
    if !(1..=120).contains(&samples) {
        return Err("sample count must be in 1..=120".into());
    }
    if let Some((name, value)) = parameter
        && !model.set_parameter(&name.to_string_lossy(), value.to_string_lossy().parse()?)?
    {
        return Err("parameter was absent or already at the requested value".into());
    }
    let start = Instant::now();
    let frame = model.render(width, height)?;
    let first = start.elapsed();
    let visible = frame
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[3] > 0)
        .count();
    if visible == 0 {
        return Err("model rendered a fully transparent frame".into());
    }
    println!("{width}x{height}, {visible} visible pixels, first render {first:.2?}");
    if samples > 1 {
        let mut timings = Vec::with_capacity(samples);
        for _ in 0..samples {
            let start = Instant::now();
            let next = model.render(width, height)?;
            timings.push(start.elapsed());
            std::hint::black_box(next);
        }
        timings.sort_unstable();
        println!(
            "{samples} render-only warm samples, p50 {:.2?}, p95 {:.2?}",
            timings[(samples * 50).div_ceil(100) - 1],
            timings[(samples * 95).div_ceil(100) - 1]
        );
    }
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(output)?), width, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    let mut rgba = frame.pixels;
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel[..3] {
            let scaled = u16::from(*channel) * 255 + alpha / 2;
            *channel = scaled.checked_div(alpha).unwrap_or(0).min(255) as u8;
        }
    }
    writer.write_image_data(&rgba)?;
    Ok(())
}
