//! What the person asked `--cache` to keep: `--keep` and `OXICLEAN_KEEP`.
//!
//! `--cache` empties the cache directory one top-level entry at a time and spares
//! a few by name (see `clean::protected_cache_names`). This list adds to those,
//! and only adds: nothing in it makes `--cache` remove what it would have kept.
//! It also leaves out applications whose caches are elsewhere (see [`crate::apps`]),
//! by name or by a path into their directory.
//!
//! An entry is a name in the cache directory (`mozilla`) or a path
//! (`~/.cache/mozilla`, `/home/ann/.cache/mozilla/firefox`), and entries are
//! separated by `:`, as in `PATH`. A path keeps the whole top-level entry that it
//! lies in, as `HF_HOME` does, because that is the unit `--cache` removes. There
//! are no patterns.
//!
//! The list protects, so one that cannot be understood stops the run: passing it
//! over would remove what it was written to keep.

use std::path::{Component, Path, PathBuf};

use crate::utils;

/// The variable that holds the list.
pub(crate) const ENV: &str = "OXICLEAN_KEEP";

/// Where an entry was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    Flag,
    Env,
}

impl Origin {
    /// How a message names it.
    pub(crate) fn says(self) -> &'static str {
        match self {
            Origin::Flag => "--keep",
            Origin::Env => ENV,
        }
    }
}

/// One entry, as it was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) given: String,
    pub(crate) origin: Origin,
}

/// An entry that cannot be used, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    pub(crate) given: String,
    pub(crate) origin: Origin,
    pub(crate) why: &'static str,
}

/// What an entry comes to for one cache directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Held {
    /// The top-level entry of the cache directory that it names.
    Entry(String),
    /// A place inside a top-level entry. `--cache` keeps or removes a whole
    /// entry, so the whole entry is what is kept.
    Within(String),
    /// The cache directory itself.
    Everything,
    /// Somewhere else, so it names nothing in this directory.
    Outside,
}

impl Held {
    /// The top-level entry that is kept, if one is.
    pub(crate) fn entry(&self) -> Option<&str> {
        match self {
            Held::Entry(name) | Held::Within(name) => Some(name),
            Held::Everything | Held::Outside => None,
        }
    }
}

/// The entries of `--keep` and `OXICLEAN_KEEP`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct List {
    entries: Vec<Entry>,
    problems: Vec<Problem>,
}

impl List {
    /// The entries of every `--keep` and of the value of `OXICLEAN_KEEP`, in that
    /// order. An empty piece (a doubled or a trailing `:`) is nothing, as in
    /// `PATH`. What cannot be used is kept apart, as a [`Problem`].
    pub(crate) fn parse(flag: &[String], env: Option<&str>) -> List {
        let from_flag = flag
            .iter()
            .flat_map(|value| value.split(':'))
            .map(|piece| (piece, Origin::Flag));
        let from_env = env
            .into_iter()
            .flat_map(|value| value.split(':'))
            .map(|piece| (piece, Origin::Env));
        let mut list = List::default();
        for (given, origin) in from_flag.chain(from_env) {
            if given.is_empty() {
                continue;
            }
            let given = given.to_string();
            match unusable(&given) {
                None => list.entries.push(Entry { given, origin }),
                Some(why) => list.problems.push(Problem { given, origin, why }),
            }
        }
        list
    }

    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub(crate) fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// What stops a run, said once: the first entry that cannot be used.
    pub(crate) fn problem(&self) -> Option<String> {
        self.problems
            .first()
            .map(|p| format!("{}: '{}' {}", p.origin.says(), p.given, p.why))
    }

    /// What each entry comes to when the cache directory is any of `bases` (the
    /// path as it is named and, when that is other text, the real one) and `~` is
    /// `home`.
    pub(crate) fn held(&self, bases: &[&Path], home: Option<&Path>) -> Vec<(&Entry, Held)> {
        self.entries
            .iter()
            .map(|entry| (entry, entry.held(bases, home)))
            .collect()
    }
}

impl Entry {
    /// The entry with its `~` written out, or `None` when there is no home to
    /// write it with. A path through the link that `HOME` was is read as one
    /// through the directory it led to.
    fn path(&self, home: Option<&Path>) -> Option<PathBuf> {
        let given = self.given.as_str();
        if given == "~" || given.starts_with("~/") {
            Some(home?.join(given[1..].trim_start_matches('/')))
        } else {
            let path = PathBuf::from(given);
            Some(through_written_home(path, utils::written_home(), home))
        }
    }

    /// Whether this is the path of one of `dirs`, or of a directory above one.
    pub(crate) fn covers(&self, dirs: &[&Path], home: Option<&Path>) -> bool {
        self.path(home)
            .is_some_and(|path| path.is_absolute() && dirs.iter().any(|dir| dir.starts_with(&path)))
    }

    /// What this entry comes to (see [`List::held`]). A path is read as it is
    /// written: a link in it is not followed.
    pub(crate) fn held(&self, bases: &[&Path], home: Option<&Path>) -> Held {
        let Some(path) = self.path(home) else {
            return Held::Outside;
        };
        if path.is_absolute() {
            return bases
                .iter()
                .find_map(|base| inside(base, &path))
                .unwrap_or(Held::Outside);
        }
        // A name, or a path, from the cache directory.
        let mut names = path.components().filter_map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        });
        match (names.next(), names.next()) {
            (Some(name), None) => Held::Entry(name.to_string()),
            (Some(name), Some(_)) => Held::Within(name.to_string()),
            (None, _) => Held::Outside,
        }
    }
}

/// `path` with `written`, the name `HOME` had before it was followed, read as
/// `home`.
fn through_written_home(path: PathBuf, written: Option<&Path>, home: Option<&Path>) -> PathBuf {
    match (written, home) {
        (Some(written), Some(home)) => match path.strip_prefix(written) {
            Ok(rest) => home.join(rest),
            Err(_) => path,
        },
        _ => path,
    }
}

/// What `path` comes to inside `base`, or `None` when it is not inside.
fn inside(base: &Path, path: &Path) -> Option<Held> {
    let rest = path.strip_prefix(base).ok()?;
    let mut parts = rest.components();
    Some(match (parts.next(), parts.next()) {
        (None, _) => Held::Everything,
        (Some(first), None) => Held::Entry(first.as_os_str().to_str()?.to_string()),
        (Some(first), Some(_)) => Held::Within(first.as_os_str().to_str()?.to_string()),
    })
}

/// Why `entry` cannot be used, if it cannot.
fn unusable(entry: &str) -> Option<&'static str> {
    if entry.starts_with('~') && entry != "~" && !entry.starts_with("~/") {
        return Some("starts with ~ and a name, which is not understood: write the path out");
    }
    let path = Path::new(entry);
    if path.components().any(|part| part == Component::ParentDir) {
        return Some("has .. in it: name the entry in the cache directory, or give its full path");
    }
    let from_the_cache = !path.is_absolute() && !entry.starts_with('~');
    if from_the_cache
        && !path
            .components()
            .any(|part| matches!(part, Component::Normal(_)))
    {
        return Some("names no entry of the cache directory");
    }
    None
}

/// Where the first entry that is the cache directory itself was written, if
/// there is one. Keeping the whole cache leaves nothing to clean.
pub(crate) fn names_the_cache(held: &[(&Entry, Held)]) -> Option<Origin> {
    held.iter()
        .find(|(_, held)| *held == Held::Everything)
        .map(|(entry, _)| entry.origin)
}

/// The top-level names the entries hold that are not spared already, each once,
/// with where it was first written.
pub(crate) fn names_to_add(held: &[(&Entry, Held)], already: &[String]) -> Vec<(String, Origin)> {
    let mut added: Vec<(String, Origin)> = Vec::new();
    for (entry, held) in held {
        if let Some(name) = held.entry() {
            if !already.iter().any(|known| known == name)
                && !added.iter().any(|(known, _)| known == name)
            {
                added.push((name.to_string(), entry.origin));
            }
        }
    }
    added
}

/// The lines that say what was kept because of the list: one for each place it
/// was written, naming the entries that are there and were not spared anyway.
/// Nothing when the list changed nothing, so that a mistyped name does not look
/// like a result.
pub(crate) fn kept_lines(added: &[(String, Origin)], spared: &[String]) -> Vec<String> {
    [Origin::Flag, Origin::Env]
        .into_iter()
        .filter_map(|origin| {
            let names: Vec<&str> = added
                .iter()
                .filter(|(name, from)| *from == origin && spared.contains(name))
                .map(|(name, _)| name.as_str())
                .collect();
            (!names.is_empty())
                .then(|| format!("Kept because of {}: {}", origin.says(), names.join(", ")))
        })
        .collect()
}

pub(crate) fn say_kept(added: &[(String, Origin)], spared: &[String]) {
    for line in kept_lines(added, spared) {
        utils::skip(&line);
    }
}

#[cfg(test)]
mod tests;
