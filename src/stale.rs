//! `bictl content stale`: items that nobody has opened for a while, according to Admin Insights.

use crate::{
    error::{Error, Result},
    exec::{many, post_json},
    http::encode,
    output, query,
    session::{Context, Output},
};
use clap::ArgMatches;
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

const SOURCE: &str = "Site Content";
const PROJECT: &str = "Admin Insights";
/// Name of the type for the option and in Site Content.
pub const TYPES: [(&str, &str); 2] = [("workbook", "Workbook"), ("datasource", "Datasource")];

pub fn stale(ctx: &mut Context, m: &ArgMatches) -> Result<()> {
    let days = *m.get_one::<u32>("days").expect("--days has a default");
    let types = many(m, "type");
    let projects = many(m, "project");
    let source = find(ctx)?;
    let body = json!({ "datasource": { "datasourceLuid": source.id }, "query": build(&types, &projects) });
    let answer = post_json(ctx, &query::path("query-datasource"), &body).map_err(|e| explain(e, &source.id))?;
    let Some(answer) = answer else { return Ok(()) };
    if ctx.g.output == Output::Raw {
        output::write(&ctx.g, answer.as_bytes())?;
        return query::complete(&query::parse(&answer)?);
    }
    let v = query::parse(&answer)?;
    query::complete(&v)?;
    let rows = v["data"].as_array().map(Vec::as_slice).unwrap_or_default();
    for p in projects.iter().filter(|p| !rows.iter().any(|r| r["project"] == ***p)) {
        eprintln!("warning: {SOURCE} has none of these items in a project with the name {p}");
    }
    let today = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400) as i64;
    let (list, unknown) = report(rows, today, days.into());
    if unknown > 0 {
        eprintln!("warning: {unknown} items are left out because {SOURCE} has no readable date for them");
    }
    if !source.updated.is_empty() {
        eprintln!("{SOURCE} was last updated on {}; later use is not included", source.updated);
    }
    output::value(&ctx.g, &list.into())
}

struct Source {
    id: String,
    updated: String,
}

fn find(ctx: &mut Context) -> Result<Source> {
    let path = format!("datasources?filter=name:eq:{}&pageSize=1000", encode(SOURCE));
    if ctx.g.dry_run {
        let s = ctx.session()?;
        let url = format!("{}/api/{}/sites/{}/{path}", s.server, s.api_version, encode(&s.site_id));
        ctx.notes.push(format!(
            "# DATASOURCE-ID is the LUID of {SOURCE} in the project {PROJECT}, which is looked up first: GET {url}"
        ));
        return Ok(Source { id: "DATASOURCE-ID".into(), updated: String::new() });
    }
    let v = ctx.site_request("GET", &path, None)?;
    let list = v.pointer("/datasources/datasource").and_then(Value::as_array);
    let text = |d: &Value, key: &str| d[key].as_str().unwrap_or_default().to_string();
    // Tableau's own copy has this content URL. Somebody may have made another project with the same name.
    list.into_iter()
        .flatten()
        .filter(|d| d["name"] == SOURCE && d["project"]["name"] == PROJECT)
        .max_by_key(|d| (d["contentUrl"] == "SiteContent", text(d, "updatedAt")))
        .map(|d| Source { id: text(d, "id"), updated: text(d, "updatedAt").chars().take(10).collect() })
        .ok_or_else(|| {
            Error::Other(format!(
                "the data source {SOURCE} in the project {PROJECT} is not visible to you. Only Tableau Cloud has it, and at first only \
                 site administrators see it; they can give others access to the project"
            ))
        })
}

fn build(types: &[String], projects: &[String]) -> Value {
    let types: Vec<&str> =
        TYPES.iter().filter(|(name, _)| types.is_empty() || types.iter().any(|t| t == name)).map(|t| t.1).collect();
    // Tableau accepts one filter for each field.
    let (names, exclude) = if projects.is_empty() { (vec![PROJECT.to_string()], true) } else { (projects.to_vec(), false) };
    // The aliases are the names in the answer.
    let fields = [
        ("Item Type", "type"),
        ("Item Name", "name"),
        ("Item LUID", "id"),
        ("Item Parent Project Name", "project"),
        ("Owner Email", "owner"),
        ("Created At", "created"),
        ("Last Accessed At", "accessed"),
        ("Size (bytes)", "size"),
    ];
    json!({
        "fields": fields.map(|(name, alias)| json!({ "fieldCaption": name, "fieldAlias": alias })),
        "filters": [
            { "field": { "fieldCaption": "Item Type" }, "filterType": "SET", "values": types, "exclude": false },
            { "field": { "fieldCaption": "Item Parent Project Name" }, "filterType": "SET", "values": names, "exclude": exclude },
        ],
    })
}

/// Adds what to do about the errors to expect here.
fn explain(e: Error, id: &str) -> Error {
    let hint = match &e {
        Error::Api { status: 403, .. } => format!("you need the API Access permission for {SOURCE} in the project {PROJECT}"),
        Error::Api { status: 400, .. } => {
            format!("{SOURCE} may have other fields on this site; look at `bictl datasource fields {id}`")
        }
        _ => return e,
    };
    let Error::Api { status, code, summary, detail } = e else { unreachable!("only these have a hint") };
    let detail = if detail.is_empty() { hint } else { format!("{} - {hint}", detail.trim_end_matches('.')) };
    Error::Api { status, code, summary, detail }
}

/// The items without use for at least `days`, the longest unused and largest first, and the number of items without a date.
fn report(rows: &[Value], today: i64, days: i64) -> (Vec<Value>, usize) {
    let mut unknown = 0;
    let mut list: Vec<(i64, f64, Value)> = Vec::new();
    for r in rows {
        // An item that was never opened counts from its first day.
        let never = r["accessed"].as_str().is_none_or(str::is_empty);
        let Some(last) = r[if never { "created" } else { "accessed" }].as_str().and_then(day) else {
            unknown += 1;
            continue;
        };
        let unused = today - last;
        if unused < days {
            continue;
        }
        let kind = TYPES.iter().find(|t| r["type"] == t.1).map_or(r["type"].clone(), |t| t.0.into());
        let size = r["size"].as_f64().or_else(|| r["size"].as_str()?.parse().ok());
        let item = json!({
            "type": kind,
            "name": r["name"],
            "id": r["id"],
            "project": r["project"],
            "owner": r["owner"],
            "lastAccess": if never { Value::Null } else { r["accessed"].clone() },
            "daysUnused": unused,
            "neverOpened": never,
            "size": r["size"],
            "createdAt": r["created"],
        });
        list.push((unused, size.unwrap_or(0.0), item));
    }
    list.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
    (list.into_iter().map(|x| x.2).collect(), unknown)
}

/// Days since 1970 of a text that starts with a date such as 2026-01-31.
fn day(s: &str) -> Option<i64> {
    let s = s.get(..10).filter(|s| query::is_date(s))?;
    let part = |from: usize, to: usize| s[from..to].parse::<i64>().ok();
    let (y, m, d) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Years that start in March have the leap day at their end.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    Some(365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 1 - 719_468)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_days() {
        for (text, days) in [
            ("1970-01-01", 0),
            ("2000-02-29", 11_016),
            ("2000-03-01T23:59:59Z", 11_017),
            ("2026-12-23 08:00:00", 20_810),
            ("2100-03-01", 47_541),
        ] {
            assert_eq!(day(text), Some(days), "{text}");
        }
        for text in ["", "23.12.2026", "2026-13-01", "2026-12", "지난주 월요일"] {
            assert_eq!(day(text), None, "{text}");
        }
    }

    #[test]
    fn reports_the_longest_unused_first() {
        let row = |name: &str, created: Value, accessed: Value, size: Value| json!({ "type": "Workbook", "name": name, "created": created, "accessed": accessed, "size": size });
        let rows = [
            row("fresh", json!("1970-01-01"), json!("1970-04-11"), json!(1)),
            row("limit", json!("1970-01-01"), json!("1970-04-01"), json!(1)),
            row("small", json!("1970-01-01"), json!("1970-01-11"), json!(9)),
            row("large", json!("1970-01-01"), json!("1970-01-11"), json!("10")),
            row("never", json!("1970-01-02"), Value::Null, Value::Null),
            row("new", json!("1970-04-10"), Value::Null, json!(1)),
            row("unknown", Value::Null, Value::Null, json!(1)),
        ];
        let (list, unknown) = report(&rows, 100, 10);
        let names: Vec<_> = list.iter().map(|i| (i["name"].as_str().unwrap(), i["daysUnused"].as_i64().unwrap())).collect();
        assert_eq!(names, [("never", 99), ("large", 90), ("small", 90), ("limit", 10)]);
        assert_eq!((list[0]["neverOpened"].as_bool(), unknown), (Some(true), 1));
    }
}
