//! What the programs that are running now are using, as `/proc` tells it.
//!
//! Only the processes of this user answer in full: another user's files and
//! environment cannot be read, and are not ours to clean around.

use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::mounts::Mounts;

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

/// What the running programs of one user have open, and what they are called.
#[derive(Debug, Default)]
pub(crate) struct InUse {
    files: BTreeSet<PathBuf>,
    programs: BTreeSet<String>,
    flatpaks: BTreeSet<String>,
}

impl InUse {
    /// What the processes of the user `owner` use, this process left out. One
    /// that shuts its files to us is still known by its name.
    pub(crate) fn read(owner: u32) -> io::Result<InUse> {
        let own = std::process::id().to_string();
        let mut in_use = InUse::default();
        for process in processes()? {
            let theirs = fs::metadata(&process.0).is_ok_and(|md| md.uid() == owner);
            if theirs && process.0.file_name() != Some(own.as_ref()) {
                process.add_to(&mut in_use);
            }
        }
        Ok(in_use)
    }

    /// Whether one of them has `path`, or something inside it, open or mapped, or
    /// works or runs from there. `path` is a real path.
    pub(crate) fn holds(&self, path: &Path) -> bool {
        // Everything inside a directory sorts right after it.
        self.files
            .range(path.to_path_buf()..)
            .next()
            .is_some_and(|found| found.starts_with(path))
    }

    /// Whether one of them belongs to the flatpak application `id`.
    pub(crate) fn runs_flatpak(&self, id: &str) -> bool {
        self.flatpaks.contains(id)
    }

    /// Whether one of them is called `name`, or `name-` and more, in any case of
    /// letters.
    pub(crate) fn runs(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        !name.is_empty()
            && self.programs.iter().any(|program| {
                program
                    .strip_prefix(&name)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
            })
    }
}

#[cfg(test)]
impl InUse {
    /// What a test says is in use, without a process to use it.
    pub(crate) fn of(files: &[&Path], programs: &[&str]) -> InUse {
        InUse {
            files: files.iter().map(|path| path.to_path_buf()).collect(),
            programs: programs.iter().map(|name| name.to_string()).collect(),
            flatpaks: BTreeSet::new(),
        }
    }

    pub(crate) fn with_flatpak(mut self, id: &str) -> InUse {
        self.flatpaks.insert(id.to_string());
        self
    }
}

/// The application that a `.flatpak-info` file says a sandbox is running.
fn flatpak_app(info: &str) -> Option<&str> {
    info.lines().find_map(|line| line.strip_prefix("name="))
}

/// Whether this is a container, as the files under `root` say, that has one of
/// `dirs` from outside it. A program out there may be using what is in such a
/// directory, and from in here its open files are not to be seen.
///
/// A container with a home of its own shares nothing, so the directory has to be
/// mounted: it, or a directory above it other than `/`.
pub(crate) fn hidden_by_container(root: &Path, mounts: &Mounts, dirs: &[PathBuf]) -> bool {
    contained(root)
        && dirs.iter().any(|dir| {
            dir.ancestors()
                .any(|above| above.parent().is_some() && mounts.is_mount_point(above))
        })
}

/// Docker, podman (distrobox and toolbox with it) and systemd-nspawn leave a
/// file that says so. Anything else that keeps others out of sight has its own
/// user ids, where the first namespace maps every id to itself.
fn contained(root: &Path) -> bool {
    let marks = [
        ".dockerenv",
        "run/.containerenv",
        "run/host/container-manager",
    ];
    marks.iter().any(|mark| root.join(mark).exists())
        || fs::read_to_string(root.join("proc/self/uid_map"))
            .is_ok_and(|map| !map.split_whitespace().eq(["0", "0", "4294967295"]))
}

/// The files that a `maps` table lists: the path is what a line ends with, from
/// its first `/`.
fn mapped_files(table: &[u8]) -> impl Iterator<Item = PathBuf> + '_ {
    table.split(|&byte| byte == b'\n').filter_map(|line| {
        let at = line.iter().position(|&byte| byte == b'/')?;
        Some(PathBuf::from(OsString::from_vec(line[at..].to_vec())))
    })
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

    /// Add what this process has open and what it is called to `in_use`.
    fn add_to(&self, in_use: &mut InUse) {
        let exe = fs::read_link(self.0.join("exe")).ok();
        let names = [
            fs::read_to_string(self.0.join("comm")).ok(),
            exe.as_deref()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned()),
        ];
        for name in names.into_iter().flatten() {
            in_use.programs.insert(name.trim_end().to_lowercase());
        }
        // A sandbox says which application it is at its own root.
        if let Ok(info) = fs::read_to_string(self.0.join("root/.flatpak-info")) {
            in_use
                .flatpaks
                .extend(flatpak_app(&info).map(str::to_string));
        }
        in_use.files.extend(exe);
        in_use.files.extend(fs::read_link(self.0.join("cwd")).ok());
        if let Ok(fds) = fs::read_dir(self.0.join("fd")) {
            let links = fds.flatten().filter_map(|fd| fs::read_link(fd.path()).ok());
            // A socket or a pipe is listed too, under a name that is not a path.
            in_use.files.extend(links.filter(|to| to.is_absolute()));
        }
        if let Ok(table) = fs::read(self.0.join("maps")) {
            in_use.files.extend(mapped_files(&table));
        }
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
