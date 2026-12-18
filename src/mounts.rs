//! The file systems mounted inside a directory that is about to be emptied.
//!
//! `fs::remove_dir_all`, like `rm -r`, does not stop at a mount point: it goes
//! in and removes what is mounted there, and fails only at the end, when the
//! mount point itself cannot be removed. A cache with something mounted inside
//! it (a bind mount of a project, a network share, a container's volume) lost
//! that something on a run that was only meant to empty a cache.
//!
//! The kernel's own list is the one place that shows every such mount.
//! Comparing device numbers, as `rm --one-file-system` does, misses a bind
//! mount, which is the same file system on both sides of it. The list is read
//! from `/proc/self/mountinfo`, so it is the mounts of the namespace oxiclean
//! itself runs in, which is the one its paths mean.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

const MOUNTINFO: &str = "/proc/self/mountinfo";

/// The mount points of one moment, with their paths as the kernel writes them:
/// real paths, with no symlink in them. A path to ask about has to come from
/// [`fs::canonicalize`], or be built from one, and not merely look right:
/// `/home` is a link to `/var/home` on Fedora Silverblue, and a mount at
/// `/var/home/x/.cache/y` is not found by asking about `/home/x/.cache/y`.
#[derive(Debug, Default)]
pub struct Mounts {
    points: BTreeSet<PathBuf>,
}

impl Mounts {
    /// The mounts there are now. `Err` when the list cannot be read, which is
    /// not the same as there being none.
    pub fn read() -> io::Result<Mounts> {
        Mounts::read_from(Path::new(MOUNTINFO))
    }

    fn read_from(table: &Path) -> io::Result<Mounts> {
        Ok(Mounts::parse(&fs::read(table)?))
    }

    /// One mount to a line: `id parent major:minor root mount-point options
    /// [optional fields] - type source options`. The mount point is the fifth
    /// field, whatever the rest looks like.
    fn parse(table: &[u8]) -> Mounts {
        let mut points = BTreeSet::new();
        for line in table.split(|&byte| byte == b'\n') {
            if let Some(field) = line.split(|&byte| byte == b' ').nth(4) {
                if field.first() == Some(&b'/') {
                    points.insert(PathBuf::from(OsString::from_vec(unescape(field))));
                }
            }
        }
        Mounts { points }
    }

    /// Whether `path` is itself a mount point.
    pub fn is_mount_point(&self, path: &Path) -> bool {
        self.points.contains(path)
    }

    /// The mount points anywhere below `dir`, not counting `dir` itself, in path
    /// order. Everything below a directory sorts right after it, which is what
    /// makes this a lookup and not a pass over the whole list.
    pub fn below<'a>(&'a self, dir: &Path) -> impl Iterator<Item = &'a Path> + 'a {
        let dir = dir.to_path_buf();
        let itself = usize::from(self.points.contains(dir.as_path()));
        self.points
            .range(dir.clone()..)
            .skip(itself)
            .map(PathBuf::as_path)
            .take_while(move |mount| mount.starts_with(&dir))
    }
}

/// The kernel writes a space, a tab, a newline and a backslash in a path as
/// `\040`, `\011`, `\012` and `\134`: a backslash and three octal digits. Anything
/// else is the byte it is, a backslash that starts no such escape included.
fn unescape(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut rest = field;
    while let Some((&byte, tail)) = rest.split_first() {
        match (byte, tail) {
            (b'\\', [a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', ..]) => {
                out.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'));
                rest = &tail[3..];
            }
            _ => {
                out.push(byte);
                rest = tail;
            }
        }
    }
    out
}

#[cfg(test)]
impl Mounts {
    /// A list that says what a test needs it to, without mounting anything.
    pub fn of(points: &[&Path]) -> Mounts {
        Mounts {
            points: points.iter().map(|p| p.to_path_buf()).collect(),
        }
    }
}

#[cfg(test)]
mod tests;
