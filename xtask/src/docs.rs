//! Reads methods out of the "API Reference - All Methods" page.

use regex::Regex;

/// `(METHOD, path, query)`; parameters are written `{name}`.
pub type Uri = (String, String, Vec<(String, String)>);

pub struct Method {
    pub id: String,
    pub title: String,
    pub uris: Vec<Uri>,
    /// `<tsRequest>` samples from the request body section.
    pub templates: Vec<String>,
    pub has_request_body: bool,
    pub paginated: bool,
    pub returns_job: bool,
    pub scopes: Vec<String>,
    pub version: String,
}

pub fn text(html: &str) -> String {
    let tags = Regex::new(r"<[^>]+>").unwrap();
    let ws = Regex::new(r"\s+").unwrap();
    ws.replace_all(&unescape(&tags.replace_all(html, "")), " ").trim().to_string()
}

pub fn unescape(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace('\u{a0}', " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#160;", " ")
        .replace("&amp;", "&")
}

pub fn category_pages(reference: &str) -> Vec<String> {
    let re = Regex::new(r"rest_api_ref_[a-z_]+\.htm").unwrap();
    let mut pages: Vec<String> = re.find_iter(reference).map(|m| m.as_str().to_string()).collect();
    pages.sort();
    pages.dedup();
    pages
}

/// Splits a page into `(anchor, title, body)` sections, one per `<h2>`.
pub fn sections(html: &str) -> Vec<(String, String, String)> {
    let h2 = Regex::new(r"(?s)<h2\b([^>]*)>(.*?)</h2>").unwrap();
    let id = Regex::new(r#"\bid="([^"]+)""#).unwrap();
    let heads: Vec<_> = h2.captures_iter(html).collect();
    let mut out = Vec::new();
    for (i, h) in heads.iter().enumerate() {
        let all = h.get(0).unwrap();
        let end = heads.get(i + 1).map_or(html.len(), |n| n.get(0).unwrap().start());
        if let Some(anchor) = id.captures(&h[1]) {
            out.push((anchor[1].to_string(), text(&h[2]), html[all.end()..end].to_string()));
        }
    }
    out
}

pub fn methods(reference: &str) -> Vec<Method> {
    let syntax = Regex::new(r#"(?s)<p[^>]*class="api-syntax"[^>]*>(.*?)</p>"#).unwrap();
    let job = Regex::new(r"&lt;job\s").unwrap();
    let mut out = Vec::new();
    for (id, title, body) in sections(reference) {
        let uris: Vec<_> = syntax.captures_iter(&body).filter_map(|c| uri(&c[1])).collect();
        if uris.is_empty() {
            continue;
        }
        let request = subsections(&body, r"(?i)^(.*request body|.*(cloud|server) request)$");
        let response = subsections(&body, r"(?i)^(response body|.*response)$");
        out.push(Method {
            templates: templates(&request),
            has_request_body: !text(&request).is_empty() && !text(&request).to_lowercase().starts_with("none"),
            paginated: response.contains("&lt;pagination"),
            returns_job: job.is_match(&response),
            scopes: scopes(&text(&body)),
            version: version(&body),
            id,
            title,
            uris,
        });
    }
    out
}

pub fn scopes(text: &str) -> Vec<String> {
    let re = Regex::new(r"tableau:[a-z_]+:[a-z_]+").unwrap();
    let mut found: Vec<String> = re.find_iter(text).map(|m| m.as_str().to_string()).collect();
    found.sort();
    found.dedup();
    found
}

fn uri(html: &str) -> Option<Uri> {
    let mark = Regex::new(r#"(?s)<span[^>]*class="api-placeholder"[^>]*>(.*?)</span>"#).unwrap();
    let marked = mark.replace_all(html, |c: &regex::Captures| format!("\u{1}{}\u{2}", text(&c[1])));
    let line = text(&marked).replace('\u{1}', "{").replace('\u{2}', "}");
    let line = line.trim_end_matches(';');
    let (method, rest) = line.split_once(' ')?;
    let rest = rest.trim().trim_start_matches("{server}").trim_start_matches('/');
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let query = query
        .split('&')
        .filter(|q| !q.is_empty())
        .map(|q| q.split_once('=').unwrap_or((q, "")))
        .map(|(k, v)| (k.replace(['{', '}'], ""), v.trim_matches(['{', '}', ' ']).to_string()))
        .collect();
    let path = path.trim_end_matches('/').split('/').map(segment).collect::<Vec<_>>().join("/");
    Some((method.to_string(), format!("/{path}"), query))
}

/// Normalizes one path segment; the markup of parameters is not consistent in the reference.
fn segment(s: &str) -> String {
    let marked = s.contains('{') || s.contains('<');
    let name = param_name(s);
    let known = Regex::new(r"^[a-z-]+-id$|^(api-version|content-type|revision-number|tag-name|capability-(name|mode)|site-name|content-url|pat-name|label-[a-z-]*name)$").unwrap();
    if Regex::new(r"^3\.\d+$").unwrap().is_match(&name) {
        return "{api-version}".into();
    }
    // `site-luidcustomviews` and friends: a slash is missing in the reference.
    if name == "site-idcustomviews" {
        return "{site-id}/customviews".into();
    }
    if marked && !s.contains(':') || known.is_match(&name) {
        format!("{{{name}}}")
    } else {
        s.replace(['{', '}'], "")
    }
}

/// `Site_LUID` -> `site-id`
pub fn param_name(s: &str) -> String {
    let s = s.trim_matches(['{', '}', '<', '>', ' ']).to_lowercase().replace(['_', ' '], "-");
    let s =
        s.split('-').map(|w| w.strip_suffix("luid").map_or(w.to_string(), |p| format!("{p}id"))).collect::<Vec<_>>().join("-");
    match s.as_str() {
        "virtualconnection-id" => "virtual-connection-id".into(),
        "dataacceleration-id" => "data-acceleration-id".into(),
        "workcopy-id" => "work-copy-id".into(),
        "idpool-uuid" => "identity-pool-uuid".into(),
        _ => s,
    }
}

fn subsections(body: &str, title: &str) -> String {
    let h4 = Regex::new(r"(?s)<h[345]\b[^>]*>(.*?)</h[345]>").unwrap();
    let want = Regex::new(title).unwrap();
    let heads: Vec<_> = h4.captures_iter(body).collect();
    let mut out = String::new();
    for (i, h) in heads.iter().enumerate() {
        if want.is_match(&text(&h[1])) {
            let end = heads.get(i + 1).map_or(body.len(), |n| n.get(0).unwrap().start());
            out.push_str(&body[h.get(0).unwrap().end()..end]);
        }
    }
    out
}

fn templates(request: &str) -> Vec<String> {
    let tags = Regex::new(r"<[^>]+>").unwrap();
    let source = unescape(&tags.replace_all(request, ""));
    let re = Regex::new(r"(?s)<tsRequest\b.*?</tsRequest>").unwrap();
    re.find_iter(&source).map(|m| m.as_str().to_string()).collect()
}

/// The paragraph that tells since when a method exists.
fn version(body: &str) -> String {
    let lead = Regex::new(r"(?is)<(b|strong|i|em)\b[^>]*>\s*Version:?\s*</\s*(b|strong|i|em)>:?(.*?)</p>").unwrap();
    match lead.captures(body) {
        Some(c) => text(&c[3]),
        None => text(&subsections(body, r"(?i)^version$")),
    }
}

/// Reduces a version paragraph to its facts: the first API version, and the releases it came with.
pub fn since(version: &str) -> String {
    let find = |re: &str| Regex::new(re).unwrap().captures(version);
    // "In Tableau Server 2020.2 (API 3.8) through 2021.4 (API 3.15) ..."
    if let Some(c) = find(r"^In Tableau Server [\d.]+ \(API ([\d.]+)\) through [\d.]+ \(API ([\d.]+)\)") {
        return format!("Requires API {} to {}", &c[1], &c[2]);
    }
    // "Introduced in Tableau Cloud June 2022 (API 3.16) and Tableau Server 2022.3 (API 3.17)."
    if let Some(c) = find(r"Cloud \w+ \d{4} \(API ([\d.]+)\).{0,30}Server [\d.]+ \(API ([\d.]+)\)").filter(|c| c[1] != c[2]) {
        return format!("Requires API {} on Tableau Cloud, API {} on Tableau Server", &c[1], &c[2]);
    }
    let cloud = find(r"Cloud ([A-Z][a-z]+ \d{4})").map(|c| c[1].to_string());
    let server = find(r"Server (\d{4}\.\d(?:\.\d)?)").map(|c| c[1].to_string());
    let Some(api) = find(r"(?i)\b(?:API|version) (\d\.\d+)").map(|c| c[1].to_string()) else {
        return cloud.map_or(String::new(), |c| format!("Requires Tableau Cloud {c}"));
    };
    let releases: Vec<String> = [cloud.map(|c| format!("Tableau Cloud {c}")), server.map(|s| format!("Tableau Server {s}"))]
        .into_iter()
        .flatten()
        .collect();
    if releases.is_empty() {
        format!("Requires API {api}")
    } else {
        format!("Requires API {api} ({})", releases.join(", "))
    }
}

/// The product a method is limited to; empty for both.
pub fn only(version: &str) -> &'static str {
    let missing =
        |what: &str| Regex::new(&format!("(?i)not (currently )?available for Tableau {what}")).unwrap().is_match(version);
    match (missing("Server"), missing("Cloud")) {
        (true, false) => "Tableau Cloud",
        (false, true) => "Tableau Server",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_reduced_to_facts() {
        for (text, fact) in [
            ("Version 3.5 and later. For more information, see REST API and Resource Versions.", "Requires API 3.5"),
            ("Available in API 3.21 (Tableau Cloud December 2023) and later.", "Requires API 3.21 (Tableau Cloud December 2023)"),
            (
                "Available in API 3.30 (Tableau Cloud November 2026/ Tableau Server 2026.3.1) and later.",
                "Requires API 3.30 (Tableau Cloud November 2026, Tableau Server 2026.3.1)",
            ),
            (
                "Introduced in Tableau Cloud June 2022 (API 3.16) and Tableau Server 2022.3 (API 3.17).",
                "Requires API 3.16 on Tableau Cloud, API 3.17 on Tableau Server",
            ),
            (
                "In Tableau Server 2020.2 (API 3.8) through 2021.4 (API 3.15) data acceleration is supported.",
                "Requires API 3.8 to 3.15",
            ),
            ("Available in Tableau Cloud September 2026 and later.", "Requires Tableau Cloud September 2026"),
            ("", ""),
        ] {
            assert_eq!(since(text), fact);
        }
    }

    #[test]
    fn products_are_recognized() {
        assert_eq!(only("Not available for Tableau Server."), "Tableau Cloud");
        assert_eq!(only("Not currently available for Tableau Server."), "Tableau Cloud");
        assert_eq!(only("API 3.19 and later. Not available for Tableau Cloud."), "Tableau Server");
        assert_eq!(only("Version 3.1 and later."), "");
    }
}
