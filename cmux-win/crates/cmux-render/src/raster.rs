//! Direct2D glyph rasterisation — the correctness path.
//!
//! [ADR 0002](../../../../cmux-port/DECISIONS/0002-vt-engine-pty-and-renderer.md) binding condition 6:
//! one `IDWriteTextLayout` per row, drawn with Direct2D. Slower than an instanced glyph atlas, but it
//! gets font fallback, grapheme clustering, ligatures and emoji right *for free* by letting
//! DirectWrite do the shaping — which is the part a hand-rolled atlas has to re-earn.
//!
//! Rendering targets a `ID2D1Bitmap1`, so the same code path serves both a WIC bitmap (headless, for
//! tests and CI) and a DirectComposition surface (on screen). Nothing here knows which it is.

use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_MAP_OPTIONS_READ, D2D1CreateFactory, ID2D1Bitmap1,
    ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows_core::{Interface, Result};

use crate::{CellMetrics, TextRenderer};

/// A straight RGBA colour, 0–1 per channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Opaque black — cmux's default terminal background.
    pub const BLACK: Self = Self::new(0.0, 0.0, 0.0, 1.0);
    /// Near-white default foreground.
    pub const FOREGROUND: Self = Self::new(0.85, 0.85, 0.85, 1.0);
    /// cmux's accent blue (#4C8DFF) — the focused-pane border, and later the notification ring.
    pub const ACCENT: Self = Self::new(0.298, 0.553, 1.0, 1.0);

    fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

/// Owns the Direct2D factory and a device context.
///
/// One of these is shared across every pane: ADR 0002 requires a **shared device**, because a device
/// (and later a glyph atlas) per pane is what makes 24 panes exceed the memory gate.
pub struct Rasteriser {
    _factory: ID2D1Factory1,
    context: ID2D1DeviceContext,
    foreground: ID2D1SolidColorBrush,
}

impl Rasteriser {
    /// Build a rasteriser on a software (WARP-free) D2D device backed by `d3d_device`.
    ///
    /// Passing the app's existing `ID3D11Device` is what keeps this a *shared* device rather than a
    /// second one.
    pub fn new(d3d_device: &windows_core::IUnknown) -> Result<Self> {
        // SAFETY: standard factory creation; the type parameter fixes the requested interface.
        let factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };

        let dxgi: windows::Win32::Graphics::Dxgi::IDXGIDevice = d3d_device.cast()?;
        // SAFETY: `dxgi` is a live DXGI device obtained from the D3D11 device.
        let device = unsafe { factory.CreateDevice(&dxgi)? };
        // SAFETY: creating a context on a device we just created.
        let context = unsafe { device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };

        // SAFETY: the context has no target yet, which is fine for brush creation.
        let foreground = unsafe {
            context.CreateSolidColorBrush(&Rgba::FOREGROUND.to_d2d(), None)?
        };

        Ok(Self {
            _factory: factory,
            context,
            foreground,
        })
    }

    pub fn context(&self) -> &ID2D1DeviceContext {
        &self.context
    }

    /// Draw `rows` of text into `target`.
    ///
    /// Each row becomes one `IDWriteTextLayout` positioned at its baseline. Rows beyond the target's
    /// height are skipped rather than clipped, so an over-long grid cannot scribble outside the pane.
    pub fn draw_rows(
        &self,
        target: &ID2D1Bitmap1,
        text: &TextRenderer,
        rows: &[String],
        background: Rgba,
    ) -> Result<()> {
        self.draw_rows_at(target, text, rows, background, 0.0, 0.0)
    }

    /// Draw `rows` into `target` offset by `(origin_x, origin_y)` pixels.
    ///
    /// DirectComposition can hand back a sub-rectangle of a larger shared atlas from `BeginDraw`, so
    /// the reported offset must shift the drawing origin. Ignoring it is the classic "everything
    /// renders in the corner of the wrong pane" bug.
    pub fn draw_rows_at(
        &self,
        target: &ID2D1Bitmap1,
        text: &TextRenderer,
        rows: &[String],
        background: Rgba,
        origin_x: f32,
        origin_y: f32,
    ) -> Result<()> {
        self.draw_pane(target, text, rows, background, origin_x, origin_y, None)
    }

    /// Draw a pane, optionally outlined in `border`.
    ///
    /// The outline is how cmux shows which pane has focus — and the same mechanism sprint 5 reuses
    /// for the notification ring.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_pane(
        &self,
        target: &ID2D1Bitmap1,
        text: &TextRenderer,
        rows: &[String],
        background: Rgba,
        origin_x: f32,
        origin_y: f32,
        border: Option<Rgba>,
    ) -> Result<()> {
        let metrics = text.metrics();
        // SAFETY: `target` is a bitmap created with D2D1_BITMAP_OPTIONS_TARGET.
        unsafe {
            self.context.SetTarget(target);
            self.context.BeginDraw();
            self.context.Clear(Some(&background.to_d2d()));
        }

        let size = unsafe { target.GetSize() };
        for (index, row) in rows.iter().enumerate() {
            let top = metrics.height * index as f32;
            if top + metrics.height > size.height + f32::EPSILON {
                break;
            }
            if row.trim().is_empty() {
                continue;
            }
            self.draw_row(text, row, origin_y + top, origin_x, size.width, &metrics)?;
        }

        if let Some(colour) = border {
            self.stroke_border(size, origin_x, origin_y, colour)?;
        }

        // SAFETY: matches the BeginDraw above.
        unsafe { self.context.EndDraw(None, None)? };
        // Release the target so the bitmap can be mapped or presented.
        unsafe { self.context.SetTarget(None) };
        Ok(())
    }

    /// Outline the drawable area, inset by half the stroke so the line is not clipped.
    fn stroke_border(
        &self,
        size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F,
        origin_x: f32,
        origin_y: f32,
        colour: Rgba,
    ) -> Result<()> {
        const STROKE: f32 = 2.0;
        let inset = STROKE / 2.0;
        let rect = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
            left: origin_x + inset,
            top: origin_y + inset,
            right: origin_x + size.width - inset,
            bottom: origin_y + size.height - inset,
        };
        // SAFETY: a target is set and BeginDraw is active for the duration of this call.
        let brush = unsafe { self.context.CreateSolidColorBrush(&colour.to_d2d(), None)? };
        unsafe { self.context.DrawRectangle(&rect, &brush, STROKE, None) };
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_row(
        &self,
        text: &TextRenderer,
        row: &str,
        top: f32,
        left: f32,
        width: f32,
        metrics: &CellMetrics,
    ) -> Result<()> {
        let wide: Vec<u16> = row.encode_utf16().collect();
        // SAFETY: the format outlives the layout; the slice is valid for the call.
        let layout = unsafe {
            text.factory()
                .CreateTextLayout(&wide, text.format(), width, metrics.height)?
        };

        // DrawTextLayout places the layout's top-left at the origin, so pass the row top rather than
        // the baseline — DirectWrite applies the font's own ascent within the line box.
        //
        // ENABLE_COLOR_FONT is what makes colour emoji render as colour rather than as monochrome
        // fallback glyphs.
        // SAFETY: a target is set by the caller and BeginDraw is active.
        unsafe {
            self.context.DrawTextLayout(
                windows_numerics::Vector2 { X: left, Y: top },
                &layout,
                &self.foreground,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
        Ok(())
    }

    /// Create an offscreen render target of the given pixel size.
    pub fn create_target(&self, width: u32, height: u32) -> Result<ID2D1Bitmap1> {
        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        // SAFETY: valid size and properties; no initial data.
        unsafe {
            self.context.CreateBitmap(
                windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width, height },
                None,
                0,
                &properties,
            )
        }
    }

    /// Copy a render target into a CPU-readable bitmap and report how many pixels are non-background.
    ///
    /// The headless correctness check: proves glyphs actually rasterised, with no window and no
    /// presentation. A pane that renders nothing returns zero.
    pub fn count_drawn_pixels(&self, target: &ID2D1Bitmap1) -> Result<u32> {
        let size = unsafe { target.GetPixelSize() };
        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            // CPU_READ requires CANNOT_DRAW — a staging bitmap, not a target.
            bitmapOptions: D2D1_BITMAP_OPTIONS_CANNOT_DRAW
                | windows::Win32::Graphics::Direct2D::D2D1_BITMAP_OPTIONS_CPU_READ,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        // SAFETY: staging bitmap matching the target's size and format.
        let staging = unsafe { self.context.CreateBitmap(size, None, 0, &properties)? };
        // SAFETY: both bitmaps share size and pixel format.
        unsafe { staging.CopyFromBitmap(None, target, None)? };

        // SAFETY: the bitmap was created CPU_READ, so mapping is permitted.
        let mapped = unsafe { staging.Map(D2D1_MAP_OPTIONS_READ)? };
        let mut drawn = 0u32;
        for y in 0..size.height {
            // SAFETY: `bits` is valid for `pitch * height` bytes while mapped.
            let row = unsafe {
                std::slice::from_raw_parts(
                    mapped.bits.add((y * mapped.pitch) as usize),
                    (size.width * 4) as usize,
                )
            };
            let (pixels, _) = row.as_chunks::<4>();
            for pixel in pixels {
                // Any non-zero colour channel means something was drawn over the cleared background.
                if pixel[0] != 0 || pixel[1] != 0 || pixel[2] != 0 {
                    drawn += 1;
                }
            }
        }
        // SAFETY: matches the Map above.
        unsafe { staging.Unmap()? };
        Ok(drawn)
    }
}

/// Create a minimal D3D11 device for offscreen rendering.
///
/// The app passes its own shared device; tests need one of their own.
pub fn create_test_d3d_device() -> Result<windows_core::IUnknown> {
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    };

    let mut device: Option<ID3D11Device> = None;
    // SAFETY: standard device creation. BGRA support is required for Direct2D interop.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
    }
    device
        .map(|d| d.cast::<windows_core::IUnknown>())
        .transpose()?
        .ok_or_else(windows_core::Error::from_thread)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DEFAULT_FONT_FAMILY;

    fn rasteriser() -> (Rasteriser, TextRenderer) {
        let device = create_test_d3d_device().expect("d3d device");
        let raster = Rasteriser::new(&device).expect("rasteriser");
        let text = TextRenderer::new(DEFAULT_FONT_FAMILY, 14.0).expect("text renderer");
        (raster, text)
    }

    /// The correctness check: text actually becomes pixels.
    #[test]
    fn text_rasterises_to_pixels() {
        let (raster, text) = rasteriser();
        let metrics = text.metrics();
        let (w, h) = metrics.pixels_for(40, 3);

        let target = raster
            .create_target(w.ceil() as u32, h.ceil() as u32)
            .expect("target");
        raster
            .draw_rows(
                &target,
                &text,
                &["hello cmux".to_string()],
                Rgba::BLACK,
            )
            .expect("draw");

        let drawn = raster.count_drawn_pixels(&target).expect("readback");
        assert!(
            drawn > 50,
            "expected glyph pixels on a black background, got {drawn}"
        );
    }

    /// An empty grid must draw nothing — this is what makes idle panes free.
    #[test]
    fn blank_rows_draw_nothing() {
        let (raster, text) = rasteriser();
        let target = raster.create_target(320, 51).expect("target");
        raster
            .draw_rows(&target, &text, &["   ".to_string(), String::new()], Rgba::BLACK)
            .expect("draw");
        assert_eq!(
            raster.count_drawn_pixels(&target).expect("readback"),
            0,
            "whitespace-only rows must not rasterise"
        );
    }

    /// More text must mean more ink — guards against drawing only the first row.
    #[test]
    fn more_rows_mean_more_pixels() {
        let (raster, text) = rasteriser();
        let metrics = text.metrics();
        let (w, h) = metrics.pixels_for(40, 4);
        let (w, h) = (w.ceil() as u32, h.ceil() as u32);

        let one = raster.create_target(w, h).expect("target one");
        raster
            .draw_rows(&one, &text, &["AAAA".to_string()], Rgba::BLACK)
            .expect("draw one");
        let one_px = raster.count_drawn_pixels(&one).expect("readback one");

        let three = raster.create_target(w, h).expect("target three");
        raster
            .draw_rows(
                &three,
                &text,
                &[
                    "AAAA".to_string(),
                    "AAAA".to_string(),
                    "AAAA".to_string(),
                ],
                Rgba::BLACK,
            )
            .expect("draw three");
        let three_px = raster.count_drawn_pixels(&three).expect("readback three");

        assert!(
            three_px > one_px * 2,
            "three rows should produce roughly 3x the ink of one: {one_px} vs {three_px}"
        );
    }

    /// Rows past the bottom of the target are dropped, not clipped into the pane above.
    #[test]
    fn rows_beyond_the_target_are_skipped() {
        let (raster, text) = rasteriser();
        let metrics = text.metrics();
        // A target exactly one row tall.
        let (w, h) = metrics.pixels_for(20, 1);
        let target = raster
            .create_target(w.ceil() as u32, h.ceil() as u32)
            .expect("target");

        let rows: Vec<String> = (0..10).map(|_| "XXXX".to_string()).collect();
        raster
            .draw_rows(&target, &text, &rows, Rgba::BLACK)
            .expect("draw");

        // Drawing succeeded without error and produced ink from the one visible row.
        assert!(raster.count_drawn_pixels(&target).expect("readback") > 0);
    }
}
