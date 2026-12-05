#!/usr/bin/env bash
# Builds the release binary twice, each time from a fresh copy of the committed
# source in a different directory, and fails unless the two files are identical. A
# build directory, a clock or a random value that ends up in the binary shows as a
# difference.
#
# This is one machine with one toolchain. Another Rust version or another C library
# gives other bytes, so it does not promise that anyone else can rebuild a release
# to the same file.
set -euo pipefail

cd "$(dirname "$0")/.."

target=$(rustc -vV | sed -n 's/^host: //p')
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

first=$work/one
second=$work/the-second-copy-is-in-a-longer-path

build() {
    mkdir -p "$1"
    git archive HEAD | tar -x -C "$1"
    (cd "$1" && cargo build --release --locked --quiet --target "$target")
}

build "$first"
build "$second"

a=$first/target/$target/release/oxiclean
b=$second/target/$target/release/oxiclean

if cmp -s "$a" "$b"; then
    echo "Both builds are the same file: $(sha256sum "$a" | cut -d' ' -f1)"
else
    echo "The two builds are not the same file:" >&2
    sha256sum "$a" "$b" >&2
    echo "$(cmp -l "$a" "$b" | wc -l) bytes differ" >&2
    exit 1
fi
