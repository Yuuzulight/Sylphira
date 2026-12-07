//! C ABI over Sylphira, so hosts that aren't Rust (Mana's C# launcher) can
//! use an avatar. `include/sylphira.h` is generated from this file by
//! cbindgen (see CONTRIBUTING.md); don't edit it by hand.
//!
//! Every function returns a status code and never unwinds a panic into the
//! caller. On a negative code, `sylphira_last_error` says what went wrong.

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr;
use sylphira::{Avatar, AvatarState, LipSync, LoadError, SpriteAvatar, StaticAvatar};

/// Success. `sylphira_set_*` return 1 instead when the host should redraw.
pub const SYLPHIRA_OK: i32 = 0;
/// A required pointer argument was null.
pub const SYLPHIRA_ERR_NULL: i32 = -1;
/// A path was not valid UTF-8.
pub const SYLPHIRA_ERR_UTF8: i32 = -2;
/// The avatar could not be loaded.
pub const SYLPHIRA_ERR_LOAD: i32 = -3;
/// The state number is not one of the twelve states.
pub const SYLPHIRA_ERR_STATE: i32 = -4;
/// A bug in Sylphira panicked; the call did nothing.
pub const SYLPHIRA_ERR_PANIC: i32 = -5;

/// Bit in `sylphira_capabilities`: shows something different per state.
pub const SYLPHIRA_CAP_STATES: u32 = 1;
/// Bit in `sylphira_capabilities`: moves its mouth from lip-sync input.
pub const SYLPHIRA_CAP_LIP_SYNC: u32 = 2;

/// An open avatar. Create with `sylphira_*_open`, release with
/// `sylphira_free`. Not thread-safe: use one handle from one thread at a time.
pub struct SylphiraAvatar(Box<dyn Avatar>);

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::default();
}

fn fail(code: i32, msg: impl ToString) -> i32 {
    let msg = CString::new(msg.to_string().replace('\0', "")).unwrap_or_default();
    LAST_ERROR.with(|e| *e.borrow_mut() = msg);
    code
}

/// Runs `f`, turning a panic into an error code.
fn guard<T>(on_panic: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        fail(SYLPHIRA_ERR_PANIC, "internal error (panic)");
        on_panic
    })
}

/// The message for the last negative code returned on this thread, as UTF-8.
/// Never null. Valid until the next failing call on this thread; copy it
/// right away.
#[unsafe(no_mangle)]
pub extern "C" fn sylphira_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ptr())
}

/// # Safety
/// `path` must be null or a NUL-terminated string; `out` null or writable.
unsafe fn open(
    path: *const c_char,
    out: *mut *mut SylphiraAvatar,
    load: fn(&Path) -> Result<Box<dyn Avatar>, LoadError>,
) -> i32 {
    guard(SYLPHIRA_ERR_PANIC, || {
        if out.is_null() {
            return fail(SYLPHIRA_ERR_NULL, "out is null");
        }
        // SAFETY: checked non-null above; the caller guarantees it is writable.
        unsafe { *out = ptr::null_mut() };
        if path.is_null() {
            return fail(SYLPHIRA_ERR_NULL, "path is null");
        }
        // SAFETY: non-null, and the caller guarantees NUL termination.
        let Ok(path) = unsafe { CStr::from_ptr(path) }.to_str() else {
            return fail(SYLPHIRA_ERR_UTF8, "path is not valid UTF-8");
        };
        match load(Path::new(path)) {
            Ok(avatar) => {
                // SAFETY: as above.
                unsafe { *out = Box::into_raw(Box::new(SylphiraAvatar(avatar))) };
                SYLPHIRA_OK
            }
            Err(e) => fail(SYLPHIRA_ERR_LOAD, e),
        }
    })
}

/// Opens one PNG as an avatar. On success writes the handle to `*out`; on
/// failure `*out` is null.
///
/// # Safety
/// `path` must be null or a NUL-terminated string; `out` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sylphira_static_open(
    path: *const c_char,
    out: *mut *mut SylphiraAvatar,
) -> i32 {
    // SAFETY: forwarded from this function's contract.
    unsafe { open(path, out, |p| Ok(Box::new(StaticAvatar::open(p)?))) }
}

/// Opens a folder of PNGs (`idle.png`, `talking.png`, ...) as an avatar. On
/// success writes the handle to `*out`; on failure `*out` is null.
///
/// # Safety
/// `dir` must be null or a NUL-terminated string; `out` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sylphira_sprite_open(
    dir: *const c_char,
    out: *mut *mut SylphiraAvatar,
) -> i32 {
    // SAFETY: forwarded from this function's contract.
    unsafe { open(dir, out, |p| Ok(Box::new(SpriteAvatar::open(p)?))) }
}

/// Releases an avatar. Null is allowed and does nothing. Any frame pointer
/// from this avatar is invalid afterwards.
///
/// # Safety
/// `avatar` must be null or a handle from `sylphira_*_open`, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sylphira_free(avatar: *mut SylphiraAvatar) {
    if !avatar.is_null() {
        // SAFETY: a live handle from Box::into_raw, per the contract.
        guard((), || drop(unsafe { Box::from_raw(avatar) }));
    }
}

/// What the avatar reacts to, as `SYLPHIRA_CAP_*` bits. 0 for a null handle.
///
/// # Safety
/// `avatar` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sylphira_capabilities(avatar: *const SylphiraAvatar) -> u32 {
    guard(0, || {
        // SAFETY: null checked by `as_ref`; otherwise live per the contract.
        let Some(a) = (unsafe { avatar.as_ref() }) else {
            return 0;
        };
        let c = a.0.capabilities();
        (u32::from(c.states) * SYLPHIRA_CAP_STATES)
            | (u32::from(c.lip_sync) * SYLPHIRA_CAP_LIP_SYNC)
    })
}

/// Sets the state by its number: 0 idle, 1 talking, 2 excited, 3 sad, 4 angry,
/// 5 disgusted, 6 thinking, 7 working, 8 waiting, 9 done, 10 dreaming,
/// 11 listening. Returns 1 if the host should redraw, 0 if not, or a negative
/// error code.
///
/// # Safety
/// `avatar` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sylphira_set_state(avatar: *mut SylphiraAvatar, state: u32) -> i32 {
    guard(SYLPHIRA_ERR_PANIC, || {
        // SAFETY: null checked by `as_mut`; otherwise live per the contract.
        let Some(a) = (unsafe { avatar.as_mut() }) else {
            return fail(SYLPHIRA_ERR_NULL, "avatar is null");
        };
        let Some(state) = AvatarState::ALL.get(state as usize) else {
            return fail(SYLPHIRA_ERR_STATE, format!("unknown state {state}"));
        };
        i32::from(a.0.set_state(*state))
    })
}

/// Sets the mouth: `open` 0..1, `form` -1..1 (out-of-range and NaN are
/// clamped). Returns 1 if the host should redraw, 0 if not, or a negative
/// error code.
///
/// # Safety
/// `avatar` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sylphira_set_lip_sync(
    avatar: *mut SylphiraAvatar,
    open: f32,
    form: f32,
) -> i32 {
    guard(SYLPHIRA_ERR_PANIC, || {
        // SAFETY: null checked by `as_mut`; otherwise live per the contract.
        let Some(a) = (unsafe { avatar.as_mut() }) else {
            return fail(SYLPHIRA_ERR_NULL, "avatar is null");
        };
        i32::from(a.0.set_lip_sync(LipSync::new(open, form)))
    })
}

/// The current picture: premultiplied BGRA, `stride = width * 4`, rows top to
/// bottom. Writes the size to `*width` and `*height` (either may be null) and
/// returns the pixels, or null if `avatar` is null. The pointer is owned by
/// the avatar and stays valid only until the next `sylphira_set_*` or
/// `sylphira_free` call on it; don't write through it.
///
/// # Safety
/// `avatar` must be null or a live handle; `width` and `height` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sylphira_frame(
    avatar: *const SylphiraAvatar,
    width: *mut u32,
    height: *mut u32,
) -> *const u8 {
    guard(ptr::null(), || {
        // SAFETY: null checked by `as_ref`; otherwise live per the contract.
        let Some(a) = (unsafe { avatar.as_ref() }) else {
            fail(SYLPHIRA_ERR_NULL, "avatar is null");
            return ptr::null();
        };
        let f = a.0.frame();
        // SAFETY: each is null-checked by `as_mut`; otherwise writable.
        if let Some(w) = unsafe { width.as_mut() } {
            *w = f.width;
        }
        if let Some(h) = unsafe { height.as_mut() } {
            *h = f.height;
        }
        f.pixels.as_ptr()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sylphira-ffi-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A 2x1 opaque picture with the given red value.
    fn write_png(path: &Path, red: u8) {
        let mut enc = png::Encoder::new(File::create(path).unwrap(), 2, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let px = [red, 0, 0, 255, red, 0, 0, 255];
        enc.write_header().unwrap().write_image_data(&px).unwrap();
    }

    fn c(p: &Path) -> CString {
        CString::new(p.to_str().unwrap()).unwrap()
    }

    fn last_error() -> String {
        // SAFETY: the pointer is never null and NUL-terminated.
        unsafe { CStr::from_ptr(sylphira_last_error()) }
            .to_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn static_avatar_round_trip() {
        let dir = scratch("static");
        let path = dir.join("a.png");
        write_png(&path, 200);
        let mut h = ptr::null_mut();
        // SAFETY: every handle comes from `sylphira_*_open` and is freed once;
        // other pointers are null or valid locals.
        unsafe {
            assert_eq!(sylphira_static_open(c(&path).as_ptr(), &mut h), SYLPHIRA_OK);
            assert_eq!(sylphira_capabilities(h), 0);
            assert_eq!(sylphira_set_state(h, 3), 0);
            assert_eq!(sylphira_set_lip_sync(h, 1.0, 0.0), 0);
            let (mut w, mut hh) = (0, 0);
            let px = sylphira_frame(h, &mut w, &mut hh);
            assert_eq!((w, hh), (2, 1));
            assert_eq!(
                std::slice::from_raw_parts(px, 8),
                [0, 0, 200, 255, 0, 0, 200, 255]
            );
            sylphira_free(h);
        }
    }

    #[test]
    fn sprite_avatar_reports_redraw() {
        let dir = scratch("sprite");
        write_png(&dir.join("idle.png"), 1);
        write_png(&dir.join("talking.png"), 2);
        let mut h = ptr::null_mut();
        // SAFETY: every handle comes from `sylphira_*_open` and is freed once;
        // other pointers are null or valid locals.
        unsafe {
            assert_eq!(sylphira_sprite_open(c(&dir).as_ptr(), &mut h), SYLPHIRA_OK);
            assert_eq!(sylphira_capabilities(h), SYLPHIRA_CAP_LIP_SYNC);
            assert_eq!(sylphira_set_lip_sync(h, 1.0, 0.0), 1);
            assert_eq!(sylphira_set_lip_sync(h, 1.0, 0.0), 0);
            assert_eq!(
                *sylphira_frame(h, ptr::null_mut(), ptr::null_mut()).add(2),
                2
            );
            sylphira_free(h);
        }
    }

    #[test]
    fn bad_input_gives_codes_and_messages() {
        let dir = scratch("bad");
        let mut h = ptr::null_mut();
        // SAFETY: every handle comes from `sylphira_*_open` and is freed once;
        // other pointers are null or valid locals.
        unsafe {
            assert_eq!(sylphira_static_open(ptr::null(), &mut h), SYLPHIRA_ERR_NULL);
            assert_eq!(
                sylphira_static_open(c(&dir).as_ptr(), ptr::null_mut()),
                SYLPHIRA_ERR_NULL
            );

            let missing = c(&dir.join("nope.png"));
            assert_eq!(
                sylphira_static_open(missing.as_ptr(), &mut h),
                SYLPHIRA_ERR_LOAD
            );
            assert!(h.is_null());
            assert!(last_error().contains("nope.png"));

            assert_eq!(
                sylphira_sprite_open(c(&dir).as_ptr(), &mut h),
                SYLPHIRA_ERR_LOAD
            );
            assert!(last_error().contains("idle.png"));

            let bad_utf8 = CString::new(vec![0xff, 0xfe]).unwrap();
            assert_eq!(
                sylphira_static_open(bad_utf8.as_ptr(), &mut h),
                SYLPHIRA_ERR_UTF8
            );
        }
    }

    #[test]
    fn null_handles_and_bad_states_are_safe() {
        let dir = scratch("null");
        let path = dir.join("a.png");
        write_png(&path, 9);
        let mut h = ptr::null_mut();
        // SAFETY: every handle comes from `sylphira_*_open` and is freed once;
        // other pointers are null or valid locals.
        unsafe {
            assert_eq!(sylphira_set_state(ptr::null_mut(), 0), SYLPHIRA_ERR_NULL);
            assert_eq!(
                sylphira_set_lip_sync(ptr::null_mut(), 0.0, 0.0),
                SYLPHIRA_ERR_NULL
            );
            assert_eq!(sylphira_capabilities(ptr::null()), 0);
            assert!(sylphira_frame(ptr::null(), ptr::null_mut(), ptr::null_mut()).is_null());
            sylphira_free(ptr::null_mut());

            assert_eq!(sylphira_static_open(c(&path).as_ptr(), &mut h), SYLPHIRA_OK);
            assert_eq!(sylphira_set_state(h, 12), SYLPHIRA_ERR_STATE);
            assert_eq!(sylphira_set_state(h, u32::MAX), SYLPHIRA_ERR_STATE);
            assert_eq!(sylphira_set_lip_sync(h, f32::NAN, f32::INFINITY), 0);
            sylphira_free(h);
        }
    }

    #[test]
    fn panics_become_codes() {
        assert_eq!(guard(7, || panic!("boom")), 7);
        assert_eq!(last_error(), "internal error (panic)");
    }
}
