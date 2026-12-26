//! What the programs that are running now are using, as `/proc` tells it.
//!
//! Only the processes of this user answer in full: another user's files and
//! environment cannot be read, and are not ours to clean around.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// One running process.
pub(crate) struct Process(PathBuf);

/// The processes that are running.
pub(crate) fn processes() -> io::Result<Vec<Process>> {
    Ok(fs::read_dir("/proc")?
        .flatten()
        .filter(|entry| entry.file_name().as_bytes().iter().all(u8::is_ascii_digit))
        .map(|entry| Process(entry.path()))
        .collect())
}

/// The inodes that a lock is held on, or waited for, as `/proc/locks` lists
/// them. The device is left out: the one listed is not the one `stat` gives for
/// a file on btrfs.
pub(crate) fn locked_files() -> io::Result<HashSet<u64>> {
    Ok(locked_inodes(&fs::read_to_string("/proc/locks")?))
}

fn locked_inodes(table: &str) -> HashSet<u64> {
    table
        .lines()
        .filter_map(|line| {
            // The field is `major:minor:inode`. It is not counted from the left:
            // a line for a lock that is waited for has an `->` more.
            let place = line
                .split_whitespace()
                .find(|field| field.matches(':').count() == 2)?;
            place.rsplit(':').next()?.parse().ok()
        })
        .collect()
}

/// Whether `text` names `path` or something in it: the arguments and variables
/// of a process are bytes in which a path ends at a NUL, a `:` or the end.
fn mentions(text: &[u8], path: &[u8]) -> bool {
    !path.is_empty()
        && text.windows(path.len()).enumerate().any(|(at, found)| {
            found == path && matches!(text.get(at + path.len()), None | Some(b'/' | b':' | 0))
        })
}

impl Process {
    /// Whether the process works in `dir`, runs from it, has something in it
    /// open, or was given a path into it in its arguments or environment.
    pub(crate) fn refers_to(&self, dir: &Path) -> bool {
        let real = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        let inside = |link: PathBuf| fs::read_link(link).is_ok_and(|to| to.starts_with(&real));
        if inside(self.0.join("cwd")) || inside(self.0.join("exe")) {
            return true;
        }
        for name in ["cmdline", "environ"] {
            let Ok(text) = fs::read(self.0.join(name)) else {
                continue;
            };
            if mentions(&text, dir.as_os_str().as_bytes())
                || mentions(&text, real.as_os_str().as_bytes())
            {
                return true;
            }
        }
        fs::read_dir(self.0.join("fd")).is_ok_and(|fds| fds.flatten().any(|fd| inside(fd.path())))
    }

    /// Whether the program is called something starting with `name`, or is the
    /// same file as `binary` under another name.
    pub(crate) fn is_program(&self, name: &str, binary: Option<&Path>) -> bool {
        let starts = |found: &[u8]| found.starts_with(name.as_bytes());
        if fs::read(self.0.join("comm")).is_ok_and(|comm| starts(&comm)) {
            return true;
        }
        let exe = self.0.join("exe");
        if fs::read_link(&exe)
            .is_ok_and(|to| to.file_name().is_some_and(|file| starts(file.as_bytes())))
        {
            return true;
        }
        let id = |path: &Path| fs::metadata(path).ok().map(|md| (md.dev(), md.ino()));
        binary
            .and_then(&id)
            .is_some_and(|wanted| id(&exe) == Some(wanted))
    }

    /// The process's environment, or `None` when it cannot be read.
    pub(crate) fn environment(&self) -> Option<Vec<(OsString, OsString)>> {
        let text = fs::read(self.0.join("environ")).ok()?;
        Some(
            text.split(|&byte| byte == 0)
                .filter_map(|pair| {
                    let at = pair.iter().position(|&byte| byte == b'=')?;
                    Some((
                        OsString::from_vec(pair[..at].to_vec()),
                        OsString::from_vec(pair[at + 1..].to_vec()),
                    ))
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests;
