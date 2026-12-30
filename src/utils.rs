use colored::Colorize;
use std::borrow::Cow;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::detect::Privilege;
use crate::mounts::Mounts;

// ═══════════════════════════════════════════════════
//  Standard output
// ═══════════════════════════════════════════════════

/// Writes to stdout the way `print!` does, except that output that cannot be
/// written costs the output and not the run. `print!` panics instead, so with
/// `oxiclean --all | head`, or output going to a log file on a full disk, the run
/// ended on its first line, before anything was cleaned. Everything is written
/// through `out!` and `outln!`, which call this.
pub fn write_stdout(args: std::fmt::Arguments<'_>) {
    let _ = io::stdout().lock().write_fmt(args);
}

/// `print!` that goes on when stdout cannot be written to.
macro_rules! out {
    ($($arg:tt)*) => {
        $crate::utils::write_stdout(format_args!($($arg)*))
    };
}

/// `println!` that goes on when stdout cannot be written to.
macro_rules! outln {
    () => {
        $crate::utils::write_stdout(format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::utils::write_stdout(format_args!("{}\n", format_args!($($arg)*)))
    };
}

// ═══════════════════════════════════════════════════
//  Command Execution
// ═══════════════════════════════════════════════════

// ══════════════════════════════════════════════════
//  Trusted binary resolution
// ══════════════════════════════════════════════════

/// Directories a privileged command may come from. `$PATH` is deliberately not
/// consulted — every package manager and coreutil we escalate lives here on all
/// supported distros, and these are root-writable only.
///
/// `/nix/var/nix/profiles/default/bin` is the exception that proves the rule: Nix
/// installs its tools into the store and exposes them only through profile
/// symlinks, so `nix-collect-garbage` is never in `/usr/bin`. The default profile
/// is the *system* one, created and owned by root at install time — a user
/// profile (`~/.nix-profile`) is deliberately not listed.
const TRUSTED_BIN_DIRS: &[&str] = &[
    "/usr/bin",
    "/bin",
    "/usr/sbin",
    "/sbin",
    "/usr/local/bin",
    "/usr/local/sbin",
    "/nix/var/nix/profiles/default/bin",
];

/// NixOS keeps its tools where no other distribution does. The setuid wrappers
/// (`sudo`, `doas`) are in `/run/wrappers/bin`, which is a tmpfs set up at
/// boot, and everything else is reached through the system profile,
/// `/run/current-system/sw/bin`, a link into the immutable store. Neither
/// exists elsewhere, and neither is fixed by this list alone: they are used
/// only where [`only_root_can_change`] holds for them right now, so a machine
/// where one of them is something else (a directory that is not root's)
/// simply does not get it.
const NIXOS_WRAPPER_DIR: &str = "/run/wrappers/bin";
const NIXOS_SYSTEM_DIR: &str = "/run/current-system/sw/bin";

/// Whether a directory owned by `uid` with this `mode` can be changed by root
/// alone: root's, and writable by neither its group nor everyone.
fn only_root_can_change(uid: u32, mode: u32) -> bool {
    uid == 0 && mode & 0o022 == 0
}

/// [`only_root_can_change`] for what `dir` is now. Links are followed, because
/// `/run/current-system` is one; the directory they lead to is what counts.
fn is_root_controlled(dir: &Path) -> bool {
    fs::metadata(dir).is_ok_and(|m| m.is_dir() && only_root_can_change(m.uid(), m.mode()))
}

/// The directories a privileged command may come from, in search order:
/// [`TRUSTED_BIN_DIRS`], with the NixOS ones added where `checked` accepts
/// them. The wrappers come first, as they do in a NixOS `PATH`, so that the
/// setuid `sudo` is the one found and not a plain copy of it further on.
fn trusted_dirs_with(checked: &dyn Fn(&Path) -> bool) -> Vec<&'static str> {
    let mut dirs = Vec::new();
    if checked(Path::new(NIXOS_WRAPPER_DIR)) {
        dirs.push(NIXOS_WRAPPER_DIR);
    }
    dirs.extend_from_slice(TRUSTED_BIN_DIRS);
    if checked(Path::new(NIXOS_SYSTEM_DIR)) {
        dirs.push(NIXOS_SYSTEM_DIR);
    }
    dirs
}

/// [`trusted_dirs_with`] for this machine.
fn trusted_dirs() -> Vec<&'static str> {
    trusted_dirs_with(&is_root_controlled)
}

/// Resolve `cmd` to an absolute path inside [`TRUSTED_BIN_DIRS`], ignoring
/// `$PATH`. Returns `None` when it isn't there, which callers treat as "not
/// available" — refusing beats running something unverified as root.
///
/// Handing a bare name to the privilege helper leaves the lookup to the helper.
/// `sudo` usually has `secure_path` to replace the caller's `$PATH`, but that is
/// admin-configurable and `doas` has no equivalent — so `doas pacman` would run a
/// `pacman` from `~/.local/bin` as root. `doas /usr/bin/pacman` cannot.
/// CWE-426; verified by exploit on Arch with `doas`.
pub fn resolve_trusted(cmd: &str) -> Option<String> {
    // Absolute paths come from our own code, never user input.
    if cmd.starts_with('/') {
        return Path::new(cmd).is_file().then(|| cmd.to_string());
    }
    if cmd.contains('/') {
        return None;
    }
    resolve_in(&trusted_dirs(), cmd)
}

/// The first of `dirs` that holds a file called `cmd`, as an absolute path.
fn resolve_in(dirs: &[&str], cmd: &str) -> Option<String> {
    dirs.iter()
        .map(|dir| Path::new(dir).join(cmd))
        .find(|p| p.is_file())
        .and_then(|p| p.to_str().map(|s| s.to_string()))
}

/// Hand every child the trusted `PATH` instead of the inherited one.
///
/// [`resolve_trusted`] fixes which binary we launch; this fixes what that binary
/// finds when it shells out itself — pacman runs hooks, emerge runs ebuilds, apk
/// runs triggers, all inheriting our environment. Only `PATH` is replaced; the
/// rest is needed (`HOME`, `XDG_CACHE_HOME`, locale).
///
/// `LD_PRELOAD` and the like need no handling here. Through `sudo` or `doas` they
/// do not cross: the loader ignores them across a setuid boundary, and both strip
/// them. When root is the one running there is no boundary to cross, which is why
/// [`drop_env_unsafe_for_root`] takes them out at start-up.
fn harden_env(cmd: &mut Command) -> &mut Command {
    cmd.env("PATH", trusted_path())
}

/// The `PATH` handed to every child: [`TRUSTED_BIN_DIRS`] only. Public so the
/// few call sites that build a `Command` directly can apply the same hardening.
pub fn trusted_path() -> String {
    trusted_dirs().join(":")
}

/// Cut `$PATH` down to what root can run tools from, when root is running, and
/// say which entries were left out that are worth naming.
///
/// The user tier ([`run_user`], [`capture`], [`which`]) finds a tool through the
/// caller's `$PATH` and runs it with the caller's rights, which gains nobody
/// anything while the caller is the user whose caches are being cleaned. A root
/// run is not that: `sudo` keeps the caller's `PATH` unless the sudoers file sets
/// `secure_path`, `sudo -E` always keeps it, and a `pip` that a process of the
/// user's own left in `~/.local/bin` is then started as root (seen with the real
/// root of a container: it printed `uid=0`). What a tool starts is found through
/// the same `PATH`, `#!/usr/bin/env node` among it, so the `PATH` the children
/// inherit is changed as well, here, once, before anything looks for a tool.
///
/// What stays is what [`only_root_can_change`] holds for the directory an entry
/// leads to, as it is for the NixOS ones among the trusted directories. What goes
/// without a word is what could not have held a tool: an entry that is not
/// absolute (a shell reads it as the current directory), one that is not there,
/// one that is not a directory. What goes and is named is a directory that
/// somebody other than root can change, or one that cannot be looked at. When
/// nothing is left the trusted directories are, not an empty `PATH`, which
/// anything that searches it reads as the current directory.
///
/// This changes the environment of the process, which is sound only while no other
/// thread reads it: `main` calls it, and [`drop_env_unsafe_for_root`], before
/// anything is started.
pub fn harden_path_for_root() -> Vec<PathBuf> {
    let Some(path) = env::var_os("PATH") else {
        return Vec::new();
    };
    match harden_path_with(is_root(), &path, where_it_leads, look_at_dir) {
        Some((kept, left_out)) => {
            env::set_var("PATH", kept);
            left_out
        }
        None => Vec::new(),
    }
}

/// The directory `path` leads to now. A link that somebody else owns can be
/// pointed elsewhere after it was looked at, so what is kept and searched is
/// where it led, not the link. Kept as written when it cannot be followed.
fn where_it_leads(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// For root, make `HOME` the directory it leads to now, for the same reason
/// and at the same point as [`harden_path_for_root`].
pub fn pin_home_for_root() {
    let written = home_dir();
    if let Some(real) = pinned_home(is_root(), written.clone(), where_it_leads) {
        if let Some(written) = written {
            let _ = WRITTEN_HOME.set(PathBuf::from(written));
        }
        env::set_var("HOME", real);
    }
}

static WRITTEN_HOME: OnceLock<PathBuf> = OnceLock::new();

/// The name `HOME` had before [`pin_home_for_root`] followed it, when it did. A
/// path the person writes may still go by that name.
pub(crate) fn written_home() -> Option<&'static Path> {
    WRITTEN_HOME.get().map(PathBuf::as_path)
}

/// What [`pin_home_for_root`] sets `HOME` to, or `None` when it stays.
fn pinned_home(
    root: bool,
    home: Option<String>,
    resolve: impl FnOnce(&Path) -> PathBuf,
) -> Option<PathBuf> {
    let home = PathBuf::from(home.filter(|_| root)?);
    let real = resolve(&home);
    (real != home).then_some(real)
}

/// [`harden_path_for_root`] with what it asks of the machine handed in: whether
/// root is running, the `PATH`, `resolve`, which says where an entry leads, and
/// `look`, which says what a directory is. The new `PATH` and the entries to
/// name, or `None` when there is nothing to change.
fn harden_path_with(
    root: bool,
    path: &OsStr,
    resolve: impl Fn(&Path) -> PathBuf,
    look: impl Fn(&Path) -> io::Result<(bool, u32, u32)>,
) -> Option<(OsString, Vec<PathBuf>)> {
    if !root {
        return None;
    }
    let mut kept: Vec<PathBuf> = Vec::new();
    let mut left_out = Vec::new();
    for entry in env::split_paths(path) {
        if !entry.is_absolute() {
            continue;
        }
        let real = resolve(&entry);
        match look(&real) {
            Ok((true, uid, mode)) if only_root_can_change(uid, mode) => kept.push(real),
            Ok((true, ..)) => left_out.push(entry),
            Ok((false, ..)) => {}
            Err(why) if why.kind() == io::ErrorKind::NotFound => {}
            Err(_) => left_out.push(entry),
        }
    }
    if kept.is_empty() {
        kept = trusted_dirs().into_iter().map(PathBuf::from).collect();
    }
    let new = env::join_paths(&kept).ok()?;
    (new != path).then_some((new, left_out))
}

/// Environment variables that make a program load code, or read settings, from a
/// place the caller chose, and that root therefore does not pass on to what it
/// starts. A `*` at the end stands for any ending, as it does in sudo's own list.
///
/// Two lists decide what is here. sudo takes the first kind out of any
/// environment it keeps (`sudo -E`, `env_keep`), and the C library ignores the
/// second kind in a program that runs with more rights than whoever started it.
/// Names that only mean something on another system (`DYLD_*` on macOS, `LIBPATH`
/// on AIX) are not here, and neither is `TMPDIR`: glibc ignores it for a setuid
/// program too, but root sets it for good reasons, a `/tmp` that is too small
/// among them.
///
/// That makes it the list of what is known to be dangerous without any help from
/// the program that reads it, and not a promise that nothing else in an
/// environment can matter.
const UNSAFE_ENV_FOR_ROOT: &[&str] = &[
    // The dynamic loader and the C library: what to load, where to look for it,
    // and how names are resolved.
    "LD_*",
    "GCONV_PATH",
    "GETCONF_DIR",
    "HOSTALIASES",
    "LOCALDOMAIN",
    "LOCPATH",
    "MALLOC_TRACE",
    "NIS_PATH",
    "NLSPATH",
    "PATH_LOCALE",
    "RESOLV_HOST_CONF",
    "RES_OPTIONS",
    "TZDIR",
    // Shells: files that are run on start-up, and what changes how a script is
    // read.
    "BASH_ENV",
    "BASHOPTS",
    "CDPATH",
    "ENV",
    "FPATH",
    "GLOBIGNORE",
    "IFS",
    "NULLCMD",
    "PS4",
    "READNULLCMD",
    "SHELLOPTS",
    "TMPPREFIX",
    "ZDOTDIR",
    // Interpreters: where modules come from, and the options that run code.
    "JAVA_TOOL_OPTIONS",
    "PERL5DB",
    "PERL5LIB",
    "PERL5OPT",
    "PERLIO_DEBUG",
    "PERLLIB",
    "PYTHONHOME",
    "PYTHONINSPECT",
    "PYTHONPATH",
    "PYTHONUSERBASE",
    "RUBYLIB",
    "RUBYOPT",
    // Terminal databases.
    "TERMCAP",
    "TERMINFO",
    "TERMINFO_DIRS",
    "TERMPATH",
    // Kerberos.
    "KRB5_CONFIG*",
    "KRB5_KTNAME",
];

/// Whether root is not to pass on a variable with this name and value: the name
/// is on [`UNSAFE_ENV_FOR_ROOT`], or the value begins `()`, which is how bash
/// hands a function to the programs it starts. sudo removes those whatever they
/// are called.
fn is_unsafe_env_for_root(name: &OsStr, value: &OsStr) -> bool {
    let name = name.as_bytes();
    value.as_bytes().starts_with(b"()")
        || UNSAFE_ENV_FOR_ROOT
            .iter()
            .any(|entry| match entry.strip_suffix('*') {
                Some(prefix) => name.starts_with(prefix.as_bytes()),
                None => name == entry.as_bytes(),
            })
}

/// Take out of `vars` what root is not to pass on, with `remove` for each name
/// that goes, and return those names, sorted and each once. Nothing is removed
/// unless `root` is running: anyone else's environment is theirs, and `sudo` and
/// `doas` decide what crosses to the tools they run as root.
fn drop_env_with(
    root: bool,
    vars: impl IntoIterator<Item = (OsString, OsString)>,
    mut remove: impl FnMut(&OsStr),
) -> Vec<OsString> {
    if !root {
        return Vec::new();
    }
    let mut names: Vec<OsString> = vars
        .into_iter()
        // A name that is empty, or has an `=` in it (one may begin with one), is
        // not one `remove_var` takes: it panics.
        .filter(|(name, _)| !name.is_empty() && !name.as_bytes().contains(&b'='))
        .filter(|(name, value)| is_unsafe_env_for_root(name, value))
        .map(|(name, _)| name)
        .collect();
    names.sort();
    names.dedup();
    for name in &names {
        remove(name);
    }
    names
}

/// Cut this process's environment down, when root is running, to what can be
/// passed on to the tools it starts, and say which names were removed.
///
/// What a child gets is the environment as it is when the child starts, so this is
/// done once, in `main`, before anything is run and before there is a second
/// thread, next to [`harden_path_for_root`]. It protects what is started from
/// here on. It cannot take back code that `LD_PRELOAD` loaded into this process
/// before `main` ran.
pub fn drop_env_unsafe_for_root() -> Vec<OsString> {
    drop_env_with(is_root(), env::vars_os(), |name| env::remove_var(name))
}

/// Run a system tool with visible output (inherits stdio).
///
/// **System tier.** A bare `cmd` is looked up in the trusted directories only:
/// [`harden_env`] replaces the child's `PATH`, and that same `PATH` is where
/// `Command` searches for the program. So the name can resolve to a root-owned
/// directory and nowhere else. This is the tier for package managers,
/// `journalctl`, `flatpak` and the like.
///
/// It is the wrong tier for anything installed in the user's home (`uv` in
/// `~/.local/bin`, `cargo` in `~/.cargo/bin`): the trusted lookup cannot see
/// them, so the call returns `false` and nothing says why. Those go through
/// [`run_user`].
#[must_use = "a command that failed has to be reported, not assumed to have worked"]
pub fn run(cmd: &str, args: &[&str]) -> bool {
    let mut command = Command::new(cmd);
    command.args(args);
    harden_env(&mut command);
    keep_json_stdout_clean(&mut command);
    command.status().map(|s| s.success()).unwrap_or(false)
}

/// `--json` promises exactly one document on stdout, and a child that inherits
/// stdout is free to add lines of its own (`apt-get autoremove` certainly
/// does). So in JSON mode a visible command's stdout goes nowhere. Its stderr
/// is left alone: that is how a failure still reaches a person watching the
/// terminal, and no consumer parses it.
fn keep_json_stdout_clean(command: &mut Command) {
    if silent() {
        command.stdout(Stdio::null());
    }
}

/// Run a tool that belongs to the *user*, with visible output (inherits stdio).
///
/// **User tier**, the counterpart of [`run`]. `--dev` drives tools that their
/// installers put in the user's home (`~/.cargo/bin`, `~/.local/bin`, a version
/// manager's shims), so the trusted directories are the wrong place to look.
/// The name is resolved once, through the caller's own `$PATH`, to an absolute
/// path ([`which_path`]), and that path is what gets spawned.
///
/// The child keeps the caller's environment, `PATH` included. A shim or a
/// wrapper script finds the interpreter it needs only through the `PATH` it
/// was started with, and narrowing it is what made `--dev` lose track of
/// user-installed tools in 1.8.0. The one addition is [`TOOL_ENV_DEFAULTS`]:
/// switches that keep a tool's one-time setup out of a cleanup run, never
/// overriding a choice the caller has already made.
///
/// This is not an escalation: the tool runs with the caller's rights against
/// the caller's caches, so a binary the caller controls gains nothing. (Were the
/// caller root it would be one, and `main` has cut `$PATH` down to what root
/// alone controls first: [`harden_path_for_root`].) It must never be paired with
/// [`elevate`], which has its own trusted lookup.
#[must_use = "a command that failed has to be reported, not assumed to have worked"]
pub fn run_user(cmd: &str, args: &[&str]) -> bool {
    run_user_in(&env::var_os("PATH").unwrap_or_default(), cmd, args)
}

/// [`run_user`] with the search path passed in, so tests can aim it at a
/// scratch directory without touching the process environment.
fn run_user_in(paths: &OsStr, cmd: &str, args: &[&str]) -> bool {
    let Some(program) = which_path_in(cmd, paths) else {
        return false;
    };
    let mut command = user_command(&program, args);
    keep_json_stdout_clean(&mut command);
    command.status().map(|s| s.success()).unwrap_or(false)
}

/// [`run_user`] from the directory `at`, with the variables in `set`, and
/// without letting the tool's own chatter into our report: the user-tier
/// counterpart of [`run_quiet`], on the same terms. Nothing is
/// printed on success, a failure replays what the tool said, `--verbose` opts
/// back into the raw output, and the tool gets a null stdin.
///
/// `--dev` needs this more than the package managers do. The tools it drives
/// print whatever they like: `pnpm` a prune report, `uv` a summary and, on the
/// first run after an SDK install or upgrade, `dotnet` a welcome banner with
/// documentation links and a telemetry notice. None of it is ours, and it all
/// lands in the middle of our report.
#[must_use = "a command that failed has to be reported, not assumed to have worked"]
pub fn run_user_quiet(at: &Path, set: &[(&str, PathBuf)], cmd: &str, args: &[&str]) -> bool {
    let paths = env::var_os("PATH").unwrap_or_default();
    run_user_quiet_in(&paths, at, set, is_verbose(), cmd, args)
}

/// [`run_user_quiet`] over an explicit search path (see [`run_user_in`]).
fn run_user_quiet_in(
    paths: &OsStr,
    at: &Path,
    set: &[(&str, PathBuf)],
    verbose: bool,
    cmd: &str,
    args: &[&str],
) -> bool {
    let Some(program) = which_path_in(cmd, paths) else {
        return false;
    };
    let mut command = user_command(&program, args);
    command.current_dir(at);
    command.envs(set.iter().map(|(name, value)| (name, value)));
    if verbose {
        keep_json_stdout_clean(&mut command);
        return command.status().map(|s| s.success()).unwrap_or(false);
    }
    match command.output() {
        Ok(out) => {
            if !out.status.success() {
                replay_failure(&out);
            }
            out.status.success()
        }
        Err(_) => false,
    }
}

/// The command for a user-tier tool: the program at its resolved path, the
/// caller's environment, and the defaults from [`TOOL_ENV_DEFAULTS`].
fn user_command(program: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    apply_tool_env(&mut command, program);
    command
}

/// Environment a user-tier tool starts with unless the caller has already
/// chosen, keyed by the program's file name.
///
/// `dotnet` is the reason this exists. The first command after an SDK install
/// or upgrade runs one-time setup that nothing about clearing a cache asked
/// for, as a side effect of whatever command happened to come first:
///
/// * a welcome banner, with documentation links and a telemetry notice, on stdout;
/// * generating an ASP.NET Core HTTPS development certificate;
/// * adding the global-tools directory to the `PATH`;
/// * a workload integrity check, which may repair workloads over the network.
///
/// Each has its own switch, and `DOTNET_NOLOGO` covers only the first, which is
/// the cosmetic part. Hiding the banner while still generating a certificate
/// would be tidier, not better, so every switch is set. The telemetry opt-out
/// is here for the same reason: a cache cleaner should not report anything on
/// the user's behalf.
///
/// Checked against SDK 10.0.114: a first command with these switches writes the
/// SDK's first-run marker and nothing else. For the user's own next `dotnet`
/// command that is no longer a first run, so it shows no welcome or telemetry
/// message and does not run the workload check. The certificate and the tool
/// path keep markers of their own and are done then, as they would have been.
/// The workload check is the only one given up rather than put off;
/// `dotnet workload update` does what it would have done.
///
/// `DOTNET_SKIP_FIRST_TIME_EXPERIENCE` is the legacy first-run switch. Current
/// SDKs ignore it and older ones honoured it, so setting it costs nothing.
const TOOL_ENV_DEFAULTS: &[(&str, &[(&str, &str)])] = &[(
    "dotnet",
    &[
        ("DOTNET_NOLOGO", "1"),
        ("DOTNET_CLI_TELEMETRY_OPTOUT", "1"),
        ("DOTNET_GENERATE_ASPNET_CERTIFICATE", "false"),
        ("DOTNET_ADD_GLOBAL_TOOLS_TO_PATH", "false"),
        ("DOTNET_SKIP_WORKLOAD_INTEGRITY_CHECK", "1"),
        ("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1"),
    ],
)];

/// The [`TOOL_ENV_DEFAULTS`] that apply to `program` (matched on its file name
/// only, so a directory called `dotnet` does not make its contents dotnet),
/// minus any variable `is_set` says the caller already has.
fn tool_env_defaults(
    program: &Path,
    is_set: impl Fn(&str) -> bool,
) -> Vec<(&'static str, &'static str)> {
    let Some(name) = program.file_name().and_then(OsStr::to_str) else {
        return Vec::new();
    };
    TOOL_ENV_DEFAULTS
        .iter()
        .filter(|(tool, _)| *tool == name)
        .flat_map(|(_, vars)| vars.iter().copied())
        .filter(|(key, _)| !is_set(key))
        .collect()
}

/// Give `command` the defaults for `program`, leaving alone every variable the
/// caller's own environment already sets.
fn apply_tool_env(command: &mut Command, program: &Path) {
    for (key, value) in tool_env_defaults(program, |key| env::var_os(key).is_some()) {
        command.env(key, value);
    }
}

/// Run a command without letting its own chatter into our report.
///
/// The helpers we drive (`pacman -Sc`, `paru -Sc`, `flatpak uninstall`,
/// `journalctl --vacuum-size`) each print several lines of their own — on a
/// full `--all` run that was more foreign output than ours, which buried the
/// section results the user actually came for.
///
/// So we capture instead of inherit. On success nothing is printed: the
/// caller's own `✔` line is the report. On **failure** the captured stderr is
/// replayed under the caller's `✘` line, which is strictly better than before —
/// the error used to scroll past inside 30 lines of unrelated success chatter.
///
/// `--verbose` opts back into the raw firehose by delegating to [`run`].
///
/// `output()` gives the child a null stdin, which is the behaviour we want: a
/// helper that unexpectedly wants input fails fast with a captured message we
/// replay, instead of blocking forever. Inheriting stdin would be worse than it
/// sounds — the prompt itself goes to stderr, so we'd capture the question and
/// leave the terminal silently waiting for an answer nobody was asked for.
/// Privileged calls work because `main()` caches credentials up front via
/// `acquire_sudo`, which does inherit the terminal.
#[must_use = "a command that failed has to be reported, not assumed to have worked"]
pub fn run_quiet(cmd: &str, args: &[&str]) -> bool {
    if is_verbose() {
        return run(cmd, args);
    }
    match harden_env(Command::new(cmd).args(args)).output() {
        Ok(out) => {
            if !out.status.success() {
                replay_stderr(&out.stderr);
            }
            out.status.success()
        }
        Err(_) => false,
    }
}

/// Print a failed command's captured stderr, indented and dimmed to read as
/// context under the caller's error line rather than as report content.
/// Capped at 5 lines — a broken command can emit hundreds, and re-flooding the
/// report is the exact thing [`run_quiet`] exists to prevent.
fn replay_stderr(stderr: &[u8]) {
    if silent() {
        return;
    }
    let text = String::from_utf8_lossy(stderr);
    for line in text.lines().filter(|l| !l.trim().is_empty()).take(5) {
        outln!("      {}", shown(line).dimmed());
    }
}

/// What to show for a captured command that failed. Most tools complain on
/// stderr, but some (MSBuild-based ones among them) report errors on stdout, so
/// when stderr has nothing to say the explanation is looked for there.
fn failure_detail(out: &Output) -> &[u8] {
    if out.stderr.iter().all(u8::is_ascii_whitespace) {
        &out.stdout
    } else {
        &out.stderr
    }
}

fn replay_failure(out: &Output) {
    replay_stderr(failure_detail(out));
}

/// [`run_quiet`] with privilege escalation. Resolves and dispatches exactly as
/// [`elevate`] does — see the rationale there.
#[must_use = "a command that failed has to be reported, not assumed to have worked"]
pub fn elevate_quiet(privilege: Privilege, cmd: &str, args: &[&str]) -> bool {
    let Some((program, argv)) = escalation(privilege, cmd, args, &resolve_trusted) else {
        explain_unavailable(privilege, cmd);
        return false;
    };
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_quiet(&program, &argv)
}

/// Quiet counterpart to [`sudo`], using the helper detected at startup.
#[must_use = "a command that failed has to be reported, not assumed to have worked"]
pub fn sudo_quiet(cmd: &str, args: &[&str]) -> bool {
    elevate_quiet(current_privilege(), cmd, args)
}

/// How a command ended and what it printed, for a caller whose question is
/// answered by more than "did it succeed".
#[derive(Debug)]
pub struct Captured {
    /// The exit status; `None` when a signal ended the command.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// [`elevate_quiet`] for a read-only question that the exit status alone does not
/// answer. `pgrep` exits 1 for "none found", and so does `sudo` for "I refused",
/// so a `bool` cannot tell a clean "no" from a question that was never put.
///
/// Resolved and run exactly as [`elevate`] runs a command. `None` is "not
/// started", and has been said, as there.
#[must_use = "None means the command never ran, and nothing was learnt"]
pub fn elevate_capture(privilege: Privilege, cmd: &str, args: &[&str]) -> Option<Captured> {
    let Some((program, argv)) = escalation(privilege, cmd, args, &resolve_trusted) else {
        explain_unavailable(privilege, cmd);
        return None;
    };
    let out = match harden_env(Command::new(&program).args(&argv)).output() {
        Ok(out) => out,
        Err(e) => {
            note(&format!("not run: {cmd} could not be started ({e})"));
            return None;
        }
    };
    Some(Captured {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

// ══════════════════════════════════════════════════
//  Privilege Escalation
// ══════════════════════════════════════════════════

/// The privilege helper detected at startup.
///
/// `main()` sets this once via [`set_privilege`]; everywhere else — including
/// the legacy [`sudo`] wrapper used by `clean.rs` — reads it through
/// [`current_privilege`]. We deliberately avoid threading a `Privilege`
/// argument through every cleanup function: it would touch ~30 call sites
/// with no behavioural benefit.
static PRIVILEGE: OnceLock<Privilege> = OnceLock::new();

/// Quiet-mode flag set by `--quiet` / `-q`. When true, [`info`] and [`skip`]
/// produce no output and the banner sub-lines are hidden. Action lines
/// (section, success, warning, error) always print — those are the bits the
/// user actually needs to see.
static QUIET: OnceLock<bool> = OnceLock::new();

/// JSON-mode flag set by `--json`. When true, ALL human-facing output helpers
/// (banner, section, success, warning, error, info, skip) are silenced so the
/// only thing on stdout is the final JSON object that `main()` prints. Also
/// forces [`confirm`] to decline, so a stray prompt can never block a
/// non-interactive run.
static JSON: OnceLock<bool> = OnceLock::new();

/// Verbose flag set by `--verbose` / `-v`. When true, [`run_quiet`] stops
/// capturing and inherits stdio again, so every helper's raw output is visible.
/// This is the escape hatch for debugging a misbehaving package manager: the
/// clean report is the default, the firehose is one flag away.
static VERBOSE: OnceLock<bool> = OnceLock::new();

/// Record the detected privilege helper. Called once from `main()`.
/// Subsequent calls are silently ignored — `OnceLock` semantics.
pub fn set_privilege(p: Privilege) {
    let _ = PRIVILEGE.set(p);
}

/// Enable quiet mode. Called once from `main()` when `--quiet` is passed.
pub fn set_quiet(q: bool) {
    let _ = QUIET.set(q);
}

/// Returns true if `--quiet` was passed at startup.
pub fn is_quiet() -> bool {
    *QUIET.get().unwrap_or(&false)
}

/// Enable JSON mode. Called once from `main()` when `--json` is passed.
pub fn set_json(j: bool) {
    let _ = JSON.set(j);
    if j {
        // A machine consumer wants plain text; strip ANSI colors everywhere.
        colored::control::set_override(false);
    }
}

/// Returns true if `--json` was passed at startup. In JSON mode every human
/// output helper is silenced and prompts auto-decline.
pub fn is_json() -> bool {
    *JSON.get().unwrap_or(&false)
}

/// True when no human-facing chatter should be printed at all (JSON mode).
fn silent() -> bool {
    is_json()
}

/// Enable verbose mode. Called once from `main()` when `--verbose` is passed.
/// JSON mode wins: a machine consumer must never get helper output on stdout,
/// so `main()` never enables verbose alongside `--json`.
pub fn set_verbose(v: bool) {
    let _ = VERBOSE.set(v);
}

/// Returns true if `--verbose` was passed at startup.
pub fn is_verbose() -> bool {
    *VERBOSE.get().unwrap_or(&false)
}

/// Current privilege helper, or `Privilege::Sudo` if `main()` never set one
/// (e.g. in unit tests that exercise [`elevate`] directly).
pub fn current_privilege() -> Privilege {
    *PRIVILEGE.get().unwrap_or(&Privilege::Sudo)
}

/// Run `cmd` with the requested privilege helper. `Privilege::Root` runs
/// the command directly because we are already uid 0. `Privilege::None` means
/// no escalation tool exists — there is nothing to run, so we report failure
/// without spawning anything (the caller should have already warned the user).
///
/// Both the helper and the target command are resolved through
/// [`resolve_trusted`] first, so neither is looked up in the caller's `$PATH`.
/// This is the single choke point for privileged execution — the ~40 call sites
/// in `clean.rs` keep passing bare names and inherit the guarantee for free.
#[must_use = "a command that failed has to be reported, not assumed to have worked"]
pub fn elevate(privilege: Privilege, cmd: &str, args: &[&str]) -> bool {
    let Some((program, argv)) = escalation(privilege, cmd, args, &resolve_trusted) else {
        explain_unavailable(privilege, cmd);
        return false;
    };
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    run(&program, &argv)
}

/// What to spawn to run `cmd args…` under `privilege`: a program and its
/// arguments, or `None` when it must not run at all. That is the case when no
/// escalation tool exists, and when the command or the tool is not found by
/// `resolve` ([`resolve_trusted`] outside of tests).
///
/// Refuse rather than fall back to a `$PATH` lookup: with root behind the call,
/// "not in a trusted directory" must never mean "try anywhere". The command is
/// handed to `sudo`/`doas` as the absolute path `resolve` found, so it can
/// neither be looked up again nor be taken for an option.
fn escalation(
    privilege: Privilege,
    cmd: &str,
    args: &[&str],
    resolve: &dyn Fn(&str) -> Option<String>,
) -> Option<(String, Vec<String>)> {
    let target = resolve(cmd)?;
    let args = args.iter().map(|a| a.to_string());
    match privilege {
        Privilege::Root => Some((target, args.collect())),
        Privilege::Sudo | Privilege::Doas => {
            let helper = resolve(privilege.name())?;
            Some((helper, std::iter::once(target).chain(args).collect()))
        }
        Privilege::None => None,
    }
}

/// [`elevate`] with `input` fed to the command's stdin.
///
/// For handing root a payload without leaving it in a file first: a file in a
/// directory an unprivileged process can write to is a file that process can
/// swap between the moment it was checked and the moment root reads it. A pipe
/// has no such window.
///
/// Resolution and environment are exactly [`elevate`]'s. `true` means the
/// command exited 0 *and* every byte of `input` reached it: a command that
/// stopped reading early is a failure whatever its exit status says, since
/// what it did with a short input is not something to vouch for.
#[must_use = "a command that failed has to be reported, not assumed to have worked"]
pub fn elevate_with_input(privilege: Privilege, cmd: &str, args: &[&str], input: &[u8]) -> bool {
    let Some((program, argv)) = escalation(privilege, cmd, args, &resolve_trusted) else {
        explain_unavailable(privilege, cmd);
        return false;
    };
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    run_with_input(&program, &argv, input)
}

/// Spawn `cmd` with the hardened environment, write `input` to its stdin, and
/// wait for it. Stdout and stderr follow the usual rules for visible commands,
/// and a password prompt still reaches the terminal (sudo and doas ask on the
/// tty, not on stdin).
fn run_with_input(cmd: &str, args: &[&str], input: &[u8]) -> bool {
    let mut command = Command::new(cmd);
    command.args(args).stdin(Stdio::piped());
    harden_env(&mut command);
    keep_json_stdout_clean(&mut command);
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    // A command that exits without reading (a refused password, a policy
    // denial) makes the write fail with a broken pipe. Rust ignores SIGPIPE, so
    // that arrives here as an error rather than killing us, and the exit
    // status below tells the rest. Dropping the handle sends EOF.
    let delivered = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(input).is_ok())
        .unwrap_or(false);
    let succeeded = child.wait().map(|s| s.success()).unwrap_or(false);
    delivered && succeeded
}

/// [`elevate_with_input`] for a command whose output is not ours to show: what
/// it prints is captured, and a failure replays what it said, as for
/// [`elevate_quiet`].
///
/// For the tools that can only be told "yes" at a prompt. `pacman -Scc` is the
/// one that matters: `--noconfirm` answers every question with its default, and
/// the default for "remove ALL files from cache?" is no, so the deep clean was
/// a command that succeeded at doing nothing.
///
/// `true` means the command exited 0 and every byte of `input` reached it.
#[must_use = "a command that failed has to be reported, not assumed to have worked"]
pub fn elevate_quiet_with_input(
    privilege: Privilege,
    cmd: &str,
    args: &[&str],
    input: &[u8],
) -> bool {
    let Some((program, argv)) = escalation(privilege, cmd, args, &resolve_trusted) else {
        explain_unavailable(privilege, cmd);
        return false;
    };
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    if is_verbose() {
        return run_with_input(&program, &argv, input);
    }
    run_quiet_with_input(&program, &argv, input)
}

/// [`elevate_quiet_with_input`] with the helper detected at startup.
#[must_use = "a command that failed has to be reported, not assumed to have worked"]
pub fn sudo_quiet_with_input(cmd: &str, args: &[&str], input: &[u8]) -> bool {
    elevate_quiet_with_input(current_privilege(), cmd, args, input)
}

/// [`run_with_input`] with stdout and stderr captured instead of inherited.
///
/// The input is written from a thread, because a command is free to fill its
/// output pipes before it reads a byte of ours, and a writer that waits for the
/// reader while the reader waits for the writer is a hang.
fn run_quiet_with_input(cmd: &str, args: &[&str], input: &[u8]) -> bool {
    let mut command = Command::new(cmd);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    harden_env(&mut command);
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    let writer = child.stdin.take().map(|mut stdin| {
        let input = input.to_vec();
        std::thread::spawn(move || stdin.write_all(&input).is_ok())
    });
    let Ok(out) = child.wait_with_output() else {
        return false;
    };
    // Joined after the wait: the command has exited by now, so the writer has
    // either finished or failed on a pipe nobody reads.
    let delivered = writer
        .map(|handle| handle.join().unwrap_or(false))
        .unwrap_or(false);
    if !out.status.success() {
        replay_failure(&out);
    }
    delivered && out.status.success()
}

/// A dimmed line of explanation, indented like the lines [`run_quiet`] replays
/// from a failed command.
fn note(msg: &str) {
    if silent() {
        return;
    }
    outln!("      {}", shown(msg).dimmed());
}

/// Say why a privileged command was not even started. Without this a `false`
/// from [`elevate`] reads as the command having failed, when what failed is
/// finding it.
fn explain_unavailable(privilege: Privilege, cmd: &str) {
    note(&unavailable(privilege, cmd, &resolve_trusted));
}

/// The sentence for [`explain_unavailable`], with the lookup passed in so a test
/// does not depend on what the machine has installed.
fn unavailable(
    privilege: Privilege,
    cmd: &str,
    resolve: &dyn Fn(&str) -> Option<String>,
) -> String {
    let dirs = trusted_dirs().join(", ");
    match privilege {
        Privilege::None => "not run: not root, and neither sudo nor doas was found".to_string(),
        _ if resolve(cmd).is_none() => {
            format!("not run: {cmd} is not in a directory trusted for root ({dirs})")
        }
        Privilege::Sudo | Privilege::Doas => format!(
            "not run: {} is not in a directory trusted for root ({dirs})",
            privilege.name()
        ),
        Privilege::Root => format!("not run: {cmd} could not be started"),
    }
}

/// Cache the user's password / authorisation for the chosen helper.
///
/// `sudo -v` extends the auth-cache; `doas` has no equivalent, so we send a
/// no-op command (`true`) that simply triggers the password prompt.
pub fn acquire_privilege(privilege: Privilege) -> bool {
    match privilege {
        Privilege::Root => true,
        // Resolved for the same reason as `elevate`: this is the call that
        // prompts for the password, so a shadowed `sudo`/`doas` here would
        // harvest it.
        Privilege::Sudo => match resolve_trusted("sudo") {
            Some(p) => run(&p, &["-v"]),
            None => false,
        },
        Privilege::Doas => match resolve_trusted("doas") {
            Some(p) => run(&p, &["true"]),
            None => false,
        },
        Privilege::None => false,
    }
}

/// Backwards-compatible wrapper. Delegates to [`elevate`] with the helper
/// detected at startup (set by `main()` via [`set_privilege`]).
#[must_use = "a command that failed has to be reported, not assumed to have worked"]
pub fn sudo(cmd: &str, args: &[&str]) -> bool {
    elevate(current_privilege(), cmd, args)
}

/// What a user-level tool prints when run from the directory `at`, or `None`
/// when it cannot be started or does not exit 0.
///
/// **User tier**, on the same terms as [`run_user`]. Not restricted to
/// [`TRUSTED_BIN_DIRS`], because `--dev` drives tools that legitimately live in
/// the user's home: rustup puts `cargo` in `~/.cargo/bin`, and the
/// `uv`/`deno`/`pnpm`/`bun` installers default to `~/.local/bin`. Those run with
/// the caller's own privileges against the caller's own cache, so a binary they
/// control is not an escalation. The name is resolved through the caller's
/// `$PATH` ([`which_path`]) and the child keeps the caller's environment; for
/// root that `$PATH` is the one [`harden_path_for_root`] left.
/// Privileged callers use [`capture_trusted`].
pub fn capture_in_dir(at: &Path, cmd: &str, args: &[&str]) -> Option<String> {
    let paths = env::var_os("PATH").unwrap_or_default();
    let program = which_path_in(cmd, &paths)?;
    let out = user_command(&program, args)
        .current_dir(at)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// [`capture_in_dir`] over an explicit search path (see [`run_user_in`]), and
/// whatever the exit status was.
#[cfg(test)]
fn capture_in(paths: &OsStr, cmd: &str, args: &[&str]) -> Option<String> {
    let program = which_path_in(cmd, paths)?;
    capture_program(&program, args, false)
}

/// Run `program` and return its trimmed stdout. `harden` picks the
/// environment the child gets: the trusted `PATH` (see [`harden_env`]) or the
/// caller's own.
fn capture_program(program: &Path, args: &[&str], harden: bool) -> Option<String> {
    let mut command = Command::new(program);
    command.args(args);
    if harden {
        harden_env(&mut command);
    } else {
        apply_tool_env(&mut command, program);
    }
    command
        .stderr(Stdio::null())
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// [`capture`] that also looks at how the tool ended: its output when it exited
/// 0, and `None` when it did not or could not be started.
///
/// **User tier**, like [`capture`]. For the runs whose output we read *and*
/// whose success we report, `nix-collect-garbage` among them: [`capture`] hands
/// back whatever the tool printed even when it failed, so a failure looked like
/// a quiet success. What a failed tool said is shown, as [`run_user_quiet`] does.
#[must_use = "None means the tool failed, and that has to be reported"]
pub fn capture_checked(cmd: &str, args: &[&str]) -> Option<String> {
    capture_checked_in(&env::var_os("PATH").unwrap_or_default(), cmd, args)
}

/// [`capture_checked`] over an explicit search path (see [`run_user_in`]).
fn capture_checked_in(paths: &OsStr, cmd: &str, args: &[&str]) -> Option<String> {
    let Some(program) = which_path_in(cmd, paths) else {
        note(&format!("{cmd} was not found in your PATH"));
        return None;
    };
    let out = user_command(&program, args).output().ok()?;
    if !out.status.success() {
        replay_failure(&out);
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// [`capture`] restricted to [`TRUSTED_BIN_DIRS`], for output we act on with
/// root behind it.
///
/// A tool whose output is handed to a privileged command must not be one a
/// user can shadow: it would not need to run as root itself, only to name the
/// things we then delete. Returns `None` when the tool is not in a trusted
/// directory, and the output whatever the tool's exit status was; a caller that
/// reads a list and acts on "nothing there" wants [`list_trusted`] instead.
pub fn capture_trusted(cmd: &str, args: &[&str]) -> Option<String> {
    let target = resolve_trusted(cmd)?;
    capture_program(Path::new(&target), args, true)
}

/// How a read-only listing came out.
#[derive(Debug, PartialEq, Eq)]
pub enum Listing {
    /// The tool printed a list.
    Found(String),
    /// It ran, and there is nothing to list.
    Nothing,
    /// It could not be run, or it ended the way a broken tool does. What it said
    /// has been shown.
    Failed,
}

/// What a tool that has nothing to list exits with.
#[derive(Clone, Copy, Debug)]
pub enum WhenEmpty {
    /// 0, like nearly everything.
    Exit0,
    /// 1, with no output: `pacman -Qdtq` (checked against pacman 7.1).
    Exit1,
}

/// What a finished listing means, decided apart from running it.
///
/// A tool that cannot look and a tool that looked and found nothing both print
/// nothing, and "nothing found" is a success line that must not be said of a
/// listing that never happened: a locked package database was reported as
/// "No orphans found". Where the exit status separates the two it is enough;
/// where a tool uses 1 for both (pacman), what separates them is that its
/// errors are the `error:` lines — its warnings, for instance about sync
/// databases that were never downloaded, come with a harmless run too.
fn classify_listing(code: Option<i32>, stdout: &str, stderr: &str, empty: WhenEmpty) -> Listing {
    let stdout = stdout.trim();
    match code {
        Some(0) => {}
        Some(1)
            if matches!(empty, WhenEmpty::Exit1)
                && stdout.is_empty()
                && !stderr.lines().any(|l| l.trim_start().starts_with("error:")) =>
        {
            return Listing::Nothing;
        }
        _ => return Listing::Failed,
    }
    if stdout.is_empty() {
        Listing::Nothing
    } else {
        Listing::Found(stdout.to_string())
    }
}

/// Run a read-only listing from a [`TRUSTED_BIN_DIRS`] tool and say what it
/// came to ([`Listing`]); a failure explains itself, as for [`run_quiet`].
pub fn list_trusted(cmd: &str, args: &[&str], empty: WhenEmpty) -> Listing {
    let Some(target) = resolve_trusted(cmd) else {
        note(&format!(
            "{cmd} is not in a directory trusted for root ({})",
            trusted_dirs().join(", ")
        ));
        return Listing::Failed;
    };
    let mut command = Command::new(&target);
    command.args(args);
    harden_env(&mut command);
    let Ok(out) = command.output() else {
        note(&format!("{cmd} could not be started"));
        return Listing::Failed;
    };
    let listing = classify_listing(
        out.status.code(),
        &String::from_utf8_lossy(&out.stdout),
        &String::from_utf8_lossy(&out.stderr),
        empty,
    );
    if listing == Listing::Failed {
        replay_failure(&out);
    }
    listing
}

/// Check if a command exists in PATH, as something [`run_user`] could start.
///
/// Same lookup as [`which_path`]: an executable file in an absolute `$PATH`
/// entry, not merely any file of that name.
///
/// Walks $PATH directly instead of spawning a `which` subprocess —
/// faster, more reliable, and works on systems where `which` itself
/// is not installed (e.g. minimal Alpine containers).
pub fn which(cmd: &str) -> bool {
    which_path(cmd).is_some()
}

/// Find `cmd` the way a shell would, but safely: the first *executable file*
/// reachable through an *absolute* `$PATH` entry.
///
/// This is how the user tier ([`run_user`], [`capture`]) turns a bare name into
/// the program to spawn. Resolving it here, once, instead of leaving it to
/// `Command` keeps the answer independent of whatever environment the child is
/// later given, and makes [`which`] and the launch agree on what "installed"
/// means.
///
/// * Relative and empty entries are skipped. To a shell an empty entry means
///   "the current directory", so `PATH=:/usr/bin` would let a file dropped into
///   whatever directory we happen to run from be started: the planted-binary
///   problem [`resolve_trusted`] closes for privileged commands.
/// * A name containing `/` is not searched for. It is accepted only as an
///   absolute path to an executable file.
/// * Directories and files without an execute bit are skipped, so a data file
///   called `go` early on the path does not shadow the real tool behind it.
pub fn which_path(cmd: &str) -> Option<PathBuf> {
    which_path_in(cmd, &env::var_os("PATH").unwrap_or_default())
}

/// [`which_path`] over an explicit search path (see [`run_user_in`]).
fn which_path_in(cmd: &str, paths: &OsStr) -> Option<PathBuf> {
    if cmd.is_empty() {
        return None;
    }
    if cmd.contains('/') {
        let path = Path::new(cmd);
        return (path.is_absolute() && is_executable_file(path)).then(|| path.to_path_buf());
    }
    env::split_paths(paths)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(cmd))
        .find(|candidate| is_executable_file(candidate))
}

/// A regular file (symlinks followed) with at least one execute bit set.
fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Availability check for a command we intend to run with privileges. Must agree
/// with what [`elevate`] accepts — gating on the looser [`which`] would pick a
/// branch (e.g. a planted `dnf`) that then refuses to execute.
pub fn which_trusted(cmd: &str) -> bool {
    resolve_trusted(cmd).is_some()
}

/// Check if running as root (uid 0)
pub fn is_root() -> bool {
    // From /proc, not `id -u`: a shadowed `id` printing "0" would convince us we
    // are already root, so we would skip escalation and every privileged step
    // would fail. Format: `Uid:\t<real>\t<effective>\t<saved>\t<fs>`.
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                let mut f = rest.split_whitespace();
                let _real = f.next();
                if let Some(effective) = f.next() {
                    return effective == "0";
                }
            }
        }
    }
    // No /proc (unusual container or chroot).
    capture_trusted("id", &["-u"])
        .map(|id| id == "0")
        .unwrap_or(false)
}

/// Acquire sudo privileges (prompts for password).
///
/// Kept as a thin wrapper so the legacy `main.rs` path keeps working until
/// it is converted to call [`acquire_privilege`] directly.
pub fn acquire_sudo() -> bool {
    let p = current_privilege();
    if p == Privilege::Root {
        return true;
    }
    if !silent() {
        outln!();
        outln!(
            "  {}",
            format!("🔐 Requesting privileges ({})...", p.name()).yellow()
        );
    }
    acquire_privilege(p)
}

// ═══════════════════════════════════════════════════
//  File Operations
// ═══════════════════════════════════════════════════

/// What a file occupies on disk: the blocks its filesystem gave it (`st_blocks`,
/// always counted in 512-byte units), not the length of what it holds.
///
/// The two differ both ways. A sparse file, or one the filesystem compresses,
/// takes less than its length, and a small file takes a whole block. Everything
/// reported as freed is about the disk, so this is the one that counts, as it
/// is for `du`. (On a filesystem that shares extents between files, a snapshot
/// or a reflink, it is still an upper bound: what another file shares stays.)
pub fn allocated(md: &fs::Metadata) -> u64 {
    md.blocks().saturating_mul(512)
}

/// What removing a set of files frees: their [`allocated`] blocks, except that a
/// file with more than one name frees nothing until its last name is gone. Only
/// files are added (a directory's own count of links is its subdirectories). So
/// such a file counts once, and only when every one of its names is in the set;
/// a pnpm store whose files are also linked into projects is worth nothing
/// until those projects go, and says so.
#[derive(Default)]
struct Footprint {
    /// Files with a single name.
    whole: u64,
    /// Files with several, by device and inode.
    shared: std::collections::HashMap<(u64, u64), Shared>,
}

struct Shared {
    bytes: u64,
    /// Names the filesystem says it has, and names met so far.
    links: u64,
    seen: u64,
}

impl Footprint {
    fn add(&mut self, md: &fs::Metadata) {
        let bytes = allocated(md);
        if md.nlink() <= 1 {
            self.whole += bytes;
            return;
        }
        let entry = self.shared.entry((md.dev(), md.ino())).or_insert(Shared {
            bytes,
            links: md.nlink(),
            seen: 0,
        });
        entry.seen += 1;
    }

    fn total(&self) -> u64 {
        self.whole
            + self
                .shared
                .values()
                .filter(|f| f.seen >= f.links)
                .map(|f| f.bytes)
                .sum::<u64>()
    }
}

/// What removing the one directory entry described by `md` frees (see
/// [`Footprint`]): for a file, its blocks when it has no other name. A directory
/// is [`dir_size`]'s business, and a link is its own few bytes.
pub fn footprint_of(md: &fs::Metadata) -> u64 {
    let mut footprint = Footprint::default();
    footprint.add(md);
    footprint.total()
}

/// What removing `path` frees: the disk space ([`allocated`]) of the files in
/// it, skipping symlinks, with the rule for files that have other names (see
/// [`Footprint`]). Directories are not counted, so a tree of empty directories
/// is 0, as "nothing to clean" needs. Neither is what is on another file system
/// mounted inside the tree: it is not removed with the tree (see
/// [`remove_entry`]), so it is not freed either.
///
/// `path` is spelled the way the mounts are, a real path; [`dir_size`] takes any.
///
/// Reads type and size from the `DirEntry` the directory scan already produced.
/// The `is_symlink()` / `is_dir()` / `metadata()` chain this replaced re-resolved
/// each path three times; on a 40 000-file tree that was 88 ms versus `du`'s 34.
/// `~/.cache` is the deepest tree the tool touches, and on a spinning disk the
/// syscall count is the runtime.
///
/// Iterative so a deep tree cannot overflow the stack.
pub fn dir_size_in(path: &Path, mounts: &Mounts) -> u64 {
    tree_size(path, mounts, None)
}

/// What removing `path` frees when this process removes it itself, as with a
/// user's cache: [`dir_size_in`], without what is in a directory of another
/// user's that only that user can write to. It cannot be removed, so it is not
/// freed either, and a dry run that counted it would promise more than the run
/// frees. For root this is [`dir_size_in`], since root can remove it. What
/// `sudo` is going to remove is measured with [`dir_size_in`] too: root takes it
/// out, whoever it belongs to.
pub fn dir_size_removable(path: &Path, mounts: &Mounts) -> u64 {
    tree_size(path, mounts, Some(&owned_by_the_user))
}

/// [`dir_size_removable`], calling `seen` for each file it measures.
pub fn dir_size_removable_counted(
    path: &Path,
    mounts: &Mounts,
    seen: &mut dyn FnMut(fs::FileType),
) -> u64 {
    tree_size_counted(path, mounts, Some(&owned_by_the_user), seen)
}

/// The walk of [`dir_size_in`] and [`dir_size_removable`]. With `others`, a
/// directory that is closed to us (see [`is_closed_to_us`]) is left out with
/// everything in it, the tree itself included.
fn tree_size(path: &Path, mounts: &Mounts, others: Option<Ours<'_>>) -> u64 {
    tree_size_counted(path, mounts, others, &mut |_| {})
}

fn tree_size_counted(
    path: &Path,
    mounts: &Mounts,
    others: Option<Ours<'_>>,
    seen: &mut dyn FnMut(fs::FileType),
) -> u64 {
    let Ok(top) = fs::symlink_metadata(path) else {
        return 0;
    };
    if top.is_symlink() {
        return 0;
    }
    if others.is_some_and(|ours| is_closed_to_us(&top, path, ours)) {
        return 0;
    }
    let mut footprint = Footprint::default();
    if !top.is_dir() {
        footprint.add(&top);
        return footprint.total();
    }

    // Almost no tree has a mount inside it, and then there is nothing to compare
    // each entry with. In path order, which is how `below` hands them over.
    let apart: Vec<&Path> = mounts.below(path).collect();
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            // A mount point is left as it is, a file too: a file can be
            // bind-mounted over a file.
            if !apart.is_empty() && apart.binary_search(&entry.path().as_path()).is_ok() {
                continue;
            }
            if ft.is_dir() {
                // Only a directory is looked at, and only when something is to be
                // left out.
                if let Some(ours) = others {
                    if entry
                        .metadata()
                        .is_ok_and(|md| is_closed_to_us(&md, &entry.path(), ours))
                    {
                        continue;
                    }
                }
                stack.push(entry.path());
            } else if let Ok(md) = entry.metadata() {
                footprint.add(&md);
                seen(ft);
            }
        }
    }
    footprint.total()
}

/// How long a walk goes unannounced, and how often its count is redrawn after that.
const SCAN_REDRAW: Duration = Duration::from_millis(300);

/// A line that counts what a long walk has been through, so that a slow disk
/// does not look like a hang. It is drawn only on a terminal, only once the walk
/// has taken a moment, and is wiped when the value is dropped.
pub struct Scanning<W: Write> {
    out: Option<W>,
    every: Duration,
    last: Instant,
    files: u64,
    drawn: bool,
}

impl Scanning<io::Stdout> {
    /// Counts on stdout, or not at all: with `--quiet` or `--json`, into a pipe
    /// or a file, or on a terminal that cannot redraw a line.
    pub fn on_terminal() -> Self {
        let wanted = !is_quiet()
            && !silent()
            && io::stdout().is_terminal()
            && env::var_os("TERM").is_none_or(|term| term != "dumb");
        Scanning::new(wanted.then(io::stdout), SCAN_REDRAW)
    }
}

impl<W: Write> Scanning<W> {
    fn new(out: Option<W>, every: Duration) -> Self {
        Scanning {
            out,
            every,
            last: Instant::now(),
            files: 0,
            drawn: false,
        }
    }

    /// One more file has been measured.
    pub fn file(&mut self) {
        self.files += 1;
        let Some(out) = self.out.as_mut() else {
            return;
        };
        if self.last.elapsed() < self.every {
            return;
        }
        // A terminal that has gone away is no reason to stop the run.
        let _ = write!(
            out,
            "\r    {} Scanning... {} files\x1b[K",
            "ℹ".blue(),
            self.files
        );
        let _ = out.flush();
        self.drawn = true;
        self.last = Instant::now();
    }
}

impl<W: Write> Drop for Scanning<W> {
    fn drop(&mut self) {
        if let (true, Some(out)) = (self.drawn, self.out.as_mut()) {
            let _ = write!(out, "\r\x1b[K");
            let _ = out.flush();
        }
    }
}

/// [`dir_size_in`] for a path spelled any way, against the mounts there are now.
/// A list of mounts that cannot be read leaves the figure as it would be
/// without mounts: it only says what a run would free, and a run does not go on
/// without the list.
pub fn dir_size(path: &Path) -> u64 {
    dir_size_against(path, &Mounts::read().unwrap_or_default())
}

/// [`dir_size`] with the mounts handed in, so that a test can say what is mounted where.
fn dir_size_against(path: &Path, mounts: &Mounts) -> u64 {
    // A link is not followed (see `dir_size_in`), so it is looked at before it is resolved.
    if fs::symlink_metadata(path).is_ok_and(|md| md.is_symlink()) {
        return 0;
    }
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    dir_size_in(&real, mounts)
}

/// Whether part of `dir` is closed to this process, so that [`dir_size`] of it
/// is only what could be seen and not what is there. A link is not followed.
pub fn hides_from_us(dir: &Path) -> bool {
    if fs::symlink_metadata(dir).is_ok_and(|md| md.is_symlink()) {
        return false;
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        match fs::read_dir(&dir) {
            Ok(entries) => stack.extend(
                entries
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|kind| kind.is_dir()))
                    .map(|e| e.path()),
            ),
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => return true,
            Err(_) => {}
        }
    }
    false
}

/// What the files below `dir` occupy as root sees them, for a directory that is
/// closed to us and that root is about to empty. `None` when it could not be
/// asked.
pub fn size_as_root(dir: &str) -> Option<u64> {
    let args = [dir, "-xdev", "-type", "f", "-printf", "%i %n %b\\n"];
    let answer = elevate_capture(current_privilege(), "find", &args)?;
    (answer.code == Some(0)).then(|| size_of_listing(&answer.stdout))
}

/// The sum for lines of `inode links blocks`, counted as [`Footprint`] counts:
/// a file with a name outside what was listed frees nothing.
fn size_of_listing(listing: &str) -> u64 {
    // inode -> (links, names listed, blocks)
    let mut files = std::collections::HashMap::<u64, (u64, u64, u64)>::new();
    for line in listing.lines() {
        let mut fields = line.split(' ').map(str::parse::<u64>);
        if let (Some(Ok(inode)), Some(Ok(links)), Some(Ok(blocks))) =
            (fields.next(), fields.next(), fields.next())
        {
            files.entry(inode).or_insert((links, 0, blocks)).1 += 1;
        }
    }
    files
        .values()
        .filter(|(links, names, _)| names >= links)
        .map(|(_, _, blocks)| blocks.saturating_mul(512))
        .sum()
}

/// What emptying a directory came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Emptied {
    /// Bytes of what is gone.
    pub freed: u64,
    /// Entries tried, and how many of those are still there.
    pub tried: usize,
    pub failed: usize,
    /// The first that is still there, and why.
    pub first_failure: Option<String>,
    /// Mount points that were not entered, and are as they were: another file
    /// system is not part of a cache, whatever it is mounted on.
    pub left: Vec<PathBuf>,
    /// What belongs to another user and was not removed (see
    /// [`Removal::foreign`]). Not a failure.
    pub foreign: Vec<PathBuf>,
}

impl Emptied {
    /// Note what became of one entry of `size` bytes (see [`remove_entry`]).
    pub fn add(&mut self, path: &Path, size: u64, result: io::Result<Removal>) {
        self.tried += 1;
        match result {
            Ok(removal) => {
                // What was gone before we got to it freed nothing of ours, and
                // left nothing behind.
                // Less what stayed in it, which is part of what was measured.
                if removal.removed {
                    self.freed += size.saturating_sub(removal.kept);
                }
                self.left.extend(removal.left);
                self.foreign.extend(removal.foreign);
            }
            Err(why) => {
                self.failed += 1;
                if self.first_failure.is_none() {
                    self.first_failure = Some(format!("{}: {why}", path.display()));
                }
            }
        }
    }

    /// Say which mount points were left alone, and why. Not a failure: leaving
    /// them is the job, but a directory that does not end up empty deserves
    /// its explanation. What belongs to another user is named too, when detail is
    /// asked for (see [`mention_foreign`]).
    pub fn mention_left(&self) {
        for note in self.left_notes() {
            warning(&note);
        }
        mention_foreign(&self.foreign);
    }

    /// One line for each mount point that was left, in the order of the paths and
    /// not of the directory listings they came from.
    fn left_notes(&self) -> Vec<String> {
        let mut left: Vec<&PathBuf> = self.left.iter().collect();
        left.sort();
        left.into_iter()
            .map(|mount| {
                format!(
                    "Kept {}: another file system is mounted there",
                    mount.display()
                )
            })
            .collect()
    }

    /// The error to report for emptying `dir`, when anything is still there.
    pub fn complaint(&self, dir: &Path) -> Option<String> {
        let first = self.first_failure.as_deref()?;
        Some(format!(
            "Could not remove {} of {} item(s) in {}: {first}",
            self.failed,
            self.tried,
            dir.display()
        ))
    }
}

/// One line for each of `paths`, which belong to another user and are kept as
/// they are, in the order of the paths.
fn foreign_notes(paths: &[PathBuf]) -> Vec<String> {
    let mut paths: Vec<&PathBuf> = paths.iter().collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| format!("Kept {}: it belongs to another user", path.display()))
        .collect()
}

/// Name what was left because it belongs to another user, and only under
/// `--verbose`. A program run with `sudo` makes such a directory in a person's
/// cache; it is not theirs to remove and no flag would change that, so a line
/// about it on every run would be noise.
pub fn mention_foreign(paths: &[PathBuf]) {
    if !is_verbose() {
        return;
    }
    for line in foreign_notes(paths) {
        note(&line);
    }
}

/// What became of one entry of a cache directory (see [`remove_entry`]).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Removal {
    /// Whether it was removed or, for a tree with a mount point or another
    /// user's files inside it, all of it that is neither. False when it was gone
    /// before we got to it, when it is a mount point itself, and when it
    /// belongs to another user.
    pub removed: bool,
    /// The mount points that were not entered, and are as they were.
    pub left: Vec<PathBuf>,
    /// What belongs to another user and could not be removed, left as it is. A
    /// program run with `sudo` makes such a directory in the user's own cache. It
    /// is not the user's to take away, and no flag would change that, so it is
    /// not a failure.
    pub foreign: Vec<PathBuf>,
    /// How many bytes of what was measured for the entry, with
    /// [`dir_size_removable`], are in `foreign`.
    pub kept: u64,
}

/// Remove one entry of a cache directory: a file, a symlink (the link, never
/// what it points to) or a directory tree. [`Removal::removed`] is false when it
/// was already gone, which is as good.
///
/// What most often stops an owner from removing a tree is a directory that has
/// lost its write bit. Go makes its module cache read-only on purpose; an AUR
/// build that fetched modules without `-modcacherw` leaves exactly that in the
/// helper's cache; and whatever was trashed from such a tree arrives in the
/// trash the same way. `rm -rf` fails on it too. Giving the owner back access to
/// the tree's directories and trying once more is the `chmod -R u+w` that
/// clearing it by hand takes, and it only touches what is being deleted. What
/// still cannot be removed after that is either another user's, which stays
/// ([`Removal::foreign`]), or the error, for the caller to report.
///
/// A mount point is neither removed nor entered: another file system is not part
/// of a cache, whatever it is mounted on, and `remove_dir_all` would go in and
/// empty it. A tree with one inside it is removed around it, and the directories
/// on the way to it stay. `path` is spelled the way the mounts are (see
/// [`Mounts`]).
pub fn remove_entry(path: &Path, is_real_dir: bool, mounts: &Mounts) -> io::Result<Removal> {
    remove_entry_as(path, is_real_dir, mounts, &owned_by_the_user)
}

/// Whether an entry is the user's own to remove, as far as whose it is goes.
type Ours<'a> = &'a dyn Fn(&Path, &fs::Metadata) -> bool;

/// The effective user of this process, asked once (`roots::effective_ids`).
/// `None` when that cannot be read.
fn own_uid() -> Option<u32> {
    static UID: OnceLock<Option<u32>> = OnceLock::new();
    *UID.get_or_init(|| crate::roots::effective_ids().map(|ids| ids.uid))
}

/// What a run takes to be ours: what the user who runs it owns. Root is nobody in
/// particular and removes what it can reach, and a user that cannot be named is
/// not told apart from the others, so for both a failure to remove is a failure.
fn owned_by_the_user(_path: &Path, md: &fs::Metadata) -> bool {
    is_the_users(own_uid(), md.uid())
}

/// Whether what the user `owner` owns is the user's, for a run by `me`.
fn is_the_users(me: Option<u32>, owner: u32) -> bool {
    match me {
        Some(me) if me != 0 => owner == me,
        _ => true,
    }
}

/// Whether `md`, a look at an entry of a cache that did not follow links, is a
/// directory of another user's that the user running us cannot take anything out
/// of: only its owner can write to it, and there is something in it. Removing it
/// fails whatever is done, so it is left alone before it is measured or tried: a
/// dry run does not count it, and a cache with nothing else in it is clean. An
/// empty one is removed like any other, and so is one that others can write to.
pub fn is_shut_to_us(md: &fs::Metadata, path: &Path) -> bool {
    is_shut(md, path, &owned_by_the_user)
}

/// Whether `md`, a look at a directory that did not follow links, shows one of
/// another user's that only that user can write to: nothing can be taken out of
/// it by us, so nothing in it is ours to free.
fn is_closed_to_us(md: &fs::Metadata, path: &Path, ours: Ours<'_>) -> bool {
    md.is_dir() && !ours(path, md) && md.mode() & 0o022 == 0
}

/// [`is_closed_to_us`], with something in it to remove.
fn is_shut(md: &fs::Metadata, path: &Path, ours: Ours<'_>) -> bool {
    is_closed_to_us(md, path, ours)
        && match fs::read_dir(path) {
            Ok(mut entries) => entries.next().is_some(),
            // One that cannot be listed cannot be emptied either.
            Err(_) => true,
        }
}

/// [`remove_entry`] with the question of whose an entry is handed in, so that a
/// test can name as another user's what it has no way to make so.
fn remove_entry_as(
    path: &Path,
    is_real_dir: bool,
    mounts: &Mounts,
    ours: Ours<'_>,
) -> io::Result<Removal> {
    if mounts.is_mount_point(path) {
        // It stays as it is, so nothing of it is removed.
        return Ok(Removal {
            left: vec![path.to_path_buf()],
            ..Removal::default()
        });
    }
    if is_real_dir && mounts.below(path).next().is_some() {
        return remove_around_mounts(path, mounts, ours);
    }
    let attempt = || -> io::Result<bool> {
        let removed = if is_real_dir {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        match removed {
            Ok(()) => Ok(true),
            Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(why) => Err(why),
        }
    };
    let removed = match attempt() {
        Err(why) if is_real_dir && why.kind() == io::ErrorKind::PermissionDenied => {
            make_dirs_accessible(path);
            attempt()
        }
        outcome => outcome,
    };
    match removed {
        Ok(removed) => Ok(Removal {
            removed,
            ..Removal::default()
        }),
        Err(why) if why.kind() == io::ErrorKind::PermissionDenied => {
            left_to_others(path, is_real_dir, mounts, ours, why)
        }
        Err(why) => Err(why),
    }
}

/// What to make of an entry that could not be removed for want of permission,
/// with the access given back where it could be (see [`remove_entry`]).
///
/// Whose it is decides, and that is asked of the file system, since
/// `remove_dir_all` does not say where it stopped. An entry of another user's
/// stays, and is not a failure. In a tree of ours, what is another user's stays
/// and everything else goes. What is not about another user's files is the error,
/// as it was.
fn left_to_others(
    path: &Path,
    is_real_dir: bool,
    mounts: &Mounts,
    ours: Ours<'_>,
    why: io::Error,
) -> io::Result<Removal> {
    let md = match fs::symlink_metadata(path) {
        Ok(md) => md,
        Err(gone) if gone.kind() == io::ErrorKind::NotFound => return Ok(Removal::default()),
        Err(_) => return Err(why),
    };
    if !ours(path, &md) {
        // Measured the way the caller did, so that what that left out is not
        // taken off a second time.
        let kept = if is_real_dir {
            tree_size(path, mounts, Some(ours))
        } else {
            footprint_of(&md)
        };
        return Ok(Removal {
            foreign: vec![path.to_path_buf()],
            kept,
            ..Removal::default()
        });
    }
    if !is_real_dir {
        return Err(why);
    }
    remove_around_others(path, mounts, ours, why)
}

/// Remove what is in `dir`, one of ours, around what belongs to another user:
/// that stays, with the directories on the way to it, and so does a mount point.
/// What fails for another reason is the error, the first of them, as in
/// [`remove_around_mounts`]. `why` is what removing the whole directory said,
/// which is what a directory that cannot even be listed is reported with.
fn remove_around_others(
    dir: &Path,
    mounts: &Mounts,
    ours: Ours<'_>,
    why: io::Error,
) -> io::Result<Removal> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Err(why);
    };
    let mut removal = Removal {
        removed: true,
        ..Removal::default()
    };
    let mut first_error = None;
    for entry in entries {
        let outcome = entry.and_then(|entry| {
            let is_real_dir = match entry.metadata() {
                Ok(md) => md.is_dir() && !md.is_symlink(),
                Err(gone) if gone.kind() == io::ErrorKind::NotFound => {
                    return Ok(Removal::default());
                }
                Err(other) => return Err(other),
            };
            remove_entry_as(&entry.path(), is_real_dir, mounts, ours)
        });
        match outcome {
            Ok(inner) => {
                removal.left.extend(inner.left);
                removal.foreign.extend(inner.foreign);
                removal.kept += inner.kept;
            }
            Err(failed) => {
                first_error.get_or_insert(failed);
            }
        }
    }
    if let Some(failed) = first_error {
        return Err(failed);
    }
    // `dir` goes too, unless something that is not ours to remove is in it.
    if removal.foreign.is_empty() && removal.left.is_empty() {
        match fs::remove_dir(dir) {
            Ok(()) => {}
            Err(gone) if gone.kind() == io::ErrorKind::NotFound => {}
            Err(other) => return Err(other),
        }
    }
    Ok(removal)
}

/// Remove what is in `dir` and not on another file system: mount points are
/// left as they are, and so are the directories on the way to them. What cannot
/// be removed does not stop the rest, and the first such error is the one
/// returned.
fn remove_around_mounts(dir: &Path, mounts: &Mounts, ours: Ours<'_>) -> io::Result<Removal> {
    // A directory that cannot be listed is not one that can be opened either, so
    // there is no access to give back: it is reported (see `grant_if_unchanged`).
    let entries = match fs::read_dir(dir) {
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(Removal::default()),
        other => other?,
    };
    let mut removal = Removal {
        removed: true,
        ..Removal::default()
    };
    let mut first_error = None;
    for entry in entries {
        let outcome = entry.and_then(|entry| {
            let path = entry.path();
            let is_real_dir = match entry.metadata() {
                Ok(md) => md.is_dir() && !md.is_symlink(),
                Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(Removal::default()),
                Err(why) => return Err(why),
            };
            let mut outcome = remove_entry_as(&path, is_real_dir, mounts, ours);
            // `dir` stays, so it is given back no more than the write access
            // that taking something out of it needs, and only when that was the
            // reason it could not be done.
            if matches!(&outcome, Err(why) if why.kind() == io::ErrorKind::PermissionDenied) {
                grant_owner_access(dir);
                outcome = remove_entry_as(&path, is_real_dir, mounts, ours);
            }
            outcome
        });
        match outcome {
            Ok(inner) => {
                removal.left.extend(inner.left);
                removal.foreign.extend(inner.foreign);
                removal.kept += inner.kept;
            }
            Err(why) => {
                first_error.get_or_insert(why);
            }
        }
    }
    match first_error {
        Some(why) => Err(why),
        None => Ok(removal),
    }
}

/// Give the owner read, write and search permission on `root` and on every
/// directory below it. Symlinks are never entered and nothing outside the tree
/// is touched. Best effort: what cannot be changed is not ours to change.
fn make_dirs_accessible(root: &Path) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        // This one first: without search permission nothing below it is reachable.
        grant_owner_access(&dir);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            // `DirEntry::file_type` does not follow a link.
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(entry.path());
            }
        }
    }
}

/// `chmod u+rwx` on `dir`, and only on a real directory: it is looked at
/// without following links, opened, and the opened thing must be the same
/// inode, so a link put in its place after the look is not changed through.
fn grant_owner_access(dir: &Path) {
    if let Ok(seen) = fs::symlink_metadata(dir) {
        grant_if_unchanged(dir, &seen);
    }
}

/// The second half of [`grant_owner_access`], with the first look (`seen`)
/// handed in so that a test can put something else in the path's place.
fn grant_if_unchanged(dir: &Path, seen: &fs::Metadata) {
    // Only a directory is ever opened: opening a FIFO would wait for a writer
    // and opening a device can have effects of its own.
    if !seen.is_dir() {
        return;
    }
    // A directory the owner cannot even read cannot be opened here, and is
    // left alone: it is reported rather than changed through a path that a
    // link could be put in the way of.
    let Ok(file) = fs::File::open(dir) else {
        return;
    };
    let Ok(opened) = file.metadata() else {
        return;
    };
    if !is_same_directory(seen, &opened) {
        return;
    }
    let mode = opened.permissions().mode() & 0o7777;
    if mode & 0o700 != 0o700 {
        let _ = file.set_permissions(fs::Permissions::from_mode(mode | 0o700));
    }
}

/// Whether `opened`, what opening a path reached, is a directory and the very
/// one that `seen`, a look at the same path that did not follow links, found:
/// the same device and inode. Anything else, a link or another directory or a
/// file that took its place in between, is not something to change.
fn is_same_directory(seen: &fs::Metadata, opened: &fs::Metadata) -> bool {
    opened.is_dir() && opened.dev() == seen.dev() && opened.ino() == seen.ino()
}

/// Empty a directory, keeping the directory itself. `Err` only when it exists
/// and cannot be read; what could not be removed is in the [`Emptied`], and so
/// are the mount points that were left alone. `path` is spelled the way the
/// mounts are (see [`Mounts`]).
fn empty_dir(path: &Path, mounts: &Mounts) -> io::Result<Emptied> {
    let mut emptied = Emptied::default();
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(emptied),
        Err(why) => return Err(why),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(why) => {
                emptied.add(path, 0, Err(why));
                continue;
            }
        };
        let p = entry.path();
        // `DirEntry::metadata` is an lstat: one call gives symlink, dir and size.
        let md = match entry.metadata() {
            Ok(md) => md,
            Err(why) if why.kind() == io::ErrorKind::NotFound => continue,
            Err(why) => {
                emptied.add(&p, 0, Err(why));
                continue;
            }
        };
        let is_real_dir = md.is_dir() && !md.is_symlink();
        let size = if mounts.is_mount_point(&p) {
            0
        } else if is_real_dir {
            dir_size_removable(&p, mounts)
        } else {
            footprint_of(&md)
        };
        emptied.add(&p, size, remove_entry(&p, is_real_dir, mounts));
    }
    Ok(emptied)
}

/// Remove all contents inside a directory (keeps the dir itself).
/// Returns total bytes freed. What could not be removed is reported as an error,
/// once for the directory: a "freed" figure that quietly leaves out what stayed
/// behind is how a cache that never shrinks goes unnoticed. What is mounted
/// inside the directory is left as it is, with a note, and is not an error.
pub fn rm_contents(path: &Path) -> u64 {
    rm_contents_with(path, Mounts::read())
}

/// [`rm_contents`] with the list of mounts handed in, so that a test can say
/// what is mounted where.
fn rm_contents_with(path: &Path, mounts: io::Result<Mounts>) -> u64 {
    // What a link leads to was not measured, and may not be a cache or trash at
    // all: `~/.Trash` or a helper's `builds` pointed somewhere else.
    if fs::symlink_metadata(path).is_ok_and(|md| md.is_symlink()) {
        skip(&format!(
            "{} is a link, so what it leads to was left alone",
            path.display()
        ));
        return 0;
    }
    // The mounts are listed by their real paths, so the paths below must be real
    // too: `/home` is a link to `/var/home` on Fedora Silverblue.
    let root = match fs::canonicalize(path) {
        Ok(root) => root,
        // Nothing there, nothing to empty.
        Err(why) if why.kind() == io::ErrorKind::NotFound => return 0,
        Err(why) => {
            error(&format!("Could not read {}: {why}", path.display()));
            return 0;
        }
    };
    let mounts = match mounts {
        Ok(mounts) => mounts,
        Err(why) => {
            // Emptying a tree without knowing what is mounted in it is how a
            // cache run empties something that is not a cache.
            error(&format!(
                "Could not read the list of mounts ({why}), so {} was left alone",
                path.display()
            ));
            return 0;
        }
    };
    match empty_dir(&root, &mounts) {
        Ok(emptied) => {
            emptied.mention_left();
            if let Some(complaint) = emptied.complaint(path) {
                error(&complaint);
            }
            emptied.freed
        }
        Err(why) => {
            error(&format!("Could not read {}: {why}", path.display()));
            0
        }
    }
}

/// What [`sudo_sweep`] removes from a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sweep {
    /// Every regular file below it. The directories stay.
    Files,
    /// All that is in it, directories too. The directory itself stays.
    Contents,
}

/// The `find` that makes a sweep, for the real path of the directory.
///
/// `-xdev` comes first, as a global option: GNU find warns about one that
/// follows a test. It keeps `find` out of another file system mounted inside the
/// tree. `find` empties what it goes into: with a tmpfs mounted inside, both
/// `-mindepth 1 -delete` and `-type f -delete` removed what was in it (GNU find
/// 4.11, and BusyBox's).
fn sweep_args(dir: &str, what: Sweep) -> Vec<&str> {
    let mut args = vec![dir, "-xdev"];
    match what {
        Sweep::Files => args.extend(["-type", "f"]),
        Sweep::Contents => args.extend(["-mindepth", "1"]),
    }
    args.push("-delete");
    args
}

/// Empty a directory that only root may, as `find` run through [`sudo_quiet`]
/// does: `true` when it was done.
///
/// Not when another file system is mounted inside the directory, which is left
/// alone and said to be: what is not mounted is not worth the chance of what is.
/// `-xdev` keeps `find` out of a file system of its own, but a bind mount is the
/// same file system on both sides of it, and only the kernel's list shows it (see
/// [`Mounts`]). A list that cannot be read is no answer, and the directory is
/// left alone then too. The directory itself being a mount point is ordinary
/// (`/var/tmp/portage` on a tmpfs): it is what is mounted inside it that counts.
///
/// `find` is given the real path, the one that list uses. A link as the place
/// to start from is not followed by `find`, which then removes nothing and says
/// that it did.
pub fn sudo_sweep(dir: &str, what: Sweep) -> bool {
    sweep_with(dir, what, Mounts::read(), &|args| sudo_quiet("find", args))
}

/// [`sudo_sweep`] for a directory that was resolved and checked beforehand: it
/// is left alone when the name leads somewhere else by now.
pub fn sudo_sweep_resolved(dir: &str, what: Sweep) -> bool {
    sweep_resolved_with(dir, what, Mounts::read(), &|args| sudo_quiet("find", args))
}

/// [`sudo_sweep_resolved`] with the mounts and the `find` handed in. `find` does
/// not follow a link it is given, so what it is handed is what was checked.
fn sweep_resolved_with(
    dir: &str,
    what: Sweep,
    mounts: io::Result<Mounts>,
    find: &dyn Fn(&[&str]) -> bool,
) -> bool {
    sweep_with(dir, what, mounts, &|args| {
        if args.first() != Some(&dir) {
            warning(&format!(
                "{dir} is no longer the directory that was checked, so it was left alone"
            ));
            return false;
        }
        find(args)
    })
}

/// [`sudo_sweep`] with the list of mounts and the `find` handed in, so that a
/// test can say what is mounted where and see what would be run.
fn sweep_with(
    dir: &str,
    what: Sweep,
    mounts: io::Result<Mounts>,
    find: &dyn Fn(&[&str]) -> bool,
) -> bool {
    let real = match fs::canonicalize(dir) {
        Ok(real) => real,
        // Nothing there, nothing to empty.
        Err(why) if why.kind() == io::ErrorKind::NotFound => return true,
        Err(why) => {
            warning(&format!(
                "Could not resolve {dir} ({why}), so it was left alone"
            ));
            return false;
        }
    };
    let mounts = match mounts {
        Ok(mounts) => mounts,
        Err(why) => {
            warning(&format!(
                "Could not read the list of mounts ({why}), so {dir} was left alone"
            ));
            return false;
        }
    };
    if let Some(inside) = mounts.below(&real).next() {
        warning(&format!(
            "Left {dir} alone: another file system is mounted at {}",
            inside.display()
        ));
        return false;
    }
    let Some(real) = real.to_str() else {
        warning(&format!(
            "{dir} is not a name that can be passed on, so it was left alone"
        ));
        return false;
    };
    find(&sweep_args(real, what))
}

/// Format bytes to human-readable string
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.2} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

/// The user's home directory, from `$HOME`.
///
/// Only a usable value counts: absolute and non-empty. An empty `$HOME` would
/// turn `~/.cache` into `.cache` in whatever directory the tool happened to be
/// started from, and a relative one does the same; both are treated as unset,
/// so the callers' "cannot determine HOME" paths run instead of a cleanup of the
/// wrong place.
pub fn home_dir() -> Option<String> {
    usable_home(env::var("HOME").ok())
}

fn usable_home(home: Option<String>) -> Option<String> {
    home.filter(|h| Path::new(h).is_absolute())
}

/// The value of an environment variable that holds text: `None` when it is not
/// set. A value that is not valid UTF-8 is an error and not "not set", since a
/// setting that cannot be read must not be taken for one that is not there.
pub fn env_text(name: &str) -> Result<Option<String>, String> {
    text_of(name, env::var(name))
}

fn text_of(name: &str, value: Result<String, env::VarError>) -> Result<Option<String>, String> {
    match value {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(format!("{name} is not valid UTF-8")),
    }
}

/// `$HOME`, when root is running and that directory is not root's to clean.
///
/// `sudo -E`, a sudoers file that keeps `HOME`, and older releases of some
/// distributions start root with the home directory of whoever ran sudo. The
/// user-level steps (`--cache`, `--trash`, `--dev`, ...) would then run as root
/// inside a tree that user controls, and where a removal ends up is theirs to
/// say: a link they left as `~/.cache`, or put there during the run, makes root
/// remove whatever it leads to. Nothing below the start path is followed, but
/// where the start path itself leads cannot be told by looking at it.
///
/// So those steps are not run as root in such a home, and `main` says so. A home
/// is root's when [`only_root_can_change`] holds for the directory it leads to
/// now. The directories above it are not looked at (root's home is not put below
/// something somebody else can rename). A user in their own home, the ordinary
/// case, gets `None` without a look.
pub fn foreign_home() -> Option<String> {
    foreign_home_of(is_root(), home_dir(), look_at_home)
}

/// [`foreign_home`] with what it asks of the machine handed in: whether root is
/// running, `$HOME`, and `look`, which says what a path is.
fn foreign_home_of(
    root: bool,
    home: Option<String>,
    look: impl FnOnce(&str) -> io::Result<(bool, u32, u32)>,
) -> Option<String> {
    if !root {
        return None;
    }
    let home = home?;
    is_someone_elses(look(&home)).then_some(home)
}

/// What a home directory is now, as `(a directory, owner, mode)`. A link is
/// followed, as the steps that work in it will follow it.
fn look_at_home(home: &str) -> io::Result<(bool, u32, u32)> {
    look_at_dir(Path::new(home))
}

/// [`look_at_home`] for any path.
fn look_at_dir(dir: &Path) -> io::Result<(bool, u32, u32)> {
    fs::metadata(dir).map(|m| (m.is_dir(), m.uid(), m.mode()))
}

/// Whether what was found about a home directory makes it somebody else's, for
/// root. A directory is root's when root alone can change it. One that is not
/// there is nothing to clean, and what is not a directory has nothing in it to
/// clean: neither is a reason to say no. One that cannot be looked at is
/// refused, because nothing is known about it.
fn is_someone_elses(found: io::Result<(bool, u32, u32)>) -> bool {
    match found {
        Ok((true, uid, mode)) => !only_root_can_change(uid, mode),
        Ok((false, ..)) => false,
        Err(why) => why.kind() != io::ErrorKind::NotFound,
    }
}

/// Ask user for yes/no confirmation. In JSON mode there is no interactive
/// terminal, so we decline by default rather than block on stdin — callers
/// that must proceed non-interactively pass `--yes`, which short-circuits
/// before reaching here.
pub fn confirm(msg: &str) -> bool {
    if silent() {
        return false;
    }
    out!("  {} {} ", "?".cyan().bold(), shown(msg));
    io::stdout().flush().ok();
    let mut input = String::new();
    io::stdin().read_line(&mut input).ok();
    matches!(input.trim().to_lowercase().as_str(), "y" | "yes")
}

// ═══════════════════════════════════════════════════
//  UI Helpers
// ═══════════════════════════════════════════════════

/// Characters that make a terminal do something other than show text, or show
/// text as something it is not: every control character (ESC begins the escape
/// sequences, and the C1 range holds the one-byte CSI), the bidirectional
/// overrides and isolates behind "Trojan Source", the line/paragraph
/// separators and the byte-order mark.
pub fn is_terminal_hazard(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// Text from outside, made safe to print: whatever a terminal would act on is
/// shown as the escape that names it (`\u{1b}`, `\n`), so the reader sees what
/// is there and the terminal does nothing about it.
///
/// File names are the reason. Linux allows any byte in one but `/` and NUL, so
/// a file in a cache can be called ESC `[2J` (clear the screen), ESC `]0;...`
/// BEL (retitle the window), or a name, a newline and `✔ Freed 4 GB` (a line
/// that looks like one of ours); and a tool's complaint, replayed under a
/// failure, can quote such a name. Every helper that prints a message passes it
/// through here, so what builds a message does not have to remember to.
///
/// One thing is let through: a color sequence, ESC `[`, digits and `;`, `m`,
/// which is what `colored` writes into our own messages. Text that carries one
/// can change colors and nothing else.
pub fn shown(text: &str) -> Cow<'_, str> {
    if !text.chars().any(is_terminal_hazard) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '\u{1b}' {
            if let Some(len) = color_sequence_len(rest) {
                out.push_str(&rest[..len]);
                rest = &rest[len..];
                continue;
            }
        }
        if is_terminal_hazard(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
    Cow::Owned(out)
}

/// The length of the color sequence at the start of `s`, if there is one: ESC
/// `[`, up to 64 digits and semicolons, `m`. Anything longer is not a color
/// `colored` would write, and is not let through as one.
fn color_sequence_len(s: &str) -> Option<usize> {
    let params = s.strip_prefix("\u{1b}[")?;
    let n = params
        .bytes()
        .take_while(|b| b.is_ascii_digit() || *b == b';')
        .count();
    (n <= 64 && params.as_bytes().get(n) == Some(&b'm')).then_some(2 + n + 1)
}

pub fn banner(version: &str) {
    if is_quiet() || silent() {
        // Quiet mode: skip the banner entirely. Most automated/scripted
        // users want plain output they can pipe somewhere. JSON mode: nothing
        // but the final object may hit stdout.
        return;
    }
    outln!();
    outln!(
        "    {} {}  {}",
        "⚡ Oxi".cyan().bold(),
        "Clean".white().bold(),
        format!("v{}", version).dimmed()
    );
    outln!(
        "    {}",
        "Fast Cross-Distribution Linux System Cleaner".white()
    );
    outln!(
        "    {}",
        "──────────────────────────────────────────────"
            .cyan()
            .dimmed()
    );
    outln!();
}

pub fn section(title: &str) {
    if silent() {
        return;
    }
    outln!();
    outln!("  {} {}", "━━▶".cyan().bold(), shown(title).white().bold());
}

pub fn success(msg: &str) {
    if silent() {
        return;
    }
    outln!("    {} {}", "✔".green().bold(), shown(msg));
}

/// Whether a cleanup that freed `freed` bytes ends with a "Freed …" line.
///
/// `failed` says that something went wrong on the way, and was reported then. A
/// "Freed 0 B" beneath that red line reads as a success for work that did not
/// happen, so the line is kept for what was actually freed, or for a step with
/// nothing to complain about, where "0 B" is the honest result.
fn freed_line_wanted(freed: u64, failed: bool) -> bool {
    freed > 0 || !failed
}

/// Close a cleanup with what it freed, unless it freed nothing and failed (see
/// [`freed_line_wanted`]). `mark` is a [`failure_count`] taken when the step
/// began, which is how a step says "something failed" without having to track
/// every call that could fail.
pub fn say_freed(freed: u64, mark: usize) {
    if freed_line_wanted(freed, failure_count() > mark) {
        success(&format!("Freed {}", format_size(freed).green()));
    }
}

pub fn warning(msg: &str) {
    if silent() {
        return;
    }
    outln!("    {} {}", "⚠".yellow().bold(), shown(msg));
}

/// What went wrong in this run, so the exit status and the `--json` report can
/// say so as well as the terminal.
///
/// Everything printed through [`error`] lands here, and nothing else does. That
/// is the contract the rest of the code is written to: a step that did not do
/// what it was asked reports itself with `error`, and whatever goes through
/// `error` is a failure by definition. [`warning`] is for what deserves a look
/// without making the run a failure.
#[derive(Default)]
struct Failures {
    /// Every failure reported, however many messages are kept.
    count: usize,
    messages: Vec<String>,
}

/// Messages kept for the report. A run that fails this many times has nothing
/// to add that the first few have not said; the count stays exact.
const KEPT_FAILURES: usize = 100;

impl Failures {
    fn record(&mut self, message: &str) {
        self.count += 1;
        if self.messages.len() < KEPT_FAILURES {
            self.messages.push(message.to_string());
        }
    }

    /// The messages of the failures after the first `mark`.
    fn since(&self, mark: usize) -> Vec<String> {
        self.messages.iter().skip(mark).cloned().collect()
    }
}

static FAILURES: Mutex<Failures> = Mutex::new(Failures {
    count: 0,
    messages: Vec::new(),
});

fn failures() -> MutexGuard<'static, Failures> {
    // Nothing here can leave the list half-updated, so a panic elsewhere is no
    // reason to stop reporting.
    FAILURES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How many failures this run has reported so far. `main()` turns a non-zero
/// answer into the exit status; taken before a step and handed to
/// [`failures_since`] afterwards, it says which failures the step caused.
pub fn failure_count() -> usize {
    failures().count
}

/// The messages of the failures reported after the first `mark`, where `mark`
/// came from an earlier [`failure_count`].
pub fn failures_since(mark: usize) -> Vec<String> {
    failures().since(mark)
}

/// Report that something did not work. Printed in red, and recorded: this is the
/// one way to make the run end with a failing exit status, and `--json` mode,
/// which prints nothing here, still carries the message in its report.
pub fn error(msg: &str) {
    failures().record(msg);
    if silent() {
        return;
    }
    outln!("    {} {}", "✘".red().bold(), shown(msg));
}

/// Informational line. Suppressed by `--quiet` (noisiest lines) and by JSON
/// mode. The user can survive without them.
pub fn info(msg: &str) {
    if is_quiet() || silent() {
        return;
    }
    outln!("    {} {}", "ℹ".blue(), shown(msg));
}

/// "Skipped" line. Suppressed by `--quiet` and JSON mode; nothing to act on.
pub fn skip(msg: &str) {
    if is_quiet() || silent() {
        return;
    }
    outln!("    {} {}", "⊘".dimmed(), shown(msg).dimmed());
}

/// A line of report content with no marker of its own: a table row, a package
/// in a list. Silent in JSON mode like every other helper here. `--quiet` keeps
/// it, because unlike [`info`] it is the content the user asked for rather than
/// commentary on it.
///
/// Anything a report prints goes through one of these helpers, never straight
/// to `println!`: one stray line is enough to corrupt a `--json` consumer's
/// input, and nothing else would notice.
pub fn plain(msg: &str) {
    if silent() {
        return;
    }
    outln!("{}", shown(msg));
}

#[cfg(test)]
mod tests;
