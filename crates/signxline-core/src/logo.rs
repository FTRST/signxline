//! Read image dimensions without decoding pixels.
#[cfg(test)]
mod tests {
    use super::*;
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03\x08\x02\0\0\0";
    const GIF: &[u8] = b"GIF87a\x02\0\x03\0\0\0\0";
    const JPEG: &[u8] = b"\xff\xd8\xff\xe0\0\x04ab\xff\xc0\0\x0b\x08\0\x03\0\x02\x01\x01\x11\0";
    #[test]
    fn each_format() {
        for (bytes, kind) in [(PNG, Kind::Png), (GIF, Kind::Gif), (JPEG, Kind::Jpeg)] {
            assert_eq!(
                inspect(bytes).unwrap(),
                LogoFacts {
                    kind,
                    width: 2,
                    height: 3
                }
            );
        }
    }
    #[test]
    fn cut_off_at_every_byte() {
        for b in [PNG, GIF, JPEG] {
            for i in 0..b.len() {
                assert!(inspect(&b[..i]).is_err());
            }
        }
    }
    #[test]
    fn svg_and_html_are_refused() {
        for b in [b"<svg>".as_slice(), b"<html>"] {
            assert!(inspect(b).is_err());
        }
    }
    #[test]
    fn too_large() {
        let mut b = GIF.to_vec();
        b.resize(307201, 0);
        assert!(inspect(&b).is_err());
        assert!(inspect(b"GIF89a\xa1\x0f\x01\0\0\0\0").is_err());
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    Png,
    Jpeg,
    Gif,
}
impl Kind {
    pub fn mime(&self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Jpeg => "image/jpeg",
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub struct LogoFacts {
    pub kind: Kind,
    pub width: u32,
    pub height: u32,
}
#[derive(Debug)]
pub enum LogoError {
    Size,
    Format,
    Dimensions,
}
pub fn inspect(b: &[u8]) -> Result<LogoFacts, LogoError> {
    if b.len() > 307200 {
        return Err(LogoError::Size);
    }
    let (kind, width, height) = if b.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") && b.len() >= 29
    {
        let read = |s: &[u8]| {
            s.try_into()
                .map(u32::from_be_bytes)
                .map_err(|_| LogoError::Format)
        };
        (Kind::Png, read(&b[16..20])?, read(&b[20..24])?)
    } else if (b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a")) && b.len() >= 13 {
        (
            Kind::Gif,
            u16::from_le_bytes([b[6], b[7]]) as u32,
            u16::from_le_bytes([b[8], b[9]]) as u32,
        )
    } else {
        let (w, h) = jpeg(b).ok_or(LogoError::Format)?;
        (Kind::Jpeg, w.into(), h.into())
    };
    if !(1..=4000).contains(&width) || !(1..=4000).contains(&height) {
        return Err(LogoError::Dimensions);
    }
    Ok(LogoFacts {
        kind,
        width,
        height,
    })
}
fn jpeg(bytes: &[u8]) -> Option<(u16, u16)> {
    let mut b = bytes.strip_prefix(&[255, 216])?;
    loop {
        b = b.strip_prefix(&[255])?;
        while b.first() == Some(&255) {
            b = &b[1..];
        }
        let (&marker, rest) = b.split_first()?;
        if matches!(marker, 0 | 0xd8..=0xda) {
            return None;
        }
        let len = usize::from(u16::from_be_bytes(rest.get(..2)?.try_into().ok()?));
        if len < 2 {
            return None;
        }
        let segment = rest.get(..len)?;
        if matches!(marker,0xc0..=0xc3|0xc5..=0xc7|0xc9..=0xcb|0xcd..=0xcf) {
            let n = usize::from(*segment.get(7)?);
            if n == 0 || len != 8 + 3 * n {
                return None;
            }
            return Some((
                u16::from_be_bytes([segment[5], segment[6]]),
                u16::from_be_bytes([segment[3], segment[4]]),
            ));
        }
        b = &rest[len..];
    }
}
