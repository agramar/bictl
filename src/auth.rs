//! `bictl auth login`, `logout`, `switch-site`, `status` and `list`.

use crate::{
    catalog::Operation,
    error::{Error, Result},
    exec::{flag, read_secret, text},
    http::{Request, TOKEN_HEADER},
    output,
    session::{env_credentials, login_label, Context, Credentials, Session},
    store,
    time::utc,
};
use clap::{parser::ValueSource, ArgMatches};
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
    let site = |ctx: &Context, server: &str| given("content-url").unwrap_or_else(|| ctx.site_on(server, saved.as_ref()));
    if ctx.g.dry_run {
        let s = ctx.server_only()?;
        let body = ctx.sign_in_body(&site(ctx, &s.server), &c, true)?;
        return output::write(&ctx.g, format!("POST {}/api/{}/auth/signin\n\n{body}\n", s.server, s.api_version).as_bytes());
    }
    let server = ctx
        .g
        .server
        .clone()
        .or_else(|| saved.as_ref().map(|s| s.server.clone()))
        .ok_or_else(|| Error::Usage("name the server with --server or TABLEAU_SERVER".into()))?;
    if sends_in_the_clear(&server) {
        eprintln!("warning: {server} is not encrypted; credentials are sent in the clear");
    }
    let site = site(ctx, &server);
    // Not from BICTL_READ_ONLY: the profile would stay read-only when the variable is gone.
    let read_only = m.value_source("g:read-only") == Some(ValueSource::CommandLine);
    let s = ctx.sign_in(&server, &site, &c, remember, read_only)?;
    show(ctx, &s)
}

/// Whether credentials travel over a network without encryption.
fn sends_in_the_clear(server: &str) -> bool {
    let Some((scheme, rest)) = server.split_once("://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    // A port follows, but the address in brackets has colons of its own.
    let host = match host.split_once(']') {
        Some((address, _)) => address.trim_start_matches('['),
        None => host.split(':').next().unwrap_or_default(),
    };
    scheme.eq_ignore_ascii_case("http") && !["localhost", "127.0.0.1", "::1"].iter().any(|h| host.eq_ignore_ascii_case(h))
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
    // The next command would sign in to the old site again, or use a token that the server has just replaced.
    let reason = if ctx.g.token.is_some() {
        "a token given with --token or TABLEAU_TOKEN stays on its site"
    } else if ctx.environment().is_some() {
        "credentials in the environment sign in to the site in --site or TABLEAU_SITE"
    } else {
        ""
    };
    if !reason.is_empty() {
        return Err(Error::Usage(format!("{reason}; to move a saved sign-in, name it with --profile and leave out --token")));
    }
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

/// Shows what the next command would use, so the order is the one of [`Context::session`].
pub fn status(ctx: &mut Context) -> Result<()> {
    let saved = ctx.saved()?;
    if ctx.g.token.is_some() {
        let server = ctx.g.server.clone().or_else(|| saved.map(|s| s.server));
        let note = "commands use the token in --token or TABLEAU_TOKEN";
        let read_only = ctx.g.read_only;
        return output::value(
            &ctx.g,
            &json!({ "signedIn": false, "server": server, "siteId": ctx.g.site_id, "readOnly": read_only, "note": note }),
        );
    }
    if let Some(c) = ctx.environment() {
        let note = "commands use the credentials in the environment";
        let (target, session) = ctx.environment_target(&c)?;
        return output::value(
            &ctx.g,
            &match session {
                Some(s) => json!({
                    "signedIn": true,
                    "server": s.server,
                    "site": s.site,
                    "siteId": s.site_id,
                    "userId": s.user_id,
                    "apiVersion": s.api_version,
                    "login": s.login,
                    "readOnly": ctx.g.read_only,
                    "note": note,
                }),
                None => json!({
                    "signedIn": false,
                    "server": target.server,
                    "site": target.site,
                    "login": login_label(&c),
                    "readOnly": ctx.g.read_only,
                    "note": note,
                }),
            },
        );
    }
    match saved {
        Some(s) => show(ctx, &s),
        None => Err(Error::Auth(format!("profile '{}' is not signed in", ctx.g.profile))),
    }
}

/// Lists the saved sign-ins. Whether their sessions are still valid is known only to the servers, which are not asked.
pub fn list(ctx: &Context) -> Result<()> {
    let other = if ctx.g.token.is_some() {
        Some("the token in --token or TABLEAU_TOKEN")
    } else {
        ctx.environment().map(|_| "the credentials in the environment")
    };
    if let Some(other) = other {
        eprintln!("commands use {other}, not a saved sign-in");
    }
    let saved = ctx.every_session()?.into_iter().filter(|(name, s)| !s.is_from_environment(name));
    let list = saved.map(|(name, s)| {
        json!({
            "current": other.is_none() && name == ctx.g.profile,
            "profile": name,
            "server": s.server,
            "site": s.site,
            "login": s.login,
            "remembered": s.remembered.is_some(),
            "readOnly": s.read_only,
            // Up to version 0.4.0, the time was not saved.
            "signedInAt": Some(s.opened).filter(|t| *t > 0).map(utc),
        })
    });
    output::value(&ctx.g, &list.collect())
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
            "readOnly": ctx.g.read_only || s.read_only,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_when_credentials_are_not_encrypted() {
        for server in ["http://tableau.example.com", "HTTP://x", "http://localhost.example.com", "http://localhost@evil.example"]
        {
            assert!(sends_in_the_clear(server), "{server}");
        }
        for server in ["https://x", "http://localhost", "http://LOCALHOST:8000", "http://127.0.0.1:80", "http://[::1]:8000"] {
            assert!(!sends_in_the_clear(server), "{server}");
        }
    }
}
