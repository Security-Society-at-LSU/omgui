use bytes::Bytes;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use std::ops::Range;
use omgui_base_api::surface::{Encoding, Rect};
use crate::stream::Frame;
use omgui_util_api::error::{Errc, Error, Result, fail};

fn codec(format: &'static str) -> impl Fn(String) -> Error {
    move |message| omgui_util_api::error::err(Errc::Parse, format!("{format}: {message}"))
}

pub const MAX_EDGE: u32 = 8192;

pub fn rgba_len(width: u32, height: u32) -> Option<usize> {
    (width as usize).checked_mul(height as usize)?.checked_mul(4)
}

pub fn region_fits(region: Rect, width: u32, height: u32) -> bool {
    u64::from(region.x) + u64::from(region.width) <= u64::from(width)
        && u64::from(region.y) + u64::from(region.height) <= u64::from(height)
}

fn rows(width: u32, region: Rect) -> impl DoubleEndedIterator<Item = Range<usize>> + ExactSizeIterator {
    (0..region.height as usize).map(move |i| {
        let start = ((region.y as usize + i) * width as usize + region.x as usize) * 4;
        start..start + region.width as usize * 4
    })
}

pub fn blit(dst: &mut [u8], width: u32, height: u32, src: &[u8], region: Rect) -> Result<()> {
    let expected = rgba_len(width, height).unwrap_or(usize::MAX);
    if dst.len() != expected {
        return fail(Errc::InvalidArgument, format!("a {width}x{height} picture needs {expected} bytes, it has {}", dst.len()));
    }
    if !region_fits(region, width, height) {
        return fail(Errc::InvalidArgument, format!("region {region:?} is outside the {width}x{height} picture"));
    }
    let row = region.width as usize * 4;
    if src.len() != row * region.height as usize {
        return fail(Errc::InvalidArgument, format!("region needs {} bytes of RGBA, got {}", row * region.height as usize, src.len()));
    }
    for (line, target) in src.chunks_exact(row.max(1)).zip(rows(width, region)) {
        dst[target].copy_from_slice(line);
    }
    Ok(())
}

pub fn changed_rows(previous: &[u8], current: &[u8], width: u32) -> Option<(u32, u32)> {
    let row = (width as usize * 4).max(1);
    let rows = current.len() / row;
    let changed = |r: &usize| current.get(r * row..(r + 1) * row) != previous.get(r * row..(r + 1) * row);
    let first = (0..rows).find(changed)?;
    let last = (first..rows).rev().find(changed).unwrap_or(first);
    Some((first as u32, last as u32))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbaImage {
    pub fn filled(width: u32, height: u32, pixel: [u8; 4]) -> Self {
        Self { width, height, data: pixel.repeat(width as usize * height as usize) }
    }

    pub fn new(width: u32, height: u32) -> Self {
        Self::filled(width, height, [0; 4])
    }

    pub fn full(&self) -> Rect {
        Rect { x: 0, y: 0, width: self.width, height: self.height }
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        (x < self.width && y < self.height).then(|| {
            let i = (y as usize * self.width as usize + x as usize) * 4;
            [self.data[i], self.data[i + 1], self.data[i + 2], self.data[i + 3]]
        })
    }

    pub fn blit(&mut self, region: Rect, src: &[u8]) -> Result<()> {
        blit(&mut self.data, self.width, self.height, src, region)
    }

    pub fn crop(&self, region: Rect) -> Bytes {
        if region == self.full() {
            return Bytes::copy_from_slice(&self.data);
        }
        let mut out = Vec::with_capacity(region.width as usize * 4 * region.height as usize);
        for row in rows(self.width, region) {
            out.extend_from_slice(&self.data[row]);
        }
        out.into()
    }

    pub fn copy_rect(&mut self, src_x: u32, src_y: u32, region: Rect) {
        let source = Rect { x: src_x, y: src_y, ..region };
        let lines = rows(self.width, source).zip(rows(self.width, region));
        let copy = |(from, to): (Range<usize>, Range<usize>)| self.data.copy_within(from, to.start);
        if region.y > src_y {
            lines.rev().for_each(copy);
        } else {
            lines.for_each(copy);
        }
    }

    pub fn to_png(&self) -> Result<Vec<u8>> {
        encode_png(self.width, self.height, &self.data)
    }

    pub fn frame_png(&self) -> Result<Vec<u8>> {
        png(self.width, self.height, &self.data, FilterType::Sub)
    }
}

pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    png(width, height, rgba, FilterType::default())
}

fn png(width: u32, height: u32, rgba: &[u8], filter: FilterType) -> Result<Vec<u8>> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, filter)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| codec("PNG")(e.to_string()))?;
    Ok(out)
}

pub fn decode_png(data: &[u8]) -> Result<RgbaImage> {
    let image = image::load_from_memory_with_format(data, image::ImageFormat::Png)
        .map_err(|e| codec("PNG")(e.to_string()))?
        .into_rgba8();
    Ok(RgbaImage { width: image.width(), height: image.height(), data: image.into_raw() })
}

pub fn decode_jpeg(data: &[u8]) -> Result<RgbaImage> {
    let error = codec("JPEG");
    let mut decoder = jpeg_decoder::Decoder::new(data);
    let pixels = decoder.decode().map_err(|e| error(e.to_string()))?;
    let info = decoder.info().ok_or_else(|| error("no frame header".into()))?;
    let rgba: Vec<u8> = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => pixels.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        jpeg_decoder::PixelFormat::L8 => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        jpeg_decoder::PixelFormat::L16 => {
            pixels.as_chunks::<2>().0.iter().map(|g| (u16::from_ne_bytes(*g) >> 8) as u8).flat_map(|g| [g, g, g, 255]).collect()
        }
        jpeg_decoder::PixelFormat::CMYK32 => pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| {
                let channel = |v: u8| ((u16::from(255 - v) * u16::from(255 - p[3])) / 255) as u8;
                [channel(p[0]), channel(p[1]), channel(p[2]), 255]
            })
            .collect(),
    };
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    if Some(rgba.len()) != rgba_len(width, height) {
        return Err(error("short picture".into()));
    }
    Ok(RgbaImage { width, height, data: rgba })
}

pub const STILL_ENCODINGS: [Encoding; 3] = [Encoding::Rgba, Encoding::Png, Encoding::Jpeg];

pub fn apply_still(dst: &mut [u8], width: u32, height: u32, frame: &Frame) -> Result<()> {
    let region = frame.region;
    let picture = match frame.encoding {
        Encoding::Rgba => return blit(dst, width, height, &frame.data, region),
        Encoding::Png => decode_png(&frame.data)?,
        Encoding::Jpeg => decode_jpeg(&frame.data)?,
        video => return fail(Errc::Unsupported, format!("{video:?} is not a still encoding")),
    };
    if (picture.width, picture.height) != (region.width, region.height) {
        let (w, h) = (picture.width, picture.height);
        return fail(Errc::Parse, format!("decoded picture is {w}x{h}, its region is {}x{}", region.width, region.height));
    }
    blit(dst, width, height, &picture.data, region)
}

pub fn png_size(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[..8] != b"\x89PNG\r\n\x1a\n" || &png[12..16] != b"IHDR" {
        return None;
    }
    let size = |at: usize| u32::from_be_bytes([png[at], png[at + 1], png[at + 2], png[at + 3]]);
    Some((size(16), size(20)))
}

pub fn image_size(data: &[u8]) -> Result<(u32, u32)> {
    let error = codec("image");
    image::ImageReader::new(std::io::Cursor::new(data))
        .with_guessed_format()
        .map_err(|e| error(e.to_string()))?
        .into_dimensions()
        .map_err(|e| error(e.to_string()))
}

#[cfg(test)]
mod tests;
