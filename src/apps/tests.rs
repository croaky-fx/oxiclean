use super::*;
use crate::fixture::make_dirs;
use crate::testdir::TestDir;

fn put(path: PathBuf) {
    make_dirs(path.parent().unwrap());
    fs::write(path, b"x").unwrap();
}

fn found(app: &Path) -> Vec<String> {
    chromium_caches(app, &Mounts::default())
        .iter()
        .map(|path| path.strip_prefix(app).unwrap().display().to_string())
        .collect()
}

#[test]
fn test_the_caches_of_a_chromium_app_are_found() {
    let tmp = TestDir::new("apps_chromium");
    for file in [
        "Cache/Cache_Data/index",
        "Code Cache/js/index",
        "GPUCache/index",
        "GPUCache/data_0",
        "Default/DawnWebGPUCache/index",
        "Default/DawnWebGPUCache/index-dir/the-real-index",
        "Brave-Browser/Default/GrShaderCache/index",
        "Brave-Browser/Default/GrShaderCache/data_0",
        "GPUPersistentCache/GPUCache/abc/data",
        "CachedData/abc/main.code",
        "CachedExtensionVSIXs/one.vsix",
    ] {
        put(tmp.join(file));
    }
    assert_eq!(
        found(&tmp),
        [
            "Brave-Browser/Default/GrShaderCache",
            "Cache",
            "CachedData",
            "CachedExtensionVSIXs",
            "Code Cache",
            "Default/DawnWebGPUCache",
            "GPUCache",
            "GPUPersistentCache",
        ]
    );
}

#[test]
fn test_what_only_has_the_name_of_a_cache_is_left() {
    let tmp = TestDir::new("apps_names");
    for file in [
        // Nothing of Chromium's in them.
        "Cache/notes.txt",
        "Code Cache/notes.txt",
        "GPUCache/index",
        "ShaderCache/data_0",
        // No Chromium beside it.
        "CachedData/notes.txt",
        // Where a person's and a site's data are.
        "Service Worker/CacheStorage/Cache/Cache_Data/index",
        "IndexedDB/Cache/Cache_Data/index",
        "User/Cache/Cache_Data/index",
        "Local Storage/GPUCache/index",
        "Local Storage/GPUCache/data_0",
        // Deeper than an application keeps one.
        "a/b/c/d/Cache/Cache_Data/index",
    ] {
        put(tmp.join(file));
    }
    assert_eq!(found(&tmp), Vec::<String>::new());
}

#[test]
fn test_links_are_not_followed() {
    let tmp = TestDir::new("apps_links");
    let (app, elsewhere) = (tmp.join("app"), tmp.join("elsewhere"));
    put(elsewhere.join("Cache/Cache_Data/index"));
    make_dirs(&app);
    std::os::unix::fs::symlink(&elsewhere, app.join("profile")).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("Cache"), app.join("Cache")).unwrap();
    assert_eq!(found(&app), Vec::<String>::new());
    assert_eq!(
        directories_in(&tmp),
        [
            ("app".to_string(), app),
            ("elsewhere".to_string(), elsewhere)
        ]
    );
}

#[test]
fn test_what_is_mounted_inside_an_app_is_left() {
    let tmp = TestDir::new("apps_mounted");
    put(tmp.join("Cache/Cache_Data/index"));
    put(tmp.join("profile/Cache/Cache_Data/index"));
    let under = |mounted: &Path| chromium_caches(&tmp, &Mounts::of(&[mounted]));
    assert_eq!(under(&tmp.join("profile")), [tmp.join("Cache")]);
    assert_eq!(under(&tmp.join("Cache")), [tmp.join("profile/Cache")]);
    assert!(under(&tmp).is_empty());
}
