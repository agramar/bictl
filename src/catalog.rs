//! The generated command catalog: one [`Operation`] per CLI command.

use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub struct Catalog {
    pub api_version: String,
    pub groups: serde_json::Map<String, serde_json::Value>,
    pub operations: Vec<Operation>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Operation {
    /// Anchor of the method in the REST API reference, plus `~variant` where one method has several commands.
    pub id: String,
    pub group: String,
    pub name: String,
    pub title: String,
    pub summary: String,
    pub doc: String,
    pub version: String,
    pub only: String,
    pub retired: String,
    pub scopes: Vec<String>,
    pub errata: String,
    pub method: String,
    pub path: String,
    pub params: Vec<Param>,
    pub query: Vec<Query>,
    pub query_from: Vec<QueryFrom>,
    pub query_const: BTreeMap<String, String>,
    pub body: Option<Body>,
    /// Media type of the response; empty for the XML methods.
    pub accept: String,
    pub file: Option<FilePart>,
    /// The file is sent through the upload API and referenced by `uploadSessionId`.
    pub upload: bool,
    /// `file` or `text` when the response is not structured data.
    pub output: String,
    pub job: bool,
    pub confirm: bool,
    /// Changes nothing, on the server or elsewhere. Unknown commands count as changes.
    pub reads: bool,
}

#[derive(Deserialize)]
pub struct Param {
    pub name: String,
    /// `me` or `site` when the parameter can be left out.
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub values: Vec<String>,
}

#[derive(Deserialize)]
pub struct Query {
    pub key: String,
    pub flag: String,
    pub kind: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub values: Vec<String>,
}

/// A query parameter computed from an argument, such as `filter=contentId:in:[...]`.
#[derive(Deserialize)]
pub struct QueryFrom {
    pub param: String,
    pub key: String,
    pub template: String,
    pub mode: String,
    #[serde(default)]
    pub desc: String,
}

#[derive(Deserialize)]
pub struct Body {
    pub format: Format,
    #[serde(default)]
    pub media: String,
    #[serde(default)]
    pub fields: Vec<Field>,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Xml,
    Json,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Field {
    pub flag: String,
    /// `element/child@attribute`
    pub path: String,
    /// string, bool, int, number, json, list, struct, grants, const or ensure
    pub kind: String,
    pub desc: String,
    pub values: Vec<String>,
    pub keys: Vec<Key>,
    pub value: String,
    /// The fixed value is a JSON number.
    pub number: bool,
    pub required: bool,
    pub secret: bool,
}

#[derive(Deserialize)]
pub struct Key {
    pub name: String,
    pub path: String,
    pub kind: String,
    #[serde(default)]
    pub values: Vec<String>,
    #[serde(default)]
    pub desc: String,
}

#[derive(Deserialize)]
pub struct FilePart {
    pub part: String,
    /// publish, required or optional
    pub mode: String,
    #[serde(default)]
    pub type_query: String,
    /// `none` or `blank` when there is no `request_payload` content.
    #[serde(default)]
    pub payload: String,
}

impl Catalog {
    pub fn load() -> Self {
        serde_json::from_str(include_str!("data/catalog.json")).expect("the embedded catalog is valid")
    }

    pub fn find(&self, group: &str, name: &str) -> Option<&Operation> {
        self.operations.iter().find(|o| o.group == group && o.name == name)
    }
}

impl Operation {
    pub fn is_classic(&self) -> bool {
        self.path.starts_with("/api/{api-version}/")
    }

    /// Works without a sign-in.
    pub fn is_public(&self) -> bool {
        self.group == "server" && self.name == "info"
    }

    pub fn can_wait(&self) -> bool {
        self.job || self.query.iter().any(|q| q.key == "asJob")
    }

    pub fn has_grantee(&self) -> bool {
        self.params.iter().any(|p| p.name == "grantee-id")
    }

    /// Optional parameters are positional only when nothing can be confused with them.
    pub fn is_positional(&self, p: &Param) -> bool {
        p.default.is_empty() || self.method == "GET" && self.params.len() == 1
    }

    /// Query parameter that selects a page of the results.
    pub fn paging_key(&self) -> Option<&str> {
        ["pageNumber", "page_token", "page"].into_iter().find(|k| self.query.iter().any(|q| q.key == *k))
    }

    pub fn command(&self) -> String {
        format!("{} {}", self.group, self.name)
    }
}

impl Field {
    /// Whether `@FILE` stands for the content of a file. Not for ordinary text, which may start with `@`.
    pub fn takes_file(&self) -> bool {
        self.kind == "json"
            || ["encrypted-keychain", "content", "base64xml", "tls-certificate", "tls-certificate-private-key"]
                .contains(&self.flag.as_str())
    }
}
