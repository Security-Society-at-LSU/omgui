use crate::docs::{Fonts, Format, PageSize, Paged, json, open_pages, request, source};
use crate::{mode_error, not_found};
use async_trait::async_trait;
use bytes::Bytes;
use crate::stream::{Document, Frame, Surface};
use omgui_base_api::surface::{InputEvent, SurfaceInfo, SurfaceUri};
use omgui_core_api::SurfaceMode;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Context, Error, Result};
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

pub fn shared_pages(format: Format, bytes: &Bytes) -> Result<Arc<dyn Paged>> {
    match format {
        Format::Pdf => Ok(Arc::new(super::pdf::PdfDoc::from_data(Arc::new(bytes.clone()))?)),
        _ => Ok(open_pages(format, bytes)?.into()),
    }
}

async fn load(path: PathBuf, bytes: Option<Vec<u8>>) -> Result<Loaded> {
    tokio::task::spawn_blocking(move || {
        let bytes = match bytes {
            Some(bytes) => bytes,
            None => std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?,
        };
        let format = Format::require(&path, &bytes)?;
        let bytes = Bytes::from(bytes);
        let parsed = shared_pages(format, &bytes)?;
        Ok(Loaded { version: 0, parsed, format, bytes })
    }).await.map_err(omgui_task::join_error)?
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
        let mut loaded = load(path, None).await?;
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
            DataQuery::Source { part, page } => return source::Source::office(format, &bytes)?.answer(part.as_deref(), page),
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
        let (width, height) = parsed.page_size(0).map_or((1, 1), |s| s.pixels(1.0));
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
        let loaded = load(path.clone(), None).await?;
        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
        self.register(name, Some(path), loaded)
    }

    pub async fn open_bytes(&self, name: &str, bytes: Vec<u8>) -> Result<DocSurface> {
        let name = Path::new(name).file_name().ok_or_else(|| request(format!("`{name}` has no file name")))?;
        let name = name.to_string_lossy().into_owned();
        let loaded = load(PathBuf::from(&name), Some(bytes)).await?;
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
