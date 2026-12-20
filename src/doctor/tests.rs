use super::*;
use std::collections::BTreeSet;

/// An Arch machine, with a user running oxiclean on it.
fn arch() -> Facts {
    Facts {
        version: "1.9.0".into(),
        name: "Arch Linux".into(),
        distro: "Arch Linux".into(),
        package_manager: "pacman".into(),
        aur_helpers: vec!["paru".into(), "yay".into()],
        root_disk: "NVMe",
        read_only_usr: false,
        ostree: false,
        nix: None,
        as_root: false,
        privilege: "sudo",
        executable: Some("~/.cargo/bin/oxiclean".into()),
        updates: Updates::Itself,
        tools: vec![
            Tool {
                name: "sudo",
                found: Found::Trusted("/usr/bin/sudo".into()),
            },
            Tool {
                name: "doas",
                found: Found::Missing,
            },
            Tool {
                name: "pacman",
                found: Found::Trusted("/usr/bin/pacman".into()),
            },
            Tool {
                name: "flatpak",
                found: Found::PathOnly("~/bin/flatpak".into()),
            },
        ],
        home: Home::Usable,
        cache: Cache {
            state: "ok",
            detail: "~/.cache".into(),
        },
        moved_caches: vec!["UV_CACHE_DIR".into()],
        keep: Vec::new(),
        skip: Vec::new(),
        path_left_out: Vec::new(),
        env_removed: Vec::new(),
    }
}

fn parsed(f: &Facts) -> serde_json::Value {
    serde_json::from_str(&json(f, 1)).expect("the report is valid JSON")
}

/// Whether the text has a row with this label and value.
fn has(said: &str, label: &str, value: &str) -> bool {
    said.contains(&format!("  {label:<15} {value}\n"))
}

// ── What is safe to paste ──

/// A machine as the report is made of it, without looking at the real one.
fn machine(distro: Distro, has_nix: bool) -> SystemInfo {
    SystemInfo {
        pretty_name: "Test OS".to_string(),
        distro,
        aur_helpers: Vec::new(),
        has_flatpak: false,
        has_snap: false,
        has_nix,
        privilege: Privilege::Sudo,
        disk_type: DiskType::SSD,
    }
}

#[test]
fn test_the_facts_say_what_was_detected_and_look_for_nix_only_where_it_is_alongside() {
    let names = |facts: &Facts| facts.tools.iter().map(|tool| tool.name).collect::<Vec<_>>();
    let alongside = gather(&machine(Distro::Arch, true), &[], &[]);
    assert_eq!(alongside.name, "Test OS");
    assert_eq!(alongside.distro, "Arch Linux");
    assert_eq!(alongside.package_manager, "pacman");
    assert_eq!(alongside.root_disk, "SSD");
    assert_eq!(alongside.privilege, "sudo");
    assert_eq!(alongside.as_root, utils::is_root());
    assert!(alongside.nix.is_some());
    assert!(names(&alongside).contains(&"nix"));
    // Not where nix is not there, and not twice where it is the distribution.
    let without = gather(&machine(Distro::Arch, false), &[], &[]);
    assert!(without.nix.is_none());
    assert!(!names(&without).contains(&"nix"));
    let on_nixos = gather(&machine(Distro::Nix, true), &[], &[]);
    assert!(!names(&on_nixos).contains(&"nix"));
    let collectors = names(&on_nixos)
        .iter()
        .filter(|name| **name == "nix-collect-garbage")
        .count();
    assert_eq!(collectors, 1);
    // What `main` took out of root's environment is passed on.
    let cut = gather(
        &machine(Distro::Arch, false),
        &[PathBuf::from("/opt/bin")],
        &[OsString::from("LD_PRELOAD")],
    );
    assert_eq!(cut.path_left_out, ["/opt/bin"]);
    assert_eq!(cut.env_removed, ["LD_PRELOAD"]);
}

#[test]
fn test_a_disk_and_a_privilege_are_named_as_the_report_names_them() {
    for (disk, label) in [
        (DiskType::NVMe, "NVMe"),
        (DiskType::SSD, "SSD"),
        (DiskType::HDD, "HDD"),
        (DiskType::Unknown, "unknown"),
    ] {
        assert_eq!(disk_label(disk), label);
    }
    for (privilege, label) in [
        (Privilege::Root, "root"),
        (Privilege::Sudo, "sudo"),
        (Privilege::Doas, "doas"),
        (Privilege::None, "none"),
    ] {
        assert_eq!(privilege_label(privilege), label);
    }
}

#[test]
fn test_a_heading_stands_on_a_line_of_its_own() {
    let mut out = String::new();
    heading(&mut out, "Machine");
    assert_eq!(out, "\nMachine\n");
}

#[test]
fn test_the_home_directory_is_written_as_a_tilde() {
    let home = Some("/home/ann");
    assert_eq!(tilde("/home/ann", home), "~");
    assert_eq!(tilde("/home/ann/.cache", home), "~/.cache");
    assert_eq!(tilde("/a:/home/ann/bin:/b", home), "/a:~/bin:/b");
    assert_eq!(
        tilde(
            "XDG_CACHE_HOME=/home/ann/x is no place, nor is /home/ann/y",
            home
        ),
        "XDG_CACHE_HOME=~/x is no place, nor is ~/y"
    );
    // A home written with a slash at the end is the same home.
    assert_eq!(tilde("/home/ann/x", Some("/home/ann/")), "~/x");
}

#[test]
fn test_a_path_that_only_looks_like_the_home_directory_is_left_alone() {
    for text in [
        "/home/anna/.cache",
        "/home/ann-old/x",
        "/home/ann.bak",
        "/srv/home/ann/x",
        "/xhome/ann",
    ] {
        assert_eq!(tilde(text, Some("/home/ann")), text);
    }
}

#[test]
fn test_there_is_nothing_to_hide_where_there_is_no_home() {
    for home in [None, Some(""), Some("/")] {
        assert_eq!(tilde("/usr/bin/pacman", home), "/usr/bin/pacman");
    }
}

#[test]
fn test_a_home_reached_through_a_link_is_hidden_under_both_names() {
    let dir = crate::testdir::TestDir::new("doctor_home_link");
    let real = dir.join("data/ann");
    std::fs::create_dir_all(&real).unwrap();
    let link = dir.join("home-ann");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    // `$HOME` says one thing, and the path of the program, which has no link
    // in it, says the other.
    let homes = home_spellings(Some(link.display().to_string()));
    assert_eq!(homes.len(), 2, "{homes:?}");
    let text = format!("{} and {}/bin/oxiclean", link.display(), real.display());
    assert_eq!(tidy_home(&text, &homes), "~ and ~/bin/oxiclean");

    // Nothing to look up, nothing to add.
    assert_eq!(
        home_spellings(Some("/no/such/home".into())),
        ["/no/such/home"]
    );
    assert!(home_spellings(None).is_empty());
    assert_eq!(tidy_home("/usr/bin/pacman", &[]), "/usr/bin/pacman");
}

#[test]
fn test_only_the_names_of_the_variables_that_are_set_are_reported() {
    let set = |name: &str| match name {
        "UV_CACHE_DIR" => Some(OsString::from("/private/place")),
        "GOPATH" => Some(OsString::new()),
        "XDG_CACHE_HOME" => Some(OsString::from("/elsewhere")),
        _ => None,
    };
    // Empty counts as unset, as it does for the resolvers, and the cache
    // directory has a line of its own.
    assert_eq!(moved_caches(&set), ["UV_CACHE_DIR"]);
    let said = text(&Facts {
        moved_caches: moved_caches(&set),
        ..arch()
    });
    assert!(has(&said, "Moved caches", "set: UV_CACHE_DIR"), "{said}");
    assert!(!said.contains("private"), "a value was printed:\n{said}");
}

#[test]
fn test_text_that_comes_from_outside_cannot_move_the_cursor() {
    let mut f = arch();
    f.name = "Evil\u{1b}[2J\u{7}".into();
    f.tools[3].found = Found::PathOnly("~/bin/\u{1b}[31mflatpak".into());
    f.as_root = true;
    f.env_removed = vec!["LD_\u{1b}[H".into()];

    let said = text(&f);
    assert!(
        !said.chars().any(|c| c == '\u{1b}' || c == '\u{7}'),
        "{said:?}"
    );
    // Spelled out instead, so that the person can see what was there. A
    // colour sequence is no exception: the report writes none of its own.
    assert!(said.contains(r"Evil\u{1b}[2J\u{7}"), "{said:?}");
    assert!(said.contains(r"~/bin/\u{1b}[31mflatpak"), "{said:?}");
    assert!(said.contains(r"LD_\u{1b}[H"), "{said:?}");

    let line = json(&f, 1);
    assert!(
        !line.contains('\u{1b}') && !line.contains('\u{7}'),
        "{line:?}"
    );
    assert_eq!(parsed(&f)["system"]["name"], "Evil\u{1b}[2J\u{7}");
}

// ── What is said ──

#[test]
fn test_the_report_says_what_it_found() {
    let said = text(&arch());
    assert!(said.starts_with("OxiClean 1.9.0 — doctor\n"), "{said}");
    for (label, value) in [
        ("Name", "Arch Linux"),
        ("Family", "Arch Linux (pacman)"),
        ("AUR helpers", "paru, yay"),
        ("Root disk", "NVMe"),
        ("Read-only /usr", "no"),
        ("Version", "1.9.0"),
        ("Running as", "a user"),
        ("Privilege", "sudo"),
        ("Program", "~/.cargo/bin/oxiclean"),
        (
            "Updates",
            "oxiclean --update (no package manager owns this file)",
        ),
        ("sudo", "/usr/bin/sudo"),
        ("doas", "not found"),
        ("pacman", "/usr/bin/pacman"),
        (
            "flatpak",
            "~/bin/flatpak (only on your PATH, which privileged commands do not search)",
        ),
        ("Home", "usable"),
        ("Cache", "ok: ~/.cache"),
        ("Moved caches", "set: UV_CACHE_DIR"),
        ("PATH", "as you have it"),
        ("Variables", "as you have them"),
    ] {
        assert!(has(&said, label, value), "no {label}: {value} in\n{said}");
    }
    // What only some machines have is not listed on the others.
    assert!(!said.contains("OSTree") && !said.contains("Nix"), "{said}");
}

#[test]
fn test_what_only_some_machines_have_is_listed_where_it_is_there() {
    let said = text(&Facts {
        ostree: true,
        nix: Some("multi-user"),
        read_only_usr: true,
        ..arch()
    });
    assert!(has(&said, "OSTree", "yes"), "{said}");
    assert!(has(&said, "Nix", "multi-user"), "{said}");
    assert!(has(&said, "Read-only /usr", "yes"), "{said}");
}

#[test]
fn test_a_program_that_a_package_manager_owns_says_what_to_use() {
    let mut f = arch();
    f.updates = Updates::PackageManager("sudo dnf upgrade oxiclean".into());
    let said = text(&f);
    assert!(
        has(
            &said,
            "Updates",
            "--update refuses; use: sudo dnf upgrade oxiclean"
        ),
        "{said}"
    );
    let j = parsed(&f);
    assert_eq!(j["run"]["updates"]["by"], "package_manager");
    assert_eq!(j["run"]["updates"]["instead"], "sudo dnf upgrade oxiclean");

    f.updates = Updates::Unknown;
    f.executable = None;
    let said = text(&f);
    assert!(has(&said, "Program", "not found"), "{said}");
    assert!(has(
        &said,
        "Updates",
        "unknown (the program's own path was not found)"
    ));
    let j = parsed(&f);
    assert_eq!(j["run"]["updates"]["by"], "unknown");
    assert!(j["run"]["executable"].is_null());
}

#[test]
fn test_a_home_that_cannot_be_used_says_why() {
    let mut f = arch();
    f.home = Home::NotSet;
    let said = text(&f);
    assert!(
        has(
            &said,
            "Home",
            "$HOME is not set, or is not an absolute path"
        ),
        "{said}"
    );
    assert_eq!(parsed(&f)["places"]["home"], "not_set");

    f.home = Home::NotRoots;
    let said = text(&f);
    assert!(
        has(
            &said,
            "Home",
            "running as root, but $HOME is not root's: its steps are refused"
        ),
        "{said}"
    );
    assert_eq!(parsed(&f)["places"]["home"], "not_roots");
}

#[test]
fn test_a_root_run_says_what_was_taken_out_of_its_environment() {
    let mut f = arch();
    f.as_root = true;
    let said = text(&f);
    assert!(has(&said, "Running as", "root"), "{said}");
    assert!(has(&said, "PATH", "nothing left out"), "{said}");
    assert!(has(&said, "Variables", "nothing removed"), "{said}");

    f.path_left_out = vec!["/tmp/bin".into()];
    f.env_removed = (1..=10).map(|n| format!("LD_{n}")).collect();
    let said = text(&f);
    assert!(has(&said, "PATH", "left out: /tmp/bin"), "{said}");
    // Eight are named and the rest counted, as in the warning of a run.
    assert!(
        has(
            &said,
            "Variables",
            "removed: LD_1, LD_2, LD_3, LD_4, LD_5, LD_6, LD_7, LD_8 and 2 more"
        ),
        "{said}"
    );
    // The document has every one of them.
    let j = parsed(&f);
    assert_eq!(
        j["root_environment"]["variables_removed"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
    assert_eq!(
        j["root_environment"]["path_entries_left_out"][0],
        "/tmp/bin"
    );
}

#[test]
fn test_the_json_is_one_line_of_valid_json_with_the_same_facts() {
    let f = arch();
    assert!(!json(&f, 1).contains('\n'));
    let j = parsed(&f);
    assert_eq!(j["version"], "1.9.0");
    assert_eq!(j["system"]["distro"], "Arch Linux");
    assert_eq!(j["system"]["package_manager"], "pacman");
    assert_eq!(
        j["system"]["aur_helpers"],
        serde_json::json!(["paru", "yay"])
    );
    assert_eq!(j["system"]["root_disk"], "NVMe");
    assert_eq!(j["system"]["read_only_usr"], false);
    assert_eq!(j["system"]["ostree"], false);
    assert!(j["system"]["nix"].is_null());
    assert_eq!(j["run"]["as_root"], false);
    assert_eq!(j["run"]["privilege"], "sudo");
    assert_eq!(j["run"]["executable"], "~/.cargo/bin/oxiclean");
    assert_eq!(j["run"]["updates"]["by"], "oxiclean");
    assert!(j["run"]["updates"]["instead"].is_null());
    assert_eq!(
        j["tools"][0],
        serde_json::json!({"name": "sudo", "status": "found", "path": "/usr/bin/sudo"})
    );
    assert_eq!(
        j["tools"][1],
        serde_json::json!({"name": "doas", "status": "missing", "path": null})
    );
    assert_eq!(
        j["tools"][3],
        serde_json::json!({"name": "flatpak", "status": "path_only", "path": "~/bin/flatpak"})
    );
    assert_eq!(j["places"]["home"], "usable");
    assert_eq!(
        j["places"]["cache"],
        serde_json::json!({"state": "ok", "detail": "~/.cache"})
    );
    assert_eq!(
        j["places"]["moved_caches"],
        serde_json::json!(["UV_CACHE_DIR"])
    );
    assert_eq!(
        (j["schema"].as_u64(), j["status"].as_str()),
        (Some(1), Some("ok"))
    );
    assert_eq!(j["errors"], serde_json::json!([]));
}

// ── The keep list ──

/// What `OXICLEAN_KEEP=value` comes to for a cache directory that holds exactly
/// these entries, below a home directory that `~` stands for.
fn keep_rows_of(value: &str, entries: &[&str]) -> Vec<KeepRow> {
    let home = crate::testdir::TestDir::new("doctor_keep");
    let cache = home.join(".cache");
    for name in entries {
        std::fs::create_dir_all(cache.join(name)).unwrap();
    }
    let at = home.display().to_string();
    keep_for(
        Ok(Some(value.to_string())),
        &CacheBase::Standard(cache),
        Some(&home),
        &|text| tilde(text, Some(&at)),
        &|path| std::fs::symlink_metadata(path).is_ok(),
    )
}

fn said_about(rows: &[KeepRow]) -> Vec<(&str, &str)> {
    rows.iter()
        .map(|row| (row.entry.as_str(), row.status))
        .collect()
}

#[test]
fn test_each_entry_of_the_keep_list_says_what_it_comes_to() {
    let rows = keep_rows_of(
        "mozilla:thumbnails:JetBrains:uv:~/.cache/mozilla/firefox:/etc:~/.cache:~/Documents",
        &["mozilla", "JetBrains", "uv"],
    );
    assert_eq!(
        said_about(&rows),
        [
            ("mozilla", "kept"),
            ("thumbnails", "not_there"),
            ("JetBrains", "kept_anyway"),
            ("uv", "left_to_dev"),
            ("~/.cache/mozilla/firefox", "kept"),
            ("/etc", "outside_cache"),
            ("~/.cache", "whole_cache"),
            ("~/Documents", "outside_cache"),
        ]
    );
}

#[test]
fn test_a_place_inside_an_entry_says_that_all_of_the_entry_is_kept() {
    let rows = keep_rows_of(
        "mozilla/firefox:~/.cache/mozilla/extensions/x:mozilla:JetBrains/Idea:uv/wheels:thumbnails/large",
        &["mozilla", "JetBrains", "uv"],
    );
    let details: Vec<&str> = rows.iter().map(|row| row.detail.as_str()).collect();
    let whole = "keeps all of mozilla: --cache keeps or removes a whole entry";
    assert_eq!(
        details,
        [
            whole,
            whole,
            "kept",
            "--cache never removes JetBrains",
            "--cache leaves uv alone anyway, and --dev still cleans it; --skip uv stops that",
            "no thumbnails in the cache directory",
        ]
    );
}

#[test]
fn test_a_cache_left_to_dev_names_the_tool_that_skip_knows_it_by() {
    let rows = keep_rows_of("pypoetry:ccache", &["pypoetry", "ccache"]);
    let details: Vec<&str> = rows.iter().map(|row| row.detail.as_str()).collect();
    assert_eq!(
        details,
        [
            "--cache leaves pypoetry alone anyway, and --dev still cleans it; \
             --skip poetry stops that",
            "--cache leaves ccache alone anyway, and --dev still cleans it; \
             --skip ccache stops that",
        ]
    );
}

#[test]
fn test_an_entry_that_cannot_be_understood_is_listed_first_with_the_reason() {
    let rows = keep_rows_of("mozilla:../x:~bob/y:.", &["mozilla"]);
    assert_eq!(
        said_about(&rows),
        [
            ("../x", "not_understood"),
            ("~bob/y", "not_understood"),
            (".", "not_understood"),
            ("mozilla", "kept"),
        ]
    );
    assert!(rows[0].detail.contains("..") && rows[1].detail.contains('~'));
    assert!(rows[2].detail.contains("no entry"), "{}", rows[2].detail);
}

#[test]
fn test_a_cache_directory_that_was_moved_is_checked_like_any_other() {
    let home = crate::testdir::TestDir::new("doctor_keep_moved");
    std::fs::create_dir_all(home.join("elsewhere/mozilla")).unwrap();
    let list = keep::List::parse(&[], Some("mozilla:chromium"));
    let rows = keep_rows(
        &list,
        &CacheBase::Relocated(home.join("elsewhere")),
        Some(&home),
        &|text| text.to_string(),
        &|path| std::fs::symlink_metadata(path).is_ok(),
    );
    assert_eq!(
        said_about(&rows),
        [("mozilla", "kept"), ("chromium", "not_there")]
    );
}

#[test]
fn test_without_a_usable_cache_directory_nothing_is_checked() {
    let list = keep::List::parse(&[], Some("mozilla:../x"));
    for base in [
        CacheBase::Unknown,
        CacheBase::Absent(PathBuf::from("/nowhere")),
        CacheBase::Refused("the home directory".into()),
    ] {
        let rows = keep_rows(&list, &base, None, &|text| text.to_string(), &|_| true);
        assert_eq!(
            said_about(&rows),
            [("../x", "not_understood"), ("mozilla", "not_checked")]
        );
    }
}

#[test]
fn test_a_value_that_is_not_text_is_reported_and_an_empty_one_is_nothing() {
    let nowhere = CacheBase::Unknown;
    let rows = keep_for(
        Err("OXICLEAN_KEEP is not valid UTF-8".into()),
        &nowhere,
        None,
        &|text| text.to_string(),
        &|_| true,
    );
    assert_eq!(said_about(&rows), [("OXICLEAN_KEEP", "not_understood")]);
    for value in [None, Some(""), Some("::")] {
        let rows = keep_for(
            Ok(value.map(str::to_string)),
            &nowhere,
            None,
            &|text| text.to_string(),
            &|_| true,
        );
        assert!(rows.is_empty(), "{value:?}");
    }
}

#[test]
fn test_the_keep_list_is_in_the_text_and_in_the_json() {
    let said = text(&arch());
    assert!(
        has(&said, "Keep list", "none set (OXICLEAN_KEEP)"),
        "{said}"
    );
    assert_eq!(parsed(&arch())["places"]["keep"], serde_json::json!([]));

    let mut f = arch();
    f.keep = vec![
        KeepRow {
            entry: "mozilla".into(),
            status: "kept",
            detail: "kept".into(),
        },
        KeepRow {
            entry: "~/.cache/thumbnails/\"large\"".into(),
            status: "not_there",
            detail: "no thumbnails in the cache directory".into(),
        },
    ];
    let said = text(&f);
    assert!(has(&said, "Keep list", "set (OXICLEAN_KEEP)"), "{said}");
    assert!(has(&said, "", "mozilla: kept"), "{said}");
    assert!(
        has(
            &said,
            "",
            "~/.cache/thumbnails/\"large\": no thumbnails in the cache directory"
        ),
        "{said}"
    );
    assert_eq!(
        parsed(&f)["places"]["keep"],
        serde_json::json!([
            {"entry": "mozilla", "status": "kept", "detail": "kept"},
            {
                "entry": "~/.cache/thumbnails/\"large\"",
                "status": "not_there",
                "detail": "no thumbnails in the cache directory"
            }
        ])
    );
}

// ── The skip list ──

fn skip_rows_of(value: &str) -> Vec<SkipRow> {
    skip_for(Ok(Some(value.to_string())), &|text| text.to_string())
}

#[test]
fn test_each_name_of_the_skip_list_says_what_it_comes_to() {
    let rows = skip_rows_of("aur,uv pacakges,trim,dev");
    let said: Vec<(&str, &str, &str)> = rows
        .iter()
        .map(|row| (row.entry.as_str(), row.status, row.detail.as_str()))
        .collect();
    let unknown = "not an operation of --all or a tool of --dev";
    assert_eq!(
        said,
        [
            ("aur", "operation", "left out of --all"),
            ("uv", "dev_tool", "left out of --dev"),
            ("pacakges", "not_understood", unknown),
            ("trim", "not_understood", unknown),
            ("dev", "not_understood", unknown),
        ]
    );
}

#[test]
fn test_a_skip_list_that_is_not_text_is_reported_and_an_empty_one_is_nothing() {
    let rows = skip_for(Err("OXICLEAN_SKIP is not valid UTF-8".into()), &|text| {
        text.to_string()
    });
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].entry, "OXICLEAN_SKIP");
    assert_eq!(rows[0].status, "not_understood");
    for value in [None, Some(""), Some(", ,")] {
        let rows = skip_for(Ok(value.map(str::to_string)), &|text| text.to_string());
        assert!(rows.is_empty(), "{value:?}");
    }
}

#[test]
fn test_a_name_of_the_skip_list_is_written_with_the_home_directory_as_a_tilde() {
    let at = "/home/ann";
    let rows = skip_for(Ok(Some("/home/ann/x,aur".into())), &|text| {
        tilde(text, Some(at))
    });
    assert_eq!(rows[0].entry, "~/x");
    assert_eq!(rows[1].entry, "aur");
}

#[test]
fn test_the_skip_list_is_in_the_text_and_in_the_json() {
    let said = text(&arch());
    assert!(
        has(&said, "Skip list", "none set (OXICLEAN_SKIP)"),
        "{said}"
    );
    assert_eq!(parsed(&arch())["places"]["skip"], serde_json::json!([]));

    let mut f = arch();
    f.skip = skip_rows_of("aur,uv,nope");
    let said = text(&f);
    assert!(has(&said, "Skip list", "set (OXICLEAN_SKIP)"), "{said}");
    assert!(has(&said, "", "aur: left out of --all"), "{said}");
    assert!(has(&said, "", "uv: left out of --dev"), "{said}");
    assert!(
        has(
            &said,
            "",
            "nope: not an operation of --all or a tool of --dev"
        ),
        "{said}"
    );
    assert_eq!(
        parsed(&f)["places"]["skip"],
        serde_json::json!([
            {"entry": "aur", "status": "operation", "detail": "left out of --all"},
            {"entry": "uv", "status": "dev_tool", "detail": "left out of --dev"},
            {
                "entry": "nope",
                "status": "not_understood",
                "detail": "not an operation of --all or a tool of --dev"
            }
        ])
    );
}

#[test]
fn test_a_name_of_the_skip_list_cannot_move_the_cursor_of_the_report() {
    let mut f = arch();
    f.skip = skip_rows_of("a\u{1b}[2Jb");
    let said = text(&f);
    assert!(!said.contains('\u{1b}'), "{said:?}");
    assert!(said.contains("a\\u{1b}[2Jb"), "{said}");
}

#[test]
fn test_an_entry_cannot_move_the_cursor_of_the_report() {
    let mut f = arch();
    f.keep = vec![KeepRow {
        entry: "a\u{1b}[2Jb".into(),
        status: "not_there",
        detail: "no a\u{1b}[2Jb in the cache directory".into(),
    }];
    let said = text(&f);
    assert!(!said.contains('\u{1b}'), "{said:?}");
    assert!(said.contains("a\\u{1b}[2Jb"), "{said}");
}

// ── Which tools ──

#[test]
fn test_the_tools_follow_the_distribution() {
    assert_eq!(
        tools_for(&Distro::Arch, false, false),
        [
            "sudo",
            "doas",
            "pacman",
            "flatpak",
            "snap",
            "journalctl",
            "fstrim"
        ]
    );
    assert_eq!(
        tools_for(&Distro::Unknown, false, false),
        ["sudo", "doas", "flatpak", "snap", "journalctl", "fstrim"]
    );
    assert!(tools_for(&Distro::Debian, false, false).contains(&"apt-get"));
    // The Fedora family goes by `dnf` where it is and `yum` where it is not.
    let fedora = tools_for(&Distro::Fedora, false, false);
    assert!(fedora.contains(&"dnf") && fedora.contains(&"yum"));
    assert!(!fedora.contains(&"rpm-ostree"));
    assert!(tools_for(&Distro::Fedora, true, false).contains(&"rpm-ostree"));
    // Nix next to another distribution brings its own.
    assert!(!tools_for(&Distro::Arch, false, false).contains(&"nix-collect-garbage"));
    assert!(tools_for(&Distro::Arch, false, true).contains(&"nix-collect-garbage"));
}

/// Every tool any machine can have listed.
fn every_listed_tool() -> BTreeSet<&'static str> {
    let mut all = BTreeSet::new();
    for distro in [
        Distro::Arch,
        Distro::Debian,
        Distro::Fedora,
        Distro::Suse,
        Distro::Nix,
        Distro::Void,
        Distro::Alpine,
        Distro::Gentoo,
        Distro::Solus,
        Distro::Clear,
        Distro::Unknown,
    ] {
        for ostree in [false, true] {
            for nix in [false, true] {
                all.extend(tools_for(&distro, ostree, nix));
            }
        }
    }
    all
}

#[test]
fn test_every_tool_the_cleaning_starts_is_in_the_report() {
    // The report is only of use if it lists what a run starts. The names are
    // read from the calls that start a tool, so a tool added to `clean.rs`
    // without a line here fails this test, and so does a line that nothing
    // starts any more.
    const LAUNCHERS: &[&str] = &[
        "sudo",
        "sudo_quiet",
        "sudo_quiet_with_input",
        "run",
        "run_user",
        "run_quiet",
        "run_user_quiet",
        "capture",
        "capture_trusted",
        "capture_checked",
        "list_trusted",
        "which",
        "which_trusted",
    ];
    // Part of every system, and not what a person would look for.
    const NOT_LISTED: &[&str] = &["rm", "find"];
    // Started by the privilege code and not by the cleaning.
    const STARTED_ELSEWHERE: &[&str] = &["sudo", "doas"];

    let source = include_str!("../clean.rs");
    let code = source.split("\n#[cfg(test)]\nmod tests;").next().unwrap();
    let mut started = BTreeSet::new();
    for line in code.lines().filter(|l| !l.trim_start().starts_with("//")) {
        for launcher in LAUNCHERS {
            let call = format!("{launcher}(\"");
            for (at, _) in line.match_indices(&call) {
                if line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let name = line[at + call.len()..].split('"').next().unwrap();
                started.insert(name.to_string());
            }
        }
    }
    // A scan that finds next to nothing would pass for the wrong reason.
    assert!(started.len() >= 15, "found only {started:?}");

    let listed = every_listed_tool();
    for name in &started {
        assert!(
            listed.contains(name.as_str()) || NOT_LISTED.contains(&name.as_str()),
            "clean.rs starts {name}, which the report does not list: add it to tools_for"
        );
    }
    for name in listed {
        assert!(
            STARTED_ELSEWHERE.contains(&name) || code.contains(&format!("\"{name}\"")),
            "the report lists {name}, which clean.rs does not start"
        );
    }
}

#[test]
fn test_every_variable_that_moves_a_cache_is_one_the_resolvers_read() {
    // The list in `dev.rs` is what the report says is set, so it has to name
    // what the resolvers read. Each name is there once as an entry of the
    // list, and has to be somewhere else in the production code as well.
    let source = include_str!("../dev.rs");
    let code = source.split("\n#[cfg(test)]\nmod tests;").next().unwrap();
    for name in dev::MOVABLE_CACHES {
        let quoted = format!("\"{name}\"");
        let mentions = code
            .lines()
            .filter(|line| !line.trim_start().starts_with("//") && line.contains(&quoted))
            .count();
        assert!(
            mentions >= 2,
            "{name} is in MOVABLE_CACHES and no resolver in dev.rs reads it"
        );
    }
}

// ── This machine ──

#[test]
fn test_this_machine_can_be_described() {
    let sys = SystemInfo::detect();
    let f = gather(&sys, &[], &[]);
    assert_eq!(f.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(f.as_root, utils::is_root());
    assert!(f.tools.iter().any(|t| t.name == "journalctl"));
    let said = text(&f);
    assert!(said.contains("OxiClean"), "{said}");
    assert_eq!(parsed(&f)["schema"], 1);
    // Paste-safe: the home directory never appears in full.
    if let Some(home) = utils::home_dir().filter(|h| h.trim_end_matches('/').len() > 1) {
        let home = home.trim_end_matches('/').to_string();
        assert!(!said.contains(&format!("{home}/")), "{said}");
        assert!(!json(&f, 1).contains(&format!("{home}/")));
    }
}
