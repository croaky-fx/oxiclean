//! What a run is told to leave out: `--skip` and `OXICLEAN_SKIP`.
//!
//! A name is an operation of `--all` (`cache`, `packages`, ...) or a tool of
//! `--dev` (`npm`, `uv`, ...). The flag and the variable are added together, and
//! both only take something out of a run.
//!
//! On the command line a name that does not suit the run is a mistake, and the run
//! says so: `--skip uv` without `--dev` would do nothing, and whoever typed it
//! expects something. The variable is a setting for every run, so the names that do
//! not suit this one are passed over there. A name that no run knows is an error in
//! both, because passing it over would leave in the run what it was written to
//! leave out.

use crate::dev;

/// The variable that holds the list.
pub(crate) const ENV: &str = "OXICLEAN_SKIP";

/// What `--all` runs, and so what `--skip` can leave out of it. `--dev` and
/// `--trim` are not part of `--all`, so they are not here.
pub(crate) const OPERATIONS: [&str; 9] = [
    "cache",
    "packages",
    "orphans",
    "aur",
    "flatpak",
    "snap",
    "journal",
    "trash",
    "coredumps",
];

/// Where a name was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    Flag,
    Env,
}

impl Origin {
    /// How a message names it.
    pub(crate) fn says(self) -> &'static str {
        match self {
            Origin::Flag => "--skip",
            Origin::Env => ENV,
        }
    }
}

/// What a name is the name of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Operation,
    Tool,
}

impl Kind {
    /// The flag that a run needs for a name of this kind to mean something.
    fn needs(self) -> &'static str {
        match self {
            Kind::Operation => "--all",
            Kind::Tool => "--dev",
        }
    }

    /// Whether a run that is `--all` and/or `--dev` has something of this kind to
    /// leave out.
    fn suits(self, all: bool, dev: bool) -> bool {
        match self {
            Kind::Operation => all,
            Kind::Tool => dev,
        }
    }
}

/// What `name` is the name of, if it is the name of anything.
pub(crate) fn kind_of(name: &str) -> Option<Kind> {
    if OPERATIONS.contains(&name) {
        Some(Kind::Operation)
    } else if dev::is_tool(name) {
        Some(Kind::Tool)
    } else {
        None
    }
}

/// One name, and where it was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) origin: Origin,
}

/// The names of `--skip` and of `OXICLEAN_SKIP`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct List {
    entries: Vec<Entry>,
}

impl List {
    /// The names of every `--skip` and of the value of the variable, in that order.
    /// Names are separated by commas, and white space counts as a comma; an empty
    /// piece is no name.
    pub(crate) fn parse(flag: &[String], env: Option<&str>) -> List {
        let from_flag = flag.iter().map(|value| (value.as_str(), Origin::Flag));
        let from_env = env.into_iter().map(|value| (value, Origin::Env));
        let entries = from_flag
            .chain(from_env)
            .flat_map(|(value, origin)| {
                value
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|piece| !piece.is_empty())
                    .map(move |name| Entry {
                        name: name.to_string(),
                        origin,
                    })
            })
            .collect();
        List { entries }
    }

    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Whether `name` is on the list, however it was written.
    pub(crate) fn leaves_out(&self, name: &str) -> bool {
        self.entries.iter().any(|entry| entry.name == name)
    }

    /// The tools on the list, each once, in the order they were written.
    pub(crate) fn tools(&self) -> Vec<&str> {
        let mut tools: Vec<&str> = Vec::new();
        for entry in &self.entries {
            let name = entry.name.as_str();
            if kind_of(name) == Some(Kind::Tool) && !tools.contains(&name) {
                tools.push(name);
            }
        }
        tools
    }

    /// What the variable leaves out of a run that is `--all` and/or `--dev` and
    /// that the command line did not name: each name once, in the order it was
    /// written. These are the ones a person may have forgotten, so these are the
    /// ones a run says.
    pub(crate) fn left_out_by_the_variable(&self, all: bool, dev: bool) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        for entry in &self.entries {
            let name = entry.name.as_str();
            let suits = kind_of(name).is_some_and(|kind| kind.suits(all, dev));
            let named_by_flag = self
                .entries
                .iter()
                .any(|other| other.origin == Origin::Flag && other.name == name);
            if entry.origin == Origin::Env && suits && !named_by_flag && !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }
}

/// The names that can be written, for a message.
fn valid_names() -> String {
    format!(
        "For --all: {}; for --dev: {}",
        OPERATIONS.join(", "),
        dev::tool_names().collect::<Vec<_>>().join(", ")
    )
}

/// Whether every name on the list can be used in a run that is `--all` and/or
/// `--dev`, and what is wrong with the first that cannot.
///
/// A name that nothing is called is wrong wherever it was written. A name that is
/// known but does not suit this run is wrong on the command line, and nothing in
/// the variable.
pub(crate) fn check(list: &List, all: bool, dev: bool) -> Result<(), String> {
    for Entry { name, origin } in list.entries() {
        let Some(kind) = kind_of(name) else {
            return Err(format!(
                "{}: unknown name '{name}'. {}",
                origin.says(),
                valid_names()
            ));
        };
        if *origin == Origin::Flag && !kind.suits(all, dev) {
            return Err(format!(
                "--skip {name} only works together with {}",
                kind.needs()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
