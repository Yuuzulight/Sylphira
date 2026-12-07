//! Sylphira: any avatar, any form, one engine.
//!
//! The engine never opens a window or a GPU device on its own. An avatar
//! hands the host a finished [`Frame`], and the host puts it on screen
//! however it likes (a layered window, a texture, a video feed).
//!
//! Avatars are event-driven: setters return `true` only when the picture
//! changed, so a host that redraws on `true` does no work while nothing moves.

mod sprite;
mod state;

#[doc(hidden)]
pub use sprite::decode_png;
pub use sprite::{LoadError, MAX_SIDE, SpriteAvatar, StaticAvatar};
pub use state::{Arbiter, AvatarState, LipSync};

/// One finished picture: premultiplied BGRA, 8 bits per channel, rows top to
/// bottom with no padding (`stride == width * 4`). This is the layout Windows
/// layered windows and most compositors take as-is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// What an avatar can react to, so a host can skip work it would waste, such
/// as analysing speech audio for an avatar that has no moving mouth.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// Shows something different for at least one [`AvatarState`].
    pub states: bool,
    /// Moves its mouth from [`LipSync`] input.
    pub lip_sync: bool,
}

/// An avatar of any format.
pub trait Avatar {
    fn capabilities(&self) -> Capabilities;

    /// Returns true when the frame changed and the host should redraw.
    fn set_state(&mut self, state: AvatarState) -> bool;

    /// Returns true when the frame changed and the host should redraw.
    fn set_lip_sync(&mut self, lip: LipSync) -> bool;

    /// The current picture. Borrowed, never copied.
    fn frame(&self) -> &Frame;
}
