#!/usr/bin/env bash
# What a release says is new: the text that goes out with it as WHATSNEW.txt.
# It is the `### Highlights` of the release's section in CHANGELOG.md, followed
# by those of the releases before it that have some, newest first. `oxiclean
# --update` shows the part that is newer than the version you run.
#
#   scripts/release-notes.sh X.Y.Z [CHANGELOG.md]   write the text to stdout
#   scripts/release-notes.sh --check X.Y.Z FILE     check a finished text
#
# A release cannot be built without its Highlights (scripts/check-release.sh,
# run by the Release workflow) and cannot be signed without the text
# (scripts/sign-release.sh). In the changelog they are plain bullets under
# `### Highlights`: at most eight, each a line starting `- `, a wrapped line
# indented by two spaces, in plain ASCII (no tabs, accents or typographic dashes:
# the text appears on any terminal, in any locale). Backticks and ** are dropped.
#
# The text, as `oxiclean --update` reads it: a line with a version, its bullets
# indented by two spaces (a wrapped line by four), and a blank line before the
# next version. At most eight releases, no more than 12 KiB.
#
#   1.10.0
#     - What a user will notice.
#     - Another thing, which is long enough to wrap onto
#       a second line.
#
#   1.9.1
#     - ...
set -euo pipefail
# Byte by byte, so that the limits and the checks mean the same everywhere.
export LC_ALL=C

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
max_releases=8
max_bullets=8
max_bytes=12288

ver_re='^(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})$'
heading_re='^## \[([^]]*)\] - ([0-9]{4}-[0-9]{2}-[0-9]{2})$'
bullet_re='^- (.+)$'
wrapped_re='^  ([^ ].*)$'
text_bullet_re='^  - .+$'
text_wrapped_re='^    [^ ].*$'

die() {
  echo "release-notes: $*" >&2
  exit 1
}

usage() {
  echo "usage: $0 X.Y.Z [CHANGELOG.md]" >&2
  echo "       $0 --check X.Y.Z FILE" >&2
  exit 2
}

# older A B: A is a lower version than B.
older() {
  [[ $1 != "$2" && $(printf '%s\n%s\n' "$1" "$2" | sort -V | sed -n 1p) == "$1" ]]
}

# tidy TEXT: TEXT as it goes into the notes, without markdown's code and bold marks.
tidy() {
  local s=$1
  s=${s//\`/}
  s=${s//\*\*/}
  s=${s%"${s##*[![:space:]]}"}
  printf '%s' "$s"
}

# render VERSION LINE...: one release: its version and its bullets.
render() {
  local version=$1 line text bullets=0 open=0
  shift
  printf '%s\n' "$version"
  for line in "$@"; do
    [[ -n ${line//[[:space:]]/} ]] || continue
    [[ $line != *[^[:print:]]* ]] ||
      die "the Highlights of $version hold a character other than plain ASCII text (a tab, an accented letter or a typographic dash, perhaps): '${line//[^[:print:]]/?}'"
    if [[ $line =~ $bullet_re ]]; then
      text=$(tidy "${BASH_REMATCH[1]}")
      [[ -n $text ]] || die "the Highlights of $version hold an empty bullet"
      bullets=$((bullets + 1))
      open=1
      printf '  - %s\n' "$text"
    elif ((open)) && [[ $line =~ $wrapped_re ]]; then
      text=$(tidy "${BASH_REMATCH[1]}")
      [[ $text != '- '* ]] || die "the Highlights of $version have a bullet inside a bullet: '$line'"
      printf '    %s\n' "$text"
    else
      die "the Highlights of $version hold a line that is neither a bullet ('- text') nor the rest of one (indented by two spaces): '$line'"
    fi
  done
  ((bullets >= 1)) || die "the Highlights of $version are empty"
  ((bullets <= max_bullets)) || die "the Highlights of $version have $bullets bullets; the most is $max_bullets"
}

generate() {
  local want=$1 changelog=$2
  [[ $want =~ $ver_re ]] || die "'$want' is not a plain version (X.Y.Z)"
  [[ -f $changelog ]] || die "$changelog not found"

  local line n=0 cur='' sub='' prev=''
  local -a order=()
  local -A seen=() has=() lights=()
  while IFS= read -r line || [[ -n $line ]]; do
    n=$((n + 1))
    case $line in
      '## '*)
        cur='' sub=''
        if [[ $line =~ $heading_re ]]; then
          cur=${BASH_REMATCH[1]}
          [[ $cur =~ $ver_re ]] || die "$changelog line $n: '$cur' is not a plain version (X.Y.Z)"
          [[ -z ${seen[$cur]:-} ]] || die "$changelog has two sections for $cur (lines ${seen[$cur]} and $n)"
          if [[ -n $prev ]] && ! older "$cur" "$prev"; then
            die "$changelog line $n: $cur comes after $prev, but the sections go newest first"
          fi
          seen[$cur]=$n
          order+=("$cur")
          prev=$cur
        fi
        ;;
      '### '*)
        sub=${line#'### '}
        if [[ -n $cur && $sub == Highlights ]]; then
          [[ -z ${has[$cur]:-} ]] || die "$changelog has two Highlights in the $cur section (line $n)"
          has[$cur]=$n
          lights[$cur]=''
        fi
        ;;
      *)
        if [[ -n $cur && $sub == Highlights ]]; then
          lights[$cur]+=$line$'\n'
        fi
        ;;
    esac
  done <"$changelog"

  [[ -n ${seen[$want]:-} ]] || die "$changelog has no section '## [$want] - YYYY-MM-DD'"
  [[ -n ${has[$want]:-} ]] ||
    die "the $want section of $changelog has no '### Highlights': a few short bullets on what a user will notice"

  local started=0 count=0 version out='' piece
  local -a lines
  for version in "${order[@]}"; do
    [[ $version != "$want" ]] || started=1
    ((started)) || continue
    [[ -n ${has[$version]:-} ]] || continue
    ((count < max_releases)) || break
    mapfile -t lines <<<"${lights[$version]}"
    piece=$(render "$version" "${lines[@]}")
    out+=${out:+$'\n\n'}$piece
    count=$((count + 1))
  done
  ((${#out} <= max_bytes)) || die "the text is ${#out} bytes and the most is $max_bytes: shorten the Highlights"
  printf '%s\n' "$out"
}

# check_text VERSION FILE: FILE is a finished text for the release VERSION.
check_text() {
  local want=$1 file=$2
  [[ $want =~ $ver_re ]] || die "'$want' is not a plain version (X.Y.Z)"
  [[ -f $file ]] || die "$file not found"
  local size
  size=$(wc -c <"$file")
  ((size > 0)) || die "$file is empty"
  ((size <= max_bytes)) || die "$file is $size bytes and the most is $max_bytes"
  [[ -z $(tail -c 1 "$file") ]] || die "$file does not end with a newline"
  # Plain ASCII text with newlines between its lines: nothing a terminal could act on.
  [[ $(tr -d '\n' <"$file" | tr -d '[:print:]' | wc -c) -eq 0 ]] ||
    die "$file holds a character other than plain ASCII text (a tab, a carriage return or an accented letter, perhaps)"

  local line n=0 releases=0 bullets=0 open=0 blank=0 versions=' '
  while IFS= read -r line; do
    n=$((n + 1))
    if [[ -z $line ]]; then
      ((releases > 0 && bullets > 0 && !blank)) ||
        die "$file line $n: a blank line is only allowed between two releases"
      blank=1
      open=0
    elif [[ $line =~ $ver_re ]]; then
      ((releases == 0 || blank)) || die "$file line $n: $line should come after a blank line"
      if ((releases == 0)); then
        [[ $line == "$want" ]] || die "$file starts with $line, not with $want"
      fi
      [[ $versions != *" $line "* ]] || die "$file line $n: $line is there twice"
      releases=$((releases + 1))
      ((releases <= max_releases)) || die "$file has more than $max_releases releases"
      versions+="$line "
      bullets=0
      open=0
      blank=0
    elif [[ $line =~ $text_bullet_re ]]; then
      ((releases > 0 && !blank)) || die "$file line $n: a bullet needs a release above it"
      bullets=$((bullets + 1))
      ((bullets <= max_bullets)) || die "$file line $n: more than $max_bullets bullets for one release"
      open=1
    elif [[ $line =~ $text_wrapped_re ]]; then
      ((open)) || die "$file line $n: a wrapped line needs a bullet above it"
      [[ $line != '    - '* ]] || die "$file line $n: a bullet inside a bullet"
    else
      die "$file line $n is not a version, a bullet ('  - text') or the rest of one (four spaces): '$line'"
    fi
  done <"$file"
  ((!blank)) || die "$file ends with a blank line"
  ((bullets > 0)) || die "$file has a release without bullets"
}

case ${1:-} in
  --check)
    (($# == 3)) || usage
    check_text "$2" "$3"
    ;;
  '' | -*) usage ;;
  *)
    (($# <= 2)) || usage
    generate "$1" "${2:-$root/CHANGELOG.md}"
    ;;
esac
