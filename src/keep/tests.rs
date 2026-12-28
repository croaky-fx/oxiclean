use super::*;

fn parse(flag: &[&str], env: Option<&str>) -> List {
    let flag: Vec<String> = flag.iter().map(|piece| piece.to_string()).collect();
    List::parse(&flag, env)
}

fn given(list: &List) -> Vec<(&str, Origin)> {
    list.entries()
        .iter()
        .map(|entry| (entry.given.as_str(), entry.origin))
        .collect()
}

fn name(entry: &str) -> Held {
    Held::Entry(entry.to_string())
}

fn within(entry: &str) -> Held {
    Held::Within(entry.to_string())
}

/// What `entry` comes to for a cache directory spelled as each of `bases`.
fn held(entry: &str, bases: &[&str], home: Option<&str>) -> Held {
    let list = parse(&[], Some(entry));
    let entry = list
        .entries()
        .first()
        .unwrap_or_else(|| panic!("{entry} cannot be used"));
    let bases: Vec<&Path> = bases.iter().map(Path::new).collect();
    entry.held(&bases, home.map(Path::new))
}

const CACHE: [&str; 1] = ["/home/u/.cache"];

// ── Reading the list ────────────────────────────────

#[test]
fn test_entries_are_separated_by_colons_and_an_empty_piece_is_nothing() {
    let list = parse(&["a:b", "c"], Some("d::e:"));
    assert_eq!(
        given(&list),
        [
            ("a", Origin::Flag),
            ("b", Origin::Flag),
            ("c", Origin::Flag),
            ("d", Origin::Env),
            ("e", Origin::Env),
        ]
    );
    assert!(list.problems().is_empty());
    for (flag, env) in [
        (&[][..], None),
        (&[][..], Some("")),
        (&[][..], Some("::")),
        (&[""][..], None),
    ] {
        let list = parse(flag, env);
        assert!(list.entries().is_empty() && list.problems().is_empty());
    }
}

#[test]
fn test_what_cannot_be_understood_is_a_problem_that_names_it() {
    for entry in [
        "../Documents",
        "a/../b",
        "/home/u/.cache/../.ssh",
        "~/../x",
        "~bob/x",
        ".",
        "./",
    ] {
        let list = parse(&[], Some(entry));
        assert!(list.entries().is_empty(), "{entry} was taken");
        let said = list
            .problem()
            .unwrap_or_else(|| panic!("{entry} was not refused"));
        assert!(said.starts_with("OXICLEAN_KEEP: "), "{said}");
        assert!(said.contains(entry), "{said}");
    }
    // The flag is not the variable.
    let said = parse(&["../x"], None).problem().unwrap();
    assert!(said.starts_with("--keep: "), "{said}");
    // What can be used stays, next to what cannot.
    let list = parse(&[], Some("a:../x:b"));
    assert_eq!(given(&list), [("a", Origin::Env), ("b", Origin::Env)]);
    assert_eq!(list.problems().len(), 1);
    assert_eq!(list.problems()[0].given, "../x");
}

#[test]
fn test_a_path_with_dots_that_are_not_parents_is_fine() {
    for entry in ["..cache", "a..b", ".hidden", "...", "a/.b/c.."] {
        let list = parse(&[], Some(entry));
        assert!(list.problems().is_empty(), "{entry}");
        assert_eq!(list.entries().len(), 1, "{entry}");
    }
}

// ── What an entry comes to ──────────────────────────

#[test]
fn test_a_name_or_a_relative_path_is_read_from_the_cache_directory() {
    for (entry, top) in [
        ("mozilla", "mozilla"),
        ("mozilla/", "mozilla"),
        ("./mozilla", "mozilla"),
        ("mozilla/.", "mozilla"),
        ("JetBrains", "JetBrains"),
        ("with space", "with space"),
    ] {
        assert_eq!(held(entry, &CACHE, Some("/home/u")), name(top), "{entry}");
    }
    // A place deeper in is the whole entry it lies in, and says so.
    for entry in [
        "mozilla/firefox",
        "./mozilla/firefox/profile",
        "mozilla//a/",
    ] {
        assert_eq!(
            held(entry, &CACHE, Some("/home/u")),
            within("mozilla"),
            "{entry}"
        );
    }
}

#[test]
fn test_a_full_path_keeps_the_entry_of_the_cache_directory_it_lies_in() {
    for entry in [
        "/home/u/.cache/mozilla",
        "/home/u/.cache/mozilla/",
        "~/.cache/mozilla",
        "~//.cache/mozilla",
    ] {
        assert_eq!(
            held(entry, &CACHE, Some("/home/u")),
            name("mozilla"),
            "{entry}"
        );
    }
    for entry in [
        "/home/u/.cache/mozilla/firefox",
        "/home/u/.cache/mozilla/firefox/profile/",
        "~/.cache/mozilla/firefox",
    ] {
        assert_eq!(
            held(entry, &CACHE, Some("/home/u")),
            within("mozilla"),
            "{entry}"
        );
    }
}

#[test]
fn test_the_cache_directory_itself_is_everything() {
    for entry in ["/home/u/.cache", "/home/u/.cache/", "~/.cache"] {
        assert_eq!(
            held(entry, &CACHE, Some("/home/u")),
            Held::Everything,
            "{entry}"
        );
    }
}

#[test]
fn test_what_is_not_in_the_cache_directory_is_outside() {
    for entry in [
        "/home/u/.cache2/mozilla",
        "/home/u/mozilla",
        "/elsewhere/.cache/mozilla",
        "~/Documents",
        "~/.cachemozilla",
        "~",
        "/",
    ] {
        assert_eq!(
            held(entry, &CACHE, Some("/home/u")),
            Held::Outside,
            "{entry}"
        );
    }
    // Without a home directory there is no telling where `~` is.
    assert_eq!(held("~/.cache/mozilla", &CACHE, None), Held::Outside);
}

#[test]
fn test_a_cache_directory_with_two_spellings_is_found_by_either() {
    // `/home` is `/var/home` on Fedora Silverblue.
    let bases = ["/home/u/.cache", "/var/home/u/.cache"];
    assert_eq!(
        held("/var/home/u/.cache/mozilla/x", &bases, None),
        within("mozilla")
    );
    assert_eq!(
        held("/home/u/.cache/mozilla", &bases, None),
        name("mozilla")
    );
    assert_eq!(held("/var/home/u/.cache", &bases, None), Held::Everything);
    assert_eq!(
        held("/var/home/v/.cache/mozilla", &bases, None),
        Held::Outside
    );
}

// ── What goes into the run ──────────────────────────

fn asked(list: &List) -> Vec<(&Entry, Held)> {
    list.held(&[Path::new("/home/u/.cache")], Some(Path::new("/home/u")))
}

#[test]
fn test_only_what_is_not_spared_already_is_added_and_each_name_once() {
    let list = parse(
        &["mozilla", "huggingface"],
        Some("mozilla:chromium:~/Documents:chromium/x"),
    );
    // A place inside an entry holds the whole entry, once.
    let already = vec!["huggingface".to_string()];
    assert_eq!(
        names_to_add(&asked(&list), &already),
        [
            ("mozilla".to_string(), Origin::Flag),
            ("chromium".to_string(), Origin::Env),
        ]
    );
}

#[test]
fn test_the_cache_directory_itself_is_noticed_with_its_origin() {
    let list = parse(&[], Some("mozilla:~/.cache"));
    assert_eq!(names_the_cache(&asked(&list)), Some(Origin::Env));
    let list = parse(&["/home/u/.cache"], None);
    assert_eq!(names_the_cache(&asked(&list)), Some(Origin::Flag));
    let list = parse(&["mozilla"], Some("chromium"));
    assert_eq!(names_the_cache(&asked(&list)), None);
}

#[test]
fn test_what_was_kept_is_said_only_when_the_list_made_the_difference() {
    let added = vec![
        ("mozilla".to_string(), Origin::Flag),
        ("chromium".to_string(), Origin::Env),
        ("mistyped".to_string(), Origin::Env),
    ];
    let spared = vec![
        "mozilla".to_string(),
        "chromium".to_string(),
        "huggingface".to_string(),
    ];
    assert_eq!(
        kept_lines(&added, &spared),
        [
            "Kept because of --keep: mozilla",
            "Kept because of OXICLEAN_KEEP: chromium",
        ]
    );
    // Nothing there to keep, nothing to say.
    assert!(kept_lines(&added, &[]).is_empty());
    assert!(kept_lines(&[], &spared).is_empty());
}

#[test]
fn test_a_path_through_the_link_that_home_was_names_what_it_led_to() {
    let read = |path: &str, written: Option<&str>| {
        through_written_home(
            PathBuf::from(path),
            written.map(Path::new),
            Some(Path::new("/var/roothome")),
        )
    };
    assert_eq!(
        read("/root/.cache/app", Some("/root")),
        Path::new("/var/roothome/.cache/app")
    );
    assert_eq!(read("/root", Some("/root")), Path::new("/var/roothome"));
    assert_eq!(
        read("/rootless/.cache", Some("/root")),
        Path::new("/rootless/.cache")
    );
    assert_eq!(read("/root/.cache", None), Path::new("/root/.cache"));
}
