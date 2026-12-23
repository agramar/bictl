//! Accepts the name of an item, or a path such as `Finance/Monthly Sales`, where the API wants its LUID.

use crate::{
    catalog::Operation,
    error::{Error, Result},
    exec::{many, site_list, text},
    http::{encode, encode_query},
    session::Context,
};
use clap::ArgMatches;
use serde_json::{json, Value};
use std::collections::HashMap;

/// A type whose list can be filtered by name.
#[derive(Debug)]
pub struct Kind {
    /// The path parameter for its LUID, which is also the usual name of the option.
    id: &'static str,
    noun: &'static str,
    path: &'static str,
    list: &'static str,
    within: Within,
}

/// What an item is in. Its name can stand before the name of the item.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Within {
    Nothing,
    Project,
    Workbook,
    View,
}

const fn kind(id: &'static str, noun: &'static str, path: &'static str, list: &'static str, within: Within) -> Kind {
    Kind { id, noun, path, list, within }
}

const WORKBOOK: Kind = kind("workbook-id", "workbook", "workbooks", "/workbooks/workbook", Within::Project);
const DATASOURCE: Kind = kind("datasource-id", "data source", "datasources", "/datasources/datasource", Within::Project);
const PROJECT: Kind = kind("project-id", "project", "projects", "/projects/project", Within::Project);

const KINDS: &[Kind] = &[
    WORKBOOK,
    DATASOURCE,
    kind("view-id", "view", "views", "/views/view", Within::Workbook),
    kind("custom-view-id", "custom view", "customviews", "/customViews/customView", Within::View),
    kind("flow-id", "flow", "flows", "/flows/flow", Within::Project),
    PROJECT,
    kind("user-id", "user", "users", "/users/user", Within::Nothing),
    kind("group-id", "group", "groups", "/groups/group", Within::Nothing),
    kind("group-set-id", "group set", "groupsets", "/groupSets/groupSet", Within::Nothing),
];

/// The type that an argument or option names, if its value can be a name.
pub fn accepts(flag: &str, description: &str) -> Option<&'static Kind> {
    // The list of data sources has only published ones, and one of them could have the same name.
    if description.contains("embedded") {
        return None;
    }
    let id = match flag {
        "owner-id" | "contact-id" | "thumbnails-user-id" => "user-id",
        "parent-project-id" | "controlling-permissions-project-id" => "project-id",
        f => f,
    };
    KINDS.iter().find(|k| k.id == id)
}

/// The LUIDs of the names in a command.
#[derive(Default)]
pub struct Names(HashMap<(&'static str, String), String>);

impl Names {
    /// The LUID for `value`, which stays as it is if it was not looked up.
    pub fn get(&self, flag: &str, value: &str) -> String {
        let found = accepts(flag, "").and_then(|k| self.0.get(&(k.id, value.to_string())));
        found.map_or(value, String::as_str).to_string()
    }
}

/// Looks up every name in the arguments of `op`.
pub fn resolve(ctx: &mut Context, op: &Operation, m: &ArgMatches) -> Result<Names> {
    let mut wanted: Vec<(&'static Kind, String)> = Vec::new();
    let mut add = |flag: &str, description: &str, values: Vec<String>| {
        if let Some(k) = accepts(flag, description) {
            wanted.extend(values.into_iter().map(|v| (k, v)));
        }
    };
    // With --key, the argument is a name or a content URL that the server looks up itself.
    if text(m, "q:key").is_none() {
        for p in &op.params {
            add(&p.name, &p.desc, many(m, &format!("p:{}", p.name)));
        }
    }
    for q in &op.query {
        add(&q.flag, &q.desc, many(m, &format!("q:{}", q.key)));
    }
    for (i, f) in op.body.iter().flat_map(|b| &b.fields).enumerate() {
        add(&f.flag, &f.desc, many(m, &format!("b:{i}")));
    }
    // The options of permission rules.
    for (option, flag) in [
        ("user", "user-id"),
        ("group", "group-id"),
        ("user-id", "user-id"),
        ("group-id", "group-id"),
        ("group-set-id", "group-set-id"),
    ] {
        add(flag, "", many(m, option));
    }

    let mut names = Names::default();
    let mut finder = Finder::new(ctx);
    for (k, value) in wanted {
        if !names.0.contains_key(&(k.id, value.clone())) {
            let id = finder.lookup(k, &value, !op.reads)?;
            names.0.insert((k.id, value), id);
        }
    }
    Ok(names)
}

/// The LUID of the data source that `value` names.
pub fn datasource(ctx: &mut Context, value: &str) -> Result<String> {
    Finder::new(ctx).lookup(&DATASOURCE, value, false)
}

struct Finder<'f, 'c> {
    ctx: &'f mut Context<'c>,
    /// Name and parent of every project, once a path needs them.
    projects: Option<HashMap<String, (String, String)>>,
}

impl<'f, 'c> Finder<'f, 'c> {
    fn new(ctx: &'f mut Context<'c>) -> Self {
        Finder { ctx, projects: None }
    }

    fn lookup(&mut self, k: &Kind, value: &str, tell: bool) -> Result<String> {
        if value.is_empty() || is_luid(value) {
            return Ok(value.into());
        }
        if self.ctx.g.dry_run {
            return self.preview(k, value);
        }
        let mut found = self.find(k, value)?;
        let path = k.within != Within::Nothing && value.contains('/');
        match &found[..] {
            [one] => {
                let id =
                    one["id"].as_str().ok_or_else(|| Error::Other(format!("the server did not return the LUID of {value}")))?;
                if tell {
                    eprintln!("{} {value}: {}", k.noun, place(one));
                }
                Ok(id.into())
            }
            [] => {
                let what = if path { "name or path" } else { "name" };
                Err(Error::Other(format!("no {} with the {what} {value} is visible to you", k.noun)))
            }
            _ => {
                let count = found.len();
                found.truncate(20);
                self.complete(k, &mut found);
                let list: Vec<String> = found.iter().map(|i| format!("  {}", place(i))).collect();
                let more = if count > found.len() { "\n  ..." } else { "" };
                let how = match k.within {
                    _ if path => "use the LUID or a longer path".into(),
                    Within::Nothing => "use the LUID".into(),
                    Within::Project => format!("use the LUID or a path such as PROJECT/{value}"),
                    Within::Workbook => format!("use the LUID or a path such as WORKBOOK/{value}"),
                    Within::View => format!("use the LUID or a path such as VIEW/{value}"),
                };
                Err(Error::Usage(format!("{count} {}s have the name {value}; {how}:\n{}{more}", k.noun, list.join("\n"))))
            }
        }
    }

    /// What `--dry-run` shows instead of a LUID.
    fn preview(&mut self, k: &Kind, value: &str) -> Result<String> {
        let id = k.id.to_uppercase();
        let same = self.ctx.notes.iter().filter(|n| n.starts_with(&format!("# {id}"))).count();
        let id = if same == 0 { id } else { format!("{id}-{}", same + 1) };
        let s = self.ctx.session()?;
        let path = named(k, value);
        let start = if path.contains('?') { '&' } else { '?' };
        let url = format!("{}/api/{}/sites/{}/{path}{start}pageSize=1000", s.server, s.api_version, encode(&s.site_id));
        self.ctx.notes.push(format!("# {id} is the LUID of the {} {value}, which is looked up first: GET {url}", k.noun));
        Ok(id)
    }

    /// Every item with this name, and every item that this path leads to.
    fn find(&mut self, k: &Kind, value: &str) -> Result<Vec<Value>> {
        let mut found = self.with_name(k, value)?;
        if k.within == Within::Nothing {
            return Ok(found);
        }
        // Names may contain a slash themselves, so the path can end at each one.
        for (i, _) in value.match_indices('/') {
            let (path, name) = (&value[..i], &value[i + 1..]);
            if path.is_empty() || name.is_empty() {
                continue;
            }
            if k.within == Within::Workbook {
                for w in self.find(&WORKBOOK, path)? {
                    found.extend(self.views(&w, name)?);
                }
                continue;
            }
            for item in self.with_name(k, name)? {
                if self.is_in(&item, path)? {
                    found.push(item);
                }
            }
        }
        Ok(found)
    }

    fn with_name(&mut self, k: &Kind, name: &str) -> Result<Vec<Value>> {
        let mut found = site_list(self.ctx, &named(k, name), k.list)?;
        // The filter of the server may be less strict.
        found.retain(|i| i["name"] == name);
        Ok(found)
    }

    /// The views of a workbook with this name. The list of all views does not have the names of the workbooks.
    fn views(&mut self, workbook: &Value, name: &str) -> Result<Vec<Value>> {
        let id = workbook["id"].as_str().unwrap_or_default();
        let mut v = self.ctx.site_request("GET", &format!("workbooks/{}/views", encode(id)), None)?;
        let Some(Value::Array(mut views)) = v.pointer_mut("/views/view").map(Value::take) else { return Ok(Vec::new()) };
        views.retain(|v| v["name"] == name);
        for v in &mut views {
            v["workbook"] = json!({ "id": workbook["id"], "name": workbook["name"] });
            v["project"] = workbook["project"].clone();
        }
        Ok(views)
    }

    /// Whether `path` is the path of what the item is in, or the end of it.
    fn is_in(&mut self, item: &Value, path: &str) -> Result<bool> {
        let text = |pointer: &str| item.pointer(pointer).and_then(Value::as_str).unwrap_or_default().to_string();
        let names = if item["view"].is_object() {
            vec![text("/workbook/name"), text("/view/name")]
        } else {
            let project = text("/project/name");
            if project == path {
                return Ok(true);
            }
            // A single name can only be that of the project itself.
            if !project.is_empty() && !path.contains('/') {
                return Ok(false);
            }
            let id = if project.is_empty() { text("/parentProjectId") } else { text("/project/id") };
            self.project_path(&id)?
        };
        Ok((0..names.len()).any(|i| names[i..].join("/") == path))
    }

    /// The names of a project and of those above it, from the top.
    fn project_path(&mut self, id: &str) -> Result<Vec<String>> {
        if self.projects.is_none() {
            let text = |p: &Value, key: &str| p[key].as_str().unwrap_or_default().to_string();
            let list = site_list(self.ctx, PROJECT.path, PROJECT.list)?;
            self.projects = Some(list.iter().map(|p| (text(p, "id"), (text(p, "name"), text(p, "parentProjectId")))).collect());
        }
        let projects = self.projects.as_ref().expect("the projects are there");
        let mut names = Vec::new();
        let mut next = projects.get(id);
        while let Some((name, parent)) = next.filter(|_| names.len() < 100) {
            names.insert(0, name.clone());
            next = projects.get(parent);
        }
        Ok(names)
    }

    /// Adds what tells items of the same name apart. If that fails, the list is shown without it.
    fn complete(&mut self, k: &Kind, found: &mut [Value]) {
        if !matches!(k.within, Within::Project | Within::Workbook) {
            return;
        }
        if self.project_path("").is_err() {
            self.projects = Some(HashMap::new());
        }
        for item in found {
            if k.within == Within::Workbook && item["workbook"]["name"].is_null() {
                let id = item["workbook"]["id"].as_str().unwrap_or_default();
                let path = format!("workbooks/{}", encode(id));
                if let Ok(mut v) = self.ctx.site_request("GET", &path, None) {
                    item["workbook"] = v["workbook"].take();
                    item["project"] = item["workbook"]["project"].take();
                }
            }
            let id = item.pointer("/project/id").or(item.get("parentProjectId")).and_then(Value::as_str).map(String::from);
            if let Some(names) = id.and_then(|id| self.project_path(&id).ok()).filter(|names| !names.is_empty()) {
                item["project"] = json!({ "name": names.join("/") });
                item["parentProjectId"] = Value::Null;
            }
        }
    }
}

/// The request for the items with a name.
fn named(k: &Kind, name: &str) -> String {
    // These characters separate the parts of a filter, even if they are encoded, so the whole list is read.
    match name.contains([',', '&', ':']) {
        true => k.path.into(),
        false => format!("{}?filter=name:eq:{}", k.path, encode_query(name)),
    }
}

/// What tells items of the same name apart.
fn place(item: &Value) -> String {
    let mut out = item["id"].as_str().unwrap_or("?").to_string();
    for (label, pointer) in [
        ("project", "/project/name"),
        ("in project", "/parentProjectId"),
        ("workbook", "/workbook/name"),
        ("workbook", "/workbook/id"),
        ("view", "/view/name"),
        ("owner", "/owner/name"),
        ("domain", "/domain/name"),
    ] {
        if let Some(v) = item.pointer(pointer).and_then(Value::as_str).filter(|v| !v.is_empty()) {
            out.push_str(&format!("  {label} {v}"));
        }
    }
    out
}

pub fn is_luid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| if [8, 13, 18, 23].contains(&i) { b == b'-' } else { b.is_ascii_hexdigit() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_luids_from_names() {
        assert!(is_luid("57a8c84f-0671-4df5-964b-774fc68968b1"));
        assert!(!is_luid("Sales") && !is_luid("57a8c84f-0671-4df5-964b-774fc68968bz"));
    }

    #[test]
    fn knows_what_can_be_named() {
        assert_eq!(accepts("owner-id", "LUID of the owner").unwrap().noun, "user");
        assert_eq!(accepts("parent-project-id", "").unwrap().noun, "project");
        assert!(accepts("datasource-id", "LUID of an embedded data source to extract").is_none());
        assert!(accepts("schedule-id", "").is_none() && accepts("name", "").is_none());
    }
}
