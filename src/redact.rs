//! Hides secrets in the request bodies that `--dry-run` shows.

use serde_json::Value;
use std::ops::Range;

const MASK: &str = "***";
const WORDS: [&str; 5] = ["password", "secret", "privatekey", "keychain", "jwt"];

/// Whether an attribute, element or JSON key with this name holds a secret.
fn is_secret(name: &str) -> bool {
    let n = squash(name);
    // `embedPassword` is a switch, and the items of a keychain list are masked one by one.
    let harmless = n.starts_with("embed") || n.ends_with("keychainlist");
    !harmless && (mentions_secret(name) || n.ends_with("token"))
}

fn mentions_secret(text: &str) -> bool {
    let t = squash(text);
    WORDS.iter().any(|w| t.contains(w))
}

/// `private_key`, `private-key` and `privateKey` are the same name.
fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// The document with every secret replaced, wherever it came from: an option, `--set` or `--body`.
pub fn redact(document: &str) -> String {
    let masked = if document.trim_start().starts_with('<') { xml(document) } else { json(document) };
    masked.unwrap_or_else(|| {
        // Without its structure there is no telling where a secret ends.
        if mentions_secret(document) {
            format!("[{} bytes, hidden: not valid XML or JSON, and may contain a secret]", document.len())
        } else {
            document.into()
        }
    })
}

fn json(document: &str) -> Option<String> {
    let mut v: Value = serde_json::from_str(document).ok()?;
    // Unchanged documents keep their formatting.
    Some(if mask(&mut v) { v.to_string() } else { document.into() })
}

/// Masks every secret below `v` and tells whether there was one.
fn mask(v: &mut Value) -> bool {
    let mut found = false;
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                if is_secret(k) && !x.is_boolean() && !x.is_null() {
                    *x = MASK.into();
                    found = true;
                } else {
                    found |= mask(x);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| found |= mask(x)),
        _ => {}
    }
    found
}

fn xml(document: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(document).ok()?;
    let mut secrets: Vec<Range<usize>> = Vec::new();
    for n in doc.descendants() {
        if n.ancestors().skip(1).any(|a| is_secret(a.tag_name().name())) {
            continue; // Part of the content that is replaced below.
        }
        if n.is_comment() && mentions_secret(n.text().unwrap_or_default()) {
            secrets.push(n.range());
        }
        let secret = n.is_element() && is_secret(n.tag_name().name());
        for a in n.attributes().filter(|a| secret || is_secret(a.name())) {
            let r = a.range();
            let quote = document[r.clone()].find(['"', '\''])?;
            secrets.push(r.start + quote + 1..r.end - 1);
        }
        if secret && n.has_children() {
            let r = n.range();
            // Attribute values may contain `>`, so the start tag ends after the last of them.
            let tag = n.attributes().map(|a| a.range().end).max().unwrap_or(r.start);
            let start = tag + document[tag..r.end].find('>')? + 1;
            secrets.push(start..r.start + document[r].rfind("</")?);
        }
    }
    secrets.sort_by_key(|r| r.start);
    let mut out = document.to_string();
    secrets.into_iter().rev().for_each(|r| out.replace_range(r, MASK));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_names_of_secrets() {
        for n in ["password", "clientSecret", "tls_certificate_private_key", "encryptedKeychain", "jwt", "apiToken"] {
            assert!(is_secret(n), "{n}");
        }
        for n in ["embedPassword", "personalAccessTokenName", "tokenEndpoint", "tls_certificate", "jwks_uri", "name"] {
            assert!(!is_secret(n), "{n}");
        }
    }

    #[test]
    fn masks_xml_and_keeps_the_rest() {
        let same = "<tsRequest>\n  <user name='a' embedPassword=\"true\"/>\n</tsRequest>";
        assert_eq!(redact(same), same);
        assert_eq!(
            redact("<r>\n <c name=\"n\" password = 'x&gt;1' embedPassword=\"true\"/><c password=\"\"/></r>"),
            "<r>\n <c name=\"n\" password = '***' embedPassword=\"true\"/><c password=\"***\"/></r>"
        );
        assert_eq!(
            redact("<r><encryptedKeychainList><encryptedKeychain>x</encryptedKeychain><encryptedKeychain>y</encryptedKeychain></encryptedKeychainList></r>"),
            "<r><encryptedKeychainList><encryptedKeychain>***</encryptedKeychain><encryptedKeychain>***</encryptedKeychain></encryptedKeychainList></r>"
        );
    }

    #[test]
    fn masks_the_whole_content_of_a_secret_element() {
        assert_eq!(
            redact("<r><password a=\">1\">x<![CDATA[y</z>]]>w</password></r>"),
            "<r><password a=\"***\">***</password></r>"
        );
        assert_eq!(redact("<r><secret><![CDATA[x]]></secret></r>"), "<r><secret>***</secret></r>");
        assert_eq!(redact("<r><secret>x<v id=\"y\">z</v></secret><password/></r>"), "<r><secret>***</secret><password/></r>");
        assert_eq!(redact("<r><!-- <c password=\"x\"/> --><!-- ok --></r>"), "<r>***<!-- ok --></r>");
    }

    #[test]
    fn masks_json_at_any_depth() {
        let same = "{\n  \"name\": \"x\", \"embed_password\": true }";
        assert_eq!(redact(same), same);
        assert_eq!(
            redact(r#"{"a":[{"client_secret":"x","n":1}],"password":7,"secret":{"value":"x"},"api_token":null}"#),
            r#"{"a":[{"client_secret":"***","n":1}],"password":"***","secret":"***","api_token":null}"#
        );
        assert_eq!(redact(r#"[{"jwt":"x"},{"jwt":"y"}]"#), r#"[{"jwt":"***"},{"jwt":"***"}]"#);
    }

    #[test]
    fn hides_what_it_cannot_read() {
        for broken in ["<r><c password=\"x\"></r>", "{\"password\":\"x\"", "\u{feff}<r password=\"x\"/>", "password=x"] {
            let out = redact(broken);
            assert!(out.contains("hidden") && !out.contains("x\""), "{out}");
        }
        assert_eq!(redact("plain text"), "plain text");
        assert_eq!(redact(""), "");
    }
}
