//! Runs the binary against a local server that behaves like Tableau.

use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

#[derive(Clone, Debug)]
struct Received {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Received {
    fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v)
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

// Anything else is looked up as a name.
const W1: &str = "11111111-aaaa-4111-8111-111111111111";
const U1: &str = "22222222-aaaa-4111-8111-111111111111";
const V1: &str = "33333333-aaaa-4111-8111-111111111111";
const P1: &str = "44444444-aaaa-4111-8111-111111111111";
const D1: &str = "55555555-aaaa-4111-8111-111111111111";

struct Reply(u16, Vec<(&'static str, String)>, Vec<u8>);

fn xml(body: &str) -> Reply {
    Reply(
        200,
        vec![("Content-Type", "application/xml;charset=UTF-8".into())],
        format!("<tsResponse xmlns=\"http://tableau.com/api\">{body}</tsResponse>").into(),
    )
}

fn json(body: Value) -> Reply {
    Reply(200, vec![("Content-Type", "application/json".into())], body.to_string().into())
}

type Handler = dyn Fn(&Received) -> Option<Reply> + Send + Sync;

/// A server plus an empty configuration directory.
struct Fixture {
    url: String,
    log: Arc<Mutex<Vec<Received>>>,
    dir: PathBuf,
}

const TOKEN: &str = "secret-token";

impl Fixture {
    fn new(handler: impl Fn(&Received) -> Option<Reply> + Send + Sync + 'static) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("bictl-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Vec::new()));
        let (seen, handler): (_, Arc<Handler>) = (log.clone(), Arc::new(handler));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (seen, handler) = (seen.clone(), handler.clone());
                std::thread::spawn(move || serve(stream, &seen, &*handler));
            }
        });
        Fixture { url, log, dir }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_bictl"));
        for (k, _) in std::env::vars().filter(|(k, _)| k.starts_with("TABLEAU_") || k.starts_with("BICTL_")) {
            c.env_remove(k);
        }
        c.args(args)
            .env("TABLEAU_CONFIG_DIR", &self.dir)
            .env("BICTL_TEST_STORE", self.dir.join("store"))
            .env("NO_PROXY", "127.0.0.1")
            .current_dir(&self.dir)
            .stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    fn fails(&self, args: &[&str], code: i32) -> String {
        let out = self.run(args);
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {err}");
        err
    }

    fn login(&self) -> Value {
        let mut c = self.command(&["auth", "login", "--server", &self.url, "--site", "sales", "--pat-name", "ci"]);
        let out = c.env("TABLEAU_PAT_SECRET", "s3cret&").output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// Requests other than sign-in.
    fn requests(&self) -> Vec<Received> {
        let log = self.log.lock().unwrap();
        log.iter().filter(|r| !r.path.ends_with("/serverinfo") && !r.path.ends_with("/auth/signin")).cloned().collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn serve(stream: TcpStream, log: &Mutex<Vec<Received>>, handler: &Handler) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut first = line.split(' ');
    let (method, path) = (first.next().unwrap().to_string(), first.next().unwrap().to_string());
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).unwrap();
        match h.trim_end().split_once(": ") {
            Some((k, v)) => headers.push((k.to_string(), v.to_string())),
            None => break,
        }
    }
    let mut r = Received { method, path, headers, body: Vec::new() };
    r.body = vec![0; r.header("content-length").parse().unwrap_or(0)];
    reader.read_exact(&mut r.body).unwrap();
    log.lock().unwrap().push(r.clone());
    let Reply(status, headers, body) = handler(&r).or_else(|| builtin(&r)).unwrap_or_else(|| {
        let detail = format!("no handler for {} {}", r.method, r.path);
        let body = format!(
            "<tsResponse><error code=\"404000\"><summary>Not Found</summary><detail>{detail}</detail></error></tsResponse>"
        );
        Reply(404, vec![("Content-Type", "application/xml".into())], body.into())
    });
    let mut out = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
    // A handler that announces more than it sends is a connection that breaks.
    if !headers.iter().any(|(k, _)| *k == "Content-Length") {
        out.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    headers.iter().for_each(|(k, v)| out.push_str(&format!("{k}: {v}\r\n")));
    let mut stream = stream;
    let _ = stream.write_all(out.as_bytes()).and_then(|()| stream.write_all(b"\r\n")).and_then(|()| stream.write_all(&body));
}

fn builtin(r: &Received) -> Option<Reply> {
    match r.path.as_str() {
        "/api/2.4/serverinfo" => Some(xml(
            "<serverInfo><productVersion build=\"1\">2025.3</productVersion><restApiVersion>3.27</restApiVersion></serverInfo>",
        )),
        "/api/3.27/auth/signin" => Some(xml(&format!(
            "<credentials token=\"{TOKEN}\"><site id=\"site-1\" contentUrl=\"sales\"/><user id=\"user-1\"/></credentials>"
        ))),
        _ => None,
    }
}

#[test]
fn signs_in_and_never_stores_or_prints_the_secret() {
    let f = Fixture::new(|_| None);
    let shown = f.login();
    assert_eq!(shown["siteId"], "site-1");
    assert_eq!(shown["apiVersion"], "3.27");
    assert!(!shown.to_string().contains(TOKEN));
    let sent = f.log.lock().unwrap().last().unwrap().text();
    assert_eq!(
        sent,
        "<tsRequest><credentials personalAccessTokenName=\"ci\" personalAccessTokenSecret=\"s3cret&amp;\"><site contentUrl=\"sales\"/></credentials></tsRequest>"
    );
    let saved = std::fs::read_to_string(f.dir.join("sessions.json")).unwrap();
    assert!(saved.contains(TOKEN) && !saved.contains("s3cret"));
    assert!(f.ok(&["auth", "status"]).contains("pat:ci"));
}

#[test]
fn lists_as_json_table_and_csv() {
    let f = Fixture::new(|r| {
        r.path.starts_with("/api/3.27/sites/site-1/projects?").then(|| {
            xml("<pagination pageNumber=\"1\" pageSize=\"100\" totalAvailable=\"1\"/><projects><project id=\"p1\" name=\"매출\" writeable=\"true\"/></projects>")
        })
    });
    f.login();
    let args = ["project", "list", "--filter", "name:eq:매출 A&B", "--sort", "name:asc"];
    let v: Value = serde_json::from_str(&f.ok(&args)).unwrap();
    assert_eq!(v["projects"]["project"][0]["name"], "매출");
    let r = &f.requests()[0];
    assert_eq!(r.path, "/api/3.27/sites/site-1/projects?filter=name:eq:%EB%A7%A4%EC%B6%9C%20A%26B&sort=name:asc");
    assert_eq!((r.header("x-tableau-auth"), r.header("accept")), (TOKEN, "application/xml"));
    let table = f.ok(&[&args[..], &["-o", "table", "--columns", "id,name"]].concat());
    assert_eq!(table, "id  name\n--  ----\np1  매출\n");
    assert_eq!(f.ok(&[&args[..], &["-o", "csv", "--columns", "name"]].concat()), "name\n매출\n");
}

#[test]
fn fetches_every_page() {
    let f = Fixture::new(|r| {
        let page = if r.path.contains("pageNumber=2") { 2 } else { 1 };
        r.path.contains("/users?").then(|| {
            xml(&format!("<pagination pageNumber=\"{page}\" pageSize=\"1\" totalAvailable=\"2\"/><users><user id=\"u{page}\" name=\"n\"/></users>"))
        })
    });
    f.login();
    let v: Value = serde_json::from_str(&f.ok(&["user", "list", "--all", "--page-size", "1"])).unwrap();
    let ids: Vec<_> = v["users"]["user"].as_array().unwrap().iter().map(|u| u["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["u1", "u2"]);
    assert_eq!(f.requests().len(), 2);
}

#[test]
fn says_when_a_list_is_cut() {
    let f = Fixture::new(|r| {
        let page = |size: u32, total: u32, list: &str| {
            Some(xml(&format!("<pagination pageNumber=\"1\" pageSize=\"{size}\" totalAvailable=\"{total}\"/>{list}")))
        };
        match r.path.split_once("/site-1/")?.1 {
            p if p.starts_with("projects") => page(100, 100, "<projects><project id=\"p\"/></projects>"),
            // A list without options for its pages.
            p if p.starts_with("webhooks") => page(100, 101, "<webhooks/>"),
            _ => page(100, 250, "<users><user id=\"u\" name=\"n\"><x y=\"z\"/></user></users>"),
        }
    });
    f.login();
    let run = |args: &[&str]| {
        let out = f.run(args);
        assert!(out.status.success());
        (String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    };
    let cut = "warning: these are only 100 of 250 items; use --all for every page\n";
    // The warning is not part of the list.
    assert_eq!(run(&["user", "list", "-o", "csv", "--columns", "id"]), ("id\nu\n".into(), cut.into()));
    assert_eq!(run(&["user", "list", "--page-size", "100"]).1, cut);
    let next = "warning: these are only 100 of 101 items; use --param pageNumber=2 for the next page\n";
    assert_eq!(run(&["webhook", "list"]).1, next);
    assert_eq!(run(&["api", "get", "/api/{api-version}/sites/{site-id}/webhooks", "-o", "csv"]).1, next);
    // Nothing is missing, or somebody asked for this page.
    for args in [
        &["project", "list"][..],
        &["user", "list", "--page-number", "1"],
        &["user", "list", "--param", "pageNumber=1"],
        &["webhook", "list", "--param", "pageNumber=2"],
        &["api", "get", "/api/{api-version}/sites/{site-id}/webhooks?pageNumber=2"],
        &["api", "get", "/api/{api-version}/sites/{site-id}/webhooks", "--param", "pageNumber=2"],
    ] {
        assert_eq!(run(args).1, "", "{args:?}");
    }
    // JSON keeps its shape with fewer columns.
    let v: Value = serde_json::from_str(&run(&["user", "list", "--columns", "name,x.y"]).0).unwrap();
    assert_eq!(v["users"], json!({ "user": [{ "name": "n", "x": { "y": "z" } }] }));
    assert_eq!(v["pagination"]["totalAvailable"], 250);
}

#[test]
fn follows_page_tokens_of_pulse() {
    let f = Fixture::new(|r| {
        r.path.starts_with("/api/-/pulse/subscriptions").then(|| {
            if r.path.contains("page_token=next/1") {
                json(json!({ "subscriptions": [{ "id": "b" }], "next_page_token": "" }))
            } else {
                json(json!({ "subscriptions": [{ "id": "a" }], "next_page_token": "next/1" }))
            }
        })
    });
    f.login();
    let v: Value = serde_json::from_str(&f.ok(&["pulse", "list-subscriptions", "--all"])).unwrap();
    assert_eq!(v, json!({ "subscriptions": [{ "id": "a" }, { "id": "b" }] }));
    assert!(f.requests()[0].header("accept").starts_with("application/vnd."));
}

#[test]
fn stops_when_pages_repeat() {
    let f = Fixture::new(|r| r.path.contains("/pulse/alerts").then(|| json(json!({ "alerts": [], "next_page_token": "same" }))));
    f.login();
    assert!(f.fails(&["pulse", "list-alerts", "--all"], 1).contains("same page twice"));
    assert_eq!(f.requests().len(), 2);
}

#[test]
fn publishes_a_small_file_in_one_request() {
    let f = Fixture::new(|r| (r.method == "POST" && r.path.contains("/workbooks?")).then(|| xml("<workbook id=\"w1\"/>")));
    f.login();
    std::fs::write(f.dir.join("매출.twbx"), b"PK\r\n--binary\0").unwrap();
    f.ok(&["workbook", "publish", "매출.twbx", "--project-id", P1, "--overwrite"]);
    let r = &f.requests()[0];
    assert_eq!(r.path, "/api/3.27/sites/site-1/workbooks?overwrite=true");
    let boundary = r.header("content-type").strip_prefix("multipart/mixed; boundary=").unwrap();
    let expected = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"request_payload\"\r\nContent-Type: text/xml\r\n\r\n\
         <tsRequest><workbook name=\"매출\"><project id=\"{P1}\"/></workbook></tsRequest>\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"tableau_workbook\"; filename=\"upload.twbx\"\r\nContent-Type: application/octet-stream\r\n\r\n\
         PK\r\n--binary\0\r\n--{boundary}--\r\n"
    );
    assert_eq!(r.text(), expected);
}

#[test]
fn publishes_a_large_file_in_parts() {
    let f = Fixture::new(|r| {
        let p = r.path.as_str();
        if p.ends_with("/fileUploads") || p.contains("/fileUploads/") {
            Some(xml("<fileUpload uploadSessionId=\"7:ab\" fileSize=\"1\"/>"))
        } else {
            p.contains("/datasources?").then(|| xml("<datasource id=\"d1\"/>"))
        }
    });
    f.login();
    let data: Vec<u8> = (0..2 * 1024 * 1024 + 3).map(|i| (i % 251) as u8).collect();
    std::fs::write(f.dir.join("Big.TDSX"), &data).unwrap();
    f.ok(&["datasource", "publish", "Big.TDSX", "--project-id", P1, "--chunked", "--chunk-size", "1"]);
    let rs = f.requests();
    let paths: Vec<_> = rs.iter().map(|r| format!("{} {}", r.method, r.path.replace("/api/3.27/sites/site-1", ""))).collect();
    let part = "PUT /fileUploads/7%3Aab";
    assert_eq!(paths, ["POST /fileUploads", part, part, part, "POST /datasources?datasourceType=tdsx&uploadSessionId=7:ab"]);
    let mut sent = Vec::new();
    for r in &rs[1..4] {
        let start = r.body.windows(28).position(|w| w == b"application/octet-stream\r\n\r\n").unwrap() + 28;
        let end = r.body.len() - r.header("content-type").rsplit('=').next().unwrap().len() - 8;
        sent.extend_from_slice(&r.body[start..end]);
        assert!(r.text().contains("name=\"request_payload\"\r\nContent-Type: text/xml\r\n\r\n\r\n--"));
    }
    assert!(sent == data, "the parts do not add up to the file");
    assert!(rs[4].text().contains("<datasource name=\"Big\">") && !rs[4].text().contains("tableau_datasource"));
}

#[test]
fn updates_hyper_data_with_a_request_id() {
    let f = Fixture::new(|r| match r.path.as_str() {
        p if p.contains("/fileUploads") => Some(xml("<fileUpload uploadSessionId=\"s\"/>")),
        p if p.contains("/data?") => Some(json(json!({ "job": { "id": "j" } }))),
        _ => None,
    });
    f.login();
    std::fs::write(f.dir.join("new.hyper"), b"x").unwrap();
    std::fs::write(f.dir.join("actions.json"), r#"[{"action":"insert","source-table":"a","target-table":"b"}]"#).unwrap();
    f.ok(&["datasource", "update-hyper", D1, "new.hyper", "--actions", "@actions.json"]);
    let r = f.requests().pop().unwrap();
    assert_eq!((r.method.as_str(), r.header("content-type")), ("PATCH", "application/json"));
    assert_eq!(r.header("requestid").len(), 36);
    assert_eq!(r.text(), r#"{"actions":[{"action":"insert","source-table":"a","target-table":"b"}]}"#);
}

#[test]
fn downloads_do_not_overwrite_files() {
    let f = Fixture::new(|r| {
        r.path.ends_with("/content").then(|| {
            let headers = vec![
                ("Content-Type", "application/octet-stream".into()),
                ("Content-Disposition", "name=\"tableau_workbook\"; filename=\"../S.twbx\"".into()),
            ];
            Reply(200, headers, b"\0data".to_vec())
        })
    });
    f.login();
    f.ok(&["workbook", "download", W1]);
    assert_eq!(std::fs::read(f.dir.join("S.twbx")).unwrap(), b"\0data");
    assert!(f.fails(&["workbook", "download", W1], 1).contains("--yes"));
    f.ok(&["workbook", "download", W1, "-O", "other.twbx"]);
    assert!(f.dir.join("other.twbx").exists());
    assert_eq!(f.run(&["workbook", "download", W1, "-O", "-"]).stdout, b"\0data");
}

#[test]
fn a_broken_download_leaves_the_old_file_alone() {
    let broken = Arc::new(Mutex::new(true));
    let now = broken.clone();
    let f = Fixture::new(move |r| {
        let headers = if *now.lock().unwrap() { vec![("Content-Length", "100".to_string())] } else { vec![] };
        r.path.ends_with("/content").then(|| Reply(200, headers, b"new".to_vec()))
    });
    f.login();
    let files = || {
        let names = std::fs::read_dir(&f.dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.filter(|n| n.contains(".twbx")).collect();
        names.sort();
        names
    };
    std::fs::write(f.dir.join("old.twbx"), b"old copy").unwrap();
    assert!(f.fails(&["workbook", "download", W1, "-O", "old.twbx"], 1).contains("interrupted"));
    assert_eq!(std::fs::read(f.dir.join("old.twbx")).unwrap(), b"old copy");
    // Half a file is not left behind, neither under its own name nor under a temporary one.
    assert!(f.fails(&["workbook", "download", W1, "-O", "other.twbx"], 1).contains("interrupted"));
    assert_eq!(files(), ["old.twbx"]);

    *broken.lock().unwrap() = false;
    f.ok(&["workbook", "download", W1, "-O", "old.twbx"]);
    assert_eq!((std::fs::read(f.dir.join("old.twbx")).unwrap(), files()), (b"new".to_vec(), vec!["old.twbx".to_string()]));
}

#[test]
fn reads_a_whole_private_key_from_standard_input() {
    let f = Fixture::new(|r| r.path.contains("omain").then(|| json(json!({}))));
    f.login();
    let key = "-----BEGIN PRIVATE KEY-----\nAAAA\nBBBB\n-----END PRIVATE KEY-----\n";
    std::fs::write(f.dir.join("key.pem"), key).unwrap();
    std::fs::write(f.dir.join("empty.pem"), "").unwrap();
    let run = |file: &str| {
        let input = std::fs::File::open(f.dir.join(file)).unwrap();
        let args = ["custom-domain", "create-settings", "--tls-certificate-private-key", "-"];
        f.command(&args).stdin(input).output().unwrap()
    };
    let out = run("key.pem");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(sent(f.requests().last().unwrap())["tls_certificate_private_key"], key);
    let count = f.requests().len();
    assert_eq!((run("empty.pem").status.code(), f.requests().len()), (Some(2), count));
}

#[test]
fn deleting_needs_confirmation() {
    let f = Fixture::new(|r| (r.method == "DELETE").then(|| Reply(204, vec![], vec![])));
    f.login();
    assert!(f.fails(&["workbook", "delete", W1], 2).contains("--yes"));
    assert!(f.requests().is_empty());
    assert_eq!(f.ok(&["workbook", "delete", W1, "--yes"]), "");
    f.ok(&["workbook", "delete-permission", W1, "--user-id", U1, "--capability", "Read", "--mode", "allow", "-y"]);
    f.ok(&["label", "delete-from-content", "--content", "contentType=table,id=t", "-y"]);
    let rs = f.requests();
    assert_eq!(rs[1].path, format!("/api/3.27/sites/site-1/workbooks/{W1}/permissions/users/{U1}/Read/Allow"));
    assert_eq!(rs[2].text(), "<tsRequest><contentList><content contentType=\"table\" id=\"t\"/></contentList></tsRequest>");
}

#[test]
fn reports_errors_of_the_server() {
    let f = Fixture::new(|r| {
        r.path.ends_with(&format!("/views/{V1}")).then(|| {
            Reply(
                401,
                vec![],
                b"<tsResponse><error code=\"401002\"><summary>Unauthorized</summary></error></tsResponse>".to_vec(),
            )
        })
    });
    f.login();
    let err = f.fails(&["workbook", "get", V1], 1);
    assert!(err.contains("Not Found") && err.contains("HTTP 404, code 404000"), "{err}");
    assert!(f.fails(&["view", "get", V1], 3).contains("auth login"));
    assert!(f.fails(&["workbook", "get"], 2).contains("WORKBOOK-ID"));
}

#[test]
fn environment_credentials_sign_in_again_when_the_session_expires() {
    let calls = AtomicUsize::new(0);
    let f = Fixture::new(move |r| {
        r.path.ends_with("/webhooks").then(|| match calls.fetch_add(1, Ordering::Relaxed) {
            1 => Reply(401, vec![], vec![]),
            _ => xml("<webhooks/>"),
        })
    });
    for _ in 0..2 {
        let mut c = f.command(&["webhook", "list"]);
        c.env("TABLEAU_SERVER", &f.url).env("TABLEAU_SITE", "sales").env("TABLEAU_PAT_NAME", "ci").env("TABLEAU_PAT_SECRET", "x");
        let out = c.output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    let signins = f.log.lock().unwrap().iter().filter(|r| r.path.ends_with("/signin")).count();
    // Once at the start and once after the 401; the second command reuses the saved session.
    assert_eq!(signins, 2);
    assert!(f.fails(&["auth", "status"], 3).contains("not signed in"));
}

/// Like Tableau Cloud: a sign-in ends the previous session of the same token. Returns the number of sign-ins too.
fn one_session_at_a_time() -> (Fixture, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let current = Arc::new(Mutex::new(String::new()));
    let sign_ins = count.clone();
    let f = Fixture::new(move |r| {
        if r.path.ends_with("/auth/signin") {
            let mut current = current.lock().unwrap();
            *current = format!("token-{}", sign_ins.fetch_add(1, Ordering::SeqCst) + 1);
            let site = if r.text().contains("contentUrl=\"other\"") { "other" } else { "sales" };
            return Some(xml(&format!(
                "<credentials token=\"{current}\"><site id=\"site-1\" contentUrl=\"{site}\"/><user id=\"user-1\"/></credentials>"
            )));
        }
        if r.path.ends_with("/serverinfo") {
            return None;
        }
        let valid = r.header("x-tableau-auth") == *current.lock().unwrap();
        // Long enough for the other commands to get in the way.
        std::thread::sleep(std::time::Duration::from_millis(30));
        if !valid {
            return Some(expired());
        }
        Some(if r.path.ends_with("/auth/switchSite") {
            xml("<credentials token=\"token-1\"><site id=\"site-2\" contentUrl=\"other\"/><user id=\"user-1\"/></credentials>")
        } else {
            xml("<projects/>")
        })
    });
    (f, count)
}

fn expired() -> Reply {
    let body = "<tsResponse><error code=\"401002\"><summary>Unauthorized Access</summary><detail>Invalid token.</detail></error></tsResponse>";
    Reply(401, vec![("Content-Type", "application/xml".into())], body.into())
}

#[cfg(debug_assertions)] // Only these programs have a store for tests.
mod remember {
    use super::*;

    const SECRET: &str = "s3cret&";

    fn login(f: &Fixture, more: &[&str]) -> Output {
        let args = ["auth", "login", "--server", &f.url, "--site", "sales", "--pat-name", "ci"];
        f.command(&[&args, more].concat()).env("TABLEAU_PAT_SECRET", SECRET).output().unwrap()
    }

    fn status(f: &Fixture) -> Value {
        serde_json::from_str(&f.ok(&["auth", "status"])).unwrap()
    }

    fn secrets(f: &Fixture) -> Vec<String> {
        let files = std::fs::read_dir(f.dir.join("store")).into_iter().flatten().flatten();
        files.map(|e| std::fs::read_to_string(e.path()).unwrap()).collect()
    }

    /// What the server does when a session is too old.
    fn expire(f: &Fixture) {
        let path = f.dir.join("sessions.json");
        let old = std::fs::read_to_string(&path).unwrap();
        let at = old.find("token-").unwrap();
        std::fs::write(&path, format!("{}old-{}", &old[..at], &old[at..])).unwrap();
    }

    #[test]
    fn signs_in_again_when_the_session_expires() {
        let (f, sign_ins) = one_session_at_a_time();
        let out = login(&f, &["--remember"]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(status(&f)["remembered"], true);
        assert_eq!(secrets(&f), [SECRET]);
        expire(&f);
        let out = f.run(&["project", "list", "--verbose"]);
        let shown = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
        assert!(out.status.success() && !shown.contains("s3cret"), "{shown}");
        assert_eq!(sign_ins.load(Ordering::SeqCst), 2);
        let sent = f.log.lock().unwrap().iter().rfind(|r| r.path.ends_with("/auth/signin")).unwrap().text();
        assert!(sent.contains("personalAccessTokenSecret=\"s3cret&amp;\"") && sent.contains("contentUrl=\"sales\""), "{sent}");
        // It stays remembered, and nothing but the store has the secret.
        assert_eq!(status(&f)["remembered"], true);
        assert!(!std::fs::read_to_string(f.dir.join("sessions.json")).unwrap().contains("s3cret"));
        expire(&f);
        f.ok(&["auth", "switch-site", "--content-url", "other"]);
        assert_eq!((status(&f)["site"].as_str(), sign_ins.load(Ordering::SeqCst)), (Some("other"), 3));
        f.ok(&["auth", "logout"]);
        assert!(secrets(&f).is_empty());
    }

    #[test]
    fn a_new_session_stays_read_only() {
        let (f, sign_ins) = one_session_at_a_time();
        assert!(login(&f, &["--remember", "--read-only"]).status.success());
        expire(&f);
        f.ok(&["project", "list"]);
        assert_eq!((status(&f)["readOnly"].as_bool(), sign_ins.load(Ordering::SeqCst)), (Some(true), 2));
        expire(&f);
        f.ok(&["auth", "switch-site", "--content-url", "other"]);
        assert_eq!((status(&f)["readOnly"].as_bool(), sign_ins.load(Ordering::SeqCst)), (Some(true), 3));
        assert!(f.fails(&["project", "delete", P1, "--yes"], 2).contains("profile 'default'"));
    }

    #[test]
    fn commands_at_the_same_time_share_the_new_session() {
        let (f, sign_ins) = one_session_at_a_time();
        assert!(login(&f, &["--remember"]).status.success());
        for round in 2..4 {
            expire(&f);
            let all: Vec<_> = (0..8)
                .map(|_| f.command(&["project", "list"]).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap())
                .collect();
            for c in all {
                let out = c.wait_with_output().unwrap();
                assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            }
            assert_eq!(sign_ins.load(Ordering::SeqCst), round);
        }
    }

    #[test]
    fn does_not_repeat_a_rejected_secret() {
        let sign_ins = Arc::new(AtomicUsize::new(0));
        let count = sign_ins.clone();
        let f = Fixture::new(move |r| match r.path.ends_with("/auth/signin") {
            true if count.fetch_add(1, Ordering::SeqCst) == 0 => None,
            _ if r.path.ends_with("/serverinfo") => None,
            _ => Some(expired()),
        });
        assert!(login(&f, &["--remember", "--read-only"]).status.success());
        let e = f.fails(&["project", "list"], 3);
        assert!(e.contains("rejected the remembered token 'ci'") && e.contains("--remember"), "{e}");
        assert!(secrets(&f).is_empty());
        assert_eq!((&status(&f)["remembered"], &status(&f)["readOnly"]), (&json!(false), &json!(true)));
        f.fails(&["project", "list"], 3);
        assert_eq!(sign_ins.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn keeps_the_secret_when_the_server_is_out_of_order() {
        let sign_ins = Arc::new(AtomicUsize::new(0));
        let count = sign_ins.clone();
        let f = Fixture::new(move |r| match r.path.ends_with("/auth/signin") {
            true if count.fetch_add(1, Ordering::SeqCst) == 0 => None,
            true => Some(Reply(503, vec![], Vec::new())),
            _ if r.path.ends_with("/serverinfo") => None,
            _ => Some(expired()),
        });
        assert!(login(&f, &["--remember"]).status.success());
        assert!(f.fails(&["project", "list"], 1).contains("503"));
        assert_eq!((status(&f)["remembered"].as_bool(), secrets(&f).len()), (Some(true), 1));
    }

    #[test]
    fn stores_the_secret_only_if_asked() {
        let (f, _) = one_session_at_a_time();
        assert!(login(&f, &[]).status.success());
        assert!(secrets(&f).is_empty());
        assert_eq!(status(&f)["remembered"], false);
        // A sign-in without the option forgets the secret of the one before.
        assert!(login(&f, &["--remember"]).status.success());
        assert_eq!(secrets(&f).len(), 1);
        assert!(login(&f, &[]).status.success());
        assert!(secrets(&f).is_empty());
        expire(&f);
        assert!(f.fails(&["project", "list"], 3).contains("bictl auth login"));
        let user = ["auth", "login", "--server", &f.url, "--username", "u", "--password", "p", "--remember"];
        assert!(f.fails(&user, 2).contains("--pat-name"));
    }

    #[test]
    fn says_so_if_there_is_no_store() {
        let (f, sign_ins) = one_session_at_a_time();
        let run =
            |args: &[&str]| f.command(args).env("BICTL_TEST_STORE", "none").env("TABLEAU_PAT_SECRET", SECRET).output().unwrap();
        let args = ["auth", "login", "--server", &f.url, "--pat-name", "ci"];
        let out = run(&[&args[..], &["--remember"]].concat());
        let e = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.code() == Some(1) && e.contains("credential store") && !e.contains("s3cret"), "{e}");
        assert_eq!(sign_ins.load(Ordering::SeqCst), 0);
        // Nothing else needs one.
        assert!(run(&args).status.success());
    }
}

#[test]
fn environment_credentials_open_one_session_for_all_commands() {
    let (f, sign_ins) = one_session_at_a_time();
    let start = || {
        let mut c = f.command(&["project", "list", "--server", &f.url]);
        c.env("TABLEAU_PAT_NAME", "ci")
            .env("TABLEAU_PAT_SECRET", "s")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    for c in (0..8).map(|_| start()).collect::<Vec<_>>() {
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    assert_eq!(sign_ins.load(Ordering::SeqCst), 1);
}

#[test]
fn waits_for_jobs() {
    let polls = AtomicUsize::new(0);
    let f = Fixture::new(move |r| match r.path.as_str() {
        p if p.ends_with("/refresh") => Some(xml("<job id=\"j1\" mode=\"Asynchronous\"/>")),
        p if p.ends_with("/jobs/j1") => Some(match polls.fetch_add(1, Ordering::Relaxed) {
            0 => xml("<job id=\"j1\" progress=\"0\"/>"),
            _ => xml("<job id=\"j1\" progress=\"100\" completedAt=\"2026-01-01T00:00:00Z\" finishCode=\"1\"/>"),
        }),
        _ => None,
    });
    f.login();
    let out = f.run(&["workbook", "refresh", W1, "--wait"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("job j1 failed"));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["job"]["finishCode"], 1);
    assert_eq!(f.requests()[0].text(), "<tsRequest/>");
}

#[test]
fn stops_waiting_after_a_while() {
    let f = Fixture::new(|r| match r.path.as_str() {
        p if p.ends_with("/refresh") => Some(xml("<job id=\"j1\" mode=\"Asynchronous\"/>")),
        p if p.ends_with("/jobs/j1") => Some(xml("<job id=\"j1\" progress=\"0\"/>")),
        _ => None,
    });
    f.login();
    let out = f.run(&["workbook", "refresh", W1, "--wait", "--wait-timeout", "1"]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(err.contains("job j1 has not finished after 1 s") && err.contains("`bictl job get j1 --wait`"), "{err}");
    // The answer still tells the state of the job.
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["job"]["progress"], 0);
    let count = f.requests().len();
    f.fails(&["workbook", "refresh", W1, "--wait-timeout", "1"], 2);
    f.fails(&["workbook", "refresh", W1, "--wait", "--wait-timeout", "0"], 2);
    assert_eq!(f.requests().len(), count);
}

#[test]
fn lists_failed_jobs_with_their_reasons() {
    let mode = Arc::new(Mutex::new(""));
    let now = mode.clone();
    let f = Fixture::new(move |r| {
        let error = |status, code: &str| {
            Some(Reply(
                status,
                vec![],
                format!("<tsResponse><error code=\"{code}\"><summary>No</summary></error></tsResponse>").into(),
            ))
        };
        let (path, query) = r.path.split_once('?').unwrap_or((&r.path, ""));
        match path.rsplit('/').next().unwrap() {
            "jobs" if query.contains("pageNumber=2") => Some(xml(
                "<pagination pageNumber=\"2\" pageSize=\"1000\" totalAvailable=\"1003\"/><backgroundJobs>\
                 <backgroundJob id=\"new\" status=\"Failed\" jobType=\"run_flow\" createdAt=\"2026-12-23T03:00:00Z\" endedAt=\"2026-12-23T03:05:00Z\"/>\
                 </backgroundJobs>",
            )),
            "jobs" => Some(xml(
                "<pagination pageNumber=\"1\" pageSize=\"1000\" totalAvailable=\"1003\"/><backgroundJobs>\
                 <backgroundJob id=\"old\" status=\"Failed\" jobType=\"refresh_extracts\" createdAt=\"2026-12-23T01:00:00Z\" endedAt=\"2026-12-23T01:05:00Z\"/>\
                 <backgroundJob id=\"gone\" status=\"Failed\" jobType=\"refresh_extracts\" title=\"Orders\" createdAt=\"2026-12-23T02:00:00Z\" endedAt=\"2026-12-23T02:05:00Z\"/>\
                 </backgroundJobs>",
            )),
            "old" if *now.lock().unwrap() == "limited" => {
                Some(Reply(429, vec![("Retry-After", "1800".into())], b"<tsResponse><error code=\"429000\"/></tsResponse>".to_vec()))
            }
            "old" => Some(xml(&format!(
                "<job id=\"old\" finishCode=\"1\"><extractRefreshJob><notes>Login failed, for user etl</notes><workbook id=\"{W1}\" name=\"Sales\"/></extractRefreshJob></job>"
            ))),
            "new" => Some(xml("<job id=\"new\" finishCode=\"1\"><statusNotes><statusNote type=\"x\" text=\"Out of memory\"/></statusNotes><runFlowJobType><flow id=\"f\" name=\"Clean\"/></runFlowJobType></job>")),
            "gone" => error(404, "404031"),
            _ => None,
        }
    });
    f.login();
    let args = ["job", "failures", "-o", "csv", "--columns", "name,type,id,reason,jobId", "--read-only"];
    let out = f.run(&args);
    let (shown, notes) = (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned());
    let expected =
        format!("name,type,id,reason,jobId\nClean,flow,f,Out of memory,new\nOrders,,,,gone\nSales,workbook,{W1},\"Login failed, for user etl\",old\n");
    assert_eq!((out.status.code(), shown), (Some(0), expected), "{notes}");
    assert_eq!(notes, "warning: the server did not give the details of 1 jobs\n");
    let first = &f.requests()[0].path;
    assert!(first.contains("/jobs?filter=status:eq:Failed,createdAt:gte:20") && !first.contains("jobType"), "{first}");

    let count = f.requests().len();
    let out = f.run(&["job", "failures", "--since", "2026-12-01", "--type", "refresh_extracts,run_flow", "--limit", "1"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("2 older failures are left out"));
    let rs = f.requests()[count..].to_vec();
    assert_eq!(rs.len(), 3);
    assert!(
        rs[0].path.contains("createdAt:gte:2026-12-01T00:00:00Z,jobType:in:%5Brefresh_extracts,run_flow%5D&"),
        "{}",
        rs[0].path
    );
    assert!(rs[2].path.ends_with("/jobs/new"));

    // What is known is shown, but not as if it were everything.
    *mode.lock().unwrap() = "limited";
    let out = f.run(&args);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stdout).ends_with("Orders,,,,gone\n,,,,old\n"));
    assert!(String::from_utf8_lossy(&out.stderr).contains("some reasons are missing"));

    let count = f.requests().len();
    f.fails(&["job", "failures", "--since", "yesterday"], 2);
    let shown = f.ok(&["job", "failures", "--type", "run_flow", "--dry-run"]);
    assert!(shown.starts_with("# For each job") && shown.contains("jobType:eq:run_flow&") && !shown.contains(TOKEN), "{shown}");
    assert_eq!(f.requests().len(), count);
}

#[test]
fn dry_run_sends_nothing_and_hides_secrets() {
    let f = Fixture::new(|_| None);
    let out = f.ok(&["user", "update", U1, "--password", "hunter2", "--email", "a@b.c", "--dry-run"]);
    assert!(out.starts_with(&format!("PUT https://SERVER/api/3.30/sites/SITE-ID/users/{U1}\n")), "{out}");
    assert!(out.contains("password=\"***\"") && !out.contains("hunter2"));
    std::fs::write(f.dir.join("a.twb"), b"x").unwrap();
    let out = f.ok(&["workbook", "publish", "a.twb", "--connection", "serverAddress=db,password=hunter2", "--dry-run"]);
    assert!(out.contains("[tableau_workbook: a.twb, 1 bytes]") && !out.contains("hunter2"), "{out}");
    let out = f.ok(&["auth", "login", "--server", "x", "--username", "u", "--password", "hunter2", "--dry-run"]);
    assert!(out.contains("https://x/api/") && !out.contains("hunter2"), "{out}");
    std::fs::write(f.dir.join("body.xml"), "<tsRequest>\n  <user name=\"n\" password=\"hunter2\"/>\n</tsRequest>").unwrap();
    for (args, shown) in [
        (
            &["workbook", "upload-keychain", W1, "--encrypted-keychain", "hunter2"][..],
            "<encryptedKeychain>***</encryptedKeychain>",
        ),
        (&["user", "upload-credentials", U1, "--encrypted-keychain", "hunter2"], "<encryptedKeychain>***</encryptedKeychain>"),
        (&["user", "update", U1, "--set", "user@password=hunter2"], "<user password=\"***\"/>"),
        (&["user", "update", U1, "--body", "@body.xml"], "\n  <user name=\"n\" password=\"***\"/>\n"),
        (&["user", "update", U1, "--body", "<user password=\"hunter2\">"], "hidden"),
        (&["api", "post", "/api/x", "--body", r#"{"a":{"client_secret":"hunter2"}}"#], r#"{"a":{"client_secret":"***"}}"#),
    ] {
        let out = f.ok(&[args, &["--dry-run"]].concat());
        assert!(out.contains(shown) && !out.contains("hunter2"), "{out}");
    }
    assert!(f.log.lock().unwrap().is_empty());
}

/// The words of a command line, with the quotes of a POSIX shell, up to a pipe.
fn words(line: &str) -> Vec<String> {
    let (mut out, mut word, mut quote, mut chars) = (Vec::new(), None::<String>, None, line.chars());
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '|') => break,
            (None, ' ') => out.extend(word.take()),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (Some(q), _) if c == q => quote = None,
            (Some('"'), '\\') => word.get_or_insert_default().extend(chars.next()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

/// The names and texts of README.md, which comes first, and of its translations, such as README.ko.md.
fn readmes() -> Vec<(String, String)> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let names = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned());
    let mut names: Vec<_> = names.filter(|n| n.starts_with("README.") && n.ends_with(".md")).collect();
    names.sort_by_key(|n| (n != "README.md", n.clone()));
    names.into_iter().map(|n| (n.clone(), std::fs::read_to_string(dir.join(n)).unwrap())).collect()
}

const WEBSITE: &str = "https://agramar.github.io/bictl/";

/// The parts of a README that do not depend on its language.
#[derive(Default)]
struct Outline {
    /// The code blocks and the levels of the headings, in their order.
    blocks: Vec<String>,
    /// The code in the text, and the links to other files and pages except the READMEs.
    inline: BTreeSet<String>,
    /// The links to a heading, and the anchors that GitHub gives to the headings.
    links: BTreeSet<String>,
    anchors: BTreeSet<String>,
    /// The READMEs that it links to.
    readmes: BTreeSet<String>,
}

fn outline(text: &str) -> Outline {
    let (mut out, mut code) = (Outline::default(), false);
    for line in text.lines() {
        let fence = line.starts_with("```");
        if fence || code {
            code ^= fence;
            out.blocks.push(line.into());
            continue;
        }
        if line.starts_with('#') {
            let (level, title) = line.split_once(' ').unwrap();
            out.blocks.push(level.into());
            let title = title.to_lowercase().replace(' ', "-");
            out.anchors.insert(title.chars().filter(|c| c.is_alphanumeric() || "-_".contains(*c)).collect());
        }
        out.inline.extend(line.split('`').skip(1).step_by(2).map(Into::into));
        for target in line.split("](").skip(1).filter_map(|l| l.split(')').next()) {
            match target.strip_prefix('#') {
                Some(anchor) => out.links.insert(anchor.into()),
                None if target.starts_with("README.") => out.readmes.insert(target.into()),
                // Each language can have a page of its own.
                None if target.starts_with(WEBSITE) => out.inline.insert(WEBSITE.into()),
                None => out.inline.insert(target.into()),
            };
        }
    }
    out
}

#[test]
fn translations_follow_the_readme() {
    let docs = readmes();
    assert!(docs.len() > 1 && docs[0].0 == "README.md");
    let english = outline(&docs[0].1);
    for (name, text) in &docs {
        let found = outline(text);
        for (a, b) in found.blocks.iter().zip(&english.blocks) {
            assert_eq!(a, b, "{name} differs from README.md");
        }
        assert_eq!(found.blocks.len(), english.blocks.len(), "{name} has more or fewer headings or lines of code than README.md");
        let differs: Vec<_> = found.inline.symmetric_difference(&english.inline).collect();
        assert!(differs.is_empty(), "only in one of {name} and README.md: {differs:?}");
        let broken: Vec<_> = found.links.difference(&found.anchors).collect();
        assert!(broken.is_empty(), "{name} has no headings for {broken:?}");
        for (other, _) in docs.iter().filter(|(n, _)| n != name) {
            assert!(found.readmes.contains(other), "{name} does not link to {other}");
        }
    }
}

/// The directories and texts of the pages of the website: the English one, whose directory is empty, and its translations.
fn website() -> Vec<(String, String)> {
    let site = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("site");
    let read = |dir: &str| std::fs::read_to_string(site.join(dir).join("index.html")).unwrap().replace('\r', "");
    let entries = std::fs::read_dir(&site).unwrap().map(|e| e.unwrap()).filter(|e| e.path().is_dir());
    let mut dirs: Vec<_> = entries.map(|e| format!("{}/", e.file_name().to_string_lossy())).collect();
    dirs.sort();
    [String::new()].into_iter().chain(dirs).map(|d| (d.clone(), read(&d))).collect()
}

#[test]
fn translations_follow_the_website() {
    let pages = website();
    assert!(pages.len() > 1);
    let language = |dir: &str| if dir.is_empty() { "en".to_string() } else { dir.trim_end_matches('/').to_string() };
    for (dir, page) in &pages {
        let all = |of: &'static str, start: &str, end: &str| -> Vec<String> {
            let page = &pages.iter().find(|(d, _)| if of == "english" { d.is_empty() } else { d == dir }).unwrap().1;
            page.split(start).skip(1).map(|p| p.split_once(end).unwrap().0.into()).collect()
        };
        for (start, end) in [("<kbd>", "</pre>"), (" id=\"", "\"")] {
            assert_eq!(all("this", start, end), all("english", start, end), "site/{dir}index.html differs from site/index.html");
        }
        let code = |of| all(of, "<code>", "</code>").into_iter().collect::<BTreeSet<_>>();
        assert_eq!(code("this"), code("english"), "site/{dir}index.html differs from site/index.html");

        assert!(page.contains(&format!("<html lang=\"{}\">", language(dir))), "language of site/{dir}index.html");
        for (other, _) in &pages {
            let lang = language(other);
            let alternate = format!("<link rel=\"alternate\" hreflang=\"{lang}\" href=\"{WEBSITE}{other}\">");
            let up = if dir.is_empty() { "" } else { "../" };
            let link = format!("href=\"{up}{other}\" lang=\"{lang}\" hreflang=\"{lang}\"");
            assert!(
                page.contains(&alternate) && (dir == other || page.contains(&link)),
                "site/{dir}index.html has no link to {lang}"
            );
        }
    }
}

/// The commands that the website tells people to type, which are the same in every language.
fn website_commands() -> Vec<String> {
    let page = website().remove(0).1;
    let commands = page.split("<kbd>").skip(1).map(|p| p.split_once("</kbd>").unwrap().0);
    // Options are in elements of their own.
    let commands = commands.map(|c| c.split('<').map(|s| s.split_once('>').map_or(s, |(_, text)| text)).collect::<String>());
    commands.map(|c| c.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&")).collect()
}

#[test]
fn the_website_installs_like_the_readme() {
    let readme = outline(&readmes()[0].1).blocks;
    // documented_examples_are_valid runs the commands of bictl itself, except for the sign-in.
    let commands = website_commands();
    for c in commands.iter().filter(|c| !c.starts_with("bictl ") || c.starts_with("bictl auth ")) {
        assert!(readme.contains(c), "not in README.md: {c}");
    }
    for start in ["curl ", "irm ", "/plugin "] {
        let line = readme.iter().find(|l| l.starts_with(start)).unwrap();
        assert!(commands.contains(line), "not on the website: {line}");
    }
}

#[test]
fn documented_examples_are_valid() {
    let f = Fixture::new(|_| None);
    for name in ["Sales.twbx", "orders.hyper"] {
        std::fs::write(f.dir.join(name), b"x").unwrap();
    }
    std::fs::write(f.dir.join("spec.json"), "{}").unwrap();
    std::fs::write(f.dir.join("query.graphql"), "{ workbooks { name } }").unwrap();
    std::fs::write(f.dir.join("query.json"), r#"{"fields":[]}"#).unwrap();
    let mut docs = readmes();
    for text in [include_str!("../skills/bictl/SKILL.md"), include_str!("../skills/bictl/references/recipes.md")] {
        docs.push((String::new(), text.into()));
    }
    docs.push((String::new(), website_commands().join("\n")));
    // Translations repeat the examples, and once is enough.
    let lines: BTreeSet<_> =
        docs.iter().flat_map(|(_, d)| d.lines()).map(str::trim).filter(|l| l.starts_with("bictl ")).collect();
    let mut seen = 0;
    for line in lines {
        let args = words(line);
        let args: Vec<&str> = args[1..].iter().map(String::as_str).collect();
        // Signing in asks for a secret, and the status needs a sign-in.
        if args[0] == "auth" {
            continue;
        }
        let args: Vec<&str> = args.into_iter().filter(|a| *a != "--dry-run").chain(["--dry-run"]).collect();
        let dry = f.run(&args);
        assert!(dry.status.success(), "{line}\n{}", String::from_utf8_lossy(&dry.stderr));
        seen += 1;
    }
    assert!(seen > 60, "only {seen} examples");
    assert!(f.log.lock().unwrap().is_empty());
}

#[test]
fn sends_raw_requests() {
    let f = Fixture::new(|r| (r.path == "/api/metadata/graphql").then(|| json(json!({ "data": {} }))));
    f.login();
    assert_eq!(f.ok(&["api", "post", "api/metadata/graphql", "--body", r#"{"query":"{x}"}"#]), "{\n  \"data\": {}\n}\n");
    assert_eq!(f.requests()[0].header("content-type"), "application/json");
    f.fails(&["api", "get", "https://elsewhere.example/api"], 2);
    let out = f.ok(&["api", "get", "/api/{api-version}/sites/{site-id}/jobs", "--param", "filter=a b", "--dry-run"]);
    assert!(out.starts_with(&format!("GET {}/api/3.27/sites/site-1/jobs?filter=a%20b\n", f.url)), "{out}");
}

#[test]
fn read_only_mode_refuses_changes() {
    let f = Fixture::new(|r| match r.path.as_str() {
        "/api/metadata/graphql" => Some(json(json!({ "data": { "workbooks": [] } }))),
        p if p.ends_with("/labels") => Some(xml("<labelList/>")),
        p if p.ends_with("/projects") => Some(xml("<projects/>")),
        _ => (r.method == "DELETE").then(|| Reply(204, vec![], vec![])),
    });
    f.login();
    std::fs::write(f.dir.join("a.twb"), b"x").unwrap();
    for args in [
        &["workbook", "delete", W1, "--yes"][..],
        &["workbook", "refresh", W1],
        &["workbook", "publish", "a.twb"],
        &["user", "update", U1, "--email", "a@b.c"],
        &["file-upload", "upload", "a.twb"],
        // A GET request, but it calls the address of the webhook.
        &["webhook", "test", "h1"],
        &["api", "get", "/api/3.27/sites/site-1/webhooks/h1/test"],
        &["api", "get", "/api/3.27/sites/site-1/webhooks/h1/te%73t"],
        &["api", "delete", "/api/3.27/sites/site-1/workbooks/w1"],
        &["api", "post", "/api/3.27/sites/site-1/projects", "--body", "<tsRequest/>"],
        &["api", "post", "/api/metadata/graphql/../../3.27/auth/signout"],
    ] {
        let err = f.fails(&[args, &["--read-only"]].concat(), 2);
        assert!(err.contains("read-only mode is on"), "{args:?}: {err}");
    }
    // Nothing after # is sent, so this would be the same request.
    assert!(f.fails(&["api", "get", "/api/3.27/sites/site-1/webhooks/h1/test#x", "--read-only"], 2).contains("%23"));
    assert!(f.requests().is_empty());

    f.ok(&["project", "list", "--read-only"]);
    f.ok(&["label", "list", "--content", "contentType=table,id=t", "--read-only"]);
    f.ok(&["metadata", "query", "{ workbooks { name } }", "--read-only"]);
    f.ok(&["api", "post", "/api/metadata/graphql", "--body", "{}", "--read-only"]);
    assert_eq!(f.requests().len(), 4);
    assert!(f.ok(&["workbook", "delete", W1, "--read-only", "--dry-run"]).starts_with("DELETE "));

    for (value, refused) in [("1", true), ("true", true), ("ture", true), ("0", false), ("false", false), ("", false)] {
        let out = f.command(&["workbook", "delete", W1, "--yes"]).env("BICTL_READ_ONLY", value).output().unwrap();
        assert_eq!(out.status.code(), Some(if refused { 2 } else { 0 }), "BICTL_READ_ONLY={value}");
    }
}

#[test]
fn a_profile_can_be_read_only() {
    let f = several_sites();
    f.login();
    std::fs::write(f.dir.join("a.twb"), b"x").unwrap();
    let login = |before: &[&str], profile: &str, more: &[&str]| {
        let args = ["auth", "login", "--profile", profile, "--server", &f.url, "--site", "sales", "--pat-name", "ci"];
        f.command(&[before, &args, more].concat()).env("TABLEAU_PAT_SECRET", "s").output().unwrap()
    };
    let read_only = |profile: &str| -> Value {
        let v: Value = serde_json::from_str(&f.ok(&["auth", "status", "--profile", profile])).unwrap();
        v["readOnly"].clone()
    };
    let delete = ["project", "delete", P1, "--yes"];

    let out = login(&[], "prod", &["--read-only"]);
    assert!(out.status.success() && out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["readOnly"], true);
    let count = f.requests().len();
    for args in [
        &delete[..],
        &["project", "update", P1, "--name", "n"],
        &["file-upload", "upload", "a.twb"],
        &["api", "delete", "/api/3.27/sites/id-sales/projects/p1"],
    ] {
        let e = f.fails(&[args, &["--profile", "prod"]].concat(), 2);
        assert!(e.contains("read-only mode is on (profile 'prod')"), "{args:?}: {e}");
        let out = f.command(args).env("TABLEAU_PROFILE", "prod").env("BICTL_READ_ONLY", "0").output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
    assert_eq!(f.requests().len(), count);
    f.ok(&["project", "list", "--profile", "prod"]);
    assert!(f.ok(&[&delete[..], &["--profile", "prod", "--dry-run"]].concat()).starts_with("DELETE "));

    // Other sign-ins are not affected.
    f.ok(&delete);
    f.ok(&[&delete[..], &["--profile", "prod", "--token", "given", "--site-id", "id-sales"]].concat());
    assert!(login(&[], "default", &["--read-only"]).status.success());
    f.fails(&delete, 2);
    assert!(as_robot(&f, "sales", &delete).status.success());

    let v: Value = serde_json::from_str(&f.ok(&["auth", "list"])).unwrap();
    assert_eq!((&v[0]["readOnly"], &v[1]["readOnly"]), (&json!(true), &json!(true)));
    f.ok(&["auth", "switch-site", "--content-url", "other", "--profile", "prod"]);
    assert_eq!(read_only("prod"), true);

    // It ends with the next sign-in, but not silently.
    let out = login(&[], "prod", &[]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("profile 'prod' is no longer read-only"));
    assert_eq!(read_only("prod"), false);
    f.ok(&[&delete[..], &["--profile", "prod"]].concat());
    assert!(login(&["--read-only"], "prod", &[]).status.success());
    assert_eq!(read_only("prod"), true);

    // The variable is not saved.
    let mut c = f.command(&["auth", "login", "--profile", "test", "--server", &f.url, "--pat-name", "ci", "--pat-secret", "s"]);
    let out = c.env("BICTL_READ_ONLY", "1").output().unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&out.stdout).unwrap()["readOnly"], true);
    assert_eq!(read_only("test"), false);
}

fn sent(r: &Received) -> Value {
    serde_json::from_str(&r.text()).unwrap()
}

#[test]
fn queries_the_metadata_api() {
    let f = Fixture::new(|r| {
        let body = (r.path == "/api/metadata/graphql").then(|| sent(r))?;
        let (query, after) =
            (body["query"].as_str().unwrap().to_string(), body["variables"]["after"].as_str().unwrap_or("").to_string());
        let warning = json!({ "message": "Showing partial results.", "extensions": { "severity": "WARNING", "code": "NODE_LIMIT_EXCEEDED" } });
        Some(json(if query.contains("broken") {
            json!({ "data": null, "errors": [{ "message": "Field 'broken' is undefined" }] })
        } else if query.contains("partial") {
            json!({ "data": { "flows": [{ "name": "f" }] }, "errors": [{ "message": "Slow down", "extensions": { "severity": "ERROR", "code": "RATE_EXCEEDED" } }] })
        } else if query.contains("Connection") {
            let (name, more) = if after.is_empty() { ("a", true) } else { ("b", false) };
            json!({ "data": { "workbooksConnection": { "nodes": [{ "name": name }], "pageInfo": { "hasNextPage": more, "endCursor": "c1" } } } })
        } else {
            json!({ "data": { "workbooks": [{ "name": "매출", "owner": { "name": "Ana" } }] }, "errors": [warning] })
        }))
    });
    f.login();

    let out = f.run(&[
        "metadata",
        "query",
        "query($n: String) { workbooks(filter: {name: $n}) { name } }",
        "--var",
        "n=매출",
        "-o",
        "csv",
    ]);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "name,owner.name\n매출,Ana\n");
    assert!(String::from_utf8_lossy(&out.stderr).contains("warning: Showing partial results (NODE_LIMIT_EXCEEDED)"));
    assert_eq!(sent(&f.requests()[0])["variables"], json!({ "n": "매출" }));
    assert_eq!(f.requests()[0].header("content-type"), "application/json");

    assert!(f.fails(&["metadata", "query", "{ broken }"], 1).contains("Field 'broken' is undefined"));
    // Results that come with an error are shown, but do not count as success.
    let out = f.run(&["metadata", "query", "{ partial }", "-o", "csv"]);
    assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stdout).as_ref()), (Some(1), "name\nf\n"));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Slow down (RATE_EXCEEDED)"));

    let paged =
        "query($after: String) { workbooksConnection(after: $after) { nodes { name } pageInfo { hasNextPage endCursor } } }";
    assert_eq!(f.ok(&["metadata", "query", paged, "--all", "-o", "csv"]), "name\na\nb\n");
    assert_eq!(sent(f.requests().last().unwrap())["variables"], json!({ "after": "c1" }));
    let out = f.run(&["metadata", "query", paged, "-o", "csv"]);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "name\na\n");
    assert!(String::from_utf8_lossy(&out.stderr).contains("--all fetches every page"));
    assert!(f.fails(&["metadata", "query", "{ workbooks { name } }", "--all"], 2).contains("$after"));
    assert!(f.fails(&["metadata", "query", "{x}", "--var", "n"], 2).contains("NAME=VALUE"));
    let shown = f.ok(&["metadata", "query", "{x}", "--variables", r#"{"first":5}"#, "--dry-run"]);
    assert!(shown.starts_with("POST ") && shown.contains(r#""variables":{"first":5}"#) && !shown.contains(TOKEN), "{shown}");
}

#[test]
fn shows_the_schema_of_the_metadata_api() {
    let f = Fixture::new(|r| {
        let body = (r.path == "/api/metadata/graphql").then(|| sent(r))?;
        let list =
            |of: &str| json!({ "kind": "NON_NULL", "ofType": { "kind": "LIST", "ofType": { "kind": "OBJECT", "name": of } } });
        Some(json(match body["variables"]["name"].as_str() {
            None => json!({ "data": { "__schema": { "queryType": { "name": "Query", "kind": "OBJECT", "fields": [
                { "name": "workbooks", "description": "Fetch\n  workbooks", "type": list("Workbook") },
                { "name": "workbooksConnection", "description": "", "type": { "kind": "OBJECT", "name": "WorkbooksConnection" } }
            ] } } } }),
            Some("Workbook_Filter") => {
                json!({ "data": { "__type": { "name": "Workbook_Filter", "kind": "INPUT_OBJECT", "fields": null,
                "inputFields": [{ "name": "luid", "description": null, "type": { "kind": "SCALAR", "name": "String" } }] } } })
            }
            Some(_) => json!({ "data": { "__type": null } }),
        }))
    });
    f.login();
    assert_eq!(f.ok(&["metadata", "schema", "-o", "csv"]), "name,type,description\nworkbooks,[Workbook]!,Fetch workbooks\n");
    let v: Value = serde_json::from_str(&f.ok(&["metadata", "schema", "Workbook_Filter"])).unwrap();
    assert_eq!(v["fields"], json!([{ "name": "luid", "type": "String" }]));
    assert!(f.fails(&["metadata", "schema", "workbook"], 2).contains("case-sensitive"));
}

#[test]
fn shows_lineage() {
    const LUID: &str = "57a8c84f-0671-4df5-964b-774fc68968b1";
    let f = Fixture::new(|r| {
        let body = (r.path == "/api/metadata/graphql").then(|| sent(r))?;
        let orders = json!({ "name": "orders", "luid": "t1", "database": { "name": "dw" } });
        Some(json(json!({ "data": { "items": match body["variables"]["item"].as_str().unwrap() {
            "Sales" => json!([{ "name": "Sales", "luid": "w1", "projectName": "A" }, { "name": "Sales", "luid": "w2", "projectName": "B" }]),
            "none" => json!([]),
            _ => json!([{ "name": "Sales", "luid": "w1", "projectName": "A", "upstreamDatasources": [{ "name": "DS", "luid": "d1", "projectName": "P" }, null],
                "upstreamFlows": null, "upstreamTables": [orders], "upstreamDatabases": [] }]),
        } } })))
    });
    f.login();
    let csv = f.ok(&["metadata", "lineage", "workbook", LUID, "-o", "csv"]);
    assert_eq!(csv, "direction,type,name,luid,project,database\nupstream,datasource,DS,d1,P,\nupstream,table,orders,t1,,dw\n");
    let query = sent(&f.requests()[0])["query"].as_str().unwrap().to_string();
    assert!(
        query.contains("workbooks(filter: { luid: $item })") && query.contains("upstreamTables { name luid database { name } }"),
        "{query}"
    );
    let v: Value = serde_json::from_str(&f.ok(&["metadata", "lineage", "workbook", LUID])).unwrap();
    assert_eq!((&v["name"], &v["lineage"][1]["database"]), (&json!("Sales"), &json!("dw")));
    let err = f.fails(&["metadata", "lineage", "workbook", "Sales"], 2);
    assert!(err.contains("2 workbooks have the name Sales") && err.contains("w2  project B"), "{err}");
    assert!(f.fails(&["metadata", "lineage", "table", "none"], 1).contains("no table with the name none"));
    f.fails(&["metadata", "lineage", "view", "x"], 2);
}

#[test]
fn queries_data_sources() {
    let f = Fixture::new(|r| match r.path.as_str() {
        "/api/v1/vizql-data-service/read-metadata" => Some(json(json!({ "data": [
            { "fieldName": "x_1", "fieldCaption": "지역", "dataType": "STRING", "fieldRole": "DIMENSION", "defaultAggregation": "COUNT", "logicalTableId": "t" },
            { "fieldName": "x_2", "fieldCaption": "Margin", "dataType": "REAL", "fieldRole": "MEASURE", "defaultAggregation": "SUM", "formula": "[a]/[b]" }
        ], "extraData": { "parameters": [] } }))),
        "/api/v1/vizql-data-service/query-datasource" => {
            let query = sent(r)["query"].to_string();
            Some(if query.contains("Unknown") {
                Reply(
                    400,
                    vec![("Content-Type", "application/json".into())],
                    br#"{"errorCode":"400803","message":"Unknown Field: Unknown."}"#.to_vec(),
                )
            } else if query.contains("Broken") {
                json(json!({ "data": [{ "Broken": 1 }], "error": { "errorCode": "500000", "debug": null } }))
            } else if query.contains("Cut") {
                Reply(200, vec![("Content-Type", "application/json".into())], br#"{"data":[{"Cut":1},"#.to_vec())
            } else if query.contains("Nothing") {
                json(json!({ "data": [] }))
            } else {
                json(json!({ "data": [{ "지역": "동부", "SUM(Sales)": 1378840.5509999855 }, { "지역": null, "SUM(Sales)": 2 }] }))
            })
        }
        _ => None,
    });
    f.login();
    assert_eq!(
        f.ok(&["datasource", "fields", D1, "-o", "csv", "--read-only"]),
        "name,type,role,aggregation,formula\n지역,STRING,DIMENSION,COUNT,\nMargin,REAL,MEASURE,SUM,[a]/[b]\n"
    );
    assert!(f.ok(&["datasource", "fields", D1, "-o", "raw"]).contains("logicalTableId"));

    let args =
        ["datasource", "query", D1, "--fields", "지역,SUM(Sales)", "--sort", "SUM(Sales):desc", "--limit", "5", "--read-only"];
    assert_eq!(f.ok(&[&args[..], &["-o", "csv"]].concat()), "지역,SUM(Sales)\n동부,1378840.5509999855\n,2\n");
    let r = f.requests().pop().unwrap();
    assert_eq!(
        sent(&r),
        json!({ "datasource": { "datasourceLuid": D1 }, "options": { "rowLimit": 5 }, "query": { "fields": [
            { "fieldCaption": "지역" },
            { "fieldCaption": "Sales", "function": "SUM", "sortDirection": "DESC", "sortPriority": 1 }
        ] } })
    );
    let rows: Value = serde_json::from_str(&f.ok(&args)).unwrap();
    assert_eq!(rows[0]["지역"], "동부");
    assert_eq!(f.ok(&["datasource", "query", D1, "--fields", "Nothing"]), "[]\n");
    f.ok(&["datasource", "query", D1, "--query", r#"{"fields":[{"fieldCaption":"a"}]}"#]);
    assert_eq!(sent(f.requests().last().unwrap())["query"], json!({ "fields": [{ "fieldCaption": "a" }] }));

    assert!(f
        .fails(&["datasource", "query", D1, "--fields", "Unknown"], 1)
        .contains("Unknown Field: Unknown. (HTTP 400, code 400803)"));
    // The rows before a failure are printed, but the command does not succeed.
    let out = f.run(&["datasource", "query", D1, "--fields", "Broken", "-o", "csv"]);
    assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stdout).as_ref()), (Some(1), "Broken\n1\n"));
    assert!(String::from_utf8_lossy(&out.stderr).contains("rows are missing"));
    assert!(f.fails(&["datasource", "query", D1, "--fields", "Cut"], 1).contains("not complete JSON"));

    let count = f.requests().len();
    f.fails(&["datasource", "query", D1], 2);
    f.fails(&["datasource", "query", D1, "--query", "{}", "--fields", "a"], 2);
    f.fails(&["datasource", "query", D1, "--query", "[]"], 2);
    f.fails(&["datasource", "query", D1, "--fields", "a", "--limit", "0"], 2);
    let shown = f.ok(&["datasource", "query", D1, "--fields", "a", "--dry-run"]);
    assert!(shown.starts_with("POST ") && shown.contains("X-Tableau-Auth: ***") && !shown.contains(TOKEN), "{shown}");
    assert_eq!(f.requests().len(), count);
}

#[test]
fn lists_unused_content() {
    let source = |id: &str, project: &str, url: &str| {
        format!("<datasource id=\"{id}\" name=\"Site Content\" contentUrl=\"{url}\" updatedAt=\"2026-12-22T03:00:00Z\"><project name=\"{project}\"/></datasource>")
    };
    let found = [
        source(W1, "Finance", "SiteContent_1"),
        source(D1, "Admin Insights", "SiteContent"),
        source(V1, "Admin Insights", "SiteContent_2"),
    ];
    let mode = Arc::new(Mutex::new(""));
    let now = mode.clone();
    let f = Fixture::new(move |r| {
        let mode = *now.lock().unwrap();
        Some(match r.path.split('?').next().unwrap() {
            "/api/3.27/sites/site-1/datasources" if mode == "missing" => xml("<datasources/>"),
            "/api/3.27/sites/site-1/datasources" => xml(&format!("<datasources>{}</datasources>", found.concat())),
            "/api/v1/vizql-data-service/query-datasource" if mode == "forbidden" => {
                Reply(403, vec![], br#"{"errorCode":"403800","message":"API access permission denied."}"#.to_vec())
            }
            "/api/v1/vizql-data-service/query-datasource" if mode == "fields" => {
                Reply(400, vec![], br#"{"errorCode":"400803","message":"Unknown Field: Item LUID."}"#.to_vec())
            }
            "/api/v1/vizql-data-service/query-datasource" => {
                let row = |kind: &str, name: &str, accessed: Value, size: u32| json!({ "type": kind, "name": name, "id": W1, "project": "Finance", "owner": "ana@example.com", "created": "2019-05-01T10:00:00", "accessed": accessed, "size": size });
                let mut v = json!({ "data": [
                    row("Workbook", "Old", json!("2020-01-01T00:00:00"), 5),
                    row("Datasource", "Never", Value::Null, 7),
                    row("Workbook", "Used", json!("2999-01-01T00:00:00"), 5),
                    row("Workbook", "Odd", json!("gestern"), 5)
                ] });
                if mode == "cut" {
                    v["error"] = json!({ "errorCode": "500000" });
                }
                json(v)
            }
            _ => return None,
        })
    });
    f.login();
    let out = f.run(&["content", "stale", "-o", "csv", "--columns", "type,name,id,lastAccess,neverOpened,size", "--read-only"]);
    let (shown, notes) = (String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned());
    let expected =
        format!("type,name,id,lastAccess,neverOpened,size\ndatasource,Never,{W1},,true,7\nworkbook,Old,{W1},2020-01-01T00:00:00,false,5\n");
    assert_eq!((out.status.success(), shown), (true, expected), "{notes}");
    assert!(notes.contains("1 items are left out") && notes.contains("last updated on 2026-12-22"), "{notes}");
    let body = sent(f.requests().last().unwrap());
    assert_eq!(body["datasource"]["datasourceLuid"], D1);
    assert_eq!(body["query"]["filters"][0]["values"], json!(["Workbook", "Datasource"]));
    assert_eq!(
        (&body["query"]["filters"][1]["values"], &body["query"]["filters"][1]["exclude"]),
        (&json!(["Admin Insights"]), &json!(true))
    );

    let args = ["content", "stale", "--type", "workbook", "--project", "Finance", "--project", "R&D, new", "--days", "30"];
    let out = f.run(&args);
    assert!(String::from_utf8_lossy(&out.stderr).contains("none of these items in a project with the name R&D, new"));
    let body = sent(f.requests().last().unwrap());
    assert_eq!(body["query"]["filters"][0]["values"], json!(["Workbook"]));
    assert_eq!(
        (&body["query"]["filters"][1]["values"], &body["query"]["filters"][1]["exclude"]),
        (&json!(["Finance", "R&D, new"]), &json!(false))
    );

    for (what, text) in [
        ("missing", "Only Tableau Cloud has it"),
        ("forbidden", "you need the API Access permission"),
        ("fields", "bictl datasource fields 55555555"),
        ("cut", "rows are missing"),
    ] {
        *mode.lock().unwrap() = what;
        let e = f.fails(&["content", "stale"], 1);
        assert!(e.contains(text), "{what}: {e}");
    }
    let count = f.requests().len();
    f.fails(&["content", "stale", "--days", "0"], 2);
    let shown = f.ok(&["content", "stale", "--dry-run"]);
    assert!(shown.starts_with("# DATASOURCE-ID is the LUID of Site Content") && !shown.contains(TOKEN), "{shown}");
    assert_eq!(f.requests().len(), count);
}

#[test]
fn finds_items_by_name() {
    let f = Fixture::new(|r| {
        let item = |kind: &str, id: &str, name: &str, project: &str| {
            format!("<{kind} id=\"{id}\" name=\"{name}\"><project id=\"p\" name=\"{project}\"/></{kind}>")
        };
        let pages = |total: usize, list: String| {
            Some(xml(&format!("<pagination pageNumber=\"1\" pageSize=\"1000\" totalAvailable=\"{total}\"/>{list}")))
        };
        if r.method != "GET" {
            return (!r.path.contains("/auth/")).then(|| Reply(204, vec![], vec![]));
        }
        let (path, query) = r.path.split_once('?').unwrap_or((&r.path, ""));
        match path.rsplit('/').next().unwrap() {
            p if p.eq_ignore_ascii_case("serverinfo") => None,
            // The filter of the server may be less strict than the name.
            "workbooks" if query.contains("name:eq:Monthly%20Sales&") => pages(
                2,
                format!(
                    "<workbooks>{}{}</workbooks>",
                    item("workbook", W1, "Monthly Sales", "Finance"),
                    item("workbook", "x", "monthly sales", "A")
                ),
            ),
            "workbooks" if query.contains("name:eq:Twice") => pages(
                2,
                format!(
                    "<workbooks>{}{}</workbooks>",
                    item("workbook", W1, "Twice", "Finance"),
                    item("workbook", V1, "Twice", "HR")
                ),
            ),
            "workbooks" if query.contains("pageNumber=2") => {
                pages(1001, format!("<workbooks>{}</workbooks>", item("workbook", W1, "A, B &amp; C", "Finance")))
            }
            "workbooks" if !query.contains("filter") => {
                pages(1001, format!("<workbooks>{}</workbooks>", item("workbook", V1, "A", "Finance")))
            }
            "users" if query.contains("ana%40example.com") => {
                pages(1, format!("<users><user id=\"{U1}\" name=\"ana@example.com\"/></users>"))
            }
            "projects" => pages(1, format!("<projects><project id=\"{P1}\" name=\"재무\"/></projects>")),
            "datasources" => pages(1, format!("<datasources>{}</datasources>", item("datasource", D1, "Orders", "Finance"))),
            _ => pages(0, "<workbooks/>".into()),
        }
    });
    f.login();
    let last = || f.requests().pop().unwrap();

    let out = f.run(&["workbook", "delete", "Monthly Sales", "--yes"]);
    assert_eq!(String::from_utf8_lossy(&out.stderr), format!("workbook Monthly Sales: {W1}  project Finance\n"));
    assert_eq!((last().method.as_str(), last().path), ("DELETE", format!("/api/3.27/sites/site-1/workbooks/{W1}")));
    // Without --yes, the item that was found is shown, and nothing is deleted.
    assert!(f.fails(&["workbook", "delete", "Monthly Sales"], 2).contains(&format!("{W1}  project Finance")));
    assert_eq!(last().method, "GET");

    let err = f.fails(&["workbook", "delete", "Twice", "--yes"], 2);
    assert!(err.contains("2 workbooks have the name Twice") && err.contains(&format!("{V1}  project HR")), "{err}");
    assert!(f.fails(&["workbook", "refresh", "Nothing"], 1).contains("no workbook with the name Nothing"));
    assert_eq!(last().method, "GET");

    // A filter cannot have these characters, so the whole list is read.
    f.ok(&["workbook", "refresh", "A, B & C"]);
    assert_eq!(last().path, format!("/api/3.27/sites/site-1/workbooks/{W1}/refresh"));

    f.ok(&["workbook", "update", W1, "--project-id", "재무", "--owner-id", "ana@example.com"]);
    assert!(last().text().contains(&format!("<project id=\"{P1}\"/><owner id=\"{U1}\"/>")), "{}", last().text());
    f.ok(&["workbook", "add-permissions", "Monthly Sales", "--user-id", "ana@example.com", "--allow", "Read"]);
    assert!(last().text().contains(&format!("<user id=\"{U1}\"/>")), "{}", last().text());
    f.ok(&["workbook", "delete-permission", W1, "--user-id", "ana@example.com", "--capability", "Read", "--mode", "allow", "-y"]);
    assert!(last().path.ends_with(&format!("/users/{U1}/Read/Allow")));
    f.ok(&["group", "add-users", U1, "--user-id", "ana@example.com", "--user-id", V1]);
    assert!(last().text().contains(&format!("<user id=\"{U1}\"/><user id=\"{V1}\"/>")), "{}", last().text());

    // An embedded data source can have the name of a published one, and --key has its own meaning.
    f.ok(&["workbook", "create-extracts", W1, "--datasource-id", "Orders"]);
    assert!(last().text().contains("id=\"Orders\""), "{}", last().text());
    let count = f.requests().len();
    f.ok(&["workbook", "get", "MonthlySales", "--key", "contentUrl"]);
    assert_eq!((f.requests().len() - count, last().path.contains("/workbooks/MonthlySales?key=contentUrl")), (1, true));

    let count = f.requests().len();
    let out = f.ok(&["workbook", "refresh", "Monthly Sales", "--dry-run"]);
    assert!(out.starts_with("# WORKBOOK-ID is the LUID of the workbook Monthly Sales, which is looked up first: GET "), "{out}");
    assert!(
        out.contains("/workbooks?filter=name:eq:Monthly%20Sales&") && out.contains("/workbooks/WORKBOOK-ID/refresh\n"),
        "{out}"
    );
    let out = f.ok(&["group", "add-users", U1, "--user-id", "a", "--user-id", "b", "--dry-run"]);
    assert!(out.contains("<user id=\"USER-ID\"/>") && out.contains("<user id=\"USER-ID-2\"/>"), "{out}");
    let out = f.ok(&["datasource", "query", "Orders", "--fields", "a", "--dry-run"]);
    assert!(out.starts_with("# DATASOURCE-ID is") && out.contains(r#""datasourceLuid":"DATASOURCE-ID""#), "{out}");
    assert_eq!(f.requests().len(), count);
}

#[test]
fn finds_items_by_path() {
    // Finance/EMEA and HR/EMEA have a workbook Sales each, and there is another one in the project R/D.
    let f = Fixture::new(|r| {
        if r.method != "GET" {
            return (!r.path.contains("/auth/")).then(|| Reply(204, vec![], vec![]));
        }
        let list = |kind: &str, items: &[(&str, &str, &str)]| {
            let items: String =
                items.iter().map(|(id, name, inner)| format!("<{kind} id=\"{id}\" name=\"{name}\"{inner}</{kind}>")).collect();
            let name = if kind == "customView" { "customViews".into() } else { format!("{kind}s") };
            Some(xml(&format!("<pagination pageNumber=\"1\" pageSize=\"1000\" totalAvailable=\"1\"/><{name}>{items}</{name}>")))
        };
        let (path, query) = r.path.split_once("/site-1/")?.1.split_once('?').unwrap_or((r.path.split_once("/site-1/")?.1, ""));
        let name = query.strip_prefix("filter=name:eq:").and_then(|q| q.split('&').next()).unwrap_or_default();
        let emea = |id: &str| format!("><project id=\"{id}\" name=\"EMEA\"/>");
        match (path, name) {
            ("projects", "") => list(
                "project",
                &[
                    ("fin", "Finance", ">"),
                    ("hr", "HR", ">"),
                    ("fin-emea", "EMEA", " parentProjectId=\"fin\">"),
                    ("hr-emea", "EMEA", " parentProjectId=\"hr\">"),
                    ("rd", "R/D", ">"),
                ],
            ),
            ("projects", "EMEA") => list(
                "project",
                &[("fin-emea", "EMEA", " parentProjectId=\"fin\">"), ("hr-emea", "EMEA", " parentProjectId=\"hr\">")],
            ),
            ("projects", _) => list("project", &[]),
            ("workbooks", "Sales") => list(
                "workbook",
                &[
                    ("w-fin", "Sales", &emea("fin-emea")),
                    ("w-hr", "Sales", &emea("hr-emea")),
                    ("w-rd", "Sales", "><project id=\"rd\" name=\"R/D\"/>"),
                ],
            ),
            ("workbooks", "Q1/Q2") => list("workbook", &[("w-q", "Q1/Q2", &emea("fin-emea"))]),
            ("workbooks", "Both/Ways") => list("workbook", &[("b1", "Both/Ways", &emea("fin-emea"))]),
            ("workbooks", "Ways") => list("workbook", &[("b2", "Ways", "><project id=\"b\" name=\"Both\"/>")]),
            ("workbooks", _) => list("workbook", &[]),
            ("views", "Overview") => list(
                "view",
                &[("v-fin", "Overview", "><workbook id=\"w-fin\"/>"), ("v-hr", "Overview", "><workbook id=\"w-hr\"/>")],
            ),
            ("views", _) => list("view", &[]),
            (p, _) if p.starts_with("workbooks/") && p.ends_with("/views") => {
                let id = p.split('/').nth(1).unwrap();
                Some(xml(&format!(
                    "<views><view id=\"{}\" name=\"Overview\"/><view id=\"x\" name=\"Other\"/></views>",
                    id.replace("w-", "v-")
                )))
            }
            ("workbooks/w-fin", _) => {
                Some(xml("<workbook id=\"w-fin\" name=\"Sales\"><project id=\"fin-emea\" name=\"EMEA\"/></workbook>"))
            }
            ("customviews", "Mine") => list(
                "customView",
                &[
                    ("c1", "Mine", "><view id=\"v\" name=\"Overview\"/><workbook id=\"w\" name=\"Sales\"/>"),
                    ("c2", "Mine", "><view id=\"v\" name=\"Other\"/><workbook id=\"w\" name=\"Sales\"/>"),
                ],
            ),
            ("customviews", _) => list("customView", &[]),
            ("users", "twice") => list("user", &[("u1", "twice", ">"), ("u2", "twice", ">")]),
            ("users", _) => list("user", &[]),
            _ => None,
        }
    });
    f.login();
    // The LUID that a command for this item uses.
    let found = |group: &str, name: &str| {
        f.ok(&[group, "delete", name, "--yes"]);
        f.requests().pop().unwrap().path.rsplit('/').next().unwrap().to_string()
    };
    assert_eq!(found("workbook", "Finance/EMEA/Sales"), "w-fin");
    assert_eq!(found("workbook", "HR/EMEA/Sales"), "w-hr");
    assert_eq!(found("project", "HR/EMEA"), "hr-emea");
    // A slash can be part of a name.
    assert_eq!(found("workbook", "R/D/Sales"), "w-rd");
    assert_eq!(found("workbook", "Q1/Q2"), "w-q");
    assert_eq!(found("workbook", "Finance/EMEA/Q1/Q2"), "w-q");
    assert_eq!(found("custom-view", "Overview/Mine"), "c1");
    assert_eq!(found("custom-view", "Sales/Other/Mine"), "c2");
    f.ok(&["view", "add-tags", "HR/EMEA/Sales/Overview", "--tag", "t"]);
    assert!(f.requests().pop().unwrap().path.contains("/views/v-hr/"));

    // The name of the project itself is enough without the list of all projects.
    let count = f.requests().len();
    assert!(f.fails(&["workbook", "delete", "D/Sales", "--yes"], 1).contains("no workbook with the name or path D/Sales"));
    assert_eq!(f.requests().len(), count + 2);

    let count = f.requests().iter().filter(|r| r.method != "GET").count();
    let e = f.fails(&["workbook", "delete", "EMEA/Sales", "--yes"], 2);
    assert!(e.contains("2 workbooks have the name EMEA/Sales; use the LUID or a longer path:\n"), "{e}");
    assert!(e.contains("w-fin  project Finance/EMEA\n") && e.contains("w-hr  project HR/EMEA\n"), "{e}");
    let e = f.fails(&["project", "delete", "EMEA", "--yes"], 2);
    assert!(e.contains("such as PROJECT/EMEA:") && e.contains("hr-emea  project HR\n"), "{e}");
    // The list of views has only the LUIDs of the workbooks; one of these cannot be read.
    let e = f.fails(&["view", "delete-tag", "Overview", "t", "--yes"], 2);
    assert!(e.contains("such as WORKBOOK/Overview:") && e.contains("v-fin  project Finance/EMEA  workbook Sales  w"), "{e}");
    assert!(e.contains("v-hr  workbook w-hr"), "{e}");
    // An item with the name and another one with the path are not the same.
    let e = f.fails(&["workbook", "delete", "Both/Ways", "--yes"], 2);
    assert!(e.contains("b1  project Finance/EMEA") && e.contains("b2  project Both"), "{e}");
    assert_eq!(f.requests().iter().filter(|r| r.method != "GET").count(), count);

    // Users are in nothing.
    let count = f.requests().len();
    assert!(f.fails(&["user", "remove", "twice", "--yes"], 2).contains("2 users have the name twice; use the LUID:\n  u1\n  u2"));
    assert_eq!(f.requests().len(), count + 1);
    assert!(f.fails(&["user", "remove", "corp/ana", "--yes"], 1).contains("no user with the name corp/ana"));
    let count = f.requests().len();
    let out = f.ok(&["workbook", "refresh", "Finance/Sales", "--dry-run"]);
    assert!(
        out.contains("/workbooks?filter=name:eq:Finance/Sales&pageSize=1000\n") && out.contains("/WORKBOOK-ID/refresh"),
        "{out}"
    );
    assert_eq!(f.requests().len(), count);
}

#[test]
fn waits_when_the_server_limits_requests() {
    let limit = |after: Option<&str>| {
        let body = "<tsResponse><error code=\"429000\"><summary>Too Many Requests</summary><detail>Slow down.</detail></error></tsResponse>";
        let headers = after.map(|a| ("Retry-After", a.to_string())).into_iter();
        Reply(429, headers.chain([("Content-Type", "application/xml".into())]).collect(), body.into())
    };
    let seen = Mutex::new(std::collections::HashMap::<String, u32>::new());
    let f = Fixture::new(move |r| {
        let mut seen = seen.lock().unwrap();
        let count = seen.entry(r.path.clone()).or_default();
        *count += 1;
        let first = *count == 1;
        Some(match r.path.as_str() {
            p if p.contains("/projects?") => {
                let page = if p.contains("pageNumber=2") { 2 } else { 1 };
                if first && page == 2 {
                    return Some(limit(Some("1")));
                }
                xml(&format!(
                    "<pagination pageNumber=\"{page}\" pageSize=\"1\" totalAvailable=\"2\"/><projects><project id=\"p{page}\"/></projects>"
                ))
            }
            // Without the header, the pause is chosen here.
            p if p.ends_with("/jobs") && first => limit(None),
            p if p.ends_with("/jobs") => xml("<backgroundJobs/>"),
            "/api/metadata/graphql" if first => json(
                json!({ "data": null, "errors": [{ "message": "Rate exceeded", "extensions": { "code": "RATE_EXCEEDED" } }] }),
            ),
            "/api/metadata/graphql" => json(json!({ "data": { "flows": [] } })),
            p if p.ends_with("/webhooks") => limit(Some("1800")),
            p if p.ends_with("/refresh") => limit(Some("1")),
            _ => return None,
        })
    });
    f.login();
    let retries = |out: &std::process::Output| String::from_utf8_lossy(&out.stderr).matches("trying again in 1 s").count();

    let out = f.run(&["project", "list", "--all", "-o", "csv"]);
    assert_eq!((String::from_utf8_lossy(&out.stdout).as_ref(), retries(&out)), ("id\np1\np2\n", 1));
    let out = f.run(&["job", "list"]);
    assert_eq!((out.status.code(), retries(&out)), (Some(0), 1));
    let out = f.run(&["metadata", "query", "{ flows { name } }"]);
    assert_eq!((out.status.code(), retries(&out)), (Some(0), 1));

    // Too long to wait for, and a command that changes something is sent only once.
    let count = f.requests().len();
    let err = f.fails(&["webhook", "list"], 1);
    assert!(err.contains("Too Many Requests: Slow down - try again in 30 minutes (HTTP 429, code 429000)"), "{err}");
    let err = f.fails(&["workbook", "refresh", W1], 1);
    assert!(err.contains("try again in 1 s"), "{err}");
    assert_eq!(f.requests().len(), count + 2);
}

#[test]
fn completes_commands_without_a_sign_in() {
    let f = Fixture::new(|_| None);
    for shell in ["bash", "zsh", "fish", "powershell"] {
        assert!(f.ok(&["completions", shell]).contains("bictl __complete"), "{shell}");
    }
    f.fails(&["completions", "tcsh"], 2);
    assert_eq!(
        f.ok(&["__complete", "1", "workbook", "refresh-"]),
        "refresh-thumbnails\tRender the thumbnails of a workbook again\n"
    );
    assert_eq!(f.ok(&["__complete", "0"]).lines().next().unwrap(), "auth\tSign in, sign out and manage personal access tokens");
    assert!(f.requests().is_empty());
}

#[test]
fn the_token_stays_on_the_server() {
    let other = Fixture::new(|_| Some(json(json!({ "ok": true }))));
    let target = format!("{}/moved", other.url);
    let f = Fixture::new(move |r| r.path.contains("/webhooks").then(|| Reply(302, vec![("Location", target.clone())], vec![])));
    f.login();
    f.ok(&["webhook", "list"]);
    assert_eq!(other.log.lock().unwrap()[0].header("x-tableau-auth"), "");
    assert!(f.fails(&["webhook", "create", "--name", "n"], 1).contains("redirects to"));
}

#[test]
fn switches_sites_and_signs_out() {
    let f = Fixture::new(|r| match r.path.as_str() {
        "/api/3.27/auth/switchSite" => {
            Some(xml("<credentials token=\"second\"><site id=\"site-2\" contentUrl=\"\"/><user id=\"user-1\"/></credentials>"))
        }
        "/api/3.27/auth/signout" => Some(Reply(204, vec![], vec![])),
        _ => None,
    });
    f.login();
    let v: Value = serde_json::from_str(&f.ok(&["auth", "switch-site", "--content-url", ""])).unwrap();
    assert_eq!((&v["siteId"], &v["site"]), (&json!("site-2"), &json!("")));
    f.ok(&["auth", "logout"]);
    assert_eq!(f.requests().last().unwrap().header("x-tableau-auth"), "second");
    assert!(!std::fs::read_to_string(f.dir.join("sessions.json")).unwrap().contains("second"));
    f.fails(&["webhook", "list"], 3);
}

/// A server with several sites, whose LUIDs contain their names. The token does too.
fn several_sites() -> Fixture {
    Fixture::new(|r| {
        let action = r.path.rsplit('/').next().unwrap();
        if action == "signin" || action == "switchSite" {
            let site = r.text().split("contentUrl=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
            return Some(xml(&format!(
                "<credentials token=\"token-{site}\"><site id=\"id-{site}\" contentUrl=\"{site}\"/><user id=\"user-1\"/></credentials>"
            )));
        }
        (r.path.contains("/sites/")).then(|| xml("<projects/>"))
    })
}

/// Runs a command with a personal access token in the environment, and returns its output.
fn as_robot(f: &Fixture, site: &str, args: &[&str]) -> Output {
    let mut c = f.command(args);
    c.env("TABLEAU_SERVER", &f.url).env("TABLEAU_SITE", site).env("TABLEAU_PAT_NAME", "robot").env("TABLEAU_PAT_SECRET", "s");
    c.output().unwrap()
}

fn saved_sessions(f: &Fixture) -> Value {
    serde_json::from_slice(&std::fs::read(f.dir.join("sessions.json")).unwrap()).unwrap()
}

#[test]
fn site_id_changes_the_site_of_a_request() {
    let f = several_sites();
    f.login();
    let args = ["site", "update", "--name", "n", "--site-id", "other"];
    let shown = f.ok(&[&args[..], &["--dry-run"]].concat());
    f.ok(&args);
    let last = f.requests().pop().unwrap();
    assert_eq!((last.method.as_str(), last.path.as_str()), ("PUT", "/api/3.27/sites/other"));
    assert!(shown.starts_with(&format!("PUT {}{}\n", f.url, last.path)), "{shown}");
    assert!(as_robot(&f, "sales", &["project", "list", "--site-id", "other"]).status.success());
    assert_eq!(f.requests().pop().unwrap().path, "/api/3.27/sites/other/projects");
    // Only for this command.
    f.ok(&["project", "list"]);
    assert_eq!(f.requests().pop().unwrap().path, "/api/3.27/sites/id-sales/projects");
}

#[test]
fn switching_sites_needs_a_saved_sign_in() {
    let f = several_sites();
    f.login();
    let before = saved_sessions(&f);
    let switch = ["auth", "switch-site", "--content-url", "other"];
    assert!(f.fails(&[&switch[..], &["--token", "given"]].concat(), 2).contains("--profile"));
    assert_eq!(as_robot(&f, "sales", &switch).status.code(), Some(2));
    assert!(f.requests().is_empty() && saved_sessions(&f) == before);

    // The environment decides about the site, also after the saved sign-in has moved.
    assert!(as_robot(&f, "sales", &[&switch[..], &["--profile", "default"]].concat()).status.success());
    assert_eq!(saved_sessions(&f)["profiles"]["default"]["site"], "other");
    assert!(as_robot(&f, "sales", &["project", "list"]).status.success());
    assert_eq!(f.requests().pop().unwrap().path, "/api/3.27/sites/id-sales/projects");
}

#[test]
fn ignores_a_session_that_an_older_version_moved_to_another_site() {
    let f = several_sites();
    let slot = format!("env pat:robot {} sales", f.url);
    let session = json!({ "server": f.url, "site": "other", "api_version": "3.27", "token": "token-other", "site_id": "id-other", "user_id": "u", "login": "pat:robot" });
    std::fs::write(f.dir.join("sessions.json"), json!({ "profiles": { slot: session } }).to_string()).unwrap();
    assert!(as_robot(&f, "sales", &["project", "list"]).status.success());
    assert_eq!(f.requests().pop().unwrap().path, "/api/3.27/sites/id-sales/projects");
}

#[test]
fn signing_in_again_keeps_the_site() {
    let f = several_sites();
    let again = ["auth", "login", "--pat-name", "ci", "--pat-secret", "s"];
    let site = |more: &[&str]| {
        let shown: Value = serde_json::from_str(&f.ok(&[&again[..], more].concat())).unwrap();
        shown["site"].as_str().unwrap().to_string()
    };
    f.login();
    assert_eq!(site(&[]), "sales");
    assert!(f.ok(&[&again[..], &["--dry-run"]].concat()).contains("contentUrl=\"sales\""));
    assert_eq!(site(&["--site", ""]), "");
    assert_eq!(site(&["--content-url", "sales"]), "sales");
    // The name of a site means nothing on another server.
    let other = several_sites();
    assert_eq!(site(&["--server", &other.url]), "");
}

#[test]
fn the_status_shows_what_commands_use() {
    let f = several_sites();
    f.login();
    let status = || -> Value { serde_json::from_slice(&as_robot(&f, "other", &["auth", "status"]).stdout).unwrap() };
    let v = status();
    assert_eq!((&v["signedIn"], &v["login"], &v["site"]), (&json!(false), &json!("pat:robot"), &json!("other")));
    // The preview knows as much, and nothing of the saved sign-in.
    let shown = as_robot(&f, "other", &["project", "list", "--dry-run"]).stdout;
    assert!(String::from_utf8(shown).unwrap().contains("/sites/SITE-ID/projects"));

    assert!(as_robot(&f, "other", &["project", "list"]).status.success());
    let v = status();
    assert_eq!((&v["signedIn"], &v["login"], &v["siteId"]), (&json!(true), &json!("pat:robot"), &json!("id-other")));
    assert!(v["note"].as_str().unwrap().contains("environment") && !v.to_string().contains("token-other"));
    let shown = as_robot(&f, "other", &["project", "list", "--dry-run"]).stdout;
    assert!(String::from_utf8(shown).unwrap().contains("/sites/id-other/projects"));

    let v: Value = serde_json::from_str(&f.ok(&["auth", "status", "--token", "given"])).unwrap();
    assert!(v["signedIn"] == false && v["note"].as_str().unwrap().contains("--token") && !v.to_string().contains("given"), "{v}");
    let v: Value = serde_json::from_str(&f.ok(&["auth", "status"])).unwrap();
    assert_eq!((&v["login"], &v["site"]), (&json!("pat:ci"), &json!("sales")));
}

#[test]
fn lists_saved_sign_ins() {
    let f = several_sites();
    assert_eq!(f.ok(&["auth", "list"]), "[]\n");
    f.login();
    let more = [
        "auth",
        "login",
        "--profile",
        "test",
        "--server",
        &f.url,
        "--site",
        "other",
        "--pat-name",
        "ci",
        "--pat-secret",
        "s3cret",
    ];
    f.ok(&[&more[..], &["--remember"]].concat());
    // This session is not a sign-in to choose with --profile.
    assert!(as_robot(&f, "sales", &["project", "list"]).status.success());
    let mut all = saved_sessions(&f);
    assert_eq!(all["profiles"].as_object().unwrap().len(), 3);
    all["profiles"]["default"]["opened"] = json!(0);
    std::fs::write(f.dir.join("sessions.json"), all.to_string()).unwrap();

    let count = f.log.lock().unwrap().len();
    let shown = f.ok(&["auth", "list"]);
    assert!(!shown.contains("token-") && !shown.contains("s3cret"), "{shown}");
    let v: Value = serde_json::from_str(&shown).unwrap();
    let of = |i: usize| ["profile", "current", "site", "login", "remembered"].map(|k| v[i][k].clone());
    assert_eq!(v.as_array().unwrap().len(), 2);
    assert_eq!(of(0), [json!("default"), json!(true), json!("sales"), json!("pat:ci"), json!(false)]);
    assert_eq!(of(1), [json!("test"), json!(false), json!("other"), json!("pat:ci"), json!(true)]);
    assert!(v[0]["signedInAt"].is_null() && v[1]["signedInAt"].as_str().unwrap().starts_with("20"));

    let current = |out: Output| {
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        (v[0]["current"] == true, v[1]["current"] == true, String::from_utf8(out.stderr).unwrap())
    };
    assert_eq!(current(f.run(&["auth", "list", "--profile", "test"])), (false, true, String::new()));
    let (first, second, note) = current(as_robot(&f, "sales", &["auth", "list"]));
    assert!(!first && !second && note.contains("the credentials in the environment"), "{note}");
    assert_eq!(f.log.lock().unwrap().len(), count);
}

#[test]
fn an_api_version_for_one_command_is_not_saved() {
    let f = several_sites();
    assert!(as_robot(&f, "sales", &["project", "list", "--api-version", "3.5"]).status.success());
    assert_eq!(f.requests().pop().unwrap().path, "/api/3.5/sites/id-sales/projects");
    assert!(as_robot(&f, "sales", &["project", "list"]).status.success());
    assert_eq!(f.requests().pop().unwrap().path, "/api/3.27/sites/id-sales/projects");
    f.login();
    f.ok(&["auth", "switch-site", "--content-url", "other", "--api-version", "3.5"]);
    assert_eq!(saved_sessions(&f)["profiles"]["default"]["api_version"], "3.27");
}

#[test]
fn old_sessions_from_the_environment_are_forgotten() {
    let f = several_sites();
    f.login();
    let run = |jwt: &str| {
        let out = f.command(&["project", "list", "--server", &f.url]).env("TABLEAU_JWT", jwt).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };
    run("first");
    run("second");
    let mut all = saved_sessions(&f);
    assert_eq!(all["profiles"].as_object().unwrap().len(), 3);
    for s in all["profiles"].as_object_mut().unwrap().values_mut() {
        s["opened"] = json!(s["opened"].as_u64().unwrap() - 25 * 60 * 60);
    }
    std::fs::write(f.dir.join("sessions.json"), all.to_string()).unwrap();
    run("third");
    let left = saved_sessions(&f);
    let names: Vec<_> = left["profiles"].as_object().unwrap().keys().collect();
    // A saved sign-in stays, whatever its age.
    assert!(names.len() == 2 && names.contains(&&"default".to_string()), "{names:?}");
}

#[test]
fn lists_without_values_keep_their_shape() {
    let f = Fixture::new(|r| match r.path.rsplit('/').next().unwrap() {
        "projects" => {
            Some(xml("<projects><project id=\"1\" description=\"x\"/><project id=\"2\"/><project id=\"3\"/></projects>"))
        }
        "workbooks" => Some(xml("<pagination pageNumber=\"1\" pageSize=\"100\" totalAvailable=\"0\"/><workbooks/>")),
        _ => None,
    });
    f.login();
    assert_eq!(f.ok(&["project", "list", "-o", "csv", "--columns", "description"]), "description\nx\n\"\"\n\"\"\n");
    let v: Value = serde_json::from_str(&f.ok(&["workbook", "list"])).unwrap();
    assert_eq!(v["workbooks"], json!({ "workbook": [] }));
    assert_eq!(f.ok(&["workbook", "list", "-o", "table"]), "(none)\n");
}

#[test]
fn server_info_needs_no_sign_in() {
    let f = Fixture::new(|_| None);
    let v: Value = serde_json::from_str(&f.ok(&["server", "info", "--server", &f.url])).unwrap();
    assert_eq!(v["serverInfo"]["restApiVersion"], "3.27");
    assert_eq!(f.log.lock().unwrap()[0].header("x-tableau-auth"), "");
}

#[test]
fn a_given_token_is_used_as_is() {
    let f = Fixture::new(|r| match r.path.as_str() {
        "/api/3.27/sessions/current" => {
            Some(xml("<session><site id=\"site-9\" contentUrl=\"x\"/><user id=\"user-9\" name=\"n\"/></session>"))
        }
        "/api/3.27/sites/site-9/favorites/user-9" => Some(xml("<favorites/>")),
        _ => None,
    });
    f.ok(&["favorite", "list", "--server", &f.url, "--token", "given"]);
    assert_eq!(f.requests().last().unwrap().header("x-tableau-auth"), "given");
    assert!(!f.dir.join("sessions.json").exists());
    let err = f.fails(&["favorite", "list", "--server", &f.url, "--token", "given", "--site-id", "s"], 2);
    assert!(err.contains("user-id"), "{err}");
}

#[test]
fn signs_in_with_every_documented_method() {
    let site = "<site contentUrl=\"sales\"/>";
    let user = "<user id=\"U\"/>";
    let pat = "personalAccessTokenName=\"ci\" personalAccessTokenSecret=\"s\"";
    let cases: [(&[&str], String); 6] = [
        (&["--pat-name", "ci", "--pat-secret", "s"], format!("<credentials {pat}>{site}</credentials>")),
        (&["--username", "u", "--password", "p"], format!("<credentials name=\"u\" password=\"p\">{site}</credentials>")),
        (
            &["--username", "u", "--password", "p", "--impersonate-user-id", "U"],
            format!("<credentials name=\"u\" password=\"p\">{site}{user}</credentials>"),
        ),
        (
            &["--pat-name", "ci", "--pat-secret", "s", "--impersonate-user-id", "U"],
            format!("<credentials {pat}>{site}{user}</credentials>"),
        ),
        (&["--jwt", "eyJ"], format!("<credentials jwt=\"eyJ\">{site}</credentials>")),
        (&["--jwt", "eyJ", "--uat"], format!("<credentials jwt=\"eyJ\" isUat=\"true\">{site}</credentials>")),
    ];
    for (args, expected) in cases {
        let f = Fixture::new(|_| None);
        f.ok(&[&["auth", "login", "--server", &f.url, "--site", "sales"], args].concat());
        assert_eq!(f.log.lock().unwrap().last().unwrap().text(), format!("<tsRequest>{expected}</tsRequest>"));
    }
}

#[test]
fn every_kind_of_credentials_works_from_the_environment() {
    let cases: [(&[(&str, &str)], &str); 4] = [
        (&[("TABLEAU_PAT_NAME", "ci"), ("TABLEAU_PAT_SECRET", "s")], "personalAccessTokenName=\"ci\""),
        (&[("TABLEAU_USERNAME", "u"), ("TABLEAU_PASSWORD", "p")], "name=\"u\" password=\"p\""),
        (&[("TABLEAU_JWT", "eyJ")], "<credentials jwt=\"eyJ\">"),
        (&[("TABLEAU_JWT", "eyJ"), ("TABLEAU_UAT", "true")], "<credentials jwt=\"eyJ\" isUat=\"true\">"),
    ];
    for (vars, expected) in cases {
        let f = Fixture::new(|r| r.path.ends_with("/webhooks").then(|| xml("<webhooks/>")));
        let mut c = f.command(&["webhook", "list", "--server", &f.url, "--site", "sales"]);
        let out = c.envs(vars.iter().copied()).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let log = f.log.lock().unwrap();
        let sent = log.iter().find(|r| r.path.ends_with("/signin")).unwrap().text();
        assert!(sent.contains(expected), "{sent}");
    }
}
