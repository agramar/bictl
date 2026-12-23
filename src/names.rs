//! Accepts the name of an item where the API wants its LUID.

use crate::{
    catalog::Operation,
    error::{Error, Result},
    exec::{many, text},
    http::{encode, encode_query},
    session::Context,
};
use clap::ArgMatches;
use serde_json::Value;
use std::collections::HashMap;

/// A type whose list can be filtered by name.
#[derive(Debug)]
pub struct Kind {
    /// The path parameter for its LUID, which is also the usual name of the option.
    id: &'static str,
    noun: &'static str,
    path: &'static str,
    list: &'static str,
}

const fn kind(id: &'static str, noun: &'static str, path: &'static str, list: &'static str) -> Kind {
    Kind { id, noun, path, list }
}

const KINDS: &[Kind] = &[
    kind("workbook-id", "workbook", "workbooks", "/workbooks/workbook"),
    kind("datasource-id", "data source", "datasources", "/datasources/datasource"),
    kind("view-id", "view", "views", "/views/view"),
    kind("custom-view-id", "custom view", "customviews", "/customViews/customView"),
    kind("flow-id", "flow", "flows", "/flows/flow"),
    kind("project-id", "project", "projects", "/projects/project"),
    kind("user-id", "user", "users", "/users/user"),
    kind("group-id", "group", "groups", "/groups/group"),
    kind("group-set-id", "group set", "groupsets", "/groupSets/groupSet"),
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
    for (k, value) in wanted {
        if !names.0.contains_key(&(k.id, value.clone())) {
            let id = lookup(ctx, k, &value, !op.reads)?;
            names.0.insert((k.id, value), id);
        }
    }
    Ok(names)
}

/// The LUID of the data source that `value` names.
pub fn datasource(ctx: &mut Context, value: &str) -> Result<String> {
    lookup(ctx, &KINDS[1], value, false)
}

fn lookup(ctx: &mut Context, k: &Kind, value: &str, tell: bool) -> Result<String> {
    if value.is_empty() || is_luid(value) {
        return Ok(value.into());
    }
    // These characters separate the parts of a filter, even if they are encoded.
    let whole_list = value.contains([',', '&', ':']);
    let path = match whole_list {
        true => format!("{}?pageSize=1000", k.path),
        false => format!("{}?filter=name:eq:{}&pageSize=1000", k.path, encode_query(value)),
    };
    if ctx.g.dry_run {
        let id = k.id.to_uppercase();
        let same = ctx.notes.iter().filter(|n| n.starts_with(&format!("# {id}"))).count();
        let id = if same == 0 { id } else { format!("{id}-{}", same + 1) };
        let s = ctx.session()?;
        let url = format!("{}/api/{}/sites/{}/{path}", s.server, s.api_version, encode(&s.site_id));
        ctx.notes.push(format!("# {id} is the LUID of the {} {value}, which is looked up first: GET {url}", k.noun));
        return Ok(id);
    }

    let mut found: Vec<Value> = Vec::new();
    for page in 1u64.. {
        let v = ctx.site_request("GET", &format!("{path}&pageNumber={page}"), None)?;
        let list = v.pointer(k.list).and_then(Value::as_array);
        found.extend(list.into_iter().flatten().filter(|i| i["name"] == value).cloned());
        let total = &v["pagination"]["totalAvailable"];
        let total = total.as_u64().or_else(|| total.as_str()?.parse().ok()).unwrap_or(0);
        if page * 1000 >= total {
            break;
        }
    }
    match &found[..] {
        [one] => {
            let id = one["id"].as_str().ok_or_else(|| Error::Other(format!("the server did not return the LUID of {value}")))?;
            if tell {
                eprintln!("{} {value}: {}", k.noun, place(one));
            }
            Ok(id.into())
        }
        [] => Err(Error::Other(format!("no {} with the name {value} is visible to you", k.noun))),
        _ => {
            let list: Vec<String> = found.iter().take(20).map(|i| format!("  {}", place(i))).collect();
            let more = if found.len() > 20 { "\n  ..." } else { "" };
            Err(Error::Usage(format!(
                "{} {}s have the name {value}; use the LUID:\n{}{more}",
                found.len(),
                k.noun,
                list.join("\n")
            )))
        }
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
