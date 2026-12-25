use std::path::Path;

use super::random_id;

const STATE_FILE: &str = "owner-id";

const SHORT: usize = 8;

/// Which worker made a container: one random id per data directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner(String);

impl Default for Owner {
    fn default() -> Self {
        Owner(random_id())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    owner: Option<String>,
}

impl Listed {
    /// Reads a line `docker ps` printed in [`list_format`].
    pub fn labelled(line: &str) -> Option<Self> {
        let (name, owner) = line.split_once('\t').unwrap_or((line, ""));
        let (name, owner) = (name.trim(), owner.trim());
        (!name.is_empty()).then(|| Listed { name: name.to_owned(), owner: Some(owner.to_owned()).filter(|owner| !owner.is_empty()) })
    }

    /// Reads the owner from a name that [`Owner::name`] gave.
    pub fn named(prefix: &str, name: &str) -> Self {
        let owner = name.strip_prefix(prefix).and_then(|rest| rest.split_once('-')).map(|(owner, _)| owner).filter(|owner| owner.len() == SHORT && is_id(owner));
        Listed { name: name.to_owned(), owner: owner.map(str::to_owned) }
    }
}

pub fn list_format(label: &str) -> String {
    format!("{{{{.Names}}}}\t{{{{.Label \"{label}.owner\"}}}}")
}

fn is_id(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

impl Owner {
    pub fn of(data_dir: &Path) -> Self {
        let file = data_dir.join(STATE_FILE);
        let saved = std::fs::read_to_string(&file).ok().map(|text| text.trim().to_owned()).filter(|id| id.len() > SHORT && is_id(id));
        if let Some(id) = saved {
            return Owner(id);
        }
        let owner = Owner::default();
        if let Err(error) = autopilot_worker_kit::private_file::write(&file, owner.0.as_bytes()) {
            crate::logfile::line(&format!("could not save this worker's owner id in {}: {error}; after a restart it will not recognise the desktops and services it starts now", file.display()));
        }
        owner
    }

    pub fn short(&self) -> &str {
        &self.0[..SHORT]
    }

    /// A name that says whose it is, for engines without labels.
    pub fn name(&self, prefix: &str, id: &str) -> String {
        let safe: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
        format!("{prefix}{}-{safe}", self.short())
    }

    /// The id in a name this owner gave.
    pub fn id_in<'a>(&self, prefix: &str, name: &'a str) -> Option<&'a str> {
        name.strip_prefix(prefix)?.strip_prefix(self.short())?.strip_prefix('-').filter(|id| !id.is_empty())
    }

    pub fn label(&self, label: &str) -> String {
        format!("{label}.owner={}", self.0)
    }

    pub fn own(&self, what: &str, listed: impl IntoIterator<Item = Listed>) -> Vec<String> {
        let mut own = Vec::new();
        let mut unowned = Vec::new();
        for Listed { name, owner } in listed {
            match owner {
                Some(owner) if owner == self.0 || owner == self.short() => own.push(name),
                Some(_) => {}
                None => unowned.push(name),
            }
        }
        if !unowned.is_empty() {
            crate::logfile::line(&format!("left {what} alone that an older worker made, since nothing says which worker owns them: {}", unowned.join(", ")));
        }
        own
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "autopilot-desktop-";

    #[test]
    fn a_data_directory_keeps_its_owner_and_shares_it_with_no_other() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let owner = Owner::of(a.path());
        assert_eq!(Owner::of(a.path()), owner);
        assert_ne!(Owner::of(b.path()), owner);
        std::fs::write(a.path().join(STATE_FILE), "").unwrap();
        let replaced = Owner::of(a.path());
        assert_ne!(replaced, owner, "an empty file names no owner");
        assert_eq!(Owner::of(a.path()), replaced);
    }

    #[test]
    fn a_name_says_which_worker_made_a_desktop() {
        let (mine, other) = (Owner::default(), Owner::default());
        let listed = [mine.name(PREFIX, "run_1"), other.name(PREFIX, "run_2"), "autopilot-desktop-run_1a2b".to_owned(), "autopilot-desktop-run_1-x".to_owned()];
        assert_eq!(mine.own("desktops", listed.iter().map(|name| Listed::named(PREFIX, name))), [listed[0].clone()]);
        assert_eq!(Listed::named(PREFIX, &listed[2]).owner, None);
        assert_eq!(Listed::named(PREFIX, &listed[3]).owner, None);
        assert_eq!(mine.id_in("vm-", &mine.name("vm-", "made_1a")), Some("made_1a"));
        assert_eq!(other.id_in("vm-", &mine.name("vm-", "made_1a")), None);
    }

    #[test]
    fn reads_the_owner_docker_lists() {
        let listed = |line| Listed::labelled(line).map(|listed| (listed.name, listed.owner));
        assert_eq!(listed("db\tabc123"), Some(("db".into(), Some("abc123".into()))));
        assert_eq!(listed("db\t"), Some(("db".into(), None)));
        assert_eq!(listed(""), None);
        assert_eq!(list_format("x"), "{{.Names}}\t{{.Label \"x.owner\"}}");
    }
}
