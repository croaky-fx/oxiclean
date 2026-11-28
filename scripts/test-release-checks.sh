#!/usr/bin/env bash
# Exercise scripts/release-notes.sh and scripts/check-release.sh on small made-up
# changelogs and repositories. Needs bash and git; touches nothing outside a
# temp directory.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
notes=$here/release-notes.sh
release_check=$here/check-release.sh
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
failures=0

pass() { echo "ok   - $1"; }
fail() {
  echo "FAIL - $1" >&2
  failures=$((failures + 1))
}

# refuses "what" "text it says" COMMAND...: the command must fail with status 1,
# print the text on stderr and nothing on stdout.
refuses() {
  local what=$1 why=$2 status=0
  shift 2
  "$@" >"$tmp/out" 2>"$tmp/err" || status=$?
  if ((status == 1)); then pass "refuses $what"; else
    fail "refuses $what (status $status)"
    cat "$tmp/out" "$tmp/err" >&2
  fi
  if grep -qF -- "$why" "$tmp/err"; then pass "says why: $what"; else
    fail "says why: $what (wanted '$why')"
    cat "$tmp/err" >&2
  fi
  [[ ! -s $tmp/out ]] && pass "writes no text for $what" || fail "writes no text for $what"
}

# prints "what" VERSION: the notes for VERSION out of $tmp/CHANGELOG.md are what
# $tmp/want holds, and pass their own check.
prints() {
  local what=$1 version=$2
  if "$notes" "$version" "$tmp/CHANGELOG.md" >"$tmp/got" 2>"$tmp/err" && diff -u "$tmp/want" "$tmp/got" >"$tmp/diff"; then
    pass "$what"
  else
    fail "$what"
    cat "$tmp/err" "$tmp/diff" >&2
  fi
  if "$notes" --check "$version" "$tmp/got" >/dev/null 2>&1; then pass "the text of '$what' passes its own check"; else
    fail "the text of '$what' passes its own check"
  fi
}

# ── the text made from a changelog ──
cat >"$tmp/CHANGELOG.md" <<'EOF'
# Changelog

## [Unreleased]

### Highlights
- Not released yet, so never shown.

## [1.10.0] - 2026-12-01

### Highlights
- **`--cache`** keeps the settings of JetBrains, Android Studio, vim and
  whisper.

- `install.sh` checks the release signature when `minisign` is installed.
- A link stays: [the guide](https://example.test/guide).

### Fixed
- Not a highlight.

## [1.9.1] - 2026-11-20

### Fixed
- Nothing to highlight in this one.

## [1.9.0] - 2026-11-05

### Security
- Not a highlight either.

### Highlights
- The updater only installs signed releases.

## [1.8.0] - 2026-08-27

### Fixed
- Not a highlight.

## [1.7.0] - 2026-08-09

### Highlights
- An older highlight.
EOF
# Trailing spaces on a bullet are not part of it.
sed -i 's|^- A link stays:.*|&   |' "$tmp/CHANGELOG.md"
cat >"$tmp/want" <<'EOF'
1.10.0
  - --cache keeps the settings of JetBrains, Android Studio, vim and
    whisper.
  - install.sh checks the release signature when minisign is installed.
  - A link stays: [the guide](https://example.test/guide).

1.9.0
  - The updater only installs signed releases.

1.7.0
  - An older highlight.
EOF
prints "makes the text for the newest release, with the Highlights of the earlier ones" 1.10.0
cat >"$tmp/want" <<'EOF'
1.9.0
  - The updater only installs signed releases.

1.7.0
  - An older highlight.
EOF
prints "starts at the release it is asked for" 1.9.0
cat >"$tmp/want" <<'EOF'
1.7.0
  - An older highlight.
EOF
prints "writes one release when no earlier one has Highlights" 1.7.0
if "$notes" 1.10.0 "$tmp/CHANGELOG.md" | grep -q 'Not released yet'; then fail "leaves [Unreleased] out"; else pass "leaves [Unreleased] out"; fi
refuses "a release whose section has no Highlights" "the 1.9.1 section of $tmp/CHANGELOG.md has no '### Highlights'" "$notes" 1.9.1 "$tmp/CHANGELOG.md"
refuses "a release the changelog does not have" "has no section '## [1.11.0] - YYYY-MM-DD'" "$notes" 1.11.0 "$tmp/CHANGELOG.md"

# The newest eight releases and no more.
{
  echo "# Changelog"
  for minor in 9 8 7 6 5 4 3 2 1 0; do
    printf '\n## [1.%s.0] - 2026-01-0%s\n\n### Highlights\n- Release 1.%s.\n' "$minor" "$minor" "$minor"
  done
} >"$tmp/CHANGELOG.md"
"$notes" 1.9.0 "$tmp/CHANGELOG.md" >"$tmp/got"
[[ $(grep -c '^1\.' "$tmp/got") -eq 8 ]] && pass "stops after eight releases" || fail "stops after eight releases"
[[ $(sed -n 1p "$tmp/got") == 1.9.0 && $(grep '^1\.' "$tmp/got" | tail -n 1) == 1.2.0 ]] && pass "keeps the newest eight" || fail "keeps the newest eight"
"$notes" --check 1.9.0 "$tmp/got" && pass "eight releases pass the check" || fail "eight releases pass the check"

# ── what a changelog must not do ──
changelog() {
  printf '# Changelog\n\n'
  cat
}
section() { printf '## [1.10.0] - 2026-12-01\n\n### Highlights\n'; }

{
  section
  echo '- One.'
} | changelog >"$tmp/CHANGELOG.md"
printf '1.10.0\n  - One.\n' >"$tmp/want"
prints "reads a changelog without a final blank line" 1.10.0
printf '# Changelog\n\n## [1.10.0] - 2026-12-01\n\n### Highlights\n- One.' >"$tmp/CHANGELOG.md"
prints "reads a changelog without a final newline" 1.10.0

{
  printf '## [1.10.0]\n\n### Highlights\n- One.\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "a section heading without a date" "has no section '## [1.10.0] - YYYY-MM-DD'" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

for date in tomorrow 2026-1-1 20261201 '2026-12-01 (hotfix)' ''; do
  {
    printf '## [1.10.0] - %s\n\n### Highlights\n- One.\n' "$date"
  } | changelog >"$tmp/CHANGELOG.md"
  refuses "the date '$date'" "has no section '## [1.10.0] - YYYY-MM-DD'" "$notes" 1.10.0 "$tmp/CHANGELOG.md"
done

for heading in '1.10' 'v1.10.0' '1.10.0-rc1' '01.10.0' '1.10.0.1' '1.10.01' '1.01.0' '1.10.1234567890' '1234567890.0.0'; do
  {
    printf '## [%s] - 2026-12-01\n\n### Highlights\n- One.\n' "$heading"
  } | changelog >"$tmp/CHANGELOG.md"
  refuses "a section for '$heading'" "is not a plain version" "$notes" 1.10.0 "$tmp/CHANGELOG.md"
done

{
  section
  echo '- One.'
  printf '\n## [1.10.0] - 2026-12-02\n\n### Highlights\n- Again.\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "two sections for one release" "has two sections for 1.10.0" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  printf '## [1.9.0] - 2026-11-05\n\n### Highlights\n- Old.\n\n'
  section
  echo '- New.'
} | changelog >"$tmp/CHANGELOG.md"
refuses "sections that are not newest first" "1.10.0 comes after 1.9.0" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  echo '- One.'
  printf '\n### Highlights\n- Two.\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "two Highlights in one section" "two Highlights in the 1.10.0 section" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  printf '\n### Fixed\n- Something.\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "empty Highlights" "the Highlights of 1.10.0 are empty" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  echo 'Some sentences instead of bullets.'
} | changelog >"$tmp/CHANGELOG.md"
refuses "text that is not a bullet" "neither a bullet" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  printf '  wrapped before any bullet\n- One.\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "a wrapped line with no bullet above it" "neither a bullet" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  printf -- '- One.\n  - nested\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "a bullet inside a bullet" "a bullet inside a bullet" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  printf -- '- One.\n\n#### A smaller heading\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "a heading among the bullets" "neither a bullet" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  printf -- '- ``\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "a bullet with nothing left in it" "an empty bullet" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  printf -- '- A tab\there.\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "a tab" "plain ASCII" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  printf -- '- Clears the screen: \033[2J\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "an escape sequence" "plain ASCII" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  printf -- '- One.\r\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "DOS line ends" "plain ASCII" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  printf -- '- Dash \xe2\x80\x94 and caf\xc3\xa9.\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "a typographic dash and an accented letter" "plain ASCII" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

{
  section
  printf -- '- A C1 control, U+009B: \xc2\x9b31m\n'
} | changelog >"$tmp/CHANGELOG.md"
refuses "a control character from the C1 range" "plain ASCII" "$notes" 1.10.0 "$tmp/CHANGELOG.md"

for count in 8 9; do
  {
    section
    for i in $(seq "$count"); do echo "- Bullet $i."; done
  } | changelog >"$tmp/CHANGELOG.md"
  if ((count == 8)); then
    if "$notes" 1.10.0 "$tmp/CHANGELOG.md" >/dev/null 2>&1; then pass "accepts eight bullets"; else fail "accepts eight bullets"; fi
  else
    refuses "$count bullets" "have 9 bullets; the most is 8" "$notes" 1.10.0 "$tmp/CHANGELOG.md"
  fi
done

{
  for minor in 9 8 7 6 5 4 3 2; do
    printf '## [1.%s.0] - 2026-01-01\n\n### Highlights\n' "$minor"
    for i in 1 2 3 4 5 6 7 8; do printf -- '- %s%s\n' "$(printf 'word %.0s' $(seq 50))" "$i"; done
    echo
  done
} | changelog >"$tmp/CHANGELOG.md"
refuses "more text than a client reads" "the most is 12288: shorten the Highlights" "$notes" 1.9.0 "$tmp/CHANGELOG.md"

refuses "a changelog that is not there" "not found" "$notes" 1.10.0 "$tmp/none.md"

# ── how it is called ──
for call in "" "--check" "--check 1.10.0" "--check 1.10.0 a b" "--maybe" "1.10.0 a b"; do
  status=0
  # shellcheck disable=SC2086
  "$notes" $call >/dev/null 2>&1 || status=$?
  ((status == 2)) && pass "usage error for '$call'" || fail "usage error for '$call' (status $status)"
done
status=0
"$notes" "" >/dev/null 2>&1 || status=$?
((status == 2)) && pass "usage error for an empty version" || fail "usage error for an empty version (status $status)"
refuses "an empty version for a check" "is not a plain version" "$notes" --check "" "$tmp/got"
for version in 1.10 v1.10.0 01.10.0 1.10.0.1 1.10.x 1.10.01 1.01.0 1.10.1234567890 1234567890.0.0; do
  refuses "the version '$version'" "is not a plain version" "$notes" "$version" "$tmp/CHANGELOG.md"
  refuses "the version '$version' for a check" "is not a plain version" "$notes" --check "$version" "$tmp/got"
done

# ── the finished text ──
good() { printf '1.10.0\n  - One.\n    wrapped.\n  - Two.\n\n1.9.0\n  - Three.\n'; }
good >"$tmp/text"
if "$notes" --check 1.10.0 "$tmp/text"; then pass "accepts a good text"; else fail "accepts a good text"; fi
refuses "a text for another release" "starts with 1.10.0, not with 1.11.0" "$notes" --check 1.11.0 "$tmp/text"
refuses "a text that is not there" "not found" "$notes" --check 1.10.0 "$tmp/none.txt"

bad() { # bad "what" "text it says" 'content with printf escapes'
  # shellcheck disable=SC2059
  printf "$3" >"$tmp/text"
  refuses "a text $1" "$2" "$notes" --check 1.10.0 "$tmp/text"
}
: >"$tmp/text"
refuses "a text that is empty" "is empty" "$notes" --check 1.10.0 "$tmp/text"
bad "with no final newline" "does not end with a newline" '1.10.0\n  - One.'
bad "with a blank line at the end" "ends with a blank line" '1.10.0\n  - One.\n\n'
bad "that starts with a blank line" "a blank line is only allowed between two releases" '\n1.10.0\n  - One.\n'
bad "with two blank lines in a row" "a blank line is only allowed between two releases" '1.10.0\n  - One.\n\n\n1.9.0\n  - Two.\n'
bad "with a blank line inside a release" "a bullet needs a release above it" '1.10.0\n  - One.\n\n  - Two.\n'
bad "with a tab" "plain ASCII" '1.10.0\n  - One\there.\n'
bad "with a dash and an accent" "plain ASCII" '1.10.0\n  - One \xe2\x80\x94 caf\xc3\xa9.\n'
bad "with a control character from the C1 range" "plain ASCII" '1.10.0\n  - One \xc2\x9b31m.\n'
bad "with a carriage return" "plain ASCII" '1.10.0\r\n  - One.\r\n'
bad "with an escape sequence" "plain ASCII" '1.10.0\n  - \033[2J\n'
bad "with a bullet that is not indented" "is not a version, a bullet" '1.10.0\n- One.\n'
bad "with text outside any bullet" "is not a version, a bullet" '1.10.0\n  - One.\nSome text.\n'
bad "with a version that has a v" "is not a version, a bullet" 'v1.10.0\n  - One.\n'
bad "with a wrapped line before any bullet" "a wrapped line needs a bullet above it" '1.10.0\n    wrapped\n  - One.\n'
bad "with a wrapped line after a blank line" "a wrapped line needs a bullet above it" '1.10.0\n  - One.\n\n    wrapped\n'
bad "with a bullet inside a bullet" "a bullet inside a bullet" '1.10.0\n  - One.\n    - Two.\n'
bad "with a release and no bullets" "should come after a blank line" '1.10.0\n1.9.0\n  - One.\n'
bad "with a last release and no bullets" "has a release without bullets" '1.10.0\n  - One.\n\n1.9.0\n'
bad "with a version twice" "1.10.0 is there twice" '1.10.0\n  - One.\n\n1.10.0\n  - Two.\n'
bad "with a release after a bullet and no blank line" "should come after a blank line" '1.10.0\n  - One.\n1.9.0\n  - Two.\n'
{
  for i in 1 2 3 4 5 6 7 8 9; do printf '  - Bullet %s.\n' "$i"; done
} >"$tmp/bullets"
{ echo 1.10.0; cat "$tmp/bullets"; } >"$tmp/text"
refuses "a text with nine bullets for one release" "more than 8 bullets" "$notes" --check 1.10.0 "$tmp/text"
{
  for minor in 9 8 7 6 5 4 3 2 1; do printf '1.%s.0\n  - One.\n\n' "$minor"; done
} | sed '$d' >"$tmp/text"
refuses "a text with nine releases" "more than 8 releases" "$notes" --check 1.9.0 "$tmp/text"
{ echo 1.10.0; for _ in $(seq 400); do echo '  - A bullet of some length, repeated until the text is too long.'; done; } >"$tmp/text"
refuses "a text that is too big" "and the most is 12288" "$notes" --check 1.10.0 "$tmp/text"

# ── the release guard ──
make_repo() {
  rm -rf "$tmp/repo"
  mkdir -p "$tmp/repo"
  cat >"$tmp/repo/Cargo.toml" <<'EOF'
[package]
name = "oxiclean"
rust-version = "1.85"
version = "9.9.9"
edition = "2021"

[dependencies]
serde = { version = "1" }
EOF
  cat >"$tmp/repo/Cargo.lock" <<'EOF'
# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "aho-corasick"
version = "1.1.3"

[[package]]
name = "oxiclean"
version = "9.9.9"
dependencies = [
 "serde",
]
EOF
  cat >"$tmp/repo/PKGBUILD" <<'EOF'
pkgname=oxiclean
_pkgver=0.0.1
pkgver=9.9.9
pkgrel=1
EOF
  cat >"$tmp/repo/CHANGELOG.md" <<'EOF'
# Changelog

## [Unreleased]

## [9.9.9] - 2026-12-01

### Highlights
- Something a user will notice.

### Fixed
- Details.

## [9.8.0] - 2026-11-01

### Fixed
- Older.
EOF
}
# guard TAG: the release check, looking at $tmp/repo.
guard() { RELEASE_ROOT=$tmp/repo "$release_check" "$@"; }
edit() { # edit FILE OLD NEW: replace the one place OLD is in FILE
  local text
  text=$(cat "$tmp/repo/$1")
  [[ $text == *"$2"* ]] || { echo "test bug: no '$2' in $1" >&2; exit 2; }
  printf '%s\n' "${text/"$2"/$3}" >"$tmp/repo/$1"
}

make_repo
if guard v9.9.9 >"$tmp/out" 2>&1; then pass "passes a release that is ready"; else
  fail "passes a release that is ready"
  cat "$tmp/out" >&2
fi
grep -q 'v9.9.9 is ready' "$tmp/out" && pass "says it is ready" || fail "says it is ready"

make_repo
edit Cargo.toml $'\nversion = "9.9.9"' $'\nversion = "9.9.8"'
refuses "a Cargo.toml with another version" "Cargo.toml has version '9.9.8', not 9.9.9" guard v9.9.9
make_repo
edit Cargo.toml '[dependencies]' $'[dependencies.serde]\nversion = "1"\n[unused]'
if guard v9.9.9 >/dev/null 2>&1; then pass "takes the version of the package, not of a dependency"; else fail "takes the version of the package, not of a dependency"; fi
make_repo
edit Cargo.lock 'name = "oxiclean"
version = "9.9.9"' 'name = "oxiclean"
version = "9.9.8"'
refuses "a Cargo.lock with another version" "Cargo.lock has oxiclean '9.9.8', not 9.9.9" guard v9.9.9
make_repo
edit Cargo.lock 'name = "oxiclean"' 'name = "oxiclean-other"'
refuses "a Cargo.lock without the package" "Cargo.lock has oxiclean 'none'" guard v9.9.9
make_repo
edit Cargo.lock 'version = "9.9.9"' 'source = "version = "9.9.9""'
refuses "a Cargo.lock whose line after the name is not the version" "Cargo.lock has oxiclean 'none'" guard v9.9.9
make_repo
edit PKGBUILD $'\npkgver=9.9.9' $'\npkgver=9.9.8'
refuses "a PKGBUILD with another version" "PKGBUILD has pkgver '9.9.8', not 9.9.9" guard v9.9.9
for quoted in 'pkgver="9.9.9"' "pkgver='9.9.9'"; do
  make_repo
  edit PKGBUILD $'\npkgver=9.9.9' $'\n'"$quoted"
  if guard v9.9.9 >/dev/null 2>&1; then pass "accepts $quoted"; else fail "accepts $quoted"; fi
done
make_repo
edit PKGBUILD $'\npkgver=9.9.9' $'\npkgver=9.9.99'
refuses "a pkgver that only starts like the version" "PKGBUILD has pkgver '9.9.99', not 9.9.9" guard v9.9.9
make_repo
rm "$tmp/repo/PKGBUILD"
refuses "a missing PKGBUILD" "PKGBUILD is missing" guard v9.9.9

make_repo
edit CHANGELOG.md '## [9.9.9] - 2026-12-01' '## [9.9.9]'
refuses "a changelog with no dated section" "CHANGELOG.md has no section '## [9.9.9] - YYYY-MM-DD'" guard v9.9.9
make_repo
edit CHANGELOG.md '### Highlights' '### Added'
refuses "a changelog with no Highlights" "the 9.9.9 section of CHANGELOG.md has no '### Highlights'" guard v9.9.9
make_repo
edit CHANGELOG.md '## [Unreleased]' $'## [Unreleased]\n\n### Fixed\n- Left over.'
refuses "entries left under [Unreleased]" "CHANGELOG.md still has entries under [Unreleased]" guard v9.9.9
make_repo
edit CHANGELOG.md $'## [Unreleased]\n' ''
if guard v9.9.9 >/dev/null 2>&1; then pass "accepts a changelog with no [Unreleased]"; else fail "accepts a changelog with no [Unreleased]"; fi

make_repo
edit Cargo.toml $'\nversion = "9.9.9"' $'\nversion = "1.0.0"'
edit PKGBUILD $'\npkgver=9.9.9' $'\npkgver=1.0.0'
edit CHANGELOG.md '### Highlights' '### Added'
guard v9.9.9 >"$tmp/out" 2>&1 || true
[[ $(grep -c '^  - ' "$tmp/out") -eq 3 ]] && pass "lists every problem, not only the first" || {
  fail "lists every problem, not only the first"
  cat "$tmp/out" >&2
}

# Tags: nothing already tagged may be higher.
make_repo
git -C "$tmp/repo" init -q
git -C "$tmp/repo" add -A
git -C "$tmp/repo" -c user.name=t -c user.email=t@example.test commit -q -m files
for tag in v9.8.0 v9.9.9 v9.9.9-rc1 v10.0.0-beta nightly v9; do git -C "$tmp/repo" tag "$tag"; done
if guard v9.9.9 >"$tmp/out" 2>&1; then pass "passes with older tags, its own tag and tags that are not versions"; else
  fail "passes with older tags, its own tag and tags that are not versions"
  cat "$tmp/out" >&2
fi
git -C "$tmp/repo" tag v9.10.0
refuses "a higher tag, 9.10.0 against 9.9.9" "the tag v9.10.0 is higher than v9.9.9" guard v9.9.9
git -C "$tmp/repo" tag -d v9.10.0 >/dev/null
git -C "$tmp/repo" tag v10.0.0
refuses "a higher tag, 10.0.0 against 9.9.9" "the tag v10.0.0 is higher than v9.9.9" guard v9.9.9

# ── how it is called ──
make_repo
for call in "" "9.9.9" "v9.9" "v9.9.9-rc1" "v09.9.9" "v9.9.9.1" "vv9.9.9"; do
  # shellcheck disable=SC2086
  refuses "the tag '$call'" "usage: " guard $call
done
refuses "two arguments" "usage: " guard v9.9.9 v9.9.9

if ((failures > 0)); then
  echo "$failures check(s) failed" >&2
  exit 1
fi
echo "all checks passed"
