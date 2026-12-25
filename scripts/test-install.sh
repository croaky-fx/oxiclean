#!/usr/bin/env bash
# Exercise install.sh against a fake `curl` and throwaway keys.
# Needs bash, minisign and sha256sum, and a built oxiclean (target/debug/oxiclean,
# or OXICLEAN_BIN): the real binary is what the fake release serves. Touches
# nothing outside a temp directory and never talks to GitHub. SH picks the shell
# that runs install.sh (default: sh), for example SH=dash or SH="bash --posix".
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(dirname "$here")
script=$root/install.sh
bin=${OXICLEAN_BIN:-$root/target/debug/oxiclean}
SH=${SH:-sh}

if [[ ! -x $bin ]]; then
  echo "no oxiclean at $bin: run cargo build first, or set OXICLEAN_BIN" >&2
  exit 2
fi
case $(uname -m) in
  x86_64 | amd64) arch=x86_64 ;;
  aarch64 | arm64) arch=aarch64 ;;
  *)
    echo "skipped: there is no prebuilt binary for $(uname -m)"
    exit 0
    ;;
esac
version=$("$bin" --version)
[[ $version =~ ^oxiclean\ [0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "unexpected --version: $version" >&2; exit 2; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
failures=0

pass() { echo "ok   - $1"; }
fail() {
  echo "FAIL - $1" >&2
  failures=$((failures + 1))
}
# check "what" command...: the command must succeed.
check() {
  local what=$1
  shift
  if "$@" >/dev/null 2>&1; then pass "$what"; else fail "$what"; fi
}

# Three throwaway key pairs: "release" is the one install.sh is told to trust.
mkdir -p "$tmp/keys"
for name in release other second; do
  minisign -G -W -f -p "$tmp/keys/$name.pub" -s "$tmp/keys/$name.key" >/dev/null
done
keyline() { sed -n 2p "$tmp/keys/$1.pub"; }
release_key=$tmp/keys/release.key

# The script as the tests run it: its key and its destination are replaced.
repo=$(sed -n 's/^REPO="\(.*\)"$/\1/p' "$script")
[[ -n $repo ]] || { echo "no REPO line in install.sh" >&2; exit 2; }
for var in KEYS DEST; do
  [[ $(grep -c "^$var=\"" "$script") -eq 1 ]] || { echo "install.sh should have one $var line" >&2; exit 2; }
done
make_script() {
  sed -e "s|^KEYS=.*|KEYS=\"$1\"|" -e "s|^DEST=.*|DEST=\"$tmp/dest\"|" "$script" >"$tmp/install.sh"
}
make_script "$(keyline release)"

# A `curl` that serves $FAKE_RELEASE, accepts only the one way install.sh calls it
# and the one place it downloads from, and records what was asked for.
mkdir -p "$tmp/fake"
cat >"$tmp/fake/curl" <<'CURL'
#!/bin/sh
if [ "$#" -ne 7 ] || [ "$1" != --proto ] || [ "$2" != '=https' ] || [ "$3" != --tlsv1.2 ] ||
  [ "$4" != -fsSL ] || [ "$6" != -o ]; then
  echo "unexpected arguments: $*" >&2
  exit 2
fi
url=$5
out=$7
case $url in
"$FAKE_BASE"/*) ;;
*)
  echo "unexpected url: $url" >&2
  exit 2
  ;;
esac
name=${url#"$FAKE_BASE"/}
echo "$name" >>"$FAKE_LOG"
[ -f "$FAKE_RELEASE/$name" ] || exit 22
cp "$FAKE_RELEASE/$name" "$out"
CURL
chmod +x "$tmp/fake/curl"
# A `sudo` that can write where the user cannot. With SWAP set it first replaces
# the download, as another program could while a password is being typed.
cat >"$tmp/fake/sudo" <<'SUDO'
#!/bin/sh
echo "$1" >>"$FAKE_SUDO_LOG"
if [ -n "${SWAP:-}" ]; then
  for file in "$TMPDIR"/oxiclean.*/oxiclean; do echo swapped >"$file"; done
fi
chmod u+w "$FAKE_DEST"
exec "$@"
SUDO
chmod +x "$tmp/fake/sudo"
base=https://github.com/$repo/releases/latest/download

# A PATH with everything install.sh needs, and no minisign.
mkdir -p "$tmp/nominisign"
for tool in cat chmod cp cut grep head install mktemp rm sed sha256sum tr uname wc; do
  # The program itself, not a wrapper some environments put first in PATH.
  found=
  for dir in /usr/bin /bin; do
    if [[ -x $dir/$tool ]]; then found=$dir/$tool; break; fi
  done
  [[ -n $found ]] || found=$(command -v "$tool")
  ln -s "$found" "$tmp/nominisign/$tool"
done
ln -s "$tmp/fake/curl" "$tmp/nominisign/curl"
[[ -z $(PATH=$tmp/nominisign command -v minisign || true) ]] || { echo "minisign is in the fake PATH" >&2; exit 2; }
with_minisign=$tmp/fake:$PATH
without_minisign=$tmp/nominisign
shell=$(command -v "${SH%% *}")
shell_args=${SH#"${SH%% *}"}

assets=(oxiclean-x86_64-linux-gnu oxiclean-x86_64-linux-musl oxiclean-aarch64-linux-gnu oxiclean-aarch64-linux-musl)
asset=oxiclean-$arch-linux-gnu

# fresh_release [SIGNING KEY] [COMMENT] [minisign options]: the four assets, their checksum list, and
# its signature, as a signed release has them. The asset this machine downloads
# is the real binary.
fresh_release() {
  rm -rf "$tmp/release"
  mkdir -p "$tmp/release"
  for a in "${assets[@]}"; do
    if [[ $a == "$asset" ]]; then cp "$bin" "$tmp/release/$a"; else printf '\177ELF pretend %s\n' "$a" >"$tmp/release/$a"; fi
  done
  # The list of a real release also names the what's-new text, which install.sh has no use for.
  printf '%s\n  - A note.\n' "${version#oxiclean }" >"$tmp/release/WHATSNEW.txt"
  (cd "$tmp/release" && sha256sum "${assets[@]}" WHATSNEW.txt >SHA256SUMS)
  sign "${1:-$release_key}" "${2:-$version}" "${@:3}"
}
# sign KEY COMMENT [minisign options]: sign the list as it is now.
sign() {
  minisign -S -s "$1" -m "$tmp/release/SHA256SUMS" -x "$tmp/release/SHA256SUMS.minisig" -t "$2" "${@:3}" >/dev/null
}

# run [NAME=value ...]: install.sh against the fake release; what it said is in
# $tmp/out and $tmp/err, and with TRACE=1 $tmp/err also holds what it ran. The
# destination and the directory it makes its temporary files in start empty.
run() {
  rm -rf "$tmp/dest" "$tmp/scratch"
  mkdir -p "$tmp/dest" "$tmp/scratch"
  [[ -z ${LOCKED:-} ]] || chmod 555 "$tmp/dest"
  : >"$tmp/curl.log"
  : >"$tmp/sudo.log"
  local flags=()
  [[ -z ${TRACE:-} ]] || flags=(-x)
  # shellcheck disable=SC2086
  env -u OXICLEAN_VERIFY PATH="$with_minisign" TMPDIR="$tmp/scratch" OXICLEAN_LIBC=gnu \
    FAKE_RELEASE="$tmp/release" FAKE_BASE="$base" FAKE_LOG="$tmp/curl.log" \
    FAKE_SUDO_LOG="$tmp/sudo.log" FAKE_DEST="$tmp/dest" "$@" \
    "$shell" $shell_args "${flags[@]}" "$tmp/install.sh" >"$tmp/out" 2>"$tmp/err" || return 1
}
installed() { [[ -f $tmp/dest/oxiclean ]] && cmp -s "$tmp/dest/oxiclean" "$tmp/release/$asset"; }
nothing_installed() { [[ -z $(ls -A "$tmp/dest") ]]; }
nothing_left() { [[ -z $(ls -A "$tmp/scratch") ]]; }
asked_for() { tr '\n' ' ' <"$tmp/curl.log"; }
said() { grep -q -- "$1" "$tmp/out" "$tmp/err"; }
ran_the_download() { grep -qE '^\++ .*/oxiclean --version' "$tmp/err"; }
ran_install() { grep -qE '^\++ install ' "$tmp/err"; }

# A run that has to fail without installing anything: refused WHAT, saying WHY.
# refuses "what" "text it says" [NAME=value ...]
refuses() {
  local what=$1 why=$2
  shift 2
  if run "$@"; then fail "refuses $what"; else pass "refuses $what"; fi
  nothing_installed && pass "installs nothing for $what" || fail "installs nothing for $what"
  said "$why" && pass "says why: $what" || { fail "says why: $what (wanted '$why')"; cat "$tmp/out" "$tmp/err" >&2; }
  nothing_left && pass "leaves no temporary files for $what" || fail "leaves no temporary files for $what"
}

# ── a signed release ──
fresh_release
if run; then pass "installs a signed release"; else
  fail "installs a signed release"
  cat "$tmp/out" "$tmp/err" >&2
fi
installed && pass "installs exactly what was served" || fail "installs exactly what was served"
[[ "$(asked_for)" == "SHA256SUMS SHA256SUMS.minisig $asset " ]] && pass "asks for the signed list and the signature first, then the binary" ||
  fail "asks for the signed list and the signature first, then the binary (got: $(asked_for))"
said "Signed as $version" && pass "says what it was signed as" || fail "says what it was signed as"
nothing_left && pass "leaves no temporary files" || fail "leaves no temporary files"
if grep -q 'not be checked\|not checked' "$tmp/out" "$tmp/err"; then fail "does not warn when it checked"; else pass "does not warn when it checked"; fi
if TRACE=1 run; then pass "installs a signed release, traced"; else fail "installs a signed release, traced"; fi
ran_the_download && pass "the trace shows the binary being run (so the checks below mean something)" ||
  fail "the trace shows the binary being run (so the checks below mean something)"

# ── a destination that needs root (root itself can write anywhere) ──
if [[ $(id -u) -ne 0 ]]; then
  if LOCKED=1 run; then pass "installs through sudo"; else
    fail "installs through sudo"
    cat "$tmp/out" "$tmp/err" >&2
  fi
  installed && pass "installs exactly what was served, as root" || fail "installs exactly what was served, as root"
  [[ $(cat "$tmp/sudo.log") == /bin/sh ]] && pass "asks sudo once, for the shell by its path" || fail "asks sudo once, for the shell by its path"
  LOCKED=1 refuses "a download swapped before root read it" "changed after it was checked" SWAP=1
  chmod u+w "$tmp/dest"
else
  echo "skipped: installing through sudo cannot be tried as root"
fi

# ── a release that was signed as itself, several keys, the strict setting ──
make_script "$(keyline other) $(keyline release)"
fresh_release
if run; then pass "accepts a key that is one of several"; else fail "accepts a key that is one of several"; fi
installed && pass "installs it" || fail "installs it"
make_script "$(keyline release)"
fresh_release
if run OXICLEAN_VERIFY=require; then pass "installs a signed release when verification is required"; else fail "installs a signed release when verification is required"; fi

# ── what must not be installed ──
fresh_release "$tmp/keys/other.key"
refuses "a release signed with another key" "not signed by the OxiClean release key"

fresh_release "$tmp/keys/second.key"
make_script "$(keyline other) $(keyline release)"
refuses "a release signed with none of several keys" "not signed by the OxiClean release key"
make_script "$(keyline release)"

fresh_release "$release_key" "$version" -l
refuses "a legacy, not prehashed, signature" "Legacy"

fresh_release
printf 'tampered\n' >>"$tmp/release/SHA256SUMS"
refuses "a checksum list changed after it was signed" "not signed by the OxiClean release key"

fresh_release
printf 'tampered' >>"$tmp/release/$asset"
refuses "a binary that is not the one that was signed" "does not match the signed checksum"
TRACE=1 run || true
ran_the_download && fail "never runs a binary that does not match" || pass "never runs a binary that does not match"
ran_install && fail "never installs a binary that does not match" || pass "never installs a binary that does not match"

fresh_release
rm "$tmp/release/SHA256SUMS.minisig"
refuses "a release with no signature" "could not download the signed checksum list"
[[ "$(asked_for)" == "SHA256SUMS SHA256SUMS.minisig " ]] && pass "stops at the missing signature, downloads no binary" ||
  fail "stops at the missing signature, downloads no binary (got: $(asked_for))"

fresh_release
rm "$tmp/release/SHA256SUMS"
refuses "a release with no checksum list" "could not download the signed checksum list"

fresh_release
grep -v " $asset\$" "$tmp/release/SHA256SUMS" >"$tmp/list"
mv "$tmp/list" "$tmp/release/SHA256SUMS"
sign "$release_key" "$version"
refuses "a signed list that has no entry for the binary" "has 0 entries for $asset"
[[ "$(asked_for)" == "SHA256SUMS SHA256SUMS.minisig " ]] && pass "downloads no binary then" ||
  fail "downloads no binary then (got: $(asked_for))"

fresh_release
grep " $asset\$" "$tmp/release/SHA256SUMS" >"$tmp/entry"
cat "$tmp/entry" >>"$tmp/release/SHA256SUMS"
sign "$release_key" "$version"
refuses "a signed list that has two entries for the binary" "has 2 entries for $asset"

# Only the entry for the binary counts, however much of its name another has.
fresh_release
printf '%s  %s.debug\n' "$(printf x | sha256sum | cut -d ' ' -f 1)" "$asset" >>"$tmp/release/SHA256SUMS"
sign "$release_key" "$version"
if run; then pass "installs when the list has an entry whose name only starts like the binary's"; else fail "installs when the list has an entry whose name only starts like the binary's"; fi
installed && pass "installs it" || fail "installs it"

fresh_release "$release_key" "oxiclean latest"
refuses "a signature that does not name a version" "does not name an oxiclean version"

fresh_release "$release_key" "somebody-else 1.2.3"
refuses "a signature made for something else" "does not name an oxiclean version"

fresh_release "$release_key" "oxiclean 0.0.1"
refuses "a signed version the binary does not report" "the binary says '$version', but the release is signed as 'oxiclean 0.0.1'"

# ── no key in the script ──
make_script ""
fresh_release
refuses "a script that carries no key" "carries no release key"
[[ ! -s $tmp/curl.log ]] && pass "downloads nothing then" || fail "downloads nothing then"
make_script "$(keyline release)"

# ── without minisign ──
fresh_release
if run PATH="$without_minisign"; then pass "installs without minisign"; else
  fail "installs without minisign"
  cat "$tmp/out" "$tmp/err" >&2
fi
installed && pass "installs what was served" || fail "installs what was served"
grep -q "minisign is not installed" "$tmp/err" && pass "warns, on stderr, that it will not be checked" || fail "warns, on stderr, that it will not be checked"
grep -q "signature was not checked" "$tmp/err" && pass "says again at the end that it was not checked" || fail "says again at the end that it was not checked"
[[ "$(asked_for)" == "$asset " ]] && pass "downloads only the binary" || fail "downloads only the binary (got: $(asked_for))"
nothing_left && pass "leaves no temporary files" || fail "leaves no temporary files"

fresh_release
refuses "to go on without minisign when verification is required" "minisign is not installed" PATH="$without_minisign" OXICLEAN_VERIFY=require
[[ ! -s $tmp/curl.log ]] && pass "downloads nothing then" || fail "downloads nothing then"

fresh_release
refuses "a setting it does not know" "OXICLEAN_VERIFY must be" OXICLEAN_VERIFY=sometimes
[[ ! -s $tmp/curl.log ]] && pass "downloads nothing then" || fail "downloads nothing then"

if ((failures > 0)); then
  echo "$failures check(s) failed" >&2
  exit 1
fi
echo "all checks passed"
