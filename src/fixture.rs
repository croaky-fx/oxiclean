//! Programs for a test to run.
//!
//! A file that any process has open for writing cannot be run: the system refuses
//! it with ETXTBSY, "Text file busy". A test that wrote a program and ran it at
//! once was refused now and then, and which test it was came down to luck. Writing
//! leaves the file open in the process of the test, and when a thread of another
//! test starts a program in that moment, the new process is handed a copy of
//! everything that is open, the file included. It keeps the copy until it has
//! started its program, a few microseconds, and a file that is run in those
//! microseconds is refused.
//!
//! So nothing here opens the file in the process of the test. A process of its own
//! writes it and is gone when the function returns, and no new process can be
//! handed a file that this one never had open. The unit tests and both test crates
//! in `tests/` use this one file, as they cannot see each other's code.

use std::io::Write;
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
