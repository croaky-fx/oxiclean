# Security

## Reporting a vulnerability

Please report it privately and do not open a public issue. On the repository's
Security tab choose [Report a vulnerability](https://github.com/croaky-fx/oxiclean/security/advisories/new)
and say what you ran, on which distribution, what you expected and what happened.
A way to reproduce it helps most.

I read reports as soon as I can. Once a fixed version is out the report is
published together with the fix, and you are credited if you would like to be.

## Supported versions

Only the latest release. `oxiclean --update` installs it, and the AUR package
follows it.

## What counts

OxiClean deletes files and runs commands as root, so these are the reports that
matter most:

- a file removed that it promises to keep, or a removal outside the directory it
  checked (a link, a mount or a swapped directory in the way)
- a command run with privileges that somebody else could replace or steer, through
  `$PATH`, the environment or a directory that others can write to
- a release installed although its signature does not check out (`--update`, or
  `install.sh` with `minisign` present)
- terminal escape sequences or forged lines in what it prints

How each of these is guarded, and what is not covered, is in
[DETAILS.md](DETAILS.md#security). To check a release without running OxiClean, see
[Checking a release by hand](RELEASING.md#checking-a-release-by-hand).
