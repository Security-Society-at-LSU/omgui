use crate::docs::{Fonts, Format, PageSize, Paged, json, open_pages, request, source};
use crate::{mode_error, not_found};
use async_trait::async_trait;
use bytes::Bytes;
use crate::stream::{Document, Frame, Surface};
use omgui_base_api::surface::{InputEvent, SurfaceInfo, SurfaceUri};
use omgui_core_api::SurfaceMode;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Context, Errc, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

pub const SERVER_NAME: &str = "docs";

const SCREENSHOT_SCALE: f32 = 1.5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DataQuery {
    Info,
    Text {
        #[serde(default)]
        page: Option<usize>,
    },
    Sheets,
    Cells {
        #[serde(default)]
        sheet: Option<String>,
        range: String,
    },
    Outline,
    Slides,
    Source {
        #[serde(default)]
        part: Option<String>,
        #[serde(default)]
        page: Option<usize>,
    },
}

#[derive(Serialize)]
struct DocInfo<'a> {
    uri: &'a SurfaceUri,
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<&'a Path>,
    format: Format,
    mime: &'static str,
    pages: Vec<PageSize>,
}

struct Inner {
    uri: SurfaceUri,
    name: String,
    path: Option<PathBuf>,
    fonts: Fonts,
    loaded: Mutex<Loaded>,
}

#[derive(Clone)]
struct Loaded {
    version: u32,
    format: Format,
    bytes: Bytes,
    parsed: Arc<dyn Paged>,
}

fn load(path: &Path) -> Result<Loaded> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    parse(path, bytes)
}

fn parse(name: &Path, bytes: Vec<u8>) -> Result<Loaded> {
    let format = Format::detect(name, &bytes)
        .ok_or_else(|| omgui_util_api::error::err(Errc::Unsupported, format!("unsupported file type `{}`", name.display())))?;
    let bytes = Bytes::from(bytes);
    let parsed: Arc<dyn Paged> = if format == Format::Pdf {
        Arc::new(super::pdf::PdfDoc::from_data(Arc::new(bytes.clone()))?)
    } else {
        open_pages(format, &bytes)?.into()
    };
    Ok(Loaded { version: 0, parsed, format, bytes })
}

#[derive(Clone)]
pub struct DocSurface(Arc<Inner>);

impl DocSurface {
    pub async fn data(&self, query: DataQuery) -> Result<Value> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.answer(query)).await.map_err(omgui_task::join_error)?
    }

    pub async fn reload(&self) -> Result<()> {
        let Some(path) = self.0.path.clone() else { return Ok(()) };
        let mut loaded = tokio::task::spawn_blocking(move || load(&path)).await.map_err(omgui_task::join_error)??;
        let mut current = self.0.loaded.locked();
        loaded.version = current.version.wrapping_add(1);
        *current = loaded;
        Ok(())
    }

    pub fn pages(&self) -> (u32, Arc<dyn Paged>) {
        let loaded = self.0.loaded.locked();
        (loaded.version, loaded.parsed.clone())
    }

    fn loaded(&self) -> Loaded {
        self.0.loaded.locked().clone()
    }

    fn answer(&self, query: DataQuery) -> Result<Value> {
        let Inner { uri, name, path, .. } = &*self.0;
        let Loaded { format, parsed, bytes, .. } = self.loaded();
        if let Some(answer) = parsed.query(&query) {
            return answer;
        }
        let what = match query {
            DataQuery::Info => {
                let pages = (0..parsed.page_count()).map(|i| parsed.page_size(i)).collect::<Result<_>>()?;
                return json(&DocInfo { uri, name, path: path.as_deref(), format, mime: format.mime(), pages });
            }
            DataQuery::Source { part, page } => return source::read(format, &bytes, |s| s.answer(part.as_deref(), page)),
            DataQuery::Text { .. } => "page text",
            DataQuery::Sheets => "sheets",
            DataQuery::Cells { .. } => "cells",
            DataQuery::Outline => "outline",
            DataQuery::Slides => "slides",
        };
        Err(request(format!("{format} files have no {what}")))
    }

    fn mode_error(&self) -> Error {
        mode_error(&self.0.uri, SurfaceMode::Document)
    }
}

#[async_trait]
impl Surface for DocSurface {
    fn info(&self) -> SurfaceInfo {
        let Loaded { format, parsed, .. } = self.loaded();
        let (width, height) = parsed.page_size(0).map(|s| s.pixels(1.0)).unwrap_or((1, 1));
        let mime = Some(format.mime().to_owned());
        SurfaceInfo { uri: self.0.uri.clone(), name: self.0.name.clone(), width, height, mode: SurfaceMode::Document, mime }
    }

    fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        Err(self.mode_error())
    }

    async fn request_keyframe(&self) -> Result<()> {
        Err(self.mode_error())
    }

    async fn input(&self, _event: InputEvent) -> Result<()> {
        Err(self.mode_error())
    }

    async fn document(&self) -> Result<Document> {
        let loaded = self.loaded();
        Ok(Document { name: self.0.name.clone(), mime: loaded.format.mime().to_owned(), data: loaded.bytes })
    }

    async fn screenshot(&self) -> Result<Bytes> {
        let (this, loaded) = (self.clone(), self.loaded());
        if loaded.format == Format::Png {
            return Ok(loaded.bytes);
        }
        let scale = if loaded.format.is_image() { 1.0 } else { SCREENSHOT_SCALE };
        let png = tokio::task::spawn_blocking(move || loaded.parsed.render_page(0, scale, &this.0.fonts)?.to_png()).await.map_err(omgui_task::join_error)??;
        Ok(Bytes::from(png))
    }
}

pub struct DocsServer {
    fonts: Fonts,
    next_id: AtomicU64,
    surfaces: Mutex<HashMap<SurfaceUri, DocSurface>>,
}

impl DocsServer {
    pub fn new(fonts: Fonts) -> Self {
        Self { fonts, next_id: AtomicU64::new(1), surfaces: Mutex::new(HashMap::new()) }
    }

    pub async fn open_file(&self, path: impl Into<PathBuf>) -> Result<DocSurface> {
        let path = path.into();
        let read = path.clone();
        let loaded = tokio::task::spawn_blocking(move || load(&read)).await.map_err(omgui_task::join_error)??;
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        self.register(name, Some(path), loaded)
    }

    pub async fn open_bytes(&self, name: &str, bytes: Vec<u8>) -> Result<DocSurface> {
        let name = Path::new(name).file_name().ok_or_else(|| request(format!("`{name}` has no file name")))?;
        let name = name.to_string_lossy().into_owned();
        let hint = PathBuf::from(&name);
        let loaded = tokio::task::spawn_blocking(move || parse(&hint, bytes)).await.map_err(omgui_task::join_error)??;
        self.register(name, None, loaded)
    }

    fn register(&self, name: String, path: Option<PathBuf>, loaded: Loaded) -> Result<DocSurface> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let uri = SurfaceUri::new(SERVER_NAME, &id.to_string())?;
        let inner = Inner { uri: uri.clone(), name, path, fonts: self.fonts.clone(), loaded: Mutex::new(loaded) };
        let surface = DocSurface(Arc::new(inner));
        self.surfaces.locked().insert(uri, surface.clone());
        Ok(surface)
    }

    pub fn close(&self, uri: &SurfaceUri) {
        self.surfaces.locked().remove(uri);
    }

    pub fn surface(&self, uri: &SurfaceUri) -> Result<DocSurface> {
        self.surfaces.locked().get(uri).cloned().ok_or_else(|| not_found(uri))
    }
}

#[cfg(test)]
mod tests;
