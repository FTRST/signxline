//! Prints the manifest of the PDF corpus, with the outcomes that the library
//! gives now and what it found in each file. The notes of the present manifest
//! are kept. The files must have been fetched.
//!
//! Write the output to another file and then move it: the shell empties the
//! manifest before its notes are read.
//!
//! With `--gaps` it prints the places in the fetched files where the width of a
//! gap decides whether `/sn1/` is found.

#[path = "../tests/common/mod.rs"]
mod common;
#[path = "../tests/corpus_support/mod.rs"]
mod corpus_support;

use std::process::ExitCode;

use corpus_support::{ANCHOR, BUILT, Line, MUTATED, PREAMBLE};
use signxline_pdf::{AnchorMatch, AnchorQuery, Document, PdfError, Rect};

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match arguments[..] {
        [] => print_manifest(),
        ["--gaps"] => print_gaps(),
        _ => Err("usage: corpus_outcomes [--gaps]".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn print_manifest() -> Result<(), String> {
    // Only the notes are taken, so a manifest with older columns keeps them.
    let notes = corpus_support::read_notes()?;

    let mut files: Vec<(Line, Option<Vec<u8>>)> = Vec::new();
    let sets = [
        (BUILT, corpus_support::built::built_files()),
        (MUTATED, corpus_support::built::mutated_files()),
    ];
    for (set, made) in sets {
        let made = made.into_iter();
        files.extend(made.map(|(name, bytes)| (Line::made_in_code(set, &name), Some(bytes))));
    }
    let fetched = corpus_support::list_fetched()?;
    files.extend(fetched.into_iter().map(|line| (line, None)));

    print!("{PREAMBLE}");
    let mut refused = 0;
    for (mut line, bytes) in files {
        // If a file ends the process, this shows which one it was.
        eprintln!("{} {}", line.set, line.path);
        let bytes = match bytes {
            Some(bytes) => bytes,
            None => corpus_support::load_fetched(&line)?,
        };
        line.expected = corpus_support::examine(&line, bytes);
        if let Err(error) = line.expected.check() {
            eprintln!("  NOT ACCEPTED: {error}");
            refused += 1;
        }
        let note = notes.get(&(line.set.clone(), line.path.clone()));
        line.note = note.cloned().unwrap_or_default();
        println!("{line}");
    }
    if refused > 0 {
        return Err(format!(
            "{refused} files have an outcome that isn't accepted"
        ));
    }
    Ok(())
}

fn print_gaps() -> Result<(), String> {
    for line in corpus_support::list_fetched()? {
        let bytes = corpus_support::load_fetched(&line)?;
        let found = corpus_support::without_panic_messages(&line, || {
            Document::open(bytes).and_then(|doc| gaps(&doc))
        });
        match found {
            Ok(found) => {
                for gap in found {
                    println!("{}\t{}\t{gap}", line.set, line.path);
                }
            }
            Err(error) => eprintln!("{} {}: {error}", line.set, line.path),
        }
    }
    Ok(())
}

/// Looks for the anchor in the glyphs of each page as if there were no gaps and
/// no whitespace, and compares the places with what the library finds.
fn gaps(doc: &Document) -> Result<Vec<String>, PdfError> {
    let exact = AnchorQuery {
        allow_extra_whitespace: false,
        ..AnchorQuery::new(ANCHOR)
    };
    let matches = doc.find_anchors(&[AnchorQuery::new(ANCHOR), exact])?;
    let mut found = Vec::new();
    for page in doc.text()? {
        // Each character with the index of its glyph.
        let mut characters: Vec<(char, usize)> = Vec::new();
        for (index, glyph) in page.glyphs.iter().enumerate() {
            let visible = glyph.text.chars().filter(|c| !c.is_whitespace());
            let lower = visible.flat_map(char::to_lowercase);
            characters.extend(lower.map(|character| (character, index)));
        }
        for window in characters.windows(ANCHOR.len()) {
            if !window.iter().map(|(c, _)| *c).eq(ANCHOR.chars()) {
                continue;
            }
            let (first, last) = (window[0].1, window[window.len() - 1].1);
            let place = page.glyphs[first].bounds;
            let is_match = |matches: &[AnchorMatch]| {
                let mut on_page = matches.iter().filter(|found| found.page == page.page);
                on_page.any(|found| touch(found.first, place))
            };
            let mut glyphs = page.glyphs[first..=last].iter();
            let has_space = glyphs.any(|glyph| glyph.text.contains(char::is_whitespace));
            let effect = match (is_match(&matches[0]), is_match(&matches[1])) {
                (false, _) if has_space => "not found, has whitespace and perhaps a break",
                (false, _) => "not found, a gap is a break",
                (true, false) if !has_space => "found, a gap is a space",
                _ => continue,
            };
            found.push(format!(
                "page {}\t{:.1}, {:.1}\t{effect}",
                page.page, place.x, place.y
            ));
        }
    }
    Ok(found)
}

/// Whether two boxes are less than a point apart. The box of a match can be
/// higher than that of its glyph, and text that is drawn twice has one match.
fn touch(a: Rect, b: Rect) -> bool {
    a.x <= b.x + b.width + 1.0
        && b.x <= a.x + a.width + 1.0
        && a.y <= b.y + b.height + 1.0
        && b.y <= a.y + a.height + 1.0
}
