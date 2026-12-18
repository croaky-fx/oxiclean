use super::*;
use crate::fixture::{copy_executable, make_dirs, write_executable};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[test]
fn test_each_directory_is_new_empty_and_private() {
    let one = TestDir::new("same");
    let two = TestDir::new("same");
    assert_ne!(
        *one, *two,
        "the same name must still give another directory"
    );
    for dir in [&one, &two] {
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        let mode = fs::metadata(dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}

#[test]
fn test_the_directory_is_gone_when_the_value_is() {
    let dir = TestDir::new("gone");
    let path = dir.to_path_buf();
    fs::write(path.join("a"), b"x").unwrap();
    drop(dir);
    assert!(!path.exists());
}

#[test]
fn test_a_name_that_is_taken_is_never_used_not_even_by_a_link() {
    let base = TestDir::new("taken");
    let elsewhere = TestDir::new("elsewhere");
    // What somebody who knew the names could have left in place of them.
    symlink(&*elsewhere, base.join("a")).unwrap();
    fs::create_dir(base.join("b")).unwrap();
    fs::write(base.join("b/theirs"), b"x").unwrap();

    let names = ["a", "b", "c"].into_iter().map(String::from);
    let made = make_first_free(&base, names).unwrap();

    assert_eq!(made, base.join("c"));
    assert_eq!(
        fs::read_dir(&*elsewhere).unwrap().count(),
        0,
        "written through"
    );
    assert!(base.join("b/theirs").exists(), "taken over");
}

#[test]
fn test_running_out_of_names_is_an_error_not_a_reuse() {
    let base = TestDir::new("none_left");
    fs::create_dir(base.join("a")).unwrap();
    let why = make_first_free(&base, ["a"].into_iter().map(String::from)).unwrap_err();
    assert_eq!(why.kind(), io::ErrorKind::AlreadyExists);
}

#[test]
fn test_a_program_that_was_written_runs_and_is_for_anyone_to_run() {
    let dir = TestDir::new("write_program");
    let program = dir.join("hello");
    write_executable(&program, b"#!/bin/sh\necho \"hello $1\"\n");
    let mode = fs::metadata(&program).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    let out = Command::new(&program).arg("world").output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hello world\n");
}

#[test]
fn test_a_program_is_never_written_over_a_file_that_is_there() {
    let dir = TestDir::new("write_program_twice");
    let program = dir.join("once");
    write_executable(&program, b"#!/bin/sh\nexit 0\n");
    let again = std::panic::catch_unwind(|| write_executable(&program, b"#!/bin/sh\nexit 1\n"));
    assert!(again.is_err());
    assert_eq!(fs::read(&program).unwrap(), b"#!/bin/sh\nexit 0\n");
}

#[test]
fn test_a_copy_of_a_program_is_the_same_bytes_and_runs() {
    let dir = TestDir::new("copy_program");
    let original = std::env::current_exe().unwrap();
    let copy = dir.join("copy");
    copy_executable(&original, &copy);
    assert!(
        fs::read(&original).unwrap() == fs::read(&copy).unwrap(),
        "the copy is not the program"
    );
    // This program lists its tests, whatever it is called.
    let out = Command::new(&copy).arg("--list").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout)
        .contains("test_a_copy_of_a_program_is_the_same_bytes_and_runs: test"));
}

/// Stops the threads that start programs when the test is over, a failed
/// test included.
#[test]
fn test_the_directories_made_for_a_test_are_not_writable_by_anyone_under_any_umask() {
    const ME: &str =
        "testdir::tests::test_the_directories_made_for_a_test_are_not_writable_by_anyone_under_any_umask";
    const CHILD: &str = "OXI_UMASK_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // The same test again, in a process that starts with an umask of 0.
        let out = Command::new("/bin/sh")
            .args([
                "-c",
                r#"umask 0; exec "$0" --exact "$1" --nocapture --test-threads=1"#,
            ])
            .arg(std::env::current_exe().unwrap())
            .arg(ME)
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let dir = TestDir::new("umask_zero");
    let mode = |rel: &str| fs::metadata(dir.join(rel)).unwrap().permissions().mode() & 0o777;
    // What `create_dir_all` makes of it, which is why `make_dirs` is there.
    fs::create_dir_all(dir.join("plain/below")).unwrap();
    assert_eq!((mode("plain"), mode("plain/below")), (0o777, 0o777));
    make_dirs(dir.join("made/below"));
    assert_eq!((mode("made"), mode("made/below")), (0o755, 0o755));
    // A directory that is there already is left as it is.
    make_dirs(dir.join("made"));
    assert_eq!(mode("made"), 0o755);
}

struct Stop<'a>(&'a AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[test]
fn test_a_program_can_be_run_at_once_while_other_threads_start_programs() {
    // The threads stand for the tests that run beside this one. A file that
    // this process wrote or copied itself is refused when one of them starts
    // a program while it is open, about one round in a hundred with these
    // two, and a file made by `write_executable` or `copy_executable` never
    // is.
    let dir = TestDir::new("write_while_others_start");
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let _stop = Stop(&done);
        for _ in 0..2 {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    Command::new("/bin/sh").args(["-c", ":"]).status().unwrap();
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
        }
        let run = |program: &Path, round: u32| {
            let status = Command::new(program)
                .status()
                .unwrap_or_else(|why| panic!("round {round}: {why}"));
            assert!(status.success());
        };
        for round in 0..600 {
            let program = dir.join(format!("program{round}"));
            write_executable(&program, b"#!/bin/sh\nexit 0\n");
            run(&program, round);
            let copy = dir.join(format!("copy{round}"));
            copy_executable(&program, &copy);
            run(&copy, round);
        }
    });
}
