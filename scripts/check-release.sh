#!/usr/bin/env bash
# Is this checkout ready to be released as vX.Y.Z? Run it before tagging; the
# Release workflow runs it again on the tag, before anything is built.
#
#   scripts/check-release.sh vX.Y.Z
#
# It reads, and changes nothing:
#   - Cargo.toml and Cargo.lock hold version X.Y.Z (a client runs the binary
#     with --version and insists on exactly the signed version);
#   - PKGBUILD has pkgver=X.Y.Z;
#   - CHANGELOG.md has the section "## [X.Y.Z] - YYYY-MM-DD", with the Highlights
#     that `oxiclean --update` will show (scripts/release-notes.sh), and nothing
#     is left under [Unreleased];
#   - no tag of an earlier release is higher: clients never install an equal or
#     older version.
#
# Every problem it finds is listed, not only the first.
set -euo pipefail
export LC_ALL=C

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=${RELEASE_ROOT:-$(dirname "$here")}

die() {
  echo "check-release: $*" >&2
  exit 1
}

num='(0|[1-9][0-9]{0,8})'
tag=${1:-}
(($# == 1)) || die "usage: $0 vX.Y.Z"
[[ $tag =~ ^v$num\.$num\.$num$ ]] || die "usage: $0 vX.Y.Z   (a plain version tag)"
version=${tag#v}

problems=()
problem() { problems+=("$*"); }

# field FILE REGEX: what the first parenthesis of REGEX caught on any line of FILE.
field() {
  local line
  while IFS= read -r line; do
    if [[ $line =~ $2 ]]; then
      printf '%s' "${BASH_REMATCH[1]}"
      return 0
    fi
  done <"$1"
  return 1
}

# lock_version FILE: the version Cargo.lock gives the oxiclean package.
lock_version() {
  local line seen=0
  while IFS= read -r line; do
    if ((seen)); then
      if [[ $line =~ ^version\ =\ \"([^\"]*)\"$ ]]; then
        printf '%s' "${BASH_REMATCH[1]}"
        return 0
      fi
      return 1
    fi
    if [[ $line == 'name = "oxiclean"' ]]; then seen=1; fi
  done <"$1"
  return 1
}

# something_under_unreleased FILE: the [Unreleased] section holds more than blank lines.
something_under_unreleased() {
  local line in=0
  while IFS= read -r line || [[ -n $line ]]; do
    if [[ $line == '## '* ]]; then
      if [[ $line == '## [Unreleased]'* ]]; then in=1; else in=0; fi
    elif ((in)) && [[ -n ${line//[[:space:]]/} ]]; then
      return 0
    fi
  done <"$1"
  return 1
}

for file in Cargo.toml Cargo.lock PKGBUILD CHANGELOG.md; do
  [[ -f $root/$file ]] || problem "$file is missing"
done

if [[ -f $root/Cargo.toml ]]; then
  found=$(field "$root/Cargo.toml" '^version = "([^"]*)"$') || found=
  [[ $found == "$version" ]] || problem "Cargo.toml has version '${found:-none}', not $version"
fi
if [[ -f $root/Cargo.lock ]]; then
  found=$(lock_version "$root/Cargo.lock") || found=
  [[ $found == "$version" ]] ||
    problem "Cargo.lock has oxiclean '${found:-none}', not $version (cargo build brings it along)"
fi
if [[ -f $root/PKGBUILD ]]; then
  found=$(field "$root/PKGBUILD" '^pkgver=(.*)$') || found=
  found=${found//[\"\']/}
  [[ $found == "$version" ]] || problem "PKGBUILD has pkgver '${found:-none}', not $version"
fi
if [[ -f $root/CHANGELOG.md ]]; then
  if ! said=$(cd "$root" && "$here/release-notes.sh" "$version" CHANGELOG.md 2>&1 >/dev/null); then
    problem "${said#release-notes: }"
  fi
  if something_under_unreleased "$root/CHANGELOG.md"; then
    problem "CHANGELOG.md still has entries under [Unreleased]: they belong to the $version section"
  fi
fi

# Releases come in order: nothing already tagged may be higher.
if git -C "$root" rev-parse --git-dir >/dev/null 2>&1; then
  while IFS= read -r earlier; do
    [[ $earlier =~ ^v$num\.$num\.$num$ && $earlier != "$tag" ]] || continue
    if [[ $(printf '%s\n%s\n' "$earlier" "$tag" | sort -V | sed -n 2p) != "$tag" ]]; then
      problem "the tag $earlier is higher than $tag"
    fi
  done < <(git -C "$root" tag --list 'v*')
fi

if ((${#problems[@]} > 0)); then
  echo "check-release: $tag is not ready:" >&2
  printf '  - %s\n' "${problems[@]}" >&2
  exit 1
fi
echo "$tag is ready: Cargo.toml, Cargo.lock, PKGBUILD and CHANGELOG.md agree, and no tag is higher"
