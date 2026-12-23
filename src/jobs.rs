//! `bictl job failures`: the jobs that failed lately, with the item and the reason. The list of jobs has neither of them.

use crate::{
    error::{Error, Result},
    exec::{many, show_get, site_list, text},
    http::{encode, encode_query},
    output, query,
    session::Context,
    time,
};
use clap::ArgMatches;
use serde_json::{json, Value};

const ITEMS: [&str; 5] = ["workbook", "datasource", "flow", "virtualConnection", "view"];

pub fn failures(ctx: &mut Context, m: &ArgMatches) -> Result<()> {
    let since = since(text(m, "since").unwrap_or_default(), time::now())?;
    let limit = *m.get_one::<u32>("limit").expect("--limit has a default") as usize;
    let mut filter = format!("status:eq:Failed,createdAt:gte:{since}");
    match &many(m, "type")[..] {
        [] => {}
        [one] => filter.push_str(&format!(",jobType:eq:{one}")),
        several => filter.push_str(&format!(",jobType:in:[{}]", several.join(","))),
    }
    let path = format!("jobs?filter={}", encode_query(&filter));
    if ctx.g.dry_run {
        ctx.notes.push("# For each job in the answer, GET .../jobs/JOB-ID follows".into());
        return show_get(ctx, &format!("{path}&pageSize=1000&pageNumber=1"));
    }

    let mut jobs = site_list(ctx, &path, "/backgroundJobs/backgroundJob")?;
    let when = |j: &Value| ["endedAt", "createdAt"].iter().find_map(|k| j[*k].as_str()).unwrap_or_default().to_string();
    jobs.sort_by_key(|j| std::cmp::Reverse(when(j)));
    if jobs.len() > limit {
        eprintln!("warning: {} older failures are left out; raise --limit or choose a shorter time", jobs.len() - limit);
        jobs.truncate(limit);
    }

    let (mut rows, mut unknown, mut stopped) = (Vec::new(), 0, None);
    for job in &jobs {
        let mut detail = Value::Null;
        if stopped.is_none() {
            let id = job["id"].as_str().unwrap_or_default();
            match ctx.site_request("GET", &format!("jobs/{}", encode(id)), None) {
                Ok(mut v) => detail = v["job"].take(),
                // The next request would fail as well.
                Err(e @ (Error::Auth(_) | Error::Other(_) | Error::Api { status: 401 | 429, .. })) => stopped = Some(e),
                Err(_) => unknown += 1,
            }
        }
        rows.push(row(job, &detail));
    }
    if unknown > 0 {
        eprintln!("warning: the server did not give the details of {unknown} jobs");
    }
    output::value(&ctx.g, &rows.into())?;
    match stopped {
        Some(e) => Err(Error::Other(format!("some reasons are missing, because the server stopped answering: {e}"))),
        None => Ok(()),
    }
}

/// The start of the time in `--since`: an age such as `24h`, or a date.
fn since(s: &str, now: u64) -> Result<String> {
    let age = || {
        let (n, unit) = s.split_at_checked(s.len().checked_sub(1)?)?;
        let unit = match unit {
            "m" => 60,
            "h" => 3_600,
            "d" => 86_400,
            "w" => 7 * 86_400,
            _ => return None,
        };
        now.checked_sub(n.parse::<u64>().ok().filter(|n| *n > 0)?.checked_mul(unit)?)
    };
    if let Some(start) = age() {
        return Ok(time::utc(start));
    }
    let clock = |t: &str| {
        t.len() == 9
            && t.bytes().enumerate().all(|(i, b)| match i {
                2 | 5 => b == b':',
                8 => b == b'Z',
                _ => b.is_ascii_digit(),
            })
    };
    match s.split_once('T') {
        None if query::is_date(s) && time::day(s).is_some() => Ok(format!("{s}T00:00:00Z")),
        Some((date, t)) if query::is_date(date) && time::day(date).is_some() && clock(t) => Ok(s.into()),
        _ => Err(Error::Usage(format!(
            "--since {s}: expected an age such as 90m, 24h, 7d or 2w, or a time in UTC such as 2026-01-31 or 2026-01-31T08:00:00Z"
        ))),
    }
}

fn row(job: &Value, detail: &Value) -> Value {
    let (kind, item) = item(detail).unwrap_or(("", &Value::Null));
    let mut notes = Vec::new();
    reasons(detail, &mut notes);
    let name = [&item["name"], &job["title"]].into_iter().find(|v| v.is_string());
    json!({
        "name": name,
        "type": Some(kind).filter(|k| !k.is_empty()),
        "id": item["id"],
        "jobType": job["jobType"],
        "endedAt": job["endedAt"],
        "reason": Some(notes.join("\n")).filter(|r| !r.is_empty()),
        "jobId": job["id"],
        "createdAt": job["createdAt"],
    })
}

/// The item that a job worked on. Every type of job has an element of its own around it.
fn item(v: &Value) -> Option<(&'static str, &Value)> {
    let o = v.as_object()?;
    let direct = ITEMS.iter().find_map(|k| o.get(*k).filter(|x| x.is_object()).map(|x| (*k, x)));
    direct.or_else(|| o.values().find_map(item))
}

/// The notes of a job: a text for its type, or a list of status notes.
fn reasons(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                match x.as_str().map(str::trim) {
                    Some(s) if (k == "notes" || k == "text") && !s.is_empty() && !out.iter().any(|n| n == s) => {
                        out.push(s.into())
                    }
                    Some(_) => {}
                    None => reasons(x, out),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| reasons(x, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_start_of_the_time() {
        let now = 1_798_012_799;
        for (text, start) in [
            ("90m", "2026-12-23T06:29:59Z"),
            ("24h", "2026-12-22T07:59:59Z"),
            ("2w", "2026-12-09T07:59:59Z"),
            ("2026-12-01", "2026-12-01T00:00:00Z"),
            ("2026-12-01T08:30:00Z", "2026-12-01T08:30:00Z"),
        ] {
            assert_eq!(since(text, now).unwrap(), start);
        }
        for text in
            ["", "h", "0h", "24", "-1h", "24시", "2026-13-01", "2026-12-01T08:30", "2026-12-01,x", "99999999999999999999d"]
        {
            assert!(since(text, now).is_err(), "{text}");
        }
    }

    #[test]
    fn finds_the_item_and_the_reason_in_every_type_of_job() {
        let job = json!({ "id": "j", "title": "From the list", "jobType": "refresh_extracts" });
        let detail = json!({
            "id": "j",
            "statusNotes": { "statusNote": [{ "type": "x", "value": "3", "text": "No access" }, { "text": "Timeout" }] },
            "extractRefreshJob": { "notes": " Timeout ", "workbook": { "id": "w", "name": "Sales" } },
        });
        let r = row(&job, &detail);
        assert_eq!((&r["name"], &r["type"], &r["id"]), (&json!("Sales"), &json!("workbook"), &json!("w")));
        assert_eq!((&r["reason"], &r["jobId"]), (&json!("No access\nTimeout"), &json!("j")));
        let r = row(&job, &json!({ "runFlowJobType": { "notes": "", "flow": { "id": "f", "name": "Clean" } } }));
        assert_eq!((&r["type"], &r["reason"]), (&json!("flow"), &Value::Null));
        let r = row(&job, &Value::Null);
        assert_eq!((&r["name"], &r["type"], &r["id"]), (&json!("From the list"), &Value::Null, &Value::Null));
    }
}
