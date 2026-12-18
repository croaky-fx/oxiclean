//! A directory of its own for a test that needs the file system.

use std::fs;
use std::io;
use std::ops::Deref;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// A new, empty directory below the temp dir that no other test and no other
/// run has, and that is removed again when this goes out of scope, a failed
/// test included.
///
/// A fixed name like `/tmp/oxiclean_test` is where a run that was killed leaves
/// its files for the next one, and a name that anyone can guess is one that
/// anyone can put a link at. The directory is made with `mkdir`, which refuses a
/// path that is already there, a link included, and the next name is tried then.
/// The path is the real one, so it can be compared with what the code under test
/// says about it.
pub struct TestDir {
    path: PathBuf,
}

impl TestDir {
    /// `name` says what the directory is for; it is part of the directory's name.
    pub fn new(name: &str) -> TestDir {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let base = fs::canonicalize(std::env::temp_dir()).expect("the temp dir is there");
        let names = std::iter::repeat_with(|| {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            format!("oxiclean_{name}_{}_{n}", std::process::id())
        });
        let path = make_first_free(&base, names).unwrap_or_else(|why| {
            panic!("no directory could be made in {}: {why}", base.display())
        });
        TestDir { path }
    }
}

/// Make a directory in `base` that only its owner can enter, under the first of
/// `names` that is not taken.
fn make_first_free(base: &Path, names: impl Iterator<Item = String>) -> io::Result<PathBuf> {
    for name in names {
        let path = base.join(name);
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok(path),
            Err(why) if why.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(why) => return Err(why),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "every name was taken",
    ))
}

impl Deref for TestDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests;
