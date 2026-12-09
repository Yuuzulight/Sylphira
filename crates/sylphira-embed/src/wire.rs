use std::io::{self, Read, Write};
use std::path::PathBuf;
use sylphira::Frame;

use serde::{Deserialize, Serialize};

pub const VERSION: u8 = 1;
const MAX_JSON_BYTES: usize = 8192;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Sprite,
    Live2d,
    Vrm,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Framing {
    Bust,
    Waist,
    #[default]
    Full,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum Request {
    Hello {
        version: u8,
    },
    Open {
        version: u8,
        format: Format,
        model_path: PathBuf,
        cubism_core_path: Option<PathBuf>,
        width: u32,
        height: u32,
        #[serde(default)]
        framing: Framing,
        #[serde(default)]
        extreme_limits: bool,
    },
    Update {
        state: Option<String>,
        open: Option<f32>,
        form: Option<f32>,
    },
    Close,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Response {
    version: u8,
    ok: bool,
    bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_frame_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    formats: Option<&'static [&'static str]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'static str>,
}

impl Response {
    pub fn success(next_frame_ms: Option<u64>) -> Self {
        Self {
            version: VERSION,
            ok: true,
            bytes: 0,
            width: None,
            height: None,
            next_frame_ms,
            formats: None,
            error: None,
        }
    }

    pub fn hello() -> Self {
        Self {
            formats: Some(&["sprite", "live2d", "vrm"]),
            ..Self::success(None)
        }
    }

    pub fn frame(frame: &Frame, next_frame_ms: Option<u64>) -> Self {
        Self {
            bytes: frame.pixels.len(),
            width: Some(frame.width),
            height: Some(frame.height),
            ..Self::success(next_frame_ms)
        }
    }

    pub fn error(error: &'static str) -> Self {
        Self {
            ok: false,
            error: Some(error),
            ..Self::success(None)
        }
    }
}

pub fn receive(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    loop {
        match input.read(&mut length[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    input.read_exact(&mut length[1..])?;
    let length = u32::from_le_bytes(length) as usize;
    if !(1..=MAX_JSON_BYTES).contains(&length) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid packet length",
        ));
    }
    let mut data = vec![0; length];
    input.read_exact(&mut data)?;
    Ok(Some(data))
}

pub fn send(output: &mut impl Write, response: &Response, pixels: &[u8]) -> io::Result<()> {
    let header = serde_json::to_vec(response).map_err(io::Error::other)?;
    output.write_all(&(header.len() as u32).to_le_bytes())?;
    output.write_all(&header)?;
    output.write_all(pixels)?;
    output.flush()
}
