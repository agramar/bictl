//! Parser for `spec/help.txt`, the texts that `--help` shows.
//!
//! They are the only source of descriptions: the text of the reference is not licensed for redistribution, so nothing
//! here or in [`crate::emit`] copies sentences out of it.

use crate::Result;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
};

const SINCE: &str = "@since";

#[derive(Default)]
struct Section {
    summary: String,
    /// The text of a name and whether any command uses it.
    texts: BTreeMap<String, (String, Cell<bool>)>,
}

/// Sections by header: `*`, `GROUP` or `GROUP COMMAND`.
pub struct Help(BTreeMap<String, Section>);

impl Help {
    pub fn parse(source: &str) -> Result<Self> {
        let mut sections: BTreeMap<String, Section> = BTreeMap::new();
        let mut current = String::new();
        for (n, line) in source.lines().enumerate() {
            let err = |m: &str| format!("spec/help.txt:{}: {m}: {line}", n + 1);
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(entry) = line.strip_prefix("  ") {
                let (name, text) = entry.split_once(": ").ok_or_else(|| err("expected NAME: TEXT"))?;
                let section = sections.get_mut(&current).ok_or_else(|| err("text outside a section"))?;
                if section.texts.insert(name.into(), (text.trim().into(), Cell::new(false))).is_some() {
                    return Err(err("duplicate text").into());
                }
                continue;
            }
            let (name, summary) =
                line.strip_prefix('[').and_then(|l| l.split_once(']')).ok_or_else(|| err("expected [SECTION]"))?;
            if name.contains(' ') == summary.trim().is_empty() {
                return Err(err("commands need a summary, other sections have none").into());
            }
            current = name.into();
            let section = Section { summary: summary.trim().into(), ..Section::default() };
            if sections.insert(current.clone(), section).is_some() {
                return Err(err("duplicate section").into());
            }
        }
        Ok(Help(sections))
    }

    pub fn summary(&self, group: &str, command: &str) -> Option<&str> {
        self.0.get(&format!("{group} {command}")).map(|s| s.summary.as_str())
    }

    /// The most specific text for a name; empty if there is none.
    pub fn text(&self, group: &str, command: &str, name: &str) -> &str {
        [&format!("{group} {command}"), group, "*"].into_iter().find_map(|s| self.own(s, name)).unwrap_or_default()
    }

    /// The version note of a command, where the one from the reference does not fit.
    pub fn since(&self, group: &str, command: &str) -> Option<&str> {
        self.own(&format!("{group} {command}"), SINCE)
    }

    fn own(&self, section: &str, name: &str) -> Option<&str> {
        let (text, used) = self.0.get(section)?.texts.get(name)?;
        used.set(true);
        Some(text)
    }

    /// Sections and texts that belong to nothing, which are most likely misspelled.
    pub fn unused(&self, commands: &BTreeSet<String>) -> Vec<String> {
        let mut out = Vec::new();
        for (name, section) in &self.0 {
            if name.contains(' ') && !commands.contains(name) {
                out.push(format!("spec/help.txt: there is no command {name}"));
                continue;
            }
            let unused = section.texts.iter().filter(|(_, (_, used))| !used.get());
            out.extend(unused.map(|(key, _)| format!("spec/help.txt: [{name}] {key} is not used")));
        }
        out
    }
}

/// `project-id` -> `Project LUID`
pub fn human(name: &str) -> String {
    let words = name.replace('-', " ").replace(" id", " LUID");
    let mut c = words.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "# comment\n[*]\n  name: Name\n  sort: Order\n[site]\n  name: Site name\n[site list] List sites\n  \
                          sort: Order: a or b\n  @since: API 1\n";

    #[test]
    fn the_most_specific_text_wins() {
        let h = Help::parse(SOURCE).unwrap();
        assert_eq!(h.summary("site", "list"), Some("List sites"));
        assert_eq!(h.summary("site", "get"), None);
        assert_eq!(h.text("site", "list", "sort"), "Order: a or b");
        assert_eq!(h.text("site", "get", "sort"), "Order");
        assert_eq!(h.text("site", "list", "name"), "Site name");
        assert_eq!(h.text("user", "list", "name"), "Name");
        assert_eq!(h.text("user", "list", "other"), "");
        assert_eq!(h.since("site", "list"), Some("API 1"));
    }

    #[test]
    fn finds_texts_without_a_use() {
        let h = Help::parse(SOURCE).unwrap();
        h.text("site", "list", "sort");
        let commands = BTreeSet::from(["site list".to_string()]);
        assert_eq!(h.unused(&commands).len(), 4);
        assert_eq!(h.unused(&BTreeSet::new()).iter().filter(|p| p.ends_with("no command site list")).count(), 1);
    }

    #[test]
    fn rejects_mistakes() {
        for source in ["  a: b", "[x]\n  a", "[x y]", "[x] Text", "[x]\n[x]", "[x]\n  a: b\n  a: c", "text"] {
            assert!(Help::parse(source).is_err(), "{source}");
        }
    }
}
