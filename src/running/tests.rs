use super::*;
use crate::testdir::TestDir;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

/// A shell that says it is up and then waits to be told to go. Once it has
/// said so, `/proc` has its arguments, environment and directory.
fn waiting(command: &mut Command) -> Child {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    child
}

fn shell() -> Command {
    let mut command = Command::new("/bin/sh");
    command.env_clear().args(["-c", "echo up; read line"]);
    command
}

fn refers(child: &Child, dir: &Path) -> bool {
    Process(PathBuf::from(format!("/proc/{}", child.id()))).refers_to(dir)
}

fn end(mut child: Child) {
    drop(child.stdin.take());
    child.wait().unwrap();
}

#[test]
fn test_a_path_ends_where_the_next_one_starts() {
    let dir = b"/c/abc";
    for text in [
        &b"/c/abc"[..],
        b"node\0/c/abc/bin/x\0",
        b"PATH=/c/abc:/usr/bin",
    ] {
        assert!(mentions(text, dir), "{text:?}");
    }
    for text in [&b"/c/abcd/bin"[..], b"/c/ab", b""] {
        assert!(!mentions(text, dir), "{text:?}");
    }
}

#[test]
fn test_a_process_refers_to_a_directory_it_uses() {
    let tmp = TestDir::new("running_refers");
    let (used, other) = (tmp.join("used"), tmp.join("used-not"));
    fs::create_dir_all(&used).unwrap();
    fs::create_dir_all(&other).unwrap();

    let in_it = waiting(shell().current_dir(&used));
    let in_argument = waiting(shell().arg(used.join("bin/server")));
    let in_variable = waiting(shell().env("PATH", used.join(".bin")));
    let mut holder = Command::new("/bin/sh");
    holder
        .env_clear()
        .args(["-c", "exec 3<\"$HELD\"; unset HELD; echo up; read line"]);
    fs::write(used.join("held"), b"x").unwrap();
    // The variable is still in `environ` after `unset`, so the file is named
    // through a link outside the directory: only the open descriptor tells.
    std::os::unix::fs::symlink(used.join("held"), tmp.join("link")).unwrap();
    let has_open = waiting(holder.env("HELD", tmp.join("link")));

    for child in [in_it, in_argument, in_variable, has_open] {
        assert!(refers(&child, &used));
        assert!(!refers(&child, &other));
        end(child);
    }
}

#[test]
fn test_a_program_is_known_by_its_name() {
    let child = waiting(&mut shell());
    let process = Process(PathBuf::from(format!("/proc/{}", child.id())));
    assert!(process.is_program("sh", None));
    assert!(!process.is_program("rustup", None));
    assert!(process.is_program("rustup", Some(Path::new("/bin/sh"))));
    end(child);
}

#[test]
fn test_every_kind_of_lock_in_the_table_is_read() {
    let table = "\
1: POSIX  ADVISORY  WRITE 724 00:1a:1201 0 EOF
2: FLOCK  ADVISORY  WRITE 911 103:06:88 0 EOF
2: -> FLOCK  ADVISORY  WRITE 912 103:06:89 0 EOF
3: OFDLCK ADVISORY  READ  -1 08:02:5250001 0 EOF
";
    let mut found: Vec<u64> = locked_inodes(table).into_iter().collect();
    found.sort_unstable();
    assert_eq!(found, [88, 89, 1201, 5250001]);
    assert!(locked_inodes("").is_empty());
}
