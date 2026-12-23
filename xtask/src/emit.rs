//! Combines the documentation, the schemas and the curated mapping into the catalog.

use crate::{
    docs::{only, param_name, since, Method},
    help::{human, Help},
    mapping::{Command, Mapping},
    openapi::Spec,
    template::{kebab, Node},
    xsd::{Kind, Scalar, Schema},
    Result, API_VERSION,
};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub struct Output {
    pub catalog: Value,
    pub documented: String,
    pub commands: usize,
}

pub fn build(
    methods: &[Method],
    pages: &[(String, String)],
    openapi: &Spec,
    schema: &Schema,
    mapping: &Mapping,
    help: &Help,
) -> Result<Output> {
    let by_id: BTreeMap<&str, &Method> = methods.iter().map(|m| (m.id.as_str(), m)).collect();
    let mapped: BTreeSet<&str> = mapping.commands.iter().map(|c| c.id.as_str()).collect();
    let mut problems: Vec<String> = Vec::new();
    for m in methods.iter().filter(|m| !mapped.contains(m.id.as_str())) {
        problems.push(format!("{} ({}) has no command in spec/commands.txt", m.id, m.title));
    }
    let mut documented = String::new();
    for m in methods {
        for (method, path, _) in &m.uris {
            documented.push_str(&format!("{}\t{method}\t{path}\n", m.id));
        }
    }

    let mut ops = Vec::new();
    for c in &mapping.commands {
        let Some(m) = by_id.get(c.id.as_str()) else {
            problems.push(format!("{} is not a documented method", c.id));
            continue;
        };
        let page = pages.iter().find(|(_, html)| html.contains(&format!("id=\"{}\"", c.id)));
        let page = page.map_or("rest_api_ref.htm", |(p, _)| p.as_str());
        let mut b = Builder { m, c, schema, openapi, help, op: Map::new(), problems: vec![] };
        b.build(page);
        problems.extend(b.problems.iter().map(|p| format!("{} {}: {p}", c.group, c.name)));
        ops.push(Value::Object(b.op));
    }
    problems.extend(help.unused(&mapping.commands.iter().map(|c| format!("{} {}", c.group, c.name)).collect()));
    if !problems.is_empty() {
        return Err(format!("{} problem(s):\n  {}", problems.len(), problems.join("\n  ")).into());
    }
    let groups: Map<_, _> = mapping.groups.iter().map(|(g, d)| (g.clone(), json!(d))).collect();
    Ok(Output {
        commands: ops.len(),
        catalog: json!({ "api_version": API_VERSION, "groups": groups, "operations": ops }),
        documented,
    })
}

struct Builder<'a> {
    m: &'a Method,
    c: &'a Command,
    schema: &'a Schema,
    openapi: &'a Spec,
    help: &'a Help,
    op: Map<String, Value>,
    problems: Vec<String>,
}

impl Builder<'_> {
    fn set(&mut self, key: &str, value: impl Into<Value>) {
        let v = value.into();
        let empty = match &v {
            Value::Null | Value::Bool(false) => true,
            Value::String(s) => s.is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        };
        if !empty {
            self.op.insert(key.into(), v);
        }
    }

    /// The help text of an option, a path parameter or an `option.key`.
    fn text(&self, name: &str) -> String {
        self.help.text(&self.c.group, &self.c.name, name).into()
    }

    fn build(&mut self, page: &str) {
        let (m, c) = (self.m, self.c);
        let openapi = self.openapi;
        let ext = openapi.operation(&m.id);
        self.set("id", if c.variant.is_empty() { m.id.clone() } else { format!("{}~{}", m.id, c.variant) });
        self.set("group", c.group.clone());
        self.set("name", c.name.clone());
        let retired = Regex::new(r" - (Retired|Deprecated) in API [\d.]+").unwrap();
        self.set("title", retired.replace(&m.title, "").trim_end_matches('.').to_string());
        self.set("retired", retired.find(&m.title).map_or("", |x| &x.as_str()[3..]));
        let version = ext.as_ref().map_or(m.version.clone(), |e| e.version());
        let summary = self.help.summary(&c.group, &c.name).unwrap_or_default();
        if summary.is_empty() {
            self.problems.push("no summary in spec/help.txt".into());
        }
        self.set("summary", summary);
        self.set("doc", format!("https://help.tableau.com/current/api/rest_api/en-us/REST/{page}#{}", m.id));
        self.set("only", if c.has("anywhere") { "" } else { only(&version) });
        self.set("version", self.help.since(&c.group, &c.name).map_or_else(|| since(&version), String::from));
        self.set("scopes", ext.as_ref().map_or(m.scopes.clone(), |e| e.scopes()));
        self.set("errata", c.get("errata").unwrap_or_default());

        let (method, path) = match (&ext, c.get("uri")) {
            (_, Some(u)) => {
                let (method, path) = u.split_once(' ').unwrap_or((u, ""));
                (method.to_string(), path.to_string())
            }
            (Some(e), None) => (e.method.clone(), self.rename(&e.path)),
            (None, None) => self.uri(),
        };
        self.set("method", method.clone());
        self.set("path", path.clone());
        self.params(&path);
        self.query(&method);

        if let Some(e) = &ext {
            if let Some((media, body)) = e.request(openapi) {
                let fields = self.json_fields(&body);
                self.set("body", json!({ "format": "json", "media": media, "fields": fields }));
            }
            self.set("accept", e.response_media().unwrap_or_else(|| "application/json".into()));
        } else {
            self.classic_body();
            self.set("accept", if c.has("accept-json") { "application/json" } else { "" });
        }

        if let Some(f) = c.get("file") {
            let (part, mode) = f.split_once(' ').unwrap_or((f, "required"));
            let mut file = json!({ "part": part, "mode": mode });
            if let Some(q) = c.get("filetype") {
                file["type_query"] = q.into();
            }
            if let Some(p) = c.get("payload") {
                file["payload"] = p.into();
            }
            self.set("file", file);
        }
        self.set("upload", c.has("upload"));
        self.set("job", m.returns_job);
        self.set(
            "output",
            if c.has("download") {
                "file"
            } else if c.has("text") {
                "text"
            } else {
                ""
            },
        );
        self.set("confirm", (method == "DELETE" || c.has("confirm")) && !c.has("noconfirm"));
        self.set("reads", (method == "GET" && !c.has("acts")) || c.has("reads"));
    }

    fn rename(&self, path: &str) -> String {
        let re = Regex::new(r"\{([^}]+)\}").unwrap();
        re.replace_all(path, |x: &regex::Captures| {
            format!("{{{}}}", self.c.named("rename", &x[1]).map_or(param_name(&x[1]), String::from))
        })
        .into_owned()
    }

    /// Folds the documented variants of a request into one URI template.
    fn uri(&mut self) -> (String, String) {
        let grantee = Regex::new(r"/(users/\{user-id\}|groups/\{group-id\})(/\{capability-name\}/\{capability-mode\})$").unwrap();
        let defaults = Regex::new(r"^(.*/projects/\{project-id\}/default-permissions)/([a-z]+)(.*)$").unwrap();
        let mut seen: Vec<(String, String)> = Vec::new();
        let mut types: Vec<String> = Vec::new();
        for (method, path, _) in &self.m.uris {
            let path = grantee.replace(path, "/{grantee-type}/{grantee-id}$2").into_owned();
            let path = match defaults.captures(&path) {
                Some(x) => {
                    if !types.contains(&x[2].to_string()) {
                        types.push(x[2].to_string());
                    }
                    format!("{}/{{content-type}}{}", &x[1], &x[3])
                }
                None => path,
            };
            let item = (method.clone(), self.rename(&path));
            if !seen.contains(&item) {
                seen.push(item);
            }
        }
        if !types.is_empty() {
            self.set("content_types", types);
        }
        if seen.len() != 1 {
            self.problems.push(format!("ambiguous URI, add a `uri` directive: {seen:?}"));
        }
        seen.swap_remove(0)
    }

    fn params(&mut self, path: &str) {
        let re = Regex::new(r"\{([^}]+)\}").unwrap();
        let mut out = Vec::new();
        for x in re.captures_iter(path) {
            let name = &x[1];
            let mode = self.c.named("param", name).unwrap_or_default();
            if name == "api-version" || name == "site-id" && mode.is_empty() {
                continue;
            }
            let mut p = json!({ "name": name });
            if !mode.is_empty() && mode != "required" {
                p["default"] = mode.into();
            }
            let desc = self.text(name);
            if !desc.is_empty() {
                p["desc"] = desc.into();
            }
            let values: Vec<Value> = match self.c.named("enum", name) {
                Some(v) => v.split(',').map(Value::from).collect(),
                None if name == "content-type" => {
                    self.op.get("content_types").and_then(Value::as_array).cloned().unwrap_or_default()
                }
                None => vec![],
            };
            if !values.is_empty() {
                p["values"] = values.into();
            }
            out.push(p);
        }
        self.op.remove("content_types");
        self.set("params", out);
    }

    fn query(&mut self, method: &str) {
        let mut out: Vec<Value> = Vec::new();
        let mut push = |key: &str, kind: &str, values: Vec<String>| {
            if out.iter().any(|q| q["key"] == key) {
                return;
            }
            let flag = kebab(key.trim_end_matches('_'));
            let desc = self.text(&flag);
            let mut q = json!({ "key": key, "flag": flag, "kind": kind });
            if !desc.is_empty() {
                q["desc"] = desc.into();
            }
            if !values.is_empty() {
                q["values"] = values.into();
            }
            out.push(q);
        };
        let c = self.c;
        let fixed = |key: &str| {
            c.named("qconst", key).is_some()
                || c.all("qdrop").any(|k| k == key)
                || c.all("qfrom").any(|f| f.split(' ').nth(1) == Some(key))
        };
        if let Some(e) = self.openapi.operation(&self.m.id) {
            for p in e.parameters(self.openapi).iter().filter(|p| p["in"] == "query") {
                let name = p["name"].as_str().unwrap_or_default();
                let real = c.all("qname").find_map(|q| q.split_once('=').filter(|(a, _)| *a == name).map(|(_, b)| b));
                let schema = self.openapi.resolve(&p["schema"]);
                let key = real.unwrap_or(name);
                if !fixed(key) {
                    push(key, json_kind(&schema), enum_values(&schema));
                }
            }
        } else {
            let boolean =
                Regex::new(r"(?i)flag$|^(asjob-value|bool(ean)?|get-usage-information|extract-value|publish-value)$").unwrap();
            for (_, _, query) in &self.m.uris {
                for (k, placeholder) in query {
                    if fixed(k) || k == "type" && placeholder == "view" {
                        continue;
                    }
                    if k.starts_with("vf_") {
                        push("vf_", "pair", vec![]);
                        continue;
                    }
                    let kind = if boolean.is_match(placeholder) { "bool" } else { "string" };
                    push(k, kind, vec![]);
                }
            }
            if self.m.paginated && method == "GET" && !fixed("pageSize") {
                push("pageSize", "string", vec![]);
                push("pageNumber", "string", vec![]);
            }
        }
        for q in c.all("q") {
            let (key, kind) = q.split_once(' ').unwrap_or((q, "string"));
            push(key, kind, vec![]);
        }
        self.set("query", out);
        let from: Vec<Value> = c
            .all("qfrom")
            .map(|f| {
                let p: Vec<&str> = f.split(' ').collect();
                json!({ "param": p[0], "key": p[1], "template": p[2], "mode": p[3], "desc": self.text(p[0]) })
            })
            .collect();
        self.set("query_from", from);
        let consts: Map<_, _> =
            c.all("qconst").filter_map(|q| q.split_once(' ')).map(|(k, v)| (k.to_string(), json!(v))).collect();
        self.set("query_const", consts);
    }

    // ------------------------------------------------------------ XML bodies

    fn classic_body(&mut self) {
        let c = self.c;
        if c.has("json") {
            let fields: Vec<Value> = c
                .all("json")
                .map(|j| {
                    let (path, kind) = j.split_once(' ').unwrap_or((j, "string"));
                    let flag = kebab(path);
                    json!({ "flag": flag, "path": path, "kind": kind, "desc": self.text(&flag) })
                })
                .collect();
            self.set("body", json!({ "format": "json", "media": "application/json", "fields": fields }));
            return;
        }
        if c.has("nobody") {
            return;
        }
        if c.has("empty") {
            self.set("body", json!({ "format": "xml", "fields": [], "optional": true }));
            return;
        }
        let mut root: Option<Node> = None;
        let own = c.get("xml").map(|x| vec![x.to_string()]);
        let sources = own.unwrap_or_else(|| self.m.templates.clone());
        for s in sources.iter().map(String::as_str).chain(c.all("xml+")) {
            match Node::parse(s) {
                Ok(n) => match &mut root {
                    Some(r) => r.merge(n),
                    None => root = Some(n),
                },
                Err(e) => self.problems.push(format!("bad request template ({e}); add an `xml` directive")),
            }
        }
        let Some(mut root) = root else {
            if self.m.has_request_body {
                self.problems.push("undocumented request body; add `xml`, `nobody` or `empty`".into());
            }
            return;
        };
        for d in c.all("drop") {
            if !root.remove(d) {
                self.problems.push(format!("nothing to drop at {d}"));
            }
        }
        let mut fields = Vec::new();
        if root.attrs.iter().any(|(a, _)| a == "notes") {
            fields.push(Field::new("@notes".into(), "notes".into(), "notes".into(), "string"));
        }
        self.walk(&root, "", "#tsRequest", &mut fields);
        self.name_flags(&mut fields);
        for x in c.all("const") {
            let (path, value) = x.split_once(' ').unwrap_or((x, ""));
            if value.is_empty() {
                // Emitted right after the fields below the same element, to keep the element order.
                let below = fields.iter().rposition(|f| f.path.starts_with(path));
                // The item that permissions belong to comes before the rules.
                let at = if path.starts_with("permissions/") { 0 } else { below.map_or(fields.len(), |i| i + 1) };
                fields.insert(at, Field { kind: "ensure".into(), ..Field::new(path.into(), String::new(), String::new(), "") });
            } else {
                fields.retain(|f| f.path != path);
                fields.push(Field {
                    kind: "const".into(),
                    value: value.into(),
                    ..Field::new(path.into(), String::new(), String::new(), "")
                });
            }
        }
        let fields: Vec<Value> = fields.into_iter().map(Field::json).collect();
        let optional = c.has("optional");
        let mut body = json!({ "format": "xml", "fields": fields });
        if c.has("as-json") {
            body = json!({ "format": "json", "media": "application/json", "fields": fields });
        }
        if optional {
            body["optional"] = true.into();
        }
        self.set("body", body);
    }

    fn walk(&mut self, node: &Node, path: &str, ty: &str, out: &mut Vec<Field>) {
        for (child, cty, list) in self.typed_children(node, ty) {
            let cpath = if path.is_empty() { child.name.clone() } else { format!("{path}/{}", child.name) };
            if child.name == "permissions" && child.children.iter().any(|c| c.name == "granteeCapabilities") {
                out.push(Field::new("permissions".into(), String::new(), String::new(), "grants"));
                continue;
            }
            let forced = |k: &str| self.c.all(k).any(|p| p == cpath);
            if (list || forced("many")) && !forced("one") {
                let keys = self.keys(child, &cpath, &cty);
                let name = kebab(&child.name);
                if let [only] = keys.as_slice() {
                    let short = if only.path.ends_with("@id") { format!("{name}-id") } else { name.clone() };
                    let mut f = Field::new(format!("{cpath}{}", only.path), short.clone(), short, "list");
                    f.values = only.values.clone();
                    out.push(f);
                } else {
                    let mut f = Field::new(cpath, name.clone(), name, "struct");
                    f.keys = keys;
                    out.push(f);
                }
                continue;
            }
            for (a, sample) in &child.attrs {
                let scalar = self.schema.attr(&cty, a).cloned();
                if scalar.is_none() {
                    eprintln!("note: {} {}: {cpath}@{a} is not in the XML schema", self.c.group, self.c.name);
                }
                let elem = kebab(&child.name);
                let long = format!("{elem}-{}", kebab(a));
                let short = if a == "id" { long.clone() } else { kebab(a) };
                let short = if path.is_empty() { kebab(a) } else { short };
                let mut f = Field::new(format!("{cpath}@{a}"), short, long, "string");
                f.top = path.is_empty();
                f.scalar(scalar.unwrap_or_default(), sample);
                out.push(f);
            }
            if child.children.is_empty() && (child.text.is_some() || child.attrs.is_empty()) {
                let sample = child.text.clone().unwrap_or_default();
                let n = kebab(&child.name);
                let mut f = Field::new(cpath.clone(), n.clone(), n, "string");
                let scalar = self.schema.types.get(&cty).and_then(|t| t.text.clone());
                f.scalar(scalar.unwrap_or_default(), &sample);
                out.push(f);
                continue;
            }
            self.walk(child, &cpath, &cty, out);
        }
    }

    /// Children in schema order, with their type and whether they repeat.
    fn typed_children<'n>(&mut self, node: &'n Node, ty: &str) -> Vec<(&'n Node, String, bool)> {
        let order = self.schema.types.get(ty).map(|t| t.children.clone()).unwrap_or_default();
        let mut out: Vec<(usize, &Node, String, bool)> = Vec::new();
        for c in &node.children {
            match order.iter().position(|o| o.name == c.name) {
                Some(i) => out.push((i, c, order[i].ty.clone(), order[i].list || c.repeated)),
                None => {
                    eprintln!("note: {} {}: <{}> is not in the XML schema of {ty}", self.c.group, self.c.name, c.name);
                    out.push((usize::MAX, c, String::new(), c.repeated));
                }
            }
        }
        // The request element offers a choice of sequences, so only the documented order is reliable there.
        if ty != "#tsRequest" {
            out.sort_by_key(|x| x.0);
        }
        out.into_iter().map(|(_, n, t, l)| (n, t, l)).collect()
    }

    /// Keys of a repeatable element; paths are relative to it.
    fn keys(&mut self, node: &Node, path: &str, ty: &str) -> Vec<Key> {
        let mut raw: Vec<(String, String, Scalar, usize)> = Vec::new();
        self.raw_keys(node, "", ty, 0, &mut raw);
        if raw.is_empty() {
            self.problems.push(format!("repeatable element {path} has no fields"));
        }
        let names: Vec<String> = raw.iter().map(|r| r.0.rsplit(['@', '/']).next().unwrap_or("").to_string()).collect();
        raw.iter()
            .enumerate()
            .map(|(i, (p, sample, scalar, depth))| {
                let clash = names.iter().filter(|n| **n == names[i]).count() > 1;
                let short = if names[i].is_empty() { node.name.clone() } else { names[i].clone() };
                let owner = p.trim_start_matches('/').split(['/', '@']).next().unwrap_or("");
                Key {
                    name: if clash && *depth > 0 && owner != short { format!("{owner}.{short}") } else { short.clone() },
                    path: p.clone(),
                    kind: kind_of(scalar, sample),
                    values: scalar.values.clone(),
                    desc: String::new(),
                }
            })
            .collect()
    }

    fn raw_keys(&mut self, node: &Node, path: &str, ty: &str, depth: usize, out: &mut Vec<(String, String, Scalar, usize)>) {
        for (a, sample) in &node.attrs {
            let scalar = self.schema.attr(ty, a).cloned();
            if scalar.is_none() {
                eprintln!("note: {} {}: {}@{a} is not in the XML schema", self.c.group, self.c.name, node.name);
            }
            out.push((format!("{path}@{a}"), sample.clone(), scalar.unwrap_or_default(), depth));
        }
        if node.children.is_empty() && node.attrs.is_empty() {
            let scalar = self.schema.types.get(ty).and_then(|t| t.text.clone()).unwrap_or_default();
            out.push((path.to_string(), node.text.clone().unwrap_or_default(), scalar, depth));
        }
        for (c, cty, _) in self.typed_children(node, ty) {
            self.raw_keys(c, &format!("{path}/{}", c.name), &cty, depth + 1, out);
        }
    }

    /// Picks the shortest unambiguous flag name for every field, and its help text.
    fn name_flags(&mut self, fields: &mut [Field]) {
        let mut taken: Vec<String> = Vec::new();
        for key in ["params", "query"] {
            for p in self.op.get(key).and_then(Value::as_array).into_iter().flatten() {
                taken.push(p["flag"].as_str().or(p["name"].as_str()).unwrap_or_default().into());
            }
        }
        let shorts: Vec<String> = fields.iter().map(|f| f.short.clone()).collect();
        for f in fields.iter_mut() {
            let element = f.path.split('@').next().unwrap_or_default();
            let given = self
                .c
                .named("flag", &f.path)
                .or_else(|| matches!(f.kind.as_str(), "list" | "struct").then(|| self.c.named("flag", element)).flatten());
            f.flag = match given {
                Some(n) => n.into(),
                None => {
                    let clash = shorts.iter().filter(|s| **s == f.short).count() > 1 && !f.top;
                    let name = if clash || taken.contains(&f.short) { &f.long } else { &f.short };
                    name.strip_suffix("-luid").map_or(name.clone(), |n| format!("{n}-id"))
                }
            };
            f.desc = describe(self.text(&f.flag), &f.note, &f.flag);
            for k in &mut f.keys {
                k.desc = self.text(&format!("{}.{}", f.flag, k.name));
            }
        }
        for d in self.c.all("flag") {
            let path = d.split(' ').next().unwrap_or_default();
            if !fields.iter().any(|f| f.path == path || f.path.split('@').next() == Some(path)) {
                self.problems.push(format!("no field at {path}"));
            }
        }
        for (i, f) in fields.iter().enumerate() {
            if f.flag.is_empty() {
                continue;
            }
            if taken.contains(&f.flag) || fields[..i].iter().any(|g| g.flag == f.flag) {
                self.problems.push(format!("flag --{} is ambiguous at {}", f.flag, f.path));
            }
        }
    }

    // ------------------------------------------------------------ JSON bodies

    fn json_fields(&mut self, schema: &Value) -> Vec<Value> {
        let mut fields = Vec::new();
        self.json_walk(schema, "", &mut fields);
        let drops: Vec<&str> = self.c.all("drop").collect();
        fields.retain(|f| !drops.contains(&f.path.as_str()));
        let params: Vec<String> = self
            .op
            .get("params")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| p["name"].as_str().map(String::from))
            .collect();
        for f in &mut fields {
            let name = param_name(&f.path);
            let fixed = self.c.named("const", &f.path).map(String::from);
            // The path already says which item is meant; the body repeats it without asking for it twice.
            if let Some(value) = fixed.or_else(|| params.contains(&name).then(|| format!("{{{name}}}"))) {
                f.number = f.kind == "int";
                f.kind = "const".into();
                f.value = value;
                f.short.clear();
                f.long.clear();
                f.desc.clear();
                f.required = false;
            }
        }
        let (fixed, mut fields): (Vec<_>, Vec<_>) = fields.into_iter().partition(|f| f.kind == "const");
        self.name_flags(&mut fields);
        fields.extend(fixed);
        fields.into_iter().map(Field::json).collect()
    }

    fn json_walk(&self, schema: &Value, prefix: &str, out: &mut Vec<Field>) {
        let required: Vec<&str> = schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        for (name, prop) in schema["properties"].as_object().into_iter().flatten() {
            let p = self.openapi.resolve(prop);
            let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let short = kebab(name);
            let long = if prefix.is_empty() { short.clone() } else { format!("{}-{short}", kebab(prefix)) };
            let mut f = Field::new(path.clone(), short, long, json_kind(&p));
            f.top = prefix.is_empty();
            f.values = enum_values(&p);
            f.required = prefix.is_empty() && required.contains(&name.as_str());
            if p["type"] == "array" {
                let item = self.openapi.resolve(&p["items"]);
                let props: Vec<(String, Value)> = item["properties"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, v)| (k.clone(), self.openapi.resolve(v)))
                    .collect();
                let flat = !props.is_empty() && props.iter().all(|(_, v)| json_kind(v) != "json");
                (f.kind, f.values) = match (props.is_empty() && json_kind(&item) != "json", flat) {
                    (true, _) => ("list".into(), enum_values(&item)),
                    (_, true) => ("struct".into(), vec![]),
                    _ => ("json".into(), vec![]),
                };
                if f.kind == "list" && f.short.ends_with("-ids") {
                    f.short.pop();
                    f.long.pop();
                }
                if f.kind == "struct" {
                    f.keys = props
                        .iter()
                        .map(|(k, v)| Key {
                            name: k.clone(),
                            path: k.clone(),
                            kind: json_kind(v).into(),
                            values: enum_values(v),
                            desc: String::new(),
                        })
                        .collect();
                }
            } else if f.kind == "json" && prefix.is_empty() {
                let props = p["properties"].as_object();
                let flat =
                    props.is_some_and(|o| !o.is_empty() && o.values().all(|v| json_kind(&self.openapi.resolve(v)) != "json"));
                if flat {
                    self.json_walk(&p, &path, out);
                    continue;
                }
            }
            if f.kind == "json" {
                // Deepest outline that still fits a help text.
                let shape = (1..=4).rev().map(|d| self.shape(&p, d)).find(|s| s.len() <= 420).unwrap_or_default();
                if !shape.is_empty() {
                    f.note = format!("Keys: {shape}");
                }
            }
            for k in &f.keys {
                let v = self.openapi.resolve(&self.openapi.resolve(&p["items"])["properties"][&k.name]);
                assert!(v["type"] != "array", "{path}: key {} is an array", k.name);
            }
            out.push(f);
        }
    }

    /// The keys of a JSON value: `{measure{field, aggregation}, filters[]{field}}`.
    fn shape(&self, schema: &Value, depth: usize) -> String {
        let s = self.openapi.resolve(schema);
        if s["type"] == "array" {
            return format!("[]{}", self.shape(&s["items"], depth));
        }
        let Some(props) = s["properties"].as_object().filter(|o| !o.is_empty() && depth > 0) else { return String::new() };
        let keys: Vec<String> = props.iter().map(|(k, v)| format!("{k}{}", self.shape(v, depth - 1))).collect();
        format!("{{{}}}", keys.join(", "))
    }
}

/// A help text with a note from the schema behind it.
fn describe(text: String, note: &str, flag: &str) -> String {
    match (text.is_empty(), note.is_empty()) {
        (_, true) => text,
        (true, _) => describe(human(flag), note, flag),
        _ if note.starts_with('(') => format!("{text} {note}"),
        _ => format!("{}. {note}", text.trim_end_matches('.')),
    }
}

fn json_kind(schema: &Value) -> &'static str {
    match schema["type"].as_str() {
        Some("boolean") => "bool",
        Some("integer") => "int",
        Some("number") => "number",
        Some("string") => "string",
        Some("array") if schema["items"]["type"] == "string" => "string",
        _ if schema["enum"].is_array() => "string",
        _ => "json",
    }
}

fn enum_values(schema: &Value) -> Vec<String> {
    let values: Vec<String> =
        schema["enum"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
    // Long lists (locales) would drown the help text.
    if values.len() > 30 {
        vec![]
    } else {
        values
    }
}

fn kind_of(s: &Scalar, sample: &str) -> String {
    let boolean = matches!(sample, "true" | "false") || sample.ends_with("-flag") && s.values.is_empty();
    match s.kind {
        Kind::Bool => "bool",
        Kind::Int => "int",
        Kind::String if boolean => "bool",
        Kind::String => "string",
    }
    .into()
}

struct Key {
    name: String,
    path: String,
    kind: String,
    values: Vec<String>,
    desc: String,
}

struct Field {
    path: String,
    flag: String,
    short: String,
    long: String,
    kind: String,
    desc: String,
    /// What the schema adds to the help text.
    note: String,
    values: Vec<String>,
    keys: Vec<Key>,
    value: String,
    required: bool,
    /// A fixed value that is a JSON number.
    number: bool,
    /// Attribute of the main element: keeps its short name when others clash.
    top: bool,
}

impl Field {
    fn new(path: String, short: String, long: String, kind: &str) -> Self {
        Field {
            path,
            short,
            long,
            desc: String::new(),
            note: String::new(),
            kind: kind.into(),
            flag: String::new(),
            values: vec![],
            keys: vec![],
            value: String::new(),
            required: false,
            number: false,
            top: false,
        }
    }

    fn scalar(&mut self, s: Scalar, sample: &str) {
        self.kind = kind_of(&s, sample);
        self.values = s.values;
        if let Some((_, note)) = sample.split_once(" [REMOVED ") {
            self.note = format!("(removed {})", note.trim_end_matches(']').to_lowercase().replace("api", "API"));
        }
    }

    fn json(self) -> Value {
        let mut o = Map::new();
        let mut put = |k: &str, v: Value| o.insert(k.into(), v);
        if !self.flag.is_empty() {
            put("flag", self.flag.clone().into());
        }
        put("path", self.path.into());
        put("kind", self.kind.into());
        if !self.desc.is_empty() {
            put("desc", self.desc.into());
        }
        if !self.values.is_empty() {
            put("values", self.values.into());
        }
        if !self.value.is_empty() {
            put("value", self.value.into());
        }
        if self.required {
            put("required", true.into());
        }
        if self.number {
            put("number", true.into());
        }
        if self.flag.contains("password") && !self.flag.contains("embed")
            || self.flag.ends_with("secret")
            || self.flag.ends_with("private-key")
        {
            put("secret", true.into());
        }
        if !self.keys.is_empty() {
            let keys: Vec<Value> = self
                .keys
                .into_iter()
                .map(|k| {
                    let mut v = json!({ "name": k.name, "path": k.path, "kind": k.kind });
                    if !k.values.is_empty() {
                        v["values"] = k.values.into();
                    }
                    if !k.desc.is_empty() {
                        v["desc"] = k.desc.into();
                    }
                    v
                })
                .collect();
            put("keys", keys.into());
        }
        o.into()
    }
}
