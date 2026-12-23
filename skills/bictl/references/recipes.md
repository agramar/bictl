# Recipes

`LUID` stands for the ID of an item. Where `--help` says "name or LUID", its exact name works as well. Add `--dry-run` to see a request without sending it.

- [Export data, images and PDFs](#export-data-images-and-pdfs)
- [Publish and download](#publish-and-download)
- [Refresh extracts and check jobs](#refresh-extracts-and-check-jobs)
- [Permissions](#permissions)
- [Users and groups](#users-and-groups)
- [Inventory and usage](#inventory-and-usage)
- [Query a data source](#query-a-data-source)
- [Lineage with the Metadata API](#lineage-with-the-metadata-api)
- [Schedules, subscriptions and tags](#schedules-subscriptions-and-tags)

## Export data, images and PDFs

These commands take the LUID of a view, not of a workbook.

```sh
bictl workbook list-views LUID -o csv --columns id,name
bictl view data LUID -O view.csv
bictl view data LUID --vf Region=West --vf Year=2026 -O west.csv
bictl view image LUID --resolution high -O view.png
bictl view pdf LUID --type A4 --orientation Landscape -O view.pdf
bictl view excel LUID -O view.xlsx
bictl workbook pdf LUID -O workbook.pdf
```

`--vf` takes the name of a field in the view, and only filters values the view can show. `view data` returns what the view
displays, not the underlying rows. Images, PDFs and Excel files may come from a
cache; `--max-age 1` limits its age to one minute.

## Publish and download

```sh
bictl project list --filter name:eq:Finance -o csv --columns id,name,parentProjectId
bictl workbook publish Sales.twbx --project-id LUID --dry-run
bictl workbook publish Sales.twbx --project-id LUID --name "Sales 2026" --show-tabs
bictl workbook publish Sales.twbx --project-id LUID --overwrite --as-job --wait
bictl datasource publish orders.hyper --project-id LUID --append
bictl workbook download LUID -O Sales.twbx
bictl workbook download LUID --include-extract=false -O Sales.twbx
```

- `--overwrite` replaces a workbook of the same name in the project for all of its users. Ask first, and download the current
  one if there is no revision history.
- Large files are uploaded in parts automatically.
- `--connection serverAddress=...,name=...,password=...,embed=true` embeds credentials. Let the user run that command
  themselves, or `workbook update-connection LUID LUID --password -` afterwards, which asks for the password.

## Refresh extracts and check jobs

```sh
bictl workbook refresh LUID --wait
bictl workbook refresh LUID --wait --wait-timeout 600
bictl datasource refresh LUID --incremental --wait
bictl job failures -o csv --columns name,type,id,endedAt,reason
bictl job failures --since 7d --type refresh_extracts -o csv -O failures.csv
bictl job list --filter "jobType:eq:refresh_extracts,createdAt:gt:2026-01-31T00:00:00Z" --all
bictl job get LUID
bictl task list-extract-refreshes
bictl task run-extract-refresh LUID --wait
```

`job failures` lists what failed in the last 24 hours, or in the time of `--since`, with the item and the reason. An empty `reason`
means that the server gave none. In `job get`, the reason is in the notes. Times are in UTC.

## Permissions

```sh
bictl workbook list-permissions LUID
bictl project list-default-permissions LUID workbooks
bictl workbook add-permissions LUID --group-id LUID --allow Read,Filter --deny ExportData --dry-run
bictl workbook delete-permission LUID --group-id LUID --capability ExportData --mode Deny --yes
bictl project add-default-permissions LUID workbooks --group-id LUID --allow Read,Filter
```

- A rule for the user beats the rules for groups; among groups, `Deny` beats `Allow`. To take back a permission, delete the `Allow` rule rather than adding a `Deny` rule.
- If the project is locked (`contentPermissions` is `LockedToProject`), rules of single workbooks have no effect; change the
  default permissions of the project.
- Rules on groups are easier to maintain than rules on users.

## Users and groups

```sh
bictl user list --all -o csv --columns id,name,siteRole,lastLogin -O users.csv
bictl user list --filter siteRole:eq:Creator --all
bictl user add --name ana@example.com --site-role Explorer --dry-run
bictl user update LUID --site-role Unlicensed --dry-run
bictl group list --filter name:eq:Finance
bictl group add-users LUID --user-id LUID --user-id LUID
bictl group list-users LUID --all -o csv --columns id,name
```

Site roles use up licenses. Setting a user to `Unlicensed` keeps their content; removing a user who owns content needs
`--map-assets-to`.

## Inventory and usage

```sh
bictl workbook list --all -o csv --columns id,name,project.name,owner.id,updatedAt,size -O workbooks.csv
bictl view list --include-usage-statistics --all -o csv --columns id,name,workbook.id,usage.totalViewCount -O views.csv
bictl datasource list --all -o csv --columns id,name,type,isCertified,updatedAt -O datasources.csv
bictl content search --terms revenue
bictl content stale --days 180 -o csv -O unused.csv
bictl content stale --type workbook --project Finance --days 90 -o csv --columns name,owner,lastAccess,daysUnused,size
```

`content stale` lists workbooks and data sources that nobody has opened for that long, the longest unused first. It works only
on Tableau Cloud, for users who can see the project Admin Insights. A note on standard error says how old the data is.

Unused does not mean unnecessary: workbooks may read a data source that nobody opens itself, and subscriptions send views by
email. Before you suggest to delete something, check `bictl metadata lineage` and `bictl subscription list`, and let the
user ask the owner. Content that is only needed once a year looks unused, too.

## Query a data source

```sh
bictl datasource fields LUID -o csv --columns name,type,role,aggregation
bictl datasource query LUID --fields 'TRUNC_MONTH(Order Date),SUM(Sales)' --period 'Order Date=this year' -o csv
bictl datasource query LUID --fields 'Region,COUNTD(Customer ID) AS Customers' --filter 'Segment!=Consumer' -o csv
bictl datasource query LUID --fields 'Product Name,SUM(Profit)' --filter 'SUM(Profit)<=0' --sort 'SUM(Profit)' -o csv
bictl datasource query LUID --fields Region --calc 'Margin=SUM([Profit])/SUM([Sales])' --filter 'Order Date>=2026-01-01' -o csv
bictl datasource query LUID --query '{"fields":[{"fieldCaption":"State"},{"fieldCaption":"Sales","function":"SUM"}],"filters":[{"field":{"fieldCaption":"State"},"filterType":"TOP","howMany":10,"direction":"TOP","fieldToMeasure":{"fieldCaption":"Sales","function":"SUM"}}]}' -o csv
```

- Functions: `SUM AVG MEDIAN COUNT COUNTD MIN MAX STDEV VAR`, and for dates `YEAR QUARTER MONTH WEEK DAY` (a number, so
  January of every year counts together) or `TRUNC_YEAR` to `TRUNC_DAY` (the first day of the period).
- If `fields` shows the aggregation `AGG`, the formula of the field already contains one. Use it without a function.
- `last month` is the month before this one. `last 3 months` includes the current month.
- Numbers in `=` filters are sent as numbers. For a text field with digits, use double quotes: `'Postal Code="10001"'`.
- One filter for each field, apart from a lower and an upper limit. `--limit N` needs Tableau 2026.1.

## Lineage with the Metadata API

Start with `lineage`. TYPE is `workbook`, `datasource`, `flow` or `table`:

```sh
bictl metadata lineage table orders -o csv
bictl metadata lineage datasource LUID -o csv --columns direction,type,name,project
```

If a name is not unique, the command lists the LUIDs to choose from. Results show only what the signed-in user may see.

For everything else, write a query. Fields, formulas and columns are only available here, not in the REST API:

```sh
bictl metadata schema CalculatedField -o csv --columns name,type
bictl metadata query 'query($name: String) { publishedDatasources(filter: {name: $name}) { name fields { name ... on CalculatedField { formula } } } }' --var name=Sales
bictl metadata query '{ databaseTables(filter: {nameWithin: ["orders", "customers"]}) { name downstreamWorkbooks { luid name projectName } } }'
bictl metadata query 'query($after: String) { workbooksConnection(first: 500, after: $after) { nodes { luid name projectName } pageInfo { hasNextPage endCursor } } }' --all -o csv
bictl metadata query @query.graphql -o csv
```

- Use a file when the quoting of the shell gets in the way, above all in PowerShell.
- The filters of a type are the fields of `TYPE_Filter`: `bictl metadata schema Workbook_Filter`.
- `luid` is the ID that the other commands take; `id` is not.
- CSV shows one list. Lists inside a row stay JSON, so ask for what you want to count or join as its own list.
- New content shows up with a delay. The API needs Data Management on Tableau Cloud and can be turned off on Tableau Server.

## Schedules, subscriptions and tags

```sh
bictl schedule list --all
bictl schedule create --name Nightly --type Extract --frequency Daily --priority 50 --execution-order Parallel --start 02:00:00 --dry-run
bictl subscription list --all
bictl workbook add-tags LUID --tag finance --tag monthly
bictl workbook list --filter "tags:in:[finance]" --all
```

Server schedules exist only on Tableau Server. On Tableau Cloud, use `bictl task create-extract-refresh`.
