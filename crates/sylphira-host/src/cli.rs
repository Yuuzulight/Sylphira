use std::ffi::OsString;
use std::net::IpAddr;
use std::path::PathBuf;

use wgpu::CompositeAlphaMode;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunMode {
    Windowed,
    HeadlessBenchmark {
        frames: usize,
        out_json: Option<PathBuf>,
    },
    DumpSequence {
        dir: PathBuf,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostOptions {
    pub core_path: PathBuf,
    pub model_path: PathBuf,
    pub transparent: bool,
    pub borderless: bool,
    pub always_on_top: bool,
    pub width: u32,
    pub height: u32,
    pub chroma_key: Option<[u8; 3]>,
    pub caption: String,
    pub motion_path: Option<PathBuf>,
    pub trigger_motion: Option<String>,
    pub expression: Option<String>,
    pub vtube_config: Option<PathBuf>,
    pub use_physics: bool,
    pub use_breath: bool,
    pub follow_cursor: bool,
    pub extreme_limits: bool,
    pub max_textures: Option<usize>,
    pub max_texture_mb: Option<usize>,
    pub msaa_samples: u32,
    pub vmc_udp: Option<u16>,
    pub ifacialmocap_udp: Option<u16>,
    pub json_udp: Option<u16>,
    pub bind_addr: IpAddr,
    pub mode: RunMode,
}

impl HostOptions {
    pub fn is_vrm(&self) -> bool {
        has_vrm_suffix(&self.model_path)
    }
}

fn has_vrm_suffix(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.to_ascii_lowercase().ends_with(".vrm"))
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseOutcome {
    Help,
    Run(Box<HostOptions>),
}

pub fn usage() -> &'static str {
    "usage: sylphira-host CORE MODEL.model3.json [OPTIONS]
       sylphira-host --model MODEL.vrm [OPTIONS]

Model Inputs:
  --model PATH               Model path (.vrm or .model3.json)
  --core PATH                Cubism Core shared library (Live2D only)

Window & OBS Presentation:
  --transparent              Transparent desktop/OBS window
  --borderless               Frameless window (drag empty area to move)
  --always-on-top            Keep host window above other windows
  --size WxH                 Render/window dimensions (default 1280x720)
  --chroma-key R,G,B         Solid chroma-key background color (0..255)
  --caption TEXT             Window title text

Tracking & Animation:
  --motion FILE              Load a custom .motion3.json file as idle/primary
  --trigger-motion GROUP     Motion group triggered on Enter or hit-test fallback
  --expression NAME          Activate named expression from model manifest
  --vtube-config FILE        Load explicit VTube Studio .vtube.json configuration
  --no-physics               Disable physics simulation
  --no-breath                Disable procedural breathing
  --follow-cursor            Drive look-at gaze/head follow from window cursor
  --vmc-udp PORT             Listen for OSC/VMC UDP packets on PORT
  --ifacialmocap-udp PORT    Listen for iFacialMocap UDP packets on PORT
  --json-udp PORT            Listen for JSON tracking UDP packets on PORT
  --bind ADDR                Bind address for UDP listeners (default 127.0.0.1)

Model Limits & Rendering:
  --extreme-limits           Use elevated LoadLimits::extreme() asset caps
  --max-textures N           Override maximum atlas count (>= 1)
  --max-texture-mb N         Override decoded atlas memory cap in MiB (>= 1)
  --msaa <1|4>               GPU MSAA sample count (default 1)

Headless Qualification & Benchmarks:
  --headless-benchmark N     Run N headless GPU frames and report p50/p95/p99/RSS
  --out-json PATH            Write benchmark metrics JSON to PATH
  --dump-sequence DIR        Render 7 showcase pose PNGs into DIR
  -h, --help                 Show this help message"
}

pub fn parse_args<I>(args: I) -> Result<ParseOutcome, String>
where
    I: IntoIterator<Item = OsString>,
{
    let mut iter = args.into_iter().peekable();
    if iter.peek().is_none() {
        return Err(usage().to_owned());
    }

    let mut positionals: Vec<OsString> = Vec::new();
    let mut explicit_core: Option<PathBuf> = None;
    let mut explicit_model: Option<PathBuf> = None;
    let mut transparent = false;
    let mut borderless = false;
    let mut always_on_top = false;
    let mut width = 1280_u32;
    let mut height = 720_u32;
    let mut chroma_key: Option<[u8; 3]> = None;
    let mut explicit_caption: Option<String> = None;
    let mut motion_path: Option<PathBuf> = None;
    let mut trigger_motion: Option<String> = None;
    let mut expression: Option<String> = None;
    let mut vtube_config: Option<PathBuf> = None;
    let mut use_physics = true;
    let mut use_breath = true;
    let mut follow_cursor = false;
    let mut extreme_limits = false;
    let mut max_textures: Option<usize> = None;
    let mut max_texture_mb: Option<usize> = None;
    let mut msaa_samples: u32 = 1;
    let mut vmc_udp: Option<u16> = None;
    let mut ifacialmocap_udp: Option<u16> = None;
    let mut json_udp: Option<u16> = None;
    let mut bind_addr: IpAddr = "127.0.0.1".parse().expect("valid loopback IP");
    let mut benchmark_frames: Option<usize> = None;
    let mut out_json: Option<PathBuf> = None;
    let mut dump_dir: Option<PathBuf> = None;

    while let Some(arg) = iter.next() {
        let Some(arg_str) = arg.to_str() else {
            if !arg.is_empty() {
                positionals.push(arg);
                continue;
            }
            return Err("CLI argument is not valid UTF-8".to_owned());
        };
        match arg_str {
            "-h" | "--help" => return Ok(ParseOutcome::Help),
            "--model" => {
                let val = next_os(&mut iter, "--model")?;
                explicit_model = Some(PathBuf::from(val));
            }
            "--core" => {
                let val = next_os(&mut iter, "--core")?;
                explicit_core = Some(PathBuf::from(val));
            }
            "--transparent" => transparent = true,
            "--borderless" => borderless = true,
            "--always-on-top" => always_on_top = true,
            "--no-physics" => use_physics = false,
            "--no-breath" => use_breath = false,
            "--follow-cursor" => follow_cursor = true,
            "--extreme-limits" => extreme_limits = true,
            "--size" => {
                let val = next_str(&mut iter, "--size")?;
                let (w, h) = parse_size(&val)?;
                width = w;
                height = h;
            }
            "--chroma-key" => {
                let val = next_str(&mut iter, "--chroma-key")?;
                chroma_key = Some(parse_rgb(&val)?);
            }
            "--caption" => {
                explicit_caption = Some(next_str(&mut iter, "--caption")?);
            }
            "--motion" => {
                let val = next_os(&mut iter, "--motion")?;
                motion_path = Some(PathBuf::from(val));
            }
            "--trigger-motion" => {
                trigger_motion = Some(next_str(&mut iter, "--trigger-motion")?);
            }
            "--expression" => {
                expression = Some(next_str(&mut iter, "--expression")?);
            }
            "--vtube-config" => {
                let val = next_os(&mut iter, "--vtube-config")?;
                vtube_config = Some(PathBuf::from(val));
            }
            "--max-textures" => {
                let val = next_str(&mut iter, "--max-textures")?;
                let count = val
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-textures count '{val}'"))?;
                if count == 0 {
                    return Err("--max-textures must be at least 1".to_owned());
                }
                max_textures = Some(count);
            }
            "--max-texture-mb" => {
                let val = next_str(&mut iter, "--max-texture-mb")?;
                let mb = val
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --max-texture-mb value '{val}'"))?;
                if mb == 0 {
                    return Err("--max-texture-mb must be at least 1".to_owned());
                }
                max_texture_mb = Some(mb);
            }
            "--msaa" => {
                let val = next_str(&mut iter, "--msaa")?;
                let samples = val
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --msaa value '{val}', expected 1 or 4"))?;
                if samples != 1 && samples != 4 {
                    return Err("--msaa must be 1 or 4".to_owned());
                }
                msaa_samples = samples;
            }
            "--vmc-udp" => {
                let val = next_str(&mut iter, "--vmc-udp")?;
                vmc_udp = Some(parse_port(&val, "--vmc-udp")?);
            }
            "--ifacialmocap-udp" => {
                let val = next_str(&mut iter, "--ifacialmocap-udp")?;
                ifacialmocap_udp = Some(parse_port(&val, "--ifacialmocap-udp")?);
            }
            "--json-udp" => {
                let val = next_str(&mut iter, "--json-udp")?;
                json_udp = Some(parse_port(&val, "--json-udp")?);
            }
            "--bind" => {
                let val = next_str(&mut iter, "--bind")?;
                bind_addr = val
                    .parse::<IpAddr>()
                    .map_err(|e| format!("invalid --bind address '{val}': {e}"))?;
            }
            "--headless-benchmark" => {
                let val = next_str(&mut iter, "--headless-benchmark")?;
                let n = val
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --headless-benchmark count '{val}': {e}"))?;
                if !(1..=100_000).contains(&n) {
                    return Err("--headless-benchmark frame count must be in 1..=100000".to_owned());
                }
                benchmark_frames = Some(n);
            }
            "--out-json" => {
                let val = next_os(&mut iter, "--out-json")?;
                out_json = Some(PathBuf::from(val));
            }
            "--dump-sequence" => {
                let val = next_os(&mut iter, "--dump-sequence")?;
                dump_dir = Some(PathBuf::from(val));
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option '{other}'\n\n{}", usage()));
            }
            _ => {
                positionals.push(arg);
            }
        }
    }

    let (core_path, model_path) = match (explicit_core, explicit_model, positionals.len()) {
        (None, Some(model), 0) if has_vrm_suffix(&model) => (PathBuf::new(), model),
        (Some(core), Some(model), 0) if !has_vrm_suffix(&model) => (core, model),
        (Some(_), Some(model), 0) if has_vrm_suffix(&model) => {
            return Err("--core cannot be used with a .vrm model".to_owned());
        }
        (None, None, 1) => {
            let model = PathBuf::from(&positionals[0]);
            if has_vrm_suffix(&model) {
                (PathBuf::new(), model)
            } else {
                return Err(usage().to_owned());
            }
        }
        (None, None, 2) => (
            PathBuf::from(&positionals[0]),
            PathBuf::from(&positionals[1]),
        ),
        _ => return Err(usage().to_owned()),
    };

    let caption = explicit_caption.unwrap_or_else(|| {
        if has_vrm_suffix(&model_path) {
            String::from("Sylphira VRM Host")
        } else {
            String::from("Sylphira Live2D Host")
        }
    });

    if transparent && chroma_key.is_some() {
        return Err("--transparent and --chroma-key cannot be combined".to_owned());
    }
    if benchmark_frames.is_some() && dump_dir.is_some() {
        return Err("--headless-benchmark and --dump-sequence cannot be combined".to_owned());
    }
    if out_json.is_some() && benchmark_frames.is_none() {
        return Err("--out-json requires --headless-benchmark".to_owned());
    }

    let mode = if let Some(frames) = benchmark_frames {
        RunMode::HeadlessBenchmark { frames, out_json }
    } else if let Some(dir) = dump_dir {
        RunMode::DumpSequence { dir }
    } else {
        RunMode::Windowed
    };

    Ok(ParseOutcome::Run(Box::new(HostOptions {
        core_path,
        model_path,
        transparent,
        borderless,
        always_on_top,
        width,
        height,
        chroma_key,
        caption,
        motion_path,
        trigger_motion,
        expression,
        vtube_config,
        use_physics,
        use_breath,
        follow_cursor,
        extreme_limits,
        max_textures,
        max_texture_mb,
        msaa_samples,
        vmc_udp,
        ifacialmocap_udp,
        json_udp,
        bind_addr,
        mode,
    })))
}

fn next_os<I: Iterator<Item = OsString>>(iter: &mut I, flag: &str) -> Result<OsString, String> {
    iter.next()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn next_str<I: Iterator<Item = OsString>>(iter: &mut I, flag: &str) -> Result<String, String> {
    let os = next_os(iter, flag)?;
    os.into_string()
        .map_err(|_| format!("value for {flag} is not valid UTF-8"))
}

pub fn parse_size(raw: &str) -> Result<(u32, u32), String> {
    let (w_str, h_str) = raw
        .split_once(['x', 'X'])
        .ok_or_else(|| format!("invalid --size '{raw}', expected WxH (e.g. 1280x720)"))?;
    let w: u32 = w_str
        .trim()
        .parse()
        .map_err(|_| format!("invalid width in --size '{raw}'"))?;
    let h: u32 = h_str
        .trim()
        .parse()
        .map_err(|_| format!("invalid height in --size '{raw}'"))?;
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
        return Err("--size dimensions must be in 1..=4096".to_owned());
    }
    Ok((w, h))
}

pub fn parse_rgb(raw: &str) -> Result<[u8; 3], String> {
    let parts: Vec<&str> = raw.split(',').collect();
    if parts.len() != 3 {
        return Err(format!(
            "invalid --chroma-key '{raw}', expected R,G,B (e.g. 0,255,0)"
        ));
    }
    let mut out = [0_u8; 3];
    for (idx, part) in parts.iter().enumerate() {
        out[idx] = part
            .trim()
            .parse::<u8>()
            .map_err(|_| format!("invalid channel in --chroma-key '{raw}', expected 0..=255"))?;
    }
    Ok(out)
}

fn parse_port(raw: &str, flag: &str) -> Result<u16, String> {
    let port: u16 = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid port '{raw}' for {flag}"))?;
    if port == 0 {
        return Err(format!("port for {flag} must be in 1..=65535"));
    }
    Ok(port)
}

/// Selects the best swapchain [`CompositeAlphaMode`] given surface capabilities.
pub fn select_alpha_mode(
    supported: &[CompositeAlphaMode],
    transparent: bool,
) -> CompositeAlphaMode {
    if transparent {
        for preferred in [
            CompositeAlphaMode::PreMultiplied,
            CompositeAlphaMode::PostMultiplied,
            CompositeAlphaMode::Inherit,
            CompositeAlphaMode::Opaque,
        ] {
            if supported.contains(&preferred) {
                return preferred;
            }
        }
    } else if supported.contains(&CompositeAlphaMode::Opaque) {
        return CompositeAlphaMode::Opaque;
    }
    supported
        .first()
        .copied()
        .unwrap_or(CompositeAlphaMode::Opaque)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_window_tracking_and_benchmark_flags() {
        let parsed = parse_args(os(&[
            "Core.dll",
            "Model.model3.json",
            "--transparent",
            "--borderless",
            "--always-on-top",
            "--size",
            "1920x1080",
            "--caption",
            "OBS Avatar",
            "--trigger-motion",
            "Tap",
            "--expression",
            "Happy",
            "--no-physics",
            "--no-breath",
            "--follow-cursor",
            "--vmc-udp",
            "39539",
            "--ifacialmocap-udp",
            "49983",
            "--json-udp",
            "49990",
            "--bind",
            "0.0.0.0",
        ]))
        .unwrap();

        let ParseOutcome::Run(opts) = parsed else {
            panic!("expected Run outcome");
        };
        assert_eq!(opts.core_path, PathBuf::from("Core.dll"));
        assert_eq!(opts.model_path, PathBuf::from("Model.model3.json"));
        assert!(opts.transparent);
        assert!(opts.borderless);
        assert!(opts.always_on_top);
        assert_eq!((opts.width, opts.height), (1920, 1080));
        assert_eq!(opts.caption, "OBS Avatar");
        assert_eq!(opts.trigger_motion.as_deref(), Some("Tap"));
        assert_eq!(opts.expression.as_deref(), Some("Happy"));
        assert!(!opts.use_physics);
        assert!(!opts.use_breath);
        assert!(opts.follow_cursor);
        assert_eq!(opts.vmc_udp, Some(39539));
        assert_eq!(opts.ifacialmocap_udp, Some(49983));
        assert_eq!(opts.json_udp, Some(49990));
        assert_eq!(opts.bind_addr, "0.0.0.0".parse::<IpAddr>().unwrap());
        assert_eq!(opts.mode, RunMode::Windowed);

        let bench = parse_args(os(&[
            "Core.dll",
            "Model.model3.json",
            "--headless-benchmark",
            "300",
            "--size",
            "1280x720",
            "--out-json",
            "bench.json",
        ]))
        .unwrap();
        assert_eq!(
            bench,
            ParseOutcome::Run(Box::new(HostOptions {
                core_path: PathBuf::from("Core.dll"),
                model_path: PathBuf::from("Model.model3.json"),
                transparent: false,
                borderless: false,
                always_on_top: false,
                width: 1280,
                height: 720,
                chroma_key: None,
                caption: "Sylphira Live2D Host".to_owned(),
                motion_path: None,
                trigger_motion: None,
                expression: None,
                vtube_config: None,
                use_physics: true,
                use_breath: true,
                follow_cursor: false,
                extreme_limits: false,
                max_textures: None,
                max_texture_mb: None,
                msaa_samples: 1,
                vmc_udp: None,
                ifacialmocap_udp: None,
                json_udp: None,
                bind_addr: "127.0.0.1".parse().unwrap(),
                mode: RunMode::HeadlessBenchmark {
                    frames: 300,
                    out_json: Some(PathBuf::from("bench.json")),
                },
            }))
        );

        let dump = parse_args(os(&[
            "Core.dll",
            "Model.model3.json",
            "--dump-sequence",
            "out_dir",
            "--chroma-key",
            "0,255,0",
        ]))
        .unwrap();
        let ParseOutcome::Run(dump_opts) = dump else {
            panic!("expected Run outcome");
        };
        assert_eq!(
            dump_opts.mode,
            RunMode::DumpSequence {
                dir: PathBuf::from("out_dir")
            }
        );
        assert_eq!(dump_opts.chroma_key, Some([0, 255, 0]));
    }

    #[test]
    fn parses_size_color_and_rejects_invalid_combinations() {
        assert_eq!(parse_size("800x600"), Ok((800, 600)));
        assert_eq!(parse_size("1920X1080"), Ok((1920, 1080)));
        assert!(parse_size("0x720").is_err());
        assert!(parse_size("5000x720").is_err());
        assert!(parse_size("1280").is_err());

        assert_eq!(parse_rgb("0, 255, 128"), Ok([0, 255, 128]));
        assert!(parse_rgb("256,0,0").is_err());
        assert!(parse_rgb("0,255").is_err());

        assert!(
            parse_args(os(&[
                "Core.dll",
                "Model.model3.json",
                "--transparent",
                "--chroma-key",
                "0,255,0",
            ]))
            .is_err()
        );
        assert!(
            parse_args(os(&[
                "Core.dll",
                "Model.model3.json",
                "--out-json",
                "out.json",
            ]))
            .is_err()
        );
        assert!(parse_args(os(&["Core.dll", "Model.model3.json", "--vmc-udp", "0",])).is_err());
        assert_eq!(parse_args(os(&["--help"])), Ok(ParseOutcome::Help));

        let extreme = parse_args(os(&[
            "Core.dll",
            "Model.model3.json",
            "--vtube-config",
            "model.vtube.json",
            "--extreme-limits",
            "--max-textures",
            "48",
            "--max-texture-mb",
            "1536",
            "--msaa",
            "4",
        ]))
        .unwrap();
        let ParseOutcome::Run(ext_opts) = extreme else {
            panic!("expected Run outcome");
        };
        assert_eq!(
            ext_opts.vtube_config.as_deref(),
            Some(Path::new("model.vtube.json"))
        );
        assert!(ext_opts.extreme_limits);
        assert_eq!(ext_opts.max_textures, Some(48));
        assert_eq!(ext_opts.max_texture_mb, Some(1536));
        assert_eq!(ext_opts.msaa_samples, 4);

        assert!(parse_args(os(&["Core.dll", "Model.model3.json", "--msaa", "2"])).is_err());
        assert!(
            parse_args(os(&[
                "Core.dll",
                "Model.model3.json",
                "--max-textures",
                "0"
            ]))
            .is_err()
        );

        let vrm = parse_args(os(&[
            "--model",
            "avatar.vrm",
            "--transparent",
            "--msaa",
            "4",
            "--headless-benchmark",
            "60",
        ]))
        .unwrap();
        let ParseOutcome::Run(vrm_opts) = vrm else {
            panic!("expected Run outcome for VRM");
        };
        assert!(vrm_opts.is_vrm());
        assert_eq!(vrm_opts.model_path, PathBuf::from("avatar.vrm"));
        assert!(vrm_opts.core_path.as_os_str().is_empty());
        assert!(vrm_opts.transparent);
        assert_eq!(vrm_opts.msaa_samples, 4);
        assert!(parse_args(os(&["--model", "avatar.vrm", "--core", "Core.dll"])).is_err());
    }

    #[test]
    fn selects_expected_composite_alpha_mode() {
        assert_eq!(
            select_alpha_mode(
                &[
                    CompositeAlphaMode::Opaque,
                    CompositeAlphaMode::PostMultiplied,
                    CompositeAlphaMode::PreMultiplied,
                ],
                true
            ),
            CompositeAlphaMode::PreMultiplied
        );
        assert_eq!(
            select_alpha_mode(
                &[
                    CompositeAlphaMode::Opaque,
                    CompositeAlphaMode::PostMultiplied
                ],
                true
            ),
            CompositeAlphaMode::PostMultiplied
        );
        assert_eq!(
            select_alpha_mode(
                &[CompositeAlphaMode::Opaque, CompositeAlphaMode::Inherit],
                true
            ),
            CompositeAlphaMode::Inherit
        );
        assert_eq!(
            select_alpha_mode(
                &[
                    CompositeAlphaMode::PreMultiplied,
                    CompositeAlphaMode::Opaque,
                ],
                false
            ),
            CompositeAlphaMode::Opaque
        );
    }
}
