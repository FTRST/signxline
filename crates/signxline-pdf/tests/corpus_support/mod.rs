//! The corpus: its files, its manifest, and what is tried with each file.
//!
//! The test `corpus` and the examples `corpus_outcomes` and `fuzz_seeds`
//! include this module, and each uses a part of it. All three also have the
//! module `common`.
#![allow(dead_code)]

pub mod built;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::panic;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, Once};
use std::thread;

use sha2::{Digest, Sha256};
use signxline_pdf::{AnchorQuery, Document, PdfError, RenderSize};

pub const ANCHOR: &str = "/sn1/";
const STAMP: &str = "Envelope ID: 00000000-0000-4000-8000-000000000001";
const THREADS: usize = 2;

/// What the manifest starts with, before its lines.
pub const PREAMBLE: &str = "\
# The PDF corpus. Made by the example corpus_outcomes, which keeps the notes.
# No file of the fetched sets is in this repository.
set\tpath\tsha256\tsource\tlicence\tread\trewrite\tfound\tnote
";
const HEADER: &str = "set\tpath\tsha256\tsource\tlicence\tread\trewrite\tfound\tnote";

pub const BUILT: &str = "built";
pub const MUTATED: &str = "mutated";
const HAYRO: &str = "hayro";
const HAYRO_LOAD: &str = "hayro-load";
const DOCUSIGN: &str = "docusign";
const SETS: [&str; 5] = [BUILT, MUTATED, HAYRO, HAYRO_LOAD, DOCUSIGN];

/// The licence of the files that are made in code.
const OWN_LICENCE: &str = "Apache-2.0";

/// The outcomes a manifest can expect. `Internal` is never one of them.
const OUTCOMES: [&str; 11] = [
    OK,
    "PasswordRequired",
    "UnsupportedEncryption",
    "Malformed",
    "NoPages",
    "PageOutOfRange",
    "InvalidSize",
    "ImageTooLarge",
    "TooComplex",
    "UnsupportedText",
    "CannotRewrite",
];
const OK: &str = "ok";
const INTERNAL: &str = "Internal";
/// The outcome of rewriting and what was found in a file that doesn't open, and
/// the SHA-256 of a file that is made in code.
const NONE: &str = "-";
/// The keys of what was found in a file that opens, in their order.
const FOUND: [&str; 6] = ["pages", "chars", "anchors", "fields", "signed", "render"];

/// A repository that files are fetched from. The fetch script has the same
/// commits, and checks that the manifest has them, too.
struct Repository {
    /// Its folder in the cache.
    folder: &'static str,
    url: &'static str,
    commit: &'static str,
    licence: &'static str,
}

const HAYRO_REPOSITORY: Repository = Repository {
    folder: "hayro",
    url: "https://github.com/LaurenzV/hayro",
    commit: "99b8172b901b6138314d9f53f9d2d09cc246b74e",
    licence: "MIT OR Apache-2.0",
};

const DOCUSIGN_REPOSITORIES: [Repository; 4] = [
    Repository {
        folder: "code-examples-csharp",
        url: "https://github.com/docusign/code-examples-csharp",
        commit: "523695c846123b74ba4deefbef1715c5022414ff",
        licence: "MIT",
    },
    Repository {
        folder: "code-examples-java",
        url: "https://github.com/docusign/code-examples-java",
        commit: "e9aa39ed167cc743486cf0138a1270b884a0cbc5",
        licence: "MIT",
    },
    Repository {
        folder: "code-examples-node",
        url: "https://github.com/docusign/code-examples-node",
        commit: "079c5eb22f931932bc4480d14843071d3a3f2d01",
        licence: "MIT",
    },
    Repository {
        folder: "code-examples-python",
        url: "https://github.com/docusign/code-examples-python",
        commit: "1795aa630c9159c6138f67cdf9a4405a5547aea1",
        licence: "MIT",
    },
];

/// The source and the licence that a fetched file of this set and path must
/// have: the file is in its repository's folder, from the pinned commit. A file
/// of another repository, or with another licence, isn't accepted.
fn fetched_origin(set: &str, path: &str) -> Option<(String, &'static str)> {
    let folder = path.split('/').next()?;
    let repository = if set == HAYRO || set == HAYRO_LOAD {
        let repositories: &'static [Repository] = &[HAYRO_REPOSITORY];
        repositories
            .iter()
            .find(|repository| repository.folder == folder)
    } else if set == DOCUSIGN {
        let repositories: &'static [Repository] = &DOCUSIGN_REPOSITORIES;
        repositories
            .iter()
            .find(|repository| repository.folder == folder)
    } else {
        None
    };
    repository.map(|repository| {
        let source = format!("{} {}", repository.url, repository.commit);
        (source, repository.licence)
    })
}

/// A line of the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub set: String,
    /// Relative to the cache, or the name of a file that is made in code.
    pub path: String,
    pub sha256: String,
    pub source: String,
    pub licence: String,
    pub expected: Outcomes,
    pub note: String,
}

impl Line {
    /// A line for a file that is made in code, without outcomes.
    pub fn made_in_code(set: &str, name: &str) -> Line {
        Line {
            set: set.into(),
            path: name.into(),
            sha256: NONE.into(),
            source: BUILT.into(),
            licence: OWN_LICENCE.into(),
            expected: Outcomes::default(),
            note: String::new(),
        }
    }

    pub fn is_fetched(&self) -> bool {
        self.set != BUILT && self.set != MUTATED
    }

    fn parse(line: &str) -> Result<Line, String> {
        let fields: Vec<&str> = line.split('\t').collect();
        let [
            set,
            path,
            sha256,
            source,
            licence,
            read,
            rewrite,
            found,
            note,
        ] = fields[..]
        else {
            return Err(format!("{} columns instead of 9", fields.len()));
        };
        let line = Line {
            set: set.into(),
            path: path.into(),
            sha256: sha256.into(),
            source: source.into(),
            licence: licence.into(),
            expected: Outcomes {
                read: read.into(),
                rewrite: rewrite.into(),
                found: found.into(),
            },
            note: note.into(),
        };
        line.check()?;
        Ok(line)
    }

    fn check(&self) -> Result<(), String> {
        if !SETS.contains(&self.set.as_str()) {
            return Err(format!("unknown set {:?}", self.set));
        }
        let is_digit = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
        let (has_path, has_sha256, has_source) = if self.is_fetched() {
            let origin = fetched_origin(&self.set, &self.path);
            let is_origin = origin
                .is_some_and(|(source, licence)| self.source == source && self.licence == licence);
            (
                stays_inside(&self.path),
                self.sha256.len() == 64 && self.sha256.bytes().all(is_digit),
                is_origin,
            )
        } else {
            (
                !self.path.is_empty(),
                self.sha256 == NONE,
                self.source == BUILT,
            )
        };
        if !has_path {
            return Err(format!("bad path {:?}", self.path));
        }
        if !has_sha256 {
            return Err(format!("bad SHA-256 {:?}", self.sha256));
        }
        if !has_source {
            return Err(format!(
                "source {:?} or licence {:?} isn't the one of its repository",
                self.source, self.licence
            ));
        }
        self.expected.check()
    }
}

/// The line as the manifest has it.
impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fields = [
            &self.set,
            &self.path,
            &self.sha256,
            &self.source,
            &self.licence,
            &self.expected.read,
            &self.expected.rewrite,
            &self.expected.found,
            &self.note,
        ];
        f.write_str(&fields.map(String::as_str).join("\t"))
    }
}

/// Reads a manifest. One bad line makes all of it unusable.
pub fn parse_manifest(text: &str) -> Result<Vec<Line>, String> {
    let lines = text.lines().zip(1..);
    let mut lines = lines.filter(|(line, _)| !line.starts_with('#'));
    if lines.next().is_none_or(|(line, _)| line != HEADER) {
        return Err("the header of the manifest is missing".into());
    }
    let mut seen = BTreeSet::new();
    let mut parsed = Vec::new();
    for (line, number) in lines {
        let line = Line::parse(line).map_err(|error| format!("line {number}: {error}"))?;
        if !seen.insert((line.set.clone(), line.path.clone())) {
            return Err(format!("line {number}: the file is listed twice"));
        }
        parsed.push(line);
    }
    Ok(parsed)
}

/// Reads the manifest of the repository.
pub fn read_manifest() -> Result<Vec<Line>, String> {
    let path = corpus_folder().join("manifest.tsv");
    let text = fs::read_to_string(&path).map_err(|error| describe(&path, &error))?;
    parse_manifest(&text)
}

/// The notes of the manifest of the repository, by set and path. Only the first
/// two columns and the last one are read, so a manifest with other columns in
/// between keeps its notes when it is made again.
pub fn read_notes() -> Result<BTreeMap<(String, String), String>, String> {
    let path = corpus_folder().join("manifest.tsv");
    let text = fs::read_to_string(&path).map_err(|error| describe(&path, &error))?;
    let lines = text.lines().zip(1..);
    let mut lines = lines.filter(|(line, _)| !line.starts_with('#'));
    if lines
        .next()
        .is_none_or(|(line, _)| !line.starts_with("set\tpath\t"))
    {
        return Err("the header of the manifest is missing".into());
    }
    let mut notes = BTreeMap::new();
    for (line, number) in lines {
        let fields: Vec<&str> = line.split('\t').collect();
        let [set, path, .., note] = fields[..] else {
            return Err(format!("line {number}: {} columns", fields.len()));
        };
        let key = (set.to_string(), path.to_string());
        if notes.insert(key, note.to_string()).is_some() {
            return Err(format!("line {number}: the file is listed twice"));
        }
    }
    Ok(notes)
}

fn corpus_folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus")
}

fn cache_folder() -> PathBuf {
    corpus_folder().join(".cache")
}

fn describe(path: &Path, error: &std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

/// Whether a path leads to a place below the folder it is relative to.
pub fn stays_inside(path: &str) -> bool {
    let mut parts = Path::new(path).components();
    !path.is_empty()
        && !path.contains('\\')
        && parts.all(|part| matches!(part, Component::Normal(_)))
}

fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Lists the fetched files, without outcomes. Of files with the same content
/// in the `docusign` set, only the first is listed.
pub fn list_fetched() -> Result<Vec<Line>, String> {
    let mut lines = Vec::new();
    let folders = [
        (HAYRO, "custom"),
        (HAYRO, "other"),
        (HAYRO, "text"),
        (HAYRO_LOAD, "load"),
    ];
    for (set, folder) in folders {
        let folder = format!("{}/tests/pdfs/{folder}", HAYRO_REPOSITORY.folder);
        lines.extend(list_folder(set, &HAYRO_REPOSITORY, &folder)?);
    }
    let mut seen = BTreeSet::new();
    for repository in &DOCUSIGN_REPOSITORIES {
        let files = list_folder(DOCUSIGN, repository, repository.folder)?;
        let files = files.into_iter();
        lines.extend(files.filter(|line| seen.insert(line.sha256.clone())));
    }
    Ok(lines)
}

/// Lists the PDFs in a folder of the cache and below it, sorted by path.
fn list_folder(set: &str, repository: &Repository, folder: &str) -> Result<Vec<Line>, String> {
    let cache = cache_folder();
    let mut found = Vec::new();
    find_pdfs(&cache.join(folder), &mut found)?;
    let mut lines = Vec::new();
    for path in found {
        let relative = path.strip_prefix(&cache).ok().and_then(Path::to_str);
        let relative = relative.ok_or_else(|| format!("{}: bad path", path.display()))?;
        let bytes = fs::read(&path).map_err(|error| describe(&path, &error))?;
        lines.push(Line {
            set: set.into(),
            path: relative.into(),
            sha256: sha256(&bytes),
            source: format!("{} {}", repository.url, repository.commit),
            licence: repository.licence.into(),
            expected: Outcomes::default(),
            note: String::new(),
        });
    }
    lines.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(lines)
}

/// Links aren't followed.
fn find_pdfs(folder: &Path, found: &mut Vec<PathBuf>) -> Result<(), String> {
    let failed = |error: std::io::Error| describe(folder, &error);
    for entry in fs::read_dir(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let (path, kind) = (entry.path(), entry.file_type().map_err(failed)?);
        let is_pdf = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"));
        if kind.is_dir() {
            if entry.file_name() != ".git" {
                find_pdfs(&path, found)?;
            }
        } else if kind.is_file() && is_pdf {
            found.push(path);
        }
    }
    Ok(())
}

/// Reads a fetched file and compares its SHA-256.
pub fn load_fetched(line: &Line) -> Result<Vec<u8>, String> {
    if !stays_inside(&line.path) {
        return Err("the path leads out of the cache".into());
    }
    let path = cache_folder().join(&line.path);
    let bytes = fs::read(path).map_err(|error| format!("can't be read: {error}"))?;
    if sha256(&bytes) != line.sha256 {
        return Err("the SHA-256 is another one".into());
    }
    Ok(bytes)
}

/// What happened with a file: `ok`, the name of an error, or a description of
/// what is wrong with a written file. A manifest can't expect the last one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcomes {
    pub read: String,
    /// `-` if the file doesn't open.
    pub rewrite: String,
    /// What reading found, `-` if the file doesn't open. Otherwise the parts
    /// `pages=`, `chars=`, `anchors=`, `fields=`, `signed=` and `render=`, in
    /// this order and separated by spaces, for example `pages=2 chars=118
    /// anchors=1 fields=0 signed=no render=480x621`. A part whose operation
    /// failed has the name of the error as its value, as in
    /// `render=ImageTooLarge`. See `read` for what is counted.
    pub found: String,
}

impl Outcomes {
    /// Whether a manifest can expect them.
    pub fn check(&self) -> Result<(), String> {
        if !OUTCOMES.contains(&self.read.as_str()) {
            return Err(format!("bad outcome of reading: {:?}", self.read));
        }
        // A file that can be read has been opened, so it can be rewritten or not.
        let is_unopened = self.rewrite == NONE && self.read != OK;
        if !is_unopened && !OUTCOMES.contains(&self.rewrite.as_str()) {
            return Err(format!("bad outcome of rewriting: {:?}", self.rewrite));
        }
        // Only a file that opens has been read.
        match (is_unopened, self.found == NONE) {
            (true, true) => Ok(()),
            (true, false) => Err(format!(
                "found something in a file that doesn't open: {:?}",
                self.found
            )),
            (false, true) => Err("found nothing in a file that opens".into()),
            (false, false) => self.check_found(),
        }
    }

    /// Whether `found` has its parts in their order, each with a value of its
    /// kind or the name of an error, and whether its first error is the outcome
    /// of reading.
    fn check_found(&self) -> Result<(), String> {
        let bad = || Err(format!("bad findings: {:?}", self.found));
        let parts: Vec<&str> = self.found.split(' ').collect();
        if parts.len() != FOUND.len() {
            return bad();
        }
        let mut errors = Vec::new();
        for (part, key) in parts.into_iter().zip(FOUND) {
            let Some((_, value)) = part.split_once('=').filter(|(left, _)| *left == key) else {
                return bad();
            };
            let is_found = match key {
                "signed" => value == "yes" || value == "no",
                "render" => value
                    .split_once('x')
                    .is_some_and(|(width, height)| is_number(width) && is_number(height)),
                _ => is_number(value),
            };
            if is_found {
                continue;
            }
            // The page count is known when the file opens.
            if key == "pages" || value == OK || !OUTCOMES.contains(&value) {
                return bad();
            }
            errors.push(value);
        }
        let first_error = errors.first().copied().unwrap_or(OK);
        if first_error != self.read {
            return Err(format!(
                "the outcome of reading is {:?}, but the first error found is {first_error:?}",
                self.read
            ));
        }
        Ok(())
    }
}

/// Whether a value is a count: decimal digits only.
fn is_number(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// Opens a file, reads it in every way and rewrites it. An error doesn't end
/// this, so a panic is noticed in any step.
pub fn examine(line: &Line, bytes: Vec<u8>) -> Outcomes {
    without_panic_messages(line, || match Document::open(bytes) {
        Ok(doc) => {
            let (read, found) = read(&doc);
            Outcomes {
                read,
                rewrite: rewrite(&doc),
                found,
            }
        }
        Err(error) => Outcomes {
            read: name(&error),
            rewrite: NONE.into(),
            found: NONE.into(),
        },
    })
}

/// Reads the file in every way. Returns the outcome and what was found, as
/// `Outcomes` has them. `chars` counts the characters of the glyphs' text of
/// all pages as `Document::text` returns it: a glyph without known text is one
/// U+FFFD, and nothing is added between glyphs or pages. `anchors` counts the
/// matches of `ANCHOR`, and `render` is the size of page 1 at a width of 480.
fn read(doc: &Document) -> (String, String) {
    let reads = [
        tried("chars", doc.text(), |pages| {
            let glyphs = pages.iter().flat_map(|page| &page.glyphs);
            let chars = glyphs.map(|glyph| glyph.text.chars().count());
            chars.sum::<usize>().to_string()
        }),
        tried(
            "anchors",
            doc.find_anchors(&[AnchorQuery::new(ANCHOR)]),
            |found| found.iter().map(Vec::len).sum::<usize>().to_string(),
        ),
        tried("fields", doc.form_fields(), |fields| {
            fields.len().to_string()
        }),
        tried("signed", doc.has_signatures(), |signed| {
            String::from(if signed { "yes" } else { "no" })
        }),
        tried("render", doc.render(1, RenderSize::Width(480)), |image| {
            format!("{}x{}", image.width, image.height)
        }),
    ];
    let (results, parts): (Vec<_>, Vec<_>) = reads.into_iter().unzip();
    let mut found = vec![format!("pages={}", doc.pages().len())];
    found.extend(parts);
    (outcome(&results), found.join(" "))
}

/// Whether an operation failed, and what it found as `key=value`. If it failed,
/// the value is the name of the error. The result itself isn't kept, so a large
/// one is dropped at once.
fn tried<T>(
    key: &str,
    result: Result<T, PdfError>,
    value: impl FnOnce(T) -> String,
) -> (Result<(), PdfError>, String) {
    match result {
        Ok(found) => (Ok(()), format!("{key}={}", value(found))),
        Err(error) => {
            let part = format!("{key}={}", name(&error));
            (Err(error), part)
        }
    }
}

fn rewrite(doc: &Document) -> String {
    let pages = doc.pages().len();
    let mut faults: Vec<String> = Vec::new();
    let stamped = doc.stamp_all_pages(STAMP).map(|bytes| {
        let written = reopen(bytes, pages);
        faults.extend(written.err().map(|fault| format!("stamped file: {fault}")));
    });
    let removed = doc.remove_form_fields().map(|bytes| {
        let fields = reopen(bytes, pages).and_then(|written| match written.form_fields() {
            Ok(fields) if fields.is_empty() => Ok(()),
            Ok(fields) => Err(format!("{} form fields are left", fields.len())),
            Err(error) => Err(format!("its form fields give {}", name(&error))),
        });
        let fault = fields.err();
        faults.extend(fault.map(|fault| format!("file without fields: {fault}")));
    });
    let outcome = outcome(&[stamped, removed]);
    if faults.is_empty() || outcome == INTERNAL {
        outcome
    } else {
        faults.join(", ")
    }
}

/// Opens a written file, which must have as many pages as the original.
fn reopen(bytes: Vec<u8>, pages: usize) -> Result<Document, String> {
    let doc = Document::open(bytes).map_err(|error| format!("opening gives {}", name(&error)))?;
    if doc.pages().len() != pages {
        return Err(format!("{} pages instead of {pages}", doc.pages().len()));
    }
    Ok(doc)
}

/// The first error, or `ok`. `Internal` comes before all others, because an
/// earlier error must not hide a panic.
fn outcome(results: &[Result<(), PdfError>]) -> String {
    let errors = || results.iter().filter_map(|result| result.as_ref().err());
    let internal = errors().find(|error| **error == PdfError::Internal);
    let error = internal.or_else(|| errors().next());
    error.map_or_else(|| OK.into(), name)
}

/// The name of the variant, without its fields.
fn name(error: &PdfError) -> String {
    let debug = format!("{error:?}");
    debug.split(' ').next().unwrap_or_default().into()
}

thread_local! {
    /// The file that this thread works on.
    static CURRENT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Runs `f`. The message of a panic in it could quote the document, so only the
/// file and the place in the code are printed. Other threads aren't affected.
pub fn without_panic_messages<T>(line: &Line, f: impl FnOnce() -> T) -> T {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let usual = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let Some(file) = CURRENT.with_borrow(Option::clone) else {
                return usual(info);
            };
            match info.location() {
                Some(location) => eprintln!("{file}: panic at {location}"),
                None => eprintln!("{file}: panic"),
            }
        }));
    });

    /// Ends it also when `f` panics.
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            CURRENT.set(None);
        }
    }
    CURRENT.set(Some(format!("{} {}", line.set, line.path)));
    let _reset = Reset;
    f()
}

/// Examines the files of these lines and describes every one whose outcomes
/// aren't the expected ones, in the order of the lines.
pub fn differences(
    lines: &[Line],
    load: impl Fn(&Line) -> Result<Vec<u8>, String> + Sync,
) -> Vec<String> {
    let next = AtomicUsize::new(0);
    let found = Mutex::new(Vec::new());
    let work = || {
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(line) = lines.get(index) else {
                return;
            };
            let problem = match load(line).map(|bytes| examine(line, bytes)) {
                Ok(actual) if actual == line.expected => continue,
                Ok(actual) => format!(
                    "read: expected {}, got {}; rewrite: expected {}, got {}; \
                     found: expected {}, got {}",
                    line.expected.read,
                    actual.read,
                    line.expected.rewrite,
                    actual.rewrite,
                    line.expected.found,
                    actual.found
                ),
                Err(error) => error,
            };
            let problem = format!("{} {}: {problem}", line.set, line.path);
            found.lock().expect("the list").push((index, problem));
        }
    };
    thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(work);
        }
    });
    let mut found = found.into_inner().expect("the list");
    found.sort();
    found.into_iter().map(|(_, problem)| problem).collect()
}
