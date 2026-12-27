use sha2::{Digest, Sha256};
use std::{
    env,
    fmt::Write,
    fs, io,
    path::{Path, PathBuf},
};

fn main() -> io::Result<()> {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../apps/console");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("console.rs");
    let _ = fs::create_dir_all(root.join("dist"));
    let mut files = Vec::new();
    for name in [
        "src",
        "index.html",
        "package.json",
        "package-lock.json",
        "tsconfig.json",
        "vite.config.ts",
        "dist",
    ] {
        println!("cargo::rerun-if-changed={}", root.join(name).display());
        if name != "src" && name != "dist" {
            files.push(name.to_owned());
        }
    }
    let table = match manifest(&root, &mut files) {
        Ok(table) => table,
        Err(err) => {
            // cargo-fuzz builds for release too, but serves no page.
            let fuzzing = env::var_os("CARGO_CFG_FUZZING").is_some();
            if env::var("PROFILE").unwrap() == "release" && !fuzzing {
                panic!("Missing or stale console: run make console first ({err})");
            }
            "None".into()
        }
    };
    fs::write(out, format!("static APP: Option<App> = {table};"))
}

fn sources(root: &Path, dir: &str, files: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(root.join(dir))? {
        let entry = entry?;
        let name = format!("{dir}/{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            sources(root, &name, files)?;
        } else {
            files.push(name);
        }
    }
    Ok(())
}

fn manifest(root: &Path, files: &mut Vec<String>) -> io::Result<String> {
    let expected = fs::read(root.join("dist/fingerprint"))?;
    sources(root, "src", files)?;
    files.push("dist/index.html".into());
    let mut entries = String::new();
    let mut names = fs::read_dir(root.join("dist/assets"))?.collect::<io::Result<Vec<_>>>()?;
    names.sort_by_key(|e| e.file_name());
    for entry in names {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".gz") {
            continue;
        }
        if !name.contains('-') || !(name.ends_with(".css") || name.ends_with(".js")) {
            return Err(io::Error::other("unexpected console asset"));
        }
        let path = entry.path();
        let packed = path.with_file_name(format!("{name}.gz"));
        files.push(format!("dist/assets/{name}"));
        files.push(format!("dist/assets/{name}.gz"));
        write!(entries,"File {{ name:{name:?}, plain:include_bytes!({path:?}), gzip:include_bytes!({packed:?}) }},").unwrap();
    }
    // Match the ordered paths and content digests written by Vite.
    files.sort();
    let mut hash = Sha256::new();
    for path in files {
        hash.update(path.as_bytes());
        hash.update([0]);
        hash.update(Sha256::digest(fs::read(root.join(path))?));
    }
    if entries.is_empty() || hash.finalize()[..] != expected {
        return Err(io::Error::other("console fingerprint mismatch"));
    }
    let page = root.join("dist/index.html");
    Ok(format!(
        "Some(App {{page: include_str!({page:?}), files:&[{entries}]}})"
    ))
}
