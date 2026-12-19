//! Embeds the build id of the engine source this app was built with
//! (`FREEFALL_BUILD_ID`): the hash of `src/freefall` (core's `build_id.rs`,
//! included here so the app and its tests use the very same code). The app
//! refuses an engine whose build id differs. Outside the repo (no
//! `src/freefall` beside `clients`) the id is "unknown" and no check runs.

#[path = "../core/src/build_id.rs"]
mod build_id;
#[path = "../core/src/sha256.rs"]
mod sha256;

fn main() {
    let pkg = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/freefall");
    println!("cargo:rerun-if-changed={}", pkg.display());
    println!("cargo:rerun-if-changed=build.rs");
    let id = if pkg.is_dir() {
        build_id::of_package(&pkg).unwrap_or_else(|e| panic!("cannot hash {}: {e}", pkg.display()))
    } else {
        "unknown".to_string()
    };
    println!("cargo:rustc-env=FREEFALL_BUILD_ID={id}");
}
