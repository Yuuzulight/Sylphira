//! VTube Studio `.vtube.json` configuration parsing, safe asset discovery,
//! parameter remapping, physics scaling, and hotkey binding helpers.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{
    Error, MAX_METADATA_BYTES, Result, animation, model_asset, normalize_relative_path,
    read_bounded,
};

const MAX_DISCOVERY_ENTRIES: usize = 256;
const MAX_SCAN_DEPTH: usize = 4;
const MAX_SCAN_ENTRIES: usize = 1024;

fn default_true() -> bool {
    true
}

fn default_physics_strength() -> f32 {
    50.0
}

/// Top-level VTube Studio `.vtube.json` model configuration.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct VtubeConfig {
    pub version: Option<u32>,
    pub name: String,
    #[serde(rename = "ModelID")]
    pub model_id: String,
    pub file_references: VtubeFileReferences,
    pub physics_settings: VtubePhysicsSettings,
    pub parameter_settings: Vec<VtubeParameterMapping>,
    pub hotkeys: Vec<VtubeHotkey>,
}

/// Asset references declared inside a `.vtube.json` file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct VtubeFileReferences {
    pub model: String,
    pub idle_animation: String,
    pub idle_animation_when_tracking_lost: String,
}

/// Physics strength and wind settings from `.vtube.json`.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct VtubePhysicsSettings {
    #[serde(rename = "Use", default = "default_true")]
    pub use_physics: bool,
    #[serde(default = "default_physics_strength")]
    pub physics_strength: f32,
    pub wind_strength: f32,
}

impl Default for VtubePhysicsSettings {
    fn default() -> Self {
        Self {
            use_physics: true,
            physics_strength: default_physics_strength(),
            wind_strength: 0.0,
        }
    }
}

impl VtubePhysicsSettings {
    /// Returns the normalized physics displacement scale (`1.0` at VTS default `50`).
    pub fn physics_strength_scale(&self) -> f32 {
        if self.physics_strength.is_finite() {
            self.physics_strength.clamp(0.0, 100.0) / 50.0
        } else {
            1.0
        }
    }

    /// Returns the normalized wind strength in `[0.0, 1.0]`.
    pub fn wind_strength_normalized(&self) -> f32 {
        if self.wind_strength.is_finite() {
            self.wind_strength.clamp(0.0, 100.0) / 100.0
        } else {
            0.0
        }
    }
}

/// Single VTube Studio tracking-to-Live2D parameter mapping entry.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct VtubeParameterMapping {
    pub name: String,
    pub input: String,
    pub input_range_lower: f32,
    pub input_range_upper: f32,
    pub output_range_lower: f32,
    pub output_range_upper: f32,
    pub clamp_input: bool,
    pub clamp_output: bool,
    pub use_blinking: bool,
    pub use_breathing: bool,
    #[serde(rename = "OutputLive2D")]
    pub output_live2d: String,
    pub smoothing: f32,
}

impl VtubeParameterMapping {
    /// Linearly remaps `raw_input` from `[input_range_lower, input_range_upper]`
    /// to `[output_range_lower, output_range_upper]`, honoring clamp flags and
    /// inverted output ranges while guarding zero-span inputs.
    pub fn map_value(&self, raw_input: f32) -> f32 {
        if !self.input_range_lower.is_finite()
            || !self.input_range_upper.is_finite()
            || !self.output_range_lower.is_finite()
            || !self.output_range_upper.is_finite()
        {
            return 0.0;
        }
        let fallback = self.output_range_lower;
        if !raw_input.is_finite() {
            return fallback;
        }
        let x = if self.clamp_input {
            let (lo, hi) = ordered_bounds(self.input_range_lower, self.input_range_upper);
            raw_input.clamp(lo, hi)
        } else {
            raw_input
        };
        let span = self.input_range_upper - self.input_range_lower;
        let out = if span.abs() <= f32::EPSILON {
            self.output_range_lower
        } else {
            let t = (x - self.input_range_lower) / span;
            self.output_range_lower + t * (self.output_range_upper - self.output_range_lower)
        };
        if !out.is_finite() {
            return fallback;
        }
        if self.clamp_output {
            let (lo, hi) = ordered_bounds(self.output_range_lower, self.output_range_upper);
            out.clamp(lo, hi)
        } else {
            out
        }
    }
}

fn ordered_bounds(a: f32, b: f32) -> (f32, f32) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Supported VTube Studio hotkey actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VtubeHotkeyAction {
    ToggleExpression,
    TriggerAnimation,
    RemoveAllExpressions,
    Other(String),
}

impl Default for VtubeHotkeyAction {
    fn default() -> Self {
        Self::Other(String::new())
    }
}

impl From<String> for VtubeHotkeyAction {
    fn from(value: String) -> Self {
        match value.as_str() {
            "ToggleExpression" => Self::ToggleExpression,
            "TriggerAnimation" => Self::TriggerAnimation,
            "RemoveAllExpressions" => Self::RemoveAllExpressions,
            _ => Self::Other(value),
        }
    }
}

impl<'de> Deserialize<'de> for VtubeHotkeyAction {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::from(raw))
    }
}

/// Hotkey entry declared inside `.vtube.json`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct VtubeHotkey {
    #[serde(rename = "HotkeyID")]
    pub hotkey_id: String,
    pub name: String,
    pub action: VtubeHotkeyAction,
    pub file: String,
    #[serde(default = "default_true")]
    pub is_active: bool,
    pub fade_seconds_amount: f32,
    pub stops_on_last_frame: bool,
}

impl Default for VtubeHotkey {
    fn default() -> Self {
        Self {
            hotkey_id: String::new(),
            name: String::new(),
            action: VtubeHotkeyAction::default(),
            file: String::new(),
            is_active: true,
            fade_seconds_amount: 0.0,
            stops_on_last_frame: false,
        }
    }
}

impl VtubeConfig {
    /// Reads and strictly parses a `.vtube.json` file with UTF-8 BOM handling.
    pub fn open(path: &Path) -> Result<Self> {
        let bytes = read_bounded(path, MAX_METADATA_BYTES)?;
        Self::parse(&bytes)
    }

    /// Parses `.vtube.json` bytes, handling an optional UTF-8 BOM.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        animation::parse_json(bytes)
    }

    /// Discovers and loads the matching `.vtube.json` inside `model_folder` for
    /// `model_filename` (for example `"hiyori_pro_t11.model3.json"`).
    ///
    /// Returns `Ok(None)` if no matching configuration exists. Unparseable
    /// files encountered during auto-discovery are ignored.
    pub fn discover_for_model(model_folder: &Path, model_filename: &str) -> Result<Option<Self>> {
        if model_filename.trim().is_empty() {
            return Ok(None);
        }
        let target_name = Path::new(model_filename)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(model_filename);
        let stem = strip_model3_suffix(target_name);
        let preferred = model_folder.join(format!("{stem}.vtube.json"));
        if preferred.is_file()
            && let Ok(cfg) = Self::open(&preferred)
            && cfg.matches_model_filename(target_name)
        {
            return Ok(Some(cfg));
        }

        let entries = match fs::read_dir(model_folder) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };

        let mut candidates = Vec::new();
        for entry in entries.take(MAX_DISCOVERY_ENTRIES) {
            let Ok(entry) = entry else {
                continue;
            };
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if ends_with_ignore_ascii_case(name, ".vtube.json") && path.is_file() {
                candidates.push(path);
            }
        }
        candidates.sort();

        for path in candidates {
            if let Ok(cfg) = Self::open(&path)
                && cfg.matches_model_filename(target_name)
            {
                return Ok(Some(cfg));
            }
        }
        Ok(None)
    }

    fn matches_model_filename(&self, target_filename: &str) -> bool {
        let declared = self.file_references.model.trim();
        if declared.is_empty() {
            return true;
        }
        let normalized = declared.replace('\\', "/");
        let declared_name = Path::new(&normalized)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(declared);
        declared_name.to_lowercase() == target_filename.to_lowercase()
    }
}

fn strip_model3_suffix(filename: &str) -> &str {
    let lower = filename.to_ascii_lowercase();
    if lower.ends_with(".model3.json") {
        &filename[..filename.len() - ".model3.json".len()]
    } else if let Some((stem, _)) = filename.rsplit_once('.') {
        stem
    } else {
        filename
    }
}

fn ends_with_ignore_ascii_case(haystack: &str, suffix: &str) -> bool {
    haystack.len() >= suffix.len()
        && haystack[haystack.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

/// Safely resolves a `.vtube.json` relative path or bare filename inside `root`.
///
/// Rejects path traversal (`..`), absolute paths, drive prefixes, NUL bytes,
/// and symlinks escaping `root`. When the direct relative lookup does not
/// exist, scans `root` up to depth `4` and `1024` entries for a
/// case-insensitive filename match.
pub fn resolve_vtube_asset(root: &Path, relative_or_name: &str) -> Result<Option<PathBuf>> {
    if relative_or_name.trim().is_empty() {
        return Ok(None);
    }
    let normalized = normalize_relative_path(relative_or_name)?;
    let canonical_root = fs::canonicalize(root)?;

    match model_asset(&canonical_root, relative_or_name) {
        Ok(path) => {
            if path.is_file() {
                return Ok(Some(path));
            }
        }
        Err(Error::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    let Some(target_file) = normalized.file_name().and_then(|s| s.to_str()) else {
        return Ok(None);
    };
    let target_lower = target_file.to_lowercase();

    let mut queue = VecDeque::from([(canonical_root.clone(), 0usize)]);
    let mut visited = 0usize;

    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<_> = entries.filter_map(std::result::Result::ok).collect();
        children.sort_by_key(|entry| entry.file_name());

        for entry in children {
            visited += 1;
            if visited > MAX_SCAN_ENTRIES {
                return Ok(None);
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let entry_path = entry.path();
            if file_type.is_symlink() {
                let canonical = fs::canonicalize(&entry_path)?;
                if !canonical.starts_with(&canonical_root) {
                    return Err(Error::Invalid(
                        "vtube asset symlink points outside the model directory",
                    ));
                }
                if canonical.is_file()
                    && entry
                        .file_name()
                        .to_str()
                        .is_some_and(|n| n.to_lowercase() == target_lower)
                {
                    return Ok(Some(canonical));
                }
                continue;
            }
            if file_type.is_dir() {
                if depth < MAX_SCAN_DEPTH {
                    queue.push_back((entry_path, depth + 1));
                }
                continue;
            }
            if file_type.is_file()
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.to_lowercase() == target_lower)
            {
                let canonical = fs::canonicalize(&entry_path)?;
                if !canonical.starts_with(&canonical_root) {
                    return Err(Error::Invalid(
                        "vtube asset points outside the model directory",
                    ));
                }
                return Ok(Some(canonical));
            }
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "sylphira-vtube-test-{tag}-{}-{stamp}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parses_vtube_json_with_bom_unknown_fields_and_defaults() {
        let mut json = Vec::from([0xef, 0xbb, 0xbf]);
        json.extend_from_slice(
            br#"{
            "Version": 1,
            "Name": "Demo",
            "ModelID": "abc123",
            "UnknownField": {"Nested": true},
            "FileReferences": {
                "Model": "demo.model3.json",
                "IdleAnimation": "idle.motion3.json"
            },
            "PhysicsSettings": {
                "Use": true,
                "PhysicsStrength": 75,
                "WindStrength": 40
            },
            "ParameterSettings": [
                {
                    "Name": "Eye X",
                    "Input": "EyeRightX",
                    "InputRangeLower": -1.0,
                    "InputRangeUpper": 1.0,
                    "OutputRangeLower": 1.0,
                    "OutputRangeUpper": -1.0,
                    "ClampInput": true,
                    "ClampOutput": true,
                    "OutputLive2D": "ParamEyeBallX",
                    "Smoothing": 8
                }
            ],
            "Hotkeys": [
                {
                    "HotkeyID": "hk1",
                    "Name": "Blush",
                    "Action": "ToggleExpression",
                    "File": "blush.exp3.json",
                    "FadeSecondsAmount": 0.4
                },
                {
                    "HotkeyID": "hk2",
                    "Action": "TriggerAnimation",
                    "File": "wave.motion3.json",
                    "StopsOnLastFrame": true
                },
                {
                    "HotkeyID": "hk3",
                    "Action": "RemoveAllExpressions"
                },
                {
                    "HotkeyID": "hk4",
                    "Action": "SomeFutureAction"
                }
            ]
        }"#,
        );
        let cfg = VtubeConfig::parse(&json).unwrap();
        assert_eq!(cfg.version, Some(1));
        assert_eq!(cfg.name, "Demo");
        assert_eq!(cfg.model_id, "abc123");
        assert_eq!(cfg.file_references.model, "demo.model3.json");
        assert_eq!(cfg.file_references.idle_animation, "idle.motion3.json");
        assert!(cfg.physics_settings.use_physics);
        assert!((cfg.physics_settings.physics_strength_scale() - 1.5).abs() < 1e-6);
        assert!((cfg.physics_settings.wind_strength_normalized() - 0.4).abs() < 1e-6);
        assert_eq!(cfg.parameter_settings.len(), 1);
        assert_eq!(cfg.hotkeys.len(), 4);
        assert!(cfg.hotkeys[0].is_active);
        assert_eq!(cfg.hotkeys[0].action, VtubeHotkeyAction::ToggleExpression);
        assert_eq!(cfg.hotkeys[1].action, VtubeHotkeyAction::TriggerAnimation);
        assert!(cfg.hotkeys[1].stops_on_last_frame);
        assert_eq!(
            cfg.hotkeys[2].action,
            VtubeHotkeyAction::RemoveAllExpressions
        );
        assert_eq!(
            cfg.hotkeys[3].action,
            VtubeHotkeyAction::Other("SomeFutureAction".to_owned())
        );
    }

    #[test]
    fn parameter_mapping_handles_clamping_inverted_outputs_and_zero_span() {
        let inverted = VtubeParameterMapping {
            input_range_lower: -1.0,
            input_range_upper: 1.0,
            output_range_lower: 1.0,
            output_range_upper: -1.0,
            clamp_input: true,
            clamp_output: true,
            ..Default::default()
        };
        assert!((inverted.map_value(-2.0) - 1.0).abs() < 1e-6);
        assert!((inverted.map_value(0.5) - (-0.5)).abs() < 1e-6);
        assert!((inverted.map_value(2.0) - (-1.0)).abs() < 1e-6);

        let unclamped = VtubeParameterMapping {
            input_range_lower: 0.0,
            input_range_upper: 0.5,
            output_range_lower: 0.0,
            output_range_upper: 1.0,
            clamp_input: false,
            clamp_output: false,
            ..Default::default()
        };
        assert!((unclamped.map_value(1.0) - 2.0).abs() < 1e-6);

        let zero_span = VtubeParameterMapping {
            input_range_lower: 0.5,
            input_range_upper: 0.5,
            output_range_lower: 0.25,
            output_range_upper: 1.0,
            ..Default::default()
        };
        assert!((zero_span.map_value(0.5) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn resolve_vtube_asset_finds_nested_case_insensitive_and_rejects_traversal() {
        let dir = TempDir::new("resolve");
        let sub = dir.0.join("Expressions");
        fs::create_dir_all(&sub).unwrap();
        let target = sub.join("Happy.exp3.json");
        fs::write(&target, b"{}").unwrap();

        let found = resolve_vtube_asset(&dir.0, "happy.exp3.json")
            .unwrap()
            .unwrap();
        assert_eq!(found, fs::canonicalize(&target).unwrap());
        assert_eq!(resolve_vtube_asset(&dir.0, "").unwrap(), None);
        assert_eq!(
            resolve_vtube_asset(&dir.0, "missing.exp3.json").unwrap(),
            None
        );

        for bad in [
            "../secret.json",
            "/etc/passwd",
            "C:/secret.json",
            "a\\..\\b",
        ] {
            assert!(
                resolve_vtube_asset(&dir.0, bad).is_err(),
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn discovers_vtube_config_by_stem_or_model_reference() {
        let dir = TempDir::new("discover");
        fs::write(
            dir.0.join("custom_name.vtube.json"),
            br#"{"Version":1,"Name":"Custom","FileReferences":{"Model":"Avatar.model3.json"}}"#,
        )
        .unwrap();
        fs::write(dir.0.join("broken.vtube.json"), b"{not valid json").unwrap();

        let discovered = VtubeConfig::discover_for_model(&dir.0, "avatar.model3.json")
            .unwrap()
            .unwrap();
        assert_eq!(discovered.name, "Custom");
    }
}
