<div align="center">

# ⚡ OxiClean

**Fast Cross-Distribution Linux System Cleaner**

[![Rust](https://img.shields.io/badge/Rust-1.85%2B-orange?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Linux](https://img.shields.io/badge/Platform-Linux-yellow?logo=linux&logoColor=white)](https://kernel.org)
[![AUR](https://img.shields.io/aur/version/oxiclean?logo=archlinux&label=AUR&color=1793D1)](https://aur.archlinux.org/packages/oxiclean)
[![CI](https://github.com/croaky-fx/oxiclean/actions/workflows/ci.yml/badge.svg)](https://github.com/croaky-fx/oxiclean/actions/workflows/ci.yml)

</div>

---

OxiClean figures out what distro you're on and does the right thing. That's basically it.

```
$ oxiclean -A -y

    ⚡ Oxi Clean  v1.12.0
    Fast Cross-Distribution Linux System Cleaner
    ──────────────────────────────────────────────

  System: CachyOS
  Distro: Arch Linux (pacman)
  AUR: paru, yay
  Flatpak: detected ✔
  ⚠ HDD detected — cleanup may take longer

  🔐 Requesting privileges (sudo)...

  ━━▶ User Cache
    ⊘ Some dev-tool caches skipped — remove them with --dev
    ✔ Freed 113.30 MB

  ━━▶ Package Cache
    ✔ pacman cache cleaned

  ━━▶ Orphaned Packages
    ✔ No orphans found

  ━━▶ AUR Cache
    ✔ paru — already clean
    ✔ yay — already clean

  ━━▶ Flatpak
    ✔ No unused runtimes

  ━━▶ Journal
    ✔ Already under 50M (41.90 MB) — nothing to vacuum

  ━━▶ Trash
    ✔ Trash is empty

  ━━▶ Crash Dumps
    ✔ systemd-coredump: already empty

  ══════════════════════════════════════════════
  ⚡ Total freed: 113.30 MB
  ⏱  Completed in: 6.48s
  ══════════════════════════════════════════════
```

*(Real run on CachyOS with a 5400rpm HDD, on a system cleaned recently — hence the `already clean` lines. The `⊘` line is the safety guard in action: dev-tool caches under `~/.cache` are left for `--dev` to handle with the right per-tool command, and model weights (HuggingFace/torch) are kept silently — nothing here ever deletes them. Every installed AUR helper is cleaned and reports its own figure. The helpers print plenty of their own output during a run; it's captured so the report stays readable — pass `--verbose` if you want to see it, and a command that fails shows its stderr either way.)*

---

## What it cleans

**System stuff** (the default with `--all`):
- `~/.cache` — the obvious stuff, but it **spares what is not a cache**: model weights
  (HuggingFace, torch, whisper and others; multi-GB, and nobody clears a 40 GB model
  as routine cleanup) and application data (a JetBrains IDE's Local History, chat and
  shell histories, Spotify's offline songs) are kept silently, a folder with a browser
  profile or a socket in it is kept and named, links and whatever a running program is
  using are left in place, and dev-tool caches that `--dev` owns are left for `--dev`
  to handle (with a one-line hint so you know they were skipped, unless `--dev` is part
  of the same command). Name more of your own with `--keep` or `OXICLEAN_KEEP`
  ([below](#keeping-something-in-the-cache)).
- The caches apps keep elsewhere, as part of `--cache`: the cache folders of
  Chromium and Electron apps in `~/.config` (browsers, Discord, VS Code and the
  like) and flatpak apps' own caches in `~/.var/app`. Sign-ins, settings and site
  data stay, and so does everything of an app that is running.
- Package manager cache (pacman, apt, dnf, zypper, xbps, apk, portage...)
- Orphaned packages — things nothing depends on anymore
- AUR helper cache (paru, yay, trizen, etc.) — *every* helper you have installed,
  not just the first one found. Two helpers installed and one in use is common,
  and the unused one keeps accumulating clone/build caches.
- Flatpak unused runtimes
- Snap disabled revisions
- Systemd journal logs
- Trash
- Crash dumps — systemd-coredump and Apport reports (they can hold passwords/keys
  from the crashed process, so clearing them is a small privacy win too)
- Nix garbage collection — works on any distro that has `/nix/store`, not just NixOS

**Dev tool caches** (opt-in with `--dev`, not part of `--all`):
- Node ecosystem: npm, yarn (classic + berry), pnpm, bun, deno (what it downloads and
  builds; the data your scripts store stays)
- Python: pip, uv, pipenv, poetry (cache only — your virtualenvs stay), conda (`conda clean`, never your envs)
- Rust: cargo registry + git checkouts (your installed binaries in `~/.cargo/bin` are never touched),
  and what interrupted installs left in rustup's `tmp` (your toolchains stay)
- Go modules
- Ruby gems (old versions), PHP composer, Gradle caches, Maven (what it downloaded;
  artifacts you installed yourself with `mvn install` are kept)
- C/C++: ccache, and .NET: NuGet global packages

These need `--deep`, because the next build has to download, compile or install again
what they hold: yarn berry's global cache, Go modules, Gradle, Maven, NuGet, ccache,
old gem versions, cargo's registry cache and git db, and the packages `npx` has fetched.

While rustup is running its `tmp` is left alone, and so is an `npx` package that a
running program uses, such as an MCP server.

It handles **50+ distributions** across 10 package manager families. If you're on something obscure it doesn't know, it'll still clean the universal stuff (cache, trash, journal, Flatpak, Snap) without complaining.

## Installation

**Quick install (prebuilt binary):**
```bash
curl -fsSL https://raw.githubusercontent.com/croaky-fx/oxiclean/main/install.sh | sh
```
Detects your CPU and libc (glibc/musl), downloads the latest release over HTTPS
to a temp dir, checks that it is a Linux binary that runs, and installs it to
`/usr/local/bin` (asks for sudo only for that final step). Force a libc with
`OXICLEAN_LIBC=musl` if auto-detection is wrong.

If [minisign](https://jedisct1.github.io/minisign/) is installed, the script also
checks the release's signature, the same one `--update` checks (see below), and
installs nothing that fails. Without `minisign` it says so, goes ahead on HTTPS
and GitHub alone, and ends with a reminder that nothing was checked. To refuse an
unchecked install, run it with `OXICLEAN_VERIFY=require`:

```bash
curl -fsSL https://raw.githubusercontent.com/croaky-fx/oxiclean/main/install.sh | OXICLEAN_VERIFY=require sh
```

The key is written into the script, so the check covers the release files, not
the script.

**Arch (AUR):**
```bash
paru -S oxiclean
# or yay -S oxiclean
```

**From source:**
```bash
git clone https://github.com/croaky-fx/oxiclean.git
cd oxiclean
cargo build --release
sudo install -Dm755 target/release/oxiclean /usr/local/bin/oxiclean
```
or
```bash
cargo install --git https://github.com/croaky-fx/oxiclean.git
```

**Manual (prebuilt binary):**
```bash
curl -LO https://github.com/croaky-fx/oxiclean/releases/latest/download/oxiclean-x86_64-linux-gnu
chmod +x oxiclean-x86_64-linux-gnu
sudo install -Dm755 oxiclean-x86_64-linux-gnu /usr/local/bin/oxiclean
```

Requires: Linux, and sudo or doas. Building from source needs Rust 1.85+.

---

## Updating

If you installed the prebuilt binary (via `install.sh` or by hand), update in
place:

```bash
oxiclean --update
```

It checks GitHub for a newer release, shows what is new in it, and — after you
confirm — downloads the right binary for your CPU and libc, verifies it, and
swaps it in atomically. Use `oxiclean --update -y` to skip the prompt (handy in
a cron job). Networking is built in (via `ureq` + `rustls`), so no `curl` or
`wget` is required.

"Verifies" is more than a download over HTTPS. Every release carries a list of
checksums signed with the maintainer's [minisign](https://jedisct1.github.io/minisign/)
key, and the public half of that key is built into the binary. `--update`
installs a release only if the signature is valid, the signed list names the
checksum of the file it downloaded, the release is newer than the one you run,
and the new binary then reports the version it was signed as. Anything else is
refused and your binary stays as it is. What is new comes in a short text that
the same signature covers, so what you read is what the maintainer approved. If
you are several releases behind, it lists all of them. Releases up to 1.8.0 have
the older updater, which checks less: they receive the first signed release
through it, and every update after that is verified.
[How a release is signed →](RELEASING.md)

If oxiclean was installed by a **package manager** (AUR, apt, …), `--update`
won't touch it — self-updating a managed binary would corrupt the package
database. It tells you the right command instead (e.g. `paru -Syu oxiclean`).

Unsupported CPU architectures (anything other than x86_64 / aarch64) are asked
to build from source rather than downloading a binary that doesn't exist.

---

## Usage

I'd recommend running with `--dry-run` first, at least the first time:

```bash
# See what would happen, touch nothing
oxiclean --all --dry-run

# Run it
oxiclean --all

# Run it without asking questions
oxiclean --all --yes

# Quieter output (nice for cron / CI)
oxiclean --all --yes --quiet

# Go deeper (more aggressive — pacman -Scc, flatpak repair, etc.)
oxiclean --all --yes --deep
```

`--cache` passes over what a running program is using, so close your browser first
to clean its cache too. It also clears caches that apps keep in `~/.config` and
`~/.var/app`. `--verbose` names those apps, and `--keep discord` leaves one out.

A dry run of the user cache (`--cache`) also names the ten biggest entries that
would go, largest first, and says what the rest come to.

You can also target specific things if you don't want to clean everything:

```bash
oxiclean --cache --trash
oxiclean --packages --orphans
oxiclean --journal
oxiclean --flatpak --snap
oxiclean --coredumps           # just clear saved crash dumps
```

Or run everything *except* a couple of things with `--skip` (more
[below](#leaving-something-out)):

```bash
oxiclean --all --skip packages         # everything but the package cache
oxiclean --all --skip journal,orphans  # keep logs and orphaned packages
```

For scripts and cron, `--json` prints a single machine-readable line instead of
the human report — no banner, no colors, no prompts:

```bash
oxiclean --all --yes --json | jq .total_freed_bytes
```

The document also says how the run went: `status` is `"ok"` or `"error"`, and
`errors` lists what failed, by operation. Nobody can answer a question in JSON
mode. Removing orphaned packages and cleaning a cache moved with
`XDG_CACHE_HOME` need `--yes` as well, the other removals that are asked about
one by one happen only with `--deep`, and `--dev --deep` goes ahead without its
confirmation.

### Exit status

| Status | Meaning |
|:--:|---|
| `0` | every step did what it was asked |
| `1` | a step reported a failure (marked ✘ in the report, listed under `errors` in `--json`), no operation was selected, or privileges were missing |
| `2` | the command line makes no sense |

So `oxiclean --all --yes && next-step` can be trusted, and so can a cron or CI
wrapper. A warning (⚠) is not a failure.

### Keeping something in the cache

`--cache` empties `~/.cache` one entry at a time and spares the ones named above. To
spare more, name them with `--keep`, or in the variable `OXICLEAN_KEEP` when they
should stay out of every run. Entries are separated by `:`, as in `PATH`:

```bash
oxiclean --cache --keep mozilla             # one entry of ~/.cache
oxiclean --all --keep mozilla:chromium      # several; --all cleans the cache as well
export OXICLEAN_KEEP=mozilla:chromium       # for every run (~/.bashrc, ~/.zshenv)
```

An entry is a name in the cache directory, or a path to it (`~/.cache/mozilla` is the
same entry). The flag and the variable add up, and both only add: nothing in them can
make `--cache` remove what it would have kept anyway. A run that kept something says
so (`Kept because of --keep: mozilla`). It says nothing for a name that matches
nothing, so a typo looks like a run with nothing to keep. `oxiclean --doctor` lists each
entry of `OXICLEAN_KEEP` and what it comes to.

- **Apps outside `~/.cache`** are kept by name, or by a path into their directory:
  `--keep discord`, `--keep ~/.var/app/org.example.App`.
- **It works on whole entries.** `--cache` removes the entries of `~/.cache` whole, so
  a path inside one keeps all of it: `~/.cache/mozilla/firefox` keeps everything in
  `mozilla`. `--doctor` says so for such an entry. There are no patterns.
- **An entry that can't be understood stops the run**, with status 2 and before
  anything is removed: one with `..` in it, `~name`, or a bare `.`. Passing it over
  would remove what it was written to keep.
- `--keep` is an error in a run that doesn't clean the cache, and the variable is not
  looked at there. `OXICLEAN_KEEP=~/.cache`, the directory itself, means nothing is
  cleaned.
- **`--keep` is about `--cache` only.** A cache that `--dev` cleans (`uv`, `pip`,
  `pipenv`, `pypoetry`, `deno`, `ccache`, `yarn`) is already left alone by `--cache`,
  and `--keep` doesn't stop `--dev` from cleaning it. To keep it from `--dev`, leave
  the tool out with `--skip` ([below](#leaving-something-out)); `--doctor` names the
  `--skip` to use.
- Run oxiclean as yourself (see [Good to know](#good-to-know)). `sudo` usually starts
  it with an environment of its own, without your `OXICLEAN_KEEP`.

### Leaving something out

`--skip` takes names, separated by commas, and leaves them out of a run. With `--all`
the names are its operations: `cache`, `packages`, `orphans`, `aur`, `flatpak`, `snap`,
`journal`, `trash` and `coredumps`. With `--dev` they are its tools: `npm`, `yarn`,
`bun`, `pnpm`, `deno`, `pip`, `uv`, `pipenv`, `poetry`, `conda`, `ccache`, `nuget`,
`cargo`, `rustup`, `go`, `gem`, `composer`, `gradle` and `maven`. A tool is left out whole, before
anything of it is looked at: `npm` covers npx's packages too, `yarn` is both of yarn's caches, `cargo` all four of
cargo's.

```bash
oxiclean --all --skip aur,journal      # everything but those two
oxiclean --dev --skip cargo,go         # dev caches, but not these
oxiclean --all --dev --skip trash,uv   # names of both kinds in one run
export OXICLEAN_SKIP=aur,uv            # for every run (~/.bashrc, ~/.zshenv)
```

The flag and the variable add up, and both only take something out of a run. A run says
what the variable left out (`Skipping: aur, uv (OXICLEAN_SKIP)`), and `oxiclean --doctor`
lists each name of the variable and what it comes to.

- **On the command line a name has to suit the run.** `--skip uv` without `--dev`, or
  `--skip cache` without `--all`, would do nothing, so it is an error (status 2). The
  variable is for every run, so there such a name is passed over: `OXICLEAN_SKIP=aur,uv`
  leaves `aur` out of `--all` and `uv` out of `--dev`, and each run takes the names it
  can use.
- **A name that nothing is called stops the run**, wherever it was written, with status 2
  and before anything is removed. Passing it over would leave in the run what it was
  written to leave out. `--dev` and `--trim` are not names: `--all` never includes them.
- **It takes things out of `--all` and `--dev`, and out of nothing you name yourself.**
  `oxiclean --cache` cleans the cache whatever `OXICLEAN_SKIP` says, and a run that is
  neither `--all` nor `--dev` doesn't read the variable.
- If everything `--all` selects is left out, the run says so and ends with status 1.
- `OXICLEAN_SKIP= oxiclean --all` (an empty value) overrides a list you exported, for
  that one run.

### Environment variables

| Variable | Effect |
|---|---|
| `OXICLEAN_SKIP` | Names left out of `--all` and `--dev`, like `--skip` ([above](#leaving-something-out)) |
| `OXICLEAN_KEEP` | Entries of `~/.cache` that `--cache` keeps, like `--keep` ([above](#keeping-something-in-the-cache)) |
| `NO_COLOR=1` or `CLICOLOR=0` | No color, even in a terminal |
| `CLICOLOR_FORCE=1` | Color in a pipe or a file as well; wins over `NO_COLOR` |

Color is on in a terminal and off when the output goes anywhere else.

### Cleaning dev tool caches

If you're a developer your `~/.cargo`, `~/.npm`, `~/.cache/pip` and friends can
add up to several GB. The `--dev` flag scans them all and shows you what's
there before touching anything:

```bash
oxiclean --dev --dry-run    # scan and show the table, no changes
oxiclean --dev              # clean the safe stuff
oxiclean --dev --deep       # also clean caches that'll re-download
```

It looks like this:

```
  ━━▶ Dev Cache
    ℹ Scanning...
      • npm                    542.56 MB   ✓ safe
      • pnpm                     5.74 KB   ✓ store prune
      • pip                      9.83 MB   ✓ safe
      • uv                     305.98 MB   ✓ safe
      • nuget                   33.40 MB   ⚠ re-download on next restore
      • cargo registry/src     147.99 MB   ✓ re-extract only
      • cargo registry/cache    43.84 MB   ⚠ re-download on next build
      • go modules             230.37 MB   ⚠ re-download on next build
      ─ Total: 1.28 GB   |   Will clean now: 1006.37 MB
      ℹ Pass --deep to also clean caches that trigger re-downloads
    ✔ Freed 1006.37 MB
```

A few things it explicitly *won't* do — the ones that bite people:
- `~/.cargo/bin` is never touched (your installed binaries, not a cache)
- pnpm's store is hardlinked into every `node_modules` on the disk, so wiping it
  breaks every project — it runs `pnpm store prune` instead
- poetry's `virtualenvs/`, gradle's `wrapper/`, npm globals and aura's restore
  points are all preserved
- Deno's `location_data` (the localStorage and KV data of the scripts you ran) stays:
  `deno clean` would remove it, so only `deps`, `gen` and `npm` are emptied
- Maven artifacts that were installed on this machine (`mvn install`) can't be
  downloaded again, so `--deep` removes only what Maven fetched from a repository
- a cache whose own tool isn't installed is left alone, with one line saying so

Each of those is enforced by a test. [Full list and rationale →](DETAILS.md#what-it-spares-and-why)

**One setup can't be seen from outside: environments that link into the cache.** uv
installs packages as symlinks into its cache only when told to (`UV_LINK_MODE=symlink`,
or `link-mode = "symlink"` in its settings), and clearing the cache then breaks those
environments; with its default link modes they keep working. oxiclean leaves uv's cache
alone when `UV_LINK_MODE` or your `uv.toml` (or the machine's) says `symlink`. conda
hard-links or copies unless you turn on `allow_softlinks` or `always_softlink`. With
those on, conda 26.9 and later keep the packages that the environments they know link to,
so less is freed than oxiclean shows; an older conda would remove them, so oxiclean then
cleans only its archives and caches. What a single project or command sets is not seen:
if you have environments made that way, leave the tools out with `--skip uv,conda` or
`export OXICLEAN_SKIP=uv,conda`.

`--all` does *not* include `--dev` on purpose. Dev caches have very different
tradeoffs (some trigger gigabyte-scale re-downloads) and should be an explicit
choice.

`--deep` is one switch for the whole run, so `oxiclean --all --deep --dev` goes deep in
the dev caches as well. To go deep on the system and keep `--dev` at its default, run the
two one after the other. To go deep on the dev caches except for a few, leave those out:

```bash
oxiclean --all --deep && oxiclean --dev    # deep clean of the system, safe dev caches
oxiclean --dev --deep --skip cargo,go      # deep clean of the dev caches, but not these two
```

### What it finds on your machine

`--doctor` shows what oxiclean sees, without cleaning anything. Run it when a step
is skipped and you don't know why, or before you report a problem:

```bash
oxiclean --doctor
oxiclean --doctor --json
```

It lists the distribution and package manager oxiclean detected, whether it runs as
root or through `sudo` or `doas`, which of the programs a cleanup starts it can
find and where, whether `--cache` would use your cache directory or refuse it, which
environment variables that move a cache are set, and what each entry of
`OXICLEAN_KEEP` and each name of `OXICLEAN_SKIP` comes to. Nothing is changed and no
password is asked for. Paths below your home directory are shown as `~` and the
variables are listed by name, so the output can go into a bug report. The entries of
`OXICLEAN_KEEP` and the names of `OXICLEAN_SKIP` are shown as you wrote them, since a
mistyped name is what those lists are there to catch.

### All flags

```
Options:
  -c, --cache                        Clean user cache (~/.cache and the caches apps keep elsewhere)
  -p, --packages                     Clean package manager cache
  -o, --orphans                      Remove orphaned packages
  -a, --aur                          Clean AUR helper cache (Arch-based only)
  -f, --flatpak                      Clean Flatpak unused runtimes & cache
  -s, --snap                         Clean Snap disabled revisions & cache
  -j, --journal                      Vacuum systemd journal logs
  -t, --trash                        Empty trash
  -C, --coredumps                    Clear crash dumps (systemd-coredump & Apport)
  -D, --dev                          Clean dev-tool caches (npm, cargo, pip, ...)
  -T, --trim                         TRIM SSD/NVMe filesystems (not in --all)
  -A, --all                          Run all cleanup operations (not --dev/--trim)
      --skip <NAMES>                 Leave out operations of --all or tools of --dev (comma-separated)
      --keep <NAMES>                 Keep entries of ~/.cache when cleaning it (names or paths, separated by ':')
  -d, --deep                         Enable aggressive/deep cleaning mode
  -y, --yes                          Skip all confirmation prompts
  -n, --dry-run                      Preview actions without making changes
  -q, --quiet                        Reduce output noise (good for cron / CI)
      --json                         Machine-readable JSON output (implies non-interactive)
  -v, --verbose                      Show raw helper command output (captured by default)
  -u, --update                       Update to the latest GitHub release
      --doctor                       Show what oxiclean finds on this machine, then exit
      --generate-completion <SHELL>  Print shell completion script and exit
  -h, --help                         Print help (see more with '--help')
  -V, --version                      Print version
```

### Shell completions

```bash
oxiclean --generate-completion bash > ~/.local/share/bash-completion/completions/oxiclean
oxiclean --generate-completion zsh  > ~/.local/share/zsh/site-functions/_oxiclean
oxiclean --generate-completion fish > ~/.config/fish/completions/oxiclean.fish
```

Also supports `elvish` and `powershell`.

---

## Supported distros

| Family | Package Manager | Cache | Orphans |
|--------|----------------|:-----:|:-------:|
| Arch, Manjaro, EndeavourOS, Garuda, CachyOS, Artix... | `pacman` | yes | yes |
| Debian, Ubuntu, Mint, Pop!_OS, Kali, MX... | `apt` | yes | yes |
| Fedora, RHEL, CentOS, Rocky, Alma, Nobara... | `dnf` / `yum` | yes | yes |
| openSUSE Leap, Tumbleweed, MicroOS... | `zypper` | yes | yes |
| NixOS | `nix` | yes | yes |
| Void Linux | `xbps` | yes | yes |
| Alpine, postmarketOS | `apk` | yes | automatic |
| Gentoo, Funtoo, Calculate | `portage` | yes | yes |
| Solus | `eopkg` | yes | yes |
| Clear Linux | `swupd` | yes | automatic |
| Fedora Atomic (Silverblue, Kinoite, Bazzite) | `rpm-ostree` | yes | none |
| Immutable / read-only (SteamOS, MicroOS…) | atomic image | skipped | skipped |

Atomic systems are handled specially: Fedora Atomic uses `rpm-ostree cleanup -bm`
(safe base + metadata only). Other immutable systems with a read-only `/usr`
skip package-cache cleanup entirely — their OS space is reclaimed by atomic
image swaps, not the package manager — while user-level cleanup still runs.

---

## Good to know

**It won't touch your personal files.** No documents, no downloads, no running app data, no boot files — only caches, package leftovers, and logs. `--dry-run` exists if you'd rather see first.

**Results vary a lot.** Whether you free 5 MB or 2 GB depends on how long since you last cleaned, your distro, and your disk. The value isn't the number — it's not having to remember ten commands for ten distros.

**`--deep` is more aggressive.** `pacman -Scc`, `flatpak repair`, cached packages that'll re-download. Run `--dry-run --deep` first if unsure. On Gentoo without `eclean` it is also what lets oxiclean empty `DISTDIR`, which costs a download for every file and loses any you fetched by hand; with `--yes` alone those files are left.

**It needs sudo or doas for some things** — package cache, orphan removal, journal. Detected at startup; on Alpine and Void where `doas` is the default, no configuration needed. User-level operations (`--cache`, `--trash`, `--dev`) never ask.

**Run it as yourself, without `sudo`.** It asks for sudo only for the steps that need it. Started as root (`sudo oxiclean`, a root cron job) it cleans root's own caches, and when `$HOME` isn't root's alone (`sudo -E`, or a sudoers file that keeps `HOME`) the steps that work in a home directory (`--cache`, `--trash`, `--dev`, `--aur`, the user part of `--flatpak`) are refused with an error instead of being run as root inside a tree you control. As root it also starts tools only from `$PATH` directories that only root can change, drops the environment variables that make a program load code from somewhere else (`LD_PRELOAD`, `PYTHONPATH` and the like), and names what it left out or removed.

**Privileged commands are resolved to absolute system paths**, never through `$PATH` — a binary you didn't install can't be run as root through this tool. See [DETAILS.md](DETAILS.md#security).

**It checks where it deletes.** Anything mounted inside a directory it empties (a bind mount, a network share, a container volume) is kept, and it says so. A cache directory taken from an environment variable (`XDG_CACHE_HOME`, `UV_CACHE_DIR`, `GOPATH`…) must be a plain directory that is yours and nobody else's: your home directory, system directories and the places your settings and data live are refused, and so is anything inside the folders that hold keys and credentials (`~/.ssh`, `~/.gnupg`, `~/.password-store`, `~/.local/share/keyrings`, `~/.local/share/kwalletd`, `~/.aws`, `~/.kube`, `~/.docker`, `~/.azure`), or inside `~/.config`. Nothing is cleaned in their place. A cache that a tool empties itself is held to the same rules when its settings move it, and the tool is told to empty the folder that was checked, whatever a file in the folder you stand in says.

**HDD warning.** On a spinning root disk you'll get a heads-up that cleanup may take a while. Reading directory sizes across millions of small files (looking at you, `~/.cargo/registry`) is genuinely slow. Not a bug, just physics.

**Cron-friendly:**
```
0 3 * * 0 /usr/local/bin/oxiclean --all --yes --quiet
```
Avoid `--deep` in automated runs. Add `--dev` if you want dev caches included. Use the crontab of the user whose caches these are: from root's it cleans root's. The exit status is 1 when a step failed, so a wrapper can tell.

---

## More documentation

**[DETAILS.md](DETAILS.md)** covers the longer story:

- [Everything it deliberately spares, and why](DETAILS.md#what-it-spares-and-why) — model weights, pnpm's store, aura's restore points, immutable systems
- [Security design](DETAILS.md#security) — trusted binary resolution (CWE-426), child environment hardening, signed updates, what root won't do, what is never followed or emptied, the portage build-tmp guards
- [How it works under the hood](DETAILS.md#how-it-works-under-the-hood) — detection, how freed space is measured, why captured output
- [Testing](DETAILS.md#testing) — the 661 unit tests, the 174 that run the real binary (some on a made-up machine), and which ones matter
- [Contributing](DETAILS.md#contributing) — adding a distro, and what I'd love help with
- [Reporting a vulnerability](SECURITY.md) — privately, and what counts

---

## FAQ

<details>
<summary>Is <code>--all --yes --deep</code> safe to run?</summary>

It removes cached packages (not installed ones), orphaned packages, old Nix generations, and vacuums journal logs. Your software and personal files are never touched. If unsure, run `--dry-run` first.
</details>

<details>
<summary>Does it work on my distro?</summary>

If it's based on any supported family (Arch, Debian, Fedora, openSUSE, Void, Alpine, Gentoo, Solus, Clear, NixOS) — yes. Unknown distros still get universal cleaning: cache, trash, journal, Flatpak, Snap.
</details>

<details>
<summary>Will <code>--dev</code> break my Rust/Node/Python projects?</summary>

No. Without `--deep` it only removes things rebuilt locally with no network (cargo's extracted sources, pip's wheel cache, npm's download cache). With `--deep` it also clears caches that *will* re-download, so don't run that on a metered connection.

What it explicitly *cannot* break is your installed binaries — `~/.cargo/bin`, npm globals, poetry virtualenvs and gradle's wrapper are preserved by design, with tests that fail loudly if anyone changes that.
</details>

<details>
<summary>How is this different from BleachBit?</summary>

BleachBit is GUI-based, Python-dependent, and focuses on cleaning inside specific applications. OxiClean is a single CLI binary for system-level cleanup that works the same way whatever distro you're on. Different tools for different jobs.
</details>

<details>
<summary>Why Rust?</summary>

Honestly, I wanted to learn it. Also: single static binary, no interpreter to install, fast, and the type system catches a lot of bugs before they ship.
</details>

<details>
<summary>Did you use AI?</summary>

Yes — this project is AI-assisted, alongside my own work, across docs, code, and test-writing.
</details>

---

## License

MIT — see [LICENSE](LICENSE).

---

<div align="center">

*OxiClean = Oxide (Rust) + Clean — no connection to any commercial cleaning product.*

[⬆ Back to top](#-oxiclean)

</div>
