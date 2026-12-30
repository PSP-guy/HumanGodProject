use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let def_path = manifest_dir.join("version.def");
    println!("cargo:rerun-if-changed={}", def_path.display());
    println!("cargo:rerun-if-changed=src/seh_shim.c");
    cc::Build::new().file("src/seh_shim.c").compile("hw_seh_shim");
    println!("cargo:rustc-cdylib-link-arg=/DEF:{}", def_path.display());
}
