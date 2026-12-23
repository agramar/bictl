//! HTTP transport and multipart encoding.

use crate::error::{Error, Result};
use std::{
    fmt::Write as _,
    hash::{BuildHasher, Hasher},
    io::Read,
    time::Duration,
};

pub struct Client {
    agent: ureq::Agent,
    verbose: bool,
}

#[derive(Clone)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Payload>,
}

#[derive(Clone)]
pub struct Payload {
    pub content_type: String,
    pub data: Vec<u8>,
}

pub struct Response {
    pub status: u16,
    pub content_type: String,
    pub file_name: Option<String>,
    location: Option<String>,
    /// Seconds to wait before the next request, if the server says so.
    pub retry_after: Option<u64>,
    body: ureq::Body,
}

pub const TOKEN_HEADER: &str = "X-Tableau-Auth";

impl Client {
    pub fn new(timeout: u64, insecure: bool, verbose: bool) -> Self {
        let tls = ureq::tls::TlsConfig::builder()
            .provider(if cfg!(windows) { ureq::tls::TlsProvider::NativeTls } else { ureq::tls::TlsProvider::Rustls })
            // The system store, so that servers with a certificate from a company CA work.
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .disable_verification(insecure)
            .build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .user_agent(concat!("bictl/", env!("CARGO_PKG_VERSION")))
            .http_status_as_error(false)
            // Redirects are followed by `send`, which knows when the token may be passed on.
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(timeout)))
            .timeout_per_read(Some(Duration::from_secs(timeout)))
            .build()
            .new_agent();
        Client { agent, verbose }
    }

    pub fn send(&self, mut req: Request) -> Result<Response> {
        for _ in 0..5 {
            let res = self.once(&req)?;
            if !matches!(res.status, 301 | 302 | 303 | 307 | 308) {
                return Ok(res);
            }
            let Some(location) = &res.location else { return Ok(res) };
            let target = resolve(&req.url, location);
            if req.method != "GET" || req.url.starts_with("https:") && !target.starts_with("https:") {
                return Err(Error::Other(format!(
                    "{} redirects to {target}; sign in with that address as --server",
                    origin(&req.url)
                )));
            }
            if origin(&target) != origin(&req.url) {
                req.headers.retain(|(k, _)| k != TOKEN_HEADER);
            }
            req.url = target;
        }
        Err(Error::Other(format!("too many redirects from {}", req.url)))
    }

    fn once(&self, req: &Request) -> Result<Response> {
        let fail = |e: ureq::Error| Error::Other(format!("{} {}: {}", req.method, req.url, describe(&e)));
        let start = std::time::Instant::now();
        let (agent, url) = (&self.agent, &req.url);
        let res = match (req.method.as_str(), &req.body) {
            ("GET", None) => with_headers(agent.get(url), req).call(),
            ("DELETE", None) => with_headers(agent.delete(url), req).call(),
            (method, body) => {
                let b = match method {
                    "POST" => agent.post(url),
                    "PUT" => agent.put(url),
                    "PATCH" => agent.patch(url),
                    "DELETE" => agent.delete(url).force_send_body(),
                    _ => return Err(Error::Usage(format!("a {method} request with a body is not supported"))),
                };
                match body {
                    Some(p) => with_headers(b, req).header("Content-Type", &p.content_type).send(&p.data[..]),
                    None => with_headers(b, req).send_empty(),
                }
            }
        }
        .map_err(fail)?;
        let header = |n: &str| res.headers().get(n).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
        let out = Response {
            status: res.status().as_u16(),
            content_type: header("content-type").unwrap_or_default(),
            file_name: header("content-disposition").as_deref().and_then(disposition_name),
            location: header("location"),
            retry_after: header("retry-after").and_then(|v| v.trim().parse().ok()),
            body: res.into_body(),
        };
        if self.verbose {
            eprintln!("{} {} -> {} ({} ms)", req.method, req.url, out.status, start.elapsed().as_millis());
        }
        Ok(out)
    }
}

fn with_headers<T>(b: ureq::RequestBuilder<T>, req: &Request) -> ureq::RequestBuilder<T> {
    req.headers.iter().fold(b, |b, (k, v)| b.header(k, v))
}

impl Response {
    pub fn reader(&mut self) -> impl Read + '_ {
        self.body.with_config().limit(u64::MAX).reader()
    }

    pub fn text(&mut self) -> Result<String> {
        let mut bytes = Vec::new();
        self.reader().read_to_end(&mut bytes)?;
        Ok(String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
    }
}

fn describe(e: &ureq::Error) -> String {
    match e {
        ureq::Error::HostNotFound => "host not found".into(),
        ureq::Error::ConnectionFailed => "connection failed".into(),
        e => e.to_string(),
    }
}

fn origin(url: &str) -> &str {
    let start = url.find("://").map_or(0, |i| i + 3);
    url[start..].find(['/', '?', '#']).map_or(url, |i| &url[..start + i])
}

fn resolve(base: &str, location: &str) -> String {
    // A query may contain a whole address: /login?next=https://...
    let absolute = location.split_once("://").filter(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    });
    if let Some((scheme, rest)) = absolute {
        format!("{}://{rest}", scheme.to_ascii_lowercase())
    } else if let Some(rest) = location.strip_prefix("//") {
        format!("{}://{rest}", base.split("://").next().unwrap_or("https"))
    } else if location.starts_with('/') {
        format!("{}{location}", origin(base))
    } else {
        let dir = base.split(['?', '#']).next().unwrap_or(base);
        format!("{}/{location}", dir.rsplit_once('/').map_or(dir, |(d, _)| d))
    }
}

/// File name from `Content-Disposition`, without any directory the server may have put in it.
fn disposition_name(header: &str) -> Option<String> {
    let mut plain = None;
    let mut extended = None;
    let (mut quoted, mut escaped) = (false, false);
    let parts = header.split(|c| {
        quoted ^= c == '"' && !escaped;
        escaped = quoted && c == '\\' && !escaped;
        c == ';' && !quoted
    });
    for part in parts.map(str::trim) {
        let Some((k, v)) = part.split_once('=') else { continue };
        // Backslashes stay, because some servers send a whole Windows path without doubling them.
        let v = v.trim().trim_matches('"').replace("\\\"", "\"");
        match k.trim().to_ascii_lowercase().as_str() {
            "filename" => plain = Some(v),
            "filename*" => extended = v.splitn(3, '\'').nth(2).map(decode),
            _ => {}
        }
    }
    let name = extended.or(plain)?;
    let name: String = name
        .rsplit(['/', '\\'])
        .next()?
        .chars()
        .map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let name = name.trim().trim_end_matches('.');
    (!name.is_empty()).then(|| name.to_string())
}

/// Percent-encodes a path segment.
pub fn encode(s: &str) -> String {
    encode_except(s, "")
}

/// Percent-encodes a query value but keeps the separators of filter expressions readable.
pub fn encode_query(s: &str) -> String {
    encode_except(s, ":,/")
}

fn encode_except(s: &str, keep: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) || keep.as_bytes().contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Undoes percent-encoding.
pub fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A random (version 4) UUID for request ids and multipart boundaries.
pub fn uuid() -> String {
    let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    let (a, b) = (random(), random());
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        a >> 32,
        (a >> 16) & 0xffff,
        a & 0xfff,
        (b >> 48) & 0x3fff | 0x8000,
        b & 0xffff_ffff_ffff
    )
}

pub struct Part<'a> {
    pub name: &'a str,
    pub file_name: Option<&'a str>,
    pub content_type: &'a str,
    pub data: &'a [u8],
}

pub fn multipart(parts: &[Part]) -> Payload {
    let boundary = uuid().replace('-', "");
    let mut data = Vec::with_capacity(parts.iter().map(|p| p.data.len() + 256).sum());
    for p in parts {
        let file = p.file_name.map_or(String::new(), |n| format!("; filename=\"{}\"", header_file_name(n)));
        data.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"{file}\r\nContent-Type: {}\r\n\r\n",
                p.name, p.content_type
            )
            .as_bytes(),
        );
        data.extend_from_slice(p.data);
        data.extend_from_slice(b"\r\n");
    }
    data.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Payload { content_type: format!("multipart/mixed; boundary={boundary}"), data }
}

/// Tableau reads only the extension of this name, so anything a header cannot carry becomes `upload.ext`.
fn header_file_name(name: &str) -> String {
    if name.bytes().all(|b| (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\') {
        return name.into();
    }
    match name.rsplit_once('.') {
        Some((_, ext)) if ext.bytes().all(|b| b.is_ascii_alphanumeric()) => format!("upload.{ext}"),
        _ => "upload".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_urls() {
        assert_eq!(encode("a b/c:한"), "a%20b%2Fc%3A%ED%95%9C");
        assert_eq!(encode_query("name:in:[a,b+c]"), "name:in:%5Ba,b%2Bc%5D");
    }

    #[test]
    fn file_names_never_leave_the_directory() {
        let name = |s| disposition_name(s).unwrap();
        assert_eq!(name(r#"attachment; filename="Sales Q1.twbx""#), "Sales Q1.twbx");
        assert_eq!(name(r#"name="tableau_workbook"; filename="../../etc/passwd""#), "passwd");
        assert_eq!(name(r#"attachment; filename="C:\\Windows\\x.dll""#), "x.dll");
        assert_eq!(name("attachment; filename=\"a.twb\"; filename*=UTF-8''%EB%A7%A4%EC%B6%9C.twb"), "매출.twb");
        assert_eq!(disposition_name("attachment; filename=\"..\""), None);
        assert_eq!(name(r#"attachment; filename="Q1; Q2.twbx"; size=3"#), "Q1; Q2.twbx");
        assert_eq!(name(r#"attachment; filename="a\"; b.twb""#), "a_; b.twb");
        assert_eq!(name(r#"attachment; filename="C:\dir\x.dll""#), "x.dll");
        assert_eq!(name("attachment; filename=plain.csv; size=3"), "plain.csv");
    }

    #[test]
    fn resolves_redirects() {
        assert_eq!(resolve("http://a:80/x?y", "https://a/x"), "https://a/x");
        assert_eq!(resolve("https://a/x/y?z", "/q"), "https://a/q");
        assert_eq!(resolve("https://a/x/y?z", "q"), "https://a/x/q");
        assert_eq!(resolve("https://a/x", "/login?next=https://b/c"), "https://a/login?next=https://b/c");
        assert_eq!(resolve("https://a/x", "//b/c?u=https://d"), "https://b/c?u=https://d");
        assert_eq!(resolve("http://a/x", "HTTPS://b/c"), "https://b/c");
        assert_eq!(origin("https://a?x"), "https://a");
    }

    #[test]
    fn multipart_names_are_safe_in_headers() {
        assert_eq!(header_file_name("Sales.twbx"), "Sales.twbx");
        assert_eq!(header_file_name("매출.twbx"), "upload.twbx");
        assert_eq!(header_file_name("a\"\r\nX: y.twb"), "upload.twb");
    }

    #[test]
    fn uuids_are_version_4() {
        let u = uuid();
        assert_eq!((u.len(), &u[14..15]), (36, "4"));
        assert!("89ab".contains(&u[19..20]));
        assert_ne!(u, uuid());
    }
}
