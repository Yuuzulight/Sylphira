use std::io::{BufRead, Seek};

use sylphira::Frame;

use crate::core::{Mesh, Model, Point};
use crate::{Error, Result};

pub(crate) struct Texture {
    width: usize,
    height: usize,
    pixels: Vec<[u8; 4]>,
}

impl Texture {
    pub fn open(source: impl BufRead + Seek, remaining: usize) -> Result<Self> {
        let mut decoder = png::Decoder::new_with_limits(
            source,
            png::Limits {
                bytes: 320 * 1024 * 1024,
            },
        );
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(Error::Texture)?;
        let info = reader.info();
        let (width, height) = (info.width as usize, info.height as usize);
        if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
            return Err(Error::Invalid("model textures exceed the size limit"));
        }
        let size = reader
            .output_buffer_size()
            .ok_or(Error::Invalid("invalid texture size"))?;
        let mut decoded = vec![0; size];
        let info = reader.next_frame(&mut decoded).map_err(Error::Texture)?;
        let divisor = if width.max(height) > 4096 { 2 } else { 1 };
        let output_width = width.div_ceil(divisor);
        let output_height = height.div_ceil(divisor);
        if output_width * output_height * 4 > remaining {
            return Err(Error::Invalid(
                "model textures exceed the decoded memory limit",
            ));
        }
        let channels = info.color_type.samples();
        let sample = |x: usize, y: usize| -> [u8; 4] {
            let offset = y * info.line_size + x * channels;
            let [r, g, b, alpha] = match decoded[offset..offset + channels] {
                [r, g, b, a] => [r, g, b, a],
                [r, g, b] => [r, g, b, 255],
                [gray, a] => [gray, gray, gray, a],
                [gray] => [gray, gray, gray, 255],
                _ => unreachable!("normalized PNG channels"),
            };
            let premultiply = |value: u8| ((u16::from(value) * u16::from(alpha) + 127) / 255) as u8;
            [premultiply(b), premultiply(g), premultiply(r), alpha]
        };
        let mut pixels = Vec::with_capacity(output_width * output_height);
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
                        let sum: u16 = corners.iter().map(|pixel| u16::from(pixel[channel])).sum();
                        ((sum + 2) / 4) as u8
                    })
                };
                pixels.push(pixel);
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

pub(crate) fn render(
    model: &Model,
    textures: &[Texture],
    width: u32,
    height: u32,
) -> Result<Frame> {
    let canvas = model.canvas()?;
    let meshes = model.meshes()?;
    let scale = (width as f32 / canvas.size.x).min(height as f32 / canvas.size.y);
    let origin = Point {
        x: (width as f32 - canvas.size.x * scale) * 0.5 + canvas.origin.x * scale,
        y: (height as f32 - canvas.size.y * scale) * 0.5 + canvas.origin.y * scale,
    };
    let unit = canvas.pixels_per_unit * scale;
    let positions: Vec<Vec<Point>> = meshes
        .iter()
        .map(|mesh| {
            mesh.positions
                .iter()
                .map(|point| Point {
                    x: origin.x + point.x * unit,
                    y: origin.y - point.y * unit,
                })
                .collect()
        })
        .collect();
    let mut order: Vec<usize> = (0..meshes.len()).collect();
    order.sort_unstable_by_key(|&index| (meshes[index].order, index));
    let surface = Surface {
        width: width as usize,
        height: height as usize,
    };
    let count = surface.width * surface.height;
    let mut pixels = vec![0; count * 4];
    let mut mask = Vec::new();
    let mut previous_masks = &[][..];

    for index in order {
        let mesh = &meshes[index];
        if !mesh.visible || mesh.opacity <= 0.0 || mesh.indices.is_empty() {
            continue;
        }
        if !mesh.masks.is_empty() && mesh.masks != previous_masks {
            mask.resize(count, 0);
            mask.fill(0);
            for &index in mesh.masks {
                let index = index as usize;
                let source = meshes
                    .get(index)
                    .ok_or(Error::Invalid("invalid clipping mask index"))?;
                let texture = texture_for(textures, source)?;
                surface.draw(source, &positions[index], |offset, uv| {
                    let alpha = texture.sample(uv)[3];
                    mask[offset] = byte(alpha + (1.0 - alpha) * f32::from(mask[offset]) / 255.0);
                })?;
            }
            previous_masks = mesh.masks;
        }
        let texture = texture_for(textures, mesh)?;
        surface.draw(mesh, &positions[index], |offset, uv| {
            let mask_alpha = if mesh.masks.is_empty() {
                1.0
            } else {
                f32::from(if mesh.flags & 8 == 0 {
                    mask[offset]
                } else {
                    255 - mask[offset]
                }) / 255.0
            };
            if mask_alpha > 0.0 {
                let source = texture.sample(uv);
                let offset = offset * 4;
                composite(&mut pixels[offset..offset + 4], source, mask_alpha, mesh);
            }
        })?;
    }

    Ok(Frame {
        width,
        height,
        pixels,
    })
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
                uvs[index] = mesh.uvs[vertex];
            }
            let area = edge(points[0], points[1], points[2]);
            if !area.is_finite() || area == 0.0 {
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

fn composite(destination: &mut [u8], source: [f32; 4], mask: f32, mesh: &Mesh<'_>) {
    let opacity = mesh.opacity.clamp(0.0, 1.0) * mask;
    let alpha = source[3] * opacity;
    let destination_alpha = f32::from(destination[3]) / 255.0;
    let output_alpha = if mesh.flags & 3 != 0 {
        destination_alpha
    } else {
        alpha + destination_alpha * (1.0 - alpha)
    };
    for channel in 0..3 {
        let rgb = 2 - channel;
        let multiplied = source[channel] * mesh.multiply[rgb];
        let source_color = (multiplied + (source[3] - multiplied) * mesh.screen[rgb]) * opacity;
        let background = f32::from(destination[channel]) / 255.0;
        let color = match mesh.flags & 3 {
            1 => source_color + background,
            2 => source_color * background + background * (1.0 - alpha),
            _ => source_color + background * (1.0 - alpha),
        };
        destination[channel] = byte(color.min(output_alpha));
    }
    destination[3] = byte(output_alpha);
}

#[cfg(test)]
mod tests {
    use super::*;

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
            indices: &[0, 1, 2, 0, 3, 2],
            masks: &[],
            multiply: [1.0; 4],
            screen: [0.0; 4],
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
}
