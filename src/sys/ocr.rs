//! Text recognition with the OCR engine built into Windows (Windows.Media.Ocr).

use windows::core::Result;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;

/// 32-bit BGRA pixels, top row first.
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl Image {
    /// Bilinear sample of one pixel's colour channels, clamped to the edges.
    pub fn sample(&self, x: f32, y: f32) -> [f32; 3] {
        let x = x.clamp(0.0, (self.width - 1) as f32);
        let y = y.clamp(0.0, (self.height - 1) as f32);
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(self.width - 1), (y0 + 1).min(self.height - 1));
        let (tx, ty) = (x.fract(), y.fract());
        std::array::from_fn(|c| {
            let p = |x: usize, y: usize| self.pixels[(y * self.width + x) * 4 + c] as f32;
            let top = p(x0, y0) * (1.0 - tx) + p(x1, y0) * tx;
            let bottom = p(x0, y1) * (1.0 - tx) + p(x1, y1) * tx;
            top * (1.0 - ty) + bottom * ty
        })
    }
}

/// Small on-screen text is recognized far better when enlarged and given a margin.
fn prepare(img: &Image, max_dim: usize) -> Image {
    const MARGIN: usize = 16;
    let longest = img.width.max(img.height);
    let wanted: f32 = match longest {
        0..600 => 3.0,
        600..2000 => 2.0,
        _ => 1.0,
    };
    let scale = wanted.min((max_dim.saturating_sub(MARGIN * 2)) as f32 / longest as f32);
    let scaled = |v: usize| ((v as f32 * scale) as usize).max(1) + MARGIN * 2;
    let (width, height) = (scaled(img.width), scaled(img.height));
    // Positions outside the image clamp to its edge, which extends the background colour.
    let source = |v: usize| (v as f32 - MARGIN as f32 + 0.5) / scale - 0.5;
    let pixels = (0..width * height)
        .flat_map(|i| {
            let [b, g, r] = img.sample(source(i % width), source(i / width)).map(|v| v.round() as u8);
            [b, g, r, 255]
        })
        .collect();
    Image { width, height, pixels }
}

pub fn text(img: &Image) -> Result<String> {
    if img.width == 0 || img.height == 0 {
        return Ok(String::new());
    }
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
    let img = prepare(img, OcrEngine::MaxImageDimension()? as usize);
    let writer = DataWriter::new()?;
    writer.WriteBytes(&img.pixels)?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Bgra8,
        img.width as i32,
        img.height as i32,
        BitmapAlphaMode::Premultiplied,
    )?;
    let lines = engine.RecognizeAsync(&bitmap)?.get()?.Lines()?;
    let lines: Result<Vec<String>> = lines.into_iter().map(|line| Ok(line.Text()?.to_string())).collect();
    Ok(lines?.join("\n"))
}
