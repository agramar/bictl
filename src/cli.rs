//! Builds the command line from the catalog.

use crate::{
    catalog::{Catalog, Field, FilePart, Operation},
    complete, metadata, names, stale,
};
use clap::{
    builder::{FalseyValueParser, PossibleValuesParser},
    value_parser, Arg, ArgAction, ArgGroup, Command,
};

const AFTER_HELP: &str = "\
Sign in once with `bictl auth login`, or set TABLEAU_SERVER, TABLEAU_SITE, TABLEAU_PAT_NAME and
TABLEAU_PAT_SECRET. `bictl methods --search TEXT` finds the command for a REST API method.

bictl is an independent open-source project. It is not affiliated with or endorsed by Salesforce or Tableau.";

pub fn build(catalog: &Catalog) -> Command {
    let mut root = Command::new("bictl")
        .bin_name("bictl")
        .version(env!("CARGO_PKG_VERSION"))
        .about(format!("Unofficial command-line client for the Tableau REST API {}", catalog.api_version))
        .after_help(AFTER_HELP)
        .subcommand_required(true)
        .arg_required_else_help(true)
        .args(globals());
    for (group, about) in &catalog.groups {
        let mut g = Command::new(group.clone())
            .about(about.as_str().unwrap_or_default().to_string())
            .subcommand_required(true)
            .arg_required_else_help(true);
        for op in catalog.operations.iter().filter(|o| o.group == *group) {
            g = g.subcommand(operation(op));
        }
        root = root.subcommand(extra(group, g));
    }
    root.subcommand(
        Command::new("api")
            .about("Send any request with the current session")
            .long_about(
                "Send any request with the current session.\n\n{api-version}, {site-id} and {user-id} in PATH are filled in. \
                 Use this for APIs outside the REST API reference, such as /api/metadata/graphql.",
            )
            .arg(Arg::new("method").value_name("METHOD").required(true).help("GET, POST, PUT, PATCH or DELETE"))
            .arg(
                Arg::new("path")
                    .value_name("PATH")
                    .required(true)
                    .help("Path on the server, for example api/{api-version}/sites/{site-id}/jobs"),
            )
            .arg(body_arg())
            .arg(param_arg())
            .arg(
                Arg::new("content-type")
                    .long("content-type")
                    .value_name("TYPE")
                    .help("Content type of the body [default: XML or JSON, detected]"),
            )
            .arg(
                Arg::new("accept")
                    .long("accept")
                    .value_name("TYPE")
                    .help("Accepted response type [default: the type of the body]"),
            ),
    )
    .subcommand(
        Command::new("methods").about("List every REST API method and its command").arg(
            Arg::new("search")
                .long("search")
                .short('s')
                .value_name("TEXT")
                .help("Only methods whose name, command, path or summary contains TEXT"),
        ),
    )
    .subcommand(
        Command::new("completions")
            .about("Print the script that completes commands with the Tab key")
            .long_about(
                "Print the script that completes commands with the Tab key.\n\nAdd one of these lines to the startup file of your shell:\n\n\
                 bash (~/.bashrc):       eval \"$(bictl completions bash)\"\n\
                 zsh (~/.zshrc):         eval \"$(bictl completions zsh)\"   # after compinit\n\
                 fish (config.fish):     bictl completions fish | source\n\
                 PowerShell ($PROFILE):  bictl completions powershell | Out-String | Invoke-Expression",
            )
            .arg(
                Arg::new("shell")
                    .value_name("SHELL")
                    .required(true)
                    .value_parser(PossibleValuesParser::new(complete::SHELLS))
                    .help("Shell that reads the script"),
            ),
    )
}

fn globals() -> Vec<Arg> {
    let text =
        |id: &'static str, value: &'static str, help: &'static str| Arg::new(id).long(&id[2..]).value_name(value).help(help);
    let flag = |id: &'static str, help: &'static str| Arg::new(id).long(&id[2..]).action(ArgAction::SetTrue).help(help);
    vec![
        text("g:server", "URL", "Tableau Server or Tableau Cloud address").env("TABLEAU_SERVER"),
        text("g:site", "NAME", "Content URL of the site; empty for the default site").env("TABLEAU_SITE"),
        text("g:site-id", "LUID", "Site to use in request paths [default: the signed-in site]").env("TABLEAU_SITE_ID"),
        text("g:profile", "NAME", "Saved sign-in to use").env("TABLEAU_PROFILE").default_value("default"),
        text("g:token", "TOKEN", "Use this credentials token instead of signing in").env("TABLEAU_TOKEN"),
        text("g:api-version", "VERSION", "REST API version [default: the server's]").env("TABLEAU_API_VERSION"),
        text("g:output", "FORMAT", "Output format")
            .short('o')
            .default_value("json")
            .value_parser(PossibleValuesParser::new(["json", "table", "csv", "raw"])),
        text("g:columns", "A,B", "Columns to show, for example id,name,project.name").value_delimiter(','),
        text("g:out-file", "PATH", "Write the result to a file; - is standard output").short('O'),
        text("g:timeout", "SECONDS", "How long to wait for a response")
            .default_value("300")
            .value_parser(value_parser!(u64).range(1..)),
        flag("g:dry-run", "Show the request without sending it"),
        // Any value but a clear "no" turns it on, so that a typo does not turn it off.
        flag("g:read-only", "Refuse commands that change something")
            .env("BICTL_READ_ONLY")
            .value_parser(FalseyValueParser::new()),
        flag("g:yes", "Do not ask for confirmation").short('y'),
        flag("g:verbose", "Log requests to standard error").short('v'),
        flag("g:insecure", "Accept invalid TLS certificates"),
    ]
    .into_iter()
    .map(|a| a.global(true).hide_env_values(true).help_heading("Global options"))
    .collect()
}

/// Commands that are more than one request.
fn extra(group: &str, g: Command) -> Command {
    match group {
        "auth" => g
            .mut_subcommand("login", |c| {
                c.arg(
                    Arg::new("remember")
                        .long("remember")
                        .action(ArgAction::SetTrue)
                        .help("Stay signed in: keep the secret of the personal access token in the credential store of the system")
                        .long_help(
                            "Stay signed in: keep the secret of the personal access token in the credential store of the operating \
                             system, and sign in again when the session has expired.\n\nThe store is Windows Credential Manager, \
                             macOS Keychain or the Secret Service on Linux. `bictl auth logout` deletes the secret. Create a token \
                             for each computer: on Tableau Cloud, a sign-in ends the previous session of the same token.",
                        ),
                )
                // The global option, but here it is saved.
                .arg(
                    Arg::new("g:read-only")
                        .long("read-only")
                        .action(ArgAction::SetTrue)
                        .help("Make this profile read-only: commands that use it refuse to change something")
                        .long_help(
                            "Make this profile read-only: commands that use it refuse to change something, as with --read-only on \
                             each of them.\n\nSigning in again without this option turns it off. It prevents mistakes, but it is not \
                             a lock. It does not apply to commands that use --token or credentials in the environment.",
                        ),
                )
            })
            .mut_subcommand("logout", |c| {
                c.arg(Arg::new("all").long("all").action(ArgAction::SetTrue).help("Sign out of every saved session"))
            })
            .subcommand(Command::new("status").about("Show the current sign-in"))
            .subcommand(Command::new("list").about("List the saved sign-ins").long_about(
                "List the saved sign-ins, whose names --profile takes.\n\nNo server is asked, so a session in the list may have \
                 expired. `bictl auth status --profile NAME` shows more about one of them.",
            )),
        "file-upload" => g.subcommand(
            Command::new("upload")
                .about("Upload a whole file in parts and print its upload session ID")
                .arg(Arg::new("file").value_name("FILE").required(true).help("File to upload"))
                .arg(chunk_arg()),
        ),
        "content" => g.subcommand(unused_content()),
        "job" => g.subcommand(failed_jobs()),
        "datasource" => g.subcommands(data_service()),
        "metadata" => g.subcommands(metadata_api()),
        _ => g,
    }
}

fn unused_content() -> Command {
    Command::new("stale")
        .about("List workbooks and data sources that nobody has opened for a while [Tableau Cloud]")
        .long_about(
            "List workbooks and data sources that nobody has opened for a while, the longest unused first.\n\nThis reads the data \
             source Site Content in the project Admin Insights, which only Tableau Cloud has. You need access to the project and \
             the API Access permission for the data source. Tableau updates it once a day or once a week.\n\nAn item that was never \
             opened counts from the day it was created. The list says nothing about other uses: subscriptions, or workbooks that \
             get their data from a data source. Check `bictl metadata lineage` and ask the owner before you delete anything.\n\n\
             JWT scopes: tableau:content:read, tableau:viz_data_service:read",
        )
        .arg(
            Arg::new("days")
                .long("days")
                .value_name("N")
                .default_value("180")
                .value_parser(value_parser!(u32).range(1..))
                .help("Items without use for at least this many days"),
        )
        .arg(
            Arg::new("type")
                .long("type")
                .value_name("TYPE")
                .action(ArgAction::Append)
                .value_delimiter(',')
                .value_parser(PossibleValuesParser::new(stale::TYPES.map(|t| t.0)))
                .help("Only this type; repeatable"),
        )
        .arg(
            Arg::new("project")
                .long("project")
                .value_name("NAME")
                .action(ArgAction::Append)
                .help("Only items directly in the project with this name; repeatable"),
        )
}

fn failed_jobs() -> Command {
    Command::new("failures")
        .about("List the jobs that failed lately, with the item and the reason")
        .long_about(
            "List the jobs that failed lately, with the item and the reason, the latest first.\n\nThis reads the list of failed jobs \
             and then the details of each one, because the list has no reasons. `id` is the LUID of the item, such as a workbook, \
             and `jobId` the one for `bictl job get`. Only administrators can do this.\n\nJWT scope: tableau:jobs:read",
        )
        .arg(
            Arg::new("since")
                .long("since")
                .value_name("AGE|TIME")
                .default_value("24h")
                .help("Jobs created in this time, such as 90m, 24h, 7d or 2w, or since a time in UTC such as 2026-01-31"),
        )
        .arg(
            Arg::new("type")
                .long("type")
                .value_name("TYPE")
                .action(ArgAction::Append)
                .value_delimiter(',')
                .help("Only this type of job, for example refresh_extracts or run_flow; repeatable"),
        )
        .arg(
            Arg::new("limit")
                .long("limit")
                .value_name("N")
                .default_value("100")
                .value_parser(value_parser!(u32).range(1..))
                .help("Show at most this many jobs; each one takes a request"),
        )
}

fn data_service() -> Vec<Command> {
    const NEEDS: &str =
        "This uses VizQL Data Service. You need the API Access permission for the data source. A site can answer 100 queries \
                         per hour for each Creator license.\n\nJWT scope: tableau:viz_data_service:read";
    let datasource = || Arg::new("datasource").value_name("DATASOURCE-ID").required(true).help("Data source name or LUID");
    let list = |id: &'static str, value: &'static str, help: &'static str| {
        Arg::new(id).long(id).value_name(value).action(ArgAction::Append).allow_hyphen_values(true).help(help)
    };
    vec![
        Command::new("fields")
            .about("List the fields of a data source that can be queried")
            .long_about(format!(
                "List the fields of a data source that can be queried.\n\n`--output raw` shows everything the server knows about them, \
                 and the parameters.\n\n{NEEDS}"
            ))
            .arg(datasource()),
        Command::new("query")
            .about("Read the data of a published data source")
            .long_about(format!(
                "Read the data of a published data source.\n\nThe rows are grouped by the fields without a function. Put a name in \
                 brackets if it contains one of the characters of these options, for example [Sales, net].\n\n{NEEDS}"
            ))
            .arg(datasource())
            .arg(list("fields", "A,B", "Fields to read, for example 'Region,SUM(Sales) AS Total,YEAR(Order Date)'; repeatable"))
            .arg(list("calc", "NAME=FORMULA", "Add a calculation, for example 'Margin=SUM([Profit])/SUM([Sales])'; repeatable"))
            .arg(list(
                "filter",
                "FIELD=VALUE",
                "Keep rows with one of these values, for example 'Region=East,West'. Other operators: != and ~ (contains), and >= and \
                 <= for numbers and dates. Double quotes make a number a text; repeatable",
            ))
            .arg(list(
                "period",
                "FIELD=PERIOD",
                "Keep rows of a period, for example 'Order Date=last month', 'last 3 months', 'this year' or 'year to date'; \
                 'last 3 months' includes the current one; repeatable",
            ))
            .arg(list("sort", "FIELD:desc", "Sort by these fields, written as in --fields, for example 'SUM(Sales):desc,Region'"))
            .arg(
                Arg::new("limit")
                    .long("limit")
                    .value_name("N")
                    .value_parser(clap::value_parser!(u32).range(1..))
                    .help("Return at most this many rows; needs Tableau 2026.1"),
            )
            .arg(
                Arg::new("query")
                    .long("query")
                    .value_name("JSON|@FILE|-")
                    .conflicts_with_all(["fields", "calc", "filter", "period", "sort"])
                    .help("A whole query with fields, filters and parameters, for everything the other options cannot do"),
            )
            .group(ArgGroup::new("what").args(["fields", "calc", "query"]).multiple(true).required(true)),
    ]
}

fn metadata_api() -> Vec<Command> {
    const NEEDS: &str =
        "The Metadata API needs Data Management on Tableau Cloud. On Tableau Server, an administrator must turn it on.";
    vec![
        Command::new("query")
            .about("Ask the Metadata API a GraphQL question")
            .long_about(format!(
                "Ask the Metadata API a GraphQL question.\n\n`bictl metadata schema` shows what can be asked. If the server reports \
                 errors together with results, the results are printed and the exit code is 1.\n\n{NEEDS}"
            ))
            .arg(Arg::new("query").value_name("QUERY|@FILE|-").required(true).help("The query, for example '{ workbooks { name luid } }'"))
            .arg(
                Arg::new("var")
                    .long("var")
                    .value_name("NAME=VALUE")
                    .action(ArgAction::Append)
                    .help("Value of a text variable; repeatable"),
            )
            .arg(Arg::new("variables").long("variables").value_name("JSON|@FILE").help("Variables as a JSON object, for other types"))
            .arg(Arg::new("all").long("all").action(ArgAction::SetTrue).help(
                "Fetch every page; the query declares $after: String and asks for pageInfo { hasNextPage endCursor }",
            )),
        Command::new("schema")
            .about("Show what the Metadata API knows: the queries, or the fields of a type")
            .long_about(format!(
                "Show what the Metadata API knows: the queries, or the fields of a type.\n\nEvery list also exists with the ending \
                 Connection, such as workbooksConnection, to fetch it in pages. Those are left out here. The filters of a type are \
                 in TYPE_Filter, such as Workbook_Filter.\n\n{NEEDS}"
            ))
            .arg(Arg::new("type").value_name("TYPE").help("A type such as Workbook; without it, every query is listed")),
        Command::new("lineage")
            .about("Show what an item is made from and what uses it")
            .long_about(format!("Show what an item is made from (upstream) and what uses it (downstream).\n\n{NEEDS}"))
            .arg(
                Arg::new("type")
                    .value_name("TYPE")
                    .required(true)
                    .value_parser(PossibleValuesParser::new(metadata::ITEMS.iter().map(|i| i.0)))
                    .help("Type of the item"),
            )
            .arg(Arg::new("item").value_name("NAME|LUID").required(true).help("Exact name or LUID of the item")),
    ]
}

pub fn operation(op: &Operation) -> Command {
    let mut about = op.summary.clone();
    let only = if op.only.is_empty() { String::new() } else { format!("{} only", op.only) };
    for note in [&op.version, &only, &op.retired] {
        if !note.is_empty() {
            about.push_str(&format!("\n\n{note}"));
        }
    }
    if !op.errata.is_empty() {
        about.push_str(&format!("\n\nDocumentation note: {}", op.errata));
    }
    let mut after = format!("API method: {}\nRequest:    {} {}", op.title, op.method, op.path);
    if !op.scopes.is_empty() {
        after.push_str(&format!("\nJWT scope:  {}", op.scopes.join(", ")));
    }
    after.push_str(&format!("\nReference:  {}", op.doc));

    let mut short = first_sentence(&op.summary);
    if !op.retired.is_empty() {
        short.push_str(&format!(" [{}]", op.retired));
    } else if !op.only.is_empty() {
        short.push_str(&format!(" [{}]", op.only));
    }
    let mut c = Command::new(op.name.clone()).about(short).long_about(about).after_help(after);

    for p in &op.params {
        if p.name.starts_with("grantee-") || p.name.starts_with("capability-") {
            continue;
        }
        let id = format!("p:{}", p.name);
        let default = match p.default.as_str() {
            "me" => " [default: the signed-in user]",
            "site" => " [default: the signed-in site]",
            _ => "",
        };
        let (help, value) = named(&p.name, &p.desc, describe(&p.desc, &p.values, &human(&p.name)));
        let help = help + default;
        if op.is_positional(p) {
            c = c.arg(Arg::new(id).value_name(p.name.to_uppercase()).required(p.default.is_empty()).help(help));
        } else if p.default != "site" {
            c = c.arg(Arg::new(id).long(p.name.clone()).value_name(value).help(help));
        }
    }
    if op.has_grantee() {
        c = c
            .arg(Arg::new("user").long("user-id").value_name("NAME|LUID").help("User whose permission is removed"))
            .arg(Arg::new("group").long("group-id").value_name("NAME|LUID").help("Group whose permission is removed"))
            .group(clap::ArgGroup::new("grantee").args(["user", "group"]).required(true))
            .arg(
                Arg::new("capability")
                    .long("capability")
                    .value_name("NAME")
                    .required(true)
                    .help("Capability, for example Read, Write or ExportData"),
            )
            .arg(
                Arg::new("mode")
                    .long("mode")
                    .value_name("Allow|Deny")
                    .required(true)
                    .ignore_case(true)
                    .value_parser(PossibleValuesParser::new(["Allow", "Deny"]))
                    .hide_possible_values(true)
                    .help("Whether the rule to remove allows or denies"),
            );
    }
    for (i, q) in op.query_from.iter().enumerate() {
        let a = Arg::new(format!("x:{i}")).help(q.desc.clone()).required(true);
        c = c.arg(match q.mode.as_str() {
            "flag" => a.long(q.param.clone()).value_name("VALUE"),
            "many" => a.value_name(q.param.to_uppercase()).num_args(1..),
            _ => a.value_name(q.param.to_uppercase()),
        });
    }
    if let Some(f) = &op.file {
        c = c.args(file_args(f, op));
    } else if op.upload {
        c = c
            .arg(
                Arg::new("file")
                    .value_name("FILE")
                    .help("Hyper file with the data; uploaded first")
                    .conflicts_with_all(["q:uploadSessionId"]),
            )
            .arg(chunk_arg())
            .arg(
                Arg::new("request-id")
                    .long("request-id")
                    .value_name("ID")
                    .help("Unique ID that makes a repeated request safe [default: random]"),
            );
    }
    for q in &op.query {
        let id = format!("q:{}", q.key);
        let help = describe(&q.desc, &q.values, &human(&q.flag));
        let a = Arg::new(id).long(q.flag.clone());
        c = c.arg(match q.kind.as_str() {
            "pair" => a.value_name("FIELD=VALUE").action(ArgAction::Append).help("Filter the view by a field value; repeatable"),
            kind => typed(a, kind, help),
        });
    }
    if let Some(b) = &op.body {
        for (i, f) in b.fields.iter().enumerate() {
            c = c.args(field(i, f));
        }
        c = c.arg(body_arg().help_heading("Request options"));
        c = c.arg(
            Arg::new("set")
                .long("set")
                .value_name("PATH=VALUE")
                .action(ArgAction::Append)
                .help("Set any part of the request body, for example workbook/project@id=LUID; repeatable")
                .help_heading("Request options"),
        );
    }
    c = c.arg(param_arg().help_heading("Request options"));
    if let Some(page) = op.paging_key() {
        c = c.arg(
            Arg::new("all")
                .long("all")
                .action(ArgAction::SetTrue)
                .conflicts_with(format!("q:{page}"))
                .help("Fetch every page and merge the results")
                .help_heading("Request options"),
        );
    }
    if op.can_wait() {
        c = c.arg(
            Arg::new("wait")
                .long("wait")
                .action(ArgAction::SetTrue)
                .help("Wait until the job has finished; fails if the job fails")
                .help_heading("Request options"),
        );
        c = c.arg(
            Arg::new("wait-timeout")
                .long("wait-timeout")
                .value_name("SECONDS")
                .requires("wait")
                .value_parser(value_parser!(u64).range(1..))
                .help("Stop waiting after this time and fail; the job goes on [default: no limit]")
                .help_heading("Request options"),
        );
    }
    c
}

fn file_args(f: &FilePart, op: &Operation) -> Vec<Arg> {
    let file = Arg::new("file").value_name("FILE");
    if f.mode != "publish" {
        return vec![file.required(f.mode == "required").help(if op.id == "update_site" {
            "Image to use as the site logo; an empty file restores the default logo"
        } else {
            "File to send"
        })];
    }
    vec![
        file.help("File to publish; files over 64 MB are uploaded in parts")
            .required_unless_present("q:uploadSessionId")
            .conflicts_with("q:uploadSessionId"),
        Arg::new("chunked").long("chunked").action(ArgAction::SetTrue).help("Upload in parts whatever the size of the file"),
        chunk_arg(),
    ]
}

fn chunk_arg() -> Arg {
    Arg::new("chunk-size")
        .long("chunk-size")
        .value_name("MB")
        .default_value("50")
        .value_parser(value_parser!(u64).range(1..=64))
        .help("Size of the parts of a chunked upload")
}

fn body_arg() -> Arg {
    Arg::new("body")
        .long("body")
        .value_name("TEXT|@FILE|-")
        .allow_hyphen_values(true)
        .help("Send this XML or JSON as the request body")
}

fn param_arg() -> Arg {
    Arg::new("param").long("param").value_name("KEY=VALUE").action(ArgAction::Append).help("Add a query parameter; repeatable")
}

fn field(i: usize, f: &Field) -> Vec<Arg> {
    let id = format!("b:{i}");
    let list = |id: &'static str, value: &'static str, help: &'static str| {
        Arg::new(id).long(id).value_name(value).action(ArgAction::Append).value_delimiter(',').help(help)
    };
    match f.kind.as_str() {
        "const" | "ensure" => vec![],
        "grants" => vec![
            list("user-id", "NAME|LUID", "User the rule applies to; repeatable"),
            list("group-id", "NAME|LUID", "Group the rule applies to; repeatable"),
            list("group-set-id", "NAME|LUID", "Group set the rule applies to; repeatable"),
            list("allow", "CAPABILITY", "Capability to allow, for example Read,Filter,ExportData"),
            list("deny", "CAPABILITY", "Capability to deny"),
        ],
        "list" => {
            let (help, value) = named(&f.flag, &f.desc, describe(&f.desc, &f.values, &human(&f.flag)));
            vec![Arg::new(id)
                .long(f.flag.clone())
                .value_name(if f.flag.ends_with("-id") { value } else { "VALUE" })
                .action(ArgAction::Append)
                .help(repeatable(help))]
        }
        "struct" => {
            let keys: Vec<&str> = f.keys.iter().map(|k| k.name.as_str()).collect();
            let example = keys.iter().take(2).map(|k| format!("{k}=...")).collect::<Vec<_>>().join(",");
            let mut help = if f.desc.is_empty() {
                format!("{} as {example}; repeatable", human(&f.flag))
            } else {
                repeatable(describe(&f.desc, &[], ""))
            };
            help.push_str(&format!(". Keys: {}", keys.join(", ")));
            let mut long = help.clone();
            for k in f.keys.iter().filter(|k| !k.desc.is_empty() || !k.values.is_empty()) {
                long.push_str(&format!("\n- {}: {}", k.name, describe(&k.desc, &k.values, "")));
            }
            vec![Arg::new(id)
                .long(f.flag.clone())
                .value_name("KEY=VALUE,...")
                .action(ArgAction::Append)
                .help(help)
                .long_help(long)]
        }
        kind => {
            let (mut help, _) = named(&f.flag, &f.desc, describe(&f.desc, &f.values, &human(&f.flag)));
            if f.required {
                help.push_str(" [required]");
            }
            if f.secret && f.takes_file() {
                help.push_str(" (- reads standard input)");
            } else if f.secret {
                help.push_str(" (- reads it from the terminal or standard input)");
            } else if f.takes_file() && !help.contains("@FILE") {
                help.push_str(" (@FILE reads a file)");
            }
            vec![typed(Arg::new(id).long(f.flag.clone()), kind, help)]
        }
    }
}

fn typed(a: Arg, kind: &str, help: String) -> Arg {
    let short = first_sentence(&help);
    let a = if short.len() < help.len() { a.help(short).long_help(help) } else { a.help(help) };
    match kind {
        "bool" => a.value_name("true|false").num_args(0..=1).require_equals(true).default_missing_value("true"),
        "int" | "number" => a.value_name("N").allow_negative_numbers(true),
        "json" => a.value_name("JSON"),
        _ => a.value_name("VALUE").allow_hyphen_values(true),
    }
}

/// The help text, or the name of the option, with the accepted values unless the text already mentions them.
fn describe(desc: &str, values: &[String], fallback: &str) -> String {
    let mut out = if desc.is_empty() { fallback.to_string() } else { desc.to_string() };
    if !values.is_empty() && !values.iter().all(|v| out.contains(v.as_str())) {
        out.push_str(&format!(" [values: {}]", values.join(", ")));
    }
    out
}

/// Says that an argument also takes a name. The second part is the placeholder of its value.
fn named(flag: &str, description: &str, help: String) -> (String, &'static str) {
    if names::accepts(flag, description).is_none() {
        return (help, "LUID");
    }
    let help = match help.strip_prefix("LUID ") {
        Some(rest) => format!("Name or LUID {rest}"),
        None => help.replacen(" LUID", " name or LUID", 1),
    };
    (help, "NAME|LUID")
}

fn repeatable(help: String) -> String {
    if help.contains("repeat") {
        return help;
    }
    format!("{}; repeatable", help.trim_end_matches('.'))
}

fn human(name: &str) -> String {
    let words = name.replace('-', " ").replace(" id", " LUID");
    let mut c = words.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}

fn first_sentence(s: &str) -> String {
    let s = s.split("\n").next().unwrap_or(s);
    let end = s
        .match_indices(". ")
        .find(|(i, _)| !["e.g", "i.e", "etc", "vs"].iter().any(|a| s[..*i].ends_with(a)))
        .map_or(s.len(), |(i, _)| i);
    s[..end].trim_end_matches('.').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_is_well_formed() {
        // clap checks for duplicate names, flags and positional order.
        build(&Catalog::load()).debug_assert();
    }

    #[test]
    fn descriptions_name_the_accepted_values() {
        assert_eq!(describe("The name", &[], "Name"), "The name");
        assert_eq!(describe("A or B", &["A".into(), "B".into()], ""), "A or B");
        assert_eq!(describe("", &["A".into(), "B".into()], "Kind"), "Kind [values: A, B]");
        assert_eq!(first_sentence("One, e.g. this. Two."), "One, e.g. this");
    }
}
