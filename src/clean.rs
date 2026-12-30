use colored::Colorize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::FileType;
use std::io::IsTerminal;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::apps;
use crate::detect::{AurHelper, Distro, Privilege};
use crate::keep;
use crate::mounts::Mounts;
use crate::roots;
use crate::running;
use crate::skip;
use crate::utils;

// Which helper commands are allowed to print their own output.
//
// Default is `utils::*_quiet`: cache-clearing commands emit several lines each
// and on a full `--all` run there was more foreign output than ours, which
// buried the section results. Those are captured (and their stderr replayed if
// they fail). `--verbose` turns capturing off globally.
//
// Three kinds of command stay on the plain `utils::run`/`utils::sudo`, because
// hiding them would cost the user something real rather than just noise:
//
//   1. Package *removal* (`pacman -Rn`, `apt-get autoremove`, `emerge
//      --depclean`, ...) — destructive and slow. On a btrfs system with
//      snapper hooks this takes tens of seconds; silence would read as a hang.
//   2. Nix garbage collection — routinely runs for minutes.
//   3. `fstrim --verbose` — its output *is* the result. We have no
//      oxiclean-generated line that carries the same information.
//
// The line is: we hide chatter, never results or progress.

/// What a step has to say for itself, decided apart from the printing so the
/// decision can be tested without running a package manager.
///
/// The rule it serves: a success line is printed for work that happened. A step
/// whose command failed says so with [`Verdict::Failed`], and that is also what
/// makes the run end with a failing exit status.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// It did what was asked.
    Done(String),
    /// Nothing to do, or left alone on purpose.
    Skipped(String),
    /// It did not do what was asked.
    Failed(String),
}

fn done(msg: &str) -> Verdict {
    Verdict::Done(msg.to_string())
}

fn skipped(msg: &str) -> Verdict {
    Verdict::Skipped(msg.to_string())
}

fn failed(msg: &str) -> Verdict {
    Verdict::Failed(msg.to_string())
}

/// Print the verdicts in order.
fn say(verdicts: Vec<Verdict>) {
    for verdict in verdicts {
        match verdict {
            Verdict::Done(msg) => utils::success(&msg),
            Verdict::Skipped(msg) => utils::skip(&msg),
            Verdict::Failed(msg) => utils::error(&msg),
        }
    }
}

/// Remove partial-download leftovers from interrupted `pacman -Syu` runs.
///
/// Modern pacman (6.1+) downloads packages in a sandbox under the dedicated
/// `alpm` user, so an interrupted run (Ctrl-C, lost network, power loss)
/// leaves behind a *directory* like `/var/cache/pacman/pkg/download-XXXXXX`,
/// owned by `alpm` and mode `0700`. Older pacman left `.part`-style files
/// instead. Either way, `pacman -Sc` / `<helper> -Sc` later trip over the
/// leftover and print `error: could not open file ... Error reading fd 7`
/// for each one. We remove them quietly first.
///
/// The parent dir is world-readable, so we enumerate names as the invoking
/// user; the leftovers themselves are root/`alpm`-owned, so the delete goes
/// through `sudo rm -rf` (which handles both files and non-empty dirs).
/// See https://forum.endeavouros.com/t/error-cleaning-package-cache/73965
fn cleanup_pacman_partial_downloads() {
    // A download that is under way looks like one left behind.
    if !pacman_is_idle(Path::new("/var/lib/pacman/db.lck")) {
        return;
    }
    let leftovers = find_partial_downloads(Path::new("/var/cache/pacman/pkg"));
    if leftovers.is_empty() {
        return;
    }
    let paths: Vec<String> = leftovers
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let mut args: Vec<&str> = vec!["-rf"];
    args.extend(paths.iter().map(|s| s.as_str()));
    // A tidy-up for the commands that follow, not a step with a result of its
    // own: if it fails they trip over the leftovers and say so themselves.
    if !utils::sudo_quiet("rm", &args) {
        utils::warning("Could not remove pacman's partial downloads first");
    }
}

/// Whether nothing holds pacman's database: its lock file is known not to be
/// there.
fn pacman_is_idle(lock: &Path) -> bool {
    std::fs::symlink_metadata(lock).is_err_and(|why| why.kind() == std::io::ErrorKind::NotFound)
}

/// True if `name` is a pacman partial-download leftover that is always safe to
/// delete. Real cached packages always end in `.pkg.tar.*`; the sandboxed
/// downloader's leftovers never do — they are `download-` followed by a random
/// suffix (a directory on pacman 6.1+, a file on older versions).
fn is_partial_download(name: &str) -> bool {
    name.starts_with("download-") && !name.contains(".pkg.tar")
}

/// Enumerate partial-download leftovers (files *or* directories) directly under
/// `cache_dir`. Reads entry names only — never descends — so it works even when
/// the leftovers are mode `0700` and owned by another user.
fn find_partial_downloads(cache_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(cache_dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if is_partial_download(name) {
                    out.push(entry.path());
                }
            }
        }
    }
    out
}

/// Decide whether a destructive "deep" operation should run.
///
/// * `deep == true`  → always run (user explicitly opted in)
/// * `deep == false && yes == true` → skip silently (non-interactive run)
/// * otherwise → ask the user
///
/// Pub-crate visibility so it can be unit-tested.
pub(crate) fn should_deep(deep: bool, yes: bool, prompt: &str) -> bool {
    if deep {
        return true;
    }
    if yes {
        return false;
    }
    utils::confirm(prompt)
}

// ══════════════════════════════════════════════════
//  Gentoo build-tmp cleanup (used by pkg_cache Gentoo arm)
// ══════════════════════════════════════════════════

/// Parse `PORTAGE_TMPDIR` out of make.conf content. Portage builds under
/// `$PORTAGE_TMPDIR/portage`, defaulting to `/var/tmp` when unset (so the build
/// tree is `/var/tmp/portage`). Pure — no I/O — so the parsing is unit-tested.
/// Returns the *tmpdir* value (not the `/portage` subdir); the caller appends
/// `portage`. Later assignments win, matching shell/make semantics.
fn parse_portage_tmpdir(make_conf: &str) -> Option<String> {
    parse_make_conf_var(make_conf, "PORTAGE_TMPDIR")
}

/// Resolve the portage build-tmp directory: `$PORTAGE_TMPDIR/portage`, honouring
/// make.conf and falling back to the `/var/tmp` default. The returned path is
/// *always* validated to end in `/portage` by the caller before any deletion.
fn portage_build_dir() -> PathBuf {
    let make_conf = std::fs::read_to_string("/etc/portage/make.conf").unwrap_or_default();
    let base = parse_portage_tmpdir(&make_conf).unwrap_or_else(|| "/var/tmp".to_string());
    PathBuf::from(base).join("portage")
}

/// Final safety gate before deleting anything under the portage build tree:
/// the resolved path must be `<real-dir>/portage` — it must end in a `portage`
/// component AND be nested at least one directory below root. A malformed
/// `PORTAGE_TMPDIR` (empty, or `/`) would otherwise expand to `/portage`; we
/// reject that so an aim at a bare top-level dir can never slip through.
fn portage_dir_is_safe(dir: &Path) -> bool {
    dir.file_name().map(|n| n == "portage").unwrap_or(false) && dir.components().count() >= 3
}

/// `dir` with its links resolved, provided `owner` made every one of them; else
/// the first link that somebody else made. `/var/tmp` is open to every user:
/// where there is no `portage` in it, anyone can put a link there, and root
/// would empty whatever it names.
fn through_links_of(dir: &Path, owner: u32) -> Result<PathBuf, PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let parts = |path: &Path| -> Vec<std::ffi::OsString> {
        let parts = path.components().rev();
        parts.map(|c| c.as_os_str().to_os_string()).collect()
    };
    let mut todo = parts(dir);
    let mut done = PathBuf::new();
    let mut links = 0;
    while let Some(part) = todo.pop() {
        if part == ".." {
            // What is above is resolved already, so this is its real parent.
            done.pop();
            continue;
        }
        let next = done.join(&part);
        match std::fs::symlink_metadata(&next) {
            Ok(md) if md.is_symlink() => {
                // 40 is where the kernel gives up on a chain of links.
                links += 1;
                if md.uid() != owner || links > 40 {
                    return Err(next);
                }
                let target = std::fs::read_link(&next).map_err(|_| next.clone())?;
                todo.extend(parts(&target));
            }
            _ => done = next,
        }
    }
    Ok(done)
}

/// What is known about `emerge` builds in progress.
#[derive(Debug, PartialEq, Eq)]
enum Builds {
    /// A process whose command line mentions emerge exists.
    Running,
    /// Root looked, and there is none.
    Idle,
    /// The question went unanswered. The words say how, for the person to read.
    Unknown(String),
}

/// What `pgrep -f` is given to look for: `emerge`, spelled so that the pattern
/// does not match the command line it is part of. `pgrep` leaves out only
/// itself; a shell, `sudo` or `doas` that runs it carries the pattern in their own
/// command line, and with a plain `emerge` every check made through them found
/// a build, namely theirs.
///
/// Deliberately wide: any command line that mentions emerge counts, an editor
/// open on its log included. Too many matches only leave a tree alone.
const EMERGE_PATTERN: &str = "[e]merge";

/// Whether an `emerge` is running, as root says. Deleting `/var/tmp/portage`
/// under a running build corrupts it, so the sweep stands on this answer, and
/// the tree counts as idle only when it was *told* so ([`look_for`]).
///
/// Root is asked, not the user we run as. With `/proc` mounted `hidepid=1`, `2`
/// or `4`, a `pgrep` run by an ordinary user cannot see another user's
/// processes, and emerge runs as root: it prints `0` and exits 1, which is the
/// very answer for "nothing is running" (reproduced in a container). Root sees
/// every process, whatever hides them from us. The helper asked is the one the
/// sweep deletes with, so nothing is requested that the deletion does not need.
///
/// `pgrep` and the helper are resolved through the trusted directories, not
/// `$PATH`: a shadowed `pgrep` that exits 1 would report "no build running" and
/// hand this guard to whoever planted it. One that cannot be vouched for is no
/// answer, and no answer is not "idle".
fn emerge_builds(privilege: Privilege) -> Builds {
    look_for(privilege, EMERGE_PATTERN)
}

/// Ask `privilege` whether a process whose command line matches `pattern` exists.
///
/// `-c` makes pgrep *say* how many there are, `0` included, and that is what
/// lets "none" be an answer. The exit status cannot be one on its own: 1 is
/// also what `sudo` exits with when it refuses, and what a pgrep that does not
/// know `-c` (busybox's) exits with for the option.
fn look_for(privilege: Privilege, pattern: &str) -> Builds {
    builds_from(utils::elevate_capture(
        privilege,
        "pgrep",
        &["-c", "-f", pattern],
    ))
}

/// What a finished `pgrep -c` means for "is a build running?".
///
/// Two things are an answer: a count above 0 with status 0 (it found some), and
/// a printed `0` with status 1 (it looked, and found none). Everything else is
/// no answer: status 2 and 3 are pgrep's own errors (a bad pattern, no `/proc`),
/// and a refused `sudo`, a signal and a count that makes no sense leave nothing
/// to go on. No answer is treated like a build under way, never like an idle
/// tree.
fn builds_from(answer: Option<utils::Captured>) -> Builds {
    let Some(answer) = answer else {
        return Builds::Unknown("pgrep could not be run".to_string());
    };
    match (answer.code, answer.stdout.trim().parse::<u64>()) {
        (Some(0), Ok(found)) if found > 0 => Builds::Running,
        (Some(1), Ok(0)) => Builds::Idle,
        (code, _) => Builds::Unknown(unanswered(code, &answer.stdout, &answer.stderr)),
    }
}

/// What pgrep did when it gave no answer, as one line: how it ended, what it
/// printed, and the last thing it complained about. The last, because what
/// comes first is often not the complaint: `sudo` opens with its lecture, and
/// closes with why it refused.
fn unanswered(code: Option<i32>, stdout: &str, stderr: &str) -> String {
    let status = match code {
        Some(code) => format!("status {code}"),
        None => "ended by a signal".to_string(),
    };
    let printed = match stdout.trim() {
        "" => "nothing printed".to_string(),
        text => format!("printed {text:?}"),
    };
    let complaint = match stderr.lines().map(str::trim).rev().find(|l| !l.is_empty()) {
        Some(line) => format!("; {line}"),
        None => String::new(),
    };
    format!("pgrep: {status}, {printed}{complaint}")
}

/// Remove failed-build leftovers under the portage build tree. These are the
/// half-unpacked/half-compiled remnants of interrupted or failed `emerge` runs
/// — pure garbage that portage does not reuse. We only ever delete the
/// *contents*, never the `portage` dir itself, and only after four guards pass:
/// the dir exists, root says no emerge is running, the path resolves under a
/// real tmpdir, and it ends in `/portage`.
fn clean_portage_tmp(dry_run: bool) -> u64 {
    clear_build_leftovers(
        &roots::Context::from_env(),
        &Unseen {
            closed: &utils::hides_from_us,
            held: &utils::size_as_root,
        },
        &portage_build_dir(),
        dry_run,
        &|| emerge_builds(utils::current_privilege()),
        &|dir| utils::sudo_sweep_resolved(dir, utils::Sweep::Contents),
    )
}

/// How a directory that its owner keeps closed is looked into before `sudo`
/// empties it: whether it is closed to us, and what root finds in it.
struct Unseen<'a> {
    closed: &'a dyn Fn(&Path) -> bool,
    held: &'a dyn Fn(&str) -> Option<u64>,
}

/// What a sweep came to: whether it went well, and what it freed where that can
/// be told.
struct Swept {
    removed: bool,
    freed: Option<u64>,
}

/// Empty `dir` with `remove`, or `None` when there is no file in it. Where part
/// of it is `closed` to us, what can be seen is not what is there, and `held`
/// asks root instead.
fn sweep_measured(
    dir: &Path,
    closed: bool,
    held: &dyn Fn(&str) -> Option<u64>,
    remove: &dyn Fn(&str) -> bool,
) -> Option<Swept> {
    let target = dir.to_string_lossy().into_owned();
    let measure = || {
        if closed {
            held(&target)
        } else {
            Some(utils::dir_size(dir))
        }
    };
    let before = measure();
    if before == Some(0) {
        return None;
    }
    let removed = remove(&target);
    let freed = before.and_then(|b| measure().map(|a| b.saturating_sub(a)));
    Some(Swept { removed, freed })
}

/// The sweep behind [`clean_portage_tmp`], with what it asks of the machine
/// handed in — the places that are off limits, whether a build is running, and
/// the removal — so that a test can answer for them.
fn clear_build_leftovers(
    ctx: &roots::Context,
    unseen: &Unseen,
    build_dir: &Path,
    dry_run: bool,
    builds: &dyn Fn() -> Builds,
    remove: &dyn Fn(&str) -> bool,
) -> u64 {
    if !portage_dir_is_safe(build_dir) {
        return 0;
    }
    let real = match through_links_of(build_dir, 0) {
        Ok(real) => real,
        Err(link) => {
            utils::error(&format!(
                "Not cleaning {} — {} is a link that root did not make",
                build_dir.display(),
                link.display()
            ));
            return 0;
        }
    };
    // `make.conf` says where this is, and it is emptied as root: `/etc`, or a
    // link into it, is not a build tree.
    let vetted = match roots::vet(ctx, &real, roots::Source::System) {
        Ok(vetted) => vetted,
        Err(roots::Reject::Missing) => return 0,
        Err(roots::Reject::Unsafe(why)) => {
            utils::error(&format!("Not cleaning {} — {why}", build_dir.display()));
            return 0;
        }
    };
    // A link put there since it was resolved would lead somewhere else.
    if vetted.path != real {
        utils::error(&format!(
            "Not cleaning {} — it changed while it was looked at",
            build_dir.display()
        ));
        return 0;
    }
    let build_dir = vetted.path.as_path();
    // Before anyone is asked anything: an empty tree needs no answer, and a
    // machine that cannot give one should not complain about a tree with
    // nothing in it.
    let size = utils::dir_size(build_dir);
    // Portage keeps each build closed to others, so a run as an ordinary user
    // sees next to nothing in it. That is not an empty tree.
    let closed = (unseen.closed)(build_dir);
    if size == 0 && !closed {
        return 0;
    }
    if dry_run {
        let size = if closed {
            "size unknown without root".to_string()
        } else {
            utils::format_size(size)
        };
        // Not asked either: a dry run needs no privileges.
        utils::info(&format!(
            "[DRY RUN] Would clear failed-build leftovers in {} ({}), unless emerge is running",
            build_dir.display(),
            size
        ));
        return 0;
    }
    match builds() {
        Builds::Idle => {}
        Builds::Running => {
            utils::skip(
                "emerge seems to be running (`pgrep -af emerge` shows what matched) — leaving build tmp untouched",
            );
            return 0;
        }
        Builds::Unknown(why) => {
            utils::warning(&format!(
                "Cannot tell whether emerge is running ({why}) — leaving {} untouched",
                build_dir.display()
            ));
            return 0;
        }
    }

    if !vetted.unchanged() {
        utils::error(&format!(
            "Not cleaning {} — it changed after it was checked",
            build_dir.display()
        ));
        return 0;
    }

    // The contents are root-owned (built via sudo emerge), so delete through
    // sudo. The `portage` dir itself stays, and so does a file system mounted
    // inside it, which is not emptied but turns the sweep down (see
    // `utils::sudo_sweep`). What was freed is what is gone afterwards: a `find`
    // that failed may have removed some of it, and a build started meanwhile
    // adds to it.
    let Some(swept) = sweep_measured(build_dir, closed, unseen.held, remove) else {
        return 0;
    };
    if !swept.removed {
        utils::error(&format!("Could not clear {}", build_dir.display()));
    } else if let Some(freed) = swept.freed {
        utils::success(&format!(
            "Cleared portage build leftovers ({})",
            utils::format_size(freed).green()
        ));
    } else {
        utils::success("Cleared portage build leftovers");
    }
    swept.freed.unwrap_or(0)
}

/// Resolve the package-cache directory to measure on Fedora/RHEL. dnf5 keeps
/// its cache under `/var/cache/libdnf5`; dnf4 and yum use `/var/cache/dnf` and
/// `/var/cache/yum`. `dnf clean all` cleans whichever backend is active, so we
/// measure the one that actually holds data.
fn fedora_cache_dir() -> PathBuf {
    resolve_fedora_cache_dir(
        Path::new("/var/cache/libdnf5").is_dir(),
        utils::which_trusted("dnf"),
    )
}

/// Pure path-selection logic, split out from [`fedora_cache_dir`] so it can be
/// tested without touching the filesystem. Prefer the libdnf5 dir when present,
/// then the dnf4 dir, then yum. We pick a single active dir rather than summing
/// them so a stale sibling left over from a dnf4→dnf5 migration can't be
/// double-counted into the freed total.
fn resolve_fedora_cache_dir(libdnf5_exists: bool, has_dnf: bool) -> PathBuf {
    if libdnf5_exists {
        PathBuf::from("/var/cache/libdnf5")
    } else if has_dnf {
        PathBuf::from("/var/cache/dnf")
    } else {
        PathBuf::from("/var/cache/yum")
    }
}

/// Resolve Gentoo's `DISTDIR` — where portage stores downloaded source
/// archives. `eclean distfiles` reads this from the live portage config, so
/// hard-coding the default would measure the wrong tree on any system that
/// overrides it (and Funtoo defaults it to `/var/cache/portage/distfiles`).
///
/// Asks `portageq` first because that is portage's own answer, then falls back
/// to parsing make.conf, then to the modern default. The old pre-2.3.8 default
/// was `/usr/portage/distfiles`, so we accept that only if it actually exists.
fn gentoo_distdir() -> PathBuf {
    let asked = utils::capture_trusted("portageq", &["distdir"]);
    let make_conf = std::fs::read_to_string("/etc/portage/make.conf").unwrap_or_default();
    resolve_distdir(
        asked.as_deref(),
        &make_conf,
        Path::new("/usr/portage/distfiles").is_dir(),
        Path::new("/var/cache/distfiles").is_dir(),
    )
}

/// The choice behind [`gentoo_distdir`], with what the machine says handed in:
/// what `portageq distdir` printed (`None` if it could not be run), the content
/// of make.conf, and whether the old and the new default directory exist.
fn resolve_distdir(
    portageq: Option<&str>,
    make_conf: &str,
    legacy_exists: bool,
    modern_exists: bool,
) -> PathBuf {
    if let Some(out) = portageq {
        let trimmed = out.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(dir) = parse_make_conf_var(make_conf, "DISTDIR") {
        return PathBuf::from(dir);
    }
    if legacy_exists && !modern_exists {
        return PathBuf::from("/usr/portage/distfiles");
    }
    PathBuf::from("/var/cache/distfiles")
}

/// Read a `KEY=value` assignment out of make.conf content. Later assignments
/// win, matching shell/make semantics; comments and empty values are ignored.
/// Pure — no I/O — so it is unit-tested.
fn parse_make_conf_var(make_conf: &str, key: &str) -> Option<String> {
    let prefix = format!("{}=", key);
    let mut found: Option<String> = None;
    for line in make_conf.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix(&prefix) {
            let val = rest.trim().trim_matches('"').trim_matches('\'');
            if !val.is_empty() {
                found = Some(val.to_string());
            }
        }
    }
    found
}

/// The question put to a person before every file in DISTDIR goes.
fn distfiles_question(dir: &Path) -> String {
    format!(
        "Without eclean it is all or nothing: remove EVERY file in {}? (they \
         download again, but not what was fetched by hand) [y/N]:",
        dir.display()
    )
}

/// Gentoo's distfiles when there is no `eclean`: they all go, or none do.
///
/// `eclean distfiles` keeps whatever an ebuild in the tree still wants, and
/// `--fetch-restricted` what was downloaded by hand. Without it nothing tells
/// the obsolete from the rest, and what is left is to empty DISTDIR. That costs a
/// download for every file in it and loses the ones a `RESTRICT=fetch` package
/// needs, which its user put there by hand. Like the Alpine cache purge, which
/// costs a download too, it takes `--deep` or an answer: `may` is asked about
/// the directory that would be emptied.
///
/// That directory is emptied as root, and portage reads DISTDIR from the
/// environment before it reads make.conf (make.conf(5)), so it goes through
/// [`roots::check`] as a root the environment can name does, and is looked at by
/// its real path from there on. `sweep` empties it.
fn distfiles_without_eclean(
    ctx: &roots::Context,
    distdir: &Path,
    may: impl FnOnce(&Path) -> bool,
    sweep: impl FnOnce(&str) -> bool,
) -> Vec<Verdict> {
    use roots::{Reject, Source};

    let vetted = match roots::vet(ctx, distdir, Source::System) {
        Ok(vetted) => vetted,
        Err(Reject::Missing) => {
            return vec![skipped(&format!(
                "No distfiles directory ({}) — nothing to clean",
                distdir.display()
            ))];
        }
        Err(Reject::Unsafe(why)) => {
            return vec![failed(&format!(
                "Refusing to clean DISTDIR {} — {why}",
                distdir.display()
            ))];
        }
    };
    let dir = vetted.path.as_path();
    if !may(dir) {
        return vec![skipped(&format!(
            "Distfiles in {} left alone — without eclean they could only all go, which --deep does",
            dir.display()
        ))];
    }
    // The question waits as long as the person likes. What goes is the directory
    // that was looked at, and not whatever the name leads to by now.
    if !vetted.unchanged() {
        return vec![failed(&format!(
            "{} is no longer the directory that was checked, so it was left alone",
            dir.display()
        ))];
    }
    // The directory is handed over as text, which a name need not be.
    let Some(path) = dir.to_str() else {
        return vec![failed(&format!(
            "Cannot clear {}: its name is not text",
            dir.display()
        ))];
    };
    if sweep(path) {
        vec![done(&format!("Distfiles cleared ({path})"))]
    } else {
        vec![failed(&format!("Could not clear {path}"))]
    }
}

fn pkg_cache_dir(distro: &Distro) -> Option<PathBuf> {
    match distro {
        Distro::Arch => Some(PathBuf::from("/var/cache/pacman/pkg")),
        Distro::Debian => Some(PathBuf::from("/var/cache/apt/archives")),
        Distro::Fedora => Some(fedora_cache_dir()),
        // `zypper clean --all` clears the whole cache — downloaded packages
        // (`packages/`) *and* repository metadata (`raw/`, `solv/`). Measuring
        // only `packages/` under-reported the freed total by whatever the
        // metadata weighed, which on a refreshed Tumbleweed is ~65 MB of ~147 MB.
        Distro::Suse => Some(PathBuf::from("/var/cache/zypp")),
        Distro::Void => Some(PathBuf::from("/var/cache/xbps")),
        Distro::Alpine => Some(PathBuf::from("/var/cache/apk")),
        Distro::Gentoo => Some(gentoo_distdir()),
        // `eopkg delete-cache` clears the downloaded packages (`packages/`),
        // the source archives (`archives/`) and the db `.cache` files that sit
        // beside them, so measuring only `packages/` under-reports the total
        // the same way the openSUSE path did.
        // https://github.com/solus-project/package-management/blob/master/man/eopkg.1.md
        Distro::Solus => Some(PathBuf::from("/var/cache/eopkg")),
        _ => None,
    }
}

// ══════════════════════════════════════════════════
//  Expensive-cache protection (used by user_cache)
// ══════════════════════════════════════════════════

// Caches under the user cache dir that a blanket `--cache`/`--all` wipe must
// never touch. Split into three kinds because they're reported differently:
//
//   * `PROTECTED_MODEL_DIRS` — model weights. Protected **silently**: they are
//     never cleaned by `--cache` *or* `--dev`, so mentioning them (let alone
//     hinting "clean with --dev") would be a false promise. Just kept, quietly.
//   * `PROTECTED_STATE_DIRS` — application data stored in the cache dir that is
//     not a cache: an IDE's Local History, an editor's swap files, chat and
//     shell histories, uploads still pending. Kept **silently**, like the
//     models: nothing else removes them, so a hint would point nowhere.
//   * `PROTECTED_DEV_DIRS` — dev-tool caches that `--dev` owns and cleans with
//     the correct per-tool command. When one of these is present we skip it
//     here and print a single hint pointing the user at `--dev`, unless `--dev`
//     runs in the same command or the tool is left out of `--dev` (`--skip`,
//     `OXICLEAN_SKIP`): the hint would lead nowhere.
//
// All three lists together are what `partition_cache_entries` protects from
// deletion; only the dev list drives the printed hint. An entry that is on none
// of them is still kept when it holds a browser profile (`set_aside_profiles`).

/// Model-weight caches: multi-GB downloads a user grabbed on purpose (nobody
/// clears a 40 GB model as routine cleanup). Not "leftovers", and not something
/// `--dev` touches either — so `--cache` keeps them silently.
const PROTECTED_MODEL_DIRS: &[&str] = &[
    "huggingface",
    "torch",
    "whisper",
    "clip",
    "gpt4all",
    "llama.cpp",
    "modelscope",
    "kagglehub",
    // Speech Note keeps the models it downloads in `net.mkiol/dsnote`, in
    // `~/.cache` or in the cache of its flatpak.
    "net.mkiol",
];

/// Application data kept in the cache dir that is not a cache. Deleting a cache
/// costs a re-download; deleting these loses work. Top-level names, spelled as
/// the applications create them.
///
/// * `JetBrains`: the system directory of the JetBrains IDEs. Besides indexes
///   and caches it holds Local History, the edit record that rolls a file back
///   without a commit.
/// * `Google`: Android Studio's system directory (`Google/AndroidStudio<version>`),
///   built on the same platform.
/// * `vim`: Vim's swap, undo and backup files. Arch's `vim-runtime` points
///   `directory`, `undodir` and `backupdir` at `vim/swap`, `vim/undo` and
///   `vim/backup` here, and the swap file is how unsaved edits come back after
///   a crash.
/// * `lm-studio`: LM Studio's chats and downloaded models.
/// * `spotify`: the songs saved for offline listening.
/// * `zsh`: the shell history, where `HISTFILE` is set to `zsh/history`.
/// * `cliphist`, `greenclip.history`: clipboard history.
/// * `sessions`: the desktop sessions Xfce saved.
/// * `obexd`: files received over Bluetooth.
/// * `rclone`, `onedriver`: files written to a mounted drive that may not have
///   been uploaded yet.
/// * `rbw`: the local copy of a Bitwarden vault and its access token.
/// * `keepassxc`: the list of recent databases and key files.
/// * `ms-playwright-mcp`, `chrome-devtools-mcp`: browser profiles with their
///   sign-ins.
///
/// `--dev` doesn't clean them either, so like the models they are kept silently.
const PROTECTED_STATE_DIRS: &[&str] = &[
    "JetBrains",
    "Google",
    "vim",
    "lm-studio",
    "spotify",
    "zsh",
    "cliphist",
    "greenclip.history",
    "sessions",
    "obexd",
    "rclone",
    "onedriver",
    "rbw",
    "keepassxc",
    "ms-playwright-mcp",
    "chrome-devtools-mcp",
];

/// Dev-tool caches that live under `~/.cache` but are owned by `--dev`. Wiping
/// them from `--cache` would contradict `--dev`'s per-tool handling, so they're
/// spared here and their presence prints a "use --dev" hint.
const PROTECTED_DEV_DIRS: &[&str] = &["uv", "pip", "pipenv", "pypoetry", "deno", "ccache", "yarn"];

/// Every top-level name protected from a `--cache` wipe (models, application
/// state and dev caches).
fn all_protected_dirs() -> Vec<&'static str> {
    PROTECTED_MODEL_DIRS
        .iter()
        .chain(PROTECTED_STATE_DIRS.iter())
        .chain(PROTECTED_DEV_DIRS.iter())
        .copied()
        .collect()
}

/// Whether `--cache` spares the top-level entry `name` without being told to.
pub(crate) fn is_spared_anyway(name: &str) -> bool {
    all_protected_dirs().contains(&name)
}

/// The tool of `--dev` that cleans the top-level entry `name`, if that is why
/// `--cache` spares it, under the name that `--skip` knows the tool by.
pub(crate) fn left_to_dev(name: &str) -> Option<&'static str> {
    let dir = PROTECTED_DEV_DIRS.iter().find(|dir| **dir == name)?;
    // Poetry keeps its cache in `pypoetry`; the other tools are named for theirs.
    Some(if *dir == "pypoetry" { "poetry" } else { *dir })
}

/// Where the user's cache lives, and whether it may be emptied.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CacheBase {
    /// `~/.cache`, or an `XDG_CACHE_HOME` that names the same directory.
    Standard(PathBuf),
    /// A cache the user moved with `XDG_CACHE_HOME`.
    Relocated(PathBuf),
    /// Where the cache would be, but there is no such directory.
    Absent(PathBuf),
    /// Resolves somewhere that must not be emptied. Carries the whole reason,
    /// starting with what was refused.
    Refused(String),
    /// Neither a usable `$HOME` nor an `XDG_CACHE_HOME`.
    Unknown,
}

/// Resolve the user cache directory, honouring `XDG_CACHE_HOME` (the spec-
/// correct override) and falling back to `~/.cache`.
///
/// The directory is the one `user_cache` empties wholesale, so a wrong value
/// here costs far more than a cache: `XDG_CACHE_HOME=$HOME` used to mean
/// "delete everything in the home directory". Every answer goes through
/// [`roots::check`] first.
pub(crate) fn user_cache_base() -> CacheBase {
    let home = utils::home_dir();
    cache_base_from(
        &roots::Context::from_env(),
        home.as_deref().map(Path::new),
        std::env::var_os("XDG_CACHE_HOME").as_deref(),
    )
}

/// [`user_cache_base`] with the environment passed in, so tests can supply
/// theirs.
fn cache_base_from(ctx: &roots::Context, home: Option<&Path>, xdg: Option<&OsStr>) -> CacheBase {
    use roots::{Reject, Source};

    let standard = home.map(|h| h.join(".cache"));
    // The XDG spec: a relative path is invalid and must be ignored. Empty counts
    // as unset. See `ignored_xdg` for the note the user gets about it.
    let relocated = xdg
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());

    if let Some(path) = relocated {
        // Pointing the variable at the default place relocates nothing, and
        // must not be held to the stricter rules for a root of unknown origin.
        let default_real = standard
            .as_deref()
            .and_then(|s| std::fs::canonicalize(s).ok());
        let is_default =
            default_real.is_some() && default_real == std::fs::canonicalize(&path).ok();
        let source = if is_default {
            Source::Home
        } else {
            Source::Env
        };
        return match roots::check(ctx, &path, source) {
            Ok(_) if is_default => CacheBase::Standard(path),
            Ok(_) => CacheBase::Relocated(path),
            Err(Reject::Missing) => CacheBase::Absent(path),
            Err(Reject::Unsafe(why)) => {
                CacheBase::Refused(format!("XDG_CACHE_HOME={} — {why}", path.display()))
            }
        };
    }

    match standard {
        None => CacheBase::Unknown,
        Some(path) => match roots::check(ctx, &path, Source::Home) {
            Ok(_) => CacheBase::Standard(path),
            Err(Reject::Missing) => CacheBase::Absent(path),
            Err(Reject::Unsafe(why)) => CacheBase::Refused(format!("{} — {why}", path.display())),
        },
    }
}

/// The value of `XDG_CACHE_HOME` when it is set to something the spec says to
/// ignore (a relative path), so the user is told rather than left wondering why
/// their setting did nothing.
pub(crate) fn ignored_xdg(xdg: Option<&OsStr>) -> Option<String> {
    let value = xdg.filter(|v| !v.is_empty() && !Path::new(v).is_absolute())?;
    Some(value.to_string_lossy().into_owned())
}

/// The set of top-level entry names to protect inside `cache_base`: the static
/// list, the cache dirs of any AUR helper the AUR section is going to clean,
/// plus HuggingFace's location if it's been redirected *inside* the cache base
/// via `HF_HOME`/`HF_HUB_CACHE` (so a non-default model dir is still spared).
/// A relocation outside the cache base needs no entry — user_cache only ever
/// touches things under the cache base to begin with.
///
/// AUR helper cache dirs are held back for two different reasons, deliberately
/// kept apart:
///
/// * A **hand-pruned** helper (`clean: None`) keeps *state* inside its cache
///   dir. aura's `snapshots/` are user-saved restore points that `-B` restores
///   from, and `hashes/` is its build bookkeeping. A wholesale wipe of
///   `~/.cache/aura` destroys both, so that dir is held back **unconditionally**
///   — even when the AUR section is not running, because "clean less" beats
///   "delete the user's restore points".
/// * Every **command-driven** helper is merely *deferred*: its own `-Sc` cleans
///   the same dir, so we skip it here only when the AUR section will actually
///   run. Under `--cache` alone (or `--all --skip aur`) nothing else would touch
///   it, so it is cleaned here as before — deferring never means "nobody cleans
///   it".
fn protected_cache_names(
    cache_base: &Path,
    helpers: &[AurHelper],
    aur_running: bool,
) -> Vec<String> {
    let moved: Vec<String> = ["HF_HOME", "HF_HUB_CACHE"]
        .into_iter()
        .filter_map(|var| std::env::var(var).ok())
        .collect();
    protected_names(cache_base, helpers, aur_running, &moved)
}

/// [`protected_cache_names`] with the values of `HF_HOME` and `HF_HUB_CACHE`
/// handed in, so that a test can give them without touching the environment.
fn protected_names(
    cache_base: &Path,
    helpers: &[AurHelper],
    aur_running: bool,
    hf_places: &[String],
) -> Vec<String> {
    let mut names: Vec<String> = all_protected_dirs().iter().map(|s| s.to_string()).collect();
    names.extend(
        helpers
            .iter()
            .filter(|h| aur_running || h.clean.is_none())
            .map(|h| h.bin.to_string()),
    );
    // The cache or the model directory may be reached through a link, so both
    // are read as they are written and as they really are.
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let real_base = real(cache_base);
    for place in hf_places.iter().filter(|p| Path::new(p).is_absolute()) {
        let as_written = entry_holding(cache_base, place);
        let as_it_is = real(Path::new(place))
            .to_str()
            .and_then(|p| entry_holding(&real_base, p));
        for entry in as_written.into_iter().chain(as_it_is) {
            if !names.contains(&entry) {
                names.push(entry);
            }
        }
    }
    names
}

/// The names `--cache` spares: the ones it spares anyway, and what the person
/// asked to keep (see [`keep`]). The second only ever adds to the first.
fn with_kept(mut spared: Vec<String>, added: &[(String, keep::Origin)]) -> Vec<String> {
    spared.extend(added.iter().map(|(name, _)| name.clone()));
    spared
}

/// The top-level entry of `cache_base` that `place`, a path the environment
/// names, lies in. Nothing is named for the cache base itself, for a path
/// outside it, or for one that is not absolute.
fn entry_holding(cache_base: &Path, place: &str) -> Option<String> {
    let inside = Path::new(place).strip_prefix(cache_base).ok()?;
    let first = inside.components().next()?;
    first.as_os_str().to_str().map(str::to_string)
}

/// Split the top-level entries of `cache_dir` into `(to_clean, protected)`,
/// where `protected` holds the names we spared. Read-only — no deletion — so
/// the unit tests can prove a protected cache is never selected for removal.
fn partition_cache_entries(cache_dir: &Path, protected: &[String]) -> (Vec<PathBuf>, Vec<String>) {
    let mut to_clean = Vec::new();
    let mut skipped = Vec::new();
    if let Ok(entries) = std::fs::read_dir(cache_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if protected.contains(&name) {
                skipped.push(name);
            } else {
                to_clean.push(entry.path());
            }
        }
    }
    (to_clean, skipped)
}

/// Files that only a browser profile has: what Chromium and Firefox keep
/// sign-ins with.
const PROFILE_MARKS: &[&str] = &["Local State", "Login Data", "key4.db"];

/// How many directories below a cache entry are looked into for them. Browser
/// automation tools nest their profiles (`ms-playwright/daemon/<id>/<profile>`).
const PROFILE_DEPTH: u32 = 3;

/// Whether `dir` or a directory inside it, at most `depth` down, holds one of
/// [`PROFILE_MARKS`]. Links are not followed: what lies behind one is not
/// removed either.
fn holds_browser_profile(dir: &Path, depth: u32) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth > 0 && holds_browser_profile(&entry.path(), depth - 1) {
                return true;
            }
        } else if kind.is_file() {
            let name = entry.file_name();
            if PROFILE_MARKS.iter().any(|mark| name == *mark) {
                return true;
            }
        }
    }
    false
}

/// Take out of `to_clean` the entries that hold a browser profile, and name
/// them. A profile in a cache directory is signed-in sessions and saved
/// passwords, which nothing downloads again.
fn set_aside_profiles(to_clean: Vec<PathBuf>) -> (Vec<PathBuf>, Vec<String>) {
    let mut rest = Vec::new();
    let mut held = Vec::new();
    for path in to_clean {
        let is_dir = std::fs::symlink_metadata(&path).is_ok_and(|md| md.is_dir());
        match path.file_name() {
            Some(name) if is_dir && holds_browser_profile(&path, PROFILE_DEPTH) => {
                held.push(name.to_string_lossy().into_owned());
            }
            _ => rest.push(path),
        }
    }
    held.sort();
    (rest, held)
}

/// Take out of `to_clean` the links, and name them. A person puts one there to
/// keep a cache on another disk: removing it sends the program back to this one.
/// What it leads to is not looked at.
fn set_aside_links(to_clean: Vec<PathBuf>) -> (Vec<PathBuf>, Vec<String>) {
    let mut rest = Vec::new();
    let mut links = Vec::new();
    for path in to_clean {
        let is_link = std::fs::symlink_metadata(&path).is_ok_and(|md| md.is_symlink());
        match path.file_name() {
            Some(name) if is_link => links.push(name.to_string_lossy().into_owned()),
            _ => rest.push(path),
        }
    }
    links.sort();
    (rest, links)
}

/// Size of a cache entry: follows the same symlink/dir/file rules as
/// `utils::rm_contents` so the "freed" tally matches what's actually removed,
/// which leaves out what is mounted inside it and what another user's
/// directories hold that this user cannot take out.
///
/// One `symlink_metadata` call answers all three questions (symlink? dir? size?).
/// The `is_symlink()`/`is_dir()`/`metadata()` chain it replaced re-resolved the
/// path three times per entry.
fn entry_size(p: &Path, mounts: &Mounts, seen: &mut dyn FnMut(FileType)) -> u64 {
    match std::fs::symlink_metadata(p) {
        // Left as it is, so nothing of it is freed (see `utils::remove_entry`).
        Ok(_) if mounts.is_mount_point(p) => 0,
        Ok(md) if md.is_dir() => utils::dir_size_removable_counted(p, mounts, seen),
        Ok(md) => {
            seen(md.file_type());
            utils::footprint_of(&md)
        }
        Err(_) => 0,
    }
}

/// True if any of the spared entries is a dev-tool cache that `--dev` would
/// clean (so we should print the `--dev` hint). Model caches and application
/// state are excluded — they're kept silently because nothing, not even
/// `--dev`, removes them — and so is the cache of a tool that `skip` leaves out
/// of `--dev`, which a run of `--dev` would pass by as well.
fn skipped_has_dev_cache(skipped: &[String], skip: &skip::List) -> bool {
    skipped
        .iter()
        .filter_map(|name| left_to_dev(name))
        .any(|tool| !skip.leaves_out(tool))
}

/// True if any of the spared entries belongs to a hand-pruned helper (i.e. one
/// with no clean command). We only print the hint when the AUR section is not
/// running, so the user knows why we touched less than expected.
fn skipped_has_hand_pruned_helper(skipped: &[String], helpers: &[AurHelper]) -> bool {
    skipped.iter().any(|name| {
        helpers
            .iter()
            .any(|h| h.bin == name.as_str() && h.clean.is_none())
    })
}

/// Whether `--cache` says that a helper's cache was left for `--aur`: a helper
/// that is pruned by hand was spared, and `--aur` is not running in this run.
fn aur_cache_left_for_aur(aur_running: bool, skipped: &[String], helpers: &[AurHelper]) -> bool {
    !aur_running && skipped_has_hand_pruned_helper(skipped, helpers)
}

/// Where a program may keep the settings that go with the cache entry `name`:
/// the directory of that name under each of `bases`, and `~/.name`.
fn settings_places(name: &str, home: Option<&Path>, bases: &[PathBuf]) -> Vec<PathBuf> {
    let mut places: Vec<PathBuf> = bases.iter().map(|base| base.join(name)).collect();
    // `~/.cache`, `~/.config` and `~/.local` hold what belongs to every program.
    if !matches!(name, "cache" | "config" | "local") && !name.starts_with('.') {
        places.extend(home.map(|home| home.join(format!(".{name}"))));
    }
    places
}

/// The directories that hold one directory of settings or data for each program.
fn settings_bases(home: Option<&Path>) -> Vec<PathBuf> {
    let mut bases = Vec::new();
    if let Some(home) = home {
        bases.push(home.join(".config"));
        bases.push(home.join(".local/share"));
    }
    let moved = ["XDG_CONFIG_HOME", "XDG_DATA_HOME"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    for path in moved {
        if !bases.contains(&path) {
            bases.push(path);
        }
    }
    bases
}

/// Whether a running program is using the cache entry `entry`, a real path: it
/// has something of it open, or it has something open in the settings that go
/// with it, or it is called as the entry is. A browser holds little or nothing
/// of its cache open for most of the time, so the last two are what tell that it
/// is running.
fn entry_in_use(
    entry: &Path,
    running: &running::InUse,
    home: Option<&Path>,
    bases: &[PathBuf],
) -> bool {
    if running.holds(entry) {
        return true;
    }
    let Some(name) = entry.file_name().and_then(OsStr::to_str) else {
        return false;
    };
    running.runs(name)
        || settings_places(name, home, bases).iter().any(|place| {
            std::fs::canonicalize(place)
                // A link may lead to where this entry itself is, and then
                // what is open there says nothing about this one.
                .is_ok_and(|real| !entry.starts_with(&real) && running.holds(&real))
        })
}

/// From what size an entry kept for being in use is named without `--verbose`.
const IN_USE_NAMED: u64 = 50 * 1024 * 1024;

/// What `--cache` says of the entries it kept because programs are using them:
/// one line, with the big ones by name and the others as a number. When
/// `verbose`, the line is a heading and every entry is a row under it. `None`
/// when nothing of any size was kept.
fn in_use_report(kept: &[(String, u64)], verbose: bool) -> Option<(String, Vec<String>)> {
    let mut kept: Vec<&(String, u64)> = kept.iter().filter(|(_, size)| *size > 0).collect();
    if kept.is_empty() {
        return None;
    }
    kept.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    if verbose {
        let rows = kept
            .iter()
            .map(|(name, size)| size_row(*size, name))
            .collect();
        return Some(("Kept, in use:".to_string(), rows));
    }
    let named = kept.partition_point(|(_, size)| *size >= IN_USE_NAMED);
    let (named, rest) = kept.split_at(named);
    let rest_size = utils::format_size(rest.iter().map(|(_, size)| size).sum());
    let names: Vec<String> = named
        .iter()
        .map(|(name, size)| format!("{name} ({})", utils::format_size(*size)))
        .collect();
    let names = names.join(", ");
    let line = match (named.len(), rest.len()) {
        (0, 1) => format!("Kept, in use: one small entry ({rest_size})"),
        (0, more) => format!("Kept, in use: {more} small entries ({rest_size})"),
        (_, 0) => format!("Kept, in use: {names}"),
        (_, more) => format!("Kept, in use: {names} and {more} smaller ({rest_size})"),
    };
    Some((line, Vec::new()))
}

/// A row of a list of what takes space, the size first so that a long name does
/// not push it out of line.
fn size_row(size: u64, name: &str) -> String {
    format!("      \u{2022} {:>10}  {name}", utils::format_size(size))
}

/// Write the rows of a list. It is detail, which `--quiet` leaves out as it does
/// the other hints; `plain` is silent in `--json` mode and writes a name with
/// whatever a terminal would act on spelled out.
fn say_rows(rows: &[String]) {
    if utils::is_quiet() {
        return;
    }
    for row in rows {
        utils::plain(row);
    }
}

/// A row for each application that has caches among `sized`, the biggest first.
fn app_rows(sized: &[(PathBuf, u64, bool)], apps: &HashMap<PathBuf, Rc<App>>) -> Vec<String> {
    let mut by_app: BTreeMap<&str, u64> = BTreeMap::new();
    for (path, size, _) in sized {
        if let Some(app) = apps.get(path) {
            *by_app.entry(app.name.as_str()).or_default() += size;
        }
    }
    let mut by_app: Vec<(&str, u64)> = by_app.into_iter().filter(|(_, size)| *size > 0).collect();
    by_app.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    by_app
        .into_iter()
        .map(|(name, size)| size_row(size, name))
        .collect()
}

/// An application that keeps caches outside the cache directory.
struct App {
    /// The directory's name in `~/.config`, or the flatpak's ID.
    name: String,
    /// The directory that holds all the application keeps there.
    dir: PathBuf,
    flatpak: bool,
}

/// What `--cache` finds of the caches that applications keep elsewhere.
#[derive(Default)]
struct AppCaches {
    /// What may be removed, each with whose it is.
    found: Vec<(PathBuf, Rc<App>)>,
    /// The applications the keep list left out, with where each was written.
    kept: Vec<(String, keep::Origin)>,
    /// Entries of a flatpak's cache kept for what they are, as `id/name`.
    profiles: Vec<String>,
    links: Vec<String>,
}

/// The caches of the applications in `~/.config` and `~/.var/app`: the cache
/// folders of Chromium and of what is built on it, and everything in a flatpak's
/// own cache directory, which is held to what `spared` keeps in `~/.cache`.
fn app_caches(home: &Path, spared: &[String], keep: &keep::List, mounts: &Mounts) -> AppCaches {
    // Not through a link: what it leads to is not the flatpak's.
    let real_dir = |dir: &Path| std::fs::symlink_metadata(dir).is_ok_and(|md| md.is_dir());
    let mut caches = AppCaches::default();
    for (root, flatpak) in [(".config", false), (".var/app", true)] {
        let written = home.join(root);
        let Ok(root) = std::fs::canonicalize(&written) else {
            continue;
        };
        // A person may write a path as it is named or as it really is.
        let bases = [written.as_path(), root.as_path()];
        let held = keep.held(&bases, Some(home));
        for (name, dir) in apps::directories_in(&root) {
            if mounts.is_mount_point(&dir) {
                continue;
            }
            let asked = held.iter().find(|(entry, held)| {
                entry.covers(&bases, Some(home))
                    || *held == keep::Held::Everything
                    || held.entry() == Some(name.as_str())
            });
            let mut found = Vec::new();
            if !flatpak {
                found = apps::chromium_caches(&dir, mounts);
            } else {
                let config = dir.join("config");
                if real_dir(&config) && !mounts.is_mount_point(&config) {
                    for (_, app) in apps::directories_in(&config) {
                        found.extend(apps::chromium_caches(&app, mounts));
                    }
                }
            }
            let cache = dir.join("cache");
            if flatpak && real_dir(&cache) {
                let (entries, _) = partition_cache_entries(&cache, spared);
                let (entries, profiles) = set_aside_profiles(entries);
                let (entries, links) = set_aside_links(entries);
                let within = |entry: &String| format!("{name}/{entry}");
                caches.profiles.extend(profiles.iter().map(within));
                caches.links.extend(links.iter().map(within));
                found.extend(entries);
            }
            if found.is_empty() {
                continue;
            }
            if let Some((entry, _)) = asked {
                caches.kept.push((name, entry.origin));
                continue;
            }
            let app = Rc::new(App { name, dir, flatpak });
            caches
                .found
                .extend(found.into_iter().map(|path| (path, Rc::clone(&app))));
        }
    }
    caches
}

/// Whether a running program is using the caches of `app`.
fn app_in_use(app: &App, running: &running::InUse, home: Option<&Path>, bases: &[PathBuf]) -> bool {
    if app.flatpak {
        running.runs_flatpak(&app.name) || running.holds(&app.dir)
    } else {
        entry_in_use(&app.dir, running, home, bases)
    }
}

/// The name that `path` goes by in a list: its application's, or its own as an
/// entry of the cache directory.
fn listed_as(path: &Path, apps: &HashMap<PathBuf, Rc<App>>) -> String {
    match apps.get(path) {
        Some(app) => app.name.clone(),
        None => path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string()),
    }
}

/// What a dry run names: the entries of the cache directory as they are, and
/// the caches of each application as one.
fn for_preview(
    sized: &[(PathBuf, u64, bool)],
    apps: &HashMap<PathBuf, Rc<App>>,
) -> Vec<(PathBuf, u64, bool)> {
    let mut entries = Vec::new();
    let mut of_apps: BTreeMap<&str, u64> = BTreeMap::new();
    for (path, size, is_dir) in sized {
        match apps.get(path) {
            Some(app) => *of_apps.entry(&app.name).or_default() += size,
            None => entries.push((path.clone(), *size, *is_dir)),
        }
    }
    entries.extend(
        of_apps
            .into_iter()
            .map(|(name, size)| (PathBuf::from(format!("{name} (app cache)")), size, true)),
    );
    entries
}

/// A cache the user moved with `XDG_CACHE_HOME` is a directory we know nothing
/// about except that the environment says to empty it. A wrong value there is
/// the one way this operation destroys more than a cache, and no check can tell
/// a mistaken `~/projects` from a deliberate `/data/cache`, so a real run over
/// one asks first. `--yes` is the answer for unattended runs; `--json` has no
/// one to ask, so it needs `--yes` too.
fn relocated_cache_allowed(cache: &Path, yes: bool) -> bool {
    let answer = consent(yes, utils::is_json(), || {
        utils::confirm(&format!(
            "XDG_CACHE_HOME points to {}. Clean what is inside it? [y/N]:",
            cache.display()
        ))
    });
    match answer {
        Consent::Given => true,
        Consent::Refused => {
            utils::skip("Left alone");
            false
        }
        Consent::NoOneToAsk => {
            utils::error(&format!(
                "XDG_CACHE_HOME points to {}; not cleaned without --yes",
                cache.display()
            ));
            false
        }
    }
}

pub fn user_cache(
    dry_run: bool,
    yes: bool,
    helpers: &[AurHelper],
    aur_running: bool,
    keep: &keep::List,
    skip: &skip::List,
    dev_runs: bool,
) -> u64 {
    utils::section("User Cache");

    if let Some(value) = ignored_xdg(std::env::var_os("XDG_CACHE_HOME").as_deref()) {
        utils::warning(&format!(
            "XDG_CACHE_HOME={value} is not an absolute path, so it is ignored"
        ));
    }

    let (cache, relocated) = match user_cache_base() {
        CacheBase::Standard(path) => (path, false),
        CacheBase::Relocated(path) => (path, true),
        CacheBase::Absent(_) => {
            utils::info("No cache directory found");
            return 0;
        }
        CacheBase::Refused(why) => {
            utils::error(&format!("Refusing to clean {why}"));
            return 0;
        }
        CacheBase::Unknown => {
            utils::error("Cannot determine cache directory");
            return 0;
        }
    };

    // What is mounted inside the cache is not part of it, and the kernel lists
    // mounts by their real paths: the cache is looked at by its real path too
    // (`/home` is `/var/home` on Fedora Silverblue). That path is the one a check
    // has just let through, so that what is listed and emptied is the directory
    // that passed, and not whatever the name leads to a moment later.
    let source = if relocated {
        roots::Source::Env
    } else {
        roots::Source::Home
    };
    let vetted = match roots::vet(&roots::Context::from_env(), &cache, source) {
        Ok(vetted) => vetted,
        Err(roots::Reject::Missing) => {
            utils::info("No cache directory found");
            return 0;
        }
        Err(roots::Reject::Unsafe(why)) => {
            utils::error(&format!("Refusing to clean {} — {why}", cache.display()));
            return 0;
        }
    };
    let real_cache = vetted.path.as_path();
    let mounts = match Mounts::read() {
        Ok(mounts) => mounts,
        Err(why) => {
            utils::error(&format!(
                "Could not read the list of mounts ({why}), so {} was left alone",
                cache.display()
            ));
            return 0;
        }
    };

    // Instead of wiping ~/.cache wholesale, spare what is expensive or has no
    // other copy: model weights that cost gigabytes to re-download
    // (HuggingFace, torch, whisper), application state that happens to live
    // here (a JetBrains IDE's Local History, Vim's swap files), and dev-tool
    // caches that `--dev` manages deliberately with the right per-tool
    // commands. A blanket wipe here would silently destroy a 40 GB model
    // download, or the unsaved edits of a session that crashed.
    let protected = protected_cache_names(&cache, helpers, aur_running);

    // What the person asked to keep (`--keep`, `OXICLEAN_KEEP`) goes on top of
    // that, and only on top: nothing here makes `--cache` remove what it would
    // have spared. A path is read against the cache as it is named and as it
    // really is, since a person may write either.
    let home = utils::home_dir();
    let mut bases = vec![cache.as_path()];
    if real_cache != cache.as_path() {
        bases.push(real_cache);
    }
    let asked = keep.held(&bases, home.as_deref().map(Path::new));
    if let Some(origin) = keep::names_the_cache(&asked) {
        utils::skip(&format!(
            "Nothing cleaned: {} names the cache directory itself",
            origin.says()
        ));
        return 0;
    }
    let mut added = keep::names_to_add(&asked, &protected);
    let protected = with_kept(protected, &added);
    let (to_clean, mut skipped) = partition_cache_entries(real_cache, &protected);
    let mut of_apps = home
        .as_deref()
        .map(|home| app_caches(Path::new(home), &protected, keep, &mounts))
        .unwrap_or_default();
    // A cache directory that was moved in among them is cleaned as itself.
    of_apps
        .found
        .retain(|(path, _)| !path.starts_with(real_cache));
    for (name, origin) in of_apps.kept {
        if !added.iter().any(|(known, _)| *known == name) {
            added.push((name.clone(), origin));
        }
        skipped.push(name);
    }
    keep::say_kept(&added, &skipped);
    let (mut to_clean, mut profiles) = set_aside_profiles(to_clean);
    profiles.extend(of_apps.profiles);
    if !profiles.is_empty() {
        utils::skip(&format!(
            "Kept, as browser sign-ins are inside: {}",
            profiles.join(", ")
        ));
    }
    let (rest, mut links) = set_aside_links(std::mem::take(&mut to_clean));
    links.extend(of_apps.links);
    let mut to_clean = rest;
    let apps: HashMap<PathBuf, Rc<App>> = of_apps.found.into_iter().collect();
    to_clean.extend(apps.keys().cloned());
    to_clean.sort();
    if !links.is_empty() {
        utils::skip(&format!(
            "Left in place, as they are links: {}",
            links.join(", ")
        ));
    }

    // Only announce the skip when a dev-tool cache was actually spared, and
    // point the user at the flag that *can* clean it. Model caches (HuggingFace,
    // torch, whisper) and application state (JetBrains, Vim) are kept silently:
    // neither `--cache` nor `--dev` removes them, so naming them here would just
    // be noise (and "clean with --dev" a false lead). Nor is it said when `--dev`
    // runs in this command and cleans them next, or for a tool that is left out of
    // `--dev`: the advice would be stale, or lead to a run that passes it by.
    if !dev_runs && skipped_has_dev_cache(&skipped, skip) {
        utils::skip("Some dev-tool caches skipped — remove them with --dev");
    }

    // A hand-pruned helper's cache dir is held back even when the AUR section
    // is not running, because it stores state (aura's snapshots) that only that
    // section knows how to step around. Say so, or `--cache` looks like it
    // silently ignored a directory.
    if aur_cache_left_for_aur(aur_running, &skipped, helpers) {
        utils::skip("AUR helper cache skipped — clean it with --aur");
    }

    // Size every entry ONCE and carry the number forward, along with whether it
    // is a directory — the delete below needs that, and asking again would be
    // two more syscalls per entry. `entry_size` walks the tree, and `~/.cache`
    // is usually the deepest one we touch (browser caches run to hundreds of
    // thousands of small files), so walking it to total up and then re-walking
    // each entry to attribute freed bytes made the most expensive step in the
    // run cost exactly double — very noticeable on a spinning disk.
    //
    // What another user owns and shut us out of is not ours to clean, whatever
    // made it (a program run with sudo does): removing it fails whatever is done,
    // so it is not measured, counted or tried.
    let mut theirs: Vec<PathBuf> = Vec::new();
    // A socket is how a running program is reached, and it does not make a new
    // one for being deleted: the entry that holds one stays.
    let mut sockets: Vec<String> = Vec::new();
    let mut scanning = utils::Scanning::on_terminal();
    let sized: Vec<(PathBuf, u64, bool)> = to_clean
        .into_iter()
        .filter_map(|p| {
            let md = std::fs::symlink_metadata(&p).ok();
            if md.as_ref().is_some_and(|m| utils::is_shut_to_us(m, &p)) {
                theirs.push(p);
                return None;
            }
            let is_real_dir = md.as_ref().is_some_and(|m| m.is_dir());
            let mut socket = false;
            let size = entry_size(&p, &mounts, &mut |kind| {
                socket |= kind.is_socket();
                scanning.file();
            });
            if socket {
                sockets.push(listed_as(&p, &apps));
                return None;
            }
            Some((p, size, is_real_dir))
        })
        .collect();
    drop(scanning);
    utils::mention_foreign(&theirs);
    if !sockets.is_empty() {
        sockets.sort();
        sockets.dedup();
        utils::skip(&format!(
            "Kept, as a socket is inside: {}",
            sockets.join(", ")
        ));
    }

    // A moved cache is asked about before the running programs are looked at:
    // the question waits as long as the person likes.
    let mut sized = sized;
    if relocated && !dry_run {
        let of_cache = |path: &PathBuf| !apps.contains_key(path);
        let any = sized
            .iter()
            .any(|(path, size, _)| *size > 0 && of_cache(path));
        if !(any && relocated_cache_allowed(&cache, yes)) {
            // The question is about the directory that was moved, and no other.
            sized.retain(|(path, _, _)| !of_cache(path));
            if any && sized.is_empty() {
                return 0;
            }
        }
    }

    // Looked at after the measuring, which can take a while, so that it is as
    // close to the removal as it can be.
    let running = match roots::effective_ids()
        .ok_or_else(|| std::io::Error::other("it cannot be told who is running this"))
        .and_then(|ids| running::InUse::read(ids.uid))
    {
        Ok(running) => running,
        Err(why) => {
            utils::error(&format!(
                "Could not read the list of running programs ({why}), so {} was left alone",
                cache.display()
            ));
            return 0;
        }
    };
    let home = home.as_deref().map(Path::new);
    let bases = settings_bases(home);
    let (used, sized): (Vec<_>, Vec<_>) =
        sized
            .into_iter()
            .partition(|(path, _, _)| match apps.get(path) {
                Some(app) => app_in_use(app, &running, home, &bases),
                None => entry_in_use(path, &running, home, &bases),
            });
    // An application's caches and its entry in the cache directory are one line.
    let mut by_name: BTreeMap<String, u64> = BTreeMap::new();
    for (path, size, _) in &used {
        *by_name.entry(listed_as(path, &apps)).or_default() += size;
    }
    let used: Vec<(String, u64)> = by_name.into_iter().collect();
    let in_use = in_use_report(&used, utils::is_verbose());
    if let Some((line, rows)) = &in_use {
        utils::skip(line);
        say_rows(rows);
    }

    let clean_size: u64 = sized.iter().map(|(_, size, _)| size).sum();
    if clean_size == 0 {
        utils::success(if in_use.is_some() {
            "Nothing else to clean"
        } else {
            "Already clean"
        });
        return 0;
    }

    // A dry run names them in its preview.
    if utils::is_verbose() && !dry_run {
        let rows = app_rows(&sized, &apps);
        if !rows.is_empty() {
            utils::info("App caches:");
            say_rows(&rows);
        }
    }

    if dry_run {
        utils::info(&format!(
            "[DRY RUN] Would free {}",
            utils::format_size(clean_size)
        ));
        say_preview(&for_preview(&sized, &apps));
        if relocated {
            utils::info(&format!(
                "XDG_CACHE_HOME moves the cache to {}; a real run asks first (or needs --yes)",
                cache.display()
            ));
        }
        return 0;
    }

    let mark = utils::failure_count();
    let Some(emptied) = remove_chosen(&vetted, &sized, &mounts) else {
        utils::error(&format!(
            "{} is no longer the directory that was checked, so it was left alone",
            cache.display()
        ));
        return 0;
    };
    emptied.mention_left();
    if let Some(complaint) = emptied.complaint(&cache) {
        utils::error(&complaint);
    }
    utils::say_freed(emptied.freed, mark);
    emptied.freed
}

/// How many entries a dry run of `--cache` names.
const PREVIEW_ENTRIES: usize = 10;

/// The entries of a cache that a dry run names: the biggest ones, largest first,
/// and what the others come to. Entries of one size follow the order of their
/// names, so that the same cache reads the same way twice. An entry that takes no
/// space is neither named nor counted.
struct Preview<'a> {
    biggest: Vec<(&'a Path, u64)>,
    more: usize,
    more_size: u64,
}

fn preview_of(sized: &[(PathBuf, u64, bool)], named: usize) -> Preview<'_> {
    let mut entries: Vec<(&Path, u64)> = sized
        .iter()
        .filter(|(_, size, _)| *size > 0)
        .map(|(path, size, _)| (path.as_path(), *size))
        .collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let rest = entries.split_off(named.min(entries.len()));
    Preview {
        biggest: entries,
        more: rest.len(),
        more_size: rest.iter().map(|(_, size)| size).sum(),
    }
}

/// A line for each of the biggest entries and one for the rest, or one for every
/// entry with `--verbose`.
fn say_preview(sized: &[(PathBuf, u64, bool)]) {
    let named = if utils::is_verbose() {
        usize::MAX
    } else {
        PREVIEW_ENTRIES
    };
    say_rows(&preview_lines(sized, named));
}

/// What [`say_preview`] writes, a line at a time: `named` entries and, when there
/// are more than that, one for the rest.
fn preview_lines(sized: &[(PathBuf, u64, bool)], named: usize) -> Vec<String> {
    let preview = preview_of(sized, named);
    let mut lines: Vec<String> = preview
        .biggest
        .iter()
        .map(|(path, size)| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            size_row(*size, &name)
        })
        .collect();
    if preview.more > 0 {
        let more = format!("and {} more", preview.more);
        lines.push(size_row(preview.more_size, &more));
    }
    lines
}

/// Remove the entries chosen from a cache, but only while the cache is still the
/// directory that was vetted. Measuring it took as long as the disk needed, and a
/// question waits as long as the person likes; a directory renamed away in that
/// time, with a link or another directory put in its place, is not to be emptied.
/// `None` if that happened, and nothing was removed.
fn remove_chosen(
    vetted: &roots::Vetted,
    chosen: &[(PathBuf, u64, bool)],
    mounts: &Mounts,
) -> Option<utils::Emptied> {
    if !vetted.unchanged() {
        return None;
    }
    let mut emptied = utils::Emptied::default();
    for (path, size, is_dir) in chosen {
        emptied.add(path, *size, utils::remove_entry(path, *is_dir, mounts));
    }
    Some(emptied)
}

pub fn pkg_cache(
    distro: &Distro,
    deep: bool,
    dry_run: bool,
    yes: bool,
    disk_type: crate::detect::DiskType,
) -> u64 {
    utils::section("Package Cache");

    // Atomic / OSTree systems (Fedora Silverblue, Kinoite, Bazzite, …) report as
    // Fedora by ID, but `dnf clean` is not how their storage is reclaimed — the
    // OS is an ostree image and cached data is cleared with `rpm-ostree cleanup`.
    // We only pass the non-destructive `-b` (temporary files) and `-m` (cached
    // repo metadata) flags. `-p` (pending) and `-r` (rollback) alter *bootable
    // deployments* — that's system state, not cache, so they are never touched.
    if crate::detect::is_ostree() {
        if dry_run {
            utils::info("[DRY RUN] Would run: rpm-ostree cleanup -bm");
            return 0;
        }
        if utils::sudo_quiet("rpm-ostree", &["cleanup", "-bm"]) {
            utils::success("rpm-ostree cleaned (base deployments + cached metadata)");
        } else {
            utils::error("rpm-ostree cleanup failed");
        }
        // rpm-ostree reclaims space across /sysroot and /var with no single
        // measurable cache dir, so we report the action rather than a byte count.
        return 0;
    }

    // General immutable guard: an image-based system with a read-only rootfs
    // (SteamOS, openSUSE MicroOS, …) manages its OS through atomic image swaps,
    // not the package manager. These report as their base distro (Arch, SUSE…)
    // so the code below would try `pacman -Sc` / `zypper clean` and fail — or
    // worse, fight the atomic update model. We skip package-cache cleanup and
    // say why; the user-level steps (cache, trash, dev, journal) still run and
    // are where the reclaimable space on these systems actually is. OSTree is
    // handled above with its own real cleanup, so it never reaches here. This
    // runs before the Unknown check (mirroring `orphans`) so an unrecognised
    // *and* read-only system is still correctly treated as immutable.
    if crate::detect::is_readonly_rootfs() {
        utils::skip("Immutable/read-only system — package cache managed by atomic updates");
        return 0;
    }

    if *distro == Distro::Unknown {
        utils::skip("Unknown distribution — skipped");
        return 0;
    }

    if dry_run {
        utils::info(&format!(
            "[DRY RUN] Would clean {} cache{}",
            distro.pkg_manager(),
            if deep { " (deep)" } else { "" }
        ));
        // Portage's build tmp is emptied too, which is worth a line of its own.
        if *distro == Distro::Gentoo {
            clean_portage_tmp(true);
        }
        return 0;
    }

    let cache_dir = pkg_cache_dir(distro);
    let size_before = cache_dir.as_ref().map(|p| utils::dir_size(p)).unwrap_or(0);

    // Bytes reclaimed outside the measured package-cache dir (e.g. Gentoo's
    // build-tmp tree), added to the final total.
    let mut extra_freed = 0u64;

    match distro {
        Distro::Arch => {
            // Sweep partial-download leftovers BEFORE `pacman -Sc`.
            // When a `pacman -Syu` is interrupted (Ctrl-C, lost network,
            // power loss) it leaves files like `/var/cache/pacman/pkg/
            // download-AbCdEf` behind. `pacman -Sc` later tries to open
            // them and prints `error: could not open file ... Error
            // reading fd 7` for each. We delete them quietly first —
            // see https://forum.endeavouros.com/t/error-cleaning-package-cache/73965
            cleanup_pacman_partial_downloads();

            if utils::sudo_quiet("pacman", &["-Sc", "--noconfirm"]) {
                utils::success("pacman cache cleaned");
            } else {
                utils::error("pacman -Sc failed");
            }
            if should_deep(
                deep,
                yes,
                "Run pacman -Scc? (removes ALL cached packages) [y/N]:",
            ) {
                // Not with `--noconfirm`: that answers every question with its
                // default, and the default for "remove ALL files from cache?" is
                // no, so `pacman -Scc --noconfirm` exits 0 having removed nothing
                // (checked against pacman 7.1). The two questions are answered
                // here instead: the cache, and the sync databases of repositories
                // that are no longer configured, which the `-Sc --noconfirm`
                // above has already said yes to.
                if utils::sudo_quiet_with_input("pacman", &["-Scc"], b"y\ny\n") {
                    utils::success("pacman deep clean done");
                } else {
                    utils::error("pacman -Scc failed");
                }
            }
        }

        Distro::Debian => {
            if utils::sudo_quiet("apt-get", &["clean"]) {
                utils::success("apt cache cleaned");
            } else {
                utils::error("apt-get clean failed");
            }
            if should_deep(
                deep,
                yes,
                "Run apt autoclean? (removes outdated debs) [y/N]:",
            ) {
                if utils::sudo_quiet("apt-get", &["autoclean", "-y"]) {
                    utils::success("autoclean done");
                } else {
                    utils::error("autoclean failed");
                }
            }
        }

        Distro::Fedora => {
            let pm = if utils::which_trusted("dnf") {
                "dnf"
            } else {
                "yum"
            };
            if utils::sudo_quiet(pm, &["clean", "all"]) {
                utils::success(&format!("{} cache cleaned", pm));
            } else {
                utils::error(&format!("{} clean failed", pm));
            }
        }

        Distro::Suse => {
            if utils::sudo_quiet("zypper", &["clean", "--all"]) {
                utils::success("zypper cache cleaned");
            } else {
                utils::error("zypper clean failed");
            }
        }

        Distro::Nix => {
            // Nix has no cache directory for `pkg_cache_dir` to measure, so this
            // arm always reported 0 B freed. Read the total off Nix's own report
            // line instead; see `parse_nix_freed`. The privileged run stays
            // visible because it can take minutes.
            utils::info("Running Nix garbage collection...");
            let user_gc = utils::capture_checked("nix-collect-garbage", &[]);
            if let Some(out) = &user_gc {
                extra_freed += parse_nix_freed(out).unwrap_or(0);
            }
            let system_gc = utils::sudo("nix-collect-garbage", &[]);
            say(nix_gc_verdicts(
                "nix-collect-garbage",
                "Garbage collected",
                user_gc.is_some(),
                Some(system_gc),
            ));

            if should_deep(
                deep,
                yes,
                "Delete ALL old generations? (nix-collect-garbage -d) [y/N]:",
            ) {
                let user_ok = utils::run_user("nix-collect-garbage", &["-d"]);
                let system_ok = utils::sudo("nix-collect-garbage", &["-d"]);
                say(nix_gc_verdicts(
                    "nix-collect-garbage -d",
                    "Old generations deleted",
                    user_ok,
                    Some(system_ok),
                ));

                optimise_nix_store(true, disk_type);
            }
        }

        Distro::Void => {
            // `-O` only drops *outdated* cached packages; the current version of
            // every installed package stays. On a freshly-installed system that
            // is the whole cache, so `-O` frees nothing and still exits 0 — we
            // used to report "cleaned" after removing zero bytes. `-OO` also
            // removes cached packages that are no longer installed.
            //
            // Doubling the flag stays behind `--deep` because the xbps cache is
            // what makes a downgrade possible: a version pulled from the repo
            // index can still be reinstalled from /var/cache/xbps. Emptying it
            // removes those rollback targets, so the user opts in.
            // https://docs.voidlinux.org/xbps/index.html
            let clean_all = should_deep(
                deep,
                yes,
                "Also remove cached packages that are no longer installed? \
                 (removes downgrade targets) [y/N]:",
            );
            let flag = if clean_all { "-OO" } else { "-O" };
            let ran_ok = utils::sudo_quiet("xbps-remove", &[flag, "-y"]);
            say(xbps_verdicts(
                flag,
                ran_ok,
                clean_all,
                Path::new("/var/cache/xbps").is_dir(),
            ));
        }

        Distro::Alpine => {
            // `apk cache clean` only drops *superseded* versions; the cached
            // package for every currently-installed version stays, as do the
            // APKINDEX files. On a system that has never upgraded anything that
            // is the entire cache, so the command frees nothing and still exits
            // 0 — we used to report "cleaned" after removing zero bytes.
            // (`--purge` is not the answer either: verified in a container, it
            // also keeps the installed versions.)
            //
            // Clearing the rest means deleting the files ourselves, which costs
            // a re-download, so it stays behind `--deep`. The APKINDEX files go
            // with them and are refetched on the next `apk update`.
            // https://wiki.alpinelinux.org/wiki/Alpine_Package_Keeper
            let cleaned = utils::sudo_quiet("apk", &["cache", "clean"]);
            let purge = should_deep(
                deep,
                yes,
                "Also remove cached packages for installed versions? \
                 (they re-download on next install) [y/N]:",
            );
            let purged = (purge && Path::new("/var/cache/apk").is_dir())
                .then(|| utils::sudo_sweep("/var/cache/apk", utils::Sweep::Files));
            say(apk_verdicts(cleaned, purge, purged));
        }

        Distro::Gentoo => {
            if utils::which_trusted("eclean") {
                if utils::sudo_quiet("eclean", &["distfiles"]) {
                    utils::success("Distfiles cleaned");
                } else {
                    utils::error("eclean distfiles failed");
                }
                if should_deep(deep, yes, "Also clean binary packages? [y/N]:") {
                    // Said, but not counted as a failure of the run: what
                    // `eclean packages` exits with when there are no binary
                    // packages to clean is not something we could check, and a
                    // healthy system must not fail the run over it.
                    if utils::sudo_quiet("eclean", &["packages"]) {
                        utils::success("Binary packages cleaned");
                    } else {
                        utils::warning("eclean packages did not finish cleanly");
                    }
                }
            } else {
                utils::warning("eclean not found — install app-portage/gentoolkit");
                say(distfiles_without_eclean(
                    &roots::Context::from_env(),
                    &gentoo_distdir(),
                    |dir| should_deep(deep, yes, &distfiles_question(dir)),
                    |path| utils::sudo_sweep_resolved(path, utils::Sweep::Files),
                ));
            }
            // Also sweep failed-build leftovers under $PORTAGE_TMPDIR/portage —
            // interrupted/failed emerges leave gigabytes of half-built trees
            // there that portage never reuses. Guarded (no build running, path
            // validated); measured separately from the distfiles cache.
            extra_freed += clean_portage_tmp(dry_run);
        }

        Distro::Solus => {
            if utils::sudo_quiet("eopkg", &["delete-cache"]) {
                utils::success("eopkg cache cleaned");
            } else {
                utils::error("eopkg delete-cache failed");
            }
        }

        Distro::Clear => {
            // swupd has its own cache-cleaning subcommand that understands the
            // version/age heuristics for what's safe to drop. `swupd clean`
            // removes staged files and stale metadata; `--all` (deep) also drops
            // recent manifests. Prefer it over a raw `rm` of the staged dir so we
            // don't fight swupd's own bookkeeping.
            if utils::which_trusted("swupd") {
                let mut args = vec!["clean"];
                if deep {
                    args.push("--all");
                }
                if utils::sudo_quiet("swupd", &args) {
                    utils::success("swupd cache cleaned");
                } else {
                    utils::error("swupd clean failed");
                }
            } else {
                utils::skip("swupd not found — skipped");
            }
        }

        Distro::Unknown => {}
    }

    let size_after = cache_dir.as_ref().map(|p| utils::dir_size(p)).unwrap_or(0);
    let freed = size_before.saturating_sub(size_after) + extra_freed;
    if freed > 0 {
        utils::info(&format!(
            "Package cache freed: {}",
            utils::format_size(freed).green()
        ));
    }
    freed
}

/// What may be done about something that is only done with a yes: the orphaned
/// packages that were listed, what is inside a cache that the environment moved.
#[derive(Debug, PartialEq, Eq)]
enum Consent {
    /// Go ahead: `--yes`, or a person said so.
    Given,
    /// A person was asked, and said no.
    Refused,
    /// There was no one to ask.
    NoOneToAsk,
}

/// Whether something that is only done with a yes may be done. `--yes` is the
/// answer for unattended runs. `--json` has no one to ask, so it needs `--yes`
/// too: the format of the output is no reason to remove anything. Otherwise a
/// person is asked.
fn consent(yes: bool, json: bool, ask: impl FnOnce() -> bool) -> Consent {
    if yes {
        Consent::Given
    } else if json {
        Consent::NoOneToAsk
    } else if ask() {
        Consent::Given
    } else {
        Consent::Refused
    }
}

/// [`consent`] for the orphaned packages of a run: asks on the terminal, and says
/// so when there was no one to ask, which is a step that was not done.
fn may_remove_orphans(yes: bool) -> bool {
    let answer = consent(yes, utils::is_json(), || {
        utils::confirm("Remove orphaned packages? [y/N]:")
    });
    match answer {
        Consent::Given => true,
        Consent::Refused => false,
        Consent::NoOneToAsk => {
            utils::error("Orphaned packages not removed without --yes (--json cannot ask)");
            false
        }
    }
}

/// How `--orphans` goes about it where the package manager finds and removes the
/// orphans in one command.
#[derive(Debug, PartialEq, Eq)]
enum Autoremoval<'a> {
    /// `--yes`: run it with these arguments, and it asks nothing.
    Unattended(&'a [&'a str]),
    /// A person is there: run it with these, so that it shows what it would
    /// remove and asks.
    Asking(&'a [&'a str]),
    /// `--json` without `--yes`.
    Json,
    /// No terminal to answer on, and no `--yes`: a timer, a cron job, a pipe.
    NoTerminal,
}

fn autoremoval<'a>(
    unattended: &'a [&'a str],
    asking: &'a [&'a str],
    yes: bool,
    json: bool,
    terminal: bool,
) -> Autoremoval<'a> {
    if yes {
        Autoremoval::Unattended(unattended)
    } else if json {
        Autoremoval::Json
    } else if terminal {
        Autoremoval::Asking(asking)
    } else {
        Autoremoval::NoTerminal
    }
}

/// Run the package manager's own removal of orphans, as [`autoremoval`] says.
/// Returns whether an unattended run of it failed: what a person is asked about
/// ends in a failing status when they say no, and that is not a failure.
fn autoremove(cmd: &str, unattended: &[&str], asking: &[&str], yes: bool) -> bool {
    let terminal = std::io::stdin().is_terminal();
    match autoremoval(unattended, asking, yes, utils::is_json(), terminal) {
        Autoremoval::Unattended(args) => {
            let removed = utils::sudo(cmd, args);
            if removed {
                utils::success("Orphan removal finished");
            }
            return !removed;
        }
        Autoremoval::Asking(args) => {
            if utils::sudo(cmd, args) {
                utils::success("Orphan removal finished");
            } else {
                utils::warning("Orphaned packages were not removed");
            }
        }
        Autoremoval::Json => {
            utils::error("Orphaned packages not removed without --yes (--json cannot ask)");
        }
        Autoremoval::NoTerminal => {
            utils::skip("Orphaned packages not removed: nobody to ask here, --yes removes them");
        }
    }
    false
}

/// "Found N orphan(s):" and the names under it, one to a line: what a person
/// reads before they are asked whether to remove them.
fn show_orphans<S: AsRef<str>>(pkgs: &[S]) {
    utils::info(&format!("Found {} orphan(s):", pkgs.len()));
    for pkg in pkgs {
        utils::plain(&format!("      {} {}", "\u{2022}".dimmed(), pkg.as_ref()));
    }
}

/// Every package `pacman -Rs` would remove for `orphans`: them, and the
/// dependencies nothing else needs. `None` when pacman cannot say.
fn pacman_removal_set(orphans: &[&str]) -> Option<Vec<String>> {
    let mut args = vec!["-Rs", "--print", "--print-format", "%n"];
    args.extend(orphans);
    match utils::list_trusted("pacman", &args, utils::WhenEmpty::Exit1) {
        utils::Listing::Found(out) => Some(out.lines().map(str::to_string).collect()),
        utils::Listing::Nothing | utils::Listing::Failed => None,
    }
}

/// The packages of `all` that the list of orphans did not name.
fn show_taken_along(orphans: &[&str], all: &[String]) {
    let more: Vec<&String> = all
        .iter()
        .filter(|pkg| !orphans.contains(&pkg.as_str()))
        .collect();
    if more.is_empty() {
        return;
    }
    utils::info(&format!(
        "Removing them also removes {} package(s) that only they needed:",
        more.len()
    ));
    for pkg in more {
        utils::plain(&format!("      {} {pkg}", "\u{2022}".dimmed()));
    }
}

/// The rule under the header of a zypper table: dashes, and a plus where one
/// column ends and the next begins.
fn is_zypper_rule(line: &str) -> bool {
    let line = line.trim();
    line.contains('+') && line.chars().all(|c| c == '-' || c == '+')
}

/// The names in the table that `zypper packages` prints: a header row, a rule
/// under it, and a row for each package with its status (`i` for an installed
/// one), repository, name, version and architecture between bars.
///
/// The table is found by its shape and not by what it says. A row is a line under
/// the rule that has as many columns as the rule and an installed status, and the
/// name is in its third column. The header is never read, so what language it is
/// in does not matter, and a package with "Name" in its name, `perl-Sub-Name`, is
/// a package. What zypper prints around the table ("Loading repository data...",
/// "No packages found.") names nothing. A package listed twice is one.
fn zypper_table_names(listing: &str) -> Vec<String> {
    let mut lines = listing.lines();
    let Some(rule) = lines.find(|line| is_zypper_rule(line)) else {
        return Vec::new();
    };
    let columns = rule.matches('+').count() + 1;
    let mut names: Vec<String> = Vec::new();
    for line in lines {
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        if cells.len() != columns || !cells[0].starts_with('i') {
            continue;
        }
        let Some(name) = cells.get(2).copied().filter(|name| !name.is_empty()) else {
            continue;
        };
        if !names.iter().any(|seen| seen == name) {
            names.push(name.to_string());
        }
    }
    names
}

/// The packages that `zypper packages --unneeded` lists: installed as
/// dependencies, and needed by nothing that is installed now. `None` when zypper
/// could not be asked, which has been said.
///
/// This is what apt and dnf take with `autoremove`. It is not what
/// `zypper packages --orphaned` lists: that is every installed package that no
/// enabled repository offers, which is software from a repository that was
/// removed or is switched off, an RPM installed from a file, a package the
/// distribution stopped shipping. None of it is left over, and with the
/// repositories off it is nearly everything.
///
/// A zypper that is locked by another zypper or by YaST prints nothing on stdout
/// either: that is not "no orphans".
fn zypper_unneeded() -> Option<Vec<String>> {
    match utils::list_trusted(
        "zypper",
        &["packages", "--unneeded"],
        utils::WhenEmpty::Exit0,
    ) {
        utils::Listing::Found(out) => Some(zypper_table_names(&out)),
        utils::Listing::Nothing => Some(Vec::new()),
        utils::Listing::Failed => None,
    }
}

pub fn orphans(distro: &Distro, dry_run: bool, yes: bool) -> u64 {
    utils::section("Orphaned Packages");

    // Atomic (OSTree) and image-based read-only systems don't have "orphans" in
    // the traditional sense — packages are part of the OS image, not
    // individually installed, so there's nothing to autoremove. Skip cleanly
    // rather than running a package-manager command that would fail or mislead.
    if crate::detect::is_ostree() {
        utils::skip("Atomic system — packages are part of the OS image, no orphans to remove");
        return 0;
    }
    if crate::detect::is_readonly_rootfs() {
        utils::skip("Immutable/read-only system — package removal handled by atomic updates");
        return 0;
    }

    if *distro == Distro::Unknown {
        utils::skip("Unknown distribution — skipped");
        return 0;
    }

    match distro {
        Distro::Arch => {
            // Exit 1 with no output is how `pacman -Qdtq` says there are none; a
            // database it cannot read is the same exit status, told apart by its
            // `error:` line.
            let out = match utils::list_trusted("pacman", &["-Qdtq"], utils::WhenEmpty::Exit1) {
                utils::Listing::Found(out) => out,
                utils::Listing::Nothing => {
                    utils::success("No orphans found");
                    return 0;
                }
                utils::Listing::Failed => {
                    utils::error("Could not list orphaned packages (pacman -Qdtq failed)");
                    return 0;
                }
            };
            let pkgs: Vec<&str> = out.lines().collect();
            show_orphans(&pkgs);
            // Removing them recursively takes what only they needed as well,
            // and nobody can agree to that without seeing it.
            let Some(all) = pacman_removal_set(&pkgs) else {
                utils::error(
                    "Could not list what removing them takes along (pacman -Rs --print \
                     failed), so nothing was removed",
                );
                return 0;
            };
            show_taken_along(&pkgs, &all);
            if dry_run {
                utils::info("[DRY RUN] Would remove above packages");
                return 0;
            }
            if may_remove_orphans(yes) {
                // No `-s`: the packages named above and no others, or nothing at
                // all if what needs what has changed since they were listed.
                let mut args: Vec<&str> = vec!["-Rn", "--noconfirm"];
                args.extend(all.iter().map(String::as_str));
                if utils::sudo("pacman", &args) {
                    utils::success("Orphans removed");
                } else {
                    utils::error("Failed to remove some orphans");
                }
            }
        }

        Distro::Debian => {
            if dry_run {
                utils::info("[DRY RUN] Would run: apt-get autoremove");
                return 0;
            }
            utils::info("Running autoremove...");
            if autoremove("apt-get", &["autoremove", "-y"], &["autoremove"], yes) {
                utils::error("Autoremove failed");
            }
        }

        Distro::Fedora => {
            let pm = if utils::which_trusted("dnf") {
                "dnf"
            } else {
                "yum"
            };
            if dry_run {
                utils::info(&format!("[DRY RUN] Would run: {} autoremove", pm));
                return 0;
            }
            utils::info("Running autoremove...");
            if autoremove(pm, &["autoremove", "-y"], &["autoremove"], yes) {
                utils::error("Autoremove failed");
            }
        }

        Distro::Suse => {
            let Some(pkgs) = zypper_unneeded() else {
                utils::error(
                    "Could not list orphaned packages (zypper packages --unneeded failed)",
                );
                return 0;
            };
            if pkgs.is_empty() {
                utils::success("No orphans found");
                return 0;
            }
            show_orphans(&pkgs);
            if dry_run {
                utils::info("[DRY RUN] Would remove above packages");
                return 0;
            }
            if may_remove_orphans(yes) {
                // Exactly the packages that were shown, and no more: what only
                // they needed is not named anywhere a person looked.
                let mut args: Vec<&str> = vec!["remove", "-y"];
                args.extend(pkgs.iter().map(String::as_str));
                if utils::sudo("zypper", &args) {
                    utils::success("Orphans removed");
                    // The list is one layer deep: a package that only the ones
                    // just removed needed is unneeded now, and was not before.
                    let more = zypper_unneeded().map_or(0, |left| left.len());
                    if more > 0 {
                        utils::info(&format!(
                            "{more} more package(s) are unneeded now. Run --orphans again to see them"
                        ));
                    }
                } else {
                    utils::error("Failed to remove orphans");
                }
            }
        }

        Distro::Nix => {
            utils::info("NixOS handles orphans via garbage collection (already covered)");
        }

        Distro::Void => {
            if dry_run {
                utils::info("[DRY RUN] Would run: xbps-remove -o");
                return 0;
            }
            utils::info("Removing orphans...");
            // `xbps-remove -o` exits 0 when there is nothing to remove (checked
            // on Void), so a failing status is a failure, and a zero one does
            // not say anything was removed.
            if autoremove("xbps-remove", &["-o", "-y"], &["-o"], yes) {
                utils::error("xbps-remove -o failed");
            }
        }

        Distro::Alpine => {
            // apk has no separate "autoremove": it prunes now-unneeded
            // dependencies automatically whenever a package is removed with
            // `apk del`. There is nothing to collect after the fact, so the
            // old "not supported" wording was misleading — say what's true.
            utils::success(
                "apk removes unused dependencies automatically on 'apk del' — nothing to clean",
            );
        }

        Distro::Gentoo => {
            if dry_run {
                utils::info("[DRY RUN] Would run: emerge --depclean");
                return 0;
            }
            utils::info("Running depclean...");
            if autoremove("emerge", &["--depclean"], &["--ask", "--depclean"], yes) {
                utils::error("Depclean failed");
            }
        }

        Distro::Solus => {
            if dry_run {
                utils::info("[DRY RUN] Would remove orphans");
                return 0;
            }
            utils::info("Removing orphans...");
            // A warning rather than an error: what `eopkg remove-orphans` exits
            // with when there are none is not something we could check.
            if autoremove("eopkg", &["remove-orphans", "-y"], &["remove-orphans"], yes) {
                utils::warning("No orphans or removal failed");
            }
        }

        Distro::Clear => {
            utils::info("Clear Linux auto-manages dependencies via swupd bundles");
        }

        Distro::Unknown => {}
    }

    0
}

/// Clean the cache of every installed AUR helper.
///
/// One line per helper with its own freed figure, rather than a single merged
/// total: if a helper stops cleaning properly, a permanently-zero line next to
/// a working one makes that visible immediately, where a combined number would
/// hide it.
pub fn aur_cache(helpers: &[AurHelper], deep: bool, dry_run: bool, yes: bool) -> u64 {
    utils::section("AUR Cache");

    if helpers.is_empty() {
        utils::skip("No AUR helper found — skipped");
        return 0;
    }

    if dry_run {
        for h in helpers {
            match if deep { h.deep_clean } else { h.clean } {
                Some(args) => utils::info(&format!(
                    "[DRY RUN] Would run: {} {}",
                    h.bin,
                    args.join(" ")
                )),
                None => {
                    for dir in prune_targets(h, deep) {
                        utils::info(&format!("[DRY RUN] Would clear: {}/{}", h.bin, dir));
                    }
                }
            }
        }
        return 0;
    }

    // Every helper cleans the shared pacman cache as well, so an interrupted
    // download's leftovers would make each of them print the `Error reading
    // fd 7` noise. One sweep up front covers all of them —
    // see `cleanup_pacman_partial_downloads`.
    cleanup_pacman_partial_downloads();

    helpers.iter().map(|h| clean_one_helper(h, deep, yes)).sum()
}

/// The helper's own cache directory. Goes through [`user_cache_base`] so
/// `XDG_CACHE_HOME` is honoured — building `~/.cache` by hand here would miss a
/// relocated cache and report 0 B freed on every run.
///
/// `Err` says why there is none, ready to follow the helper's name.
fn helper_cache_dir(h: &AurHelper) -> Result<PathBuf, String> {
    helper_dir_in(user_cache_base(), h)
}

fn helper_dir_in(base: CacheBase, h: &AurHelper) -> Result<PathBuf, String> {
    match base {
        // Absent still yields a path: there is simply nothing in it to prune.
        CacheBase::Standard(base) | CacheBase::Relocated(base) | CacheBase::Absent(base) => {
            Ok(base.join(h.bin))
        }
        CacheBase::Refused(why) => Err(format!("refusing to touch {why}")),
        CacheBase::Unknown => Err("cannot determine cache directory".to_string()),
    }
}

/// Subdirectories to clear for a helper we prune by hand. The re-download-
/// costing ones are only included under `--deep`, matching how `--dev` gates
/// its own caches.
fn prune_targets(h: &AurHelper, deep: bool) -> Vec<&'static str> {
    let mut dirs: Vec<&'static str> = h.prune_dirs.to_vec();
    if deep {
        dirs.extend_from_slice(h.prune_dirs_deep);
    }
    dirs
}

/// Clean a single helper and report its result. Split out so the per-helper
/// loop above stays readable.
fn clean_one_helper(h: &AurHelper, deep: bool, yes: bool) -> u64 {
    if !helper_launchable(h, &utils::which_trusted) {
        // Found on `$PATH`, which is how helpers are detected (so that their
        // cache is spared elsewhere), but a command is only started from a
        // system directory. Say so instead of reporting a failed `-Sc`.
        utils::skip(&format!(
            "{} is not in a system directory (/usr/bin and the like), so it is not run",
            h.bin
        ));
        return 0;
    }
    clean_helper_at(helper_cache_dir(h), h, deep, yes)
}

/// Whether the helper can be started: one that has a command of its own has to
/// be found by `resolves`; one cleaned by hand (aura) is never started.
fn helper_launchable(h: &AurHelper, resolves: &dyn Fn(&str) -> bool) -> bool {
    h.clean.is_none() || resolves(h.bin)
}

/// [`clean_one_helper`] with the cache directory decided by the caller.
fn clean_helper_at(
    cache_dir: Result<PathBuf, String>,
    h: &AurHelper,
    deep: bool,
    yes: bool,
) -> u64 {
    let mark = utils::failure_count();
    let size_before = cache_dir.as_ref().map(|p| utils::dir_size(p)).unwrap_or(0);

    match h.clean {
        // Helpers with a real clean command: let the helper do it, so its own
        // bookkeeping stays consistent.
        Some(args) => {
            if !utils::run_quiet(h.bin, args) {
                utils::error(&format!("{} {} failed", h.bin, args.join(" ")));
                return 0;
            }
            if let Some(deep_args) = h.deep_clean {
                if should_deep(
                    deep,
                    yes,
                    &format!(
                        "Run {} {}? (removes ALL cached AUR packages) [y/N]:",
                        h.bin,
                        deep_args.join(" ")
                    ),
                ) && !utils::run_quiet(h.bin, deep_args)
                {
                    utils::error(&format!("{} {} failed", h.bin, deep_args.join(" ")));
                }
            }
        }
        // Helpers with no usable clean command (aura): clear the specific
        // build/tarball subdirectories ourselves. Never the whole cache dir —
        // that would take `snapshots/` with it.
        None => {
            let base = match cache_dir.as_ref() {
                Ok(base) => base,
                Err(why) => {
                    utils::error(&format!("{}: {why}", h.bin));
                    return 0;
                }
            };
            for dir in prune_targets(h, deep) {
                let target = base.join(dir);
                if target.is_dir() {
                    utils::rm_contents(&target);
                }
            }
        }
    }

    let size_after = cache_dir.as_ref().map(|p| utils::dir_size(p)).unwrap_or(0);
    let freed = size_before.saturating_sub(size_after);
    if let Some(line) = helper_summary(h.bin, freed, utils::failure_count() > mark) {
        utils::success(&line);
    }
    freed
}

/// The line a helper's cleanup ends with: what it freed, or that there was
/// nothing to free. A cleanup that has just reported a failure says no more:
/// "already clean" under a red line is not what happened (`paru -Sc` failing
/// leaves the cache exactly as dirty as it was).
fn helper_summary(bin: &str, freed: u64, failed: bool) -> Option<String> {
    if freed > 0 {
        Some(format!(
            "{bin} — freed {}",
            utils::format_size(freed).green()
        ))
    } else if failed {
        None
    } else {
        Some(format!("{bin} — already clean"))
    }
}

/// How `xbps-remove -O` / `-OO` went. `default_cache_exists` says whether
/// /var/cache/xbps is there: when it is not, the command exits 1 although there
/// is nothing to clean (checked on Void), and that is not a failure.
fn xbps_verdicts(
    flag: &str,
    ran_ok: bool,
    clean_all: bool,
    default_cache_exists: bool,
) -> Vec<Verdict> {
    if ran_ok {
        let mut out = vec![done("xbps cache cleaned")];
        if !clean_all {
            out.push(skipped(
                "Cached current versions kept — remove them with --deep",
            ));
        }
        out
    } else if !default_cache_exists {
        vec![skipped("No xbps cache directory — nothing to clean")]
    } else {
        vec![failed(&format!("xbps-remove {flag} failed"))]
    }
}

/// How the Alpine cache cleaning went: `cleaned` is `apk cache clean`, `purge`
/// whether the user asked for the rest to go as well, and `purged` the result of
/// deleting it (`None` when that was not attempted).
fn apk_verdicts(cleaned: bool, purge: bool, purged: Option<bool>) -> Vec<Verdict> {
    let mut out = Vec::new();
    if !cleaned {
        out.push(failed("apk cache clean failed"));
    }
    match purged {
        Some(true) => out.push(done("apk cache cleared")),
        Some(false) => out.push(failed("Could not clear /var/cache/apk")),
        None if cleaned => {
            out.push(done("apk cache cleaned"));
            if !purge {
                out.push(skipped(
                    "Cached current versions kept — remove them with --deep",
                ));
            }
        }
        None => {}
    }
    out
}

/// How the Flatpak clean-up went: whether each installation's `uninstall
/// --unused` worked, and how many refs are gone since before.
fn flatpak_verdicts(user_ok: bool, system_ok: bool, removed: usize) -> Vec<Verdict> {
    let mut out = Vec::new();
    match removed {
        0 if user_ok && system_ok => out.push(done("No unused runtimes")),
        0 => {}
        n => out.push(done(&format!("Removed {n} unused runtime(s)"))),
    }
    if !user_ok {
        out.push(failed(
            "flatpak uninstall --unused failed (user installation)",
        ));
    }
    if !system_ok {
        out.push(failed(
            "flatpak uninstall --unused failed (system installation)",
        ));
    }
    out
}

/// Number of installed Flatpak refs across both the user and system
/// installations. `--columns=ref` keeps the output one machine-stable token per
/// line, with no header, so counting non-empty lines is enough. A failed or
/// missing `flatpak` yields 0, which makes the caller's before/after difference
/// 0 — it reports "no unused runtimes" rather than inventing a count.
fn flatpak_ref_count() -> usize {
    utils::capture_trusted("flatpak", &["list", "--columns=ref"])
        .map(|out| out.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}

/// The `find` that removes flatpak's leftovers from `tmp`: the
/// `flatpak-cache-XXXXXX` directories it makes directly in it.
///
/// Only directly in it. `/var/tmp` is where everyone keeps things that must
/// survive a reboot, and without `-maxdepth 1` this ran as root over all of it,
/// taking with it a directory called `flatpak-cache-notes` that somebody's
/// project happened to have.
///
/// Only directories, which is what flatpak makes there. `/var/tmp` is open to
/// everyone, and a file or a link with that name is somebody else's.
fn flatpak_leftovers_args(tmp: &str) -> Vec<&str> {
    vec![
        tmp,
        "-maxdepth",
        "1",
        "-type",
        "d",
        "-name",
        "flatpak-cache-*",
        "-exec",
        "rm",
        "-rf",
        "{}",
        "+",
    ]
}

pub fn flatpak(deep: bool, dry_run: bool) -> u64 {
    utils::section("Flatpak");

    if dry_run {
        utils::info("[DRY RUN] Would clean Flatpak unused runtimes & cache");
        if deep {
            utils::info("[DRY RUN] Would also repair Flatpak installation");
        }
        return 0;
    }

    // Count installed refs around the uninstall instead of reading flatpak's
    // own words. "Nothing unused to uninstall" is a translated string, so
    // matching it would silently stop working outside an English locale;
    // counting lines works everywhere. Both scopes are collapsed into one
    // number because the user/system split is an implementation detail — what
    // they want to know is how many runtimes went away.
    let before = flatpak_ref_count();

    // One installation at a time. A bare `flatpak uninstall` reaches for both:
    // run as the user it also asks for the system installation, which needs an
    // authorisation we do not mean to ask for, and run as root it also takes
    // root's own user installation, which nobody asked about.
    let user_ok = utils::run_quiet("flatpak", &["uninstall", "--user", "--unused", "-y"]);
    let system_ok = utils::sudo_quiet("flatpak", &["uninstall", "--system", "--unused", "-y"]);
    say(flatpak_verdicts(
        user_ok,
        system_ok,
        before.saturating_sub(flatpak_ref_count()),
    ));

    if deep {
        if utils::sudo_quiet("flatpak", &["repair"]) {
            utils::success("Flatpak installation repaired");
        } else {
            utils::error("Flatpak repair failed");
        }
    }

    // What is left is flatpak's temporary directories, which an install or an
    // update that is running now works in.
    let mut installations = vec![PathBuf::from("/var/lib/flatpak")];
    installations
        .extend(utils::home_dir().map(|home| PathBuf::from(home).join(".local/share/flatpak")));
    if flatpak_is_busy(&installations, Path::new("/var/tmp")) {
        utils::skip("Flatpak is installing or updating, so its temporary files were left");
        return 0;
    }

    let mut freed = 0u64;
    if let Some(home) = utils::home_dir() {
        let fp_cache = PathBuf::from(&home).join(".local/share/flatpak/repo/tmp");
        if fp_cache.exists() {
            let size = utils::dir_size(&fp_cache);
            if size > 0 {
                freed += utils::rm_contents(&fp_cache);
            }
        }
    }

    if !utils::sudo_quiet("find", &flatpak_leftovers_args("/var/tmp")) {
        utils::error("Could not remove flatpak's leftovers from /var/tmp");
    }

    let sys_fp_tmp = PathBuf::from("/var/lib/flatpak/repo/tmp");
    if sys_fp_tmp.exists()
        && !utils::sudo_sweep("/var/lib/flatpak/repo/tmp", utils::Sweep::Contents)
    {
        utils::error("Could not clear /var/lib/flatpak/repo/tmp");
    }

    // The runtime count above is already this section's result line, so only
    // add a second one when the tmp-dir sweep actually reclaimed something.
    if freed > 0 {
        utils::success(&format!("Freed {}", utils::format_size(freed).green()));
    }

    freed
}

/// How far below a temporary directory flatpak's and ostree's lock files are.
const LOCK_DEPTH: u32 = 4;

/// The files in `dir`, at most `depth` down, whose names end in `lock`.
fn lock_files(dir: &Path, depth: u32, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth > 0 {
                lock_files(&entry.path(), depth - 1, found);
            }
        } else if entry.file_name().to_string_lossy().ends_with("lock") {
            found.push(entry.path());
        }
    }
}

/// Whether one of the files that flatpak and ostree lock while they work is
/// among `locked`: the repository locks of each installation, and the lock files
/// inside the temporary directories that are about to be emptied.
fn holds_flatpak_lock(installations: &[PathBuf], var_tmp: &Path, locked: &HashSet<u64>) -> bool {
    let mut files = Vec::new();
    for installation in installations {
        files.push(installation.join("repo-lock"));
        files.push(installation.join("repo/.lock"));
        lock_files(&installation.join("repo/tmp"), LOCK_DEPTH, &mut files);
    }
    for entry in std::fs::read_dir(var_tmp).into_iter().flatten().flatten() {
        let theirs = entry
            .file_name()
            .to_string_lossy()
            .starts_with("flatpak-cache-");
        if theirs && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            lock_files(&entry.path(), LOCK_DEPTH, &mut files);
        }
    }
    files
        .iter()
        .any(|file| std::fs::metadata(file).is_ok_and(|md| locked.contains(&md.ino())))
}

/// Whether flatpak is downloading or deploying something now. An installation of
/// the whole system through flatpak's helper downloads into a mount that
/// `revokefs-fuse` serves, so that program running says so too. When the locks
/// cannot be read it is taken to be busy.
fn flatpak_is_busy(installations: &[PathBuf], var_tmp: &Path) -> bool {
    let Ok(locked) = running::locked_files() else {
        return true;
    };
    holds_flatpak_lock(installations, var_tmp, &locked)
        || running::processes().is_ok_and(|all| {
            all.iter()
                .any(|process| process.is_program("revokefs-fuse", None))
        })
}

/// The disabled revisions in the output of `snap list --all`, as
/// `(name, revision)`.
///
/// The table is `Name Version Rev Tracking Publisher Notes`, and a revision that
/// has been replaced says `disabled` among its notes, which are one word or
/// several joined by commas (`disabled`, `base,disabled`, `disabled,classic`).
/// Only that last column decides. The word anywhere on the line is not enough:
/// a snap called `disabled-notes`, or one whose publisher has it in its name, is
/// an active revision, and removing a revision is exactly what is asked of snapd
/// for each one found.
fn disabled_revisions(listing: &str) -> Vec<(&str, &str)> {
    listing
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            // Fewer than the six columns is not a row of the table.
            let notes = fields.last().filter(|_| fields.len() >= 6)?;
            notes
                .split(',')
                .any(|note| note == "disabled")
                .then(|| (fields[0], fields[2]))
        })
        .collect()
}

pub fn snap(dry_run: bool) -> u64 {
    utils::section("Snap");

    if dry_run {
        utils::info("[DRY RUN] Would remove disabled snap revisions & cache");
        return 0;
    }

    let listing = utils::list_trusted("snap", &["list", "--all"], utils::WhenEmpty::Exit0);
    let out = match &listing {
        utils::Listing::Found(out) => out.as_str(),
        _ => "",
    };
    let disabled = disabled_revisions(out);

    if listing == utils::Listing::Failed {
        // Not "no disabled revisions": snapd could not be asked.
        utils::error("Could not list snaps (snap list --all failed)");
    } else if disabled.is_empty() {
        utils::info("No disabled snap revisions found");
    } else {
        utils::info(&format!("Found {} disabled revision(s)", disabled.len()));
        for (name, rev) in &disabled {
            utils::info(&format!("Removing {} (rev {})...", name, rev));
            if utils::sudo_quiet("snap", &["remove", name, "--revision", rev]) {
                utils::success(&format!("Removed {} rev {}", name, rev));
            } else {
                utils::error(&format!("Failed to remove {} rev {}", name, rev));
            }
        }
    }

    let mut freed = 0u64;
    let snap_cache = PathBuf::from("/var/lib/snapd/cache");
    if snap_cache.exists() {
        // snapd keeps its cache closed to everybody but root.
        let swept = sweep_measured(
            &snap_cache,
            utils::hides_from_us(&snap_cache),
            &utils::size_as_root,
            &|dir| utils::sudo_sweep(dir, utils::Sweep::Files),
        );
        if let Some(swept) = swept {
            freed += swept.freed.unwrap_or(0);
            if !swept.removed {
                utils::error("Could not clear /var/lib/snapd/cache");
            } else if let Some(got) = swept.freed {
                utils::success(&format!("Freed {}", utils::format_size(got).green()));
            } else {
                utils::success("snapd cache cleared");
            }
        }
    }

    freed
}

/// How much journal we keep. `journalctl --vacuum-size` takes the suffixed
/// form; the byte value is what we compare the current usage against.
const JOURNAL_LIMIT: &str = "50M";
const JOURNAL_LIMIT_BYTES: u64 = 50 * 1024 * 1024;

/// Pull the byte count out of `journalctl --disk-usage`.
///
/// The command answers with a whole sentence — "Archived and active journals
/// take up 48.1M in the file system." — so the old code printed that sentence
/// verbatim after its own "Current usage:" label, which read as duplicated and
/// swallowed most of the line width.
///
/// We scan for the first token that looks like a size (digits, optional
/// decimal, optional unit suffix) rather than matching the sentence, because
/// systemd translates its output: on a non-English locale the words change but
/// the number does not. Anything we cannot parse returns `None`, and the caller
/// then vacuums unconditionally — exactly the old behaviour, so a locale we
/// did not anticipate degrades to correct-but-chattier rather than to wrong.
/// Convert a numeric string plus a separate unit into bytes.
/// Shared by the journal and Nix parsers, which differ only in how the two
/// halves are written (`48.1M` versus `2.3 MiB`).
fn size_to_bytes(num: &str, unit: &str) -> Option<u64> {
    let value: f64 = num.parse().ok()?;
    let multiplier = match unit {
        "" | "B" => 1.0,
        "K" | "KB" | "KiB" => 1024.0,
        "M" | "MB" | "MiB" => 1024.0 * 1024.0,
        "G" | "GB" | "GiB" => 1024.0 * 1024.0 * 1024.0,
        "T" | "TB" | "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((value * multiplier) as u64)
}

/// Pull the freed byte count out of `nix-collect-garbage` output, whose last
/// line reads `1110 store paths deleted, 2.3 MiB freed`.
///
/// Nix computes this while deleting, from the size of each store path it
/// actually removes — so unlike a before/after directory walk it is exact, and
/// unaffected by CoW, thin provisioning or anything else at the filesystem
/// layer. It also saves walking `/nix/store`, which on a real NixOS install is
/// tens of gigabytes and hundreds of thousands of files.
///
/// Anchored on the word `freed` and read backwards, because the line starts with
/// a *different* number (the path count) that a first-number-wins parser would
/// grab instead. Returns `None` if the wording changes, and the caller then falls
/// back to measuring.
fn parse_nix_freed(text: &str) -> Option<u64> {
    for line in text.lines().rev() {
        let mut tokens = line.split_whitespace().collect::<Vec<_>>();
        // Expect `... <value> <unit> freed`; drop the trailing keyword.
        if tokens.last() != Some(&"freed") {
            continue;
        }
        tokens.pop();
        let unit = tokens.pop()?;
        let num = tokens.pop()?.trim_end_matches(',');
        return size_to_bytes(num, unit);
    }
    None
}

fn parse_journal_usage(text: &str) -> Option<u64> {
    for token in text.split_whitespace() {
        let token = token.trim_end_matches(['.', ',']);
        let split = token.find(|c: char| !c.is_ascii_digit() && c != '.');
        let (num, unit) = match split {
            Some(i) => token.split_at(i),
            None => (token, ""),
        };
        if let Some(bytes) = size_to_bytes(num, unit) {
            return Some(bytes);
        }
    }
    None
}

pub fn journal(dry_run: bool) -> u64 {
    utils::section("Journal");

    if !utils::which_trusted("journalctl") {
        utils::skip("journalctl not found — skipped");
        return 0;
    }

    let raw_usage = utils::capture_trusted("journalctl", &["--disk-usage"]);
    let usage_bytes = raw_usage.as_deref().and_then(parse_journal_usage);
    let usage_label = usage_bytes.map(utils::format_size);

    // `--vacuum-size` bounds the *archived* journals, and `--disk-usage`
    // reports archived + active. So a total already under the limit guarantees
    // the archived part is too, and the vacuum provably has nothing to do.
    // Skipping it saves a privileged subprocess and three lines of
    // "freed 0B of archived journals from ..." that told the user nothing.
    if let (Some(bytes), Some(label)) = (usage_bytes, &usage_label) {
        if bytes <= JOURNAL_LIMIT_BYTES {
            utils::success(&format!(
                "Already under {} ({}) — nothing to vacuum",
                JOURNAL_LIMIT, label
            ));
            return 0;
        }
    }

    if dry_run {
        match &usage_label {
            Some(label) => utils::info(&format!(
                "[DRY RUN] Would vacuum journal to {} (currently {})",
                JOURNAL_LIMIT, label
            )),
            None => utils::info(&format!(
                "[DRY RUN] Would vacuum journal to {}",
                JOURNAL_LIMIT
            )),
        }
        return 0;
    }

    let journal_dir = PathBuf::from("/var/log/journal");
    let size_before = utils::dir_size(&journal_dir);

    if !utils::sudo_quiet("journalctl", &[&format!("--vacuum-size={}", JOURNAL_LIMIT)]) {
        utils::error("Journal vacuum failed");
        return 0;
    }

    let size_after = utils::dir_size(&journal_dir);
    let freed = size_before.saturating_sub(size_after);

    // `/var/log/journal` is root-owned and typically unreadable to us, so
    // `dir_size` returns 0 and the difference is 0 even when the vacuum did
    // remove data. Report the measurement only when we actually have one.
    if freed > 0 {
        utils::success(&format!(
            "Vacuumed to {} — freed {}",
            JOURNAL_LIMIT,
            utils::format_size(freed).green()
        ));
    } else {
        match &usage_label {
            Some(label) => {
                utils::success(&format!("Vacuumed to {} (was {})", JOURNAL_LIMIT, label))
            }
            None => utils::success(&format!("Vacuumed to {}", JOURNAL_LIMIT)),
        }
    }
    freed
}

pub fn trash(dry_run: bool) -> u64 {
    utils::section("Trash");

    let home = match utils::home_dir() {
        Some(h) => h,
        None => {
            utils::error("Cannot determine HOME directory");
            return 0;
        }
    };

    let trash_dirs = [
        PathBuf::from(&home).join(".local/share/Trash/files"),
        PathBuf::from(&home).join(".local/share/Trash/info"),
        PathBuf::from(&home).join(".Trash"),
    ];

    let mut total_size = 0u64;
    for dir in &trash_dirs {
        if dir.exists() {
            total_size += utils::dir_size(dir);
        }
    }

    if total_size == 0 {
        utils::success("Trash is empty");
        return 0;
    }

    utils::info(&format!(
        "Trash size: {}",
        utils::format_size(total_size).yellow()
    ));

    if dry_run {
        utils::info(&format!(
            "[DRY RUN] Would free {}",
            utils::format_size(total_size)
        ));
        return 0;
    }

    let mark = utils::failure_count();
    let mut freed = 0u64;
    for dir in &trash_dirs {
        if dir.exists() {
            freed += utils::rm_contents(dir);
        }
    }

    // `rm_contents` has reported what it could not remove.
    utils::say_freed(freed, mark);
    freed
}

// ══════════════════════════════════════════════════
//  Crash-dump cleanup (systemd-coredump + Apport)
// ══════════════════════════════════════════════════

/// Remove saved crash dumps. Two mechanisms are supported, each detected by the
/// existence of its directory (same spirit as `is_ostree`/`has_nix`):
///
///   * **systemd-coredump** — `/var/lib/systemd/coredump/`. Dumps are large
///     `.zst` blobs of a crashed process's memory. We remove the files directly
///     with a privileged `find … -type f -delete`. (`coredumpctl` has no
///     portable `delete` verb — it's absent on current systemd, e.g. v260 —
///     so relying on it silently fails; direct file removal is the one method
///     that works everywhere. The journal keeps brief metadata that shows as
///     `COREFILE=missing` until the journal next rotates — cosmetic, not data.)
///   * **Apport** — `/var/crash/` (Debian/Ubuntu). We delete only the top-level
///     `*.crash`/`*.uploaded` report *files*, never subdirectories: kdump stores
///     kernel `vmcore` dumps in dated subdirs there, and those are something the
///     admin configured on purpose — not routine cache.
///
/// Dumps can contain passwords and keys from the crashed process's memory, so
/// clearing them is also a small privacy win. Both directories are root-owned,
/// so deletion goes through sudo. Non-systemd, non-Apport systems (runit,
/// OpenRC, …) scatter `core` files in each process's cwd with no central
/// directory — nothing safe to sweep — so we simply report nothing to do.
pub fn coredumps(dry_run: bool) -> u64 {
    utils::section("Crash Dumps");

    let sd_dir = PathBuf::from("/var/lib/systemd/coredump");
    let apport_dir = PathBuf::from("/var/crash");
    let has_sd = sd_dir.exists();
    let has_apport = apport_dir.exists();

    if !has_sd && !has_apport {
        utils::skip("No crash-dump directory found — nothing to clean");
        return 0;
    }

    let mut freed = 0u64;

    // ── systemd-coredump ──
    if has_sd {
        let size = utils::dir_size(&sd_dir);
        if size == 0 {
            utils::success("systemd-coredump: already empty");
        } else if dry_run {
            utils::info(&format!(
                "[DRY RUN] Would clear systemd coredumps ({})",
                utils::format_size(size)
            ));
        } else {
            // Direct file removal — the only portable method. `coredumpctl`
            // has no `delete` verb on current systemd, so it can't be relied on.
            let removed = utils::sudo_sweep("/var/lib/systemd/coredump", utils::Sweep::Files);
            let after = utils::dir_size(&sd_dir);
            let got = size.saturating_sub(after);
            freed += got;
            if removed {
                utils::success(&format!(
                    "systemd coredumps cleared ({})",
                    utils::format_size(got).green()
                ));
            } else {
                utils::error("Could not clear every systemd coredump");
            }
        }
    }

    // ── Apport (/var/crash) ──
    if has_apport {
        // Measure only the flat report files we'd actually delete, so the
        // reported size never includes kdump vmcore subdirs we deliberately keep.
        let size = apport_report_size(&apport_dir);
        if size == 0 {
            utils::success("Apport: no crash reports to clean");
        } else if dry_run {
            utils::info(&format!(
                "[DRY RUN] Would clear Apport crash reports ({})",
                utils::format_size(size)
            ));
        } else {
            // -maxdepth 1 -type f: top-level report files only, never the
            // dated kdump subdirectories.
            let removed = utils::sudo_quiet(
                "find",
                &["/var/crash", "-maxdepth", "1", "-type", "f", "-delete"],
            );
            let after = apport_report_size(&apport_dir);
            let got = size.saturating_sub(after);
            freed += got;
            if removed {
                utils::success(&format!(
                    "Apport reports cleared ({})",
                    utils::format_size(got).green()
                ));
            } else {
                utils::error("Could not clear every Apport report");
            }
        }
    }

    freed
}

/// Total size of the top-level regular files directly inside `/var/crash`
/// (Apport reports). Excludes subdirectories so kdump's `vmcore` dumps, which
/// live in dated subdirs, are never counted or touched.
fn apport_report_size(dir: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && !p.is_symlink() {
                total += utils::dir_size(&p);
            }
        }
    }
    total
}

// ══════════════════════════════════════════════════
//  Filesystem TRIM (SSD/NVMe maintenance) — opt-in via --trim
// ══════════════════════════════════════════════════

/// Discard unused blocks on SSD/NVMe filesystems (`fstrim`). This is filesystem
/// *maintenance*, not cache cleanup, which is why it's a standalone `--trim`
/// flag and is NOT part of `--all` or `--deep`.
///
/// Safety choices baked in:
/// * `--fstab` trims only filesystems listed in `/etc/fstab` — the user's
///   permanent mounts — so transient removable/USB drives (whose bridge chips
///   often mishandle UNMAP) are skipped by construction.
/// * `fstrim` is synchronous, so it never hits the async-discard + NCQ firmware
///   corruption path that continuous `discard` mount options can.
/// * `fstrim` itself skips any filesystem that doesn't support discard, so this
///   is a safe no-op on HDDs.
pub fn trim(dry_run: bool, disk_type: crate::detect::DiskType) -> u64 {
    utils::section("Filesystem Trim");

    if !utils::which_trusted("fstrim") {
        utils::skip("fstrim not found (install util-linux) — skipped");
        return 0;
    }

    if dry_run {
        utils::info("[DRY RUN] Would run: fstrim --fstab --verbose");
        return 0;
    }

    if disk_type == crate::detect::DiskType::HDD {
        // Not an error — fstrim will simply no-op on rotational disks — but the
        // user should know TRIM only reclaims blocks on SSD/NVMe.
        utils::info("Root disk looks like an HDD — TRIM only benefits SSD/NVMe");
    }

    utils::info("Trimming fstab-listed filesystems (removable drives are skipped)...");
    if utils::sudo("fstrim", &["--fstab", "--verbose"]) {
        utils::success("Filesystems trimmed");
    } else {
        utils::error("fstrim failed (or no discard-capable filesystems)");
    }
    // TRIM frees blocks on the device, not measurable cache bytes, so it
    // contributes nothing to the run's freed-bytes total.
    0
}

// ══════════════════════════════════════════════════
//  Nix garbage collection — works on *any* distro that has /nix/store
// ══════════════════════════════════════════════════

/// How a round of `nix-collect-garbage` went: once as the user and, where a
/// daemon owns the store, once more as root (`system_ok` is `None` when that
/// second run does not apply).
fn nix_gc_verdicts(
    command: &str,
    done_msg: &str,
    user_ok: bool,
    system_ok: Option<bool>,
) -> Vec<Verdict> {
    let mut out = Vec::new();
    if !user_ok {
        out.push(failed(&format!("{command} failed (as your user)")));
    }
    if system_ok == Some(false) {
        out.push(failed(&format!("{command} failed (as root)")));
    }
    if user_ok && system_ok != Some(false) {
        out.push(done(done_msg));
    }
    out
}

/// `nix-store --optimise`: hard-link identical files in the store, unless the
/// disk makes that unreasonable.
///
/// The command walks the entire store, which on a spinning disk takes hours, so
/// there it is left for the user to start. Both ways of reaching it (NixOS, and
/// Nix on another distribution) come through here, and the command is written
/// nowhere else, so neither can run it on a disk the other skips.
///
/// A store that a daemon owns takes root. In a single-user install the store is
/// the user's own and the tool lives in the user's profile, which root's
/// trusted lookup cannot see: run as root it would not even be found.
///
/// `nix store --optimise`, which this used to run, is not a command: the flag
/// is spelled `nix store optimise` in the new CLI and `nix-store --optimise` in
/// the classic one (checked against Nix 2.35).
fn optimise_nix_store(multiuser: bool, disk_type: crate::detect::DiskType) {
    optimise_nix_store_with(disk_type, || {
        if multiuser {
            utils::sudo("nix-store", &["--optimise"])
        } else {
            utils::run_user("nix-store", &["--optimise"])
        }
    });
}

/// [`optimise_nix_store`] with the command passed in, so that a test can see
/// whether it is run.
fn optimise_nix_store_with(disk_type: crate::detect::DiskType, optimise: impl FnOnce() -> bool) {
    if disk_type == crate::detect::DiskType::HDD {
        utils::info(
            "Skipping store optimise on HDD (too slow). Run manually: nix-store --optimise",
        );
        return;
    }
    utils::info("Optimising Nix store (hard-linking identical files)...");
    if optimise() {
        utils::success("Store optimised");
    } else {
        utils::error("nix-store --optimise failed");
    }
}

/// Run Nix garbage collection. Detects multi-user vs single-user installs
/// and skips `nix-store --optimise` on HDDs because it is extremely slow.
pub fn nix_gc(deep: bool, dry_run: bool, yes: bool, disk_type: crate::detect::DiskType) -> u64 {
    utils::section("Nix GC");

    if !crate::detect::has_nix() {
        utils::skip("Nix not installed — skipped");
        return 0;
    }

    if dry_run {
        utils::info("[DRY RUN] Would run: nix-collect-garbage");
        if deep {
            utils::info("[DRY RUN] Would also delete old generations (-d)");
        }
        return 0;
    }

    // Nix prints what it freed on its last stdout line — `1110 store paths
    // deleted, 2.3 MiB freed` — counted from each store path as it deletes it.
    // That is exact and free, where measuring it ourselves means walking a store
    // that is routinely tens of gigabytes and hundreds of thousands of files,
    // twice. Runs whose output we capture contribute their reported total; the
    // ones that stay visible (they can take minutes, and silence would read as a
    // hang) contribute nothing rather than a guess.
    let mut freed = 0u64;

    let multiuser = crate::detect::nix_is_multiuser();

    utils::info("Collecting garbage (user)...");
    let user_gc = utils::capture_checked("nix-collect-garbage", &[]);
    if let Some(out) = &user_gc {
        freed += parse_nix_freed(out).unwrap_or(0);
    }

    let system_gc = multiuser.then(|| {
        utils::info("Collecting garbage (system)...");
        utils::sudo("nix-collect-garbage", &[])
    });
    say(nix_gc_verdicts(
        "nix-collect-garbage",
        "Garbage collected",
        user_gc.is_some(),
        system_gc,
    ));

    if should_deep(
        deep,
        yes,
        "Delete old Nix generations? (removes all but current) [y/N]:",
    ) {
        utils::info("Removing old generations...");
        let user_ok = utils::run_user("nix-collect-garbage", &["-d"]);
        let system_ok = multiuser.then(|| utils::sudo("nix-collect-garbage", &["-d"]));
        say(nix_gc_verdicts(
            "nix-collect-garbage -d",
            "Old generations removed",
            user_ok,
            system_ok,
        ));

        // `nix-collect-garbage -d` cleans the classic (nix-env) profile
        // generations but does NOT touch flake-profile history. On a flakes
        // setup those accumulate separately; `nix profile wipe-history` drops
        // the non-current versions of the default profile so their store paths
        // become collectable. Best-effort: only meaningful when the new `nix`
        // CLI with flakes support is present, and a no-op otherwise.
        //
        // This is the user's own profile history, so it runs as the user and
        // finds `nix` through the user's `$PATH`: a single-user install keeps it
        // in `~/.nix-profile/bin`, which the trusted lookup cannot see.
        if utils::which("nix") {
            // Best effort, with nothing to report: `nix profile` needs the
            // `nix-command` feature, which a stock install leaves off ("error:
            // experimental Nix feature 'nix-command' is disabled", Nix 2.35),
            // and that says nothing about the collection above.
            let _ = utils::run_user("nix", &["profile", "wipe-history"]);
        }

        optimise_nix_store(multiuser, disk_type);
    }

    if freed > 0 {
        utils::info(&format!(
            "Nix store freed: {}",
            utils::format_size(freed).green()
        ));
    }
    freed
}

#[cfg(test)]
mod tests;
