//! Prints results as JSON, a table or CSV.

use crate::{
    error::{Error, Result},
    session::{Globals, Output},
};
use serde_json::{Map, Value};
use std::io::{IsTerminal, Write};

/// Writes to `--out-file` or standard output. A closed pipe (`| head`) is not an error.
pub fn write(g: &Globals, data: &[u8]) -> Result<()> {
    if let Some(path) = g.out_file.as_deref().filter(|p| *p != "-") {
        return std::fs::write(path, data).map_err(|e| Error::Other(format!("{path}: {e}")));
    }
    let mut out = std::io::stdout().lock();
    match out.write_all(data).and_then(|()| out.flush()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

pub fn value(g: &Globals, v: &Value) -> Result<()> {
    let text = match (g.output, v) {
        (_, Value::Null) => return Ok(()),
        (_, Value::String(s)) => s.clone(),
        (Output::Json | Output::Raw, v) => serde_json::to_string_pretty(v)?,
        (Output::Table, v) => table(v, &g.columns),
        (Output::Csv, v) => csv(v, &g.columns),
    };
    // Only one line break is removed: in CSV, the last rows may be empty.
    write(g, (text.strip_suffix('\n').unwrap_or(&text).to_string() + "\n").as_bytes())
}

/// Confirms a successful request without content, but only to a person.
pub fn done(message: &str) {
    if std::io::stderr().is_terminal() {
        eprintln!("{message}");
    }
}

type Row = Vec<(String, String)>;

/// The records of a response: its main list, or the single object it describes.
fn records(v: &Value) -> Vec<Row> {
    if let Some(list) = main_list(v) {
        return list.iter().map(row).collect();
    }
    if v.as_object().is_some_and(|o| o.contains_key("pagination") && o.iter().all(|(k, x)| k == "pagination" || is_empty(x))) {
        return Vec::new();
    }
    let mut v = v;
    while let Value::Object(o) = v {
        let mut inner = o.iter().filter(|(k, _)| *k != "pagination").map(|(_, x)| x);
        match (inner.next(), inner.next()) {
            (Some(only @ Value::Object(_)), None) => v = only,
            _ => break,
        }
    }
    vec![row(v)]
}

/// The list of a list response; a list nested in a single record is part of that record.
fn main_list(v: &Value) -> Option<&Vec<Value>> {
    match v {
        Value::Array(a) => Some(a),
        Value::Object(o) => {
            if let Some(a) = o.values().find_map(|x| x.as_array().filter(|a| a.iter().all(Value::is_object) && !a.is_empty())) {
                return (!o.contains_key("id")).then_some(a);
            }
            let mut inner = o.iter().filter(|(k, _)| *k != "pagination").map(|(_, x)| x);
            match (inner.next(), inner.next()) {
                (Some(only), None) => main_list(only),
                _ => None,
            }
        }
        _ => None,
    }
}

fn is_empty(v: &Value) -> bool {
    match v {
        Value::Object(o) => o.values().all(is_empty),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

fn row(v: &Value) -> Row {
    let mut out = Row::new();
    flatten("", v, &mut out);
    out
}

fn flatten(prefix: &str, v: &Value, out: &mut Row) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                flatten(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, x, out);
            }
        }
        Value::Array(a) if a.iter().any(|x| x.is_object() || x.is_array()) => out.push((prefix.into(), v.to_string())),
        Value::Array(a) => out.push((prefix.into(), a.iter().map(plain).collect::<Vec<_>>().join(","))),
        v => out.push((if prefix.is_empty() { "value" } else { prefix }.into(), plain(v))),
    }
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

fn columns(rows: &[Row], wanted: &[String]) -> Vec<String> {
    if !wanted.is_empty() {
        return wanted.to_vec();
    }
    let mut seen = Vec::new();
    for (k, _) in rows.iter().flatten() {
        if !seen.contains(k) {
            seen.push(k.clone());
        }
    }
    seen
}

fn cell<'r>(row: &'r Row, column: &str) -> &'r str {
    row.iter().find(|(k, _)| k == column).map_or("", |(_, v)| v)
}

fn csv(v: &Value, wanted: &[String]) -> String {
    let rows = records(v);
    let cols = columns(&rows, wanted);
    let quote = |s: &str| {
        if s.contains(['"', ',', '\n', '\r']) {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    };
    let line = |cells: Vec<&str>| match cells[..] {
        // Many programs skip a line without anything in it.
        [""] => "\"\"\n".to_string(),
        _ => cells.into_iter().map(quote).collect::<Vec<_>>().join(",") + "\n",
    };
    let mut out = line(cols.iter().map(String::as_str).collect());
    for r in &rows {
        out.push_str(&line(cols.iter().map(|c| cell(r, c)).collect()));
    }
    out
}

fn table(v: &Value, wanted: &[String]) -> String {
    let rows = records(v);
    if rows.is_empty() {
        return "(none)".into();
    }
    if main_list(v).is_none() && wanted.is_empty() {
        // One record reads better top to bottom.
        let width = rows[0].iter().map(|(k, _)| display_width(k)).max().unwrap_or(0);
        return rows[0].iter().map(|(k, v)| format!("{}  {}\n", pad(k, width), clean(v))).collect();
    }
    let mut cols = columns(&rows, wanted);
    if wanted.is_empty() {
        cols.sort_by_key(|c| match c.as_str() {
            "id" | "luid" => 0,
            "name" => 1,
            _ => 2,
        });
        cols.truncate(6);
    }
    let shorten = |s: &str| {
        let s = clean(s);
        if s.chars().count() > 50 {
            s.chars().take(49).chain(['…']).collect()
        } else {
            s
        }
    };
    let body: Vec<Vec<String>> = rows.iter().map(|r| cols.iter().map(|c| shorten(cell(r, c))).collect()).collect();
    let widths: Vec<usize> = cols
        .iter()
        .enumerate()
        .map(|(i, c)| body.iter().map(|r| display_width(&r[i])).chain([display_width(c)]).max().unwrap_or(0))
        .collect();
    let line = |cells: &[String]| {
        let s: Vec<String> = cells.iter().zip(&widths).map(|(c, w)| pad(c, *w)).collect();
        s.join("  ").trim_end().to_string() + "\n"
    };
    let mut out = line(&cols);
    out.push_str(&line(&widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>()));
    body.iter().for_each(|r| out.push_str(&line(r)));
    out
}

/// Control characters from the server must not reach the terminal.
fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn pad(s: &str, width: usize) -> String {
    s.to_string() + &" ".repeat(width.saturating_sub(display_width(s)))
}

/// Terminal columns: Hangul, Kana, CJK ideographs and full-width forms take two.
fn display_width(s: &str) -> usize {
    s.chars()
        .map(|c| match c as u32 {
            0x1100..=0x115f
            | 0x2e80..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe30..=0xfe6f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6
            | 0x1f300..=0x1faff
            | 0x20000..=0x3fffd => 2,
            _ => 1,
        })
        .sum()
}

/// Appends the items of `page` to the lists of `all`.
pub fn merge(all: &mut Value, page: Value) {
    match (all, page) {
        (Value::Array(a), Value::Array(b)) => a.extend(b),
        (Value::Object(a), Value::Object(b)) => merge_objects(a, b),
        _ => {}
    }
}

fn merge_objects(a: &mut Map<String, Value>, b: Map<String, Value>) {
    for (k, v) in b {
        match a.get_mut(&k) {
            Some(old) => merge(old, v),
            None => {
                a.insert(k, v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn list() -> Value {
        json!({ "pagination": { "pageNumber": 1 }, "workbooks": { "workbook": [
            { "name": "매출", "id": "1", "project": { "id": "p" }, "tags": {} },
            { "name": "a, \"b\"", "id": "2", "showTabs": true }
        ] } })
    }

    #[test]
    fn csv_has_one_row_per_record() {
        assert_eq!(csv(&list(), &[]), "name,id,project.id,showTabs\n매출,1,p,\n\"a, \"\"b\"\"\",2,,true\n");
        assert_eq!(csv(&list(), &["id".into()]), "id\n1\n2\n");
    }

    #[test]
    fn csv_keeps_rows_without_a_value() {
        assert_eq!(csv(&list(), &["showTabs".into()]), "showTabs\n\"\"\ntrue\n");
        assert_eq!(csv(&json!([{ "a": "x" }, {}, {}]), &["a".into()]), "a\nx\n\"\"\n\"\"\n");
    }

    #[test]
    fn tables_align_wide_characters() {
        let t = table(&list(), &["name".into(), "id".into()]);
        assert_eq!(t, "name    id\n------  --\n매출    1\na, \"b\"  2\n");
    }

    #[test]
    fn a_single_record_is_shown_vertically() {
        let v = json!({ "workbook": { "id": "1", "views": { "view": [{ "id": "v" }] } } });
        assert_eq!(table(&v, &[]), "id          1\nviews.view  [{\"id\":\"v\"}]\n");
    }

    #[test]
    fn an_empty_list_has_no_records() {
        let v = json!({ "pagination": { "totalAvailable": 0 }, "workbooks": {} });
        assert_eq!(table(&v, &[]), "(none)");
        assert_eq!(csv(&v, &["id".into()]), "id\n");
        let v = json!({ "workbooks": { "workbook": [] } });
        assert_eq!((table(&v, &[]), csv(&v, &["id".into()])), ("(none)".into(), "id\n".into()));
    }

    #[test]
    fn merges_pages() {
        let mut a = json!({ "p": 1, "users": { "user": [1] } });
        merge(&mut a, json!({ "p": 2, "users": { "user": [2, 3] } }));
        assert_eq!(a, json!({ "p": 1, "users": { "user": [1, 2, 3] } }));
    }
}
