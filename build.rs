//! Build script: on Windows, links the static libarchive libraries from the vcpkg triplet folder.

use std::env;
use std::fs;
use std::path::PathBuf;

/// Emits the linker flags for the vcpkg libraries on Windows. Does nothing on other targets.
fn main() {
    println!("cargo:rerun-if-env-changed=UNPACKR_LIB_DIR");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Ok(dir) = env::var("UNPACKR_LIB_DIR") else {
        panic!("Set UNPACKR_LIB_DIR to the lib folder of the vcpkg triplet x64-windows-static");
    };
    println!("cargo:rustc-link-search=native={dir}");
    let mut names: Vec<String> = fs::read_dir(PathBuf::from(&dir))
        .unwrap_or_else(|error| panic!("Cannot read UNPACKR_LIB_DIR {dir}: {error}"))
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let is_lib = path.extension().is_some_and(|ext| ext == "lib");
            let stem = path.file_stem()?.to_str()?.to_owned();
            is_lib.then_some(stem)
        })
        .collect();
    names.sort();
    for name in names {
        println!("cargo:rustc-link-lib=static={name}");
    }
    // libarchive uses the Windows CNG API for random numbers and hashes.
    println!("cargo:rustc-link-lib=bcrypt");
}
