//! Exports the target triple the binary is built for as `SPM_TARGET`: it names
//! the binary's GitHub Release asset in the update notice (`src/selfupdate.rs`).

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=SPM_TARGET={target}");
    println!("cargo:rerun-if-changed=build.rs");
}
