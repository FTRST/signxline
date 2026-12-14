//! Rendering, compared with the images in `tests/golden`.
//!
//! `SIGNXLINE_BLESS=1 cargo test -p signxline-pdf --test render` writes those
//! images. Look at each new one before it is committed.

mod common;

use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::path::Path;

use common::Page;
use lopdf::dictionary;
use signxline_pdf::{Document, PageImage, PdfError, RenderSize};

const WHITE: [u8; 4] = [255; 4];
const BLACK: [u8; 4] = [0, 0, 0, 255];

/// The widest golden image, which keeps the files small.
const GOLDEN_WIDTH: u32 = 480;

fn open(doc: lopdf::Document) -> Document {
    Document::open(common::save_classic(doc)).expect("the file must open")
}

/// A Letter page with this content.
fn page(content: &str) -> Page {
    Page {
        content: content.into(),
        ..Default::default()
    }
}

/// An empty page of this size.
fn empty(width: f64, height: f64) -> Document {
    let page = Page {
        media_box: [0.0, 0.0, width, height],
        ..page("")
    };
    open(common::document(&[page]))
}

#[track_caller]
fn render(doc: &Document, size: RenderSize) -> PageImage {
    let image = doc.render(1, size).expect("an image");
    let pixels = image.width as usize * image.height as usize;
    assert_eq!(image.rgba.len(), pixels * 4);
    image
}

#[track_caller]
fn size(doc: &Document, size: RenderSize) -> (u32, u32) {
    let image = render(doc, size);
    (image.width, image.height)
}

fn pixels(image: &PageImage) -> &[[u8; 4]] {
    image.rgba.as_chunks::<4>().0
}

/// The pixel at a position in the displayed page, in points.
fn pixel_at(image: &PageImage, scale: f64, x: f64, y: f64) -> [u8; 4] {
    let (column, row) = ((x * scale) as usize, (y * scale) as usize);
    pixels(image)[row * image.width as usize + column]
}

/// Checks where the page isn't white, without the golden file. The box is
/// `[left, top, right, bottom]` in the displayed page, in points.
#[track_caller]
fn assert_ink_box(image: &PageImage, scale: f64, expected: [f64; 4], tolerance: f64) {
    let mut ink: Option<[usize; 4]> = None;
    for (at, pixel) in pixels(image).iter().enumerate() {
        if *pixel != WHITE {
            let (x, y) = (at % image.width as usize, at / image.width as usize);
            let [left, top, right, bottom] = ink.unwrap_or([x, y, x + 1, y + 1]);
            let (right, bottom) = (right.max(x + 1), bottom.max(y + 1));
            ink = Some([left.min(x), top.min(y), right, bottom]);
        }
    }
    let ink = ink.expect("the page is white");
    let ink = ink.map(|side| side as f64 / scale);
    let close = |(side, expected): (&f64, &f64)| (side - expected).abs() <= tolerance;
    assert!(
        ink.iter().zip(&expected).all(close),
        "the ink is in {ink:?}, not in {expected:?}"
    );
}

/// Compares two images. A pixel differs when a channel is off by more than 16:
/// anti-aliasing can depend on the processor. At most 5% of the ink may differ,
/// which is every pixel that isn't white in both images. A share of the whole
/// page would let a missing line of text pass.
fn compare(actual: &PageImage, expected: &PageImage) -> Result<(), String> {
    if (actual.width, actual.height) != (expected.width, expected.height) {
        return Err(format!("{actual:?} and {expected:?} differ in size"));
    }
    let differs = |(a, b): (&[u8; 4], &[u8; 4])| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 16);
    let pairs = || pixels(actual).iter().zip(pixels(expected));
    let ink = pairs()
        .filter(|(a, b)| **a != WHITE || **b != WHITE)
        .count();
    let different = pairs().filter(|pair| differs(*pair)).count();
    if different * 20 > ink {
        return Err(format!("{different} of {ink} inked pixels differ"));
    }
    Ok(())
}

/// Compares the image with `tests/golden/<name>.png`, or writes that file when
/// `SIGNXLINE_BLESS` is 1.
#[track_caller]
fn assert_golden(name: &str, image: &PageImage) {
    assert!(image.width <= GOLDEN_WIDTH);
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let path = directory.join(format!("{name}.png"));
    if std::env::var_os("SIGNXLINE_BLESS").is_some_and(|value| value == "1") {
        fs::create_dir_all(&directory).expect("create the directory");
        write_png(&path, image);
        return;
    }
    assert!(
        path.is_file(),
        "{} is missing, set SIGNXLINE_BLESS=1 to write it",
        path.display()
    );
    if let Err(difference) = compare(image, &read_png(&path)) {
        panic!(
            "{difference} from {}. If that is intended, set SIGNXLINE_BLESS=1 to write it again",
            path.display()
        );
    }
}

fn write_png(path: &Path, image: &PageImage) {
    let file = BufWriter::new(File::create(path).expect("create the file"));
    let mut encoder = png::Encoder::new(file, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header().expect("write the header");
    writer
        .write_image_data(&image.rgba)
        .expect("write the pixels");
    writer.finish().expect("finish the file");
}

fn read_png(path: &Path) -> PageImage {
    let file = BufReader::new(File::open(path).expect("open the file"));
    let mut reader = png::Decoder::new(file).read_info().expect("a PNG");
    let mut rgba = vec![0; reader.output_buffer_size().expect("a size")];
    let info = reader.next_frame(&mut rgba).expect("the pixels");
    let format = (info.color_type, info.bit_depth);
    assert_eq!(format, (png::ColorType::Rgba, png::BitDepth::Eight));
    PageImage {
        width: info.width,
        height: info.height,
        rgba,
    }
}

#[test]
fn letter_page_sizes() {
    let doc = empty(612.0, 792.0);
    for (width, height) in [(480, 621), (960, 1242), (1600, 2071)] {
        assert_eq!(size(&doc, RenderSize::Width(width)), (width, height));
    }
}

#[test]
fn scale_two() {
    let doc = empty(612.0, 792.0);
    assert_eq!(size(&doc, RenderSize::Scale(2.0)), (1224, 1584));
}

#[test]
fn rotated_page_is_wide() {
    let page = Page {
        rotate: Some(90),
        ..Default::default()
    };
    let doc = open(common::document(&[page]));
    assert_eq!(size(&doc, RenderSize::Width(792)), (792, 612));
}

#[test]
fn very_flat_page_has_a_height() {
    let doc = empty(2000.0, 1.0);
    assert_eq!(size(&doc, RenderSize::Width(480)), (480, 1));
}

#[test]
fn invalid_sizes() {
    let doc = empty(612.0, 792.0);
    let sizes = [
        RenderSize::Width(0),
        RenderSize::Scale(0.0),
        RenderSize::Scale(-1.0),
        RenderSize::Scale(f64::NAN),
        RenderSize::Scale(f64::INFINITY),
    ];
    for size in sizes {
        assert_eq!(doc.render(1, size), Err(PdfError::InvalidSize), "{size:?}");
    }
}

#[test]
fn too_large() {
    let letter = empty(612.0, 792.0);
    let square = empty(500.0, 500.0);
    let table = [
        (&letter, RenderSize::Width(8193), (8193, 10603)),
        (&letter, RenderSize::Width(8000), (8000, 10353)),
        // Each side is allowed, but not 36 million pixels.
        (&square, RenderSize::Width(6000), (6000, 6000)),
        // Sizes that don't fit into the integers are still reported.
        (
            &letter,
            RenderSize::Width(u32::MAX),
            (4_294_967_295, 5_558_192_970),
        ),
        (&letter, RenderSize::Scale(f64::MAX), (u64::MAX, u64::MAX)),
    ];
    for (doc, size, (width, height)) in table {
        let error = PdfError::ImageTooLarge { width, height };
        assert_eq!(doc.render(1, size), Err(error), "{size:?}");
    }
}

#[test]
fn page_out_of_range() {
    let doc = empty(612.0, 792.0);
    for page in [0, 2] {
        assert_eq!(
            doc.render(page, RenderSize::Width(480)),
            Err(PdfError::PageOutOfRange { page, pages: 1 })
        );
    }
}

#[test]
fn second_page_is_rendered() {
    let black = page("-10 -10 700 900 re f");
    let doc = open(common::document(&[page(""), black]));
    let image = doc.render(2, RenderSize::Width(48)).expect("an image");
    assert!(pixels(&image).iter().all(|pixel| *pixel == BLACK));
}

#[test]
fn background_is_opaque_white() {
    let image = render(&empty(612.0, 792.0), RenderSize::Width(480));
    assert!(pixels(&image).iter().all(|pixel| *pixel == WHITE));
}

/// Where a transparent shape has a soft edge, the rasterizer's rounding can
/// leave a pixel that isn't quite opaque.
#[test]
fn transparent_shapes_are_opaque_in_the_image() {
    let content = "/Half gs 100 100 m 500 130 l 300 700 l f";
    let mut doc = common::document(&[page(content)]);
    let half = dictionary! { "Type" => "ExtGState", "ca" => 0.5 };
    common::add_resource(&mut doc, 1, "ExtGState", "Half", half);
    let image = render(&open(doc), RenderSize::Width(612));

    assert!(pixels(&image).iter().all(|pixel| pixel[3] == 255));
    let inside = pixel_at(&image, 1.0, 300.0, 500.0);
    assert!(
        inside[..3].iter().all(|channel| channel.abs_diff(127) <= 2),
        "{inside:?} is not half black on white"
    );
}

#[test]
fn debug_output_has_no_pixels() {
    let image = PageImage {
        width: 2,
        height: 1,
        rgba: vec![7; 8],
    };
    assert_eq!(
        format!("{image:?}"),
        "PageImage { width: 2, height: 1, .. }"
    );
}

#[test]
fn golden_text() {
    let content = "BT /F1 24 Tf 72 700 Td (Please sign here) Tj ET";
    let doc = open(common::document(&[page(content)]));
    let image = render(&doc, RenderSize::Width(GOLDEN_WIDTH));
    // The baseline is at 92, and the text is 178.75 points wide.
    assert_ink_box(&image, 480.0 / 612.0, [73.8, 74.7, 249.8, 97.0], 3.0);
    assert_golden("text", &image);
}

#[test]
fn golden_rotated_crop_box() {
    let page = Page {
        media_box: [0.0, 0.0, 700.0, 900.0],
        crop_box: Some([50.0, 60.0, 662.0, 852.0]),
        rotate: Some(90),
        // The rectangle is outside the crop box.
        ..page("0 0 45 55 re f BT /F1 24 Tf 150 700 Td (Please sign here) Tj ET")
    };
    let doc = open(common::document(&[page]));
    let image = render(&doc, RenderSize::Width(GOLDEN_WIDTH));
    // The text starts at (640, 100) and runs down, with its top to the right.
    assert_ink_box(&image, 480.0 / 792.0, [635.0, 101.8, 657.3, 277.8], 3.0);
    assert_golden("rotated_crop_box", &image);
}

#[test]
fn golden_image() {
    // Red grows to the right and green grows downwards.
    let side: u32 = 32;
    let ramp = |at: u32| (at * 255 / (side - 1)) as u8;
    let rgb = (0..side * side)
        .flat_map(|at| [ramp(at % side), ramp(at / side), 128])
        .collect();

    let content = "q 200 0 0 100 100 500 cm /Im Do Q";
    let mut doc = common::document(&[page(content)]);
    let gradient = common::add_image(&mut doc, side, side, rgb);
    common::add_resource(&mut doc, 1, "XObject", "Im", gradient);
    let image = render(&open(doc), RenderSize::Width(GOLDEN_WIDTH));

    let scale = 480.0 / 612.0;
    assert_ink_box(&image, scale, [100.0, 192.0, 300.0, 292.0], 2.0);
    let corners = [
        ((103.0, 195.0), [0, 0, 128, 255]),
        ((297.0, 195.0), [255, 0, 128, 255]),
        ((103.0, 289.0), [0, 255, 128, 255]),
        ((297.0, 289.0), [255, 255, 128, 255]),
    ];
    for ((x, y), expected) in corners {
        let pixel = pixel_at(&image, scale, x, y);
        let close = pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 24);
        assert!(close, "{pixel:?} at ({x}, {y}) is not {expected:?}");
    }
    assert_golden("image", &image);
}

#[test]
fn golden_form_field() {
    // The page itself is empty, so all the ink is the field's.
    let mut doc = common::document(&[page("")]);
    common::add_filled_field(&mut doc, 1, [100.0, 500.0, 300.0, 530.0], "Filled in");
    let image = render(&open(doc), RenderSize::Width(GOLDEN_WIDTH));
    // The text starts at 104, its baseline is at 283, and it is 62 points wide.
    assert_ink_box(&image, 480.0 / 612.0, [105.4, 269.8, 164.8, 283.2], 3.0);
    assert_golden("form_field", &image);
}

#[test]
fn golden_compare_notices_a_change() {
    let filled = |width: u32, height: u32, pixel: [u8; 4]| PageImage {
        width,
        height,
        rgba: pixel.repeat(width as usize * height as usize),
    };
    let white = filled(480, 621, WHITE);
    assert_eq!(compare(&white, &white), Ok(()));

    let mut square = white.clone();
    for row in 100..140 {
        for column in 200..240 {
            let at = (row * 480 + column) * 4;
            square.rgba[at..at + 4].copy_from_slice(&BLACK);
        }
    }
    let difference = "1600 of 1600 inked pixels differ".to_string();
    assert_eq!(compare(&square, &white), Err(difference));

    // The limits: 16 in one channel, and 5% of the ink.
    for (green, allowed) in [(239, true), (238, false)] {
        let image = filled(480, 621, [255, green, 255, 255]);
        assert_eq!(compare(&image, &white).is_ok(), allowed, "{green}");
    }
    for (changed, allowed) in [(80, true), (81, false)] {
        let mut image = square.clone();
        let inked = image.rgba.as_chunks_mut::<4>().0.iter_mut();
        let inked = inked.filter(|pixel| **pixel == BLACK);
        inked
            .take(changed)
            .for_each(|pixel| *pixel = [128, 128, 128, 255]);
        assert_eq!(compare(&image, &square).is_ok(), allowed, "{changed}");
    }

    // A page that lost its text is noticed, however little text it had.
    let content = "BT /F1 24 Tf 72 700 Td (Please sign here) Tj ET";
    let text = render(
        &open(common::document(&[page(content)])),
        RenderSize::Width(480),
    );
    assert!(compare(&white, &text).is_err());

    assert!(compare(&filled(621, 480, WHITE), &white).is_err());
}
