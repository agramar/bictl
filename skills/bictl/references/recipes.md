# Recipes

`LUID` stands for an ID you looked up before. Add `--dry-run` to see a request without sending it.

- [Export data, images and PDFs](#export-data-images-and-pdfs)
- [Publish and download](#publish-and-download)
- [Refresh extracts and check jobs](#refresh-extracts-and-check-jobs)
- [Permissions](#permissions)
- [Users and groups](#users-and-groups)
- [Inventory and usage](#inventory-and-usage)
- [Lineage with the Metadata API](#lineage-with-the-metadata-api)
- [Schedules, subscriptions and tags](#schedules-subscriptions-and-tags)

## Export data, images and PDFs

These commands take the LUID of a view, not of a workbook.

```sh
bictl workbook list-views LUID -o table --columns id,name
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
bictl project list --filter name:eq:Finance -o table --columns id,name,parentProjectId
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
bictl datasource refresh LUID --incremental --wait
bictl job list --filter status:eq:Failed --all -o table --columns id,jobType,createdAt,endedAt
bictl job list --filter "jobType:eq:refresh_extracts,createdAt:gt:2026-01-31T00:00:00Z" --all
bictl job get LUID
bictl task list-extract-refreshes
bictl task run-extract-refresh LUID --wait
```

`job get` has the reason of a failure in its notes. Times are in UTC.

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
```

## Lineage with the Metadata API

GraphQL answers in one request what takes many REST calls, such as which workbooks use a table:

```sh
bictl api post /api/metadata/graphql --body '{"query":"{ databaseTables(filter: {name: \"orders\"}) { name downstreamWorkbooks { luid name projectName } } }"}'
bictl api post /api/metadata/graphql --body @query.json
```

Use a file when the quoting of the shell gets in the way, above all in PowerShell. `luid` is the ID that the other commands
take; `id` is not. The API can be turned off on Tableau Server, and new content shows up with a delay.

## Schedules, subscriptions and tags

```sh
bictl schedule list --all
bictl schedule create --name Nightly --type Extract --frequency Daily --priority 50 --execution-order Parallel --start 02:00:00 --dry-run
bictl subscription list --all
bictl workbook add-tags LUID --tag finance --tag monthly
bictl workbook list --filter "tags:in:[finance]" --all
```

Server schedules exist only on Tableau Server. On Tableau Cloud, use `bictl task create-extract-refresh`.
