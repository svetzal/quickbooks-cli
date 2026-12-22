# Read records, reports and exports

These commands only send GET requests. They cannot change a company's books.

## Which company

Each command works on one company. The first of these that applies decides:

1. `--company NAME`
2. the `QBO_COMPANY` environment variable
3. the only connected company, when there is exactly one

Otherwise the command fails and lists the names. The CLI never remembers a
current company, so work for one client cannot drift into another's books. Each
command prints its choice on stderr:

```text
Company: acme (production, read-only)
```

## Printed or written to a file

The records of a sandbox company are test data, and these commands print them. The
records of a production company are never printed, because AI agents run this CLI
and read its output. Write them to a file instead:

```sh
qbo records list invoice --since 2026-01-01 --output ~/acme-invoices.txt --company acme
```

`records list`, `records show`, `report run` and `query` accept `--output FILE`, for
both kinds of company. The file gets exactly what the command would print, as a
table or outline, or as JSON with `--json`. The output then says only where the file
is, and for a list how many records it has:

```text
Wrote 42 invoice records to /home/me/acme-invoices.txt.
```

- Without `--output`, these four commands refuse a production company before they
  send any request.
- The file must be new, in a folder that exists. The CLI checks this first, and
  never replaces a file. Only your user can open it.
- The file is written after the whole answer has arrived. If the command fails,
  there is no file.
- For a production company, the file or export folder must be outside any Git
  repository. Files in a working tree can be committed and pushed by mistake. The
  CLI also finds the repository through symbolic links.

The file holds a company's books in plain text. Delete it when you no longer need
it.

## Records

```sh
qbo records kinds
qbo records list invoice --since 2026-01-01 --until 2026-03-31
qbo records list customer --all --json
qbo records list customer --all --json --output ~/acme-customers.json --company acme
qbo records show bill 145
```

`kinds` lists the 28 kinds and the filters that each accepts.

`list` reads 100 records unless you give `--limit N` or `--all`, and says on
stderr when there are more. `--all` also compares the result with QuickBooks' own
count and warns when they differ.

`--since` and `--until` apply to the transaction date and include both days. They
are an error for kinds without a date, such as customers. QuickBooks leaves out
inactive accounts, customers and similar records. `--include-inactive` adds them.

Tables show the most useful columns. `--json` gives the records with every field
that QuickBooks sent. `show` gives one record as an outline, or as JSON.

## Queries

```sh
qbo query "SELECT Id, DisplayName FROM Customer WHERE Balance > '0' MAXRESULTS 1000"
```

The command accepts one SELECT statement in
[Intuit's query language](https://developer.intuit.com/app/developer/qbo/docs/learn/explore-the-quickbooks-online-api/data-queries)
and gives JSON. QuickBooks returns 100 records unless the statement has
`MAXRESULTS`, and 1000 at most.

## Reports

```sh
qbo report list
qbo report run profit-and-loss --from 2026-01-01 --to 2026-03-31 --basis cash
qbo report run aged-receivables --to 2026-03-31
qbo report run balance-sheet --output ~/acme-balance.txt --company acme
```

`list` shows which dates and options each report takes. An option that a report
does not support is an error.

- Reports over a period need both `--from` and `--to`. Without dates, QuickBooks
  chooses the period.
- Aging and balance reports show one day, given with `--to`.
- Without `--basis`, the company's own setting applies.

The first line of the report says which period, basis and currency QuickBooks
used. Rows are indented under their headings. Intuit advises a period of six
months at most for one report.

`tax-summary` needs `--tax-agency ID`. Find the ID with
`qbo query 'SELECT * FROM TaxAgency'`. Intuit's documentation disagrees with
itself about this report: its reference page says that it is for companies outside
the US, and its reports guide says that it is for France only. It has not been
tried on a Canadian company.

## Export

```sh
qbo export ~/acme-2026-q1 --since 2026-01-01 --until 2026-03-31 --company acme
qbo export ~/acme-parties --only customer,vendor --company acme
```

The folder must be new or empty. Only your user can open it. It receives one file
per kind, with one JSON record per line, and `manifest.json` with the company's
short name, environment, start time, filters and counts. The command prints counts,
kind names and errors, and no records.

The dates limit transactions. Accounts, customers and other list records are
exported in full, with the inactive ones, because transactions refer to them.

Employees and time activities hold personal information. They are left out unless
`--only` names them, and the output says so.

After each kind, the CLI compares the number of records written with QuickBooks'
count under the same filter. If they differ, the command names the kind and exits
with an error status. This can happen when somebody edits the books during the
export. Export again to a new folder. A folder without `manifest.json` comes from
an export that was interrupted.

The files hold the company's books in plain text. Delete them when you no longer
need them. The CLI refuses a folder in a Git repository for a production company.
Keep sandbox exports out of repositories yourself.
