//! Colours used on the page and in mail. Stored colours stay as given.
use serde::Serialize;
use std::collections::BTreeMap;

#[test]
fn contrast() {
    for (bg, fg, want) in [
        ("#fff", "#767676", "#767676"),
        ("#fff", "#777777", "#000"),
        ("#000", "#777", "#777"),
        ("#000", "#757575", "#757575"),
        ("#000", "#747474", "#fff"),
    ] {
        assert_eq!(
            Pair {
                background: bg.into(),
                text: fg.into()
            }
            .readable()
            .text,
            want
        );
    }
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Pair {
    pub background: String,
    pub text: String,
}

fn luminance(rgb: &str) -> f64 {
    let hex = &rgb[1..];
    let channel = |i: usize| {
        let n = if hex.len() == 3 {
            u8::from_str_radix(&hex[i..i + 1], 16).unwrap() * 17
        } else {
            u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap()
        };
        let c = f64::from(n) / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(0) + 0.7152 * channel(1) + 0.0722 * channel(2)
}

impl Pair {
    pub fn readable(mut self) -> Self {
        let bg = luminance(&self.background) + 0.05;
        let fg = luminance(&self.text) + 0.05;
        if bg.max(fg) / bg.min(fg) < 4.5 {
            self.text = if bg / 0.05 >= 1.05 / bg {
                "#000"
            } else {
                "#fff"
            }
            .into();
        }
        self
    }
}

pub struct Look {
    pub company: String,
    pub header: Pair,
    pub button: Pair,
    pub logo: bool,
}
impl Look {
    /// Colours have passed the brand API's hex check.
    pub fn new(company: &str, colors: &BTreeMap<String, String>, logo: bool) -> Self {
        let pair = |key: &str| {
            Pair {
                background: colors
                    .get(&format!("{key}Background"))
                    .cloned()
                    .unwrap_or_else(|| "#1a4f8b".into()),
                text: colors
                    .get(&format!("{key}Text"))
                    .cloned()
                    .unwrap_or_else(|| "#ffffff".into()),
            }
            .readable()
        };
        Self {
            company: company.into(),
            header: pair("header"),
            button: pair("buttonPrimary"),
            logo,
        }
    }
}
