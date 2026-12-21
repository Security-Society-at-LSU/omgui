use omgui_core_api::SurfaceMode;
use omgui_util_api::{ensure, error::{Errc, Error, Result}};
use serde::{Deserialize, Serialize};

pub const SCHEME: &str = "surface";

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SurfaceUri(String);

impl SurfaceUri {
    pub fn new(server: &str, name: &str) -> Result<Self> { format!("{SCHEME}://{server}/{name}").parse() }
    pub fn as_str(&self) -> &str { &self.0 }
    fn parts(&self) -> (&str, &str) { self.0.strip_prefix(SCHEME).and_then(|s| s.strip_prefix("://")?.split_once('/')).unwrap_or_default() }
    pub fn server(&self) -> &str { self.parts().0 }
    pub fn name(&self) -> &str { self.parts().1 }
}

impl std::str::FromStr for SurfaceUri {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let uri = Self(text.to_owned());
        let (server, name) = uri.parts();
        ensure!(!server.is_empty() && !name.is_empty(), Errc::InvalidArgument, "`{text}` isn't a surface://<server>/<name> uri");
        Ok(uri)
    }
}

impl std::fmt::Display for SurfaceUri {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceInfo {
    pub uri: SurfaceUri,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub mode: SurfaceMode,
    pub mime: Option<String>,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
    Rgba,
    Jpeg,
    Png,
    H264,
    Hevc,
}

impl Encoding {
    pub fn is_video(self) -> bool {
        matches!(self, Self::H264 | Self::Hevc)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Input {
    MouseMove { x: f32, y: f32 },
    MouseButton { x: f32, y: f32, button: MouseButton, pressed: bool, modifiers: Modifiers },
    Scroll { x: f32, y: f32, dx: f32, dy: f32, modifiers: Modifiers },
    Key { key: String, code: String, pressed: bool, modifiers: Modifiers },
    Text { text: String },
    Resize { width: u32, height: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InputEvent {
    pub seq: u64,
    pub sent_us: u64,
    pub input: Input,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamInfo {
    pub encoding: Encoding,
    pub encoder: String,
    pub hardware: bool,
}
