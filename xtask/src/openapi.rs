//! Reads the OpenAPI document embedded in the reference's "view details" page.

use crate::{docs, Result};
use regex::Regex;
use serde_json::Value;

pub struct Spec {
    root: Value,
}

pub struct Operation<'a> {
    pub method: String,
    pub path: String,
    pub op: &'a Value,
    shared: &'a Value,
}

/// The document was generated from Protocol Buffers and shows message types declared inside a message
/// (`nestedSettings`) as if they were fields, next to the real field (`settings`).
fn drop_nested_types(v: &mut Value) {
    match v {
        Value::Object(o) => {
            if let Some(p) = o.get_mut("properties").and_then(Value::as_object_mut) {
                p.retain(|k, x| {
                    let upper = k.strip_prefix("nested").and_then(|r| r.chars().next()).is_some_and(char::is_uppercase);
                    !(upper && x["$ref"].is_string())
                });
            }
            o.values_mut().for_each(drop_nested_types);
        }
        Value::Array(a) => a.iter_mut().for_each(drop_nested_types),
        _ => {}
    }
}

impl Spec {
    pub fn from_page(html: &str) -> Result<Self> {
        let at = html.find("__redoc_state").ok_or("no OpenAPI document in the details page")?;
        let json = &html[at + html[at..].find('{').ok_or("no OpenAPI document in the details page")?..];
        let state: Value = serde_json::Deserializer::from_str(json).into_iter().next().ok_or("empty document")??;
        let mut root = state["spec"]["data"].clone();
        drop_nested_types(&mut root);
        Ok(Spec { root })
    }

    pub fn operation(&self, id: &str) -> Option<Operation<'_>> {
        for (path, item) in self.root["paths"].as_object()? {
            for method in ["get", "put", "post", "patch", "delete"] {
                if item[method]["operationId"] == id {
                    return Some(Operation {
                        method: method.to_uppercase(),
                        path: path.clone(),
                        op: &item[method],
                        shared: &item["parameters"],
                    });
                }
            }
        }
        None
    }

    /// Follows `$ref` and single-entry `allOf`, keeping an outer description.
    pub fn resolve(&self, schema: &Value) -> Value {
        let mut s = schema.clone();
        loop {
            let next = if let Some(r) = s["$ref"].as_str() {
                self.root.pointer(r.trim_start_matches('#')).cloned()
            } else {
                match s["allOf"].as_array() {
                    Some(a) if a.len() == 1 => Some(a[0].clone()),
                    _ => None,
                }
            };
            let Some(mut next) = next else { return s };
            if let (Some(d), Some(o)) = (s["description"].as_str(), next.as_object_mut()) {
                if !d.is_empty() {
                    o.insert("description".into(), d.into());
                }
            }
            s = next;
        }
    }
}

impl Operation<'_> {
    pub fn parameters(&self, spec: &Spec) -> Vec<Value> {
        let own = self.op["parameters"].as_array().into_iter().flatten();
        let shared = self.shared.as_array().into_iter().flatten();
        own.chain(shared).map(|p| spec.resolve(p)).filter(|p| p["in"] != "header").collect()
    }

    /// `(media type, schema)` of the request body.
    pub fn request(&self, spec: &Spec) -> Option<(String, Value)> {
        let content = self.op["requestBody"]["content"].as_object()?;
        let (media, body) = content.get_key_value("application/json").or_else(|| content.iter().next())?;
        Some((media.clone(), spec.resolve(&body["schema"])))
    }

    pub fn response_media(&self) -> Option<String> {
        let responses = self.op["responses"].as_object()?;
        let ok = responses.iter().find(|(k, _)| k.starts_with('2'))?.1;
        let content = ok["content"].as_object()?;
        content.get_key_value("application/json").or_else(|| content.iter().next()).map(|(k, _)| k.clone())
    }

    pub fn version(&self) -> String {
        let d = self.op["description"].as_str().unwrap_or_default();
        let re = Regex::new(r"(?s)\*\*Version:\*\*(.*?)(\n\s*\n|\*\[|$)").unwrap();
        re.captures(d).map(|c| plain(&c[1])).unwrap_or_default()
    }

    pub fn scopes(&self) -> Vec<String> {
        docs::scopes(self.op["description"].as_str().unwrap_or_default())
    }
}

/// Strips Markdown and inline HTML.
fn plain(s: &str) -> String {
    let link = Regex::new(r"\[([^\]]*)\]\([^)]*\)").unwrap();
    let s = link.replace_all(s, "$1");
    let marks = Regex::new(r"\*\*|`|(?m)^\s*>\s?|(^|\s)[*_]+|[*_]+(\s|$)").unwrap();
    docs::text(&marks.replace_all(&s, "$1$2"))
}
