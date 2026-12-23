//! `bictl datasource fields` and `query`: VizQL Data Service, which reads the data of published data sources.

use crate::{
    error::{Error, Result},
    exec::{many, post_json, read_argument, text},
    names, output,
    session::{api_error, Context, Output},
};
use clap::ArgMatches;
use serde_json::{json, Map, Value};

const FUNCTIONS: &[&str] = &[
    "SUM",
    "AVG",
    "MEDIAN",
    "COUNT",
    "COUNTD",
    "MIN",
    "MAX",
    "STDEV",
    "VAR",
    "COLLECT",
    "YEAR",
    "QUARTER",
    "MONTH",
    "WEEK",
    "DAY",
    "TRUNC_YEAR",
    "TRUNC_QUARTER",
    "TRUNC_MONTH",
    "TRUNC_WEEK",
    "TRUNC_DAY",
    "AGG",
];

/// Path of a method of the service.
pub fn path(method: &str) -> String {
    format!("api/v1/vizql-data-service/{method}")
}

pub fn fields(ctx: &mut Context, m: &ArgMatches) -> Result<()> {
    let id = names::datasource(ctx, text(m, "datasource").unwrap_or_default())?;
    let body = json!({ "datasource": { "datasourceLuid": id } });
    let Some(answer) = post_json(ctx, &path("read-metadata"), &body)? else { return Ok(()) };
    if ctx.g.output == Output::Raw {
        return output::write(&ctx.g, answer.as_bytes());
    }
    let v = parse(&answer)?;
    let list = v["data"].as_array().into_iter().flatten().map(|f| {
        let keys = [
            ("name", "fieldCaption"),
            ("type", "dataType"),
            ("role", "fieldRole"),
            ("aggregation", "defaultAggregation"),
            ("formula", "formula"),
            ("description", "description"),
        ];
        let known =
            keys.iter().filter_map(|(name, key)| Some((name.to_string(), f[*key].as_str().filter(|s| !s.is_empty())?.into())));
        Value::Object(known.collect())
    });
    output::value(&ctx.g, &list.collect())
}

pub fn query(ctx: &mut Context, m: &ArgMatches) -> Result<()> {
    let query = match text(m, "query") {
        Some(q) => serde_json::from_str::<Map<String, Value>>(&read_argument(q)?)
            .map_err(|e| Error::Usage(format!("--query: expected a JSON object with \"fields\": {e}")))?
            .into(),
        None => build(&many(m, "fields"), &many(m, "calc"), &many(m, "filter"), &many(m, "period"), &many(m, "sort"))?,
    };
    let id = names::datasource(ctx, text(m, "datasource").unwrap_or_default())?;
    let mut body = json!({ "datasource": { "datasourceLuid": id }, "query": query });
    if let Some(limit) = m.get_one::<u32>("limit") {
        body["options"] = json!({ "rowLimit": limit });
    }
    let Some(answer) = post_json(ctx, &path("query-datasource"), &body)? else { return Ok(()) };
    let mut v = parse(&answer)?;
    if ctx.g.output == Output::Raw {
        output::write(&ctx.g, answer.as_bytes())?;
    } else {
        output::value(&ctx.g, &v["data"].take())?;
    }
    complete(&v)
}

/// The server sends rows while it still reads the data, so a failure can follow after good rows.
pub fn complete(v: &Value) -> Result<()> {
    if v["error"].is_object() {
        let reason = api_error(200, &v["error"].to_string());
        return Err(Error::Other(format!("the server stopped before the end, so rows are missing: {reason}")));
    }
    Ok(())
}

pub fn parse(answer: &str) -> Result<Value> {
    serde_json::from_str(answer).map_err(|e| Error::Other(format!("the answer of the server is not complete JSON: {e}")))
}

fn build(fields: &[String], calcs: &[String], filters: &[String], periods: &[String], sort: &[String]) -> Result<Value> {
    let mut list = Vec::new();
    for item in fields.iter().flat_map(|f| split(f, true)) {
        list.push(field(item)?);
    }
    for c in calcs {
        let (name, formula) =
            operator(c, &["="]).ok_or_else(|| Error::Usage(format!("--calc {c}: expected NAME=FORMULA"))).map(|x| (x.0, x.2))?;
        list.push(json!({ "fieldCaption": bare(name)?, "calculation": formula }));
    }
    for (i, item) in sort.iter().flat_map(|s| split(s, true)).enumerate() {
        let (name, direction) = match item.rsplit_once(':') {
            Some((name, d)) if d.eq_ignore_ascii_case("desc") => (name, "DESC"),
            Some((name, d)) if d.eq_ignore_ascii_case("asc") => (name, "ASC"),
            _ => (item, "ASC"),
        };
        let wanted = field(name)?;
        let same = |f: &&mut Value| {
            f["fieldAlias"] == wanted["fieldCaption"] && wanted["function"].is_null()
                || f["fieldCaption"] == wanted["fieldCaption"] && f["function"] == wanted["function"]
        };
        let f = list
            .iter_mut()
            .find(same)
            .ok_or_else(|| Error::Usage(format!("--sort {name}: sort by one of the fields, written as in --fields")))?;
        f["sortDirection"] = direction.into();
        f["sortPriority"] = (i + 1).into();
    }

    let mut conditions: Vec<Value> = Vec::new();
    for f in filters {
        let new = filter(f)?;
        match conditions.iter_mut().find(|c| c["field"] == new["field"]) {
            None => conditions.push(new),
            // Two limits are one range.
            Some(old)
                if old["filterType"] == new["filterType"]
                    && old["quantitativeFilterType"] != "RANGE"
                    && old["quantitativeFilterType"] != new["quantitativeFilterType"] =>
            {
                for (k, v) in new.as_object().into_iter().flatten() {
                    old[k] = v.clone();
                }
                old["quantitativeFilterType"] = "RANGE".into();
            }
            Some(_) => return Err(one_filter(f)),
        }
    }
    for p in periods {
        let new = period(p)?;
        if conditions.iter().any(|c| c["field"] == new["field"]) {
            return Err(one_filter(p));
        }
        conditions.push(new);
    }
    let mut query = json!({ "fields": list });
    if !conditions.is_empty() {
        query["filters"] = conditions.into();
    }
    Ok(query)
}

fn one_filter(text: &str) -> Error {
    Error::Usage(format!("{text}: Tableau allows one filter for each field, apart from a lower and an upper limit"))
}

/// Calls `f` for every character outside double quotes and, in `names`, outside brackets and parentheses, until it returns
/// a value.
fn outside<T>(s: &str, names: bool, mut f: impl FnMut(usize) -> Option<T>) -> Option<T> {
    let (mut depth, mut bracket, mut quote) = (0u32, false, false);
    for (i, c) in s.char_indices() {
        match c {
            '"' if !bracket => quote = !quote,
            _ if quote => {}
            ']' if names => bracket = false,
            _ if bracket => {}
            '[' if names => bracket = true,
            '(' if names => depth += 1,
            ')' if names => depth = depth.saturating_sub(1),
            _ if depth == 0 => {
                if let Some(found) = f(i) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

/// The parts between commas.
fn split(s: &str, names: bool) -> Vec<&str> {
    let mut commas = Vec::new();
    outside::<()>(s, names, |i| {
        if s[i..].starts_with(',') {
            commas.push(i);
        }
        None
    });
    let mut start = 0;
    let mut parts = Vec::new();
    for end in commas.into_iter().chain([s.len()]) {
        parts.push(s[start..end].trim());
        start = end + 1;
    }
    parts
}

/// The first of `operators` and the text on both sides of it.
fn operator<'s, 'o>(s: &'s str, operators: &[&'o str]) -> Option<(&'s str, &'o str, &'s str)> {
    outside(s, true, |i| operators.iter().find(|o| s[i..].starts_with(**o)).map(|o| (s[..i].trim(), *o, s[i + o.len()..].trim())))
}

/// `Name`, `SUM(Name)` or `SUM(Name) AS Alias`. Brackets around a name keep everything in it as it is.
fn field(s: &str) -> Result<Value> {
    let (s, alias) = match operator(s, &[" AS "]) {
        Some((s, _, alias)) => (s, Some(bare(alias)?)),
        None => (s, None),
    };
    let call = s.strip_suffix(')').and_then(|s| s.split_once('('));
    let function = call.and_then(|(f, name)| Some((*FUNCTIONS.iter().find(|x| x.eq_ignore_ascii_case(f))?, name)));
    let mut out = match function {
        Some((f, name)) => json!({ "fieldCaption": bare(name)?, "function": f }),
        None => json!({ "fieldCaption": bare(s)? }),
    };
    if let Some(a) = alias {
        out["fieldAlias"] = a.into();
    }
    Ok(out)
}

fn bare(name: &str) -> Result<&str> {
    let name = name.trim();
    let name = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')).unwrap_or(name);
    if name.is_empty() {
        return Err(Error::Usage("a field name is empty".into()));
    }
    Ok(name)
}

fn filter(s: &str) -> Result<Value> {
    let fail = |why: &str| Error::Usage(format!("--filter {s}: {why}"));
    let (name, op, value) = operator(s, &["!=", ">=", "<=", "=", "~", ">", "<"])
        .ok_or_else(|| fail("expected FIELD=VALUE, or one of the operators != ~ >= <="))?;
    let field = field(name)?;
    if value.is_empty() {
        return Err(fail("a value is missing; use \"\" for an empty text"));
    }
    if matches!(op, "=" | "!=" | "~") && !field["function"].is_null() {
        return Err(fail("a field with a function can only be compared with >= and <="));
    }
    match op {
        "=" | "!=" => {
            let values: Vec<Value> = split(value, false).into_iter().map(literal).collect();
            Ok(json!({ "field": field, "filterType": "SET", "values": values, "exclude": op == "!=" }))
        }
        "~" => Ok(json!({ "field": field, "filterType": "MATCH", "contains": unquote(value) })),
        ">=" | "<=" => {
            let limit = if op == ">=" { "MIN" } else { "MAX" };
            let (kind, key, value) = match literal(value) {
                n @ Value::Number(_) => ("QUANTITATIVE_NUMERICAL", limit.to_lowercase(), n),
                Value::String(d) if is_date(&d) => ("QUANTITATIVE_DATE", limit.to_lowercase() + "Date", d.into()),
                _ => return Err(fail("expected a number or a date such as 2026-01-31")),
            };
            let mut out = json!({ "field": field, "filterType": kind, "quantitativeFilterType": limit });
            out[key] = value;
            Ok(out)
        }
        _ => Err(fail("Tableau compares only with >= and <=")),
    }
}

/// A number or true/false stands for itself; everything else, and everything in double quotes, is text.
fn literal(s: &str) -> Value {
    match serde_json::from_str(s) {
        Ok(v @ (Value::Number(_) | Value::Bool(_))) => v,
        _ => unquote(s).into(),
    }
}

fn unquote(s: &str) -> &str {
    s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(s)
}

pub fn is_date(s: &str) -> bool {
    s.len() == 10 && s.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() })
}

/// `FIELD=last 3 months` and the like.
fn period(s: &str) -> Result<Value> {
    let fail = || {
        Error::Usage(format!(
            "--period {s}: expected FIELD= and today, yesterday, this month, last month, next month, last 3 months, next 3 months or \
             month to date; also with day, week, quarter and year"
        ))
    };
    let (name, _, when) = operator(s, &["="]).ok_or_else(fail)?;
    let unit = |u: &str| {
        let units = ["MINUTES", "HOURS", "DAYS", "WEEKS", "MONTHS", "QUARTERS", "YEARS"];
        let u = u.to_uppercase();
        units.into_iter().find(|x| *x == u || x.strip_suffix('S') == Some(&u)).ok_or_else(fail)
    };
    let when = when.to_lowercase();
    let words: Vec<&str> = when.split_whitespace().collect();
    let (kind, unit, n) = match words[..] {
        ["today"] => ("CURRENT", "DAYS", None),
        ["yesterday"] => ("LAST", "DAYS", None),
        ["this", u] => ("CURRENT", unit(u)?, None),
        ["last", u] => ("LAST", unit(u)?, None),
        ["next", u] => ("NEXT", unit(u)?, None),
        [u, "to", "date"] => ("TODATE", unit(u)?, None),
        [side @ ("last" | "next"), n, u] => {
            let n = n.parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(fail)?;
            (if side == "last" { "LASTN" } else { "NEXTN" }, unit(u)?, Some(n))
        }
        _ => return Err(fail()),
    };
    let field = field(name)?;
    if !field["function"].is_null() {
        return Err(Error::Usage(format!("--period {s}: name the date field without a function")));
    }
    let mut out = json!({ "field": field, "filterType": "DATE", "periodType": unit, "dateRangeType": kind });
    if let Some(n) = n {
        out["rangeN"] = n.into();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reads_fields() {
        assert_eq!(split("Region, SUM(Sales),[A, B]", true), ["Region", "SUM(Sales)", "[A, B]"]);
        assert_eq!(field("Region").unwrap(), json!({ "fieldCaption": "Region" }));
        assert_eq!(
            field("sum([Sales, net]) AS 합계").unwrap(),
            json!({ "fieldCaption": "Sales, net", "function": "SUM", "fieldAlias": "합계" })
        );
        // Parentheses are common in names.
        for name in ["Profit (bin)", "State/Province", "Same as last year", "Total(x)"] {
            assert_eq!(field(name).unwrap(), json!({ "fieldCaption": name }));
        }
        assert_eq!(field("[SUM(x)]").unwrap(), json!({ "fieldCaption": "SUM(x)" }));
        assert!(field("").is_err() && field("SUM()").is_err());
    }

    #[test]
    fn reads_filters() {
        let f = |s: &str| filter(s).unwrap();
        let region = json!({ "fieldCaption": "Region" });
        assert_eq!(
            f("Region=동부,\"A, B\""),
            json!({ "field": region, "filterType": "SET", "values": ["동부", "A, B"], "exclude": false })
        );
        assert_eq!(f("Region!=1,\"2\",02139")["values"], json!([1, "2", "02139"]));
        assert_eq!(f("Region=a (b,c [d,e")["values"], json!(["a (b", "c [d", "e"]));
        assert_eq!(f("Region=\"\"")["values"], json!([""]));
        assert_eq!(f("Region~a=b"), json!({ "field": region, "filterType": "MATCH", "contains": "a=b" }));
        assert_eq!(
            f("SUM(Sales)>=1.5"),
            json!({ "field": { "fieldCaption": "Sales", "function": "SUM" }, "filterType": "QUANTITATIVE_NUMERICAL", "quantitativeFilterType": "MIN", "min": 1.5 })
        );
        assert_eq!(f("[a>=b]<=2026-01-31")["maxDate"], "2026-01-31");
        for bad in ["Region", "Sales>5", "Sales>=many", "YEAR(Date)=2026", "Region=", "=x"] {
            assert!(filter(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_periods() {
        let p = |s: &str| {
            let v = period(&format!("Order Date={s}")).unwrap();
            (
                v["dateRangeType"].as_str().unwrap().to_string(),
                v["periodType"].as_str().unwrap().to_string(),
                v["rangeN"].as_u64(),
            )
        };
        assert_eq!(p("last month"), ("LAST".into(), "MONTHS".into(), None));
        assert_eq!(p("Last 3 Months"), ("LASTN".into(), "MONTHS".into(), Some(3)));
        assert_eq!(p("this quarter"), ("CURRENT".into(), "QUARTERS".into(), None));
        assert_eq!(p("year to date"), ("TODATE".into(), "YEARS".into(), None));
        assert_eq!(p("yesterday"), ("LAST".into(), "DAYS".into(), None));
        for bad in ["d=soon", "d=last 0 days", "d=last century", "last month", "MONTH(d)=last month"] {
            assert!(period(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn builds_queries() {
        let q = build(
            &strings(&["Region,SUM(Sales) AS Total", "Year"]),
            &strings(&["Margin=SUM([Profit])/SUM([Sales])"]),
            &strings(&["Sales>=1", "Region=East", "Sales<=9"]),
            &strings(&["Order Date=today"]),
            &strings(&["Total:desc,Region", "Margin:asc"]),
        )
        .unwrap();
        assert_eq!(
            q["fields"],
            json!([
                { "fieldCaption": "Region", "sortDirection": "ASC", "sortPriority": 2 },
                { "fieldCaption": "Sales", "function": "SUM", "fieldAlias": "Total", "sortDirection": "DESC", "sortPriority": 1 },
                { "fieldCaption": "Year" },
                { "fieldCaption": "Margin", "calculation": "SUM([Profit])/SUM([Sales])", "sortDirection": "ASC", "sortPriority": 3 }
            ])
        );
        assert_eq!(q["filters"].as_array().unwrap().len(), 3);
        assert_eq!(
            (&q["filters"][0]["quantitativeFilterType"], &q["filters"][0]["min"], &q["filters"][0]["max"]),
            (&json!("RANGE"), &json!(1), &json!(9))
        );

        let fails = |filters: &[&str], periods: &[&str], sort: &[&str]| {
            build(&strings(&["a"]), &[], &strings(filters), &strings(periods), &strings(sort)).is_err()
        };
        assert!(
            fails(&["a=1", "a=2"], &[], &[]) && fails(&["a>=1", "a>=2"], &[], &[]) && fails(&["a>=1", "a<=2", "a>=3"], &[], &[])
        );
        assert!(fails(&["d>=2026-01-01"], &["d=today"], &[]) && fails(&[], &[], &["b"]));
    }
}
