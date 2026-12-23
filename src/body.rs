//! Request bodies: a small tree that is filled from flags and written as XML or JSON.

use crate::{
    catalog::{Body, Field, Format, Key},
    error::{Error, Result},
};
use serde_json::{Map, Value};

#[derive(Default, Debug, Clone)]
struct Node {
    name: String,
    attrs: Vec<(String, Value)>,
    children: Vec<Node>,
    text: Option<Value>,
    /// Serialized as a JSON array even when it occurs once.
    list: bool,
}

pub struct Builder {
    format: Format,
    root: Node,
}

/// Values given for a permission rule set.
#[derive(Default)]
pub struct Grants {
    pub users: Vec<String>,
    pub groups: Vec<String>,
    pub group_sets: Vec<String>,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

impl Builder {
    pub fn new(format: Format) -> Self {
        Builder { format, root: Node { name: "tsRequest".into(), ..Node::default() } }
    }

    pub fn is_empty(&self) -> bool {
        self.root.attrs.is_empty() && self.root.children.is_empty()
    }

    pub fn scalar(&mut self, field: &Field, raw: &str) -> Result<()> {
        let v = typed(&field.kind, raw).map_err(|e| Error::Usage(format!("--{}: {e}", field.flag)))?;
        self.root.set(&field.path, v);
        Ok(())
    }

    /// Adds one element (or array item) per value.
    pub fn list(&mut self, field: &Field, values: &[String]) {
        for v in values {
            let (elem, attr) = split_attr(&field.path);
            let item = self.root.append(elem);
            match attr {
                Some(a) => item.attrs.push((a.into(), v.clone().into())),
                None => item.text = Some(v.clone().into()),
            }
        }
    }

    pub fn structure(&mut self, field: &Field, raw: &str) -> Result<()> {
        let err = |m: String| Error::Usage(format!("--{}: {m}", field.flag));
        let item = self.root.append(&field.path);
        for (name, raw) in pairs(raw, &field.keys).map_err(err)? {
            let key = field.keys.iter().find(|k| k.name.eq_ignore_ascii_case(&name)).ok_or_else(|| {
                let known: Vec<&str> = field.keys.iter().map(|k| k.name.as_str()).collect();
                err(format!("unknown key '{name}', expected one of: {}", known.join(", ")))
            })?;
            let v = typed(&key.kind, &raw).map_err(|e| err(format!("{name}: {e}")))?;
            let path = key.path.trim_start_matches('/');
            let (elem, attr) = split_attr(path);
            // The same key twice repeats the element: valueList=1,valueList=2.
            if attr.is_none() && elem.contains("valueList") {
                item.append(elem).text = Some(v);
            } else if item.has(path) {
                return Err(err(format!("{name} is given twice")));
            } else {
                item.set(path, v);
            }
        }
        Ok(())
    }

    pub fn grants(&mut self, g: &Grants) -> Result<()> {
        let grantees = [("user", &g.users), ("group", &g.groups), ("groupSet", &g.group_sets)];
        if grantees.iter().all(|(_, ids)| ids.is_empty()) {
            return Err(Error::Usage("name at least one --user-id, --group-id or --group-set-id".into()));
        }
        if g.allow.is_empty() && g.deny.is_empty() {
            return Err(Error::Usage("name at least one capability with --allow or --deny".into()));
        }
        for (kind, ids) in grantees {
            for id in ids {
                let rule = self.root.append("permissions/granteeCapabilities");
                rule.enter(kind).attrs.push(("id".into(), id.clone().into()));
                for (mode, names) in [("Allow", &g.allow), ("Deny", &g.deny)] {
                    for name in names {
                        let c = rule.append("capabilities/capability");
                        c.attrs.push(("name".into(), name.clone().into()));
                        c.attrs.push(("mode".into(), mode.into()));
                    }
                }
            }
        }
        Ok(())
    }

    /// Creates an element that must be present even when it is empty.
    pub fn ensure(&mut self, path: &str) {
        self.root.enter(path);
    }

    /// Adds a fixed value, but only next to values the user supplied, and not if `--set` has given another one.
    pub fn constant(&mut self, path: &str, value: Value) {
        let (elem, attr) = split_attr(path);
        let wanted = if attr.is_some() { self.root.find(elem).is_some() } else { !self.is_empty() };
        if wanted && !self.root.has(path) {
            self.root.set(path, value);
        }
    }

    /// `--set PATH=VALUE`
    pub fn assign(&mut self, raw: &str) -> Result<()> {
        let (path, value) = raw
            .split_once('=')
            .filter(|(p, _)| !p.is_empty())
            .ok_or_else(|| Error::Usage(format!("--set {raw}: expected PATH=VALUE")))?;
        let v = match self.format {
            Format::Xml => value.into(),
            Format::Json => serde_json::from_str(value).unwrap_or_else(|_| value.into()),
        };
        self.root.set(path, v);
        Ok(())
    }

    pub fn finish(&self) -> String {
        match self.format {
            Format::Xml => {
                let mut out = String::new();
                self.root.xml(&mut out);
                out
            }
            Format::Json => self.root.json().to_string(),
        }
    }
}

impl Node {
    fn enter(&mut self, path: &str) -> &mut Node {
        path.split('/').filter(|s| !s.is_empty()).fold(self, |node, step| {
            let (name, index) = match step.strip_suffix(']').and_then(|s| s.split_once('[')) {
                Some((n, i)) => (n, i.parse().ok()),
                None => (step, None),
            };
            let nth = index.unwrap_or(0);
            let found: Vec<usize> = node.children.iter().enumerate().filter(|(_, c)| c.name == name).map(|(i, _)| i).collect();
            let at = match found.get(nth) {
                Some(&i) => i,
                None => {
                    // `views/view[2]` with a single view present appends the next one.
                    node.children.push(Node { name: name.into(), list: index.is_some(), ..Node::default() });
                    node.children.len() - 1
                }
            };
            &mut node.children[at]
        })
    }

    fn find(&self, path: &str) -> Option<&Node> {
        path.split('/').filter(|s| !s.is_empty()).try_fold(self, |node, step| node.children.iter().find(|c| c.name == step))
    }

    /// Whether the attribute or element at `path` has a value.
    fn has(&self, path: &str) -> bool {
        let (elem, attr) = split_attr(path);
        self.find(elem).is_some_and(|n| match attr {
            Some(a) => n.attrs.iter().any(|(k, _)| k == a),
            None => n.text.is_some(),
        })
    }

    /// Adds another element at `path`, creating its parents.
    fn append(&mut self, path: &str) -> &mut Node {
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let node = self.enter(parent);
        node.children.push(Node { name: name.into(), list: true, ..Node::default() });
        node.children.last_mut().unwrap()
    }

    fn set(&mut self, path: &str, v: Value) {
        let (elem, attr) = split_attr(path);
        let node = self.enter(elem);
        match attr {
            Some(a) => match node.attrs.iter_mut().find(|(n, _)| n == a) {
                Some((_, old)) => *old = v,
                None => node.attrs.push((a.into(), v)),
            },
            None => node.text = Some(v),
        }
    }

    fn xml(&self, out: &mut String) {
        out.push('<');
        out.push_str(&self.name);
        for (k, v) in &self.attrs {
            out.push_str(&format!(" {k}=\"{}\"", escape(&plain(v))));
        }
        if self.children.is_empty() && self.text.is_none() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        if let Some(t) = &self.text {
            out.push_str(&escape(&plain(t)));
        }
        self.children.iter().for_each(|c| c.xml(out));
        out.push_str(&format!("</{}>", self.name));
    }

    fn json(&self) -> Value {
        if let Some(t) = &self.text {
            return t.clone();
        }
        let mut o = Map::new();
        for (k, v) in &self.attrs {
            o.insert(k.clone(), v.clone());
        }
        for c in &self.children {
            let v = c.json();
            match o.get_mut(&c.name) {
                Some(Value::Array(a)) => a.push(v),
                Some(old) => *old = Value::Array(vec![old.take(), v]),
                None if c.list => {
                    o.insert(c.name.clone(), Value::Array(vec![v]));
                }
                None => {
                    o.insert(c.name.clone(), v);
                }
            }
        }
        o.into()
    }
}

/// Fields that must be sent whenever the command runs.
pub fn fixed<'a>(body: &'a Body) -> impl Iterator<Item = &'a Field> + 'a {
    body.fields.iter().filter(|f| f.kind == "const" || f.kind == "ensure")
}

fn split_attr(path: &str) -> (&str, Option<&str>) {
    path.split_once('@').map_or((path, None), |(e, a)| (e, Some(a)))
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            // Other control characters cannot be represented in XML 1.0.
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn typed(kind: &str, raw: &str) -> std::result::Result<Value, String> {
    match kind {
        "bool" => match raw.to_ascii_lowercase().as_str() {
            "true" | "" => Ok(true.into()),
            "false" => Ok(false.into()),
            _ => Err(format!("'{raw}' is not true or false")),
        },
        "int" => raw.parse::<i64>().map(Value::from).map_err(|_| format!("'{raw}' is not a whole number")),
        "number" => raw.parse::<f64>().map(Value::from).map_err(|_| format!("'{raw}' is not a number")),
        "json" => serde_json::from_str(raw).map_err(|e| format!("invalid JSON: {e}")),
        _ => Ok(raw.into()),
    }
}

/// Parses `key=value,key="a,b"`, a JSON object, or a bare value when there is a single key.
fn pairs(raw: &str, keys: &[Key]) -> std::result::Result<Vec<(String, String)>, String> {
    if raw.trim_start().starts_with('{') {
        let o: Map<String, Value> = serde_json::from_str(raw).map_err(|e| format!("invalid JSON: {e}"))?;
        return Ok(o
            .into_iter()
            .flat_map(|(k, v)| match v {
                Value::Array(a) => a.iter().map(|x| (k.clone(), plain(x))).collect(),
                v => vec![(k, plain(&v))],
            })
            .collect());
    }
    if let [only] = keys {
        if !raw.starts_with(&format!("{}=", only.name)) {
            return Ok(vec![(only.name.clone(), raw.into())]);
        }
    }
    let mut out: Vec<(String, String)> = Vec::new();
    let mut chars = raw.chars().peekable();
    while chars.peek().is_some() {
        let mut key = String::new();
        loop {
            match chars.next() {
                Some('=') => break,
                Some(',') | None => {
                    // What follows a comma may be the rest of a password, so it is not repeated here.
                    return Err(match out.last() {
                        Some((last, _)) => format!("expected KEY=VALUE after {last}; quote values with commas: {last}=\"a,b\""),
                        None => format!("expected KEY=VALUE, found '{}'", key.trim()),
                    });
                }
                Some(c) => key.push(c),
            }
        }
        let mut value = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            loop {
                match chars.next() {
                    Some('"') if chars.peek() == Some(&'"') => {
                        chars.next();
                        value.push('"');
                    }
                    Some('"') => break,
                    Some(c) => value.push(c),
                    None => return Err(format!("{key}: missing closing quote")),
                }
            }
            if !matches!(chars.next(), Some(',') | None) {
                return Err(format!("{key}: expected a comma after the closing quote"));
            }
        } else {
            for c in chars.by_ref() {
                if c == ',' {
                    break;
                }
                value.push(c);
            }
        }
        out.push((key.trim().into(), value));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(kind: &str, path: &str, keys: &[(&str, &str, &str)]) -> Field {
        Field {
            flag: "f".into(),
            path: path.into(),
            kind: kind.into(),
            keys: keys
                .iter()
                .map(|(n, p, k)| Key {
                    name: n.to_string(),
                    path: p.to_string(),
                    kind: k.to_string(),
                    values: vec![],
                    desc: String::new(),
                })
                .collect(),
            ..Field::default()
        }
    }

    const CONNECTION: &[(&str, &str, &str)] = &[
        ("serverAddress", "@serverAddress", "string"),
        ("serverPort", "@serverPort", "int"),
        ("password", "/connectionCredentials@password", "string"),
    ];

    #[test]
    fn writes_nested_xml_and_escapes_values() {
        let mut b = Builder::new(Format::Xml);
        b.scalar(&field("string", "workbook@name", &[]), "R&D \"<1>\"").unwrap();
        b.structure(&field("struct", "workbook/connections/connection", CONNECTION), "serverAddress=db,password=\"a,\"\"b\"")
            .unwrap();
        b.scalar(&field("string", "workbook/project@id", &[]), "p1").unwrap();
        assert_eq!(
            b.finish(),
            "<tsRequest><workbook name=\"R&amp;D &quot;&lt;1&gt;&quot;\"><connections><connection serverAddress=\"db\">\
             <connectionCredentials password=\"a,&quot;b\"/></connection></connections><project id=\"p1\"/></workbook></tsRequest>"
        );
    }

    #[test]
    fn writes_typed_json() {
        let mut b = Builder::new(Format::Json);
        b.scalar(&field("bool", "enabled", &[]), "false").unwrap();
        b.scalar(&field("int", "oidc/read_timeout", &[]), "30").unwrap();
        b.scalar(&field("json", "specification", &[]), r#"{"filters":[]}"#).unwrap();
        b.list(&field("list", "metric_ids", &[]), &["a".into()]);
        b.structure(&field("struct", "items", &[("contentLuid", "contentLuid", "string")]), "x").unwrap();
        b.assign("goals/target[0]/value=5").unwrap();
        assert_eq!(
            b.finish(),
            r#"{"enabled":false,"oidc":{"read_timeout":30},"specification":{"filters":[]},"metric_ids":["a"],"items":[{"contentLuid":"x"}],"goals":{"target":[{"value":5}]}}"#
        );
    }

    #[test]
    fn repeats_grants_per_grantee() {
        let mut b = Builder::new(Format::Xml);
        let g = Grants { users: vec!["u".into()], groups: vec!["g".into()], allow: vec!["Read".into()], ..Grants::default() };
        b.grants(&g).unwrap();
        assert_eq!(b.finish().matches("<capability name=\"Read\" mode=\"Allow\"/>").count(), 2);
        assert!(b.finish().contains("<group id=\"g\"/>"));
    }

    #[test]
    fn constants_follow_user_values() {
        let mut b = Builder::new(Format::Xml);
        b.constant("rule@mode", "add".into());
        assert!(b.is_empty());
        b.list(&field("list", "rule/project@id", &[]), &["p".into()]);
        b.constant("rule@mode", "add".into());
        assert_eq!(b.finish(), "<tsRequest><rule mode=\"add\"><project id=\"p\"/></rule></tsRequest>");
    }

    #[test]
    fn nothing_is_written_twice() {
        let mut b = Builder::new(Format::Xml);
        b.assign("rule@mode=mine").unwrap();
        b.constant("rule@mode", "add".into());
        assert_eq!(b.finish(), "<tsRequest><rule mode=\"mine\"/></tsRequest>");
        let mut b = Builder::new(Format::Json);
        b.assign("id=5").unwrap();
        b.constant("id", 3.into());
        assert_eq!(b.finish(), r#"{"id":5}"#);

        let c = field("struct", "connection", CONNECTION);
        for twice in ["serverAddress=a,serverAddress=b", "password=a,password=b", r#"{"serverPort":[1,2]}"#] {
            let e = Builder::new(Format::Xml).structure(&c, twice).unwrap_err().to_string();
            assert!(e.contains("is given twice"), "{e}");
        }
        let list = field("struct", "items", &[("ios", "/iosConfig/valueList", "string"), ("id", "itemId", "string")]);
        let mut b = Builder::new(Format::Json);
        b.structure(&list, "ios=1,ios=2,id=x").unwrap();
        assert_eq!(b.finish(), r#"{"items":[{"iosConfig":{"valueList":["1","2"]},"itemId":"x"}]}"#);
        assert!(b.structure(&list, "id=x,id=y").is_err());
    }

    #[test]
    fn rejects_bad_values() {
        let mut b = Builder::new(Format::Xml);
        assert!(b.scalar(&field("int", "a@b", &[]), "x").is_err());
        let c = field("struct", "connection", CONNECTION);
        assert!(b.structure(&c, "nope=1").unwrap_err().to_string().contains("serverAddress, serverPort, password"));
        assert!(b.structure(&c, "serverAddress").is_err());
        assert!(b.structure(&c, "password=\"x").is_err());
        let e = b.structure(&c, "password=ab,cd").unwrap_err().to_string();
        assert!(e.contains("password=\"a,b\"") && !e.contains("cd"), "{e}");
    }
}
