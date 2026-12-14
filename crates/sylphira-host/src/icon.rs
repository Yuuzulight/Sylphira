use winit::window::WindowAttributes;

const MASCOT: &[u8] = include_bytes!("../assets/sylphira-icon.png");

#[cfg(not(target_os = "macos"))]
pub(crate) fn apply(attributes: WindowAttributes) -> WindowAttributes {
    let icon = match window_icon() {
        Ok(icon) => icon,
        Err(error) => {
            eprintln!("Could not load the Sylphira window icon: {error}");
            return attributes;
        }
    };

    #[cfg(windows)]
    let attributes = {
        use winit::platform::windows::WindowAttributesExtWindows;
        attributes.with_taskbar_icon(Some(icon.clone()))
    };

    attributes.with_window_icon(Some(icon))
}

#[cfg(not(target_os = "macos"))]
fn window_icon() -> crate::AppResult<winit::window::Icon> {
    let decoder = png::Decoder::new(std::io::Cursor::new(MASCOT));
    let mut reader = decoder.read_info()?;
    let size = reader
        .output_buffer_size()
        .ok_or("icon buffer is too large")?;
    let mut rgba = vec![0; size];
    let frame = reader.next_frame(&mut rgba)?;
    if frame.color_type != png::ColorType::Rgba || frame.bit_depth != png::BitDepth::Eight {
        return Err("expected an 8-bit RGBA icon".into());
    }
    rgba.truncate(frame.buffer_size());
    Ok(winit::window::Icon::from_rgba(
        rgba,
        frame.width,
        frame.height,
    )?)
}

#[cfg(target_os = "macos")]
pub(crate) fn apply(attributes: WindowAttributes) -> WindowAttributes {
    use objc2::ClassType;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{MainThreadMarker, NSData};

    if let Some(main_thread) = MainThreadMarker::new() {
        let bytes = NSData::with_bytes(MASCOT);
        if let Some(image) = NSImage::initWithData(NSImage::alloc(), &bytes) {
            let app = NSApplication::sharedApplication(main_thread);
            // SAFETY: Supply a valid, non-nil NSImage on the main thread.
            unsafe { app.setApplicationIconImage(Some(&image)) };
        }
    }

    attributes
}
