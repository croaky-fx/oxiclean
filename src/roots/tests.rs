use super::*;
use crate::fixture::make_dirs;
use crate::testdir::TestDir;
use std::os::unix::fs::{symlink, PermissionsExt};

fn mkdir(path: impl AsRef<Path>) -> PathBuf {
    make_dirs(path.as_ref());
    path.as_ref().to_path_buf()
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// The ids that own whatever a test creates in `dir`.
fn owner_of(dir: &Path) -> Ids {
    let md = fs::metadata(dir).unwrap();
    Ids {
        uid: md.uid(),
        gid: md.gid(),
    }
}

/// A machine whose only system locations are the ones a test names.
fn context(home: Option<&Path>, ids: Option<Ids>) -> Context {
    Context {
        home: home.map(Path::to_path_buf),
        ids,
        named: Vec::new(),
        system_dirs: Vec::new(),
        system_trees: Vec::new(),
        cache_places: Vec::new(),
    }
}

fn why(result: Result<PathBuf, Reject>) -> String {
    match result {
        Err(Reject::Unsafe(why)) => why,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

const ALL: [Source; 3] = [Source::Home, Source::Env, Source::System];

// ── who is running us ───────────────────────────────

#[test]
fn parse_ids_takes_the_effective_pair() {
    let status = "Name:\tx\nUid:\t1000\t1001\t1002\t1003\nGid:\t2000\t2001\t2002\t2003\n";
    assert_eq!(
        parse_ids(status),
        Some(Ids {
            uid: 1001,
            gid: 2001
        })
    );
}

#[test]
fn parse_ids_gives_up_on_anything_odd() {
    assert_eq!(parse_ids(""), None);
    assert_eq!(parse_ids("Uid:\t1\t2\t3\t4\n"), None, "no Gid line");
    assert_eq!(parse_ids("Gid:\t1\t2\t3\t4\n"), None, "no Uid line");
    assert_eq!(parse_ids("Uid:\t1\nGid:\t1\t2\n"), None, "Uid too short");
    assert_eq!(
        parse_ids("Uid:\t1\tx\t3\t4\nGid:\t1\t2\t3\t4\n"),
        None,
        "not a number"
    );
}

#[test]
fn this_process_can_say_who_it_is() {
    if Path::new("/proc/self/status").exists() {
        assert!(effective_ids().is_some());
    }
}

// ── rule 1: absolute, present, a directory ──────────

#[test]
fn a_relative_path_is_never_a_root() {
    let d = TestDir::new("relative");
    let c = context(Some(&d), Some(owner_of(&d)));
    for source in ALL {
        for path in ["cache", "./cache", "..", ""] {
            assert!(
                why(check(&c, Path::new(path), source)).contains("not an absolute path"),
                "{path:?} via {source:?}"
            );
        }
    }
}

#[test]
fn nothing_there_is_missing_not_unsafe() {
    let d = TestDir::new("missing");
    let c = context(Some(&d), Some(owner_of(&d)));
    for source in ALL {
        assert_eq!(check(&c, &d.join("nope"), source), Err(Reject::Missing));
    }
}

#[test]
fn a_path_that_cannot_be_followed_is_refused_not_called_missing() {
    // Missing says there is nothing to clean. A link that leads back to
    // itself is not that: something is there, and it has to be said.
    let d = TestDir::new("loop");
    let c = context(Some(&d), Some(owner_of(&d)));
    let (a, b) = (d.join("a"), d.join("b"));
    symlink(&b, &a).unwrap();
    symlink(&a, &b).unwrap();
    for source in ALL {
        assert!(
            why(check(&c, &a, source)).contains("cannot be resolved"),
            "via {source:?}"
        );
    }
}

#[test]
fn a_file_is_not_a_root() {
    let d = TestDir::new("file");
    let c = context(None, Some(owner_of(&d)));
    let file = d.join("plain");
    fs::write(&file, "x").unwrap();
    for source in ALL {
        assert!(why(check(&c, &file, source)).contains("not a directory"));
    }
}

// ── rule 2: home and system directories, and their parents ──

#[test]
fn the_home_directory_and_its_parents_are_off_limits() {
    let d = TestDir::new("home");
    let home = mkdir(d.join("a/b/home"));
    let c = context(Some(&home), Some(owner_of(&d)));
    for source in ALL {
        assert!(why(check(&c, &home, source)).contains("it is your home directory"));
        for parent in [home.parent().unwrap(), &*d] {
            assert!(
                why(check(&c, parent, source)).contains("contains your home directory"),
                "{parent:?} via {source:?}"
            );
        }
    }
}

#[test]
fn a_directory_below_home_is_fine() {
    let d = TestDir::new("below");
    let home = mkdir(d.join("home"));
    let cache = mkdir(home.join(".cache"));
    let c = context(Some(&home), Some(owner_of(&d)));
    for source in ALL {
        assert_eq!(check(&c, &cache, source), Ok(cache.clone()));
    }
}

#[test]
fn named_system_directories_and_their_parents_are_off_limits() {
    let d = TestDir::new("sysdirs");
    let srv = mkdir(d.join("srv"));
    let mut c = context(None, Some(owner_of(&d)));
    c.system_dirs = vec![srv.clone()];
    for source in ALL {
        assert!(why(check(&c, &srv, source)).contains("it is a system directory"));
        assert!(why(check(&c, &d, source)).contains("contains a system directory"));
        // Only the directory itself is protected, not what is below it.
        let below = mkdir(srv.join("cache"));
        assert_eq!(check(&c, &below, source), Ok(below.clone()));
    }
}

// ── rule 3: settings, data, keys and personal folders ──

#[test]
fn settings_data_keys_and_personal_folders_are_off_limits() {
    let d = TestDir::new("reserved");
    let home = mkdir(d.join("home"));
    let c = context(Some(&home), Some(owner_of(&d)));
    for (relative, what) in RESERVED_UNDER_HOME {
        let dir = mkdir(home.join(relative));
        for source in ALL {
            let reason = why(check(&c, &dir, source));
            assert!(reason.contains(what), "{relative}: {reason}");
        }
        // A directory inside one is the user's own business, but for `.config`.
        if *relative != ".config" {
            let below = mkdir(dir.join("cache"));
            assert_eq!(check(&c, &below, Source::Env), Ok(below.clone()));
        }
    }
}

#[test]
fn a_variable_names_nothing_inside_the_configuration_directory() {
    let d = TestDir::new("in_config");
    let home = mkdir(d.join("home"));
    let mut c = context(Some(&home), Some(owner_of(&d)));
    let elsewhere = mkdir(home.join("settings"));
    c.named = vec![("XDG_CONFIG_HOME", elsewhere.clone())];
    for inside in [
        mkdir(home.join(".config/gh")),
        mkdir(home.join(".config/app/cache")),
        mkdir(elsewhere.join("app")),
    ] {
        let reason = why(check(&c, &inside, Source::Env));
        assert!(reason.contains("logins"), "{inside:?}: {reason}");
        // What we build below `$HOME` ourselves is not a variable's say.
        assert_eq!(check(&c, &inside, Source::Home), Ok(inside.clone()));
    }
    // A configuration directory set to the home directory refuses nothing more.
    c.named = vec![("XDG_CONFIG_HOME", home.clone())];
    let cache = mkdir(home.join("caches"));
    assert_eq!(check(&c, &cache, Source::Env), Ok(cache.clone()));
}

#[test]
fn nothing_in_a_place_for_secrets_is_a_cache() {
    let d = TestDir::new("secrets");
    let home = mkdir(d.join("home"));
    let c = context(Some(&home), Some(owner_of(&d)));
    for (relative, what) in SECRETS_UNDER_HOME {
        let dir = mkdir(home.join(relative));
        let deep = mkdir(dir.join("a/cache"));
        for source in ALL {
            for root in [&dir, &deep] {
                let reason = why(check(&c, root, source));
                assert!(reason.contains(what), "{relative}: {reason}");
            }
        }
        // A name that only begins the same way is another directory.
        let beside = mkdir(home.join(format!("{relative}-cache")));
        assert_eq!(check(&c, &beside, Source::Env), Ok(beside.clone()));
    }
}

#[test]
fn a_link_does_not_hide_a_place_for_secrets() {
    let d = TestDir::new("secret-links");
    let home = mkdir(d.join("home"));
    let c = context(Some(&home), Some(owner_of(&d)));

    // The keys live elsewhere and `~/.ssh` leads there: what is in them, and
    // the directory that holds them, are both refused.
    let dotfiles = mkdir(d.join("dotfiles"));
    let inside = mkdir(dotfiles.join("ssh/sockets"));
    symlink(dotfiles.join("ssh"), home.join(".ssh")).unwrap();
    for source in ALL {
        let reason = why(check(&c, &inside, source));
        assert!(reason.contains("it is inside ~/.ssh"), "{reason}");
        let reason = why(check(&c, &dotfiles, source));
        assert!(reason.contains("it contains ~/.ssh"), "{reason}");
    }

    // A link from somewhere harmless into the keys is the keys.
    let link = d.join("innocent");
    symlink(&inside, &link).unwrap();
    let reason = why(check(&c, &link, Source::Env));
    assert!(reason.contains("it is inside ~/.ssh"), "{reason}");
}

#[test]
fn the_locations_the_environment_names_are_off_limits() {
    let d = TestDir::new("named");
    let state = mkdir(d.join("xdg-state"));
    let runtime = mkdir(d.join("run-user"));
    let other = mkdir(d.join("other"));
    let mut c = context(None, Some(owner_of(&d)));
    c.named = vec![
        ("XDG_STATE_HOME", state.clone()),
        ("XDG_RUNTIME_DIR", runtime.clone()),
        ("XDG_DATA_HOME", d.join("not-created")),
    ];
    for source in ALL {
        assert!(why(check(&c, &state, source)).contains("XDG_STATE_HOME"));
        assert!(why(check(&c, &runtime, source)).contains("XDG_RUNTIME_DIR"));
        assert_eq!(check(&c, &other, source), Ok(other.clone()));
    }
}

// ── symlinks ────────────────────────────────────────

#[test]
fn a_symlink_cannot_launder_a_forbidden_target() {
    let d = TestDir::new("links");
    let home = mkdir(d.join("home"));
    mkdir(home.join("Documents"));
    symlink(&home, home.join("alias")).unwrap();
    symlink(home.join("Documents"), home.join("docs")).unwrap();
    symlink(&d, home.join("up")).unwrap();
    let c = context(Some(&home), Some(owner_of(&d)));
    for source in ALL {
        assert!(why(check(&c, &home.join("alias"), source)).contains("your home directory"));
        assert!(why(check(&c, &home.join("docs"), source)).contains("Documents"));
        assert!(why(check(&c, &home.join("up"), source)).contains("contains your home"));
    }
}

#[test]
fn a_dotfile_symlinked_settings_directory_is_still_settings() {
    // `~/.config -> ~/dotfiles/config` is how dotfile managers lay it out.
    let d = TestDir::new("dotfiles");
    let home = mkdir(d.join("home"));
    let real = mkdir(home.join("dotfiles/config"));
    symlink(&real, home.join(".config")).unwrap();
    let c = context(Some(&home), Some(owner_of(&d)));
    for source in ALL {
        assert!(why(check(&c, &real, source)).contains("where your settings live"));
    }
}

#[test]
fn the_answer_is_the_resolved_path() {
    let d = TestDir::new("resolved");
    let home = mkdir(d.join("home"));
    let target = mkdir(d.join("elsewhere/cache"));
    symlink(&target, home.join(".cache")).unwrap();
    let c = context(Some(&home), Some(owner_of(&d)));
    for source in ALL {
        assert_eq!(check(&c, &home.join(".cache"), source), Ok(target.clone()));
    }
}

// ── which directory it was ──────────────────────────

#[test]
fn a_vetted_directory_knows_when_it_is_not_the_one_that_passed() {
    let d = TestDir::new("vetted");
    let home = mkdir(d.join("home"));
    let cache = mkdir(d.join("data/cache"));
    symlink(&cache, home.join(".cache")).unwrap();
    let c = context(Some(&home), Some(owner_of(&d)));

    let vetted = vet(&c, &home.join(".cache"), Source::Home).unwrap();
    assert_eq!(vetted.path, cache);
    assert!(vetted.unchanged());
    // What is put into it, or taken out, does not make it another directory.
    fs::write(cache.join("file"), "x").unwrap();
    assert!(vetted.unchanged());
    fs::remove_file(cache.join("file")).unwrap();
    assert!(vetted.unchanged());

    // Renamed away, the path leads nowhere; with another directory put in its
    // place, it leads to one that was never looked at.
    fs::rename(&cache, d.join("data/old")).unwrap();
    assert!(!vetted.unchanged());
    mkdir(&cache);
    assert!(!vetted.unchanged());
}

#[test]
fn a_link_put_in_the_place_of_a_vetted_directory_is_not_it() {
    let d = TestDir::new("vetted-link");
    let home = mkdir(d.join("home"));
    let cache = mkdir(d.join("cache"));
    let c = context(Some(&home), Some(owner_of(&d)));
    let vetted = vet(&c, &cache, Source::Env).unwrap();
    assert!(vetted.unchanged());
    // The link leads to a directory that exists, and to the home directory,
    // which could never have passed.
    for target in [mkdir(d.join("elsewhere")), home.clone()] {
        fs::remove_dir(&cache).ok();
        fs::remove_file(&cache).ok();
        symlink(&target, &cache).unwrap();
        assert!(!vetted.unchanged(), "a link to {target:?}");
    }
}

#[test]
fn vet_refuses_what_check_refuses_and_check_answers_with_its_path() {
    let d = TestDir::new("vet-refused");
    let home = mkdir(d.join("home"));
    let c = context(Some(&home), Some(owner_of(&d)));
    for source in ALL {
        assert!(matches!(vet(&c, &home, source), Err(Reject::Unsafe(_))));
        assert!(matches!(
            vet(&c, &d.join("nope"), source),
            Err(Reject::Missing)
        ));
        let ok = mkdir(d.join("fine"));
        assert_eq!(vet(&c, &ok, source).unwrap().path, ok);
        assert_eq!(check(&c, &ok, source), Ok(ok));
    }
}

// ── rule 4: system trees ────────────────────────────

#[test]
fn nothing_inside_a_system_tree_is_a_root() {
    let d = TestDir::new("trees");
    let usr = mkdir(d.join("usr"));
    let share = mkdir(usr.join("share"));
    let mut c = context(None, Some(owner_of(&d)));
    c.system_trees = vec![usr.clone()];
    for source in ALL {
        for path in [&usr, &share] {
            assert!(
                why(check(&c, path, source)).contains("inside a system directory"),
                "{path:?}"
            );
        }
    }
}

#[test]
fn a_home_directory_in_a_system_tree_exempts_what_is_under_it() {
    // Service accounts live in places like /var/lib/jenkins.
    let d = TestDir::new("service");
    let usr = mkdir(d.join("usr"));
    let home = mkdir(usr.join("svc"));
    let cache = mkdir(home.join(".cache"));
    let share = mkdir(usr.join("share"));
    let mut c = context(Some(&home), Some(owner_of(&d)));
    c.system_trees = vec![usr.clone()];
    for source in ALL {
        assert_eq!(check(&c, &cache, source), Ok(cache.clone()));
        assert!(why(check(&c, &share, source)).contains("inside a system directory"));
    }
}

#[test]
fn a_home_directory_of_slash_exempts_nothing() {
    // Everything is "under" /, so the exemption would swallow the rule.
    let d = TestDir::new("slashhome");
    let usr = mkdir(d.join("usr"));
    let share = mkdir(usr.join("share"));
    let mut c = context(Some(Path::new("/")), Some(owner_of(&d)));
    c.system_trees = vec![usr];
    for source in ALL {
        assert!(why(check(&c, &share, source)).contains("inside a system directory"));
    }
}

// ── rule 5: roots from the environment ──────────────

#[test]
fn another_accounts_directory_is_refused_for_env_roots_only() {
    let d = TestDir::new("owner");
    let dir = mkdir(d.join("cache"));
    let me = owner_of(&d);
    let stranger = Ids {
        uid: me.uid + 1,
        ..me
    };
    let c = context(None, Some(stranger));
    assert!(why(check(&c, &dir, Source::Env)).contains("not to you"));
    assert_eq!(check(&c, &dir, Source::Home), Ok(dir.clone()));
}

#[test]
fn root_does_not_stand_in_for_the_owner_of_home() {
    // `sudo -E`: root, with the HOME of whoever ran sudo. What the
    // environment names in their home is theirs, not root's to empty.
    let d = TestDir::new("sudo");
    let home = mkdir(d.join("home"));
    let dir = mkdir(d.join("cache"));
    let me = owner_of(&d);
    let root_like = Ids {
        uid: me.uid + 1,
        ..me
    };
    let c = context(Some(&home), Some(root_like));
    assert!(why(check(&c, &dir, Source::Env)).contains("not to you"));
}

#[test]
fn a_world_writable_env_root_is_refused() {
    let d = TestDir::new("world");
    let dir = mkdir(d.join("cache"));
    let c = context(None, Some(owner_of(&d)));
    for mode in [0o777, 0o757, 0o703] {
        chmod(&dir, mode);
        assert!(
            why(check(&c, &dir, Source::Env)).contains("anyone can write"),
            "{mode:o}"
        );
        assert_eq!(check(&c, &dir, Source::Home), Ok(dir.clone()), "{mode:o}");
    }
    for mode in [0o700, 0o755, 0o775] {
        chmod(&dir, mode);
        assert_eq!(check(&c, &dir, Source::Env), Ok(dir.clone()), "{mode:o}");
    }
}

#[test]
fn a_group_writable_env_root_needs_the_users_own_group() {
    let d = TestDir::new("group");
    let dir = mkdir(d.join("cache"));
    let me = owner_of(&d);
    chmod(&dir, 0o775);
    let own = context(None, Some(me));
    assert_eq!(check(&own, &dir, Source::Env), Ok(dir.clone()));

    let other_group = context(
        None,
        Some(Ids {
            gid: me.gid + 1,
            ..me
        }),
    );
    assert!(why(check(&other_group, &dir, Source::Env)).contains("members of group"));
    assert_eq!(check(&other_group, &dir, Source::Home), Ok(dir.clone()));

    // Not group-writable: whose group it is does not matter.
    chmod(&dir, 0o755);
    assert_eq!(check(&other_group, &dir, Source::Env), Ok(dir.clone()));
}

#[test]
fn without_knowing_who_we_are_env_roots_fail_closed() {
    let d = TestDir::new("noids");
    let dir = mkdir(d.join("cache"));
    let c = context(None, None);
    assert!(why(check(&c, &dir, Source::Env)).contains("could not be determined"));
    assert_eq!(check(&c, &dir, Source::Home), Ok(dir.clone()));
}

// ── roots the system keeps ──────────────────────────

#[test]
fn a_system_cache_is_not_asked_whose_it_is() {
    // Gentoo's distfiles belong to root and the portage group.
    let d = TestDir::new("system-owner");
    let dir = mkdir(d.join("distfiles"));
    let me = owner_of(&d);
    let other_group = Ids {
        gid: me.gid + 1,
        ..me
    };
    let c = context(None, Some(other_group));
    for mode in [0o700, 0o775, 0o777] {
        chmod(&dir, mode);
        assert_eq!(check(&c, &dir, Source::System), Ok(dir.clone()), "{mode:o}");
    }
    // And it does not need to be known who is running us.
    let nobody = context(None, None);
    assert_eq!(check(&nobody, &dir, Source::System), Ok(dir.clone()));
}

#[test]
fn where_a_systems_caches_live_inside_a_system_tree_is_fine_for_a_system_root() {
    // /usr/portage/distfiles, inside /usr.
    let d = TestDir::new("cache-places");
    let usr = mkdir(d.join("usr"));
    let portage = mkdir(usr.join("portage"));
    let distfiles = mkdir(portage.join("distfiles"));
    let share = mkdir(usr.join("share"));
    let mut c = context(None, Some(owner_of(&d)));
    c.system_trees = vec![usr.clone()];
    c.cache_places = vec![portage.clone()];

    assert_eq!(check(&c, &distfiles, Source::System), Ok(distfiles.clone()));
    // Only for the system's own roots.
    for source in [Source::Home, Source::Env] {
        assert!(why(check(&c, &distfiles, source)).contains("inside a system directory"));
    }
    // What is below the place, not the place itself, and nothing else in the tree.
    assert!(why(check(&c, &portage, Source::System)).contains("inside a system directory"));
    assert!(why(check(&c, &share, Source::System)).contains("inside a system directory"));
    assert!(why(check(&c, &usr, Source::System)).contains("inside a system directory"));
}

#[test]
fn a_link_into_a_systems_caches_is_judged_by_where_it_leads() {
    let d = TestDir::new("cache-places-link");
    let usr = mkdir(d.join("usr"));
    let portage = mkdir(usr.join("portage"));
    let distfiles = mkdir(portage.join("distfiles"));
    let share = mkdir(usr.join("share"));
    let outside = d.join("distfiles-link");
    symlink(&distfiles, &outside).unwrap();
    let into_share = d.join("share-link");
    symlink(&share, &into_share).unwrap();
    let mut c = context(None, Some(owner_of(&d)));
    c.system_trees = vec![usr];
    c.cache_places = vec![portage];

    assert_eq!(check(&c, &outside, Source::System), Ok(distfiles));
    assert!(why(check(&c, &into_share, Source::System)).contains("inside a system directory"));
}

// ── the real machine ────────────────────────────────

#[test]
fn the_real_lists_refuse_the_obvious_disasters() {
    let mut c = Context::from_env();
    // The home directory is checked first, and on most machines it sits
    // under /home, so with a real $HOME the reason for `/home` would be
    // "contains your home directory". The verdict on system paths must not
    // depend on whose machine this is, so take it out of the picture.
    c.home = None;

    // Spelled out rather than read from the lists: this is the specification
    // they have to meet, whether or not the directory exists on this machine.
    let dirs = [
        "/",
        "/bin",
        "/boot",
        "/dev",
        "/etc",
        "/home",
        "/lib",
        "/lib32",
        "/lib64",
        "/libx32",
        "/media",
        "/mnt",
        "/nix",
        "/opt",
        "/proc",
        "/root",
        "/run",
        "/run/user",
        "/sbin",
        "/srv",
        "/sys",
        "/tmp",
        "/usr",
        "/var",
        "/var/cache",
        "/var/lib",
        "/var/log",
        "/var/tmp",
    ];
    let trees = [
        "/bin",
        "/boot",
        "/dev",
        "/etc",
        "/lib",
        "/lib32",
        "/lib64",
        "/libx32",
        "/nix/store",
        "/proc",
        "/sbin",
        "/sys",
        "/usr",
    ];
    for dir in dirs {
        assert!(
            c.system_dirs.iter().any(|d| d == Path::new(dir)),
            "{dir} is not listed as a system directory"
        );
    }
    for tree in trees {
        assert!(
            c.system_trees.iter().any(|d| d == Path::new(tree)),
            "{tree} is not listed as a system tree"
        );
    }

    // And the lists do what they say, where the directory is there to ask.
    for source in ALL {
        for path in dirs.into_iter().chain(["/usr/lib", "/usr/share"]) {
            if Path::new(path).is_dir() {
                assert!(
                    why(check(&c, Path::new(path), source)).contains("system directory"),
                    "{path} via {source:?}"
                );
            }
        }
    }
}

#[test]
fn the_real_lists_name_where_a_systems_caches_may_lie_inside_a_system_tree() {
    let c = Context::from_env();
    let portage = Path::new("/usr/portage");
    assert!(c.cache_places.iter().any(|place| place == portage));
    // That is the point of the list: it is inside /usr, which is a tree.
    assert!(c.system_trees.iter().any(|tree| portage.starts_with(tree)));
}

#[test]
fn every_place_that_must_never_be_a_cache_is_listed() {
    // Spelled out for the same reason: the table above is checked against
    // itself by the test that walks it.
    for relative in [
        ".config",
        ".local",
        ".local/share",
        ".local/state",
        "Desktop",
        "Documents",
        "Downloads",
        "Music",
        "Pictures",
        "Public",
        "Templates",
        "Videos",
    ] {
        assert!(
            RESERVED_UNDER_HOME.iter().any(|(r, _)| *r == relative),
            "~/{relative} is not protected"
        );
    }
}

#[test]
fn every_place_that_holds_secrets_is_listed() {
    for relative in [
        ".ssh",
        ".gnupg",
        ".password-store",
        ".local/share/keyrings",
        ".local/share/kwalletd",
        ".aws",
        ".kube",
    ] {
        assert!(
            SECRETS_UNDER_HOME.iter().any(|(r, _)| *r == relative),
            "~/{relative} is not protected"
        );
    }
}

#[test]
fn symlinked_system_paths_are_listed_under_both_names() {
    let d = TestDir::new("realpaths");
    let real = mkdir(d.join("var-home"));
    let link = d.join("home");
    symlink(&real, &link).unwrap();
    // Given only the symlink, the list must also hold where it leads.
    let list = with_real_paths(&[link.to_str().unwrap()]);
    assert!(list.contains(&link) && list.contains(&real), "{list:?}");
    assert_eq!(list.len(), 2, "{list:?}");
    // Given a path that is already real, there is nothing to add.
    let list = with_real_paths(&[real.to_str().unwrap()]);
    assert_eq!(list, vec![real.clone()]);
    // Both names given: each appears once.
    let list = with_real_paths(&[link.to_str().unwrap(), real.to_str().unwrap()]);
    assert_eq!(list.len(), 2, "no duplicates: {list:?}");
}

#[test]
fn two_links_to_one_place_list_it_once() {
    // `/lib` and `/lib64` both lead to `/usr/lib` on Arch.
    let d = TestDir::new("twolinks");
    let real = mkdir(d.join("usr-lib"));
    let (one, two) = (d.join("lib"), d.join("lib64"));
    symlink(&real, &one).unwrap();
    symlink(&real, &two).unwrap();
    let list = with_real_paths(&[one.to_str().unwrap(), two.to_str().unwrap()]);
    assert_eq!(list.len(), 3, "{list:?}");
    assert!([&real, &one, &two].iter().all(|p| list.contains(p)));
}

// ── the real names of the system locations ──────────

#[test]
fn a_location_is_listed_with_the_place_its_link_leads_to() {
    let d = TestDir::new("real_names");
    let real = mkdir(d.join("usr/bin"));
    let link = d.join("bin");
    symlink(&real, &link).unwrap();
    // The place it leads to first, then the name it was given.
    assert_eq!(
        with_real_paths(&[link.to_str().unwrap()]),
        vec![real.canonicalize().unwrap(), link]
    );
}

#[test]
fn a_location_is_listed_once_however_many_names_reach_it() {
    let d = TestDir::new("real_names_once");
    let real = mkdir(d.join("real"));
    let (one, two) = (d.join("one"), d.join("two"));
    symlink(&real, &one).unwrap();
    symlink(&real, &two).unwrap();
    let names = [&real, &one, &two, &real, &one].map(|p| p.to_str().unwrap());
    let listed = with_real_paths(&names);

    let mut once = listed.clone();
    once.sort();
    once.dedup();
    assert_eq!(once.len(), listed.len(), "{listed:?}");
    for place in [&real.canonicalize().unwrap(), &one, &two] {
        assert!(listed.contains(place), "{place:?} missing from {listed:?}");
    }
}

#[test]
fn a_location_that_is_not_there_is_listed_as_it_was_given() {
    let d = TestDir::new("real_names_missing");
    let nothing = d.join("nothing-here");
    assert_eq!(with_real_paths(&[nothing.to_str().unwrap()]), vec![nothing]);
}

// ── a path that cannot be read is not a path that is not there ──

#[test]
fn a_path_that_cannot_be_resolved_is_refused_and_is_not_called_missing() {
    let d = TestDir::new("unresolvable");
    let c = context(Some(&d), Some(owner_of(&d)));
    // Two links that lead to each other, and a path below a file.
    let (a, b) = (d.join("a"), d.join("b"));
    symlink(&b, &a).unwrap();
    symlink(&a, &b).unwrap();
    let file = d.join("file");
    fs::write(&file, b"x").unwrap();
    for path in [a, file.join("below")] {
        for source in ALL {
            assert!(
                why(check(&c, &path, source)).contains("cannot be resolved"),
                "{path:?} via {source:?}"
            );
        }
    }
}

#[test]
fn a_system_directory_is_not_another_persons() {
    let d = TestDir::new("anothers");
    let c = context(
        None,
        Some(Ids {
            uid: 1001,
            ..owner_of(&d)
        }),
    );
    for owner in [0, 250, 999, 1001] {
        assert_eq!(another_persons(&c, owner), None, "{owner}");
    }
    for owner in [1000, 1002, 65534] {
        assert!(another_persons(&c, owner).is_some(), "{owner}");
    }
}
