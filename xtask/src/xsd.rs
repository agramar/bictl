//! The parts of the REST API XML schema the CLI needs: element nesting, repetition and types.

use crate::Result;
use roxmltree::{Document, Node};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

const XS: &str = "http://www.w3.org/2001/XMLSchema";

#[derive(Default, Clone, Debug)]
pub struct Type {
    pub attrs: Vec<(String, Scalar)>,
    pub children: Vec<Child>,
    /// Type of the element's own text, for elements with simple content.
    pub text: Option<Scalar>,
}

#[derive(Clone, Debug)]
pub struct Child {
    pub name: String,
    pub ty: String,
    pub list: bool,
}

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Scalar {
    pub kind: Kind,
    pub values: Vec<String>,
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    #[default]
    String,
    Bool,
    Int,
}

pub struct Schema {
    pub types: BTreeMap<String, Type>,
}

impl Schema {
    pub fn parse(source: &str) -> Result<Self> {
        let doc = Document::parse(source)?;
        let root = doc.root_element();
        let mut simple = BTreeMap::new();
        for n in xs(root, "simpleType") {
            simple.insert(n.attribute("name").unwrap_or_default().to_string(), n);
        }
        let mut b = Builder { root, simple, types: BTreeMap::new() };
        for n in xs(root, "complexType") {
            let name = n.attribute("name").unwrap_or_default().to_string();
            let ty = b.complex(n, &name);
            b.types.insert(name, ty);
        }
        for n in xs(root, "element") {
            let name = n.attribute("name").unwrap_or_default();
            if let Some(c) = xs(n, "complexType").next() {
                let key = format!("#{name}");
                let ty = b.complex(c, &key);
                b.types.insert(key, ty);
            }
        }
        Ok(Schema { types: b.types })
    }

    pub fn attr(&self, ty: &str, name: &str) -> Option<&Scalar> {
        self.types.get(ty)?.attrs.iter().find(|(n, _)| n == name).map(|(_, s)| s)
    }

    /// Compact form embedded in the CLI: `{type: {a: {attr: "b"|"i"}, c: {child: "[]type"}}}`.
    pub fn to_json(&self) -> Value {
        let code = |k: Kind| match k {
            Kind::Bool => "b",
            Kind::Int => "i",
            Kind::String => "s",
        };
        let mut out = Map::new();
        for (name, ty) in &self.types {
            let mut o = Map::new();
            let attrs: Map<_, _> =
                ty.attrs.iter().filter(|(_, s)| s.kind != Kind::String).map(|(n, s)| (n.clone(), json!(code(s.kind)))).collect();
            if !attrs.is_empty() {
                o.insert("a".into(), attrs.into());
            }
            let children: Map<_, _> = ty
                .children
                .iter()
                .map(|c| (c.name.clone(), json!(format!("{}{}", if c.list { "[]" } else { "" }, c.ty))))
                .collect();
            if !children.is_empty() {
                o.insert("c".into(), children.into());
            }
            if let Some(t) = &ty.text {
                o.insert("t".into(), json!(code(t.kind)));
            }
            out.insert(name.clone(), o.into());
        }
        out.into()
    }
}

fn xs<'a, 'i>(n: Node<'a, 'i>, tag: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    n.children().filter(move |c| c.has_tag_name((XS, tag)))
}

struct Builder<'a, 'i> {
    root: Node<'a, 'i>,
    simple: BTreeMap<String, Node<'a, 'i>>,
    types: BTreeMap<String, Type>,
}

impl<'a, 'i> Builder<'a, 'i> {
    fn complex(&mut self, n: Node<'a, 'i>, key: &str) -> Type {
        let mut ty = Type::default();
        self.collect(n, key, false, &mut ty);
        ty
    }

    fn collect(&mut self, n: Node<'a, 'i>, key: &str, repeated: bool, ty: &mut Type) {
        for c in n.children().filter(Node::is_element) {
            let list = repeated || matches!(c.attribute("maxOccurs"), Some(m) if m != "1");
            match c.tag_name().name() {
                "attribute" => {
                    let scalar = match c.attribute("type") {
                        Some(t) => self.scalar(t),
                        None => xs(c, "simpleType").next().map_or_else(Scalar::default, |s| self.restriction(s)),
                    };
                    if let Some(name) = c.attribute("name") {
                        ty.attrs.push((name.into(), scalar));
                    }
                }
                "element" => {
                    let Some(name) = c.attribute("name") else { continue };
                    let child = match c.attribute("type") {
                        Some(t) => self.reference(t),
                        None => {
                            let inner = format!("{key}/{name}");
                            let t = match xs(c, "complexType").next() {
                                Some(x) => self.complex(x, &inner),
                                None => Type { text: xs(c, "simpleType").next().map(|s| self.restriction(s)), ..Type::default() },
                            };
                            self.types.insert(inner.clone(), t);
                            inner
                        }
                    };
                    match ty.children.iter_mut().find(|x| x.name == name) {
                        Some(existing) => existing.list = true,
                        None => ty.children.push(Child { name: name.into(), ty: child, list }),
                    }
                }
                "extension" | "restriction" => {
                    if let Some(base) = c.attribute("base") {
                        if let Some(node) = xs(self.root, "complexType").find(|x| x.attribute("name") == Some(base)) {
                            self.collect(node, key, repeated, ty);
                        } else {
                            ty.text = Some(self.scalar(base));
                        }
                    }
                    self.collect(c, key, repeated, ty);
                }
                tag @ ("group" | "attributeGroup") => {
                    if let Some(r) = c.attribute("ref") {
                        let found = self.root.children().find(|x| x.tag_name().name() == tag && x.attribute("name") == Some(r));
                        if let Some(node) = found {
                            self.collect(node, key, list, ty);
                        }
                    }
                }
                "sequence" | "choice" | "all" | "complexContent" | "simpleContent" => self.collect(c, key, list, ty),
                _ => {}
            }
        }
    }

    /// Name of the type an element refers to; simple types become leaf types.
    fn reference(&mut self, t: &str) -> String {
        if xs(self.root, "complexType").any(|x| x.attribute("name") == Some(t)) {
            return t.into();
        }
        let scalar = self.scalar(t);
        self.types.entry(t.into()).or_insert(Type { text: Some(scalar), ..Type::default() });
        t.into()
    }

    fn scalar(&self, t: &str) -> Scalar {
        let kind = match t.trim_start_matches("xs:") {
            "boolean" => Kind::Bool,
            "int" | "integer" | "long" | "short" | "nonNegativeInteger" | "positiveInteger" => Kind::Int,
            _ => return self.simple.get(t).map_or_else(Scalar::default, |n| self.restriction(*n)),
        };
        Scalar { kind, values: vec![] }
    }

    fn restriction(&self, simple: Node<'a, 'i>) -> Scalar {
        if let Some(r) = xs(simple, "restriction").next() {
            let base = r.attribute("base").map_or_else(Scalar::default, |b| self.scalar(b));
            let values = xs(r, "enumeration").filter_map(|e| e.attribute("value")).map(String::from).collect();
            return Scalar { kind: base.kind, values };
        }
        if let Some(u) = xs(simple, "union").next() {
            let parts: Vec<Scalar> = xs(u, "simpleType").map(|s| self.restriction(s)).collect();
            // Listing only some members of a union would be misleading.
            return if parts.iter().all(|p| !p.values.is_empty()) {
                Scalar { kind: Kind::String, values: parts.into_iter().flat_map(|p| p.values).collect() }
            } else {
                Scalar::default()
            };
        }
        Scalar::default()
    }
}
