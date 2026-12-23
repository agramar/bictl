//! `bictl metadata query`, `schema` and `lineage`: the Metadata API, which answers GraphQL queries and changes nothing.

use crate::{
    error::{Error, Result},
    exec::{flag, many, read_argument, show_request, text},
    http::{Payload, Request, TOKEN_HEADER},
    output,
    redact::redact,
    session::{api_error, Context, Output, Session},
};
use clap::ArgMatches;
use serde_json::{json, Map, Value};

const PAGING: &str = "--all needs a query with one connection that declares $after and asks for pageInfo, for example: \
    query($after: String) { workbooksConnection(first: 500, after: $after) { nodes { name luid } pageInfo { hasNextPage endCursor } } }";

/// The names that the reference lists as warnings. All others are errors.
const WARNINGS: &[&str] = &[
    "BACKFILL_RUNNING",
    "INHERITANCE_INCOMPLETE",
    "LINKED_RESULTS_INCOMPLETE",
    "MAX_PAGE_SIZE_EXCEEDED",
    "NODE_LIMIT_EXCEEDED",
    "TIME_LIMIT_EXCEEDED",
    "USER_VISIBILITY_IS_LIMITED",
];

/// The answer to a query. Results and errors can come together.
struct Answer {
    text: String,
    data: Value,
    errors: Vec<String>,
}

impl Answer {
    fn check(self) -> Result<()> {
        if self.errors.is_empty() {
            Ok(())
        } else {
            Err(Error::Other(self.errors.join("\n")))
        }
    }
}

/// `None` if `--dry-run` showed the request instead.
fn send(ctx: &mut Context, query: &str, variables: &Map<String, Value>) -> Result<Option<Answer>> {
    let body = json!({ "query": query, "variables": variables }).to_string();
    let make = |s: &Session| Request {
        method: "POST".into(),
        url: format!("{}/api/metadata/graphql", s.server),
        headers: vec![("Accept".into(), "application/json".into()), (TOKEN_HEADER.into(), s.token.clone())],
        body: Some(Payload { content_type: "application/json".into(), data: body.clone().into_bytes() }),
    };
    if ctx.g.dry_run {
        let s = ctx.session()?;
        output::write(&ctx.g, show_request(&make(&s), &redact(&body), true).as_bytes())?;
        return Ok(None);
    }
    let mut res = ctx.call(&make)?;
    let text = res.text()?;
    if res.status >= 300 {
        return Err(api_error(res.status, &text));
    }
    let mut v: Value = serde_json::from_str(&text)
        .map_err(|_| Error::Other("the server has no Metadata API at this address, or it is turned off".into()))?;
    let mut errors = Vec::new();
    for e in v["errors"].as_array().into_iter().flatten() {
        let message = e["message"].as_str().unwrap_or("the query failed").trim_end_matches('.');
        let code = e["extensions"]["code"].as_str().map(|c| format!(" ({c})")).unwrap_or_default();
        if is_warning(e) {
            eprintln!("warning: {message}{code}");
        } else {
            errors.push(format!("{message}{code}"));
        }
    }
    Ok(Some(Answer { text, data: v["data"].take(), errors }))
}

/// The reference names the warnings, but does not say where the answer has the name or the severity.
fn is_warning(e: &Value) -> bool {
    match e["extensions"]["severity"].as_str().or_else(|| e["severity"].as_str()) {
        Some(severity) => severity.eq_ignore_ascii_case("warning"),
        None => {
            let e = e.to_string();
            WARNINGS.iter().any(|w| e.contains(w))
        }
    }
}

pub fn query(ctx: &mut Context, m: &ArgMatches) -> Result<()> {
    let query = read_argument(text(m, "query").unwrap_or_default())?;
    let mut variables = variables(m)?;
    let all = flag(m, "all");
    if all && ctx.g.output == Output::Raw {
        return Err(Error::Usage("--all merges the pages, so it cannot be combined with --output raw".into()));
    }
    if all && !query.contains("$after") {
        return Err(Error::Usage(PAGING.into()));
    }
    let Some(mut answer) = send(ctx, &query, &variables)? else { return Ok(()) };
    if ctx.g.output == Output::Raw {
        output::write(&ctx.g, answer.text.as_bytes())?;
        return answer.check();
    }
    if all && answer.errors.is_empty() {
        let name = connection(&answer.data).ok_or_else(|| Error::Usage(PAGING.into()))?;
        let mut next = next_page(&answer.data[&name]);
        while let Some(cursor) = next {
            variables.insert("after".into(), cursor.clone().into());
            let Some(mut page) = send(ctx, &query, &variables)? else { break };
            next = next_page(&page.data[&name]);
            output::merge(&mut answer.data[&name], page.data[&name].take());
            if !page.errors.is_empty() {
                answer.errors = page.errors;
                break;
            }
            if next.as_ref() == Some(&cursor) {
                return Err(Error::Other(format!("the server returned the same page twice (after={cursor})")));
            }
        }
        // The merged list has no pages any more.
        if let Some(c) = answer.data[&name].as_object_mut() {
            c.remove("pageInfo");
        }
    }
    let rows = matches!(ctx.g.output, Output::Csv | Output::Table);
    if let Some(data) = answer.data.as_object_mut() {
        if rows && data.len() > 1 {
            eprintln!("warning: the query asks for several lists, but only one fits in this format; use JSON for all of them");
        }
        for v in data.values_mut() {
            if next_page(v).is_some() {
                eprintln!("warning: there are more results than this page; --all fetches every page");
            }
            if let Some(c) = v.as_object_mut().filter(|_| rows) {
                c.remove("pageInfo");
            }
        }
    }
    output::value(&ctx.g, &answer.data)?;
    answer.check()
}

/// The only result with pages.
fn connection(data: &Value) -> Option<String> {
    let mut names = data.as_object()?.iter().filter(|(_, v)| v["pageInfo"].is_object()).map(|(k, _)| k.clone());
    names.next().filter(|_| names.next().is_none())
}

fn next_page(connection: &Value) -> Option<String> {
    let info = &connection["pageInfo"];
    info["endCursor"].as_str().filter(|_| info["hasNextPage"] == true).map(String::from)
}

/// `--variables` is a JSON object; `--var` adds text values.
fn variables(m: &ArgMatches) -> Result<Map<String, Value>> {
    let mut out = match text(m, "variables").map(read_argument).transpose()? {
        None => Map::new(),
        Some(s) => serde_json::from_str(&s).map_err(|e| Error::Usage(format!("--variables: expected a JSON object: {e}")))?,
    };
    for v in many(m, "var") {
        let (name, value) = v.split_once('=').ok_or_else(|| Error::Usage(format!("--var {v}: expected NAME=VALUE")))?;
        out.insert(name.trim_start_matches('$').into(), value.into());
    }
    Ok(out)
}

pub fn schema(ctx: &mut Context, m: &ArgMatches) -> Result<()> {
    const TYPE: &str = "fragment T on __Type { kind name ofType { kind name ofType { kind name ofType { kind name } } } }";
    let mut variables = Map::new();
    let wanted = text(m, "type");
    let query = if let Some(name) = wanted {
        variables.insert("name".into(), name.into());
        format!(
            "query($name: String!) {{ __type(name: $name) {{ name kind description \
             fields {{ name description type {{ ...T }} args {{ name type {{ ...T }} }} }} \
             inputFields {{ name description type {{ ...T }} }} enumValues {{ name description }} possibleTypes {{ name }} }} }} {TYPE}"
        )
    } else {
        format!("{{ __schema {{ queryType {{ name kind description fields {{ name description type {{ ...T }} }} }} }} }} {TYPE}")
    };
    let Some(mut answer) = send(ctx, &query, &variables)? else { return Ok(()) };
    let t = match wanted {
        Some(_) => answer.data["__type"].take(),
        None => answer.data["__schema"]["queryType"].take(),
    };
    answer.check()?;
    if t.is_null() {
        let name = wanted.unwrap_or("Query");
        return Err(Error::Usage(format!(
            "there is no type {name}; names are case-sensitive, and `bictl metadata schema` lists them"
        )));
    }
    output::value(&ctx.g, &describe(&t))
}

fn describe(t: &Value) -> Value {
    let items = |key: &str| t[key].as_array().into_iter().flatten();
    let member = |f: &Value| {
        let mut o = Map::new();
        for (key, value) in [
            ("name", f["name"].as_str().unwrap_or_default().to_string()),
            ("type", type_name(&f["type"])),
            ("description", words(&f["description"])),
            ("arguments", arguments(&f["args"])),
        ] {
            if !value.is_empty() {
                o.insert(key.into(), value.into());
            }
        }
        Value::Object(o)
    };
    let mut out = Map::new();
    out.insert("name".into(), t["name"].clone());
    out.insert("kind".into(), t["kind"].clone());
    out.insert("description".into(), words(&t["description"]).into());
    // Every list has a twin for paging, which would only double the output.
    let fields = items("fields").filter(|f| !f["name"].as_str().is_some_and(|n| n.ends_with("Connection")));
    for (key, list) in [
        ("fields", fields.chain(items("inputFields")).map(member).collect::<Vec<_>>()),
        ("values", items("enumValues").map(member).collect()),
        ("types", items("possibleTypes").map(member).collect()),
    ] {
        if !list.is_empty() {
            out.insert(key.into(), list.into());
        }
    }
    out.into()
}

fn arguments(args: &Value) -> String {
    let list = args.as_array().into_iter().flatten();
    list.map(|a| format!("{}: {}", a["name"].as_str().unwrap_or_default(), type_name(&a["type"]))).collect::<Vec<_>>().join(", ")
}

/// A type as GraphQL writes it, such as `[Workbook!]!`.
fn type_name(t: &Value) -> String {
    match t["kind"].as_str() {
        Some("NON_NULL") => type_name(&t["ofType"]) + "!",
        Some("LIST") => format!("[{}]", type_name(&t["ofType"])),
        _ => t["name"].as_str().unwrap_or_default().into(),
    }
}

fn words(v: &Value) -> String {
    v.as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What `metadata lineage` starts from: the name on the command line, the query, and the types before and after it.
pub const ITEMS: &[(&str, &str, &[&str], &[&str])] = &[
    ("workbook", "workbooks", &["datasource", "flow", "table", "database"], &[]),
    ("datasource", "publishedDatasources", &["datasource", "flow", "table", "database"], &["workbook", "datasource", "flow"]),
    ("flow", "flows", &["datasource", "flow", "table", "database"], &["workbook", "datasource", "flow", "table"]),
    ("table", "databaseTables", &["flow", "datasource", "database"], &["workbook", "datasource", "flow"]),
];

fn details(kind: &str) -> &'static str {
    match kind {
        "table" => "name luid database { name }",
        "database" => "name luid",
        _ => "name luid projectName",
    }
}

pub fn lineage(ctx: &mut Context, m: &ArgMatches) -> Result<()> {
    let (kind, item) = (text(m, "type").unwrap_or_default(), text(m, "item").unwrap_or_default());
    let (_, root, before, after) = ITEMS.iter().find(|i| i.0 == kind).expect("clap checks the type");
    let sides = [("upstream", before), ("downstream", after)];
    let mut fields = details(kind).to_string();
    for (side, kinds) in sides {
        for k in *kinds {
            fields.push_str(&format!(" {side}{}{}s {{ {} }}", k[..1].to_uppercase(), &k[1..], details(k)));
        }
    }
    let key = if is_luid(item) { "luid" } else { "name" };
    let query = format!("query($item: String) {{ items: {root}(filter: {{ {key}: $item }}) {{ {fields} }} }}");
    let variables = Map::from_iter([("item".to_string(), Value::from(item))]);
    let Some(answer) = send(ctx, &query, &variables)? else { return Ok(()) };

    let found: Vec<&Value> = answer.data["items"].as_array().into_iter().flatten().filter(|v| v.is_object()).collect();
    let item = match found[..] {
        [one] => one,
        [] => {
            answer.check()?;
            return Err(Error::Other(format!(
                "no {kind} with the {key} {item} is visible to you; new content shows up with a delay"
            )));
        }
        _ => {
            let list: Vec<String> = found.iter().take(20).map(|v| format!("  {}", place(v))).collect();
            return Err(Error::Usage(format!(
                "{} {kind}s have the name {item}; use the LUID:\n{}",
                found.len(),
                list.join("\n")
            )));
        }
    };
    let mut rows = Vec::new();
    for (side, kinds) in sides {
        for k in *kinds {
            let list = &item[format!("{side}{}{}s", k[..1].to_uppercase(), &k[1..])];
            for v in list.as_array().into_iter().flatten().filter(|v| v.is_object()) {
                rows.push(Value::Object(record(v, &[("direction", side), ("type", k)])));
            }
        }
    }
    if matches!(ctx.g.output, Output::Csv | Output::Table) {
        output::value(&ctx.g, &rows.into())?;
    } else {
        let mut out = record(item, &[("type", kind)]);
        out.insert("lineage".into(), rows.into());
        output::value(&ctx.g, &out.into())?;
    }
    answer.check()
}

fn record(v: &Value, first: &[(&str, &str)]) -> Map<String, Value> {
    let mut out: Map<String, Value> = first.iter().map(|(k, x)| (k.to_string(), (*x).into())).collect();
    for (key, value) in
        [("name", &v["name"]), ("luid", &v["luid"]), ("project", &v["projectName"]), ("database", &v["database"]["name"])]
    {
        if !value.is_null() {
            out.insert(key.into(), value.clone());
        }
    }
    out
}

fn place(v: &Value) -> String {
    let r = record(v, &[]);
    let part = |k: &str| r.get(k).and_then(Value::as_str).map(|s| format!("  {k} {s}")).unwrap_or_default();
    format!("{}{}{}", r.get("luid").and_then(Value::as_str).unwrap_or("?"), part("project"), part("database"))
}

fn is_luid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| if [8, 13, 18, 23].contains(&i) { b == b'-' } else { b.is_ascii_hexdigit() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_types_like_graphql() {
        let t = json!({ "kind": "NON_NULL", "ofType": { "kind": "LIST", "ofType": { "kind": "NON_NULL", "ofType": { "kind": "OBJECT", "name": "Workbook" } } } });
        assert_eq!(type_name(&t), "[Workbook!]!");
    }

    #[test]
    fn tells_warnings_from_errors() {
        assert!(is_warning(&json!({ "message": "m", "extensions": { "severity": "WARNING", "code": "NEW" } })));
        assert!(is_warning(&json!({ "message": "m", "extensions": { "code": "NODE_LIMIT_EXCEEDED" } })));
        assert!(is_warning(&json!({ "message": "BACKFILL_RUNNING: Still creating the store" })));
        assert!(!is_warning(&json!({ "message": "m", "extensions": { "severity": "ERROR", "code": "TIME_LIMIT_EXCEEDED" } })));
        assert!(!is_warning(&json!({ "message": "m", "extensions": { "code": "PERMISSIONS_MODE_SWITCHED" } })));
    }

    #[test]
    fn tells_luids_from_names() {
        assert!(is_luid("57a8c84f-0671-4df5-964b-774fc68968b1"));
        assert!(!is_luid("Sales") && !is_luid("57a8c84f-0671-4df5-964b-774fc68968bz"));
    }
}
