# bictl: unofficial CLI compatible with Tableau

English | [한국어](README.ko.md)

A command-line client that works with Tableau Server and Tableau Cloud through the Tableau REST API.
The [website](https://agramar.github.io/bictl/) shows what it looks like in use.

`bictl` has a command for every method in the
[Tableau REST API reference](https://help.tableau.com/current/api/rest_api/en-us/REST/rest_api_ref.htm)
(API 3.30: 510 methods, 513 commands). Requests are generated from the reference, its OpenAPI document and the XML schema;
the help texts are written for this project. It comes with a [skill for AI agents](#ai-agents).

> bictl is an independent open-source project. It is not affiliated with, sponsored by or endorsed by Salesforce or Tableau.
> Tableau is a trademark of Salesforce, Inc. See [NOTICE.md](NOTICE.md).

## Install

There are downloads for Windows (x64), macOS (Apple silicon and Intel) and Linux (x64 and Arm).

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/agramar/bictl/main/install/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/agramar/bictl/main/install/install.ps1 | iex
```

Run the same command again to update. The scripts download the
[latest release](https://github.com/agramar/bictl/releases/latest), compare its SHA-256 checksum and copy one program to
`~/.local/bin` or `%LOCALAPPDATA%\Programs\bictl`; they need no administrator rights. The Windows script also adds that
directory to your `PATH`. The environment variables `BICTL_VERSION=v0.1.0` and `BICTL_INSTALL_DIR` select a version and
another directory. To uninstall, run `bictl auth logout` and delete the program and the [session file](#sign-in).

You can also download an archive from the releases page, or build the program with [Rust](https://rustup.rs) 1.89 or later:

```sh
cargo install --locked --git https://github.com/agramar/bictl bictl
```

On Windows, this needs the Visual Studio build tools. With the self-contained toolchain from [Develop](#develop), clone the
repository and run `cargo install --locked --path .` in it instead.

The programs are not signed. If you download an archive with a browser, macOS blocks the program until you run
`xattr -d com.apple.quarantine bictl`, and Windows may ask before it starts.

### Completion with the Tab key

Add one of these lines to the startup file of your shell:

| Shell | File | Line |
| --- | --- | --- |
| bash | `~/.bashrc` | `eval "$(bictl completions bash)"` |
| zsh | `~/.zshrc`, after `compinit` | `eval "$(bictl completions zsh)"` |
| fish | `~/.config/fish/config.fish` | `bictl completions fish \| source` |
| PowerShell | the file in `$PROFILE` | `bictl completions powershell \| Out-String \| Invoke-Expression` |

## Sign in

```sh
bictl auth login --server https://10ax.online.tableau.com --site mysite --pat-name my-token
```

The command asks for the token secret. `--username` and `--jwt` (connected apps, or `--uat` for unified access tokens)
work too. The session token is saved in `%APPDATA%\bictl\sessions.json` or `~/.config/bictl/sessions.json`; passwords and
secrets are never written to this file. `--profile NAME` keeps several sign-ins side by side, and `bictl auth list` shows them.
When you sign in again, you can leave out `--server` and `--site` to use the saved ones.

A session ends after 2 hours on Tableau Cloud and by default after 4 hours on Tableau Server. Add `--remember` to stay
signed in: the token secret is then kept in the credential store of the operating system, and `bictl` signs in again when the
session has expired.

| System | Store |
| --- | --- |
| Windows | Credential Manager |
| macOS | Keychain. After an update of `bictl`, macOS may ask whether the new version may read the entry. |
| Linux | Secret Service of GNOME, KDE and others, through `secret-tool` (package `libsecret-tools` or `libsecret`) |

`bictl auth logout` deletes the secret, and `bictl auth status` shows whether there is one. Servers and containers often have
no such store; use the environment variables below there. Create a separate token for each computer, because on Tableau Cloud
a sign-in ends the previous session of the same token. Commands that run at the same time on one computer share a session.

Sign in with `--read-only` to protect a profile, for example the one of a production site: commands that use it then refuse
every change, and `bictl auth status` and `bictl auth list` show `readOnly`. This stays on until you sign in again without it.
It does not apply to commands that use `--token` or credentials in the environment, because they do not use the profile.

Scripts can skip `auth login` and set environment variables. The CLI then signs in when needed, and again when the session
expires:

| Variable | Meaning |
| --- | --- |
| `TABLEAU_SERVER`, `TABLEAU_SITE` | Server address and content URL of the site |
| `TABLEAU_PAT_NAME`, `TABLEAU_PAT_SECRET` | Personal access token |
| `TABLEAU_USERNAME`, `TABLEAU_PASSWORD` | User name and password |
| `TABLEAU_JWT` | JSON web token of a connected app; set `TABLEAU_UAT=true` for a unified access token |
| `TABLEAU_TOKEN`, `TABLEAU_SITE_ID` | Session token from an earlier sign-in, and its site |
| `TABLEAU_PROFILE`, `TABLEAU_API_VERSION`, `TABLEAU_CONFIG_DIR` | Profile, REST API version, directory of the session file |

`--token` comes first, then a profile named with `--profile`, then credentials in the environment, then the default profile.
`bictl auth status` shows what the next command will use. `bictl auth switch-site` moves only a saved sign-in. For
credentials in the environment, choose the site with `--site` or `TABLEAU_SITE`; a token stays on its site.
Proxies are taken from `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY`.

## Use

```sh
bictl workbook list --filter name:eq:Sales --all -o table --columns id,name,project.name
bictl workbook publish Sales.twbx --project-id LUID --overwrite
bictl workbook download LUID -O Sales.twbx
bictl workbook refresh LUID --wait
bictl view data LUID --vf Region=West -O west.csv
bictl project add-permissions LUID --group-id LUID --allow Read,Filter --deny ExportData
bictl user add --name ana@example.com --site-role Explorer
bictl schedule create --name Nightly --type Extract --frequency Daily --priority 50 --execution-order Parallel --start 02:00:00
bictl pulse create-metric --definition-id LUID --specification @spec.json
bictl workbook delete LUID --yes
```

Find a command by the name of the API method, a path or a word:

```sh
bictl methods --search "default permission" -o table
bictl workbook publish --help
```

Things that work everywhere:

- **Output** is JSON. `-o table`, `-o csv` and `-o raw` change it, `-O FILE` writes it to a file. `--columns id,project.name`
  leaves out everything else.
- **`--dry-run`** shows the request without sending it. Tokens, passwords, client secrets, private keys and keychains are
  masked, also in `--set` and `--body`.
- **`--read-only`** refuses every command that may change something before it is sent. Set `BICTL_READ_ONLY=1` to have it on
  all the time, or [sign in](#sign-in) with `--read-only` to have it on for one profile. It prevents mistakes, but it is not a
  lock: whoever can run `bictl` can also turn it off. If a user must not be able to change anything, sign in as a Tableau user
  without those rights.
- **Names instead of LUIDs:** where `--help` says `NAME|LUID` or "name or LUID", the exact name also works, for example
  `bictl workbook refresh 'Monthly Sales'`. If several items have the name, the command stops and lists them. This works for
  workbooks, data sources, views, custom views, flows, projects, users, groups and group sets.
- **Paths** tell items of the same name apart: `'Finance/Monthly Sales'` for a workbook, data source, flow or project in a
  project, `'Monthly Sales/Overview'` for a view in a workbook, and `'Overview/My filters'` for a custom view of a view. A path
  can start further up: `'Finance/EMEA/Monthly Sales/Overview'`.
- **`--all`** fetches every page of a list. Without it, a warning says when there are more items.
- **`--wait`** waits for the job a command starts and fails if the job fails. `--wait-timeout SECONDS` limits the time.
- **Commands that delete or replace something** ask first. Scripts need `--yes`.
- **Large files** are uploaded in parts automatically.
- **Structured options** take `key=value,key=value` or a JSON object, and can be repeated:
  `--connection serverAddress=db,name=etl,password=secret,embed=true`. Quote values with commas: `key="a,b"`.
- **`@FILE`** reads JSON options, keychains and `--body` from a file. `-` reads secrets and `--body` from standard input.
- **`--set PATH=VALUE`** and **`--param KEY=VALUE`** add parts of the request that have no option of their own.
  `--body` replaces the whole request body.

`bictl api` sends any other request with the current session:

```sh
bictl api get '/api/{api-version}/sites/{site-id}/jobs' --param pageSize=10
```

If the server limits requests, commands that only read wait and try again for up to a minute. Commands that change something
are never repeated.

Exit codes: 0 success, 1 error from the server or a failed job, 2 wrong usage or refused by `--read-only`, 3 not signed in.

### Failed jobs

`job failures` lists the refreshes, flow runs and other jobs that failed lately, with the item and the reason:

```sh
bictl job failures -o table
bictl job failures --since 7d --type refresh_extracts,run_flow -o csv -O failures.csv
```

- `--since` takes an age (`90m`, `24h`, `7d`, `2w`) or a time in UTC (`2026-01-31`, `2026-01-31T08:00:00Z`).
- `id` is the LUID of the item and `jobId` the one for `bictl job get`.
- The reasons need a request for each job, so `--limit` shows the latest 100 unless you change it. Only administrators can do
  this.

### Data of a data source

`datasource query` reads the rows behind a published data source with
[VizQL Data Service](https://help.tableau.com/current/api/vizql-data-service/en-us/index.html), without a view:

```sh
bictl datasource fields Superstore -o table
bictl datasource query Superstore --fields 'Region,SUM(Sales) AS Total' --sort 'Total:desc' -o csv
bictl datasource query Superstore --fields 'Category,SUM(Sales)' --filter 'Region=East,West' --period 'Order Date=last month'
bictl datasource query Superstore --fields 'YEAR(Order Date)' --calc 'Margin=SUM([Profit])/SUM([Sales])' --filter 'Sales>=100'
bictl datasource query Superstore --query @query.json -o csv -O rows.csv
```

- `fields` lists the names to use. A measure needs a function such as `SUM`; the rows are grouped by the other fields.
- `--filter` knows `=`, `!=` and `~` (contains) for values, and `>=` and `<=` for numbers and dates.
- `--query` sends a query that you wrote yourself, for table calculations, bins, top 10 lists and parameters.
- You need the API Access permission for the data source. Tableau limits a site to 100 queries per hour for each Creator
  license.

### Metadata API

The [Metadata API](https://help.tableau.com/current/api/metadata_api/en-us/index.html) knows which tables, data sources, flows
and workbooks depend on each other:

```sh
bictl metadata lineage workbook Sales -o table
bictl metadata lineage table orders -o csv
bictl metadata schema -o table
bictl metadata schema Workbook -o csv --columns name,type
bictl metadata query '{ publishedDatasources { name luid hasExtracts } }' -o csv
bictl metadata query 'query($name: String) { workbooks(filter: {name: $name}) { luid sheets { name } } }' --var name=Sales
```

- `lineage` lists what a workbook, data source, flow or table is made from and what uses it.
- `schema` lists the queries, or the fields of a type. `query` sends any GraphQL query, also from a file with `@FILE`.
- `query --all` fetches every page of a `...Connection` list; `bictl metadata query --help` says what the query needs.
- Tableau Cloud requires Data Management for this API since October 2026; sites that used it before have until June 2027. On
  Tableau Server, an administrator must turn it on.

### Unused content

`content stale` lists the workbooks and data sources that nobody has opened for a while, the longest unused first:

```sh
bictl content stale --days 180 -o csv -O unused.csv
bictl content stale --type workbook --project Finance --days 90 -o table --columns name,owner,lastAccess,size
```

- It reads the project Admin Insights, so it works only on Tableau Cloud and for users who have access to that project. The
  data is up to a day or a week old, depending on the settings of the site.
- Something that nobody opens may still be needed, for example a data source that workbooks read. Check `metadata lineage` and
  ask the owner before you delete it.

## AI agents

[`skills/bictl`](skills/bictl/SKILL.md) teaches coding agents to find commands, look up IDs, preview changes and leave
passwords to you. In Claude Code, install it as a plugin:

```text
/plugin install bictl --marketplace agramar/bictl
```

For other agents that read `SKILL.md` files, copy the directory `skills/bictl` to the place where the agent looks for skills,
for example `~/.claude/skills/bictl`.

The skill needs `bictl` on the `PATH` and a sign-in. An agent can do whatever the signed-in user can do, so give it a user
or a token with no more rights than the task needs.

## Limits

- Tableau decides which methods a server, site role and API version supports. `--help` shows what the reference says.
- Methods retired by Tableau (metrics, Ask Data lenses, dashboard extension settings) are included for older servers.
- `datasource query` does not read data sources inside workbooks, or those that ask for a database password.
- Tableau Cloud Manager has a reference of its own and no commands here.

## Develop

```sh
cargo test --workspace    # unit tests, a mock server, and a check that no documented method lacks a command
cargo xtask               # rebuild the catalog from the cached reference
cargo xtask --refresh     # download the current reference first
cargo xtask dist          # build the archive for a release in target/dist
```

On Windows without Visual Studio, use the self-contained toolchain; `.cargo/config.toml` already has its linker settings:

```sh
rustup default stable-x86_64-pc-windows-gnullvm
```

- `spec/commands.txt` maps every documented method to a command and records corrections to the reference.
- A POST request that only reads needs the directive `reads` there, or `--read-only` refuses it.
- `spec/help.txt` has the help texts. Write them in your own words: text from the Tableau documentation is not licensed for
  redistribution.
- Translations such as `README.ko.md` follow `README.md`. Change them together: the tests fail if the headings, the code or
  the links differ.
- `site` is the website, with translations such as `site/ko`. GitHub Actions publishes it when it changes on `main`. The tests
  run the commands on it and fail if the examples of a translation differ.

`cargo xtask` turns the two `spec` files into `src/data/catalog.json`. It fails when a method has no command or a command no
summary, so a new API version shows up as a list of commands to add.

To release, set the version in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, commit, and push a tag such as
`v0.1.0`. GitHub Actions builds the archives and publishes the release.

## License

[MIT](LICENSE). [NOTICE.md](NOTICE.md) lists trademarks and third-party material.
