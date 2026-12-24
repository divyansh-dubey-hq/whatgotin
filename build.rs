//! Prepares two things for the program.
use std::env;
use std::fs;
use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=library");
    // Windows looks for libraries next to a program first, and ours may be in Downloads. This tells
    // it to take them only from its own folder, so that a fake one next to ours is never loaded.
    if env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    let list = Path::new(&env::var_os("OUT_DIR").unwrap()).join("library.rs");
    fs::write(list, library()).unwrap();
}

/// Lists what is known about each tool on this system, to build it into the program.
fn library() -> String {
    let system = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let folder = Path::new(&env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("library");
    let tools = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut tools: Vec<String> = tools
        .map(|tool| (tool.file_name(), tool.path().join(format!("{system}.json"))))
        .filter(|(_, file)| file.exists())
        .map(|(name, file)| format!("({name:?}, include_str!({file:?})),\n"))
        .collect();
    tools.sort();
    format!("&[\n{}]\n", tools.concat())
}
