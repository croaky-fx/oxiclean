// ═══════════════════════════════════════════════════
//  Self-update — `oxiclean --update`
// ═══════════════════════════════════════════════════
//
// Checks GitHub for a newer release, shows what is new in it, and (with
// consent) swaps the running binary for the new one.
//
// What gets downloaded is about to run — as root, when the binary lives in
// /usr/local/bin — so it is trusted only after a key we ship has vouched for
// it. Hard rules baked in here:
//
// * **Signed, not merely downloaded.** Each release carries `SHA256SUMS` and a
//   minisign signature of it. The signature is checked against the public key
//   embedded from `minisign.pub`; the checksum list then pins every asset to
//   exact bytes. TLS shows that we reached GitHub, not that the maintainer
//   published what we received.
// * **What is new is signed too.** The list also names `WHATSNEW.txt`, the text
//   shown before the prompt. It is fetched only after the list has passed and
//   must match its digest. The release notes GitHub shows are never printed.
// * **The signature names the release.** Its signed "trusted comment" must read
//   `oxiclean X.Y.Z`, equal the release being installed, and be newer than the
//   running binary, so a genuine old release replayed as "latest" is refused.
// * **Verify, then run.** Nothing downloaded is executed until the signature
//   and the checksum have passed. `--version` then confirms the build suits this
//   machine (libc flavour) and reports exactly the signed version.
// * **Nothing for anyone else to swap.** The download stays in memory. The files
//   we write are created exclusively (O_EXCL), in a private 0700 directory or
//   beside the target, and a privileged install receives its bytes on a pipe, so
//   root never reads a file an unprivileged process could have changed.
// * **Bounded.** https only; every request has a deadline and a size cap that
//   counts the bytes we actually keep, not only the bytes on the wire.
// * **Never self-update a package-manager install.** If pacman/dpkg owns the
//   binary, updating in place corrupts their file database and gets clobbered
//   on the next system upgrade. We detect this and point at the right command.
// * **Atomic replacement, ETXTBSY-safe.** You cannot open a *running*
//   executable for writing (Linux returns ETXTBSY), so `cp`/`install` would
//   fail. The only safe swap is `rename(2)` over the target — the new binary is
//   written to a temp file *in the same directory* and renamed into place.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use colored::Colorize;
use minisign_verify::{Error as SignatureError, PublicKey, Signature};
use ring::digest;
use serde::Deserialize;

use crate::detect::Privilege;
use crate::utils;

const REPO: &str = "croaky-fx/oxiclean";
const API_LATEST: &str = "https://api.github.com/repos/croaky-fx/oxiclean/releases/latest";

/// The public keys a release must be signed with: the repository's
/// `minisign.pub`, built into the binary. Several keys (the old and the new one
/// during a rotation) are just several `minisign.pub` files pasted together. With
/// no key at all the updater refuses to run, so a build never installs on faith.
const EMBEDDED_KEYS: &str = include_str!("../minisign.pub");

/// Names of the signed-release assets besides the binaries themselves: the
/// checksum list, its signature, and the text of what is new. The list names the
/// last one like a binary, so the one signature covers it.
const SUMS_NAME: &str = "SHA256SUMS";
const SIG_NAME: &str = "SHA256SUMS.minisig";
const NOTES_NAME: &str = "WHATSNEW.txt";

// A response larger than its cap is an error, never a truncated success. The
// caps are generous for what these files are (a release is a few MB), tight
// enough that nothing hostile can fill memory.
const MAX_API_BYTES: u64 = 1 << 20;
const MAX_SUMS_BYTES: u64 = 64 << 10;
const MAX_SIG_BYTES: u64 = 4 << 10;
const MAX_NOTES_BYTES: u64 = 16 << 10;
const MAX_BINARY_BYTES: u64 = 64 << 20;

/// Deadline for a whole request, DNS to last byte. A server that stalls or
/// trickles gets cut off instead of hanging the run forever.
const META_TIMEOUT: Duration = Duration::from_secs(30);
const BINARY_TIMEOUT: Duration = Duration::from_secs(300);
/// How long the downloaded binary gets to answer `--version`.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

// ── pure, testable helpers ──────────────────────────

/// Parse `1.4.2` or `v1.4.2` into `(major, minor, patch)`.
fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim().trim_start_matches('v');
    let mut it = s.split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next()?.parse().ok()?;
    let patch = it
        .next()
        .unwrap_or("0")
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    Some((major, minor, patch))
}

/// True only if `latest` is strictly newer than `current`.
fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => false,
    }
}

/// Map the compile-time target arch to a release-asset token, or `None` for
/// architectures we don't publish prebuilt binaries for.
fn asset_arch() -> Option<&'static str> {
    arch_token(std::env::consts::ARCH)
}

/// The release-asset token for the architecture called `arch`.
fn arch_token(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("x86_64"),
        "aarch64" => Some("aarch64"),
        _ => None,
    }
}

/// Detect libc by looking for the musl loader file — pure `std::fs`, no shell,
/// nothing non-POSIX. Defaults to `gnu` when no musl loader is present.
fn detect_libc() -> &'static str {
    libc_in(Path::new("/lib"))
}

/// `musl` when `dir` holds a musl loader, `gnu` when it holds none.
fn libc_in(dir: &Path) -> &'static str {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if let Some(name) = e.file_name().to_str() {
                if name.starts_with("libc.musl-") || name.starts_with("ld-musl-") {
                    return "musl";
                }
            }
        }
    }
    "gnu"
}

/// The first four bytes of every ELF file are `0x7F E L F`.
fn is_elf(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x7f, b'E', b'L', b'F'])
}

/// `MAJOR.MINOR.PATCH` and nothing else: three decimal numbers, no sign, no
/// leading zeros, no suffix. [`parse_version`] is lenient on purpose (it reads
/// our own compiled-in version); this is for text that came off the network and
/// is about to go into a URL and a comparison.
fn strict_version(s: &str) -> Option<String> {
    let parts: Vec<&str> = s.split('.').collect();
    let plain = parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 9
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
        });
    plain.then(|| s.to_string())
}

/// `v1.9.0` or `1.9.0` → `1.9.0`; anything else (a pre-release tag included)
/// is `None`.
fn release_version(tag: &str) -> Option<String> {
    strict_version(tag.strip_prefix('v').unwrap_or(tag))
}

/// The release a signature vouches for. Its trusted comment is exactly
/// `oxiclean X.Y.Z`; anything looser could be a signature made for something
/// else with the same key.
fn signed_version(trusted_comment: &str) -> Option<String> {
    strict_version(trusted_comment.strip_prefix("oxiclean ")?)
}

/// One line of text from the network, safe to print: tabs become spaces and
/// everything in [`utils::is_terminal_hazard`] disappears. An API answer, or a
/// text that is only ever printed, is free text; without this a hostile one could
/// repaint the screen or move the cursor over the prompt that asks for consent.
fn sanitize_line(line: &str) -> String {
    line.chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .filter(|c| !utils::is_terminal_hazard(*c))
        .collect()
}

/// Remote text squeezed into a short single-line fragment for an error message.
fn printable(s: &str) -> String {
    let clean = sanitize_line(s);
    if clean.chars().count() > 60 {
        format!("{}…", clean.chars().take(60).collect::<String>())
    } else {
        clean
    }
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// 64 lowercase hex digits → the 32 bytes of a SHA-256 digest.
fn hex_to_sha256(s: &str) -> Option<[u8; 32]> {
    let digits = s.as_bytes();
    if digits.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (byte, pair) in out.iter_mut().zip(digits.chunks(2)) {
        *byte = (hex_digit(pair[0])? << 4) | hex_digit(pair[1])?;
    }
    Some(out)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A file name the checksum list may carry: what a release asset is called.
/// No separators, so an entry can never point outside the download directory.
fn is_asset_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
}

/// One line of `sha256sum` output: 64 lowercase hex digits, then two spaces
/// (text mode) or a space and `*` (binary mode), then the file name.
fn parse_sums_line(line: &str) -> Option<([u8; 32], &str)> {
    let hash = hex_to_sha256(line.get(..64)?)?;
    let rest = line.get(64..)?;
    let name = rest
        .strip_prefix("  ")
        .or_else(|| rest.strip_prefix(" *"))?;
    is_asset_name(name).then_some((hash, name))
}

/// Why a release was not trusted. Each variant is a different way for the
/// signed material to fail, so the tests can insist on the *right* refusal.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    /// This build carries no public key to check anything against.
    NoKeys,
    /// The n-th (1-based) built-in key is not a valid minisign public key.
    BadKey(usize),
    /// The signature file is not a minisign signature at all.
    UnreadableSignature,
    /// No built-in key verifies the signature over the checksum list.
    BadSignature(&'static str),
    /// Validly signed, but the signed comment does not name a release.
    UnnamedRelease(String),
    /// Validly signed for one release while another is being offered.
    WrongRelease { signed: String, tag: String },
    /// Validly signed, but not newer than what is installed: a rollback.
    NotNewer { signed: String, current: String },
    /// The signed checksum list is not a well-formed `sha256sum` file.
    BadManifest(String),
    /// The signed checksum list has no entry for this platform's binary.
    NoAsset(String),
    /// The downloaded bytes are not the ones the signed list names.
    HashMismatch,
    /// The what's-new text is not the one the signed list names.
    NotesMismatch,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NoKeys => write!(
                f,
                "this build has no release-signing key, so it cannot check a download"
            ),
            Refusal::BadKey(n) => write!(
                f,
                "release-signing key #{n} built into this binary is malformed"
            ),
            Refusal::UnreadableSignature => {
                write!(f, "the release's signature file is not a minisign signature")
            }
            Refusal::BadSignature(why) => {
                write!(f, "the release is not signed by a trusted key ({why})")
            }
            Refusal::UnnamedRelease(comment) => write!(
                f,
                "the signature does not say which release it is for (signed comment: '{comment}')"
            ),
            Refusal::WrongRelease { signed, tag } => write!(
                f,
                "the signature is for {signed}, but the release on offer is {tag}"
            ),
            Refusal::NotNewer { signed, current } => write!(
                f,
                "the signed release {signed} is not newer than the installed {current} (refusing a rollback)"
            ),
            Refusal::BadManifest(why) => write!(f, "the signed checksum list is malformed ({why})"),
            Refusal::NoAsset(name) => {
                write!(f, "the signed checksum list has no entry for {name}")
            }
            Refusal::HashMismatch => {
                write!(f, "the download does not match its signed checksum")
            }
            Refusal::NotesMismatch => {
                write!(f, "{NOTES_NAME} does not match its signed checksum")
            }
        }
    }
}

/// The key lines of `minisign.pub` text: everything that is neither blank nor
/// an `untrusted comment:` line.
fn keys_in(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("untrusted comment:"))
        .collect()
}

/// A release that passed [`verify_release`]: the version the signature names,
/// the digest the signed list gives for this platform's binary, and the one it
/// gives for the what's-new text, if it names one.
#[derive(Debug)]
struct Verified {
    version: String,
    sha256: [u8; 32],
    notes: Option<[u8; 32]>,
}

/// Decide whether the checksum list `sums` and its signature `sig` may be
/// believed for a release tagged `tag_version`, and read this platform's digest
/// out of it. Everything the network handed us is untrusted until this returns
/// `Ok`, and nothing in `sums` is even parsed before the signature has passed.
///
/// In order: some key verifies the signature (prehashed minisign only); its
/// signed comment names a release; that release is the one being offered; it is
/// newer than `current`; and the list holds exactly one well-formed entry for
/// `asset`, and at most one for the what's-new text. The comment is covered by
/// minisign's global signature, so it cannot be edited without the key.
fn verify_release(
    keys: &[&str],
    current: &str,
    tag_version: &str,
    asset: &str,
    sums: &[u8],
    sig: &[u8],
) -> Result<Verified, Refusal> {
    if keys.is_empty() {
        return Err(Refusal::NoKeys);
    }
    let signature = std::str::from_utf8(sig)
        .ok()
        .and_then(|text| Signature::decode(text).ok())
        .ok_or(Refusal::UnreadableSignature)?;

    let mut why = "it was signed by a key this build does not trust";
    let mut verified = false;
    for (i, encoded) in keys.iter().enumerate() {
        let key = PublicKey::from_base64(encoded).map_err(|_| Refusal::BadKey(i + 1))?;
        match key.verify(sums, &signature, false) {
            Ok(()) => {
                verified = true;
                break;
            }
            // Somebody else's signature: nothing to learn, try the next key.
            Err(SignatureError::UnexpectedKeyId) => {}
            Err(SignatureError::UnexpectedAlgorithm | SignatureError::UnsupportedAlgorithm) => {
                why = "it is not a prehashed minisign signature (sign without -l)"
            }
            Err(_) => why = "the checksum list does not match its signature",
        }
    }
    if !verified {
        return Err(Refusal::BadSignature(why));
    }

    let comment = signature.trusted_comment();
    let signed =
        signed_version(comment).ok_or_else(|| Refusal::UnnamedRelease(printable(comment)))?;
    if signed != tag_version {
        return Err(Refusal::WrongRelease {
            signed,
            tag: tag_version.to_string(),
        });
    }
    if !is_newer(current, &signed) {
        return Err(Refusal::NotNewer {
            signed,
            current: current.to_string(),
        });
    }

    let manifest =
        std::str::from_utf8(sums).map_err(|_| Refusal::BadManifest("not text".to_string()))?;
    let entries = read_manifest(manifest)?;
    Ok(Verified {
        version: signed,
        sha256: *entries
            .get(asset)
            .ok_or_else(|| Refusal::NoAsset(asset.to_string()))?,
        notes: entries.get(NOTES_NAME).copied(),
    })
}

/// Every entry of `manifest`, by name. The whole list has to be well formed: a
/// malformed or duplicated line anywhere is a refusal, not something to skip
/// past.
fn read_manifest(manifest: &str) -> Result<HashMap<&str, [u8; 32]>, Refusal> {
    let mut entries = HashMap::new();
    for line in manifest.lines() {
        let (hash, name) = parse_sums_line(line).ok_or_else(|| {
            Refusal::BadManifest(format!("unrecognised line '{}'", printable(line)))
        })?;
        if entries.insert(name, hash).is_some() {
            return Err(Refusal::BadManifest(format!("'{name}' is listed twice")));
        }
    }
    Ok(entries)
}

/// Result of asking a package manager whether it owns a path.
enum Ownership {
    /// The package manager owns this file — do not self-update.
    Owned,
    /// The package manager is installed and cleanly reports it does not own it.
    NotOwned,
    /// The tool isn't installed at all — it simply can't own anything here.
    Absent,
    /// The tool is installed but the query errored (locked/corrupt DB,
    /// unexpected exit) — we genuinely can't tell, so fail closed.
    Errored,
}

/// Ask `tool` (with `args`) whether it owns `exe`. `pacman -Qo` and `dpkg -S`
/// both exit 0 when owned and exit 1 when they cleanly don't own the path.
/// An installed tool exiting some other way is `Errored` (fail closed); a tool
/// that isn't installed is `Absent` (it can't be managing this binary).
///
/// Resolved through a trusted system path rather than `$PATH`. This query is a
/// safety gate — a shadowed `pacman` that simply exits 1 would report
/// `NotOwned`, and we would then overwrite a package-manager-owned binary and
/// corrupt its database. A tool we cannot resolve to a trusted location is
/// `Absent`, matching "not installed".
fn query_owner(tool: &str, args: &[&str], exe: &Path) -> Ownership {
    let Some(tool_path) = utils::resolve_trusted(tool) else {
        return Ownership::Absent;
    };
    match Command::new(&tool_path)
        .args(args)
        .arg(exe)
        .env("PATH", utils::trusted_path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(s) if s.success() => Ownership::Owned,
        Ok(s) if s.code() == Some(1) => Ownership::NotOwned,
        _ => Ownership::Errored,
    }
}

/// If a system package manager owns `exe` — or is installed but its query
/// failed — return the command the user should run instead. `None` means every
/// package manager present cleanly disowned the binary, so self-update is safe.
pub(crate) fn managed_by(exe: &Path) -> Option<String> {
    // Each probe's ownership tool exits 0 when it owns the path and 1 when it
    // cleanly doesn't — the exact contract `query_owner` relies on. We include
    // pacman, dpkg, and rpm because those are the ecosystems oxiclean is (or
    // could realistically be) packaged for. apk and xbps are deliberately
    // *excluded*: their "not owned" exit codes aren't reliably 1 (so a clean
    // miss could be misread as Errored and needlessly block a legitimate
    // self-update), `xbps-query -o` is a pattern/regex search rather than an
    // exact-path lookup, and there is no oxiclean package for either distro to
    // guard against. Add them only once a real package exists and their exit
    // semantics are verified.
    let probes: &[(&str, &[&str], &str)] = &[
        (
            "pacman",
            &["-Qo"],
            "paru -Syu oxiclean   (or: sudo pacman -Syu)",
        ),
        (
            "dpkg",
            &["-S"],
            "sudo apt update && sudo apt install --only-upgrade oxiclean",
        ),
        ("rpm", &["-qf"], "sudo dnf upgrade oxiclean"),
    ];
    for (tool, args, cmd) in probes {
        match query_owner(tool, args, exe) {
            Ownership::Owned => return Some(cmd.to_string()),
            Ownership::Errored => {
                return Some(format!(
                    "your package manager ({tool} query failed — refusing to overwrite a possibly-managed binary)"
                ))
            }
            Ownership::NotOwned | Ownership::Absent => {}
        }
    }
    None
}

// ── networking ──────────────────────────────────────

fn user_agent() -> String {
    format!("oxiclean/{}", env!("CARGO_PKG_VERSION"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FetchError {
    /// The server answered 404.
    NotFound,
    /// Anything else: no route, timeout, TLS, another status, too large.
    Failed(String),
}

impl FetchError {
    fn describe(self) -> String {
        match self {
            FetchError::NotFound => "not found (404)".to_string(),
            FetchError::Failed(why) => why,
        }
    }
}

/// Where bytes come from. The real source is [`Http`]; the tests hand in canned
/// answers, so every decision below can be exercised without a network.
trait Fetch {
    /// GET `url`. The body must be at most `limit` bytes — counted after any
    /// decoding, so it is what we would hold in memory — and must arrive
    /// within `within`, or it is an error rather than a partial success.
    fn get(
        &self,
        url: &str,
        accept: &str,
        limit: u64,
        within: Duration,
    ) -> Result<Vec<u8>, FetchError>;
}

/// TLS for the updater: rustls with the `ring` provider, given to ureq here
/// instead of left to its default, which has been aws-lc since ureq 3.6.
///
/// rustls marks `ring::default_provider` deprecated because the ring provider
/// has no post-quantum key exchange. Nothing here needs one: what is fetched is
/// public, and what gets installed is checked against a signature and a hash.
fn tls_config() -> ureq::tls::TlsConfig {
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(std::sync::Arc::new(provider))
        .build()
}

struct Http {
    agent: ureq::Agent,
}

impl Http {
    /// The updater itself only ever talks https, so a redirect to plain http
    /// (a downgrade) fails too. The tests are the one caller that passes
    /// `false`, to reach a server on localhost.
    fn new(https_only: bool) -> Http {
        Http::build(https_only, true)
    }

    fn build(https_only: bool, use_env_proxy: bool) -> Http {
        let mut config = ureq::Agent::config_builder()
            .https_only(https_only)
            .max_redirects(5)
            .tls_config(tls_config())
            .user_agent(user_agent());
        if !use_env_proxy {
            config = config.proxy(None);
        }
        Http {
            agent: config.build().into(),
        }
    }
}

fn fetch_error(e: ureq::Error) -> FetchError {
    match e {
        ureq::Error::StatusCode(404) => FetchError::NotFound,
        other => FetchError::Failed(other.to_string()),
    }
}

/// A reader that refuses to read once `at` has passed. ureq cuts a transfer off
/// at its deadline only while it is waiting for bytes. When the deadline falls
/// between two reads, the time left is zero, ureq waits another second for the
/// next bytes instead, and a sender that keeps them coming is never stopped.
struct Deadline<R> {
    inner: R,
    at: Instant,
}

impl<R: Read> Read for Deadline<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if Instant::now() >= self.at {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out before the transfer finished",
            ));
        }
        self.inner.read(buf)
    }
}

impl Fetch for Http {
    fn get(
        &self,
        url: &str,
        accept: &str,
        limit: u64,
        within: Duration,
    ) -> Result<Vec<u8>, FetchError> {
        let deadline = Instant::now() + within;
        let mut response = self
            .agent
            .get(url)
            .header("Accept", accept)
            .config()
            .timeout_global(Some(within))
            .build()
            .call()
            .map_err(fetch_error)?;
        // ureq's own limit counts bytes on the wire, below any content decoder,
        // so on its own it would not stop a small compressed body from
        // inflating without bound. Taking from the decoded reader bounds what we
        // actually keep: at most `limit` bytes are accepted, one more is an error.
        let mut reader = Deadline {
            inner: response.body_mut().with_config().limit(limit + 1).reader(),
            at: deadline,
        };
        let mut body = Vec::new();
        reader
            .by_ref()
            .take(limit + 1)
            .read_to_end(&mut body)
            .map_err(|e| FetchError::Failed(e.to_string()))?;
        if body.len() as u64 > limit {
            return Err(FetchError::Failed(format!(
                "the response is larger than the {limit}-byte limit"
            )));
        }
        Ok(body)
    }
}

// ── checking a release ──────────────────────────────

/// Everything needed to install a release that has been fully vetted.
#[derive(Debug)]
struct Plan {
    version: String,
    asset: String,
    url: String,
    sha256: [u8; 32],
    /// What is new, as the signed list vouches for it. `None` for a release
    /// whose list names no such text.
    notes: Option<String>,
}

#[derive(Debug)]
enum Checked {
    UpToDate,
    Available(Plan),
}

#[derive(Debug, PartialEq, Eq)]
enum UpdateError {
    /// Could not reach or read GitHub.
    Fetch(String),
    /// The latest release carries a tag we cannot read as `X.Y.Z`.
    BadTag(String),
    /// The release has no checksum list or signature at all.
    Unsigned,
    /// The signed material did not pass.
    Refused(Refusal),
    /// The release has no binary for this platform.
    Missing(String),
    /// The bytes match their checksum but are not an executable.
    NotABinary,
    /// The signed list names the what's-new text, and the release has none.
    NotesMissing,
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::Fetch(why) => write!(f, "{why}"),
            UpdateError::BadTag(tag) => write!(
                f,
                "the latest release is tagged '{tag}', which is not a plain X.Y.Z version"
            ),
            UpdateError::Unsigned => write!(
                f,
                "the release has no signed checksum list ({SUMS_NAME} with {SIG_NAME}), so it cannot be trusted"
            ),
            UpdateError::Refused(why) => write!(f, "{why}"),
            UpdateError::Missing(asset) => write!(f, "the release has no {asset} binary"),
            UpdateError::NotABinary => write!(f, "the downloaded file is not a Linux binary"),
            UpdateError::NotesMissing => write!(
                f,
                "the signed checksum list names {NOTES_NAME}, but the release does not have it"
            ),
        }
    }
}

/// Ask GitHub for the latest release and, if it is newer than `current`,
/// fetch its checksum list and signature and vet them for `asset`.
///
/// The tag in the API answer is not trusted: it only decides what to *ask* for,
/// and the signature has to name the same release (see [`verify_release`]).
fn check(
    net: &dyn Fetch,
    keys: &[&str],
    current: &str,
    asset: &str,
    api: &str,
    download_base: &str,
) -> Result<Checked, UpdateError> {
    let answer = net
        .get(
            api,
            "application/vnd.github+json",
            MAX_API_BYTES,
            META_TIMEOUT,
        )
        .map_err(|e| UpdateError::Fetch(e.describe()))?;
    let release: Release = serde_json::from_slice(&answer)
        .map_err(|e| UpdateError::Fetch(format!("unexpected answer from GitHub: {e}")))?;
    let version = release_version(&release.tag_name)
        .ok_or_else(|| UpdateError::BadTag(printable(&release.tag_name)))?;
    if !is_newer(current, &version) {
        return Ok(Checked::UpToDate);
    }

    // The tag has just been checked to be digits and dots, so it is safe in a URL.
    let base = format!("{download_base}/{}", release.tag_name);
    let signed_part = |name: &str, limit: u64| {
        net.get(
            &format!("{base}/{name}"),
            "application/octet-stream",
            limit,
            META_TIMEOUT,
        )
        .map_err(|e| match e {
            FetchError::NotFound => UpdateError::Unsigned,
            FetchError::Failed(why) => UpdateError::Fetch(why),
        })
    };
    let sums = signed_part(SUMS_NAME, MAX_SUMS_BYTES)?;
    let sig = signed_part(SIG_NAME, MAX_SIG_BYTES)?;
    let verified = verify_release(keys, current, &version, asset, &sums, &sig)
        .map_err(UpdateError::Refused)?;
    let notes = match &verified.notes {
        Some(sha256) => Some(fetch_notes(net, &format!("{base}/{NOTES_NAME}"), sha256)?),
        None => None,
    };

    Ok(Checked::Available(Plan {
        version: verified.version,
        asset: asset.to_string(),
        url: format!("{base}/{asset}"),
        sha256: verified.sha256,
        notes,
    }))
}

/// The what's-new text a signed list names: fetched only now that the list has
/// passed, and held to the digest it gives. Whatever else it holds, it is only
/// ever printed.
fn fetch_notes(net: &dyn Fetch, url: &str, sha256: &[u8; 32]) -> Result<String, UpdateError> {
    let bytes = net
        .get(
            url,
            "application/octet-stream",
            MAX_NOTES_BYTES,
            META_TIMEOUT,
        )
        .map_err(|e| match e {
            FetchError::NotFound => UpdateError::NotesMissing,
            FetchError::Failed(why) => UpdateError::Fetch(why),
        })?;
    if digest::digest(&digest::SHA256, &bytes).as_ref() != sha256.as_slice() {
        return Err(UpdateError::Refused(Refusal::NotesMismatch));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The lines to show for a signed what's-new text: the releases newer than
/// `current` and no newer than `latest`, each a line with its version and the
/// lines under it, with a blank line between releases. The text is a line with
/// only a version, then what changed in it, newest release first (see
/// `scripts/release-notes.sh`). Anything before the first version is ignored,
/// and every line is cleaned for the terminal, though the text is signed.
fn whats_new(text: &str, current: &str, latest: &str) -> Vec<String> {
    let mut shown: Vec<String> = Vec::new();
    let mut showing = false;
    for line in text.lines().map(str::trim_end) {
        if let Some(version) = strict_version(line) {
            showing = is_newer(current, &version) && !is_newer(latest, &version);
            if showing {
                if !shown.is_empty() {
                    shown.push(String::new());
                }
                shown.push(version);
            }
        } else if showing && !line.is_empty() {
            shown.push(sanitize_line(line));
        }
    }
    shown
}

/// The lines of what's new that `plan` has for someone running `current`.
fn news_for(plan: &Plan, current: &str) -> Vec<String> {
    whats_new(plan.notes.as_deref().unwrap_or(""), current, &plan.version)
}

/// What is printed above the question when there is news: a heading, then the
/// lines, with a blank line before and after. Nothing when there is none.
fn news_block(news: &[String]) -> Vec<String> {
    if news.is_empty() {
        return Vec::new();
    }
    let mut block = vec![String::new(), format!("  {}", "What's new:".bold())];
    block.extend(news.iter().map(|line| {
        if line.is_empty() {
            String::new()
        } else {
            format!("  {line}")
        }
    }));
    block.push(String::new());
    block
}

/// Download the binary a vetted [`Plan`] names and hold it to the signed digest.
/// What comes back is in memory only, and is exactly the bytes that were signed.
fn acquire(net: &dyn Fetch, plan: &Plan) -> Result<Vec<u8>, UpdateError> {
    let bytes = net
        .get(
            &plan.url,
            "application/octet-stream",
            MAX_BINARY_BYTES,
            BINARY_TIMEOUT,
        )
        .map_err(|e| match e {
            FetchError::NotFound => UpdateError::Missing(plan.asset.clone()),
            FetchError::Failed(why) => UpdateError::Fetch(why),
        })?;
    if digest::digest(&digest::SHA256, &bytes).as_ref() != plan.sha256.as_slice() {
        return Err(UpdateError::Refused(Refusal::HashMismatch));
    }
    if !is_elf(&bytes) {
        return Err(UpdateError::NotABinary);
    }
    Ok(bytes)
}

// ── staging and install ─────────────────────────────

/// A name nobody else can have picked ahead of us: our pid and 64 random bits
/// (`RandomState` is seeded by the OS). Creation is exclusive anyway, so this
/// only keeps a squatter from making the run fail.
fn unique_name(prefix: &str) -> String {
    use std::hash::{BuildHasher, Hasher};
    let random = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    format!("{prefix}.{}.{random:016x}", std::process::id())
}

/// Create `path` holding `bytes`, owner-only, failing if anything — a file or a
/// symlink, dangling or not — is already there (`O_EXCL` never follows a link).
fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(path)?;
    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(e);
    }
    Ok(())
}

/// A fresh directory only we can enter, under the temp dir.
fn private_dir() -> io::Result<PathBuf> {
    let base = std::env::temp_dir();
    for _ in 0..16 {
        let dir = base.join(unique_name("oxiclean-update"));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not find an unused name for a private directory",
    ))
}

/// A file this process wrote to disk, deleted again on drop unless it was
/// moved into place.
struct Staged {
    path: PathBuf,
    /// The private directory made for it, if any.
    dir: Option<PathBuf>,
    keep: bool,
}

impl Staged {
    /// Write `bytes` next to the file they will replace, so that the final
    /// `rename(2)` stays on one filesystem and is atomic.
    fn beside(dir: &Path, bytes: &[u8]) -> io::Result<Staged> {
        let path = dir.join(format!(".{}", unique_name("oxiclean.new")));
        write_new(&path, bytes)?;
        Ok(Staged {
            path,
            dir: None,
            keep: false,
        })
    }

    /// Write `bytes` into a private directory, for a destination we cannot write
    /// to ourselves: there the file is only run once as a check, and root gets
    /// the bytes by another route.
    fn private(bytes: &[u8]) -> io::Result<Staged> {
        let dir = private_dir()?;
        let path = dir.join("oxiclean");
        if let Err(e) = write_new(&path, bytes) {
            let _ = fs::remove_dir(&dir);
            return Err(e);
        }
        Ok(Staged {
            path,
            dir: Some(dir),
            keep: false,
        })
    }

    /// Make it executable and `rename(2)` it over `target`.
    fn persist(mut self, target: &Path) -> io::Result<()> {
        fs::set_permissions(&self.path, fs::Permissions::from_mode(0o755))?;
        fs::rename(&self.path, target)?;
        self.keep = true;
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.path);
        }
        if let Some(dir) = &self.dir {
            let _ = fs::remove_dir(dir);
        }
    }
}

/// Run `binary args…` and require it to print exactly `expected`.
///
/// The child gets an empty environment but for the trusted `PATH`, no stdin,
/// and `within` to finish; past that it is killed. Only ever called on bytes
/// that already passed the signature and checksum.
fn self_check(
    binary: &Path,
    args: &[&str],
    expected: &str,
    within: Duration,
) -> Result<(), String> {
    let mut child = Command::new(binary)
        .args(args)
        .env_clear()
        .env("PATH", utils::trusted_path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| match e.kind() {
            io::ErrorKind::PermissionDenied => format!(
                "it could not be run ({e}); is its directory mounted noexec? Point TMPDIR at another one"
            ),
            _ => format!("it could not be run ({e})"),
        })?;
    // What it prints is read on a thread of its own. Waiting for the child to
    // exit and only then reading would let a descendant that outlives it, still
    // holding the pipe open, keep us here for as long as it likes.
    let Some(stdout) = child.stdout.take() else {
        return Err("its output could not be captured".to_string());
    };
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut answer = Vec::new();
        let _ = stdout.take(4096).read_to_end(&mut answer);
        let _ = send.send(answer);
    });
    let deadline = Instant::now() + within;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("it did not answer within {within:?}"));
            }
            Err(e) => return Err(format!("it could not be waited for ({e})")),
        }
    };
    if !status.success() {
        return Err(format!("it exited with {status}"));
    }
    // Once it has exited its output ends, unless something it started still
    // holds the pipe: that is not a version banner either.
    let Ok(answer) = receive.recv_timeout(Duration::from_secs(1)) else {
        return Err("its output did not end when it did".to_string());
    };
    let answer = String::from_utf8_lossy(&answer);
    let answer = answer.trim();
    if answer != expected {
        return Err(format!(
            "it reports '{}' instead of '{expected}'",
            printable(answer)
        ));
    }
    Ok(())
}

/// How a step of the install ends: `Err` holds what to tell the person.
type Outcome = Result<(), String>;

/// Replace `target` with `bytes`.
///
/// Where we may write beside the target, the bytes are staged there, passed
/// through `check`, and `rename`d into place: atomic, and what was checked is
/// what is installed. Where we may not, they are staged privately for `check`,
/// and `privileged` installs them. Either way the one thing `check` and the
/// installer see is the same in-memory buffer.
fn install(
    bytes: &[u8],
    target: &Path,
    check: &dyn Fn(&Path) -> Outcome,
    privileged: &dyn Fn(&[u8], &Path) -> Outcome,
) -> Outcome {
    let dir = target.parent().unwrap_or_else(|| Path::new("/"));
    match Staged::beside(dir, bytes) {
        Ok(staged) => {
            check(&staged.path)?;
            staged
                .persist(target)
                .map_err(|e| format!("could not replace {}: {e}", target.display()))
        }
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            let staged =
                Staged::private(bytes).map_err(|e| format!("could not stage the download: {e}"))?;
            check(&staged.path)?;
            privileged(bytes, target)
        }
        Err(e) => Err(format!("cannot write next to {}: {e}", target.display())),
    }
}

/// What root runs to install `$1`, handed its directory `$2` and the number of
/// bytes `$3` to expect, with the binary itself on stdin.
///
/// The paths arrive as positional parameters, never spliced into the script, so
/// no file name can become code. The temp file is made by `mktemp` (exclusive,
/// random, inside the target's own directory, which is not ours to write), and
/// the length check refuses a short read, so an interrupted transfer can never
/// be renamed into place as a truncated binary.
const PRIVILEGED_INSTALL: &str = r#"set -eu
umask 077
dst=$1
dir=$2
want=$3
tmp=$(mktemp "$dir/.oxiclean.new.XXXXXX")
trap 'rm -f "$tmp"' EXIT
cat > "$tmp"
got=$(wc -c < "$tmp" | tr -d ' ')
[ "$got" = "$want" ] || { echo "oxiclean-install: received $got of $want bytes" >&2; exit 1; }
chmod 755 "$tmp"
mv -f "$tmp" "$dst"
"#;

/// The arguments `sh` is run with to carry out [`PRIVILEGED_INSTALL`].
fn install_script_args<'a>(dst: &'a str, dir: &'a str, length: &'a str) -> [&'a str; 6] {
    [
        "-c",
        PRIVILEGED_INSTALL,
        "oxiclean-install",
        dst,
        dir,
        length,
    ]
}

/// Install `bytes` over `target` as root, through sudo or doas.
fn privileged_install(bytes: &[u8], target: &Path) -> Result<(), String> {
    let (Some(dst), Some(dir)) = (target.to_str(), target.parent().and_then(Path::to_str)) else {
        return Err("the install path is not valid UTF-8".to_string());
    };
    let privilege = crate::detect::find_privilege();
    if matches!(privilege, Privilege::None) {
        return Err(format!(
            "{dir} needs root and neither sudo nor doas is available"
        ));
    }
    let length = bytes.len().to_string();
    let args = install_script_args(dst, dir, &length);
    if utils::elevate_with_input(privilege, "sh", &args, bytes) {
        Ok(())
    } else {
        Err(format!(
            "{dir} is not writable by you, and installing there as root did not succeed"
        ))
    }
}

// ── entry point ─────────────────────────────────────

fn download_base() -> String {
    format!("https://github.com/{REPO}/releases/download")
}

/// A failure phrased for the person at the terminal. Trouble reaching GitHub
/// says what was being attempted; everything else is a decision not to proceed.
fn explain(e: &UpdateError, doing: &str) -> String {
    match e {
        UpdateError::Fetch(why) => format!("{doing} ({why})"),
        other => format!("not updating: {other}"),
    }
}

/// Run the `--update` flow. Returns a process exit code.
pub fn run(yes: bool, dry_run: bool) -> i32 {
    let current = env!("CARGO_PKG_VERSION");

    let exe = match std::env::current_exe().and_then(|p| p.canonicalize()) {
        Ok(p) => p,
        Err(e) => {
            utils::error(&format!("cannot locate own binary: {e}"));
            return 1;
        }
    };

    if let Some(cmd) = managed_by(&exe) {
        utils::section("Update");
        utils::info(&format!(
            "Installed by a package manager ({})",
            exe.display()
        ));
        utils::info(&format!("Update it with:  {}", cmd.bold()));
        return 0;
    }

    utils::section("Update");
    let keys = keys_in(EMBEDDED_KEYS);
    if keys.is_empty() {
        utils::error(&format!("not updating: {}", Refusal::NoKeys));
        utils::info(&format!(
            "Install the latest release by hand from https://github.com/{REPO}/releases, or build from source"
        ));
        return 1;
    }
    let Some(arch) = asset_arch() else {
        utils::error(&format!(
            "no prebuilt binary for {} — build from source: cargo install --git https://github.com/{REPO}",
            std::env::consts::ARCH
        ));
        return 1;
    };
    let asset = format!("oxiclean-{arch}-linux-{}", detect_libc());

    let net = Http::new(true);
    let plan = match check(&net, &keys, current, &asset, API_LATEST, &download_base()) {
        Ok(Checked::UpToDate) => {
            utils::success(&format!("You're on the latest version ({current})"));
            return 0;
        }
        Ok(Checked::Available(plan)) => plan,
        Err(e) => {
            utils::error(&explain(&e, "couldn't check for updates"));
            return 1;
        }
    };
    utils::success("Release signature verified");

    utils::plain(&format!(
        "  {} {} {} {}",
        "Update available:".bold(),
        current.yellow(),
        "→".dimmed(),
        plan.version.green().bold()
    ));
    if !utils::is_quiet() {
        for line in news_block(&news_for(&plan, current)) {
            utils::plain(&line);
        }
    }

    if dry_run {
        utils::info(&format!("[DRY RUN] Would upgrade to {}", plan.version));
        return 0;
    }

    if !yes && !utils::confirm(&format!("Upgrade to {}? [y/N]:", plan.version)) {
        utils::info("Update cancelled");
        return 0;
    }

    utils::info(&format!("Downloading {}...", plan.asset));
    let bytes = match acquire(&net, &plan) {
        Ok(bytes) => bytes,
        Err(e) => {
            utils::error(&explain(&e, "download failed"));
            return 1;
        }
    };
    utils::success(&format!(
        "Checksum matches the signed list ({}…)",
        &to_hex(&plan.sha256)[..12]
    ));

    let expected = format!("oxiclean {}", plan.version);
    let self_check_it = |path: &Path| {
        self_check(path, &["--version"], &expected, CHECK_TIMEOUT)
            .map_err(|why| {
                format!("the downloaded binary failed its self-check: {why} — libc mismatch?")
            })
            .map(|()| utils::success(&format!("Self-check passed ({expected})")))
    };
    utils::info(&format!("Installing to {}...", exe.display()));
    if let Err(e) = install(&bytes, &exe, &self_check_it, &privileged_install) {
        utils::error(&format!("install failed ({e})"));
        return 1;
    }

    utils::success(&format!("Updated {current} → {}", plan.version));
    0
}

#[cfg(test)]
mod tests;
