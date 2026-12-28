//! Where package managers keep what they have downloaded, for the next install. Their own uninstall
//! leaves it there, and so do we.
use crate::places::is_inside;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How many changes there are in the cache of each package manager.
pub type Downloads = BTreeMap<&'static str, usize>;

const CACHES: &[(&str, &str)] = &[
    ("npm", "AppData/Local/npm-cache"),
    ("npm", ".npm"),
    ("pip", "AppData/Local/pip/cache"),
    ("pip", ".cache/pip"),
    ("pip", "Library/Caches/pip"),
    ("pnpm", "AppData/Local/pnpm-cache"),
    ("pnpm", ".cache/pnpm"),
    ("pnpm", "Library/Caches/pnpm"),
    ("Yarn", "AppData/Local/Yarn/Cache"),
    ("Yarn", ".cache/yarn"),
    ("Yarn", "Library/Caches/Yarn"),
    ("uv", "AppData/Local/uv/cache"),
    ("uv", ".cache/uv"),
    ("Cargo", ".cargo/registry"),
];

/// Whose cache this is in.
pub fn cache_of(path: &Path, home: &Path) -> Option<&'static str> {
    let mut caches = CACHES.iter();
    let found = caches.find(|(_, folder)| is_inside(path, &home.join(folder)));
    found.map(|(name, _)| *name)
}

/// Sorts out what is in such a cache. The other places are what is left.
pub fn sort_out<'a>(paths: &'a [PathBuf], home: &Path) -> (Downloads, Vec<&'a PathBuf>) {
    let (mut downloads, mut others) = (Downloads::new(), Vec::new());
    for path in paths {
        match cache_of(path, home) {
            Some(name) => *downloads.entry(name).or_default() += 1,
            None => others.push(path),
        }
    }
    (downloads, others)
}

/// Such as `the download cache of npm. Its own uninstall leaves that too`.
pub fn place(downloads: &Downloads) -> String {
    let names: Vec<&str> = downloads.keys().copied().collect();
    let whose = if names.len() == 1 { "Its" } else { "Their" };
    let names = names.join(", ");
    format!("the download cache of {names}. {whose} own uninstall leaves that too")
}

/// Whether this file makes its folder a package of Node. npm counts those too.
pub fn is_package(path: &Path) -> bool {
    let mut names = path.iter().rev().map(|name| name.to_string_lossy());
    if names.next().as_deref() != Some("package.json") || names.next().is_none() {
        return false;
    }
    let above = names.next().unwrap_or_default();
    above == "node_modules"
        || above.starts_with('@') && names.next().as_deref() == Some("node_modules")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_cache_of_each_package_manager() {
        let home = Path::new("/home/me");
        let places = [
            "AppData/Local/npm-cache/_cacache/index-v5/a",
            "AppData/Local/npm-cache/_logs/x.log",
            ".npm",
            ".cache/pip/http/x",
            ".cache/other/x",
            "AppData/Local/npm-cache-of-mine/x",
            "work/.npm/x",
        ];
        let places = places.map(|place| home.join(place));
        let (downloads, others) = sort_out(&places, home);
        assert_eq!(downloads, [("npm", 3), ("pip", 1)].into());
        assert_eq!(others, places[4..].iter().collect::<Vec<_>>());
    }

    #[test]
    fn counts_packages_like_npm() {
        let files = [
            "npm/cowsay.cmd",
            "npm/node_modules/cowsay/package.json",
            "npm/node_modules/cowsay/index.js",
            "npm/node_modules/cowsay/node_modules/yargs/package.json",
            "npm/node_modules/cowsay/node_modules/@scope/name/package.json",
            // Not packages of their own.
            "npm/node_modules/cowsay/esm/package.json",
            "npm/node_modules/@scope/name/lib/package.json",
        ];
        let packages = files.iter().filter(|file| is_package(Path::new(file)));
        assert_eq!(packages.count(), 3);
    }
}
