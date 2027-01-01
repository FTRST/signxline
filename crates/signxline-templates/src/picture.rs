//! Pictures of HTML sources (#116, spec §3.2): a `data:` URL decoded with
//! limits set before decoding, then written again, so that only bytes this
//! code wrote reach the PDF, the store and the browser.

use std::io::Cursor;

use base64::Engine;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

/// Most pixels on either side of one picture.
pub(crate) const MAX_SIDE: u32 = 4096;
/// Most pixels in one picture.
pub(crate) const MAX_PIXELS: u64 = 16_000_000;
/// Most decoded bytes (four a pixel) of all the pictures of one source.
pub(crate) const MAX_DECODED: u64 = 64 * 1024 * 1024;
/// Most pictures in one source.
pub(crate) const MAX_PICTURES: usize = 100;
/// Most bytes of all the pictures of one source once written again.
pub(crate) const MAX_KEPT: usize = 8 * 1024 * 1024;
/// The quality a JPEG is written again at.
const JPEG_QUALITY: u8 = 90;

/// How the bytes kept for a picture are encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PictureFormat {
    Png,
    Jpeg,
}

impl PictureFormat {
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }
}

/// A picture as it is kept: the bytes written again, and its pixel size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Picture {
    pub format: PictureFormat,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl Picture {
    /// The bytes its pixels take once decoded, counted at four a pixel.
    pub fn decoded(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * 4
    }
}

/// Why a picture isn't kept. The reader turns each into a message naming the
/// picture's place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PictureProblem {
    /// Not a `data:` URL of a PNG, JPEG or GIF picture in base64.
    NotData,
    /// The base64 doesn't decode.
    NotBase64,
    /// Larger than [`MAX_SIDE`] or [`MAX_PIXELS`], or more decoded bytes than
    /// `room` allows. Found from the header, before decoding.
    TooLarge,
    /// The bytes aren't a picture of the format the URL names.
    Unreadable,
}

/// Decode a `data:` URL and write the picture again. `room` is how many
/// decoded bytes the source has left of [`MAX_DECODED`].
pub(crate) fn read_data_url(src: &str, room: u64) -> Result<Picture, PictureProblem> {
    let (format, data) = split(src).ok_or(PictureProblem::NotData)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| PictureProblem::NotBase64)?;
    decode(format, &bytes, room)
}

/// The format and the base64 of a `data:` URL. The media type is compared
/// without regard to case, and `;base64` must be its only parameter.
fn split(src: &str) -> Option<(ImageFormat, &str)> {
    let (head, data) = src.split_once(',')?;
    let head = head.to_ascii_lowercase();
    let media = head.strip_prefix("data:")?.strip_suffix(";base64")?;
    let format = match media {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        _ => return None,
    };
    Some((format, data))
}

fn limits(room: u64) -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    // Decoders count their own buffers too; this keeps one picture from
    // asking for much more than the pixels it may have.
    limits.max_alloc = Some((MAX_PIXELS * 4).min(room).saturating_mul(2).max(1 << 20));
    limits
}

fn decode(format: ImageFormat, bytes: &[u8], room: u64) -> Result<Picture, PictureProblem> {
    let mut header = ImageReader::with_format(Cursor::new(bytes), format);
    header.limits(limits(room));
    let mut header = header.into_decoder().map_err(|e| match e {
        image::ImageError::Limits(_) => PictureProblem::TooLarge,
        _ => PictureProblem::Unreadable,
    })?;
    let (width, height) = header.dimensions();
    // A browser turns a picture the way its Exif data says (CSS
    // `image-orientation: from-image`), and the bytes kept carry no Exif data,
    // so the turn is made here. Exif data that can't be read turns nothing.
    let orientation = header.orientation().unwrap_or(Orientation::NoTransforms);
    drop(header);
    let pixels = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 {
        return Err(PictureProblem::Unreadable);
    }
    if width > MAX_SIDE || height > MAX_SIDE || pixels > MAX_PIXELS || pixels * 4 > room {
        return Err(PictureProblem::TooLarge);
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits(room));
    let mut image = reader.decode().map_err(|e| match e {
        image::ImageError::Limits(_) => PictureProblem::TooLarge,
        _ => PictureProblem::Unreadable,
    })?;
    if (image.width(), image.height()) != (width, height) {
        return Err(PictureProblem::Unreadable);
    }
    image.apply_orientation(orientation);
    let (width, height) = (image.width(), image.height());
    write(format, &image).map(|(format, bytes)| Picture {
        format,
        bytes,
        width,
        height,
    })
}

/// Write the picture again: a JPEG as a baseline JPEG, anything else as an
/// 8-bit PNG, with alpha only when the picture has it.
fn write(
    format: ImageFormat,
    image: &DynamicImage,
) -> Result<(PictureFormat, Vec<u8>), PictureProblem> {
    let mut out = Cursor::new(Vec::new());
    let kept = if format == ImageFormat::Jpeg {
        let rgb = image.to_rgb8();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
            .encode_image(&rgb)
            .map_err(|_| PictureProblem::Unreadable)?;
        PictureFormat::Jpeg
    } else {
        let written = if image.color().has_alpha() {
            DynamicImage::ImageRgba8(image.to_rgba8()).write_to(&mut out, ImageFormat::Png)
        } else {
            DynamicImage::ImageRgb8(image.to_rgb8()).write_to(&mut out, ImageFormat::Png)
        };
        written.map_err(|_| PictureProblem::Unreadable)?;
        PictureFormat::Png
    };
    Ok((kept, out.into_inner()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    fn url(media: &str, bytes: &[u8]) -> String {
        format!(
            "data:{media};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        )
    }

    fn encoded(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    fn rgb(w: u32, h: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(RgbImage::from_fn(w, h, |x, y| {
            Rgb([(x * 7) as u8, (y * 5) as u8, 90])
        }))
    }

    /// A PNG header that says `w` × `h`, without the pixels.
    fn png_header(w: u32, h: u32) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = b"IHDR".to_vec();
        ihdr.extend(w.to_be_bytes());
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]);
        out.extend(13u32.to_be_bytes());
        out.extend(&ihdr);
        out.extend(crc(&ihdr).to_be_bytes());
        for name in [b"IDAT", b"IEND"] {
            out.extend(0u32.to_be_bytes());
            out.extend(name);
            out.extend(crc(name).to_be_bytes());
        }
        out
    }

    fn crc(bytes: &[u8]) -> u32 {
        let mut c = !0u32;
        for b in bytes {
            c ^= u32::from(*b);
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    fn back(p: &Picture) -> DynamicImage {
        let format = match p.format {
            PictureFormat::Png => ImageFormat::Png,
            PictureFormat::Jpeg => ImageFormat::Jpeg,
        };
        image::load_from_memory_with_format(&p.bytes, format).unwrap()
    }

    #[test]
    fn a_png_is_written_again_as_a_png() {
        let source = encoded(&rgb(30, 20), ImageFormat::Png);
        let p = read_data_url(&url("image/png", &source), MAX_DECODED).unwrap();
        assert_eq!((p.format, p.width, p.height), (PictureFormat::Png, 30, 20));
        assert_eq!(back(&p).to_rgb8(), rgb(30, 20).to_rgb8());
        assert_eq!(p.decoded(), 30 * 20 * 4);
    }

    #[test]
    fn alpha_is_kept_only_when_the_picture_has_it() {
        let clear = DynamicImage::ImageRgba8(RgbaImage::from_pixel(4, 4, Rgba([1, 2, 3, 40])));
        let p = read_data_url(
            &url("image/png", &encoded(&clear, ImageFormat::Png)),
            MAX_DECODED,
        )
        .unwrap();
        assert_eq!(back(&p).color(), image::ColorType::Rgba8);
        let solid = read_data_url(
            &url("image/png", &encoded(&rgb(4, 4), ImageFormat::Png)),
            MAX_DECODED,
        )
        .unwrap();
        assert_eq!(back(&solid).color(), image::ColorType::Rgb8);
    }

    #[test]
    fn a_jpeg_stays_a_jpeg_and_is_written_again() {
        let source = encoded(&rgb(40, 24), ImageFormat::Jpeg);
        let p = read_data_url(&url("IMAGE/JPEG", &source), MAX_DECODED).unwrap();
        assert_eq!((p.format, p.width, p.height), (PictureFormat::Jpeg, 40, 24));
        assert_ne!(p.bytes, source, "the kept bytes are this code's own");
        assert_eq!(back(&p).width(), 40);
    }

    /// An Exif chunk whose only entry is the orientation `value`.
    fn exif_orientation(value: u16) -> Vec<u8> {
        let mut chunk = b"II*\0".to_vec();
        chunk.extend(8u32.to_le_bytes());
        chunk.extend(1u16.to_le_bytes());
        chunk.extend(0x0112u16.to_le_bytes());
        chunk.extend(3u16.to_le_bytes());
        chunk.extend(1u32.to_le_bytes());
        chunk.extend(value.to_le_bytes());
        chunk.extend([0, 0]);
        chunk.extend(0u32.to_le_bytes());
        chunk
    }

    fn with_exif(image: &DynamicImage, format: ImageFormat, exif: Vec<u8>) -> Vec<u8> {
        use image::ImageEncoder;
        let mut out = Vec::new();
        let rgb = image.to_rgb8();
        if format == ImageFormat::Jpeg {
            let mut e = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95);
            e.set_exif_metadata(exif).unwrap();
            e.write_image(
                &rgb,
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        } else {
            let mut e = image::codecs::png::PngEncoder::new(&mut out);
            e.set_exif_metadata(exif).unwrap();
            e.write_image(
                &rgb,
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        }
        out
    }

    #[test]
    fn a_picture_is_turned_the_way_its_exif_data_says() {
        // Orientation 6: turn a quarter clockwise, as a phone's photo asks.
        let png = with_exif(&rgb(30, 20), ImageFormat::Png, exif_orientation(6));
        let p = read_data_url(&url("image/png", &png), MAX_DECODED).unwrap();
        assert_eq!((p.width, p.height), (20, 30));
        assert_eq!(back(&p).to_rgb8(), rgb(30, 20).rotate90().to_rgb8());
        let jpeg = with_exif(&rgb(40, 24), ImageFormat::Jpeg, exif_orientation(6));
        let p = read_data_url(&url("image/jpeg", &jpeg), MAX_DECODED).unwrap();
        assert_eq!((p.width, p.height, back(&p).width()), (24, 40, 24));
        // Orientation 1, and a value no picture has, turn nothing.
        for value in [1, 77] {
            let png = with_exif(&rgb(30, 20), ImageFormat::Png, exif_orientation(value));
            let p = read_data_url(&url("image/png", &png), MAX_DECODED).unwrap();
            assert_eq!((p.width, p.height), (30, 20), "{value}");
        }
    }

    #[test]
    fn only_the_first_frame_of_a_gif_is_kept() {
        use image::codecs::gif::GifEncoder;
        use image::{Delay, Frame};
        let mut out = Vec::new();
        {
            let mut gif = GifEncoder::new(&mut out);
            for shade in [10u8, 200] {
                let frame = RgbaImage::from_pixel(6, 5, Rgba([shade, shade, shade, 255]));
                gif.encode_frame(Frame::from_parts(
                    frame,
                    0,
                    0,
                    Delay::from_numer_denom_ms(100, 1),
                ))
                .unwrap();
            }
        }
        let p = read_data_url(&url("image/gif", &out), MAX_DECODED).unwrap();
        assert_eq!((p.format, p.width, p.height), (PictureFormat::Png, 6, 5));
        let first = back(&p).to_rgba8();
        assert!(
            first.pixels().all(|px| px.0[0] < 100),
            "the first frame, not the second"
        );
    }

    #[test]
    fn a_picture_too_large_stops_at_its_header() {
        // The header alone: decoding it would fail as unreadable, so
        // TooLarge shows that the size was refused before decoding.
        for (w, h) in [(5000, 5000), (4097, 10), (10, 4097), (4096, 4096)] {
            assert_eq!(
                read_data_url(&url("image/png", &png_header(w, h)), MAX_DECODED),
                Err(PictureProblem::TooLarge),
                "{w} x {h}"
            );
        }
        assert_eq!(
            read_data_url(&url("image/png", &png_header(4000, 4000)), MAX_DECODED),
            Err(PictureProblem::Unreadable),
            "16 million pixels is allowed; this header has no pixels"
        );
    }

    #[test]
    fn the_sources_room_counts() {
        let source = url("image/png", &encoded(&rgb(10, 10), ImageFormat::Png));
        assert!(read_data_url(&source, 400).is_ok());
        assert_eq!(read_data_url(&source, 399), Err(PictureProblem::TooLarge));
    }

    #[test]
    fn what_is_not_a_picture_is_refused() {
        let png = encoded(&rgb(3, 3), ImageFormat::Png);
        for src in [
            "https://example.com/a.png".to_owned(),
            url("image/svg+xml", b"<svg/>"),
            url("image/webp", &png),
            url("text/html", &png),
            format!("data:image/png,{}", "x"),
            format!(
                "data:image/png;charset=utf-8;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&png)
            ),
            "data:image/png;base64".to_owned(),
        ] {
            assert_eq!(
                read_data_url(&src, MAX_DECODED),
                Err(PictureProblem::NotData),
                "{src}"
            );
        }
        assert_eq!(
            read_data_url("data:image/png;base64,@@@", MAX_DECODED),
            Err(PictureProblem::NotBase64)
        );
        assert_eq!(
            read_data_url(&url("image/jpeg", &png), MAX_DECODED),
            Err(PictureProblem::Unreadable),
            "the bytes must be the format the URL names"
        );
        let mut cut = encoded(&rgb(40, 40), ImageFormat::Jpeg);
        cut.truncate(cut.len() / 3);
        assert_eq!(
            read_data_url(&url("image/jpeg", &cut), MAX_DECODED),
            Err(PictureProblem::Unreadable)
        );
        assert!(read_data_url(&url("Image/PNG", &png), MAX_DECODED).is_ok());
    }
}
