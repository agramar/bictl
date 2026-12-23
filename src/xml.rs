//! Converts XML responses to JSON, using the REST API schema for lists and value types.

use crate::error::{Error, Result};
use serde_json::{Map, Value};
use std::{collections::HashMap, sync::OnceLock};

#[derive(serde::Deserialize, Default)]
struct Type {
    /// Attributes that are not strings: `b` (boolean) or `i` (integer).
    #[serde(default)]
    a: HashMap<String, String>,
    /// Child elements and their types; `[]` marks repeatable ones.
    #[serde(default)]
    c: HashMap<String, String>,
    #[serde(default)]
    t: String,
}

fn schema() -> &'static HashMap<String, Type> {
    static SCHEMA: OnceLock<HashMap<String, Type>> = OnceLock::new();
    SCHEMA.get_or_init(|| serde_json::from_str(include_str!("data/schema.json")).expect("the embedded schema is valid"))
}

/// Returns the content of `<tsResponse>` as a JSON object.
pub fn to_json(source: &str) -> Result<Value> {
    let doc = roxmltree::Document::parse(source.trim_start_matches('\u{feff}').trim_start())
        .map_err(|e| Error::Other(format!("the server sent invalid XML: {e}")))?;
    let root = doc.root_element();
    if root.tag_name().name() == "tsResponse" {
        let mut v = convert(root, "#tsResponse");
        v.as_object_mut().into_iter().flatten().for_each(|(name, x)| fill_list(name, x));
        return Ok(v);
    }
    let mut o = Map::new();
    o.insert(root.tag_name().name().into(), convert(root, ""));
    Ok(o.into())
}

/// Gives an empty main list its array, so that `.workbooks.workbook[]` works with any number of items.
fn fill_list(name: &str, v: &mut Value) {
    let Some(o) = v.as_object_mut().filter(|o| o.is_empty()) else { return };
    let known = schema().get("#tsResponse").and_then(|t| t.c.get(name)).and_then(|t| schema().get(t));
    let Some(item) = known.filter(|t| t.c.len() == 1).and_then(|t| t.c.iter().next()) else { return };
    if item.1.starts_with("[]") {
        o.insert(item.0.clone(), Value::Array(Vec::new()));
    }
}

fn convert(node: roxmltree::Node, ty: &str) -> Value {
    let known = schema().get(ty);
    let mut o = Map::new();
    for a in node.attributes().filter(|a| a.namespace().is_none()) {
        let kind = known.and_then(|t| t.a.get(a.name())).map_or("", String::as_str);
        o.insert(a.name().into(), scalar(a.value(), kind));
    }
    let children: Vec<_> = node.children().filter(|c| c.is_element()).collect();
    for c in &children {
        let name = c.tag_name().name();
        let declared = known.and_then(|t| t.c.get(name)).map_or("", String::as_str);
        let list = declared.starts_with("[]");
        let v = convert(*c, declared.trim_start_matches("[]"));
        match o.get_mut(name) {
            Some(Value::Array(a)) => a.push(v),
            Some(old) => *old = Value::Array(vec![old.take(), v]),
            None if list => {
                o.insert(name.into(), Value::Array(vec![v]));
            }
            None => {
                o.insert(name.into(), v);
            }
        }
    }
    let text: String = node.children().filter(|c| c.is_text()).filter_map(|c| c.text()).collect();
    if !children.is_empty() || text.trim().is_empty() {
        // An element that only ever holds text reads better as "" than as {}.
        let leaf = known.is_some_and(|t| !t.t.is_empty() && t.c.is_empty());
        return if o.is_empty() && children.is_empty() && leaf { "".into() } else { o.into() };
    }
    let v = scalar(&text, known.map_or("", |t| t.t.as_str()));
    if o.is_empty() {
        return v;
    }
    o.insert("value".into(), v);
    o.into()
}

fn scalar(s: &str, kind: &str) -> Value {
    match (kind, s) {
        ("b", "true") => true.into(),
        ("b", "false") => false.into(),
        ("i", _) => s.parse::<i64>().map_or_else(|_| s.into(), Value::from),
        _ => s.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn single_items_of_a_list_stay_arrays() {
        let xml = r#"<?xml version='1.0' encoding='UTF-8'?>
            <tsResponse xmlns="http://tableau.com/api" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
              xsi:schemaLocation="http://tableau.com/api http://tableau.com/api/ts-api_3_30.xsd">
              <pagination pageNumber="1" pageSize="100" totalAvailable="1"/>
              <workbooks><workbook id="w" name="true" hasExtracts="false"><project id="p"/><tags/></workbook></workbooks>
            </tsResponse>"#;
        assert_eq!(
            to_json(xml).unwrap(),
            json!({
                "pagination": { "pageNumber": 1, "pageSize": 100, "totalAvailable": 1 },
                "workbooks": { "workbook": [{ "id": "w", "name": "true", "hasExtracts": false, "project": { "id": "p" }, "tags": {} }] }
            })
        );
    }

    #[test]
    fn an_empty_list_is_an_array() {
        let v = to_json("<tsResponse><pagination totalAvailable=\"0\"/><workbooks/></tsResponse>").unwrap();
        assert_eq!(v, json!({ "pagination": { "totalAvailable": 0 }, "workbooks": { "workbook": [] } }));
        // Only elements that are nothing but a list.
        assert_eq!(to_json("<tsResponse><workbook/><new/></tsResponse>").unwrap(), json!({ "workbook": {}, "new": {} }));
    }

    #[test]
    fn keeps_text_and_unknown_elements() {
        let v =
            to_json(r#"<tsResponse><error code="401002"><summary>Unauthorized</summary></error><new a="1">x</new></tsResponse>"#)
                .unwrap();
        assert_eq!(v["error"]["code"], 401002);
        assert_eq!(v["error"]["summary"], "Unauthorized");
        assert_eq!(v["new"], json!({ "a": "1", "value": "x" }));
    }

    #[test]
    fn rejects_malformed_xml() {
        assert!(to_json("<tsResponse><a></tsResponse>").is_err());
    }
}
