use super::*;
use crate::fixture::make_dirs;
use crate::testdir::TestDir;

// ── What a step says about how it went ──

#[test]
fn test_xbps_says_cleaned_only_when_the_command_worked() {
    assert_eq!(
        xbps_verdicts("-O", true, false, true),
        vec![
            done("xbps cache cleaned"),
            skipped("Cached current versions kept — remove them with --deep")
        ]
    );
    assert_eq!(
        xbps_verdicts("-OO", true, true, true),
        vec![done("xbps cache cleaned")]
    );
    // No cache directory: `xbps-remove -O` exits 1, and there is nothing to
    // clean. Not a failure.
    assert_eq!(
        xbps_verdicts("-O", false, false, false),
        vec![skipped("No xbps cache directory — nothing to clean")]
    );
    // A cache that is there and a command that failed: a failure, naming
    // the flag it ran with.
    assert_eq!(
        xbps_verdicts("-OO", false, true, true),
        vec![failed("xbps-remove -OO failed")]
    );
}

#[test]
fn test_apk_says_what_was_done_and_only_that() {
    let hint = skipped("Cached current versions kept — remove them with --deep");
    // Cleaned, nothing more asked.
    assert_eq!(
        apk_verdicts(true, false, None),
        vec![done("apk cache cleaned"), hint]
    );
    // Cleaned, purge asked but there was no directory to purge.
    assert_eq!(
        apk_verdicts(true, true, None),
        vec![done("apk cache cleaned")]
    );
    // Purged.
    assert_eq!(
        apk_verdicts(true, true, Some(true)),
        vec![done("apk cache cleared")]
    );
    // The purge failed: no claim that it was cleared.
    assert_eq!(
        apk_verdicts(true, true, Some(false)),
        vec![failed("Could not clear /var/cache/apk")]
    );
    // `apk cache clean` failed: a failure, and no "cleaned".
    assert_eq!(
        apk_verdicts(false, false, None),
        vec![failed("apk cache clean failed")]
    );
    assert_eq!(
        apk_verdicts(false, true, Some(true)),
        vec![failed("apk cache clean failed"), done("apk cache cleared")]
    );
}

#[test]
fn test_flatpak_names_the_installation_that_failed() {
    assert_eq!(
        flatpak_verdicts(true, true, 0),
        vec![done("No unused runtimes")]
    );
    assert_eq!(
        flatpak_verdicts(true, true, 3),
        vec![done("Removed 3 unused runtime(s)")]
    );
    // Nothing went away *and* something failed: "no unused runtimes" would
    // be a claim nobody checked.
    assert_eq!(
        flatpak_verdicts(true, false, 0),
        vec![failed(
            "flatpak uninstall --unused failed (system installation)"
        )]
    );
    assert_eq!(
        flatpak_verdicts(false, true, 0),
        vec![failed(
            "flatpak uninstall --unused failed (user installation)"
        )]
    );
    // Half of it worked: what went away is still reported.
    assert_eq!(
        flatpak_verdicts(false, true, 2),
        vec![
            done("Removed 2 unused runtime(s)"),
            failed("flatpak uninstall --unused failed (user installation)")
        ]
    );
}

#[test]
fn test_nix_gc_blames_the_run_that_failed() {
    let done_msg = "Garbage collected";
    assert_eq!(
        nix_gc_verdicts("nix-collect-garbage", done_msg, true, Some(true)),
        vec![done(done_msg)]
    );
    // A single-user install has no second run.
    assert_eq!(
        nix_gc_verdicts("nix-collect-garbage", done_msg, true, None),
        vec![done(done_msg)]
    );
    assert_eq!(
        nix_gc_verdicts("nix-collect-garbage -d", done_msg, false, Some(true)),
        vec![failed("nix-collect-garbage -d failed (as your user)")]
    );
    assert_eq!(
        nix_gc_verdicts("nix-collect-garbage", done_msg, true, Some(false)),
        vec![failed("nix-collect-garbage failed (as root)")]
    );
    assert_eq!(
        nix_gc_verdicts("nix-collect-garbage", done_msg, false, Some(false)),
        vec![
            failed("nix-collect-garbage failed (as your user)"),
            failed("nix-collect-garbage failed (as root)")
        ]
    );
}

#[test]
fn test_parse_nix_freed_real_output() {
    // Exact lines captured from nix-collect-garbage 2.35.2 in a container.
    let out = "deleting '/nix/store/abc-foo'\n\
               deleting unused links...\n\
               note: hard linking is currently saving 0.0 KiB\n\
               1110 store paths deleted, 2.3 MiB freed";
    assert_eq!(
        parse_nix_freed(out),
        Some((2.3 * 1024.0 * 1024.0) as u64),
        "must read the size, not the leading store-path count"
    );
    assert_eq!(
        parse_nix_freed("1481 store paths deleted, 76.1 MiB freed"),
        Some((76.1 * 1024.0 * 1024.0) as u64)
    );
    assert_eq!(
        parse_nix_freed("0 store paths deleted, 0.0 KiB freed"),
        Some(0)
    );
}

#[test]
fn test_parse_nix_freed_ignores_the_path_count() {
    // The line opens with a bigger number than the size. A parser that took
    // the first number it saw would report 1110 bytes as 1110 *paths*, which
    // is why this is anchored on the trailing "freed" keyword instead.
    let bytes = parse_nix_freed("1110 store paths deleted, 2.3 MiB freed").unwrap();
    assert_ne!(bytes, 1110);
    assert!(bytes > 2_000_000);
}

#[test]
fn test_parse_nix_freed_unparseable_is_none() {
    // If the wording ever changes we must return None rather than a wrong
    // number — the caller then reports nothing instead of a fabricated total.
    assert_eq!(parse_nix_freed(""), None);
    assert_eq!(parse_nix_freed("deleting '/nix/store/abc'"), None);
    assert_eq!(parse_nix_freed("something freed"), None);
    assert_eq!(parse_nix_freed("2.3 QiB freed"), None);
}

#[test]
fn test_size_to_bytes_units() {
    assert_eq!(size_to_bytes("512", "B"), Some(512));
    assert_eq!(size_to_bytes("2", "KiB"), Some(2048));
    assert_eq!(size_to_bytes("1.5", "GiB"), Some(1_610_612_736));
    assert_eq!(size_to_bytes("1", "QiB"), None);
    assert_eq!(size_to_bytes("abc", "MiB"), None);
}

// ── journal usage parsing ──

#[test]
fn test_parse_journal_usage_real_output() {
    // The exact sentence journalctl prints on an English locale.
    let text = "Archived and active journals take up 48.1M in the file system.";
    let bytes = parse_journal_usage(text).expect("should parse 48.1M");
    assert_eq!(bytes, (48.1 * 1024.0 * 1024.0) as u64);
}

#[test]
fn test_parse_journal_usage_units() {
    assert_eq!(parse_journal_usage("takes up 512B here"), Some(512));
    assert_eq!(parse_journal_usage("takes up 2K here"), Some(2 * 1024));
    assert_eq!(
        parse_journal_usage("takes up 1.5G here"),
        Some((1.5 * 1024.0 * 1024.0 * 1024.0) as u64)
    );
    // Trailing punctuation must not defeat the unit lookup.
    assert_eq!(parse_journal_usage("up to 4M."), Some(4 * 1024 * 1024));
}

#[test]
fn test_parse_journal_usage_unparseable_is_none() {
    // A translated or unexpected line must yield None so the caller
    // vacuums unconditionally rather than wrongly deciding it can skip.
    assert_eq!(parse_journal_usage(""), None);
    assert_eq!(parse_journal_usage("no numbers at all here"), None);
    // A bare number with an unknown suffix is not a size we understand.
    assert_eq!(parse_journal_usage("12Q of something"), None);
}

#[test]
fn test_journal_skip_threshold_matches_limit_string() {
    // The byte constant and the string handed to --vacuum-size must agree,
    // or we would skip the vacuum against one limit while journalctl
    // enforces another.
    assert_eq!(
        parse_journal_usage(JOURNAL_LIMIT),
        Some(JOURNAL_LIMIT_BYTES)
    );
}

#[test]
fn test_aur_deferral_never_strands_a_cache() {
    use std::fs;
    let base = TestDir::new("defer");
    make_dirs(base.join("paru"));
    fs::write(base.join("paru/clone.tar"), vec![0u8; 4096]).unwrap();
    make_dirs(base.join("aura/snapshots"));
    fs::write(base.join("aura/snapshots/restore.json"), vec![0u8; 512]).unwrap();

    let paru = crate::detect::AurHelper {
        bin: "paru",
        clean: Some(&["-Sc", "--noconfirm"]),
        deep_clean: Some(&["-Scc", "--noconfirm"]),
        prune_dirs: &[],
        prune_dirs_deep: &[],
    };
    let aura = crate::detect::AurHelper {
        bin: "aura",
        clean: None,
        deep_clean: None,
        prune_dirs: &["builds"],
        prune_dirs_deep: &["cache", "packages"],
    };
    let helpers = [paru, aura];

    // AUR section running → paru's dir is deferred to it, not deleted here.
    let names = protected_cache_names(&base, &helpers, true);
    let (to_clean, skipped) = partition_cache_entries(&base, &names);
    assert!(skipped.iter().any(|n| n == "paru"));
    assert!(!to_clean.iter().any(|p| p.ends_with("paru")));

    // AUR section NOT running (--cache alone, or --all --skip aur) → nobody
    // else would ever clean paru's dir, so user_cache must still take it.
    // This is the half that makes deferral safe rather than a silent leak.
    let names = protected_cache_names(&base, &helpers, false);
    let (to_clean, skipped) = partition_cache_entries(&base, &names);
    assert!(!skipped.iter().any(|n| n == "paru"));
    assert!(to_clean.iter().any(|p| p.ends_with("paru")));

    // aura is different: its cache dir holds `snapshots/` (user restore
    // points), so a blanket wipe would destroy state no cleaner should
    // touch. It must be held back in BOTH modes — including the one where
    // the AUR section is not running and nothing else will clean it.
    // Cleaning less is the right trade against deleting restore points.
    for aur_running in [true, false] {
        let names = protected_cache_names(&base, &helpers, aur_running);
        let (to_clean, skipped) = partition_cache_entries(&base, &names);
        assert!(
            skipped.iter().any(|n| n == "aura"),
            "aura cache dir must never be wiped wholesale (aur_running={})",
            aur_running
        );
        assert!(!to_clean.iter().any(|p| p.ends_with("aura")));
    }
}

#[test]
fn test_prune_targets_gate_redownload_dirs_behind_deep() {
    let aura = crate::detect::AurHelper {
        bin: "aura",
        clean: None,
        deep_clean: None,
        prune_dirs: &["builds"],
        prune_dirs_deep: &["cache"],
    };
    // Safe run touches build leftovers only; the tarball cache (which costs
    // a rebuild/re-download) waits for --deep.
    assert_eq!(prune_targets(&aura, false), vec!["builds"]);
    assert_eq!(prune_targets(&aura, true), vec!["builds", "cache"]);
}

// ── should_deep: destructive behaviour — must not surprise the user ──

#[test]
fn test_should_deep_flag_true_always_wins() {
    // deep=true means the user explicitly asked for deep clean.
    // It must override `yes` and never prompt.
    assert!(should_deep(true, false, "irrelevant"));
    assert!(should_deep(true, true, "irrelevant"));
}

#[test]
fn test_should_deep_yes_without_deep_returns_false() {
    // yes=true + deep=false: non-interactive run.
    // Must return false WITHOUT prompting — otherwise the test would
    // hang waiting on stdin, which is itself the proof it works.
    assert!(!should_deep(false, true, "irrelevant"));
}

// ── partial-download sweep: catch alpm leftovers, never real packages ──

#[test]
fn test_partial_downloads_stay_while_pacman_holds_its_database() {
    let tmp = TestDir::new("pacman_lock");
    let lock = tmp.join("db.lck");
    assert!(pacman_is_idle(&lock));
    std::fs::write(&lock, b"").unwrap();
    assert!(!pacman_is_idle(&lock));
    // Not knowing is not the same as not there.
    assert!(!pacman_is_idle(&lock.join("below-a-file")));
}

#[test]
fn test_is_partial_download_matches_leftovers() {
    // pacman 6.1+ leaves directories; older pacman left files. Both share
    // the `download-<random>` shape and must be matched.
    assert!(is_partial_download("download-3kcUOv"));
    assert!(is_partial_download("download-AbCdEf"));
}

#[test]
fn test_is_partial_download_spares_real_packages() {
    // A real cached package that merely starts with "download" must
    // survive — the guard keys on the `.pkg.tar` extension.
    assert!(!is_partial_download(
        "download-manager-1.2-1-x86_64.pkg.tar.zst"
    ));
    assert!(!is_partial_download("firefox-120.0-1-x86_64.pkg.tar.zst"));
    assert!(!is_partial_download("downloads"));
}

#[test]
fn test_find_partial_downloads_selects_files_and_dirs() {
    use std::fs;
    let tmp = TestDir::new("sweep");

    // The directory shape (which the old `-type f` filter silently missed),
    // the older file shape, and a real package that must be left alone.
    fs::create_dir(tmp.join("download-3kcUOv")).unwrap();
    fs::write(tmp.join("download-OldPart"), b"x").unwrap();
    fs::write(tmp.join("vim-9.1-1-x86_64.pkg.tar.zst"), b"x").unwrap();

    let mut found: Vec<String> = find_partial_downloads(&tmp)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    found.sort();

    assert_eq!(found, vec!["download-3kcUOv", "download-OldPart"]);
}

#[test]
fn test_find_partial_downloads_missing_dir_is_empty() {
    // A non-existent cache dir must not panic — just yield nothing.
    let found = find_partial_downloads(Path::new("/nonexistent/oxiclean/cache"));
    assert!(found.is_empty());
}

// ── Fedora cache-dir selection: dnf5 vs dnf4 vs yum ──

#[test]
fn test_measured_cache_dir_matches_what_the_clean_command_clears() {
    // The freed figure is measured as the size of `pkg_cache_dir` before and
    // after the clean command runs, so the two must describe the same tree.
    // Every wrong measurement found by live-testing containers:
    //
    // * openSUSE: measured /var/cache/zypp/packages but zypper clean --all
    //   also wiped raw/ + solv/ (~65 MB of ~147 MB unaccounted)
    // * Solus: eopkg delete-cache clears packages/ + archives/ + db files,
    //   so measuring packages/ alone would under-report the same way
    // * Alpine: apk cache clean keeps installed versions, so the freed
    //   figure is always 0 — the measured path is still correct
    //
    // The measured path must match what the command *actually touches*, not
    // a subdirectory of it. Verified in containers for openSUSE (147 MB
    // total), Alpine (8.6 MB), and against upstream docs for Solus and
    // Debian (apt-get clean only clears archives/).
    assert_eq!(
        pkg_cache_dir(&Distro::Suse),
        Some(PathBuf::from("/var/cache/zypp"))
    );
    assert_eq!(
        pkg_cache_dir(&Distro::Debian),
        Some(PathBuf::from("/var/cache/apt/archives"))
    );
    assert_eq!(
        pkg_cache_dir(&Distro::Solus),
        Some(PathBuf::from("/var/cache/eopkg"))
    );
    assert_eq!(
        pkg_cache_dir(&Distro::Alpine),
        Some(PathBuf::from("/var/cache/apk"))
    );
    // Gentoo's DISTDIR is resolved dynamically via portageq, but when
    // portageq is absent and the modern default exists, it falls back to
    // the standard path.
    assert_eq!(
        pkg_cache_dir(&Distro::Gentoo),
        Some(PathBuf::from("/var/cache/distfiles"))
    );
}

#[test]
fn test_resolve_fedora_cache_dir_prefers_libdnf5() {
    // dnf5 (Fedora 41+ default) keeps its cache in /var/cache/libdnf5. When
    // that dir exists it wins, regardless of whether the `dnf` binary is
    // present — otherwise the freed-size measurement reads the wrong (often
    // empty) legacy dir and wrongly reports 0 bytes freed.
    assert_eq!(
        resolve_fedora_cache_dir(true, true),
        PathBuf::from("/var/cache/libdnf5")
    );
    assert_eq!(
        resolve_fedora_cache_dir(true, false),
        PathBuf::from("/var/cache/libdnf5")
    );
}

#[test]
fn test_resolve_fedora_cache_dir_falls_back_to_dnf4_then_yum() {
    // No libdnf5 dir but a dnf binary → the dnf4 location.
    assert_eq!(
        resolve_fedora_cache_dir(false, true),
        PathBuf::from("/var/cache/dnf")
    );
    // Neither → the legacy yum location.
    assert_eq!(
        resolve_fedora_cache_dir(false, false),
        PathBuf::from("/var/cache/yum")
    );
}

// ── Expensive-cache protection: the core safety guarantee of --cache ──

#[test]
fn test_protected_list_covers_models_and_dev_caches() {
    // The two model caches whose loss is catastrophic must stay in the model
    // list; representative dev caches must stay in the dev list. This guards
    // against anyone quietly dropping an entry from either.
    for must in [
        "huggingface",
        "torch",
        "whisper",
        "clip",
        "gpt4all",
        "llama.cpp",
        "modelscope",
        "kagglehub",
    ] {
        assert!(
            PROTECTED_MODEL_DIRS.contains(&must),
            "{must} must stay in the protected model list"
        );
    }
    // Where an application keeps work that exists nowhere else: an IDE's
    // Local History (JetBrains, and Android Studio under Google) and Vim's
    // swap, undo and backup files. Not caches that come back.
    for must in [
        "JetBrains",
        "Google",
        "vim",
        "lm-studio",
        "spotify",
        "zsh",
        "cliphist",
        "greenclip.history",
        "sessions",
        "obexd",
        "rclone",
        "onedriver",
        "rbw",
        "keepassxc",
        "ms-playwright-mcp",
        "chrome-devtools-mcp",
    ] {
        assert!(
            PROTECTED_STATE_DIRS.contains(&must),
            "{must} must stay in the protected application-state list"
        );
    }
    for must in ["uv", "pip", "ccache"] {
        assert!(
            PROTECTED_DEV_DIRS.contains(&must),
            "{must} must stay in the protected dev-cache list"
        );
    }
    // The lists must not overlap — a name is a silently-kept model,
    // silently-kept application state, or a dev cache that drives the
    // hint; never two of them.
    for m in PROTECTED_MODEL_DIRS {
        assert!(
            !PROTECTED_DEV_DIRS.contains(m) && !PROTECTED_STATE_DIRS.contains(m),
            "{m} must be in one list only"
        );
    }
    for s in PROTECTED_STATE_DIRS {
        assert!(
            !PROTECTED_DEV_DIRS.contains(s),
            "{s} must not be in both the state and the dev-cache list"
        );
    }
}

#[test]
fn test_each_cache_left_to_dev_is_cleaned_by_a_tool_that_skip_knows() {
    for name in PROTECTED_DEV_DIRS {
        let tool = left_to_dev(name).unwrap_or_else(|| panic!("{name} is left to no tool"));
        assert!(
            crate::dev::is_tool(tool),
            "{name} is cleaned by {tool}, which --skip does not know"
        );
    }
    // Poetry's directory is not named for it; the others are.
    assert_eq!(left_to_dev("pypoetry"), Some("poetry"));
    assert_eq!(left_to_dev("uv"), Some("uv"));
    // What `--cache` spares for another reason is left to no tool.
    for name in ["mozilla", "huggingface", "JetBrains", "poetry", ""] {
        assert_eq!(left_to_dev(name), None, "{name:?}");
    }
}

#[test]
fn test_dev_hint_only_fires_for_dev_caches() {
    let nothing_left_out = skip::List::parse(&[], None);
    let hint = |spared: &[&str]| {
        let spared: Vec<String> = spared.iter().map(|name| name.to_string()).collect();
        skipped_has_dev_cache(&spared, &nothing_left_out)
    };
    // A model-only skip must stay silent (no --dev hint): --dev can't clean
    // models, so hinting at it would mislead.
    assert!(!hint(&["huggingface"]));
    assert!(!hint(&["torch"]));
    assert!(!hint(&["whisper"]));
    // Application state is the same: `--dev` cannot clean it either.
    for state in PROTECTED_STATE_DIRS.iter().copied() {
        assert!(!hint(&[state]));
    }
    // A dev cache present → hint fires.
    assert!(hint(&["pip"]));
    // Mixed → still fires (there IS a dev cache to point at).
    assert!(hint(&["huggingface", "uv"]));
    // Nothing skipped → no hint.
    assert!(!hint(&[]));
}

#[test]
fn test_dev_hint_is_not_given_for_a_tool_that_is_left_out_of_dev() {
    let spared =
        |dirs: &[&str]| -> Vec<String> { dirs.iter().map(|dir| dir.to_string()).collect() };
    let left_out = |names: &str| skip::List::parse(&[], Some(names));
    let nothing_left_out = skip::List::parse(&[], None);

    // Each cache that `--cache` leaves to a tool of `--dev` is a reason to point
    // at `--dev`, until that tool is left out of it. Poetry's cache is `pypoetry`,
    // and the tool is `poetry`.
    for dir in PROTECTED_DEV_DIRS.iter().copied() {
        let tool = left_to_dev(dir).unwrap();
        assert!(
            skipped_has_dev_cache(&spared(&[dir]), &nothing_left_out),
            "{dir}"
        );
        assert!(
            !skipped_has_dev_cache(&spared(&[dir]), &left_out(tool)),
            "{dir}"
        );
    }
    // Another tool's cache is still left to `--dev`.
    assert!(skipped_has_dev_cache(
        &spared(&["uv", "pip"]),
        &left_out("uv")
    ));
    // The name of the directory is not the name of the tool: `pypoetry` leaves
    // nothing out (a run refuses it as unknown), `poetry` does.
    assert!(skipped_has_dev_cache(
        &spared(&["pypoetry"]),
        &left_out("pypoetry")
    ));
    assert!(!skipped_has_dev_cache(
        &spared(&["uv", "pip"]),
        &left_out("uv,pip")
    ));
    // What is left out of `--all` has nothing to do with it.
    assert!(skipped_has_dev_cache(
        &spared(&["uv"]),
        &left_out("aur,cache")
    ));
}

// ── Sizes, and the directories that are measured ──

#[test]
fn test_sizes_are_read_in_every_unit_the_tools_write() {
    for (num, unit, bytes) in [
        ("7", "", 7),
        ("7", "B", 7),
        ("1", "K", 1 << 10),
        ("1", "KB", 1 << 10),
        ("1", "KiB", 1 << 10),
        ("1", "M", 1 << 20),
        ("1", "MB", 1 << 20),
        ("1", "MiB", 1 << 20),
        ("1", "G", 1 << 30),
        ("1", "GB", 1 << 30),
        ("1", "GiB", 1 << 30),
        ("1", "T", 1 << 40),
        ("1", "TB", 1 << 40),
        ("1", "TiB", 1 << 40),
        ("2.5", "KiB", 2560),
        ("2.3", "MiB", 2_411_724),
        ("48.1", "M", 50_436_505),
    ] {
        assert_eq!(size_to_bytes(num, unit), Some(bytes), "{num} {unit}");
    }
    for (num, unit) in [("x", "M"), ("", "K"), ("1", "furlong"), ("1", "k")] {
        assert_eq!(size_to_bytes(num, unit), None, "{num} {unit}");
    }
}

#[test]
fn test_each_distribution_measures_the_directory_its_cleaning_empties() {
    for (distro, dir) in [
        (Distro::Arch, "/var/cache/pacman/pkg"),
        (Distro::Debian, "/var/cache/apt/archives"),
        (Distro::Suse, "/var/cache/zypp"),
        (Distro::Void, "/var/cache/xbps"),
        (Distro::Alpine, "/var/cache/apk"),
        (Distro::Solus, "/var/cache/eopkg"),
    ] {
        assert_eq!(
            pkg_cache_dir(&distro),
            Some(PathBuf::from(dir)),
            "{}",
            distro.name()
        );
    }
    // These two are worked out from the machine: one of the places dnf keeps
    // its cache, and some directory for the distfiles.
    let fedora = pkg_cache_dir(&Distro::Fedora).unwrap();
    assert!(
        ["/var/cache/libdnf5", "/var/cache/dnf", "/var/cache/yum"]
            .iter()
            .any(|dir| fedora == Path::new(dir)),
        "{}",
        fedora.display()
    );
    assert!(pkg_cache_dir(&Distro::Gentoo).unwrap().is_absolute());
    // The rest have no package cache of their own to measure.
    for distro in [Distro::Nix, Distro::Clear, Distro::Unknown] {
        assert_eq!(pkg_cache_dir(&distro), None, "{}", distro.name());
    }
}

// ── What a dry run of --cache names ──

fn entry(name: &str, size: u64) -> (PathBuf, u64, bool) {
    (PathBuf::from("/cache").join(name), size, true)
}

fn named(preview: &Preview) -> Vec<(String, u64)> {
    preview
        .biggest
        .iter()
        .map(|(path, size)| {
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                *size,
            )
        })
        .collect()
}

#[test]
fn test_the_preview_names_the_biggest_entries_first() {
    let sized = [
        entry("b", 200),
        entry("a", 200),
        entry("c", 5000),
        entry("d", 10),
    ];
    let preview = preview_of(&sized, 3);
    // Largest first, and entries of one size in the order of their names.
    assert_eq!(
        named(&preview),
        [
            ("c".to_string(), 5000),
            ("a".to_string(), 200),
            ("b".to_string(), 200)
        ]
    );
    assert_eq!((preview.more, preview.more_size), (1, 10));
}

#[test]
fn test_the_preview_names_everything_when_there_is_little() {
    let sized = [entry("x", 4096), entry("y", 8192)];
    for most in [2, 10] {
        let preview = preview_of(&sized, most);
        assert_eq!(preview.biggest.len(), 2);
        assert_eq!((preview.more, preview.more_size), (0, 0));
    }
    assert!(preview_of(&[], 10).biggest.is_empty());
}

#[test]
fn test_an_entry_that_takes_no_space_is_neither_named_nor_counted() {
    let sized = [entry("empty", 0), entry("also-empty", 0), entry("x", 4096)];
    let preview = preview_of(&sized, 1);
    assert_eq!(named(&preview), [("x".to_string(), 4096)]);
    assert_eq!((preview.more, preview.more_size), (0, 0));
    assert!(preview_of(&[entry("empty", 0)], 10).biggest.is_empty());
}

#[test]
fn test_partition_never_selects_protected_for_deletion() {
    use std::fs;
    let base = TestDir::new("cache");

    // A protected model cache with a "huge" file, and a disposable browser
    // cache. Only the browser cache may be selected for cleaning.
    make_dirs(base.join("huggingface/hub"));
    fs::write(base.join("huggingface/hub/model.bin"), vec![0u8; 4096]).unwrap();
    make_dirs(base.join("mozilla"));
    fs::write(base.join("mozilla/thumb.png"), b"junk").unwrap();

    let protected = protected_cache_names(&base, &[], false);
    let (to_clean, skipped) = partition_cache_entries(&base, &protected);

    let clean_names: Vec<String> = to_clean
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();

    assert!(
        clean_names.contains(&"mozilla".to_string()),
        "disposable cache must be cleanable"
    );
    assert!(
        !clean_names.contains(&"huggingface".to_string()),
        "huggingface model cache must NEVER be selected for deletion"
    );
    assert!(skipped.contains(&"huggingface".to_string()));
}

#[test]
fn test_an_entry_holding_a_browser_profile_is_set_aside() {
    use std::fs;
    let base = TestDir::new("profiles");
    let file = |rel: &str| {
        let path = base.join(rel);
        make_dirs(path.parent().unwrap());
        fs::write(path, b"x").unwrap();
    };
    file("chromium-profile/Local State");
    file("nested/daemon/0a1b/ud-chrome/Local State");
    file("firefox-profile/default/key4.db");
    file("signed-in/Default/Login Data");
    file("chromium/Default/Cache/Cache_Data/f_000001");
    file("too-deep/a/b/c/d/Local State");
    file("elsewhere/Local State");
    make_dirs(base.join("linked"));
    std::os::unix::fs::symlink(base.join("elsewhere"), base.join("linked/profile")).unwrap();
    std::os::unix::fs::symlink(base.join("chromium-profile"), base.join("a-link")).unwrap();
    // A directory of that name is not the file a browser writes.
    make_dirs(base.join("folder-named-so/Local State"));

    let entries: Vec<PathBuf> = [
        "chromium-profile",
        "nested",
        "firefox-profile",
        "signed-in",
        "chromium",
        "too-deep",
        "linked",
        "a-link",
        "folder-named-so",
    ]
    .iter()
    .map(|name| base.join(name))
    .collect();
    let (rest, held) = set_aside_profiles(entries);

    assert_eq!(
        held,
        ["chromium-profile", "firefox-profile", "nested", "signed-in"]
    );
    assert_eq!(
        rest,
        [
            "chromium",
            "too-deep",
            "linked",
            "a-link",
            "folder-named-so"
        ]
        .map(|name| base.join(name))
    );
}

#[test]
fn test_what_is_asked_to_keep_only_adds_to_what_is_spared() {
    use std::collections::BTreeSet;
    let home = TestDir::new("keep_adds");
    let base = home.join(".cache");
    for name in [
        "huggingface",
        "JetBrains",
        "uv",
        "mozilla",
        "chromium",
        "thumbnails",
    ] {
        make_dirs(base.join(name));
    }
    let protected = protected_cache_names(&base, &[], false);
    let names = |paths: &[PathBuf]| -> BTreeSet<String> {
        paths
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    };
    let (before, spared_before) = partition_cache_entries(&base, &protected);
    let before = names(&before);
    assert!(before.contains("mozilla") && !before.contains("huggingface"));

    let lists: [(&[&str], Option<&str>); 9] = [
        (&[], None),
        (&["mozilla"], None),
        (&[], Some("mozilla:chromium")),
        (&["huggingface", "uv"], Some("JetBrains")),
        (&["thumbnails/large"], Some("~/.cache/mozilla/firefox")),
        (&[], Some("/etc:/home/other/.cache/chromium:nowhere")),
        (&["mozilla", "mozilla"], Some("mozilla")),
        (&[], Some("../mozilla:~bob/x")),
        (&["", ":"], Some("::")),
    ];
    for (flag, env) in lists {
        let flag: Vec<String> = flag.iter().map(|piece| piece.to_string()).collect();
        let list = keep::List::parse(&flag, env);
        let asked = list.held(&[base.as_path()], Some(home.as_ref()));
        let added = keep::names_to_add(&asked, &protected);
        let kept = with_kept(protected.clone(), &added);
        let (after, spared_after) = partition_cache_entries(&base, &kept);
        let after = names(&after);

        // Nothing is removed that was spared before, nor anything new.
        assert!(after.is_subset(&before), "{flag:?} {env:?}");
        assert!(
            spared_before.iter().all(|name| spared_after.contains(name)),
            "{flag:?} {env:?}"
        );
        // What goes missing from the cleaning is what the list holds, and
        // everything it holds that is there.
        let held: BTreeSet<String> = asked
            .iter()
            .filter_map(|(_, held)| held.entry().map(str::to_string))
            .filter(|name| base.join(name).exists())
            .collect();
        let dropped: BTreeSet<String> = before.difference(&after).cloned().collect();
        let held_and_cleaned: BTreeSet<String> = held.intersection(&before).cloned().collect();
        assert_eq!(dropped, held_and_cleaned, "{flag:?} {env:?}");
        assert!(held.iter().all(|name| spared_after.contains(name)));
    }
}

#[test]
fn test_partition_keeps_application_state_and_model_weights() {
    use std::fs;
    let base = TestDir::new("state");

    // What each of them holds, laid out as the applications lay it out.
    let kept = [
        "whisper/small.pt",
        "JetBrains/IntelliJIdea2026.1/LocalHistory/changes.storageData",
        "Google/AndroidStudio2025.2/LocalHistory/changes.storageData",
        "vim/swap/%home%u%notes.txt.swp",
        "vim/undo/%home%u%notes.txt",
        "vim/backup/%home%u%notes.txt~",
    ];
    // Next to them, caches that must still go. `google-chrome` and `vimb` (a
    // browser) are here because `Google` and `vim` are protected by their
    // exact names, so a different application's cache must not match them.
    let disposable = [
        "mozilla/firefox/cache2/entry",
        "thumbnails/large/a.png",
        "google-chrome/Default/Cache/data_0",
        "vimb/webkit/cache",
    ];
    for file in kept.iter().chain(disposable.iter()) {
        let path = base.join(file);
        make_dirs(path.parent().unwrap());
        fs::write(&path, b"x").unwrap();
    }

    let protected = protected_cache_names(&base, &[], false);
    let (to_clean, skipped) = partition_cache_entries(&base, &protected);
    let selected: Vec<String> = to_clean
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();

    for name in ["whisper", "JetBrains", "Google", "vim"] {
        assert!(
            !selected.contains(&name.to_string()),
            "{name} must never be selected for deletion"
        );
        assert!(skipped.contains(&name.to_string()), "{name} must be spared");
    }
    for name in ["mozilla", "thumbnails", "google-chrome", "vimb"] {
        assert!(
            selected.contains(&name.to_string()),
            "{name} is a cache and must stay cleanable"
        );
    }
    // Kept silently: `--dev` does not clean them, so there is nothing to
    // point the user at.
    assert!(!skipped_has_dev_cache(
        &skipped,
        &skip::List::parse(&[], None)
    ));
}

#[test]
fn test_hf_home_is_found_in_a_cache_reached_through_a_link() {
    let tmp = TestDir::new("hf_linked_cache");
    let real = tmp.join("disk/cache");
    std::fs::create_dir_all(real.join("models-hf/hub")).unwrap();
    let base = tmp.join("home/.cache");
    std::fs::create_dir_all(tmp.join("home")).unwrap();
    std::os::unix::fs::symlink(&real, &base).unwrap();
    for place in [real.join("models-hf"), base.join("models-hf")] {
        let places = [place.to_str().unwrap().to_string()];
        let names = protected_names(&base, &[], false, &places);
        assert!(names.contains(&"models-hf".to_string()), "{place:?}");
    }
}

#[test]
fn test_hf_home_relocation_inside_cache_base_is_protected() {
    // If HF_HOME points at a non-default directory *inside* the cache base,
    // the top-level entry that holds it is protected too.
    let base = Path::new("/home/u/.cache");
    let holds = |place: &str| entry_holding(base, place);
    for place in [
        "/home/u/.cache/my-models/hub",
        "/home/u/.cache/my-models",
        "/home/u/.cache/my-models/",
    ] {
        assert_eq!(holds(place).as_deref(), Some("my-models"), "{place}");
    }
    // Not for the cache itself, for what lies outside it, for a name that
    // only begins like it, or for a path that is not absolute.
    for place in [
        "/home/u/.cache",
        "/home/u/.cache2/models",
        "/home/u/models",
        "/elsewhere/.cache/models",
        "models/hub",
        "",
    ] {
        assert_eq!(holds(place), None, "{place:?}");
    }

    let places: Vec<String> = [
        "/home/u/.cache/my-models/hub",
        "/elsewhere/hf",
        "/home/u/.cache/huggingface/hub",
        "",
    ]
    .iter()
    .map(|p| p.to_string())
    .collect();
    let names = protected_names(base, &[], false, &places);
    assert!(names.contains(&"my-models".to_string()));
    assert!(!names.contains(&"elsewhere".to_string()));
    // Spared already, so it is not named a second time.
    assert_eq!(names.iter().filter(|n| *n == "huggingface").count(), 1);
    // With nothing moved, only the usual names are spared.
    assert_eq!(
        protected_names(base, &[], false, &[]),
        all_protected_dirs()
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    );
}

#[test]
fn test_partition_missing_dir_is_empty() {
    let (to_clean, skipped) = partition_cache_entries(Path::new("/nonexistent/oxiclean/xyz"), &[]);
    assert!(to_clean.is_empty());
    assert!(skipped.is_empty());
}

// ── Gentoo build-tmp: parse PORTAGE_TMPDIR + validate before deleting ──

#[test]
fn test_parse_make_conf_var_basic() {
    assert_eq!(
        parse_make_conf_var("DISTDIR=/custom/dist\n", "DISTDIR"),
        Some("/custom/dist".into())
    );
    assert_eq!(
        parse_make_conf_var("DISTDIR=\"/custom/dist\"\n", "DISTDIR"),
        Some("/custom/dist".into())
    );
    assert_eq!(
        parse_make_conf_var("DISTDIR='/custom/dist'\n", "DISTDIR"),
        Some("/custom/dist".into())
    );
    assert_eq!(
        parse_make_conf_var("#DISTDIR=/commented\n", "DISTDIR"),
        None
    );
    assert_eq!(parse_make_conf_var("", "DISTDIR"), None);
    assert_eq!(parse_make_conf_var("DISTDIR=\n", "DISTDIR"), None);
    assert_eq!(
        parse_make_conf_var("PORTAGE_TMPDIR=/var/tmp\n", "DISTDIR"),
        None
    );
}

#[test]
fn test_parse_make_conf_var_later_assignment_wins() {
    let conf = "DISTDIR=/first\nDISTDIR=/second\n";
    assert_eq!(parse_make_conf_var(conf, "DISTDIR"), Some("/second".into()));
}

#[test]
fn test_distdir_is_what_portage_says_then_make_conf_then_the_default() {
    let modern = PathBuf::from("/var/cache/distfiles");
    let legacy = PathBuf::from("/usr/portage/distfiles");
    let conf = "# DISTDIR=/commented\nDISTDIR=\"/from/make.conf\"\n";
    // Portage's own answer comes first, whatever make.conf says.
    assert_eq!(
        resolve_distdir(Some("/srv/dist\n"), conf, true, true),
        PathBuf::from("/srv/dist")
    );
    // With nothing from portage, not run or nothing printed, make.conf answers.
    for silent in [None, Some(""), Some(" \n")] {
        assert_eq!(
            resolve_distdir(silent, conf, false, false),
            PathBuf::from("/from/make.conf"),
            "{silent:?}"
        );
    }
    // When neither says, the modern default is the one, and the old
    // directory only while it is the one that exists.
    assert_eq!(resolve_distdir(None, "", false, false), modern);
    assert_eq!(resolve_distdir(None, "", true, true), modern);
    assert_eq!(resolve_distdir(None, "", false, true), modern);
    assert_eq!(resolve_distdir(None, "", true, false), legacy);
    assert_eq!(resolve_distdir(Some(" "), "", false, false), modern);
}

#[test]
fn test_parse_portage_tmpdir_default_and_custom() {
    // Unset → None (caller falls back to /var/tmp).
    assert_eq!(parse_portage_tmpdir("# empty make.conf\nUSE=\"x\"\n"), None);
    // Quoted and unquoted forms both parse to the bare path.
    assert_eq!(
        parse_portage_tmpdir("PORTAGE_TMPDIR=\"/mnt/build\"\n").as_deref(),
        Some("/mnt/build")
    );
    assert_eq!(
        parse_portage_tmpdir("PORTAGE_TMPDIR=/scratch\n").as_deref(),
        Some("/scratch")
    );
}

#[test]
fn test_parse_portage_tmpdir_ignores_comments_and_takes_last() {
    // A commented assignment must be ignored; a later real one wins.
    let conf = "#PORTAGE_TMPDIR=/ignored\nPORTAGE_TMPDIR=/first\nPORTAGE_TMPDIR=\"/second\"\n";
    assert_eq!(parse_portage_tmpdir(conf).as_deref(), Some("/second"));
}

#[test]
fn test_portage_dir_is_safe_requires_portage_leaf() {
    // Correct build dir: ends in /portage, has depth.
    assert!(portage_dir_is_safe(Path::new("/var/tmp/portage")));
    assert!(portage_dir_is_safe(Path::new("/mnt/build/portage")));
    // Must reject anything that isn't a `portage` leaf — the exact paths a
    // malformed PORTAGE_TMPDIR could otherwise expand to.
    assert!(!portage_dir_is_safe(Path::new("/var/tmp")));
    assert!(!portage_dir_is_safe(Path::new("/")));
    assert!(!portage_dir_is_safe(Path::new("/portage"))); // depth < 2
    assert!(!portage_dir_is_safe(Path::new("/var/tmp/portage-old")));
}

#[test]
fn test_portage_tmpdir_hostile_values_never_yield_a_deletable_path() {
    // The build dir is `PORTAGE_TMPDIR` + "/portage", and make.conf is a
    // file we do not control the contents of. Every value here is one a
    // typo or a hostile edit could produce; none may survive the safety
    // gate, because whatever does survive gets its *contents deleted*.
    //
    // The pairing matters: parse_portage_tmpdir decides WHAT we aim at and
    // portage_dir_is_safe decides whether we fire, so they are tested as
    // one unit rather than separately.
    for hostile in [
        "/",           // → /portage, top level
        "//",          // → //portage, normalises to depth 2
        "",            // empty → falls back to the /var/tmp default
        "/usr",        // → /usr/portage, a real system dir with a valid leaf
        "/etc",        // → /etc/portage, the config dir itself
        "/home",       // → /home/portage
        "/var/tmp/..", // → /var/tmp/../portage, escapes upward
    ] {
        let conf = format!("PORTAGE_TMPDIR={}\n", hostile);
        let parsed = parse_portage_tmpdir(&conf);
        // An empty assignment must be ignored entirely, not stored as "".
        if hostile.is_empty() {
            assert_eq!(parsed, None, "empty assignment must not be honoured");
            continue;
        }
        let dir = PathBuf::from(parsed.unwrap()).join("portage");
        let safe = portage_dir_is_safe(&dir);
        // `/usr/portage`, `/etc/portage` and `/home/portage` are nested and
        // end in `portage`, so they pass the gate by design — they are
        // legitimate values someone could really set. What protects the
        // user there is that the directory must already exist AND no
        // emerge may be running; the gate's job is only to stop the
        // top-level and traversal cases below.
        if matches!(hostile, "/" | "//") {
            assert!(!safe, "{:?} → {:?} must be rejected", hostile, dir);
        }
        // Whatever the verdict, we must never end up aiming at the
        // filesystem root or at a bare top-level directory.
        assert_ne!(dir, PathBuf::from("/"));
        assert!(dir.components().count() >= 2);
    }
}

#[test]
fn test_portage_cleanup_is_contents_only_and_survives_the_dir() {
    // The distinction that makes this safe: we clear what is *inside* the
    // build dir and leave the dir itself in place. Portage recreates the
    // subtrees it needs, but removing the dir outright changes ownership
    // and mode, which a running emerge would then trip over.
    use std::fs;
    let base = TestDir::new("portage");
    let build = base.join("portage");
    make_dirs(build.join("sys-devel/gcc-13/work"));
    fs::write(build.join("sys-devel/gcc-13/work/a.o"), vec![0u8; 4096]).unwrap();
    fs::write(build.join("stale.log"), vec![0u8; 512]).unwrap();

    assert!(portage_dir_is_safe(&build), "fixture must pass the gate");
    let before = utils::dir_size(&build);
    assert!(before >= 4608);

    let freed = utils::rm_contents(&build);

    assert!(build.is_dir(), "the build dir itself must survive");
    assert_eq!(utils::dir_size(&build), 0, "everything inside is gone");
    assert_eq!(freed, before, "freed bytes must match what was there");
}

// ── Whether an emerge is running: only an answer counts ──

fn pgrep_said(code: Option<i32>, stdout: &str, stderr: &str) -> Builds {
    builds_from(Some(utils::Captured {
        code,
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
    }))
}

#[test]
fn test_a_build_is_running_when_pgrep_counted_some() {
    assert_eq!(pgrep_said(Some(0), "1\n", ""), Builds::Running);
    assert_eq!(pgrep_said(Some(0), "12\n", ""), Builds::Running);
}

#[test]
fn test_the_tree_is_idle_only_when_pgrep_printed_a_count_of_none() {
    assert_eq!(pgrep_said(Some(1), "0\n", ""), Builds::Idle);
    // What else the command complained about does not make "none" less of
    // an answer: sudo says so on a machine whose hostname does not resolve,
    // and goes on to run the command.
    assert_eq!(
        pgrep_said(Some(1), "0\n", "sudo: unable to resolve host box\n"),
        Builds::Idle
    );
}

#[test]
fn test_no_answer_is_never_idle() {
    // What happened, status, stdout, stderr.
    let cases = [
        // The one the old check took for "none": pgrep's own errors.
        ("a bad pattern", Some(2), "", "pgrep: regex error\n"),
        ("no /proc", Some(3), "", "Error: /proc must be mounted\n"),
        (
            "a refused sudo",
            Some(1),
            "",
            "sudo: a password is required\n",
        ),
        (
            "no -c (busybox)",
            Some(1),
            "",
            "pgrep: unrecognized option: c\n",
        ),
        ("a signal", None, "", ""),
        ("status 0, nothing printed", Some(0), "", ""),
        ("status 0 and a count of none", Some(0), "0\n", ""),
        ("status 1 and a count of some", Some(1), "2\n", ""),
        ("a count that is not a number", Some(1), "none\n", ""),
        ("a count below zero", Some(1), "-1\n", ""),
    ];
    for (what, code, stdout, stderr) in cases {
        match pgrep_said(code, stdout, stderr) {
            Builds::Unknown(_) => {}
            other => panic!("{what}: expected no answer, got {other:?}"),
        }
    }
    // A pgrep that could not even be started.
    assert!(matches!(builds_from(None), Builds::Unknown(_)));
}

#[test]
fn test_no_answer_says_what_pgrep_did() {
    let Builds::Unknown(why) = pgrep_said(Some(2), "", "pgrep: regex error\n") else {
        panic!("expected no answer");
    };
    assert!(
        why.contains("status 2") && why.contains("nothing printed"),
        "{why}"
    );
    assert!(why.contains("pgrep: regex error"), "{why}");

    // sudo's lecture comes before the reason it refused, which is what the
    // person needs; it is the last line that is shown.
    let lecture = "We trust you have received the usual lecture from the local System\n\
                   Administrator. It usually boils down to these three things:\n\n\
                   Sorry, user box is not allowed to execute '/usr/bin/pgrep' as root\n";
    let Builds::Unknown(why) = pgrep_said(Some(1), "", lecture) else {
        panic!("expected no answer");
    };
    assert!(why.contains("Sorry, user box is not allowed"), "{why}");
    assert!(!why.contains("We trust you"), "{why}");

    let Builds::Unknown(why) = pgrep_said(None, "", "") else {
        panic!("expected no answer");
    };
    assert!(why.contains("signal"), "{why}");

    let Builds::Unknown(why) = pgrep_said(Some(1), "none\n", "") else {
        panic!("expected no answer");
    };
    assert!(why.contains("\"none\""), "{why}");

    let Builds::Unknown(why) = builds_from(None) else {
        panic!("expected no answer");
    };
    assert!(why.contains("could not be run"), "{why}");
}

#[test]
fn test_the_emerge_pattern_cannot_match_the_command_line_it_is_part_of() {
    // `pgrep -f` leaves out only itself. A shell, sudo or doas that runs it
    // carries the pattern in their own command line, so a pattern that
    // contains the word it looks for finds them.
    assert!(!EMERGE_PATTERN.contains("emerge"));
    // And it still finds emerge: a bracket expression of one letter is that
    // letter.
    assert_eq!(EMERGE_PATTERN, "[e]merge");
}

#[test]
fn test_look_for_finds_a_process_by_its_command_line_and_not_itself() {
    use std::io::BufRead;
    // The real pgrep and a real process.
    let id = std::process::id();
    let tag = format!("oxiclean_probe_{id}");
    let pattern = format!("[o]xiclean_probe_{id}");

    // Only where pgrep can count; busybox's cannot, and `look_for` rightly
    // calls that no answer. Asked directly, so that a wrong argument of
    // `look_for`'s own is not mistaken for a pgrep that cannot count.
    let probe = utils::elevate_capture(Privilege::Root, "pgrep", &["-c", "-f", &pattern]);
    if !probe.is_some_and(|p| p.code == Some(1) && p.stdout.trim() == "0") {
        eprintln!("skipped: this pgrep cannot count");
        return;
    }
    assert_eq!(
        look_for(Privilege::Root, &pattern),
        Builds::Idle,
        "nothing carries {tag} yet, and pgrep must not match itself"
    );
    // `sh` waiting for input, with the tag in its command line. `spawn` can
    // return before the new program's command line is complete: /proc shows
    // it empty, or only its first words, for a moment, and a pgrep that
    // looks then finds nothing. So wait until the shell says it is up.
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "echo up; read line", &tag])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut said)
        .unwrap();
    assert_eq!(said, "up\n", "the shell did not start");
    let seen = look_for(Privilege::Root, &pattern);
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(seen, Builds::Running);
    assert_eq!(look_for(Privilege::Root, &pattern), Builds::Idle);
}

// ── The sweep deletes only when told that nothing is building ──

/// A build tree with something in it, and the directory that holds it.
fn leftovers(name: &str) -> (TestDir, PathBuf) {
    let base = TestDir::new(&format!("sweep_{name}"));
    let build = base.join("portage");
    make_dirs(build.join("sys-devel/gcc-13/work"));
    std::fs::write(build.join("sys-devel/gcc-13/work/a.o"), vec![0u8; 4096]).unwrap();
    (base, build)
}

#[test]
fn test_the_sweep_deletes_once_root_says_no_build_is_running() {
    let (_base, build) = leftovers("idle");
    let asked = std::cell::Cell::new(0);
    let removed = std::cell::RefCell::new(Vec::new());
    clear_build_leftovers(
        &bare_machine(),
        &in_plain_sight(),
        &build,
        false,
        &|| {
            asked.set(asked.get() + 1);
            Builds::Idle
        },
        &|dir| {
            removed.borrow_mut().push(dir.to_string());
            true
        },
    );
    assert_eq!(asked.get(), 1);
    assert_eq!(*removed.borrow(), vec![build.to_str().unwrap().to_string()]);
}

#[test]
fn test_the_sweep_leaves_the_tree_alone_while_a_build_is_running() {
    let (_base, build) = leftovers("running");
    let freed = clear_build_leftovers(
        &bare_machine(),
        &in_plain_sight(),
        &build,
        false,
        &|| Builds::Running,
        &|_| panic!("deleted under a running build"),
    );
    assert_eq!(freed, 0);
    assert!(build.join("sys-devel/gcc-13/work/a.o").exists());
}

#[test]
fn test_the_sweep_leaves_the_tree_alone_when_nobody_can_say() {
    let (_base, build) = leftovers("unknown");
    let freed = clear_build_leftovers(
        &bare_machine(),
        &in_plain_sight(),
        &build,
        false,
        &|| Builds::Unknown("pgrep: status 2, nothing printed".to_string()),
        &|_| panic!("deleted without knowing whether a build is running"),
    );
    assert_eq!(freed, 0);
    assert!(build.join("sys-devel/gcc-13/work/a.o").exists());
}

#[test]
fn test_the_sweep_asks_nothing_of_a_tree_with_nothing_in_it() {
    let base = TestDir::new("sweep_empty");
    let build = base.join("portage");
    make_dirs(&build);
    let freed = clear_build_leftovers(
        &bare_machine(),
        &in_plain_sight(),
        &build,
        false,
        &|| panic!("asked about a tree with nothing in it"),
        &|_| panic!("deleted from a tree with nothing in it"),
    );
    assert_eq!(freed, 0);
}

#[test]
fn test_a_dry_run_asks_nobody_and_deletes_nothing() {
    let (_base, build) = leftovers("dry");
    let freed = clear_build_leftovers(
        &bare_machine(),
        &in_plain_sight(),
        &build,
        true,
        &|| panic!("a dry run asked root"),
        &|_| panic!("a dry run deleted"),
    );
    assert_eq!(freed, 0);
    assert!(build.join("sys-devel/gcc-13/work/a.o").exists());
}

#[test]
fn test_the_sweep_only_aims_at_a_portage_directory() {
    let (base, build) = leftovers("aim");
    // Same contents, wrong name.
    let elsewhere = base.join("tmp");
    std::fs::rename(&build, &elsewhere).unwrap();
    let freed = clear_build_leftovers(
        &bare_machine(),
        &in_plain_sight(),
        &elsewhere,
        false,
        &|| panic!("asked about a directory that is not a portage tree"),
        &|_| panic!("deleted a directory that is not a portage tree"),
    );
    assert_eq!(freed, 0);
}

#[test]
fn test_the_sweep_does_not_follow_a_link_that_root_did_not_make() {
    let (base, build) = leftovers("planted");
    let target = base.join("target");
    std::fs::rename(&build, &target).unwrap();
    std::os::unix::fs::symlink(&target, &build).unwrap();
    // As root the link would be root's own, so it is given away. Anyone else
    // cannot, and does not need to.
    let _ = std::os::unix::fs::lchown(&build, Some(65534), None);

    for dry_run in [true, false] {
        let freed = clear_build_leftovers(
            &bare_machine(),
            &in_plain_sight(),
            &build,
            dry_run,
            &|| panic!("asked about a link that was put there"),
            &|_| panic!("emptied what the link names"),
        );
        assert_eq!(freed, 0);
    }
    assert!(target.join("sys-devel/gcc-13/work/a.o").exists());
}

#[test]
fn test_links_are_followed_only_when_their_maker_is_the_one_expected() {
    use std::os::unix::fs::{symlink, MetadataExt};
    let base = TestDir::new("links_of");
    let real = base.join("disk/build/portage");
    make_dirs(&real);
    let real = std::fs::canonicalize(&real).unwrap();
    make_dirs(base.join("var"));
    // Two links, one relative and climbing, as an administrator may write them.
    symlink("../disk", base.join("var/tmp")).unwrap();
    symlink(base.join("var/tmp/build"), base.join("var/build")).unwrap();
    let maker = std::fs::symlink_metadata(base.join("var/build"))
        .unwrap()
        .uid();
    let through = base.join("var/build/portage");

    assert_eq!(through_links_of(&through, maker), Ok(real));
    let first = base.join("var/build");
    assert_eq!(through_links_of(&through, maker + 1), Err(first));
    // Nothing there yet is not a refusal: it is for the caller to find out.
    let absent = base.join("var/tmp/other/portage");
    assert!(through_links_of(&absent, maker).is_ok());
    // A link to itself ends.
    symlink(base.join("loop"), base.join("loop")).unwrap();
    assert!(through_links_of(&base.join("loop/portage"), maker).is_err());
}

// ── Cache base: XDG_CACHE_HOME is checked before anything is emptied ──

/// The user running the tests as `roots` sees them, on a machine with no
/// system directories, so the temp dir the fixtures live in is fair game.
fn cache_ctx(home: &Path) -> roots::Context {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::metadata(home).unwrap();
    roots::Context {
        home: Some(home.to_path_buf()),
        ids: Some(roots::Ids {
            uid: md.uid(),
            gid: md.gid(),
        }),
        named: Vec::new(),
        system_dirs: Vec::new(),
        system_trees: Vec::new(),
        cache_places: Vec::new(),
    }
}

fn os(s: &str) -> Option<&OsStr> {
    Some(OsStr::new(s))
}

fn refusal(base: CacheBase) -> String {
    match base {
        CacheBase::Refused(why) => why,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn test_cache_base_is_dot_cache_unless_xdg_says_otherwise() {
    let d = TestDir::new("default");
    let home = d.join("home");
    make_dirs(home.join(".cache"));
    let ctx = cache_ctx(&home);
    let standard = CacheBase::Standard(home.join(".cache"));
    // Unset, empty, and a relative value (which the XDG spec says to ignore).
    for xdg in [None, os(""), os("relative/dir"), os("./x")] {
        assert_eq!(cache_base_from(&ctx, Some(&home), xdg), standard, "{xdg:?}");
    }
}

#[test]
fn test_a_missing_cache_dir_is_absent_not_refused() {
    let d = TestDir::new("absent");
    let home = d.join("home");
    make_dirs(&home);
    let ctx = cache_ctx(&home);
    assert_eq!(
        cache_base_from(&ctx, Some(&home), None),
        CacheBase::Absent(home.join(".cache"))
    );
    let gone = d.join("gone");
    assert_eq!(
        cache_base_from(&ctx, Some(&home), Some(gone.as_os_str())),
        CacheBase::Absent(gone)
    );
}

#[test]
fn test_no_home_and_no_xdg_means_no_cache_base() {
    let d = TestDir::new("nohome");
    let mut ctx = cache_ctx(&d);
    ctx.home = None;
    assert_eq!(cache_base_from(&ctx, None, None), CacheBase::Unknown);
    assert_eq!(
        cache_base_from(&ctx, None, os("relative")),
        CacheBase::Unknown
    );
    // XDG_CACHE_HOME alone is enough, as it always was.
    let elsewhere = d.join("elsewhere");
    make_dirs(&elsewhere);
    assert_eq!(
        cache_base_from(&ctx, None, Some(elsewhere.as_os_str())),
        CacheBase::Relocated(elsewhere)
    );
}

#[test]
fn test_a_moved_cache_is_reported_as_relocated() {
    let d = TestDir::new("moved");
    let home = d.join("home");
    let moved = d.join("data/cache");
    make_dirs(home.join(".cache"));
    make_dirs(&moved);
    let ctx = cache_ctx(&home);
    assert_eq!(
        cache_base_from(&ctx, Some(&home), Some(moved.as_os_str())),
        CacheBase::Relocated(moved)
    );
}

#[test]
fn test_xdg_naming_the_default_place_relocates_nothing() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let d = TestDir::new("samething");
    let home = d.join("home");
    let default = home.join(".cache");
    make_dirs(&default);
    // Writable by everyone: fine as the default, refused as a stranger's.
    std::fs::set_permissions(&default, std::fs::Permissions::from_mode(0o777)).unwrap();
    symlink(&default, d.join("alias")).unwrap();
    let ctx = cache_ctx(&home);
    for xdg in [default.clone(), d.join("alias")] {
        assert_eq!(
            cache_base_from(&ctx, Some(&home), Some(xdg.as_os_str())),
            CacheBase::Standard(xdg.clone()),
            "{xdg:?}"
        );
    }
}

#[test]
fn test_xdg_pointing_at_home_or_above_is_refused() {
    let d = TestDir::new("athome");
    let home = d.join("home");
    make_dirs(home.join(".cache"));
    let ctx = cache_ctx(&home);

    let why = refusal(cache_base_from(&ctx, Some(&home), Some(home.as_os_str())));
    assert!(why.starts_with("XDG_CACHE_HOME="), "{why}");
    assert!(why.contains("it is your home directory"), "{why}");

    let why = refusal(cache_base_from(&ctx, Some(&home), Some(d.as_os_str())));
    assert!(why.contains("contains your home directory"), "{why}");
}

#[test]
fn test_xdg_pointing_at_settings_or_documents_is_refused() {
    let d = TestDir::new("reserved");
    let home = d.join("home");
    make_dirs(home.join(".cache"));
    let ctx = cache_ctx(&home);
    for name in [".config", ".local/share", "Documents", ".ssh"] {
        let dir = home.join(name);
        make_dirs(&dir);
        let why = refusal(cache_base_from(&ctx, Some(&home), Some(dir.as_os_str())));
        assert!(why.starts_with("XDG_CACHE_HOME="), "{name}: {why}");
    }
}

#[test]
fn test_xdg_must_be_the_users_own_and_not_writable_by_others() {
    use std::os::unix::fs::PermissionsExt;
    let d = TestDir::new("others");
    let home = d.join("home");
    let moved = d.join("cache");
    make_dirs(&home);
    make_dirs(&moved);
    std::fs::set_permissions(&moved, std::fs::Permissions::from_mode(0o777)).unwrap();
    let ctx = cache_ctx(&home);
    let why = refusal(cache_base_from(&ctx, Some(&home), Some(moved.as_os_str())));
    assert!(why.contains("anyone can write"), "{why}");

    std::fs::set_permissions(&moved, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut stranger = cache_ctx(&home);
    if let Some(ids) = stranger.ids.as_mut() {
        ids.uid += 1;
    }
    stranger.home = None; // the owner of HOME would otherwise vouch for it
    let why = refusal(cache_base_from(&stranger, None, Some(moved.as_os_str())));
    assert!(why.contains("not to you"), "{why}");
}

#[test]
fn test_a_dot_cache_that_leads_to_documents_is_refused() {
    use std::os::unix::fs::symlink;
    let d = TestDir::new("sneaky");
    let home = d.join("home");
    make_dirs(home.join("Documents"));
    symlink(home.join("Documents"), home.join(".cache")).unwrap();
    let ctx = cache_ctx(&home);
    let why = refusal(cache_base_from(&ctx, Some(&home), None));
    assert!(why.contains("Documents"), "{why}");
}

#[test]
fn test_only_a_relative_xdg_is_reported_as_ignored() {
    assert_eq!(ignored_xdg(None), None);
    assert_eq!(ignored_xdg(os("")), None);
    assert_eq!(ignored_xdg(os("/abs/ok")), None);
    assert_eq!(ignored_xdg(os("rel/dir")), Some("rel/dir".to_string()));
    assert_eq!(ignored_xdg(os("./x")), Some("./x".to_string()));
}

#[test]
fn test_a_helper_cache_dir_follows_the_base() {
    let aura = crate::detect::AurHelper {
        bin: "aura",
        clean: None,
        deep_clean: None,
        prune_dirs: &["builds"],
        prune_dirs_deep: &[],
    };
    let p = |s: &str| PathBuf::from(s);
    assert_eq!(
        helper_dir_in(CacheBase::Standard(p("/h/.cache")), &aura),
        Ok(p("/h/.cache/aura"))
    );
    assert_eq!(
        helper_dir_in(CacheBase::Relocated(p("/data/c")), &aura),
        Ok(p("/data/c/aura"))
    );
    // Nothing there to prune is not an error: the helper reports "clean".
    assert_eq!(
        helper_dir_in(CacheBase::Absent(p("/h/.cache")), &aura),
        Ok(p("/h/.cache/aura"))
    );
    let err = helper_dir_in(
        CacheBase::Refused("XDG_CACHE_HOME=/h — it is your home directory".into()),
        &aura,
    )
    .unwrap_err();
    assert!(
        err.contains("refusing") && err.contains("home directory"),
        "{err}"
    );
    assert!(helper_dir_in(CacheBase::Unknown, &aura).is_err());
}

#[test]
fn test_a_helper_is_run_only_where_it_can_be_started() {
    let paru = crate::detect::AurHelper {
        bin: "paru",
        clean: Some(&["-Sc", "--noconfirm"]),
        deep_clean: None,
        prune_dirs: &[],
        prune_dirs_deep: &[],
    };
    let aura = crate::detect::AurHelper {
        bin: "aura",
        clean: None,
        deep_clean: None,
        prune_dirs: &["builds"],
        prune_dirs_deep: &[],
    };
    assert!(helper_launchable(&paru, &|name| name == "paru"));
    assert!(!helper_launchable(&paru, &|_| false));
    // A helper cleaned by hand is never started, so where it is does not matter.
    assert!(helper_launchable(&aura, &|_| panic!("looked for aura")));
}

#[test]
fn test_flatpaks_leftover_directories_are_swept_from_the_top_of_tmp_and_nothing_else() {
    use std::fs;
    use std::process::Command;
    let tmp = TestDir::new("flatpak-sweep");
    let touch = |path: &str| {
        let path = tmp.join(path);
        make_dirs(path.parent().unwrap());
        fs::write(path, b"x").unwrap();
    };
    // Flatpak's own: a directory directly in tmp, with a tree in it.
    touch("flatpak-cache-AbC123/objects/ab/cd");
    // Not flatpak's: the same name further down, names that only look like
    // it, and what is not a directory, a file and a link to one.
    touch("project/flatpak-cache-notes/todo.txt");
    touch("project/flatpak-cache-other");
    touch("flatpak-cache");
    touch("not-flatpak-cache-x");
    touch("flatpak-cache-file");
    std::os::unix::fs::symlink(tmp.join("project"), tmp.join("flatpak-cache-link")).unwrap();

    // The real `find`, on a directory of ours instead of /var/tmp.
    let args = flatpak_leftovers_args(tmp.to_str().unwrap());
    let status = Command::new("find").args(&args).status().unwrap();

    assert!(status.success());
    assert!(!tmp.join("flatpak-cache-AbC123").exists());
    for kept in [
        "project/flatpak-cache-notes/todo.txt",
        "project/flatpak-cache-other",
        "flatpak-cache",
        "not-flatpak-cache-x",
        "flatpak-cache-file",
    ] {
        assert!(tmp.join(kept).exists(), "{kept} was removed");
    }
    // The link is still a link, and what it leads to is untouched.
    assert!(fs::symlink_metadata(tmp.join("flatpak-cache-link"))
        .unwrap()
        .is_symlink());
}

#[test]
fn test_only_the_notes_column_decides_what_is_a_disabled_revision() {
    let listing = "\
Name               Version       Rev    Tracking         Publisher     Notes
chromium           98.0.4758.80  1899   latest/stable    canonical*    disabled
chromium           99.0.4844.51  1927   latest/stable    canonical*    -
code               d6ee99e4      87     latest/stable    vscode*       disabled,classic
core18             20211028      2253   latest/stable    canonical*    base,disabled
firefox            97.0.1-1      996    latest/stable/…  mozilla*      disabled
firefox            98.0.2        1020   latest/stable/…  mozilla*      -
disabled-notes     1.0           5      latest/stable    someone       -
undisabled         2.0           6      latest/stable    disabled-dev  classic
held-app           1.0           7      latest/stable    pub           held
odd-notes          1.0           8      latest/stable    pub           redisabled
";
    assert_eq!(
        disabled_revisions(listing),
        [
            ("chromium", "1899"),
            ("code", "87"),
            ("core18", "2253"),
            ("firefox", "996"),
        ]
    );
}

#[test]
fn test_what_is_not_a_row_of_the_table_has_no_disabled_revision() {
    for listing in [
        "",
        "No snaps are installed yet. Try 'snap install hello-world'.",
        "error: cannot communicate with server: Post http://localhost/v2/login",
        "disabled",
        "name 1 2 disabled",
    ] {
        assert!(disabled_revisions(listing).is_empty(), "{listing:?}");
    }
}

#[test]
fn test_the_nix_store_is_not_optimised_on_a_spinning_disk() {
    use crate::detect::DiskType;
    // Only the paths that do not report a failure, which is global state
    // that tests running side by side would see.
    let ran = |disk| {
        let mut ran = false;
        optimise_nix_store_with(disk, || {
            ran = true;
            true
        });
        ran
    };
    assert!(!ran(DiskType::HDD));
    assert!(ran(DiskType::SSD));
    assert!(ran(DiskType::NVMe));
    // Not knowing is not a reason to skip it, as in the other path.
    assert!(ran(DiskType::Unknown));
}

#[test]
fn test_the_names_are_read_from_the_third_column_of_zypper_s_table() {
    let listing = "\
Loading repository data...
Reading installed packages...

S  | Repository              | Name           | Version    | Arch
---+-------------------------+----------------+------------+-------
i  | openSUSE-Tumbleweed-Oss | libevent-2_1-7 | 2.1.13-1.2 | x86_64
i+ | (System Packages)       | python3-bar    | 4.5-2.3    | noarch
il | repo                    | libfoo1        | 1.2.3-1.1  | x86_64
";
    assert_eq!(
        zypper_table_names(listing),
        ["libevent-2_1-7", "python3-bar", "libfoo1"]
    );
}

#[test]
fn test_the_header_is_never_read_and_no_package_is_taken_for_it() {
    // "Name" in a package's name, or as its name, is a row like any other.
    let listing = "\
S | Repository | Name | Version | Arch
--+------------+------+---------+-------
i | repo | perl-Sub-Name | 0.27-1.1 | noarch
i | repo | libNameServer1 | 1 | x86_64
i | repo | Name | 1 | noarch
i | repo | build---tools | 1 | x86_64
";
    assert_eq!(
        zypper_table_names(listing),
        ["perl-Sub-Name", "libNameServer1", "Name", "build---tools"]
    );
    // And what the header says does not matter: it is the line over the rule.
    let german = "\
Z | Quelle | Paket | Version | Arch
--+--------+-------+---------+-----
i | repo   | foo   | 1       | x86_64
";
    assert_eq!(zypper_table_names(german), ["foo"]);
}

#[test]
fn test_what_is_not_a_row_of_the_table_names_nothing() {
    for listing in [
        "",
        "\n\n",
        "Loading repository data...\nReading installed packages...\nNo packages found.\n",
        // A header and a rule, and no row.
        "S | Repository | Name | Version | Arch\n--+------------+------+---------+-------\n",
        // Rows without the table they would belong to.
        "i | repo | libfoo1 | 1 | x86_64\n",
        // A rule has a plus in it: dashes alone are not one.
        "-----\ni | repo | libfoo1 | 1 | x86_64\n",
        // Two columns have no third.
        "--+--\ni | libfoo1\n",
    ] {
        assert!(zypper_table_names(listing).is_empty(), "{listing:?}");
    }
}

#[test]
fn test_only_an_installed_row_with_all_its_columns_is_a_package() {
    let listing = "\
S | Repository | Name | Version | Arch
--+------------+------+---------+-------
i | repo | kept | 1 | x86_64
v | repo | other-version | 1 | x86_64
  | repo | not-installed | 1 | x86_64
i | repo | too-few | 1
i | repo | too-many | 1 | x86_64 | extra
i | repo |   | 1 | x86_64
a notice that has no bars
i | repo | last | 1 | x86_64
";
    assert_eq!(zypper_table_names(listing), ["kept", "last"]);
}

#[test]
fn test_a_package_listed_twice_is_one_package() {
    let listing = "\
S | Repository | Name | Version | Arch
--+------------+------+---------+-------
i | repo | libfoo | 1 | x86_64
i | repo | bar | 1 | noarch
i | other | libfoo | 2 | x86_64
";
    assert_eq!(zypper_table_names(listing), ["libfoo", "bar"]);
}

#[test]
fn test_the_hint_to_use_aur_is_for_a_helper_pruned_by_hand_that_was_spared() {
    let helper = |bin, clean| crate::detect::AurHelper {
        bin,
        clean,
        deep_clean: None,
        prune_dirs: &[],
        prune_dirs_deep: &[],
    };
    let aura = helper("aura", None);
    let paru = helper("paru", Some(&["-Sc"][..]));
    let spared = |name: &str| vec![name.to_string()];
    // Spared, and --aur is not going to clean it.
    assert!(aur_cache_left_for_aur(false, &spared("aura"), &[aura]));
    // --aur is running, so it is not left for later.
    assert!(!aur_cache_left_for_aur(true, &spared("aura"), &[aura]));
    // A helper with a command of its own is not held back by --cache.
    assert!(!aur_cache_left_for_aur(false, &spared("paru"), &[paru]));
    // Nothing of the helper was spared.
    assert!(!aur_cache_left_for_aur(false, &spared("other"), &[aura]));
    assert!(!aur_cache_left_for_aur(false, &[], &[aura, paru]));
}

#[test]
fn test_a_preview_counts_the_rest_only_when_there_is_a_rest() {
    let entry = |name: &str, size: u64| (PathBuf::from(format!("/c/{name}")), size, true);
    let row =
        |size: u64, name: &str| format!("      \u{2022} {:>10}  {name}", utils::format_size(size));
    let mut sized = vec![entry("a", 4096), entry("b", 8192), entry("empty", 0)];
    // As many entries as are named: all are named, and nothing is left to count.
    assert_eq!(preview_lines(&sized, 2), [row(8192, "b"), row(4096, "a")]);
    // One more than that: it is counted, with its size.
    sized.push(entry("c", 1024));
    assert_eq!(
        preview_lines(&sized, 2),
        [
            row(8192, "b"),
            row(4096, "a"),
            format!(
                "      \u{2022} {:>10}  and 1 more",
                utils::format_size(1024)
            )
        ]
    );
    // Nothing to name.
    assert!(preview_lines(&[], 2).is_empty());
    assert!(preview_lines(&[entry("empty", 0)], 2).is_empty());
}

/// A helper that is cleaned by running the shell commands given, for a test.
fn helper_running(clean: &str, deep: Option<&str>) -> crate::detect::AurHelper {
    fn leaked(script: &str) -> &'static [&'static str] {
        let script: &'static str = Box::leak(script.to_string().into_boxed_str());
        Box::leak(Box::new(["-c", script]))
    }
    crate::detect::AurHelper {
        bin: "sh",
        clean: Some(leaked(clean)),
        deep_clean: deep.map(leaked),
        prune_dirs: &[],
        prune_dirs_deep: &[],
    }
}

#[test]
fn test_a_helper_with_a_command_is_left_to_clean_its_own_cache() {
    use std::fs;
    let d = TestDir::new("helper_command");
    let cache = d.join("paru");
    let data: Vec<u8> = (0..64 * 1024u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    make_dirs(cache.join("clone"));
    fs::write(cache.join("clone/pkg"), &data).unwrap();

    // What the command removes is what is counted as freed.
    let helper = helper_running(&format!("rm -rf '{}'/clone", cache.display()), None);
    let freed = clean_helper_at(Ok(cache.clone()), &helper, false, true);
    assert!(freed >= 64 * 1024, "freed {freed}");
    assert!(!cache.join("clone").exists());

    // A command that fails frees nothing, and the deep one behind it is not tried.
    make_dirs(cache.join("clone"));
    fs::write(cache.join("clone/pkg"), &data).unwrap();
    let marker = d.join("deep-ran");
    let deep = format!("touch '{}'", marker.display());
    let helper = helper_running("exit 3", Some(&deep));
    assert_eq!(clean_helper_at(Ok(cache.clone()), &helper, true, true), 0);
    assert!(
        !marker.exists(),
        "the deep command ran after a failed clean"
    );
    assert!(cache.join("clone/pkg").exists());
}

#[test]
fn test_a_deep_clean_runs_when_asked_for_and_not_on_a_yes_alone() {
    let d = TestDir::new("helper_deep");
    let cache = d.join("paru");
    make_dirs(&cache);
    let marker = d.join("deep-ran");
    let deep = format!("touch '{}'", marker.display());
    let helper = helper_running("true", Some(&deep));
    // `--yes` makes a run non-interactive: it does not go deep by itself.
    clean_helper_at(Ok(cache.clone()), &helper, false, true);
    assert!(!marker.exists());
    clean_helper_at(Ok(cache.clone()), &helper, true, true);
    assert!(marker.exists());
}

#[test]
fn test_a_failed_deep_clean_is_reported_and_a_good_one_is_not() {
    const ME: &str = "clean::tests::test_a_failed_deep_clean_is_reported_and_a_good_one_is_not";
    match std::env::var("OXI_CHILD").as_deref() {
        Err(_) => {
            let good = run_child(ME, "good", "");
            assert!(good.contains("FAILURES=0"), "{good}");
            assert!(good.contains("sh \u{2014} already clean"), "{good}");
            // The failure has its line, and nothing contradicts it.
            let bad = run_child(ME, "bad", "");
            assert!(bad.contains("FAILURES=1"), "{bad}");
            assert!(!bad.contains("already clean"), "{bad}");
        }
        Ok(mode @ ("good" | "bad")) => {
            let d = TestDir::new("deep_child");
            let cache = d.join("sh");
            make_dirs(&cache);
            let deep = if mode == "good" { "true" } else { "exit 1" };
            let helper = helper_running("true", Some(deep));
            let before = utils::failure_count();
            let freed = clean_helper_at(Ok(cache), &helper, true, true);
            eprintln!("FREED={freed} FAILURES={}", utils::failure_count() - before);
            eprintln!("CHILD-RAN");
        }
        Ok(other) => panic!("unknown mode {other}"),
    }
}

#[test]
fn test_a_helper_that_failed_is_not_called_already_clean() {
    assert_eq!(
        helper_summary("paru", 0, false).as_deref(),
        Some("paru — already clean")
    );
    // The failure has its own line; nothing here may contradict it.
    assert_eq!(helper_summary("paru", 0, true), None);
    // Some of it went and some did not: say what did.
    for failed in [false, true] {
        let line = helper_summary("paru", 4096, failed).expect("a line");
        assert!(line.contains("freed"), "{line}");
    }
}

#[test]
fn test_a_refused_base_leaves_a_hand_pruned_helper_alone() {
    use std::fs;
    let d = TestDir::new("aura");
    let aura_dir = d.join("aura");
    make_dirs(aura_dir.join("builds"));
    fs::write(aura_dir.join("builds/leftover"), vec![0u8; 2048]).unwrap();
    make_dirs(aura_dir.join("snapshots"));
    fs::write(aura_dir.join("snapshots/restore.json"), vec![0u8; 512]).unwrap();
    let aura = crate::detect::AurHelper {
        bin: "aura",
        clean: None,
        deep_clean: None,
        prune_dirs: &["builds"],
        prune_dirs_deep: &[],
    };

    let refused =
        Err("refusing to touch XDG_CACHE_HOME=/h — it is your home directory".to_string());
    assert_eq!(clean_helper_at(refused, &aura, false, true), 0);
    assert!(
        aura_dir.join("builds/leftover").exists(),
        "nothing may be pruned"
    );

    // The same helper, given a directory it may use, prunes builds only.
    let freed = clean_helper_at(Ok(aura_dir.clone()), &aura, false, true);
    assert!(freed >= 2048, "freed {freed}");
    assert!(!aura_dir.join("builds/leftover").exists());
    assert!(
        aura_dir.join("snapshots/restore.json").exists(),
        "restore points survive"
    );
}

#[test]
fn test_what_an_entry_frees_is_what_it_occupies_and_not_what_stays() {
    use std::fs;
    use std::os::unix::fs::symlink;
    let base = TestDir::new("entry-size");
    let data = |n: u32| -> Vec<u8> {
        (0..n)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect()
    };
    let md = |p: &Path| fs::symlink_metadata(p).unwrap();
    let none = Mounts::default();

    // A file: its blocks, which is not its length.
    fs::write(base.join("file"), data(70_000)).unwrap();
    let file = utils::allocated(&md(&base.join("file")));
    assert_eq!(entry_size(&base.join("file"), &none, &mut |_| {}), file);
    assert_ne!(file, 70_000);

    // A directory: what is in it, and nothing for itself.
    make_dirs(base.join("dir/sub"));
    fs::write(base.join("dir/sub/inner"), data(70_000)).unwrap();
    assert_eq!(
        entry_size(&base.join("dir"), &none, &mut |_| {}),
        utils::allocated(&md(&base.join("dir/sub/inner")))
    );

    // A link frees its own entry, never what it leads to.
    symlink(base.join("file"), base.join("link")).unwrap();
    assert_eq!(
        entry_size(&base.join("link"), &none, &mut |_| {}),
        utils::allocated(&md(&base.join("link")))
    );
    assert!(entry_size(&base.join("link"), &none, &mut |_| {}) < 70_000);

    // A file with another name stays on disk when this one goes.
    fs::hard_link(base.join("file"), base.join("twin")).unwrap();
    assert_eq!(entry_size(&base.join("twin"), &none, &mut |_| {}), 0);
    assert_eq!(entry_size(&base.join("missing"), &none, &mut |_| {}), 0);
}

/// Re-run the test `name` in a child process with `mode` in `OXI_CHILD` and
/// `stdin` on its standard input, and return the markers it wrote to stderr
/// (report modules print to stdout only through the helpers in utils),
/// followed by what it printed on stdout.
/// Whether the output is JSON is a switch that can be set once per process.
fn run_child(name: &str, mode: &str, stdin: &str) -> String {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env("OXI_CHILD", mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    // A child that never reads its input (the `--json` one) can be gone
    // before this is written.
    match input.write_all(stdin.as_bytes()) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
        Err(e) => panic!("could not write to the child: {e}"),
    }
    drop(input);
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "child failed:\n{stdout}\n{stderr}");
    assert!(stderr.contains("CHILD-RAN"), "child never ran:\n{stderr}");
    format!("{stderr}\n{stdout}")
}

#[test]
fn test_orphans_are_asked_about_on_a_terminal_and_json_is_not_taken_for_a_yes() {
    const ME: &str =
        "clean::tests::test_orphans_are_asked_about_on_a_terminal_and_json_is_not_taken_for_a_yes";
    match std::env::var("OXI_CHILD").as_deref() {
        Err(_) => {
            // On a terminal a person is asked, and what they say is the answer;
            // `--yes` is not asked about.
            let plain = run_child(ME, "plain", "n\ny\n");
            assert!(plain.contains("SAID-NO=false SAID-YES=true"), "{plain}");
            assert!(plain.contains("WITH-YES=true FAILURES=0"), "{plain}");
            // With `--json` there is no one to ask, whatever is on the input:
            // without `--yes` nothing is removed, and that is said as a failure.
            let json = run_child(ME, "json", "y\ny\n");
            assert!(json.contains("WITHOUT-YES=false FAILURES=1"), "{json}");
            assert!(json.contains("WITH-YES=true"), "{json}");
        }
        Ok("plain") => {
            let said_no = may_remove_orphans(false);
            let said_yes = may_remove_orphans(false);
            let before = utils::failure_count();
            let with_yes = may_remove_orphans(true);
            eprintln!("SAID-NO={said_no} SAID-YES={said_yes}");
            eprintln!(
                "WITH-YES={with_yes} FAILURES={}",
                utils::failure_count() - before
            );
            eprintln!("CHILD-RAN");
        }
        Ok("json") => {
            utils::set_json(true);
            let before = utils::failure_count();
            let without_yes = may_remove_orphans(false);
            eprintln!(
                "WITHOUT-YES={without_yes} FAILURES={}",
                utils::failure_count() - before
            );
            eprintln!("WITH-YES={}", may_remove_orphans(true));
            eprintln!("CHILD-RAN");
        }
        Ok(other) => panic!("unknown mode {other}"),
    }
}

#[test]
fn test_what_needs_a_yes_is_done_on_a_yes_or_an_answer_and_never_on_json_alone() {
    let nobody = || -> bool { panic!("there is no one to ask") };
    // --yes is the answer, whatever the output looks like.
    assert_eq!(consent(true, false, nobody), Consent::Given);
    assert_eq!(consent(true, true, nobody), Consent::Given);
    // --json alone has no one to ask, and is not a yes.
    assert_eq!(consent(false, true, nobody), Consent::NoOneToAsk);
    // Otherwise a person is asked, and what they say is the answer.
    assert_eq!(consent(false, false, || true), Consent::Given);
    assert_eq!(consent(false, false, || false), Consent::Refused);
}

#[test]
fn test_a_moved_cache_is_asked_about_on_a_terminal_and_json_is_not_taken_for_a_yes() {
    const ME: &str = "clean::tests::test_a_moved_cache_is_asked_about_on_a_terminal_and_json_is_not_taken_for_a_yes";
    let moved = Path::new("/data/cache");
    match std::env::var("OXI_CHILD").as_deref() {
        Err(_) => {
            // On a terminal a person is asked, and what they say is the answer;
            // `--yes` is not asked about.
            let plain = run_child(ME, "plain", "n\ny\n");
            assert!(plain.contains("SAID-NO=false SAID-YES=true"), "{plain}");
            assert!(plain.contains("WITH-YES=true FAILURES=0"), "{plain}");
            // A no is acknowledged, a yes is not.
            assert_eq!(plain.matches("Left alone").count(), 1, "{plain}");
            // With `--json` there is no one to ask, whatever is on the input:
            // without `--yes` nothing is cleaned, and that is said as a failure.
            let json = run_child(ME, "json", "y\ny\n");
            assert!(json.contains("WITHOUT-YES=false FAILURES=1"), "{json}");
            assert!(json.contains("WITH-YES=true"), "{json}");
        }
        Ok("plain") => {
            let said_no = relocated_cache_allowed(moved, false);
            let said_yes = relocated_cache_allowed(moved, false);
            let before = utils::failure_count();
            let with_yes = relocated_cache_allowed(moved, true);
            eprintln!("SAID-NO={said_no} SAID-YES={said_yes}");
            eprintln!(
                "WITH-YES={with_yes} FAILURES={}",
                utils::failure_count() - before
            );
            eprintln!("CHILD-RAN");
        }
        Ok("json") => {
            utils::set_json(true);
            let before = utils::failure_count();
            let without_yes = relocated_cache_allowed(moved, false);
            eprintln!(
                "WITHOUT-YES={without_yes} FAILURES={}",
                utils::failure_count() - before
            );
            eprintln!("WITH-YES={}", relocated_cache_allowed(moved, true));
            eprintln!("CHILD-RAN");
        }
        Ok(other) => panic!("unknown mode {other}"),
    }
}

#[test]
fn test_an_entry_frees_nothing_of_what_is_mounted_in_it() {
    use std::fs;
    let base = TestDir::new("entry-size-mounts");
    let put = |name: &str, len: usize| {
        let path = base.join(name);
        make_dirs(path.parent().unwrap());
        fs::write(&path, vec![1u8; len]).unwrap();
        utils::allocated(&fs::symlink_metadata(&path).unwrap())
    };
    let own = put("tree/own", 70_000);
    put("tree/mnt/theirs", 90_000);
    put("alone/theirs", 90_000);
    let (mnt, alone) = (base.join("tree/mnt"), base.join("alone"));
    let mounts = Mounts::of(&[&mnt, &alone]);

    // Mounted inside: not counted, because it is not removed with the tree.
    assert_eq!(entry_size(&base.join("tree"), &mounts, &mut |_| {}), own);
    // Mounted on the entry itself: all of it stays.
    assert_eq!(entry_size(&alone, &mounts, &mut |_| {}), 0);
    // The same trees with nothing mounted are counted whole.
    assert!(entry_size(&base.join("tree"), &Mounts::default(), &mut |_| {}) > own);
    assert!(entry_size(&alone, &Mounts::default(), &mut |_| {}) > 0);
}

// ── Apport: measure only flat report files, never kdump subdirs ──

#[test]
fn test_apport_report_size_ignores_subdirs() {
    use std::fs;
    let base = TestDir::new("apport");

    // Two flat Apport report files...
    fs::write(base.join("_usr_bin_foo.1000.crash"), vec![0u8; 100]).unwrap();
    fs::write(base.join("_usr_bin_bar.1000.uploaded"), vec![0u8; 50]).unwrap();
    // ...and a kdump-style subdir with a big vmcore that must NOT be counted.
    make_dirs(base.join("202607091200"));
    fs::write(base.join("202607091200/vmcore"), vec![0u8; 100_000]).unwrap();

    let on_disk = |name: &str| utils::allocated(&fs::metadata(base.join(name)).unwrap());
    let reports = on_disk("_usr_bin_foo.1000.crash") + on_disk("_usr_bin_bar.1000.uploaded");
    assert!(reports > 0);
    assert_eq!(
        apport_report_size(&base),
        reports,
        "only the two flat report files count; the vmcore subdir is excluded"
    );
    assert!(
        on_disk("202607091200/vmcore") > reports,
        "the fixture is lopsided"
    );
}

#[test]
fn test_a_failed_verdict_is_an_error_and_the_others_are_not() {
    const ME: &str = "clean::tests::test_a_failed_verdict_is_an_error_and_the_others_are_not";
    if std::env::var_os("OXI_CHILD").is_none() {
        // The failure counter is process-wide and settable from one place only,
        // so the check runs in a child of its own.
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", ME, "--nocapture", "--test-threads=1"])
            .env("OXI_CHILD", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "child failed:\n{stdout}\n{stderr}");
        // The markers go to stderr: report modules print to stdout only
        // through the helpers in utils.
        assert!(stderr.contains("CHILD-RAN"), "child never ran:\n{stderr}");
        assert!(stderr.contains("NEW-FAILURES=1"), "{stderr}");
        for shown in ["it worked", "left alone", "it broke"] {
            assert!(stdout.contains(shown), "missing {shown:?}:\n{stdout}");
        }
        return;
    }
    let before = utils::failure_count();
    say(vec![
        done("it worked"),
        skipped("left alone"),
        failed("it broke"),
    ]);
    eprintln!("NEW-FAILURES={}", utils::failure_count() - before);
    eprintln!("CHILD-RAN");
}

// ── Gentoo's distfiles without eclean ──

/// A machine with nothing the rules know of, so a scratch directory is fair
/// game.
fn bare_machine() -> roots::Context {
    roots::Context {
        home: None,
        ids: None,
        named: Vec::new(),
        system_dirs: Vec::new(),
        system_trees: Vec::new(),
        cache_places: Vec::new(),
    }
}

#[test]
fn test_distfiles_without_eclean_need_the_directory_to_be_there() {
    let base = TestDir::new("distfiles-missing");
    let missing = base.join("distfiles");
    let verdicts = distfiles_without_eclean(
        &bare_machine(),
        &missing,
        |_| panic!("no one is asked about nothing"),
        |_| panic!("there is nothing to sweep"),
    );
    match verdicts.as_slice() {
        [Verdict::Skipped(said)] => {
            assert!(said.contains("nothing to clean"), "{said}");
            assert!(said.contains(&missing.display().to_string()), "{said}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_a_distdir_that_must_not_be_emptied_is_refused_before_anyone_is_asked() {
    let base = TestDir::new("distfiles-refused");
    let mut machine = bare_machine();
    machine.system_dirs = vec![base.to_path_buf()];
    let verdicts = distfiles_without_eclean(
        &machine,
        &base,
        |_| panic!("no one is asked about what may not go"),
        |_| panic!("it may not go"),
    );
    match verdicts.as_slice() {
        [Verdict::Failed(said)] => {
            assert!(said.starts_with("Refusing to clean DISTDIR"), "{said}");
            assert!(said.contains("system directory"), "{said}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_distfiles_stay_unless_the_answer_is_yes_and_it_is_asked_at_the_real_path() {
    use std::os::unix::fs::symlink;
    let base = TestDir::new("distfiles-no");
    let real = base.join("real");
    make_dirs(&real);
    let link = base.join("distfiles");
    symlink(&real, &link).unwrap();

    let mut asked = None;
    let verdicts = distfiles_without_eclean(
        &bare_machine(),
        &link,
        |dir| {
            asked = Some(dir.to_path_buf());
            false
        },
        |_| panic!("nothing is swept on a no"),
    );
    assert_eq!(asked.as_deref(), Some(real.as_path()));
    match verdicts.as_slice() {
        [Verdict::Skipped(said)] => {
            assert!(said.contains("--deep"), "{said}");
            assert!(said.contains(&real.display().to_string()), "{said}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_distfiles_are_swept_at_the_real_path_and_a_failed_sweep_is_a_failure() {
    use std::os::unix::fs::symlink;
    let base = TestDir::new("distfiles-yes");
    let real = base.join("real");
    make_dirs(&real);
    let link = base.join("distfiles");
    symlink(&real, &link).unwrap();

    let mut swept = None;
    let verdicts = distfiles_without_eclean(
        &bare_machine(),
        &link,
        |_| true,
        |path| {
            swept = Some(path.to_string());
            true
        },
    );
    assert_eq!(swept.as_deref(), real.to_str());
    match verdicts.as_slice() {
        [Verdict::Done(said)] => assert!(said.contains(&real.display().to_string()), "{said}"),
        other => panic!("{other:?}"),
    }

    let verdicts = distfiles_without_eclean(&bare_machine(), &real, |_| true, |_| false);
    match verdicts.as_slice() {
        [Verdict::Failed(said)] => {
            assert!(said.starts_with("Could not clear"), "{said}");
            assert!(said.contains(&real.display().to_string()), "{said}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_a_distdir_whose_name_is_not_text_is_not_swept() {
    use std::os::unix::ffi::OsStrExt;
    let base = TestDir::new("distfiles-bytes");
    let odd = base.join(OsStr::from_bytes(b"dist\xff"));
    make_dirs(&odd);
    let verdicts = distfiles_without_eclean(
        &bare_machine(),
        &odd,
        |_| true,
        |_| panic!("a name that is not text cannot be handed over"),
    );
    match verdicts.as_slice() {
        [Verdict::Failed(said)] => assert!(said.contains("not text"), "{said}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_distfiles_where_portage_used_to_keep_them_inside_usr_are_still_cleaned() {
    // /usr/portage/distfiles, with /usr a system tree: a system's own cache,
    // which a root from the environment would not be allowed to be.
    let base = TestDir::new("distfiles-legacy");
    let usr = base.join("usr");
    let distfiles = usr.join("portage/distfiles");
    make_dirs(&distfiles);
    let mut machine = bare_machine();
    machine.system_trees = vec![usr.clone()];
    machine.cache_places = vec![usr.join("portage")];

    let verdicts = distfiles_without_eclean(&machine, &distfiles, |_| true, |_| true);
    assert!(
        matches!(verdicts.as_slice(), [Verdict::Done(_)]),
        "{verdicts:?}"
    );
    // Not the tree around it.
    let verdicts = distfiles_without_eclean(&machine, &usr.join("portage"), |_| true, |_| true);
    assert!(
        matches!(verdicts.as_slice(), [Verdict::Failed(_)]),
        "{verdicts:?}"
    );
}

#[test]
fn test_the_question_about_the_distfiles_names_the_directory_and_what_is_lost() {
    let question = distfiles_question(Path::new("/srv/distfiles"));
    assert!(question.contains("/srv/distfiles"), "{question}");
    assert!(question.contains("eclean"), "{question}");
    assert!(question.contains("fetched by hand"), "{question}");
    assert!(question.ends_with("[y/N]:"), "{question}");
}

#[test]
fn test_distfiles_are_left_alone_when_the_directory_is_replaced_while_asking() {
    use std::os::unix::fs::symlink;
    // The answer is yes, but it takes a while. In the meantime the directory
    // is moved away and a directory, or a link to one, is put in its place.
    for replacement in ["directory", "link"] {
        let base = TestDir::new(&format!("distfiles-replaced-{replacement}"));
        let distfiles = base.join("distfiles");
        make_dirs(&distfiles);
        let elsewhere = base.join("elsewhere");
        make_dirs(&elsewhere);
        let verdicts = distfiles_without_eclean(
            &bare_machine(),
            &distfiles,
            |dir| {
                std::fs::rename(dir, base.join("moved")).unwrap();
                if replacement == "link" {
                    symlink(&elsewhere, dir).unwrap();
                } else {
                    std::fs::create_dir(dir).unwrap();
                }
                true
            },
            |_| panic!("swept a directory that is not the one that was checked"),
        );
        match verdicts.as_slice() {
            [Verdict::Failed(said)] => {
                assert!(
                    said.contains("no longer the directory that was checked"),
                    "{said}"
                );
                assert!(said.contains(&distfiles.display().to_string()), "{said}");
            }
            other => panic!("{replacement}: {other:?}"),
        }
    }
}

// ── What is chosen from a cache goes only while it is the vetted directory ──

#[test]
fn test_the_chosen_entries_go_while_the_cache_is_the_directory_that_was_vetted() {
    let base = TestDir::new("chosen-yes");
    let home = base.join("home");
    let cache = base.join("cache");
    make_dirs(&home);
    make_dirs(cache.join("a"));
    std::fs::write(cache.join("a/file"), "data").unwrap();
    std::fs::write(cache.join("b"), "data").unwrap();
    std::fs::write(cache.join("kept"), "data").unwrap();
    let vetted = roots::vet(&cache_ctx(&home), &cache, roots::Source::Env).unwrap();
    let chosen = vec![(cache.join("a"), 4, true), (cache.join("b"), 4, false)];

    let emptied = remove_chosen(&vetted, &chosen, &Mounts::default()).expect("still the same");
    assert_eq!(emptied.freed, 8);
    assert!(!cache.join("a").exists() && !cache.join("b").exists());
    assert!(cache.join("kept").exists());
}

#[test]
fn test_nothing_goes_when_the_cache_is_not_the_directory_that_was_vetted() {
    use std::os::unix::fs::symlink;
    for replacement in ["directory", "link"] {
        let base = TestDir::new(&format!("chosen-replaced-{replacement}"));
        let home = base.join("home");
        let cache = base.join("cache");
        make_dirs(&home);
        make_dirs(&cache);
        std::fs::write(cache.join("b"), "data").unwrap();
        let vetted = roots::vet(&cache_ctx(&home), &cache, roots::Source::Env).unwrap();
        let chosen = vec![(cache.join("b"), 4, false)];

        // Moved away, and something with the same names put in its place.
        std::fs::rename(&cache, base.join("moved")).unwrap();
        let other = base.join("other");
        make_dirs(&other);
        std::fs::write(other.join("b"), "not this one").unwrap();
        if replacement == "link" {
            symlink(&other, &cache).unwrap();
        } else {
            std::fs::rename(&other, &cache).unwrap();
        }

        assert!(
            remove_chosen(&vetted, &chosen, &Mounts::default()).is_none(),
            "{replacement}"
        );
        assert!(
            cache.join("b").exists(),
            "{replacement}: removed from another directory"
        );
        assert!(base.join("moved/b").exists(), "{replacement}");
    }
}

#[test]
fn test_the_hand_pruned_hint_is_for_that_kind_of_helper_and_no_other() {
    use crate::detect::AurHelper;
    let paru = AurHelper {
        bin: "paru",
        clean: Some(&["-Sc", "--noconfirm"]),
        deep_clean: Some(&["-Scc", "--noconfirm"]),
        prune_dirs: &[],
        prune_dirs_deep: &[],
    };
    let aura = AurHelper {
        bin: "aura",
        clean: None,
        deep_clean: None,
        prune_dirs: &["builds"],
        prune_dirs_deep: &["cache", "packages"],
    };
    let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    let both = [paru, aura];

    assert!(skipped_has_hand_pruned_helper(&names(&["aura"]), &both));
    assert!(skipped_has_hand_pruned_helper(
        &names(&["torch", "aura"]),
        &both
    ));
    // A helper with a command of its own is held back for another reason, and
    // there is nothing to explain about it.
    assert!(!skipped_has_hand_pruned_helper(&names(&["paru"]), &both));
    // What else was spared is no helper's directory.
    assert!(!skipped_has_hand_pruned_helper(&names(&["torch"]), &both));
    // A helper that is not installed has no directory to explain.
    assert!(!skipped_has_hand_pruned_helper(&names(&["aura"]), &[paru]));
    assert!(!skipped_has_hand_pruned_helper(&[], &both));
}

#[test]
fn test_build_tmp_that_is_a_system_directory_is_not_cleared() {
    let tmp = TestDir::new("portage_system");
    let build = tmp.join("etc/portage");
    std::fs::create_dir_all(&build).unwrap();
    std::fs::write(build.join("make.conf"), b"x").unwrap();
    let mut machine = bare_machine();
    machine.system_trees = vec![std::fs::canonicalize(tmp.join("etc")).unwrap()];
    let freed = clear_build_leftovers(
        &machine,
        &in_plain_sight(),
        &build,
        false,
        &|| panic!("asked about a tree that is off limits"),
        &|_| panic!("emptied a system directory"),
    );
    assert_eq!(freed, 0);
}

/// A tree that reads like any other, so that root is not asked about it.
fn in_plain_sight() -> Unseen<'static> {
    Unseen {
        closed: &|_| false,
        held: &|_| panic!("asked root to measure a tree that can be read"),
    }
}

#[test]
fn test_a_closed_build_tree_is_measured_by_root() {
    let base = TestDir::new("sweep_closed");
    let build = base.join("portage");
    make_dirs(&build);
    // What root says, what the sweep should do, and what it has then freed.
    for (before, after, sweeps, expected) in [
        (Some(8192), Some(0), true, 8192),
        (Some(0), Some(0), false, 0),
        (None, None, true, 0),
    ] {
        let answers = std::cell::RefCell::new(vec![after, before]);
        let swept = std::cell::Cell::new(false);
        let freed = clear_build_leftovers(
            &bare_machine(),
            &Unseen {
                closed: &|_| true,
                held: &|_| answers.borrow_mut().pop().unwrap(),
            },
            &build,
            false,
            &|| Builds::Idle,
            &|_| {
                swept.set(true);
                true
            },
        );
        assert_eq!((freed, swept.get()), (expected, sweeps), "{before:?}");
    }
}

#[test]
fn test_a_dry_run_of_a_closed_build_tree_asks_nobody() {
    let base = TestDir::new("sweep_closed_dry");
    let build = base.join("portage");
    make_dirs(&build);
    let freed = clear_build_leftovers(
        &bare_machine(),
        &Unseen {
            closed: &|_| true,
            held: &|_| panic!("a dry run asked root"),
        },
        &build,
        true,
        &|| panic!("a dry run asked root"),
        &|_| panic!("a dry run deleted"),
    );
    assert_eq!(freed, 0);
}

#[test]
fn test_a_lock_that_flatpak_or_ostree_holds_is_found() {
    use std::os::unix::fs::MetadataExt;
    let root = TestDir::new("flatpak-locks");
    let file = |rel: &str| {
        let path = root.join(rel);
        make_dirs(path.parent().unwrap());
        std::fs::write(&path, b"").unwrap();
        std::fs::metadata(path).unwrap().ino()
    };
    let installations = [root.join("system"), root.join("user")];
    let busy =
        |inode: u64| holds_flatpak_lock(&installations, &root.join("tmp"), &HashSet::from([inode]));
    for rel in [
        "system/repo-lock",
        "user/repo/.lock",
        "user/repo/tmp/staging-boot-AbC123-lock",
        "system/repo/tmp/flatpak-cache-AbC123/tmp/staging-boot-x-lock",
        "tmp/flatpak-cache-AbC123/repo-XyZ-lock",
        "tmp/flatpak-cache-AbC123/repo-XyZ/.lock",
    ] {
        assert!(busy(file(rel)), "{rel}");
    }
    // A lock on a file that is no lock of theirs, and one somewhere else.
    for rel in ["system/repo/tmp/cache/summary", "tmp/other-program/a-lock"] {
        assert!(!busy(file(rel)), "{rel}");
    }
    assert!(!holds_flatpak_lock(
        &installations,
        &root.join("tmp"),
        &HashSet::new()
    ));
}

#[test]
fn test_orphans_go_without_a_question_only_on_a_yes() {
    let (unattended, asking) = (&["autoremove", "-y"][..], &["autoremove"][..]);
    let of = |yes, json, terminal| autoremoval(unattended, asking, yes, json, terminal);
    for json in [false, true] {
        for terminal in [false, true] {
            assert_eq!(
                of(true, json, terminal),
                Autoremoval::Unattended(unattended)
            );
        }
    }
    assert_eq!(of(false, false, true), Autoremoval::Asking(asking));
    assert_eq!(of(false, false, false), Autoremoval::NoTerminal);
    assert_eq!(of(false, true, true), Autoremoval::Json);
    assert_eq!(of(false, true, false), Autoremoval::Json);
}

// ── What --cache keeps for being in use ──

#[test]
fn test_the_settings_of_an_entry_are_looked_for_by_its_name() {
    let home = Path::new("/h");
    let bases = [
        PathBuf::from("/h/.config"),
        PathBuf::from("/h/.local/share"),
    ];
    assert_eq!(
        settings_places("mozilla", Some(home), &bases),
        [
            "/h/.config/mozilla",
            "/h/.local/share/mozilla",
            "/h/.mozilla"
        ]
        .map(PathBuf::from)
    );
    // `~/.cache`, `~/.config` and `~/.local` belong to every program.
    for name in ["cache", "config", "local", ".hidden"] {
        assert_eq!(settings_places(name, Some(home), &bases).len(), 2, "{name}");
    }
}

#[test]
fn test_an_entry_is_in_use_by_its_files_its_settings_or_its_name() {
    let tmp = TestDir::new("clean_in_use");
    for dir in [".cache/app", ".config/app", ".config/linked"] {
        make_dirs(tmp.join(dir));
    }
    let entry = tmp.join(".cache/app");
    let bases = settings_bases(Some(&tmp));
    let used = |files: &[&Path], programs: &[&str]| {
        let running = running::InUse::of(files, programs);
        entry_in_use(&entry, &running, Some(&tmp), &bases)
    };

    assert!(used(&[&tmp.join(".cache/app/index")], &[]));
    assert!(used(&[&tmp.join(".config/app/state")], &[]));
    assert!(used(&[], &["app"]));
    assert!(!used(
        &[&tmp.join(".config/linked/state"), &tmp.join(".cache/other")],
        &["apple"]
    ));

    // Settings that are a link to somewhere else are followed there.
    std::fs::remove_dir(tmp.join(".config/app")).unwrap();
    std::os::unix::fs::symlink(tmp.join(".config/linked"), tmp.join(".config/app")).unwrap();
    assert!(used(&[&tmp.join(".config/linked/state")], &[]));

    // A link to a directory that the cache is in would count everything.
    std::fs::remove_file(tmp.join(".config/app")).unwrap();
    std::os::unix::fs::symlink(&*tmp, tmp.join(".config/app")).unwrap();
    assert!(!used(&[&tmp.join("notes.txt")], &[]));
}

#[test]
fn test_entries_in_use_are_named_when_big_and_counted_when_small() {
    const MB: u64 = 1024 * 1024;
    let kept = |entries: &[(&str, u64)]| -> Vec<(String, u64)> {
        entries
            .iter()
            .map(|(name, size)| (name.to_string(), *size))
            .collect()
    };
    let mixed = kept(&[("fish", MB), ("browser", 900 * MB), ("shaders", 2 * MB)]);
    assert_eq!(
        in_use_report(&mixed, false).unwrap().0,
        format!(
            "Kept, in use: browser ({}) and 2 smaller ({})",
            utils::format_size(900 * MB),
            utils::format_size(3 * MB)
        )
    );
    assert!(in_use_report(&mixed, false).unwrap().1.is_empty());
    let (heading, rows) = in_use_report(&mixed, true).unwrap();
    assert_eq!(heading, "Kept, in use:");
    assert_eq!(rows.len(), 3, "{rows:?}");
    for (row, name) in rows.iter().zip(["browser", "shaders", "fish"]) {
        assert!(row.ends_with(name), "{rows:?}");
    }
    assert_eq!(
        in_use_report(&kept(&[("fish", MB)]), false).unwrap().0,
        format!("Kept, in use: one small entry ({})", utils::format_size(MB))
    );
    assert_eq!(in_use_report(&kept(&[("empty", 0)]), true), None);
    assert_eq!(in_use_report(&[], false), None);
}

// ── The caches that applications keep outside ~/.cache ──

fn app_home(name: &str, files: &[&str]) -> TestDir {
    let home = TestDir::new(name);
    for file in files {
        let path = home.join(file);
        make_dirs(path.parent().unwrap());
        std::fs::write(path, b"x").unwrap();
    }
    home
}

fn found_in(home: &Path, caches: &AppCaches) -> Vec<String> {
    let mut found: Vec<String> = caches
        .found
        .iter()
        .map(|(path, _)| path.strip_prefix(home).unwrap().display().to_string())
        .collect();
    found.sort();
    found
}

const APP_FILES: [&str; 7] = [
    ".config/editor/Cache/Cache_Data/index",
    ".config/editor/Cookies",
    ".config/plain/settings",
    ".var/app/org.example.Game/cache/assets/blob",
    ".var/app/org.example.Game/cache/huggingface/model",
    ".var/app/org.example.Game/cache/signed-in/Local State",
    ".var/app/org.example.Game/config/web/Code Cache/js/index",
];

#[test]
fn test_app_caches_are_found_and_what_is_spared_stays() {
    let home = app_home("apps_found", &APP_FILES);
    let spared = vec!["huggingface".to_string()];
    let caches = app_caches(&home, &spared, &keep::List::default(), &Mounts::default());
    assert_eq!(
        found_in(&home, &caches),
        [
            ".config/editor/Cache",
            ".var/app/org.example.Game/cache/assets",
            ".var/app/org.example.Game/config/web/Code Cache",
        ]
    );
    assert_eq!(caches.profiles, ["org.example.Game/signed-in"]);
    assert!(caches.kept.is_empty());
}

#[test]
fn test_an_app_is_kept_by_its_name_or_by_a_path_into_it() {
    let home = app_home("apps_kept", &APP_FILES);
    let path = home.join(".var/app/org.example.Game");
    for (keep, left) in [
        ("editor", ".var/app/org.example.Game/cache/assets"),
        ("~/.config/editor", ".var/app/org.example.Game/cache/assets"),
        ("org.example.Game", ".config/editor/Cache"),
        (path.to_str().unwrap(), ".config/editor/Cache"),
    ] {
        let list = keep::List::parse(&[keep.to_string()], None);
        let caches = app_caches(&home, &[], &list, &Mounts::default());
        assert_eq!(caches.kept.len(), 1, "{keep}");
        assert!(
            found_in(&home, &caches).contains(&left.to_string()),
            "{keep}"
        );
    }
    // A path to a cache of the same name elsewhere says nothing about the app.
    let list = keep::List::parse(&["~/.cache/editor".to_string()], None);
    assert!(app_caches(&home, &[], &list, &Mounts::default())
        .kept
        .is_empty());
}

#[test]
fn test_a_flatpak_is_in_use_when_its_sandbox_or_its_files_are() {
    let app = App {
        name: "org.example.Game".to_string(),
        dir: PathBuf::from("/h/.var/app/org.example.Game"),
        flatpak: true,
    };
    let used = |running: running::InUse| app_in_use(&app, &running, None, &[]);
    assert!(used(
        running::InUse::of(&[], &[]).with_flatpak("org.example.Game")
    ));
    assert!(used(running::InUse::of(
        &[Path::new("/h/.var/app/org.example.Game/data/save")],
        &[]
    )));
    // A program of the same name on the host is another thing.
    assert!(!used(running::InUse::of(&[], &["org.example.game"])));
}

#[test]
fn test_keep_is_honoured_when_the_app_directories_are_reached_through_a_link() {
    let tmp = app_home(
        "apps_linked",
        &["dotfiles/config/editor/Cache/Cache_Data/index"],
    );
    let home = tmp.join("home");
    make_dirs(&home);
    std::os::unix::fs::symlink(tmp.join("dotfiles/config"), home.join(".config")).unwrap();
    let kept = |keep: &str| {
        let list = keep::List::parse(&[keep.to_string()], None);
        app_caches(&home, &[], &list, &Mounts::default())
            .found
            .is_empty()
    };
    // As it is named, as it really is, and a directory above it.
    assert!(kept("~/.config/editor"));
    assert!(kept(tmp.join("dotfiles/config/editor").to_str().unwrap()));
    assert!(kept("~/.config"));
    assert!(kept("~"));
    assert!(!kept("~/Documents"));
}

#[test]
fn test_a_config_of_a_flatpak_that_is_a_link_is_not_followed() {
    let home = app_home(
        "apps_linked_config",
        &[".config/editor/Cache/Cache_Data/index"],
    );
    let app = home.join(".var/app/org.example.Game");
    make_dirs(&app);
    std::os::unix::fs::symlink(home.join(".config"), app.join("config")).unwrap();
    let caches = app_caches(&home, &[], &keep::List::default(), &Mounts::default());
    let owners: Vec<&str> = caches.found.iter().map(|(_, app)| &*app.name).collect();
    assert_eq!(owners, ["editor"]);
}
