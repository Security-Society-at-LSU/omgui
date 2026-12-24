use crate::contrast::{Rgb, luminance, over, ratio};
use crate::model::Color;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

pub const MAX_SIDE: u32 = 3840;
pub const MAX_BYTES: u64 = 20 * 1024 * 1024;
const MAX_DECODED_BYTES: u64 = 256 * 1024 * 1024;
const SAMPLE: u32 = 64;

#[derive(Debug)]
pub struct Decoded {
    pub rgba: RgbaImage,
    pub format: ImageFormat,
    pub samples: Arc<[[u8; 4]]>,
    pub notice: Option<String>,
}

pub fn decode(bytes: &[u8], path: &Path, max_side: u32) -> Result<Decoded, String> {
    let fail = |why: String| format!("Theme: can't use the ground image {}: {why}", path.display());
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| fail(e.to_string()))?;
    let format = reader.format().filter(|f| matches!(f, ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP))
        .ok_or_else(|| fail("expected a PNG, JPEG or WebP image".into()))?;
    let decoder = reader.into_decoder().map_err(|e| fail(e.to_string()))?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 { return Err(fail("the image is empty".into())); }
    if decoder.total_bytes() > MAX_DECODED_BYTES || u64::from(width) * u64::from(height) > MAX_DECODED_BYTES / 4 {
        return Err(fail("the decoded image is too large".into()));
    }
    let mut rgba = DynamicImage::from_decoder(decoder).map_err(|e| fail(e.to_string()))?.into_rgba8();
    let mut notice = None;
    if width.max(height) > max_side {
        let scale = max_side as f32 / width.max(height) as f32;
        let (w, h) = (((width as f32 * scale).round() as u32).max(1), ((height as f32 * scale).round() as u32).max(1));
        rgba = image::imageops::resize(&rgba, w, h, image::imageops::FilterType::Triangle);
        notice = Some(format!("Theme: the ground image {} is {width}×{height}; downscaled to {w}×{h}", path.display()));
    }
    let (width, height) = rgba.dimensions();
    let thumb = image::imageops::thumbnail(&rgba, width.min(SAMPLE), height.min(SAMPLE));
    let samples = thumb.pixels().map(|pixel| pixel.0).collect();
    Ok(Decoded { rgba, format, samples, notice })
}

fn rgba(c: Color) -> [f32; 4] { [c.r, c.g, c.b, c.a] }

pub struct Input<'a> {
    pub ground: Color,
    pub backdrop: Rgb,
    pub gradient: &'a [Color],
    pub image: Option<(&'a [[u8; 4]], f32)>,
    pub pattern: Option<Color>,
    pub tint: Option<Color>,
    pub text: Color,
    pub min: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    Fine(f32),
    Tinted { tint: Color, before: f32, after: f32 },
    Plain { before: f32 },
}

fn worst(text: f32, lo: f32, hi: f32) -> f32 {
    if (lo..=hi).contains(&text) { 1.0 } else { ratio(text, lo).min(ratio(text, hi)) }
}

pub fn evaluate(input: &Input) -> Verdict {
    let base = over(rgba(input.ground), input.backdrop);
    let (mut lo, mut hi) = ([1.0; 3], [0.0; 3]);
    let (mut lo_l, mut hi_l) = (f32::MAX, f32::MIN);
    let mut track = |c: Rgb| {
        let l = luminance(c);
        if l < lo_l { (lo, lo_l) = (c, l); }
        if l > hi_l { (hi, hi_l) = (c, l); }
    };
    let mut composite = |under| {
        track(under);
        if let Some((pixels, opacity)) = input.image {
            for p in pixels {
                track(over([p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0, p[3] as f32 / 255.0 * opacity], under));
            }
        }
        if let Some(pattern) = input.pattern { track(over(rgba(pattern), under)); }
    };
    if input.gradient.is_empty() {
        composite(base);
    } else {
        for color in input.gradient { composite(over(rgba(*color), base)); }
    }
    let text = luminance([input.text.r, input.text.g, input.text.b]);
    let through = |tint: Option<Color>| {
        let f = |c: Rgb| tint.map_or(c, |t| over(rgba(t), c));
        let (a, b) = (luminance(f(lo)), luminance(f(hi)));
        worst(text, a.min(b), a.max(b))
    };
    let before = through(input.tint);
    if input.min <= 0.0 || before >= input.min { return Verdict::Fine(before) }
    let score = |color| (color, through(Some(color)));
    let (best, contrast) = [Color::BLACK, Color::WHITE].map(score).into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1)).expect("two candidates");
    if contrast < input.min { return Verdict::Plain { before } }
    let (tint, after) = (1..100).map(|i| score(best.scale_alpha(i as f32 / 100.0)))
        .find(|&(_, ratio)| ratio >= input.min).unwrap_or((best, contrast));
    Verdict::Tinted { tint, before, after }
}
