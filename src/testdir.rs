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
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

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
}
