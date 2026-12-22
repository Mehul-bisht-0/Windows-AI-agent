//! DirectWrite/Direct2D text rendering for terminal panes.
//!
//! [ADR 0002](../../../cmux-port/DECISIONS/0002-vt-engine-pty-and-renderer.md) binding condition 6 —
//! *correctness before speed*: this is the Direct2D `IDWriteTextLayout`-per-row path. It is the
//! slower of the two planned renderers and exists so that text, font fallback, grapheme clustering
//! and emoji are **right** before an instanced glyph atlas is introduced behind the same interface.
//!
//! Why that order: Windows Terminal's AtlasEngine author measured
//! `IDWriteFontFallback::MapCharacters` as the largest single CPU cost in a terminal renderer, with a
//! source comment calling it "very slow". Neither VT engine on the sprint-1 slate supplies *any*
//! shaping, fallback, or atlas residency, so this is the part of the renderer that is genuinely new
//! work — and the part where being subtly wrong is most visible.
//!
//! ## Scope so far
//!
//! Font resolution and [`CellMetrics`] — the cell box that converts a pane's pixel rectangle into the
//! `(cols, rows)` handed to [`cmux_vt::VtEngine::resize`]. This needs only a DirectWrite factory, so
//! it is fully headless-testable with no window, swap chain or GPU.
//!
//! Still to come: glyph rasterisation into a Direct2D target bound to the pane's DirectComposition
//! visual, then the shared-atlas fast path behind the same interface.

pub mod raster;

use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_METRICS, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL, DWriteCreateFactory, IDWriteFactory,
    IDWriteFontCollection, IDWriteFontFace, IDWriteTextFormat,
};
use windows_core::{HSTRING, Result, w};

/// Default monospace family.
///
/// Cascadia Mono ships with Windows Terminal and recent Windows builds; Consolas is the fallback
/// present on every supported version. cmux's own config can override this.
pub const DEFAULT_FONT_FAMILY: &str = "Cascadia Mono";
/// Always present since Windows Vista, so the last resort never fails.
pub const FALLBACK_FONT_FAMILY: &str = "Consolas";

/// Pixel geometry of one terminal cell.
///
/// A terminal grid is defined by its cell box, so this is what converts a pane's pixel rectangle into
/// `(cols, rows)` for [`cmux_vt::VtEngine::resize`] — and getting it wrong misaligns every glyph and
/// every box-drawing character in the pane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellMetrics {
    pub width: f32,
    pub height: f32,
    /// Distance from the top of the cell to the text baseline.
    pub baseline: f32,
    /// Font size in DIPs these metrics were computed for.
    pub font_size: f32,
}

impl CellMetrics {
    /// Largest grid that fits in a pixel rectangle.
    ///
    /// Always reports at least 1×1: libghostty-vt rejects a zero dimension, and a pane briefly
    /// laid out at zero size during a split must not produce an error.
    pub fn grid_for(&self, width_px: f32, height_px: f32) -> (u16, u16) {
        let cols = (width_px / self.width).floor().max(1.0);
        let rows = (height_px / self.height).floor().max(1.0);
        (cols.min(u16::MAX as f32) as u16, rows.min(u16::MAX as f32) as u16)
    }

    /// Pixel size of a `cols` × `rows` grid.
    pub fn pixels_for(&self, cols: u16, rows: u16) -> (f32, f32) {
        (self.width * f32::from(cols), self.height * f32::from(rows))
    }
}

/// Owns the DirectWrite factory and the resolved font.
pub struct TextRenderer {
    factory: IDWriteFactory,
    format: IDWriteTextFormat,
    metrics: CellMetrics,
    family: String,
}

impl TextRenderer {
    /// Create a renderer for `family` at `font_size` DIPs.
    ///
    /// Falls back to [`FALLBACK_FONT_FAMILY`] when the requested family is unavailable, so a stale
    /// `cmux.json` cannot leave a user with no terminal.
    pub fn new(family: &str, font_size: f32) -> Result<Self> {
        // SAFETY: standard DirectWrite factory creation; the IID matches the requested interface.
        let factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };

        // The fallback must wrap *measurement*, not just format creation: `CreateTextFormat`
        // succeeds for a family that does not exist, because DirectWrite resolves families lazily at
        // layout time. The failure therefore surfaces in `measure`, so both steps are retried
        // together.
        let (format, metrics, resolved) = Self::resolve(&factory, family, font_size)
            .or_else(|_| Self::resolve(&factory, FALLBACK_FONT_FAMILY, font_size))?;

        Ok(Self {
            factory,
            format,
            metrics,
            family: resolved,
        })
    }

    /// Create a text format for `family` and derive its cell metrics, or fail if the family is not
    /// actually installed.
    fn resolve(
        factory: &IDWriteFactory,
        family: &str,
        font_size: f32,
    ) -> Result<(IDWriteTextFormat, CellMetrics, String)> {
        let (format, resolved) = Self::create_format(factory, family, font_size)?;
        let metrics = Self::measure(factory, &format, font_size)?;
        Ok((format, metrics, resolved))
    }

    fn create_format(
        factory: &IDWriteFactory,
        family: &str,
        font_size: f32,
    ) -> Result<(IDWriteTextFormat, String)> {
        let family_w = HSTRING::from(family);
        // SAFETY: all string arguments are NUL-terminated wide strings valid for the call.
        let format = unsafe {
            factory.CreateTextFormat(
                &family_w,
                None::<&IDWriteFontCollection>,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_size,
                w!("en-us"),
            )?
        };
        Ok((format, family.to_owned()))
    }

    /// Derive cell metrics from the font's design metrics.
    ///
    /// Uses design metrics rather than measuring a glyph run because a monospace cell must be
    /// identical for every character — measuring "M" and "i" would disagree for any font that is not
    /// perfectly monospaced, and terminals must not let one wide glyph widen the grid.
    fn measure(
        factory: &IDWriteFactory,
        format: &IDWriteTextFormat,
        font_size: f32,
    ) -> Result<CellMetrics> {
        let face = Self::font_face(factory, format)?;

        let mut font_metrics = DWRITE_FONT_METRICS::default();
        // SAFETY: `face` is a live font face; the out-parameter is a valid struct.
        unsafe { face.GetMetrics(&mut font_metrics) };

        let units_per_em = f32::from(font_metrics.designUnitsPerEm);
        let scale = font_size / units_per_em;

        // Advance width of U+0020; every cell in a monospace font shares it.
        let space = Self::advance_width(&face, ' ')?;
        let width = (space as f32 * scale).max(1.0);

        let ascent = f32::from(font_metrics.ascent) * scale;
        let descent = f32::from(font_metrics.descent) * scale;
        let line_gap = f32::from(font_metrics.lineGap) * scale;
        let height = (ascent + descent + line_gap).max(1.0);

        Ok(CellMetrics {
            width,
            height,
            baseline: ascent,
            font_size,
        })
    }

    fn font_face(factory: &IDWriteFactory, format: &IDWriteTextFormat) -> Result<IDWriteFontFace> {
        // Resolve family → font → face. A text format created against the system collection reports
        // it here; fall back to asking the factory directly if it does not.
        let collection = match unsafe { format.GetFontCollection() } {
            Ok(collection) => collection,
            Err(_) => {
                let mut system: Option<IDWriteFontCollection> = None;
                // SAFETY: valid out-pointer; `false` = do not check for updates.
                unsafe { factory.GetSystemFontCollection(&mut system, false)? };
                system.ok_or_else(windows_core::Error::from_thread)?
            }
        };

        // SAFETY: buffer is sized from the reported length plus room for the NUL.
        let mut name = vec![0u16; unsafe { format.GetFontFamilyNameLength() } as usize + 1];
        unsafe { format.GetFontFamilyName(&mut name)? };

        let mut index = 0u32;
        let mut exists = windows_core::BOOL(0);
        // SAFETY: `name` is NUL-terminated; both out-parameters are valid.
        unsafe {
            collection.FindFamilyName(windows_core::PCWSTR(name.as_ptr()), &mut index, &mut exists)?
        };
        if !exists.as_bool() {
            return Err(windows_core::Error::from_hresult(
                windows::Win32::Foundation::E_FAIL,
            ));
        }

        // SAFETY: `index` was reported as existing by FindFamilyName.
        let family = unsafe { collection.GetFontFamily(index)? };
        let font = unsafe {
            family.GetFirstMatchingFont(
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
            )?
        };
        unsafe { font.CreateFontFace() }
    }

    /// Advance width of one character in design units.
    fn advance_width(face: &IDWriteFontFace, ch: char) -> Result<u16> {
        let codepoint = [ch as u32];
        let mut glyph_index = [0u16; 1];
        // SAFETY: one codepoint in, one glyph index out.
        unsafe { face.GetGlyphIndices(codepoint.as_ptr(), 1, glyph_index.as_mut_ptr())? };

        let mut glyph_metrics =
            [windows::Win32::Graphics::DirectWrite::DWRITE_GLYPH_METRICS::default(); 1];
        // SAFETY: one glyph index in, one metrics struct out; `false` = not sideways.
        unsafe {
            face.GetDesignGlyphMetrics(glyph_index.as_ptr(), 1, glyph_metrics.as_mut_ptr(), false)?
        };
        Ok(glyph_metrics[0].advanceWidth as u16)
    }

    pub fn metrics(&self) -> CellMetrics {
        self.metrics
    }

    /// The font family actually in use, which may be the fallback.
    pub fn family(&self) -> &str {
        &self.family
    }

    pub fn factory(&self) -> &IDWriteFactory {
        &self.factory
    }

    pub fn format(&self) -> &IDWriteTextFormat {
        &self.format
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_a_monospace_font_and_reports_sane_metrics() {
        let renderer = TextRenderer::new(DEFAULT_FONT_FAMILY, 14.0).expect("renderer");
        let metrics = renderer.metrics();

        assert!(metrics.width > 0.0, "cell width must be positive");
        assert!(metrics.height > 0.0, "cell height must be positive");
        assert!(
            metrics.height > metrics.width,
            "a monospace cell is taller than it is wide; got {metrics:?}"
        );
        assert!(
            metrics.baseline > 0.0 && metrics.baseline < metrics.height,
            "baseline must sit inside the cell; got {metrics:?}"
        );
        assert_eq!(metrics.font_size, 14.0);
    }

    #[test]
    fn unknown_family_falls_back_rather_than_failing() {
        // A stale cmux.json must not leave the user with no terminal at all.
        let renderer =
            TextRenderer::new("No Such Font Family Exists 12345", 14.0).expect("should fall back");
        assert!(renderer.metrics().width > 0.0);
    }

    #[test]
    fn metrics_scale_with_font_size() {
        let small = TextRenderer::new(DEFAULT_FONT_FAMILY, 10.0).expect("small");
        let large = TextRenderer::new(DEFAULT_FONT_FAMILY, 20.0).expect("large");
        assert!(
            large.metrics().width > small.metrics().width,
            "20pt cells must be wider than 10pt: {:?} vs {:?}",
            large.metrics(),
            small.metrics()
        );
        assert!(large.metrics().height > small.metrics().height);
    }

    #[test]
    fn grid_geometry_round_trips() {
        let metrics = CellMetrics {
            width: 8.0,
            height: 17.0,
            baseline: 13.0,
            font_size: 14.0,
        };
        assert_eq!(metrics.grid_for(800.0, 425.0), (100, 25));
        let (w, h) = metrics.pixels_for(100, 25);
        assert_eq!((w, h), (800.0, 425.0));
    }

    #[test]
    fn degenerate_pane_size_still_yields_a_usable_grid() {
        // Panes are briefly laid out at zero size mid-split; libghostty-vt rejects a zero dimension,
        // so the floor of 1x1 is load-bearing rather than cosmetic.
        let metrics = CellMetrics {
            width: 8.0,
            height: 17.0,
            baseline: 13.0,
            font_size: 14.0,
        };
        assert_eq!(metrics.grid_for(0.0, 0.0), (1, 1));
        assert_eq!(metrics.grid_for(3.0, 4.0), (1, 1));
    }
}
