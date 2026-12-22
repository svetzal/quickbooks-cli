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

## Records

```sh
qbo records kinds
qbo records list invoice --since 2026-01-01 --until 2026-03-31
qbo records list customer --all --json
qbo records show bill 145
```

`kinds` lists the 28 kinds and the filters that each accepts.

`list` reads 100 records unless you give `--limit N` or `--all`, and says on
stderr when there are more. `--all` also compares the result with QuickBooks' own
count and warns when they differ.

`--since` and `--until` apply to the transaction date and include both days. They
are an error for kinds without a date, such as customers. QuickBooks leaves out
inactive accounts, customers and similar records. `--include-inactive` adds them.

Tables show the most useful columns. `--json` prints the records with every field
that QuickBooks sent. `show` prints one record as an outline, or as JSON.

## Queries

```sh
qbo query "SELECT Id, DisplayName FROM Customer WHERE Balance > '0' MAXRESULTS 1000"
```

The command accepts one SELECT statement in
[Intuit's query language](https://developer.intuit.com/app/developer/qbo/docs/learn/explore-the-quickbooks-online-api/data-queries)
and prints JSON. QuickBooks returns 100 records unless the statement has
`MAXRESULTS`, and 1000 at most.

## Reports

```sh
qbo report list
qbo report run profit-and-loss --from 2026-01-01 --to 2026-03-31 --basis cash
qbo report run aged-receivables --to 2026-03-31
```

`list` shows which dates and options each report takes. An option that a report
does not support is an error.

- Reports over a period need both `--from` and `--to`. Without dates, QuickBooks
  chooses the period.
- Aging and balance reports show one day, given with `--to`.
- Without `--basis`, the company's own setting applies.

The first line of the output says which period, basis and currency QuickBooks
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
name, environment, start time, filters and counts.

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
need them, and do not put them in a Git repository.
