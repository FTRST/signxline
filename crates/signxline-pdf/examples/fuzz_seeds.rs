//! Writes the files of the `built` set into the seed folders of the fuzz
//! targets that read PDFs: `fuzz/corpus/read` and `fuzz/corpus/rewrite`. A
//! seed with the same name is replaced, other files in the folders stay. The
//! target `anchor` makes its own glyphs and needs no seeds.

#[path = "../tests/common/mod.rs"]
mod common;
#[path = "../tests/corpus_support/mod.rs"]
mod corpus_support;

use std::fs;
use std::path::Path;
use std::process::ExitCode;

const TARGETS: [&str; 2] = ["read", "rewrite"];

fn main() -> ExitCode {
    match write_seeds() {
        Ok(count) => {
            println!("{count} seeds for each of {}", TARGETS.join(", "));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Returns the number of seeds for each target.
fn write_seeds() -> Result<usize, String> {
    let files = corpus_support::built::built_files();
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fuzz")
        .join("corpus");
    for target in TARGETS {
        let folder = corpus.join(target);
        fs::create_dir_all(&folder).map_err(|error| format!("{}: {error}", folder.display()))?;
        for (name, bytes) in &files {
            let path = folder.join(format!("{name}.pdf"));
            fs::write(&path, bytes).map_err(|error| format!("{}: {error}", path.display()))?;
        }
    }
    Ok(files.len())
}
