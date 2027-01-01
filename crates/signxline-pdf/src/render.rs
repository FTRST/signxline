use std::fmt;

use hayro::RenderCache;
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::vello_cpu::{
    Pixmap, RasterizerSettings, RenderContext, RenderSettings, Resources, TargetInit,
};
use hayro_interpret::{InterpreterSettings, TransformExt};
use hayro_syntax::page::Page;

use crate::draws::check_page;
use crate::{PageInfo, PdfError};

/// The longest side of an image, in pixels. It fits into the `u16` that the
/// rasterizer uses.
const MAX_SIDE: u64 = 8192;
const MAX_PIXELS: u64 = 32_000_000;

/// How large a page is rendered.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RenderSize {
    /// The width of the image in pixels. The height follows from the page.
    Width(u32),
    /// Pixels per point.
    Scale(f64),
}

/// A rendered page.
#[derive(Clone, PartialEq, Eq)]
pub struct PageImage {
    pub width: u32,
    pub height: u32,
    /// Four bytes per pixel, in rows from the top. Every pixel is opaque.
    pub rgba: Vec<u8>,
}

/// Leaves out the pixels, so that a document can't end up in a log.
impl fmt::Debug for PageImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

/// The width and height of the image in pixels, each at least 1.
pub(crate) fn image_size(page: &PageInfo, size: RenderSize) -> Result<(u16, u16), PdfError> {
    // Converting an `f64` to an integer saturates.
    let pixels = |length: f64| (length.round() as u64).max(1);
    let (width, height) = match size {
        RenderSize::Width(0) => return Err(PdfError::InvalidSize),
        RenderSize::Width(width) => (
            u64::from(width),
            pixels(page.height * f64::from(width) / page.width),
        ),
        RenderSize::Scale(scale) if scale.is_finite() && scale > 0.0 => {
            (pixels(page.width * scale), pixels(page.height * scale))
        }
        RenderSize::Scale(_) => return Err(PdfError::InvalidSize),
    };
    // The product can't overflow, because the sides are checked first.
    if width.max(height) > MAX_SIDE || width * height > MAX_PIXELS {
        return Err(PdfError::ImageTooLarge { width, height });
    }
    Ok((width as u16, height as u16))
}

/// Renders a page on white, with its annotations. `info` belongs to `page`, and `counted`
/// is the same page of another `Pdf`.
pub(crate) fn render<'a>(
    page: &'a Page<'a>,
    counted: &Page<'_>,
    info: &PageInfo,
    size: RenderSize,
) -> Result<PageImage, PdfError> {
    let (width, height) = image_size(info, size)?;
    let how = InterpreterSettings::default();
    check_page(counted, &how);
    // Rounding makes the two scales differ slightly.
    let scale = Affine::scale_non_uniform(
        f64::from(width) / info.width,
        f64::from(height) / info.height,
    );
    let settings = RenderSettings {
        // No threads, even if another crate turns on vello's multithreading.
        num_threads: 0,
        ..RenderSettings::default()
    };
    let mut context = RenderContext::new_with(width, height, settings);
    hayro::render_into(
        page,
        &RenderCache::new(),
        &how,
        &hayro::RenderSettings {
            // The cache cuts positions down to 32 bits: text far outside the
            // page would come back onto it, and only here.
            glyph_caching: false,
            ..hayro::RenderSettings::default()
        },
        &mut context,
        scale * page.initial_transform(true).to_kurbo(),
    );
    context.flush();

    let mut pixmap = Pixmap::new(width, height);
    context.render_with(
        &mut pixmap,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(WHITE),
            ..RasterizerSettings::default()
        },
    );
    let mut rgba = pixmap.take_rgba8(ImageAlphaType::AlphaPremultiplied);
    make_opaque(&mut rgba);
    Ok(PageImage {
        width: width.into(),
        height: height.into(),
        rgba,
    })
}

/// Puts premultiplied pixels on white. Even on a white background, vello's
/// rounding leaves an alpha slightly below 255 where the edge of something
/// transparent is drawn. Opaque pixels are the same premultiplied or not.
fn make_opaque(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let missing = 255 - pixel[3];
        for channel in pixel {
            *channel = channel.saturating_add(missing);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size_of(width: f64, height: f64, size: RenderSize) -> Result<(u16, u16), PdfError> {
        let page = PageInfo {
            number: 1,
            width,
            height,
            rotation: 0,
        };
        image_size(&page, size)
    }

    #[test]
    fn limits_are_inclusive() {
        let full = RenderSize::Scale(1.0);
        assert_eq!(size_of(8192.0, 100.0, full), Ok((8192, 100)));
        assert_eq!(size_of(100.0, 8192.0, full), Ok((100, 8192)));
        assert_eq!(size_of(8000.0, 4000.0, full), Ok((8000, 4000)));

        for (width, height) in [(8193, 100), (100, 8193), (8000, 4001)] {
            assert_eq!(
                size_of(f64::from(width), f64::from(height), full),
                Err(PdfError::ImageTooLarge {
                    width: width as u64,
                    height: height as u64,
                })
            );
        }
    }

    #[test]
    fn sides_are_at_least_one_pixel() {
        let tiny = RenderSize::Scale(f64::MIN_POSITIVE);
        assert_eq!(size_of(612.0, 792.0, tiny), Ok((1, 1)));
        assert_eq!(size_of(2000.0, 1.0, RenderSize::Width(1)), Ok((1, 1)));
    }

    #[test]
    fn make_opaque_puts_pixels_on_white() {
        let mut rgba = [0, 0, 0, 0, 10, 20, 30, 100, 1, 2, 3, 255];
        make_opaque(&mut rgba);
        assert_eq!(rgba, [255, 255, 255, 255, 165, 175, 185, 255, 1, 2, 3, 255]);
    }
}
