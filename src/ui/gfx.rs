//! Drawing: Direct2D + DirectWrite into a 32-bit bitmap, which is then either blitted into a
//! normal window or pushed to a per-pixel-transparent layered window.

use std::cell::RefCell;

use windows::core::{w, Interface, Result, PCWSTR};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::sys::ocr::Image;

#[derive(Clone, Copy)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    /// Grows (or with a negative amount shrinks) every side.
    pub fn inflate(&self, by: f32) -> Rect {
        Rect::new(self.x - by, self.y - by, self.w + by * 2.0, self.h + by * 2.0)
    }
    pub fn offset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
    /// The overlap with `other` (possibly empty).
    pub fn clip(&self, other: Rect) -> Rect {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let right = (self.x + self.w).min(other.x + other.w);
        let bottom = (self.y + self.h).min(other.y + other.h);
        Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
    fn rounded(&self, radius: f32) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT { rect: self.d2d(), radiusX: radius, radiusY: radius }
    }
}

#[derive(Clone, Copy)]
pub struct Color(pub f32, pub f32, pub f32, pub f32);

impl Color {
    pub const fn rgb(hex: u32) -> Color {
        Color(((hex >> 16) & 255) as f32 / 255.0, ((hex >> 8) & 255) as f32 / 255.0, (hex & 255) as f32 / 255.0, 1.0)
    }
    pub fn alpha(self, a: f32) -> Color {
        Color(self.0, self.1, self.2, a)
    }
    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.0, g: self.1, b: self.2, a: self.3 }
    }
}

pub const WHITE: Color = Color::rgb(0xFFFFFF);
pub const BLACK: Color = Color::rgb(0x000000);
pub const ACCENT: Color = Color::rgb(0x0A84FF);

fn point(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}

const PIXELS: D2D1_PIXEL_FORMAT =
    D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

thread_local! {
    static D2D: ID2D1Factory = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) }.expect("Direct2D");
    static DWRITE: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.expect("DirectWrite");
    /// Creating a render target is expensive, so one is kept and re-bound for every frame.
    static TARGET: RefCell<Option<ID2D1DCRenderTarget>> = RefCell::default();
    static ROUND_CAPS: Option<ID2D1StrokeStyle> = D2D.with(|d| unsafe {
        let props = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 10.0,
            ..Default::default()
        };
        d.CreateStrokeStyle(&props, None).ok()
    });
    /// The Windows 11 variable font where present, otherwise classic Segoe UI.
    static FAMILY: PCWSTR = DWRITE.with(|dw| unsafe {
        let preferred = w!("Segoe UI Variable Text");
        let (mut fonts, mut index, mut found) = (None, 0u32, BOOL(0));
        let _ = dw.GetSystemFontCollection(&mut fonts, false);
        if let Some(fonts) = fonts {
            let _ = fonts.FindFamilyName(preferred, &mut index, &mut found);
        }
        if found.as_bool() { preferred } else { w!("Segoe UI") }
    });
}

pub struct Bitmap {
    pub dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    pub width: i32,
    pub height: i32,
}

impl Bitmap {
    pub fn new(width: i32, height: i32) -> Result<Bitmap> {
        let (width, height) = (width.max(1), height.max(1));
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0).inspect_err(|_| {
                let _ = DeleteDC(dc);
            })?;
            let old = SelectObject(dc, bitmap);
            Ok(Bitmap { dc, bitmap, old, bits: bits as *mut u8, width, height })
        }
    }

    /// A bitmap for `width` × `height` logical units at a DPI scale.
    pub fn scaled(width: f32, height: f32, scale: f32) -> Result<Bitmap> {
        Bitmap::new((width * scale).ceil() as i32, (height * scale).ceil() as i32)
    }

    pub fn pixels(&mut self) -> &mut [u8] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.width * self.height * 4) as usize)
        }
    }

    /// Copies a region of the screen (virtual-desktop coordinates).
    pub fn from_screen(x: i32, y: i32, width: i32, height: i32) -> Result<Bitmap> {
        let mut bmp = Bitmap::new(width, height)?;
        unsafe {
            let screen = GetDC(None);
            let copied = BitBlt(bmp.dc, 0, 0, bmp.width, bmp.height, screen, x, y, SRCCOPY | CAPTUREBLT);
            ReleaseDC(None, screen);
            copied?;
        }
        for p in bmp.pixels().chunks_exact_mut(4) {
            p[3] = 255;
        }
        Ok(bmp)
    }

    pub fn crop(&mut self, x: i32, y: i32, width: i32, height: i32) -> Image {
        let (x, y) = (x.clamp(0, self.width), y.clamp(0, self.height));
        let (w, h) = (width.clamp(0, self.width - x) as usize, height.clamp(0, self.height - y) as usize);
        let stride = self.width as usize * 4;
        let rows = self.pixels().chunks_exact(stride).skip(y as usize).take(h);
        let pixels = rows.flat_map(|row| &row[x as usize * 4..][..w * 4]).copied().collect();
        Image { width: w, height: h, pixels }
    }

    pub fn draw<T>(&self, scale: f32, f: impl FnOnce(&Painter) -> T) -> Result<T> {
        let target = match TARGET.with_borrow(Clone::clone) {
            Some(t) => t,
            None => {
                let props = D2D1_RENDER_TARGET_PROPERTIES { pixelFormat: PIXELS, ..Default::default() };
                let t = D2D.with(|d| unsafe { d.CreateDCRenderTarget(&props) })?;
                TARGET.set(Some(t.clone()));
                t
            }
        };
        let result = (|| unsafe {
            target.BindDC(self.dc, &RECT { left: 0, top: 0, right: self.width, bottom: self.height })?;
            target.SetDpi(96.0 * scale, 96.0 * scale);
            // ClearType needs an opaque background; greyscale works on transparent windows too.
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let painter = Painter { rt: target.cast()? };
            target.BeginDraw();
            target.SetTransform(&Matrix3x2::identity());
            target.Clear(Some(&Color(0.0, 0.0, 0.0, 0.0).d2d()));
            let out = f(&painter);
            target.EndDraw(None, None)?;
            Ok(out)
        })();
        if result.is_err() {
            // The device may have been lost; start fresh next frame.
            TARGET.set(None);
        }
        result
    }

    /// Shows this bitmap as the contents of a layered window at the given screen position.
    pub fn present_layered(&self, hwnd: HWND, x: i32, y: i32, opacity: f32) {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (opacity.clamp(0.0, 1.0) * 255.0) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let (at, size) = (POINT { x, y }, SIZE { cx: self.width, cy: self.height });
        let origin = POINT::default();
        unsafe {
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&at),
                Some(&size),
                self.dc,
                Some(&origin),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
}

#[derive(Clone, Copy)]
pub struct Font {
    pub size: f32,
    pub weight: i32,
}

pub const fn font(size: f32, weight: i32) -> Font {
    Font { size, weight }
}

/// Laid-out text limited to a number of lines, with an ellipsis when cut off.
pub struct Text {
    layout: IDWriteTextLayout,
    pub width: f32,
    pub height: f32,
}

pub fn layout(text: &str, font: Font, max_width: f32, max_lines: usize, align: Align) -> Result<Text> {
    // A few lines never need more than this, and clips can be megabytes long.
    let wide: Vec<u16> = text.chars().take(800).collect::<String>().encode_utf16().collect();
    let family = FAMILY.with(|f| *f);
    DWRITE.with(|dw| unsafe {
        let format = dw.CreateTextFormat(
            family,
            None,
            DWRITE_FONT_WEIGHT(font.weight),
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            font.size,
            w!("en-us"),
        )?;
        if align == Align::Center {
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        }
        if max_lines == 1 {
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        }
        let sign = dw.CreateEllipsisTrimmingSign(&format)?;
        let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
        format.SetTrimming(&trimming, &sign)?;
        let layout = dw.CreateTextLayout(&wide, &format, max_width.max(1.0), 10_000.0)?;

        let mut count = 0u32;
        let _ = layout.GetLineMetrics(None, &mut count);
        let mut lines = vec![DWRITE_LINE_METRICS::default(); count as usize];
        layout.GetLineMetrics(Some(&mut lines), &mut count)?;
        let height: f32 = lines.iter().take(max_lines).map(|l| l.height).sum();
        layout.SetMaxHeight(height.ceil())?;

        let mut metrics = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut metrics)?;
        Ok(Text { layout, width: metrics.width.min(max_width), height })
    })
}

/// An outline that can be filled and stroked.
pub struct Shape {
    geometry: ID2D1Geometry,
    bounds: Rect,
}

impl Shape {
    pub fn rounded(r: Rect, radius: f32) -> Option<Shape> {
        let rounded = r.rounded(radius.min(r.w / 2.0).min(r.h / 2.0));
        let geometry = D2D.with(|d| unsafe { d.CreateRoundedRectangleGeometry(&rounded) }).ok()?;
        Some(Shape { geometry: geometry.cast().ok()?, bounds: r })
    }

    pub fn circle(cx: f32, cy: f32, radius: f32) -> Option<Shape> {
        Shape::rounded(Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0), radius)
    }

    /// An annular sector around (cx, cy). Angles are radians, 0 = right, clockwise.
    /// `span` of a full turn gives a complete ring; `gap` is half the space between slices.
    #[allow(clippy::too_many_arguments)]
    pub fn donut(cx: f32, cy: f32, mid: f32, span: f32, inner: f32, outer: f32, gap: f32) -> Option<Shape> {
        use std::f32::consts::{PI, TAU};
        let at = |r: f32, a: f32| point(cx + r * a.cos(), cy + r * a.sin());
        let arc = |to: D2D_POINT_2F, r: f32, clockwise: bool, large: bool| D2D1_ARC_SEGMENT {
            point: to,
            size: D2D_SIZE_F { width: r, height: r },
            rotationAngle: 0.0,
            sweepDirection: if clockwise {
                D2D1_SWEEP_DIRECTION_CLOCKWISE
            } else {
                D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
            },
            arcSize: if large { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
        };
        let geometry = D2D.with(|d| unsafe { d.CreatePathGeometry() }).ok()?;
        unsafe {
            let sink = geometry.Open().ok()?;
            sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
            if span >= TAU - 0.001 {
                for r in [outer, inner] {
                    sink.BeginFigure(at(r, 0.0), D2D1_FIGURE_BEGIN_FILLED);
                    sink.AddArc(&arc(at(r, PI), r, true, false));
                    sink.AddArc(&arc(at(r, 0.0), r, true, false));
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                }
            } else {
                // Rounded corners: each one is a curve pulled toward the sharp corner point.
                let corner = 9.0f32.min((outer - inner) / 3.0);
                let (s, e) = (mid - span / 2.0, mid + span / 2.0);
                let (so, eo) = (s + gap / outer, e - gap / outer);
                let (si, ei) = (s + gap / inner, e - gap / inner);
                let (co, ci) = (corner / outer, corner / inner);
                let toward = |from: D2D_POINT_2F, to: D2D_POINT_2F| {
                    let (dx, dy) = (to.x - from.x, to.y - from.y);
                    let k = corner / dx.hypot(dy).max(corner);
                    point(from.x + dx * k, from.y + dy * k)
                };
                let quad = |point1, point2| D2D1_QUADRATIC_BEZIER_SEGMENT { point1, point2 };
                // The four sharp corners, clockwise.
                let (a, b, c, d) = (at(outer, so), at(outer, eo), at(inner, ei), at(inner, si));
                sink.BeginFigure(at(outer, so + co), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddArc(&arc(at(outer, eo - co), outer, true, eo - so - 2.0 * co > PI));
                sink.AddQuadraticBezier(&quad(b, toward(b, c)));
                sink.AddLine(toward(c, b));
                sink.AddQuadraticBezier(&quad(c, at(inner, ei - ci)));
                sink.AddArc(&arc(at(inner, si + ci), inner, false, ei - si - 2.0 * ci > PI));
                sink.AddQuadraticBezier(&quad(d, toward(d, a)));
                sink.AddLine(toward(a, d));
                sink.AddQuadraticBezier(&quad(a, at(outer, so + co)));
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            }
            sink.Close().ok()?;
        }
        let bounds = Rect::new(cx - outer, cy - outer, outer * 2.0, outer * 2.0);
        Some(Shape { geometry: geometry.cast().ok()?, bounds })
    }
}

/// Gradient stops: (position 0..1, colour).
pub type Stops<'a> = &'a [(f32, Color)];

pub struct Painter {
    rt: ID2D1RenderTarget,
}

impl Painter {
    fn solid(&self, c: Color) -> Option<ID2D1SolidColorBrush> {
        unsafe { self.rt.CreateSolidColorBrush(&c.d2d(), None).ok() }
    }

    fn stops(&self, stops: Stops) -> Option<ID2D1GradientStopCollection> {
        let stops: Vec<_> =
            stops.iter().map(|&(position, c)| D2D1_GRADIENT_STOP { position, color: c.d2d() }).collect();
        unsafe { self.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP).ok() }
    }

    /// A gradient across the shape's bounds, from `from` to `to` (fractions of the bounds).
    fn linear(&self, s: &Shape, from: (f32, f32), to: (f32, f32), stops: Stops) -> Option<ID2D1LinearGradientBrush> {
        let at = |f: (f32, f32)| point(s.bounds.x + s.bounds.w * f.0, s.bounds.y + s.bounds.h * f.1);
        let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: at(from), endPoint: at(to) };
        let stops = self.stops(stops)?;
        unsafe { self.rt.CreateLinearGradientBrush(&props, None, &stops).ok() }
    }

    pub fn fill(&self, r: Rect, radius: f32, c: Color) {
        if let Some(b) = self.solid(c) {
            unsafe { self.rt.FillRoundedRectangle(&r.rounded(radius), &b) }
        }
    }

    pub fn stroke(&self, r: Rect, radius: f32, c: Color, width: f32) {
        if let Some(b) = self.solid(c) {
            unsafe { self.rt.DrawRoundedRectangle(&r.rounded(radius), &b, width, None) }
        }
    }

    pub fn fill_shape(&self, s: &Shape, c: Color) {
        if let Some(b) = self.solid(c) {
            unsafe { self.rt.FillGeometry(&s.geometry, &b, None) }
        }
    }

    pub fn stroke_shape(&self, s: &Shape, c: Color, width: f32) {
        if let Some(b) = self.solid(c) {
            unsafe { self.rt.DrawGeometry(&s.geometry, &b, width, None) }
        }
    }

    pub fn fill_gradient(&self, s: &Shape, from: (f32, f32), to: (f32, f32), stops: Stops) {
        if let Some(b) = self.linear(s, from, to, stops) {
            unsafe { self.rt.FillGeometry(&s.geometry, &b, None) }
        }
    }

    pub fn stroke_gradient(&self, s: &Shape, from: (f32, f32), to: (f32, f32), stops: Stops, width: f32) {
        if let Some(b) = self.linear(s, from, to, stops) {
            unsafe { self.rt.DrawGeometry(&s.geometry, &b, width, None) }
        }
    }

    /// Circular gradient centred on (cx, cy); stop positions are fractions of `radius`.
    pub fn radial(&self, cx: f32, cy: f32, radius: f32, stops: Stops) {
        let center = point(cx, cy);
        let props =
            D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center, radiusX: radius, radiusY: radius, ..Default::default() };
        let Some(stops) = self.stops(stops) else { return };
        unsafe {
            if let Ok(b) = self.rt.CreateRadialGradientBrush(&props, None, &stops) {
                self.rt.FillEllipse(&D2D1_ELLIPSE { point: center, radiusX: radius, radiusY: radius }, &b);
            }
        }
    }

    /// Soft drop shadow around a rounded rectangle (nothing is drawn underneath it).
    pub fn shadow(&self, r: Rect, radius: f32, spread: f32, strength: f32) {
        const LAYERS: usize = 10;
        let step = spread / LAYERS as f32;
        for i in 0..LAYERS {
            let grow = step * (i as f32 + 0.5);
            let fade = 1.0 - i as f32 / LAYERS as f32;
            let color = BLACK.alpha(strength * 0.45 * fade * fade);
            self.stroke(r.inflate(grow).offset(0.0, spread * 0.25), radius + grow, color, step);
        }
    }

    /// Connected line segments with round ends, for icons.
    pub fn lines(&self, points: &[(f32, f32)], c: Color, width: f32) {
        let Some(b) = self.solid(c) else { return };
        ROUND_CAPS.with(|style| {
            for pair in points.windows(2) {
                let (from, to) = (point(pair[0].0, pair[0].1), point(pair[1].0, pair[1].1));
                unsafe { self.rt.DrawLine(from, to, &b, width, style.as_ref()) }
            }
        });
    }

    pub fn draw_text(&self, t: &Text, x: f32, y: f32, c: Color) {
        if let Some(b) = self.solid(c) {
            unsafe { self.rt.DrawTextLayout(point(x, y), &t.layout, &b, D2D1_DRAW_TEXT_OPTIONS_CLIP) }
        }
    }

    /// Text with a faint shadow, for legibility over any background.
    pub fn shadowed_text(&self, t: &Text, x: f32, y: f32, c: Color) {
        self.draw_text(t, x, y + 0.8, BLACK.alpha(0.4 * c.3));
        self.draw_text(t, x, y, c);
    }

    /// Single line, centred vertically in `r`.
    pub fn label(&self, text: &str, r: Rect, font: Font, c: Color, align: Align) {
        if let Ok(t) = layout(text, font, r.w, 1, align) {
            self.draw_text(&t, r.x, r.y + (r.h - t.height) / 2.0, c);
        }
    }

    pub fn clipped(&self, r: Rect, f: impl FnOnce()) {
        unsafe {
            self.rt.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
            f();
            self.rt.PopAxisAlignedClip();
        }
    }

    /// Everything drawn inside `f` is scaled and rotated about (cx, cy). `f` receives the
    /// inverse transform, for brushes that must stay fixed.
    pub fn transformed(&self, cx: f32, cy: f32, scale: f32, degrees: f32, f: impl FnOnce(&Matrix3x2)) {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let (a, b) = (cos * scale, sin * scale);
        let (tx, ty) = (cx - a * cx + b * cy, cy - b * cx - a * cy);
        let det = a * a + b * b;
        let inverse = Matrix3x2 {
            M11: a / det,
            M12: -b / det,
            M21: b / det,
            M22: a / det,
            M31: -(tx * a + ty * b) / det,
            M32: -(ty * a - tx * b) / det,
        };
        unsafe {
            self.rt.SetTransform(&Matrix3x2 { M11: a, M12: b, M21: -b, M22: a, M31: tx, M32: ty });
            f(&inverse);
            self.rt.SetTransform(&Matrix3x2::identity());
        }
    }

    /// A brush that paints `image` stretched over `area`, ignoring the current transform
    /// (pass the inverse from `transformed`, or the identity).
    pub fn image_brush(&self, image: &Image, area: Rect, n: &Matrix3x2) -> Option<ID2D1BitmapBrush> {
        let props = D2D1_BITMAP_PROPERTIES { pixelFormat: PIXELS, dpiX: 96.0, dpiY: 96.0 };
        let size = D2D_SIZE_U { width: image.width as u32, height: image.height as u32 };
        let extend = D2D1_BITMAP_BRUSH_PROPERTIES {
            extendModeX: D2D1_EXTEND_MODE_CLAMP,
            extendModeY: D2D1_EXTEND_MODE_CLAMP,
            interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
        };
        let (sx, sy) = (area.w / image.width as f32, area.h / image.height as f32);
        unsafe {
            let data = Some(image.pixels.as_ptr() as _);
            let bitmap = self.rt.CreateBitmap(size, data, image.width as u32 * 4, &props).ok()?;
            let brush = self.rt.CreateBitmapBrush(&bitmap, Some(&extend), None).ok()?;
            brush.SetTransform(&Matrix3x2 {
                M11: sx * n.M11,
                M12: sx * n.M12,
                M21: sy * n.M21,
                M22: sy * n.M22,
                M31: area.x * n.M11 + area.y * n.M21 + n.M31,
                M32: area.x * n.M12 + area.y * n.M22 + n.M32,
            });
            Some(brush)
        }
    }

    pub fn fill_image(&self, s: &Shape, brush: &ID2D1BitmapBrush) {
        unsafe { self.rt.FillGeometry(&s.geometry, brush, None) }
    }
}
