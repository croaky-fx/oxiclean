//! `--doctor`: what oxiclean finds on this machine and what it would refuse, said
//! without changing anything and without asking for a password.
//!
//! It is made of what a run asks itself: the same detection, the same lookup of
//! tools, the same look at the cache directory. The only programs it starts are
//! the queries `--update` makes to see whether a package manager owns the
//! program. Paths below the home directory are written as `~`, and no value of an
//! environment variable is printed, so the output can go into a bug report.
//!
//! Nothing in here prints: [`gather`] finds the facts, [`text`] and [`json`] say
//! them, and `main` writes what they return.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::clean::{self, CacheBase};
use crate::detect::{self, DiskType, Distro, Privilege};
use crate::{dev, keep, skip, update, utils, SystemInfo};

/// Everything the report says, found once. The text in it is already safe to
/// paste (see [`tilde`]), and plain strings and flags keep what is shown
/// testable without a machine.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Facts {
    pub version: String,
    pub name: String,
    pub distro: String,
    pub package_manager: String,
    pub aur_helpers: Vec<String>,
    pub root_disk: &'static str,
    pub read_only_usr: bool,
    pub ostree: bool,
    pub nix: Option<&'static str>,
    pub as_root: bool,
    pub privilege: &'static str,
    pub executable: Option<String>,
    pub updates: Updates,
    pub tools: Vec<Tool>,
    pub home: Home,
    pub cache: Cache,
    pub moved_caches: Vec<String>,
    pub keep: Vec<KeepRow>,
    pub skip: Vec<SkipRow>,
    pub path_left_out: Vec<String>,
    pub env_removed: Vec<String>,
}

/// Who updates this program.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Updates {
    /// No package manager owns the file, so `--update` may replace it.
    Itself,
    /// A package manager owns it, or could not be asked: what `--update` says
    /// to use instead.
    PackageManager(String),
    /// The program's own path could not be found.
    Unknown,
}

/// One program the operations start, and where a run would find it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Tool {
    pub name: &'static str,
    pub found: Found,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Found {
    /// In a directory only root can change: where a privileged command is
    /// looked for.
    Trusted(String),
    /// Only through `$PATH`, which a privileged command is not looked for in.
    PathOnly(String),
    Missing,
}

/// Whether `$HOME` is somewhere the steps that work in a home directory can go.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Home {
    Usable,
    /// Not set, or not an absolute path.
    NotSet,
    /// Root is running and the directory is somebody else's.
    NotRoots,
}

/// Where `--cache` would work and whether it may.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Cache {
    /// `ok`, `absent`, `refused` or `unknown`.
    pub state: &'static str,
    pub detail: String,
}

/// One entry of `OXICLEAN_KEEP`, and what it comes to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct KeepRow {
    pub entry: String,
    /// `kept`, `kept_anyway`, `left_to_dev`, `not_there`, `outside_cache`,
    /// `whole_cache`, `not_understood` or `not_checked`.
    pub status: &'static str,
    pub detail: String,
}

/// One name of `OXICLEAN_SKIP`, and what it comes to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SkipRow {
    pub entry: String,
    /// `operation`, `dev_tool` or `not_understood`.
    pub status: &'static str,
    pub detail: String,
}

/// How many entries of a long list the text names before it counts the rest.
const NAMED: usize = 8;

// ── Finding the facts ───────────────────────────────

/// Look at the machine the way a run does. `path_left_out` and `env_removed` are
/// what `main` took out of root's environment before anything else.
pub(crate) fn gather(
    sys: &SystemInfo,
    path_left_out: &[PathBuf],
    env_removed: &[OsString],
) -> Facts {
    let homes = home_spellings(utils::home_dir());
    let tidy = |text: &str| tidy_home(text, &homes);
    let tidy_path = |path: &Path| tidy(&path.display().to_string());
    let ostree = detect::is_ostree();
    let nix_alongside = sys.has_nix && sys.distro != Distro::Nix;
    let executable = std::env::current_exe().ok();

    Facts {
        version: env!("CARGO_PKG_VERSION").to_string(),
        name: sys.pretty_name.clone(),
        distro: sys.distro.name().to_string(),
        package_manager: sys.distro.pkg_manager().to_string(),
        aur_helpers: sys.aur_helpers.iter().map(|h| h.bin.to_string()).collect(),
        root_disk: disk_label(sys.disk_type),
        read_only_usr: detect::is_readonly_rootfs(),
        ostree,
        nix: sys.has_nix.then(|| {
            if detect::nix_is_multiuser() {
                "multi-user"
            } else {
                "single-user"
            }
        }),
        as_root: utils::is_root(),
        privilege: privilege_label(sys.privilege),
        updates: match &executable {
            Some(exe) => match update::managed_by(exe) {
                Some(instead) => Updates::PackageManager(tidy(&instead)),
                None => Updates::Itself,
            },
            None => Updates::Unknown,
        },
        executable: executable.as_deref().map(tidy_path),
        tools: tools_for(&sys.distro, ostree, nix_alongside)
            .into_iter()
            .map(|name| Tool {
                name,
                found: look_for(name, &tidy_path),
            })
            .collect(),
        home: home_state(),
        cache: cache_state(&tidy, &tidy_path),
        moved_caches: moved_caches(&|name| std::env::var_os(name)),
        keep: keep_from_env(&tidy),
        skip: skip_from_env(&tidy),
        path_left_out: path_left_out.iter().map(|p| tidy_path(p)).collect(),
        env_removed: env_removed
            .iter()
            .map(|name| name.to_string_lossy().into_owned())
            .collect(),
    }
}

fn disk_label(disk: DiskType) -> &'static str {
    match disk {
        DiskType::NVMe => "NVMe",
        DiskType::SSD => "SSD",
        DiskType::HDD => "HDD",
        DiskType::Unknown => "unknown",
    }
}

fn privilege_label(privilege: Privilege) -> &'static str {
    match privilege {
        Privilege::Root => "root",
        Privilege::Sudo => "sudo",
        Privilege::Doas => "doas",
        Privilege::None => "none",
    }
}

/// The package tools a distribution's cleanup starts. The Fedora family has two
/// because a run takes `dnf` when it is there and `yum` when it is not.
fn package_tools(distro: &Distro) -> &'static [&'static str] {
    match distro {
        Distro::Arch => &["pacman"],
        Distro::Debian => &["apt-get"],
        Distro::Fedora => &["dnf", "yum"],
        Distro::Suse => &["zypper"],
        Distro::Nix => &["nix-collect-garbage", "nix-store"],
        Distro::Void => &["xbps-remove"],
        Distro::Alpine => &["apk"],
        Distro::Gentoo => &["emerge", "eclean", "portageq"],
        Distro::Solus => &["eopkg"],
        Distro::Clear => &["swupd"],
        Distro::Unknown => &[],
    }
}

/// The programs the operations start, in the order they are listed. A test keeps
/// this in step with what `clean.rs` starts.
fn tools_for(distro: &Distro, ostree: bool, nix_alongside: bool) -> Vec<&'static str> {
    let mut tools = vec!["sudo", "doas"];
    tools.extend_from_slice(package_tools(distro));
    if ostree {
        tools.push("rpm-ostree");
    }
    if nix_alongside {
        tools.extend(["nix-collect-garbage", "nix-store", "nix"]);
    }
    tools.extend(["flatpak", "snap", "journalctl", "fstrim"]);
    tools
}

/// Where `name` is, looked for as a run looks: first where a privileged command
/// may come from, then through `$PATH`.
fn look_for(name: &str, shown: &dyn Fn(&Path) -> String) -> Found {
    if let Some(path) = utils::resolve_trusted(name) {
        return Found::Trusted(shown(Path::new(&path)));
    }
    match utils::which_path(name) {
        Some(path) => Found::PathOnly(shown(&path)),
        None => Found::Missing,
    }
}

fn home_state() -> Home {
    if utils::foreign_home().is_some() {
        Home::NotRoots
    } else if utils::home_dir().is_none() {
        Home::NotSet
    } else {
        Home::Usable
    }
}

/// What `--cache` would make of the cache directory, from the answer it asks
/// itself.
fn cache_state(tidy: &dyn Fn(&str) -> String, shown: &dyn Fn(&Path) -> String) -> Cache {
    let (state, mut detail) = match clean::user_cache_base() {
        CacheBase::Standard(path) => ("ok", shown(&path)),
        CacheBase::Relocated(path) => ("ok", format!("{} (moved by XDG_CACHE_HOME)", shown(&path))),
        CacheBase::Absent(path) => ("absent", format!("{} (not there)", shown(&path))),
        CacheBase::Refused(why) => ("refused", tidy(&why)),
        CacheBase::Unknown => (
            "unknown",
            "no usable $HOME and no XDG_CACHE_HOME".to_string(),
        ),
    };
    if clean::ignored_xdg(std::env::var_os("XDG_CACHE_HOME").as_deref()).is_some() {
        detail.push_str("; XDG_CACHE_HOME is not an absolute path and is ignored");
    }
    Cache { state, detail }
}

/// The variables that move a cache which are set, by name. What they are set to
/// stays out: it is the one thing in the environment that could be private.
fn moved_caches(var: &dyn Fn(&str) -> Option<OsString>) -> Vec<String> {
    dev::MOVABLE_CACHES
        .iter()
        .filter(|name| var(name).is_some_and(|value| !value.is_empty()))
        .map(|name| name.to_string())
        .collect()
}

/// What `OXICLEAN_KEEP` comes to on this machine. Every entry is written out,
/// because a mistyped one is what this is for.
fn keep_from_env(tidy: &dyn Fn(&str) -> String) -> Vec<KeepRow> {
    let home = utils::home_dir();
    keep_for(
        utils::env_text(keep::ENV),
        &clean::user_cache_base(),
        home.as_deref().map(Path::new),
        tidy,
        &|path| std::fs::symlink_metadata(path).is_ok(),
    )
}

/// What the value of the variable (as [`utils::env_text`] reads it) comes to for
/// the cache directory `base`.
fn keep_for(
    value: Result<Option<String>, String>,
    base: &CacheBase,
    home: Option<&Path>,
    tidy: &dyn Fn(&str) -> String,
    exists: &dyn Fn(&Path) -> bool,
) -> Vec<KeepRow> {
    let Ok(value) = value else {
        return vec![KeepRow {
            entry: keep::ENV.to_string(),
            status: "not_understood",
            detail: "not valid UTF-8, so it was not read".to_string(),
        }];
    };
    let list = keep::List::parse(&[], value.as_deref());
    keep_rows(&list, base, home, tidy, exists)
}

/// What each entry of the list comes to for the cache directory `base`. `exists`
/// says whether something is there.
fn keep_rows(
    list: &keep::List,
    base: &CacheBase,
    home: Option<&Path>,
    tidy: &dyn Fn(&str) -> String,
    exists: &dyn Fn(&Path) -> bool,
) -> Vec<KeepRow> {
    let mut rows: Vec<KeepRow> = list
        .problems()
        .iter()
        .map(|problem| KeepRow {
            entry: tidy(&problem.given),
            status: "not_understood",
            detail: problem.why.to_string(),
        })
        .collect();
    let dir = match base {
        CacheBase::Standard(path) | CacheBase::Relocated(path) => Some(path.as_path()),
        _ => None,
    };
    let real = dir.and_then(|dir| std::fs::canonicalize(dir).ok());
    let mut bases: Vec<&Path> = dir.into_iter().collect();
    bases.extend(real.as_deref().filter(|real| Some(*real) != dir));

    // Whether an application of that name has a directory of its own, where
    // `--cache` looks for caches.
    let has_app = |name: &str| {
        home.is_some_and(|home| {
            exists(&home.join(".config").join(name)) || exists(&home.join(".var/app").join(name))
        })
    };

    for entry in list.entries() {
        let (status, detail) = match dir {
            None => (
                "not_checked",
                "the cache directory cannot be used, so this was not checked".to_string(),
            ),
            Some(dir) => {
                let held = entry.held(&bases, home);
                let name = held.entry();
                match (&held, name, name.and_then(clean::left_to_dev)) {
                    (_, Some(name), Some(tool)) => (
                        "left_to_dev",
                        format!(
                            "--cache leaves {name} alone anyway, and --dev still cleans it; \
                             --skip {tool} stops that"
                        ),
                    ),
                    (_, Some(name), _) if clean::is_spared_anyway(name) => {
                        ("kept_anyway", format!("--cache never removes {name}"))
                    }
                    (_, Some(name), _) if !exists(&dir.join(name)) && has_app(name) => (
                        "kept",
                        format!("keeps the caches that {name} has outside the cache directory"),
                    ),
                    (_, Some(name), _) if !exists(&dir.join(name)) => {
                        ("not_there", format!("no {name} in the cache directory"))
                    }
                    // A place inside an entry: what `--cache` removes is the
                    // entry, so it is all of it that stays.
                    (keep::Held::Within(name), _, _) => (
                        "kept",
                        format!("keeps all of {name}: --cache keeps or removes a whole entry"),
                    ),
                    (_, Some(_), _) => ("kept", "kept".to_string()),
                    (keep::Held::Everything, None, _) => (
                        "whole_cache",
                        "the cache directory itself: nothing would be cleaned".to_string(),
                    ),
                    (_, None, _) => match kept_of_apps(entry, home, &has_app) {
                        Some(detail) => ("kept", detail),
                        None => (
                            "outside_cache",
                            "not in the cache directory, nor a directory of an application"
                                .to_string(),
                        ),
                    },
                }
            }
        };
        rows.push(KeepRow {
            entry: tidy(&entry.given),
            status,
            detail,
        });
    }
    rows
}

/// What a path outside the cache directory keeps of the caches that applications
/// have elsewhere, if anything.
fn kept_of_apps(
    entry: &keep::Entry,
    home: Option<&Path>,
    has_app: &dyn Fn(&str) -> bool,
) -> Option<String> {
    let home = home?;
    // A bare name is read the same against any directory, and was already.
    if !entry.given.starts_with(['/', '~']) {
        return None;
    }
    [".config", ".var/app"].iter().find_map(|root| {
        let written = home.join(root);
        let real = std::fs::canonicalize(&written).unwrap_or_else(|_| written.clone());
        let bases = [written.as_path(), real.as_path()];
        if entry.covers(&bases, Some(home)) {
            return Some("keeps the caches of every application under it".to_string());
        }
        let held = entry.held(&bases, Some(home));
        let name = held.entry().filter(|name| has_app(name))?;
        Some(format!(
            "keeps the caches that {name} has outside the cache directory"
        ))
    })
}

/// What `OXICLEAN_SKIP` comes to. Every name is written out, because a mistyped
/// one is what this is for.
fn skip_from_env(tidy: &dyn Fn(&str) -> String) -> Vec<SkipRow> {
    skip_for(utils::env_text(skip::ENV), tidy)
}

/// What the value of the variable (as [`utils::env_text`] reads it) comes to.
/// It is shown as it is, and a name that nothing is called does not make the
/// doctor fail: saying so is what it is there for.
fn skip_for(value: Result<Option<String>, String>, tidy: &dyn Fn(&str) -> String) -> Vec<SkipRow> {
    let Ok(value) = value else {
        return vec![SkipRow {
            entry: skip::ENV.to_string(),
            status: "not_understood",
            detail: "not valid UTF-8, so it was not read".to_string(),
        }];
    };
    skip::List::parse(&[], value.as_deref())
        .entries()
        .iter()
        .map(|entry| {
            let (status, detail) = match skip::kind_of(&entry.name) {
                Some(skip::Kind::Operation) => ("operation", "left out of --all"),
                Some(skip::Kind::Tool) => ("dev_tool", "left out of --dev"),
                None => (
                    "not_understood",
                    "not an operation of --all or a tool of --dev",
                ),
            };
            SkipRow {
                entry: tidy(&entry.name),
                status,
                detail: detail.to_string(),
            }
        })
        .collect()
}

/// `text` with the home directory written as `~`, so that it can be pasted
/// without saying whose machine it is. A path that only starts like the home
/// directory (`/home/ann` and `/home/anna`) is left as it is, and so is one that
/// continues a longer path (`/srv/home/ann`).
pub(crate) fn tilde(text: &str, home: Option<&str>) -> String {
    let Some(home) = home
        .map(|h| h.trim_end_matches('/'))
        .filter(|h| !h.is_empty())
    else {
        return text.to_string();
    };
    let part_of_a_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(home) {
        let (before, from_home) = rest.split_at(at);
        let after = &from_home[home.len()..];
        let starts_a_path = !(before.ends_with(part_of_a_name) || before.ends_with('/'));
        let ends_the_name = !after.starts_with(part_of_a_name);
        out.push_str(before);
        if starts_a_path && ends_the_name {
            out.push('~');
        } else {
            out.push_str(home);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The home directory as `$HOME` spells it and, when that is other text, as it
/// really is. A program is found at its real path (`/proc/self/exe`), and `$HOME`
/// may lead to the same place through a link.
fn home_spellings(home: Option<String>) -> Vec<String> {
    let mut spellings: Vec<String> = home.into_iter().collect();
    let real = spellings
        .first()
        .and_then(|home| std::fs::canonicalize(home).ok())
        .map(|path| path.display().to_string());
    if let Some(real) = real.filter(|real| !spellings.contains(real)) {
        spellings.push(real);
    }
    spellings
}

/// `text` with the home directory, under every spelling of it, written as `~`.
fn tidy_home(text: &str, homes: &[String]) -> String {
    homes
        .iter()
        .fold(text.to_string(), |text, home| tilde(&text, Some(home)))
}

// ── Saying them ─────────────────────────────────────

fn heading(out: &mut String, title: &str) {
    let _ = write!(out, "\n{title}\n");
}

fn row(out: &mut String, label: &str, value: &str) {
    let _ = writeln!(out, "  {label:<15} {}", spelled_out(value));
}

/// `text` with whatever a terminal would act on written as the escape that names
/// it. This is stricter than [`utils::shown`], which lets a colour sequence
/// through because the messages of a run carry their own: the report writes no
/// colour, so one in a file name or a variable is somebody else's.
fn spelled_out(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if utils::is_terminal_hazard(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// The first few of `items` and a count of the rest.
fn some_of(items: &[String]) -> String {
    let named: Vec<&str> = items.iter().take(NAMED).map(String::as_str).collect();
    let more = items.len().saturating_sub(NAMED);
    if more > 0 {
        format!("{} and {more} more", named.join(", "))
    } else {
        named.join(", ")
    }
}

/// The report as text for a person to read or paste.
pub(crate) fn text(f: &Facts) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "OxiClean {} — doctor", f.version);
    out.push_str(
        "Nothing is changed and no password is asked for. Paths below your home\n\
         directory are shown as ~; read the rest before you paste it.\n",
    );

    heading(&mut out, "System");
    row(&mut out, "Name", &f.name);
    row(
        &mut out,
        "Family",
        &format!("{} ({})", f.distro, f.package_manager),
    );
    if !f.aur_helpers.is_empty() {
        row(&mut out, "AUR helpers", &f.aur_helpers.join(", "));
    }
    row(&mut out, "Root disk", f.root_disk);
    row(
        &mut out,
        "Read-only /usr",
        if f.read_only_usr { "yes" } else { "no" },
    );
    if f.ostree {
        row(&mut out, "OSTree", "yes");
    }
    if let Some(kind) = f.nix {
        row(&mut out, "Nix", kind);
    }

    heading(&mut out, "Run");
    row(&mut out, "Version", &f.version);
    row(
        &mut out,
        "Running as",
        if f.as_root { "root" } else { "a user" },
    );
    row(&mut out, "Privilege", privilege_says(f.privilege));
    row(
        &mut out,
        "Program",
        f.executable.as_deref().unwrap_or("not found"),
    );
    row(
        &mut out,
        "Updates",
        &match &f.updates {
            Updates::Itself => "oxiclean --update (no package manager owns this file)".to_string(),
            Updates::PackageManager(instead) => format!("--update refuses; use: {instead}"),
            Updates::Unknown => "unknown (the program's own path was not found)".to_string(),
        },
    );

    heading(&mut out, "Tools");
    for tool in &f.tools {
        row(
            &mut out,
            tool.name,
            &match &tool.found {
                Found::Trusted(path) => path.clone(),
                Found::PathOnly(path) => {
                    format!("{path} (only on your PATH, which privileged commands do not search)")
                }
                Found::Missing => "not found".to_string(),
            },
        );
    }

    heading(&mut out, "Places");
    row(
        &mut out,
        "Home",
        match f.home {
            Home::Usable => "usable",
            Home::NotSet => "$HOME is not set, or is not an absolute path",
            Home::NotRoots => "running as root, but $HOME is not root's: its steps are refused",
        },
    );
    row(
        &mut out,
        "Cache",
        &format!("{}: {}", f.cache.state, f.cache.detail),
    );
    row(
        &mut out,
        "Moved caches",
        &if f.moved_caches.is_empty() {
            "none set".to_string()
        } else {
            format!("set: {}", some_of(&f.moved_caches))
        },
    );

    row(
        &mut out,
        "Keep list",
        &if f.keep.is_empty() {
            format!("none set ({})", keep::ENV)
        } else {
            format!("set ({})", keep::ENV)
        },
    );
    for entry in &f.keep {
        row(&mut out, "", &format!("{}: {}", entry.entry, entry.detail));
    }
    row(
        &mut out,
        "Skip list",
        &if f.skip.is_empty() {
            format!("none set ({})", skip::ENV)
        } else {
            format!("set ({})", skip::ENV)
        },
    );
    for entry in &f.skip {
        row(&mut out, "", &format!("{}: {}", entry.entry, entry.detail));
    }

    heading(&mut out, "Environment");
    let (path, variables) = if f.as_root {
        (
            if f.path_left_out.is_empty() {
                "nothing left out".to_string()
            } else {
                format!("left out: {}", some_of(&f.path_left_out))
            },
            if f.env_removed.is_empty() {
                "nothing removed".to_string()
            } else {
                format!("removed: {}", some_of(&f.env_removed))
            },
        )
    } else {
        // Only root's is cut down: a user's own is what the tools they run are
        // meant to get.
        ("as you have it".to_string(), "as you have them".to_string())
    };
    row(&mut out, "PATH", &path);
    row(&mut out, "Variables", &variables);
    out
}

fn privilege_says(privilege: &str) -> &str {
    match privilege {
        "root" => "root (nothing to escalate)",
        "none" => "none found; install sudo or doas, or run as root, for system-level steps",
        other => other,
    }
}

/// The report as one JSON object on one line. `schema`, `status` and `errors`
/// come last and mean what they mean in the other documents.
pub(crate) fn json(f: &Facts, schema: u32) -> String {
    let s = crate::json_string;
    let list = |items: &[String]| {
        let each: Vec<String> = items.iter().map(|item| s(item)).collect();
        format!("[{}]", each.join(","))
    };
    let or_null = |value: Option<&str>| value.map_or_else(|| "null".to_string(), s);

    let tools: Vec<String> = f
        .tools
        .iter()
        .map(|tool| {
            let (status, path) = match &tool.found {
                Found::Trusted(path) => ("found", Some(path.as_str())),
                Found::PathOnly(path) => ("path_only", Some(path.as_str())),
                Found::Missing => ("missing", None),
            };
            format!(
                "{{\"name\":{},\"status\":{},\"path\":{}}}",
                s(tool.name),
                s(status),
                or_null(path)
            )
        })
        .collect();
    let (updates_by, updates_command) = match &f.updates {
        Updates::Itself => ("oxiclean", None),
        Updates::PackageManager(instead) => ("package_manager", Some(instead.as_str())),
        Updates::Unknown => ("unknown", None),
    };
    let home = match f.home {
        Home::Usable => "usable",
        Home::NotSet => "not_set",
        Home::NotRoots => "not_roots",
    };
    let keep: Vec<String> = f
        .keep
        .iter()
        .map(|row| {
            format!(
                "{{\"entry\":{},\"status\":{},\"detail\":{}}}",
                s(&row.entry),
                s(row.status),
                s(&row.detail)
            )
        })
        .collect();
    let skip: Vec<String> = f
        .skip
        .iter()
        .map(|row| {
            format!(
                "{{\"entry\":{},\"status\":{},\"detail\":{}}}",
                s(&row.entry),
                s(row.status),
                s(&row.detail)
            )
        })
        .collect();

    format!(
        "{{\"version\":{},\
         \"system\":{{\"name\":{},\"distro\":{},\"package_manager\":{},\"aur_helpers\":{},\
         \"root_disk\":{},\"read_only_usr\":{},\"ostree\":{},\"nix\":{}}},\
         \"run\":{{\"as_root\":{},\"privilege\":{},\"executable\":{},\
         \"updates\":{{\"by\":{},\"instead\":{}}}}},\
         \"tools\":[{}],\
         \"places\":{{\"home\":{},\"cache\":{{\"state\":{},\"detail\":{}}},\"moved_caches\":{},\"keep\":[{}],\"skip\":[{}]}},\
         \"root_environment\":{{\"path_entries_left_out\":{},\"variables_removed\":{}}},\
         \"schema\":{},\"status\":\"ok\",\"errors\":[]}}",
        s(&f.version),
        s(&f.name),
        s(&f.distro),
        s(&f.package_manager),
        list(&f.aur_helpers),
        s(f.root_disk),
        f.read_only_usr,
        f.ostree,
        or_null(f.nix),
        f.as_root,
        s(f.privilege),
        or_null(f.executable.as_deref()),
        s(updates_by),
        or_null(updates_command),
        tools.join(","),
        s(home),
        s(f.cache.state),
        s(&f.cache.detail),
        list(&f.moved_caches),
        keep.join(","),
        skip.join(","),
        list(&f.path_left_out),
        list(&f.env_removed),
        schema
    )
}

#[cfg(test)]
mod tests;
