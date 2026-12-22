//! Drawing a pane's grid into its DirectComposition visual.
//!
//! Joins the two halves built in sprint 1: [`cmux_render`] turns rows of text into pixels, and the
//! portal positions a visual. This is the bridge — a `IDCompositionSurface` per pane, drawn through
//! the **shared** Direct2D device ([ADR 0002](../../../../cmux-port/DECISIONS/0002-vt-engine-pty-and-renderer.md)).
//!
//! A surface is reallocated only when the pane's pixel size changes. `BeginDraw` returns an
//! `IDXGISurface` plus an offset into a possibly-larger atlas that DirectComposition manages itself,
//! so the offset has to be honoured when constructing the Direct2D bitmap or everything draws in the
//! wrong place.

use cmux_render::raster::{Rasteriser, Rgba};
use cmux_render::TextRenderer;
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    ID2D1Bitmap1,
};
use windows::Win32::Graphics::DirectComposition::{IDCompositionDesktopDevice, IDCompositionSurface};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM};
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows_core::Result;

/// A pane's drawable surface.
pub struct PaneSurface {
    surface: IDCompositionSurface,
    width: u32,
    height: u32,
}

/// Clamp a requested surface size to something DirectComposition will accept.
///
/// Panes are briefly laid out at zero size during a split, and `CreateSurface` rejects a zero
/// dimension outright, so this floor is load-bearing rather than cosmetic.
fn clamp_size(width: u32, height: u32) -> (u32, u32) {
    (width.max(1), height.max(1))
}

impl PaneSurface {
    /// Allocate a surface of the given pixel size.
    pub fn new(device: &IDCompositionDesktopDevice, width: u32, height: u32) -> Result<Self> {
        let (width, height) = clamp_size(width, height);
        // SAFETY: non-zero dimensions; premultiplied BGRA matches what Direct2D draws.
        let surface = unsafe {
            device.CreateSurface(
                width,
                height,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ALPHA_MODE_PREMULTIPLIED,
            )?
        };
        Ok(Self {
            surface,
            width,
            height,
        })
    }

    /// The underlying surface, to be handed to `IDCompositionVisual2::SetContent`.
    pub fn content(&self) -> &IDCompositionSurface {
        &self.surface
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Whether this surface still matches a requested size.
    pub fn matches(&self, width: u32, height: u32) -> bool {
        (self.width, self.height) == clamp_size(width, height)
    }

    /// Draw `rows` into the surface.
    ///
    /// Returns the composition offset so callers can reason about placement; the draw itself already
    /// accounts for it.
    pub fn draw(
        &self,
        raster: &Rasteriser,
        text: &TextRenderer,
        rows: &[String],
        background: Rgba,
        border: Option<Rgba>,
    ) -> Result<POINT> {
        let update = RECT {
            left: 0,
            top: 0,
            right: self.width as i32,
            bottom: self.height as i32,
        };
        let mut offset = POINT::default();

        // SAFETY: the update rect is within the surface bounds; `offset` is a valid out-parameter.
        let dxgi: IDXGISurface = unsafe { self.surface.BeginDraw(Some(&update), &mut offset) }
            .map_err(|e| { eprintln!("surface: BeginDraw failed: {e}"); e })?;

        let result = self.draw_into(raster, text, rows, background, border, &dxgi, offset);

        // EndDraw must run even if drawing failed, or the surface stays locked and every later frame
        // fails too.
        // SAFETY: matches the BeginDraw above.
        let end = unsafe { self.surface.EndDraw() };

        result?;
        end?;
        Ok(offset)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_into(
        &self,
        raster: &Rasteriser,
        text: &TextRenderer,
        rows: &[String],
        background: Rgba,
        border: Option<Rgba>,
        dxgi: &IDXGISurface,
        offset: POINT,
    ) -> Result<()> {
        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            // TARGET | CANNOT_DRAW is the documented combination for a DirectComposition
            // BeginDraw surface: TARGET makes it a device-context target, CANNOT_DRAW declares it
            // unusable as a *source*. (It does not mean "cannot be drawn into".)
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: std::mem::ManuallyDrop::new(None),
        };

        // SAFETY: `dxgi` is the surface BeginDraw just handed us, valid until EndDraw.
        let bitmap: ID2D1Bitmap1 =
            unsafe { raster.context().CreateBitmapFromDxgiSurface(dxgi, Some(&properties)) }
                .map_err(|e| { eprintln!("surface: CreateBitmapFromDxgiSurface failed: {e}"); e })?;

        // DirectComposition may hand back a sub-rectangle of a larger shared atlas, so shift the
        // drawing origin by the reported offset. Ignoring it is the classic "everything renders in
        // the corner of the wrong pane" bug.
        raster
            .draw_pane(
                &bitmap,
                text,
                rows,
                background,
                offset.x as f32,
                offset.y as f32,
                border,
            )
            .map_err(|e| { eprintln!("surface: draw_pane failed: {e}"); e })
    }
}

#[cfg(test)]
mod tests {
    use super::clamp_size;

    #[test]
    fn zero_sizes_are_floored_to_one_pixel() {
        // CreateSurface rejects a zero dimension, and panes are briefly zero-sized mid-split.
        assert_eq!(clamp_size(0, 0), (1, 1));
        assert_eq!(clamp_size(0, 600), (1, 600));
        assert_eq!(clamp_size(800, 0), (800, 1));
    }

    #[test]
    fn ordinary_sizes_pass_through_unchanged() {
        assert_eq!(clamp_size(800, 600), (800, 600));
        assert_eq!(clamp_size(1, 1), (1, 1));
    }
}
