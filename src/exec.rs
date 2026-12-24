//! Turns the arguments of a command into a request and handles the response.

use crate::{
    body::{self, Builder, Grants},
    catalog::{Format, Operation},
    error::{Error, Result},
    http::{decode as decode_percent, encode, encode_query, multipart, uuid, Part, Payload, Request, Response, TOKEN_HEADER},
    names::{self, Names},
    output,
    redact::redact,
    session::{api_error, decode, parse, Context, Output, Session},
};
use clap::ArgMatches;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions, Permissions},
    io::{IsTerminal, Read, Write},
    path::Path,
    time::{Duration, Instant},
};

/// The largest file Tableau accepts in a single publish request.
const SINGLE_REQUEST_LIMIT: u64 = 64 * 1024 * 1024;
const MAX_CHUNKS: u64 = 1000;

/// Paths for `bictl api post` that only answer queries.
const READING_PATHS: &[&str] = &[
    "api/metadata/graphql",
    "api/v1/vizql-data-service/query-datasource",
    "api/v1/vizql-data-service/read-metadata",
    "api/v1/vizql-data-service/get-datasource-model",
    "api/v1/vizql-data-service/list-supported-functions",
    "api/v1/vizql-data-service/user-has-query-permissions",
];

struct Upload {
    path: String,
    name: String,
    size: u64,
    chunk: usize,
}

/// A request that still lacks the session.
struct Plan<'a> {
    op: &'a Operation,
    path: HashMap<String, String>,
    query: Vec<(String, String)>,
    accept: String,
    headers: Vec<(String, String)>,
    body: Option<Payload>,
    upload: Option<Upload>,
    /// What `--dry-run` shows as the body, without secrets.
    preview: String,
}

/// Stops a command that may change something in read-only mode. `--dry-run` sends nothing, so it stays possible.
fn guard(ctx: &Context, command: &str, reads: bool) -> Result<()> {
    if reads || ctx.g.dry_run {
        return Ok(());
    }
    let source = if ctx.g.read_only {
        "--read-only or BICTL_READ_ONLY".to_string()
    } else if ctx.profile_is_read_only()? {
        format!("profile '{}'", ctx.g.profile)
    } else {
        return Ok(());
    };
    Err(Error::Usage(format!("read-only mode is on ({source}), so `bictl {command}` was not sent; --dry-run shows the request")))
}

/// The same decision for `bictl api`, where only the method and the path are known.
fn only_reads(method: &str, path: &str) -> bool {
    let path = path.split(['?', '#']).next().unwrap_or_default().trim_matches('/');
    match method {
        "GET" => {
            // Another spelling may be the same path for the server.
            let mut plain = path.to_string();
            loop {
                let next = decode_percent(&plain);
                if next == plain {
                    break;
                }
                plain = next;
            }
            let plain = plain.to_lowercase();
            let parts = plain.split(['/', '\\']).map(|p| p.split([';', '?', '#']).next().unwrap_or_default().trim());
            let parts: Vec<&str> = parts.filter(|p| !p.is_empty() && *p != ".").collect();
            // Testing a webhook is a GET request, but it calls the address of the webhook.
            !(parts.contains(&"..") || parts.contains(&"webhooks") && parts.last() == Some(&"test"))
        }
        "POST" => READING_PATHS.contains(&path),
        _ => false,
    }
}

pub fn run(ctx: &mut Context, op: &Operation, m: &ArgMatches) -> Result<()> {
    guard(ctx, &op.command(), op.reads)?;
    let names = names::resolve(ctx, op, m)?;
    let mut plan = Plan::new(op, m, ctx.g.dry_run, &names)?;
    if ctx.g.dry_run {
        let s = if op.is_public() { ctx.server_only()? } else { ctx.session()? };
        return plan.show(ctx, &s);
    }
    let all = flag(m, "all");
    if all && ctx.g.output == Output::Raw {
        return Err(Error::Usage("--all merges the pages, so it cannot be combined with --output raw".into()));
    }
    if op.confirm {
        confirm(ctx, &plan)?;
    }
    if op.is_public() {
        let s = ctx.server_only()?;
        let mut req = plan.request(&s);
        req.headers.retain(|(k, _)| k != TOKEN_HEADER);
        let res = ctx.client.send(req)?;
        return finish(ctx, op, &plan, res);
    }
    plan.check(&ctx.session()?)?;
    if let Some(u) = plan.upload.take() {
        let id = upload(ctx, &u)?;
        plan.query.push(("uploadSessionId".into(), id));
    }
    if all {
        let v = fetch_all(ctx, &mut plan)?;
        return output::value(&ctx.g, &v);
    }
    let res = ctx.call(op.reads, &|s| plan.request(s))?;
    if flag(m, "wait") {
        let mut res = res;
        let v = parse(&mut res)?;
        return wait(ctx, v, m.get_one::<u64>("wait-timeout").copied());
    }
    finish(ctx, op, &plan, res)
}

impl<'a> Plan<'a> {
    fn new(op: &'a Operation, m: &ArgMatches, dry: bool, names: &Names) -> Result<Self> {
        let mut plan = Plan {
            op,
            path: HashMap::new(),
            query: Vec::new(),
            accept: match (op.accept.as_str(), op.output.as_str()) {
                ("", "") if op.is_classic() => "application/xml".into(),
                ("", _) => "*/*".into(),
                (a, _) => a.into(),
            },
            headers: Vec::new(),
            body: None,
            upload: None,
            preview: String::new(),
        };
        plan.read_path(m, names)?;
        plan.read_query(m, names)?;
        let mut file = text(m, "file").map(|p| Upload::open(p, m)).transpose()?;
        let body = plan.read_body(m, dry, file.as_ref(), names)?;
        if let Some((_, data)) = body.as_ref().filter(|_| dry) {
            plan.preview = redact(data);
        }

        if op.upload {
            plan.headers.push(("RequestID".into(), text(m, "request-id").map_or_else(uuid, String::from)));
            plan.upload = file.take();
        }
        let Some(part) = &op.file else {
            if let Some((content_type, data)) = body {
                plan.body = Some(Payload { content_type, data: data.into_bytes() });
            }
            return Ok(plan);
        };
        if part.mode == "publish" {
            if let Some(f) = file.take_if(|f| f.size > SINGLE_REQUEST_LIMIT || flag(m, "chunked")) {
                let ext = Path::new(&f.name).extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase();
                if !part.type_query.is_empty() && !plan.query.iter().any(|(k, _)| *k == part.type_query) {
                    plan.query.push((part.type_query.clone(), ext));
                }
                plan.upload = Some(f);
            }
        }
        let payload = body.map(|(_, data)| data).unwrap_or_default();
        if file.is_none() && part.mode == "optional" {
            if !payload.is_empty() {
                plan.body = Some(Payload { content_type: "application/xml".into(), data: payload.into_bytes() });
            }
            return Ok(plan);
        }
        let mut data = Vec::new();
        if let Some(f) = &file {
            plan.preview.push_str(&format!("\n[{}: {}, {} bytes]", part.part, f.name, f.size));
            if !dry {
                data = std::fs::read(&f.path).map_err(|e| Error::Other(format!("{}: {e}", f.path)))?;
            }
        }
        let mut parts = Vec::new();
        if part.payload != "none" {
            parts.push(Part { name: "request_payload", file_name: None, content_type: "text/xml", data: payload.as_bytes() });
        }
        if let Some(f) = &file {
            let content_type = match f.name.rsplit('.').next() {
                // An empty text part is the documented way to restore the default logo.
                _ if f.size == 0 => "text/plain",
                Some("csv") => "text/csv",
                _ => "application/octet-stream",
            };
            parts.push(Part { name: &part.part, file_name: Some(&f.name), content_type, data: &data });
        }
        plan.body = Some(multipart(&parts));
        Ok(plan)
    }

    fn read_path(&mut self, m: &ArgMatches, names: &Names) -> Result<()> {
        for p in &self.op.params {
            if let Some(v) = text(m, &format!("p:{}", p.name)) {
                if v.is_empty() || v == "." || v == ".." {
                    return Err(Error::Usage(format!("{} must not be '{v}'", p.name.to_uppercase())));
                }
                self.path.insert(p.name.clone(), names.get(&p.name, v));
            }
        }
        if self.op.has_grantee() {
            let (kind, id) = match (text(m, "user"), text(m, "group")) {
                (Some(u), _) => ("users", names.get("user-id", u)),
                (_, Some(g)) => ("groups", names.get("group-id", g)),
                _ => return Err(Error::Usage("name the grantee with --user-id or --group-id".into())),
            };
            let mode = if text(m, "mode").is_some_and(|v| v.eq_ignore_ascii_case("deny")) { "Deny" } else { "Allow" };
            for (k, v) in [
                ("grantee-type", kind),
                ("grantee-id", &id),
                ("capability-name", text(m, "capability").unwrap_or_default()),
                ("capability-mode", mode),
            ] {
                self.path.insert(k.into(), v.into());
            }
        }
        Ok(())
    }

    fn read_query(&mut self, m: &ArgMatches, names: &Names) -> Result<()> {
        for (k, v) in &self.op.query_const {
            self.query.push((k.clone(), v.clone()));
        }
        for (i, q) in self.op.query_from.iter().enumerate() {
            let v = many(m, &format!("x:{i}")).join(",");
            self.query.push((q.key.clone(), q.template.replace('%', &v)));
        }
        for q in &self.op.query {
            for v in many(m, &format!("q:{}", q.key)) {
                let bad = |what: &str| Error::Usage(format!("--{} {v}: expected {what}", q.flag));
                match q.kind.as_str() {
                    "pair" => {
                        let (field, value) = v.split_once('=').ok_or_else(|| bad("FIELD=VALUE"))?;
                        self.query.push((format!("{}{field}", q.key), value.into()));
                        continue;
                    }
                    "bool" if v != "true" && v != "false" => return Err(bad("true or false")),
                    "int" if v.parse::<i64>().is_err() => return Err(bad("a whole number")),
                    _ => self.query.push((q.key.clone(), names.get(&q.flag, &v))),
                }
            }
        }
        if flag(m, "wait") && self.op.query.iter().any(|q| q.key == "asJob") && !self.query.iter().any(|(k, _)| k == "asJob") {
            self.query.push(("asJob".into(), "true".into()));
        }
        self.query.extend(params(m)?);
        Ok(())
    }

    /// The content type and text of the request document.
    fn read_body(&self, m: &ArgMatches, dry: bool, file: Option<&Upload>, names: &Names) -> Result<Option<(String, String)>> {
        let Some(spec) = &self.op.body else { return Ok(None) };
        let sets = many(m, "set");
        let fields: Vec<_> = spec.fields.iter().enumerate().filter(|(_, f)| f.kind != "const" && f.kind != "ensure").collect();
        let given = |i: usize, kind: &str| match kind {
            "grants" => ["user-id", "group-id", "group-set-id", "allow", "deny"].iter().any(|a| m.contains_id(a)),
            _ => m.contains_id(&format!("b:{i}")),
        };
        let used: Vec<String> = fields.iter().filter(|(i, f)| given(*i, &f.kind)).map(|(_, f)| f.flag.clone()).collect();

        if let Some(raw) = text(m, "body") {
            if !used.is_empty() || !sets.is_empty() {
                return Err(Error::Usage(
                    "--body replaces the whole request body; do not combine it with options that set parts of it".into(),
                ));
            }
            let raw = read_argument(raw)?;
            let xml = raw.trim_start().starts_with('<');
            let content_type = match (xml, spec.media.as_str()) {
                (true, _) => "application/xml",
                (false, "") => "application/json",
                (false, media) => media,
            };
            return Ok(Some((content_type.into(), raw)));
        }

        let ids = |flag: &str| many(m, flag).iter().map(|v| names.get(flag, v)).collect();
        let mut b = Builder::new(spec.format);
        let publish = self.op.file.as_ref().is_some_and(|f| f.mode == "publish");
        for (i, f) in spec.fields.iter().enumerate() {
            let id = format!("b:{i}");
            match f.kind.as_str() {
                "const" => {}
                "ensure" => b.ensure(&f.path),
                "grants" => {
                    if given(i, "grants") || sets.is_empty() {
                        b.grants(&Grants {
                            users: ids("user-id"),
                            groups: ids("group-id"),
                            group_sets: ids("group-set-id"),
                            allow: many(m, "allow"),
                            deny: many(m, "deny"),
                        })?;
                    }
                }
                "list" => {
                    let read = |v: String| if f.takes_file() { read_argument(&v) } else { Ok(names.get(&f.flag, &v)) };
                    b.list(f, &many(m, &id).into_iter().map(read).collect::<Result<Vec<_>>>()?);
                }
                "struct" => {
                    for v in many(m, &id) {
                        b.structure(f, &v)?;
                    }
                }
                _ => {
                    let v = match text(m, &id) {
                        Some(_) if dry && f.secret => "***".into(),
                        Some("-") if f.secret && f.takes_file() => read_document(&f.flag)?,
                        Some("-") if f.secret => read_secret(&f.flag)?,
                        Some(v) if f.takes_file() => read_argument(v)?,
                        Some(v) => names.get(&f.flag, v),
                        // A published file is named after itself unless told otherwise.
                        None if publish && f.flag == "name" => match file.and_then(|f| f.name.rsplit_once('.')) {
                            Some((stem, _)) => stem.into(),
                            None => continue,
                        },
                        None => continue,
                    };
                    b.scalar(f, &v)?;
                }
            }
        }
        for s in &sets {
            b.assign(s)?;
        }
        for f in body::fixed(spec).filter(|f| f.kind == "const") {
            let value = self.path.iter().fold(f.value.clone(), |v, (k, x)| v.replace(&format!("{{{k}}}"), x));
            let number = value.parse::<i64>().ok().filter(|_| f.number);
            b.constant(&f.path, number.map_or_else(|| value.into(), Value::from));
        }
        if used.is_empty() && sets.is_empty() && !spec.optional && file.is_none() && !fields.is_empty() {
            let flags: Vec<String> = fields.iter().take(8).map(|(_, f)| format!("--{}", f.flag)).collect();
            let more = if fields.len() > 8 { ", ..." } else { "" };
            return Err(Error::Usage(format!("nothing to send; use at least one of {}{more} or --body", flags.join(", "))));
        }
        let content_type = match (spec.format, spec.media.as_str()) {
            (Format::Xml, _) => "application/xml",
            (Format::Json, "") => "application/json",
            (Format::Json, media) => media,
        };
        Ok(Some((content_type.into(), b.finish())))
    }

    /// A session given as `--token` with `--site-id` does not say who the user is.
    fn check(&self, s: &Session) -> Result<()> {
        for (name, value) in [("user-id", &s.user_id), ("site-id", &s.site_id)] {
            if value.is_empty() && self.op.path.contains(&format!("{{{name}}}")) && !self.path.contains_key(name) {
                return Err(Error::Usage(format!("the session does not tell the {name}; pass it explicitly")));
            }
        }
        Ok(())
    }

    fn request(&self, s: &Session) -> Request {
        let mut url = String::from(&s.server);
        for (i, piece) in self.op.path.split('{').enumerate() {
            let Some((name, rest)) = piece.split_once('}').filter(|_| i > 0) else {
                url.push_str(piece);
                continue;
            };
            let default = match name {
                "api-version" => &s.api_version,
                "site-id" => &s.site_id,
                "user-id" => &s.user_id,
                _ => "",
            };
            url.push_str(&encode(self.path.get(name).map_or(default, String::as_str)));
            url.push_str(rest);
        }
        push_query(&mut url, &self.query);
        let json = self.body.as_ref().is_some_and(|b| b.content_type == "application/json");
        // The XML methods answer in the format of the request.
        let accept = if json && self.accept == "application/xml" { "application/json" } else { &self.accept };
        let mut headers = vec![("Accept".into(), accept.into()), (TOKEN_HEADER.into(), s.token.clone())];
        headers.extend(self.headers.iter().cloned());
        let mut body = self.body.clone();
        if let Some(b) = body.as_mut().filter(|_| self.repeats_site()) {
            b.data = String::from_utf8_lossy(&b.data).replace("{site-id}", &s.site_id).into_bytes();
        }
        Request { method: self.op.method.clone(), url, headers, body }
    }

    /// Whether the body names the site, which is only known once there is a session.
    fn repeats_site(&self) -> bool {
        self.op.body.iter().flat_map(|b| &b.fields).any(|f| f.kind == "const" && f.value == "{site-id}")
    }

    fn show(&mut self, ctx: &Context, s: &Session) -> Result<()> {
        let mut out = notes(ctx);
        if let Some(u) = self.upload.take() {
            let chunks = u.size.div_ceil(u.chunk as u64).max(1);
            out.push_str(&format!("# {} ({} bytes) is uploaded first in {chunks} part(s)\n", u.name, u.size));
            self.query.push(("uploadSessionId".into(), "UPLOAD-SESSION-ID".into()));
        }
        let req = self.request(s);
        let site = if self.repeats_site() { &s.site_id } else { "{site-id}" };
        out.push_str(&show_request(&req, &self.preview.replace("{site-id}", site), !self.op.is_public()));
        output::write(&ctx.g, out.as_bytes())
    }
}

fn notes(ctx: &Context) -> String {
    ctx.notes.iter().map(|n| format!("{n}\n")).collect()
}

/// A request as text, without the token. Secrets in `body` are already masked.
fn show_request(req: &Request, body: &str, token: bool) -> String {
    let mut out = format!("{} {}\n", req.method, req.url);
    for (k, v) in &req.headers {
        if k == TOKEN_HEADER {
            if token {
                out.push_str(&format!("{k}: ***\n"));
            }
        } else {
            out.push_str(&format!("{k}: {v}\n"));
        }
    }
    if let Some(b) = &req.body {
        out.push_str(&format!("Content-Type: {}\n\n{}\n", b.content_type, body.trim()));
    }
    out
}

impl Upload {
    fn open(path: &str, m: &ArgMatches) -> Result<Self> {
        let fail = |e: String| Error::Usage(format!("{path}: {e}"));
        let meta = std::fs::metadata(path).map_err(|e| fail(e.to_string()))?;
        if !meta.is_file() {
            return Err(fail("not a file".into()));
        }
        let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let chunk = m.try_get_one::<u64>("chunk-size").ok().flatten().copied().unwrap_or(50) as usize * 1024 * 1024;
        Ok(Upload { path: path.into(), name, size: meta.len(), chunk })
    }
}

/// Waits between attempts, but not forever.
#[derive(Default)]
pub struct Patience {
    attempts: u32,
    waited: u64,
}

impl Patience {
    const ATTEMPTS: u32 = 5;
    const SECONDS: u64 = 60;

    /// Waits as long as the server asks for, or a little longer each time. `false` if that takes too long.
    pub fn wait(&mut self, asked: Option<u64>) -> bool {
        let Some(pause) = self.next(asked) else { return false };
        eprintln!("the server limits requests; trying again in {pause} s");
        std::thread::sleep(std::time::Duration::from_secs(pause));
        true
    }

    fn next(&mut self, asked: Option<u64>) -> Option<u64> {
        let pause = asked.unwrap_or(1 << self.attempts).max(1);
        if self.attempts >= Self::ATTEMPTS || pause > Self::SECONDS - self.waited {
            return None;
        }
        self.attempts += 1;
        self.waited += pause;
        Some(pause)
    }
}

impl Context<'_> {
    /// Sends a request. If the session has expired, this signs in again if it can. If the server limits requests, a request that
    /// only reads is repeated.
    fn call(&mut self, reads: bool, make: &dyn Fn(&Session) -> Request) -> Result<Response> {
        let mut patience = Patience::default();
        let mut opened = false;
        loop {
            let s = self.session()?;
            let mut res = self.client.send(make(&s))?;
            if res.status == 401 && self.renewed(&mut opened)? {
                continue;
            }
            if res.status != 429 {
                return Ok(res);
            }
            if !reads || !patience.wait(res.retry_after) {
                let mut error = api_error(429, &res.text()?);
                if let Error::Api { detail, .. } = &mut error {
                    let hint = match res.retry_after {
                        Some(s) if s >= 120 => format!("try again in {} minutes", s.div_ceil(60)),
                        Some(s) => format!("try again in {s} s"),
                        None => "try again later".into(),
                    };
                    *detail = [detail.trim_end_matches('.'), &hint]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" - ");
                }
                return Err(error);
            }
        }
    }

    /// A request to one of the XML methods of the site.
    pub fn site_request(&mut self, method: &str, path: &str, body: Option<Payload>) -> Result<Value> {
        let mut res = self.call(method == "GET", &|s| Request {
            method: method.into(),
            url: format!("{}/api/{}/sites/{}/{path}", s.server, s.api_version, s.site_id),
            headers: vec![("Accept".into(), "application/xml".into()), (TOKEN_HEADER.into(), s.token.clone())],
            body: body.clone(),
        })?;
        parse(&mut res)
    }
}

/// Every item of a list with pages. `path` may have a query, and `list` is the JSON pointer to the items.
pub fn site_list(ctx: &mut Context, path: &str, list: &str) -> Result<Vec<Value>> {
    let start = if path.contains('?') { '&' } else { '?' };
    let mut found = Vec::new();
    for page in 1.. {
        let mut v = ctx.site_request("GET", &format!("{path}{start}pageSize=1000&pageNumber={page}"), None)?;
        if let Some(Value::Array(items)) = v.pointer_mut(list) {
            found.append(items);
        }
        if next_page("pageNumber", page, &v).is_none() {
            break;
        }
    }
    Ok(found)
}

/// Shows a request to one of the XML methods of the site for `--dry-run`.
pub fn show_get(ctx: &mut Context, path: &str) -> Result<()> {
    let s = ctx.session()?;
    let url = format!("{}/api/{}/sites/{}/{path}", s.server, s.api_version, encode(&s.site_id));
    let headers = vec![("Accept".into(), "application/xml".into()), (TOKEN_HEADER.into(), s.token)];
    let req = Request { method: "GET".into(), url, headers, body: None };
    output::write(&ctx.g, (notes(ctx) + &show_request(&req, "", true)).as_bytes())
}

/// The text of the answer to a JSON request that only reads, or `None` if `--dry-run` showed the request instead.
pub fn post_json(ctx: &mut Context, path: &str, body: &Value) -> Result<Option<String>> {
    let body = body.to_string();
    let make = |s: &Session| Request {
        method: "POST".into(),
        url: format!("{}/{path}", s.server),
        headers: vec![("Accept".into(), "application/json".into()), (TOKEN_HEADER.into(), s.token.clone())],
        body: Some(Payload { content_type: "application/json".into(), data: body.clone().into_bytes() }),
    };
    if ctx.g.dry_run {
        let s = ctx.session()?;
        output::write(&ctx.g, (notes(ctx) + &show_request(&make(&s), &redact(&body), true)).as_bytes())?;
        return Ok(None);
    }
    let mut res = ctx.call(true, &make)?;
    let text = res.text()?;
    if res.status >= 300 {
        return Err(api_error(res.status, &text));
    }
    Ok(Some(text))
}

/// Sends a file through the upload API and returns the upload session ID.
fn upload(ctx: &mut Context, u: &Upload) -> Result<String> {
    if u.size.div_ceil(u.chunk as u64) > MAX_CHUNKS {
        return Err(Error::Usage(format!("{} needs more than {MAX_CHUNKS} parts; raise --chunk-size", u.name)));
    }
    let v = ctx.site_request("POST", "fileUploads", None)?;
    let id = v
        .pointer("/fileUpload/uploadSessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Other("the server did not return an upload session ID".into()))?
        .to_string();
    let mut file = File::open(&u.path).map_err(|e| Error::Other(format!("{}: {e}", u.path)))?;
    let progress = std::io::stderr().is_terminal();
    let mut sent = 0;
    loop {
        let mut chunk = Vec::with_capacity(u.chunk.min(u.size as usize));
        (&mut file).take(u.chunk as u64).read_to_end(&mut chunk)?;
        if chunk.is_empty() && sent > 0 {
            break;
        }
        let full = chunk.len() == u.chunk;
        sent += chunk.len() as u64;
        let body = multipart(&[
            Part { name: "request_payload", file_name: None, content_type: "text/xml", data: b"" },
            Part { name: "tableau_file", file_name: Some(&u.name), content_type: "application/octet-stream", data: &chunk },
        ]);
        drop(chunk);
        ctx.site_request("PUT", &format!("fileUploads/{}", encode(&id)), Some(body))?;
        if progress {
            eprint!("\r{}: {}%", u.name, (sent * 100).checked_div(u.size).unwrap_or(100));
        }
        if !full {
            break;
        }
    }
    if progress {
        eprintln!();
    }
    Ok(id)
}

pub fn upload_command(ctx: &mut Context, m: &ArgMatches) -> Result<()> {
    guard(ctx, "file-upload upload", false)?;
    let u = Upload::open(text(m, "file").unwrap_or_default(), m)?;
    if ctx.g.dry_run {
        let s = ctx.session()?;
        let url = format!("{}/api/{}/sites/{}/fileUploads", s.server, s.api_version, s.site_id);
        let chunks = u.size.div_ceil(u.chunk as u64).max(1);
        return output::write(&ctx.g, format!("POST {url}\nPUT {url}/UPLOAD-SESSION-ID  # {chunks} part(s)\n").as_bytes());
    }
    let id = upload(ctx, &u)?;
    output::value(&ctx.g, &json!({ "fileUpload": { "uploadSessionId": id, "fileSize": u.size } }))
}

fn finish(ctx: &Context, op: &Operation, plan: &Plan, mut res: Response) -> Result<()> {
    if res.status >= 300 {
        return Err(api_error(res.status, &res.text()?));
    }
    match op.output.as_str() {
        "file" => return save(ctx, op, plan, res),
        "text" => {
            let text = res.text()?;
            return output::write(&ctx.g, text.as_bytes());
        }
        _ => {}
    }
    let status = res.status;
    let body = res.text()?;
    if body.trim().is_empty() {
        output::done(&format!("OK (HTTP {status})"));
        return Ok(());
    }
    if ctx.g.output == Output::Raw {
        return output::write(&ctx.g, body.as_bytes());
    }
    let v = decode(&body)?;
    let key = op.paging_key().unwrap_or("pageNumber");
    // Somebody who asks for a certain page knows that there are others.
    if op.reads && !plan.query.iter().any(|(k, _)| k == key) {
        warn_if_cut(key, op.paging_key().is_some(), &v);
    }
    output::value(&ctx.g, &v)
}

/// Saves a download under the name the server gave it, or under `--out-file`.
fn save(ctx: &Context, op: &Operation, plan: &Plan, mut res: Response) -> Result<()> {
    let name = res.file_name.clone().unwrap_or_else(|| {
        let ext = match res.content_type.split(';').next().unwrap_or_default().trim() {
            "application/pdf" => "pdf",
            "image/png" => "png",
            "image/svg+xml" => "svg",
            "text/csv" => "csv",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
            _ => "bin",
        };
        let id = op.params.last().and_then(|p| plan.path.get(&p.name)).map_or("download", String::as_str);
        format!("{}-{}.{ext}", op.group, encode(id))
    });
    let path = match ctx.g.out_file.as_deref() {
        Some("-") => {
            let mut out = std::io::stdout().lock();
            std::io::copy(&mut res.reader(), &mut out)?;
            return Ok(out.flush()?);
        }
        Some(p) if Path::new(p).is_dir() => Path::new(p).join(name),
        Some(p) => p.into(),
        None => name.into(),
    };
    let chosen = ctx.g.yes || ctx.g.out_file.as_deref().is_some_and(|p| Path::new(p) == path);
    let fail = |e: std::io::Error| Error::Other(format!("{}: {e}", path.display()));
    let old = std::fs::metadata(&path).ok();
    let bytes = match old {
        Some(_) if !chosen => {
            return Err(Error::Other(format!(
                "{} exists; use --yes to replace it or --out-file for another name",
                path.display()
            )))
        }
        Some(old) if old.is_file() => replace(&path, old.permissions(), &mut res)?,
        // A device or a pipe.
        Some(_) => download(&mut res, &mut OpenOptions::new().write(true).open(&path).map_err(fail)?)?,
        None => {
            let mut file =
                OpenOptions::new().write(true).create_new(!chosen).create(true).truncate(true).open(&path).map_err(fail)?;
            download(&mut res, &mut file).inspect_err(|_| {
                let _ = std::fs::remove_file(&path);
            })?
        }
    };
    let saved = json!({ "file": path.to_string_lossy(), "bytes": bytes });
    // --out-file names the download itself, so the report always goes to standard output.
    println!("{}", serde_json::to_string_pretty(&saved)?);
    Ok(())
}

fn download(res: &mut Response, file: &mut File) -> Result<u64> {
    std::io::copy(&mut res.reader(), file).map_err(|e| Error::Other(format!("the download was interrupted: {e}")))
}

/// Puts a download in the place of a file, which stays as it is until everything has arrived.
fn replace(path: &Path, permissions: Permissions, res: &mut Response) -> Result<u64> {
    let fail = |e: std::io::Error| Error::Other(format!("{}: {e}", path.display()));
    // A file that must not be changed is not replaced either.
    drop(OpenOptions::new().write(true).open(path).map_err(fail)?);
    // The target of a link, not the link.
    let path = std::fs::canonicalize(path).map_err(fail)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let part = path.with_file_name(format!(".{name}.{}.part", std::process::id()));
    let result = File::create(&part).map_err(|e| Error::Other(format!("{}: {e}", part.display()))).and_then(|mut file| {
        let bytes = download(res, &mut file)?;
        file.set_permissions(permissions).map_err(fail)?;
        drop(file);
        // Some places allow changes to a file but not a new one with its name.
        std::fs::rename(&part, &path).or_else(|_| std::fs::copy(&part, &path).map(|_| ())).map_err(fail)?;
        Ok(bytes)
    });
    // After a rename, there is nothing left to delete.
    let _ = std::fs::remove_file(&part);
    result
}

/// The value of the parameter `key` for the page after this one, if there is one.
fn next_page(key: &str, page: u64, v: &Value) -> Option<String> {
    match key {
        "page_token" => v["next_page_token"].as_str().filter(|t| !t.is_empty()).map(String::from),
        "page" => {
            let index = number(v, "/pageIndex").unwrap_or(page - 1);
            v["next"].as_str().filter(|t| !t.is_empty()).map(|_| (index + 1).to_string())
        }
        _ => {
            let more = match (number(v, "/pagination/pageSize"), number(v, "/pagination/totalAvailable")) {
                (Some(size), Some(total)) => size > 0 && page * size < total,
                _ => v["moreItems"] == true,
            };
            more.then(|| (page + 1).to_string())
        }
    }
}

/// JSON answers of the server have numbers as text.
fn number(v: &Value, pointer: &str) -> Option<u64> {
    let n = v.pointer(pointer)?;
    n.as_u64().or_else(|| n.as_str()?.parse().ok())
}

/// Says that a list goes on after its first page, which tables and CSV do not show. `key` is the parameter that selects a page.
fn warn_if_cut(key: &str, all: bool, v: &Value) {
    let Some(next) = next_page(key, 1, v) else { return };
    let what = match (number(v, "/pagination/pageSize"), number(v, "/pagination/totalAvailable")) {
        (Some(size), Some(total)) => format!("only {size} of {total} items"),
        _ => "only the first items".into(),
    };
    let how = if all { "--all for every page".into() } else { format!("--param {key}={next} for the next page") };
    eprintln!("warning: these are {what}; use {how}");
}

fn fetch_all(ctx: &mut Context, plan: &mut Plan) -> Result<Value> {
    let key = plan.op.paging_key().unwrap_or_default().to_string();
    if key == "pageNumber" && plan.op.is_classic() && !plan.query.iter().any(|(k, _)| k == "pageSize") {
        plan.query.push(("pageSize".into(), "1000".into()));
    }
    let base = plan.query.len();
    let mut all = Value::Null;
    let mut page: u64 = 1;
    loop {
        let mut res = ctx.call(plan.op.reads, &|s| plan.request(s))?;
        let v = parse(&mut res)?;
        let next = next_page(&key, page, &v);
        if all.is_null() {
            all = v;
        } else {
            output::merge(&mut all, v);
        }
        let Some(next) = next else { break };
        if plan.query.get(base).is_some_and(|(_, last)| *last == next) {
            return Err(Error::Other(format!("the server returned the same page twice ({key}={next})")));
        }
        page += 1;
        plan.query.truncate(base);
        plan.query.push((key.clone(), next));
    }
    // The merged document has no pages any more.
    if let Some(o) = all.as_object_mut() {
        for k in ["next_page_token", "moreItems", "next", "prev", "pageIndex", "startIndex", "limit"] {
            if key != "pageNumber" || k == "moreItems" {
                o.shift_remove(k);
            }
        }
        if let Some(p) = o.get_mut("pagination").and_then(Value::as_object_mut) {
            p.shift_remove("pageNumber");
            p.shift_remove("pageSize");
        }
    }
    Ok(all)
}

/// Polls the job named in a response until it has finished, or for `limit` seconds.
fn wait(ctx: &mut Context, response: Value, limit: Option<u64>) -> Result<()> {
    let Some(id) = response.pointer("/job/id").and_then(Value::as_str) else {
        eprintln!("warning: the server did not start a job, so there is nothing to wait for");
        return output::value(&ctx.g, &response);
    };
    let path = format!("jobs/{}", encode(id));
    output::done(&format!("waiting for job {id}"));
    let start = Instant::now();
    let mut pause = Duration::from_secs(1);
    loop {
        let v = ctx.site_request("GET", &path, None)?;
        let job = &v["job"];
        if job["completedAt"].as_str().is_some_and(|t| !t.is_empty()) {
            output::value(&ctx.g, &v)?;
            return match job["finishCode"].as_i64() {
                None | Some(0) => Ok(()),
                Some(2) => Err(Error::Other(format!("job {id} was cancelled"))),
                Some(_) => Err(Error::Other(format!("job {id} failed"))),
            };
        }
        let left = limit.map(|l| Duration::from_secs(l).saturating_sub(start.elapsed()));
        if left.is_some_and(|l| l.is_zero()) {
            output::value(&ctx.g, &v)?;
            return Err(Error::Other(format!(
                "job {id} has not finished after {} s, and it goes on; `bictl job get {id} --wait` waits for it again",
                limit.unwrap_or_default()
            )));
        }
        std::thread::sleep(left.map_or(pause, |l| l.min(pause)));
        pause = (pause * 3 / 2).min(Duration::from_secs(30));
    }
}

fn confirm(ctx: &Context, plan: &Plan) -> Result<()> {
    if ctx.g.yes {
        return Ok(());
    }
    let target: Vec<&str> = plan.op.params.iter().filter_map(|p| plan.path.get(&p.name)).map(String::as_str).collect();
    let what = format!("{} {}", plan.op.command(), target.join(" "));
    if !std::io::stdin().is_terminal() {
        return Err(Error::Usage(format!("{}: add --yes to confirm", what.trim())));
    }
    eprint!("{} Continue? [y/N] ", if what.trim().is_empty() { String::new() } else { format!("bictl {}:", what.trim()) });
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    match answer.trim().to_lowercase().as_str() {
        "y" | "yes" => Ok(()),
        _ => Err(Error::Other("cancelled".into())),
    }
}

/// `bictl api METHOD PATH`
pub fn api(ctx: &mut Context, m: &ArgMatches) -> Result<()> {
    let method = text(m, "method").unwrap_or_default().to_uppercase();
    let path = text(m, "path").unwrap_or_default();
    if path.contains("://") {
        return Err(Error::Usage("PATH is a path on the signed-in server, not a URL".into()));
    }
    if path.contains('#') {
        return Err(Error::Usage(
            "PATH must not contain #, because nothing after it is sent; write %23 for the character".into(),
        ));
    }
    let reads = only_reads(&method, path);
    guard(ctx, &format!("api {method} {path}"), reads)?;
    let body = text(m, "body").map(read_argument).transpose()?;
    let guess = |b: &String| if b.trim_start().starts_with('<') { "application/xml" } else { "application/json" };
    let content_type = text(m, "content-type").or_else(|| body.as_ref().map(guess)).unwrap_or_default().to_string();
    let accept = text(m, "accept").unwrap_or(if content_type.is_empty() { "*/*" } else { &content_type }).to_string();
    let query = params(m)?;
    let make = |s: &Session| {
        let path = path
            .trim_start_matches('/')
            .replace("{api-version}", &s.api_version)
            .replace("{site-id}", &s.site_id)
            .replace("{user-id}", &s.user_id);
        let mut url = format!("{}/{path}", s.server);
        push_query(&mut url, &query);
        Request {
            method: method.clone(),
            url,
            headers: vec![("Accept".into(), accept.clone()), (TOKEN_HEADER.into(), s.token.clone())],
            body: body.clone().map(|b| Payload { content_type: content_type.clone(), data: b.into_bytes() }),
        }
    };
    if ctx.g.dry_run {
        let s = ctx.session()?;
        return output::write(&ctx.g, show_request(&make(&s), &redact(body.as_deref().unwrap_or_default()), true).as_bytes());
    }
    let mut res = ctx.call(reads, &make)?;
    if res.status >= 300 {
        return Err(api_error(res.status, &res.text()?));
    }
    let kind = res.content_type.to_lowercase();
    if ctx.g.output == Output::Raw || !(kind.contains("xml") || kind.contains("json")) {
        let mut data = Vec::new();
        res.reader().read_to_end(&mut data)?;
        return output::write(&ctx.g, &data);
    }
    let v = decode(&res.text()?)?;
    if reads && !path.contains("pageNumber=") && !query.iter().any(|(k, _)| k == "pageNumber") {
        warn_if_cut("pageNumber", false, &v);
    }
    output::value(&ctx.g, &v)
}

fn push_query(url: &mut String, query: &[(String, String)]) {
    for (k, v) in query {
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str(&format!("{}={}", encode(k), encode_query(v)));
    }
}

fn params(m: &ArgMatches) -> Result<Vec<(String, String)>> {
    many(m, "param")
        .iter()
        .map(|p| {
            let (k, v) = p.split_once('=').ok_or_else(|| Error::Usage(format!("--param {p}: expected KEY=VALUE")))?;
            Ok((k.to_string(), v.to_string()))
        })
        .collect()
}

pub fn text<'m>(m: &'m ArgMatches, id: &str) -> Option<&'m str> {
    m.try_get_one::<String>(id).ok().flatten().map(String::as_str)
}

pub fn many(m: &ArgMatches, id: &str) -> Vec<String> {
    m.try_get_many::<String>(id).ok().flatten().map(|v| v.cloned().collect()).unwrap_or_default()
}

pub fn flag(m: &ArgMatches, id: &str) -> bool {
    m.try_get_one::<bool>(id).ok().flatten().copied().unwrap_or(false)
}

/// `@FILE` is the content of a file, `-` is standard input, anything else stands for itself.
pub fn read_argument(v: &str) -> Result<String> {
    if v == "-" {
        let mut s = String::new();
        std::io::stdin().read_to_string(&mut s)?;
        return Ok(s);
    }
    match v.strip_prefix('@') {
        Some(path) => std::fs::read_to_string(path).map_err(|e| Error::Usage(format!("{path}: {e}"))),
        None => Ok(v.into()),
    }
}

/// Reads a secret without echo from a terminal, or one line from a pipe.
pub fn read_secret(label: &str) -> Result<String> {
    if std::io::stdin().is_terminal() {
        return rpassword::prompt_password(format!("{label}: ")).map_err(Error::from);
    }
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(s.trim_end_matches(['\r', '\n']).into())
}

/// Reads a secret of several lines, such as a private key. A terminal shows what is typed or pasted, so it has to be a pipe.
fn read_document(flag: &str) -> Result<String> {
    if std::io::stdin().is_terminal() {
        return Err(Error::Usage(format!("--{flag} -: send the text through a pipe, or name its file with --{flag} @FILE")));
    }
    let text = read_argument("-")?;
    if text.trim().is_empty() {
        return Err(Error::Usage(format!("--{flag} -: standard input is empty")));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_mode_knows_every_spelling_of_a_webhook_test() {
        let base = "/api/3.27/sites/s/webhooks/h";
        for path in ["/test", "/test/", "/TEST", "/te%73t", "/te%2573t", "/test#x", "/test?x", "/test;x", "/./test/.", "%2Ftest"]
        {
            assert!(!only_reads("GET", &format!("{base}{path}")), "{path}");
        }
        assert!(!only_reads("GET", &format!("{base}/test/x/..")) && !only_reads("GET", "/api/3.27/sites/s/Webhooks/h/test"));
        for path in [base, "/api/3.27/sites/s/workbooks", "/api/3.27/sites/s/projects?filter=name:eq:test", "/api/x/50%25/test"] {
            assert!(only_reads("GET", path), "{path}");
        }
        assert!(only_reads("POST", "/api/metadata/graphql") && !only_reads("POST", "/api/metadata/graphq%6C"));
    }

    #[test]
    fn waits_longer_each_time_but_not_forever() {
        let all = |asked: Option<u64>| {
            let mut p = Patience::default();
            std::iter::from_fn(|| p.next(asked)).collect::<Vec<_>>()
        };
        assert_eq!(all(None), [1, 2, 4, 8, 16]);
        assert_eq!(all(Some(0)), [1, 1, 1, 1, 1]);
        assert_eq!(all(Some(25)), [25, 25]);
        assert!(all(Some(61)).is_empty());
        assert!(all(Some(u64::MAX)).is_empty());
    }
    use crate::{
        catalog::{Catalog, Field},
        cli,
    };

    /// A value for every option of a command.
    fn arguments(op: &Operation) -> Vec<String> {
        let sample = |kind: &str| match kind {
            "bool" => "true",
            "int" | "number" => "7",
            "json" => r#"{"a":1}"#,
            "pair" => "Region=West",
            _ => "a value & <more>",
        };
        let field = |f: &Field| match f.kind.as_str() {
            "const" | "ensure" => vec![],
            "grants" => ["--user-id=u", "--group-id=g", "--allow=Read,Write", "--deny=Filter"].map(String::from).to_vec(),
            "struct" => {
                let keys: Vec<_> = f.keys.iter().map(|k| format!("{}={}", k.name, sample(&k.kind))).collect();
                vec![format!("--{}={}", f.flag, keys.join(",")), format!("--{}={}", f.flag, keys[0])]
            }
            "list" => vec![format!("--{}=one", f.flag), format!("--{}=two", f.flag)],
            kind => vec![format!("--{}={}", f.flag, sample(kind))],
        };
        let mut args = vec![op.name.clone()];
        for p in op
            .params
            .iter()
            .filter(|p| op.is_positional(p) && !p.name.starts_with("grantee") && !p.name.starts_with("capability"))
        {
            args.push(format!("{}/1", p.name));
        }
        args.extend(op.query_from.iter().map(|_| "from-1".to_string()));
        if op.file.is_some() || op.upload {
            args.push("Cargo.toml".into());
        }
        if op.has_grantee() {
            args.extend(["--group-id=g", "--capability=Read", "--mode=deny"].map(String::from));
        }
        args.extend(op.query.iter().filter(|q| q.key != "uploadSessionId").map(|q| format!("--{}={}", q.flag, sample(&q.kind))));
        args.extend(op.body.iter().flat_map(|b| &b.fields).flat_map(field));
        args
    }

    #[test]
    fn every_command_builds_a_complete_request() {
        let catalog = Catalog::load();
        let session = Session {
            server: "https://x".into(),
            api_version: "3.30".into(),
            site_id: "site".into(),
            user_id: "me".into(),
            token: "t".into(),
            ..Session::default()
        };
        for op in &catalog.operations {
            let name = op.command();
            let args = arguments(op);
            let m = cli::operation(op).try_get_matches_from(&args).unwrap_or_else(|e| panic!("{name}: {e}"));
            let plan = Plan::new(op, &m, true, &Names::default()).unwrap_or_else(|e| panic!("{name}: {e}"));
            let req = plan.request(&session);
            assert!(!req.url.contains(['{', '}', ' ']), "{name}: {}", req.url);
            assert!(req.url.starts_with("https://x/api/"), "{name}: {}", req.url);
            for p in
                op.params.iter().filter(|p| op.is_positional(p) && plan.path.contains_key(&p.name) && !p.name.contains("grantee"))
            {
                assert!(p.name.starts_with("capability") || req.url.contains(&format!("{}%2F1", p.name)), "{name}: {}", req.url);
            }
            let Some(body) = &op.body else { continue };
            assert!(req.body.is_some(), "{name}: no body");
            let document = plan.preview.split("\n[").next().unwrap();
            let count = body.fields.iter().filter(|f| f.kind != "ensure").count();
            match body.format {
                Format::Xml => {
                    let doc = roxmltree::Document::parse(document).unwrap_or_else(|e| panic!("{name}: {e}\n{document}"));
                    assert_eq!(doc.root_element().tag_name().name(), "tsRequest", "{name}");
                    assert!(count == 0 || document != "<tsRequest/>", "{name}: {document}");
                }
                Format::Json => {
                    let v: Value = serde_json::from_str(document).unwrap_or_else(|e| panic!("{name}: {e}\n{document}"));
                    assert!(count == 0 || !v.as_object().unwrap().is_empty(), "{name}: {document}");
                }
            }
        }
    }

    #[test]
    fn commands_that_change_data_need_data() {
        let catalog = Catalog::load();
        let plan = |group: &str, name: &str, args: &[&str]| {
            let op = catalog.find(group, name).unwrap();
            let m = cli::operation(op).try_get_matches_from([name].iter().chain(args)).unwrap();
            Plan::new(op, &m, true, &Names::default()).map(|p| p.preview)
        };
        assert!(plan("workbook", "update", &["w"]).unwrap_err().to_string().contains("--name"));
        assert_eq!(plan("workbook", "refresh", &["w"]).unwrap(), "<tsRequest/>");
        assert_eq!(
            plan("workbook", "update", &["w", "--set", "workbook/owner@id=o"]).unwrap(),
            "<tsRequest><workbook><owner id=\"o\"/></workbook></tsRequest>"
        );
        assert!(plan("workbook", "update", &["w", "--name", "x", "--body", "<tsRequest/>"]).is_err());
        assert!(plan("workbook", "get", &[".."]).is_err());
        assert_eq!(
            plan("identity", "update-auth-configuration", &["3", "--prompt", "x"]).unwrap(),
            r#"{"oidc":{"prompt":"x"},"id":3}"#
        );
        assert_eq!(plan("pulse", "create-metric-tag", &["m", "--value", "v"]).unwrap(), r#"{"value":"v","metric_id":"m"}"#);
    }
}
