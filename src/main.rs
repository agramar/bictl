mod auth;
mod body;
mod catalog;
mod cli;
mod complete;
mod error;
mod exec;
mod http;
mod jobs;
mod metadata;
mod names;
mod output;
mod query;
mod redact;
mod session;
mod stale;
mod store;
mod time;
mod xml;

use catalog::Catalog;
use error::{Error, Result};
use serde_json::json;
use session::Context;
use std::process::ExitCode;

fn main() -> ExitCode {
    let catalog = Catalog::load();
    let command = cli::build(&catalog);
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    if args.first().is_some_and(|a| a == complete::COMMAND) {
        print!("{}", complete::answer(&command, &args[1..]));
        return ExitCode::SUCCESS;
    }
    let matches = command.get_matches();
    match run(&catalog, &matches) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(e.exit_code())
        }
    }
}

fn run(catalog: &Catalog, matches: &clap::ArgMatches) -> Result<()> {
    let (group, m) = matches.subcommand().expect("a command is required");
    match group {
        "api" => return exec::api(&mut Context::new(catalog, m), m),
        "methods" => return methods(&Context::new(catalog, m), m),
        "completions" => {
            let script = complete::script(exec::text(m, "shell").unwrap_or_default());
            return output::write(&Context::new(catalog, m).g, script.as_bytes());
        }
        _ => {}
    }
    let (name, m) = m.subcommand().expect("a command is required");
    let ctx = &mut Context::new(catalog, m);
    match (group, name) {
        ("auth", "status") => return auth::status(ctx),
        ("auth", "list") => return auth::list(ctx),
        ("auth", "logout") => return auth::logout(ctx, m),
        ("file-upload", "upload") => return exec::upload_command(ctx, m),
        ("content", "stale") => return stale::stale(ctx, m),
        ("job", "failures") => return jobs::failures(ctx, m),
        ("datasource", "fields") => return query::fields(ctx, m),
        ("datasource", "query") => return query::query(ctx, m),
        ("metadata", "query") => return metadata::query(ctx, m),
        ("metadata", "schema") => return metadata::schema(ctx, m),
        ("metadata", "lineage") => return metadata::lineage(ctx, m),
        _ => {}
    }
    let op = catalog.find(group, name).ok_or_else(|| Error::Usage(format!("unknown command {group} {name}")))?;
    match (group, name) {
        ("auth", "login") => auth::login(ctx, op, m),
        ("auth", "switch-site") => auth::switch_site(ctx, op, m),
        _ => exec::run(ctx, op, m),
    }
}

fn methods(ctx: &Context, m: &clap::ArgMatches) -> Result<()> {
    let wanted = exec::text(m, "search").unwrap_or_default().to_lowercase();
    let list: Vec<_> = ctx
        .catalog
        .operations
        .iter()
        .filter(|o| [&o.title, &o.command(), &o.path, &o.summary].iter().any(|s| s.to_lowercase().contains(&wanted)))
        .map(|o| json!({ "name": o.title, "command": format!("bictl {}", o.command()), "method": o.method, "path": o.path, "reference": o.doc }))
        .collect();
    output::value(&ctx.g, &json!({ "pagination": { "totalAvailable": list.len() }, "methods": list }))
}
