//! Global options, saved sign-ins and authentication.

use crate::{
    body::Builder,
    catalog::{Catalog, Format as BodyFormat},
    error::{Error, Result},
    http::{Client, Payload, Request, Response, TOKEN_HEADER},
    store,
    time::now,
    xml,
};
use clap::{parser::ValueSource, ArgMatches};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, fs::File, hash::Hasher, io::Write, path::PathBuf};

/// `serverinfo` answers on every version since 2.4 and needs no sign-in.
const BOOTSTRAP_VERSION: &str = "2.4";

/// Seconds after which a session opened with credentials from the environment is forgotten. The server has ended it long before,
/// and every JSON web token leaves one behind.
const FORGET_AFTER: u64 = 24 * 60 * 60;

#[derive(Clone, Copy, PartialEq)]
pub enum Output {
    Json,
    Table,
    Csv,
    Raw,
}

pub struct Globals {
    pub profile: String,
    pub profile_chosen: bool,
    pub server: Option<String>,
    pub site: Option<String>,
    pub site_id: Option<String>,
    pub api_version: Option<String>,
    pub token: Option<String>,
    pub output: Output,
    pub out_file: Option<String>,
    pub columns: Vec<String>,
    pub dry_run: bool,
    pub read_only: bool,
    pub yes: bool,
}

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Session {
    pub server: String,
    /// Content URL of the site; empty for the default site.
    pub site: String,
    pub api_version: String,
    pub token: String,
    pub site_id: String,
    pub user_id: String,
    /// Which credentials opened the session, without the secret.
    pub login: String,
    /// Set if the secret is in the credential store of the operating system.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remembered: Option<Remembered>,
    /// Commands that use this sign-in refuse to change something.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    /// When the session was opened, in seconds since 1970.
    pub opened: u64,
}

/// What a new sign-in needs besides the secret.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Remembered {
    /// Name of the entry in the credential store.
    pub account: String,
    pub pat_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impersonate: Option<String>,
}

/// What became of a session that the server rejected.
#[derive(PartialEq)]
enum Renewal {
    /// There is nothing to sign in with.
    None,
    /// Another command has already opened a new session.
    Found,
    Opened,
}

#[derive(Serialize, Deserialize, Default)]
struct Config {
    #[serde(default)]
    profiles: BTreeMap<String, Session>,
}

pub struct Context<'a> {
    pub catalog: &'a Catalog,
    pub client: Client,
    pub g: Globals,
    /// Lines that `--dry-run` shows before the request.
    pub notes: Vec<String>,
    /// As it is saved, without the options that change it for this command.
    session: Option<Session>,
    /// Name under which the session is saved.
    slot: String,
}

/// Values for the fields of `auth login`, by flag name.
pub type Credentials = Vec<(&'static str, String)>;

/// Where credentials from the environment sign in.
pub struct Target {
    pub server: String,
    pub site: String,
    /// Name under which the session is saved.
    slot: String,
}

impl Globals {
    pub fn from(m: &ArgMatches) -> Self {
        let text = |id: &str| m.get_one::<String>(id).cloned();
        Globals {
            profile: text("g:profile").unwrap_or_else(|| "default".into()),
            profile_chosen: m.value_source("g:profile").is_some_and(|s| s != ValueSource::DefaultValue),
            server: text("g:server").filter(|s| !s.is_empty()).map(|s| normalize(&s)),
            site: text("g:site"),
            site_id: text("g:site-id").filter(|s| !s.is_empty()),
            api_version: text("g:api-version").filter(|s| !s.is_empty()),
            token: text("g:token").filter(|s| !s.is_empty()),
            output: match text("g:output").as_deref() {
                Some("table") => Output::Table,
                Some("csv") => Output::Csv,
                Some("raw") => Output::Raw,
                _ => Output::Json,
            },
            out_file: text("g:out-file"),
            columns: m.get_many::<String>("g:columns").map(|v| v.cloned().collect()).unwrap_or_default(),
            dry_run: m.get_flag("g:dry-run"),
            read_only: m.get_flag("g:read-only"),
            yes: m.get_flag("g:yes"),
        }
    }
}

/// Accepts what people copy from the browser: `10ax.online.tableau.com/#/site/x/home`.
pub fn normalize(server: &str) -> String {
    let s = server.trim();
    let s = s.split_once("/#").map_or(s, |(s, _)| s).trim_end_matches('/');
    if s.contains("://") {
        s.into()
    } else {
        format!("https://{s}")
    }
}

impl<'a> Context<'a> {
    pub fn new(catalog: &'a Catalog, m: &ArgMatches) -> Self {
        let timeout = *m.get_one::<u64>("g:timeout").unwrap_or(&300);
        let client = Client::new(timeout, m.get_flag("g:insecure"), m.get_flag("g:verbose"));
        let g = Globals::from(m);
        Context { catalog, client, slot: g.profile.clone(), g, notes: Vec::new(), session: None }
    }

    /// The session for this command: `--token`, then credentials in the environment, then the saved sign-in.
    pub fn session(&mut self) -> Result<Session> {
        if self.session.is_none() {
            self.session = Some(self.open()?);
        }
        let s = self.session.clone().expect("the session is open");
        Ok(Session {
            api_version: self.g.api_version.clone().unwrap_or(s.api_version),
            site_id: self.g.site_id.clone().unwrap_or(s.site_id),
            ..s
        })
    }

    fn open(&mut self) -> Result<Session> {
        let mut config = load()?;
        let saved = config.profiles.remove(&self.g.profile);
        if self.g.dry_run {
            // What the command would use, as far as that is known without a request.
            let known = match self.environment() {
                _ if self.g.token.is_some() => saved.map(|s| Session { server: s.server, ..Session::default() }),
                None => saved,
                Some(c) => self.target(&c, saved.as_ref()).ok().map(|t| {
                    let open = t.session(&mut config);
                    open.unwrap_or(Session { server: t.server, site: t.site, ..Session::default() })
                }),
            };
            return Ok(self.placeholder(known));
        }
        if let Some(token) = self.g.token.clone() {
            let server = self.server(saved.as_ref())?;
            let api_version = self.version(&server)?;
            let mut s = Session { server, token, api_version, login: "token".into(), ..Session::default() };
            match &self.g.site_id {
                Some(id) => s.site_id = id.clone(),
                None => {
                    let v = self.exchange(
                        "GET",
                        format!("{}/api/{}/sessions/current", s.server, s.api_version),
                        Some(&s.token),
                        None,
                    )?;
                    s.site_id = text(&v, "/session/site/id");
                    s.site = text(&v, "/session/site/contentUrl");
                    s.user_id = text(&v, "/session/user/id");
                }
            }
            return Ok(s);
        }
        if let Some(c) = self.environment() {
            let target = self.target(&c, saved.as_ref())?;
            self.slot = target.slot.clone();
            if let Some(s) = target.session(&mut config) {
                return Ok(s);
            }
            let _lock = lock();
            if let Some(s) = target.session(&mut load()?) {
                return Ok(s);
            }
            let s = self.open_session(&target.server, &target.site, &c)?;
            let s = Session { api_version: self.lasting_version(&s, None), ..s };
            self.write(Some(s.clone()));
            return Ok(s);
        }
        let Some(s) = saved else {
            return Err(Error::Auth("not signed in; run `bictl auth login --server URL --site SITE`".into()));
        };
        let same = |wanted: &Option<String>, have: &str| wanted.as_ref().is_none_or(|w| w == have);
        if !same(&self.g.server, &s.server) || !same(&self.g.site, &s.site) {
            return Err(Error::Auth(format!(
                "profile '{}' is signed in to {} (site '{}'), not to the server or site you asked for; run `bictl auth login`",
                self.g.profile, s.server, s.site
            )));
        }
        Ok(s)
    }

    /// Credentials from the environment, unless a profile was chosen explicitly.
    pub fn environment(&self) -> Option<Credentials> {
        env_credentials().filter(|_| !self.g.profile_chosen)
    }

    /// The server and site for credentials from the environment. What is not given is taken from the saved sign-in.
    fn target(&self, c: &Credentials, saved: Option<&Session>) -> Result<Target> {
        let server = self.server(saved)?;
        let site = self.site_on(&server, saved);
        // Kept apart from the profiles, so that a script never replaces an interactive sign-in.
        let slot = format!("{}{site}", slot_prefix(&login_label(c), &server));
        Ok(Target { server, site, slot })
    }

    /// The site to sign in to: the given one, or the one of the saved sign-in if that is on the same server.
    pub fn site_on(&self, server: &str, saved: Option<&Session>) -> String {
        let same = saved.filter(|s| s.server == server).map(|s| s.site.clone());
        self.g.site.clone().or(same).unwrap_or_default()
    }

    /// Where commands act with the credentials in the environment, and the session if one is open.
    pub fn environment_target(&self, c: &Credentials) -> Result<(Target, Option<Session>)> {
        let mut config = load()?;
        let saved = config.profiles.remove(&self.g.profile);
        let target = self.target(c, saved.as_ref())?;
        let session = target.session(&mut config);
        Ok((target, session))
    }

    /// The API version to save. The one in `--api-version` is for a single command.
    fn lasting_version(&self, new: &Session, old: Option<&Session>) -> String {
        match (&self.g.api_version, old) {
            (None, _) => new.api_version.clone(),
            (Some(_), Some(old)) => old.api_version.clone(),
            (Some(given), None) => self.reported_version(&new.server).unwrap_or_else(|_| given.clone()),
        }
    }

    /// `--dry-run` never contacts the server, so unknown values are shown as names.
    fn placeholder(&self, saved: Option<Session>) -> Session {
        let s = saved.unwrap_or_default();
        let or = |v: Option<&String>, old: String, name: &str| match v {
            Some(v) => v.clone(),
            None if old.is_empty() => name.into(),
            None => old,
        };
        Session {
            server: or(self.g.server.as_ref(), s.server, "https://SERVER"),
            api_version: or(self.g.api_version.as_ref(), s.api_version, &self.catalog.api_version),
            site_id: or(self.g.site_id.as_ref(), s.site_id, "SITE-ID"),
            user_id: or(None, s.user_id, "USER-ID"),
            site: self.g.site.clone().unwrap_or(s.site),
            token: "***".into(),
            login: s.login,
            remembered: None,
            read_only: s.read_only,
            opened: s.opened,
        }
    }

    /// The server for requests that work without a sign-in.
    pub fn server_only(&self) -> Result<Session> {
        let saved = load()?.profiles.remove(&self.g.profile);
        if self.g.dry_run {
            return Ok(self.placeholder(saved));
        }
        let server = self.server(saved.as_ref())?;
        let api_version = self.g.api_version.clone().unwrap_or_else(|| BOOTSTRAP_VERSION.into());
        Ok(Session { server, api_version, ..Session::default() })
    }

    fn server(&self, saved: Option<&Session>) -> Result<String> {
        self.g
            .server
            .clone()
            .or_else(|| saved.map(|s| s.server.clone()))
            .ok_or_else(|| Error::Usage("name the server with --server or TABLEAU_SERVER".into()))
    }

    fn version(&self, server: &str) -> Result<String> {
        if let Some(v) = &self.g.api_version {
            return Ok(v.clone());
        }
        self.reported_version(server)
    }

    fn reported_version(&self, server: &str) -> Result<String> {
        let url = format!("{server}/api/{BOOTSTRAP_VERSION}/serverinfo");
        let v = self.exchange("GET", url, None, None)?;
        match text(&v, "/serverInfo/restApiVersion") {
            v if v.is_empty() => Err(Error::Other(format!("{server} did not report its API version; pass --api-version"))),
            v => Ok(v),
        }
    }

    /// Signs in and saves the session. With `remember`, the secret goes to the credential store.
    pub fn sign_in(
        &mut self,
        server: &str,
        site: &str,
        credentials: &Credentials,
        remember: bool,
        read_only: bool,
    ) -> Result<Session> {
        let get = |k: &str| credentials.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        let remembered = match get("pat-name").filter(|_| remember) {
            Some(pat_name) => Some(Remembered {
                account: format!("{} {pat_name} {server}", self.slot),
                pat_name,
                impersonate: get("impersonate-user-id"),
            }),
            None => None,
        };
        if let Some(r) = &remembered {
            // Without a store, this fails before anything is sent.
            store::get(&r.account)?;
        }
        let _lock = lock();
        let mut s = self.open_session(server, site, credentials)?;
        let kept = match &remembered {
            Some(r) => store::set(&r.account, &get("pat-secret").unwrap_or_default()),
            None => Ok(()),
        };
        if kept.is_ok() {
            s.remembered = remembered;
        }
        s.read_only = read_only;
        let old = load()?.profiles.remove(&self.slot);
        self.write(Some(s.clone()));
        if !read_only && old.as_ref().is_some_and(|o| o.read_only) {
            eprintln!("warning: profile '{}' is no longer read-only; sign in with --read-only to change that", self.slot);
        }
        if let Some(old) = old.and_then(|o| o.remembered).filter(|o| s.remembered.as_ref().is_none_or(|r| r.account != o.account))
        {
            forget_secret(&old);
        }
        match kept {
            Ok(()) => Ok(s),
            Err(e) => Err(Error::Other(format!("signed in, but the next sign-in will not be automatic: {e}"))),
        }
    }

    fn open_session(&self, server: &str, site: &str, credentials: &Credentials) -> Result<Session> {
        let mut s = Session {
            server: server.into(),
            site: site.into(),
            api_version: self.version(server)?,
            login: login_label(credentials),
            opened: now(),
            ..Session::default()
        };
        let body = self.sign_in_body(site, credentials, false)?;
        let v = self.exchange("POST", format!("{server}/api/{}/auth/signin", s.api_version), None, Some(body))?;
        s.adopt(&v)?;
        Ok(s)
    }

    pub fn sign_in_body(&self, site: &str, credentials: &Credentials, redact: bool) -> Result<String> {
        let op = self.catalog.find("auth", "login").expect("the catalog has auth login");
        let mut b = Builder::new(BodyFormat::Xml);
        for f in op.body.iter().flat_map(|b| &b.fields) {
            let given = credentials.iter().find(|(k, _)| *k == f.flag).map(|(_, v)| v.as_str());
            match given {
                _ if f.flag == "content-url" => b.scalar(f, site)?,
                Some(_) if redact && (f.secret || f.flag == "jwt") => b.scalar(f, "***")?,
                Some(v) => b.scalar(f, v)?,
                None => {}
            }
        }
        Ok(b.finish())
    }

    /// Moves the saved sign-in of the profile to another site.
    pub fn switch_site(&mut self, site: &str) -> Result<Session> {
        let body = format!("<tsRequest><site contentUrl=\"{}\"/></tsRequest>", crate::body::escape(site));
        let mut opened = false;
        loop {
            let s = self.session()?;
            let url = format!("{}/api/{}/auth/switchSite", s.server, s.api_version);
            match self.exchange("POST", url, Some(&s.token), Some(body.clone())) {
                Err(Error::Api { status: 401, .. }) if self.renewed(&mut opened)? => {}
                v => {
                    let mut s = self.session.clone().expect("the session is open");
                    s.adopt(&v?)?;
                    let _lock = lock();
                    self.write(Some(s.clone()));
                    return Ok(s);
                }
            }
        }
    }

    /// Whether a request that the server rejected is worth repeating. A session of another command may be old as well, but
    /// after a sign-in of its own a command gives up: `opened` keeps track of that.
    pub fn renewed(&mut self, opened: &mut bool) -> Result<bool> {
        if *opened {
            return Ok(false);
        }
        let renewal = self.renew()?;
        *opened = renewal == Renewal::Opened;
        Ok(renewal != Renewal::None)
    }

    /// Replaces a session that the server rejected, if there are credentials in the environment or in the credential store.
    fn renew(&mut self) -> Result<Renewal> {
        let Some(old) = self.session.clone().filter(|_| self.g.token.is_none()) else { return Ok(Renewal::None) };
        let environment = self.environment();
        if environment.is_none() && old.remembered.is_none() {
            return Ok(Renewal::None);
        }
        let _lock = lock();
        // Tableau Cloud ends a session when the same token signs in again. So if another command was faster, its session
        // is used, because one more sign-in would end it.
        let saved = load()?.profiles.remove(&self.slot);
        let same = |s: &Session| s.server == old.server && s.site == old.site && s.login == old.login;
        if let Some(s) = saved.clone().filter(|s| same(s) && s.token != old.token) {
            self.session = Some(s);
            return Ok(Renewal::Found);
        }
        if let Some(c) = environment {
            let s = self.open_session(&old.server, &old.site, &c)?;
            let s = Session { api_version: self.lasting_version(&s, Some(&old)), ..s };
            self.write(Some(s));
            return Ok(Renewal::Opened);
        }
        // Somebody may have signed out or signed in differently in the meantime.
        let Some(r) =
            saved.as_ref().filter(|s| s.server == old.server && s.login == old.login).and_then(|s| s.remembered.clone())
        else {
            return Ok(Renewal::None);
        };
        let secret = store::get(&r.account)
            .map_err(|e| Error::Auth(format!("the session has expired and {e}; sign in again with `bictl auth login`")))?;
        let Some(secret) = secret else { return Ok(Renewal::None) };
        let mut c: Credentials = vec![("pat-name", r.pat_name.clone()), ("pat-secret", secret)];
        c.extend(r.impersonate.clone().map(|u| ("impersonate-user-id", u)));
        match self.open_session(&old.server, &old.site, &c) {
            Ok(s) => {
                let read_only = saved.as_ref().is_some_and(|o| o.read_only);
                let s = Session { remembered: Some(r), read_only, api_version: self.lasting_version(&s, Some(&old)), ..s };
                if saved.is_some_and(|o| o.site == old.site) {
                    self.write(Some(s));
                } else {
                    // The profile has moved on to another site.
                    self.session = Some(s);
                }
                Ok(Renewal::Opened)
            }
            Err(Error::Api { status: 401, .. }) => {
                forget_secret(&r);
                self.write(saved.map(|s| Session { remembered: None, ..s }));
                Err(Error::Auth(format!(
                    "the session has expired and the server rejected the remembered token '{}', which may have expired or been \
                     revoked; sign in again with `bictl auth login --remember`",
                    r.pat_name
                )))
            }
            Err(e) => Err(e),
        }
    }

    /// Saves a session or deletes it; the caller holds the lock. Failing to write the file is not fatal: the command itself
    /// worked.
    fn write(&mut self, session: Option<Session>) {
        let result = load().and_then(|mut c| {
            match &session {
                Some(s) => c.profiles.insert(self.slot.clone(), s.clone()),
                None => c.profiles.remove(&self.slot),
            };
            let old = now().saturating_sub(FORGET_AFTER);
            c.profiles.retain(|name, s| s.opened > old || !s.is_from_environment(name));
            save(&c)
        });
        if let Err(e) = result {
            eprintln!("warning: could not save the session: {e}");
        }
        self.session = session;
    }

    /// Every saved session by name, including those opened with credentials from the environment.
    pub fn every_session(&self) -> Result<Vec<(String, Session)>> {
        Ok(load()?.profiles.into_iter().collect())
    }

    /// Deletes a saved session and its secret.
    pub fn forget(&mut self, name: &str) -> Result<()> {
        let _lock = lock();
        self.slot = name.into();
        let secret = load()?.profiles.remove(name).and_then(|s| s.remembered);
        self.write(None);
        secret.map_or(Ok(()), |r| store::delete(&r.account))
    }

    /// The saved sign-in of the current profile.
    pub fn saved(&self) -> Result<Option<Session>> {
        Ok(load()?.profiles.remove(&self.g.profile))
    }

    /// Whether this command uses a saved sign-in that is read-only.
    pub fn profile_is_read_only(&self) -> Result<bool> {
        let used = self.g.token.is_none() && self.environment().is_none();
        Ok(used && self.saved()?.is_some_and(|s| s.read_only))
    }

    /// A small XML request outside the catalog flow.
    pub fn exchange(&self, method: &str, url: String, token: Option<&str>, body: Option<String>) -> Result<Value> {
        let mut headers = vec![("Accept".to_string(), "application/xml".to_string())];
        if let Some(t) = token {
            headers.push((TOKEN_HEADER.into(), t.into()));
        }
        let body = body.map(|b| Payload { content_type: "application/xml".into(), data: b.into_bytes() });
        let mut res = self.client.send(Request { method: method.into(), url, headers, body })?;
        parse(&mut res)
    }
}

impl Target {
    fn session(&self, config: &mut Config) -> Option<Session> {
        // Up to version 0.4.0, which did not save the time, `auth switch-site` could leave the session of another site here.
        config.profiles.remove(&self.slot).filter(|s| s.opened > 0)
    }
}

impl Session {
    /// Whether credentials from the environment opened the session with this name.
    pub fn is_from_environment(&self, name: &str) -> bool {
        name.starts_with(&slot_prefix(&self.login, &self.server))
    }

    fn adopt(&mut self, v: &Value) -> Result<()> {
        self.token = text(v, "/credentials/token");
        self.site_id = text(v, "/credentials/site/id");
        self.site = text(v, "/credentials/site/contentUrl");
        self.user_id = text(v, "/credentials/user/id");
        if self.token.is_empty() || self.site_id.is_empty() {
            return Err(Error::Other("the server accepted the sign-in but sent no credentials".into()));
        }
        Ok(())
    }
}

fn text(v: &Value, pointer: &str) -> String {
    match v.pointer(pointer) {
        Some(Value::String(s)) => s.clone(),
        Some(v @ (Value::Number(_) | Value::Bool(_))) => v.to_string(),
        _ => String::new(),
    }
}

/// Reads a structured response, turning HTTP errors into [`Error::Api`].
pub fn parse(res: &mut Response) -> Result<Value> {
    let status = res.status;
    let body = res.text()?;
    if status >= 300 {
        return Err(api_error(status, &body));
    }
    decode(&body)
}

/// XML or JSON to JSON; anything else is returned as a string.
pub fn decode(body: &str) -> Result<Value> {
    let t = body.trim_start_matches('\u{feff}').trim();
    if t.is_empty() {
        Ok(Value::Null)
    } else if t.starts_with('<') {
        xml::to_json(t)
    } else {
        Ok(serde_json::from_str(t).unwrap_or_else(|_| body.into()))
    }
}

pub fn api_error(status: u16, body: &str) -> Error {
    let v = decode(body).unwrap_or_else(|_| Value::Null);
    let e = v.get("error").or_else(|| v.pointer("/errors/0")).filter(|e| e.is_object()).unwrap_or(&v);
    let pick = |names: &[&str]| names.iter().map(|n| text(e, &format!("/{n}"))).find(|s| !s.is_empty()).unwrap_or_default();
    let code = pick(&["code", "errorCode", "error_code"]);
    let mut summary = pick(&["summary", "message", "errorMessage", "title"]);
    let mut detail = pick(&["detail", "details", "description", "error_description"]);
    if summary.is_empty() {
        summary = v["error"].as_str().unwrap_or_default().into();
    }
    if summary.is_empty() && detail.is_empty() {
        let page = body.trim_start().to_ascii_lowercase();
        if page.starts_with("<!doctype") || page.starts_with("<html") {
            summary = "the server sent an HTML page instead of an API response".into();
        } else {
            detail = body.trim().chars().take(500).collect();
        }
    }
    if status == 401 {
        let hint = "sign in again with `bictl auth login`";
        detail = if detail.is_empty() { hint.into() } else { format!("{} - {hint}", detail.trim_end_matches('.')) };
    }
    Error::Api { status, code, summary, detail }
}

pub fn env_credentials() -> Option<Credentials> {
    let var = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    if let (Some(n), Some(s)) = (var("TABLEAU_PAT_NAME"), var("TABLEAU_PAT_SECRET")) {
        return Some(vec![("pat-name", n), ("pat-secret", s)]);
    }
    if let Some(j) = var("TABLEAU_JWT") {
        // Unified access tokens need a flag of their own; the token does not tell them apart.
        return Some([("jwt", j)].into_iter().chain(var("TABLEAU_UAT").map(|u| ("uat", u))).collect());
    }
    Some(vec![("username", var("TABLEAU_USERNAME")?), ("password", var("TABLEAU_PASSWORD")?)])
}

/// Identifies credentials so that a saved session is not reused for somebody else.
pub fn login_label(c: &Credentials) -> String {
    let get = |k: &str| c.iter().find(|(n, _)| *n == k).map(|(_, v)| v.as_str());
    let who = get("impersonate-user-id").map_or(String::new(), |u| format!(" as {u}"));
    if let Some(n) = get("pat-name") {
        format!("pat:{n}{who}")
    } else if let Some(n) = get("username") {
        format!("user:{n}{who}")
    } else {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        h.write(get("jwt").unwrap_or_default().as_bytes());
        format!("jwt:{:016x}{who}", h.finish())
    }
}

/// How the names of sessions start that were opened with credentials from the environment. The site follows.
fn slot_prefix(login: &str, server: &str) -> String {
    format!("env {login} {server} ")
}

pub fn config_path() -> Result<PathBuf> {
    let var = |n: &str| std::env::var_os(n).filter(|v| !v.is_empty()).map(PathBuf::from);
    let dir = var("TABLEAU_CONFIG_DIR")
        .or_else(|| if cfg!(windows) { var("APPDATA") } else { var("XDG_CONFIG_HOME") }.map(|d| d.join("bictl")))
        .or_else(|| var("HOME").map(|d| d.join(".config").join("bictl")))
        .ok_or_else(|| Error::Other("no configuration directory; set TABLEAU_CONFIG_DIR".into()))?;
    Ok(dir.join("sessions.json"))
}

/// Held while a session is opened and saved, so that commands that run at the same time do not end each other's sessions or
/// overwrite each other's changes. Where files cannot be locked, commands work without it.
fn lock() -> Option<File> {
    let path = config_path().ok()?.with_extension("lock");
    std::fs::create_dir_all(path.parent()?).ok()?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()?;
    file.lock().ok()?;
    Some(file)
}

fn forget_secret(r: &Remembered) {
    if let Err(e) = store::delete(&r.account) {
        eprintln!("warning: the secret of the token '{}' could not be deleted: {e}", r.pat_name);
    }
}

fn load() -> Result<Config> {
    let path = config_path()?;
    match std::fs::read_to_string(&path) {
        Ok(s) => serde_json::from_str(&s)
            .map_err(|e| Error::Other(format!("{} is damaged ({e}); delete it and sign in again", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(Error::Other(format!("{}: {e}", path.display()))),
    }
}

fn save(c: &Config) -> Result<()> {
    let path = config_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Written next to the target and renamed, so that parallel commands never see half a file.
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&temp)?.write_all(serde_json::to_string_pretty(c)?.as_bytes())?;
    std::fs::rename(&temp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_servers() {
        assert_eq!(normalize("https://10ax.online.tableau.com/#/site/x/home"), "https://10ax.online.tableau.com");
        assert_eq!(normalize("tableau.example.com/"), "https://tableau.example.com");
        assert_eq!(normalize("http://localhost:8000"), "http://localhost:8000");
    }

    #[test]
    fn reads_errors_in_every_shape() {
        let show = |s, b| api_error(s, b).to_string();
        assert_eq!(
            show(
                404,
                r#"<tsResponse><error code="404006"><summary>Resource Not Found</summary><detail>Workbook</detail></error></tsResponse>"#
            ),
            "Resource Not Found: Workbook (HTTP 404, code 404006)"
        );
        assert_eq!(show(400, r#"{"error":{"code":"400000","summary":"Bad","detail":"x"}}"#), "Bad: x (HTTP 400, code 400000)");
        assert_eq!(show(400, r#"{"httpErrorCode":"400","message":"no"}"#), "no (HTTP 400)");
        assert_eq!(
            show(502, "<html><body>x</body></html>"),
            "the server sent an HTML page instead of an API response (HTTP 502)"
        );
        assert_eq!(show(500, ""), "the server rejected the request (HTTP 500)");
        let metadata_api = r#"{"timestamp":"t","status":401,"error":"Unauthorized","path":"/graphql"}"#;
        assert_eq!(show(401, metadata_api), "Unauthorized: sign in again with `bictl auth login` (HTTP 401)");
        assert!(show(401, "").contains("auth login"));
    }

    #[test]
    fn labels_never_contain_secrets() {
        let l = login_label(&vec![("jwt", "eyJ.secret".into())]);
        assert!(l.starts_with("jwt:") && !l.contains("secret"));
        assert_eq!(login_label(&vec![("pat-name", "ci".into()), ("pat-secret", "s".into())]), "pat:ci");
    }
}
