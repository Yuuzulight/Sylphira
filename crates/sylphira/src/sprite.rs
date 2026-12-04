//! Picture avatars: a single image, or a set of PNGs that swap with the
//! state and the mouth (the PNGTuber style). Pure CPU: images are decoded
//! once at load and every later change is an index swap, so no GPU device,
//! no per-frame drawing and no copying.

use std::fmt;
use std::fs::File;
use std::io::{self, BufReader};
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
    let png_err = |e| LoadError::Png(path.into(), e);
    let mut decoder = png::Decoder::new(BufReader::new(file));
    // Palette, 16-bit and low-bit images all come out as 8-bit channels.
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(png_err)?;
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
#[derive(Debug)]
pub struct SpriteAvatar {
    frames: Vec<Frame>,
    /// Per state, indexes into `frames`: (mouth closed, mouth open).
    table: [(usize, usize); AvatarState::ALL.len()],
    state: AvatarState,
    mouth_open: bool,
    caps: Capabilities,
}

impl SpriteAvatar {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, LoadError> {
        let dir = dir.as_ref();
        let mut frames: Vec<Frame> = Vec::new();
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
            if let Some(first) = frames.first()
                && (first.width, first.height) != (frame.width, frame.height)
            {
                return Err(LoadError::SizeMismatch(path));
            }
            frames.push(frame);
            Ok(Some(frames.len() - 1))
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
        Ok(Self {
            frames,
            table,
            state: AvatarState::Idle,
            mouth_open: false,
            caps,
        })
    }

    /// Bytes held by decoded pictures: the avatar's whole pixel memory.
    pub fn pixel_bytes(&self) -> usize {
        self.frames.iter().map(|f| f.pixels.len()).sum()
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
        let before = self.current();
        self.state = state;
        self.current() != before
    }

    fn set_lip_sync(&mut self, lip: LipSync) -> bool {
        let open = if self.mouth_open {
            lip.open > CLOSE_AT
        } else {
            lip.open >= OPEN_AT
        };
        let before = self.current();
        self.mouth_open = open;
        self.current() != before
    }

    fn frame(&self) -> &Frame {
        &self.frames[self.current()]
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
    fn idle_only_never_redraws() {
        let dir = scratch("idle-only");
        tagged(&dir, "idle", 1);
        let mut a = SpriteAvatar::open(&dir).unwrap();
        assert_eq!(a.capabilities(), Capabilities::default());
        assert_eq!(a.next_frame_due(), None);
        assert!(!a.advance(std::time::Duration::from_secs(1)));
        assert!(!a.set_lip_sync(LipSync::new(1.0, 0.0)));
        assert!(!a.set_state(AvatarState::Angry));
        assert_eq!(a.pixel_bytes(), 16);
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
