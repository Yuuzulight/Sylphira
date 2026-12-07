//! Picture avatars: a single image, or a set of PNGs that swap with the
//! state and the mouth (the PNGTuber style). Pure CPU: images are decoded
//! once at load, so no GPU device and no per-frame drawing. A sprite keeps
//! only each picture's visible part and copies it into the frame when the
//! picture changes.

use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek};
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::animated::{MAX_DECODED_BYTES, MAX_FRAMES};
use crate::{Avatar, AvatarState, Capabilities, Frame, LipSync};

/// Largest width or height accepted, so a hostile file can't make us
/// allocate gigabytes. 4096 x 4096 is 64 MiB once decoded.
pub const MAX_SIDE: u32 = 4096;

// Mouth hysteresis: open above OPEN_AT, close below CLOSE_AT, so a level
// hovering near one threshold doesn't flicker the picture.
const OPEN_AT: f32 = 0.30;
const CLOSE_AT: f32 = 0.15;

#[derive(Debug)]
pub enum LoadError {
    Io(PathBuf, io::Error),
    Png(PathBuf, png::DecodingError),
    Gif(PathBuf, gif::DecodingError),
    WebP(PathBuf, image_webp::DecodingError),
    /// Not a PNG, GIF or WebP, judging by the first bytes.
    UnknownFormat(PathBuf),
    /// A valid picture with no animation frames in it.
    NoFrames(PathBuf),
    /// More frames or decoded bytes than [`crate::AnimatedAvatar`] accepts.
    AnimationTooBig(PathBuf),
    TooLarge {
        path: PathBuf,
        width: u32,
        height: u32,
    },
    SizeMismatch(PathBuf),
    MissingIdle(PathBuf),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Self::Png(p, e) => write!(f, "{}: not a valid PNG: {e}", p.display()),
            Self::Gif(p, e) => write!(f, "{}: not a valid GIF: {e}", p.display()),
            Self::WebP(p, e) => write!(f, "{}: not a valid WebP: {e}", p.display()),
            Self::UnknownFormat(p) => write!(f, "{}: not a PNG, GIF or WebP", p.display()),
            Self::NoFrames(p) => write!(f, "{}: no animation frames", p.display()),
            Self::AnimationTooBig(p) => write!(
                f,
                "{}: more than {MAX_FRAMES} frames or {} MiB decoded",
                p.display(),
                MAX_DECODED_BYTES >> 20
            ),
            Self::TooLarge {
                path,
                width,
                height,
            } => write!(
                f,
                "{}: {width}x{height} is larger than {MAX_SIDE}x{MAX_SIDE}",
                path.display()
            ),
            Self::SizeMismatch(p) => {
                write!(f, "{}: not the same size as idle.png", p.display())
            }
            Self::MissingIdle(dir) => write!(f, "{}: no idle.png", dir.display()),
        }
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(_, e) => Some(e),
            Self::Png(_, e) => Some(e),
            Self::Gif(_, e) => Some(e),
            Self::WebP(_, e) => Some(e),
            _ => None,
        }
    }
}

/// `color * alpha / 255`, rounded.
pub(crate) fn premultiply(color: u8, alpha: u8) -> u8 {
    ((u16::from(color) * u16::from(alpha) + 127) / 255) as u8
}

/// A straight-alpha RGBA pixel as premultiplied BGRA.
pub(crate) fn premultiplied_bgra(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [premultiply(b, a), premultiply(g, a), premultiply(r, a), a]
}

/// Calls `f(r, g, b, a)` for every pixel of 8-bit PNG output (as produced
/// with `normalize_to_color8`). Also used for other decoders' raw RGB(A).
pub(crate) fn for_each_rgba(
    src: &[u8],
    color_type: png::ColorType,
    mut f: impl FnMut(u8, u8, u8, u8),
) {
    match color_type {
        png::ColorType::Rgba => src
            .as_chunks()
            .0
            .iter()
            .for_each(|&[r, g, b, a]| f(r, g, b, a)),
        png::ColorType::Rgb => src
            .as_chunks()
            .0
            .iter()
            .for_each(|&[r, g, b]| f(r, g, b, 255)),
        png::ColorType::GrayscaleAlpha => {
            src.as_chunks().0.iter().for_each(|&[v, a]| f(v, v, v, a))
        }
        // Indexed never reaches here: normalize_to_color8 expands palettes.
        png::ColorType::Grayscale | png::ColorType::Indexed => {
            src.iter().for_each(|&v| f(v, v, v, 255))
        }
    }
}

pub(crate) fn check_size(path: &Path, width: u32, height: u32) -> Result<(), LoadError> {
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(LoadError::TooLarge {
            path: path.into(),
            width,
            height,
        });
    }
    Ok(())
}

/// Decodes any PNG into a premultiplied BGRA [`Frame`].
pub fn load_png(path: &Path) -> Result<Frame, LoadError> {
    let file = File::open(path).map_err(|e| LoadError::Io(path.into(), e))?;
    decode_png(BufReader::new(file), path)
}

/// [`load_png`] on bytes already in hand. `path` only names the source in
/// errors. Public for the fuzz target, not part of the supported API.
#[doc(hidden)]
pub fn decode_png(source: impl BufRead + Seek, path: &Path) -> Result<Frame, LoadError> {
    let png_err = |e| LoadError::Png(path.into(), e);
    let mut decoder = png::Decoder::new(source);
    // Palette, 16-bit and low-bit images all come out as 8-bit channels.
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(png_err)?;
    // png 0.18.1 panics expanding a palette whose length isn't a multiple of
    // 3 (fixed upstream, unreleased). Drop this once a release has the fix.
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
    let mut buf = vec![0; reader.output_buffer_size().unwrap_or(0)];
    let info = reader.next_frame(&mut buf).map_err(png_err)?;
    let src = &buf[..info.buffer_size()];

    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for_each_rgba(src, info.color_type, |r, g, b, a| {
        pixels.extend_from_slice(&premultiplied_bgra(r, g, b, a));
    });
    Ok(Frame {
        width,
        height,
        pixels,
    })
}

/// One picture that never changes. The cheapest avatar there is.
#[derive(Debug)]
pub struct StaticAvatar {
    frame: Frame,
}

impl StaticAvatar {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, LoadError> {
        load_png(path.as_ref()).map(Self::from_frame)
    }

    pub fn from_frame(frame: Frame) -> Self {
        Self { frame }
    }
}

impl Avatar for StaticAvatar {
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
        &self.frame
    }
}

/// A picture cut down to the box that holds all its visible pixels, and
/// where that box sits in the full frame. A fully transparent picture is
/// kept as one transparent pixel.
#[derive(Debug)]
struct Picture {
    x: usize,
    y: usize,
    width: usize,
    /// Premultiplied BGRA rows of the box, no padding.
    pixels: Vec<u8>,
}

impl Picture {
    fn crop(frame: &Frame) -> Self {
        // Left, top, right and bottom of the visible pixels, all inclusive.
        let mut bounds: Option<(usize, usize, usize, usize)> = None;
        let stride = frame.width as usize * 4;
        for (y, row) in frame.pixels.chunks_exact(stride).enumerate() {
            let px = row.as_chunks::<4>().0;
            // Premultiplied, so alpha 0 means the whole pixel is 0.
            let visible = |p: &[u8; 4]| p[3] != 0;
            let (Some(first), Some(last)) =
                (px.iter().position(visible), px.iter().rposition(visible))
            else {
                continue;
            };
            let b = bounds.get_or_insert((first, y, last, y));
            b.0 = b.0.min(first);
            b.2 = b.2.max(last);
            b.3 = y;
        }
        let Some((left, top, right, bottom)) = bounds else {
            return Self {
                x: 0,
                y: 0,
                width: 1,
                pixels: vec![0; 4],
            };
        };
        let (width, height) = (right - left + 1, bottom - top + 1);
        let mut pixels = Vec::with_capacity(width * height * 4);
        for row in frame.pixels.chunks_exact(stride).skip(top).take(height) {
            pixels.extend_from_slice(&row[left * 4..(right + 1) * 4]);
        }
        Self {
            x: left,
            y: top,
            width,
            pixels,
        }
    }

    /// Each row of the box with its byte range in a full frame that is
    /// `frame_width` pixels wide.
    fn rows(&self, frame_width: usize) -> impl Iterator<Item = (Range<usize>, &[u8])> {
        self.pixels
            .chunks_exact(self.width * 4)
            .enumerate()
            .map(move |(row, src)| {
                let start = ((self.y + row) * frame_width + self.x) * 4;
                (start..start + src.len(), src)
            })
    }
}

/// A folder of PNGs that swap with the state and the mouth.
///
/// | File | Shown |
/// |---|---|
/// | `idle.png` (required) | the base picture, mouth closed |
/// | `talking.png` | the base picture, mouth open |
/// | `<state>.png` | that state, mouth closed (e.g. `sad.png`) |
/// | `<state>-talking.png` | that state, mouth open |
///
/// A state with no picture of its own uses the base pair. A state picture
/// with no open-mouth version keeps its mouth still rather than jumping
/// back to the base face. All pictures must be the same size.
///
/// Memory is each picture's visible box plus one full frame, so pictures
/// with transparent margins cost less than their size. Changing the picture
/// copies the new box into that frame; the frame is only touched then.
#[derive(Debug)]
pub struct SpriteAvatar {
    pictures: Vec<Picture>,
    /// Per state, indexes into `pictures`: (mouth closed, mouth open).
    table: [(usize, usize); AvatarState::ALL.len()],
    /// The frame handed to the host, with `pictures[drawn]` copied into it.
    shown: Frame,
    drawn: usize,
    state: AvatarState,
    mouth_open: bool,
    caps: Capabilities,
}

impl SpriteAvatar {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, LoadError> {
        let dir = dir.as_ref();
        let mut pictures: Vec<Picture> = Vec::new();
        let mut size = None;
        // Only fixed file names are read, never paths taken from the files.
        let mut load = |name: &str| -> Result<Option<usize>, LoadError> {
            let path = dir.join(format!("{name}.png"));
            let frame = match load_png(&path) {
                Ok(frame) => frame,
                Err(LoadError::Io(_, e)) if e.kind() == io::ErrorKind::NotFound => {
                    return Ok(None);
                }
                Err(e) => return Err(e),
            };
            if *size.get_or_insert((frame.width, frame.height)) != (frame.width, frame.height) {
                return Err(LoadError::SizeMismatch(path));
            }
            pictures.push(Picture::crop(&frame));
            Ok(Some(pictures.len() - 1))
        };

        let idle = load("idle")?.ok_or_else(|| LoadError::MissingIdle(dir.into()))?;
        let talking = load("talking")?.unwrap_or(idle);
        let mut table = [(idle, talking); AvatarState::ALL.len()];
        for state in AvatarState::ALL {
            if matches!(state, AvatarState::Idle | AvatarState::Talking) {
                continue;
            }
            if let Some(closed) = load(state.name())? {
                let open = load(&format!("{}-talking", state.name()))?.unwrap_or(closed);
                table[state as usize] = (closed, open);
            }
        }

        let caps = Capabilities {
            states: table.iter().any(|&pair| pair != (idle, talking)),
            lip_sync: table.iter().any(|&(closed, open)| closed != open),
        };
        // `idle` loaded first, so `size` is set.
        let (width, height) = size.unwrap_or_default();
        let mut avatar = Self {
            pictures,
            table,
            shown: Frame {
                width,
                height,
                pixels: vec![0; width as usize * height as usize * 4],
            },
            drawn: idle,
            state: AvatarState::Idle,
            mouth_open: false,
            caps,
        };
        avatar.show(idle);
        Ok(avatar)
    }

    /// Bytes held for pictures: the cropped pictures and the frame.
    pub fn pixel_bytes(&self) -> usize {
        let pictures: usize = self.pictures.iter().map(|p| p.pixels.len()).sum();
        pictures + self.shown.pixels.len()
    }

    /// Copies picture `index` into the frame, after erasing the last one.
    fn show(&mut self, index: usize) {
        let width = self.shown.width as usize;
        for (dst, _) in self.pictures[self.drawn].rows(width) {
            self.shown.pixels[dst].fill(0);
        }
        for (dst, src) in self.pictures[index].rows(width) {
            self.shown.pixels[dst].copy_from_slice(src);
        }
        self.drawn = index;
    }

    /// Brings the frame in line with the state and mouth. True if it changed.
    fn refresh(&mut self) -> bool {
        let wanted = self.current();
        let changed = wanted != self.drawn;
        if changed {
            self.show(wanted);
        }
        changed
    }

    fn current(&self) -> usize {
        let (closed, open) = self.table[self.state as usize];
        if self.mouth_open { open } else { closed }
    }
}

impl Avatar for SpriteAvatar {
    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    fn set_state(&mut self, state: AvatarState) -> bool {
        self.state = state;
        self.refresh()
    }

    fn set_lip_sync(&mut self, lip: LipSync) -> bool {
        let open = if self.mouth_open {
            lip.open > CLOSE_AT
        } else {
            lip.open >= OPEN_AT
        };
        self.mouth_open = open;
        self.refresh()
    }

    fn frame(&self) -> &Frame {
        &self.shown
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    /// A fresh, empty folder for one test.
    pub(crate) fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sylphira-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub(crate) fn write_png(
        path: &Path,
        width: u32,
        height: u32,
        color: png::ColorType,
        px: &[u8],
    ) {
        let mut enc = png::Encoder::new(File::create(path).unwrap(), width, height);
        enc.set_color(color);
        enc.set_depth(png::BitDepth::Eight);
        let data: Vec<u8> = px
            .iter()
            .copied()
            .cycle()
            .take(px.len() * (width * height) as usize)
            .collect();
        enc.write_header().unwrap().write_image_data(&data).unwrap();
    }

    /// A 6x5 RGBA picture: `tag` red and 200 alpha inside the box
    /// `[left, top, right, bottom]` (inclusive), transparent outside.
    fn boxed(dir: &Path, name: &str, [left, top, right, bottom]: [u32; 4], tag: u8) {
        let mut enc =
            png::Encoder::new(File::create(dir.join(format!("{name}.png"))).unwrap(), 6, 5);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let data: Vec<u8> = (0..5)
            .flat_map(|y| (0..6).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                if (left..=right).contains(&x) && (top..=bottom).contains(&y) {
                    [tag, 50, 0, 200]
                } else {
                    [0; 4]
                }
            })
            .collect();
        enc.write_header().unwrap().write_image_data(&data).unwrap();
    }

    /// A 2x2 RGBA picture whose red channel tags which file it came from.
    fn tagged(dir: &Path, name: &str, tag: u8) {
        write_png(
            &dir.join(format!("{name}.png")),
            2,
            2,
            png::ColorType::Rgba,
            &[tag, 0, 0, 255],
        );
    }

    fn tag(avatar: &impl Avatar) -> u8 {
        avatar.frame().pixels[2] // BGRA: red is third
    }

    #[test]
    fn decodes_to_premultiplied_bgra() {
        let dir = scratch("premul");
        let path = dir.join("a.png");
        write_png(&path, 1, 1, png::ColorType::Rgba, &[255, 128, 0, 128]);
        assert_eq!(load_png(&path).unwrap().pixels, [0, 64, 128, 128]);

        write_png(&path, 1, 1, png::ColorType::Rgb, &[10, 20, 30]);
        assert_eq!(load_png(&path).unwrap().pixels, [30, 20, 10, 255]);

        write_png(&path, 1, 1, png::ColorType::GrayscaleAlpha, &[200, 0]);
        assert_eq!(load_png(&path).unwrap().pixels, [0, 0, 0, 0]);
    }

    #[test]
    fn rejects_oversized_and_broken_files() {
        let dir = scratch("reject");
        let big = dir.join("big.png");
        write_png(&big, MAX_SIDE + 1, 1, png::ColorType::Grayscale, &[0]);
        assert!(matches!(load_png(&big), Err(LoadError::TooLarge { .. })));

        let junk = dir.join("junk.png");
        fs::write(&junk, b"not a png").unwrap();
        assert!(matches!(load_png(&junk), Err(LoadError::Png(..))));
    }

    #[test]
    fn decodes_from_memory_and_rejects_truncation() {
        let mut bytes = Vec::new();
        let mut enc = png::Encoder::new(&mut bytes, 1, 1);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .unwrap()
            .write_image_data(&[10, 20, 30])
            .unwrap();

        let name = Path::new("memory.png");
        let frame = decode_png(io::Cursor::new(&bytes), name).unwrap();
        assert_eq!(frame.pixels, [30, 20, 10, 255]);
        let cut = io::Cursor::new(&bytes[..bytes.len() - 20]);
        assert!(matches!(decode_png(cut, name), Err(LoadError::Png(..))));
    }

    #[test]
    fn rejects_palette_not_a_multiple_of_three() {
        // Found by the fuzzer: a 13-byte PLTE made png 0.18.1 panic.
        let bytes = include_bytes!("../../../fuzz/corpus/png_decode/seed-plte13");
        let result = decode_png(io::Cursor::new(bytes), Path::new("plte13.png"));
        assert!(matches!(result, Err(LoadError::Png(..))));
    }

    #[test]
    fn needs_idle_and_matching_sizes() {
        let dir = scratch("sizes");
        assert!(matches!(
            SpriteAvatar::open(&dir),
            Err(LoadError::MissingIdle(_))
        ));
        tagged(&dir, "idle", 1);
        write_png(
            &dir.join("talking.png"),
            3,
            3,
            png::ColorType::Rgb,
            &[0, 0, 0],
        );
        assert!(matches!(
            SpriteAvatar::open(&dir),
            Err(LoadError::SizeMismatch(_))
        ));
    }

    #[test]
    fn crop_keeps_only_the_visible_box() {
        let dir = scratch("crop");
        boxed(&dir, "inner", [2, 1, 4, 3], 9);
        let picture = Picture::crop(&load_png(&dir.join("inner.png")).unwrap());
        assert_eq!((picture.x, picture.y, picture.width), (2, 1, 3));
        assert_eq!(picture.pixels.len(), 3 * 3 * 4);

        // Visible pixels in opposite corners: the box is the whole picture.
        boxed(&dir, "edges", [0, 0, 0, 0], 9);
        let mut frame = load_png(&dir.join("edges.png")).unwrap();
        frame.pixels[(4 * 6 + 5) * 4 + 3] = 255;
        let picture = Picture::crop(&frame);
        assert_eq!((picture.x, picture.y, picture.width), (0, 0, 6));
        assert_eq!(picture.pixels, frame.pixels);

        let blank = Frame {
            width: 6,
            height: 5,
            pixels: vec![0; 6 * 5 * 4],
        };
        let picture = Picture::crop(&blank);
        assert_eq!(picture.pixels, [0; 4]);
    }

    #[test]
    fn frame_matches_the_uncropped_picture_after_every_swap() {
        let dir = scratch("compose");
        boxed(&dir, "idle", [1, 1, 3, 2], 1);
        boxed(&dir, "talking", [2, 0, 5, 3], 2);
        boxed(&dir, "sad", [0, 0, 5, 4], 3);
        boxed(&dir, "excited", [9, 9, 9, 9], 4); // nothing visible
        let uncropped = |name: &str| load_png(&dir.join(format!("{name}.png"))).unwrap();
        let mut a = SpriteAvatar::open(&dir).unwrap();
        assert_eq!(*a.frame(), uncropped("idle"));

        let steps: [(Option<AvatarState>, f32, &str); 7] = [
            (None, 0.9, "talking"),
            (Some(AvatarState::Sad), 0.9, "sad"),
            (Some(AvatarState::Excited), 0.9, "excited"),
            (None, 0.0, "excited"),
            (Some(AvatarState::Idle), 0.0, "idle"),
            (None, 0.9, "talking"),
            (None, 0.0, "idle"),
        ];
        let mut shown = "idle";
        for (state, open, expected) in steps {
            let mut changed = false;
            if let Some(state) = state {
                changed |= a.set_state(state);
            }
            changed |= a.set_lip_sync(LipSync::new(open, 0.0));
            assert_eq!(changed, expected != shown, "redraw for {expected}");
            assert_eq!(*a.frame(), uncropped(expected), "{expected}");
            shown = expected;
        }
    }

    #[test]
    fn idle_only_never_redraws() {
        let dir = scratch("idle-only");
        tagged(&dir, "idle", 1);
        let mut a = SpriteAvatar::open(&dir).unwrap();
        assert_eq!(a.capabilities(), Capabilities::default());
        assert_eq!(a.next_frame_due(), None);
        assert!(!a.advance(std::time::Duration::from_secs(1)));
        assert!(!a.set_lip_sync(LipSync::new(1.0, 0.0)));
        assert!(!a.set_state(AvatarState::Angry));
        assert_eq!(a.pixel_bytes(), 32, "one picture, one frame");
    }

    #[test]
    fn mouth_uses_hysteresis() {
        let dir = scratch("mouth");
        tagged(&dir, "idle", 1);
        tagged(&dir, "talking", 2);
        let mut a = SpriteAvatar::open(&dir).unwrap();
        assert!(a.capabilities().lip_sync && !a.capabilities().states);
        assert!(
            !a.set_lip_sync(LipSync::new(0.2, 0.0)),
            "below open threshold"
        );
        assert!(a.set_lip_sync(LipSync::new(0.35, 0.0)));
        assert_eq!(tag(&a), 2);
        assert!(
            !a.set_lip_sync(LipSync::new(0.2, 0.0)),
            "still above close threshold"
        );
        assert!(a.set_lip_sync(LipSync::new(0.1, 0.0)));
        assert_eq!(tag(&a), 1);
    }

    #[test]
    fn state_pictures_keep_their_own_face() {
        let dir = scratch("states");
        tagged(&dir, "idle", 1);
        tagged(&dir, "talking", 2);
        tagged(&dir, "sad", 3);
        tagged(&dir, "excited", 4);
        tagged(&dir, "excited-talking", 5);
        let mut a = SpriteAvatar::open(&dir).unwrap();
        assert!(a.capabilities().states);

        assert!(a.set_state(AvatarState::Sad));
        assert_eq!(tag(&a), 3);
        assert!(
            !a.set_lip_sync(LipSync::new(1.0, 0.0)),
            "sad has no open mouth"
        );

        assert!(a.set_state(AvatarState::Excited));
        assert_eq!(tag(&a), 5, "mouth is still open");
        assert!(
            a.set_state(AvatarState::Working),
            "no working.png: base pair"
        );
        assert_eq!(tag(&a), 2);
        assert!(
            !a.set_state(AvatarState::Talking),
            "same picture as Working"
        );
    }

    #[test]
    fn static_avatar_ignores_input() {
        let dir = scratch("static");
        tagged(&dir, "idle", 7);
        let mut a = StaticAvatar::open(dir.join("idle.png")).unwrap();
        assert!(!a.set_state(AvatarState::Sad));
        assert!(!a.set_lip_sync(LipSync::new(1.0, 0.0)));
        assert_eq!(tag(&a), 7);
    }
}
