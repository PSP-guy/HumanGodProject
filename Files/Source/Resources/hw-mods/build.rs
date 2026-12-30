//! Stamps the program with everything that decides what the files made of mods look like. When only other parts of the
//! launcher change, the files from before are still good.

use std::fs;
use std::path::{Path, PathBuf};

use xxhash_rust::xxh3::Xxh3;

fn files(path: PathBuf, all: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let entries = fs::read_dir(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        entries.for_each(|entry| files(entry.expect("a readable folder").path(), all));
    } else {
        all.push(path);
    }
}

fn main() {
    let root = Path::new("../..");
    let core = root.join("Core-and-Server/hw-core");
    let mut all = Vec::new();
    for source in ["src".into(), "data".into(), core.join("data"), core.join("src/table.rs"), root.join("Cargo.lock")] {
        println!("cargo:rerun-if-changed={}", source.display());
        files(source, &mut all);
    }
    all.sort();
    let mut hash = Xxh3::new();
    for path in all {
        hash.update(path.to_string_lossy().as_bytes());
        hash.update(&fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display())));
    }
    println!("cargo:rustc-env=HW_MODS_MAKER={:032x}", hash.digest128());
}
