//! The real binary, run the way a person runs it, in a home directory made for
//! each test.
//!
//! Every child runs under `env_clear()` with a `HOME` of its own and an empty
//! directory as its `PATH`, so nothing here reads or removes anything of the
//! developer's. The runs that delete (`--cache`, `--trash`, `--dev` without
//! `--dry-run`) stay inside that home. `--all` looks at the whole system, so it
//! is only ever run as a dry run.

use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[path = "../src/fixture.rs"]
mod fixture;

/// A home directory made for one test, and removed when the test is over.
struct Home {
    dir: PathBuf,
}

impl Home {
    fn new(name: &str) -> Home {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("cli_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // The empty directory that is the whole `PATH`: no npm, pip or go of
        // the developer's can be found by a run.
        fs::create_dir_all(dir.join(".local/bin")).unwrap();
        Home { dir }
    }

    /// A home that has been lived in: caches, a trash with something in it,
    /// and a document that no cleaning should come near.
    fn lived_in(name: &str) -> Home {
        let home = Home::new(name);
        for rel in [
            ".cache/mozilla/firefox/cache2/entry",
            ".cache/thumbnails/large/a.png",
            ".local/share/Trash/files/old.txt",
            ".local/share/Trash/files/folder/inner.txt",
            ".local/share/Trash/info/old.txt.trashinfo",
            ".Trash/older.txt",
            "Documents/thesis.txt",
        ] {
            home.put(rel);
        }
        home
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }

    /// A file of 4 KiB at `rel`, with the directories above it.
    fn put(&self, rel: &str) {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![1u8; 4096]).unwrap();
    }

    /// A link at `rel` that leads to `target`, which is not followed.
    fn link(&self, rel: &str, target: &str) {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(self.path(target), path).unwrap();
    }

    /// A tool of the person's own, found through the home's `PATH`: a shell
    /// script that runs `body`.
    fn tool(&self, name: &str, body: &str) {
        fixture::write_executable(
            &self.path(&format!(".local/bin/{name}")),
            format!("#!/bin/sh\n{body}\n").as_bytes(),
        );
    }

    /// Whether there is anything at `rel`; a link counts, and is not followed.
    fn exists(&self, rel: &str) -> bool {
        fs::symlink_metadata(self.path(rel)).is_ok()
    }

    /// The binary under test, with an environment of nothing but this home.
    fn oxiclean(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_oxiclean"));
        command
            .env_clear()
            .env("HOME", &self.dir)
            .env("PATH", self.path(".local/bin"))
            .env("TERM", "dumb")
            .env("NO_COLOR", "1")
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.oxiclean(args).output().unwrap()
    }

    /// A run that has to succeed; what it printed comes with the failure.
    fn run_ok(&self, args: &[&str]) -> Output {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}\n{}", report(&out));
        out
    }

    fn assert_kept(&self, rels: &[&str], out: &Output) {
        for rel in rels {
            assert!(self.exists(rel), "{rel} must survive\n{}", report(out));
        }
    }

    fn assert_removed(&self, rels: &[&str], out: &Output) {
        for rel in rels {
            assert!(
                !self.exists(rel),
                "{rel} should have been removed\n{}",
                report(out)
            );
        }
    }

    /// Everything below the home with its size, or where a link leads: what a
    /// dry run has to leave exactly as it found it.
    fn snapshot(&self) -> Vec<String> {
        fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let rel = path.strip_prefix(base).unwrap().display().to_string();
                let meta = fs::symlink_metadata(&path).unwrap();
                if meta.is_symlink() {
                    let to = fs::read_link(&path).unwrap();
                    out.push(format!("{rel} -> {}", to.display()));
                } else if meta.is_dir() {
                    out.push(format!("{rel}/"));
                    walk(&path, base, out);
                } else {
                    out.push(format!("{rel} ({} bytes)", meta.len()));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.dir, &self.dir, &mut out);
        out.sort();
        out
    }

    /// `args` as a dry run: it has to succeed and change nothing in the home.
    fn dry_run_changes_nothing(&self, args: &[&str]) -> Output {
        let before = self.snapshot();
        let out = self.run_ok(args);
        assert_eq!(
            before,
            self.snapshot(),
            "{args:?} changed the home\n{}",
            report(&out)
        );
        out
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Everything worth seeing when an assertion about a run fails.
fn report(out: &Output) -> String {
    format!(
        "status: {}\n--- stdout:\n{}\n--- stderr:\n{}",
        out.status,
        stdout(out),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn test_help_flag() {
    let output = Home::new("help").run(&["--help"]);
    assert!(output.status.success());
    let stdout = stdout(&output);
    assert!(stdout.contains("oxiclean"));
    assert!(stdout.contains("--cache"));
    assert!(stdout.contains("--all"));
    assert!(stdout.contains("--quiet"));
    assert!(stdout.contains("--generate-completion"));
}

#[test]
fn test_version_flag() {
    let output = Home::new("version").run(&["--version"]);
    assert!(output.status.success());
}

#[test]
fn test_no_args_fails() {
    let output = Home::new("no_args").run(&[]);
    assert!(!output.status.success());
}

#[test]
fn test_dry_run_cache() {
    let out = Home::lived_in("dry_cache").dry_run_changes_nothing(&["--cache", "--dry-run"]);
    assert!(stdout(&out).contains("Would free"), "{}", report(&out));
}

#[test]
fn test_dry_run_trash() {
    let out = Home::lived_in("dry_trash").dry_run_changes_nothing(&["--trash", "--dry-run"]);
    assert!(stdout(&out).contains("Would free"), "{}", report(&out));
}

/// A run of `--all` starts the machine's own package manager, and some of them
/// allow one root at a time (zypper does), so the tests that do it take turns.
static WHOLE_SYSTEM: Mutex<()> = Mutex::new(());

fn whole_system() -> MutexGuard<'static, ()> {
    WHOLE_SYSTEM.lock().unwrap_or_else(PoisonError::into_inner)
}

#[test]
fn test_dry_run_all() {
    let _turn = whole_system();
    Home::lived_in("dry_all").dry_run_changes_nothing(&["--all", "--dry-run"]);
}

#[test]
fn test_dry_run_deep() {
    let _turn = whole_system();
    Home::lived_in("dry_deep").dry_run_changes_nothing(&["--all", "--dry-run", "--deep"]);
}

#[test]
fn test_short_flags() {
    Home::lived_in("short").dry_run_changes_nothing(&["-c", "-t", "-n"]);
}

#[test]
fn test_multiple_flags() {
    Home::lived_in("multiple").dry_run_changes_nothing(&[
        "--cache",
        "--trash",
        "--journal",
        "--dry-run",
    ]);
}

// ── v1.0.5: assert on actual output, not just exit code ──

#[test]
fn test_dry_run_output_contains_marker() {
    // --dry-run must emit the [DRY RUN] marker so users know nothing changed.
    // Cache is user-level (no sudo), so this works in CI without root.
    let output = Home::lived_in("marker").run_ok(&["--cache", "--dry-run"]);
    let stdout = stdout(&output);
    assert!(
        stdout.contains("[DRY RUN]") || stdout.contains("DRY RUN"),
        "dry-run output missing marker. stdout was:\n{}",
        stdout
    );
}

#[test]
fn test_no_args_shows_hint() {
    // When invoked with no flags, oxiclean must hint at --all
    // so the user knows how to proceed.
    let output = Home::new("hint").run(&[]);
    let stdout = stdout(&output);
    assert!(
        stdout.contains("--all"),
        "no-args output should hint at --all. stdout was:\n{}",
        stdout
    );
}

#[test]
fn test_generate_completion_bash() {
    let output = Home::new("completion").run_ok(&["--generate-completion", "bash"]);
    let stdout = stdout(&output);
    assert!(stdout.contains("oxiclean"));
    assert!(
        stdout.contains("complete -F") || stdout.contains("_oxiclean"),
        "bash completion output looks wrong. stdout was:\n{}",
        stdout
    );
}

#[test]
fn test_quiet_hides_banner_and_info_lines() {
    let output = Home::lived_in("quiet").run_ok(&["--quiet", "--cache", "--dry-run"]);
    let stdout = stdout(&output);
    assert!(
        !stdout.contains("Fast Cross-Distribution Linux System Cleaner"),
        "quiet mode should hide banner subtitle. stdout was:\n{}",
        stdout
    );
    assert!(
        !stdout.contains('ℹ'),
        "quiet mode should hide info lines. stdout was:\n{}",
        stdout
    );
}

// ── v1.6.0: --json output ──

#[test]
fn test_json_output_is_valid_json() {
    // The core contract of --json: stdout is a single, parseable JSON object
    // and nothing else. Cache is user-level so this runs without root in CI.
    let output = Home::lived_in("json").run_ok(&["--cache", "--json", "--dry-run"]);
    let stdout = stdout(&output);

    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
        panic!("--json output did not parse as JSON ({e}). stdout was:\n{stdout}")
    });

    // Shape checks: the keys automation would rely on must be present and typed.
    assert!(parsed["version"].is_string(), "version must be a string");
    assert!(
        parsed["dry_run"].as_bool() == Some(true),
        "dry_run must be true here"
    );
    assert!(
        parsed["total_freed_bytes"].is_number(),
        "total_freed_bytes must be numeric"
    );
    assert!(
        parsed["operations"].is_object(),
        "operations must be an object"
    );
    // We asked for --cache, so that operation must appear.
    assert!(
        parsed["operations"]["cache"].is_number(),
        "cache op must be reported. got:\n{stdout}"
    );
}

#[test]
fn test_json_output_has_no_banner_or_color() {
    // JSON mode must emit ONLY the object — no banner text, no ANSI escapes.
    let output = Home::lived_in("json_plain").run(&["--cache", "--json", "--dry-run"]);
    let stdout = stdout(&output);
    assert!(
        !stdout.contains("Oxi"),
        "JSON mode must not print the banner. stdout was:\n{stdout}"
    );
    assert!(
        !stdout.contains('\u{1b}'),
        "JSON mode must not emit ANSI color codes. stdout was:\n{stdout}"
    );
    // Exactly one line of output.
    assert_eq!(
        stdout.trim().lines().count(),
        1,
        "JSON mode must print exactly one line. stdout was:\n{stdout}"
    );
}

#[test]
fn test_skip_without_all_errors() {
    // --skip only makes sense with --all; on its own it must fail loudly.
    let output = Home::new("skip_alone").run(&["--cache", "--skip", "packages", "--dry-run"]);
    assert!(
        !output.status.success(),
        "--skip without --all should be a non-zero exit"
    );
}

#[test]
fn test_skip_unknown_name_errors() {
    let output = Home::new("skip_unknown").run(&["--all", "--skip", "notarealop", "--dry-run"]);
    assert!(
        !output.status.success(),
        "an unknown --skip name should be a non-zero exit"
    );
}

// ── Runs that delete, in a home made for the test ──

/// A real run in a made-up home: what is not a cache stays, what is one goes.
#[test]
fn test_cache_run_keeps_application_state_and_model_weights() {
    let home = Home::new("keep_state");
    let kept = [
        ".cache/huggingface/hub/model.bin",
        ".cache/torch/hub/checkpoints/net.pth",
        ".cache/whisper/small.pt",
        ".cache/JetBrains/IntelliJIdea2026.1/LocalHistory/changes.storageData",
        ".cache/Google/AndroidStudio2025.2/LocalHistory/changes.storageData",
        ".cache/vim/swap/%home%u%notes.txt.swp",
    ];
    let removed = [
        ".cache/mozilla/firefox/cache2/entry",
        ".cache/thumbnails/large/a.png",
        ".cache/browser-fixture/Default/Cache/data_0",
        ".cache/webview-fixture/webkit/cache",
    ];
    for rel in kept.iter().chain(removed.iter()) {
        home.put(rel);
    }

    let out = home.run_ok(&["--cache", "--yes"]);

    home.assert_kept(&kept, &out);
    home.assert_removed(&removed, &out);
}

#[test]
fn test_a_trash_run_empties_the_trash_and_nothing_else() {
    let home = Home::lived_in("trash_run");
    home.put(".local/share/applications/keep.desktop");

    let out = home.run_ok(&["--trash", "--yes"]);

    home.assert_removed(
        &[
            ".local/share/Trash/files/old.txt",
            ".local/share/Trash/files/folder",
            ".local/share/Trash/info/old.txt.trashinfo",
            ".Trash/older.txt",
        ],
        &out,
    );
    // The trash itself stays, ready for the next thing that is thrown away.
    home.assert_kept(
        &[
            ".local/share/Trash/files",
            ".local/share/Trash/info",
            // Neither is the trash.
            ".cache/mozilla/firefox/cache2/entry",
            "Documents/thesis.txt",
            ".local/share/applications/keep.desktop",
        ],
        &out,
    );
}

#[test]
fn test_links_in_the_trash_are_removed_and_not_followed() {
    let home = Home::lived_in("trash_links");
    // One at the top of each place that is emptied, and one a level down.
    home.link(".local/share/Trash/files/to-documents", "Documents");
    home.link(".local/share/Trash/files/folder/deeper", "Documents");
    home.link(".local/share/Trash/info/to-documents", "Documents");
    home.link(".Trash/to-documents", "Documents");

    let out = home.run_ok(&["--trash", "--yes"]);

    home.assert_removed(
        &[
            ".local/share/Trash/files/to-documents",
            ".local/share/Trash/files/folder",
            ".local/share/Trash/info/to-documents",
            ".Trash/to-documents",
        ],
        &out,
    );
    home.assert_kept(&["Documents/thesis.txt"], &out);
}

#[test]
fn test_a_link_that_is_an_entry_stays_and_one_inside_an_entry_goes() {
    let home = Home::lived_in("cache_links");
    home.link(".cache/to-documents", "Documents");
    home.link(".cache/some-app/to-documents", "Documents");
    home.put(".cache/some-app/data");

    let out = home.run_ok(&["--cache", "--yes"]);

    home.assert_removed(&[".cache/some-app"], &out);
    home.assert_kept(&[".cache/to-documents", "Documents/thesis.txt"], &out);
}

#[test]
fn test_a_dev_run_removes_what_is_safe_and_keeps_the_rest() {
    let home = Home::new("dev_run");
    // Caches that come back without a download.
    let safe = [
        ".npm/_cacache/content-v2/sha512/ab/cd",
        ".cache/yarn/v6/npm-left-pad",
        ".bun/install/cache/left-pad",
        ".cache/pipenv/http/a",
        ".cache/pypoetry/cache/artifacts/a",
        ".cache/pip/http/a",
        ".cache/uv/archive-v0/a",
        ".cache/deno/deps/a",
        ".cache/deno/gen/a",
        ".cache/deno/npm/a",
        ".cargo/registry/src/index.crates.io-1/foo-1.0/lib.rs",
        ".cargo/git/checkouts/repo-1/abc1234/lib.rs",
    ];
    // Caches that have to be downloaded again, or that builds read from: only
    // with --deep.
    let redownload = [
        ".cargo/registry/cache/index.crates.io-1/foo-1.0.crate",
        ".cargo/git/db/repo-1/HEAD",
        ".yarn/berry/cache/left-pad.zip",
        ".gradle/caches/modules-2/files-2.1/a.jar",
    ];
    // What is not a cache at all, with or without --deep.
    let never = [
        ".cargo/bin/cargo-watch",
        ".cache/pypoetry/virtualenvs/env-py3.12/bin/python",
        ".gradle/wrapper/dists/gradle-8.5-bin/abc/bin/gradle",
        ".cache/deno/location_data/aGFzaA/kv.sqlite3",
        ".cache/deno/location_data/aGFzaA/local_storage",
    ];
    for rel in safe.iter().chain(redownload.iter()).chain(never.iter()) {
        home.put(rel);
    }

    let out = home.run_ok(&["--dev", "--yes"]);
    home.assert_removed(&safe, &out);
    home.assert_kept(&redownload, &out);
    home.assert_kept(&never, &out);

    let out = home.run_ok(&["--dev", "--yes", "--deep"]);
    home.assert_removed(&redownload, &out);
    home.assert_kept(&never, &out);
}

#[test]
fn test_a_json_run_reports_what_it_removed() {
    let home = Home::lived_in("json_run");

    let out = home.run_ok(&["--cache", "--trash", "--json", "--yes"]);

    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("not one JSON document ({e})\n{}", report(&out)));
    assert_eq!(doc["status"], "ok", "{}", report(&out));
    assert_eq!(doc["dry_run"], false, "{}", report(&out));
    let cache = doc["operations"]["cache"].as_u64().unwrap();
    let trash = doc["operations"]["trash"].as_u64().unwrap();
    assert!(cache > 0 && trash > 0, "{}", report(&out));
    assert_eq!(doc["total_freed_bytes"], cache + trash, "{}", report(&out));
    home.assert_removed(
        &[
            ".cache/thumbnails",
            ".local/share/Trash/files/old.txt",
            ".Trash/older.txt",
        ],
        &out,
    );
    home.assert_kept(&["Documents/thesis.txt"], &out);
}

/// Sign-ins, histories and uploads that live in the cache directory stay, and a
/// profile nobody listed is found by what is in it and named.
#[test]
fn test_cache_run_keeps_sign_ins_and_histories() {
    let home = Home::new("keep_sign_ins");
    let kept = [
        ".cache/spotify/Storage/song.file",
        ".cache/zsh/history",
        ".cache/greenclip.history",
        ".cache/rclone/vfs/remote/pending.txt",
        ".cache/ms-playwright/mcp-chrome-profile/Local State",
        ".cache/ms-playwright/mcp-chrome-profile/Default/Cookies",
    ];
    for rel in kept {
        home.put(rel);
    }
    home.put(".cache/thumbnails/large/x.png");

    let out = home.run_ok(&["--cache", "--yes"]);
    home.assert_kept(&kept, &out);
    home.assert_removed(&[".cache/thumbnails/large/x.png"], &out);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        said.contains("browser sign-ins are inside: ms-playwright"),
        "{said}"
    );
}

/// A link in the cache stays where the person put it, and so does an entry with
/// a socket in it. Both are named.
#[test]
fn test_cache_run_leaves_links_and_sockets() {
    let home = Home::new("links_sockets");
    home.put("other-disk/cache/blob");
    home.link(".cache/moved", "other-disk/cache");
    home.put(".cache/daemon/state/log");
    // A socket's path has to be short, so it is made near the top and moved in.
    let short = home.path("s");
    let _listener = UnixListener::bind(&short).unwrap();
    fs::rename(&short, home.path(".cache/daemon/state/bus")).unwrap();
    home.put(".cache/thumbnails/large/a.png");

    let out = home.run_ok(&["--cache", "--yes"]);

    home.assert_kept(
        &[
            ".cache/moved",
            "other-disk/cache/blob",
            ".cache/daemon/state/bus",
            ".cache/daemon/state/log",
        ],
        &out,
    );
    home.assert_removed(&[".cache/thumbnails/large/a.png"], &out);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("as they are links: moved"), "{said}");
    assert!(said.contains("a socket is inside: daemon"), "{said}");
}

// ── What --cache keeps: what a running program is using ──

/// A shell that runs `script`, says it is up and waits until it is dropped.
/// `shell` is `/bin/sh` or a link to it, and `file` is `$1` in the script.
struct Running(Child);

impl Running {
    fn new(shell: &Path, script: &str, file: &Path) -> Running {
        let script = format!("{script}echo up; read line");
        let mut child = Command::new(shell)
            // A shell that goes by its arguments still sees itself as `sh`;
            // the process is called after the path it was started by.
            .arg0("sh")
            .env_clear()
            .current_dir("/")
            .args(["-c", &script, "sh"])
            .arg(file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        Running(child)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

#[test]
fn test_cache_run_keeps_what_running_programs_use() {
    let home = Home::new("in_use");
    for rel in [
        ".cache/held-fixture/blob",
        ".cache/settings-fixture/blob",
        ".config/settings-fixture/state",
        ".cache/dotted-fixture/blob",
        ".dotted-fixture/state",
        ".cache/oxi-named/blob",
        ".cache/idle-fixture/blob",
        ".config/idle-fixture/state",
    ] {
        home.put(rel);
    }
    let sh = Path::new("/bin/sh");
    let named = home.path(".local/bin/oxi-named");
    symlink("/bin/sh", &named).unwrap();
    let open = "exec 3<\"$1\"; ";
    let _running = [
        Running::new(sh, open, &home.path(".cache/held-fixture/blob")),
        Running::new(sh, open, &home.path(".config/settings-fixture/state")),
        Running::new(sh, open, &home.path(".dotted-fixture/state")),
        Running::new(&named, "", sh),
    ];
    let kept = [
        ".cache/held-fixture/blob",
        ".cache/settings-fixture/blob",
        ".cache/dotted-fixture/blob",
        ".cache/oxi-named/blob",
    ];

    let dry = home.run_ok(&["--cache", "--dry-run", "--verbose"]);
    let said = String::from_utf8_lossy(&dry.stdout);
    // The heading, and a row for each entry under it.
    let rows: Vec<&str> = said
        .lines()
        .skip_while(|line| !line.contains("Kept, in use:"))
        .skip(1)
        .take_while(|line| line.contains('\u{2022}'))
        .collect();
    let rows = rows.join("\n");
    for name in [
        "held-fixture",
        "settings-fixture",
        "dotted-fixture",
        "oxi-named",
    ] {
        assert!(rows.contains(name), "{said}");
    }
    assert!(!rows.contains("idle-fixture"), "{said}");

    let out = home.run_ok(&["--cache", "--yes"]);
    home.assert_kept(&kept, &out);
    home.assert_removed(&[".cache/idle-fixture/blob"], &out);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("Kept, in use: 4 small entries"), "{said}");
}

// ── What --cache clears outside ~/.cache ──

#[test]
fn test_cache_run_clears_the_caches_apps_keep_elsewhere() {
    let home = Home::new("app_caches");
    let cleared = [
        ".config/editor-fixture/Cache/Cache_Data/entry",
        ".var/app/org.fixture.App/cache/assets/blob",
        ".var/app/org.fixture.App/config/web/Code Cache/js/index",
        ".cache/idle-fixture/blob",
    ];
    let kept = [
        ".config/editor-fixture/Cookies",
        ".config/editor-fixture/Service Worker/CacheStorage/site",
        ".config/open-fixture/Cache/Cache_Data/entry",
        ".config/open-fixture/state",
        ".config/named-fixture/Cache/Cache_Data/entry",
        ".var/app/org.fixture.App/data/save",
    ];
    for rel in cleared.iter().chain(&kept) {
        home.put(rel);
    }
    let _running = Running::new(
        Path::new("/bin/sh"),
        "exec 3<\"$1\"; ",
        &home.path(".config/open-fixture/state"),
    );
    let args = ["--cache", "--keep", "named-fixture"];

    let doctor = run_with_keep(
        &home,
        &["--doctor"],
        "~/.config/named-fixture:editor-fixture",
    );
    let said = stdout(&doctor);
    let above = run_with_keep(&home, &["--doctor"], "~/.config");
    assert!(
        stdout(&above).contains("~/.config: keeps the caches of every application under it"),
        "{}",
        report(&above)
    );
    for line in [
        "~/.config/named-fixture: keeps the caches that named-fixture has outside",
        "editor-fixture: keeps the caches that editor-fixture has outside",
    ] {
        assert!(said.contains(line), "{said}");
    }

    let dry = home.run_ok(&[&args[..], &["--dry-run"]].concat());
    let said = String::from_utf8_lossy(&dry.stdout);
    assert!(said.contains("editor-fixture (app cache)"), "{said}");
    assert!(!said.contains("App caches"), "{said}");
    home.assert_kept(&cleared, &dry);

    let out = home.run_ok(&[&args[..], &["--yes"]].concat());
    home.assert_kept(&kept, &out);
    home.assert_removed(&cleared, &out);
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        said.contains("Kept because of --keep: named-fixture"),
        "{said}"
    );
}

#[test]
fn test_a_no_to_a_moved_cache_is_not_a_no_to_app_caches() {
    let home = Home::new("moved_and_apps");
    let app = ".config/editor-fixture/Cache/Cache_Data/entry";
    let run = || {
        home.oxiclean(&["--cache"])
            .env("XDG_CACHE_HOME", home.path("moved"))
            .output()
            .unwrap()
    };

    // Nothing but an empty file in it: nothing to ask about, and it stays.
    home.put(app);
    fs::create_dir_all(home.path("moved")).unwrap();
    fs::write(home.path("moved/empty"), b"").unwrap();
    let out = run();
    home.assert_kept(&["moved/empty"], &out);
    home.assert_removed(&[app], &out);
    assert!(!stdout(&out).contains("[y/N]"), "{}", report(&out));

    // No one says yes to the moved cache.
    home.put(app);
    home.put("moved/idle-fixture/blob");
    let out = run();
    home.assert_kept(&["moved/idle-fixture/blob", "moved/empty"], &out);
    home.assert_removed(&[app], &out);
    assert!(stdout(&out).contains("Left alone"), "{}", report(&out));
}

// ── What --cache keeps: --keep and OXICLEAN_KEEP ──

/// A home with a cache of a few entries and a document, each file 4 KiB.
fn home_with_cache(name: &str) -> Home {
    let home = Home::new(name);
    for rel in MOZILLA
        .iter()
        .chain(&WEBSHELL)
        .chain(&THUMBNAILS)
        .chain(&MODELS)
        .chain(&["Documents/thesis.txt"])
    {
        home.put(rel);
    }
    home
}

const MOZILLA: [&str; 2] = [
    ".cache/mozilla/firefox/cache2/entry",
    ".cache/mozilla/extensions/x",
];
const WEBSHELL: [&str; 1] = [".cache/webshell-fixture/Default/Cache/data_0"];
const THUMBNAILS: [&str; 1] = [".cache/thumbnails/large/a.png"];
const MODELS: [&str; 1] = [".cache/huggingface/hub/model.bin"];

/// `args` run with `OXICLEAN_KEEP` set to `list`.
fn run_with_keep(home: &Home, args: &[&str], list: &str) -> Output {
    home.oxiclean(args)
        .env("OXICLEAN_KEEP", list)
        .output()
        .unwrap()
}

fn succeeded(out: &Output) {
    assert!(out.status.success(), "{}", report(out));
}

#[test]
fn test_what_the_flag_names_is_kept_and_said() {
    let home = home_with_cache("keep_flag");
    let out = home.run_ok(&["--cache", "--yes", "--keep", "mozilla"]);
    home.assert_kept(&MOZILLA, &out);
    home.assert_kept(&MODELS, &out);
    home.assert_kept(&["Documents/thesis.txt"], &out);
    home.assert_removed(&WEBSHELL, &out);
    home.assert_removed(&THUMBNAILS, &out);
    assert!(
        stdout(&out).contains("Kept because of --keep: mozilla"),
        "{}",
        report(&out)
    );

    // `--quiet` leaves the line out and keeps the entry all the same.
    let quiet = home_with_cache("keep_flag_quiet");
    let out = quiet.run_ok(&["--cache", "--yes", "--quiet", "--keep", "mozilla"]);
    quiet.assert_kept(&MOZILLA, &out);
    quiet.assert_removed(&THUMBNAILS, &out);
    assert!(!stdout(&out).contains("Kept because"), "{}", report(&out));
}

#[test]
fn test_what_the_variable_names_is_kept_and_said() {
    let home = home_with_cache("keep_env");
    let out = run_with_keep(&home, &["--cache", "--yes"], "mozilla:webshell-fixture");
    succeeded(&out);
    home.assert_kept(&MOZILLA, &out);
    home.assert_kept(&WEBSHELL, &out);
    home.assert_removed(&THUMBNAILS, &out);
    assert!(
        stdout(&out).contains("Kept because of OXICLEAN_KEEP: mozilla, webshell-fixture"),
        "{}",
        report(&out)
    );
}

#[test]
fn test_the_flag_and_the_variable_add_up() {
    let home = home_with_cache("keep_both");
    let out = home
        .oxiclean(&["--cache", "--yes", "--keep", "mozilla"])
        .env("OXICLEAN_KEEP", "webshell-fixture")
        .output()
        .unwrap();
    succeeded(&out);
    home.assert_kept(&MOZILLA, &out);
    home.assert_kept(&WEBSHELL, &out);
    home.assert_removed(&THUMBNAILS, &out);
    let said = stdout(&out);
    assert!(said.contains("Kept because of --keep: mozilla"), "{said}");
    assert!(
        said.contains("Kept because of OXICLEAN_KEEP: webshell-fixture"),
        "{said}"
    );
}

#[test]
fn test_a_path_keeps_the_whole_entry_it_lies_in() {
    let home = home_with_cache("keep_path");
    let full = format!("{}/.cache/webshell-fixture/Default", home.dir.display());
    let list = format!("~/.cache/mozilla/firefox:{full}");
    let out = run_with_keep(&home, &["--cache", "--yes"], &list);
    succeeded(&out);
    // `mozilla/extensions` is kept with `mozilla/firefox`, as `--cache` removes
    // whole entries of the cache directory.
    home.assert_kept(&MOZILLA, &out);
    home.assert_kept(&WEBSHELL, &out);
    home.assert_removed(&THUMBNAILS, &out);
}

#[test]
fn test_a_mistyped_name_keeps_nothing_and_says_nothing() {
    let home = home_with_cache("keep_typo");
    let out = home.run_ok(&["--cache", "--yes", "--keep", "mozila"]);
    home.assert_removed(&MOZILLA, &out);
    home.assert_removed(&WEBSHELL, &out);
    home.assert_removed(&THUMBNAILS, &out);
    assert!(!stdout(&out).contains("Kept because"), "{}", report(&out));
}

#[test]
fn test_what_the_cache_spares_anyway_is_not_said_to_be_kept_by_the_list() {
    let home = home_with_cache("keep_spared");
    let out = home.run_ok(&["--cache", "--yes", "--keep", "huggingface"]);
    home.assert_kept(&MODELS, &out);
    home.assert_removed(&THUMBNAILS, &out);
    assert!(!stdout(&out).contains("Kept because"), "{}", report(&out));
}

#[test]
fn test_a_dry_run_names_what_would_be_kept_and_changes_nothing() {
    let home = home_with_cache("keep_dry");
    let out = home.dry_run_changes_nothing(&["--cache", "--dry-run", "--keep", "mozilla"]);
    let said = stdout(&out);
    assert!(said.contains("Kept because of --keep: mozilla"), "{said}");
    // What the preview names is what would go.
    let named: Vec<&str> = said
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("\u{2022} "))
        .filter_map(|row| row.split_whitespace().nth(2))
        .collect();
    assert!(named.contains(&"webshell-fixture"), "{said}");
    assert!(named.contains(&"thumbnails"), "{said}");
    assert!(!named.contains(&"mozilla"), "{said}");
}

#[test]
fn test_an_entry_that_cannot_be_used_stops_the_run_before_anything_is_removed() {
    let home = home_with_cache("keep_refused");
    let before = home.snapshot();

    let out = home.run(&["--cache", "--yes", "--keep", "mozilla:../Documents"]);
    assert_eq!(out.status.code(), Some(2), "{}", report(&out));
    assert!(
        stdout(&out).contains("--keep: '../Documents' has .. in it"),
        "{}",
        report(&out)
    );
    assert_eq!(before, home.snapshot());

    // The variable is named as the variable.
    let out = run_with_keep(&home, &["--cache", "--yes"], "mozilla:~bob/x");
    assert_eq!(out.status.code(), Some(2), "{}", report(&out));
    assert!(
        stdout(&out).contains("OXICLEAN_KEEP: '~bob/x' "),
        "{}",
        report(&out)
    );
    assert_eq!(before, home.snapshot());

    // A value that is not text is no list at all, so it is no list to leave out.
    let mut command = home.oxiclean(&["--cache", "--yes"]);
    command.env("OXICLEAN_KEEP", OsStr::from_bytes(b"mozilla:\xff"));
    let out = command.output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", report(&out));
    assert!(
        stdout(&out).contains("OXICLEAN_KEEP is not valid UTF-8"),
        "{}",
        report(&out)
    );
    assert_eq!(before, home.snapshot());

    // `--json` gets one document.
    let out = home.run(&["--cache", "--yes", "--json", "--keep", "../x"]);
    assert_eq!(out.status.code(), Some(2), "{}", report(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("not one JSON document ({e})\n{}", report(&out)));
    assert_eq!(doc["status"], "error", "{}", report(&out));
    assert!(
        doc["error"]
            .as_str()
            .unwrap()
            .starts_with("--keep: '../x' "),
        "{}",
        report(&out)
    );
    assert_eq!(before, home.snapshot());
}

#[test]
fn test_the_flag_where_the_cache_is_not_cleaned_is_refused_and_the_variable_is_not_read() {
    let home = home_with_cache("keep_without_cache");
    let before = home.snapshot();
    let out = home.run(&["--trash", "--dry-run", "--keep", "mozilla"]);
    assert_eq!(out.status.code(), Some(2), "{}", report(&out));
    assert!(
        stdout(&out).contains("--keep only works when the cache is cleaned"),
        "{}",
        report(&out)
    );
    // A run that leaves the cache alone has no use for the variable, even for
    // one that could not be used.
    let out = run_with_keep(&home, &["--trash", "--dry-run"], "../x");
    succeeded(&out);
    assert_eq!(before, home.snapshot());
}

#[test]
fn test_keeping_the_cache_directory_itself_cleans_nothing() {
    let home = home_with_cache("keep_everything");
    let before = home.snapshot();

    let out = run_with_keep(&home, &["--cache", "--yes"], "mozilla:~/.cache");
    succeeded(&out);
    assert_eq!(before, home.snapshot());
    assert!(
        stdout(&out).contains("Nothing cleaned: OXICLEAN_KEEP names the cache directory itself"),
        "{}",
        report(&out)
    );

    let out = home.run_ok(&["--cache", "--yes", "--keep", "~/.cache/"]);
    assert_eq!(before, home.snapshot());
    assert!(
        stdout(&out).contains("Nothing cleaned: --keep names the cache directory itself"),
        "{}",
        report(&out)
    );
}

#[test]
fn test_a_list_only_ever_makes_a_run_remove_less() {
    use std::collections::BTreeSet;
    // The same home, cleaned with nothing kept and with each of these lists:
    // what is left after the first is left after every other.
    let lists: [(&[&str], &str); 9] = [
        (&["mozilla"], ""),
        (&[], "mozilla:webshell-fixture"),
        (&["huggingface"], "thumbnails"),
        (&["nowhere"], "webshell-fixture/Default/Cache"),
        (&["~/.cache/thumbnails/large"], "/etc"),
        (&["mozilla/", "./webshell-fixture"], ""),
        (&["Documents"], "~/Documents"),
        (
            &["mozilla", "webshell-fixture", "thumbnails", "huggingface"],
            "",
        ),
        (&[""], "::"),
    ];
    let remaining = |home: &Home| -> BTreeSet<String> { home.snapshot().into_iter().collect() };
    let baseline = home_with_cache("keep_baseline");
    baseline.run_ok(&["--cache", "--yes"]);
    let baseline = remaining(&baseline);
    // What is left is what a run spares without being told, and the document.
    for rel in ["Documents/thesis.txt", ".cache/huggingface/hub/model.bin"] {
        assert!(baseline.iter().any(|line| line.starts_with(rel)), "{rel}");
    }

    for (n, (flags, env)) in lists.iter().enumerate() {
        let home = home_with_cache(&format!("keep_less_{n}"));
        let before = remaining(&home);
        let mut args = vec!["--cache", "--yes"];
        for flag in *flags {
            args.extend(["--keep", flag]);
        }
        let out = run_with_keep(&home, &args, env);
        succeeded(&out);
        let after = remaining(&home);
        assert!(
            after.is_superset(&baseline),
            "{flags:?} {env:?}\n{}",
            report(&out)
        );
        assert!(
            after.is_subset(&before),
            "{flags:?} {env:?}\n{}",
            report(&out)
        );
    }
}

#[test]
fn test_the_doctor_says_what_each_entry_of_the_keep_list_comes_to() {
    let home = home_with_cache("doctor_keep");
    let full = format!("{}/.cache/webshell-fixture/Default", home.dir.display());
    let list = format!("mozilla:mozila:~/.cache/thumbnails/large:{full}:../x:/etc:huggingface:uv");
    let before = home.snapshot();

    let out = run_with_keep(&home, &["--doctor"], &list);
    succeeded(&out);
    assert_eq!(before, home.snapshot());
    let said = stdout(&out);
    assert_eq!(
        doctor_row(&said, "Keep list"),
        Some("set (OXICLEAN_KEEP)"),
        "{}",
        report(&out)
    );
    // One line for each entry under the row, an entry that cannot be used first.
    let more = format!("  {:<15} ", "");
    let lines: Vec<&str> = said
        .lines()
        .skip_while(|line| !line.starts_with("  Keep list"))
        .skip(1)
        .take_while(|line| line.starts_with(&more))
        .map(str::trim)
        .collect();
    assert_eq!(
        lines,
        [
            "../x: has .. in it: name the entry in the cache directory, or give its full path",
            "mozilla: kept",
            "mozila: no mozila in the cache directory",
            "~/.cache/thumbnails/large: keeps all of thumbnails: --cache keeps or removes a whole entry",
            "~/.cache/webshell-fixture/Default: keeps all of webshell-fixture: --cache keeps or removes a whole entry",
            "/etc: not in the cache directory, nor a directory of an application",
            "huggingface: --cache never removes huggingface",
            "uv: --cache leaves uv alone anyway, and --dev still cleans it; --skip uv stops that",
        ],
        "{}",
        report(&out)
    );
    // Safe to paste, whatever the list held.
    assert!(
        !said.contains(&home.dir.display().to_string()),
        "{}",
        report(&out)
    );

    // Not set, and a value that is not text.
    let out = home.run_ok(&["--doctor"]);
    assert_eq!(
        doctor_row(&stdout(&out), "Keep list"),
        Some("none set (OXICLEAN_KEEP)"),
        "{}",
        report(&out)
    );
    let mut command = home.oxiclean(&["--doctor"]);
    command.env("OXICLEAN_KEEP", OsStr::from_bytes(b"\xff"));
    let out = command.output().unwrap();
    succeeded(&out);
    assert!(
        stdout(&out).contains("OXICLEAN_KEEP: not valid UTF-8, so it was not read"),
        "{}",
        report(&out)
    );
}

#[test]
fn test_the_doctor_json_has_the_keep_list() {
    let home = home_with_cache("doctor_keep_json");
    let out = run_with_keep(&home, &["--doctor", "--json"], "mozilla:mozila");
    succeeded(&out);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("not one JSON document ({e})\n{}", report(&out)));
    assert_eq!(
        doc["places"]["keep"],
        serde_json::json!([
            {"entry": "mozilla", "status": "kept", "detail": "kept"},
            {
                "entry": "mozila",
                "status": "not_there",
                "detail": "no mozila in the cache directory"
            },
        ]),
        "{}",
        report(&out)
    );
    let out = home.run_ok(&["--doctor", "--json"]);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["places"]["keep"], serde_json::json!([]));
}

// ── What a run leaves out: --skip and OXICLEAN_SKIP ──

/// What `--all` does to the system itself, as `--skip` names it. With these left
/// out, `--all` is the cache and the trash, and both stay in the home of a test.
const SYSTEM_OPERATIONS: &str = "packages,orphans,aur,flatpak,snap,journal,coredumps";

const EVERY_OPERATION: &str = "cache,packages,orphans,aur,flatpak,snap,journal,trash,coredumps";

/// `args` run with `OXICLEAN_SKIP` set to `list`.
fn run_with_skip(home: &Home, args: &[&str], list: &str) -> Output {
    home.oxiclean(args)
        .env("OXICLEAN_SKIP", list)
        .output()
        .unwrap()
}

/// The line that says what the variable left out.
fn skipping(names: &str) -> String {
    format!("Skipping: {} (OXICLEAN_SKIP)", names.replace(',', ", "))
}

#[test]
fn test_the_variable_leaves_operations_out_of_all_and_the_run_says_so() {
    let home = Home::lived_in("skip_variable");
    let out = run_with_skip(&home, &["--all", "--yes"], SYSTEM_OPERATIONS);
    succeeded(&out);
    home.assert_removed(
        &[
            ".cache/mozilla/firefox/cache2/entry",
            ".local/share/Trash/files/old.txt",
        ],
        &out,
    );
    home.assert_kept(&["Documents/thesis.txt"], &out);
    assert!(
        stdout(&out).contains(&skipping(SYSTEM_OPERATIONS)),
        "{}",
        report(&out)
    );
}

#[test]
fn test_the_flag_and_the_variable_add_up_and_only_the_variable_is_said() {
    let home = Home::lived_in("skip_adds_up");
    let out = run_with_skip(
        &home,
        &["--all", "--yes", "--skip", "cache,coredumps"],
        "packages,orphans,aur,flatpak,snap,journal",
    );
    succeeded(&out);
    home.assert_removed(&[".local/share/Trash/files/old.txt"], &out);
    home.assert_kept(
        &[
            ".cache/mozilla/firefox/cache2/entry",
            "Documents/thesis.txt",
        ],
        &out,
    );
    let said = stdout(&out);
    assert!(
        said.contains(&skipping("packages,orphans,aur,flatpak,snap,journal")),
        "{}",
        report(&out)
    );
    // What the command line left out is in the command line.
    assert!(!said.contains("coredumps"), "{}", report(&out));
}

#[test]
fn test_a_name_in_the_variable_that_does_not_suit_the_run_is_passed_over() {
    // `uv` is a tool of --dev: --all has none to leave out, and says nothing of it.
    let home = Home::lived_in("skip_passed_over");
    let out = run_with_skip(
        &home,
        &["--all", "--yes"],
        &format!("{SYSTEM_OPERATIONS},uv"),
    );
    succeeded(&out);
    assert!(
        stdout(&out).contains(&skipping(SYSTEM_OPERATIONS)),
        "{}",
        report(&out)
    );

    // `cache` is an operation: --dev has none to leave out.
    let home = Home::new("skip_passed_over_dev");
    home.put(".npm/_cacache/content-v2/sha512/ab/cd");
    let out = run_with_skip(&home, &["--dev", "--yes"], "cache,uv");
    succeeded(&out);
    home.assert_removed(&[".npm/_cacache/content-v2/sha512/ab/cd"], &out);
    assert!(stdout(&out).contains(&skipping("uv")), "{}", report(&out));
}

#[test]
fn test_what_the_variable_says_is_said_to_people_and_not_to_machines_or_quiet_runs() {
    let home = Home::lived_in("skip_said");
    for flag in ["--quiet", "--json"] {
        let out = run_with_skip(&home, &["--all", "--dry-run", flag], SYSTEM_OPERATIONS);
        succeeded(&out);
        assert!(
            !stdout(&out).contains("Skipping:"),
            "{flag}\n{}",
            report(&out)
        );
    }
}

#[test]
fn test_a_name_that_no_run_knows_stops_the_run_before_anything_is_removed() {
    let home = Home::lived_in("skip_unknown_name");
    home.put(".npm/_cacache/content-v2/sha512/ab/cd");
    let before = home.snapshot();

    // Dry runs for `--all`, which looks at the whole system if it is let in.
    for args in [["--all", "--dry-run"], ["--dev", "--yes"]] {
        let out = run_with_skip(&home, &args, "aur,pacakges");
        assert_eq!(out.status.code(), Some(2), "{args:?}\n{}", report(&out));
        assert!(
            stdout(&out).contains("OXICLEAN_SKIP: unknown name 'pacakges'. For --all: "),
            "{args:?}\n{}",
            report(&out)
        );
        assert_eq!(before, home.snapshot(), "{args:?}");
    }

    // A run that has nothing to leave out of does not look at the variable.
    let out = run_with_skip(&home, &["--cache", "--dry-run"], "pacakges");
    succeeded(&out);

    // The flag is named as the flag, and `--json` gets one document.
    let out = home.run(&["--all", "--dry-run", "--json", "--skip", "pacakges"]);
    assert_eq!(out.status.code(), Some(2), "{}", report(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("not one JSON document ({e})\n{}", report(&out)));
    assert_eq!(doc["status"], "error", "{}", report(&out));
    assert!(
        doc["error"]
            .as_str()
            .unwrap()
            .starts_with("--skip: unknown name 'pacakges'. "),
        "{}",
        report(&out)
    );

    // A value that is not text is no list at all.
    let mut command = home.oxiclean(&["--all", "--dry-run"]);
    command.env("OXICLEAN_SKIP", OsStr::from_bytes(b"aur,\xff"));
    let out = command.output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", report(&out));
    assert!(
        stdout(&out).contains("OXICLEAN_SKIP is not valid UTF-8"),
        "{}",
        report(&out)
    );
    assert_eq!(before, home.snapshot());
}

#[test]
fn test_a_name_of_the_flag_has_to_suit_the_run() {
    let home = Home::lived_in("skip_flag_suits");
    for (args, said) in [
        (
            ["--cache", "--skip", "packages", "--dry-run"],
            "--skip packages only works together with --all",
        ),
        (
            ["--all", "--skip", "uv", "--dry-run"],
            "--skip uv only works together with --dev",
        ),
        (
            ["--dev", "--skip", "cache", "--dry-run"],
            "--skip cache only works together with --all",
        ),
        (
            ["--all", "--skip", "dev", "--dry-run"],
            "--skip: unknown name 'dev'. For --all: ",
        ),
        (
            ["--all", "--skip", "trim", "--dry-run"],
            "--skip: unknown name 'trim'. For --all: ",
        ),
    ] {
        let out = home.run(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}\n{}", report(&out));
        assert!(stdout(&out).contains(said), "{args:?}\n{}", report(&out));
    }
}

#[test]
fn test_when_all_is_left_out_there_is_nothing_left_to_do() {
    let home = Home::lived_in("skip_everything");
    let before = home.snapshot();

    let out = run_with_skip(&home, &["--all", "--dry-run"], EVERY_OPERATION);
    assert_eq!(out.status.code(), Some(1), "{}", report(&out));
    assert!(
        stdout(&out).contains(
            "Nothing left to do: everything that --all selects is left out by --skip or OXICLEAN_SKIP."
        ),
        "{}",
        report(&out)
    );

    // By the flag too, and `--json` gets one document.
    let out = home.run(&["--all", "--dry-run", "--json", "--skip", EVERY_OPERATION]);
    assert_eq!(out.status.code(), Some(1), "{}", report(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("not one JSON document ({e})\n{}", report(&out)));
    assert_eq!(doc["status"], "error", "{}", report(&out));
    assert_eq!(
        doc["error"],
        "nothing left to do: everything that --all selects is left out by --skip or OXICLEAN_SKIP",
        "{}",
        report(&out)
    );
    assert_eq!(before, home.snapshot());
}

#[test]
fn test_a_dev_run_leaves_out_the_tools_it_is_told_to() {
    let home = Home::new("dev_skip");
    let cargo = [
        ".cargo/registry/src/index.crates.io-1/foo-1.0/lib.rs",
        ".cargo/git/checkouts/repo-1/abc1234/lib.rs",
    ];
    let pip = [".cache/pip/http/a"];
    let yarn = [".cache/yarn/v6/npm-left-pad"];
    let bun = [".bun/install/cache/left-pad"];
    let npm = [".npm/_cacache/content-v2/sha512/ab/cd"];
    for rel in cargo
        .iter()
        .chain(&pip)
        .chain(&yarn)
        .chain(&bun)
        .chain(&npm)
    {
        home.put(rel);
    }

    // A dry run does not list them, and the variable's are said.
    let out = run_with_skip(
        &home,
        &["--dev", "--dry-run", "--skip", "cargo,pip,yarn"],
        "bun",
    );
    succeeded(&out);
    let said = stdout(&out);
    assert!(said.contains("\u{2022} npm"), "{}", report(&out));
    for name in ["cargo", "pip", "yarn", "bun"] {
        assert!(
            !said.contains(&format!("\u{2022} {name}")),
            "{name}\n{}",
            report(&out)
        );
    }
    assert!(said.contains(&skipping("bun")), "{}", report(&out));

    // The flag, with a use for each name or several in one, and the variable.
    let out = run_with_skip(
        &home,
        &["--dev", "--yes", "--skip", "cargo", "--skip", "pip,yarn"],
        "bun",
    );
    succeeded(&out);
    for kept in [&cargo[..], &pip, &yarn, &bun] {
        home.assert_kept(kept, &out);
    }
    home.assert_removed(&npm, &out);
}

#[test]
fn test_deep_does_not_bring_back_what_was_left_out_of_dev() {
    let home = Home::new("dev_skip_deep");
    // All the caches of cargo and of yarn, and one that is not left out.
    let cargo = [
        ".cargo/registry/src/index.crates.io-1/foo-1.0/lib.rs",
        ".cargo/registry/cache/index.crates.io-1/foo-1.0.crate",
        ".cargo/git/checkouts/repo-1/abc1234/lib.rs",
        ".cargo/git/db/repo-1/HEAD",
    ];
    let yarn = [
        ".cache/yarn/v6/npm-left-pad",
        ".yarn/berry/cache/left-pad.zip",
    ];
    let gradle = [".gradle/caches/modules-2/files-2.1/a.jar"];
    for rel in cargo.iter().chain(&yarn).chain(&gradle) {
        home.put(rel);
    }

    let out = home.run_ok(&["--dev", "--yes", "--deep", "--skip", "cargo,yarn"]);
    home.assert_kept(&cargo, &out);
    home.assert_kept(&yarn, &out);
    home.assert_removed(&gradle, &out);
}

#[test]
fn test_the_doctor_says_what_each_name_of_the_skip_list_comes_to() {
    let home = home_with_cache("doctor_skip");
    let before = home.snapshot();

    let out = run_with_skip(&home, &["--doctor"], "aur, uv,pacakges,trim");
    succeeded(&out);
    assert_eq!(before, home.snapshot());
    let said = stdout(&out);
    assert_eq!(
        doctor_row(&said, "Skip list"),
        Some("set (OXICLEAN_SKIP)"),
        "{}",
        report(&out)
    );
    let more = format!("  {:<15} ", "");
    let lines: Vec<&str> = said
        .lines()
        .skip_while(|line| !line.starts_with("  Skip list"))
        .skip(1)
        .take_while(|line| line.starts_with(&more))
        .map(str::trim)
        .collect();
    assert_eq!(
        lines,
        [
            "aur: left out of --all",
            "uv: left out of --dev",
            "pacakges: not an operation of --all or a tool of --dev",
            "trim: not an operation of --all or a tool of --dev",
        ],
        "{}",
        report(&out)
    );

    // Not set, empty, and not text.
    let out = home.run_ok(&["--doctor"]);
    assert_eq!(
        doctor_row(&stdout(&out), "Skip list"),
        Some("none set (OXICLEAN_SKIP)"),
        "{}",
        report(&out)
    );
    let out = run_with_skip(&home, &["--doctor"], "");
    succeeded(&out);
    assert_eq!(
        doctor_row(&stdout(&out), "Skip list"),
        Some("none set (OXICLEAN_SKIP)"),
        "{}",
        report(&out)
    );
    let mut command = home.oxiclean(&["--doctor"]);
    command.env("OXICLEAN_SKIP", OsStr::from_bytes(b"\xff"));
    let out = command.output().unwrap();
    succeeded(&out);
    assert!(
        stdout(&out).contains("OXICLEAN_SKIP: not valid UTF-8, so it was not read"),
        "{}",
        report(&out)
    );
}

#[test]
fn test_the_doctor_json_has_the_skip_list() {
    let home = Home::new("doctor_skip_json");
    let out = run_with_skip(&home, &["--doctor", "--json"], "aur,uv,pacakges");
    succeeded(&out);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("not one JSON document ({e})\n{}", report(&out)));
    assert_eq!(
        doc["places"]["skip"],
        serde_json::json!([
            {"entry": "aur", "status": "operation", "detail": "left out of --all"},
            {"entry": "uv", "status": "dev_tool", "detail": "left out of --dev"},
            {
                "entry": "pacakges",
                "status": "not_understood",
                "detail": "not an operation of --all or a tool of --dev"
            },
        ]),
        "{}",
        report(&out)
    );
    let out = home.run_ok(&["--doctor", "--json"]);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["places"]["skip"], serde_json::json!([]));
}

// ── What a dry run of --cache names ──

/// `len` bytes that do not compress, so that a file system that does (btrfs
/// mounted with `compress=zstd`) still reports sizes that follow the lengths.
fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

#[test]
fn test_a_dry_run_of_the_cache_names_the_biggest_entries_first() {
    let home = Home::new("cache_preview");
    // Twelve entries, each a little bigger than the one before, and a thirteenth,
    // the biggest, with a name that tries to move the cursor.
    for n in 1..=12usize {
        let rel = format!(".cache/app{n:02}/data");
        fs::create_dir_all(home.path(&rel).parent().unwrap()).unwrap();
        fs::write(home.path(&rel), noise(n * 8192)).unwrap();
    }
    let odd = ".cache/\u{1b}[2Jevil/data";
    fs::create_dir_all(home.path(odd).parent().unwrap()).unwrap();
    fs::write(home.path(odd), noise(13 * 8192)).unwrap();

    let out = home.dry_run_changes_nothing(&["--cache", "--dry-run"]);
    let said = stdout(&out);
    assert!(!said.contains('\u{1b}'), "{}", report(&out));
    let rows: Vec<&str> = said
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("\u{2022} "))
        .collect();
    assert_eq!(rows.len(), 11, "{}", report(&out));
    // A row is a size, its unit and the name.
    let names: Vec<&str> = rows
        .iter()
        .filter_map(|row| row.split_whitespace().nth(2))
        .collect();
    // The biggest first; the name that tried to move the cursor is spelled out.
    let apps: Vec<String> = (4..=12).rev().map(|n| format!("app{n:02}")).collect();
    assert_eq!(names[0], "\\u{1b}[2Jevil", "{}", report(&out));
    assert_eq!(&names[1..10], &apps[..], "{}", report(&out));
    // The three smallest are counted, not named.
    assert!(rows[10].ends_with("  and 3 more"), "{}", report(&out));

    // `--quiet` leaves the detail out, and `--json` has no use for it.
    let quiet = home.dry_run_changes_nothing(&["--cache", "--dry-run", "--quiet"]);
    assert!(!stdout(&quiet).contains('\u{2022}'), "{}", report(&quiet));
    let json = home.dry_run_changes_nothing(&["--cache", "--dry-run", "--json"]);
    let said = stdout(&json);
    assert_eq!(said.trim_end().lines().count(), 1, "{}", report(&json));
    assert!(!said.contains("app12"), "{}", report(&json));

    // The list is for deciding, so a run that goes ahead does not print it.
    let real = home.run_ok(&["--cache", "--yes"]);
    assert!(!stdout(&real).contains('\u{2022}'), "{}", report(&real));
    home.assert_removed(&[".cache/app12", ".cache/app01"], &real);
}

// ── Root and the environment ──

/// Whether root is running this test. Only a root run cuts its environment down,
/// so what a tool is handed depends on who runs it.
fn running_as_root() -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self").is_ok_and(|md| md.uid() == 0)
}

/// Variables of the kind that make a program load code from somewhere else, with
/// values that lead nowhere, and one that is harmless.
fn with_hostile_variables(mut command: Command) -> Command {
    command
        .env("PYTHONPATH", "/nonexistent/python")
        .env("LD_LIBRARY_PATH", "/nonexistent/lib")
        .env("OXICLEAN_TEST_KEPT", "yes");
    command
}

#[test]
fn test_what_a_tool_is_handed_depends_on_whether_root_runs_it() {
    let home = Home::new("tool_env");
    // A pnpm that does nothing but write down the environment it was started
    // with, and a store for it to prune.
    home.put(".local/share/pnpm/store/v3/files/ab/cd");
    home.tool("pnpm", r#"export -p > "$HOME/seen-env""#);

    let out = with_hostile_variables(home.oxiclean(&["--dev", "--yes"]))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", report(&out));

    let seen = fs::read_to_string(home.path("seen-env"))
        .unwrap_or_else(|e| panic!("the tool was not run ({e})\n{}", report(&out)));
    // What is harmless reaches the tool, whoever runs it.
    assert!(seen.contains("OXICLEAN_TEST_KEPT"), "{seen}");
    if running_as_root() {
        assert!(
            !seen.contains("PYTHONPATH") && !seen.contains("LD_LIBRARY_PATH"),
            "root passed on what loads code from somewhere else:\n{seen}"
        );
        assert!(
            stdout(&out).contains("so these are removed for this run: LD_LIBRARY_PATH, PYTHONPATH"),
            "{}",
            report(&out)
        );
    } else {
        // A person's own tools keep the person's environment, and nothing is
        // said about it.
        assert!(
            seen.contains("PYTHONPATH") && seen.contains("LD_LIBRARY_PATH"),
            "{seen}"
        );
        assert!(
            !stdout(&out).contains("removed for this run"),
            "{}",
            report(&out)
        );
    }
}

#[test]
fn test_nothing_is_said_when_there_is_nothing_to_remove() {
    let out = Home::lived_in("env_nothing").run_ok(&["--cache", "--dry-run"]);
    assert!(
        !stdout(&out).contains("removed for this run"),
        "{}",
        report(&out)
    );
}

#[test]
fn test_a_json_run_is_one_document_whatever_the_environment_held() {
    let home = Home::lived_in("env_json");
    let out = with_hostile_variables(home.oxiclean(&["--cache", "--dry-run", "--json"]))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", report(&out));
    let text = stdout(&out);
    assert_eq!(text.trim().lines().count(), 1, "{}", report(&out));
    serde_json::from_str::<serde_json::Value>(text.trim())
        .unwrap_or_else(|e| panic!("not one JSON document ({e})\n{}", report(&out)));
}

// ── Output that cannot be written ──

/// A standard output that refuses everything written to it, as a closed pipe or
/// a full disk does: every write to `/dev/full` fails.
fn stdout_that_fails() -> Stdio {
    Stdio::from(
        fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap(),
    )
}

#[test]
fn test_a_stdout_that_cannot_be_written_does_not_end_the_run() {
    // The banner is the first line a run writes. A run that panicked on it had
    // cleaned nothing.
    let home = Home::lived_in("stdout_full");
    let out = home
        .oxiclean(&["--cache", "--trash", "--yes"])
        .stdout(stdout_that_fails())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", report(&out));
    home.assert_removed(
        &[".cache/thumbnails", ".local/share/Trash/files/old.txt"],
        &out,
    );
    home.assert_kept(&["Documents/thesis.txt"], &out);
}

#[test]
fn test_a_json_run_and_the_refusals_keep_their_exit_status_without_a_stdout() {
    let home = Home::lived_in("stdout_full_status");
    for (args, status) in [
        (vec!["--cache", "--json", "--yes"], 0),
        (vec!["--doctor"], 0),
        (vec!["--doctor", "--json"], 0),
        (vec![], 1),
        (vec!["--update", "--json"], 2),
    ] {
        let out = home
            .oxiclean(&args)
            .stdout(stdout_that_fails())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(status),
            "{args:?}: {}",
            report(&out)
        );
    }
}

// ── --doctor ──

/// The value of the row `label` in the doctor's text, or `None` when there is no
/// such row.
fn doctor_row<'a>(said: &'a str, label: &str) -> Option<&'a str> {
    said.lines()
        .find_map(|line| line.strip_prefix(&format!("  {label:<15} ")))
}

#[test]
fn test_the_doctor_describes_the_machine_and_changes_nothing() {
    let home = Home::lived_in("doctor");
    // Tools of the person's own, which only their PATH leads to.
    for name in ["doas", "snap", "flatpak"] {
        home.tool(name, "exit 0");
    }
    let out = home.dry_run_changes_nothing(&["--doctor"]);
    let said = stdout(&out);
    for part in [
        "\nSystem\n",
        "\nRun\n",
        "\nTools\n",
        "\nPlaces\n",
        "\nEnvironment\n",
    ] {
        assert!(said.contains(part), "no {part:?}\n{}", report(&out));
    }
    assert!(said.starts_with("OxiClean "), "{}", report(&out));
    assert_eq!(
        doctor_row(&said, "Home"),
        Some("usable"),
        "{}",
        report(&out)
    );

    // Safe to paste: the home directory is written as ~ and never in full.
    let dir = home.dir.display().to_string();
    assert!(!said.contains(&dir), "{}", report(&out));
    assert_eq!(
        doctor_row(&said, "Cache"),
        Some("ok: ~/.cache"),
        "{}",
        report(&out)
    );
    let expected_vars = if running_as_root() {
        "nothing removed"
    } else {
        "as you have them"
    };
    assert_eq!(
        doctor_row(&said, "Variables"),
        Some(expected_vars),
        "{}",
        report(&out)
    );

    // A tool of the person's own is never shown as where privileged commands
    // look: it is the system's, or it is marked as found through PATH only.
    for name in ["doas", "snap", "flatpak"] {
        let found = doctor_row(&said, name)
            .unwrap_or_else(|| panic!("no row for {name}\n{}", report(&out)));
        let marked = format!(
            "~/.local/bin/{name} (only on your PATH, which privileged commands do not search)"
        );
        assert!(
            found.starts_with('/') || found == marked,
            "{name}: {found}\n{}",
            report(&out)
        );
    }
}

#[test]
fn test_the_doctor_json_is_one_document() {
    let home = Home::lived_in("doctor_json");
    let out = home.dry_run_changes_nothing(&["--doctor", "--json"]);
    let said = stdout(&out);
    assert_eq!(said.trim_end().lines().count(), 1, "{}", report(&out));
    assert!(!said.contains('\u{1b}'), "{}", report(&out));
    assert!(
        !said.contains(&home.dir.display().to_string()),
        "{}",
        report(&out)
    );

    let doc: serde_json::Value = serde_json::from_str(said.trim())
        .unwrap_or_else(|e| panic!("not one JSON document ({e})\n{}", report(&out)));
    assert_eq!(doc["schema"], 1);
    assert_eq!(doc["status"], "ok");
    assert_eq!(doc["errors"], serde_json::json!([]));
    assert_eq!(doc["version"], env!("CARGO_PKG_VERSION"));
    assert!(doc["system"]["distro"].is_string(), "{said}");
    assert!(doc["run"]["privilege"].is_string(), "{said}");
    assert!(
        doc["tools"].as_array().is_some_and(|t| !t.is_empty()),
        "{said}"
    );
    assert_eq!(doc["places"]["home"], "usable", "{said}");
    assert_eq!(doc["places"]["cache"]["state"], "ok", "{said}");
    assert_eq!(doc["places"]["cache"]["detail"], "~/.cache", "{said}");
}

#[test]
fn test_the_doctor_is_a_mode_of_its_own() {
    // Next to something that cleans, or asks, it would be one of the two
    // quietly ignored. Only --json goes with it.
    let home = Home::lived_in("doctor_alone");
    let before = home.snapshot();
    for args in [
        vec!["--doctor", "--all"],
        vec!["--doctor", "--cache"],
        vec!["--doctor", "--dev"],
        vec!["--doctor", "--update"],
        vec!["--doctor", "--yes"],
        vec!["--doctor", "--deep"],
        vec!["--doctor", "--dry-run"],
        vec!["--doctor", "--quiet"],
        vec!["--doctor", "--verbose"],
        vec!["--doctor", "--skip", "cache"],
        vec!["--doctor", "--generate-completion", "bash"],
    ] {
        let out = home.run(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}\n{}", report(&out));
        assert!(stdout(&out).is_empty(), "{args:?}\n{}", report(&out));
    }
    assert_eq!(before, home.snapshot());
}

#[test]
fn test_the_doctor_says_when_the_cache_is_refused_and_still_hides_the_home() {
    // `XDG_CACHE_HOME=$HOME` is the mistake that once meant emptying a home
    // directory. The report says it is refused, and where, without the path.
    let home = Home::lived_in("doctor_refused");
    let before = home.snapshot();
    let out = home
        .oxiclean(&["--doctor"])
        .env("XDG_CACHE_HOME", &home.dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", report(&out));
    let said = stdout(&out);
    let cache =
        doctor_row(&said, "Cache").unwrap_or_else(|| panic!("no Cache row\n{}", report(&out)));
    assert!(
        cache.starts_with("refused: XDG_CACHE_HOME=~ "),
        "{}",
        report(&out)
    );
    assert!(
        !said.contains(&home.dir.display().to_string()),
        "{}",
        report(&out)
    );
    assert_eq!(before, home.snapshot());
}

#[test]
fn test_the_doctor_hides_the_home_under_the_name_of_the_program_and_the_one_of_home() {
    // The program is found at its real path, and `$HOME` may lead there through
    // a link. Both are the home directory, and neither is written out.
    let home = Home::new("doctor_program");
    let route = Home::new("doctor_program_route");
    let linked = route.path("home");
    symlink(&home.dir, &linked).unwrap();
    fs::create_dir_all(home.path("bin")).unwrap();
    // A link to the program that was built, which the home shares a file system
    // with. Only where that cannot be is it copied, and then by a process of its
    // own: see `fixture`.
    let built = Path::new(env!("CARGO_BIN_EXE_oxiclean"));
    let program = home.path("bin/oxiclean");
    fs::hard_link(built, &program).unwrap_or_else(|_| fixture::copy_executable(built, &program));

    let ask = |args: &[&str]| {
        Command::new(home.path("bin/oxiclean"))
            .env_clear()
            .env("HOME", &linked)
            .env("PATH", home.path(".local/bin"))
            .env("TERM", "dumb")
            .env("NO_COLOR", "1")
            .args(args)
            .output()
            .unwrap()
    };
    let out = ask(&["--doctor"]);
    assert!(out.status.success(), "{}", report(&out));
    let said = stdout(&out);
    assert_eq!(
        doctor_row(&said, "Program"),
        Some("~/bin/oxiclean"),
        "{}",
        report(&out)
    );
    for spelling in [&home.dir, &linked] {
        assert!(
            !said.contains(&spelling.display().to_string()),
            "{}",
            report(&out)
        );
    }

    let out = ask(&["--doctor", "--json"]);
    assert!(out.status.success(), "{}", report(&out));
    assert!(
        stdout(&out).contains("\"executable\":\"~/bin/oxiclean\""),
        "{}",
        report(&out)
    );
}

#[test]
fn test_the_doctor_names_the_variables_that_move_a_cache_and_not_what_they_hold() {
    let home = Home::new("doctor_moved");
    let out = home
        .oxiclean(&["--doctor"])
        .env("UV_CACHE_DIR", "/private/elsewhere")
        .env("PIP_CACHE_DIR", "/other/secret")
        .env("GOPATH", "")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", report(&out));
    let said = stdout(&out);
    assert_eq!(
        doctor_row(&said, "Moved caches"),
        Some("set: UV_CACHE_DIR, PIP_CACHE_DIR"),
        "{}",
        report(&out)
    );
    for kept_back in ["private", "elsewhere", "secret", "other"] {
        assert!(!said.contains(kept_back), "{kept_back}\n{}", report(&out));
    }
}

// ── What --cache says of the caches it leaves to --dev ──

const DEV_HINT: &str = "Some dev-tool caches skipped — remove them with --dev";

/// A home with the cache of uv in it, which `--cache` leaves to `--dev`.
fn home_with_a_dev_cache(name: &str) -> Home {
    let home = Home::new(name);
    home.put(".cache/uv/archive-v0/a");
    home
}

#[test]
fn test_cache_points_at_dev_for_the_dev_tool_caches_it_leaves_alone() {
    let home = home_with_a_dev_cache("dev_hint");
    let out = home.run_ok(&["--cache", "--dry-run"]);
    assert!(stdout(&out).contains(DEV_HINT), "{}", report(&out));

    // `--all` and `--dev` read `OXICLEAN_SKIP`, and `--cache` on its own does not.
    let out = run_with_skip(&home, &["--cache", "--dry-run"], "uv");
    succeeded(&out);
    assert!(stdout(&out).contains(DEV_HINT), "{}", report(&out));
}

#[test]
fn test_cache_does_not_point_at_dev_when_dev_runs_in_the_same_command() {
    let home = home_with_a_dev_cache("dev_hint_dev_runs");
    let out = home.run_ok(&["--cache", "--dev", "--dry-run"]);
    let said = stdout(&out);
    assert!(said.contains("Dev Cache"), "{}", report(&out));
    assert!(!said.contains(DEV_HINT), "{}", report(&out));
}

#[test]
fn test_cache_does_not_point_at_a_dev_tool_that_the_variable_leaves_out() {
    // With the system operations left out, `--all` is the cache and the trash.
    let home = home_with_a_dev_cache("dev_hint_left_out");
    let out = run_with_skip(
        &home,
        &["--all", "--dry-run"],
        &format!("{SYSTEM_OPERATIONS},uv"),
    );
    succeeded(&out);
    assert!(!stdout(&out).contains(DEV_HINT), "{}", report(&out));

    // The name of another tool leaves uv to `--dev`, which would still clean it.
    let out = run_with_skip(
        &home,
        &["--all", "--dry-run"],
        &format!("{SYSTEM_OPERATIONS},pip"),
    );
    succeeded(&out);
    assert!(stdout(&out).contains(DEV_HINT), "{}", report(&out));
}
