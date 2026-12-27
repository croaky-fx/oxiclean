//! The caches that applications keep outside `~/.cache`.
//!
//! Chromium, and every application built on it (Electron and its relatives),
//! keeps cache folders next to its sign-ins and settings in `~/.config`. A
//! flatpak application has all of that in `~/.var/app/<id>`. Only the folders
//! named here are taken, and only when what is in them is what Chromium puts
//! there: a directory that happens to be called `Cache` is not enough.

use std::fs;
use std::path::{Path, PathBuf};

use crate::mounts::Mounts;

/// How many directories below an application's own a cache folder is looked for
/// in: `BraveSoftware/Brave-Browser/Default/GPUCache`.
const DEPTH: u32 = 3;

/// Directories that hold what a person or a site has saved. They are not looked
/// into, so nothing in them is ever taken, whatever it is called.
const NEVER_INSIDE: &[&str] = &[
    "Service Worker",
    "IndexedDB",
    "Local Storage",
    "Session Storage",
    "WebStorage",
    "File System",
    "blob_storage",
    "databases",
    "User",
    "Extensions",
    "extensions",
    "node_modules",
];

/// The directories directly in `root`, links left out, in the order of their
/// names, with the names.
pub(crate) fn directories_in(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
        .collect();
    found.sort();
    found
}

/// The cache folders of a Chromium application whose directory is `dir`. What is
/// mounted inside it is not part of it, and is not looked into.
pub(crate) fn chromium_caches(dir: &Path, mounts: &Mounts) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if !mounts.is_mount_point(dir) {
        look(dir, DEPTH, mounts, &mut found);
    }
    found.sort();
    found
}

fn look(dir: &Path, depth: u32, mounts: &Mounts, found: &mut Vec<PathBuf>) {
    for (name, path) in directories_in(dir) {
        if mounts.is_mount_point(&path) {
            continue;
        }
        if is_chromium_cache(&name, &path, dir) {
            found.push(path);
        } else if depth > 0 && !NEVER_INSIDE.contains(&name.as_str()) {
            look(&path, depth - 1, mounts, found);
        }
    }
}

/// Whether the directory `path`, called `name` and found in `parent`, is one of
/// Chromium's caches.
fn is_chromium_cache(name: &str, path: &Path, parent: &Path) -> bool {
    let has_dir = |dir: &Path, inside: &str| dir.join(inside).is_dir();
    // The index of a disk cache, with the data beside it.
    let disk_cache = || {
        path.join("index").is_file()
            && (path.join("data_0").is_file() || has_dir(path, "index-dir"))
    };
    match name {
        "Cache" => has_dir(path, "Cache_Data") || disk_cache(),
        "Code Cache" => has_dir(path, "js") || has_dir(path, "wasm"),
        "GPUCache" | "DawnCache" | "DawnGraphiteCache" | "DawnWebGPUCache" | "ShaderCache"
        | "GrShaderCache" | "GraphiteDawnCache" => disk_cache(),
        "GPUPersistentCache" => has_dir(path, "GPUCache"),
        // What VS Code and editors made from it compile and download again.
        "CachedData" | "CachedExtensionVSIXs" => ["Code Cache", "GPUCache"]
            .iter()
            .any(|beside| is_chromium_cache(beside, &parent.join(beside), parent)),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
