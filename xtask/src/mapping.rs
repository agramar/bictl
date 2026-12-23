//! Parser for `spec/commands.txt`.

use crate::Result;

pub struct Mapping {
    pub groups: Vec<(String, String)>,
    pub commands: Vec<Command>,
}

pub struct Command {
    pub id: String,
    pub variant: String,
    pub group: String,
    pub name: String,
    pub directives: Vec<(String, String)>,
}

impl Command {
    pub fn all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.directives.iter().filter(move |(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub fn get<'a>(&'a self, key: &'a str) -> Option<&'a str> {
        self.all(key).next()
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// Values of `key NAME VALUE` directives whose NAME matches.
    pub fn named(&self, key: &str, name: &str) -> Option<&str> {
        self.directives.iter().filter(|(k, _)| k == key).find_map(|(_, v)| {
            let (n, rest) = v.split_once(' ').unwrap_or((v, ""));
            (n == name).then_some(rest)
        })
    }
}

const DIRECTIVES: &[&str] = &[
    "uri",
    "errata",
    "param",
    "rename",
    "enum",
    "q",
    "qfrom",
    "qconst",
    "qname",
    "qdrop",
    "xml",
    "xml+",
    "drop",
    "const",
    "flag",
    "many",
    "one",
    "json",
    "nobody",
    "empty",
    "file",
    "filetype",
    "payload",
    "upload",
    "download",
    "text",
    "accept-json",
    "confirm",
    "noconfirm",
    "reads",
    "acts",
    "optional",
    "as-json",
    "anywhere",
];

pub fn parse(source: &str) -> Result<Mapping> {
    let mut out = Mapping { groups: vec![], commands: vec![] };
    for (n, line) in source.lines().enumerate() {
        let err = |m: &str| format!("spec/commands.txt:{}: {m}: {line}", n + 1);
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(d) = line.strip_prefix("  ") {
            let (k, v) = d.trim().split_once(' ').unwrap_or((d.trim(), ""));
            if !DIRECTIVES.contains(&k) {
                return Err(err("unknown directive").into());
            }
            let cmd = out.commands.last_mut().ok_or_else(|| err("directive without a command"))?;
            cmd.directives.push((k.to_string(), v.trim().to_string()));
            continue;
        }
        let (left, right) = line.split_once(" = ").ok_or_else(|| err("expected ID = GROUP COMMAND"))?;
        if let Some(group) = left.strip_prefix("group ") {
            out.groups.push((group.to_string(), right.to_string()));
            continue;
        }
        let (id, variant) = left.split_once('~').unwrap_or((left, ""));
        let (group, name) = right.split_once(' ').ok_or_else(|| err("expected GROUP COMMAND"))?;
        if !out.groups.iter().any(|(g, _)| g == group) {
            return Err(err("undeclared group").into());
        }
        if out.commands.iter().any(|c| c.group == group && c.name == name) {
            return Err(err("duplicate command").into());
        }
        out.commands.push(Command {
            id: id.into(),
            variant: variant.into(),
            group: group.into(),
            name: name.into(),
            directives: vec![],
        });
    }
    Ok(out)
}
