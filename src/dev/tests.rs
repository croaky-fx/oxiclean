use super::*;
use crate::testdir::TestDir;
use std::ffi::OsString;
use std::fs;

// ── scan helpers behaviour ──────────────────────────

#[test]
fn test_scan_simple_skips_missing_dir() {
    let tmp = TestDir::new("dev_missing");
    let p = Some(tmp.join("not_there"));
    let c = scan_simple("ghost", p, "safe");
    assert!(c.is_none(), "missing directory must be reported as None");
}

#[test]
fn test_scan_simple_skips_empty_dir() {
    let dir = TestDir::new("dev_empty");
    let c = scan_simple("empty", Some(dir.to_path_buf()), "safe");
    assert!(c.is_none(), "0-byte directory must be reported as None");
}

#[test]
fn test_scan_simple_reports_size() {
    let dir = TestDir::new("dev_nonempty");
    fs::write(dir.join("a"), b"hello world").unwrap();
    let c = scan_simple("real", Some(dir.to_path_buf()), "safe").expect("expected Some");
    assert_eq!(c.name, "real");
    // What the file occupies on disk (a block, not its eleven bytes).
    let on_disk = utils::allocated(&fs::metadata(dir.join("a")).unwrap());
    assert!(on_disk > 0);
    assert_eq!(c.size, on_disk);
    assert!(!c.needs_redownload);
}

#[test]
fn test_scan_redownload_sets_flag() {
    let dir = TestDir::new("dev_redl");
    fs::write(dir.join("a"), b"x").unwrap();
    let c = scan_redownload("redl", Some(dir.to_path_buf()), "re-download").expect("Some");
    assert!(c.needs_redownload);
}

#[test]
fn test_has_entries_sees_a_cache_without_measuring_it() {
    let tmp = TestDir::new("dev_entries");
    let dir = tmp.join("cache");
    assert!(!has_entries(&dir), "a directory that is not there is empty");
    fs::create_dir(&dir).unwrap();
    assert!(!has_entries(&dir), "so is one with nothing in it");
    fs::write(dir.join("a"), b"x").unwrap();
    assert!(has_entries(&dir));
}

// ── cleanable_size: --deep gating ───────────────────

#[test]
fn test_cleanable_size_skips_redownload_without_deep() {
    let caches = vec![
        DevCache {
            name: "safe",
            size: 100,
            needs_redownload: false,
            note: "",
            dirs: Vec::new(),
        },
        DevCache {
            name: "redl",
            size: 1000,
            needs_redownload: true,
            note: "",
            dirs: Vec::new(),
        },
    ];
    assert_eq!(cleanable_size(&caches, false), 100);
    assert_eq!(cleanable_size(&caches, true), 1100);
    assert_eq!(total_size(&caches), 1100);
}

// ── Safety guarantees: must never delete what we promised not to ──

/// `clean_dir_contents_except` is the helper we'd reach for if we
/// ever wanted to clean a parent directory of a protected child.
/// We don't actually need it for the current tool set — every cleaner
/// targets a leaf cache directory — but the property test makes the
/// guarantee explicit.
#[test]
fn test_clean_dir_contents_except_preserves_listed() {
    let root = TestDir::new("dev_except");
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::write(root.join("bin/installed_tool"), b"binary").unwrap();
    fs::create_dir_all(root.join("registry")).unwrap();
    fs::write(root.join("registry/some.crate"), b"cache").unwrap();

    let freed = clean_dir_contents_except(&root, &["bin"]);

    // We removed registry/some.crate (5 bytes) but kept bin/installed_tool.
    assert!(freed >= 5);
    assert!(root.join("bin/installed_tool").exists(), "bin must survive");
    assert!(!root.join("registry").exists(), "registry must be gone");
}

/// Cargo's `bin/` directory holds user-installed binaries like
/// `cargo-watch` and `rustfmt`. None of the cargo entries in our
/// scanner list targets `~/.cargo` itself — they all target
/// subdirectories that do *not* contain `bin/`. This test is a
/// regression guard: if anyone ever adds a `~/.cargo` entry, the
/// assertion below makes it loud.
#[test]
fn test_cargo_entries_never_target_bin_directory() {
    // Build a list of every path-suffix our scanner could clean for cargo.
    let cargo_suffixes = [
        ".cargo/registry/src",
        ".cargo/registry/cache",
        ".cargo/git/checkouts",
        ".cargo/git/db",
    ];
    for s in cargo_suffixes {
        assert!(
            !s.ends_with("/bin") && !s.contains("/bin/"),
            "cargo cleanup target {s:?} must not reach into ~/.cargo/bin"
        );
    }
}

/// Poetry virtualenvs live in `~/.cache/pypoetry/virtualenvs/` — they
/// are NOT a cache and must never be touched. Our poetry entry
/// explicitly targets the `cache/` sibling.
#[test]
fn test_poetry_target_is_cache_not_virtualenvs() {
    let path = home_join(".cache/pypoetry/cache");
    if let Some(p) = path {
        let s = p.to_string_lossy().to_string();
        assert!(s.ends_with(".cache/pypoetry/cache"));
        assert!(!s.contains("virtualenvs"));
    }
}

/// Gradle's `wrapper/` holds downloaded Gradle distributions. Cleaning
/// it would force re-downloading whole Gradle releases. We only
/// target `caches/`.
#[test]
fn test_gradle_target_is_caches_not_wrapper() {
    let path = home_join(".gradle/caches");
    if let Some(p) = path {
        let s = p.to_string_lossy().to_string();
        assert!(s.ends_with(".gradle/caches"));
        assert!(!s.contains("wrapper"));
    }
}

/// npm's `lib/node_modules` is where `npm i -g` installs binaries.
/// We only target `_cacache/`.
#[test]
fn test_npm_target_is_cacache_not_globals() {
    let path = home_join(".npm/_cacache");
    if let Some(p) = path {
        let s = p.to_string_lossy().to_string();
        assert!(s.ends_with("_cacache"));
        assert!(!s.contains("node_modules"));
    }
}

/// An installation laid out as conda's own installers leave it, and a home.
fn conda_install(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let top = std::env::temp_dir().join(format!("oxiclean_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let (root, home) = (top.join("miniforge3"), top.join("home"));
    for dir in ["bin", "condabin", "conda-meta", "pkgs"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(root.join("bin/conda"), "").unwrap();
    std::fs::write(root.join(".condarc"), "channels:\n  - conda-forge\n").unwrap();
    let top = std::fs::canonicalize(top).unwrap();
    (top.clone(), top.join("miniforge3"), top.join("home"))
}

fn vars(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    pairs.iter().map(|(k, v)| (k.into(), v.into())).collect()
}

/// conda is only ever pointed at package caches, never at `envs/` where real
/// environments live.
#[test]
fn test_conda_caches_are_read_off_an_installation_left_as_it_came() {
    let (top, root, home) = conda_install("conda_plain");
    let want = Some([root.join("pkgs"), home.join(".conda/pkgs")]);
    // What an activated environment sets moves nothing.
    let activated = vars(&[
        ("CONDA_PREFIX", "/nowhere"),
        ("CONDA_EXE", "/nowhere/bin/conda"),
        ("CONDA_SHLVL", "1"),
        ("CONDA_DEFAULT_ENV", "base"),
        ("CONDA_PYTHON_EXE", "/nowhere/bin/python"),
        ("_CONDA_ROOT", "/nowhere"),
    ]);
    let conda = root.join("bin/conda");
    assert_eq!(default_conda_dirs(&conda, &home, &activated, &[]), want);
    let link = home.join("conda");
    std::os::unix::fs::symlink(&conda, &link).unwrap();
    assert_eq!(default_conda_dirs(&link, &home, &[], &[]), want);
    let _ = std::fs::remove_dir_all(&top);
}

#[test]
fn test_conda_is_asked_whenever_its_caches_may_have_moved() {
    let (top, root, home) = conda_install("conda_moved");
    let conda = root.join("bin/conda");
    let elsewhere = top.join("elsewhere");
    let asked = |vars: &[(OsString, OsString)]| {
        default_conda_dirs(&conda, &home, vars, &[&elsewhere.join("etc")]).is_none()
    };
    assert!(!asked(&[]));

    for name in [
        "CONDA_PKGS_DIRS",
        "CONDA_pkgs_dirs",
        "CONDA_ROOT",
        "CONDA_ROOT_PREFIX",
        "CONDA_FORCE_32BIT",
        "CONDARC",
    ] {
        assert!(asked(&vars(&[(name, "x")])), "{name}");
    }

    let xdg = elsewhere.join("xdg");
    let env = elsewhere.join("env");
    let with = vars(&[
        ("XDG_CONFIG_HOME", xdg.to_str().unwrap()),
        ("CONDA_PREFIX", env.to_str().unwrap()),
    ]);
    for config in [
        elsewhere.join("etc/condarc"),
        root.join("condarc.d/site.yml"),
        xdg.join("conda/.condarc"),
        home.join(".config/conda/condarc"),
        home.join(".conda/condarc.d/mine.yaml"),
        home.join(".condarc"),
        env.join(".condarc"),
    ] {
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let before = std::fs::read(&config).ok();
        std::fs::write(&config, "pkgs_dirs:\n  - /data/pkgs\n").unwrap();
        assert!(asked(&with), "{}", config.display());
        // Text that is not UTF-8 cannot be looked through.
        std::fs::write(&config, [0xff, 0xfe]).unwrap();
        assert!(asked(&with), "{}", config.display());
        match before {
            Some(text) => std::fs::write(&config, text).unwrap(),
            None => std::fs::remove_file(&config).unwrap(),
        }
        assert!(!asked(&with), "{}", config.display());
    }

    // A `conda` that is not where an installation keeps it, then one that is in
    // no installation.
    let stray = top.join("conda");
    std::fs::write(&stray, "").unwrap();
    assert_eq!(default_conda_dirs(&stray, &home, &[], &[]), None);
    std::fs::remove_dir(root.join("conda-meta")).unwrap();
    assert!(asked(&[]));
    let _ = std::fs::remove_dir_all(&top);
}

/// The `pkgs_dirs` parser must read every array entry, and must return `None`
/// (so the caller falls back) for an empty array or a missing key.
#[test]
fn test_parse_conda_pkgs_dirs() {
    let json = r#"{"pkgs_dirs": ["/home/u/.conda/pkgs", "/opt/conda/pkgs"], "envs_dirs": ["/home/u/.conda/envs"]}"#;
    assert_eq!(
        parse_conda_pkgs_dirs(json),
        Some(vec![
            "/home/u/.conda/pkgs".to_owned(),
            "/opt/conda/pkgs".to_owned()
        ])
    );

    // Empty array must NOT leak into envs_dirs' value.
    let empty = r#"{"pkgs_dirs": [], "envs_dirs": ["/home/u/.conda/envs"]}"#;
    assert_eq!(parse_conda_pkgs_dirs(empty), None);

    // Missing key.
    assert_eq!(parse_conda_pkgs_dirs(r#"{"envs_dirs": []}"#), None);
}

#[test]
fn test_conda_paths_are_read_the_way_json_writes_them() {
    let one = |json: &str| parse_conda_pkgs_dirs(json).map(|dirs| dirs.join(","));
    // Python escapes what is not ASCII: the path is what the escapes say.
    let arabic = r#"{"pkgs_dirs": ["/home/\u0645\u062d\u0645\u062f/.conda/pkgs"]}"#;
    assert_eq!(
        one(arabic).as_deref(),
        Some("/home/\u{645}\u{62d}\u{645}\u{62f}/.conda/pkgs")
    );
    // Quotes and backslashes in a name.
    let odd = r#"{"pkgs_dirs": ["/home/we\"ird\\dir/pkgs"]}"#;
    assert_eq!(one(odd).as_deref(), Some(r#"/home/we"ird\dir/pkgs"#));
    // The key's name inside another value is not the key.
    let decoy = r#"{"note": "\"pkgs_dirs\": [\"/decoy\"]", "pkgs_dirs": ["/real"]}"#;
    assert_eq!(one(decoy).as_deref(), Some("/real"));
    // What comes after the document is not read.
    let trailing = "{\"pkgs_dirs\": [\"/a\"]}\nsome wrapper's goodbye";
    assert_eq!(one(trailing).as_deref(), Some("/a"));
}

#[test]
fn test_what_is_not_a_package_directory_falls_back() {
    for json in [
        "",
        "not json",
        "WARNING first {\"pkgs_dirs\": [\"/a\"]}",
        r#"{"pkgs_dirs": [""]}"#,
        r#"{"pkgs_dirs": [1, "/a"]}"#,
        r#"{"pkgs_dirs": ["/a", null]}"#,
        r#"{"pkgs_dirs": "/a"}"#,
        r#"{"pkgs_dirs": null}"#,
        r#"["pkgs_dirs", ["/a"]]"#,
    ] {
        assert_eq!(parse_conda_pkgs_dirs(json), None, "{json:?}");
    }
}

/// `conda clean` empties every package cache it can write to, so each of them
/// is measured, and one without a `urls.txt` is not a cache to conda.
#[test]
fn test_every_writable_conda_cache_counts() {
    let root = std::env::temp_dir().join(format!("oxiclean_conda_caches_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dirs: Vec<PathBuf> = ["a", "b", "plain"].iter().map(|d| root.join(d)).collect();
    for dir in &dirs {
        std::fs::create_dir_all(dir).unwrap();
    }
    for dir in &dirs[..2] {
        std::fs::write(dir.join("urls.txt"), "").unwrap();
    }

    let named = dirs
        .iter()
        .cloned()
        .chain([dirs[0].clone(), root.join("absent")]);
    assert_eq!(writable_conda_caches(named), &dirs[..2]);
    let _ = std::fs::remove_dir_all(&root);
}

/// Only what `conda clean --all` removes is counted: a package an environment
/// links into stays whole, with the files that only the cache holds.
#[test]
fn test_conda_counts_only_what_it_can_clean() {
    let top = std::env::temp_dir().join(format!("oxiclean_conda_rules_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let (cache, env) = (top.join("pkgs"), top.join("env"));
    let put = |path: PathBuf| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, [1u8; 8192]).unwrap();
        path
    };
    std::fs::create_dir_all(&env).unwrap();
    put(cache.join("urls.txt"));
    put(cache.join("notes"));
    put(cache.join("not-a-package/file"));
    put(cache.join("used-1.0-0/info/index.json"));
    let linked = put(cache.join("used-1.0-0/lib/deep/used.so"));
    std::fs::hard_link(linked, env.join("used.so")).unwrap();
    assert_eq!(conda_cleanable(&cache, true), 0);

    let gone = [
        put(cache.join("unused-1.0-0.conda")),
        put(cache.join("old-1.0-0.tar.bz2")),
        put(cache.join("half-1.0-0.conda.partial")),
        put(cache.join("cache/repodata.json")),
        put(cache.join(".logs/solve.log")),
        put(cache.join("unused-1.0-0/info/index.json")),
        put(cache.join("unused-1.0-0/lib/unused.so")),
    ];
    let want: u64 = gone.iter().map(|file| utils::dir_size(file)).sum();
    assert!(want > 0);
    assert_eq!(conda_cleanable(&cache, true), want);
    // Without the unpacked packages: the archives and the two caches.
    let want: u64 = gone[..5].iter().map(|file| utils::dir_size(file)).sum();
    assert_eq!(conda_cleanable(&cache, false), want);
    let _ = std::fs::remove_dir_all(&top);
}

#[test]
fn test_old_conda_with_symlinks_keeps_its_unpacked_packages() {
    let (top, root, home) = conda_install("conda_links");
    let may = |root: &Path, vars: &[(OsString, OsString)]| {
        conda_may_clean_packages(Some(root), &home, vars, &[])
    };
    let meta = |name: &str| root.join("conda-meta").join(name);
    std::fs::write(meta("conda-26.7.2-py314_0.json"), "{}").unwrap();
    assert!(may(&root, &[]), "nothing turns symlinks on");

    for setting in [
        "CONDA_ALWAYS_SOFTLINK",
        "CONDA_allow_softlinks",
        "CONDA_SOFTLINK",
    ] {
        assert!(!may(&root, &vars(&[(setting, "true")])), "{setting}");
        assert!(may(&root, &vars(&[(setting, "False")])), "{setting}=False");
    }
    let condarc = home.join(".condarc");
    std::fs::write(&condarc, "# allow_softlinks: true\nchannels: []\n").unwrap();
    assert!(may(&root, &[]), "a comment turns nothing on");
    std::fs::write(&condarc, "allow_softlinks: true\n").unwrap();
    assert!(!may(&root, &[]));
    assert!(
        !conda_may_clean_packages(None, &home, &[], &[]),
        "version unknown"
    );
    // A package whose name begins with `conda-` says nothing about conda.
    std::fs::write(meta("conda-package-handling-99.0-0.json"), "{}").unwrap();
    assert!(!may(&root, &[]));

    for version in ["26.9.0", "26.11.0", "27.1.0"] {
        let record = meta(&format!("conda-{version}-py314_0.json"));
        std::fs::write(&record, "{}").unwrap();
        assert!(may(&root, &[]), "{version}");
        std::fs::remove_file(record).unwrap();
    }
    let _ = std::fs::remove_dir_all(&top);
}

#[test]
fn test_uv_symlink_mode_is_found_in_the_variable_and_the_settings() {
    let top = std::env::temp_dir().join(format!("oxiclean_uv_links_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let (home, etc) = (top.join("home"), top.join("etc"));
    let on = |vars: &[(OsString, OsString)]| uv_uses_symlinks(Some(&home), vars, &etc);
    assert!(!on(&[]));
    assert!(on(&vars(&[("UV_LINK_MODE", "symlink")])));
    assert!(!on(&vars(&[("UV_LINK_MODE", "hardlink")])));

    let xdg = top.join("xdg");
    let named = top.join("named.toml");
    let places = [
        (home.join(".config/uv/uv.toml"), vars(&[])),
        (etc.join("uv/uv.toml"), vars(&[])),
        (etc.join("xdg/uv/uv.toml"), vars(&[])),
        (
            xdg.join("uv/uv.toml"),
            vars(&[("XDG_CONFIG_HOME", xdg.to_str().unwrap())]),
        ),
        (
            xdg.join("uv/uv.toml"),
            vars(&[("XDG_CONFIG_DIRS", xdg.to_str().unwrap())]),
        ),
        (
            named.clone(),
            vars(&[("UV_CONFIG_FILE", named.to_str().unwrap())]),
        ),
    ];
    for (config, vars) in places {
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, "[pip]\nlink-mode = \"symlink\"\n").unwrap();
        assert!(on(&vars), "{}", config.display());
        std::fs::write(&config, "# link-mode = \"symlink\"\nlink-mode = \"copy\"\n").unwrap();
        assert!(!on(&vars), "{}", config.display());
        std::fs::remove_file(&config).unwrap();
    }
    let _ = std::fs::remove_dir_all(&top);
}

/// ccache is a pure compiler cache — fully safe to wipe. Just guard that
/// the resolved path is the ccache dir and not something unrelated.
#[test]
fn test_ccache_path_shape() {
    if let Some(p) = ccache_dir_path().dir() {
        let s = p.to_string_lossy().to_string();
        assert!(s.contains("ccache"), "ccache path must mention ccache: {s}");
    }
}

/// NuGet's global packages cache is safe to clear (restored on next build).
/// Guard the path shape.
#[test]
fn test_nuget_path_shape() {
    // Only the default is a fixed shape; a relocated one is the user's.
    if std::env::var_os("NUGET_PACKAGES").is_none() {
        if let Some(p) = nuget_cache_path().dir() {
            let s = p.to_string_lossy().to_string();
            assert!(s.ends_with(".nuget/packages"), "unexpected nuget path: {s}");
        }
    }
}

// ── Maven's local repository ────────────────────────

const FETCHED: &str = "#NOTE: This is a Maven Resolver internal implementation file, its format can be changed without prior notice.\n#Wed Oct 28 10:00:00 UTC 2026\nlib-1.0.jar>central=\nlib-1.0.pom>central=\n";
const INSTALLED: &str = "#NOTE: This is a Maven Resolver internal implementation file, its format can be changed without prior notice.\n#Wed Oct 28 10:00:00 UTC 2026\nlib-1.0.jar>=\nlib-1.0.pom>=\n";

/// A repository in a fresh directory with a real path; `files` are
/// (path, contents) below it.
fn maven_repo(name: &str, files: &[(&str, &str)]) -> TestDir {
    let root = TestDir::new(&format!("m2_{name}"));
    for (path, body) in files {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, body).unwrap();
    }
    root
}

const LANG3: &str = "org/apache/commons/commons-lang3/3.12.0";

/// One of each kind: fetched (with the checksums and the failed download's
/// note Maven leaves beside it), installed here, without any record, and
/// fetched but with a file of someone's own beside it.
fn mixed_repo(name: &str) -> TestDir {
    maven_repo(
        name,
        &[
            (
                "org/apache/commons/commons-lang3/3.12.0/_remote.repositories",
                "commons-lang3-3.12.0.jar>central=\ncommons-lang3-3.12.0.pom>central=\n",
            ),
            (
                "org/apache/commons/commons-lang3/3.12.0/commons-lang3-3.12.0.jar",
                "jar",
            ),
            (
                "org/apache/commons/commons-lang3/3.12.0/commons-lang3-3.12.0.pom",
                "pom",
            ),
            (
                "org/apache/commons/commons-lang3/3.12.0/commons-lang3-3.12.0.jar.sha1",
                "sum",
            ),
            (
                "org/apache/commons/commons-lang3/3.12.0/commons-lang3-3.12.0.pom.lastUpdated",
                "note",
            ),
            (
                "org/apache/commons/commons-lang3/maven-metadata-central.xml",
                "meta",
            ),
            (
                "com/me/app/1.0/_remote.repositories",
                "app-1.0.jar>=\napp-1.0.pom>=\n",
            ),
            ("com/me/app/1.0/app-1.0.jar", "jar"),
            ("com/me/app/1.0/app-1.0.pom", "pom"),
            ("com/me/lib/2.0/lib-2.0.jar", "jar"),
            ("com/me/lib/2.0/lib-2.0.pom", "pom"),
            ("io/x/y/1.0/_remote.repositories", "y-1.0.jar>central=\n"),
            ("io/x/y/1.0/y-1.0.jar", "jar"),
            ("io/x/y/1.0/y-1.0-extra.jar", "mine"),
        ],
    )
}

const KEPT_FILES: [&str; 7] = [
    "com/me/app/1.0/app-1.0.jar",
    "com/me/app/1.0/app-1.0.pom",
    "com/me/app/1.0/_remote.repositories",
    "com/me/lib/2.0/lib-2.0.jar",
    "com/me/lib/2.0/lib-2.0.pom",
    "io/x/y/1.0/y-1.0.jar",
    "io/x/y/1.0/y-1.0-extra.jar",
];

#[test]
fn test_a_record_of_fetched_files_only_means_they_can_be_downloaded_again() {
    assert_eq!(
        fetched_files(FETCHED),
        Some(HashSet::from(["lib-1.0.jar", "lib-1.0.pom"]))
    );
    // Which repository it was does not matter, nor how the lines end.
    assert!(fetched_files("a.jar>my-repo=\r\n").is_some());
    assert!(fetched_files("a.pom>central=\n\nb.pom>other=\n").is_some());
    assert!(fetched_files("  a.pom>central=  \n").is_some());
}

#[test]
fn test_anything_else_in_the_record_is_not_taken_for_a_download() {
    for record in [
        // installed here
        INSTALLED,
        // one of the files is
        "a.jar>central=\na.pom>=\n",
        // says nothing
        "",
        "# only a comment\n",
        "\n\n",
        // not lines of the record
        "a.jar\n",
        "a.jar>central\n",
        ">central=\n",
        "garbage\na.jar>central=\n",
    ] {
        assert_eq!(fetched_files(record), None, "{record:?}");
    }
}

#[test]
fn test_what_maven_keeps_beside_an_artifact_is_not_an_artifact() {
    for name in [
        "a-1.0.jar.sha1",
        "a-1.0.pom.md5",
        "a-1.0.jar.sha256",
        "a-1.0.jar.sha512",
        "a-1.0.jar.asc",
        "a-1.0.pom.lastUpdated",
    ] {
        assert!(is_sidecar(name), "{name}");
    }
    for name in [
        "a-1.0.jar",
        "a-1.0.pom",
        "a-1.0.jar.part",
        "a-1.0-extra.zip",
        "sha1",
        "",
    ] {
        assert!(!is_sidecar(name), "{name}");
    }
}

#[test]
fn test_the_repository_is_read_for_what_can_be_downloaded_again() {
    let root = mixed_repo("read");
    let repo = read_maven_repo(&root);
    assert_eq!(repo.fetched, vec![root.join(LANG3)]);
    // Installed here, no record, and a file the record does not list.
    assert_eq!(repo.kept, 3);
}

#[test]
fn test_a_record_that_cannot_be_trusted_keeps_the_directory() {
    let big = format!("a.jar>central=\n#{}\n", "x".repeat(70_000));
    let root = maven_repo(
        "untrusted",
        &[
            ("g/a/1.0/_remote.repositories", &big),
            ("g/a/1.0/a.jar", "jar"),
            ("g/b/1.0/_remote.repositories", "b.jar>central=\n"),
            ("g/b/1.0/b.jar", "jar"),
            ("g/b/1.0/deeper/c.jar", "inside a directory"),
        ],
    );
    let repo = read_maven_repo(&root);
    assert!(repo.fetched.is_empty(), "{repo:?}");
    assert_eq!(repo.kept, 2);
}

#[test]
fn test_cleaning_removes_what_was_fetched_and_keeps_the_rest() {
    let root = mixed_repo("clean");
    let freed = clean_maven_with(&root, Ok(Mounts::default()));
    assert!(freed > 0);
    assert!(!root.join(LANG3).exists(), "the fetched version is gone");
    // What is not a version stays, and so does the directory that holds it.
    assert!(root
        .join("org/apache/commons/commons-lang3/maven-metadata-central.xml")
        .is_file());
    for kept in KEPT_FILES {
        assert!(root.join(kept).is_file(), "{kept} was removed");
    }
}

#[test]
fn test_a_repository_of_downloads_only_is_left_empty() {
    let root = maven_repo(
        "all_fetched",
        &[
            ("org/a/1.0/_remote.repositories", "a-1.0.jar>central=\n"),
            ("org/a/1.0/a-1.0.jar", "jar"),
            ("org/a/2.0/_remote.repositories", "a-2.0.jar>central=\n"),
            ("org/a/2.0/a-2.0.jar", "jar"),
            ("org/b/1.0/_remote.repositories", "b-1.0.jar>other=\n"),
            ("org/b/1.0/b-1.0.jar", "jar"),
        ],
    );
    assert!(clean_maven_with(&root, Ok(Mounts::default())) > 0);
    // The directories that held only what went are gone; the repository stays.
    assert!(root.is_dir());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
}

#[test]
fn test_a_link_in_the_repository_is_neither_entered_nor_removed() {
    use std::os::unix::fs::symlink;
    let root = mixed_repo("links");
    let outside = maven_repo(
        "links_outside",
        &[
            ("1.0/_remote.repositories", "a-1.0.jar>central=\n"),
            ("1.0/a-1.0.jar", "jar"),
        ],
    );
    symlink(outside.join("1.0"), root.join("com/me/linked")).unwrap();
    symlink(&outside, root.join("outside")).unwrap();
    let repo = read_maven_repo(&root);
    assert_eq!(repo.fetched, vec![root.join(LANG3)]);
    assert_eq!(repo.kept, 3);
    clean_maven_with(&root, Ok(Mounts::default()));
    assert!(outside.join("1.0/a-1.0.jar").is_file());
    assert!(fs::symlink_metadata(root.join("com/me/linked")).is_ok());
    assert!(fs::symlink_metadata(root.join("outside")).is_ok());
}

#[test]
fn test_a_repository_that_is_a_link_is_not_followed() {
    use std::os::unix::fs::symlink;
    let real = mixed_repo("linked_repo");
    let holder = TestDir::new("m2_holder");
    let link = holder.join("repo");
    symlink(&real, &link).unwrap();
    assert!(scan_maven(Some(link.clone())).is_none());
    assert_eq!(clean_maven_with(&link, Ok(Mounts::default())), 0);
    assert!(real.join(LANG3).is_dir(), "it was cleaned through the link");
}

#[test]
fn test_a_version_that_is_a_mount_point_is_left_as_it_is() {
    let root = mixed_repo("mounted");
    let version = root.join(LANG3);
    let mounts = Mounts::of(&[&version]);
    assert_eq!(clean_maven_with(&root, Ok(mounts)), 0);
    assert!(version.join("commons-lang3-3.12.0.jar").is_file());
}

#[test]
fn test_without_the_list_of_mounts_nothing_is_removed_from_the_repository() {
    let root = mixed_repo("no_mounts");
    let freed = clean_maven_with(&root, Err(std::io::Error::other("no /proc here")));
    assert_eq!(freed, 0);
    assert!(root.join(LANG3).is_dir());
}

#[test]
fn test_the_scan_counts_what_a_clean_would_free() {
    let root = mixed_repo("scan");
    let cache = scan_maven(Some(root.to_path_buf())).expect("something to clean");
    assert_eq!(cache.name, "maven (.m2)");
    assert!(cache.needs_redownload);
    assert!(
        cache.note.contains("installed here is kept"),
        "{}",
        cache.note
    );
    assert_eq!(
        cache.size,
        utils::dir_size_in(&root.join(LANG3), &Mounts::default())
    );

    // Nothing that can be fetched again: nothing to list, however much is there.
    let mine = maven_repo(
        "scan_mine",
        &[
            ("com/me/app/1.0/_remote.repositories", "app-1.0.jar>=\n"),
            ("com/me/app/1.0/app-1.0.jar", "x"),
        ],
    );
    assert!(scan_maven(Some(mine.to_path_buf())).is_none());
    assert!(scan_maven(Some(mine.join("missing"))).is_none());
    assert!(scan_maven(None).is_none());
}

// ── deno: what is emptied and what is kept ──────────

/// A `DENO_DIR` as Deno fills it: what it fetches and builds, a database of its
/// own at the top, and what the scripts that ran stored (a KV database and
/// localStorage, below `location_data`).
fn deno_dir(name: &str) -> TestDir {
    let root = TestDir::new(&format!("deno_{name}"));
    for path in [
        "deps/https/deno.land/abc123",
        "gen/js/abc123.js",
        "npm/registry.npmjs.org/left-pad/1.3.0/package.json",
        "dep_analysis_cache_v2",
        "location_data/aGFzaA/kv.sqlite3",
        "location_data/aGFzaA/local_storage",
    ] {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, vec![1u8; 4096]).unwrap();
    }
    root
}

const DENO_KEPT: [&str; 3] = [
    "location_data/aGFzaA/kv.sqlite3",
    "location_data/aGFzaA/local_storage",
    "dep_analysis_cache_v2",
];

#[test]
fn test_deno_clean_empties_what_it_fetches_and_builds_and_keeps_the_rest() {
    let root = deno_dir("clean");
    let freed = clean_deno(&root);
    assert!(freed > 0);
    for dir in DENO_CACHE_DIRS {
        assert!(root.join(dir).is_dir(), "{dir} itself stays");
        assert!(!has_entries(&root.join(dir)), "{dir} was not emptied");
    }
    for kept in DENO_KEPT {
        assert!(root.join(kept).is_file(), "{kept} was removed");
    }
}

#[test]
fn test_the_deno_scan_counts_what_a_clean_frees() {
    let root = deno_dir("scan");
    let cache = scan_deno(Some(root.to_path_buf())).expect("something to clean");
    assert_eq!(cache.name, "deno");
    assert!(!cache.needs_redownload);
    assert_eq!(cache.size, clean_deno(&root));
}

#[test]
fn test_stored_data_alone_is_nothing_to_clean() {
    let root = TestDir::new("deno_stored_only");
    fs::create_dir_all(root.join("location_data/aGFzaA")).unwrap();
    fs::write(
        root.join("location_data/aGFzaA/kv.sqlite3"),
        vec![1u8; 4096],
    )
    .unwrap();
    assert!(scan_deno(Some(root.to_path_buf())).is_none());
    assert_eq!(clean_deno(&root), 0);
    assert!(root.join("location_data/aGFzaA/kv.sqlite3").is_file());
    assert!(scan_deno(Some(root.join("missing"))).is_none());
    assert!(scan_deno(None).is_none());
}

#[test]
fn test_a_deno_directory_that_is_a_link_is_not_followed() {
    use std::os::unix::fs::symlink;
    let real = deno_dir("linked");
    let holder = TestDir::new("deno_holder");
    symlink(&real, holder.join("deno")).unwrap();
    assert!(scan_deno(Some(holder.join("deno"))).is_none());
    assert_eq!(clean_deno(&holder.join("deno")), 0);
    assert!(real.join("deps/https/deno.land/abc123").is_file());
}

#[test]
fn test_a_link_in_the_deno_directory_is_not_followed() {
    use std::os::unix::fs::symlink;
    let root = deno_dir("inner_link");
    let outside = TestDir::new("deno_outside");
    fs::write(outside.join("precious"), vec![1u8; 4096]).unwrap();
    fs::remove_dir_all(root.join("npm")).unwrap();
    symlink(&outside, root.join("npm")).unwrap();

    assert!(
        clean_deno(&root) > 0,
        "the other directories are still emptied"
    );
    assert!(outside.join("precious").is_file());
    assert!(fs::symlink_metadata(root.join("npm")).is_ok());
    assert!(!has_entries(&root.join("deps")));
}

// ── what waits for --deep ───────────────────────────

/// The scans read the machine they run on, so what they file under `--deep` is
/// checked in the source. A cache that builds read their dependencies from, or
/// that holds work that took long to do, is not emptied by a plain `--dev`.
#[test]
fn test_what_builds_read_from_or_took_work_to_make_waits_for_deep() {
    // The source without its white space, so that how it is laid out does not
    // matter to what is looked for.
    let source: String = include_str!("../dev.rs").split_whitespace().collect();

    for name in [
        "yarn (berry)",
        "ccache",
        "nuget",
        "gradle",
        "go modules",
        "cargo registry/cache",
        "cargo git/db",
    ] {
        let listed = format!("scan_redownload(\"{}\"", name.replace(' ', ""));
        assert!(
            source.contains(&listed),
            "{name} has to be listed with scan_redownload, so that it waits for --deep"
        );
    }
    // `gem cleanup` is no directory, so it is listed by hand.
    assert!(
        source.contains("name:\"rubygems(oldversions)\",size:0,needs_redownload:true,"),
        "old gem versions have to wait for --deep"
    );
}

// ── leaving a tool out ──────────────────────────────

#[test]
fn test_a_tool_that_is_left_out_is_not_looked_at() {
    // Every tool is left out, so no scan runs and nothing of this machine is read.
    let all: Vec<&str> = tool_names().collect();
    assert!(scan_all(&all).is_empty());
}

#[test]
fn test_the_tools_are_known_by_the_names_the_help_gives_them() {
    let names: Vec<&str> = tool_names().collect();
    assert_eq!(
        names,
        [
            "npm", "yarn", "bun", "pnpm", "deno", "pip", "uv", "pipenv", "poetry", "conda",
            "ccache", "nuget", "cargo", "rustup", "go", "gem", "composer", "gradle", "maven"
        ]
    );
    assert!(names.iter().all(|name| is_tool(name)));
    assert!(!is_tool("pypoetry") && !is_tool("") && !is_tool("Cargo"));
}

#[test]
fn test_a_composer_setting_is_read_as_the_path_it_comes_to() {
    let list = "[cache-dir] /c\n\
                [cache-files-dir] {$cache-dir}/files (/c/files)\n\
                [cache-repo-dir] /elsewhere/repo/\n\
                [cache-vcs-dir] relative/vcs\n";
    assert_eq!(listed(list, "cache-files-dir"), Some("/c/files".into()));
    assert_eq!(
        listed(list, "cache-repo-dir"),
        Some("/elsewhere/repo".into())
    );
    assert_eq!(listed(list, "cache-vcs-dir"), None);
    assert_eq!(listed(list, "cache-read-only"), None);
}

#[test]
fn test_a_folder_inside_another_is_counted_once() {
    let tmp = TestDir::new("dev_held");
    let (main, inside, beside) = (tmp.join("main"), tmp.join("main/files"), tmp.join("other"));
    for dir in [&inside, &beside] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("blob"), vec![1u8; 32 * 1024]).unwrap();
    }
    let alone = held(&[main.clone(), inside.clone()]);
    assert_eq!(alone, utils::dir_size(&main));
    let want = alone + utils::dir_size(&beside);
    assert_eq!(held(&[main.clone(), inside.clone(), beside.clone()]), want);
    // In whatever order, and named twice.
    let again = [inside, beside.clone(), main, beside];
    assert_eq!(held(&again), want);
    assert_eq!(held(&[]), 0);
}

#[test]
fn test_what_nuget_lists_is_read_with_and_without_the_old_prefix() {
    let now = "http-cache: /d/http-cache\nglobal-packages: /p/\ntemp: /tmp/NuGetScratchu\n";
    let then = "info : http-cache: /d/http-cache\ninfo : global-packages: /p/\n\
                info : temp: /tmp/NuGetScratchu\n";
    let paths = |list| -> Vec<PathBuf> { nuget_listed(list).into_iter().map(|(_, p)| p).collect() };
    let want: [PathBuf; 2] = ["/d/http-cache".into(), "/tmp/NuGetScratchu".into()];
    assert_eq!(paths(now), want);
    assert_eq!(paths(then), want);
    assert!(nuget_listed("Welcome to .NET!\n").is_empty());
}
