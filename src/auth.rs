//! `bictl auth login`, `logout`, `switch-site` and `status`.

use crate::{
    catalog::Operation,
    error::{Error, Result},
    exec::{flag, read_secret, text},
    http::{Request, TOKEN_HEADER},
    output,
    session::{env_credentials, Context, Credentials, Session},
    store,
};
use clap::ArgMatches;
use serde_json::json;
use std::io::IsTerminal;

const FIELDS: [&str; 7] = ["username", "password", "pat-name", "pat-secret", "jwt", "uat", "impersonate-user-id"];

pub fn login(ctx: &mut Context, op: &Operation, m: &ArgMatches) -> Result<()> {
    let given = |flag: &str| {
        let i = op.body.as_ref()?.fields.iter().position(|f| f.flag == flag)?;
        text(m, &format!("b:{i}")).map(String::from)
    };
    if text(m, "body").is_some() || m.contains_id("set") {
        return Err(Error::Usage("auth login builds its own request; use the options for each value".into()));
    }
    let mut c: Credentials = FIELDS.iter().filter_map(|f| Some((*f, given(f)?))).collect();
    let has = |c: &Credentials, k: &str| c.iter().any(|(n, _)| *n == k);
    if !["username", "pat-name", "jwt"].iter().any(|k| has(&c, k)) {
        if let Some(env) = env_credentials() {
            c.extend(env.into_iter().filter(|(k, _)| given(k).is_none()));
        } else if std::io::stdin().is_terminal() && !ctx.g.dry_run {
            eprint!("Personal access token name: ");
            let mut name = String::new();
            std::io::stdin().read_line(&mut name)?;
            c.push(("pat-name", name.trim().into()));
        } else {
            return Err(Error::Usage("give credentials with --pat-name, --username or --jwt, or in the environment".into()));
        }
    }
    if ["username", "pat-name", "jwt"].iter().filter(|k| has(&c, k)).count() > 1 {
        return Err(Error::Usage("use only one of --pat-name, --username and --jwt".into()));
    }
    for (owner, secret, var) in [("pat-name", "pat-secret", "TABLEAU_PAT_SECRET"), ("username", "password", "TABLEAU_PASSWORD")] {
        if has(&c, owner) && !has(&c, secret) {
            let v = std::env::var(var).ok().filter(|v| !v.is_empty());
            c.push((secret, v.unwrap_or_else(|| "-".into())));
        }
    }
    for (k, v) in c.iter_mut().filter(|(k, v)| v == "-" && ["pat-secret", "password", "jwt"].contains(k)) {
        *v = if ctx.g.dry_run { "***".into() } else { read_secret(k)? };
    }

    let remember = flag(m, "remember");
    if remember && !has(&c, "pat-name") {
        return Err(Error::Usage("--remember works only with a personal access token (--pat-name)".into()));
    }

    let saved = ctx.saved()?;
    let site = given("content-url").or_else(|| ctx.g.site.clone()).unwrap_or_default();
    if ctx.g.dry_run {
        let s = ctx.server_only()?;
        let body = ctx.sign_in_body(&site, &c, true)?;
        return output::write(&ctx.g, format!("POST {}/api/{}/auth/signin\n\n{body}\n", s.server, s.api_version).as_bytes());
    }
    let server = ctx
        .g
        .server
        .clone()
        .or_else(|| saved.map(|s| s.server))
        .ok_or_else(|| Error::Usage("name the server with --server or TABLEAU_SERVER".into()))?;
    if server.starts_with("http://") && !["localhost", "127.0.0.1", "[::1]"].iter().any(|h| server[7..].starts_with(h)) {
        eprintln!("warning: {server} is not encrypted; credentials are sent in the clear");
    }
    let s = ctx.sign_in(&server, &site, &c, remember)?;
    show(ctx, &s)
}

pub fn logout(ctx: &mut Context, m: &ArgMatches) -> Result<()> {
    let sessions = if flag(m, "all") {
        ctx.every_session()?
    } else {
        let name = ctx.g.profile.clone();
        ctx.saved()?.map(|s| (name, s)).into_iter().collect()
    };
    if sessions.is_empty() {
        return Err(Error::Auth(format!("profile '{}' is not signed in", ctx.g.profile)));
    }
    let mut left = Vec::new();
    for (name, s) in sessions {
        let url = format!("{}/api/{}/auth/signout", s.server, s.api_version);
        if ctx.g.dry_run {
            output::write(&ctx.g, format!("POST {url}\n{TOKEN_HEADER}: ***\n").as_bytes())?;
            continue;
        }
        let headers = vec![(TOKEN_HEADER.to_string(), s.token.clone())];
        let sent = ctx.client.send(Request { method: "POST".into(), url, headers, body: None });
        // Forget the token either way; an expired one is as good as signed out.
        if let Err(e) = ctx.forget(&name) {
            left.push(format!("the secret of the token is still stored: {e}"));
        }
        match sent {
            Ok(r) if r.status < 300 || r.status == 401 => output::done(&format!("signed out of {}", s.server)),
            Ok(r) => eprintln!("warning: {} answered HTTP {}; the saved token was deleted", s.server, r.status),
            Err(e) => eprintln!("warning: {e}; the saved token was deleted"),
        }
    }
    match left.first() {
        Some(e) => Err(Error::Other(e.clone())),
        None => Ok(()),
    }
}

pub fn switch_site(ctx: &mut Context, op: &Operation, m: &ArgMatches) -> Result<()> {
    let i = op.body.as_ref().and_then(|b| b.fields.iter().position(|f| f.flag == "content-url"));
    let site = i
        .and_then(|i| text(m, &format!("b:{i}")))
        .ok_or_else(|| Error::Usage("name the site with --content-url (empty for the default site)".into()))?;
    if ctx.g.dry_run {
        let s = ctx.session()?;
        let body = crate::body::escape(site);
        return output::write(
            &ctx.g,
            format!(
                "POST {}/api/{}/auth/switchSite\n{TOKEN_HEADER}: ***\n\n<tsRequest><site contentUrl=\"{body}\"/></tsRequest>\n",
                s.server, s.api_version
            )
            .as_bytes(),
        );
    }
    let s = ctx.switch_site(site)?;
    show(ctx, &s)
}

pub fn status(ctx: &mut Context) -> Result<()> {
    match ctx.saved()? {
        Some(s) => show(ctx, &s),
        None if env_credentials().is_some() || ctx.g.token.is_some() => output::value(
            &ctx.g,
            &json!({ "profile": ctx.g.profile, "signedIn": false, "note": "commands use the credentials in the environment" }),
        ),
        None => Err(Error::Auth(format!("profile '{}' is not signed in", ctx.g.profile))),
    }
}

/// Describes a session; the token itself is never printed.
fn show(ctx: &Context, s: &Session) -> Result<()> {
    let secret = s.remembered.as_ref().map_or(Ok(None), |r| store::get(&r.account));
    if let Err(e) = &secret {
        eprintln!("warning: {e}");
    }
    output::value(
        &ctx.g,
        &json!({
            "profile": ctx.g.profile,
            "signedIn": true,
            "server": s.server,
            "site": s.site,
            "siteId": s.site_id,
            "userId": s.user_id,
            "apiVersion": s.api_version,
            "login": s.login,
            "remembered": matches!(secret, Ok(Some(_))),
        }),
    )
}
