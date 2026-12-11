use std::io::{BufRead, Seek};

use sylphira::Frame;

use crate::RegionTransform;
use crate::scene::{
    ColorBlendMode, INVERTED_MASK_FLAG, Mesh, Point, RenderItem, RenderPlan, Scene,
};
use crate::{Error, Result};

pub(crate) struct Texture {
    width: usize,
    height: usize,
    pixels: Vec<[u8; 4]>,
}

impl Texture {
    #[cfg(test)]
    pub(crate) fn from_premultiplied_bgra(
        width: usize,
        height: usize,
        pixels: Vec<[u8; 4]>,
    ) -> Self {
        assert_eq!(pixels.len(), width * height);
        Self {
            width,
            height,
            pixels,
        }
    }

    pub fn open(source: impl BufRead + Seek, remaining: usize) -> Result<Self> {
        let mut decoder = png::Decoder::new_with_limits(
            source,
            png::Limits {
                bytes: 320 * 1024 * 1024,
            },
        );
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(Error::Texture)?;
        let (width, height, interlaced, out_color_type) = {
            let info = reader.info();
            (
                info.width as usize,
                info.height as usize,
                info.interlaced,
                reader.output_color_type().0,
            )
        };
        if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
            return Err(Error::Invalid("model textures exceed the size limit"));
        }
        let divisor = if width.max(height) > 4096 { 2 } else { 1 };
        let output_width = width.div_ceil(divisor);
        let output_height = height.div_ceil(divisor);
        if output_width * output_height * 4 > remaining {
            return Err(Error::Invalid(
                "model textures exceed the decoded memory limit",
            ));
        }
        let premul = |channels: &[u8]| -> [u8; 4] {
            let [r, g, b, alpha] = match channels {
                [r, g, b, a] => [*r, *g, *b, *a],
                [r, g, b] => [*r, *g, *b, 255],
                [gray, a] => [*gray, *gray, *gray, *a],
                [gray] => [*gray, *gray, *gray, 255],
                _ => unreachable!("normalized PNG channels"),
            };
            let premultiply = |value: u8| ((u16::from(value) * u16::from(alpha) + 127) / 255) as u8;
            [premultiply(b), premultiply(g), premultiply(r), alpha]
        };
        let mut pixels = Vec::with_capacity(output_width * output_height);
        if !interlaced && divisor == 1 {
            let channels = out_color_type.samples();
            let row_bytes = width * channels;
            while let Some(row) = reader.next_row().map_err(Error::Texture)? {
                let data = row.data();
                if data.len() < row_bytes {
                    return Err(Error::Invalid("truncated PNG scanline"));
                }
                for x in 0..width {
                    let off = x * channels;
                    pixels.push(premul(&data[off..off + channels]));
                }
            }
            if pixels.len() != output_width * output_height {
                return Err(Error::Invalid("incomplete PNG scanlines"));
            }
        } else {
            let size = reader
                .output_buffer_size()
                .ok_or(Error::Invalid("invalid texture size"))?;
            let mut decoded = vec![0; size];
            let info = reader.next_frame(&mut decoded).map_err(Error::Texture)?;
            let channels = info.color_type.samples();
            let sample = |x: usize, y: usize| -> [u8; 4] {
                let offset = y * info.line_size + x * channels;
                premul(&decoded[offset..offset + channels])
            };
            for y in 0..output_height {
                for x in 0..output_width {
                    let left = x * divisor;
                    let top = y * divisor;
                    let pixel = if divisor == 1 {
                        sample(left, top)
                    } else {
                        let right = (left + 1).min(width - 1);
                        let bottom = (top + 1).min(height - 1);
                        let corners = [
                            sample(left, top),
                            sample(right, top),
                            sample(left, bottom),
                            sample(right, bottom),
                        ];
                        std::array::from_fn(|channel| {
                            let sum: u16 =
                                corners.iter().map(|pixel| u16::from(pixel[channel])).sum();
                            ((sum + 2) / 4) as u8
                        })
                    };
                    pixels.push(pixel);
                }
            }
        }
        Ok(Self {
            width: output_width,
            height: output_height,
            pixels,
        })
    }

    #[cfg(feature = "gpu")]
    pub fn image(&self) -> (usize, usize, &[[u8; 4]]) {
        (self.width, self.height, &self.pixels)
    }

    pub fn byte_len(&self) -> usize {
        self.pixels.len() * 4
    }

    fn sample(&self, uv: Point) -> [f32; 4] {
        let x = (uv.x * self.width as f32 - 0.5).clamp(0.0, (self.width - 1) as f32);
        let y = ((1.0 - uv.y) * self.height as f32 - 0.5).clamp(0.0, (self.height - 1) as f32);
        let (left, top) = (x as usize, y as usize);
        let right = (left + 1).min(self.width - 1);
        let bottom = (top + 1).min(self.height - 1);
        let weight_x = x - left as f32;
        let weight_y = y - top as f32;
        let tl = self.pixels[top * self.width + left];
        let tr = self.pixels[top * self.width + right];
        let bl = self.pixels[bottom * self.width + left];
        let br = self.pixels[bottom * self.width + right];
        std::array::from_fn(|channel| {
            let top = (tl[channel] as f32) * (1.0 - weight_x) + (tr[channel] as f32) * weight_x;
            let bottom = (bl[channel] as f32) * (1.0 - weight_x) + (br[channel] as f32) * weight_x;
            (top * (1.0 - weight_y) + bottom * weight_y) / 255.0
        })
    }
}

pub(crate) fn render_with_transform(
    scene: &Scene<'_>,
    textures: &[Texture],
    width: u32,
    height: u32,
    transform: RegionTransform,
) -> Result<Frame> {
    let positions: Vec<Vec<Point>> = scene
        .meshes
        .iter()
        .map(|mesh| {
            mesh.positions
                .iter()
                .map(|&point| transform.to_pixel(point))
                .collect()
        })
        .collect();
    render_scene(scene, &positions, textures, width, height)
}

pub(crate) fn render_scene(
    scene: &Scene<'_>,
    positions: &[Vec<Point>],
    textures: &[Texture],
    width: u32,
    height: u32,
) -> Result<Frame> {
    let plan = scene.render_plan()?;
    let surface = Surface {
        width: width as usize,
        height: height as usize,
    };
    let count = surface.width * surface.height;
    let mut pixels = vec![0; count * 4];
    let mut mask = Vec::new();
    let mut previous_masks: &[i32] = &[];
    let mut context = RenderContext {
        surface,
        scene,
        plan: &plan,
        positions,
        textures,
        mask: &mut mask,
        previous_masks: &mut previous_masks,
    };
    render_items(&plan.root, &mut pixels, &mut context)?;
    Ok(Frame {
        width,
        height,
        pixels,
    })
}

struct RenderContext<'a, 'b> {
    surface: Surface,
    scene: &'a Scene<'b>,
    plan: &'a RenderPlan,
    positions: &'a [Vec<Point>],
    textures: &'a [Texture],
    mask: &'a mut Vec<u8>,
    previous_masks: &'a mut &'a [i32],
}

fn prepare_mask<'a, 'b>(masks: &'a [i32], context: &mut RenderContext<'a, 'b>) -> Result<()> {
    if masks.is_empty() || masks == *context.previous_masks {
        return Ok(());
    }
    let count = context.surface.width * context.surface.height;
    context.mask.resize(count, 0);
    context.mask.fill(0);
    for &mask_index in masks {
        let mask_index = usize::try_from(mask_index)
            .map_err(|_| Error::Invalid("invalid clipping mask index"))?;
        let source = context
            .scene
            .meshes
            .get(mask_index)
            .ok_or(Error::Invalid("invalid clipping mask index"))?;
        let texture = texture_for(context.textures, source)?;
        context
            .surface
            .draw(source, &context.positions[mask_index], |offset, uv| {
                let alpha = texture.sample(uv)[3];
                context.mask[offset] =
                    byte(alpha + (1.0 - alpha) * f32::from(context.mask[offset]) / 255.0);
            })?;
    }
    *context.previous_masks = masks;
    Ok(())
}

fn mask_coverage(masks: &[i32], flags: u8, mask: &[u8], offset: usize) -> f32 {
    if masks.is_empty() {
        1.0
    } else {
        let value = if flags & INVERTED_MASK_FLAG == 0 {
            mask[offset]
        } else {
            255 - mask[offset]
        };
        f32::from(value) / 255.0
    }
}

fn render_items<'a, 'b>(
    items: &[RenderItem],
    target: &mut [u8],
    context: &mut RenderContext<'a, 'b>,
) -> Result<()> {
    let count = context.surface.width * context.surface.height;
    for &item in items {
        match item {
            RenderItem::Drawable(index) => {
                let mesh = &context.scene.meshes[index];
                prepare_mask(mesh.masks, context)?;
                let texture = texture_for(context.textures, mesh)?;
                let mask_ref: &[u8] = context.mask;
                context
                    .surface
                    .draw(mesh, &context.positions[index], |offset, uv| {
                        let coverage = mask_coverage(mesh.masks, mesh.flags, mask_ref, offset);
                        if coverage > 0.0 {
                            let source = texture.sample(uv);
                            let pixel_offset = offset * 4;
                            composite_bgra(
                                &mut target[pixel_offset..pixel_offset + 4],
                                source,
                                coverage,
                                mesh.opacity,
                                mesh.multiply,
                                mesh.screen,
                                mesh.blend,
                            );
                        }
                    })?;
            }
            RenderItem::Offscreen(offscreen_index) => {
                let mut offscreen_pixels = vec![0; count * 4];
                render_items(
                    &context.plan.offscreens[offscreen_index],
                    &mut offscreen_pixels,
                    context,
                )?;
                let offscreen = &context.scene.offscreens[offscreen_index];
                prepare_mask(offscreen.masks, context)?;
                let mask_ref: &[u8] = context.mask;
                for offset in 0..count {
                    let pixel_offset = offset * 4;
                    let src = &offscreen_pixels[pixel_offset..pixel_offset + 4];
                    if src[3] == 0 {
                        continue;
                    }
                    let coverage =
                        mask_coverage(offscreen.masks, offscreen.flags, mask_ref, offset);
                    if coverage > 0.0 {
                        let source = [
                            f32::from(src[0]) / 255.0,
                            f32::from(src[1]) / 255.0,
                            f32::from(src[2]) / 255.0,
                            f32::from(src[3]) / 255.0,
                        ];
                        composite_bgra(
                            &mut target[pixel_offset..pixel_offset + 4],
                            source,
                            coverage,
                            offscreen.opacity,
                            offscreen.multiply,
                            offscreen.screen,
                            offscreen.blend,
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

fn texture_for<'a>(textures: &'a [Texture], mesh: &Mesh<'_>) -> Result<&'a Texture> {
    textures
        .get(mesh.texture)
        .ok_or(Error::Invalid("invalid drawable texture index"))
}

struct Surface {
    width: usize,
    height: usize,
}

impl Surface {
    fn draw(
        &self,
        mesh: &Mesh<'_>,
        positions: &[Point],
        mut paint: impl FnMut(usize, Point),
    ) -> Result<()> {
        let (triangles, remainder) = mesh.indices.as_chunks::<3>();
        if !remainder.is_empty() {
            return Err(Error::Invalid("invalid drawable triangle list"));
        }
        for triangle in triangles {
            let mut points = [Point::default(); 3];
            let mut uvs = [Point::default(); 3];
            for (index, &vertex) in triangle.iter().enumerate() {
                let vertex = usize::from(vertex);
                points[index] = *positions
                    .get(vertex)
                    .ok_or(Error::Invalid("invalid drawable vertex index"))?;
                uvs[index] = *mesh
                    .uvs
                    .get(vertex)
                    .ok_or(Error::Invalid("invalid drawable UV index"))?;
            }
            let area = edge(points[0], points[1], points[2]);
            if !area.is_finite() || area == 0.0 {
                continue;
            }
            // Cubism front-facing triangles are CCW in Y-up model space, which gives
            // negative signed area under screen-space Y-down coordinates.
            let double_sided = mesh.is_double_sided();
            if area > 0.0 && !double_sided {
                continue;
            }
            if area < 0.0 {
                points.swap(1, 2);
                uvs.swap(1, 2);
            }
            let [a, b, c] = points;
            let min_x = a.x.min(b.x).min(c.x).floor().clamp(0.0, self.width as f32) as usize;
            let max_x = a.x.max(b.x).max(c.x).ceil().clamp(0.0, self.width as f32) as usize;
            let min_y = a.y.min(b.y).min(c.y).floor().clamp(0.0, self.height as f32) as usize;
            let max_y = a.y.max(b.y).max(c.y).ceil().clamp(0.0, self.height as f32) as usize;
            let inverse_area = 1.0 / area.abs();
            let edges = [(b, c), (c, a), (a, b)];
            for y in min_y..max_y {
                for x in min_x..max_x {
                    let point = Point {
                        x: x as f32 + 0.5,
                        y: y as f32 + 0.5,
                    };
                    let weights = edges.map(|(from, to)| edge(from, to, point));
                    if weights.iter().zip(edges).all(|(&weight, (from, to))| {
                        weight > 0.0
                            || weight == 0.0 && (from.y > to.y || from.y == to.y && from.x < to.x)
                    }) {
                        let [w0, w1, w2] = weights.map(|weight| weight * inverse_area);
                        paint(
                            y * self.width + x,
                            Point {
                                x: uvs[0].x * w0 + uvs[1].x * w1 + uvs[2].x * w2,
                                y: uvs[0].y * w0 + uvs[1].y * w1 + uvs[2].y * w2,
                            },
                        );
                    }
                }
            }
        }
        Ok(())
    }
}

fn edge(a: Point, b: Point, p: Point) -> f32 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

fn byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

pub(crate) fn composite_bgra(
    destination: &mut [u8],
    source: [f32; 4],
    mask: f32,
    opacity: f32,
    multiply: [f32; 4],
    screen: [f32; 4],
    blend: ColorBlendMode,
) {
    let opacity = opacity.clamp(0.0, 1.0) * mask;
    let src_a = (source[3] * opacity).clamp(0.0, 1.0);
    let tint = |channel: f32, mul: f32, scr: f32| {
        let multiplied = channel * mul;
        (multiplied + (source[3] - multiplied) * scr) * opacity
    };
    let src_rgb = [
        tint(source[2], multiply[0], screen[0]),
        tint(source[1], multiply[1], screen[1]),
        tint(source[0], multiply[2], screen[2]),
    ];
    let dst_a = f32::from(destination[3]) / 255.0;
    let dst_rgb = [
        f32::from(destination[2]) / 255.0,
        f32::from(destination[1]) / 255.0,
        f32::from(destination[0]) / 255.0,
    ];
    let (out_rgb, out_a) = blend_premultiplied(dst_rgb, dst_a, src_rgb, src_a, blend);
    destination[0] = byte(out_rgb[2].min(out_a));
    destination[1] = byte(out_rgb[1].min(out_a));
    destination[2] = byte(out_rgb[0].min(out_a));
    destination[3] = byte(out_a);
}

pub(crate) fn blend_premultiplied(
    dst_rgb: [f32; 3],
    dst_a: f32,
    src_rgb: [f32; 3],
    src_a: f32,
    blend: ColorBlendMode,
) -> ([f32; 3], f32) {
    let dst_a = if dst_a.is_finite() {
        dst_a.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let src_a = if src_a.is_finite() {
        src_a.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dst_rgb = dst_rgb.map(|c| {
        if c.is_finite() {
            c.clamp(0.0, dst_a)
        } else {
            0.0
        }
    });
    let src_rgb = src_rgb.map(|c| {
        if c.is_finite() {
            c.clamp(0.0, src_a)
        } else {
            0.0
        }
    });
    match blend {
        ColorBlendMode::Normal => {
            let out_a = (src_a + dst_a * (1.0 - src_a)).clamp(0.0, 1.0);
            let out_rgb =
                [0, 1, 2].map(|i| (src_rgb[i] + dst_rgb[i] * (1.0 - src_a)).clamp(0.0, out_a));
            (out_rgb, out_a)
        }
        ColorBlendMode::AddCompatible => {
            let out_a = dst_a;
            let out_rgb = [0, 1, 2].map(|i| (src_rgb[i] + dst_rgb[i]).clamp(0.0, out_a));
            (out_rgb, out_a)
        }
        ColorBlendMode::MultiplyCompatible => {
            let out_a = dst_a;
            let out_rgb = [0, 1, 2]
                .map(|i| (src_rgb[i] * dst_rgb[i] + dst_rgb[i] * (1.0 - src_a)).clamp(0.0, out_a));
            (out_rgb, out_a)
        }
        ColorBlendMode::AddGlow => {
            let out_a = (src_a + dst_a * (1.0 - src_a)).clamp(0.0, 1.0);
            let out_rgb = [0, 1, 2].map(|i| (src_rgb[i] + dst_rgb[i]).clamp(0.0, out_a));
            (out_rgb, out_a)
        }
        _ => {
            let out_a = (src_a + dst_a * (1.0 - src_a)).clamp(0.0, 1.0);
            if src_a <= 1e-6 || dst_a <= 1e-6 {
                let out_rgb =
                    [0, 1, 2].map(|i| (src_rgb[i] + dst_rgb[i] * (1.0 - src_a)).clamp(0.0, out_a));
                return (out_rgb, out_a);
            }
            let cb = dst_rgb.map(|c| (c / dst_a).clamp(0.0, 1.0));
            let cs = src_rgb.map(|c| (c / src_a).clamp(0.0, 1.0));
            let blended = blend_straight(cb, cs, blend);
            let out_rgb = [0, 1, 2].map(|i| {
                ((1.0 - dst_a) * src_rgb[i]
                    + (1.0 - src_a) * dst_rgb[i]
                    + src_a * dst_a * blended[i])
                    .clamp(0.0, out_a)
            });
            (out_rgb, out_a)
        }
    }
}

fn blend_straight(cb: [f32; 3], cs: [f32; 3], blend: ColorBlendMode) -> [f32; 3] {
    match blend {
        ColorBlendMode::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        ColorBlendMode::Color => set_lum(cs, lum(cb)),
        _ => [0, 1, 2].map(|i| blend_channel(cb[i], cs[i], blend)),
    }
}

fn blend_channel(b: f32, s: f32, blend: ColorBlendMode) -> f32 {
    match blend {
        ColorBlendMode::Normal => s,
        ColorBlendMode::Add => (b + s).min(1.0),
        ColorBlendMode::Darken => b.min(s),
        ColorBlendMode::Multiply => b * s,
        ColorBlendMode::ColorBurn => {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                (1.0 - ((1.0 - b) / s).min(1.0)).clamp(0.0, 1.0)
            }
        }
        ColorBlendMode::LinearBurn => (b + s - 1.0).max(0.0),
        ColorBlendMode::Lighten => b.max(s),
        ColorBlendMode::Screen => b + s - b * s,
        ColorBlendMode::ColorDodge => {
            if b <= 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s)).clamp(0.0, 1.0)
            }
        }
        ColorBlendMode::Overlay => {
            if b <= 0.5 {
                2.0 * b * s
            } else {
                1.0 - 2.0 * (1.0 - b) * (1.0 - s)
            }
        }
        ColorBlendMode::SoftLight => {
            if s <= 0.5 {
                (b - (1.0 - 2.0 * s) * b * (1.0 - b)).clamp(0.0, 1.0)
            } else {
                let d = if b <= 0.25 {
                    ((16.0 * b - 12.0) * b + 4.0) * b
                } else {
                    b.max(0.0).sqrt()
                };
                (b + (2.0 * s - 1.0) * (d - b)).clamp(0.0, 1.0)
            }
        }
        ColorBlendMode::HardLight => {
            if s <= 0.5 {
                2.0 * b * s
            } else {
                1.0 - 2.0 * (1.0 - b) * (1.0 - s)
            }
        }
        ColorBlendMode::LinearLight => (b + 2.0 * s - 1.0).clamp(0.0, 1.0),
        ColorBlendMode::AddCompatible
        | ColorBlendMode::MultiplyCompatible
        | ColorBlendMode::AddGlow
        | ColorBlendMode::Hue
        | ColorBlendMode::Color => s,
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c).clamp(0.0, 1.0);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut out = c;
    if n < 0.0 && (l - n) > 1e-6 {
        let scale = l / (l - n);
        out = out.map(|v| l + (v - l) * scale);
    }
    if x > 1.0 && (x - l) > 1e-6 {
        let scale = (1.0 - l) / (x - l);
        out = out.map(|v| l + (v - l) * scale);
    }
    out.map(|v| v.clamp(0.0, 1.0))
}

fn set_lum(c: [f32; 3], target_lum: f32) -> [f32; 3] {
    let d = target_lum - lum(c);
    clip_color([c[0] + d, c[1] + d, c[2] + d])
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], target_sat: f32) -> [f32; 3] {
    let mut idx = [0usize, 1, 2];
    if c[idx[0]] > c[idx[1]] {
        idx.swap(0, 1);
    }
    if c[idx[1]] > c[idx[2]] {
        idx.swap(1, 2);
    }
    if c[idx[0]] > c[idx[1]] {
        idx.swap(0, 1);
    }
    let (min_i, mid_i, max_i) = (idx[0], idx[1], idx[2]);
    let mut out = [0.0; 3];
    let range = c[max_i] - c[min_i];
    if range > 1e-6 {
        out[mid_i] = ((c[mid_i] - c[min_i]) * target_sat) / range;
        out[max_i] = target_sat;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Offscreen;

    #[test]
    fn cubism_uvs_start_at_bottom_left() {
        let texture = Texture {
            width: 1,
            height: 2,
            pixels: vec![[0, 0, 255, 255], [255, 0, 0, 255]],
        };
        assert_eq!(
            texture.sample(Point { x: 0.5, y: 0.75 }),
            [0.0, 0.0, 1.0, 1.0]
        );
        assert_eq!(
            texture.sample(Point { x: 0.5, y: 0.25 }),
            [1.0, 0.0, 0.0, 1.0]
        );
    }

    #[test]
    fn shared_triangle_edge_is_drawn_once() {
        let quad = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 2.0, y: 0.0 },
            Point { x: 2.0, y: 2.0 },
            Point { x: 0.0, y: 2.0 },
        ];
        let mesh = Mesh {
            order: 0,
            flags: 0,
            visible: true,
            texture: 0,
            opacity: 1.0,
            positions: &quad,
            uvs: &quad,
            indices: &[0, 2, 1, 0, 3, 2],
            masks: &[],
            multiply: [1.0; 4],
            screen: [0.0; 4],
            blend: ColorBlendMode::Normal,
            parent_part: None,
        };
        let mut pixels = [0; 4];
        Surface {
            width: 2,
            height: 2,
        }
        .draw(&mesh, &quad, |offset, _| pixels[offset] += 1)
        .unwrap();
        assert_eq!(pixels, [1; 4]);
    }

    fn full_quad() -> ([Point; 4], [Point; 4], [u16; 6]) {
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

    fn solid_tex(r: u8, g: u8, b: u8, a: u8) -> Texture {
        let p = |v: u8| ((u16::from(v) * u16::from(a) + 127) / 255) as u8;
        Texture::from_premultiplied_bgra(1, 1, vec![[p(b), p(g), p(r), a]])
    }

    #[test]
    fn all_blend_modes_preserve_premultiplied_bounds_and_expected_semantics() {
        let dst = [0.6, 0.3, 0.2];
        let dst_a = 0.8;
        let src = [0.3, 0.4, 0.25];
        let src_a = 0.5;
        for mode in ColorBlendMode::ALL {
            let (out_rgb, out_a) = blend_premultiplied(dst, dst_a, src, src_a, mode);
            assert!((0.0..=1.0).contains(&out_a), "{mode:?} out_a={out_a}");
            for ch in out_rgb {
                assert!(
                    (0.0..=out_a + 1e-5).contains(&ch),
                    "{mode:?} ch={ch} > out_a={out_a}"
                );
            }
        }

        // Compare Add vs AddGlow vs AddCompatible on semi-transparent source & backdrop.
        let (add_rgb, add_a) =
            blend_premultiplied([0.5; 3], 1.0, [0.4; 3], 0.5, ColorBlendMode::Add);
        let (glow_rgb, glow_a) =
            blend_premultiplied([0.5; 3], 1.0, [0.4; 3], 0.5, ColorBlendMode::AddGlow);
        assert!((add_a - 1.0).abs() < 1e-6);
        assert!((glow_a - 1.0).abs() < 1e-6);
        // Add: 0.5 * 0.5 + 0.5 * min(0.5 + 0.8, 1.0) = 0.75; AddGlow: min(0.5 + 0.4, 1.0) = 0.90.
        assert!((add_rgb[0] - 0.75).abs() < 1e-5);
        assert!((glow_rgb[0] - 0.90).abs() < 1e-5);

        // AddCompatible preserves 0 alpha on transparent backdrop; AddGlow outputs src alpha.
        let (compat_rgb, compat_a) =
            blend_premultiplied([0.0; 3], 0.0, [0.4; 3], 0.5, ColorBlendMode::AddCompatible);
        let (glow_t_rgb, glow_t_a) =
            blend_premultiplied([0.0; 3], 0.0, [0.4; 3], 0.5, ColorBlendMode::AddGlow);
        assert_eq!(compat_a, 0.0);
        assert_eq!(compat_rgb, [0.0; 3]);
        assert!((glow_t_a - 0.5).abs() < 1e-6);
        assert!((glow_t_rgb[0] - 0.4).abs() < 1e-6);

        // Hue and Color non-separable edge cases: Color preserves target lum, Hue preserves target sat & lum.
        let (color_rgb, _) = blend_premultiplied(
            [0.5, 0.5, 0.5],
            1.0,
            [1.0, 0.0, 0.0],
            1.0,
            ColorBlendMode::Color,
        );
        assert!((lum(color_rgb) - 0.5).abs() < 1e-4);
        let (hue_rgb, _) = blend_premultiplied(
            [0.5, 0.5, 0.5],
            1.0,
            [1.0, 0.0, 0.0],
            1.0,
            ColorBlendMode::Hue,
        );
        assert!((hue_rgb[0] - 0.5).abs() < 1e-4 && (hue_rgb[1] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn cpu_offscreen_handles_opacity_tint_mask_and_nesting() {
        let (pos, uv, idx) = full_quad();
        let half_pos = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 2.0, y: 0.0 },
            Point { x: 2.0, y: 4.0 },
            Point { x: 0.0, y: 4.0 },
        ];
        // Textures: 0=red backdrop, 1=white, 2=blue, 3=mask (left half opaque)
        let textures = [
            solid_tex(200, 100, 50, 255),
            solid_tex(255, 255, 255, 255),
            solid_tex(0, 128, 255, 255),
            solid_tex(255, 255, 255, 255),
        ];
        let scene = Scene {
            meshes: vec![
                // 0: Root opaque backdrop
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
                // 1: Inside offscreen 0 -> draws opaque white, later tinted & masked at offscreen level
                Mesh {
                    order: 1,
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
                    parent_part: Some(1),
                },
                // 2: Inside nested offscreen 1 -> drawn over mesh 1 inside offscreen 0
                Mesh {
                    order: 2,
                    flags: 0,
                    visible: true,
                    texture: 2,
                    opacity: 0.5,
                    positions: &pos,
                    uvs: &uv,
                    indices: &idx,
                    masks: &[],
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    blend: ColorBlendMode::Screen,
                    parent_part: Some(2),
                },
                // 3: Invisible mask mesh covering left 2 columns (x in 0..2)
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
                    blend: ColorBlendMode::Multiply,
                    opacity: 0.5,
                    owner_part: 1,
                    multiply: [0.8, 0.6, 0.4, 1.0],
                    screen: [0.0; 4],
                    masks: &[3],
                    flags: INVERTED_MASK_FLAG, // applies to RIGHT half (x in 2..4)!
                },
                Offscreen {
                    blend: ColorBlendMode::Normal,
                    opacity: 1.0,
                    owner_part: 2,
                    multiply: [1.0; 4],
                    screen: [0.0; 4],
                    masks: &[],
                    flags: 0,
                },
            ],
            part_parents: vec![None, Some(0), Some(1)],
            part_offscreens: vec![None, Some(0), Some(1)],
        };
        let positions: Vec<Vec<Point>> =
            scene.meshes.iter().map(|m| m.positions.to_vec()).collect();
        let frame = render_scene(&scene, &positions, &textures, 4, 4).unwrap();
        // Left half (x=0, masked out by inverted mask) equals unblended backdrop [50, 100, 200, 255].
        assert_eq!(&frame.pixels[0..4], &[50, 100, 200, 255]);
        // Right half (x=2) was blended with Multiply @ 0.5 opacity, so it is darker than backdrop.
        let right = &frame.pixels[2 * 4..2 * 4 + 4];
        assert!(right[2] < 200 && right[3] == 255);
    }

    #[test]
    fn cpu_backface_culling_respects_double_sided_flag() {
        use crate::scene::DOUBLE_SIDED_FLAG;
        // Screen-space Y-down triangle: front-facing (model CCW) has negative signed area.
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
        let textures = [solid_tex(255, 100, 50, 255)];

        let make_scene = |indices: &'static [u16], flags: u8| Scene {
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

        let front =
            render_scene(&make_scene(&[0, 1, 2], 0), &[pos.to_vec()], &textures, 4, 4).unwrap();
        assert_eq!(&front.pixels[3 * 4..][..4], &[50, 100, 255, 255]);

        let back_culled =
            render_scene(&make_scene(&[0, 2, 1], 0), &[pos.to_vec()], &textures, 4, 4).unwrap();
        assert!(back_culled.pixels.iter().all(|&b| b == 0));

        let back_double = render_scene(
            &make_scene(&[0, 2, 1], DOUBLE_SIDED_FLAG),
            &[pos.to_vec()],
            &textures,
            4,
            4,
        )
        .unwrap();
        assert_eq!(front.pixels, back_double.pixels);
    }

    #[test]
    fn all_18_blend_modes_handle_edge_inputs_without_nan() {
        let edges: &[([f32; 3], f32)] = &[
            ([0.0, 0.0, 0.0], 0.0),
            ([0.0, 0.0, 0.0], 1.0),
            ([1.0, 1.0, 1.0], 1.0),
            ([1.0, 0.0, 0.0], 1.0),
            ([0.0, 1.0, 0.5], 0.5),
            ([0.001, 0.001, 0.001], 0.004),
            ([0.5, 0.5, 0.5], 0.5),
        ];
        for mode in ColorBlendMode::ALL {
            for &(dst_rgb, dst_a) in edges {
                for &(src_rgb, src_a) in edges {
                    let (out_rgb, out_a) =
                        blend_premultiplied(dst_rgb, dst_a, src_rgb, src_a, mode);
                    assert!(
                        out_a.is_finite() && (0.0..=1.0).contains(&out_a),
                        "{mode:?} out_a={out_a}"
                    );
                    for ch in out_rgb {
                        assert!(
                            ch.is_finite() && (0.0..=out_a + 1e-5).contains(&ch),
                            "{mode:?} ch={ch} out_a={out_a} dst=({dst_rgb:?},{dst_a}) src=({src_rgb:?},{src_a})"
                        );
                    }
                }
            }
        }
    }
}
