//! Tells the linker one thing about the program.
use std::env;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // Windows looks for libraries next to a program first, and ours may be in Downloads. This tells
    // it to take them only from its own folder, so that a fake one next to ours is never loaded.
    if env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
