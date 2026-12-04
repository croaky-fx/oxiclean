#!/bin/sh
# Builds oxiclean and runs its tests inside the container image of one
# distribution: as an ordinary user, then as root, each followed by a dry run
# that has to name the distribution. The "Distributions" job in CI runs it once
# per image, and the same command works on any machine with podman or docker:
#
#   scripts/test-in-container.sh docker.io/library/archlinux:latest "Arch Linux"
#
# It builds what is committed (git archive), so changes that are not committed
# are not in it. ENGINE=docker or ENGINE=podman picks the program; podman is
# used when it is installed.
set -eu

outside() {
  [ $# -eq 2 ] || { echo "usage: $0 IMAGE DISTRO_NAME" >&2; exit 2; }
  image=$1
  distro=$2
  here=$(cd "$(dirname "$0")" && pwd)
  cd "$here/.."
  if [ -z "${ENGINE:-}" ]; then
    if command -v podman >/dev/null 2>&1; then ENGINE=podman; else ENGINE=docker; fi
  fi
  tmp=$(mktemp -d)
  name=oxiclean-test-$$
  trap '"$ENGINE" rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$tmp"' EXIT
  git archive --format=tar -o "$tmp/src.tar" HEAD
  "$ENGINE" create --name "$name" -e DISTRO="$distro" "$image" \
    sh /in-container.sh --inside >/dev/null
  "$ENGINE" cp "$here/test-in-container.sh" "$name:/in-container.sh"
  "$ENGINE" cp "$tmp/src.tar" "$name:/src.tar"
  "$ENGINE" start -a "$name" || true
  code=$("$ENGINE" inspect --format '{{.State.ExitCode}}' "$name")
  exit "$code"
}

step() { printf '\n##### %s\n' "$*"; }

# Runs a command and shows what it said only when it fails.
quiet() {
  "$@" >/tmp/quiet.log 2>&1 </dev/null || { cat /tmp/quiet.log; return 1; }
}

inside() {
  rustup_args="-y --profile minimal --no-modify-path"
  step "packages"
  if command -v apt-get >/dev/null 2>&1; then
    export DEBIAN_FRONTEND=noninteractive
    quiet apt-get update
    quiet apt-get install -y --no-install-recommends build-essential curl ca-certificates
  elif command -v pacman >/dev/null 2>&1; then
    quiet pacman -Syu --noconfirm --needed base-devel curl
  elif command -v dnf >/dev/null 2>&1; then
    quiet dnf install -y gcc make curl tar util-linux findutils
  elif command -v zypper >/dev/null 2>&1; then
    quiet zypper --non-interactive install gcc make curl tar util-linux findutils
  elif command -v apk >/dev/null 2>&1; then
    quiet apk add --no-cache build-base curl tar
    rustup_args="$rustup_args --default-host $(uname -m)-unknown-linux-musl"
  else
    echo "this image has no package manager the script knows" >&2
    exit 2
  fi

  step "rust"
  export RUSTUP_HOME=/opt/rust/rustup CARGO_HOME=/opt/rust/cargo
  mkdir -p /opt/rust
  quiet sh -c "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- $rustup_args"
  chmod -R a+rX /opt/rust
  PATH="/opt/rust/cargo/bin:$PATH"
  export PATH
  rustc --version
  cargo --version

  step "an ordinary user and the source"
  if command -v useradd >/dev/null 2>&1; then
    useradd -m -s /bin/sh tester
  else
    adduser -D -s /bin/sh tester
  fi
  mkdir /work
  tar -x -C /work -f /src.tar
  chown -R tester /work

  step "tests and a dry run as an ordinary user"
  # DISTRO is not set here: the container was created with it.
  # shellcheck disable=SC2153
  su -s /bin/sh tester -c "env PATH='$PATH' RUSTUP_HOME=/opt/rust/rustup CARGO_HOME=/home/tester/.cargo CARGO_TERM_COLOR=never DISTRO='$DISTRO' sh /in-container.sh --pass tester"

  step "tests and a dry run as root"
  env RUSTUP_HOME=/opt/rust/rustup CARGO_HOME=/home/tester/.cargo CARGO_NET_OFFLINE=true CARGO_TERM_COLOR=never sh /in-container.sh --pass root

  step "done"
}

# One round: all the tests, then a dry run in a made-up home that has to say
# which distribution this is.
pass() {
  who=$1
  cd /work
  if cargo test --locked >"/tmp/test-$who.log" 2>&1; then
    grep '^test result' "/tmp/test-$who.log" || true
  else
    tail -n 150 "/tmp/test-$who.log"
    echo "cargo test failed as $who" >&2
    return 1
  fi
  home=$(mktemp -d)
  out=$(HOME="$home" XDG_CACHE_HOME="$home/.cache" target/debug/oxiclean --all --dry-run --json) || {
    echo "the dry run failed as $who:" >&2
    echo "$out" >&2
    return 1
  }
  echo "$out"
  case $out in
    *"\"distro\":\"$DISTRO\""*) ;;
    *)
      echo "the dry run as $who did not name $DISTRO" >&2
      return 1
      ;;
  esac
}

case "${1:-}" in
  --inside) inside ;;
  --pass) pass "$2" ;;
  *) outside "$@" ;;
esac
