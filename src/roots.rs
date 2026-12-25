//! Which directories oxiclean is willing to empty.
//!
//! Most of what it deletes sits at a path it builds itself (`~/.npm/_cacache`).
//! A few roots are handed to it by the environment instead: `XDG_CACHE_HOME`,
//! `UV_CACHE_DIR`, `DENO_DIR`, `CCACHE_DIR`, `GOMODCACHE`, `GOPATH`,
//! `PIP_CACHE_DIR`, `COMPOSER_CACHE_DIR` and `NUGET_PACKAGES`, and, for what root
//! empties, Gentoo's `DISTDIR`. Those used to be emptied without asking what
//! they point at, so
//! `XDG_CACHE_HOME=$HOME` (a typo, a mixed-up line in a profile, a variable
//! inherited from another account) turned "clean my cache" into "empty my home
//! directory".
//!
//! [`check`] is the gate every such root goes through. It is a floor, not a
//! judgement of what makes a cache: it refuses the directories that can never
//! be one (the filesystem root, the home directory and its parents, the places
//! settings, data and documents live, system trees) and, for roots that came
//! from the environment, anything that is not plainly the user's own. Whether a
//! directory it lets through deserves to be emptied is for the caller to settle,
//! by asking.
//!
//! A check is a look at one moment. It does not defend against another local
//! user who can write to a directory on the way to the root and swaps it in the
//! instant between the look and the deletion: the checks are only as strong as
//! the directories' own permissions. What it can do is keep that to an instant.
//! A caller that has to wait in between, for an answer or for a measurement,
//! keeps what [`vet`] returns and asks [`Vetted::unchanged`] before it deletes.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Directories no root may be, and none may contain.
const SYSTEM_DIRS: &[&str] = &[
    "/",
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/home",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/media",
    "/mnt",
    "/nix",
    "/opt",
    "/proc",
    "/root",
    "/run",
    "/run/user",
    "/sbin",
    "/srv",
    "/sys",
    "/tmp",
    "/usr",
    "/var",
    "/var/cache",
    "/var/lib",
    "/var/log",
    "/var/tmp",
];

/// Trees nothing below may be emptied, whoever owns it. A home directory inside
/// one (a service account at `/usr/share/nginx`) exempts what lies under it.
const SYSTEM_TREES: &[&str] = &[
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/lib",
    "/lib32",
    "/lib64",
    "/libx32",
    "/nix/store",
    "/proc",
    "/sbin",
    "/sys",
    "/usr",
];

/// Places inside a system tree where a system's own caches are known to live,
/// which a root of [`Source::System`] may lie under. Portage kept its distfiles
/// in `/usr/portage/distfiles` until 2.3.8 moved the default to
/// `/var/cache/distfiles`, and plenty of installs still have them there.
const SYSTEM_CACHE_PLACES: &[&str] = &["/usr/portage"];

/// Places under `$HOME` that hold something other than a cache, with what to
/// call them in a refusal. `XDG_CACHE_HOME=$HOME/.config`, a line copied from the
/// wrong variable in a profile, is the mistake this list is for.
const RESERVED_UNDER_HOME: &[(&str, &str)] = &[
    (".config", "where your settings live"),
    (".local", "where your local data lives"),
    (".local/share", "where your application data lives"),
    (".local/state", "where your application state lives"),
    ("Desktop", "your Desktop folder"),
    ("Documents", "your Documents folder"),
    ("Downloads", "your Downloads folder"),
    ("Music", "your Music folder"),
    ("Pictures", "your Pictures folder"),
    ("Public", "your Public folder"),
    ("Templates", "your Templates folder"),
    ("Videos", "your Videos folder"),
];

/// Places under `$HOME` that hold keys, passwords and credentials. Unlike the
/// places above, nothing inside one is a cache either, and neither is a
/// directory that holds one: what is lost there cannot be downloaded again.
const SECRETS_UNDER_HOME: &[(&str, &str)] = &[
    (".ssh", "where your keys live"),
    (".gnupg", "where your keys live"),
    (".password-store", "where your passwords live"),
    (".local/share/keyrings", "where your keyrings live"),
    (".local/share/kwalletd", "where your wallets live"),
    (".aws", "where your cloud credentials live"),
    (".kube", "where your cluster credentials live"),
    (".docker", "where your registry logins live"),
    (".azure", "where your cloud credentials live"),
];

/// Effective user and group of the process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ids {
    pub uid: u32,
    pub gid: u32,
}

/// Who is running us, from `/proc/self/status`. `None` when that cannot be read
/// or parsed, which makes every root from the environment fail closed: without
/// knowing who we are there is no telling whose directory it is.
pub fn effective_ids() -> Option<Ids> {
    parse_ids(&fs::read_to_string("/proc/self/status").ok()?)
}

/// Format: `Uid:\t<real>\t<effective>\t<saved>\t<fs>`, and the same for `Gid:`.
fn parse_ids(status: &str) -> Option<Ids> {
    let effective = |key: &str| -> Option<u32> {
        let line = status.lines().find_map(|line| line.strip_prefix(key))?;
        line.split_whitespace().nth(1)?.parse().ok()
    };
    Some(Ids {
        uid: effective("Uid:")?,
        gid: effective("Gid:")?,
    })
}

/// Where a root came from, which decides how much of the user's own say-so it
/// carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Built by us below `$HOME`. It is the user's by construction, and may be a
    /// symlink onto another disk they own or share. (Root in somebody else's home
    /// does not get here: see `utils::foreign_home`.)
    Home,
    /// Supplied by an environment variable. Nothing about it is known.
    Env,
    /// A cache the system keeps, which root empties: Gentoo's `DISTDIR`, which
    /// portage takes from the environment before it takes it from make.conf. It
    /// is held to the same floor, except that it may lie where a system's caches
    /// are known to (`/usr/portage`), and whose it is is not asked: it is root's
    /// and the portage group's, not the user's.
    System,
}

/// Why a root was turned down.
#[derive(Debug, PartialEq, Eq)]
pub enum Reject {
    /// There is nothing there. Not a problem: there is simply nothing to clean.
    Missing,
    /// Something is there and must not be emptied. Carries the reason, phrased
    /// to follow "it is not safe to clean because ...".
    Unsafe(String),
}

fn refuse(why: impl Into<String>) -> Reject {
    Reject::Unsafe(why.into())
}

/// Everything [`check`] needs to know about the machine. Built once from the
/// real environment; the tests build their own.
pub struct Context {
    /// The user's home directory, when `$HOME` is usable.
    pub home: Option<PathBuf>,
    /// Who is running us.
    pub ids: Option<Ids>,
    /// Absolute locations the environment names for settings, data, state and
    /// runtime files, as `(variable, path)`. A cache is never one of them.
    pub named: Vec<(&'static str, PathBuf)>,
    /// Directories no root may be or contain.
    pub system_dirs: Vec<PathBuf>,
    /// Trees nothing below may be emptied.
    pub system_trees: Vec<PathBuf>,
    /// Places inside a system tree that a system's caches may lie under, for a
    /// root of [`Source::System`] only.
    pub cache_places: Vec<PathBuf>,
}

impl Context {
    pub fn from_env() -> Context {
        let named = [
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_RUNTIME_DIR",
        ]
        .into_iter()
        .filter_map(|var| {
            let path = PathBuf::from(std::env::var_os(var)?);
            path.is_absolute().then_some((var, path))
        })
        .collect();
        Context {
            home: crate::utils::home_dir().map(PathBuf::from),
            ids: effective_ids(),
            named,
            system_dirs: with_real_paths(SYSTEM_DIRS),
            system_trees: with_real_paths(SYSTEM_TREES),
            cache_places: with_real_paths(SYSTEM_CACHE_PLACES),
        }
    }
}

/// The listed paths plus wherever their symlinks lead. On a merged-`/usr` system
/// `/bin` is `/usr/bin`, and on Fedora Silverblue `/home` is `/var/home`; a root
/// that arrives by its real name must be recognised too.
fn with_real_paths(list: &[&str]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for item in list {
        let path = PathBuf::from(item);
        if let Ok(real) = fs::canonicalize(&path) {
            if real != path && !out.contains(&real) {
                out.push(real);
            }
        }
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

fn real_or_lexical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// A directory [`vet`] let through, and which directory that was.
///
/// A check is a look at one moment. Where something can happen between the look
/// and the deletion that follows (a person being asked a question, a tree being
/// measured on a slow disk), the caller keeps this and asks [`Vetted::unchanged`]
/// at the last moment. The path is the resolved one, so it holds no link, and the
/// device and inode are the directory's own: a directory renamed away and another
/// put in its place, or a link in the way, is not it any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vetted {
    /// The canonical path, with every symlink resolved.
    pub path: PathBuf,
    dev: u64,
    ino: u64,
}

impl Vetted {
    /// Whether the path still leads to the directory that was vetted.
    pub fn unchanged(&self) -> bool {
        fs::symlink_metadata(&self.path)
            .is_ok_and(|md| md.is_dir() && md.dev() == self.dev && md.ino() == self.ino)
    }
}

/// Decide whether `candidate` may be emptied. On success returns its canonical
/// path (symlinks resolved), which is the directory that really gets emptied;
/// callers keep the path they were given for display and for matching against
/// other lexical paths. See [`vet`] for what it checks, and for what to keep
/// when a deletion comes some time after the question.
pub fn check(ctx: &Context, candidate: &Path, source: Source) -> Result<PathBuf, Reject> {
    vet(ctx, candidate, source).map(|vetted| vetted.path)
}

/// [`check`], keeping which directory it was that passed.
///
/// Every rule applies to the resolved path, so a symlink cannot launder a
/// forbidden target. The rules are, in order:
///
/// 1. absolute, present, and a directory;
/// 2. not the home directory, a system directory, or a parent of either;
/// 3. not where settings, data, state, keys or personal folders live;
/// 4. not inside a system tree, unless the home directory is there or, for a
///    [`Source::System`] root, a place where a system's caches live (below it,
///    not the place itself);
/// 5. for [`Source::Env`] only: owned by the user running oxiclean, and writable
///    by nobody else.
pub fn vet(ctx: &Context, candidate: &Path, source: Source) -> Result<Vetted, Reject> {
    if !candidate.is_absolute() {
        return Err(refuse("it is not an absolute path"));
    }
    let root = match fs::canonicalize(candidate) {
        Ok(real) => real,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Reject::Missing),
        Err(e) => return Err(refuse(format!("it cannot be resolved ({e})"))),
    };
    let md = fs::metadata(&root).map_err(|e| refuse(format!("it cannot be read ({e})")))?;
    if !md.is_dir() {
        return Err(refuse("it is not a directory"));
    }

    let home = ctx.home.as_deref().map(real_or_lexical);
    if let Some(why) = off_limits(ctx, home.as_deref(), &root, source) {
        return Err(refuse(why));
    }
    if source == Source::Env {
        if let Some(why) = not_plainly_the_users(ctx, &md) {
            return Err(refuse(why));
        }
    }
    if source == Source::System {
        if let Some(why) = another_persons(ctx, md.uid()) {
            return Err(refuse(why));
        }
    }
    Ok(Vetted {
        path: root,
        dev: md.dev(),
        ino: md.ino(),
    })
}

/// Rules 2 to 4: places that can never be a cache root, whoever asks.
fn off_limits(ctx: &Context, home: Option<&Path>, root: &Path, source: Source) -> Option<String> {
    let guarded = home.map(|h| (h, "your home directory")).into_iter().chain(
        ctx.system_dirs
            .iter()
            .map(|d| (d.as_path(), "a system directory")),
    );
    for (dir, what) in guarded {
        if root == dir {
            return Some(format!("it is {what}"));
        }
        if dir.starts_with(root) {
            return Some(format!("it contains {what}"));
        }
    }

    for (var, path) in &ctx.named {
        if real_or_lexical(path) == root {
            return Some(format!("it is the directory {var} points to"));
        }
    }
    if let Some(home) = home {
        for (relative, what) in RESERVED_UNDER_HOME {
            if real_or_lexical(&home.join(relative)) == root {
                return Some(format!("it is {what}"));
            }
        }
        for (relative, what) in SECRETS_UNDER_HOME {
            let secret = real_or_lexical(&home.join(relative));
            if root == secret {
                return Some(format!("it is {what}"));
            }
            if root.starts_with(&secret) {
                return Some(format!("it is inside ~/{relative}, {what}"));
            }
            if secret.starts_with(root) {
                return Some(format!("it contains ~/{relative}, {what}"));
            }
        }
    }

    // Applications keep logins and settings below the configuration directory,
    // so a variable that names one of their folders is a mistake.
    if source == Source::Env {
        let named = ctx
            .named
            .iter()
            .filter(|(var, _)| *var == "XDG_CONFIG_HOME");
        let configs = home
            .map(|h| h.join(".config"))
            .into_iter()
            .chain(named.map(|(_, path)| path.clone()));
        for config in configs {
            let config = real_or_lexical(&config);
            // A variable that names the home directory itself, or what holds it,
            // would refuse every cache there is.
            let holds_home = home.is_some_and(|h| h.starts_with(&config));
            if !holds_home && root != config && root.starts_with(&config) {
                return Some(format!(
                    "it is inside {}, where settings and logins live",
                    config.display()
                ));
            }
        }
    }

    // A home directory inside a system tree (a service account) is its owner's.
    // `/` as a home directory is not: everything would count as under it.
    let in_home = home.is_some_and(|h| h != Path::new("/") && root.starts_with(h));
    // Below such a place, not at it: `/usr/portage` is the tree, and the
    // distfiles are what is in it.
    let in_cache_place = source == Source::System
        && ctx
            .cache_places
            .iter()
            .any(|place| root != place && root.starts_with(place));
    if !in_home && !in_cache_place && ctx.system_trees.iter().any(|tree| root.starts_with(tree)) {
        return Some("it is inside a system directory".to_string());
    }
    None
}

/// Where distributions start numbering the accounts of people. Below it are root
/// and services such as portage.
const FIRST_PERSON_UID: u32 = 1000;

/// A directory the system named is root's or a service's, or the user's own. One
/// that is another person's was named by a mistake, or by somebody who wants it
/// emptied: portage reads `DISTDIR` from the environment.
fn another_persons(ctx: &Context, owner: u32) -> Option<String> {
    let me = ctx.ids?;
    (owner >= FIRST_PERSON_UID && owner != me.uid)
        .then(|| format!("it belongs to another user (uid {owner})"))
}

/// Rule 5: a root named by the environment has to be plainly the user's own.
/// Anything another account owns or can write to is somewhere we could be made
/// to delete things that were never ours.
fn not_plainly_the_users(ctx: &Context, md: &fs::Metadata) -> Option<String> {
    let Some(me) = ctx.ids else {
        return Some("it could not be determined who is running oxiclean".to_string());
    };
    // Nobody stands in for whoever is running: root with somebody else's HOME
    // (`sudo -E`) does not clean what that account names, which is theirs to
    // clean as themselves. Root in that home does no user-level cleaning at all
    // (`utils::foreign_home`), so this is not where that is stopped; it is what
    // keeps the variables of such a run from being believed.
    if md.uid() != me.uid {
        return Some(format!("it belongs to uid {}, not to you", md.uid()));
    }
    let mode = md.mode();
    if mode & 0o002 != 0 {
        return Some("anyone can write to it".to_string());
    }
    if mode & 0o020 != 0 && md.gid() != me.gid {
        return Some(format!("members of group {} can write to it", md.gid()));
    }
    None
}

#[cfg(test)]
mod tests;
