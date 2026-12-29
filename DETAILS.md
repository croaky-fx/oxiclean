# OxiClean — Details

Longer-form documentation: what gets cleaned and what is deliberately spared,
security design, internals, testing, and contributing.

For installation and everyday usage, see the [README](README.md).

---

## What it spares, and why

The rule the whole tool is built on: **clean caches that come back on their own,
never touch data a user would grieve over.** Every entry below is enforced by a
unit test that fails loudly if a refactor breaks it.

| Kept | Why |
|---|---|
| `huggingface`, `torch`, `whisper`, `clip`, `gpt4all`, `llama.cpp`, `modelscope`, `kagglehub`, `net.mkiol` (Speech Note) in `~/.cache` | Model weights. Multi-GB deliberate downloads — nobody clears a 40 GB model as routine cleanup. Kept silently, since neither `--cache` nor `--dev` removes them. |
| `~/.cache/JetBrains`, `~/.cache/Google`, `~/.cache/vim` | Application data that sits in the cache directory but is not a cache. JetBrains IDEs keep their Local History there, the edit record that rolls a file back without a commit. Android Studio is built on the same platform and keeps its system directory under `Google`. Arch's Vim package points Vim's swap, undo and backup directories at `~/.cache/vim`, and the swap file is how unsaved edits come back after a crash. Kept silently, since neither `--cache` nor `--dev` removes them. |
| `lm-studio`, `spotify`, `zsh`, `cliphist`, `greenclip.history`, `sessions`, `obexd` in `~/.cache` | Chats, offline songs, shell and clipboard history, saved Xfce sessions, files received over Bluetooth. |
| `rclone`, `onedriver`, `rbw`, `keepassxc` in `~/.cache` | Uploads that may still be waiting, a Bitwarden vault's local copy and token, KeePassXC's recent files. |
| `ms-playwright-mcp`, `chrome-devtools-mcp`, and any entry of `~/.cache` with a browser profile in it | Signed-in sessions and saved passwords. A profile is recognised by its `Local State`, `Login Data` or `key4.db`, up to three directories down, and the run names what it kept for that reason. The whole entry stays, browser downloads beside the profile included. |
| Entries of `~/.cache` that are links | A link there is usually how a cache was moved to another disk, and removing it sends the program back to this one. The link stays, what it leads to is not cleaned, and the run names it. |
| Entries of `~/.cache` with a socket in them | A running program is reached through its socket and does not make a new one for being deleted. The whole entry stays, also when the socket was left by a program that has since stopped, and the run names it. |
| Entries of `~/.cache` that a running program is using | A program whose cache goes from under it can go on writing into files that are no longer there, so the space does not come back until it quits, and it loses what it had cached. An entry is in use when one of your processes has something in it open or mapped, or works there; when one has something open in the settings of the same name (`~/.config`, `~/.local/share` or `~/.<name>`); or when one is called as the entry is. The last two matter for browsers, which hold little or nothing of their cache open most of the time. It is what `/proc` says at one moment, so a program that holds nothing anywhere and goes by another name is cleaned as before. Entries of 50 MB and more are named and the rest counted; `--verbose` names all. In a container that has your home from outside it (distrobox, toolbox, `docker run -v`), programs outside it cannot be looked into, and the run says so. |
| Sign-ins, settings and site data of apps in `~/.config` and `~/.var/app` | Of a Chromium or Electron app only the folders Chromium rebuilds are removed (`Cache`, `Code Cache`, the GPU and shader caches, and VS Code's `CachedData` and `CachedExtensionVSIXs`), and only when what is in them is Chromium's: a folder that happens to be called `Cache` stays. Cookies, `Local Storage`, `IndexedDB` and `Service Worker`, where sites keep their offline data, are not looked into. A flatpak's `cache` directory is its `~/.cache` and is treated the same way. An app that is running is left whole; a flatpak is known to run by the `.flatpak-info` of its sandbox. Links are not followed, and what is mounted inside an app's directory is not looked into. |
| Entries of `~/.cache` you name with `--keep` or `OXICLEAN_KEEP` | Yours to say: an application's data that you would rather not lose, or a cache that is slow to build up. The list only adds to the ones above and cannot replace them, so no setting can make `--cache` remove what it would have kept. `--cache` removes whole entries of the directory, so a path inside one keeps the entry it lies in. A path outside the directory keeps nothing, unless it leads into or above the directory of an application with caches of its own, which are then left alone. An entry that cannot be understood (`..`, `~name`) stops the run before anything is removed, since passing it over would delete what it was written to keep. |
| Tools you leave out with `--skip` or `OXICLEAN_SKIP` | Environments that link into a cache break when the cache is cleaned. oxiclean sees the usual settings for it (uv's `UV_LINK_MODE` and `uv.toml`, conda's `allow_softlinks` and `always_softlink`) and holds back, but not what one project or command set. A tool that is left out is not looked at or started, so nothing of it is measured, cleaned or mentioned, with or without `--deep`. Names only take something out of a run, and no setting turns an operation on. A name that nothing is called stops the run before anything is removed. |
| `~/.cargo/bin` | Your installed binaries (`cargo-watch`, `rustfmt`), not a cache. |
| pnpm store | Hardlinked into every `node_modules` on the disk. Deleting the directory silently breaks every project you have, so `pnpm store prune` is used instead. |
| `~/.cache/pypoetry/virtualenvs` | Your environments. Only the download `cache/` is cleaned. |
| `~/.gradle/wrapper` | Holds the actual Gradle distributions. Only `caches/` goes. |
| `~/.npm/lib/node_modules` | Globally installed packages. Under `~/.npm`, only `_cacache/` and, with `--deep`, `_npx/` are cleaned. |
| rustup's `tmp/` and `_npx/` entries in use | rustup is at work when a process is rustup, or one of its proxies, with the same home, or has a file in `tmp/` open. An `npx` entry is in use when a process runs from it, works in it, has a file of it open or names it in its arguments or environment, or while npm is installing into it. Read from `/proc` just before anything is removed. |
| `~/.cache/deno/location_data` | The localStorage and the default KV database of the Deno scripts you ran. No download brings them back, and `deno clean` removes them along with the cache, so `--dev` does not run it. It empties `deps`, `gen` and `npm` only. |
| `~/.cache/aura/snapshots` | Package restore points that `aura -B` restores from — state, not cache. `hashes/` (build bookkeeping) is kept for the same reason. |
| Maven artifacts installed on this machine | `mvn install` and `install:install-file` put things in `~/.m2/repository` that exist nowhere else. Maven records where it fetched each version (`_remote.repositories`), and only a version whose record names a repository for every file is removed. No record, a record that cannot be trusted, files it does not list: kept, and counted in one line. |
| Yarn Berry's cache, Gradle's `caches/`, NuGet's packages, ccache, old gem versions | Only with `--deep`. Plug'n'Play projects run from Yarn's global cache, Gradle and NuGet builds read their dependencies from theirs, ccache holds compile work that took long to build up, and `gem cleanup` can remove the version that a `Gemfile.lock` names. Each comes back with a download, a compile or a `bundle install`, not on its own. |
| Gentoo's `DISTDIR`, without `eclean` | Hand-fetched files (what a `RESTRICT=fetch` package needs) are in there, and every other file costs a download. Emptied only with `--deep` or a "y"; `--yes` and `--json` are not an answer. |
| What is mounted inside a directory being emptied | A bind mount, a network share, a container volume. See [What a cleanup will not follow or empty](#what-a-cleanup-will-not-follow-or-empty). |
| What `--dev` cleans, when you run `--all` | `--all` leaves it alone. Some of it means gigabyte-scale re-downloads, so you have to ask for `--dev` yourself. |

Dev-tool caches that live under `~/.cache` are skipped by `--cache` and left to
`--dev`, which cleans each with its own correct per-tool command. A one-line hint
tells you when that happened, so a skip does not go unnoticed. The hint is left out
where `--dev` would not help: when `--dev` runs in the same command, and for a tool
that `OXICLEAN_SKIP` leaves out of `--dev`. (`--cache` on its own does not read the
variable.)

### Immutable and atomic systems

Silverblue, Kinoite, Bazzite, SteamOS and MicroOS are handled specially. On
OSTree systems the package cache is cleared with `rpm-ostree cleanup -bm` —
only the `-b` (temporary) and `-m` (cached metadata) flags. `-p` (pending) and
`-r` (rollback) alter *bootable deployments*, which is system state, and are
never touched. Other read-only-rootfs systems skip package-cache cleanup
entirely with an explanation, since their OS is managed by image swaps rather
than a package manager.

---

## Security

### Trusted binary resolution (CWE-426)

Every command that runs with privileges is resolved to an absolute path inside a
fixed allowlist — `/usr/bin`, `/bin`, `/usr/sbin`, `/sbin`, `/usr/local/bin`,
`/usr/local/sbin` — and `$PATH` is not consulted.

`/nix/var/nix/profiles/default/bin` is on that list too, because Nix installs its
tools into the store and exposes them only through profile symlinks, so
`nix-collect-garbage` is never in `/usr/bin`. That is the *system* profile, owned
by root; per-user profiles (`~/.nix-profile`, `/nix/var/nix/profiles/per-user/…`)
are excluded, and a test rejects any path naming them.

On NixOS the setuid wrappers (`sudo`, `doas`) are in `/run/wrappers/bin` and the
system's tools in `/run/current-system/sw/bin`. Both are used — the wrappers first,
as in a NixOS `PATH`, so the setuid `sudo` is the one found — but only where they
are root's: owner root, and neither group nor others can write. A link is followed
(the second is reached through `/run/current-system`) and what counts is the
directory it leads to. Any other owner or mode and the directory is simply not on
the list. The standard directories are not put to that test: they never were, and
a group-writable `/usr/local/bin` would otherwise be lost.

This closes a real local privilege-escalation hole. Passing a bare name to the
privilege helper (`doas pacman -Sc`) leaves the lookup to the helper. `sudo` is
usually safe because a default `secure_path` in `/etc/sudoers` replaces the
caller's `$PATH` — but that is administrator-configurable, and **`doas` has no
equivalent at all**. So a binary named `pacman` in a directory that precedes
`/usr/bin` (`~/.local/bin` is added to `$PATH` by pip, cargo and several shells)
would be executed **as root**. Void and Alpine, where `doas` is the norm, were
the most exposed.

Verified by exploit: on 1.7.2 a planted `pacman` ran with `uid=0`. On 1.8.0 the
same attack — with `pacman`, `id`, `pgrep`, `find` and `rm` all planted — runs
nothing.

Resolution is applied to every gate that a shadowed binary could subvert, not
just to execution:

- **`capture_trusted`** for output we act on: `pacman -Qdtq` and
  `zypper packages --unneeded` produce the package list fed to a privileged
  removal. A shadowed binary there does not need root itself — it just has to
  name packages, and we delete them.
- **`which_trusted`** for availability checks that gate privileged branches, so
  the gate agrees with what will actually run.
- **`emerge_builds()`** — a shadowed `pgrep` reporting "no build running" would
  let the sweep delete a live build tree. It is asked as root, through the helper
  the sweep deletes with, and fails closed (see
  [Portage build-tmp cleanup](#portage-build-tmp-cleanup)).
- **`query_owner()`** in self-update — a shadowed `pacman` exiting 1 would report
  "not owned" and let us overwrite a package-managed binary, corrupting its
  database.
- **`is_root()`** reads `/proc/self/status` instead of `id -u`, which cannot be
  spoofed by the caller.

### Two kinds of tool

oxiclean starts two kinds of program, and treats them differently.

- **System tools** — everything that touches packages, plus `find`, `rm` and
  `pgrep` — are resolved to an absolute path in the trusted directories and
  started with the trusted `PATH`. `$PATH` is not consulted. Everything that runs
  with privileges is one of these.
- **Your own tools** — what `--dev` drives (`cargo`, `uv`, `deno`, `pnpm`, `bun`,
  `npm`, `go`…) and the Nix user profile — live where you put them: rustup installs
  `cargo` into `~/.cargo/bin`, the installers of `uv`, `deno`, `pnpm` and `bun`
  default to `~/.local/bin`, a version manager has its shims. Each name is
  resolved once, through *your* `PATH`, to an absolute path (relative and empty
  entries are ignored, and only an executable regular file matches), and that path
  is what is started, with your environment. These commands run with your own
  rights against your own caches, so a binary you control gains nothing, and
  requiring a system path would only break `--dev` for you. (For root that
  sentence stops being true: see [Root and `$PATH`](#root-and-path).)

1.8.0 handed every child the trusted `PATH`, and a program searches its child's
`PATH` for a bare name too, so the second kind disappeared completely. Hence the
split.

### Child environment

Every system tool is handed the trusted `PATH` rather than the inherited one.
Package managers shell out themselves — pacman runs hooks, emerge runs ebuilds,
apk runs triggers — and those inherit our environment. With a poisoned `PATH`
still in place, a hook running as root could pick up an attacker's `sed`.

Only `PATH` is replaced; the rest of the environment is needed (`HOME` for
per-user caches, `XDG_CACHE_HOME`, `DENO_DIR`, locale for readable output).
`LD_PRELOAD` needs no handling through `sudo` or `doas`: the dynamic loader
ignores it across a setuid boundary, and both strip it — verified in a container.
When root is the one running there is no boundary, and the next sections apply.

Your own tools keep your environment. For dotnet oxiclean adds the defaults that
keep a first command from doing more than it was asked (`DOTNET_NOLOGO`,
`DOTNET_CLI_TELEMETRY_OPTOUT`, `DOTNET_GENERATE_ASPNET_CERTIFICATE=false`,
`DOTNET_ADD_GLOBAL_TOOLS_TO_PATH=false`, `DOTNET_SKIP_WORKLOAD_INTEGRITY_CHECK=1`),
never over a value you set. The SDK still counts that run as the first one: your
own next `dotnet` command shows no welcome or telemetry message and skips the
workload check, which the SDK runs only on a first run and which can reinstall
workloads over the network. The certificate and the `PATH` change keep markers of
their own and are left for that command. With workloads installed,
`dotnet workload update` does what the check would have. (Checked with SDK
10.0.114, in a fresh home.)

### Root and `$PATH`

"A binary you control gains nothing" holds while the caller is the user whose
caches these are. It stops holding when the caller is root: `sudo` keeps the
caller's `PATH` unless sudoers sets `secure_path`, and `sudo -E` always keeps it,
so a `pip` that something running as you had left in `~/.local/bin` is started as
root. Shown with the real root of a container: the planted `pip` printed `uid=0`.

So when root is running, oxiclean cuts `$PATH` once, at start-up, before anything
looks for a tool (`utils::harden_path_for_root`). The tools it starts search the
same variable (`#!/usr/bin/env node`), so it is the `PATH` the children inherit
that changes, not only oxiclean's own lookup.

- **Kept**, in their order: entries that are absolute, exist, are directories and
  can be changed by root alone — owner root, not writable by group or others. A
  link is followed once, and the directory it led to takes its place in `PATH`,
  so pointing the link elsewhere afterwards changes nothing. `HOME` is followed
  the same way.
- **Dropped without a word:** relative or empty entries (a shell reads them as the
  current directory), entries that do not exist, entries that are not directories.
- **Dropped and named**, in a single warning under the banner: directories that
  somebody other than root can write to, and ones that cannot be looked at. It is
  a warning, not a failure, and `--json` stays one document.
- With nothing left, the trusted directories are used: never an empty `PATH`,
  which whatever searches it reads as the current directory. A `PATH` that is
  already all root's is not rewritten, and an ordinary user's is not looked at.

Each entry is looked at itself, not the directories above it, as the trusted
directories are. A group-writable entry — a `/usr/local/bin` that is
`2775 root:staff`, as on some Debian installs, or a prefix owned by a user — is
left out for root and named on every run. That is deliberate.

### Root and the environment

`PATH` is not the only variable that makes a program run what the caller chose.
`LD_PRELOAD` and `LD_LIBRARY_PATH` load a library into every program that starts,
`PYTHONPATH` puts a directory first among the modules that a Python tool such as
`dnf` or `emerge` imports, `BASH_ENV` names a file that every shell script runs
first, and an exported shell function stands in for a command. Through `sudo` or
`doas` they do not arrive: both strip them unless the administrator asked them not
to. A root that did not start that way (`su` without `-`, the root of a container,
a sudoers file that keeps the environment) has them from whoever set them.

So when root is running, oxiclean removes them from its own environment, once, at
start-up and next to the `PATH` change (`utils::drop_env_unsafe_for_root`). What it
starts inherits what is left.

- **What goes** is the names that sudo removes from an environment it keeps and the
  names that the C library ignores in a setuid program: `LD_*`, `GCONV_PATH`,
  `LOCPATH`, `NLSPATH`, `TZDIR` and the rest of the loader's and the library's;
  `BASH_ENV`, `ENV`, `IFS`, `CDPATH`, `SHELLOPTS`, `PS4` and the other shell ones;
  `PYTHONPATH`, `PYTHONHOME`, `PERL5LIB`, `PERL5OPT`, `RUBYLIB`, `RUBYOPT` and
  `JAVA_TOOL_OPTIONS`; the terminal databases (`TERMINFO`, `TERMCAP`) and
  `KRB5_CONFIG*`; and any variable, whatever it is called, whose value begins `()`,
  which is how bash hands a function on. The list is `UNSAFE_ENV_FOR_ROOT`. Names
  that mean something on another system only (`DYLD_*` on macOS) are not in it, and
  neither is `TMPDIR`, which glibc ignores too but which root sets for good reasons.
- **What stays** is everything else: `HOME`, `XDG_CACHE_HOME`, the locale, proxy
  settings, what the tools of `--dev` read.
- **What is said**, in a single warning under the banner, is the first eight names
  and how many more there were, like the `PATH` entries. It is a warning, not a
  failure, and `--json` stays one document. An ordinary user's environment is not
  looked at: what crosses to the tools that run as root for them is for `sudo` and
  `doas` to decide.
- **What it does not do:** it protects what is started from then on, and cannot take
  back code that `LD_PRELOAD` loaded into oxiclean itself before `main` ran. It is a
  list of what is known to be dangerous without any help from the program that reads
  it, not a promise that nothing else in an environment can matter.

A test starts a tool of its own as root, hands the run a `PYTHONPATH` and an
`LD_LIBRARY_PATH`, and reads what the tool was given.

### Root in a home directory that is not root's

`sudo -E`, a sudoers file that keeps `HOME`, and some older releases start root
with the `HOME` of whoever ran sudo. Steps that work in the home directory then run
as root in a tree the user controls, and where a removal ends up is theirs to say:
a link they left as `~/.cache`, or put there during the run, makes root remove what
it leads to. Shown with the real root of a container: with a link `~/.cache ->
/srv/victim` planted by uid 1000, `--cache --yes` emptied `/srv/victim` ("Freed
8.00 KB", exit status 0).

So when root is running, `$HOME` itself must be a directory only root can change:
owner root, not writable by group or others, a link followed
(`utils::foreign_home`). If it is not, `--cache`, `--trash`, `--dev`, `--aur` and
the user part of `--flatpak` are not run. Each says so under its own heading, as a
failure that says what to do (exit status 1, `errors` in `--json`, the same in a
dry run). A step that would only have said "nothing to do" — no flatpak, no AUR
helper, not Arch — is not made a failure. The steps that are root's own
(packages, orphans, journal, snap, coredumps, trim) go on.

A home that does not exist or is not a directory has nothing in it to clean and is
not refused; one that cannot be looked at is, as nothing is known about it. An
ordinary user in their own home, which is what the tool is for, is not looked at.
The environment-roots rule no longer lets the owner of `$HOME` stand in for root:
an `XDG_CACHE_HOME` in somebody else's home is theirs to clean as themselves.

Only `$HOME` itself is looked at, not the directories above it. A root-owned home
below a place others can rename is not how root is set up, and a check of every
ancestor would refuse homes inside the tests' own namespaces and under `/tmp` for
no gain.

### What a cleanup will not follow or empty

- **Mounts.** `rm -r`, and Rust's `remove_dir_all`, go into a mount point and
  remove what is mounted there. The kernel's list (`/proc/self/mountinfo`, read in
  `src/mounts.rs`) says where something is mounted: comparing device numbers, as
  `rm --one-file-system` does, misses a bind mount, which is the same file system
  on both sides. Paths are compared as real paths, since the kernel lists those
  (`/home` is a link to `/var/home` on Fedora Silverblue). A mount point is
  neither entered nor removed, and a tree with one inside is removed around it;
  what was left is said, in path order, and is not a failure. If the list cannot be
  read, nothing is emptied and that is an error. A cache directory that is itself a
  mount (a tmpfs, say) is ordinary and is emptied as before. The `find` sweeps that
  run as root (`utils::sudo_sweep`) use the same list. They are also given `-xdev`,
  which keeps `find` out of a different file system that is mounted after the list
  was read; a bind mount made in that window has the device number of its source,
  and `-xdev` cannot tell it apart. They get the real path too, because `find` does
  not follow a link given as its starting point.
- **Links.** A link inside a tree is removed; it is never entered, and what it
  leads to is never touched. A root that the environment names is resolved before
  it is judged (below), so a link cannot launder a target.
- **Roots from the environment.** `XDG_CACHE_HOME`, `UV_CACHE_DIR`, `DENO_DIR`,
  `CCACHE_DIR`, `GOMODCACHE`, `GOPATH`, `PIP_CACHE_DIR`, `COMPOSER_CACHE_DIR`,
  `NUGET_PACKAGES`, `RUSTUP_HOME` (and Gentoo's `DISTDIR`, which portage reads from the
  environment before `make.conf`) name directories that are emptied, by oxiclean or
  by a tool it starts. `roots::check` is the gate they pass. It resolves links
  first, so a link cannot launder a target, and refuses what can never be a cache:
  a relative path, anything that is not a directory, `/`, the home directory and
  its parents, system directories and trees, and the places settings, data, state,
  keys and personal folders live. For `~/.ssh`, `~/.gnupg`, `~/.password-store`,
  `~/.local/share/keyrings`, `~/.local/share/kwalletd`, `~/.aws`, `~/.kube`, `~/.docker` and `~/.azure` that
  covers everything inside them too, and any directory that holds one. A variable
  names nothing inside `~/.config` or `XDG_CONFIG_HOME` either. A root that came from the
  environment must also be owned by the user running oxiclean and writable by
  nobody else. A refused root is reported and left alone, nothing is cleaned in
  its place, and a tool that would have emptied it is not started
  (`go clean -modcache` and `ccache -C` do their own deleting). A home directory inside a system tree, as service accounts have,
  exempts what lies under it. `DISTDIR` and portage's build tmp are held to the
  first part and may not belong to another user: they are root's and portage's.
- **Caches a tool empties itself.** uv, pip, go, Composer, NuGet and ccache are
  asked where their cache is from `/`, so a `pyproject.toml`, `composer.json` or
  `NuGet.config` in the folder you stand in has no say. A folder that their own
  settings name passes the same gate as one from a variable, and the tool is then
  given the checked folder in its variable. That covers the `files`, `repo` and
  `vcs` folders Composer keeps beside its cache, and NuGet's HTTP, plugins and
  scratch folders are checked as well. A tool is not run while something is
  mounted in one of them, or when a folder it empties there is a link. pnpm is
  run from your home, because it picks its store by the disk it is on.
- **Read-only trees.** Removing a directory means unlinking its entries, which needs
  write permission on it. When a directory refuses, `remove_entry` gives its owner
  rwx on the real directories of *that tree* and tries once more; the entry is about
  to be deleted, so its modes are not worth keeping, while the directory being
  emptied is not touched. The repair never follows a link: each directory is looked
  at without following, opened, and changed through the open handle only if it is
  still a directory with the same device and inode as the look found.
- **Another user's files.** A program run with `sudo` or `pkexec` can leave a
  directory of root's in the user's own cache (a package manager's front end makes
  `~/.cache/Shelly` that way). Taking anything out of it needs write permission on
  it, which the user has not, so removing it fails whatever is done. An entry that
  belongs to someone else and cannot be removed stays, and is not a failure, since
  no flag changes it; `--verbose` names it. In a tree of the user's own, what is
  someone else's stays and the rest goes. Whose an entry is gets read from the file
  system after the removal failed, because `remove_dir_all` does not say where it
  stopped, and only a refusal for want of permission is looked at: any other error
  is an error as before, and so is everything that root fails to remove. `--cache`
  leaves such a directory out of its sizes as well, inside an entry of the user's
  own too, so that a dry run does not count what a run could not free, and a cache
  with nothing else in it is clean. There is no `sudo` for this: root removing
  things in a tree the user controls is the risk the rest of this section closes.
- **A directory replaced during the run.** A cleanup resolves the path of a cache
  once. A process of the same user that can rewrite a directory *on the path to* a
  cache — not below it — between the check and the removal can redirect the removal
  elsewhere: the exposure `rm -r` has for the path it is given. Below the start path
  nothing is followed. Two steps wait between the check and the removal: `--cache`
  measures what it will remove, which takes as long as the disk needs, and asks
  first when `XDG_CACHE_HOME` moved the cache, and Gentoo's `DISTDIR` is cleared
  after a question. Both keep which directory passed the check (its device and
  inode, `roots::Vetted`) and look again just before the first entry goes: a path
  that by then leads to another directory, or to a link, is left alone and said so.
  That leaves the time between that last look and the removal, which `rm -r` has
  too. The roots that the environment names for `--dev` are checked again when they
  are cleaned. oxiclean does not anchor the whole path with `openat` as
  coreutils does, for four reasons: a process of the same user already has that
  power; a link to a directory that is not protected is followed by design; an
  anchor would not close the follow done when the path is canonicalised; and the
  code would sit in the core deletion path for no real gain. What remains is a
  confined process of the same user with write access to a directory on the path to
  a cache — a Flatpak app granted `xdg-cache` can rewrite `~/.cache/yarn` and
  similar, which `--dev` cleans. Run oxiclean as yourself, and remember that a
  cache is only as safe as the people who can write the path to it.

### Text that comes from outside

A file name can hold anything but `/`: an escape sequence that clears the screen
or retitles the window, a newline followed by `✔ Freed 4 GB`, a right-to-left
override that makes `gnp.exe` read as `exe.png`. Such a name reaches the terminal
in the message for a failed removal and, more often, in what a tool complains about
and we replay. Every helper that prints a message (`success`, `warning`, `error`,
`info`, `skip`, `plain`, `section`, the replay of a failed command's stderr, the
dimmed notes, the confirmation prompt) passes it through `utils::shown`, which
spells out whatever a terminal would act on: control characters (ESC and the C1
range among them), newlines, bidirectional overrides and isolates, line and
paragraph separators, the byte-order mark. Text without any of them is returned as
it is. The one thing let through is the colour sequence ESC `[` digits `;` `m`,
which is what `colored` writes into our own messages. It is done in the helpers,
not where a path is formatted, because there are far too many of those places for a
forgotten one to be noticed, and a message added later is covered too. `--json`
already escapes its strings.

### Self-update

- **Never updates a package-manager install.** pacman/dpkg/rpm are queried for
  ownership; if any owns the binary — or is installed but its query failed — the
  update is refused and the correct command is printed instead.
- **Installs only what the maintainer's key has signed.** TLS shows that a download
  came from GitHub, not that the maintainer published it. Every release carries
  `SHA256SUMS` and `SHA256SUMS.minisig`, made offline, and the public key is built
  into the binary from `minisign.pub` (several keys are allowed, for rotation).
  Before it installs anything, a client requires all of this:
  - the signature verifies against a built-in key; prehashed signatures only, the
    legacy format is refused;
  - the signed trusted comment is exactly `oxiclean X.Y.Z`, equal to the release's
    tag and newer than the running version, so a genuine old release replayed as
    "latest" is refused;
  - the checksum list is read only after its signature passed, in the strict
    `sha256sum` format; malformed and duplicate lines are refused;
  - when the list names `WHATSNEW.txt`, that text is fetched next and must match
    its digest; if it is missing or different, nothing is installed;
  - the binary matches the signed digest and is an ELF file, and only then, never
    before, is it run (cleaned environment, 10-second limit) to answer `--version`
    with exactly `oxiclean X.Y.Z`, which also proves the libc flavour matched.

  With no key built in, `--update` refuses to run. How a release is made and
  signed is in [RELEASING.md](RELEASING.md).
- **A strict transport.** https only, at most five redirects, a deadline per
  request, and a cap on the bytes kept for each reply: the API 1 MiB, the checksum
  list 64 KiB, the signature 4 KiB, the what's-new text 16 KiB, the binary 64 MiB.
  ureq's default features are off (rustls only), so a reply can neither be inflated
  past its cap nor set cookies. A request that a signal interrupts (Ctrl-Z, then
  `fg`) carries on, within the same deadline.
- **Nothing an unprivileged process could change is trusted.** The download stays
  in memory. Files we write are created exclusively (`O_EXCL`), in a private 0700
  directory or beside the target. When the target's directory is not writable, the
  verified bytes reach a root `sh` script through sudo/doas on stdin
  (`utils::elevate_with_input`): the script checks the length, writes beside the
  target and renames over it, so root never reads a file an unprivileged process
  could have changed, and file names arrive as positional parameters, never as
  code.
- **Atomic and ETXTBSY-safe.** A running executable cannot be opened for writing,
  so the new binary is written to a temp file *in the same directory* and
  `rename(2)`d over the target.
- **What is new is signed too.** The checksum list names `WHATSNEW.txt` like a
  binary, so the one signature covers it. The text is made from the
  `### Highlights` of the release's section in `CHANGELOG.md` and of the releases
  before it (`scripts/release-notes.sh`): at most eight releases and 12 KiB of
  plain ASCII, each release a line with its version and its bullets under it. A
  client prints the releases newer than the one it runs, up to the one it installs,
  with control characters removed even though the text is signed. A release whose
  list does not name the text shows none. The notes on GitHub's release page are
  never printed. `--update --json` is refused with one JSON document and exit
  status 2: the command asks first, and reports in text.
- **`install.sh` checks the same signature when `minisign` is installed.** It
  downloads `SHA256SUMS` and `SHA256SUMS.minisig` before the binary, verifies them
  against the keys written in the script (`minisign -V -H`, prehashed signatures
  only), requires the signed comment to read `oxiclean X.Y.Z`, finds exactly one
  line of the list for its binary, and compares that digest with the download
  before the binary is run or installed. The binary must then print the signed
  version. Any failure stops the script with nothing installed. Without `minisign`
  it warns and installs as before; `OXICLEAN_VERIFY=require` makes that an error,
  before anything is downloaded. The keys in the script are a copy of
  `minisign.pub`, and a unit test fails if the two differ. Where `sudo` or `doas`
  is needed, root copies the binary into the destination and compares it with the
  same digest there before moving it into place, since the downloaded file
  belongs to the user and could be swapped while the password is asked for.

What this does not cover is listed in
[RELEASING.md](RELEASING.md#what-this-does-not-cover): the limits of the
installer's check (it needs `minisign`, and the key comes with the script), and
releases up to 1.8.0, which have the old updater.

### Dependencies and builds

- **The dependencies are checked against rules.** `deny.toml` is read by
  `cargo-deny`. It fails on a known vulnerability, an unmaintained or unsound
  crate or a yanked version, in any crate the build uses and not only the ones
  oxiclean names; on a licence that is not on its list; on a version requirement
  written as `*`; and on a crate that does not come from crates.io. Two versions
  of one crate only warn. Only what the four Linux builds use counts. The
  Dependencies workflow runs it when `Cargo.toml`, `Cargo.lock` or `deny.toml`
  change and once a week, since an advisory can be published for a version that
  was fine when it was locked. `cargo install --locked cargo-deny` and
  `cargo deny --locked check` do the same on any machine.
- **The actions are pinned to a commit.** A tag can be moved to other code after
  it has been trusted, a commit hash cannot. Each `uses:` line in the workflows
  names the commit of the version it runs, with the version in a comment after
  it. Dependabot reads that comment and proposes the next version every week, for
  the actions and for the crates in `Cargo.lock` alike; updates that are not a new
  major version come together in one pull request.
- **The release is built twice and compared.** `scripts/check-reproducible.sh`
  builds the committed source in two different directories and fails unless the
  two binaries are identical, so a build path, a time or anything random in the
  output shows up as a difference. CI runs it. It is one machine with one
  toolchain: another Rust version or another C library gives other bytes, so it
  does not promise that the release can be rebuilt elsewhere to the same file.

### Portage build-tmp cleanup

The most destructive path in the codebase — it clears the contents of
`$PORTAGE_TMPDIR/portage`. Every guard must pass, in this order:

1. The directory is a portage tree: the path resolves from `make.conf` (not a
   hard-coded guess) and ends in a `portage` component nested at least two levels
   deep. A malformed `PORTAGE_TMPDIR` of `/` or `//` is rejected rather than
   expanded to `/portage`.
2. It has something in it. A healthy system has an empty tree and is not asked, or
   warned, for nothing.
3. Not in a dry run: no emerge is running.
4. Nothing is mounted inside it (see
   [What a cleanup will not follow or empty](#what-a-cleanup-will-not-follow-or-empty)).
5. Every link on the way to it is one root made. `/var/tmp` is open to everyone,
   so another user could otherwise put a link there and choose what root empties.

The emerge question is asked of **root**, through the helper the sweep deletes with. A
`pgrep` run as the user cannot see another user's processes when `/proc` is mounted
`hidepid=1`, `2` or `4`, and emerge runs as root: it prints 0 and exits 1, exactly
what it does when nothing is running. `pgrep -c -f '[e]merge'` makes pgrep say how
many it found, 0 included, and only two things count as an answer: a count above 0
with status 0 (a build, so the tree is left alone) and a printed 0 with status 1
(idle). Anything else is no answer: status 2 or 3, a sudo that refused or wanted a
password, a signal, a count that contradicts the status, a pgrep that does not know
`-c` (busybox's). The tree is then left alone and a warning says why. It is a
warning, not a failure, since nothing is wrong with the system, and it shows under
`--quiet`. The bracket in the pattern keeps pgrep from matching the command line it
is part of, and the pattern stays wide on purpose, since a wrong match only leaves a
tree alone.

Only contents are removed; the directory itself survives, because deleting it
changes ownership and mode that a running emerge would trip over.

---

## How it works under the hood

`/etc/os-release` is read to identify the distro, then available tools are
detected. The chain looks roughly like:

```
/etc/os-release
  ID=arch          → pacman
  ID=ubuntu        → apt
  ID=fedora        → dnf
  ID=opensuse-...  → zypper
  ID_LIKE=arch     → pacman  (for derivatives)
  (unknown)        → universal cleaning only
```

Values may be quoted with either `"` or `'` — the os-release spec permits both,
and Gentoo ships `ID='gentoo'`. Handling only double quotes dropped Gentoo into
`Unknown`; that was a real bug, reported by a user, fixed in 1.7.2.

Freed space is **measured** — what the cleaned trees occupy before and after —
not estimated, and it is space on disk. A file counts the blocks its filesystem
gave it (`st_blocks`: what `du` adds up, and what `df` shows as free once they are
released), and a file with several names counts only when every one of them is
among what is being removed, since another name keeps the data: a pnpm store that
projects link into is worth nothing
until those projects go, and says so. Directories are not counted, so a tree of
empty directories is 0 and "nothing to clean" stays true of it. On a filesystem
that shares extents (a snapshot, a reflink copy) the figure is an upper bound, and
because a directory's own blocks are left out, the real gain on ext4 or xfs is a
little larger than reported. Three exceptions: orphan removal, whose files are scattered across the
filesystem; `fstrim`, which frees blocks on the device rather than measurable
cache bytes; and Nix, which reports its own exact total (see below).

A dry run of `--cache` names the ten biggest entries that would go, largest first,
from the measurements the real run would act on, and counts the rest. Entries that
take no space are left out of it. It is detail: `--quiet` omits it and `--json`
does not carry it.

Nix is the one case where the tool's own number beats measuring.
`nix-collect-garbage` ends with `1576 store paths deleted, 454.8 MiB freed`,
counted from each store path as it deletes it — exact, and unaffected by CoW or
thin provisioning, unlike anything inferred from the filesystem. It also avoids
walking a store that on a real NixOS install is tens of gigabytes across hundreds
of thousands of files. Before this, the walk ran unprivileged against a root-owned
store and measured 0 both times, so Nix always reported `0 B` freed.

Each measured cache path must match what its clean command actually clears.
Measuring a subdirectory silently under-reports, which was a real bug on both
openSUSE (`zypper clean --all` also wipes `raw/` and `solv/`) and Solus
(`eopkg delete-cache` also clears `archives/`). Gentoo's `DISTDIR` is resolved
via `portageq distdir`, then `make.conf`, then the default — `eclean` reads the
live portage config, so assuming the path was wrong for anyone who overrides it.

Orphans are what the package manager itself calls left over. On openSUSE that is
`zypper packages --unneeded`: installed as a dependency, and needed by nothing that is
installed now, which is what `autoremove` takes on Debian and Fedora. It is not
`--orphaned`, which lists every installed package that no enabled repository offers:
software from a repository that was removed or is switched off, an RPM installed from a
file, a package the distribution stopped shipping. With the repositories off that is
nearly the whole system. The names are printed before anything is asked, and the removal
is exactly those names. The list is one layer deep, since what only those packages
needed is unneeded only once they are gone, so the run says how many more there are
after a removal and `--orphans` lists them. The table is read by its shape, the rows
under the rule, and never by the words in its header.

Nothing is removed as an orphan without `--yes` or an answer. On Arch and openSUSE
oxiclean lists the packages and asks. On Arch the list includes the dependencies
`pacman -Rs` would take with them, and exactly that list is removed. On Debian, Fedora, Void, Gentoo and Solus the
package manager is run without its yes option, so it lists them and asks itself,
and with no terminal to answer from it is not run at all. A kernel, a driver or a
desktop component can be on that list.

Flatpak's temporary files are left while it is installing or updating. It holds
locks on its repository and staging directories for as long as it runs, and those
show in `/proc/locks` whoever owns the process. A system install that downloads
through `revokefs-fuse` counts as running too. Where the locks cannot be read,
the files stay.

Helper output is captured rather than inherited, so the report reads as a report.
A command that **fails** replays its stderr under the error line, and
`--verbose` restores the raw output. Package removal, Nix GC and
`fstrim --verbose` still print live: the first two are slow enough that silence
would read as a hang, and `fstrim`'s output *is* the result.

A step says "✔" only for work that happened. What each step reports is a verdict —
done, skipped (nothing to do, or deliberately left alone) or failed — decided by a
pure function from what the commands returned, and printed afterwards, so it can be
tested without a package manager. The result of every command helper is
`#[must_use]`, so a command whose outcome nobody looked at does not compile.
`utils::error` is the one place failures are counted: it records the message even
when it prints nothing, `main` notes the count before each operation so a failure is
filed under the operation that reported it, and the run ends with status 1 if there
was one. `--json` carries the same as `status` and `errors`; the first 100 messages
are kept for the report, while the count, and with it the exit status, stays exact.
A warning is for what deserves a look without stopping the step from doing its job.

The binary is a single self-contained file (~2 MB) using `clap` for CLI parsing,
`colored` for terminal colors, `clap_complete` for completions, and
`ureq` + `rustls` for `--update`. The TLS stack is most of the size, but it means
self-update needs no external `curl` or `wget`. The `musl` build is fully static
with no runtime dependencies.

### The doctor

`--doctor` describes the machine without cleaning anything. It detects the
distribution, the package manager and the AUR helpers as a run does; looks for each
program a cleanup would start, first where a privileged command may come from and
then on `$PATH`, and says when only the second finds it; asks the cache check what
`--cache` would do with the cache directory; and lists which of the variables that
move a tool's cache are set, what was taken out of root's `$PATH` and environment,
and whether root is in a home that is not root's. It reads `OXICLEAN_KEEP` as a run
does and says for each entry what it comes to: kept, kept anyway (a model or state
directory, which `--cache` never removes), left to `--dev`, not there, outside the
cache and app directories, the whole cache directory (nothing would be cleaned), or not
understood. A path inside an entry says that all of the entry is kept, and an entry
that is left to `--dev` names the `--skip` that keeps `--dev` from it. It lists each
name of `OXICLEAN_SKIP` as an operation of `--all`, a tool of `--dev`, or not
understood; a name it does not understand is shown, and the doctor does not fail on
it. It also says whether a package manager owns the running program, which decides
what `--update` does. That is the one thing it starts: the ownership query of `pacman`, `dpkg` or
`rpm` that `--update` makes. `sudo` and `doas` are looked for and never run.

The output is meant to be pasted into a bug report. The home directory is written as
`~` under the name `$HOME` gives it and under its real path, which is how the program
is found when `$HOME` leads there through a link. A path that only starts like it
(`/home/ann` against `/home/anna`) is left as it is, the variables that move a cache
are listed by name and not by value (the entries of `OXICLEAN_KEEP` and the names of
`OXICLEAN_SKIP` are the exception, shown as written), and text that comes from outside, such as a file name or a
variable, has its control characters spelled out, colour sequences included. A test
keeps the list of programs in step with what `clean.rs` starts, so a tool added to a
cleanup is looked for here too.

---

## Project structure

```
oxiclean/
├── Cargo.toml
├── PKGBUILD
├── install.sh          # Prebuilt-binary installer (curl | sh)
├── minisign.pub        # Release-signing public key, built into the binary
├── deny.toml           # What cargo-deny accepts: advisories, licences, sources
├── CHANGELOG.md
├── DETAILS.md          # This file
├── RELEASING.md        # How a release is built and signed
├── SECURITY.md         # How to report a vulnerability
├── .github/
│   ├── dependabot.yml  # Weekly pull requests for newer actions and crates
│   └── workflows/      # ci.yml, dependencies.yml (cargo-deny), release.yml
├── scripts/
│   ├── check-release.sh         # Is this checkout ready to be released as vX.Y.Z?
│   ├── release-notes.sh         # The what's-new text, from the changelog's Highlights
│   ├── sign-release.sh          # Signs a draft release, on the maintainer's machine
│   ├── check-reproducible.sh    # Builds the release twice and compares the two
│   ├── test-in-container.sh     # The whole test suite in a container of a distribution
│   ├── test-install.sh          # Tests install.sh against a fake curl and throwaway keys
│   ├── test-release-checks.sh   # Tests check-release.sh and release-notes.sh
│   └── test-sign-release.sh     # Tests sign-release.sh against throwaway keys
├── tests/
│   ├── cli_test.rs
│   └── hardening_test.rs      # The real binary: namespaces, a made-up machine
└── src/
    ├── main.rs     # CLI parsing, orchestration, summary
    ├── detect.rs   # Distro detection, privilege/disk detection
    ├── clean.rs    # System cleaning operations
    ├── dev.rs      # Dev-tool cache cleanup (npm, cargo, pip, ...)
    ├── doctor.rs   # --doctor: what oxiclean finds on this machine
    ├── keep.rs     # --keep and OXICLEAN_KEEP: what --cache is asked to keep
    ├── mounts.rs   # What is mounted where (/proc/self/mountinfo)
    ├── roots.rs    # Which directories may be emptied
    ├── running.rs  # What running programs are using, read from /proc
    ├── skip.rs     # --skip and OXICLEAN_SKIP: what a run leaves out
    ├── update.rs   # Self-update (--update): GitHub check, signature, swap
    ├── utils.rs    # Command execution, trusted resolution, file ops
    ├── testdir.rs  # Tests only: a directory of its own for a test
    └── fixture.rs  # Tests only: the programs a test runs and the directories it makes
```

---

## Testing

```bash
cargo test
cargo test -- --nocapture  # with output
cargo clippy -- -D warnings
cargo fmt -- --check
```

661 unit tests, 67 tests of the command line (`tests/cli_test.rs`) and 107 that run
the real binary (`tests/hardening_test.rs`), plus two that only a release runs.
The interesting ones are not the "does this format correctly" checks — they are the
regression guards:

- A binary reachable only through `$PATH` never resolves for a privileged call
- No trusted directory is user-writable, no entry names a per-user Nix profile,
  and children receive the trusted `PATH`
- `is_root()` agrees with the kernel rather than an `id` binary
- Directory sizes skip symlinks and never follow one out of the tree being
  cleaned — the rewrite that made scanning 2.4× faster reads type and size from
  the directory entry, and reporting a link target's bytes would inflate every
  freed figure
- Nix's reported total is read from its own output, taking the size rather than
  the store-path count that precedes it on the same line
- The dev cleaner never targets `~/.cargo/bin`, `~/.cache/pypoetry/virtualenvs`,
  `~/.gradle/wrapper` or Deno's `location_data`, and never runs `deno clean`
- What builds read from, or took work to make (Yarn Berry, Go, Gradle, Maven, NuGet,
  ccache, old gem versions), is only cleaned with `--deep`
- `--cache` never selects a model cache (HuggingFace, torch, whisper) or
  application data (JetBrains, Android Studio, Vim, histories, a browser
  profile), and never says `--dev` can
  clean either (it can't)
- `--all` never enables `--dev` or `--trim`
- trizen's clean stays scoped to the AUR cache, so a plain run cannot wipe every
  cached pacman package
- aura's prune lists never name `snapshots/` or `hashes/`, and its cache dir is
  never wiped wholesale in either mode
- Deferring an AUR helper's cache to the AUR section never strands it when that
  section is not running
- Each measured cache path matches what its clean command clears
- Hostile `PORTAGE_TMPDIR` values never resolve to a deletable path, and the
  build-tmp cleanup clears contents while leaving the directory
- Distro detection survives single-quoted, double-quoted and unquoted values
- `--json` output parses as valid JSON
- Read-only-rootfs detection matches only the exact `ro` mount flag
- Self-update refuses to overwrite a package-manager-owned binary
- Self-update accepts only a release signed by a built-in key, with the exact
  trusted comment, a newer version, the signed digest, and an ELF that reports the
  right version — checked against real minisign signatures
- A failed run ends with status 1 and says so in `--json`, and a step prints "✔"
  only for work that happened
- Emptying a directory never goes into what is mounted inside it, and an unreadable
  list of mounts leaves it alone — with real tmpfs and bind mounts
- A root named by the environment (`XDG_CACHE_HOME=$HOME` and the like) is refused,
  with one test for each rule of the gate
- A tree of read-only directories is emptied without following a link or changing a
  directory other than the one that was looked at
- As root: no step works inside a home that is not root's, and no tool is started
  from a `PATH` entry that others can write to or with a variable that loads code
  from somewhere else
- A cache or `DISTDIR` that is replaced after it was checked is left alone
- Output that cannot be written (a closed pipe, a full disk) is dropped and the run
  goes on: every line goes through `outln!` and `out!`, never `println!`
- Escape sequences, forged lines and bidirectional overrides in a name are spelled
  out by every helper that prints
- `--deep` removes only the Maven versions that Maven fetched, and empties Gentoo's
  `DISTDIR` only with `--deep` or a "y"
- Orphaned packages are never removed without `--yes` or an answer: not with
  `--json` alone, and not where there is no terminal to ask at
- `--orphans` on openSUSE removes only what zypper calls unneeded, names those
  packages before it asks, and lists a package with "Name" in its name like any other
- `--orphans` on Arch removes only the packages it listed, and nothing if pacman
  cannot say what the orphans take along
- A tool that empties its own cache is given the folder that was checked, not
  one a project's files name, and is not run over a mount or a link in it
- A link on the way to Portage's build directory is followed only when root made it
- What belongs to another user and cannot be removed stays, without an error: in
  `--cache` it is left out of the sizes, and inside a tree of the user's own the rest
  of the tree is removed
- `--doctor` changes nothing and asks for no password, writes the home directory as
  `~`, and names the variables that move a cache without their values
- `--keep` and `OXICLEAN_KEEP` only add to what `--cache` spares, so a run with a list
  leaves at least what a run without one leaves, whatever the list says; an entry that
  cannot be understood stops the run before anything is removed
- `--skip` and `OXICLEAN_SKIP` only take away from a run: what is not named runs as it
  would have without them, a tool that is left out is never started (not even to ask
  it where its cache is), and a name that nothing is called stops the run before
  anything is removed

The package-cache path for every family has been checked by **running the tool in
a container for that distro**, not read off documentation — that is how the Void,
Alpine and openSUSE bugs in 1.7.1 were found. Both Void and Alpine are documented
as "cleans the cache"; the gap only appears when you run it and diff the
directory.

**Tests that run the real binary.** Many of those in `tests/hardening_test.rs` run
inside a user and mount namespace of their own (`unshare -Urm`): a tmpfs, bind
mounts and "root" — which there is only the developer's own user — cost the machine
nothing, and the mounts go with the child. Others run on a *made-up machine*. What
oxiclean does for a distribution rests on two things a child process cannot simply
be handed: `/etc/os-release` says which distribution it is, and the system tools are
looked up in `/usr/bin` and the directories beside it, never in `$PATH`. In a
namespace both can be made up: `/usr/bin` holds only what the test wants to exist
(stand-in tools that write down what they are asked), and `/etc/os-release` says
what the test wants. Orphans on Arch and openSUSE, distfiles on Gentoo, root in a
home that is not root's, and root with a `PATH` that others can write to all run
end to end this way. These tests skip where a user cannot have a namespace, where
`/usr` cannot be made writable for the run (image-based systems), and, for the
"home that is not root's" ones, where the tests already run as real root.

**Programs and directories a test sets up.** A file that any process has open for
writing cannot be run: the system refuses it with "Text file busy". A test that
writes a program and runs it at once is refused when a thread of another test
starts a process in that moment, because the new process is handed a copy of every
open file until it has started its own program. So a test does not write a program
itself: `src/fixture.rs` has a process of its own write the file, or copy it, and
waits until that process is gone. Directories depend on the machine in another way.
`create_dir_all` makes them `0o777` minus the umask, so with an umask of 0 anyone can
write to them, and oxiclean refuses to clean a cache that anyone can write to. The
directories the program looks at are made with `make_dirs` from the same file, which
gives them `0o755` at most. The unit tests and both test crates in `tests/` use that
one file. The tests that run the real binary work below the target directory, or
below the temporary directory when the target directory is inside `/dev`, `/proc` or
`/sys` (a build in `/dev/shm`), since the program empties nothing in those trees.

**Distributions.** CI runs the whole test suite in a container of each of Arch
Linux, Debian, Ubuntu, Fedora, openSUSE and Alpine, as an ordinary user and again
as root, and then a dry run that has to name the distribution.
`scripts/test-in-container.sh IMAGE NAME` does the same with podman or docker on
any machine, for what is committed.

Two tests are ignored by default and run in the release workflow: that the binary
carries a signing key, and that its TLS stack accepts the certificates of the hosts
`--update` talks to (it needs the network).

**Mutation testing.** A test that passes does not show that it would fail.
`cargo-mutants` changes the code one small way at a time (a function body replaced by
a constant, a `==` turned into `!=`, a `+` into a `-`) and runs the tests; a change
that no test notices is code that nothing checks. It is run by hand, not in CI:

```bash
cargo install cargo-mutants
cargo mutants --cargo-test-arg=--bins --file src/utils.rs        # one file
cargo mutants --cargo-test-arg=--bins --re 'zypper_table_names'  # by name
```

`--bins` leaves out the tests that run the real binary, which would need a namespace
for every mutant, so a run is the unit tests only; each mutant costs a build and a
run of them, which is why `--file` and `--re` exist. A few kinds of change survive.
Functions that start `sudo` or `pkexec` on fixed system paths are checked by running
the tool in a container of each distribution, not by a unit test. `main()` strings
the steps together and is covered by the tests of the command line, and the
functions that print are covered by those and by the tests that run the real binary.
Some changes make no difference: an explicit `false` where `false` is the default, a
second try that gives the same error, an entry that vanishes between two system
calls, a check that only saves work.

---

## Contributing

```bash
git clone https://github.com/croaky-fx/oxiclean.git
cd oxiclean
cargo build && cargo test
```

**Adding a new distro:**

1. Add a variant to the `Distro` enum in `detect.rs`
2. Add its ID to the detection arrays
3. Add cache cleaning in `clean.rs → pkg_cache()`
4. Add orphan removal in `clean.rs → orphans()` (skip if the distro is
   atomic/immutable — it has no orphans)
5. Update the supported-distros table in the README
6. Test it in a container or VM, and verify the freed figure against
   `du -sh` before and after — that check is what caught three real bugs

**Things I'd love help with:**

- **Immutable systems** (Silverblue, Kinoite, Bazzite, SteamOS, MicroOS) — the
  atomic/read-only paths are the newest code and least battle-tested. Containers
  cannot cover them, since detection depends on `/run/ostree-booted`.
- **A real `aura` install.** aura has no command that cleans its own cache
  (`-Sc` passes through to pacman; `-Cc` is the downgrade namespace, takes a
  mandatory version count, and also targets the pacman cache), so oxiclean
  clears `~/.cache/aura/builds` directly, with built tarballs and AUR git clones
  behind `--deep`. That logic is covered by unit tests but has only been
  exercised against a stubbed binary and a hand-made directory tree — a check
  that the directory names still match on a real install would be genuinely
  useful.
- More dev tools in `--dev` (mix, rebar, sbt...)
- Better distro-specific docs for Alpine / Void / Nix edge cases
- More real-world smoke tests on HDD systems
- **Real machines for what containers cannot show.** NixOS (the directories privileged
  tools are looked up in follow its documented layout; no NixOS machine was
  available); Gentoo and Solus (what `eclean packages` and `eopkg remove-orphans`
  exit with when they have nothing to do, which is why a failure of either is a
  warning and not a failed run, and `pgrep` from the real procps); `doas` on a real
  Void or Alpine; and Flatpak behind polkit.
- **A disk-space test on ext4 or xfs.** The tests that would notice a directory's own
  blocks being counted cannot show on tmpfs or btrfs, where a directory occupies
  none.
