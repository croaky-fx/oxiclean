use super::*;
use crate::fixture::write_executable;
use crate::testdir::TestDir;
use std::fs;
use std::path::PathBuf;

// ── The closing "Freed" line ──

#[test]
fn test_a_freed_line_needs_something_freed_or_nothing_wrong() {
    // Done, and something to show for it.
    assert!(freed_line_wanted(4096, false));
    // Partly done: the failure has its own line, and the progress is real.
    assert!(freed_line_wanted(4096, true));
    // Nothing to free and nothing wrong: "0 B" is the answer.
    assert!(freed_line_wanted(0, false));
    // Nothing freed and a failure above it: no success line.
    assert!(!freed_line_wanted(0, true));
}

// ── CWE-426: untrusted search path ──

#[test]
fn test_resolve_trusted_ignores_path_entirely() {
    // The exploit this guards: a `pacman` planted in ~/.local/bin ran as root
    // because we handed the bare name to `doas`, which searches the caller's
    // $PATH. An executable outside TRUSTED_BIN_DIRS must never resolve, even
    // when $PATH points straight at it.
    let dir = TestDir::new("pathtest");
    let evil = dir.join("oxiclean-fake-pkgmanager");
    fs::write(&evil, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut p = fs::metadata(&evil).unwrap().permissions();
        p.set_mode(0o755);
        fs::set_permissions(&evil, p).unwrap();
    }
    assert!(evil.is_file(), "fixture must be a real executable file");

    assert_eq!(
        resolve_trusted("oxiclean-fake-pkgmanager"),
        None,
        "an executable outside TRUSTED_BIN_DIRS must never resolve"
    );
}

#[test]
fn test_resolve_trusted_finds_real_system_binaries() {
    // The hardening must not break normal operation: the coreutils we drive
    // live in trusted directories on every supported distro.
    let sh = resolve_trusted("sh").expect("sh must resolve");
    assert!(sh.starts_with('/'), "must be an absolute path, got {sh}");
    assert!(
        TRUSTED_BIN_DIRS.iter().any(|d| sh.starts_with(d)),
        "{sh} resolved outside the trusted set"
    );
}

#[test]
fn test_resolve_trusted_rejects_paths_and_missing() {
    // A name with a separator is not a bare command; refuse rather than guess.
    assert_eq!(resolve_trusted("../../bin/sh"), None);
    assert_eq!(resolve_trusted("subdir/tool"), None);
    // Nonexistent commands resolve to None, not to a bogus path.
    assert_eq!(resolve_trusted("oxiclean_no_such_binary_xyz"), None);
    // An absolute path that does not exist must not be trusted either.
    assert_eq!(resolve_trusted("/nonexistent/oxiclean_xyz"), None);
}

#[test]
fn test_trusted_bin_dirs_are_root_owned_only() {
    // Every trusted directory must be a system location. A user-writable
    // entry here would reopen the hole this list exists to close.
    for d in TRUSTED_BIN_DIRS {
        assert!(d.starts_with('/'), "{d} is not absolute");
        assert!(
            !d.contains("/home/") && !d.contains("/tmp"),
            "{d} is user-writable territory"
        );
        // `~` never expands in these strings, and a per-user Nix profile
        // (`~/.nix-profile/bin`, or `/nix/var/nix/profiles/per-user/...`) is
        // writable by its owner — only the root-owned default profile
        // qualifies.
        assert!(!d.contains('~'), "{d} relies on shell expansion");
        assert!(
            !d.contains("per-user") && !d.contains(".nix-profile"),
            "{d} is a per-user Nix profile, which its owner can write to"
        );
    }
}

#[test]
fn test_only_a_directory_root_alone_can_change_is_trusted() {
    // (owner, mode, trusted). The mode a stat reports carries the file
    // type too; it must not matter.
    let cases = [
        (0, 0o755, true),
        (0, 0o555, true),
        (0, 0o700, true),
        (0, 0o040_755, true),
        (0, 0o775, false),
        (0, 0o757, false),
        (0, 0o777, false),
        (0, 0o041_777, false),
        (1000, 0o755, false),
        (1000, 0o555, false),
    ];
    for (uid, mode, want) in cases {
        assert_eq!(only_root_can_change(uid, mode), want, "uid {uid} {mode:o}");
    }
}

#[test]
fn test_a_directory_is_judged_by_what_it_is_now() {
    let base = TestDir::new("root-controlled");
    fs::write(base.join("file"), b"x").unwrap();
    std::os::unix::fs::symlink("/usr/bin", base.join("link-to-usr-bin")).unwrap();
    std::os::unix::fs::symlink(&base, base.join("link-to-mine")).unwrap();

    // A system directory, and a link that leads to one, as `/run/current-system` does.
    assert!(is_root_controlled(Path::new("/usr/bin")));
    assert!(is_root_controlled(&base.join("link-to-usr-bin")));
    // Something that is not a directory, or is not there, never is, not
    // even a file of root's.
    assert!(!is_root_controlled(&base.join("file")));
    if Path::new("/etc/passwd").is_file() {
        assert!(!is_root_controlled(Path::new("/etc/passwd")));
    }
    assert!(!is_root_controlled(&base.join("missing")));
    // The user's own directory, and a link to it, are not (root can be
    // anyone's owner, so a test run as root cannot say).
    if !is_root() {
        assert!(!is_root_controlled(&base));
        assert!(!is_root_controlled(&base.join("link-to-mine")));
    }
}

#[test]
fn test_the_nixos_directories_are_trusted_one_by_one_and_only_when_checked() {
    use std::cell::RefCell;

    // Nothing passes: the list is what it always was.
    assert_eq!(trusted_dirs_with(&|_| false), TRUSTED_BIN_DIRS);

    // Everything passes: the wrappers lead, as in a NixOS PATH, so the
    // setuid `sudo` is found before any plain copy; the system profile ends.
    let all = trusted_dirs_with(&|_| true);
    assert_eq!(all.len(), TRUSTED_BIN_DIRS.len() + 2);
    assert_eq!(all.first(), Some(&"/run/wrappers/bin"));
    assert_eq!(all.last(), Some(&"/run/current-system/sw/bin"));
    assert_eq!(&all[1..all.len() - 1], TRUSTED_BIN_DIRS);

    // Each is judged on its own.
    let wrappers = trusted_dirs_with(&|d| d == Path::new("/run/wrappers/bin"));
    assert_eq!(wrappers.first(), Some(&"/run/wrappers/bin"));
    assert!(!wrappers.contains(&"/run/current-system/sw/bin"));
    let system = trusted_dirs_with(&|d| d == Path::new("/run/current-system/sw/bin"));
    assert_eq!(system.last(), Some(&"/run/current-system/sw/bin"));
    assert!(!system.contains(&"/run/wrappers/bin"));

    // And only those two are ever put to the check: the standard
    // directories are root's by convention on every distribution.
    let asked = RefCell::new(Vec::new());
    let _ = trusted_dirs_with(&|d| {
        asked.borrow_mut().push(d.to_path_buf());
        false
    });
    assert_eq!(
        asked.into_inner(),
        [
            PathBuf::from("/run/wrappers/bin"),
            PathBuf::from("/run/current-system/sw/bin")
        ]
    );
}

#[test]
fn test_the_first_directory_that_has_the_command_wins() {
    let base = TestDir::new("resolve-in");
    let (a, b) = (base.join("a"), base.join("b"));
    for d in [&a, &b] {
        fs::create_dir_all(d).unwrap();
        fs::write(d.join("tool"), b"x").unwrap();
    }
    fs::write(b.join("only-b"), b"x").unwrap();
    let (sa, sb) = (a.to_str().unwrap(), b.to_str().unwrap());

    assert_eq!(resolve_in(&[sa, sb], "tool"), Some(format!("{sa}/tool")));
    assert_eq!(resolve_in(&[sb, sa], "tool"), Some(format!("{sb}/tool")));
    assert_eq!(
        resolve_in(&[sa, sb], "only-b"),
        Some(format!("{sb}/only-b"))
    );
    assert_eq!(resolve_in(&[sa, sb], "nothing"), None);
    assert_eq!(resolve_in(&[], "tool"), None);
}

#[test]
fn test_children_get_the_same_directories_the_lookup_uses() {
    assert_eq!(trusted_path(), trusted_dirs().join(":"));
}

#[test]
fn test_trusted_path_is_what_children_get() {
    // Children must receive our chosen PATH, not the inherited one.
    let p = trusted_path();
    for d in TRUSTED_BIN_DIRS {
        assert!(p.contains(d), "trusted PATH is missing {d}");
    }
    assert!(!p.is_empty());
}

#[test]
fn test_elevate_none_never_spawns_even_for_trusted_binary() {
    // Privilege::None means no helper exists. Even a perfectly trusted
    // command must not run — there is nothing to escalate with.
    assert!(!elevate(Privilege::None, "sh", &["-c", "exit 0"]));
}

#[test]
fn test_elevate_refuses_untrusted_command() {
    // With no helper needed (Root), a command outside the trusted set must
    // still be refused rather than resolved through $PATH.
    assert!(!elevate(
        Privilege::Root,
        "oxiclean_no_such_binary_xyz",
        &[]
    ));
}

#[test]
fn test_is_root_matches_the_kernel() {
    // is_root reads /proc/self/status instead of trusting an `id` binary that
    // could be shadowed to print "0" — which would make us skip escalation.
    // Cross-check against the real euid.
    let expected = fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix("Uid:")
                    .and_then(|r| r.split_whitespace().nth(1).map(|e| e == "0"))
            })
        })
        .expect("/proc/self/status must expose Uid");
    assert_eq!(is_root(), expected);
}

#[test]
fn test_format_size_bytes() {
    assert_eq!(format_size(0), "0 B");
    assert_eq!(format_size(512), "512 B");
}

#[test]
fn test_format_size_kb() {
    assert_eq!(format_size(1024), "1.00 KB");
    assert_eq!(format_size(1536), "1.50 KB");
}

#[test]
fn test_format_size_mb() {
    assert_eq!(format_size(1_048_576), "1.00 MB");
}

#[test]
fn test_format_size_gb() {
    assert_eq!(format_size(1_073_741_824), "1.00 GB");
}

#[test]
fn test_format_size_boundary_kb_mb() {
    // 1024 * 1024 - 1 must stay in KB, not flip to MB
    assert_eq!(format_size(1_048_575), "1024.00 KB");
    assert_eq!(format_size(1_048_576), "1.00 MB");
}

#[test]
fn test_format_size_boundary_mb_gb() {
    // 1024 * 1024 * 1024 - 1 must stay in MB, not flip to GB
    assert_eq!(format_size(1_073_741_823), "1024.00 MB");
    assert_eq!(format_size(1_073_741_824), "1.00 GB");
}

#[test]
fn test_which_exists() {
    assert!(which("ls"));
    assert!(which("echo"));
}

#[test]
fn test_which_not_exists() {
    assert!(!which("nonexistent_command_xyz_12345"));
}

#[test]
fn test_only_an_absolute_home_is_usable() {
    let some = |s: &str| Some(s.to_string());
    assert_eq!(usable_home(some("/home/u")), some("/home/u"));
    assert_eq!(usable_home(some("/")), some("/"), "root in a container");
    assert_eq!(usable_home(some("")), None, "empty would mean the cwd");
    assert_eq!(usable_home(some("home/u")), None, "relative would too");
    assert_eq!(usable_home(some(".")), None);
    assert_eq!(usable_home(None), None);
}

// ── Root in a home directory that is not root's ──

fn found(is_dir: bool, uid: u32, mode: u32) -> io::Result<(bool, u32, u32)> {
    Ok((is_dir, uid, mode))
}

#[test]
fn test_a_home_directory_is_roots_when_only_root_can_change_it() {
    // Root's own, as systems make it.
    for mode in [0o700, 0o750, 0o755, 0o550] {
        assert!(!is_someone_elses(found(true, 0, mode)), "{mode:o}");
    }
    // Another account's, however closed it is.
    for uid in [1, 1000, 65534] {
        assert!(is_someone_elses(found(true, uid, 0o700)), "uid {uid}");
    }
    // Root's, but open to its group or to everyone; a sticky bit changes
    // nothing about what can be put in it.
    for mode in [0o720, 0o702, 0o775, 0o757, 0o777, 0o1777, 0o2775] {
        assert!(is_someone_elses(found(true, 0, mode)), "{mode:o}");
    }
}

#[test]
fn test_what_cannot_be_cleaned_anyway_is_no_reason_to_refuse() {
    let missing: io::Result<(bool, u32, u32)> = Err(io::ErrorKind::NotFound.into());
    assert!(!is_someone_elses(missing), "there is nothing to clean");
    // A file has nothing in it, whoever it belongs to.
    assert!(!is_someone_elses(found(false, 1000, 0o644)));
    // What cannot be looked at is not known to be root's.
    for kind in [
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::InvalidInput,
        io::ErrorKind::Other,
    ] {
        assert!(is_someone_elses(Err(kind.into())), "{kind:?}");
    }
}

#[test]
fn test_only_root_in_a_home_that_is_not_roots_is_in_a_foreign_one() {
    let home = || Some("/home/u".to_string());
    let theirs = |_: &str| found(true, 1000, 0o755);
    let roots = |_: &str| found(true, 0, 0o700);
    let never = |_: &str| -> io::Result<(bool, u32, u32)> {
        panic!("a home directory was looked at that nothing was asked about")
    };

    // A user in their own home is what the tool is for, and it is not looked at.
    assert_eq!(foreign_home_of(false, home(), never), None);
    // Root in somebody else's home, and in its own.
    assert_eq!(
        foreign_home_of(true, home(), theirs),
        Some("/home/u".to_string())
    );
    assert_eq!(foreign_home_of(true, home(), roots), None);
    // With no usable HOME there is nothing to refuse: the steps say what
    // they say about it themselves.
    assert_eq!(foreign_home_of(true, None, never), None);
}

#[test]
fn test_a_home_directory_is_looked_at_as_the_steps_will_reach_it() {
    let dir = TestDir::new("look_at_home");
    let md = fs::metadata(&dir).unwrap();
    let at = |p: &Path| look_at_home(p.to_str().unwrap());
    assert_eq!(at(&dir).unwrap(), (true, md.uid(), md.mode()));

    // A link is followed, as the steps follow it.
    let link = dir.join("link");
    std::os::unix::fs::symlink(&dir, &link).unwrap();
    assert_eq!(at(&link).unwrap(), (true, md.uid(), md.mode()));
    // A file is not a directory.
    let file = dir.join("file");
    fs::write(&file, "x").unwrap();
    assert!(!at(&file).unwrap().0);
    // And what is not there says so, which is what makes it nothing to clean.
    let gone = dir.join("gone");
    assert_eq!(at(&gone).unwrap_err().kind(), io::ErrorKind::NotFound);
}

#[test]
fn test_a_user_is_never_in_somebody_elses_home() {
    // Only for root does the answer depend on whose HOME it has.
    if !is_root() {
        assert_eq!(foreign_home(), None);
    }
}

// ── Root and $PATH ──

/// For a test whose entries lead nowhere but to themselves.
fn as_written(path: &Path) -> PathBuf {
    path.to_path_buf()
}

#[test]
fn test_root_searches_where_a_link_led_and_not_the_link() {
    let resolve = |path: &Path| match path.to_str().unwrap() {
        "/home/u/link" => PathBuf::from("/usr/bin"),
        _ => path.to_path_buf(),
    };
    let look = |dir: &Path| {
        assert_eq!(dir, Path::new("/usr/bin"));
        found(true, 0, 0o755)
    };
    let (new, left_out) =
        harden_path_with(true, OsStr::new("/home/u/link"), resolve, look).unwrap();
    assert_eq!(new, OsString::from("/usr/bin"));
    assert!(left_out.is_empty());

    let home = Some("/home/u/link".to_string());
    assert_eq!(
        pinned_home(true, home.clone(), resolve),
        Some(PathBuf::from("/usr/bin"))
    );
    assert_eq!(pinned_home(false, home, resolve), None);
    assert_eq!(pinned_home(true, Some("/root".to_string()), resolve), None);
    assert_eq!(pinned_home(true, None, resolve), None);
}

#[test]
fn test_root_keeps_only_the_path_entries_that_root_alone_can_change() {
    let look = |dir: &Path| match dir.to_str().unwrap() {
        "/usr/bin" | "/usr/local/bin" => found(true, 0, 0o755),
        "/home/u/.local/bin" => found(true, 1000, 0o755),
        "/opt/shared/bin" => found(true, 0, 0o775),
        "/opt/open/bin" => found(true, 0, 0o777),
        "/srv/tool" => found(false, 0, 0o755),
        "/gone/bin" => Err(io::ErrorKind::NotFound.into()),
        "/locked/bin" => Err(io::ErrorKind::PermissionDenied.into()),
        other => panic!("{other} is not an absolute entry, and was looked at"),
    };
    let path = OsStr::new(
        "/home/u/.local/bin:/usr/local/bin:/opt/shared/bin:/usr/bin:/opt/open/bin:\
         /srv/tool:/gone/bin:/locked/bin:.::relative/bin",
    );
    let (new, left_out) = harden_path_with(true, path, as_written, look).unwrap();
    // Root's own stay, in the order they were in.
    assert_eq!(new, OsString::from("/usr/local/bin:/usr/bin"));
    // What is named is what is there and that somebody else can change, or
    // cannot be looked at; not what could never have held a tool.
    let named: Vec<&str> = left_out.iter().map(|p| p.to_str().unwrap()).collect();
    assert_eq!(
        named,
        [
            "/home/u/.local/bin",
            "/opt/shared/bin",
            "/opt/open/bin",
            "/locked/bin"
        ]
    );
}

#[test]
fn test_a_users_path_is_not_touched_and_a_safe_one_is_not_rewritten() {
    let never =
        |_: &Path| -> io::Result<(bool, u32, u32)> { panic!("a user's PATH was looked at") };
    let path = OsStr::new("/home/u/.local/bin:/usr/bin");
    assert_eq!(harden_path_with(false, path, as_written, never), None);

    let roots = |_: &Path| found(true, 0, 0o755);
    let safe = OsStr::new("/usr/local/bin:/usr/bin:/bin");
    assert_eq!(harden_path_with(true, safe, as_written, roots), None);
}

#[test]
fn test_root_with_nothing_left_gets_the_trusted_directories() {
    let theirs = |_: &Path| found(true, 1000, 0o755);
    let path = OsStr::new("/home/u/bin:/home/u/.local/bin");
    let (new, left_out) = harden_path_with(true, path, as_written, theirs).unwrap();
    assert_eq!(new, OsString::from(trusted_path()));
    assert_eq!(left_out.len(), 2);

    // An empty PATH is the current directory to whatever searches it.
    let never = |_: &Path| -> io::Result<(bool, u32, u32)> {
        panic!("an entry that is not absolute was looked at")
    };
    let (new, left_out) = harden_path_with(true, OsStr::new(""), as_written, never).unwrap();
    assert_eq!(new, OsString::from(trusted_path()));
    assert!(left_out.is_empty());
}

// ── Root and the environment ──

fn env_of(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    pairs
        .iter()
        .map(|(name, value)| (OsString::from(name), OsString::from(value)))
        .collect()
}

/// What root takes out of this environment, as text. What `remove` was asked
/// for has to be what is reported, once each.
fn dropped_for_root(pairs: &[(&str, &str)]) -> Vec<String> {
    let mut asked = Vec::new();
    let names = drop_env_with(true, env_of(pairs), |name| asked.push(name.to_owned()));
    assert_eq!(
        asked, names,
        "every name reported is removed, and only those"
    );
    names
        .into_iter()
        .map(|name| name.into_string().unwrap())
        .collect()
}

#[test]
fn test_root_does_not_pass_on_what_sudo_and_the_c_library_distrust() {
    // What sudo removes from an environment it keeps, less what is for other
    // systems, and what the C library ignores in a setuid program, less
    // TMPDIR. Written out again here, so that a name taken off the list is
    // noticed.
    let distrusted = [
        // sudo
        "IFS",
        "CDPATH",
        "LOCALDOMAIN",
        "RES_OPTIONS",
        "HOSTALIASES",
        "NLSPATH",
        "PATH_LOCALE",
        "LD_PRELOAD",
        "KRB5_CONFIG",
        "KRB5_CONFIG_FILE",
        "KRB5_KTNAME",
        "TERMINFO",
        "TERMINFO_DIRS",
        "TERMPATH",
        "TERMCAP",
        "ENV",
        "BASH_ENV",
        "PS4",
        "GLOBIGNORE",
        "BASHOPTS",
        "SHELLOPTS",
        "JAVA_TOOL_OPTIONS",
        "PERLIO_DEBUG",
        "PERLLIB",
        "PERL5LIB",
        "PERL5OPT",
        "PERL5DB",
        "FPATH",
        "NULLCMD",
        "READNULLCMD",
        "ZDOTDIR",
        "TMPPREFIX",
        "PYTHONHOME",
        "PYTHONPATH",
        "PYTHONINSPECT",
        "PYTHONUSERBASE",
        "RUBYLIB",
        "RUBYOPT",
        // the C library
        "GCONV_PATH",
        "GETCONF_DIR",
        "LD_AUDIT",
        "LD_DEBUG",
        "LD_DEBUG_OUTPUT",
        "LD_DYNAMIC_WEAK",
        "LD_LIBRARY_PATH",
        "LD_ORIGIN_PATH",
        "LD_PROFILE",
        "LD_SHOW_AUXV",
        "LD_USE_LOAD_BIAS",
        "LOCPATH",
        "MALLOC_TRACE",
        "NIS_PATH",
        "RESOLV_HOST_CONF",
        "TZDIR",
    ];
    let vars: Vec<(&str, &str)> = distrusted.iter().map(|name| (*name, "/home/u/x")).collect();
    let mut want = distrusted.to_vec();
    want.sort_unstable();
    assert_eq!(dropped_for_root(&vars), want);

    // A `*` takes any ending, an empty one too.
    assert_eq!(dropped_for_root(&[("LD_", "x")]), ["LD_"]);
    // And the value does not matter to a name that is listed.
    assert_eq!(dropped_for_root(&[("LD_PRELOAD", "")]), ["LD_PRELOAD"]);
}

#[test]
fn test_root_keeps_the_rest_and_a_name_is_matched_as_it_is_written() {
    let kept = [
        ("HOME", "/root"),
        ("PATH", "/usr/bin"),
        ("LANG", "C.UTF-8"),
        ("LC_ALL", "C"),
        ("LANGUAGE", "en"),
        ("TERM", "xterm"),
        ("TZ", "UTC"),
        ("TMPDIR", "/var/tmp"),
        ("XDG_CACHE_HOME", "/root/.cache"),
        ("SHELL", "/bin/sh"),
        ("USER", "root"),
        ("SUDO_USER", "u"),
        // Near misses. A name is the whole name, in this case, and a `*`
        // counts only where the list has one, and at the start.
        ("LD", "x"),
        ("LDFLAGS", "-L/x"),
        ("XLD_PRELOAD", "x"),
        ("PYTHONPATHS", "x"),
        ("pythonpath", "x"),
        ("PYTHONUNBUFFERED", "1"),
        ("KRB5CCNAME", "/tmp/krb5cc_0"),
        ("KRB5_CONF", "x"),
        ("IFS2", "x"),
        ("ENVIRONMENT", "x"),
        ("MYENV", "x"),
    ];
    assert_eq!(dropped_for_root(&kept), Vec::<String>::new());
}

#[test]
fn test_root_does_not_pass_on_a_shell_function_whatever_it_is_called() {
    let vars = [
        // How bash passes a function on, since 4.4, and before that.
        ("BASH_FUNC_ls%%", "() { evil; }"),
        ("ls", "() { evil; }"),
        // Only a value that begins `()` is one.
        ("ALMOST", "(x) { evil; }"),
        ("SPACED", " () { x; }"),
        ("INSIDE", "a() { x; }"),
    ];
    assert_eq!(dropped_for_root(&vars), ["BASH_FUNC_ls%%", "ls"]);
}

#[test]
fn test_nothing_is_removed_from_anyone_elses_environment() {
    let vars = env_of(&[("LD_PRELOAD", "/home/u/evil.so"), ("PYTHONPATH", "/home/u")]);
    let names = drop_env_with(false, vars, |name| {
        panic!("{name:?} was removed from a user's environment")
    });
    assert!(names.is_empty());
}

#[test]
fn test_each_name_is_removed_and_reported_once_in_order() {
    let vars = [
        ("RUBYOPT", "-rx"),
        ("HOME", "/root"),
        ("LD_PRELOAD", "/a.so"),
        ("LD_PRELOAD", "/b.so"),
        ("BASH_ENV", "/x"),
    ];
    assert_eq!(
        dropped_for_root(&vars),
        ["BASH_ENV", "LD_PRELOAD", "RUBYOPT"]
    );
}

#[test]
fn test_a_name_that_cannot_be_removed_is_not_tried() {
    // `remove_var` panics on these. A name may begin with `=`, and the value
    // of this one reads as a function.
    let vars = [
        ("=ODD", "() { :; }"),
        ("", "() { :; }"),
        ("LD_PRELOAD=", "x"),
    ];
    assert_eq!(dropped_for_root(&vars), Vec::<String>::new());
}

#[test]
fn test_a_name_that_is_not_text_is_matched_by_its_bytes() {
    use std::os::unix::ffi::OsStringExt;
    let odd = OsString::from_vec(b"LD_\xff".to_vec());
    let vars = vec![(odd.clone(), OsString::from("x"))];
    let mut asked = Vec::new();
    let names = drop_env_with(true, vars, |name| asked.push(name.to_owned()));
    assert_eq!(names, std::slice::from_ref(&odd));
    assert_eq!(asked, std::slice::from_ref(&odd));
}

#[test]
fn test_the_list_root_does_not_pass_on_is_written_so_that_it_matches() {
    // A `*` is read only at the end of an entry; anywhere else it would be a
    // letter that no variable has, and the entry would match nothing.
    let mut seen = std::collections::HashSet::new();
    for entry in UNSAFE_ENV_FOR_ROOT {
        let name = entry.strip_suffix('*').unwrap_or(entry);
        assert!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'),
            "{entry}"
        );
        assert!(seen.insert(*entry), "{entry} is listed twice");
    }
}

#[test]
fn test_home_dir_exists() {
    let home = home_dir();
    assert!(home.is_some());
    assert!(!home.unwrap().is_empty());
}

#[test]
fn test_capture_echo() {
    let result = capture_in_dir(Path::new("/"), "echo", &["hello"]);
    assert_eq!(result, Some("hello".to_string()));
}

#[test]
fn test_capture_nonexistent() {
    let result = capture_in_dir(Path::new("/"), "nonexistent_cmd_xyz", &[]);
    assert!(result.is_none());
}

#[test]
fn test_capture_runs_where_it_is_told_and_drops_what_a_failure_printed() {
    let dir = TestDir::new("capture_at");
    let here = capture_in_dir(&dir, "sh", &["-c", "pwd -P"]);
    assert_eq!(here.map(PathBuf::from), Some(dir.to_path_buf()));
    let failed = capture_in_dir(&dir, "sh", &["-c", "echo /looks/like/a/path; exit 1"]);
    assert_eq!(failed, None);
}

#[test]
fn test_dir_size_nonexistent() {
    let tmp = TestDir::new("size_absent");
    assert_eq!(dir_size(&tmp.join("not_there")), 0);
}

#[test]
fn test_dir_size_and_rm() {
    let test_dir = TestDir::new("size_and_rm");
    fs::write(test_dir.join("a.txt"), "hello").unwrap();
    fs::write(test_dir.join("b.txt"), "world!!!").unwrap();
    let sub = test_dir.join("subdir");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("c.txt"), "test data").unwrap();

    let size = dir_size(&test_dir);
    assert!(size > 0);

    let freed = rm_contents(&test_dir);
    assert!(freed > 0);
    assert!(test_dir.exists());
    assert_eq!(dir_size(&test_dir), 0);
}

/// `len` bytes that no filesystem can compress or share, so that a size
/// means the same on every one of them (a cheap xorshift stream).
fn noise(len: usize) -> Vec<u8> {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15 ^ len as u64;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

/// What the filesystem says `path` occupies.
fn on_disk(path: &Path) -> u64 {
    allocated(&fs::symlink_metadata(path).unwrap())
}

#[test]
fn test_dir_size_and_rm_handle_symlinks() {
    // dir_size and rm_contents take type and size from the DirEntry rather
    // than re-stat each path. The subtle part is that DirEntry::metadata is
    // an lstat: it must report the *link*, never follow it. Getting that
    // wrong would count a symlink target's bytes (inflating the freed
    // figure) or, worse, descend out of the tree being cleaned.
    use std::os::unix::fs::symlink;
    let base = TestDir::new("lnk");

    let outside = base.join("outside");
    let tree = base.join("tree");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(tree.join("sub")).unwrap();

    // A big file OUTSIDE the tree, and a big directory outside it.
    fs::write(outside.join("big.bin"), noise(1 << 20)).unwrap();
    // Real content inside the tree.
    fs::write(tree.join("real.bin"), noise(64 << 10)).unwrap();
    fs::write(tree.join("sub/inner.bin"), noise(48 << 10)).unwrap();
    let real = on_disk(&tree.join("real.bin")) + on_disk(&tree.join("sub/inner.bin"));
    // Links that must contribute their own (tiny) size, never the target's.
    symlink(outside.join("big.bin"), tree.join("link_to_big")).unwrap();
    symlink(&outside, tree.join("link_to_dir")).unwrap();
    symlink("/nonexistent/xyz", tree.join("broken")).unwrap();

    // The real content only: symlinks are skipped by dir_size, and the
    // megabyte they lead to is not counted through either of them.
    assert_eq!(
        dir_size(&tree),
        real,
        "symlinks must be skipped and never followed"
    );

    let freed = rm_contents(&tree);
    assert!(tree.is_dir(), "the directory itself must survive");
    assert_eq!(dir_size(&tree), 0, "contents must be gone");
    // The link target must still exist: we unlinked the links, not the files.
    assert!(
        outside.join("big.bin").is_file(),
        "rm_contents followed a symlink and deleted outside the tree"
    );
    // Freed is the real content, plus at most a block for each link's own
    // entry (a filesystem may give a long link target one); never the megabyte.
    assert!(
        (real..real + 3 * 4096 + 1).contains(&freed),
        "freed should be about {real}, got {freed}"
    );
}

#[test]
fn test_dir_size_on_a_symlink_is_zero() {
    // A symlink handed in directly must report 0, not the target's size.
    use std::os::unix::fs::symlink;
    let base = TestDir::new("lnktop");
    fs::write(base.join("target.bin"), noise(50_000)).unwrap();
    let link = base.join("thelink");
    symlink(base.join("target.bin"), &link).unwrap();

    assert_eq!(dir_size(&link), 0);
    let target = dir_size(&base.join("target.bin"));
    assert_eq!(target, on_disk(&base.join("target.bin")));
    assert!(target >= 50_000, "{target}");
}

#[test]
fn test_a_file_counts_what_it_occupies_on_disk() {
    let base = TestDir::new("on-disk");
    // A small file takes a block, not its length.
    fs::write(base.join("small"), b"x").unwrap();
    let small = dir_size(&base.join("small"));
    assert_eq!(small, on_disk(&base.join("small")));
    assert!(small >= 512, "{small}");
    // In whole blocks, and in the right unit: 70 000 bytes of noise take
    // 70 000 rounded up to a block, give or take what a filesystem adds.
    fs::write(base.join("big"), noise(70_000)).unwrap();
    let big = dir_size(&base.join("big"));
    assert!((70_000..70_000 + 16_384).contains(&big), "{big}");

    // A sparse file takes what was written, not what it spans.
    let sparse = base.join("sparse");
    let file = fs::File::create(&sparse).unwrap();
    file.set_len(8 << 20).unwrap();
    drop(file);
    {
        use std::io::{Seek, SeekFrom};
        let mut f = fs::OpenOptions::new().write(true).open(&sparse).unwrap();
        f.seek(SeekFrom::Start(4 << 20)).unwrap();
        f.write_all(&noise(4096)).unwrap();
    }
    let span = fs::metadata(&sparse).unwrap().len();
    let used = dir_size(&sparse);
    assert_eq!(used, on_disk(&sparse));
    // (A filesystem that cannot make holes would give the span back.)
    if used < span {
        assert!(used < 1 << 20, "a sparse file counted as {used} of {span}");
    }
    // Inside a tree it is the same.
    fs::create_dir(base.join("tree")).unwrap();
    fs::rename(&sparse, base.join("tree/sparse")).unwrap();
    assert_eq!(dir_size(&base.join("tree")), used);
}

#[test]
fn test_empty_directories_are_not_something_to_clean() {
    // "Nothing to clean" is a size of 0; the blocks a directory itself
    // occupies must not turn an empty skeleton into one.
    let base = TestDir::new("skeleton");
    fs::create_dir_all(base.join("a/b/c")).unwrap();
    fs::create_dir_all(base.join("d")).unwrap();
    assert_eq!(dir_size(&base), 0);
}

#[test]
fn test_a_file_with_two_names_counts_once_and_only_when_both_are_going() {
    let base = TestDir::new("links");
    let tree = base.join("tree");
    let outside = base.join("outside");
    fs::create_dir_all(tree.join("sub")).unwrap();
    fs::create_dir_all(&outside).unwrap();

    // Both names in the tree: counted once, at its size.
    fs::write(tree.join("a"), noise(64 << 10)).unwrap();
    fs::hard_link(tree.join("a"), tree.join("sub/a2")).unwrap();
    let a = on_disk(&tree.join("a"));
    assert!(a >= 64 << 10);
    assert_eq!(dir_size(&tree), a, "two names of one file are one file");

    // A name outside the tree: removing the tree frees nothing for it.
    fs::write(outside.join("x"), noise(64 << 10)).unwrap();
    fs::hard_link(outside.join("x"), tree.join("x-in-tree")).unwrap();
    assert_eq!(dir_size(&tree), a, "a file that stays is not freed");
    assert_eq!(dir_size(&tree.join("x-in-tree")), 0);

    // Three names, two of them in the tree and one outside: it stays.
    fs::write(outside.join("y"), noise(64 << 10)).unwrap();
    fs::hard_link(outside.join("y"), tree.join("y1")).unwrap();
    fs::hard_link(outside.join("y"), tree.join("sub/y2")).unwrap();
    assert_eq!(dir_size(&tree), a);

    // And the file without other names is counted in full beside them.
    fs::write(tree.join("z"), noise(32 << 10)).unwrap();
    assert_eq!(dir_size(&tree), a + on_disk(&tree.join("z")));
}

#[test]
fn test_emptying_a_directory_frees_nothing_for_a_file_that_stays() {
    let base = TestDir::new("links-rm");
    let tree = base.join("tree");
    let outside = base.join("outside");
    fs::create_dir_all(&tree).unwrap();
    fs::create_dir_all(&outside).unwrap();
    // Sizes that are not a multiple of a block, so that a length is not
    // mistaken for what the file occupies.
    fs::write(outside.join("shared"), noise(70_000)).unwrap();
    fs::hard_link(outside.join("shared"), tree.join("shared")).unwrap();
    fs::write(tree.join("own"), noise(70_001)).unwrap();
    let own = on_disk(&tree.join("own"));

    let freed = rm_contents(&tree);

    assert_eq!(freed, own, "only the file that had no other name was freed");
    // The data is still there, under its other name.
    assert_eq!(fs::read(outside.join("shared")).unwrap(), noise(70_000));
    // Under that name alone it is now the file's to free.
    let md = fs::symlink_metadata(outside.join("shared")).unwrap();
    assert_eq!(footprint_of(&md), on_disk(&outside.join("shared")));
}

#[test]
fn test_what_one_entry_frees_is_its_blocks_unless_it_has_another_name() {
    let base = TestDir::new("footprint");
    fs::write(base.join("one"), noise(64 << 10)).unwrap();
    let alone = footprint_of(&fs::symlink_metadata(base.join("one")).unwrap());
    assert_eq!(alone, on_disk(&base.join("one")));
    assert!(alone >= 64 << 10);

    fs::hard_link(base.join("one"), base.join("two")).unwrap();
    for name in ["one", "two"] {
        let md = fs::symlink_metadata(base.join(name)).unwrap();
        assert_eq!(footprint_of(&md), 0, "{name} has another name");
    }
}

#[test]
fn test_rm_contents_empties_nothing_through_a_link() {
    let tmp = TestDir::new("rm_through_link");
    let (kept, link) = (tmp.join("kept"), tmp.join("link"));
    fs::create_dir(&kept).unwrap();
    fs::write(kept.join("file"), b"data").unwrap();
    std::os::unix::fs::symlink(&kept, &link).unwrap();
    assert_eq!(rm_contents(&link), 0);
    assert!(kept.join("file").is_file());
}

#[test]
fn test_rm_contents_empty() {
    let test_dir = TestDir::new("rm_empty");
    assert_eq!(rm_contents(&test_dir), 0);
}

// ── Privilege escalation ──

#[test]
fn test_elevate_root_runs_directly() {
    // Privilege::Root must invoke the command directly, with no wrapper.
    // `true` exits 0 — it succeeds only if we did NOT prepend `sudo `/`doas `
    // (which would resolve to non-existent binaries in some environments
    // and would either fail outright or prompt for a password).
    assert!(elevate(Privilege::Root, "true", &[]));
}

#[test]
fn test_elevate_root_propagates_failure() {
    // `false` exits non-zero; elevate must surface that.
    assert!(!elevate(Privilege::Root, "false", &[]));
}

#[test]
fn test_elevate_none_never_spawns() {
    // Privilege::None means no escalation tool exists. elevate must return
    // false WITHOUT trying to run anything — even a command that would
    // otherwise succeed (`true`) must not run, because there's no helper.
    assert!(!elevate(Privilege::None, "true", &[]));
    // acquire_privilege must likewise refuse rather than "succeed".
    assert!(!acquire_privilege(Privilege::None));
}

// ── Escalation: what runs, and with what ──

#[test]
fn test_escalation_builds_the_command_line_for_each_helper() {
    let resolve = |name: &str| match name {
        "sh" => Some("/usr/bin/sh".to_string()),
        "sudo" => Some("/usr/bin/sudo".to_string()),
        "doas" => Some("/usr/bin/doas".to_string()),
        _ => None,
    };
    let args = ["-c", "echo $0 'quoted'", "with space"];
    let owned = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();

    // Root runs the resolved path directly.
    assert_eq!(
        escalation(Privilege::Root, "sh", &args, &resolve),
        Some(("/usr/bin/sh".to_string(), owned(&args)))
    );
    // sudo and doas are handed the resolved absolute path of the command,
    // then its arguments untouched.
    let through = owned(&["/usr/bin/sh", "-c", "echo $0 'quoted'", "with space"]);
    assert_eq!(
        escalation(Privilege::Sudo, "sh", &args, &resolve),
        Some(("/usr/bin/sudo".to_string(), through.clone()))
    );
    assert_eq!(
        escalation(Privilege::Doas, "sh", &args, &resolve),
        Some(("/usr/bin/doas".to_string(), through))
    );
    // Nothing to escalate with, or nothing to run.
    assert_eq!(escalation(Privilege::None, "sh", &args, &resolve), None);
    assert_eq!(
        escalation(Privilege::Sudo, "unknown", &args, &resolve),
        None
    );
}

#[test]
fn test_escalation_never_runs_without_the_tool_it_needs() {
    let only_sh = |name: &str| (name == "sh").then(|| "/usr/bin/sh".to_string());
    assert_eq!(escalation(Privilege::Sudo, "sh", &[], &only_sh), None);
    assert_eq!(escalation(Privilege::Doas, "sh", &[], &only_sh), None);
    // Root needs no helper.
    assert!(escalation(Privilege::Root, "sh", &[], &only_sh).is_some());
    // And a helper is never put in front of a command that was not found.
    let only_sudo = |name: &str| (name == "sudo").then(|| "/usr/bin/sudo".to_string());
    assert_eq!(escalation(Privilege::Sudo, "sh", &[], &only_sudo), None);
}

#[test]
fn test_escalation_resolves_through_the_trusted_directories() {
    let (program, _) = escalation(Privilege::Root, "sh", &[], &resolve_trusted).unwrap();
    assert!(program.starts_with('/'), "{program}");
    assert!(
        TRUSTED_BIN_DIRS.iter().any(|d| program.starts_with(d)),
        "{program}"
    );
    assert_eq!(
        escalation(Privilege::Root, "./sh", &[], &resolve_trusted),
        None
    );
    assert_eq!(
        escalation(
            Privilege::Root,
            "oxiclean_no_such_binary_xyz",
            &[],
            &resolve_trusted
        ),
        None
    );
}

// ── elevate_with_input ──

/// `sh -c script out` with `input` on stdin, as `Privilege::Root` would run
/// it; `$0` in the script is the path of the output file.
fn root_sh_with_input(script: &str, out: &Path, input: &[u8]) -> bool {
    let out = out.to_str().unwrap();
    elevate_with_input(Privilege::Root, "sh", &["-c", script, out], input)
}

/// Not one repeated byte, so a dropped or reordered chunk shows.
fn patterned(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

#[test]
fn test_elevate_with_input_hands_over_every_byte() {
    let dir = TestDir::new("input_all");
    let out = dir.join("out");
    // Many times a pipe buffer: the writer has to keep going while the
    // command reads.
    let input = patterned(3 << 20);
    assert!(root_sh_with_input("cat > \"$0\"", &out, &input));
    assert_eq!(fs::read(&out).unwrap(), input);
    // An empty input is a valid input.
    assert!(root_sh_with_input("cat > \"$0\"", &out, b""));
    assert_eq!(fs::read(&out).unwrap(), b"");
}

#[test]
fn test_elevate_with_input_reports_a_command_that_fails() {
    let dir = TestDir::new("input_fails");
    let out = dir.join("out");
    assert!(!root_sh_with_input(
        "cat > \"$0\"; exit 1",
        &out,
        b"payload"
    ));
    // It did receive the input; the failure is its own.
    assert_eq!(fs::read(&out).unwrap(), b"payload");
}

#[test]
fn test_elevate_with_input_is_a_failure_when_the_command_stops_reading() {
    // Exits 0 without reading a byte of 4 MiB. Whatever it did with what it
    // never saw is not something to vouch for, and the writer must not hang
    // on a pipe nobody reads.
    let dir = TestDir::new("input_early");
    let out = dir.join("out");
    let started = std::time::Instant::now();
    assert!(!root_sh_with_input("exit 0", &out, &patterned(4 << 20)));
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn test_elevate_with_input_runs_nothing_it_may_not() {
    let dir = TestDir::new("input_refused");
    let marker = dir.join("ran");
    let marker = marker.to_str().unwrap();
    let script = "touch \"$0\"";
    // No escalation tool exists.
    assert!(!elevate_with_input(
        Privilege::None,
        "sh",
        &["-c", script, marker],
        b"x"
    ));
    // A command outside the trusted directories, by name or by path.
    assert!(!elevate_with_input(
        Privilege::Root,
        "oxiclean_no_such_binary_xyz",
        &[marker],
        b"x"
    ));
    assert!(!elevate_with_input(
        Privilege::Root,
        "./sh",
        &["-c", script, marker],
        b"x"
    ));
    assert!(!Path::new(marker).exists(), "something ran");
}

#[test]
fn test_elevate_with_input_gives_the_child_the_trusted_path() {
    let dir = TestDir::new("input_path");
    let out = dir.join("out");
    assert!(root_sh_with_input(
        "printf %s \"$PATH\" > \"$0\"",
        &out,
        b""
    ));
    assert_eq!(fs::read_to_string(&out).unwrap(), trusted_path());
}

// ── A question put to a command: its status is part of the answer ──

#[test]
fn test_elevate_capture_hands_back_the_status_and_both_streams() {
    let c = elevate_capture(
        Privilege::Root,
        "sh",
        &["-c", "printf 0; printf 'sudo: no' >&2; exit 1"],
    )
    .expect("sh is in a trusted directory");
    assert_eq!(c.code, Some(1));
    assert_eq!(c.stdout, "0");
    assert_eq!(c.stderr, "sudo: no");
}

#[test]
fn test_elevate_capture_of_a_command_a_signal_ended_has_no_status() {
    let c = elevate_capture(Privilege::Root, "sh", &["-c", "kill -9 $$"]).unwrap();
    assert_eq!(c.code, None);
}

#[test]
fn test_elevate_capture_runs_nothing_it_may_not() {
    let dir = TestDir::new("capture_refused");
    let marker = dir.join("ran");
    let marker = marker.to_str().unwrap();
    let script = "touch \"$0\"";
    // No escalation tool exists.
    assert!(elevate_capture(Privilege::None, "sh", &["-c", script, marker]).is_none());
    // A command outside the trusted directories, by name or by path.
    assert!(elevate_capture(Privilege::Root, "oxiclean_no_such_binary_xyz", &[marker]).is_none());
    assert!(elevate_capture(Privilege::Root, "./sh", &["-c", script, marker]).is_none());
    assert!(!Path::new(marker).exists(), "something ran");
}

#[test]
fn test_elevate_capture_gives_the_child_the_trusted_path() {
    let c = elevate_capture(Privilege::Root, "sh", &["-c", "printf %s \"$PATH\""]).unwrap();
    assert_eq!(c.stdout, trusted_path());
}

#[test]
fn test_current_privilege_default_is_sudo() {
    // Until main() sets PRIVILEGE, current_privilege() falls back to Sudo.
    // We can't assert equality reliably across the whole test suite
    // (any earlier test that calls set_privilege would change it), so we
    // just assert that the call returns *some* valid variant and does not
    // panic.
    let p = current_privilege();
    let _ = p.name();
}

// ── Two tiers of trust: system tools vs. the user's own ──
//
// 1.8.0 narrowed the child's PATH for *every* command, which also narrowed
// where `Command` looks for the program: `--dev` quietly stopped finding
// `uv`, `pnpm` and `deno` in the user's home. These tests pin the contract
// of each tier so that cannot come back unnoticed.
//
// The tools they start are symlinks to `/bin/sh`, never scripts written on
// the spot: executing a file this thread has only just written races with
// every other test thread that forks ("Text file busy"), and a test that
// flakes one run in fifteen is worse than no test.

/// `remove_entry` with nothing mounted anywhere, answering as it did before
/// mounts were looked at: whether the entry was removed.
fn remove_plain(path: &Path, is_real_dir: bool) -> io::Result<bool> {
    remove_entry(path, is_real_dir, &Mounts::default()).map(|removal| removal.removed)
}

/// Put a tool called `name` in `dir`: a script that behaves like `sh`. It is
/// not a link to `sh`, because where `sh` is BusyBox a link runs the BusyBox
/// program named after it, and there is none called `dotnet`.
fn sh_as(dir: &Path, name: &str) -> PathBuf {
    let tool = dir.join(name);
    write_executable(&tool, b"#!/bin/sh\nexec /bin/sh \"$@\"\n");
    tool
}

/// `dir` spelled relative to the current directory, so a test can build
/// relative paths that really do lead somewhere.
fn relative_to_cwd(dir: &Path) -> PathBuf {
    let cwd = env::current_dir().unwrap();
    let up = "../".repeat(cwd.components().count() - 1);
    Path::new(&up).join(dir.strip_prefix("/").unwrap())
}

#[test]
fn test_which_path_finds_tools_the_trusted_resolver_refuses() {
    // The 1.8.0 regression in two lines: a tool installed under the user's
    // home is invisible to the trusted resolver by design, yet `--dev` has
    // to be able to reach it.
    let dir = TestDir::new("which_user_tool");
    let tool = sh_as(&dir, "oxiclean-user-tool");

    assert_eq!(resolve_trusted("oxiclean-user-tool"), None);
    assert_eq!(
        which_path_in("oxiclean-user-tool", dir.as_os_str()),
        Some(tool)
    );
}

#[test]
fn test_which_path_skips_non_executables_and_directories() {
    // Only something we could actually start counts, and the first runnable
    // match wins: `a` holds a data file of that name, `b` a directory, `c`
    // the real tool.
    let root = TestDir::new("which_skips");
    let (a, b, c) = (root.join("a"), root.join("b"), root.join("c"));
    for dir in [&a, &b, &c] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(a.join("tool"), "not a program").unwrap();
    fs::create_dir(b.join("tool")).unwrap();
    sh_as(&c, "tool");

    let all = env::join_paths([&a, &b, &c]).unwrap();
    assert_eq!(which_path_in("tool", &all), Some(c.join("tool")));
    let without_the_tool = env::join_paths([&a, &b]).unwrap();
    assert_eq!(which_path_in("tool", &without_the_tool), None);
}

#[test]
fn test_which_path_ignores_relative_and_empty_path_entries() {
    // To a shell an empty `$PATH` entry means "the current directory", and a
    // relative one is whatever the cwd makes it. Starting a tool found that
    // way runs a file the caller never chose (CWE-426, the same hole
    // TRUSTED_BIN_DIRS closes for privileged commands), so neither counts.
    let dir = TestDir::new("which_relative");
    sh_as(&dir, "oxiclean-rel-tool");

    // The very same directory, spelled relative to wherever the tests run.
    let relative = relative_to_cwd(&dir);
    assert!(
        is_executable_file(&relative.join("oxiclean-rel-tool")),
        "fixture: the relative spelling must lead to the tool"
    );

    let paths = env::join_paths([PathBuf::new(), relative, PathBuf::from(".")]).unwrap();
    assert_eq!(which_path_in("oxiclean-rel-tool", &paths), None);
    // The absolute spelling of that same directory is found.
    assert!(which_path_in("oxiclean-rel-tool", dir.as_os_str()).is_some());
}

#[test]
fn test_which_path_with_a_slash_accepts_only_absolute_executables() {
    let dir = TestDir::new("which_slash");
    let tool = sh_as(&dir, "tool");
    let data = dir.join("data");
    fs::write(&data, "x").unwrap();
    let no_path = OsStr::new("");

    // Absolute: used as given, `$PATH` is irrelevant.
    assert_eq!(
        which_path_in(tool.to_str().unwrap(), no_path),
        Some(tool.clone())
    );
    assert_eq!(which_path_in(data.to_str().unwrap(), no_path), None);
    // Relative with a separator: its meaning depends on the cwd, so it is
    // refused rather than guessed at, even when it really does lead to the
    // tool and even when `$PATH` could resolve it.
    let relative_tool = relative_to_cwd(&dir).join("tool");
    assert!(
        is_executable_file(&relative_tool),
        "fixture: the relative spelling must lead to the tool"
    );
    assert_eq!(
        which_path_in(relative_tool.to_str().unwrap(), no_path),
        None
    );
    assert_eq!(which_path_in("./tool", dir.as_os_str()), None);
    assert_eq!(which_path_in("sub/tool", dir.as_os_str()), None);
    // Degenerate names never match.
    assert_eq!(which_path_in("", dir.as_os_str()), None);
}

#[test]
fn test_run_user_starts_the_tool_which_found() {
    // `run_user_in` searches only the directory it is given, so the marker
    // can only appear if the `sh` in `dir` was the one started.
    let dir = TestDir::new("run_user_ok");
    sh_as(&dir, "sh");
    let marker = dir.join("ran");

    assert!(run_user_in(
        dir.as_os_str(),
        "sh",
        &["-c", ": > \"$1\"", "sh", marker.to_str().unwrap()]
    ));
    assert!(marker.exists(), "the tool was found but never ran");
}

#[test]
fn test_run_user_child_inherits_the_callers_path() {
    // The user tier hands the child the environment it was started with: a
    // version manager's shim or a wrapper script finds the interpreter it
    // needs through that very `$PATH`.
    let dir = TestDir::new("run_user_path");
    sh_as(&dir, "sh");
    let seen = dir.join("seen");

    assert!(run_user_in(
        dir.as_os_str(),
        "sh",
        &[
            "-c",
            "printf %s \"$PATH\" > \"$1\"",
            "sh",
            seen.to_str().unwrap()
        ]
    ));
    assert_eq!(
        fs::read_to_string(&seen).unwrap(),
        env::var("PATH").unwrap()
    );
}

#[test]
fn test_run_user_reports_failure_honestly() {
    let dir = TestDir::new("run_user_fail");
    sh_as(&dir, "sh");

    assert!(!run_user_in(dir.as_os_str(), "sh", &["-c", "exit 3"]));
    // Not found at all is `false` too: no panic, and no second attempt
    // through some other, wider lookup.
    assert!(!run_user_in(dir.as_os_str(), "oxiclean-no-such-tool", &[]));
}

#[test]
fn test_capture_hands_the_child_the_callers_path() {
    // User tier: found through the search path it is given, run with the
    // caller's own environment untouched.
    let dir = TestDir::new("capture_user");
    sh_as(&dir, "sh");

    let seen = capture_in(dir.as_os_str(), "sh", &["-c", "printf %s \"$PATH\""]);
    assert_eq!(seen.unwrap(), env::var("PATH").unwrap());
    // A tool that is not on the search path is "not available", not an error.
    assert_eq!(
        capture_in(dir.as_os_str(), "oxiclean-no-such-tool", &[]),
        None
    );
}

#[test]
fn test_capture_trusted_hands_the_child_only_the_trusted_path() {
    // System tier: resolved in the trusted directories, and the child gets
    // those directories as its whole PATH.
    let seen = capture_trusted("sh", &["-c", "printf %s \"$PATH\""]);
    assert_eq!(seen.unwrap(), trusted_path());
    assert_eq!(capture_trusted("oxiclean-no-such-tool", &[]), None);
}

#[test]
fn test_command_resolves_bare_names_through_the_childs_own_path() {
    // The assumption behind the 1.8.0 regression, pinned so a change in std
    // cannot hide it again: when `PATH` is set on a `Command`, a bare program
    // name is looked up in *that* value, not in ours. `harden_env` therefore
    // narrows the lookup as well as the environment, which is exactly what the
    // system tier wants and exactly what the user tier must avoid.
    let dir = TestDir::new("child_path_lookup");
    sh_as(&dir, "sh");

    let through_the_childs_path = Command::new("sh")
        .args(["-c", "exit 0"])
        .env("PATH", dir.as_os_str())
        .status();
    assert!(
        through_the_childs_path
            .map(|s| s.success())
            .unwrap_or(false),
        "a bare name must resolve through the child's PATH"
    );
    // `sh` is on *our* PATH. Had the lookup used ours, this would succeed.
    let nowhere = Command::new("sh")
        .args(["-c", "exit 0"])
        .env("PATH", "/nonexistent")
        .status();
    assert!(nowhere.is_err(), "...and only through the child's PATH");
}

// ── Per-tool environment ──

#[test]
fn test_tool_env_defaults_for_dotnet_switch_off_every_first_run_side_effect() {
    let defaults = tool_env_defaults(Path::new("dotnet"), |_| false);
    for pair in [
        ("DOTNET_NOLOGO", "1"),
        ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"),
        ("DOTNET_GENERATE_ASPNET_CERTIFICATE", "false"),
        ("DOTNET_ADD_GLOBAL_TOOLS_TO_PATH", "false"),
        ("DOTNET_SKIP_WORKLOAD_INTEGRITY_CHECK", "1"),
    ] {
        assert!(
            defaults.contains(&pair),
            "{pair:?} missing from {defaults:?}"
        );
    }
}

#[test]
fn test_tool_env_defaults_match_the_tool_by_file_name_only() {
    let has_defaults = |p: &str| !tool_env_defaults(Path::new(p), |_| false).is_empty();
    assert!(has_defaults("dotnet"));
    assert!(has_defaults("/usr/share/dotnet/dotnet"));
    assert!(!has_defaults("uv"));
    assert!(!has_defaults("dotnetx"));
    assert!(!has_defaults("not-dotnet"));
    // A directory called `dotnet` does not make everything inside it dotnet.
    assert!(!has_defaults("/home/u/dotnet/uv"));
}

#[test]
fn test_tool_env_defaults_never_override_what_the_caller_set() {
    let defaults = tool_env_defaults(Path::new("dotnet"), |key| {
        key == "DOTNET_CLI_TELEMETRY_OPTOUT"
    });
    assert!(defaults
        .iter()
        .all(|(k, _)| *k != "DOTNET_CLI_TELEMETRY_OPTOUT"));
    assert!(
        defaults.iter().any(|(k, _)| *k == "DOTNET_NOLOGO"),
        "the choices the caller did not make still apply"
    );
}

#[test]
fn test_user_tier_child_gets_the_tool_defaults_and_other_tools_none() {
    // Through a real child, so the whole chain from lookup to environment
    // is covered. The host may have chosen already (a .NET developer often
    // has), and then its choice is what the child must see.
    let dir = TestDir::new("tool_env");
    sh_as(&dir, "dotnet");
    sh_as(&dir, "uv");
    let show = ["-c", "printf %s \"$DOTNET_GENERATE_ASPNET_CERTIFICATE\""];
    let host = env::var("DOTNET_GENERATE_ASPNET_CERTIFICATE");

    let dotnet = capture_in(dir.as_os_str(), "dotnet", &show).unwrap();
    assert_eq!(dotnet, host.clone().unwrap_or_else(|_| "false".into()));
    let uv = capture_in(dir.as_os_str(), "uv", &show).unwrap();
    assert_eq!(uv, host.unwrap_or_default());
}

/// [`run_user_quiet_in`] where the directory and the variables do not matter.
fn quiet(paths: &OsStr, cmd: &str, args: &[&str]) -> bool {
    run_user_quiet_in(paths, Path::new("/"), &[], false, cmd, args)
}

#[test]
fn test_run_user_quiet_starts_the_tool_where_and_how_it_is_told() {
    let dir = TestDir::new("quiet_at");
    sh_as(&dir, "sh");
    let set = [("OXI_PINNED", dir.join("cache"))];
    // Both are what the child sees: a relative name is read from `at`, and the
    // variable is in its environment.
    let script = "printf %s \"$OXI_PINNED\" > seen";
    let paths = dir.as_os_str();

    assert!(run_user_quiet_in(
        paths,
        &dir,
        &set,
        false,
        "sh",
        &["-c", script]
    ));

    let seen = std::fs::read_to_string(dir.join("seen")).unwrap();
    assert_eq!(PathBuf::from(seen), dir.join("cache"));
}

#[test]
fn test_run_user_quiet_reports_the_tools_status() {
    let dir = TestDir::new("quiet_status");
    sh_as(&dir, "sh");

    assert!(quiet(dir.as_os_str(), "sh", &["-c", "exit 0"]));
    assert!(!quiet(dir.as_os_str(), "sh", &["-c", "exit 3"]));
    assert!(!quiet(dir.as_os_str(), "oxiclean-no-such-tool", &[]));
}

#[test]
fn test_failure_detail_prefers_stderr_and_falls_back_to_stdout() {
    use std::os::unix::process::ExitStatusExt;
    let failed = |stdout: &str, stderr: &str| Output {
        status: std::process::ExitStatus::from_raw(1 << 8),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    };

    let both = failed("on stdout", "on stderr");
    assert_eq!(failure_detail(&both), b"on stderr");
    // Some tools report errors on stdout and leave stderr empty or blank.
    let only_stdout = failed("error: on stdout", " \n");
    assert_eq!(failure_detail(&only_stdout), b"error: on stdout");
}

// ── Output discipline ──
//
// Whether a tool's chatter reaches stdout, and whether JSON mode silences
// the helpers, are properties of the whole process: JSON mode is a switch
// that can be set once. So these tests run themselves again as a child
// process (`OXI_CHILD` set), where they may flip it, and inspect what the
// child printed.

const CHILD_ENV: &str = "OXI_CHILD";

/// Re-run the one test `name` of this binary in a child process.
fn run_as_child(name: &str) -> Output {
    Command::new(env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(CHILD_ENV, "1")
        // What the child prints is compared as text, so it is not coloured
        // whatever the shell that runs the tests asks for.
        .env_remove("CLICOLOR_FORCE")
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

/// What the child printed, after checking that it ran and passed.
fn child_stdout(name: &str) -> String {
    let out = run_as_child(name);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "child failed:\n{stdout}\n{stderr}");
    assert!(stdout.contains("CHILD-RAN"), "child never ran:\n{stdout}");
    stdout
}

#[test]
fn test_quiet_run_keeps_the_tools_chatter_off_stdout() {
    const ME: &str = "utils::tests::test_quiet_run_keeps_the_tools_chatter_off_stdout";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        assert!(
            !stdout.contains("TOOL-CHATTER"),
            "chatter leaked:\n{stdout}"
        );
        assert!(
            stdout.contains("TOOL-COMPLAINT"),
            "a failing tool's complaint must be replayed:\n{stdout}"
        );
        return;
    }
    let dir = TestDir::new("quiet_chatter");
    sh_as(&dir, "sh");
    let noisy = "echo TOOL-CHATTER; echo TOOL-CHATTER >&2";
    assert!(quiet(dir.as_os_str(), "sh", &["-c", noisy]));
    let failing = "echo TOOL-COMPLAINT >&2; exit 1";
    assert!(!quiet(dir.as_os_str(), "sh", &["-c", failing]));
    println!("CHILD-RAN");
}

#[test]
fn test_json_mode_children_cannot_write_to_stdout() {
    const ME: &str = "utils::tests::test_json_mode_children_cannot_write_to_stdout";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        for leak in ["TOOL-CHATTER", "HELPER-LINE"] {
            assert!(
                !stdout.contains(leak),
                "{leak} leaked into JSON mode:\n{stdout}"
            );
        }
        return;
    }
    set_json(true);
    let dir = TestDir::new("json_chatter");
    sh_as(&dir, "sh");
    // Both tiers, visible runs: the tool inherits stdout unless we stop it.
    assert!(run_user_in(
        dir.as_os_str(),
        "sh",
        &["-c", "echo TOOL-CHATTER"]
    ));
    assert!(run("sh", &["-c", "echo TOOL-CHATTER"]));
    // And every human-facing helper goes quiet.
    plain("HELPER-LINE plain");
    success("HELPER-LINE success");
    info("HELPER-LINE info");
    println!("CHILD-RAN");
}

#[test]
fn test_report_modules_print_only_through_the_output_helpers() {
    // `--json` promises exactly one document on stdout, so every
    // human-facing line has to go through the helpers that go quiet in JSON
    // mode. A direct `println!` in a report module is invisible until a
    // machine consumer chokes on it (clean.rs once listed orphaned packages
    // that way). main.rs is exempt: it owns the banner and the final
    // report, and branches on `--json` itself.
    let modules = [
        ("clean.rs", include_str!("../clean.rs")),
        ("dev.rs", include_str!("../dev.rs")),
        ("doctor.rs", include_str!("../doctor.rs")),
        ("detect.rs", include_str!("../detect.rs")),
        ("roots.rs", include_str!("../roots.rs")),
        ("update.rs", include_str!("../update.rs")),
        ("clean/tests.rs", include_str!("../clean/tests.rs")),
        ("dev/tests.rs", include_str!("../dev/tests.rs")),
        ("doctor/tests.rs", include_str!("../doctor/tests.rs")),
        ("detect/tests.rs", include_str!("../detect/tests.rs")),
        ("roots/tests.rs", include_str!("../roots/tests.rs")),
        ("update/tests.rs", include_str!("../update/tests.rs")),
    ];
    for (name, source) in modules {
        for (number, line) in source.lines().enumerate() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            assert!(
                !["println!(", "print!(", "outln!(", "out!("]
                    .iter()
                    .any(|name| uses_macro(code, name)),
                "{name}:{} prints straight to stdout, use the helpers in utils: {code}",
                number + 1
            );
        }
    }
}

/// Whether `code` calls the macro `name` (given with its opening
/// parenthesis), and not another one that ends the same way: `eprintln!(`
/// ends like `println!(`.
fn uses_macro(code: &str, name: &str) -> bool {
    code.match_indices(name)
        .any(|(at, _)| !code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
}

#[test]
fn test_nothing_prints_with_the_macros_that_panic_on_a_closed_stdout() {
    // `println!` and `print!` panic when stdout cannot be written to, and a
    // run that ends on its first line has cleaned nothing. Every line goes
    // through `outln!` and `out!`, which drop what they cannot write.
    let sources = [
        ("clean.rs", include_str!("../clean.rs")),
        ("detect.rs", include_str!("../detect.rs")),
        ("dev.rs", include_str!("../dev.rs")),
        ("doctor.rs", include_str!("../doctor.rs")),
        ("main.rs", include_str!("../main.rs")),
        ("mounts.rs", include_str!("../mounts.rs")),
        ("roots.rs", include_str!("../roots.rs")),
        ("update.rs", include_str!("../update.rs")),
        ("utils.rs", include_str!("../utils.rs")),
    ];
    for (name, source) in sources {
        // What the tests print does not matter, and they come last.
        let code = source.split("\n#[cfg(test)]\nmod tests;").next().unwrap();
        for (number, line) in code.lines().enumerate() {
            let line = line.trim_start();
            assert!(
                line.starts_with("//")
                    || !(uses_macro(line, "println!(") || uses_macro(line, "print!(")),
                "{name}:{} prints with a macro that panics on a closed stdout, \
                 use outln! or out!: {line}",
                number + 1
            );
        }
    }
}

// ── Text from outside ──

#[test]
fn test_ordinary_text_is_shown_as_it_is() {
    for text in [
        "",
        "plain ascii: /home/me/.cache/pip (3 items)",
        "héllo wörld — ✔ ⚠ ✘",
        "مرحبا بالعالم",
        "日本語のファイル名.txt",
        "emoji 📋 and a joiner 👩‍💻",
    ] {
        assert!(
            matches!(shown(text), Cow::Borrowed(_)),
            "{text:?} was copied"
        );
        assert_eq!(shown(text), text);
    }
}

#[test]
fn test_what_a_terminal_would_act_on_is_spelled_out_instead() {
    let cases = [
        // Cursor movement and "clear the screen".
        ("a\u{1b}[2Jb", r"a\u{1b}[2Jb"),
        ("a\u{1b}[1;31Hb", r"a\u{1b}[1;31Hb"),
        // OSC: window title, clipboard, hyperlinks.
        ("x\u{1b}]0;pwned\u{7}y", r"x\u{1b}]0;pwned\u{7}y"),
        // The one-byte CSI of the C1 range.
        ("x\u{9b}2Jy", r"x\u{9b}2Jy"),
        // A name that starts a line that looks like ours.
        ("n\n    ✔ Freed 9 GB", r"n\n    ✔ Freed 9 GB"),
        ("a\rb", r"a\rb"),
        ("a\tb", r"a\tb"),
        ("a\u{7f}b\0c", r"a\u{7f}b\u{0}c"),
        // Text that reads backwards, or is not there.
        ("gnp.\u{202e}exe", r"gnp.\u{202e}exe"),
        ("a\u{2067}b\u{2069}", r"a\u{2067}b\u{2069}"),
        ("\u{feff}x", r"\u{feff}x"),
        ("a\u{2028}b", r"a\u{2028}b"),
    ];
    for (hostile, expected) in cases {
        assert_eq!(shown(hostile), expected, "{hostile:?}");
        assert!(
            !shown(hostile).chars().any(is_terminal_hazard),
            "{hostile:?}"
        );
    }
}

#[test]
fn test_our_own_colors_pass_and_nothing_that_looks_like_them_does() {
    // What `colored` writes into our messages.
    for ours in [
        "\u{1b}[32mgreen\u{1b}[0m",
        "\u{1b}[1;32mbold green\u{1b}[0m",
        "\u{1b}[2mdim\u{1b}[0m",
        "\u{1b}[m",
        "\u{1b}[38;2;10;20;30mtruecolor\u{1b}[0m",
    ] {
        assert_eq!(shown(ours), ours);
    }
    // Close, and not colors.
    for (hostile, expected) in [
        ("\u{1b}[2J", r"\u{1b}[2J"),
        ("\u{1b}[?25l", r"\u{1b}[?25l"),
        ("\u{1b}[31", r"\u{1b}[31"),
        ("\u{1b}[3 1m", r"\u{1b}[3 1m"),
        ("\u{1b}[38:2::1:2:3m", r"\u{1b}[38:2::1:2:3m"),
        ("\u{1b}[", r"\u{1b}["),
        ("\u{1b}", r"\u{1b}"),
    ] {
        assert_eq!(shown(hostile), expected, "{hostile:?}");
    }
    // Too long to be one.
    let long = format!("\u{1b}[{}m", "1;".repeat(40));
    assert!(shown(&long).starts_with(r"\u{1b}["), "{long:?}");
    // A color beside a hostile sequence: only the color survives.
    assert_eq!(
        shown("\u{1b}[31mred\u{1b}[2J\u{1b}[0m"),
        "\u{1b}[31mred\\u{1b}[2J\u{1b}[0m"
    );
    // A color is passed on as far as its `m` and no further.
    assert_eq!(
        shown("\u{1b}[1;2;3;4;5;6;7;8;9m\u{1b}]0;title\u{7}"),
        "\u{1b}[1;2;3;4;5;6;7;8;9m\\u{1b}]0;title\\u{7}"
    );
}

#[test]
fn test_a_color_is_as_long_as_its_brackets_numbers_and_letter() {
    assert_eq!(color_sequence_len("\u{1b}[m"), Some(3));
    assert_eq!(color_sequence_len("\u{1b}[0m"), Some(4));
    assert_eq!(color_sequence_len("\u{1b}[31mred"), Some(5));
    assert_eq!(color_sequence_len("\u{1b}[1;38;5;208mx"), Some(13));
    // Sixty-four digits and semicolons are the most there can be.
    let longest = format!("\u{1b}[{}m", "1".repeat(64));
    assert_eq!(color_sequence_len(&longest), Some(2 + 64 + 1));
    let too_long = format!("\u{1b}[{}m", "1".repeat(65));
    assert_eq!(color_sequence_len(&too_long), None);
    // Not colors: another letter, no letter, no bracket, no escape.
    for other in ["\u{1b}[2J", "\u{1b}[31", "\u{1b}31m", "[31m", "plain", ""] {
        assert_eq!(color_sequence_len(other), None, "{other:?}");
    }
}

#[test]
fn test_showing_text_twice_changes_nothing() {
    for text in [
        "a\u{1b}[2Jb",
        "\u{1b}[32mok\u{1b}[0m \u{1b}[2J",
        "n\nm",
        "gnp.\u{202e}exe",
    ] {
        let once = shown(text).into_owned();
        assert_eq!(shown(&once), once, "{text:?}");
    }
}

#[test]
fn test_every_helper_that_prints_a_message_shows_hostile_text() {
    const ME: &str = "utils::tests::test_every_helper_that_prints_a_message_shows_hostile_text";
    const TAGS: [&str; 10] = [
        "section", "success", "warning", "error", "info", "skip", "plain", "note", "replay",
        "confirm",
    ];
    // A message that is a file name, or quotes one. The newline is left out
    // for `replay`, whose input is lines already.
    let hostile = |tag: &str, newline: &str| {
        format!("TAG-{tag} A\u{1b}[2JB\u{1b}]0;pwned\u{7}C{newline}    ✔ Freed 99 GB")
    };
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        assert!(
            !stdout.contains('\u{1b}') && !stdout.contains('\u{7}'),
            "an escape sequence reached the terminal:\n{stdout:?}"
        );
        assert!(
            !stdout
                .lines()
                .any(|l| l.trim_start().starts_with("✔ Freed 99 GB")),
            "a name forged a line of ours:\n{stdout}"
        );
        for tag in TAGS {
            let marker = format!("TAG-{tag} ");
            let lines: Vec<&str> = stdout.lines().filter(|l| l.contains(&marker)).collect();
            assert_eq!(lines.len(), 1, "{tag}: {lines:?}\n{stdout}");
            assert!(
                lines[0].contains(r"\u{1b}[2J"),
                "{tag} did not show the escape: {}",
                lines[0]
            );
        }
        return;
    }
    colored::control::set_override(false);
    section(&hostile("section", "\n"));
    success(&hostile("success", "\n"));
    warning(&hostile("warning", "\n"));
    error(&hostile("error", "\n"));
    info(&hostile("info", "\n"));
    skip(&hostile("skip", "\n"));
    plain(&hostile("plain", "\n"));
    note(&hostile("note", "\n"));
    replay_stderr(hostile("replay", "").as_bytes());
    // The child has no stdin, so the answer is no.
    assert!(!confirm(&hostile("confirm", "\n")));
    println!();
    println!("CHILD-RAN");
}

// ── Failures ──

#[test]
fn test_failures_are_counted_and_listed_in_order() {
    let mut failures = Failures::default();
    failures.record("first");
    failures.record("second");
    failures.record("third");
    assert_eq!(failures.count, 3);
    assert_eq!(failures.since(0), ["first", "second", "third"]);
}

#[test]
fn test_failures_since_a_mark_are_only_the_later_ones() {
    let mut failures = Failures::default();
    failures.record("before");
    let mark = failures.count;
    failures.record("after one");
    failures.record("after two");
    assert_eq!(failures.since(mark), ["after one", "after two"]);
    assert!(failures.since(failures.count).is_empty());
    assert!(failures.since(usize::MAX).is_empty());
}

#[test]
fn test_a_flood_of_failures_keeps_the_count_exact_and_the_list_bounded() {
    let mut failures = Failures::default();
    for n in 0..KEPT_FAILURES + 25 {
        failures.record(&format!("failure {n}"));
    }
    assert_eq!(failures.count, KEPT_FAILURES + 25);
    assert_eq!(failures.messages.len(), KEPT_FAILURES);
    assert_eq!(failures.messages[0], "failure 0");
    assert_eq!(failures.since(KEPT_FAILURES + 5), Vec::<String>::new());
}

#[test]
fn test_error_records_even_when_json_mode_prints_nothing() {
    const ME: &str = "utils::tests::test_error_records_even_when_json_mode_prints_nothing";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        assert!(
            !stdout.contains('\u{2718}'),
            "JSON mode must not print the line:\n{stdout}"
        );
        assert!(
            stdout.contains("COUNT=2"),
            "both failures must be counted:\n{stdout}"
        );
        assert!(
            stdout.contains("SINCE-1=[\"second: DISK-ON-FIRE\"]"),
            "the list must be what came after the mark:\n{stdout}"
        );
        return;
    }
    set_json(true);
    assert_eq!(failure_count(), 0, "a run starts with no failures");
    error("first");
    let mark = failure_count();
    error("second: DISK-ON-FIRE");
    // Warnings are for what deserves a look; they are not failures.
    warning("just a remark");
    println!("COUNT={}", failure_count());
    println!("SINCE-1={:?}", failures_since(mark));
    println!("CHILD-RAN");
}

// ── Commands that are told "yes", and commands that cannot be started ──

/// `sh -c script out` with `input` on stdin, run quietly as `Privilege::Root`
/// would run it; `$0` in the script is the path of the output file.
fn root_quiet_sh_with_input(script: &str, out: &Path, input: &[u8]) -> bool {
    let out = out.to_str().unwrap();
    elevate_quiet_with_input(Privilege::Root, "sh", &["-c", script, out], input)
}

#[test]
fn test_a_quiet_command_with_input_gets_every_byte() {
    let dir = TestDir::new("quiet_input_all");
    let out = dir.join("out");
    // Many times a pipe buffer: the writer has to keep going while the
    // command reads.
    let input = patterned(3 << 20);
    assert!(root_quiet_sh_with_input("cat > \"$0\"", &out, &input));
    assert_eq!(fs::read(&out).unwrap(), input);
    assert!(root_quiet_sh_with_input("cat > \"$0\"", &out, b""));
    assert_eq!(fs::read(&out).unwrap(), b"");
}

#[test]
fn test_a_quiet_command_may_fill_its_output_before_it_reads() {
    // Hundreds of KB on stdout and on stderr, several pipe buffers each,
    // before the first byte of input is read. A writer that did not run
    // alongside the reader would wait for a command that is waiting for it.
    let dir = TestDir::new("quiet_input_noisy");
    let out = dir.join("out");
    let input = patterned(1 << 20);
    let script = "yes out | head -c 300000; yes err | head -c 300000 >&2; cat > \"$0\"";
    let started = std::time::Instant::now();
    assert!(root_quiet_sh_with_input(script, &out, &input));
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    assert_eq!(fs::read(&out).unwrap(), input);
}

#[test]
fn test_a_quiet_command_with_input_reports_its_own_failure() {
    let dir = TestDir::new("quiet_input_fails");
    let out = dir.join("out");
    assert!(!root_quiet_sh_with_input(
        "cat > \"$0\"; exit 1",
        &out,
        b"payload"
    ));
    // It did receive the input; the failure is its own.
    assert_eq!(fs::read(&out).unwrap(), b"payload");
}

#[test]
fn test_a_quiet_command_that_stops_reading_is_a_failure() {
    // Exits 0 without reading a byte of 4 MiB: what it did with what it
    // never saw is not something to vouch for, and the writer must not hang
    // on a pipe nobody reads.
    let dir = TestDir::new("quiet_input_early");
    let out = dir.join("out");
    let started = std::time::Instant::now();
    assert!(!root_quiet_sh_with_input(
        "exit 0",
        &out,
        &patterned(4 << 20)
    ));
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn test_each_answer_reaches_its_own_prompt() {
    // The shape of `pacman -Scc`: one question for the cache and one for
    // the sync databases, answered in that order.
    let dir = TestDir::new("quiet_input_prompts");
    let out = dir.join("out");
    let script = "read first; read second; printf '%s,%s' \"$first\" \"$second\" > \"$0\"";
    assert!(root_quiet_sh_with_input(script, &out, b"y\nn\n"));
    assert_eq!(fs::read_to_string(&out).unwrap(), "y,n");
}

#[test]
fn test_a_quiet_command_with_input_runs_nothing_it_may_not() {
    let dir = TestDir::new("quiet_input_refused");
    let marker = dir.join("ran");
    let marker = marker.to_str().unwrap();
    let script = "touch \"$0\"";
    assert!(!elevate_quiet_with_input(
        Privilege::None,
        "sh",
        &["-c", script, marker],
        b"x"
    ));
    assert!(!elevate_quiet_with_input(
        Privilege::Root,
        "oxiclean_no_such_binary_xyz",
        &[marker],
        b"x"
    ));
    assert!(!elevate_quiet_with_input(
        Privilege::Root,
        "./sh",
        &["-c", script, marker],
        b"x"
    ));
    assert!(!Path::new(marker).exists(), "something ran");
}

#[test]
fn test_a_quiet_command_with_input_keeps_its_chatter_off_stdout() {
    const ME: &str = "utils::tests::test_a_quiet_command_with_input_keeps_its_chatter_off_stdout";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        assert!(
            !stdout.contains("TOOL-CHATTER"),
            "chatter leaked:\n{stdout}"
        );
        assert!(
            stdout.contains("TOOL-COMPLAINT"),
            "a failing tool's complaint must be replayed:\n{stdout}"
        );
        return;
    }
    let noisy = "echo TOOL-CHATTER; echo TOOL-CHATTER >&2; cat > /dev/null";
    assert!(elevate_quiet_with_input(
        Privilege::Root,
        "sh",
        &["-c", noisy],
        b"x"
    ));
    let failing = "echo TOOL-COMPLAINT >&2; cat > /dev/null; exit 1";
    assert!(!elevate_quiet_with_input(
        Privilege::Root,
        "sh",
        &["-c", failing],
        b"x"
    ));
    println!("CHILD-RAN");
}

#[test]
fn test_capture_checked_tells_a_failure_from_an_answer() {
    let dir = TestDir::new("capture_checked");
    sh_as(&dir, "sh");
    let paths = dir.as_os_str();

    assert_eq!(
        capture_checked_in(paths, "sh", &["-c", "echo '  freed 5  '"]),
        Some("freed 5".to_string())
    );
    // `capture` hands back what a tool printed even when it failed...
    assert_eq!(
        capture_in(paths, "sh", &["-c", "echo partial; exit 3"]),
        Some("partial".to_string())
    );
    // ...and this one does not.
    assert_eq!(
        capture_checked_in(paths, "sh", &["-c", "echo partial; exit 3"]),
        None
    );
    assert_eq!(
        capture_checked_in(paths, "oxiclean-no-such-tool", &[]),
        None
    );
}

#[test]
fn test_the_reason_a_command_was_not_started_names_what_is_missing() {
    let nothing = |_: &str| -> Option<String> { None };
    let only = |found: &'static str| {
        move |c: &str| -> Option<String> { (c == found).then(|| format!("/usr/bin/{c}")) }
    };

    let msg = unavailable(Privilege::None, "pacman", &only("pacman"));
    assert!(msg.contains("neither sudo nor doas"), "{msg}");

    // Root with a command that is nowhere trusted: the command is named, and
    // so are the places that were looked in.
    let msg = unavailable(Privilege::Root, "nix-collect-garbage", &nothing);
    assert!(msg.contains("nix-collect-garbage"), "{msg}");
    assert!(msg.contains("/usr/bin"), "{msg}");
    assert!(msg.contains("/nix/var/nix/profiles/default/bin"), "{msg}");

    // The command is there; it is the helper that is not.
    let msg = unavailable(Privilege::Doas, "pacman", &only("pacman"));
    assert!(msg.contains("doas"), "{msg}");
    assert!(!msg.contains("pacman"), "{msg}");
    let msg = unavailable(Privilege::Sudo, "pacman", &only("pacman"));
    assert!(msg.contains("sudo"), "{msg}");
}

#[test]
fn test_every_privileged_entry_point_says_why_it_did_not_run() {
    const ME: &str = "utils::tests::test_every_privileged_entry_point_says_why_it_did_not_run";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        // One sentence from each of the four ways in.
        assert_eq!(
            stdout.matches("neither sudo nor doas was found").count(),
            4,
            "every entry point must say why it did nothing:\n{stdout}"
        );
        return;
    }
    // `Privilege::None` runs nothing, so nothing here can touch the machine.
    assert!(!elevate(Privilege::None, "true", &[]));
    assert!(!elevate_quiet(Privilege::None, "true", &[]));
    assert!(!elevate_with_input(Privilege::None, "true", &[], b"x"));
    assert!(!elevate_quiet_with_input(
        Privilege::None,
        "true",
        &[],
        b"x"
    ));
    println!("CHILD-RAN");
}

#[test]
fn test_the_reason_a_command_did_not_run_is_not_printed_in_json_mode() {
    const ME: &str =
        "utils::tests::test_the_reason_a_command_did_not_run_is_not_printed_in_json_mode";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        assert!(
            !stdout.contains("not run:"),
            "--json must keep stdout to the one document:\n{stdout}"
        );
        return;
    }
    set_json(true);
    assert!(!elevate_quiet(Privilege::None, "true", &[]));
    println!("CHILD-RAN");
}

#[test]
fn test_a_listing_tells_nothing_to_list_from_a_broken_tool() {
    use WhenEmpty::{Exit0, Exit1};
    let found = |s: &str| Listing::Found(s.to_string());
    // A list.
    assert_eq!(
        classify_listing(Some(0), "a\nb\n", "", Exit0),
        found("a\nb")
    );
    assert_eq!(
        classify_listing(Some(0), "a\n", "warning: x", Exit1),
        found("a")
    );
    // Nothing to list: exit 0 and no output (a tool may say so on stderr)...
    assert_eq!(classify_listing(Some(0), "", "", Exit0), Listing::Nothing);
    assert_eq!(
        classify_listing(Some(0), " \n", "No snaps are installed yet", Exit0),
        Listing::Nothing
    );
    // ...or, for pacman, exit 1 and no output, warnings or not.
    assert_eq!(classify_listing(Some(1), "", "", Exit1), Listing::Nothing);
    let unsynced = "warning: database file for 'core' does not exist (use '-Sy' to download)";
    assert_eq!(
        classify_listing(Some(1), "", unsynced, Exit1),
        Listing::Nothing
    );
    // Broken: an `error:` line, any other status, a signal, or an exit 1
    // from a tool that does not use it for "nothing".
    let broken = "error: failed to initialize alpm library";
    assert_eq!(
        classify_listing(Some(1), "", broken, Exit1),
        Listing::Failed
    );
    assert_eq!(
        classify_listing(Some(1), "", &format!("{unsynced}\n{broken}"), Exit1),
        Listing::Failed
    );
    assert_eq!(classify_listing(Some(1), "", "", Exit0), Listing::Failed);
    assert_eq!(classify_listing(Some(2), "", "", Exit1), Listing::Failed);
    assert_eq!(
        classify_listing(Some(1), "partial", "", Exit1),
        Listing::Failed
    );
    assert_eq!(classify_listing(None, "a", "", Exit0), Listing::Failed);
}

#[test]
fn test_list_trusted_runs_the_tool_and_classifies_what_it_did() {
    use WhenEmpty::{Exit0, Exit1};
    let run = |script: &str, empty| list_trusted("sh", &["-c", script], empty);
    assert_eq!(
        run("echo one; echo two", Exit0),
        Listing::Found("one\ntwo".to_string())
    );
    assert_eq!(run("exit 0", Exit0), Listing::Nothing);
    assert_eq!(
        run("echo 'warning: x' >&2; exit 1", Exit1),
        Listing::Nothing
    );
    assert_eq!(
        run("echo 'error: broken' >&2; exit 1", Exit1),
        Listing::Failed
    );
    assert_eq!(run("exit 3", Exit0), Listing::Failed);
    // Not a tool that is trusted at all: a failure, not an empty answer.
    assert_eq!(
        list_trusted("oxiclean_no_such_binary_xyz", &[], Exit0),
        Listing::Failed
    );
}

#[test]
fn test_a_failed_listing_says_what_the_tool_said() {
    const ME: &str = "utils::tests::test_a_failed_listing_says_what_the_tool_said";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        assert!(
            stdout.contains("TOOL-COMPLAINT"),
            "a failed listing must explain itself:\n{stdout}"
        );
        assert!(
            !stdout.contains("TOOL-FINE"),
            "a listing that worked has nothing to explain:\n{stdout}"
        );
        return;
    }
    let fine = list_trusted(
        "sh",
        &["-c", "echo TOOL-FINE >&2; echo item"],
        WhenEmpty::Exit0,
    );
    assert_eq!(fine, Listing::Found("item".to_string()));
    let broken = list_trusted(
        "sh",
        &["-c", "echo TOOL-COMPLAINT >&2; exit 2"],
        WhenEmpty::Exit0,
    );
    assert_eq!(broken, Listing::Failed);
    println!("CHILD-RAN");
}

// ── Removing what cannot be removed as it stands ──

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn mode_of(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

/// A tree like Go's module cache: nobody may write to its directories or files.
fn read_only_tree(root: &Path) {
    let deep = root.join("a/b/c");
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("file"), b"payload").unwrap();
    fs::write(root.join("a/top"), b"payload").unwrap();
    chmod(&deep.join("file"), 0o444);
    chmod(&root.join("a/top"), 0o444);
    for dir in [deep, root.join("a/b"), root.join("a"), root.to_path_buf()] {
        chmod(&dir, 0o555);
    }
}

#[test]
fn test_a_tree_of_read_only_directories_is_removed() {
    let base = TestDir::new("ro_tree");
    let tree = base.join("tree");
    read_only_tree(&tree);
    if !is_root() {
        // The reason this exists: as it stands, plain removal gets nowhere,
        // and it used to be left at that without a word.
        assert!(fs::remove_dir_all(&tree).is_err());
        assert!(tree.join("a/b/c/file").exists());
    }
    let removed = remove_plain(&tree, true);
    assert!(matches!(removed, Ok(true)), "{removed:?}");
    assert!(!tree.exists());
}

#[test]
fn test_only_the_very_directory_that_was_looked_at_is_changed() {
    let base = TestDir::new("same-directory");
    let one = base.join("one");
    let two = base.join("two");
    fs::create_dir_all(&one).unwrap();
    fs::create_dir_all(&two).unwrap();
    fs::write(base.join("file"), b"x").unwrap();

    let meta = |p: &Path| fs::metadata(p).unwrap();
    let lmeta = |p: &Path| fs::symlink_metadata(p).unwrap();

    // The same directory, looked at twice.
    assert!(is_same_directory(&lmeta(&one), &meta(&one)));
    // Another directory in its place.
    assert!(!is_same_directory(&lmeta(&one), &meta(&two)));
    // A file is not a directory, even when it is the very thing looked at.
    let file = base.join("file");
    assert!(!is_same_directory(&lmeta(&file), &meta(&file)));

    // The device is part of the identity: the roots of /proc and /sys are
    // both inode 1, on different devices. (Only checked where the machine
    // has two such directories.)
    if let (Ok(a), Ok(b)) = (fs::metadata("/proc"), fs::metadata("/sys")) {
        if a.ino() == b.ino() && a.dev() != b.dev() {
            assert!(!is_same_directory(&a, &b));
        }
    }
}

#[test]
fn test_nothing_is_changed_when_the_path_no_longer_leads_to_what_was_seen() {
    let base = TestDir::new("swapped");
    let make = |name: &str| {
        let dir = base.join(name);
        fs::create_dir_all(&dir).unwrap();
        chmod(&dir, 0o555);
        dir
    };
    let seen = make("seen");
    let other = make("other");
    let target = make("target");
    let link = base.join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let file = base.join("file");
    fs::write(&file, b"x").unwrap();
    chmod(&file, 0o444);
    let first_look = fs::symlink_metadata(&seen).unwrap();

    // The path now leads to another directory, to a link to one, or to a
    // file: none of them is what was looked at.
    grant_if_unchanged(&other, &first_look);
    grant_if_unchanged(&link, &first_look);
    grant_if_unchanged(&file, &first_look);
    assert_eq!(mode_of(&other), 0o555);
    assert_eq!(mode_of(&target), 0o555);
    assert_eq!(mode_of(&file), 0o444);

    // What was looked at, and still is there, is given access.
    grant_if_unchanged(&seen, &first_look);
    assert_eq!(mode_of(&seen), 0o755);
    // A look at a link is never followed, whatever it leads to.
    grant_if_unchanged(&link, &fs::symlink_metadata(&link).unwrap());
    assert_eq!(mode_of(&target), 0o555);

    for dir in [&seen, &other, &target] {
        chmod(dir, 0o755);
    }
}

#[test]
fn test_an_entry_that_is_already_gone_is_not_an_error() {
    let base = TestDir::new("gone");
    assert!(matches!(remove_plain(&base.join("nope"), false), Ok(false)));
    assert!(matches!(remove_plain(&base.join("nope"), true), Ok(false)));
}

#[test]
fn test_removing_a_tree_never_changes_what_a_link_in_it_points_to() {
    use std::os::unix::fs::symlink;
    let base = TestDir::new("ro_link");
    let outside = base.join("outside");
    let outside_sub = outside.join("sub");
    fs::create_dir_all(&outside_sub).unwrap();
    fs::write(outside.join("keep"), b"keep").unwrap();
    chmod(&outside_sub, 0o555);
    chmod(&outside, 0o555);
    let tree = base.join("tree");
    fs::create_dir_all(tree.join("a")).unwrap();
    symlink(&outside, tree.join("a/link_to_dir")).unwrap();
    symlink(outside.join("keep"), tree.join("a/link_to_file")).unwrap();
    read_only_tree(&tree);

    let removed = remove_plain(&tree, true);
    assert!(matches!(removed, Ok(true)), "{removed:?}");
    assert!(!tree.exists());
    // Neither the directory a link points to nor anything inside it.
    assert_eq!(
        mode_of(&outside),
        0o555,
        "a link was followed and what it points to was changed"
    );
    assert_eq!(mode_of(&outside_sub), 0o555, "a link was entered");
    assert!(outside.join("keep").is_file());

    // A link handed in directly is removed as the link it is.
    let link = base.join("direct");
    symlink(&outside, &link).unwrap();
    assert!(matches!(remove_plain(&link, false), Ok(true)));
    assert!(outside.join("keep").is_file());
    chmod(&outside, 0o755);
    chmod(&outside_sub, 0o755);
}

#[test]
fn test_access_is_only_given_to_a_directory_that_is_one() {
    use std::os::unix::fs::symlink;
    let base = TestDir::new("grant");
    let dir = base.join("dir");
    fs::create_dir_all(&dir).unwrap();
    chmod(&dir, 0o500);
    grant_owner_access(&dir);
    assert_eq!(mode_of(&dir), 0o700);
    // Group and others keep what they had; nothing is taken away.
    chmod(&dir, 0o750);
    grant_owner_access(&dir);
    assert_eq!(mode_of(&dir), 0o750);
    // Through a link, nothing changes.
    let link = base.join("link");
    symlink(&dir, &link).unwrap();
    chmod(&dir, 0o500);
    grant_owner_access(&link);
    assert_eq!(mode_of(&dir), 0o500);
    // Nor on a file.
    let file = base.join("file");
    fs::write(&file, b"x").unwrap();
    chmod(&file, 0o400);
    grant_owner_access(&file);
    assert_eq!(mode_of(&file), 0o400);
    chmod(&dir, 0o755);
}

#[test]
fn test_what_cannot_be_removed_is_an_error_not_a_success() {
    if is_root() {
        return; // root can remove anything
    }
    let base = TestDir::new("ro_parent");
    let parent = base.join("parent");
    fs::create_dir_all(parent.join("tree")).unwrap();
    fs::write(parent.join("file"), b"x").unwrap();
    // The entries of `parent` cannot be unlinked, whatever is done to them.
    chmod(&parent, 0o555);
    let file = remove_plain(&parent.join("file"), false);
    let tree = remove_plain(&parent.join("tree"), true);
    chmod(&parent, 0o755);
    assert_eq!(file.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(tree.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert!(parent.join("file").exists() && parent.join("tree").exists());
}

#[test]
fn test_emptying_a_directory_counts_what_went_and_what_stayed() {
    let base = TestDir::new("empty_count");
    fs::write(base.join("a"), vec![0u8; 100]).unwrap();
    fs::create_dir_all(base.join("d")).unwrap();
    fs::write(base.join("d/b"), vec![0u8; 200]).unwrap();
    let emptied = empty_dir(&base, &Mounts::default()).unwrap();
    assert_eq!((emptied.tried, emptied.failed), (2, 0));
    assert!(emptied.freed >= 300, "{emptied:?}");
    assert!(emptied.complaint(&base).is_none());
    assert_eq!(fs::read_dir(&base).unwrap().count(), 0);

    // A directory that is not there has nothing to empty.
    assert_eq!(
        empty_dir(&base.join("nope"), &Mounts::default()).unwrap(),
        Emptied::default()
    );

    if !is_root() {
        fs::write(base.join("x"), b"1").unwrap();
        fs::write(base.join("y"), b"2").unwrap();
        chmod(&base, 0o555);
        let emptied = empty_dir(&base, &Mounts::default());
        chmod(&base, 0o755);
        let emptied = emptied.unwrap();
        assert_eq!((emptied.freed, emptied.tried, emptied.failed), (0, 2, 2));
        let complaint = emptied.complaint(&base).unwrap();
        assert!(
            complaint.starts_with("Could not remove 2 of 2 item(s) in "),
            "{complaint}"
        );
        assert!(complaint.contains("ermission denied"), "{complaint}");

        // One that exists and cannot be read is an error of its own.
        chmod(&base, 0o000);
        let unreadable = empty_dir(&base, &Mounts::default());
        chmod(&base, 0o755);
        assert!(unreadable.is_err());
    }
}

#[test]
fn test_the_complaint_names_the_count_the_first_entry_and_the_reason() {
    let mut emptied = Emptied::default();
    emptied.add(
        Path::new("/c/a"),
        10,
        Ok(Removal {
            removed: true,
            ..Removal::default()
        }),
    );
    emptied.add(
        Path::new("/c/b"),
        20,
        Err(io::Error::from(io::ErrorKind::PermissionDenied)),
    );
    emptied.add(Path::new("/c/c"), 30, Err(io::Error::other("busy")));
    emptied.add(Path::new("/c/d"), 40, Ok(Removal::default()));
    assert_eq!((emptied.freed, emptied.tried, emptied.failed), (10, 4, 2));
    assert_eq!(
        emptied.complaint(Path::new("/c")).unwrap(),
        "Could not remove 2 of 4 item(s) in /c: /c/b: permission denied"
    );
    let clean = Emptied::default();
    assert_eq!(clean.complaint(Path::new("/c")), None);
}

#[test]
fn test_rm_contents_reports_what_it_could_not_remove() {
    const ME: &str = "utils::tests::test_rm_contents_reports_what_it_could_not_remove";
    if env::var_os(CHILD_ENV).is_none() {
        if is_root() {
            return; // root can remove anything
        }
        let stdout = child_stdout(ME);
        assert!(
            stdout.contains("Could not remove 2 of 2 item(s) in "),
            "{stdout}"
        );
        assert!(stdout.contains("Could not read "), "{stdout}");
        assert!(stdout.contains("FREED=0 NEW-FAILURES=2"), "{stdout}");
        return;
    }
    let base = TestDir::new("rm_reports");
    let stuck = base.join("stuck");
    let locked = base.join("locked");
    fs::create_dir_all(&stuck).unwrap();
    fs::create_dir_all(&locked).unwrap();
    fs::write(stuck.join("x"), b"1").unwrap();
    fs::write(stuck.join("y"), b"2").unwrap();
    chmod(&stuck, 0o555);
    chmod(&locked, 0o000);
    let before = failure_count();
    let freed = rm_contents(&stuck) + rm_contents(&locked);
    chmod(&stuck, 0o755);
    chmod(&locked, 0o755);
    println!("FREED={freed} NEW-FAILURES={}", failure_count() - before);
    fs::remove_dir_all(&base).unwrap();
    println!("CHILD-RAN");
}

// ── What the callers of the helpers are told ──

#[test]
fn test_the_switches_set_at_startup_are_what_the_rest_of_the_run_sees() {
    const ME: &str =
        "utils::tests::test_the_switches_set_at_startup_are_what_the_rest_of_the_run_sees";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        assert!(
            stdout.contains("BEFORE quiet=false verbose=false privilege=Sudo"),
            "{stdout}"
        );
        assert!(
            stdout.contains("AFTER quiet=true verbose=true privilege=Doas"),
            "{stdout}"
        );
        return;
    }
    let state = || {
        format!(
            "quiet={} verbose={} privilege={:?}",
            is_quiet(),
            is_verbose(),
            current_privilege()
        )
    };
    println!("BEFORE {}", state());
    set_quiet(true);
    set_verbose(true);
    set_privilege(Privilege::Doas);
    println!("AFTER {}", state());
    println!("CHILD-RAN");
}

#[test]
fn test_a_run_answers_whether_the_tool_succeeded() {
    // Through the caller's own PATH, as a run does.
    assert!(run_user("sh", &["-c", "exit 0"]));
    assert!(!run_user("sh", &["-c", "exit 3"]));
    assert!(!run_user("oxiclean-no-such-tool", &[]));
    let here = Path::new("/");
    assert!(run_user_quiet(here, &[], "sh", &["-c", "exit 0"]));
    assert!(!run_user_quiet(here, &[], "sh", &["-c", "exit 3"]));
    assert_eq!(
        capture_checked("sh", &["-c", "echo found"]).as_deref(),
        Some("found")
    );
    assert_eq!(capture_checked("sh", &["-c", "echo said; exit 3"]), None);
    // Root needs nothing asked for it, and with no helper there is no one to ask.
    assert!(acquire_privilege(Privilege::Root));
    assert!(!acquire_privilege(Privilege::None));
}

#[test]
fn test_a_quiet_run_says_nothing_of_a_tool_that_worked_and_replays_one_that_did_not() {
    const ME: &str = "utils::tests::test_a_quiet_run_says_nothing_of_a_tool_that_worked_and_replays_one_that_did_not";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        assert!(!stdout.contains("WORKED-CHATTER"), "{stdout}");
        assert!(stdout.contains("FAILED-COMPLAINT"), "{stdout}");
        assert!(stdout.contains("WORKED=true FAILED=false"), "{stdout}");
        return;
    }
    let worked = run_quiet("sh", &["-c", "echo WORKED-CHATTER >&2"]);
    let failed = run_quiet("sh", &["-c", "echo FAILED-COMPLAINT >&2; exit 1"]);
    println!("WORKED={worked} FAILED={failed}");
    println!("CHILD-RAN");
}

#[test]
fn test_a_step_ends_with_what_it_freed_unless_it_freed_nothing_and_failed() {
    const ME: &str =
        "utils::tests::test_a_step_ends_with_what_it_freed_unless_it_freed_nothing_and_failed";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        // Nothing failed and nothing was freed: the line says so. A failure
        // took it away, unless something was freed.
        assert_eq!(stdout.matches("Freed ").count(), 2, "{stdout}");
        assert!(stdout.contains("Freed 0 B"), "{stdout}");
        assert!(stdout.contains("Freed 5 B"), "{stdout}");
        return;
    }
    say_freed(0, failure_count());
    let mark = failure_count();
    error("something went wrong");
    say_freed(0, mark);
    say_freed(5, mark);
    println!("CHILD-RAN");
}

#[test]
fn test_a_process_is_root_when_what_it_creates_belongs_to_root() {
    let dir = TestDir::new("who_am_i");
    fs::write(dir.join("mine"), b"x").unwrap();
    let owner = fs::metadata(dir.join("mine")).unwrap().uid();
    assert_eq!(is_root(), owner == 0);
}

#[test]
fn test_nothing_is_cut_down_and_nothing_is_named_when_root_is_not_running() {
    // Both change the environment of the process, and only for root.
    if is_root() {
        return;
    }
    assert!(harden_path_for_root().is_empty());
    assert!(drop_env_unsafe_for_root().is_empty());
}

#[test]
fn test_the_home_directory_is_the_one_in_the_environment_when_it_is_usable() {
    assert_eq!(home_dir(), usable_home(env::var("HOME").ok()));
}

#[test]
fn test_an_emptied_directory_that_is_not_there_is_nothing_but_one_that_cannot_be_listed_is_not() {
    let base = TestDir::new("empty_edge");
    let none = Mounts::default();
    let gone = empty_dir(&base.join("gone"), &none).unwrap();
    assert_eq!((gone.freed, gone.tried, gone.failed), (0, 0, 0));
    // A file where a directory was expected is another matter than nothing there.
    fs::write(base.join("file"), b"x").unwrap();
    assert!(empty_dir(&base.join("file"), &none).is_err());
    assert!(empty_dir(&base.join("file/inside"), &none).is_err());
}

#[test]
fn test_a_directory_that_is_gone_is_removed_around_mounts_but_one_that_cannot_be_listed_is_not() {
    let base = TestDir::new("around_edge");
    let none = Mounts::default();
    let gone = remove_around_mounts(&base.join("gone"), &none, &owned_by_the_user).unwrap();
    assert!(!gone.removed && gone.left.is_empty());
    fs::write(base.join("file"), b"x").unwrap();
    assert!(remove_around_mounts(&base.join("file"), &none, &owned_by_the_user).is_err());
}

#[test]
fn test_emptying_says_nothing_of_a_directory_that_is_not_there_and_reports_one_it_cannot_reach() {
    const ME: &str = "utils::tests::test_emptying_says_nothing_of_a_directory_that_is_not_there_and_reports_one_it_cannot_reach";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        assert!(stdout.contains("GONE-FAILURES=0"), "{stdout}");
        assert!(stdout.contains("UNREACHABLE-FAILURES=1"), "{stdout}");
        assert!(stdout.contains("Could not read "), "{stdout}");
        return;
    }
    let base = TestDir::new("rm_edge");
    fs::write(base.join("file"), b"x").unwrap();
    let none = || Ok(Mounts::default());
    let before = failure_count();
    assert_eq!(rm_contents_with(&base.join("gone"), none()), 0);
    println!("GONE-FAILURES={}", failure_count() - before);
    let before = failure_count();
    assert_eq!(rm_contents_with(&base.join("file/inside"), none()), 0);
    println!("UNREACHABLE-FAILURES={}", failure_count() - before);
    println!("CHILD-RAN");
}

// ── Mounts: another file system is not part of the tree that holds it ──
//
// Nothing here mounts anything: a directory a test calls a mount point is an
// ordinary directory that the list of mounts it hands over names. If the
// code went in anyway, it would remove what is in it, and the test would see.

/// Write `len` bytes to `path`, making its directories.
fn put(path: &Path, len: usize) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, vec![1u8; len]).unwrap();
}

/// A tree with ordinary files and two directories that count as mount points,
/// `m1` straight in it and `d/inner/m2` further down, each with a file or two.
fn tree_with_two_mounts(root: &Path) -> Mounts {
    put(&root.join("f"), 5000);
    put(&root.join("d/g"), 5000);
    put(&root.join("d/inner/j"), 5000);
    put(&root.join("m1/keep1"), 70_000);
    put(&root.join("m1/sub/more"), 5000);
    put(&root.join("d/inner/m2/keep2"), 90_000);
    let (m1, m2) = (root.join("m1"), root.join("d/inner/m2"));
    Mounts::of(&[&m1, &m2])
}

#[test]
fn test_what_is_mounted_inside_a_tree_is_not_counted_in_it() {
    let base = TestDir::new("mount_size");
    let mounts = tree_with_two_mounts(&base);
    let outside =
        on_disk(&base.join("f")) + on_disk(&base.join("d/g")) + on_disk(&base.join("d/inner/j"));
    let inside = on_disk(&base.join("m1/keep1"))
        + on_disk(&base.join("m1/sub/more"))
        + on_disk(&base.join("d/inner/m2/keep2"));
    assert_eq!(dir_size_in(&base, &mounts), outside);
    assert_eq!(
        dir_size_in(&base, &Mounts::default()),
        outside + inside,
        "with nothing mounted it is all of it"
    );
    // Asked for by its own name, a mounted tree is counted: whoever asks wants it.
    assert_eq!(
        dir_size_in(&base.join("m1"), &mounts),
        on_disk(&base.join("m1/keep1")) + on_disk(&base.join("m1/sub/more"))
    );
}

#[test]
fn test_a_tree_reached_through_a_link_is_measured_around_its_mounts() {
    use std::os::unix::fs::symlink;
    let base = TestDir::new("mount_size_link");
    put(&base.join("real/cache/own"), 5000);
    put(&base.join("real/cache/mnt/theirs"), 90_000);
    symlink(base.join("real"), base.join("link")).unwrap();
    // The kernel lists the real path, the tree is asked for by the link.
    let mnt = base.join("real/cache/mnt");
    let mounts = Mounts::of(&[&mnt]);
    let own = on_disk(&base.join("real/cache/own"));
    assert_eq!(dir_size_against(&base.join("link/cache"), &mounts), own);
    // A link itself is not followed: nothing is counted for it.
    assert_eq!(dir_size_against(&base.join("link"), &mounts), 0);
}

#[test]
fn test_a_file_mounted_over_a_file_is_left_and_not_counted_either() {
    let base = TestDir::new("mount_file");
    put(&base.join("plain"), 5000);
    put(&base.join("sub/bound"), 70_000);
    let bound = base.join("sub/bound");
    let mounts = Mounts::of(&[&bound]);
    let plain = on_disk(&base.join("plain"));
    assert_eq!(dir_size_in(&base, &mounts), plain);
    let emptied = empty_dir(&base, &mounts).unwrap();
    assert_eq!(emptied.freed, plain, "{emptied:?}");
    assert_eq!(emptied.left, vec![bound.clone()]);
    assert_eq!(emptied.failed, 0, "{emptied:?}");
    assert!(bound.is_file() && !base.join("plain").exists());
}

#[test]
fn test_a_mount_point_is_neither_removed_nor_entered() {
    let base = TestDir::new("mount_entry");
    let mounts = tree_with_two_mounts(&base);
    let m1 = base.join("m1");
    let removal = remove_entry(&m1, true, &mounts).unwrap();
    assert_eq!(
        removal,
        Removal {
            removed: false,
            left: vec![m1.clone()],
            ..Removal::default()
        }
    );
    assert!(m1.join("keep1").is_file() && m1.join("sub/more").is_file());

    // A file can be one: a bind mount over a file.
    let file = base.join("f");
    let removal = remove_entry(&file, false, &Mounts::of(&[&file])).unwrap();
    assert!(!removal.removed);
    assert_eq!(removal.left, vec![file.clone()]);
    assert!(file.is_file());
}

#[test]
fn test_a_tree_is_removed_around_the_mounts_inside_it() {
    let base = TestDir::new("mount_around");
    let mounts = tree_with_two_mounts(&base);
    let removal = remove_entry(&base.join("d"), true, &mounts).unwrap();
    assert!(removal.removed);
    assert_eq!(removal.left, vec![base.join("d/inner/m2")]);
    assert!(!base.join("d/g").exists() && !base.join("d/inner/j").exists());
    assert!(
        base.join("d/inner/m2/keep2").is_file(),
        "what is mounted is as it was"
    );
    // The directories on the way to it stay, and so does everything else.
    assert!(base.join("d/inner").is_dir());
    assert!(base.join("f").is_file() && base.join("m1/keep1").is_file());

    // The whole tree as one entry, both mounts inside it.
    let removal = remove_entry(&base, true, &mounts).unwrap();
    let mut left = removal.left;
    left.sort();
    assert_eq!(left, vec![base.join("d/inner/m2"), base.join("m1")]);
    assert!(!base.join("f").exists());
    assert!(base.join("m1/keep1").is_file() && base.join("m1/sub/more").is_file());
    assert!(base.join("d/inner/m2/keep2").is_file());
}

#[test]
fn test_only_what_was_removed_counts_as_freed_and_what_failed_is_counted() {
    let mut emptied = Emptied::default();
    // Gone before we got to it: it freed nothing of ours, and nothing is left.
    emptied.add(Path::new("/c/gone"), 500, Ok(Removal::default()));
    // A mount point: left as it is, so nothing is freed either.
    let mnt = PathBuf::from("/c/mnt");
    let kept = Removal {
        removed: false,
        left: vec![mnt.clone()],
        ..Removal::default()
    };
    emptied.add(&mnt, 900, Ok(kept));
    emptied.add(
        Path::new("/c/file"),
        700,
        Ok(Removal {
            removed: true,
            ..Removal::default()
        }),
    );
    assert_eq!(emptied.freed, 700, "{emptied:?}");
    assert_eq!((emptied.tried, emptied.failed), (3, 0), "{emptied:?}");
    assert_eq!(emptied.left, vec![mnt]);
    assert!(emptied.complaint(Path::new("/c")).is_none());

    emptied.add(
        Path::new("/c/stuck"),
        100,
        Err(io::Error::from(io::ErrorKind::PermissionDenied)),
    );
    assert_eq!((emptied.tried, emptied.failed, emptied.freed), (4, 1, 700));
    let complaint = emptied.complaint(Path::new("/c")).unwrap();
    assert!(
        complaint.starts_with("Could not remove 1 of 4 item(s) in /c: /c/stuck: "),
        "{complaint}"
    );
}

#[test]
fn test_the_mounts_that_were_left_are_named_in_the_order_of_their_paths() {
    let emptied = Emptied {
        left: vec![
            PathBuf::from("/c/m"),
            PathBuf::from("/a/z"),
            PathBuf::from("/a/b/c"),
        ],
        ..Emptied::default()
    };
    assert_eq!(
        emptied.left_notes(),
        [
            "Kept /a/b/c: another file system is mounted there",
            "Kept /a/z: another file system is mounted there",
            "Kept /c/m: another file system is mounted there",
        ]
    );
    assert!(Emptied::default().left_notes().is_empty());
}

// ── What belongs to another user ──

// A test has no way to make a file that belongs to another user, but it can
// make one that cannot be removed, and say whose it is.

fn all_theirs(_path: &Path, _md: &fs::Metadata) -> bool {
    false
}

fn all_ours(_path: &Path, _md: &fs::Metadata) -> bool {
    true
}

/// Everything is ours but what is called `theirs`.
fn all_but_theirs(path: &Path, _md: &fs::Metadata) -> bool {
    path.file_name() != Some(OsStr::new("theirs"))
}

#[test]
fn test_an_entry_of_another_user_that_cannot_be_removed_is_left_and_is_no_failure() {
    if is_root() {
        return; // root can remove anything
    }
    let base = TestDir::new("theirs_whole");
    let parent = base.join("parent");
    put(&parent.join("file"), 4096);
    put(&parent.join("tree/inner/f"), 4096);
    // Nothing in `parent` can be unlinked, whoever it belongs to.
    chmod(&parent, 0o555);
    let none = Mounts::default();
    let file = remove_entry_as(&parent.join("file"), false, &none, &all_theirs);
    let tree = remove_entry_as(&parent.join("tree"), true, &none, &all_theirs);
    // Of ours, the same is a failure, as it always was.
    let mine = remove_entry_as(&parent.join("file"), false, &none, &all_ours);
    chmod(&parent, 0o755);

    let file = file.unwrap();
    assert!(!file.removed && file.left.is_empty(), "{file:?}");
    assert_eq!(file.foreign, vec![parent.join("file")]);
    assert_eq!(file.kept, on_disk(&parent.join("file")));
    let tree = tree.unwrap();
    assert!(!tree.removed, "{tree:?}");
    assert_eq!(tree.foreign, vec![parent.join("tree")]);
    // A directory that is shut to us was never part of what was measured.
    assert_eq!(tree.kept, 0);
    assert_eq!(mine.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert!(parent.join("file").exists() && parent.join("tree").exists());
}

#[test]
fn test_what_belongs_to_another_user_in_a_tree_of_ours_stays_and_the_rest_goes() {
    if is_root() {
        return;
    }
    let base = TestDir::new("theirs_nested");
    let entry = base.join("entry");
    put(&entry.join("a"), 5000);
    put(&entry.join("sub/b"), 5000);
    put(&entry.join("theirs/c"), 5000);
    // A directory that cannot be opened is not one whose access can be given
    // back, so it holds the tree up whatever is tried.
    chmod(&entry.join("theirs"), 0o000);
    let none = Mounts::default();
    let removal = remove_entry_as(&entry, true, &none, &all_but_theirs);
    // With all of it taken to be ours, what is left is the failure it was.
    let failure = remove_entry_as(&entry, true, &none, &all_ours);
    chmod(&entry.join("theirs"), 0o755);

    let removal = removal.unwrap();
    assert!(removal.removed, "{removal:?}");
    assert_eq!(removal.foreign, vec![entry.join("theirs")]);
    assert!(!entry.join("a").exists() && !entry.join("sub").exists());
    assert!(entry.join("theirs/c").is_file() && entry.is_dir());
    assert_eq!(failure.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn test_a_tree_with_nothing_of_another_user_s_in_it_goes_whole() {
    let base = TestDir::new("theirs_none");
    put(&base.join("entry/a"), 5000);
    put(&base.join("entry/sub/b"), 5000);
    let removal =
        remove_entry_as(&base.join("entry"), true, &Mounts::default(), &all_theirs).unwrap();
    assert!(removal.removed && removal.foreign.is_empty(), "{removal:?}");
    assert_eq!(removal.kept, 0);
    assert!(!base.join("entry").exists());
}

#[test]
fn test_what_stays_with_another_user_is_not_counted_as_freed_nor_as_a_failure() {
    let mut emptied = Emptied::default();
    let inner = PathBuf::from("/c/tree/theirs");
    emptied.add(
        Path::new("/c/tree"),
        1000,
        Ok(Removal {
            removed: true,
            foreign: vec![inner.clone()],
            kept: 400,
            ..Removal::default()
        }),
    );
    // A whole entry that is theirs frees nothing.
    let whole = PathBuf::from("/c/Shelly");
    emptied.add(
        &whole,
        300,
        Ok(Removal {
            foreign: vec![whole.clone()],
            kept: 300,
            ..Removal::default()
        }),
    );
    assert_eq!(emptied.freed, 600, "{emptied:?}");
    assert_eq!((emptied.tried, emptied.failed), (2, 0));
    assert!(emptied.complaint(Path::new("/c")).is_none());
    assert_eq!(emptied.foreign, vec![inner, whole]);
    // More kept than measured, which a changing tree can do, is not negative.
    emptied.add(
        Path::new("/c/odd"),
        100,
        Ok(Removal {
            removed: true,
            kept: 500,
            ..Removal::default()
        }),
    );
    assert_eq!(emptied.freed, 600, "{emptied:?}");
}

#[test]
fn test_what_was_left_to_another_user_is_named_in_the_order_of_its_paths() {
    let paths = [
        PathBuf::from("/c/b"),
        PathBuf::from("/a/z"),
        PathBuf::from("/c/a"),
    ];
    assert_eq!(
        foreign_notes(&paths),
        [
            "Kept /a/z: it belongs to another user",
            "Kept /c/a: it belongs to another user",
            "Kept /c/b: it belongs to another user",
        ]
    );
    assert!(foreign_notes(&[]).is_empty());
}

#[test]
fn test_a_directory_that_only_its_owner_can_write_to_and_that_is_not_empty_is_shut() {
    let base = TestDir::new("shut");
    let dir = base.join("d");
    put(&dir.join("f"), 10);
    let look = |p: &Path| fs::symlink_metadata(p).unwrap();
    chmod(&dir, 0o755);
    assert!(is_shut(&look(&dir), &dir, &all_theirs));
    // One of ours is not.
    assert!(!is_shut(&look(&dir), &dir, &all_ours));
    // Nor is one that group or others can write to: it may well be removable.
    chmod(&dir, 0o775);
    assert!(!is_shut(&look(&dir), &dir, &all_theirs));
    chmod(&dir, 0o757);
    assert!(!is_shut(&look(&dir), &dir, &all_theirs));
    chmod(&dir, 0o755);
    // An empty one can be removed by whoever owns what it is in.
    let empty = base.join("e");
    fs::create_dir(&empty).unwrap();
    assert!(!is_shut(&look(&empty), &empty, &all_theirs));
    // A file is not a directory, nor is a link to one.
    let file = dir.join("f");
    assert!(!is_shut(&look(&file), &file, &all_theirs));
    let link = base.join("link");
    std::os::unix::fs::symlink(&dir, &link).unwrap();
    assert!(!is_shut(&look(&link), &link, &all_theirs));
    // One that cannot be listed cannot be emptied either.
    if !is_root() {
        chmod(&dir, 0o000);
        let shut = is_shut(&look(&dir), &dir, &all_theirs);
        chmod(&dir, 0o755);
        assert!(shut);
    }
}

#[test]
fn test_what_the_user_made_is_the_user_s_and_what_root_owns_is_not() {
    if !Path::new("/proc/self/status").exists() {
        return;
    }
    let base = TestDir::new("own_uid");
    let file = base.join("f");
    fs::write(&file, b"x").unwrap();
    let mine = fs::symlink_metadata(&file).unwrap();
    assert_eq!(own_uid(), Some(mine.uid()));
    assert!(owned_by_the_user(&file, &mine));
    // `/` is root's. Root itself owns nothing in particular.
    let root_dir = fs::symlink_metadata("/").unwrap();
    assert_eq!(owned_by_the_user(Path::new("/"), &root_dir), is_root());
}

#[test]
fn test_the_root_directory_is_shut_to_a_user_and_open_to_root() {
    if !Path::new("/proc/self/status").exists() {
        return;
    }
    let root_dir = fs::symlink_metadata("/").unwrap();
    // Only for a `/` that others cannot write to, which is the usual one.
    if root_dir.mode() & 0o022 != 0 {
        return;
    }
    assert_eq!(is_shut_to_us(&root_dir, Path::new("/")), !is_root());
    // What the user made is never shut to the user.
    let base = TestDir::new("shut_to_us");
    put(&base.join("d/f"), 10);
    let own = fs::symlink_metadata(base.join("d")).unwrap();
    assert!(!is_shut_to_us(&own, &base.join("d")));
}

#[test]
fn test_what_is_shut_to_us_is_left_out_of_what_a_removal_frees() {
    let base = TestDir::new("size_removable");
    let entry = base.join("entry");
    put(&entry.join("a"), 5000);
    put(&entry.join("sub/b"), 5000);
    put(&entry.join("theirs/c"), 5000);
    chmod(&entry.join("theirs"), 0o755);
    let none = Mounts::default();
    let mine = on_disk(&entry.join("a")) + on_disk(&entry.join("sub/b"));
    let all = mine + on_disk(&entry.join("theirs/c"));
    // `theirs` is another user's, and only its owner can write to it.
    assert_eq!(tree_size(&entry, &none, Some(&all_but_theirs)), mine);
    // Plain, nothing is left out.
    assert_eq!(tree_size(&entry, &none, None), all);
    assert_eq!(dir_size_in(&entry, &none), all);
    // It is left out as the tree itself too, and nothing beside it is.
    assert_eq!(
        tree_size(&entry.join("theirs"), &none, Some(&all_but_theirs)),
        0
    );
    assert_eq!(
        tree_size(&entry.join("sub"), &none, Some(&all_but_theirs)),
        on_disk(&entry.join("sub/b"))
    );
    // Others can write to it: it may well be removable, so it counts.
    chmod(&entry.join("theirs"), 0o775);
    assert_eq!(tree_size(&entry, &none, Some(&all_but_theirs)), all);
    chmod(&entry.join("theirs"), 0o757);
    assert_eq!(tree_size(&entry, &none, Some(&all_but_theirs)), all);
    chmod(&entry.join("theirs"), 0o755);
    // All of it is ours: all of it counts.
    assert_eq!(tree_size(&entry, &none, Some(&all_ours)), all);
    // A file is not left out, whose it is.
    assert_eq!(
        tree_size(&entry.join("a"), &none, Some(&all_theirs)),
        on_disk(&entry.join("a"))
    );
}

#[test]
fn test_what_the_user_made_counts_in_full_toward_what_a_removal_frees() {
    let base = TestDir::new("size_own");
    put(&base.join("t/a"), 5000);
    put(&base.join("t/sub/b"), 5000);
    let none = Mounts::default();
    let size = dir_size_removable(&base.join("t"), &none);
    assert!(size > 0);
    assert_eq!(size, dir_size_in(&base.join("t"), &none));
}

#[test]
fn test_a_user_does_not_count_what_a_directory_of_roots_holds() {
    if is_root() || !Path::new("/proc/self/status").exists() {
        return;
    }
    // Somewhere small that root owns and only root can write to.
    let Ok(etc) = fs::symlink_metadata("/etc") else {
        return;
    };
    if !etc.is_dir() || etc.uid() != 0 || etc.mode() & 0o022 != 0 {
        return;
    }
    assert_eq!(dir_size_removable(Path::new("/etc"), &Mounts::default()), 0);
}

#[test]
fn test_what_is_kept_for_another_user_is_named_only_when_detail_is_asked_for() {
    const ME: &str =
        "utils::tests::test_what_is_kept_for_another_user_is_named_only_when_detail_is_asked_for";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        let (plain, detailed) = stdout.split_once("ASKED-FOR\n").expect(&stdout);
        assert!(!plain.contains("belongs to another user"), "{stdout}");
        let first = detailed
            .find("Kept /c/a: it belongs to another user")
            .expect(&stdout);
        let second = detailed
            .find("Kept /c/b: it belongs to another user")
            .expect(&stdout);
        assert!(first < second, "{stdout}");
        // What an emptied directory reports says it too.
        assert!(
            detailed.contains("Kept /d/Shelly: it belongs to another user"),
            "{stdout}"
        );
        return;
    }
    let paths = [PathBuf::from("/c/b"), PathBuf::from("/c/a")];
    let emptied = Emptied {
        foreign: vec![PathBuf::from("/d/Shelly")],
        ..Emptied::default()
    };
    mention_foreign(&paths);
    emptied.mention_left();
    println!("ASKED-FOR");
    set_verbose(true);
    mention_foreign(&paths);
    emptied.mention_left();
    println!("CHILD-RAN");
}

#[test]
fn test_root_and_an_unknown_user_take_everything_to_be_theirs() {
    // A user has what is theirs, and nothing of anyone else's, root's included.
    assert!(is_the_users(Some(1000), 1000));
    assert!(!is_the_users(Some(1000), 0));
    assert!(!is_the_users(Some(1000), 1001));
    // Root removes what it can reach, whoever owns it, and a user that
    // cannot be named is not told apart from the others.
    assert!(is_the_users(Some(0), 0));
    assert!(is_the_users(Some(0), 1000));
    assert!(is_the_users(None, 0));
    assert!(is_the_users(None, 1000));
}

#[test]
fn test_an_entry_that_is_gone_when_it_is_looked_at_is_not_kept_and_not_an_error() {
    let base = TestDir::new("gone_when_looked_at");
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let none = Mounts::default();
    let gone = left_to_others(&base.join("gone"), false, &none, &all_theirs, denied());
    assert_eq!(gone.unwrap(), Removal::default());
    // One that cannot be looked at for another reason is the failure it was.
    let odd = Path::new(<OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"a\0b"));
    let failure = left_to_others(odd, false, &none, &all_theirs, denied());
    assert_eq!(failure.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn test_only_a_refusal_for_want_of_permission_is_looked_at_again() {
    let base = TestDir::new("not_a_refusal");
    put(&base.join("file"), 100);
    // Said to be a directory, it is not one: that is an error of its own, and
    // whose it is makes no difference.
    let outcome = remove_entry_as(&base.join("file"), true, &Mounts::default(), &all_theirs);
    let why = outcome.unwrap_err();
    assert_ne!(why.kind(), io::ErrorKind::PermissionDenied);
    assert!(base.join("file").exists());
}

#[test]
fn test_the_walk_around_another_user_s_files_empties_a_tree_of_ours_whole() {
    let base = TestDir::new("around_others_plain");
    put(&base.join("entry/a"), 100);
    put(&base.join("entry/sub/b"), 100);
    put(&base.join("entry/sub/deeper/c"), 100);
    let denied = io::Error::from(io::ErrorKind::PermissionDenied);
    let removal =
        remove_around_others(&base.join("entry"), &Mounts::default(), &all_ours, denied).unwrap();
    assert!(removal.removed, "{removal:?}");
    assert!(removal.foreign.is_empty() && removal.left.is_empty());
    assert_eq!(removal.kept, 0);
    // The directory goes with what was in it, as nothing in it stayed.
    assert!(!base.join("entry").exists());
}

#[test]
fn test_what_stays_with_others_adds_up_across_the_entries_of_a_tree() {
    if is_root() {
        return; // root can remove anything
    }
    let base = TestDir::new("around_others_kept");
    let entry = base.join("entry");
    put(&entry.join("f1"), 5000);
    put(&entry.join("f2"), 7000);
    // Nothing can be unlinked from `entry`, and the files in it are not ours.
    chmod(&entry, 0o555);
    let only_the_entry = |path: &Path, _: &fs::Metadata| path == entry.as_path();
    let denied = io::Error::from(io::ErrorKind::PermissionDenied);
    let removal = remove_around_others(&entry, &Mounts::default(), &only_the_entry, denied);
    chmod(&entry, 0o755);

    let removal = removal.unwrap();
    let mut foreign = removal.foreign.clone();
    foreign.sort();
    assert_eq!(foreign, vec![entry.join("f1"), entry.join("f2")]);
    assert_eq!(
        removal.kept,
        on_disk(&entry.join("f1")) + on_disk(&entry.join("f2"))
    );
    // `entry` stays with what is in it.
    assert!(entry.join("f1").exists() && entry.join("f2").exists());
}

#[test]
fn test_what_stays_with_others_adds_up_around_a_mount_too() {
    if is_root() {
        return;
    }
    let base = TestDir::new("around_mounts_kept");
    let top = base.join("top");
    put(&top.join("f1"), 5000);
    put(&top.join("f2"), 7000);
    put(&top.join("m/keep"), 100);
    let m = top.join("m");
    chmod(&top, 0o555);
    let ours = |path: &Path, _: &fs::Metadata| path == top.as_path() || path == m.as_path();
    let removal = remove_around_mounts(&top, &Mounts::of(&[&m]), &ours);
    chmod(&top, 0o755);

    let removal = removal.unwrap();
    assert_eq!(removal.left, vec![m.clone()]);
    let mut foreign = removal.foreign.clone();
    foreign.sort();
    assert_eq!(foreign, vec![top.join("f1"), top.join("f2")]);
    assert_eq!(
        removal.kept,
        on_disk(&top.join("f1")) + on_disk(&top.join("f2"))
    );
}

#[test]
fn test_a_name_that_begins_like_a_mount_point_is_not_one() {
    let base = TestDir::new("mount_prefix");
    put(&base.join("m/keep"), 5000);
    put(&base.join("mm/x"), 5000);
    put(&base.join("m.c"), 5000);
    let m = base.join("m");
    let emptied = empty_dir(&base, &Mounts::of(&[&m])).unwrap();
    assert_eq!(emptied.left, vec![m.clone()]);
    assert_eq!(emptied.failed, 0, "{emptied:?}");
    assert!(m.join("keep").is_file());
    assert!(!base.join("mm").exists() && !base.join("m.c").exists());
}

#[test]
fn test_emptying_around_mounts_frees_what_the_preview_said() {
    let base = TestDir::new("mount_empty");
    let mounts = tree_with_two_mounts(&base);
    let preview = dir_size_in(&base, &mounts);
    assert!(preview > 0);
    let emptied = empty_dir(&base, &mounts).unwrap();
    assert_eq!(emptied.freed, preview, "{emptied:?}");
    // Leaving a mount alone is the job, not a failure.
    assert_eq!((emptied.tried, emptied.failed), (3, 0), "{emptied:?}");
    assert!(emptied.complaint(&base).is_none());
    let mut left = emptied.left.clone();
    left.sort();
    assert_eq!(left, vec![base.join("d/inner/m2"), base.join("m1")]);
    let mut remaining: Vec<String> = fs::read_dir(&base)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    remaining.sort();
    assert_eq!(remaining, ["d", "m1"]);
}

#[test]
fn test_a_cache_reached_through_a_link_is_still_emptied_around_its_mounts() {
    use std::os::unix::fs::symlink;
    let base = TestDir::new("mount_link");
    put(&base.join("real/cache/file"), 5000);
    put(&base.join("real/cache/mnt/keep"), 5000);
    symlink(base.join("real"), base.join("link")).unwrap();
    // The kernel lists the real path; the cache is asked for by the link, as
    // `/home/me/.cache` is on a system where `/home` is `/var/home`.
    let mnt = base.join("real/cache/mnt");
    let freed = rm_contents_with(&base.join("link/cache"), Ok(Mounts::of(&[&mnt])));
    assert!(freed > 0);
    assert!(!base.join("real/cache/file").exists());
    assert!(base.join("real/cache/mnt/keep").is_file());
}

#[test]
fn test_a_directory_on_the_way_to_a_mount_is_opened_just_enough_to_empty_it() {
    if is_root() {
        return; // root can remove anything
    }
    let base = TestDir::new("mount_perm");
    put(&base.join("top/f"), 5000);
    put(&base.join("top/m/keep"), 5000);
    let m = base.join("top/m");
    chmod(&base.join("top"), 0o555);
    let removal = remove_entry(&base.join("top"), true, &Mounts::of(&[&m]));
    let mode = mode_of(&base.join("top"));
    chmod(&base.join("top"), 0o755);
    let removal = removal.unwrap();
    assert!(removal.removed);
    assert!(!base.join("top/f").exists());
    assert!(base.join("top/m/keep").is_file());
    // It stays, so it got the owner's write access back and nothing else.
    assert_eq!(mode, 0o755);
}

#[test]
fn test_without_the_list_of_mounts_nothing_is_removed() {
    const ME: &str = "utils::tests::test_without_the_list_of_mounts_nothing_is_removed";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        assert!(
            stdout.contains("Could not read the list of mounts (no /proc here), so "),
            "{stdout}"
        );
        assert!(
            stdout.contains("FREED=0 STILL-THERE=true NEW-FAILURES=1"),
            "{stdout}"
        );
        return;
    }
    let base = TestDir::new("mount_nolist");
    put(&base.join("cache/file"), 5000);
    let before = failure_count();
    let freed = rm_contents_with(&base.join("cache"), Err(io::Error::other("no /proc here")));
    println!(
        "FREED={freed} STILL-THERE={} NEW-FAILURES={}",
        base.join("cache/file").exists(),
        failure_count() - before
    );
    fs::remove_dir_all(&base).unwrap();
    println!("CHILD-RAN");
}

#[test]
fn test_what_is_left_alone_is_said_and_is_not_a_failure() {
    const ME: &str = "utils::tests::test_what_is_left_alone_is_said_and_is_not_a_failure";
    if env::var_os(CHILD_ENV).is_none() {
        let stdout = child_stdout(ME);
        assert!(
            stdout.contains("another file system is mounted there"),
            "{stdout}"
        );
        assert!(stdout.contains("/cache/mnt"), "{stdout}");
        assert!(stdout.contains("NEW-FAILURES=0"), "{stdout}");
        return;
    }
    let base = TestDir::new("mount_said");
    put(&base.join("cache/file"), 5000);
    put(&base.join("cache/mnt/keep"), 5000);
    let before = failure_count();
    let mnt = base.join("cache/mnt");
    let freed = rm_contents_with(&base.join("cache"), Ok(Mounts::of(&[&mnt])));
    println!(
        "FREED={} NEW-FAILURES={}",
        freed > 0,
        failure_count() - before
    );
    fs::remove_dir_all(&base).unwrap();
    println!("CHILD-RAN");
}

// ── Sweeps: what root empties with `find` ──

/// What `sweep_with` ran, one entry per call, and what it answered when the
/// `find` it was handed answered `outcome`.
fn sweep_run(
    dir: &Path,
    what: Sweep,
    mounts: io::Result<Mounts>,
    outcome: bool,
) -> (bool, Vec<Vec<String>>) {
    let calls = std::cell::RefCell::new(Vec::new());
    let done = sweep_with(dir.to_str().unwrap(), what, mounts, &|args| {
        calls
            .borrow_mut()
            .push(args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>());
        outcome
    });
    (done, calls.into_inner())
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| word.to_string()).collect()
}

#[test]
fn test_a_sweep_is_find_on_the_real_path_that_stays_in_its_file_system() {
    use std::os::unix::fs::symlink;
    let base = TestDir::new("sweep_args");
    fs::create_dir_all(base.join("real/sub")).unwrap();
    symlink(base.join("real"), base.join("link")).unwrap();
    let real = base.join("real");
    let real = real.to_str().unwrap();
    for (what, tail) in [
        (Sweep::Contents, ["-mindepth", "1"]),
        (Sweep::Files, ["-type", "f"]),
    ] {
        // Asked for by the link; `find` does not follow one to start with.
        for outcome in [true, false] {
            let (done, calls) = sweep_run(&base.join("link"), what, Ok(Mounts::default()), outcome);
            assert_eq!(done, outcome, "the answer is find's");
            assert_eq!(
                calls,
                [words(&[real, "-xdev", tail[0], tail[1], "-delete"])]
            );
        }
    }
}

#[test]
fn test_a_directory_with_a_file_system_mounted_inside_it_is_not_swept() {
    let base = TestDir::new("sweep_inside");
    fs::create_dir_all(base.join("tree/deep/mnt")).unwrap();
    fs::create_dir_all(base.join("tree2")).unwrap();
    let (tree, deep, tree2) = (
        base.join("tree"),
        base.join("tree/deep/mnt"),
        base.join("tree2"),
    );
    for what in [Sweep::Files, Sweep::Contents] {
        let (done, calls) = sweep_run(&tree, what, Ok(Mounts::of(&[&deep])), true);
        assert!(!done && calls.is_empty(), "{what:?}: {calls:?}");
    }
    // The directory itself being a mount point is ordinary, and a neighbour whose
    // name begins the same is not inside it.
    let (done, calls) = sweep_run(
        &tree,
        Sweep::Contents,
        Ok(Mounts::of(&[&tree, &tree2])),
        true,
    );
    assert!(done && calls.len() == 1, "{calls:?}");
}

#[test]
fn test_a_sweep_needs_the_list_of_mounts_but_not_for_what_is_not_there() {
    let base = TestDir::new("sweep_edge");
    fs::create_dir_all(base.join("tree")).unwrap();
    let no_list = || Err(io::Error::other("no /proc here"));
    // No list is no answer: nothing is run, and it was not done.
    let (done, calls) = sweep_run(&base.join("tree"), Sweep::Files, no_list(), true);
    assert!(!done && calls.is_empty(), "{calls:?}");
    // Nothing there: nothing to empty, and no list or `find` is needed for that.
    let (done, calls) = sweep_run(&base.join("gone"), Sweep::Files, no_list(), false);
    assert!(done && calls.is_empty(), "{calls:?}");
    // A path that cannot be looked at is not one that is not there.
    fs::write(base.join("file"), b"x").unwrap();
    let (done, calls) = sweep_run(
        &base.join("file/inside"),
        Sweep::Files,
        Ok(Mounts::default()),
        true,
    );
    assert!(!done && calls.is_empty(), "{calls:?}");
}

#[test]
fn test_a_directory_whose_real_name_cannot_be_passed_on_is_not_swept() {
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::symlink;
    let base = TestDir::new("sweep_name");
    let odd = base.join(std::ffi::OsString::from_vec(b"odd-\xff".to_vec()));
    fs::create_dir_all(&odd).unwrap();
    symlink(&odd, base.join("link")).unwrap();
    let (done, calls) = sweep_run(
        &base.join("link"),
        Sweep::Files,
        Ok(Mounts::default()),
        true,
    );
    assert!(!done && calls.is_empty(), "{calls:?}");
}

/// Whether a real file system can be mounted here, in a namespace that goes
/// with the child: what it takes to try `find` on one without touching the
/// machine.
fn can_mount_privately(dir: &Path) -> bool {
    Command::new("unshare")
        .args(["-Urm", "sh", "-c", "mount -t tmpfs tmpfs \"$0\""])
        .arg(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .output()
        .is_ok_and(|out| out.status.success())
}

#[test]
fn test_find_with_these_arguments_stays_out_of_another_file_system() {
    let base = TestDir::new("sweep_real_find");
    if !can_mount_privately(&base) {
        eprintln!("skipped: this machine gives no private mount namespace");
        return;
    }
    // A tmpfs is mounted inside the tree, with what must survive in it. Run as
    // the arguments say, `find` empties the rest and leaves what is mounted.
    const SCRIPT: &str = r#"
            T=$1
            mkdir -p "$T/sub" "$T/mnt"
            echo a > "$T/f1"; echo b > "$T/sub/f2"
            mount -t tmpfs tmpfs "$T/mnt" || exit 90
            echo precious > "$T/mnt/precious"
            find "$@" > /dev/null 2>&1
            find "$T" -mindepth 1 | sort
        "#;
    let tree = base.join("tree");
    let tree = tree.to_str().unwrap();
    for (what, left) in [
        (Sweep::Contents, vec!["/mnt", "/mnt/precious"]),
        (Sweep::Files, vec!["/mnt", "/mnt/precious", "/sub"]),
    ] {
        let out = Command::new("unshare")
            .args(["-Urm", "sh", "-c", SCRIPT, "sh"])
            .args(sweep_args(tree, what))
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        let shown = String::from_utf8_lossy(&out.stdout).into_owned();
        let want: Vec<String> = left.iter().map(|rest| format!("{tree}{rest}")).collect();
        assert_eq!(shown.lines().collect::<Vec<_>>(), want, "{what:?}: {out:?}");
        // The mount was made in the child's namespace, so none of it is here.
        let _ = fs::remove_dir_all(tree);
    }
}

// ── Variables that hold text ──

#[test]
fn test_a_variable_that_is_not_text_is_an_error_and_not_one_that_is_not_set() {
    use std::os::unix::ffi::OsStringExt;
    assert_eq!(
        text_of("X", Ok("a:b".to_string())),
        Ok(Some("a:b".to_string()))
    );
    // Set to nothing is set.
    assert_eq!(text_of("X", Ok(String::new())), Ok(Some(String::new())));
    assert_eq!(text_of("X", Err(env::VarError::NotPresent)), Ok(None));
    let bytes = std::ffi::OsString::from_vec(vec![b'a', 0xff]);
    assert_eq!(
        text_of("X", Err(env::VarError::NotUnicode(bytes))),
        Err("X is not valid UTF-8".to_string())
    );
}

#[test]
fn a_scan_counts_on_one_line_and_wipes_it() {
    let mut drawn = Vec::new();
    {
        let mut scanning = Scanning::new(Some(&mut drawn), Duration::ZERO);
        scanning.file();
        scanning.file();
    }
    let drawn = String::from_utf8(drawn).unwrap();
    assert!(drawn.contains("Scanning... 1 files"), "{drawn:?}");
    assert!(drawn.contains("Scanning... 2 files"), "{drawn:?}");
    assert!(!drawn.contains('\n'), "{drawn:?}");
    assert!(drawn.ends_with("\r\x1b[K"), "{drawn:?}");
}

#[test]
fn a_quick_scan_draws_nothing() {
    let mut drawn = Vec::new();
    {
        let mut scanning = Scanning::new(Some(&mut drawn), Duration::from_secs(3600));
        scanning.file();
    }
    assert!(drawn.is_empty(), "{drawn:?}");
}

#[test]
fn every_file_of_a_tree_is_counted() {
    let d = TestDir::new("counted");
    let tree = d.join("tree");
    fs::create_dir_all(tree.join("a/b")).unwrap();
    for file in ["one", "a/two", "a/b/three"] {
        fs::write(tree.join(file), "x").unwrap();
    }
    let mut seen = 0;
    dir_size_removable_counted(&tree, &Mounts::default(), &mut |_| seen += 1);
    assert_eq!(seen, 3);
}

#[test]
fn test_a_checked_directory_that_became_a_link_is_not_swept() {
    let tmp = TestDir::new("sweep_resolved");
    let base = fs::canonicalize(tmp.join("")).unwrap();
    let (kept, checked) = (base.join("kept"), base.join("checked"));
    fs::create_dir_all(&kept).unwrap();
    let ran = std::cell::Cell::new(false);
    let sweep = |dir: &Path| {
        sweep_resolved_with(
            dir.to_str().unwrap(),
            Sweep::Contents,
            Ok(Mounts::of(&[])),
            &|_| {
                ran.set(true);
                true
            },
        )
    };
    std::os::unix::fs::symlink(&kept, &checked).unwrap();
    assert!(!sweep(&checked));
    assert!(!ran.get(), "find ran on where the link leads");
    assert!(sweep(&kept));
    assert!(ran.get());
}

#[test]
fn test_roots_listing_counts_a_file_once_and_only_with_all_its_names() {
    // One file, one with both its names listed, one with a name elsewhere.
    let listing = "10 1 8\n11 2 16\n11 2 16\n12 2 32\nnot a line\n";
    assert_eq!(size_of_listing(listing), (8 + 16) * 512);
    assert_eq!(size_of_listing(""), 0);
}

#[test]
fn test_a_directory_we_cannot_read_hides_from_us() {
    let tmp = TestDir::new("hides");
    let (top, link) = (tmp.join("top"), tmp.join("link"));
    let locked = top.join("category/locked");
    fs::create_dir_all(&locked).unwrap();
    assert!(!hides_from_us(&top));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it whatever its mode says, and then nothing is hidden.
    let closed = fs::read_dir(&locked).is_err();
    assert_eq!(hides_from_us(&top), closed);
    std::os::unix::fs::symlink(&top, &link).unwrap();
    assert!(!hides_from_us(&link));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
}
