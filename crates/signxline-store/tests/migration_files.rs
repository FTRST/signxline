//! Each driver's embedded migration list matches its folder exactly: one
//! entry per file, numbered and named as the file is, with its content.

use std::path::Path;

use signxline_store::Migration;

fn check(driver: &str, list: &[Migration]) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("migrations")
        .join(driver);
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    let found: Vec<(i64, String, String)> = files
        .iter()
        .map(|p| {
            let stem = p.file_stem().unwrap().to_str().unwrap();
            assert_eq!(p.extension().and_then(|e| e.to_str()), Some("sql"), "{p:?}");
            let (num, name) = stem.split_once('_').unwrap_or_else(|| panic!("{p:?}"));
            assert_eq!(num.len(), 4, "{p:?}: four-digit number");
            (
                num.parse().unwrap(),
                name.to_owned(),
                std::fs::read_to_string(p).unwrap(),
            )
        })
        .collect();
    let listed: Vec<(i64, String, String)> = list
        .iter()
        .map(|m| (m.version, m.name.to_owned(), m.sql.to_owned()))
        .collect();
    assert_eq!(
        listed,
        found,
        "{driver}: MIGRATIONS and {} differ",
        dir.display()
    );
    for (i, m) in list.iter().enumerate() {
        assert_eq!(m.version, i as i64 + 1, "{driver}: versions run 1, 2, 3…");
    }
}

#[test]
fn sqlite_list_matches_its_folder() {
    check("sqlite", signxline_store::sqlite::MIGRATIONS);
}

#[test]
fn postgres_list_matches_its_folder() {
    check("postgres", signxline_store::postgres::MIGRATIONS);
}
