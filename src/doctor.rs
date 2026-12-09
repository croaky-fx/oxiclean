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
use crate::{dev, update, utils, SystemInfo};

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

    format!(
        "{{\"version\":{},\
         \"system\":{{\"name\":{},\"distro\":{},\"package_manager\":{},\"aur_helpers\":{},\
         \"root_disk\":{},\"read_only_usr\":{},\"ostree\":{},\"nix\":{}}},\
         \"run\":{{\"as_root\":{},\"privilege\":{},\"executable\":{},\
         \"updates\":{{\"by\":{},\"instead\":{}}}}},\
         \"tools\":[{}],\
         \"places\":{{\"home\":{},\"cache\":{{\"state\":{},\"detail\":{}}},\"moved_caches\":{}}},\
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
        list(&f.path_left_out),
        list(&f.env_removed),
        schema
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// An Arch machine, with a user running oxiclean on it.
    fn arch() -> Facts {
        Facts {
            version: "1.9.0".into(),
            name: "Arch Linux".into(),
            distro: "Arch Linux".into(),
            package_manager: "pacman".into(),
            aur_helpers: vec!["paru".into(), "yay".into()],
            root_disk: "NVMe",
            read_only_usr: false,
            ostree: false,
            nix: None,
            as_root: false,
            privilege: "sudo",
            executable: Some("~/.cargo/bin/oxiclean".into()),
            updates: Updates::Itself,
            tools: vec![
                Tool {
                    name: "sudo",
                    found: Found::Trusted("/usr/bin/sudo".into()),
                },
                Tool {
                    name: "doas",
                    found: Found::Missing,
                },
                Tool {
                    name: "pacman",
                    found: Found::Trusted("/usr/bin/pacman".into()),
                },
                Tool {
                    name: "flatpak",
                    found: Found::PathOnly("~/bin/flatpak".into()),
                },
            ],
            home: Home::Usable,
            cache: Cache {
                state: "ok",
                detail: "~/.cache".into(),
            },
            moved_caches: vec!["UV_CACHE_DIR".into()],
            path_left_out: Vec::new(),
            env_removed: Vec::new(),
        }
    }

    fn parsed(f: &Facts) -> serde_json::Value {
        serde_json::from_str(&json(f, 1)).expect("the report is valid JSON")
    }

    /// Whether the text has a row with this label and value.
    fn has(said: &str, label: &str, value: &str) -> bool {
        said.contains(&format!("  {label:<15} {value}\n"))
    }

    // ── What is safe to paste ──

    /// A machine as the report is made of it, without looking at the real one.
    fn machine(distro: Distro, has_nix: bool) -> SystemInfo {
        SystemInfo {
            pretty_name: "Test OS".to_string(),
            distro,
            aur_helpers: Vec::new(),
            has_flatpak: false,
            has_snap: false,
            has_nix,
            privilege: Privilege::Sudo,
            disk_type: DiskType::SSD,
        }
    }

    #[test]
    fn test_the_facts_say_what_was_detected_and_look_for_nix_only_where_it_is_alongside() {
        let names = |facts: &Facts| facts.tools.iter().map(|tool| tool.name).collect::<Vec<_>>();
        let alongside = gather(&machine(Distro::Arch, true), &[], &[]);
        assert_eq!(alongside.name, "Test OS");
        assert_eq!(alongside.distro, "Arch Linux");
        assert_eq!(alongside.package_manager, "pacman");
        assert_eq!(alongside.root_disk, "SSD");
        assert_eq!(alongside.privilege, "sudo");
        assert_eq!(alongside.as_root, utils::is_root());
        assert!(alongside.nix.is_some());
        assert!(names(&alongside).contains(&"nix"));
        // Not where nix is not there, and not twice where it is the distribution.
        let without = gather(&machine(Distro::Arch, false), &[], &[]);
        assert!(without.nix.is_none());
        assert!(!names(&without).contains(&"nix"));
        let on_nixos = gather(&machine(Distro::Nix, true), &[], &[]);
        assert!(!names(&on_nixos).contains(&"nix"));
        let collectors = names(&on_nixos)
            .iter()
            .filter(|name| **name == "nix-collect-garbage")
            .count();
        assert_eq!(collectors, 1);
        // What `main` took out of root's environment is passed on.
        let cut = gather(
            &machine(Distro::Arch, false),
            &[PathBuf::from("/opt/bin")],
            &[OsString::from("LD_PRELOAD")],
        );
        assert_eq!(cut.path_left_out, ["/opt/bin"]);
        assert_eq!(cut.env_removed, ["LD_PRELOAD"]);
    }

    #[test]
    fn test_a_disk_and_a_privilege_are_named_as_the_report_names_them() {
        for (disk, label) in [
            (DiskType::NVMe, "NVMe"),
            (DiskType::SSD, "SSD"),
            (DiskType::HDD, "HDD"),
            (DiskType::Unknown, "unknown"),
        ] {
            assert_eq!(disk_label(disk), label);
        }
        for (privilege, label) in [
            (Privilege::Root, "root"),
            (Privilege::Sudo, "sudo"),
            (Privilege::Doas, "doas"),
            (Privilege::None, "none"),
        ] {
            assert_eq!(privilege_label(privilege), label);
        }
    }

    #[test]
    fn test_a_heading_stands_on_a_line_of_its_own() {
        let mut out = String::new();
        heading(&mut out, "Machine");
        assert_eq!(out, "\nMachine\n");
    }

    #[test]
    fn test_the_home_directory_is_written_as_a_tilde() {
        let home = Some("/home/ann");
        assert_eq!(tilde("/home/ann", home), "~");
        assert_eq!(tilde("/home/ann/.cache", home), "~/.cache");
        assert_eq!(tilde("/a:/home/ann/bin:/b", home), "/a:~/bin:/b");
        assert_eq!(
            tilde(
                "XDG_CACHE_HOME=/home/ann/x is no place, nor is /home/ann/y",
                home
            ),
            "XDG_CACHE_HOME=~/x is no place, nor is ~/y"
        );
        // A home written with a slash at the end is the same home.
        assert_eq!(tilde("/home/ann/x", Some("/home/ann/")), "~/x");
    }

    #[test]
    fn test_a_path_that_only_looks_like_the_home_directory_is_left_alone() {
        for text in [
            "/home/anna/.cache",
            "/home/ann-old/x",
            "/home/ann.bak",
            "/srv/home/ann/x",
            "/xhome/ann",
        ] {
            assert_eq!(tilde(text, Some("/home/ann")), text);
        }
    }

    #[test]
    fn test_there_is_nothing_to_hide_where_there_is_no_home() {
        for home in [None, Some(""), Some("/")] {
            assert_eq!(tilde("/usr/bin/pacman", home), "/usr/bin/pacman");
        }
    }

    #[test]
    fn test_a_home_reached_through_a_link_is_hidden_under_both_names() {
        let dir = crate::testdir::TestDir::new("doctor_home_link");
        let real = dir.join("data/ann");
        std::fs::create_dir_all(&real).unwrap();
        let link = dir.join("home-ann");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        // `$HOME` says one thing, and the path of the program, which has no link
        // in it, says the other.
        let homes = home_spellings(Some(link.display().to_string()));
        assert_eq!(homes.len(), 2, "{homes:?}");
        let text = format!("{} and {}/bin/oxiclean", link.display(), real.display());
        assert_eq!(tidy_home(&text, &homes), "~ and ~/bin/oxiclean");

        // Nothing to look up, nothing to add.
        assert_eq!(
            home_spellings(Some("/no/such/home".into())),
            ["/no/such/home"]
        );
        assert!(home_spellings(None).is_empty());
        assert_eq!(tidy_home("/usr/bin/pacman", &[]), "/usr/bin/pacman");
    }

    #[test]
    fn test_only_the_names_of_the_variables_that_are_set_are_reported() {
        let set = |name: &str| match name {
            "UV_CACHE_DIR" => Some(OsString::from("/private/place")),
            "GOPATH" => Some(OsString::new()),
            "XDG_CACHE_HOME" => Some(OsString::from("/elsewhere")),
            _ => None,
        };
        // Empty counts as unset, as it does for the resolvers, and the cache
        // directory has a line of its own.
        assert_eq!(moved_caches(&set), ["UV_CACHE_DIR"]);
        let said = text(&Facts {
            moved_caches: moved_caches(&set),
            ..arch()
        });
        assert!(has(&said, "Moved caches", "set: UV_CACHE_DIR"), "{said}");
        assert!(!said.contains("private"), "a value was printed:\n{said}");
    }

    #[test]
    fn test_text_that_comes_from_outside_cannot_move_the_cursor() {
        let mut f = arch();
        f.name = "Evil\u{1b}[2J\u{7}".into();
        f.tools[3].found = Found::PathOnly("~/bin/\u{1b}[31mflatpak".into());
        f.as_root = true;
        f.env_removed = vec!["LD_\u{1b}[H".into()];

        let said = text(&f);
        assert!(
            !said.chars().any(|c| c == '\u{1b}' || c == '\u{7}'),
            "{said:?}"
        );
        // Spelled out instead, so that the person can see what was there. A
        // colour sequence is no exception: the report writes none of its own.
        assert!(said.contains(r"Evil\u{1b}[2J\u{7}"), "{said:?}");
        assert!(said.contains(r"~/bin/\u{1b}[31mflatpak"), "{said:?}");
        assert!(said.contains(r"LD_\u{1b}[H"), "{said:?}");

        let line = json(&f, 1);
        assert!(
            !line.contains('\u{1b}') && !line.contains('\u{7}'),
            "{line:?}"
        );
        assert_eq!(parsed(&f)["system"]["name"], "Evil\u{1b}[2J\u{7}");
    }

    // ── What is said ──

    #[test]
    fn test_the_report_says_what_it_found() {
        let said = text(&arch());
        assert!(said.starts_with("OxiClean 1.9.0 — doctor\n"), "{said}");
        for (label, value) in [
            ("Name", "Arch Linux"),
            ("Family", "Arch Linux (pacman)"),
            ("AUR helpers", "paru, yay"),
            ("Root disk", "NVMe"),
            ("Read-only /usr", "no"),
            ("Version", "1.9.0"),
            ("Running as", "a user"),
            ("Privilege", "sudo"),
            ("Program", "~/.cargo/bin/oxiclean"),
            (
                "Updates",
                "oxiclean --update (no package manager owns this file)",
            ),
            ("sudo", "/usr/bin/sudo"),
            ("doas", "not found"),
            ("pacman", "/usr/bin/pacman"),
            (
                "flatpak",
                "~/bin/flatpak (only on your PATH, which privileged commands do not search)",
            ),
            ("Home", "usable"),
            ("Cache", "ok: ~/.cache"),
            ("Moved caches", "set: UV_CACHE_DIR"),
            ("PATH", "as you have it"),
            ("Variables", "as you have them"),
        ] {
            assert!(has(&said, label, value), "no {label}: {value} in\n{said}");
        }
        // What only some machines have is not listed on the others.
        assert!(!said.contains("OSTree") && !said.contains("Nix"), "{said}");
    }

    #[test]
    fn test_what_only_some_machines_have_is_listed_where_it_is_there() {
        let said = text(&Facts {
            ostree: true,
            nix: Some("multi-user"),
            read_only_usr: true,
            ..arch()
        });
        assert!(has(&said, "OSTree", "yes"), "{said}");
        assert!(has(&said, "Nix", "multi-user"), "{said}");
        assert!(has(&said, "Read-only /usr", "yes"), "{said}");
    }

    #[test]
    fn test_a_program_that_a_package_manager_owns_says_what_to_use() {
        let mut f = arch();
        f.updates = Updates::PackageManager("sudo dnf upgrade oxiclean".into());
        let said = text(&f);
        assert!(
            has(
                &said,
                "Updates",
                "--update refuses; use: sudo dnf upgrade oxiclean"
            ),
            "{said}"
        );
        let j = parsed(&f);
        assert_eq!(j["run"]["updates"]["by"], "package_manager");
        assert_eq!(j["run"]["updates"]["instead"], "sudo dnf upgrade oxiclean");

        f.updates = Updates::Unknown;
        f.executable = None;
        let said = text(&f);
        assert!(has(&said, "Program", "not found"), "{said}");
        assert!(has(
            &said,
            "Updates",
            "unknown (the program's own path was not found)"
        ));
        let j = parsed(&f);
        assert_eq!(j["run"]["updates"]["by"], "unknown");
        assert!(j["run"]["executable"].is_null());
    }

    #[test]
    fn test_a_home_that_cannot_be_used_says_why() {
        let mut f = arch();
        f.home = Home::NotSet;
        let said = text(&f);
        assert!(
            has(
                &said,
                "Home",
                "$HOME is not set, or is not an absolute path"
            ),
            "{said}"
        );
        assert_eq!(parsed(&f)["places"]["home"], "not_set");

        f.home = Home::NotRoots;
        let said = text(&f);
        assert!(
            has(
                &said,
                "Home",
                "running as root, but $HOME is not root's: its steps are refused"
            ),
            "{said}"
        );
        assert_eq!(parsed(&f)["places"]["home"], "not_roots");
    }

    #[test]
    fn test_a_root_run_says_what_was_taken_out_of_its_environment() {
        let mut f = arch();
        f.as_root = true;
        let said = text(&f);
        assert!(has(&said, "Running as", "root"), "{said}");
        assert!(has(&said, "PATH", "nothing left out"), "{said}");
        assert!(has(&said, "Variables", "nothing removed"), "{said}");

        f.path_left_out = vec!["/tmp/bin".into()];
        f.env_removed = (1..=10).map(|n| format!("LD_{n}")).collect();
        let said = text(&f);
        assert!(has(&said, "PATH", "left out: /tmp/bin"), "{said}");
        // Eight are named and the rest counted, as in the warning of a run.
        assert!(
            has(
                &said,
                "Variables",
                "removed: LD_1, LD_2, LD_3, LD_4, LD_5, LD_6, LD_7, LD_8 and 2 more"
            ),
            "{said}"
        );
        // The document has every one of them.
        let j = parsed(&f);
        assert_eq!(
            j["root_environment"]["variables_removed"]
                .as_array()
                .unwrap()
                .len(),
            10
        );
        assert_eq!(
            j["root_environment"]["path_entries_left_out"][0],
            "/tmp/bin"
        );
    }

    #[test]
    fn test_the_json_is_one_line_of_valid_json_with_the_same_facts() {
        let f = arch();
        assert!(!json(&f, 1).contains('\n'));
        let j = parsed(&f);
        assert_eq!(j["version"], "1.9.0");
        assert_eq!(j["system"]["distro"], "Arch Linux");
        assert_eq!(j["system"]["package_manager"], "pacman");
        assert_eq!(
            j["system"]["aur_helpers"],
            serde_json::json!(["paru", "yay"])
        );
        assert_eq!(j["system"]["root_disk"], "NVMe");
        assert_eq!(j["system"]["read_only_usr"], false);
        assert_eq!(j["system"]["ostree"], false);
        assert!(j["system"]["nix"].is_null());
        assert_eq!(j["run"]["as_root"], false);
        assert_eq!(j["run"]["privilege"], "sudo");
        assert_eq!(j["run"]["executable"], "~/.cargo/bin/oxiclean");
        assert_eq!(j["run"]["updates"]["by"], "oxiclean");
        assert!(j["run"]["updates"]["instead"].is_null());
        assert_eq!(
            j["tools"][0],
            serde_json::json!({"name": "sudo", "status": "found", "path": "/usr/bin/sudo"})
        );
        assert_eq!(
            j["tools"][1],
            serde_json::json!({"name": "doas", "status": "missing", "path": null})
        );
        assert_eq!(
            j["tools"][3],
            serde_json::json!({"name": "flatpak", "status": "path_only", "path": "~/bin/flatpak"})
        );
        assert_eq!(j["places"]["home"], "usable");
        assert_eq!(
            j["places"]["cache"],
            serde_json::json!({"state": "ok", "detail": "~/.cache"})
        );
        assert_eq!(
            j["places"]["moved_caches"],
            serde_json::json!(["UV_CACHE_DIR"])
        );
        assert_eq!(
            (j["schema"].as_u64(), j["status"].as_str()),
            (Some(1), Some("ok"))
        );
        assert_eq!(j["errors"], serde_json::json!([]));
    }

    // ── Which tools ──

    #[test]
    fn test_the_tools_follow_the_distribution() {
        assert_eq!(
            tools_for(&Distro::Arch, false, false),
            [
                "sudo",
                "doas",
                "pacman",
                "flatpak",
                "snap",
                "journalctl",
                "fstrim"
            ]
        );
        assert_eq!(
            tools_for(&Distro::Unknown, false, false),
            ["sudo", "doas", "flatpak", "snap", "journalctl", "fstrim"]
        );
        assert!(tools_for(&Distro::Debian, false, false).contains(&"apt-get"));
        // The Fedora family goes by `dnf` where it is and `yum` where it is not.
        let fedora = tools_for(&Distro::Fedora, false, false);
        assert!(fedora.contains(&"dnf") && fedora.contains(&"yum"));
        assert!(!fedora.contains(&"rpm-ostree"));
        assert!(tools_for(&Distro::Fedora, true, false).contains(&"rpm-ostree"));
        // Nix next to another distribution brings its own.
        assert!(!tools_for(&Distro::Arch, false, false).contains(&"nix-collect-garbage"));
        assert!(tools_for(&Distro::Arch, false, true).contains(&"nix-collect-garbage"));
    }

    /// Every tool any machine can have listed.
    fn every_listed_tool() -> BTreeSet<&'static str> {
        let mut all = BTreeSet::new();
        for distro in [
            Distro::Arch,
            Distro::Debian,
            Distro::Fedora,
            Distro::Suse,
            Distro::Nix,
            Distro::Void,
            Distro::Alpine,
            Distro::Gentoo,
            Distro::Solus,
            Distro::Clear,
            Distro::Unknown,
        ] {
            for ostree in [false, true] {
                for nix in [false, true] {
                    all.extend(tools_for(&distro, ostree, nix));
                }
            }
        }
        all
    }

    #[test]
    fn test_every_tool_the_cleaning_starts_is_in_the_report() {
        // The report is only of use if it lists what a run starts. The names are
        // read from the calls that start a tool, so a tool added to `clean.rs`
        // without a line here fails this test, and so does a line that nothing
        // starts any more.
        const LAUNCHERS: &[&str] = &[
            "sudo",
            "sudo_quiet",
            "sudo_quiet_with_input",
            "run",
            "run_user",
            "run_quiet",
            "run_user_quiet",
            "capture",
            "capture_trusted",
            "capture_checked",
            "list_trusted",
            "which",
            "which_trusted",
        ];
        // Part of every system, and not what a person would look for.
        const NOT_LISTED: &[&str] = &["rm", "find"];
        // Started by the privilege code and not by the cleaning.
        const STARTED_ELSEWHERE: &[&str] = &["sudo", "doas"];

        let source = include_str!("clean.rs");
        let code = source.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
        let mut started = BTreeSet::new();
        for line in code.lines().filter(|l| !l.trim_start().starts_with("//")) {
            for launcher in LAUNCHERS {
                let call = format!("{launcher}(\"");
                for (at, _) in line.match_indices(&call) {
                    if line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let name = line[at + call.len()..].split('"').next().unwrap();
                    started.insert(name.to_string());
                }
            }
        }
        // A scan that finds next to nothing would pass for the wrong reason.
        assert!(started.len() >= 15, "found only {started:?}");

        let listed = every_listed_tool();
        for name in &started {
            assert!(
                listed.contains(name.as_str()) || NOT_LISTED.contains(&name.as_str()),
                "clean.rs starts {name}, which the report does not list: add it to tools_for"
            );
        }
        for name in listed {
            assert!(
                STARTED_ELSEWHERE.contains(&name) || code.contains(&format!("\"{name}\"")),
                "the report lists {name}, which clean.rs does not start"
            );
        }
    }

    #[test]
    fn test_every_variable_that_moves_a_cache_is_one_the_resolvers_read() {
        // The list in `dev.rs` is what the report says is set, so it has to name
        // what the resolvers read. Each name is there once as an entry of the
        // list, and has to be somewhere else in the production code as well.
        let source = include_str!("dev.rs");
        let code = source.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
        for name in dev::MOVABLE_CACHES {
            let quoted = format!("\"{name}\"");
            let mentions = code
                .lines()
                .filter(|line| !line.trim_start().starts_with("//") && line.contains(&quoted))
                .count();
            assert!(
                mentions >= 2,
                "{name} is in MOVABLE_CACHES and no resolver in dev.rs reads it"
            );
        }
    }

    // ── This machine ──

    #[test]
    fn test_this_machine_can_be_described() {
        let sys = SystemInfo::detect();
        let f = gather(&sys, &[], &[]);
        assert_eq!(f.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(f.as_root, utils::is_root());
        assert!(f.tools.iter().any(|t| t.name == "journalctl"));
        let said = text(&f);
        assert!(said.contains("OxiClean"), "{said}");
        assert_eq!(parsed(&f)["schema"], 1);
        // Paste-safe: the home directory never appears in full.
        if let Some(home) = utils::home_dir().filter(|h| h.trim_end_matches('/').len() > 1) {
            let home = home.trim_end_matches('/').to_string();
            assert!(!said.contains(&format!("{home}/")), "{said}");
            assert!(!json(&f, 1).contains(&format!("{home}/")));
        }
    }
}
