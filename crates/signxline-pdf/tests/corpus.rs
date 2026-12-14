//! Every file of the corpus gives the outcomes that its manifest expects.
//!
//! The example `corpus_outcomes` makes the manifest.

mod common;
mod corpus_support;

use std::collections::{BTreeMap, BTreeSet};

use corpus_support::{BUILT, Line, MUTATED, PREAMBLE};

fn manifest() -> Vec<Line> {
    corpus_support::read_manifest().expect("the manifest")
}

#[track_caller]
fn assert_none(differences: &[String]) {
    let count = differences.len();
    assert!(count == 0, "{count} files:\n{}", differences.join("\n"));
}

#[test]
fn built_and_mutated_files() {
    let files: BTreeMap<(&str, String), Vec<u8>> = [
        (BUILT, corpus_support::built::built_files()),
        (MUTATED, corpus_support::built::mutated_files()),
    ]
    .into_iter()
    .flat_map(|(set, files)| {
        let files = files.into_iter();
        files.map(move |(name, bytes)| ((set, name), bytes))
    })
    .collect();

    let mut lines = manifest();
    lines.retain(|line| !line.is_fetched());
    assert!(!lines.is_empty(), "the manifest has no such files");
    assert_none(&corpus_support::differences(&lines, |line| {
        let file = files.get(&(line.set.as_str(), line.path.clone()));
        file.cloned().ok_or_else(|| "there is no such file".into())
    }));
}

#[test]
#[ignore = "needs the fetched files, run make test-corpus"]
fn fetched_files() {
    let mut lines = manifest();
    lines.retain(Line::is_fetched);
    assert!(!lines.is_empty(), "the manifest has no such files");
    assert_none(&corpus_support::differences(
        &lines,
        corpus_support::load_fetched,
    ));
}

#[test]
fn manifest_is_large_enough() {
    let lines = manifest();
    let count = |set: &str| lines.iter().filter(|line| line.set == set).count();
    let fetched = lines.iter().filter(|line| line.is_fetched()).count();
    assert!(fetched >= 200, "{fetched} fetched files");
    assert!(count(BUILT) >= 30, "{} built files", count(BUILT));
    assert!(count(MUTATED) >= 60, "{} mutated files", count(MUTATED));
}

#[test]
fn every_manifest_line_has_a_licence() {
    for line in manifest() {
        let known = ["Apache-2.0", "MIT", "MIT OR Apache-2.0"];
        let licence = line.licence.as_str();
        assert!(known.contains(&licence), "{}: {licence:?}", line.path);
    }
}

#[test]
fn manifest_matches_the_built_files() {
    let lines = manifest();
    let sets = [
        (BUILT, corpus_support::built::built_files()),
        (MUTATED, corpus_support::built::mutated_files()),
    ];
    for (set, files) in sets {
        let made: BTreeSet<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(made.len(), files.len(), "two {set} files have one name");
        let listed = lines.iter().filter(|line| line.set == set);
        let listed: BTreeSet<&str> = listed.map(|line| line.path.as_str()).collect();
        let missing: Vec<_> = made.difference(&listed).collect();
        let extra: Vec<_> = listed.difference(&made).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "{set}: {missing:?} are missing in the manifest, {extra:?} aren't built"
        );
    }
}

#[test]
fn mutated_files_are_always_the_same() {
    let (first, second) = (
        corpus_support::built::mutated_files(),
        corpus_support::built::mutated_files(),
    );
    for ((name, first), (_, second)) in first.iter().zip(&second) {
        assert!(first == second, "{name}");
    }
}

#[test]
fn fetched_paths_stay_inside_the_cache() {
    for line in manifest().iter().filter(|line| line.is_fetched()) {
        assert!(corpus_support::stays_inside(&line.path), "{}", line.path);
    }
    assert!(corpus_support::stays_inside("hayro/a b.pdf"));
    for path in [
        "",
        "/a.pdf",
        "../a.pdf",
        "a/../../b.pdf",
        "a/..",
        "a\\..\\b",
    ] {
        assert!(!corpus_support::stays_inside(path), "{path:?}");
    }
}

#[test]
fn bad_manifests_are_refused() {
    // The source and licence of the file's own repository, as the manifest has them.
    let sha256 = "0123456789abcdef".repeat(4);
    let source = "https://github.com/LaurenzV/hayro 99b8172b901b6138314d9f53f9d2d09cc246b74e";
    let line = |outcomes: &str| {
        format!("hayro\thayro/a.pdf\t{sha256}\t{source}\tMIT OR Apache-2.0\t{outcomes}\tnote\n")
    };
    let read = |lines: &str| corpus_support::parse_manifest(&format!("{PREAMBLE}{lines}"));
    // What reading found in a file that opens, and the line with outcomes and
    // with these findings changed.
    let found = "pages=2 chars=118 anchors=1 fields=0 signed=no render=480x621";
    let with = |outcomes: &str, from: &str, to: &str| {
        line(&format!("{outcomes}\t{}", found.replace(from, to)))
    };

    let good = line(&format!("ok\tCannotRewrite\t{found}"));
    let lines = read(&good).expect("a good line");
    assert_eq!(format!("{}\n", lines[0]), good);
    assert!(read(&line("Malformed\t-\t-")).is_ok());
    assert!(
        read(&format!(
            "built\ta\t-\tbuilt\tApache-2.0\tok\tok\t{found}\t\n"
        ))
        .is_ok()
    );
    assert_eq!(read(""), Ok(Vec::new()));
    let image = with("ImageTooLarge\tok", "480x621", "ImageTooLarge");
    assert!(read(&image).is_ok());
    let complex = found
        .replace("118", "TooComplex")
        .replace("anchors=1", "anchors=TooComplex");
    assert!(read(&line(&format!("TooComplex\tok\t{complex}"))).is_ok());
    // Two errors, of which the outcome of reading must be the first.
    let both = complex.replace("480x621", "ImageTooLarge");
    assert!(read(&line(&format!("TooComplex\tok\t{both}"))).is_ok());

    let bad = [
        ("no header", corpus_support::parse_manifest(&good)),
        ("empty", corpus_support::parse_manifest("")),
        ("blank line", read("\n")),
        ("listed twice", read(&good.repeat(2))),
        ("a column is missing", read(&good.replace("\tnote", ""))),
        ("a column too many", read(&good.replace("note", "a\tb"))),
        ("unknown set", read(&good.replace("hayro", "other"))),
        ("path", read(&good.replace("a.pdf", "../a.pdf"))),
        ("short hash", read(&good.replace("0123", ""))),
        ("no hash", read(&good.replace(&sha256, "-"))),
        ("no source", read(&good.replace(source, ""))),
        (
            "another repository",
            read(&good.replace(source, "https://github.com/docusign/code-examples-node 079c5eb22f931932bc4480d14843071d3a3f2d01")),
        ),
        ("another commit", read(&good.replace("99b8172b901b6138314d9f53f9d2d09cc246b74e", &"0".repeat(40)))),
        ("another licence", read(&good.replace("MIT OR Apache-2.0", "MIT"))),
        ("another folder", read(&good.replace("hayro/a.pdf", "code-examples-node/a.pdf"))),
        ("unknown outcome", read(&line(&format!("fine\tok\t{found}")))),
        ("panic when reading", read(&line(&format!("Internal\tok\t{found}")))),
        ("panic when rewriting", read(&line(&format!("ok\tInternal\t{found}")))),
        ("read, but not opened", read(&line("ok\t-\t-"))),
        ("no outcome of reading", read(&line("-\t-\t-"))),
        ("found, but not opened", read(&line(&format!("Malformed\t-\t{found}")))),
        ("opened, but nothing found", read(&line("ok\tok\t-"))),
        ("nothing found at all", read(&with("ok\tok", found, ""))),
        ("a part is missing", read(&with("ok\tok", " render=480x621", ""))),
        ("a part too many", read(&with("ok\tok", "621", "621 more=1"))),
        ("two spaces", read(&with("ok\tok", " ", "  "))),
        ("another order", read(&with("ok\tok", "fields=0 signed=no", "signed=no fields=0"))),
        ("another key", read(&with("ok\tok", "chars=", "glyphs="))),
        ("no value", read(&with("ok\tok", "fields=0", "fields="))),
        ("no equals sign", read(&with("ok\tok", "fields=0", "fields:0"))),
        ("not a count", read(&with("ok\tok", "fields=0", "fields=-1"))),
        ("not yes or no", read(&with("ok\tok", "signed=no", "signed=maybe"))),
        ("no height", read(&with("ok\tok", "480x621", "480"))),
        ("empty height", read(&with("ok\tok", "480x621", "480x"))),
        ("unknown error", read(&with("ok\tok", "480x621", "Fine"))),
        ("panic in a part", read(&with("ok\tok", "480x621", "Internal"))),
        ("ok in place of a value", read(&with("ok\tok", "480x621", "ok"))),
        ("pages failed", read(&with("Malformed\tok", "pages=2", "pages=Malformed"))),
        ("read, but a part failed", read(&with("ok\tok", "480x621", "ImageTooLarge"))),
        ("not read, but no part failed", read(&line(&format!("TooComplex\tok\t{found}")))),
        ("not the first error", read(&line(&format!("ImageTooLarge\tok\t{both}")))),
    ];
    for (case, result) in bad {
        assert!(result.is_err(), "{case}");
    }
}
