// ═══════════════════════════════════════════════════
//  Dev-tool cache cleanup
// ═══════════════════════════════════════════════════
//
// Each tool exposes a `scan_*` function that reports the size of its cache
// without touching anything, and a `clean_*` function that performs the
// cleanup. Splitting the two phases lets us print a nice summary first,
// then act — and lets the user see exactly what would be touched
// in `--dry-run`.
//
// Safety rules:
//
// * **Never** delete user-installed binaries (`~/.cargo/bin`,
//   `~/.npm/lib/node_modules`, etc.). Those are not caches.
// * **Never** delete poetry virtualenvs — only `~/.cache/pypoetry/cache`.
// * **pnpm** uses hard-linked stores; deleting the store directory by hand
//   silently breaks every existing `node_modules`. We must call
//   `pnpm store prune`.
// * **go**'s module cache is read-only; `rm -rf` fails. Use `go clean
//   -modcache`.
// * **deno**'s directory is not only a cache: `location_data` holds the
//   localStorage and the default KV database of the scripts that were run,
//   which no download brings back, and `deno clean` removes it with the rest.
//   Only `deps`, `gen` and `npm` are emptied, and `deno clean` is never run.
// * Anything that makes the next build download, compile or install again is
//   gated behind `--deep`. Re-extracting from a local `.crate` file doesn't
//   count as re-download.

use colored::Colorize;
use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::mounts::Mounts;
use crate::roots;
use crate::running;
use crate::utils;

// ─── Display ─────────────────────────────────────────

/// A single dev-tool's cache, with everything we need to render the
/// pre-cleanup summary table and to act on it.
pub struct DevCache {
    pub name: &'static str,
    pub size: u64,
    /// `true` if cleaning means downloading, compiling or installing again on
    /// the next build. Gated behind `--deep`.
    pub needs_redownload: bool,
    /// Short note shown in the summary (e.g. "store prune", "re-extract only").
    pub note: &'static str,
}

/// The variables that move a cache which `--dev` empties, and which
/// [`roots::check`] therefore looks at before anything is. `--doctor` says which
/// of them are set. A resolver below that starts to read another one belongs
/// here as well.
pub(crate) const MOVABLE_CACHES: &[&str] = &[
    "UV_CACHE_DIR",
    "DENO_DIR",
    "CCACHE_DIR",
    "GOMODCACHE",
    "GOPATH",
    "PIP_CACHE_DIR",
    "COMPOSER_CACHE_DIR",
    "NUGET_PACKAGES",
    "RUSTUP_HOME",
];

// ─── Path helpers ────────────────────────────────────

fn home_join(suffix: &str) -> Option<PathBuf> {
    utils::home_dir().map(|h| PathBuf::from(h).join(suffix))
}

/// A cache location that came from the environment (or from a tool reading it),
/// after [`roots::check`].
///
/// `UV_CACHE_DIR=$HOME` is one typo away, and a directory named this way is
/// emptied by `uv cache clean`, `go clean -modcache` or our own fallback without
/// anyone asking what it is. Locations built from `$HOME` by us skip the check:
/// they are fixed suffixes below a directory that is the user's by definition.
#[derive(Debug, PartialEq, Eq)]
enum Root {
    /// Not set, or nothing there: nothing to scan and nothing to say.
    Absent,
    /// Present, and not safe to clean. Carries what was refused and why.
    Refused(String),
    /// Safe to use.
    Dir(PathBuf),
}

impl Root {
    /// The directory, or `None` for either way of having none. Silent: refusals
    /// are reported once, by the scan (see [`reported`]).
    fn dir(self) -> Option<PathBuf> {
        match self {
            Root::Dir(path) => Some(path),
            Root::Absent | Root::Refused(_) => None,
        }
    }
}

/// Run a location the environment named through [`roots::check`]. `label` says
/// where it came from, for the message (`UV_CACHE_DIR=/x`).
fn env_root(label: &str, path: PathBuf) -> Root {
    match roots::check(&roots::Context::from_env(), &path, roots::Source::Env) {
        Ok(_) => Root::Dir(path),
        Err(roots::Reject::Missing) => Root::Absent,
        Err(roots::Reject::Unsafe(why)) => Root::Refused(format!("{label} — {why}")),
    }
}

/// Unwrap a [`Root`] for the scan, saying so when it was refused. Only
/// `scan_all` calls this, and it runs once per run, so a refusal is reported
/// once; the cleaners resolve the same locations again and stay quiet.
fn reported(root: Root) -> Option<PathBuf> {
    match root {
        Root::Dir(path) => Some(path),
        Root::Absent => None,
        Root::Refused(why) => {
            utils::error(&format!("Not cleaning {why}"));
            None
        }
    }
}

/// Resolve `pnpm store path` at runtime. Falls back to `~/.local/share/pnpm/store`
/// only if pnpm isn't on PATH.
///
/// The default location is checked first because asking pnpm costs ~280 ms — it
/// is a Node program, so the answer arrives after a full interpreter startup.
/// When the store is where pnpm puts it by default, that subprocess tells us
/// nothing we did not already know. A relocated store (`store-dir` in
/// `.npmrc`, or a pnpm-managed Node install) still falls through to asking.
fn pnpm_store_path() -> Option<PathBuf> {
    if let Some(default) = home_join(".local/share/pnpm/store") {
        if default.is_dir() {
            return Some(default);
        }
    }
    if utils::which("pnpm") {
        if let Some(out) = utils::capture("pnpm", &["store", "path"]) {
            if !out.is_empty() {
                return Some(PathBuf::from(out));
            }
        }
    }
    home_join(".local/share/pnpm/store")
}

/// Resolve `go env GOMODCACHE`. Falls back to `$GOPATH/pkg/mod` then `~/go/pkg/mod`.
///
/// `GOMODCACHE` and `GOPATH` are read from the environment first: when either is
/// set we already have the answer, and `go env` would only echo it back. Same
/// default-first shortcut as pnpm, though `go env` is cheap by comparison.
fn go_modcache_path() -> Root {
    for var in ["GOMODCACHE", "GOPATH"] {
        if let Ok(val) = std::env::var(var) {
            if !val.is_empty() {
                // GOPATH is a list, and the module cache lives under its first
                // entry. Joining the whole string made `/a:/b` into `/a:/b/pkg/mod`.
                let path = if var == "GOMODCACHE" {
                    PathBuf::from(&val)
                } else {
                    std::env::split_paths(&val)
                        .next()
                        .unwrap_or_default()
                        .join("pkg/mod")
                };
                return env_root(&format!("{var}={val}"), path);
            }
        }
    }
    if let Some(default) = home_join("go/pkg/mod") {
        if default.is_dir() {
            return Root::Dir(default);
        }
    }
    if utils::which("go") {
        if let Some(out) = utils::capture("go", &["env", "GOMODCACHE"]) {
            if !out.is_empty() {
                return env_root(
                    &format!("`go env GOMODCACHE` says {out}"),
                    PathBuf::from(out),
                );
            }
        }
    }
    home_join("go/pkg/mod").map_or(Root::Absent, Root::Dir)
}

/// Resolve `uv cache dir`. Falls back to `~/.cache/uv`, honouring
/// `UV_CACHE_DIR` and `XDG_CACHE_HOME` before spawning uv.
fn uv_cache_path() -> Root {
    if let Ok(val) = std::env::var("UV_CACHE_DIR") {
        if !val.is_empty() {
            return env_root(&format!("UV_CACHE_DIR={val}"), PathBuf::from(val));
        }
    }
    // uv's own default is `$XDG_CACHE_HOME/uv`. A relative XDG_CACHE_HOME is
    // invalid per the spec and ignored, as everywhere else.
    let default = match std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        Some(x) => env_root(&format!("XDG_CACHE_HOME={}", x.display()), x.join("uv")),
        None => home_join(".cache/uv").map_or(Root::Absent, Root::Dir),
    };
    if matches!(&default, Root::Dir(d) if d.is_dir()) {
        return default;
    }
    if utils::which("uv") {
        if let Some(out) = utils::capture("uv", &["cache", "dir"]) {
            if !out.is_empty() {
                return env_root(&format!("`uv cache dir` says {out}"), PathBuf::from(out));
            }
        }
    }
    default
}

/// Resolve `deno info` cache root. Falls back to `~/.cache/deno`.
fn deno_dir_path() -> Root {
    if let Ok(env) = std::env::var("DENO_DIR") {
        if !env.is_empty() {
            return env_root(&format!("DENO_DIR={env}"), PathBuf::from(env));
        }
    }
    home_join(".cache/deno").map_or(Root::Absent, Root::Dir)
}

/// conda's package caches: every directory in `pkgs_dirs` that `conda clean`
/// empties. They are read off the installation when nothing can have moved them
/// (see [`default_conda_dirs`]), and asked of `conda info --json` otherwise.
/// Falls back to `~/.conda/pkgs` when conda does not answer.
fn conda_cache_paths() -> Vec<PathBuf> {
    if let Some(conda) = utils::which_path("conda") {
        if let Some(home) = utils::home_dir() {
            let vars: Vec<_> = std::env::vars_os().collect();
            let system = CONDA_SYSTEM_CONFIG.map(Path::new);
            if let Some(dirs) = default_conda_dirs(&conda, Path::new(&home), &vars, &system) {
                return writable_conda_caches(dirs);
            }
        }
        if let Some(out) = utils::capture("conda", &["info", "--json"]) {
            if let Some(dirs) = parse_conda_pkgs_dirs(&out) {
                return writable_conda_caches(dirs.into_iter().map(PathBuf::from));
            }
        }
    }
    home_join(".conda/pkgs").into_iter().collect()
}

/// Where conda reads configuration for every user of the machine.
const CONDA_SYSTEM_CONFIG: [&str; 2] = ["/etc/conda", "/var/lib/conda"];

/// The installation a `conda` belongs to: `<root>/bin/conda` or
/// `<root>/condabin/conda`, through any links, in a tree of the usual shape.
fn conda_root(conda: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(conda).ok()?;
    let bin = real.parent()?;
    if !matches!(bin.file_name()?.to_str()?, "bin" | "condabin") {
        return None;
    }
    let root = bin.parent()?;
    let installed = ["condabin", "conda-meta", "pkgs"];
    installed
        .iter()
        .all(|dir| root.join(dir).is_dir())
        .then(|| root.to_path_buf())
}

/// The value of the environment variable `wanted` among `vars`.
fn var_of<'a>(vars: &'a [(OsString, OsString)], wanted: &str) -> Option<&'a OsString> {
    let found = vars.iter().find(|(name, _)| name == wanted);
    found.map(|(_, value)| value)
}

/// The files and `condarc.d` directories conda reads its configuration from.
fn conda_configs(
    root: Option<&Path>,
    home: &Path,
    vars: &[(OsString, OsString)],
    system: &[&Path],
) -> Vec<PathBuf> {
    let var = |wanted: &str| var_of(vars, wanted).map(PathBuf::from);
    let mut places: Vec<PathBuf> = system.iter().map(|dir| dir.to_path_buf()).collect();
    places.extend(root.map(Path::to_path_buf));
    places.extend(var("CONDA_ROOT"));
    places.extend(var("XDG_CONFIG_HOME").map(|dir| dir.join("conda")));
    places.push(home.join(".config/conda"));
    places.push(home.join(".conda"));
    places.extend(var("CONDA_PREFIX"));
    let mut configs: Vec<PathBuf> = places
        .iter()
        .flat_map(|dir| [".condarc", "condarc", "condarc.d"].map(|name| dir.join(name)))
        .collect();
    configs.push(home.join(".condarc"));
    configs.extend(var("CONDARC"));
    configs
}

/// The package caches conda uses when nothing says otherwise, `pkgs` in its
/// installation and `~/.conda/pkgs`, found without starting conda, which can
/// take 25 seconds from a cold hard disk.
///
/// `None`, and conda is asked, as soon as something could say otherwise: a
/// variable or a configuration file that may move the caches, a file that cannot
/// be read, or a `conda` that does not sit in an installation of the usual
/// shape. The configuration is not interpreted any further than that: what it
/// means is conda's business.
fn default_conda_dirs(
    conda: &Path,
    home: &Path,
    vars: &[(OsString, OsString)],
    system: &[&Path],
) -> Option<[PathBuf; 2]> {
    let moves_them = |name: &str| match name.strip_prefix("CONDA_") {
        // conda takes a setting from `CONDA_<name>` in any case.
        Some(setting) => {
            let setting = setting.to_ascii_uppercase();
            ["PKGS", "ROOT", "32BIT"]
                .iter()
                .any(|part| setting.contains(part))
        }
        None => name == "CONDARC",
    };
    if vars
        .iter()
        .any(|(name, _)| moves_them(&name.to_string_lossy()))
    {
        return None;
    }

    let root = conda_root(conda)?;
    const SETTINGS: [&str; 4] = ["pkgs_dirs", "root_prefix", "root_dir", "force_32bit"];
    if conda_configs(Some(&root), home, vars, system)
        .iter()
        .any(|config| conda_config_mentions(config, &SETTINGS))
    {
        return None;
    }
    Some([root.join("pkgs"), home.join(".conda/pkgs")])
}

/// Whether this piece of conda's configuration, a file or a `condarc.d` of them,
/// names one of `settings` outside a comment, or cannot be read to find out.
fn conda_config_mentions(config: &Path, settings: &[&str]) -> bool {
    let file = |path: &Path| {
        std::fs::read_to_string(path).map_or(true, |text| {
            text.lines()
                .map(|line| line.split('#').next().unwrap_or_default())
                .any(|line| settings.iter().any(|setting| line.contains(setting)))
        })
    };
    match std::fs::metadata(config) {
        Ok(md) if md.is_file() => file(config),
        Ok(md) if md.is_dir() => std::fs::read_dir(config).map_or(true, |mut entries| {
            entries.any(|entry| entry.map_or(true, |e| e.path().is_file() && file(&e.path())))
        }),
        Ok(_) => false,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Whether conda may remove unpacked packages. Not where symlinks are turned on
/// (`allow_softlinks`, `always_softlink`) and conda may be older than 26.9:
/// such a conda removes packages that environments link to, and they break.
///
/// What one command set for one environment is not seen.
fn conda_may_clean_packages(
    root: Option<&Path>,
    home: &Path,
    vars: &[(OsString, OsString)],
    system: &[&Path],
) -> bool {
    let turned_on = vars.iter().any(|(name, value)| {
        let name = name.to_string_lossy();
        let off = ["", "0", "false", "no", "off", "n"];
        name.strip_prefix("CONDA_")
            .is_some_and(|setting| setting.to_ascii_uppercase().contains("SOFTLINK"))
            && !off.contains(&value.to_string_lossy().to_ascii_lowercase().as_str())
    }) || conda_configs(root, home, vars, system)
        .iter()
        .any(|config| conda_config_mentions(config, &["softlink"]));
    !turned_on || root.is_some_and(conda_keeps_linked_packages)
}

/// Whether the conda installed in `root` is 26.9 or later, which leaves alone
/// the packages that its environments link to. Read off the name of its own
/// record, `conda-meta/conda-<version>-<build>.json`.
fn conda_keeps_linked_packages(root: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(root.join("conda-meta")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let version = name.to_str().and_then(|name| name.strip_prefix("conda-"));
        let mut parts = version.unwrap_or_default().split(['.', '-']);
        let mut number = || parts.next().and_then(|part| part.parse::<u32>().ok());
        matches!((number(), number()), (Some(major), Some(minor)) if (major, minor) >= (26, 9))
    })
}

/// [`conda_may_clean_packages`] for the conda on the `PATH` and this process.
fn conda_packages_are_safe() -> bool {
    let Some(conda) = utils::which_path("conda") else {
        return true;
    };
    let home = utils::home_dir().unwrap_or_default();
    let vars: Vec<_> = std::env::vars_os().collect();
    let system = CONDA_SYSTEM_CONFIG.map(Path::new);
    let root = conda_root(&conda);
    conda_may_clean_packages(root.as_deref(), Path::new(&home), &vars, &system)
}

/// The package caches among `dirs` that conda would clean: the ones it can
/// write to, which to conda means that their `urls.txt` can be opened for
/// writing (nothing is written here). A directory named twice counts once.
fn writable_conda_caches(dirs: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    dirs.into_iter()
        .filter(|dir| {
            let urls = dir.join("urls.txt");
            urls.is_file() && std::fs::OpenOptions::new().append(true).open(urls).is_ok()
        })
        .filter(|dir| seen.insert(std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone())))
        .collect()
}

/// What conda can remove from the package caches, with or without the unpacked
/// packages.
fn conda_size(dirs: &[PathBuf], packages: bool) -> u64 {
    dirs.iter().map(|dir| conda_cleanable(dir, packages)).sum()
}

/// What `conda clean --all` removes from one package cache, by conda's own
/// rules: the downloaded archives, the index and log caches, and the extracted
/// packages of which no file is linked from anywhere else. A package goes whole
/// or not at all, so what a package in use holds alone, its `info/` among it,
/// stays.
///
/// An environment that uses symlinks (`allow_softlinks`, `always_softlink`)
/// does not show in the link counts. conda 26.9 and later keep its packages, and
/// the figure here is then more than what gets freed.
fn conda_cleanable(cache: &Path, packages: bool) -> u64 {
    let Ok(entries) = std::fs::read_dir(cache) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    let package = entry.path();
                    matches!(&*name, "cache" | ".logs")
                        || (packages && package.join("info").is_dir() && !has_linked_file(&package))
                }
                Ok(kind) if kind.is_file() => {
                    let name = name.strip_suffix(".partial").unwrap_or(&name);
                    name.ends_with(".conda") || name.ends_with(".tar.bz2")
                }
                _ => false,
            }
        })
        .map(|entry| utils::dir_size(&entry.path()))
        .sum()
}

/// Whether a file below `package` has a second name, which is how conda tells
/// that an environment uses the package. What cannot be looked at counts as used.
fn has_linked_file(package: &Path) -> bool {
    let Ok(mut entries) = std::fs::read_dir(package) else {
        return true;
    };
    entries.any(|entry| {
        let Ok(entry) = entry else { return true };
        match entry.metadata() {
            Ok(md) if md.is_dir() => has_linked_file(&entry.path()),
            Ok(md) => md.nlink() > 1,
            Err(_) => true,
        }
    })
}

/// The entries of `pkgs_dirs` in the JSON that `conda info --json` prints, or
/// `None` when it is missing or empty, or one of them is not a path, and the
/// caller falls back.
///
/// Read as JSON, not searched for between quotes: conda is Python, and Python's
/// `json.dumps` writes every non-ASCII character as an escape unless told not
/// to (`/home/\u0645\u062d\u0645\u062f/.conda/pkgs` for a home directory in
/// Arabic), so what lay between the quotes was text that is not the path. Only
/// the first value is read, so whatever a wrapper prints after it is not held
/// against it.
fn parse_conda_pkgs_dirs(json: &str) -> Option<Vec<String>> {
    let info: serde_json::Value = serde_json::Deserializer::from_str(json)
        .into_iter::<serde_json::Value>()
        .next()?
        .ok()?;
    let dirs = info
        .get("pkgs_dirs")?
        .as_array()?
        .iter()
        .map(|dir| dir.as_str().filter(|d| !d.is_empty()).map(str::to_owned))
        .collect::<Option<Vec<_>>>()?;
    (!dirs.is_empty()).then_some(dirs)
}

/// ccache cache directory. Reads `CCACHE_DIR` env var, falls back to `~/.cache/ccache`.
fn ccache_dir_path() -> Root {
    if let Ok(env) = std::env::var("CCACHE_DIR") {
        if !env.is_empty() {
            return env_root(&format!("CCACHE_DIR={env}"), PathBuf::from(env));
        }
    }
    home_join(".cache/ccache").map_or(Root::Absent, Root::Dir)
}

/// A cache that the environment can move, found the way the tool finds it: its
/// own variable first, then `$XDG_CACHE_HOME/<xdg_subdir>` for a tool that
/// honours that (a relative one is invalid and ignored), and otherwise the
/// default below `$HOME`.
///
/// `pip cache purge`, `composer clear-cache` and `dotnet nuget locals --clear`
/// empty whatever the tool takes from its variable, so the value goes through
/// [`roots::check`] like the others, and a refusal keeps the tool from being
/// run at all (see [`scan_all`]). It also makes the scan look where the tool
/// does: a relocated cache used to be reported as the empty default.
fn relocatable_root(var: &str, xdg_subdir: Option<&str>, home_default: &str) -> Root {
    if let Ok(val) = std::env::var(var) {
        if !val.is_empty() {
            return env_root(&format!("{var}={val}"), PathBuf::from(val));
        }
    }
    if let Some(sub) = xdg_subdir {
        if let Some(x) = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
        {
            return env_root(&format!("XDG_CACHE_HOME={}", x.display()), x.join(sub));
        }
    }
    home_join(home_default).map_or(Root::Absent, Root::Dir)
}

/// pip's cache: `PIP_CACHE_DIR`, else `$XDG_CACHE_HOME/pip`, else `~/.cache/pip`.
fn pip_cache_path() -> Root {
    relocatable_root("PIP_CACHE_DIR", Some("pip"), ".cache/pip")
}

/// Composer's cache: `COMPOSER_CACHE_DIR`, else `$XDG_CACHE_HOME/composer`, else
/// `~/.cache/composer`.
fn composer_cache_path() -> Root {
    relocatable_root("COMPOSER_CACHE_DIR", Some("composer"), ".cache/composer")
}

/// NuGet's global package cache: `NUGET_PACKAGES`, else `~/.nuget/packages`.
fn nuget_cache_path() -> Root {
    relocatable_root("NUGET_PACKAGES", None, ".nuget/packages")
}

// ─── Scanners (read-only) ────────────────────────────

fn scan_simple(name: &'static str, path: Option<PathBuf>, note: &'static str) -> Option<DevCache> {
    let p = path?;
    if !p.exists() {
        return None;
    }
    let size = utils::dir_size(&p);
    if size == 0 {
        return None;
    }
    Some(DevCache {
        name,
        size,
        needs_redownload: false,
        note,
    })
}

fn scan_redownload(
    name: &'static str,
    path: Option<PathBuf>,
    note: &'static str,
) -> Option<DevCache> {
    let p = path?;
    if !p.exists() {
        return None;
    }
    let size = utils::dir_size(&p);
    if size == 0 {
        return None;
    }
    Some(DevCache {
        name,
        size,
        needs_redownload: true,
        note,
    })
}

/// What `--dev` empties inside Deno's directory.
///
/// `DENO_DIR` also holds `location_data`: the localStorage and the default KV
/// database of the scripts that were run. No download brings that back, and
/// `deno clean` removes it with the rest, so the command is never run and only
/// what Deno fetches or builds is emptied.
const DENO_CACHE_DIRS: [&str; 3] = ["deps", "gen", "npm"];

/// Whether `path` is a link. A link is not followed, as for every cache that is
/// measured.
fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|md| md.is_symlink())
}

/// Deno's downloads and builds: what [`clean_deno`] empties, measured.
fn scan_deno(root: Option<PathBuf>) -> Option<DevCache> {
    let root = root?;
    if is_link(&root) || !root.is_dir() {
        return None;
    }
    let size: u64 = DENO_CACHE_DIRS
        .iter()
        .map(|dir| utils::dir_size(&root.join(dir)))
        .sum();
    (size > 0).then_some(DevCache {
        name: "deno",
        size,
        needs_redownload: false,
        note: "safe (KV and localStorage kept)",
    })
}

/// Whether `dir` has anything in it: the cheap question, for deciding that a
/// cache is there to be mentioned without walking all of it.
fn has_entries(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

/// Where a cache is when only its own tool can clean it, or `None` when that
/// tool is not here.
///
/// `pnpm store prune` keeps every project's hard links valid, which deleting
/// the store by hand does not, and `go clean -modcache` copes with the
/// read-only files that defeat `rm`; the other tools listed with it are the
/// same kind of case. Without the tool nothing can be done about the cache, and
/// listing it anyway promised space that could not be freed ("Will clean now"
/// counted it) and, for pnpm, then ended the run as a failure on a machine
/// where nothing was wrong.
///
/// The tool is looked for first, so a machine that never had it pays nothing,
/// and a cache left behind by a tool that is gone, or that this `$PATH` does
/// not reach, is mentioned once, as left alone. A location the environment
/// named and [`roots::check`] refused is reported only when the tool is there
/// to act on it: without the tool nothing is run, so there is nothing to
/// refuse.
fn needs_tool(name: &str, tool: &str, root: Root) -> Option<PathBuf> {
    if utils::which(tool) {
        return reported(root);
    }
    let dir = root.dir()?;
    if has_entries(&dir) {
        utils::skip(&format!(
            "{name}: found a cache, but `{tool}` is not in your PATH — left alone"
        ));
    }
    None
}

/// What a tool's caches come to on this machine: often one, four for cargo, and
/// none where the tool is not used.
type Scan = fn() -> Vec<DevCache>;

/// The tools `--dev` cleans, under the names that `--skip` knows them by, in the
/// order of the summary. A tool is skipped whole and before it is looked at, so
/// nothing of it is measured, and nothing is said about it.
const TOOLS: [(&str, Scan); 19] = [
    ("npm", scan_npm),
    ("yarn", scan_yarn),
    ("bun", scan_bun),
    ("pnpm", scan_pnpm),
    ("deno", scan_deno_dir),
    ("pip", scan_pip),
    ("uv", scan_uv),
    ("pipenv", scan_pipenv),
    ("poetry", scan_poetry),
    ("conda", scan_conda),
    ("ccache", scan_ccache),
    ("nuget", scan_nuget),
    ("cargo", scan_cargo),
    ("rustup", scan_rustup),
    ("go", scan_go),
    ("gem", scan_gem),
    ("composer", scan_composer),
    ("gradle", scan_gradle),
    ("maven", scan_maven_repository),
];

/// Whether `name` is one of the tools that `--dev` cleans.
pub(crate) fn is_tool(name: &str) -> bool {
    TOOLS.iter().any(|(tool, _)| *tool == name)
}

/// The names of the tools, in the order of the summary.
pub(crate) fn tool_names() -> impl Iterator<Item = &'static str> {
    TOOLS.iter().map(|(tool, _)| *tool)
}

/// The dev-tool caches present on this system, leaving out the tools in `skip`.
/// Tools that aren't installed (or whose cache doesn't exist yet)
/// are silently omitted.
pub fn scan_all(skip: &[&str]) -> Vec<DevCache> {
    TOOLS
        .iter()
        .filter(|(tool, _)| !skip.contains(tool))
        .flat_map(|(_, scan)| scan())
        .collect()
}

fn one(cache: Option<DevCache>) -> Vec<DevCache> {
    cache.into_iter().collect()
}

// ── Node ecosystem ──

fn scan_npm() -> Vec<DevCache> {
    let cache = scan_simple("npm", home_join(".npm/_cacache"), "safe");
    cache.into_iter().chain(scan_npx()).collect()
}

/// The directories of npx's cache, one for each command it has fetched.
fn npx_entries() -> Vec<PathBuf> {
    let Some(root) = home_join(".npm/_npx").filter(|root| !is_link(root)) else {
        return Vec::new();
    };
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

/// Whether npm is installing into this entry: it touches `concurrency.lock` for
/// as long as it does, and takes a lock a minute old to have been left behind.
fn npx_is_installing(entry: &Path) -> bool {
    std::fs::metadata(entry.join("concurrency.lock"))
        .and_then(|lock| lock.modified())
        .is_ok_and(|at| at.elapsed().map_or(true, |age| age.as_secs() < 60))
}

/// The npx entries that no running program uses, and how many one does. An MCP
/// server or a tool started with `npx` runs from its entry for as long as it
/// lives. Without the list of processes, every entry counts as used.
fn idle_npx_entries() -> (Vec<PathBuf>, usize) {
    let entries = npx_entries();
    let all = entries.len();
    let Ok(processes) = running::processes() else {
        return (Vec::new(), all);
    };
    let idle: Vec<PathBuf> = entries
        .into_iter()
        .filter(|entry| !npx_is_installing(entry))
        .filter(|entry| !processes.iter().any(|process| process.refers_to(entry)))
        .collect();
    let used = all - idle.len();
    (idle, used)
}

fn scan_npx() -> Option<DevCache> {
    let (idle, used) = idle_npx_entries();
    if used > 0 {
        utils::skip(&format!(
            "npx: {used} cached package(s) used by a running program — left alone"
        ));
    }
    let size: u64 = idle.iter().map(|entry| utils::dir_size(entry)).sum();
    (size > 0).then_some(DevCache {
        name: "npx",
        size,
        needs_redownload: true,
        note: "re-download on next npx run",
    })
}

fn scan_yarn() -> Vec<DevCache> {
    let classic = scan_simple("yarn (classic)", home_join(".cache/yarn"), "safe");
    // Plug'n'Play projects run from this cache, so they stop until `yarn install`.
    let berry = scan_redownload(
        "yarn (berry)",
        home_join(".yarn/berry/cache"),
        "re-download on next install; PnP projects need yarn install",
    );
    classic.into_iter().chain(berry).collect()
}

fn scan_bun() -> Vec<DevCache> {
    one(scan_simple("bun", home_join(".bun/install/cache"), "safe"))
}

fn scan_pnpm() -> Vec<DevCache> {
    one(scan_simple(
        "pnpm",
        needs_tool(
            "pnpm",
            "pnpm",
            pnpm_store_path().map_or(Root::Absent, Root::Dir),
        ),
        "store prune",
    ))
}

fn scan_deno_dir() -> Vec<DevCache> {
    one(scan_deno(reported(deno_dir_path())))
}

// ── Python ecosystem ──

fn scan_pip() -> Vec<DevCache> {
    one(scan_simple("pip", reported(pip_cache_path()), "safe"))
}

fn scan_uv() -> Vec<DevCache> {
    let cache = scan_simple("uv", reported(uv_cache_path()), "safe");
    let home = utils::home_dir();
    let vars: Vec<_> = std::env::vars_os().collect();
    let home = home.as_deref().map(Path::new);
    if cache.is_some() && uv_uses_symlinks(home, &vars, Path::new("/etc")) {
        utils::skip(
            "uv: link-mode is symlink, so emptying its cache would break the environments \
             that link into it — left alone",
        );
        return Vec::new();
    }
    one(cache)
}

/// Whether uv is set to install packages as symlinks into its cache, so that
/// emptying the cache breaks the environments made that way. Looks at
/// `UV_LINK_MODE`, `UV_CONFIG_FILE`, and the user's and the machine's
/// `uv.toml`; what a single project or command sets is not seen.
fn uv_uses_symlinks(home: Option<&Path>, vars: &[(OsString, OsString)], etc: &Path) -> bool {
    let var = |wanted: &str| var_of(vars, wanted).filter(|value| !value.is_empty());
    if var("UV_LINK_MODE").is_some_and(|mode| mode.eq_ignore_ascii_case("symlink")) {
        return true;
    }
    let user = var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home.map(|home| home.join(".config")));
    let shared = var("XDG_CONFIG_DIRS").map_or_else(
        || vec![etc.join("xdg")],
        |dirs| std::env::split_paths(dirs).collect(),
    );
    user.into_iter()
        .chain(shared)
        .chain([etc.to_path_buf()])
        .map(|dir| dir.join("uv/uv.toml"))
        .chain(var("UV_CONFIG_FILE").map(PathBuf::from))
        .any(|config| {
            std::fs::read_to_string(config).is_ok_and(|text| {
                text.lines()
                    .map(|line| line.split('#').next().unwrap_or_default())
                    .any(|line| line.contains("link-mode") && line.contains("symlink"))
            })
        })
}

fn scan_pipenv() -> Vec<DevCache> {
    one(scan_simple("pipenv", home_join(".cache/pipenv"), "safe"))
}

/// poetry: ONLY `cache/`, never `virtualenvs/`
fn scan_poetry() -> Vec<DevCache> {
    one(scan_simple(
        "poetry",
        home_join(".cache/pypoetry/cache"),
        "safe (virtualenvs preserved)",
    ))
}

fn scan_conda() -> Vec<DevCache> {
    if !utils::which("conda") {
        // Only says that there is a cache which conda would have to clean.
        let root = home_join(".conda/pkgs").map_or(Root::Absent, Root::Dir);
        needs_tool("conda", "conda", root);
        return Vec::new();
    }
    let dirs = conda_cache_paths();
    let packages = conda_packages_are_safe();
    if !packages && !dirs.is_empty() {
        utils::skip(
            "conda: symlinks are on and this conda may be older than 26.9, so its unpacked \
             packages are left alone",
        );
    }
    let size = conda_size(&dirs, packages);
    one((size > 0).then_some(DevCache {
        name: "conda",
        size,
        needs_redownload: false,
        note: "safe",
    }))
}

// ── C/C++ ──

/// `ccache -C` empties the whole cache: the next build compiles everything again.
fn scan_ccache() -> Vec<DevCache> {
    one(scan_redownload(
        "ccache",
        needs_tool("ccache", "ccache", ccache_dir_path()),
        "empties the compile cache; next build recompiles",
    ))
}

// ── .NET ──

/// The packages that projects build against are read from here.
fn scan_nuget() -> Vec<DevCache> {
    one(scan_redownload(
        "nuget",
        needs_tool("nuget", "dotnet", nuget_cache_path()),
        "re-download on next restore",
    ))
}

// ── Rust ──

fn scan_cargo() -> Vec<DevCache> {
    [
        scan_simple(
            "cargo registry/src",
            home_join(".cargo/registry/src"),
            "re-extract only",
        ),
        scan_simple(
            "cargo git/checkouts",
            home_join(".cargo/git/checkouts"),
            "re-extract only",
        ),
        scan_redownload(
            "cargo registry/cache",
            home_join(".cargo/registry/cache"),
            "re-download on next build",
        ),
        scan_redownload(
            "cargo git/db",
            home_join(".cargo/git/db"),
            "re-download on next build",
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Where rustup keeps what it is working on. `settings.toml` is what says that
/// the directory is rustup's.
fn rustup_tmp_path() -> Root {
    let (label, home) = match std::env::var_os("RUSTUP_HOME").filter(|v| !v.is_empty()) {
        Some(set) => (
            Some(format!("RUSTUP_HOME={}", set.to_string_lossy())),
            PathBuf::from(set),
        ),
        None => match home_join(".rustup") {
            Some(home) => (None, home),
            None => return Root::Absent,
        },
    };
    let tmp = home.join("tmp");
    if !home.join("settings.toml").is_file() || is_link(&tmp) || !tmp.is_dir() {
        return Root::Absent;
    }
    match label {
        Some(label) => env_root(&label, tmp),
        None => Root::Dir(tmp),
    }
}

/// Whether rustup is at work on the directory that `tmp` is in. Released
/// versions of rustup take no lock, so this looks at the processes: a rustup,
/// or a proxy that is still one (installing a toolchain before it runs it),
/// whose home is this one, or anything that has a file in `tmp` open.
fn rustup_is_busy(tmp: &Path) -> bool {
    let Ok(processes) = running::processes() else {
        return true;
    };
    let Some(home) = tmp.parent().and_then(|h| std::fs::canonicalize(h).ok()) else {
        return true;
    };
    let binary = utils::which_path("rustup")
        .or_else(|| home_join(".cargo/bin/rustup").filter(|p| p.is_file()));
    processes.iter().any(|process| {
        if process.refers_to(tmp) {
            return true;
        }
        if !process.is_program("rustup", binary.as_deref()) {
            return false;
        }
        let Some(environment) = process.environment() else {
            return false;
        };
        let var = |name: &str| {
            environment
                .iter()
                .find(|(key, value)| key == name && !value.is_empty())
                .map(|(_, value)| PathBuf::from(value))
        };
        var("RUSTUP_HOME")
            .or_else(|| var("HOME").map(|h| h.join(".rustup")))
            .and_then(|theirs| std::fs::canonicalize(theirs).ok())
            .is_some_and(|theirs| theirs == home)
    })
}

/// What an install that was interrupted leaves in rustup's `tmp`. rustup
/// empties it itself, but only at the end of a plain `rustup update`.
fn scan_rustup() -> Vec<DevCache> {
    let Some(tmp) = reported(rustup_tmp_path()).filter(|tmp| has_entries(tmp)) else {
        return Vec::new();
    };
    if rustup_is_busy(&tmp) {
        utils::skip("rustup: it is running, so its tmp was left alone");
        return Vec::new();
    }
    one(scan_simple("rustup tmp", Some(tmp), "safe (leftovers)"))
}

/// Remove `entries`, which were listed before anything was asked about who uses
/// them, so that what a program makes from now on is not among them.
fn remove_listed(shown: &str, entries: &[PathBuf]) -> u64 {
    let mounts = match Mounts::read() {
        Ok(mounts) => mounts,
        Err(why) => {
            utils::error(&format!(
                "Could not read the list of mounts ({why}), so {shown} was left alone"
            ));
            return 0;
        }
    };
    let mut emptied = utils::Emptied::default();
    for entry in entries {
        // The mounts are listed by their real paths.
        let Ok(real) = std::fs::canonicalize(entry) else {
            continue;
        };
        let Ok(md) = std::fs::symlink_metadata(entry) else {
            continue;
        };
        let size = if md.is_dir() {
            utils::dir_size_removable(&real, &mounts)
        } else {
            utils::footprint_of(&md)
        };
        let path = if md.is_symlink() { entry.clone() } else { real };
        emptied.add(
            &path,
            size,
            utils::remove_entry(&path, md.is_dir(), &mounts),
        );
    }
    emptied.mention_left();
    if let Some(complaint) = emptied.complaint(Path::new(shown)) {
        utils::error(&complaint);
    }
    emptied.freed
}

fn clean_npx() -> u64 {
    remove_listed("~/.npm/_npx", &idle_npx_entries().0)
}

fn clean_rustup_tmp(tmp: &Path) -> u64 {
    let entries: Vec<PathBuf> = std::fs::read_dir(tmp)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    if rustup_is_busy(tmp) {
        utils::skip("rustup: it is running, so its tmp was left alone");
        return 0;
    }
    remove_listed(&tmp.display().to_string(), &entries)
}

// ── Go ──

fn scan_go() -> Vec<DevCache> {
    one(scan_redownload(
        "go modules",
        needs_tool("go modules", "go", go_modcache_path()),
        "re-download on next build",
    ))
}

// ── Ruby ──

fn scan_gem() -> Vec<DevCache> {
    if !utils::which("gem") {
        return Vec::new();
    }
    // gem cleanup doesn't operate on a fixed directory — it walks
    // GEM_PATH and removes old versions. We can't pre-measure it
    // accurately, but we still want to advertise it. A project whose
    // Gemfile.lock names one of those versions stops until `bundle install`.
    vec![DevCache {
        name: "ruby gems (old versions)",
        size: 0,
        needs_redownload: true,
        note: "old versions; locked projects need bundle install",
    }]
}

// ── PHP ──

fn scan_composer() -> Vec<DevCache> {
    one(scan_simple(
        "composer",
        needs_tool("composer", "composer", composer_cache_path()),
        "safe",
    ))
}

// ── JVM ──

/// Gradle: ONLY `caches/`, never `wrapper/` (distributions). The dependencies
/// of every build are read from it.
fn scan_gradle() -> Vec<DevCache> {
    one(scan_redownload(
        "gradle",
        home_join(".gradle/caches"),
        "re-download on next build",
    ))
}

/// Maven local repo. Often huge, and mostly what it can fetch again; what was
/// installed on this machine is not that, and stays (see `read_maven_repo`).
fn scan_maven_repository() -> Vec<DevCache> {
    one(scan_maven(home_join(".m2/repository")))
}

/// Total size of all detected caches.
pub fn total_size(caches: &[DevCache]) -> u64 {
    caches.iter().map(|c| c.size).sum()
}

/// Total size restricted to caches that would be cleaned at a given mode.
/// Without `--deep`, we skip anything that needs re-download.
pub fn cleanable_size(caches: &[DevCache], deep: bool) -> u64 {
    caches
        .iter()
        .filter(|c| deep || !c.needs_redownload)
        .map(|c| c.size)
        .sum()
}

/// Print the scan summary table.
pub fn print_summary(caches: &[DevCache], deep: bool) {
    if caches.is_empty() {
        utils::info("No dev-tool caches detected");
        return;
    }

    // Longest name for padding.
    let name_width = caches
        .iter()
        .map(|c| c.name.len())
        .max()
        .unwrap_or(8)
        .max(8);

    for c in caches {
        let will_clean = deep || !c.needs_redownload;
        let marker = if will_clean {
            "\u{2713}".green()
        } else {
            "\u{26A0}".yellow()
        };
        let size_str = if c.size == 0 {
            "  --  ".to_string()
        } else {
            utils::format_size(c.size)
        };
        utils::plain(&format!(
            "      \u{2022} {:width$}  {:>10}   {} {}",
            c.name,
            size_str,
            marker,
            c.note.dimmed(),
            width = name_width
        ));
    }

    let total = total_size(caches);
    let to_clean = cleanable_size(caches, deep);
    utils::plain(&format!(
        "      {} Total: {}   |   Will clean now: {}",
        "\u{2500}".dimmed(),
        utils::format_size(total).cyan().bold(),
        utils::format_size(to_clean).green().bold()
    ));
    // Advice rather than content: `--quiet` drops it like every `info` line.
    if !deep && total > to_clean && !utils::is_quiet() {
        utils::plain(&format!(
            "      {} {}",
            "\u{2139}".blue(),
            "Pass --deep to also clean caches that trigger re-downloads".dimmed()
        ));
    }
}

// ─── Maven's local repository ────────────────────────
//
// `~/.m2/repository` holds two kinds of things that look alike: what Maven
// fetched from a remote repository, which the next build fetches again, and what
// was installed on this machine (`mvn install` of one's own modules,
// `install:install-file`), which no repository has. Wiping all of it, as this
// once did, loses the second kind for good.
//
// Maven keeps the difference itself. Each version directory has a
// `_remote.repositories` file that says, for every file in it, which repository
// it was fetched from, and leaves the repository empty for what was installed
// here. Only a directory whose record shows that everything in it was fetched is
// removed. One without a record (a build published to the local repository by
// Gradle leaves none), with a file the record does not list, or with anything
// installed here, stays as it is.

/// The file that holds the record.
const MAVEN_RECORD: &str = "_remote.repositories";

/// No real record is anywhere near this size; a larger one is not read.
const MAVEN_RECORD_MAX: u64 = 64 * 1024;

/// What Maven keeps beside an artifact that is not an artifact, and does not list
/// in the record: its checksums and signature, and the note of a download that
/// failed.
const MAVEN_SIDECARS: [&str; 6] = ["sha1", "md5", "sha256", "sha512", "asc", "lastUpdated"];

/// The files a record lists, when it says that every one of them was fetched from
/// a remote repository (`name>repository=`, the repository not empty), which is
/// what makes them something to download again. `None` for anything else: a file
/// installed here (empty repository), a record that lists nothing, a line that is
/// not one. What is not shown to have been fetched is not taken for it.
fn fetched_files(record: &str) -> Option<HashSet<&str>> {
    let mut files = HashSet::new();
    for line in record.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, rest) = line.rsplit_once('>')?;
        let (repository, _) = rest.split_once('=')?;
        if name.is_empty() || repository.is_empty() {
            return None;
        }
        files.insert(name);
    }
    (!files.is_empty()).then_some(files)
}

fn is_sidecar(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| MAVEN_SIDECARS.contains(&extension))
}

/// Whether the record in version directory `dir` shows everything in it, `files`,
/// to have been fetched.
fn all_fetched(dir: &Path, files: &[String]) -> bool {
    let record = dir.join(MAVEN_RECORD);
    let readable = std::fs::symlink_metadata(&record)
        .is_ok_and(|md| md.is_file() && md.len() <= MAVEN_RECORD_MAX);
    if !readable {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(&record) else {
        return false;
    };
    let Some(fetched) = fetched_files(&text) else {
        return false;
    };
    files
        .iter()
        .all(|f| f == MAVEN_RECORD || fetched.contains(f.as_str()) || is_sidecar(f))
}

/// What a walk of the repository found.
#[derive(Debug, Default, PartialEq, Eq)]
struct MavenRepo {
    /// The version directories whose files were all fetched, by path.
    fetched: Vec<PathBuf>,
    /// How many version directories are not: installed here, or with nothing to
    /// say where they came from.
    kept: usize,
}

/// Walk the repository, `root` being its real path. Links are neither entered nor
/// counted: what a link leads to is not in the repository.
fn read_maven_repo(root: &Path) -> MavenRepo {
    let mut repo = MavenRepo::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let (mut files, mut subdirs) = (Vec::new(), Vec::new());
        for entry in entries.flatten() {
            // `file_type` does not follow a link.
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => subdirs.push(entry.path()),
                Ok(kind) if kind.is_file() => {
                    files.push(entry.file_name().to_string_lossy().into_owned());
                }
                _ => {}
            }
        }
        if files.iter().any(|f| f == MAVEN_RECORD) {
            if subdirs.is_empty() && all_fetched(&dir, &files) {
                repo.fetched.push(dir);
            } else {
                repo.kept += 1;
            }
        } else if subdirs.is_empty()
            && files
                .iter()
                .any(|f| f.ends_with(".pom") || f.ends_with(".jar"))
        {
            // An artifact without a record of where it came from.
            repo.kept += 1;
        } else {
            stack.extend(subdirs);
        }
    }
    repo.fetched.sort();
    repo
}

/// The repository as a cache: its size is what a clean would free, not what is
/// in it.
fn scan_maven(path: Option<PathBuf>) -> Option<DevCache> {
    let path = path?;
    // A link is not followed, as for every cache that is measured.
    if std::fs::symlink_metadata(&path).ok()?.is_symlink() {
        return None;
    }
    let real = std::fs::canonicalize(&path).ok()?;
    let mounts = Mounts::read().unwrap_or_default();
    let size: u64 = read_maven_repo(&real)
        .fetched
        .iter()
        .map(|dir| utils::dir_size_removable(dir, &mounts))
        .sum();
    (size > 0).then_some(DevCache {
        name: "maven (.m2)",
        size,
        needs_redownload: true,
        note: "re-download on next build; what was installed here is kept",
    })
}

// ─── Cleaners ────────────────────────────────────────

fn clean_dir_contents(path: &Path) -> u64 {
    if !path.exists() {
        return 0;
    }
    utils::rm_contents(path)
}

/// Empty what Deno fetches and builds below `root` ([`DENO_CACHE_DIRS`]), and
/// leave everything else in its directory, `location_data` above all.
fn clean_deno(root: &Path) -> u64 {
    // As the scan: a link is not followed, the directory itself or one in it.
    if is_link(root) {
        return 0;
    }
    DENO_CACHE_DIRS
        .iter()
        .map(|dir| root.join(dir))
        .filter(|dir| !is_link(dir))
        .map(|dir| clean_dir_contents(&dir))
        .sum()
}

/// Remove what Maven fetched from the repository at `path`, and the directories
/// that held only that. What is left is said, and is not a failure: it is what
/// cannot be fetched again.
fn clean_maven(path: &Path) -> u64 {
    clean_maven_with(path, Mounts::read())
}

/// [`clean_maven`] with the list of mounts handed in, so that a test can say what
/// is mounted where.
fn clean_maven_with(path: &Path, mounts: std::io::Result<Mounts>) -> u64 {
    // As the scan: a link is not followed.
    if std::fs::symlink_metadata(path).is_ok_and(|md| md.is_symlink()) {
        return 0;
    }
    // The mounts are listed by their real paths, so the paths below must be real.
    let root = match std::fs::canonicalize(path) {
        Ok(root) => root,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return 0,
        Err(why) => {
            utils::error(&format!("Could not read {}: {why}", path.display()));
            return 0;
        }
    };
    let mounts = match mounts {
        Ok(mounts) => mounts,
        Err(why) => {
            utils::error(&format!(
                "Could not read the list of mounts ({why}), so {} was left alone",
                path.display()
            ));
            return 0;
        }
    };

    // Read again: the scan was a while ago, and what it listed may have changed.
    let repo = read_maven_repo(&root);
    let mut emptied = utils::Emptied::default();
    for dir in &repo.fetched {
        let size = utils::dir_size_removable(dir, &mounts);
        emptied.add(dir, size, utils::remove_entry(dir, true, &mounts));
    }
    prune_empty_parents(&repo.fetched, &root);

    emptied.mention_left();
    if let Some(complaint) = emptied.complaint(path) {
        utils::error(&complaint);
    }
    if repo.kept > 0 {
        utils::info(&format!(
            "maven (.m2): kept {} artifact(s) installed on this machine or of unknown origin — they cannot be downloaded again",
            repo.kept
        ));
    }
    emptied.freed
}

/// Remove the directories above `removed`, up to but not including `root`, that
/// nothing is left in. `remove_dir` takes only an empty directory, so what still
/// holds something (the metadata beside the versions, a version that stayed) stays.
fn prune_empty_parents(removed: &[PathBuf], root: &Path) {
    let mut parents = BTreeSet::new();
    for dir in removed {
        let mut above = dir.parent();
        while let Some(parent) = above.filter(|p| *p != root && p.starts_with(root)) {
            parents.insert(parent.to_path_buf());
            above = parent.parent();
        }
    }
    // A directory sorts after the one it is in, so the innermost come first.
    for parent in parents.iter().rev() {
        let _ = std::fs::remove_dir(parent);
    }
}

/// Wipe everything inside the directory **except** entries whose name is
/// listed in `keep`. Reserved for future cleaners that need to operate on
/// a parent directory while preserving a protected child (e.g. cleaning
/// `~/.cargo` while keeping `bin/`). Currently every cleaner targets a
/// leaf directory directly, but the helper has an associated test as a
/// regression guard so we keep it compiled in.
#[cfg(test)]
fn clean_dir_contents_except(path: &Path, keep: &[&str]) -> u64 {
    use std::fs;
    if !path.exists() || !path.is_dir() {
        return 0;
    }
    let mut freed = 0u64;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            let name = match p.file_name().and_then(|n| n.to_str()) {
                Some(n) => n,
                None => continue,
            };
            if keep.contains(&name) {
                continue;
            }
            let size = if p.is_symlink() {
                p.symlink_metadata().map(|m| m.len()).unwrap_or(0)
            } else if p.is_dir() {
                utils::dir_size(&p)
            } else {
                p.metadata().map(|m| m.len()).unwrap_or(0)
            };
            let ok = if p.is_dir() && !p.is_symlink() {
                fs::remove_dir_all(&p).is_ok()
            } else {
                fs::remove_file(&p).is_ok()
            };
            if ok {
                freed += size;
            }
        }
    }
    freed
}

/// Run the tool's own cleanup command for `c`, with its chatter captured.
///
/// One line says what is running, because these can take a while and the
/// tool's own output no longer shows progress. A failure is reported under the
/// cache's name: `run_user_quiet` has replayed the tool's complaint by then,
/// and before output was captured that complaint was the only trace of a failed
/// cleanup, so swallowing it now would be a regression.
fn run_tool(c: &DevCache, cmd: &str, args: &[&str]) -> bool {
    let command = std::iter::once(cmd)
        .chain(args.iter().copied())
        .collect::<Vec<_>>()
        .join(" ");
    utils::info(&format!("Cleaning {}: {command}", c.name));
    let ok = utils::run_user_quiet(cmd, args);
    if !ok {
        utils::error(&format!("{}: `{command}` failed", c.name));
    }
    ok
}

/// One result line per cleaned cache. The tools' own output is captured now, so
/// without this the only trace of a cleanup would be the grand total.
fn report_cleaned(c: &DevCache, deep: bool, freed: u64) {
    if c.needs_redownload && !deep {
        return; // skipped on purpose, and already flagged in the summary
    }
    if freed > 0 {
        utils::success(&format!("{}: {}", c.name, utils::format_size(freed)));
    } else if c.size > 0 {
        utils::info(&format!("{}: nothing freed", c.name));
    }
}

/// Clean one cache. The caches only their own tool can clean were listed
/// because that tool was found (see [`needs_tool`]), so their arms run it
/// without asking again; one that has gone since is reported as the failure it
/// is, not skipped in silence.
fn clean_one(c: &DevCache, deep: bool, dry_run: bool) -> u64 {
    if c.needs_redownload && !deep {
        return 0; // skipped — already reported in summary
    }
    if dry_run {
        return 0;
    }

    match c.name {
        // ── Node ──
        "npm" => home_join(".npm/_cacache")
            .as_deref()
            .map(clean_dir_contents)
            .unwrap_or(0),
        "npx" => clean_npx(),
        "yarn (classic)" => home_join(".cache/yarn")
            .as_deref()
            .map(clean_dir_contents)
            .unwrap_or(0),
        "yarn (berry)" => home_join(".yarn/berry/cache")
            .as_deref()
            .map(clean_dir_contents)
            .unwrap_or(0),
        "bun" => home_join(".bun/install/cache")
            .as_deref()
            .map(clean_dir_contents)
            .unwrap_or(0),

        // pnpm: hard-linked store — NEVER touch directly.
        //
        // Every command-driven cleaner below takes its "before" size from
        // `c.size`, which scan_all already measured. Re-walking here doubled the
        // cost of the largest trees for a number we were holding.
        "pnpm" => {
            let before = c.size;
            run_tool(c, "pnpm", &["store", "prune"]);
            let after = pnpm_store_path().map(|p| utils::dir_size(&p)).unwrap_or(0);
            before.saturating_sub(after)
        }

        // Not `deno clean`: it removes `location_data` with the rest.
        "deno" => deno_dir_path()
            .dir()
            .as_deref()
            .map(clean_deno)
            .unwrap_or(0),

        // ── Python ──
        "pip" => {
            if utils::which("pip") {
                let before = c.size;
                run_tool(c, "pip", &["cache", "purge"]);
                let after = pip_cache_path()
                    .dir()
                    .map(|p| utils::dir_size(&p))
                    .unwrap_or(0);
                before.saturating_sub(after)
            } else {
                pip_cache_path()
                    .dir()
                    .as_deref()
                    .map(clean_dir_contents)
                    .unwrap_or(0)
            }
        }
        "uv" => {
            if utils::which("uv") {
                let before = c.size;
                run_tool(c, "uv", &["cache", "clean"]);
                let after = uv_cache_path()
                    .dir()
                    .map(|p| utils::dir_size(&p))
                    .unwrap_or(0);
                before.saturating_sub(after)
            } else {
                uv_cache_path()
                    .dir()
                    .as_deref()
                    .map(clean_dir_contents)
                    .unwrap_or(0)
            }
        }
        "pipenv" => home_join(".cache/pipenv")
            .as_deref()
            .map(clean_dir_contents)
            .unwrap_or(0),
        "poetry" => {
            // ONLY the `cache/` subdir. Never `virtualenvs/`.
            home_join(".cache/pypoetry/cache")
                .as_deref()
                .map(clean_dir_contents)
                .unwrap_or(0)
        }

        // ── Rust ── (~/.cargo/bin is preserved by construction:
        //  we operate on subdirectories that don't contain it.)
        "cargo registry/src" => home_join(".cargo/registry/src")
            .as_deref()
            .map(clean_dir_contents)
            .unwrap_or(0),
        "cargo git/checkouts" => home_join(".cargo/git/checkouts")
            .as_deref()
            .map(clean_dir_contents)
            .unwrap_or(0),
        "cargo registry/cache" => home_join(".cargo/registry/cache")
            .as_deref()
            .map(clean_dir_contents)
            .unwrap_or(0),
        "cargo git/db" => home_join(".cargo/git/db")
            .as_deref()
            .map(clean_dir_contents)
            .unwrap_or(0),

        "rustup tmp" => rustup_tmp_path()
            .dir()
            .as_deref()
            .map(clean_rustup_tmp)
            .unwrap_or(0),

        // ── Go ──
        // Use the official command here because the module cache often
        // contains read-only files; direct deletion is less reliable.
        "go modules" => {
            let before = c.size;
            run_tool(c, "go", &["clean", "-modcache"]);
            let after = go_modcache_path()
                .dir()
                .map(|p| utils::dir_size(&p))
                .unwrap_or(0);
            before.saturating_sub(after)
        }

        // ── Ruby ──
        "ruby gems (old versions)" => {
            // `gem cleanup` removes the old version of a gem that a newer one
            // replaces, unless an installed gem depends on it. A project whose
            // Gemfile.lock names that version needs `bundle install` again,
            // which is why this runs only with `--deep`.
            if run_tool(c, "gem", &["cleanup"]) {
                // The one line this cache gets: it has no size to report, and a
                // cleanup that worked should not look like one that did not run.
                utils::success(&format!("{}: cleaned (size not measured)", c.name));
            }
            0 // gem cleanup doesn't report freed bytes in a parseable way
        }

        // ── PHP ──
        // Prefer Composer's own cache command when it exists instead of
        // blindly deleting the directory.
        "composer" => {
            let before = c.size;
            run_tool(c, "composer", &["clear-cache", "--no-interaction"]);
            let after = composer_cache_path()
                .dir()
                .map(|p| utils::dir_size(&p))
                .unwrap_or(0);
            before.saturating_sub(after)
        }

        "conda" => {
            let dirs = conda_cache_paths();
            let packages = conda_packages_are_safe();
            let what: &[&str] = if packages {
                &["clean", "--all", "--yes"]
            } else {
                &[
                    "clean",
                    "--tarballs",
                    "--index-cache",
                    "--logfiles",
                    "--yes",
                ]
            };
            run_tool(c, "conda", what);
            c.size.saturating_sub(conda_size(&dirs, packages))
        }

        // ── C/C++ ──
        "ccache" => {
            let before = c.size;
            run_tool(c, "ccache", &["-C"]);
            let after = ccache_dir_path()
                .dir()
                .map(|p| utils::dir_size(&p))
                .unwrap_or(0);
            before.saturating_sub(after)
        }

        // ── .NET ──
        "nuget" => {
            let before = c.size;
            run_tool(c, "dotnet", &["nuget", "locals", "all", "--clear"]);
            let after = nuget_cache_path()
                .dir()
                .map(|p| utils::dir_size(&p))
                .unwrap_or(0);
            before.saturating_sub(after)
        }

        // ── JVM ──
        "gradle" => {
            // ONLY the `caches/` subtree of `~/.gradle`. NEVER `wrapper/`.
            home_join(".gradle/caches")
                .as_deref()
                .map(clean_dir_contents)
                .unwrap_or(0)
        }
        "maven (.m2)" => home_join(".m2/repository")
            .as_deref()
            .map(clean_maven)
            .unwrap_or(0),

        _ => 0,
    }
}

/// Run the whole dev-cache workflow, without the tools in `skip`. Returns total
/// bytes freed.
pub fn run(deep: bool, dry_run: bool, yes: bool, skip: &[&str]) -> u64 {
    utils::section("Dev Cache");

    utils::info("Scanning...");
    let caches = scan_all(skip);
    if caches.is_empty() {
        utils::info("No dev-tool caches detected");
        return 0;
    }

    print_summary(&caches, deep);

    let to_clean = cleanable_size(&caches, deep);
    // `gem cleanup` has no size to add up: with `--deep` it runs when nothing else
    // was measured too.
    let gem_runs = deep && caches.iter().any(|c| c.name == "ruby gems (old versions)");
    if to_clean == 0 && !gem_runs {
        utils::success("Nothing to clean");
        return 0;
    }

    if dry_run {
        utils::info(&format!(
            "[DRY RUN] Would free up to {}",
            utils::format_size(to_clean)
        ));
        return 0;
    }

    // Deep mode may clear caches that will need to be downloaded again.
    // Ask once before doing that unless the user already passed --yes.
    let has_redownload = caches.iter().any(|c| c.needs_redownload);
    if deep
        && has_redownload
        && !yes
        && !utils::confirm(
            "Proceed with --deep? This will trigger re-downloads on next build. [y/N]:",
        )
    {
        utils::skip("Deep clean cancelled by user");
        return 0;
    }

    let mark = utils::failure_count();
    let mut freed = 0u64;
    for c in &caches {
        let f = clean_one(c, deep, dry_run);
        freed += f;
        report_cleaned(c, deep, f);
    }
    utils::say_freed(freed, mark);
    freed
}

// ═══════════════════════════════════════════════════
//  Tests
// ═══════════════════════════════════════════════════

#[cfg(test)]
mod tests;
