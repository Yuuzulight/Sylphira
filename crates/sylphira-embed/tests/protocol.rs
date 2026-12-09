use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

struct Protocol {
    child: Child,
    requests: Option<ChildStdin>,
    responses: ChildStdout,
}

impl Protocol {
    fn start() -> Self {
        Self::start_with_core(None)
    }

    fn start_with_core(core: Option<&Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sylphira-embed"));
        if let Some(core) = core {
            command.env("SYLPHIRA_CUBISM_CORE_PATH", core);
        } else {
            command.env_remove("SYLPHIRA_CUBISM_CORE_PATH");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let requests = child.stdin.take();
        let responses = child.stdout.take().unwrap();
        Self {
            child,
            requests,
            responses,
        }
    }

    fn exchange(&mut self, request: Value) -> (Value, Vec<u8>) {
        self.packet(&serde_json::to_vec(&request).unwrap());
        let mut length = [0; 4];
        self.responses.read_exact(&mut length).unwrap();
        let length = u32::from_le_bytes(length) as usize;
        assert!(length <= 8192);
        let mut header = vec![0; length];
        self.responses.read_exact(&mut header).unwrap();
        let header: Value = serde_json::from_slice(&header).unwrap();
        let bytes = header["bytes"].as_u64().unwrap() as usize;
        assert!(bytes <= 640 * 640 * 4);
        let mut pixels = vec![0; bytes];
        self.responses.read_exact(&mut pixels).unwrap();
        (header, pixels)
    }

    fn packet(&mut self, packet: &[u8]) {
        let requests = self.requests.as_mut().unwrap();
        requests
            .write_all(&(packet.len() as u32).to_le_bytes())
            .unwrap();
        requests.write_all(packet).unwrap();
    }

    fn hello(&mut self) -> Value {
        self.exchange(json!({"type":"hello", "version":1})).0
    }
}

impl Drop for Protocol {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct FixtureDir(PathBuf);

impl FixtureDir {
    fn create() -> Self {
        static NEXT_ID: AtomicU32 = AtomicU32::new(0);
        let mut index = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        loop {
            let directory =
                std::env::temp_dir().join(format!("sylphira-embed-{}-{index}", std::process::id()));
            match fs::create_dir(&directory) {
                Ok(()) => return Self(directory.canonicalize().unwrap()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => index += 1,
                Err(error) => panic!("could not create fixture directory: {error}"),
            }
        }
    }

    fn png(&self, name: &str, color: [u8; 4]) -> PathBuf {
        let path = self.0.join(name);
        let mut encoder = png::Encoder::new(File::create(&path).unwrap(), 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let mut bytes = Vec::from(color);
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        writer.write_image_data(&bytes).unwrap();
        path
    }

    fn banded_png(&self, name: &str, width: u32, height: u32) -> PathBuf {
        let path = self.0.join(name);
        let mut encoder = png::Encoder::new(File::create(&path).unwrap(), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let mut bytes = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            let rgba = if y < height / 3 {
                [255, 0, 0, 255]
            } else if y < (height * 2) / 3 {
                [0, 255, 0, 255]
            } else {
                [0, 0, 255, 255]
            };
            for _ in 0..width {
                bytes.extend_from_slice(&rgba);
            }
        }
        writer.write_image_data(&bytes).unwrap();
        path
    }
}

impl Drop for FixtureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn open(format: &str, path: &Path, width: u32, height: u32) -> Value {
    json!({
        "type": "open",
        "version": 1,
        "format": format,
        "modelPath": path,
        "width": width,
        "height": height,
        "framing": "full"
    })
}

#[test]
fn static_avatar_presents_fixed_transparent_premultiplied_bgra_frames() {
    let fixtures = FixtureDir::create();
    let png = fixtures.png("one.png", [128, 64, 32, 128]);
    let mut protocol = Protocol::start();
    assert_eq!(protocol.hello()["formats"], json!(["sprite", "live2d"]));
    let (header, pixels) = protocol.exchange(open("sprite", &png, 2, 3));
    assert_eq!(
        header,
        json!({"version":1,"ok":true,"bytes":24,"width":2,"height":3})
    );
    assert_eq!(&pixels[..8], &[0; 8]);
    assert_eq!(&pixels[8..16], &[16, 32, 64, 128, 0, 0, 0, 0]);
    assert_eq!(&pixels[16..], &[0; 8]);

    let (header, pixels) = protocol.exchange(json!({"type":"update"}));
    assert_eq!(header, json!({"version":1,"ok":true,"bytes":0}));
    assert!(pixels.is_empty());

    assert_eq!(
        protocol.exchange(json!({"type":"close"})).0,
        json!({"version":1,"ok":true,"bytes":0})
    );
    assert!(protocol.child.wait().unwrap().success());
}

#[test]
fn sprite_reacts_to_state_and_lip_sync_via_the_same_session() {
    let fixtures = FixtureDir::create();
    fixtures.png("idle.png", [255, 0, 0, 255]);
    fixtures.png("talking.png", [0, 255, 0, 255]);
    fixtures.png("thinking.png", [0, 0, 255, 255]);
    let mut protocol = Protocol::start();
    protocol.hello();
    assert_eq!(
        &protocol.exchange(open("sprite", &fixtures.0, 2, 1)).1[..4],
        &[0, 0, 255, 255]
    );

    let request = json!({"type":"update","state":"thinking"});
    let (header, mut pixels) = protocol.exchange(request);
    if pixels.is_empty() {
        assert!(
            header["nextFrameMs"]
                .as_u64()
                .is_some_and(|delay| delay <= 50)
        );
        thread::sleep(Duration::from_millis(60));
        pixels = protocol.exchange(json!({"type":"update"})).1;
    }
    assert_eq!(&pixels[..4], &[255, 0, 0, 255]);

    thread::sleep(Duration::from_millis(60));
    let (_, pixels) = protocol.exchange(json!({"type":"update","state":"idle","open":1}));
    assert_eq!(&pixels[..4], &[0, 255, 0, 255]);
}

#[test]
fn protocol_rejects_invalid_order_inputs_and_unconfigured_native_core() {
    let fixtures = FixtureDir::create();
    let png = fixtures.png("one.png", [0, 0, 0, 0]);
    let live2d = fixtures.0.join("example.model3.json");
    fs::write(&live2d, "{}").unwrap();
    let mut protocol = Protocol::start();
    assert_eq!(
        protocol.exchange(open("sprite", &png, 2, 1)).0["error"],
        "hello_required"
    );
    assert_eq!(
        protocol.exchange(json!({"type":"hello","version":2})).0["error"],
        "unsupported_version"
    );
    protocol.hello();
    assert_eq!(
        protocol.exchange(open("sprite", &png, 641, 1)).0["error"],
        "invalid_dimensions"
    );
    assert_eq!(
        protocol
            .exchange(open("sprite", Path::new("relative.png"), 2, 1))
            .0["error"],
        "invalid_model_path"
    );
    let mut live2d_request = open("live2d", &live2d, 2, 1);
    live2d_request["cubismCorePath"] = json!(png);
    assert_eq!(
        protocol.exchange(live2d_request).0["error"],
        "cubism_core_unconfigured"
    );
    protocol.exchange(open("sprite", &png, 2, 1));
    assert_eq!(
        protocol.exchange(open("sprite", &png, 2, 1)).0["error"],
        "already_open"
    );
    assert_eq!(
        protocol
            .exchange(json!({"type":"update","state":"bogus"}))
            .0["error"],
        "invalid_state"
    );
    protocol.requests.take();
    assert!(protocol.child.wait().unwrap().success());
}

#[test]
fn oversized_length_prefix_terminates_without_reading_payload() {
    let mut protocol = Protocol::start();
    protocol
        .requests
        .as_mut()
        .unwrap()
        .write_all(&8193_u32.to_le_bytes())
        .unwrap();
    assert!(!protocol.child.wait().unwrap().success());
}

#[test]
fn live2d_request_cannot_override_the_configured_native_core() {
    let fixtures = FixtureDir::create();
    let core = fixtures.0.join(if cfg!(target_os = "windows") {
        "Live2DCubismCore.dll"
    } else if cfg!(target_os = "macos") {
        "libLive2DCubismCore.dylib"
    } else {
        "libLive2DCubismCore.so"
    });
    let model = fixtures.0.join("example.model3.json");
    fs::write(&core, "not a library").unwrap();
    fs::write(&model, "{}").unwrap();
    let mut protocol = Protocol::start_with_core(Some(&core));
    protocol.hello();

    let mut request = open("live2d", &model, 128, 128);
    request["cubismCorePath"] = json!(model);
    assert_eq!(
        protocol.exchange(request.clone()).0["error"],
        "cubism_core_mismatch"
    );

    request["cubismCorePath"] = json!(core);
    assert_eq!(protocol.exchange(request).0["error"], "live2d_open_failed");
}

#[test]
fn open_supports_backward_compatible_defaults_framing_and_extreme_limits() {
    let fixtures = FixtureDir::create();
    let png = fixtures.banded_png("banded.png", 30, 30);

    // Omitting framing and extremeLimits matches "full" framing.
    let mut legacy = Protocol::start();
    legacy.hello();
    let (legacy_header, legacy_pixels) = legacy.exchange(json!({
        "type": "open",
        "version": 1,
        "format": "sprite",
        "modelPath": png,
        "width": 12,
        "height": 12
    }));
    assert_eq!(legacy_header["ok"], true);

    let mut full = Protocol::start();
    full.hello();
    let (full_header, full_pixels) = full.exchange(json!({
        "type": "open",
        "version": 1,
        "format": "sprite",
        "modelPath": png,
        "width": 12,
        "height": 12,
        "framing": "full",
        "extremeLimits": true
    }));
    assert_eq!(full_header["ok"], true);
    assert_eq!(legacy_pixels, full_pixels);
    // Full frame includes bottom blue band (BGRA [255, 0, 0, 255]).
    assert_eq!(
        &full_pixels[(11 * 12) * 4..(11 * 12) * 4 + 4],
        &[255, 0, 0, 255]
    );

    // Waist crops upper 58% (red + green, no blue).
    let mut waist = Protocol::start();
    waist.hello();
    let (waist_header, waist_pixels) = waist.exchange(json!({
        "type": "open",
        "version": 1,
        "format": "sprite",
        "modelPath": png,
        "width": 12,
        "height": 12,
        "framing": "waist"
    }));
    assert_eq!(waist_header["ok"], true);
    assert_eq!(&waist_pixels[0..4], &[0, 0, 255, 255]);
    assert_eq!(
        &waist_pixels[(11 * 12) * 4..(11 * 12) * 4 + 4],
        &[0, 255, 0, 255]
    );

    // Bust crops upper 36% (no blue).
    let mut bust = Protocol::start();
    bust.hello();
    let (bust_header, bust_pixels) = bust.exchange(json!({
        "type": "open",
        "version": 1,
        "format": "sprite",
        "modelPath": png,
        "width": 12,
        "height": 12,
        "framing": "bust"
    }));
    assert_eq!(bust_header["ok"], true);
    assert_eq!(&bust_pixels[0..4], &[0, 0, 255, 255]);
    assert!(
        bust_pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| *px != [255, 0, 0, 255])
    );

    // Invalid framing variant fails parsing as invalid_request.
    let mut invalid = Protocol::start();
    invalid.hello();
    assert_eq!(
        invalid
            .exchange(json!({
                "type": "open",
                "version": 1,
                "format": "sprite",
                "modelPath": png,
                "width": 12,
                "height": 12,
                "framing": "closeup"
            }))
            .0["error"],
        "invalid_request"
    );

    // Extreme limits flag is accepted for Live2D requests and proceeds to asset loading.
    let model = fixtures.0.join("example.model3.json");
    let core = fixtures.0.join(if cfg!(target_os = "windows") {
        "Live2DCubismCore.dll"
    } else if cfg!(target_os = "macos") {
        "libLive2DCubismCore.dylib"
    } else {
        "libLive2DCubismCore.so"
    });
    fs::write(&core, "not a library").unwrap();
    fs::write(&model, "{}").unwrap();
    let mut live2d = Protocol::start_with_core(Some(&core));
    live2d.hello();
    assert_eq!(
        live2d
            .exchange(json!({
                "type": "open",
                "version": 1,
                "format": "live2d",
                "modelPath": model,
                "width": 128,
                "height": 128,
                "framing": "bust",
                "extremeLimits": true
            }))
            .0["error"],
        "live2d_open_failed"
    );
}

#[test]
#[ignore = "requires a locally licensed Cubism Core and Live2D model"]
fn renders_user_supplied_live2d_model_through_stdio() {
    let core = PathBuf::from(std::env::var_os("SYLPHIRA_CUBISM_CORE_PATH").unwrap());
    let model = PathBuf::from(std::env::var_os("SYLPHIRA_TEST_LIVE2D_MODEL").unwrap());
    let mut protocol = Protocol::start_with_core(Some(&core));
    protocol.hello();

    let (header, pixels) = protocol.exchange(open("live2d", &model, 320, 320));
    assert_eq!(header["ok"], true, "{header}");
    assert_eq!(pixels.len(), 320 * 320 * 4);
    let (rgba_pixels, remainder) = pixels.as_chunks::<4>();
    assert!(remainder.is_empty());
    assert!(rgba_pixels.iter().any(|pixel| pixel[3] > 0));

    thread::sleep(Duration::from_millis(60));
    let (header, _) = protocol.exchange(json!({"type":"update","state":"talking","open":0.75}));
    assert_eq!(header["ok"], true, "{header}");
    assert_eq!(protocol.exchange(json!({"type":"close"})).0["ok"], true);
    assert!(protocol.child.wait().unwrap().success());
}
