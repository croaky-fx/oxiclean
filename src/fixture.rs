//! What a test sets up on disk so that it does not depend on the machine it runs on:
//! the programs it runs and the directories it makes.
//!
//! **Programs.** A file that any process has open for writing cannot be run: the
//! system refuses it with ETXTBSY, "Text file busy". A test that wrote a program and
//! ran it at once was refused now and then, and which test it was came down to luck.
//! Writing leaves the file open in the process of the test, and when a thread of
//! another test starts a program in that moment, the new process is handed a copy of
//! everything that is open, the file included. It keeps the copy until it has
//! started its program, a few microseconds, and a file that is run in those
//! microseconds is refused.
//!
//! So nothing here opens the file in the process of the test. A process of its own
//! writes it and is gone when the function returns, and no new process can be
//! handed a file that this one never had open.
//!
//! **Directories.** `create_dir_all` leaves the mode of what it makes to the umask,
//! and with an umask of 0, which some systems and shells start with, the directories
//! can be written by anyone. The program refuses to clean a directory that anyone can
//! write to, and is right to, so a test that needs an ordinary directory makes it
//! with [`make_dirs`].
//!
//! The unit tests and both test crates in `tests/` use this one file, as they cannot
//! see each other's code, and none of them uses all of it.

#![allow(dead_code)]

use std::fs::DirBuilder;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// Put `content` in a new file at `path` that anyone can run.
pub fn write_executable(path: &Path, content: &[u8]) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", r#"set -C; cat > "$1" && chmod 755 "$1""#, "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("sh starts");
    let mut input = writer.stdin.take().expect("the input was asked for");
    let handed_over = input.write_all(content);
    drop(input);
    let status = writer.wait().expect("the writer can be waited for");
    assert!(
        status.success(),
        "{} was not written: {status}",
        path.display()
    );
    handed_over.expect("the writer takes what it is given");
}

/// Put a copy of the program `from` in a new file at `to`.
pub fn copy_executable(from: &Path, to: &Path) {
    let status = Command::new("/bin/sh")
        .args(["-c", r#"set -C; cat < "$1" > "$2" && chmod 755 "$2""#, "sh"])
        .arg(from)
        .arg(to)
        .status()
        .expect("sh starts");
    assert!(
        status.success(),
        "{} was not copied to {}: {status}",
        from.display(),
        to.display()
    );
}

/// Make `path`, and the directories above it that are not there, with a mode of
/// `0o755` at most, whatever the umask is.
pub fn make_dirs(path: impl AsRef<Path>) {
    let path = path.as_ref();
    DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(path)
        .unwrap_or_else(|why| panic!("{} was not made: {why}", path.display()));
}
