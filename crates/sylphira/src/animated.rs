//! Animated pictures: one GIF, APNG or animated WebP file. Every frame is
//! decoded and composited once at load, so playing is an index change and
//! the host sleeps until [`Avatar::next_frame_due`].

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek};
use std::num::NonZeroU64;
use std::path::Path;
use std::time::Duration;

use crate::sprite::{MAX_SIDE, check_size, for_each_rgba, premultiplied_bgra, premultiply};
use crate::{Avatar, AvatarState, Capabilities, Frame, LipSync, LoadError};

/// Most frames accepted in one animation.
pub(crate) const MAX_FRAMES: usize = 1000;

/// Most decoded pixel bytes accepted in one animation, all frames together.
pub(crate) const MAX_DECODED_BYTES: usize = 256 << 20;

/// Delays at or below this are played as [`FALLBACK_DELAY_MS`], the same way
/// browsers do, because files with 0 ms or 10 ms delays expect that.
const MIN_DELAY_MS: u32 = 10;
const FALLBACK_DELAY_MS: u32 = 100;

/// One full-size frame as the GIF decoder may hold it (64 MiB at most).
const FRAME_MEMORY: gif::MemoryLimit =
    gif::MemoryLimit::Bytes(NonZeroU64::new(MAX_SIDE as u64 * MAX_SIDE as u64 * 4).unwrap());

/// A looping picture that moves on its own.
///
/// Reacts to neither state nor lip-sync. Instead it implements the animation
/// clock: after drawing [`frame`](Avatar::frame), sleep for
/// [`next_frame_due`](Avatar::next_frame_due), then call
/// [`advance`](Avatar::advance) with the time actually slept.
///
/// A frame whose delay is 10 ms or less is shown for 100 ms. An animation
/// that has played its loop count out stays on its last frame.
#[derive(Debug)]
pub struct AnimatedAvatar {
    frames: Vec<Frame>,
    /// When each frame stops showing, in nanoseconds from the start of a play.
    ends: Vec<u128>,
    /// How many times the animation plays; `None` is forever.
    plays: Option<u32>,
    /// Nanoseconds played so far (wrapped around the length of one play
    /// when looping forever).
    clock: u128,
    current: usize,
}

impl AnimatedAvatar {
    /// Loads a GIF, APNG or animated WebP, chosen by the file's first bytes
    /// rather than its extension.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, LoadError> {
        let path = path.as_ref();
        let io_err = |e| LoadError::Io(path.into(), e);
        let mut file = File::open(path).map_err(io_err)?;
        let mut magic = [0; 12];
        match file.read_exact(&mut magic) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(LoadError::UnknownFormat(path.into()));
            }
            Err(e) => return Err(io_err(e)),
        }
        file.rewind().map_err(io_err)?;
        let reader = BufReader::new(file);

        let avatar = if magic.starts_with(b"\x89PNG") {
            Self::decode_apng(reader, path)?
        } else if magic.starts_with(b"GIF8") {
            Self::decode_gif(reader, path)?
        } else if magic.starts_with(b"RIFF") && &magic[8..] == b"WEBP" {
            Self::decode_webp(reader, path)?
        } else {
            return Err(LoadError::UnknownFormat(path.into()));
        };
        if avatar.frames.is_empty() {
            return Err(LoadError::NoFrames(path.into()));
        }
        Ok(avatar)
    }

    fn new(plays: Option<u32>) -> Self {
        Self {
            frames: Vec::new(),
            ends: Vec::new(),
            plays,
            clock: 0,
            current: 0,
        }
    }

    fn decode_apng(reader: BufReader<File>, path: &Path) -> Result<Self, LoadError> {
        let png_err = |e| LoadError::Png(path.into(), e);
        let mut decoder = png::Decoder::new(reader);
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(png_err)?;
        // png 0.18.1 panics expanding a palette whose length isn't a multiple
        // of 3 (fixed upstream, unreleased). Drop this once a release has it.
        if reader
            .info()
            .palette
            .as_ref()
            .is_some_and(|p| p.len() % 3 != 0)
        {
            return Err(png_err(png::DecodingError::IoError(io::Error::new(
                io::ErrorKind::InvalidData,
                "PLTE length is not a multiple of 3",
            ))));
        }
        let (width, height) = (reader.info().width, reader.info().height);
        check_size(path, width, height)?;
        // A plain PNG has no `acTL`: zero frames, reported by `open`.
        let control = reader.info().animation_control;
        let num_frames = control.map_or(0, |c| c.num_frames as usize);
        let plays = control.and_then(|c| (c.num_plays != 0).then_some(c.num_plays));

        let mut avatar = Self::new(plays);
        let mut canvas = Canvas::new(width, height);
        let mut buf = vec![0; reader.output_buffer_size().unwrap_or(0)];
        while avatar.frames.len() < num_frames {
            let out = reader.next_frame(&mut buf).map_err(png_err)?;
            // The default image of a file whose animation starts after it has
            // no frame control: it isn't part of the animation.
            let Some(control) = reader.info().frame_control else {
                continue;
            };
            let mut rgba = Vec::with_capacity(out.buffer_size());
            for_each_rgba(&buf[..out.buffer_size()], out.color_type, |r, g, b, a| {
                rgba.extend_from_slice(&[r, g, b, a])
            });
            let rect = Rect {
                x: control.x_offset,
                y: control.y_offset,
                width: control.width,
                height: control.height,
            };
            let dispose = match control.dispose_op {
                png::DisposeOp::None => Dispose::Keep,
                png::DisposeOp::Background => Dispose::Background,
                png::DisposeOp::Previous => Dispose::Previous,
            };
            let over = control.blend_op == png::BlendOp::Over;
            // A zero denominator means hundredths of a second.
            let den = if control.delay_den == 0 {
                100
            } else {
                u32::from(control.delay_den)
            };
            let delay_ms = u32::from(control.delay_num) * 1000 / den;
            let shown = canvas.draw(rect, &rgba, over, dispose);
            avatar.push(path, shown, delay_ms)?;
        }
        Ok(avatar)
    }

    fn decode_gif(reader: BufReader<File>, path: &Path) -> Result<Self, LoadError> {
        let gif_err = |e| LoadError::Gif(path.into(), e);
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        options.set_memory_limit(FRAME_MEMORY);
        let mut decoder = options.read_info(reader).map_err(gif_err)?;
        let (width, height) = (u32::from(decoder.width()), u32::from(decoder.height()));
        check_size(path, width, height)?;

        let mut avatar = Self::new(None);
        let mut canvas = Canvas::new(width, height);
        while let Some(frame) = decoder.read_next_frame().map_err(gif_err)? {
            let rect = Rect {
                x: u32::from(frame.left),
                y: u32::from(frame.top),
                width: u32::from(frame.width),
                height: u32::from(frame.height),
            };
            let dispose = match frame.dispose {
                gif::DisposalMethod::Any | gif::DisposalMethod::Keep => Dispose::Keep,
                gif::DisposalMethod::Background => Dispose::Background,
                gif::DisposalMethod::Previous => Dispose::Previous,
            };
            // GIF delays are in hundredths of a second.
            let delay_ms = u32::from(frame.delay) * 10;
            let shown = canvas.draw(rect, &frame.buffer, true, dispose);
            avatar.push(path, shown, delay_ms)?;
        }
        // The loop count comes in an extension before the first frame.
        // `Finite(n)` repeats n times after the first play.
        avatar.plays = match decoder.repeat() {
            gif::Repeat::Infinite => None,
            gif::Repeat::Finite(n) => Some(u32::from(n) + 1),
        };
        Ok(avatar)
    }

    fn decode_webp<R: BufRead + Seek>(reader: R, path: &Path) -> Result<Self, LoadError> {
        let webp_err = |e| LoadError::WebP(path.into(), e);
        let mut decoder = image_webp::WebPDecoder::new(reader).map_err(webp_err)?;
        let (width, height) = decoder.dimensions();
        check_size(path, width, height)?;
        let plays = match decoder.loop_count() {
            image_webp::LoopCount::Forever => None,
            image_webp::LoopCount::Times(n) => Some(u32::from(n.get())),
        };
        // The decoder hands back frames already composited onto the canvas.
        let (color_type, channels) = if decoder.has_alpha() {
            (png::ColorType::Rgba, 4)
        } else {
            (png::ColorType::Rgb, 3)
        };
        let num_frames = if decoder.is_animated() {
            decoder.num_frames() as usize
        } else {
            0
        };

        let mut avatar = Self::new(plays);
        let mut buf = vec![0; width as usize * height as usize * channels];
        for _ in 0..num_frames {
            let delay_ms = decoder.read_frame(&mut buf).map_err(webp_err)?;
            let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
            for_each_rgba(&buf, color_type, |r, g, b, a| {
                pixels.extend_from_slice(&premultiplied_bgra(r, g, b, a))
            });
            let frame = Frame {
                width,
                height,
                pixels,
            };
            avatar.push(path, frame, delay_ms)?;
        }
        Ok(avatar)
    }

    /// Appends a frame, refusing once the animation is over the limits.
    fn push(&mut self, path: &Path, frame: Frame, delay_ms: u32) -> Result<(), LoadError> {
        let bytes = (self.frames.len() + 1) * frame.pixels.len();
        if self.frames.len() == MAX_FRAMES || bytes > MAX_DECODED_BYTES {
            return Err(LoadError::AnimationTooBig(path.into()));
        }
        let delay_ms = if delay_ms <= MIN_DELAY_MS {
            FALLBACK_DELAY_MS
        } else {
            delay_ms
        };
        let start = self.ends.last().copied().unwrap_or(0);
        self.ends
            .push(start + Duration::from_millis(delay_ms.into()).as_nanos());
        self.frames.push(frame);
        Ok(())
    }

    /// Length of one play. Frames are never empty once loaded.
    fn play_length(&self) -> u128 {
        self.ends[self.ends.len() - 1]
    }

    fn finished(&self) -> bool {
        self.plays
            .is_some_and(|n| self.clock >= self.play_length() * u128::from(n))
    }

    /// Where in one play `clock` is, in nanoseconds.
    fn position(&self) -> u128 {
        self.clock % self.play_length()
    }
}

impl Avatar for AnimatedAvatar {
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn set_state(&mut self, _: AvatarState) -> bool {
        false
    }

    fn set_lip_sync(&mut self, _: LipSync) -> bool {
        false
    }

    fn frame(&self) -> &Frame {
        &self.frames[self.current]
    }

    fn next_frame_due(&self) -> Option<Duration> {
        if self.frames.len() < 2 || self.finished() {
            return None;
        }
        let left = self.ends[self.current] - self.position();
        Some(Duration::from_nanos(left as u64))
    }

    fn advance(&mut self, elapsed: Duration) -> bool {
        let clock = self.clock.saturating_add(elapsed.as_nanos());
        self.clock = match self.plays {
            Some(n) => clock.min(self.play_length() * u128::from(n)),
            None => clock % self.play_length(),
        };
        let current = if self.finished() {
            self.frames.len() - 1
        } else {
            self.ends.partition_point(|&end| end <= self.position())
        };
        std::mem::replace(&mut self.current, current) != current
    }
}

/// What to do with a frame's area before drawing the next one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dispose {
    Keep,
    /// Clear to transparent.
    Background,
    /// Put back what was there before the frame.
    Previous,
}

#[derive(Clone, Copy)]
struct Rect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

/// The picture so far, as GIF and APNG frames are drawn onto it. Premultiplied
/// BGRA like [`Frame`].
struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    /// The pixels before the last frame that asked to be restored.
    undo: Vec<u8>,
    /// What to do before the next frame is drawn.
    pending: (Rect, Dispose),
}

impl Canvas {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
            undo: Vec::new(),
            pending: (
                Rect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 0,
                },
                Dispose::Keep,
            ),
        }
    }

    /// Draws the straight-alpha `rgba` pixels of the sub-frame at `rect`,
    /// blended over what is there when `over`, else replacing it. Returns the
    /// finished picture. Whatever falls outside the canvas is dropped.
    fn draw(&mut self, rect: Rect, rgba: &[u8], over: bool, dispose: Dispose) -> Frame {
        match self.pending {
            (area, Dispose::Background) => self.rows(area).for_each(|row| row.fill(0)),
            (_, Dispose::Previous) => self.pixels.clone_from(&self.undo),
            (_, Dispose::Keep) => {}
        }
        if dispose == Dispose::Previous {
            self.undo.clone_from(&self.pixels);
        }
        let row_len = rect.width as usize * 4;
        if row_len > 0 {
            for (row, src) in self.rows(rect).zip(rgba.chunks_exact(row_len)) {
                let (src, _) = src.as_chunks::<4>();
                let (row, _) = row.as_chunks_mut::<4>();
                for (dst, &[r, g, b, a]) in row.iter_mut().zip(src) {
                    let new = premultiplied_bgra(r, g, b, a);
                    if over {
                        let behind = 255 - new[3];
                        for (d, n) in dst.iter_mut().zip(new) {
                            *d = n + premultiply(*d, behind);
                        }
                    } else {
                        *dst = new;
                    }
                }
            }
        }
        self.pending = (rect, dispose);
        Frame {
            width: self.width,
            height: self.height,
            pixels: self.pixels.clone(),
        }
    }

    /// The canvas rows of `rect`, cut off at the canvas edge.
    fn rows(&mut self, rect: Rect) -> impl Iterator<Item = &mut [u8]> {
        let columns =
            rect.x as usize * 4..(rect.x.saturating_add(rect.width).min(self.width)) as usize * 4;
        // A canvas with no width has no rows.
        let stride = (self.width as usize * 4).max(1);
        self.pixels
            .chunks_exact_mut(stride)
            .skip(rect.y as usize)
            .take(rect.height as usize)
            .filter_map(move |row| row.get_mut(columns.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sprite::tests::{scratch, write_png};
    use std::fs;

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const GREEN_HALF: [u8; 4] = [0, 255, 0, 128];

    /// What a straight RGBA colour looks like in a [`Frame`].
    fn bgra([r, g, b, a]: [u8; 4]) -> [u8; 4] {
        premultiplied_bgra(r, g, b, a)
    }

    /// The pixel at (x, y) of a 2x2 frame.
    fn at(frame: &Frame, x: usize, y: usize) -> [u8; 4] {
        let i = (y * frame.width as usize + x) * 4;
        frame.pixels[i..i + 4].try_into().unwrap()
    }

    /// Every pixel of a 2x2 frame in reading order.
    fn pixels(frame: &Frame) -> [[u8; 4]; 4] {
        [
            at(frame, 0, 0),
            at(frame, 1, 0),
            at(frame, 0, 1),
            at(frame, 1, 1),
        ]
    }

    fn ends_ms(avatar: &AnimatedAvatar) -> Vec<u128> {
        avatar.ends.iter().map(|end| end / 1_000_000).collect()
    }

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// A 1x1-pixel animation with the given frame delays.
    fn timeline(delays_ms: &[u32], plays: Option<u32>) -> AnimatedAvatar {
        let mut avatar = AnimatedAvatar::new(plays);
        for &delay in delays_ms {
            let frame = Frame {
                width: 1,
                height: 1,
                pixels: vec![0; 4],
            };
            avatar.push(Path::new("t"), frame, delay).unwrap();
        }
        avatar
    }

    struct Part {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        color: [u8; 4],
        delay_ms: u16,
        dispose: png::DisposeOp,
        blend: png::BlendOp,
    }

    fn write_apng(path: &Path, (width, height): (u32, u32), parts: &[Part], plays: u32) {
        let mut enc = png::Encoder::new(File::create(path).unwrap(), width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_animated(parts.len() as u32, plays).unwrap();
        let mut writer = enc.write_header().unwrap();
        for part in parts {
            writer.set_frame_delay(part.delay_ms, 1000).unwrap();
            writer.set_frame_dimension(part.width, part.height).unwrap();
            writer.set_frame_position(part.x, part.y).unwrap();
            writer.set_dispose_op(part.dispose).unwrap();
            writer.set_blend_op(part.blend).unwrap();
            let data = part.color.repeat((part.width * part.height) as usize);
            writer.write_image_data(&data).unwrap();
        }
        writer.finish().unwrap();
    }

    fn full(color: [u8; 4], delay_ms: u16) -> Part {
        Part {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
            color,
            delay_ms,
            dispose: png::DisposeOp::None,
            blend: png::BlendOp::Source,
        }
    }

    #[test]
    fn apng_composites_frames_and_reads_delays() {
        let dir = scratch("apng");
        // The extension is ignored: the file's first bytes decide.
        let path = dir.join("moving.gif");
        let parts = [
            full(RED, 50),
            Part {
                x: 1,
                y: 1,
                width: 1,
                height: 1,
                color: BLUE,
                delay_ms: 100,
                dispose: png::DisposeOp::Previous,
                ..full(RED, 0)
            },
            Part {
                width: 1,
                height: 1,
                color: GREEN_HALF,
                blend: png::BlendOp::Over,
                ..full(RED, 20)
            },
        ];
        write_apng(&path, (2, 2), &parts, 0);

        let avatar = AnimatedAvatar::open(&path).unwrap();
        assert_eq!(avatar.capabilities(), Capabilities::default());
        assert_eq!(ends_ms(&avatar), [50, 150, 170]);
        assert_eq!(avatar.plays, None);
        let [first, second, third] = &avatar.frames[..] else {
            panic!("three frames")
        };
        assert_eq!(pixels(first), [bgra(RED); 4]);
        assert_eq!(
            pixels(second),
            [bgra(RED), bgra(RED), bgra(RED), bgra(BLUE)]
        );
        // The blue square was disposed back to red; green is half over red.
        assert_eq!(
            pixels(third),
            [[0, 128, 127, 255], bgra(RED), bgra(RED), bgra(RED)]
        );
    }

    #[test]
    fn apng_background_dispose_clears_to_transparent() {
        let dir = scratch("apng-background");
        let path = dir.join("a.png");
        let parts = [
            Part {
                dispose: png::DisposeOp::Background,
                ..full(RED, 50)
            },
            Part {
                width: 1,
                height: 1,
                color: BLUE,
                ..full(RED, 50)
            },
        ];
        write_apng(&path, (2, 2), &parts, 3);

        let avatar = AnimatedAvatar::open(&path).unwrap();
        assert_eq!(avatar.plays, Some(3));
        assert_eq!(
            pixels(&avatar.frames[1]),
            [bgra(BLUE), [0; 4], [0; 4], [0; 4]]
        );
    }

    /// A 2x2 GIF over the palette red, blue, green.
    fn write_gif(path: &Path, repeat: Option<gif::Repeat>, frames: &[gif::Frame]) {
        let mut file = File::create(path).unwrap();
        let palette = [255, 0, 0, 0, 0, 255, 0, 255, 0];
        let mut enc = gif::Encoder::new(&mut file, 2, 2, &palette).unwrap();
        if let Some(repeat) = repeat {
            enc.set_repeat(repeat).unwrap();
        }
        for frame in frames {
            enc.write_frame(frame).unwrap();
        }
    }

    /// A square of one palette colour.
    fn gif_piece(
        side: u16,
        (left, top): (u16, u16),
        index: u8,
        transparent: Option<u8>,
        delay: u16,
        dispose: gif::DisposalMethod,
    ) -> gif::Frame<'static> {
        let pixels = vec![index; usize::from(side * side)];
        let mut frame = gif::Frame::from_indexed_pixels(side, side, pixels, transparent);
        frame.left = left;
        frame.top = top;
        frame.delay = delay;
        frame.dispose = dispose;
        frame
    }

    #[test]
    fn gif_composites_frames_and_reads_delays_and_loops() {
        let dir = scratch("gif");
        let path = dir.join("moving.png");
        let keep = gif::DisposalMethod::Keep;
        // Red; then blue at (1, 1), cleared afterwards; then a transparent
        // pixel at (0, 0) that must leave the red there.
        let frames = [
            gif_piece(2, (0, 0), 0, None, 0, keep),
            gif_piece(1, (1, 1), 1, None, 25, gif::DisposalMethod::Background),
            gif_piece(1, (0, 0), 2, Some(2), 3, keep),
        ];
        write_gif(&path, Some(gif::Repeat::Finite(1)), &frames);

        let avatar = AnimatedAvatar::open(&path).unwrap();
        // 0 ms is played as 100 ms.
        assert_eq!(ends_ms(&avatar), [100, 350, 380]);
        assert_eq!(avatar.plays, Some(2));
        let [first, second, third] = &avatar.frames[..] else {
            panic!("three frames")
        };
        assert_eq!(pixels(first), [bgra(RED); 4]);
        assert_eq!(
            pixels(second),
            [bgra(RED), bgra(RED), bgra(RED), bgra(BLUE)]
        );
        assert_eq!(pixels(third), [bgra(RED), bgra(RED), bgra(RED), [0; 4]]);
    }

    #[test]
    fn gif_loop_count_defaults_to_one_play() {
        let dir = scratch("gif-loops");
        let path = dir.join("a.gif");
        let frames = [gif_piece(2, (0, 0), 0, None, 5, gif::DisposalMethod::Keep)];
        for (repeat, plays) in [
            (None, Some(1)),
            (Some(gif::Repeat::Infinite), None),
            (Some(gif::Repeat::Finite(0)), Some(1)),
        ] {
            write_gif(&path, repeat, &frames);
            assert_eq!(AnimatedAvatar::open(&path).unwrap().plays, plays);
        }
    }

    /// An animated WebP of three lossless 2x2 frames: red 40 ms, blue 60 ms,
    /// half-transparent green 80 ms, looping twice. Made once with Pillow
    /// 12.2 (libwebp): `save_all=True, duration=[40, 60, 80], loop=2,
    /// lossless=True`. The WebP decoder in use has no encoder to build it with.
    const ANIMATED_WEBP: [u8; 188] = [
        0x52, 0x49, 0x46, 0x46, 0xb4, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38,
        0x58, 0x0a, 0x00, 0x00, 0x00, 0x12, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00,
        0x41, 0x4e, 0x49, 0x4d, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x41,
        0x4e, 0x4d, 0x46, 0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x28, 0x00, 0x00, 0x02, 0x56, 0x50, 0x38, 0x4c, 0x0f, 0x00, 0x00,
        0x00, 0x2f, 0x01, 0x40, 0x00, 0x00, 0x07, 0x10, 0xfd, 0x8f, 0xfe, 0x07, 0x22, 0xa2, 0xff,
        0x01, 0x00, 0x41, 0x4e, 0x4d, 0x46, 0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x56, 0x50, 0x38, 0x4c,
        0x0f, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x40, 0x00, 0x00, 0x07, 0x10, 0xd1, 0xff, 0xfe, 0x07,
        0x22, 0xa2, 0xff, 0x01, 0x00, 0x41, 0x4e, 0x4d, 0x46, 0x28, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x50, 0x00, 0x00, 0x02, 0x56,
        0x50, 0x38, 0x4c, 0x0f, 0x00, 0x00, 0x00, 0x2f, 0x01, 0x40, 0x00, 0x10, 0x07, 0xd0, 0xff,
        0x88, 0x02, 0x06, 0x22, 0xa2, 0xff, 0x01, 0x00,
    ];

    #[test]
    fn webp_frames_delays_and_loops() {
        let dir = scratch("webp");
        let path = dir.join("moving.png");
        fs::write(&path, ANIMATED_WEBP).unwrap();

        let avatar = AnimatedAvatar::open(&path).unwrap();
        assert_eq!(ends_ms(&avatar), [40, 100, 180]);
        assert_eq!(avatar.plays, Some(2));
        assert_eq!(pixels(&avatar.frames[0]), [bgra(RED); 4]);
        assert_eq!(pixels(&avatar.frames[1]), [bgra(BLUE); 4]);
        assert_eq!(pixels(&avatar.frames[2]), [bgra(GREEN_HALF); 4]);
    }

    #[test]
    fn short_delays_are_played_at_100_ms() {
        let avatar = timeline(&[0, 10, 11], None);
        assert_eq!(ends_ms(&avatar), [100, 200, 211]);
    }

    #[test]
    fn plays_through_and_loops_forever() {
        let mut a = timeline(&[40, 60, 80], None);
        assert_eq!((a.current, a.next_frame_due()), (0, Some(ms(40))));
        assert!(a.advance(ms(40)));
        assert_eq!((a.current, a.next_frame_due()), (1, Some(ms(60))));
        assert!(!a.advance(ms(10)), "still the same frame");
        assert_eq!(a.next_frame_due(), Some(ms(50)));
        assert!(a.advance(ms(50)));
        assert!(a.advance(ms(80)));
        assert_eq!(a.current, 0, "wrapped around");

        // Whole loops pass without changing the picture; 50 ms in is frame 1.
        assert!(a.advance(ms(180 * 1_000_000 + 50)));
        assert_eq!((a.current, a.next_frame_due()), (1, Some(ms(50))));

        // However long the wait, the clock stays inside one play.
        a.advance(Duration::MAX);
        assert!(a.next_frame_due().is_some_and(|due| due <= ms(80)));
    }

    #[test]
    fn stops_on_the_last_frame_after_its_plays() {
        let mut a = timeline(&[40, 60, 80], Some(2));
        assert!(a.advance(ms(180 + 100)));
        assert_eq!(a.current, 2, "second play, 100 ms in");
        assert_eq!(a.next_frame_due(), Some(ms(80)));
        assert!(!a.advance(ms(80)), "the last frame is already showing");
        assert_eq!((a.current, a.next_frame_due()), (2, None));
        assert!(!a.advance(Duration::MAX));
        assert_eq!(a.current, 2);
    }

    #[test]
    fn jumps_straight_to_the_end_when_the_wait_covers_every_play() {
        let mut a = timeline(&[40, 60], Some(1));
        assert!(a.advance(ms(5000)));
        assert_eq!((a.current, a.next_frame_due()), (1, None));
    }

    #[test]
    fn one_frame_never_needs_a_wakeup() {
        let mut a = timeline(&[50], None);
        assert_eq!(a.next_frame_due(), None);
        assert!(!a.advance(ms(500)));
    }

    #[test]
    fn refuses_too_many_frames_and_too_many_bytes() {
        let mut many = AnimatedAvatar::new(None);
        let tiny = || Frame {
            width: 1,
            height: 1,
            pixels: vec![0; 4],
        };
        for _ in 0..MAX_FRAMES {
            many.push(Path::new("t"), tiny(), 50).unwrap();
        }
        assert!(matches!(
            many.push(Path::new("t"), tiny(), 50),
            Err(LoadError::AnimationTooBig(_))
        ));

        // Zeroed allocations: the pages are never touched.
        let mut heavy = AnimatedAvatar::new(None);
        let big = || Frame {
            width: 1,
            height: 1,
            pixels: vec![0; MAX_DECODED_BYTES / 2 + 1],
        };
        heavy.push(Path::new("t"), big(), 50).unwrap();
        assert!(matches!(
            heavy.push(Path::new("t"), big(), 50),
            Err(LoadError::AnimationTooBig(_))
        ));
    }

    #[test]
    fn rejects_oversized_canvases() {
        let dir = scratch("animated-big");
        let path = dir.join("big.png");
        let part = Part {
            width: MAX_SIDE + 1,
            height: 1,
            ..full(RED, 50)
        };
        write_apng(&path, (MAX_SIDE + 1, 1), &[part], 0);
        assert!(matches!(
            AnimatedAvatar::open(&path),
            Err(LoadError::TooLarge { .. })
        ));
    }

    #[test]
    fn rejects_junk_and_stills() {
        let dir = scratch("animated-junk");
        let path = dir.join("x.gif");
        assert!(matches!(
            AnimatedAvatar::open(&path),
            Err(LoadError::Io(..))
        ));
        for junk in [&b"GIF"[..], b"not an animation at all"] {
            fs::write(&path, junk).unwrap();
            assert!(matches!(
                AnimatedAvatar::open(&path),
                Err(LoadError::UnknownFormat(_))
            ));
        }

        fs::write(&path, b"GIF89a\x02\x00\x02\x00\x00\x00\x00,junk").unwrap();
        assert!(matches!(
            AnimatedAvatar::open(&path),
            Err(LoadError::Gif(..))
        ));
        fs::write(&path, &ANIMATED_WEBP[..60]).unwrap();
        assert!(matches!(
            AnimatedAvatar::open(&path),
            Err(LoadError::WebP(..))
        ));
        fs::write(&path, b"\x89PNG\r\n\x1a\njunk and more junk").unwrap();
        assert!(matches!(
            AnimatedAvatar::open(&path),
            Err(LoadError::Png(..))
        ));

        write_png(&path, 1, 1, png::ColorType::Rgba, &RED);
        assert!(matches!(
            AnimatedAvatar::open(&path),
            Err(LoadError::NoFrames(_))
        ));
    }
    /// A one-frame APNG whose PLTE is 13 bytes. png 0.18.1 panics expanding it.
    const APNG_BAD_PALETTE: [u8; 166] = [
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x02, 0x02, 0x03, 0x00, 0x00, 0x00, 0x02,
        0xc6, 0x95, 0xf0, 0x00, 0x00, 0x00, 0x08, 0x61, 0x63, 0x54, 0x4c, 0x00, 0x00, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x00, 0xb4, 0x2d, 0xe9, 0xa0, 0x00, 0x00, 0x00, 0x0d, 0x50, 0x4c, 0x54,
        0x45, 0xff, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0xff, 0x09, 0x09, 0x09, 0x09, 0xaf,
        0x59, 0x00, 0x42, 0x00, 0x00, 0x00, 0x02, 0x74, 0x52, 0x4e, 0x53, 0xff, 0x80, 0x08, 0x0f,
        0xb3, 0x6a, 0x00, 0x00, 0x00, 0x1a, 0x66, 0x63, 0x54, 0x4c, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x01, 0x00, 0x0a, 0x00, 0x00, 0x75, 0x88, 0xd7, 0x13, 0x00, 0x00, 0x00, 0x0c, 0x49,
        0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x90, 0x66, 0x78, 0x02, 0x00, 0x01, 0x39, 0x01, 0x00,
        0x45, 0x64, 0x91, 0x9b, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60,
        0x82,
    ];

    #[test]
    fn rejects_palette_not_a_multiple_of_three() {
        let path = scratch("animated-plte").join("x.png");
        fs::write(&path, APNG_BAD_PALETTE).unwrap();
        assert!(matches!(
            AnimatedAvatar::open(&path),
            Err(LoadError::Png(..))
        ));
    }
}
