//! Request templates: turns the `<tsRequest>` samples in the documentation into body fields.

use regex::Regex;

#[derive(Default, Clone, Debug)]
pub struct Node {
    pub name: String,
    /// Attribute name and the placeholder or sample value the documentation shows for it.
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    pub text: Option<String>,
    /// Appears more than once in a sample.
    pub repeated: bool,
}

impl Node {
    pub fn parse(source: &str) -> Result<Node, String> {
        let comments = Regex::new(r"(?s)<!--.*?-->").unwrap();
        let source = comments.replace_all(source, "");
        let tag = Regex::new(r#"(?s)<(/?)([A-Za-z][\w-]*)((?:[^<>"]|"[^"]*")*?)(/?)>"#).unwrap();
        let attr = Regex::new(r#"([\w-]+)\s*=\s*"([^"]*)""#).unwrap();
        let mut stack = vec![Node::default()];
        let mut last = 0;
        for c in tag.captures_iter(&source) {
            let all = c.get(0).unwrap();
            let between = source[last..all.start()].trim();
            last = all.end();
            if &c[1] == "/" {
                let mut node = stack.pop().unwrap();
                if node.name != c[2] {
                    return Err(format!("</{}> closes <{}>", &c[2], node.name));
                }
                if node.children.is_empty() && !between.is_empty() {
                    node.text = Some(between.to_string());
                }
                stack.last_mut().ok_or("unbalanced")?.add(node);
                continue;
            }
            let mut node = Node { name: c[2].to_string(), ..Node::default() };
            node.merge(Node {
                attrs: attr.captures_iter(&c[3]).map(|a| (a[1].to_string(), a[2].trim().to_string())).collect(),
                ..Node::default()
            });
            if &c[4] == "/" {
                stack.last_mut().unwrap().add(node);
            } else {
                stack.push(node);
            }
        }
        let mut root = stack.pop().unwrap();
        if !stack.is_empty() || root.children.len() != 1 {
            return Err(format!("<{}> is not closed", root.name));
        }
        Ok(root.children.remove(0))
    }

    fn add(&mut self, node: Node) {
        match self.children.iter_mut().find(|c| c.name == node.name) {
            Some(c) => {
                c.repeated = true;
                c.merge(node);
            }
            None => self.children.push(node),
        }
    }

    pub fn merge(&mut self, other: Node) {
        self.repeated |= other.repeated;
        self.text = self.text.take().or(other.text);
        for (k, v) in other.attrs {
            // `WeekDay` next to `weekDay` is a typo in the reference.
            if !self.attrs.iter().any(|(n, _)| n.eq_ignore_ascii_case(&k)) {
                self.attrs.push((k, v));
            }
        }
        for c in other.children {
            match self.children.iter_mut().find(|x| x.name == c.name) {
                Some(x) => x.merge(c),
                None => self.children.push(c),
            }
        }
    }

    pub fn remove(&mut self, path: &str) -> bool {
        let (elems, attr) = path.split_once('@').map_or((path, None), |(e, a)| (e, Some(a)));
        let mut node = self;
        let parts: Vec<&str> = elems.split('/').filter(|s| !s.is_empty()).collect();
        let walk = if attr.is_some() { parts.len() } else { parts.len() - 1 };
        for p in &parts[..walk] {
            match node.children.iter_mut().find(|c| c.name == *p) {
                Some(c) => node = c,
                None => return false,
            }
        }
        match attr {
            Some(a) => {
                let n = node.attrs.len();
                node.attrs.retain(|(k, _)| k != a);
                n != node.attrs.len()
            }
            None => {
                let n = node.children.len();
                node.children.retain(|c| c.name != parts[walk]);
                n != node.children.len()
            }
        }
    }
}

/// `serverAddress` -> `server-address`, `is_ssl_enabled` -> `is-ssl-enabled`
pub fn kebab(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' || c == ' ' || c == '-' {
            out.push('-');
            continue;
        }
        if c.is_uppercase() && i > 0 {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            if prev.is_lowercase() || prev.is_numeric() || (prev.is_uppercase() && next_lower) {
                out.push('-');
            }
        }
        out.extend(c.to_lowercase());
    }
    out.replace("o-auth", "oauth")
}
