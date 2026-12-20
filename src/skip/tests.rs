use super::*;

fn flags(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

fn names(list: &List) -> Vec<(&str, Origin)> {
    list.entries()
        .iter()
        .map(|entry| (entry.name.as_str(), entry.origin))
        .collect()
}

fn checked(flag: &[&str], env: Option<&str>, all: bool, dev: bool) -> Result<(), String> {
    check(&List::parse(&flags(flag), env), all, dev)
}

/// What the variable alone leaves out of a run, for a list of this flag and this
/// value.
fn said_for(flag: &[&str], env: &str, all: bool, dev: bool) -> Vec<String> {
    List::parse(&flags(flag), Some(env))
        .left_out_by_the_variable(all, dev)
        .into_iter()
        .map(str::to_string)
        .collect()
}

const EVERY_RUN: [(bool, bool); 4] = [(false, false), (true, false), (false, true), (true, true)];

// ── Reading the names ───────────────────────────────

#[test]
fn test_the_names_of_the_flag_come_before_those_of_the_variable() {
    let list = List::parse(&flags(&["cache", "aur uv"]), Some("go, npm"));
    assert_eq!(
        names(&list),
        [
            ("cache", Origin::Flag),
            ("aur", Origin::Flag),
            ("uv", Origin::Flag),
            ("go", Origin::Env),
            ("npm", Origin::Env),
        ]
    );
}

#[test]
fn test_commas_and_white_space_both_separate_names() {
    let list = List::parse(&[], Some("aur,uv  go\tnpm,\nbun"));
    let given: Vec<&str> = list.entries().iter().map(|e| e.name.as_str()).collect();
    assert_eq!(given, ["aur", "uv", "go", "npm", "bun"]);
}

#[test]
fn test_an_empty_piece_is_no_name() {
    let empty = List::parse(&flags(&["", ",,", " "]), Some(" , "));
    assert!(empty.entries().is_empty());
    assert!(List::parse(&[], Some("")).entries().is_empty());
    assert!(List::parse(&[], None).entries().is_empty());
}

#[test]
fn test_the_origins_are_named_the_way_the_messages_name_them() {
    assert_eq!(Origin::Flag.says(), "--skip");
    assert_eq!(Origin::Env.says(), "OXICLEAN_SKIP");
    assert_eq!(ENV, "OXICLEAN_SKIP");
}

// ── What a name is ──────────────────────────────────

#[test]
fn test_a_name_is_an_operation_or_a_tool_or_nothing() {
    assert_eq!(kind_of("cache"), Some(Kind::Operation));
    assert_eq!(kind_of("coredumps"), Some(Kind::Operation));
    assert_eq!(kind_of("uv"), Some(Kind::Tool));
    assert_eq!(kind_of("maven"), Some(Kind::Tool));
    // --dev and --trim are not part of --all, and a tool is not its directory.
    for name in ["dev", "trim", "all", "Cache", "pypoetry", ".cache", ""] {
        assert_eq!(kind_of(name), None, "{name:?}");
    }
}

#[test]
fn test_no_name_is_on_the_lists_twice() {
    let mut seen: Vec<&str> = Vec::new();
    for name in OPERATIONS.iter().copied().chain(dev::tool_names()) {
        assert!(!seen.contains(&name), "{name} is on the lists twice");
        seen.push(name);
    }
}

// ── The list ────────────────────────────────────────

#[test]
fn test_the_tools_on_the_list_are_named_once_in_the_order_written() {
    let list = List::parse(&flags(&["cache,uv"]), Some("go,uv,npm,aur"));
    assert_eq!(list.tools(), ["uv", "go", "npm"]);
}

#[test]
fn test_a_name_is_left_out_however_it_was_written() {
    let list = List::parse(&flags(&["aur"]), Some("uv"));
    assert!(list.leaves_out("aur") && list.leaves_out("uv"));
    assert!(!list.leaves_out("cache") && !list.leaves_out("Aur"));
}

#[test]
fn test_the_variable_is_said_where_it_leaves_out_what_the_flag_did_not() {
    let said = |all, dev| said_for(&["aur"], "aur,uv,cache,uv,go", all, dev);
    assert_eq!(said(true, true), ["uv", "cache", "go"]);
    assert_eq!(said(true, false), ["cache"]);
    assert_eq!(said(false, true), ["uv", "go"]);
    assert!(said(false, false).is_empty());
}

#[test]
fn test_a_name_that_nothing_is_called_is_not_said() {
    // It stops the run before anything is said (see `check`).
    for (all, dev) in EVERY_RUN {
        assert!(said_for(&[], "pacakges", all, dev).is_empty());
    }
}

// ── Whether the names can be used ───────────────────

#[test]
fn test_a_name_of_the_flag_has_to_suit_the_run() {
    assert_eq!(checked(&["cache"], None, true, false), Ok(()));
    assert_eq!(checked(&["uv"], None, false, true), Ok(()));
    assert_eq!(checked(&["cache", "uv"], None, true, true), Ok(()));

    let needs_all = Err("--skip cache only works together with --all".to_string());
    assert_eq!(checked(&["cache"], None, false, false), needs_all);
    assert_eq!(checked(&["cache"], None, false, true), needs_all);

    let needs_dev = Err("--skip uv only works together with --dev".to_string());
    assert_eq!(checked(&["uv"], None, false, false), needs_dev);
    assert_eq!(checked(&["uv"], None, true, false), needs_dev);
}

#[test]
fn test_a_name_of_the_variable_that_does_not_suit_the_run_is_passed_over() {
    for (all, dev) in EVERY_RUN {
        assert_eq!(
            checked(&[], Some("cache,uv"), all, dev),
            Ok(()),
            "all={all} dev={dev}"
        );
    }
}

#[test]
fn test_a_name_that_nothing_is_called_is_an_error_wherever_it_was_written() {
    let why = checked(&["pacakges"], None, true, true).unwrap_err();
    assert!(
        why.starts_with("--skip: unknown name 'pacakges'. For --all: cache, packages, "),
        "{why}"
    );
    assert!(why.contains("; for --dev: npm, yarn, "), "{why}");
    // The message lists every name that would have been right.
    for name in OPERATIONS.iter().copied().chain(dev::tool_names()) {
        assert!(why.contains(name), "{name} is not in: {why}");
    }

    for (all, dev) in EVERY_RUN {
        let why = checked(&[], Some("aur,pacakges"), all, dev).unwrap_err();
        assert!(
            why.starts_with("OXICLEAN_SKIP: unknown name 'pacakges'. "),
            "all={all} dev={dev}: {why}"
        );
    }
}

#[test]
fn test_the_first_name_that_is_wrong_is_the_one_said() {
    // In the order written: the names of the flag, then those of the variable.
    let why = checked(&["uv", "pacakges"], Some("nope"), true, false).unwrap_err();
    assert_eq!(why, "--skip uv only works together with --dev");
    let why = checked(&["cache"], Some("nope"), true, false).unwrap_err();
    assert!(
        why.starts_with("OXICLEAN_SKIP: unknown name 'nope'"),
        "{why}"
    );
}

#[test]
fn test_a_name_that_is_nearly_right_is_wrong() {
    for name in ["Cache", "pack", "UV", "ccache.", "pypoetry"] {
        let why = checked(&[name], None, true, true).unwrap_err();
        assert!(why.contains(&format!("unknown name '{name}'")), "{why}");
    }
}
