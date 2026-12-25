#!/bin/sh
set -eu

REPO="croaky-fx/oxiclean"
BIN="oxiclean"
DEST="/usr/local/bin"
BASE="https://github.com/${REPO}/releases/latest/download"

# The keys releases are signed with: the key lines of minisign.pub, separated by
# spaces. A test keeps this equal to that file.
KEYS="RWSeOcQOy+/jT6SAjAAdR/gECpafN/bN5Pbq7t/gVhm1kY0HbtusYi4i"

RED=''
GRN=''
YLW=''
BLD=''
RST=''
if [ -t 1 ]; then
	RED="$(printf '\033[31m')"
	GRN="$(printf '\033[32m')"
	YLW="$(printf '\033[33m')"
	BLD="$(printf '\033[1m')"
	RST="$(printf '\033[0m')"
fi

info() { printf '%s==>%s %s\n' "$BLD" "$RST" "$1"; }
ok() { printf '  %s✔%s %s\n' "$GRN" "$RST" "$1"; }
warn() { printf '  %s!%s %s\n' "$YLW" "$RST" "$1" >&2; }
die() {
	printf '  %serror:%s %s\n' "$RED" "$RST" "$1" >&2
	exit 1
}

need() {
	command -v "$1" >/dev/null 2>&1
}

# What root runs to install the binary it is given on stdin into the directory
# $1 as $2. It is written where only root can write and checked there against
# $3, since the download could be swapped while sudo asks for a password.
AS_ROOT='set -eu
PATH=/usr/sbin:/usr/bin:/sbin:/bin:$PATH
umask 022
mkdir -p "$1"
new=$(mktemp "$1/.$2.new.XXXXXX")
trap "rm -f \"\$new\"" EXIT
cat >"$new"
got=$(sha256sum "$new")
[ "${got%% *}" = "$3" ] || { echo "the download changed after it was checked. Nothing was installed" >&2; exit 1; }
chmod 755 "$new"
mv -f "$new" "$1/$2"'

detect_arch() {
	arch="$(uname -m)"
	case "$arch" in
	x86_64 | amd64) echo "x86_64" ;;
	aarch64 | arm64) echo "aarch64" ;;
	*) die "unsupported architecture: $arch (prebuilt binaries are x86_64 and aarch64 only — build from source with: cargo install --git https://github.com/${REPO})" ;;
	esac
}

detect_libc() {
	if [ -n "${OXICLEAN_LIBC:-}" ]; then
		echo "$OXICLEAN_LIBC"
		return
	fi
	for f in /lib/libc.musl-*.so.1 /lib/ld-musl-*.so.1; do
		if [ -e "$f" ]; then
			echo "musl"
			return
		fi
	done
	if need ldd && ldd /usr/bin/env 2>&1 | grep -qi musl; then
		echo "musl"
		return
	fi
	if need getconf && getconf GNU_LIBC_VERSION >/dev/null 2>&1; then
		echo "gnu"
		return
	fi
	if need ldd && ldd --version 2>&1 | grep -qi 'gnu\|glibc'; then
		echo "gnu"
		return
	fi
	echo "gnu"
}

fetch() {
	url="$1"
	out="$2"
	if need curl; then
		# https only, redirects included: GitHub hands the download on to another
		# host, and a hop to plain http is refused, not followed. TLS 1.2 or newer.
		curl --proto '=https' --tlsv1.2 -fsSL "$url" -o "$out"
	elif need wget; then
		# wget cannot be told to refuse a redirect to plain http: --https-only
		# only applies to recursive downloads. Hence curl is tried first.
		wget -qO "$out" "$url"
	else
		die "need curl or wget to download"
	fi
}

is_elf() {
	head -c 4 "$1" 2>/dev/null | grep -q "$(printf '\177ELF')"
}

# Download the signed checksum list of the latest release into $1 and check its
# signature. Sets signed_version (what the signature says it is, "oxiclean
# X.Y.Z") and signed_sha (the checksum it gives for the asset $2), or stops.
check_signature() {
	dir="$1"
	asset="$2"

	[ -n "$KEYS" ] || die "this script carries no release key, so it cannot check a download"
	need sha256sum || die "'sha256sum' not found (coreutils), which is needed to check the download"

	if ! fetch "${BASE}/SHA256SUMS" "$dir/SHA256SUMS" || ! fetch "${BASE}/SHA256SUMS.minisig" "$dir/SHA256SUMS.minisig"; then
		die "could not download the signed checksum list — this release may not be signed, or the connection failed. Nothing was installed"
	fi

	# Any of the keys may have signed it. -H: prehashed signatures only.
	signed=""
	said=""
	for key in $KEYS; do
		if said="$(minisign -V -H -P "$key" -m "$dir/SHA256SUMS" -x "$dir/SHA256SUMS.minisig" 2>&1)"; then
			signed="yes"
			break
		fi
	done
	[ -n "$signed" ] || die "the checksum list is not signed by the OxiClean release key (minisign: $(printf '%s' "$said" | tr '\n' ' ')). Nothing was installed"

	# What the signature itself says, shown only when it is what a release says.
	signed_version="$(printf '%s\n' "$said" | sed -n 's/^Trusted comment: //p')"
	printf '%s\n' "$signed_version" | grep -Eq '^oxiclean [0-9]+\.[0-9]+\.[0-9]+$' ||
		die "the signature does not name an oxiclean version, so it is not a release signature. Nothing was installed"

	# The list is trusted from here on, for the one line this is about.
	line="^[0-9a-f]{64}  ${asset}\$"
	count="$(grep -Ec "$line" "$dir/SHA256SUMS" || true)"
	[ "$count" = 1 ] || die "the signed list has $count entries for $asset, not one. Nothing was installed"
	signed_sha="$(grep -E "$line" "$dir/SHA256SUMS" | cut -c1-64)"
}

main() {
	[ "$(uname -s)" = "Linux" ] || die "OxiClean only runs on Linux"
	need install || die "'install' command not found (coreutils)"
	need uname || die "'uname' not found"

	# OXICLEAN_VERIFY=require: install nothing that could not be checked.
	case "${OXICLEAN_VERIFY:-}" in
	"" | require) ;;
	*) die "OXICLEAN_VERIFY must be 'require' or unset, not '${OXICLEAN_VERIFY}'" ;;
	esac
	if need minisign; then
		verify=yes
	elif [ "${OXICLEAN_VERIFY:-}" = "require" ]; then
		die "minisign is not installed, and OXICLEAN_VERIFY=require asks for the signature to be checked. Install minisign from your package manager and run this again"
	else
		verify=no
		warn "minisign is not installed, so the download will not be checked against the release signature."
		warn "Install it and run this again to have it checked, or set OXICLEAN_VERIFY=require to refuse an unchecked install."
	fi

	arch="$(detect_arch)"
	libc="$(detect_libc)"
	info "Detected: ${BLD}${arch}${RST} / ${BLD}${libc}${RST}"

	asset="${BIN}-${arch}-linux-${libc}"

	tmp="$(mktemp -d "${TMPDIR:-/tmp}/oxiclean.XXXXXX")"
	trap 'rm -rf "$tmp"' EXIT INT TERM
	bin="$tmp/$BIN"

	if [ "$verify" = yes ]; then
		info "Checking the signature of the latest release..."
		check_signature "$tmp" "$asset"
		ok "Signed as ${signed_version}"
	fi

	info "Downloading latest release ($asset)..."
	fetch "${BASE}/${asset}" "$bin" || die "download failed — check your connection or the release exists at github.com/${REPO}/releases/latest"
	[ -s "$bin" ] || die "downloaded file is empty"
	is_elf "$bin" || die "downloaded file is not a valid Linux binary (got HTML or a partial download?)"
	# What is checked here is what root is to find in what it installs.
	sum=""
	if need sha256sum; then sum="$(sha256sum "$bin" | cut -d ' ' -f 1)"; fi
	if [ "$verify" = yes ]; then
		[ "$sum" = "$signed_sha" ] ||
			die "the download does not match the signed checksum. If a release was published a moment ago, run this again; if not, something is wrong. Nothing was installed"
		ok "Downloaded $(wc -c <"$bin" | tr -d ' ') bytes, matching the signed checksum"
	else
		ok "Downloaded $(wc -c <"$bin" | tr -d ' ') bytes"
	fi

	# Run only now: what was signed is what is run.
	chmod +x "$bin"
	got_ver="$("$bin" --version 2>/dev/null || true)"
	[ -n "$got_ver" ] || die "downloaded binary did not run — libc mismatch? try: OXICLEAN_LIBC=musl sh install.sh"
	if [ "$verify" = yes ] && [ "$got_ver" != "$signed_version" ]; then
		die "the binary says '${got_ver}', but the release is signed as '${signed_version}'. Nothing was installed"
	fi

	info "Installing to ${BLD}${DEST}/${BIN}${RST}..."
	if [ -w "$DEST" ]; then
		install -Dm755 "$bin" "$DEST/$BIN"
	else
		warn "$DEST needs root — you'll be prompted for your password"
		if need sudo; then
			root=sudo
		elif need doas; then
			root=doas
		else
			die "no sudo or doas found, and $DEST is not writable"
		fi
		[ -n "$sum" ] || die "'sha256sum' not found (coreutils), which is needed to install as root"
		"$root" /bin/sh -c "$AS_ROOT" sh "$DEST" "$BIN" "$sum" <"$bin"
	fi

	if [ -x "$DEST/$BIN" ]; then
		ok "Installed ${BLD}${got_ver}${RST}"
		[ "$verify" = yes ] || warn "The signature was not checked."
		case ":$PATH:" in
		*":$DEST:"*) : ;;
		*) warn "$DEST is not in your PATH — add it to your shell profile" ;;
		esac
		printf '\n  Run %soxiclean --help%s to get started.\n\n' "$BLD" "$RST"
	else
		die "installation failed — $DEST/$BIN not found after install"
	fi
}

main "$@"
