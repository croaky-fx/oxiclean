use super::*;
use clap::Parser;

fn parse(args: &[&str]) -> Cli {
    Cli::parse_from(args)
}

/// What a run with these options would do, with `OXICLEAN_SKIP` not set.
fn resolve(cli: &Cli) -> Result<Ops, String> {
    let list = skip_list(cli, &|_| Ok(None))?;
    Ok(Ops::resolve(cli, &list))
}

/// The same with `OXICLEAN_SKIP` set to `env` (not set when it is `None`), and the
/// names that it made.
fn skipped(args: &[&str], env: Option<&str>) -> Result<(Ops, skip::List), String> {
    let cli = parse(args);
    let list = skip_list(&cli, &|name| {
        assert_eq!(name, skip::ENV);
        Ok(env.map(str::to_string))
    })?;
    Ok((Ops::resolve(&cli, &list), list))
}

/// Whether `ops` has the operation `name`.
fn runs(ops: &Ops, name: &str) -> bool {
    match name {
        "cache" => ops.cache,
        "packages" => ops.packages,
        "orphans" => ops.orphans,
        "aur" => ops.aur,
        "flatpak" => ops.flatpak,
        "snap" => ops.snap,
        "journal" => ops.journal,
        "trash" => ops.trash,
        "coredumps" => ops.coredumps,
        "dev" => ops.dev,
        "trim" => ops.trim,
        _ => panic!("{name} is no operation"),
    }
}

// ── The core safety invariant: --all must NEVER pull in --dev or --trim ──

#[test]
fn test_all_enables_system_ops_but_not_dev_or_trim() {
    let ops = resolve(&parse(&["oxiclean", "--all"])).unwrap();
    // Everything --all is supposed to include:
    assert!(ops.cache && ops.packages && ops.orphans && ops.aur);
    assert!(ops.flatpak && ops.snap && ops.journal && ops.trash);
    assert!(ops.coredumps, "--all must include crash-dump cleanup");
    // The two opt-in-only operations must stay OFF. This is the guard that
    // stops a well-meaning `cli.all || cli.dev` regression from silently
    // wiping dev caches (and re-download-heavy model caches) on --all.
    assert!(!ops.dev, "--all must NEVER enable --dev");
    assert!(!ops.trim, "--all must NEVER enable --trim");
}

#[test]
fn test_dev_and_trim_are_opt_in() {
    let ops = resolve(&parse(&["oxiclean", "--dev", "--trim"])).unwrap();
    assert!(ops.dev && ops.trim);
    // Nothing else got turned on.
    assert!(!ops.cache && !ops.packages && !ops.coredumps);
    assert!(ops.any());
}

#[test]
fn test_no_flags_is_empty() {
    let ops = resolve(&parse(&["oxiclean"])).unwrap();
    assert!(!ops.any());
}

/// Each operation by itself, with its name.
fn each_alone() -> Vec<(&'static str, Ops)> {
    let none = Ops::default();
    vec![
        (
            "cache",
            Ops {
                cache: true,
                ..none
            },
        ),
        (
            "packages",
            Ops {
                packages: true,
                ..none
            },
        ),
        (
            "orphans",
            Ops {
                orphans: true,
                ..none
            },
        ),
        ("aur", Ops { aur: true, ..none }),
        (
            "flatpak",
            Ops {
                flatpak: true,
                ..none
            },
        ),
        ("snap", Ops { snap: true, ..none }),
        (
            "journal",
            Ops {
                journal: true,
                ..none
            },
        ),
        (
            "trash",
            Ops {
                trash: true,
                ..none
            },
        ),
        (
            "coredumps",
            Ops {
                coredumps: true,
                ..none
            },
        ),
        ("dev", Ops { dev: true, ..none }),
        ("trim", Ops { trim: true, ..none }),
    ]
}

#[test]
fn test_any_one_operation_is_something_to_do() {
    for (name, ops) in each_alone() {
        assert!(ops.any(), "{name} alone is an operation");
    }
    assert!(!Ops::default().any());
}

#[test]
fn test_what_asks_for_root_is_settled_operation_by_operation() {
    // The cleaning of the user's own files runs as the user; every other
    // operation reaches for root, and the password is asked for before the
    // terminal is anyone else's.
    let as_the_user = ["cache", "trash", "dev"];
    for (name, ops) in each_alone() {
        assert_eq!(ops.needs_sudo(), !as_the_user.contains(&name), "{name}");
    }
    assert!(!Ops::default().needs_sudo());
}

// ── --skip: subtraction, validation, and the --all requirement ──

#[test]
fn test_skip_subtracts_from_all() {
    let ops = resolve(&parse(&["oxiclean", "--all", "--skip", "packages,journal"])).unwrap();
    // Skipped ones are off...
    assert!(!ops.packages, "packages must be skipped");
    assert!(!ops.journal, "journal must be skipped");
    // ...everything else --all provides stays on.
    assert!(ops.cache && ops.orphans && ops.trash && ops.coredumps);
}

#[test]
fn test_skip_without_all_is_error() {
    // --skip on its own is a user mistake, not a silent no-op.
    let err = resolve(&parse(&["oxiclean", "--cache", "--skip", "packages"]));
    assert!(err.is_err(), "--skip without --all must be rejected");
}

#[test]
fn test_skip_unknown_name_is_error() {
    let err = resolve(&parse(&["oxiclean", "--all", "--skip", "pacakges"]));
    assert!(err.is_err(), "a misspelled skip name must be rejected");
    // The message should list the valid names so the user can self-correct.
    assert!(err.unwrap_err().contains("packages"));
}

#[test]
fn test_skip_cannot_disable_dev_or_trim() {
    // dev/trim aren't part of --all, so they aren't valid skip names — a
    // user trying to skip them gets a clear error rather than a no-op.
    assert!(resolve(&parse(&["oxiclean", "--all", "--skip", "dev"])).is_err());
    assert!(resolve(&parse(&["oxiclean", "--all", "--skip", "trim"])).is_err());
}

#[test]
fn test_each_operation_that_all_selects_can_be_left_out_alone() {
    for name in skip::OPERATIONS {
        let ops = resolve(&parse(&["oxiclean", "--all", "--skip", name])).unwrap();
        for (other, _) in each_alone() {
            let expected = other != name && skip::OPERATIONS.contains(&other);
            assert_eq!(runs(&ops, other), expected, "--all --skip {name}: {other}");
        }
    }
}

#[test]
fn test_the_names_of_skip_are_the_operations_of_all() {
    let operations: Vec<&str> = each_alone()
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| !["dev", "trim"].contains(name))
        .collect();
    assert_eq!(operations, skip::OPERATIONS);
}

#[test]
fn test_everything_that_all_selects_can_be_left_out() {
    let every = skip::OPERATIONS.join(",");
    let ops = resolve(&parse(&["oxiclean", "--all", "--skip", &every])).unwrap();
    assert!(!ops.any());
    // What is asked for beside --all is still there.
    let ops = resolve(&parse(&["oxiclean", "--all", "--dev", "--skip", &every])).unwrap();
    assert!(ops.dev && !ops.cache);
}

#[test]
fn test_skip_takes_the_tools_of_dev_too() {
    let cli = parse(&["oxiclean", "--dev", "--skip", "uv,cargo"]);
    let list = skip_list(&cli, &|_| Ok(None)).unwrap();
    assert_eq!(list.tools(), ["uv", "cargo"]);
    let ops = Ops::resolve(&cli, &list);
    assert!(ops.dev && !ops.cache);
}

#[test]
fn test_a_name_of_skip_has_to_suit_the_run() {
    let why = resolve(&parse(&["oxiclean", "--all", "--skip", "uv"])).unwrap_err();
    assert_eq!(why, "--skip uv only works together with --dev");
    let why = resolve(&parse(&["oxiclean", "--dev", "--skip", "cache"])).unwrap_err();
    assert_eq!(why, "--skip cache only works together with --all");
    // Both flags: names of both kinds.
    let (ops, list) = skipped(&["oxiclean", "--all", "--dev", "--skip", "cache,uv"], None).unwrap();
    assert!(ops.dev && ops.packages && !ops.cache);
    assert_eq!(list.tools(), ["uv"]);
}

#[test]
fn test_skip_takes_a_name_for_each_use_and_commas_and_spaces_between_names() {
    let cli = parse(&[
        "oxiclean",
        "--all",
        "--skip",
        "aur",
        "--skip=snap,trash",
        "--skip",
        "journal flatpak",
    ]);
    assert_eq!(cli.skip, ["aur", "snap", "trash", "journal flatpak"]);
    let ops = resolve(&cli).unwrap();
    assert!(!ops.aur && !ops.snap && !ops.trash && !ops.journal && !ops.flatpak);
    assert!(ops.cache && ops.packages && ops.orphans && ops.coredumps);
}

#[test]
fn test_an_empty_skip_leaves_nothing_out() {
    let plain = resolve(&parse(&["oxiclean", "--all"])).unwrap();
    assert_eq!(
        resolve(&parse(&["oxiclean", "--all", "--skip", ""])).unwrap(),
        plain
    );
}

#[test]
fn test_the_help_of_skip_names_every_name_it_takes() {
    let command = Cli::command();
    let arg = command
        .get_arguments()
        .find(|arg| arg.get_id() == "skip")
        .expect("--skip is there");
    let help = arg.get_help().expect("--skip has help").to_string();
    let after_all = help
        .split_once("With --all:")
        .expect("it names the operations")
        .1;
    let (for_all, after_dev) = after_all.split_once("With --dev:").expect("and the tools");
    let for_dev = after_dev
        .split_once(". Added")
        .expect("and says how it adds up")
        .0;
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_string)
            .collect()
    };
    assert_eq!(words(for_all), skip::OPERATIONS);
    assert_eq!(words(for_dev), dev::tool_names().collect::<Vec<_>>());
    assert!(help.contains(skip::ENV), "{help}");
}

// ── What a run leaves out: OXICLEAN_SKIP ──

#[test]
fn test_the_variable_is_added_to_the_flag() {
    let (ops, list) =
        skipped(&["oxiclean", "--all", "--skip", "aur"], Some("journal, uv")).unwrap();
    assert!(!ops.aur && !ops.journal);
    assert!(ops.cache && ops.packages && ops.trash);
    assert!(
        !ops.dev,
        "a name in the variable never turns an operation on"
    );
    // `uv` is no concern of a run without --dev: it is on the list and no more.
    assert_eq!(list.left_out_by_the_variable(true, false), ["journal"]);
}

#[test]
fn test_the_variable_leaves_things_out_of_all_and_of_dev_and_of_nothing_else() {
    // --dev: the names of operations are passed over, and the tools are not.
    let (ops, list) = skipped(&["oxiclean", "--dev"], Some("cache,uv")).unwrap();
    assert!(ops.dev && !ops.cache);
    assert_eq!(list.tools(), ["uv"]);
    // Without --all there is nothing for the variable to take an operation from.
    let (ops, _) = skipped(&["oxiclean", "--cache", "--dev"], Some("cache")).unwrap();
    assert!(ops.cache && ops.dev);
}

#[test]
fn test_a_run_that_has_nothing_to_leave_out_of_does_not_read_the_variable() {
    for args in [
        &["oxiclean", "--cache"][..],
        &["oxiclean", "--packages", "--trash"][..],
        &["oxiclean", "--trim"][..],
    ] {
        // Not the value, and not that it could be read: it is none of the run's business.
        let list = skip_list(&parse(args), &|_| panic!("the variable was read"));
        assert_eq!(list, Ok(skip::List::default()), "{args:?}");
    }
}

#[test]
fn test_a_variable_that_cannot_be_read_or_understood_stops_a_run_that_could_use_it() {
    for args in [&["oxiclean", "--all"][..], &["oxiclean", "--dev"][..]] {
        let cli = parse(args);
        let why = skip_list(&cli, &|_| Err("OXICLEAN_SKIP is not valid UTF-8".into()));
        assert_eq!(
            why,
            Err("OXICLEAN_SKIP is not valid UTF-8".to_string()),
            "{args:?}"
        );
        let why = skipped(args, Some("pacakges")).unwrap_err();
        assert!(
            why.starts_with("OXICLEAN_SKIP: unknown name 'pacakges'. "),
            "{why}"
        );
    }
}

#[test]
fn test_an_empty_variable_leaves_nothing_out() {
    let (ops, list) = skipped(&["oxiclean", "--all"], Some("")).unwrap();
    assert_eq!(ops, resolve(&parse(&["oxiclean", "--all"])).unwrap());
    assert!(list.entries().is_empty());
}

#[test]
fn test_needs_sudo_reflects_selection() {
    // A user-level-only selection needs no privileges...
    let ops = resolve(&parse(&["oxiclean", "--cache", "--trash"])).unwrap();
    assert!(!ops.needs_sudo());
    // ...but coredumps (root-owned dirs) does.
    let ops = resolve(&parse(&["oxiclean", "--coredumps"])).unwrap();
    assert!(ops.needs_sudo());
}

// ── Steps that work in the home directory ──

#[test]
fn test_root_in_a_home_that_is_not_roots_does_not_run_the_step() {
    let ran = std::cell::Cell::new(0);
    let mut run = Run::default();

    run.home_step("cache", "User Cache", None, || {
        ran.set(ran.get() + 1);
        7
    });
    assert_eq!(ran.get(), 1, "a step with nothing against it runs");
    assert_eq!(run.results, vec![("cache", 7)]);

    run.home_step("trash", "Trash", Some("/home/u"), || {
        ran.set(ran.get() + 1);
        9
    });
    assert_eq!(ran.get(), 1, "root in somebody else's home must not run it");
    assert_eq!(run.results, vec![("cache", 7), ("trash", 0)]);
    assert_eq!(run.total_freed, 7);
}

#[test]
fn test_the_entries_left_out_of_path_are_named_as_they_are_written() {
    let entries = ["/home/u/.local/bin".into(), "/opt/x".into()];
    let said = left_out_of_path_says(&entries);
    assert!(
        said.starts_with("Root does not run tools from PATH entries that others can change"),
        "{said}"
    );
    assert!(
        said.ends_with("so these are left out: /home/u/.local/bin, /opt/x"),
        "{said}"
    );
}

#[test]
fn test_the_variables_root_removed_are_named_and_a_long_list_is_counted() {
    let names: Vec<std::ffi::OsString> = ["LD_PRELOAD", "PYTHONPATH"]
        .into_iter()
        .map(Into::into)
        .collect();
    let said = dropped_env_says(&names);
    assert!(
        said.starts_with("Root does not pass on environment variables"),
        "{said}"
    );
    assert!(
        said.ends_with("so these are removed for this run: LD_PRELOAD, PYTHONPATH"),
        "{said}"
    );

    // Eight are named, whatever the count, and the rest are counted.
    let many: Vec<std::ffi::OsString> = (1..=12).map(|n| format!("LD_{n:02}").into()).collect();
    let said = dropped_env_says(&many);
    assert!(
        said.ends_with("LD_01, LD_02, LD_03, LD_04, LD_05, LD_06, LD_07, LD_08 and 4 more"),
        "{said}"
    );
    let eight = &many[..8];
    assert!(!dropped_env_says(eight).contains("more"));
    let nine = &many[..9];
    assert!(dropped_env_says(nine).ends_with("LD_08 and 1 more"));
}

#[test]
fn test_a_variable_name_that_is_not_text_is_shown_as_text() {
    use std::os::unix::ffi::OsStringExt;
    let odd = std::ffi::OsString::from_vec(b"LD_\xff".to_vec());
    let said = dropped_env_says(&[odd]);
    assert!(said.ends_with("LD_\u{fffd}"), "{said}");
}

#[test]
fn test_the_refusal_names_the_home_and_says_what_to_do() {
    let said = refused_as_root_in("/home/u");
    assert!(said.starts_with("Not run: "), "{said}");
    assert!(said.contains("$HOME (/home/u) is not root's"), "{said}");
    assert!(said.contains("without sudo"), "{said}");
    assert!(!said.contains('\n'), "one line: {said}");
}

// ── JSON string encoder ──

#[test]
fn test_the_doctor_goes_with_nothing_but_json() {
    // Next to something that cleans, or asks, it would be one of the two
    // quietly ignored. A flag that is added later is refused here until it
    // is listed as one that does not go with --doctor.
    let command = Cli::command();
    let mut tried = 0;
    for arg in command.get_arguments() {
        let id = arg.get_id().as_str();
        if matches!(id, "doctor" | "json") {
            continue;
        }
        let flag = format!("--{}", arg.get_long().unwrap_or(id));
        let mut args = vec!["oxiclean", "--doctor", flag.as_str()];
        if matches!(
            arg.get_action(),
            clap::ArgAction::Set | clap::ArgAction::Append
        ) {
            args.push(if id == "skip" { "cache" } else { "bash" });
        }
        let refused = Cli::try_parse_from(args.clone())
            .err()
            .unwrap_or_else(|| panic!("{args:?} was accepted"));
        assert_eq!(
            refused.kind(),
            clap::error::ErrorKind::ArgumentConflict,
            "{args:?}: {refused}"
        );
        tried += 1;
    }
    // Not none of them: the loop has to have had something to try.
    assert!(tried >= 20, "{tried}");

    let alone = Cli::try_parse_from(["oxiclean", "--doctor", "--json"]).unwrap();
    assert!(alone.doctor && alone.json);
}

#[test]
fn test_json_string_escapes() {
    assert_eq!(json_string("abc"), "\"abc\"");
    assert_eq!(json_string("a\"b"), "\"a\\\"b\"");
    assert_eq!(json_string("a\\b"), "\"a\\\\b\"");
    assert_eq!(json_string("a\nb"), "\"a\\nb\"");
}

#[test]
fn test_json_string_writes_out_every_control_character_and_nothing_else() {
    assert_eq!(json_string("a\rb\tc"), "\"a\\rb\\tc\"");
    // What is below a space is written out. The space itself and everything
    // above it, DEL and what is not ASCII included, stays as it was.
    assert_eq!(json_string("\u{1}\u{1f}"), "\"\\u0001\\u001f\"");
    assert_eq!(json_string(" ~\u{7f}é✓"), "\" ~\u{7f}é✓\"");
    // Whatever goes in comes out as one string that reads back the same.
    for text in [
        "",
        "plain",
        "tab\tand\nnewline",
        "q\"b\\s",
        "\u{0}\u{8}\u{c}\u{1b}[2J",
    ] {
        let line = json_string(text);
        let back: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(back, text, "{line}");
    }
}

// ── The report and the exit status ──

fn parsed(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("not JSON ({e}): {text}"))
}

#[test]
fn test_a_clean_run_reports_ok_and_no_errors() {
    let mut run = Run::default();
    run.record("cache", 100, Vec::new());
    run.record("trash", 50, Vec::new());

    let text = json_report("Arch Linux", false, true, 1.234, &run, false);

    assert!(!text.contains('\n'), "the report is one line: {text}");
    let doc = parsed(&text);
    assert_eq!(doc["status"], "ok");
    assert_eq!(doc["schema"], 1);
    assert_eq!(doc["errors"], serde_json::json!([]));
    assert_eq!(doc["operations"]["cache"], 100);
    assert_eq!(doc["operations"]["trash"], 50);
    assert_eq!(doc["total_freed_bytes"], 150);
    assert_eq!(doc["dry_run"], false);
    assert_eq!(doc["deep"], true);
    assert_eq!(doc["distro"], "Arch Linux");
    assert_eq!(doc["elapsed_secs"], 1.23);
}

#[test]
fn test_failures_are_listed_under_the_operation_that_reported_them() {
    let mut run = Run::default();
    run.record("cache", 10, Vec::new());
    run.record(
        "flatpak",
        0,
        vec![
            "Flatpak repair failed".to_string(),
            "second \"quoted\"\nline".to_string(),
        ],
    );

    let doc = parsed(&json_report("X", false, false, 0.0, &run, true));

    assert_eq!(doc["status"], "error");
    let errors = doc["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 2);
    assert_eq!(
        errors[0],
        serde_json::json!({"operation": "flatpak", "message": "Flatpak repair failed"})
    );
    assert_eq!(errors[1]["message"], "second \"quoted\"\nline");
    // A failed operation still says what it freed, and the others are untouched.
    assert_eq!(doc["operations"]["flatpak"], 0);
    assert_eq!(doc["operations"]["cache"], 10);
    assert_eq!(doc["total_freed_bytes"], 10);
}

#[test]
fn test_the_fields_a_consumer_already_reads_keep_their_place() {
    // The new fields come last, so a consumer that matches on the raw line
    // (it should not, but one will) sees what it always saw.
    let mut run = Run::default();
    run.record("cache", 1, vec!["x".to_string()]);
    let text = json_report("D", true, false, 2.0, &run, true);
    let keys = [
        "version",
        "distro",
        "dry_run",
        "deep",
        "operations",
        "total_freed_bytes",
        "elapsed_secs",
        "schema",
        "status",
        "errors",
    ];
    let positions: Vec<usize> = keys
        .iter()
        .map(|k| {
            text.find(&format!("\"{k}\":"))
                .unwrap_or_else(|| panic!("{k} missing: {text}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "fields out of order: {text}"
    );
    assert!(text.starts_with("{\"version\":\""), "{text}");
}

#[test]
fn test_a_run_that_could_not_start_is_one_document_with_the_common_fields() {
    let doc = parsed(&json_error("no operation selected"));
    assert_eq!(doc["error"], "no operation selected");
    assert_eq!(doc["status"], "error");
    assert_eq!(doc["schema"], 1);

    let doc = parsed(&json_error("a \"b\"\nc"));
    assert_eq!(doc["error"], "a \"b\"\nc");
}

#[test]
fn test_the_summary_counts_the_errors_in_the_right_number() {
    assert_eq!(failure_summary(1), "1 error — see the lines marked ✘ above");
    assert_eq!(
        failure_summary(2),
        "2 errors — see the lines marked ✘ above"
    );
    assert_eq!(
        failure_summary(40),
        "40 errors — see the lines marked ✘ above"
    );
}

#[test]
fn test_a_run_fails_exactly_when_something_was_reported() {
    assert_eq!(exit_status(0), 0);
    assert_eq!(exit_status(1), 1);
    assert_eq!(exit_status(250), 1);
}

// ── What --cache keeps: --keep and OXICLEAN_KEEP ──

/// The list a run would have, with `OXICLEAN_KEEP` set to `env` (not set when it
/// is `None`).
fn kept(args: &[&str], env: Option<&str>) -> Result<keep::List, String> {
    let cli = parse(args);
    let ops = resolve(&cli).expect("these options go together");
    keep_list(&cli, &ops, &|name| {
        assert_eq!(name, keep::ENV);
        Ok(env.map(str::to_string))
    })
}

fn written(list: &keep::List) -> Vec<(&str, keep::Origin)> {
    list.entries()
        .iter()
        .map(|entry| (entry.given.as_str(), entry.origin))
        .collect()
}

#[test]
fn test_keep_takes_one_value_for_each_use_of_the_flag() {
    let cli = parse(&["oxiclean", "--cache", "--keep", "a", "--keep=b:c"]);
    assert_eq!(cli.keep, ["a", "b:c"]);
    assert!(parse(&["oxiclean", "--cache"]).keep.is_empty());
}

#[test]
fn test_the_flag_and_the_variable_are_both_kept() {
    let list = kept(
        &["oxiclean", "--cache", "--keep", "a:b", "--keep", "c"],
        Some("d"),
    )
    .unwrap();
    assert_eq!(
        written(&list),
        [
            ("a", keep::Origin::Flag),
            ("b", keep::Origin::Flag),
            ("c", keep::Origin::Flag),
            ("d", keep::Origin::Env),
        ]
    );
    // Either one alone is a list too.
    assert_eq!(
        written(&kept(&["oxiclean", "--cache"], Some("d")).unwrap()),
        [("d", keep::Origin::Env)]
    );
    assert_eq!(
        written(&kept(&["oxiclean", "--cache", "--keep", "a"], None).unwrap()),
        [("a", keep::Origin::Flag)]
    );
}

#[test]
fn test_everything_that_cleans_the_cache_takes_the_list() {
    for args in [
        &["oxiclean", "--cache", "--keep", "a"][..],
        &["oxiclean", "--all", "--keep", "a"][..],
        &["oxiclean", "--all", "--skip", "journal", "--keep", "a"][..],
        &["oxiclean", "--cache", "--dev", "--keep", "a"][..],
    ] {
        assert_eq!(written(&kept(args, None).unwrap()).len(), 1, "{args:?}");
    }
}

#[test]
fn test_the_flag_where_the_cache_is_not_cleaned_is_a_mistake() {
    for args in [
        &["oxiclean", "--keep", "a"][..],
        &["oxiclean", "--packages", "--keep", "a"][..],
        &["oxiclean", "--dev", "--keep", "a"][..],
    ] {
        let why = kept(args, None).unwrap_err();
        assert!(why.starts_with("--keep only works when the cache"), "{why}");
    }
    // `--all` does clean the cache, unless it is skipped, and then it says so.
    let why = kept(
        &["oxiclean", "--all", "--skip", "cache", "--keep", "a"],
        None,
    )
    .unwrap_err();
    assert_eq!(
        why,
        "--keep has nothing to keep: --skip cache or OXICLEAN_SKIP leaves the cache alone"
    );
}

#[test]
fn test_the_variable_is_nothing_to_a_run_that_does_not_clean_the_cache() {
    // Not even one that cannot be read, or that has an entry that cannot be used.
    for args in [&["oxiclean", "--packages"][..], &["oxiclean", "--dev"][..]] {
        let cli = parse(args);
        let ops = resolve(&cli).unwrap();
        let list = keep_list(&cli, &ops, &|_| {
            Err("OXICLEAN_KEEP is not valid UTF-8".into())
        });
        assert_eq!(list, Ok(keep::List::default()), "{args:?}");
        let list = keep_list(&cli, &ops, &|_| Ok(Some("../x".into())));
        assert_eq!(list, Ok(keep::List::default()), "{args:?}");
    }
}

#[test]
fn test_an_entry_that_cannot_be_used_stops_a_run_that_cleans_the_cache() {
    let why = kept(&["oxiclean", "--cache", "--keep", "a:../x"], None).unwrap_err();
    assert_eq!(
        why,
        "--keep: '../x' has .. in it: name the entry in the cache directory, or give its full path"
    );
    let why = kept(&["oxiclean", "--all"], Some("a:~bob/x")).unwrap_err();
    assert!(why.starts_with("OXICLEAN_KEEP: '~bob/x' "), "{why}");
}

#[test]
fn test_a_variable_that_cannot_be_read_stops_a_run_that_cleans_the_cache() {
    let cli = parse(&["oxiclean", "--cache"]);
    let ops = resolve(&cli).unwrap();
    let why = keep_list(&cli, &ops, &|_| {
        Err("OXICLEAN_KEEP is not valid UTF-8".into())
    });
    assert_eq!(why, Err("OXICLEAN_KEEP is not valid UTF-8".to_string()));
}
